use anyhow::{Context, bail};
use futures_util::{Stream, StreamExt, stream};
use rsocket_rust::{prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::{WebsocketClientTransport, WebsocketServerTransport};
use std::{
    collections::BTreeMap,
    io::Read,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::{Mutex, Notify, RwLock, Semaphore},
    task::JoinSet,
};

use crate::worker_metrics::{WorkerMetrics, serve_metrics};
use crate::{
    LIVE_EVALUATION_CONTRACT_VERSION, LiveEvaluationError, LiveEvaluationErrorCode,
    LiveEvaluationInput, LiveEvaluationRequest, LiveEvaluationResponse, LiveStrategyDecision,
    Strategy, StrategyDecision, StrategyInput,
};

fn live_worker_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn live_update_is_stale(now_ms: u64, event_time_ms: u64, max_age_ms: u64) -> bool {
    now_ms.saturating_sub(event_time_ms) > max_age_ms
}

fn live_thesis_event_identity(
    source_event_id: &str,
    strategy: Strategy,
    signal: &crate::StrategyMarketSignal,
    profile: &crate::LiveStrategyProfile,
    active_market_state_key: Option<&str>,
) -> crate::LiveStrategyEventIdentity {
    live_thesis_event_identity_with_reset_generation(
        source_event_id,
        strategy,
        signal,
        profile,
        active_market_state_key,
        0,
    )
}

fn live_thesis_event_identity_with_reset_generation(
    source_event_id: &str,
    strategy: Strategy,
    signal: &crate::StrategyMarketSignal,
    profile: &crate::LiveStrategyProfile,
    active_market_state_key: Option<&str>,
    episode_reset_generation: u64,
) -> crate::LiveStrategyEventIdentity {
    crate::LiveStrategyEventIdentity::for_thesis_with_reset_generation(
        source_event_id,
        strategy,
        &signal.symbol,
        &profile.profile_id,
        &signal.direction,
        active_market_state_key,
        episode_reset_generation,
    )
}

fn live_episode_reset_generation(
    resets: &[crate::LiveStrategyEpisodeResetGeneration],
    symbol: &str,
    profile_id: &str,
) -> u64 {
    resets
        .iter()
        .find(|reset| reset.symbol == symbol && reset.profile_id == profile_id)
        .map(|reset| reset.generation)
        .unwrap_or(0)
}

fn apply_identity_to_signal(
    signal: &mut crate::StrategyMarketSignal,
    identity: &crate::LiveStrategyEventIdentity,
) {
    let mut metadata = signal
        .strategy_decision
        .take()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    metadata.insert(
        "live_worker_event_id".into(),
        serde_json::Value::String(identity.event_id.clone()),
    );
    if let Some(strategy) = signal.strategy.as_ref() {
        metadata.insert(
            "live_worker_strategy".into(),
            serde_json::Value::String(strategy.clone()),
        );
    }
    if let Some(source_event_id) = identity
        .event_id
        .strip_prefix(&format!("strategy-insight:v{}:", identity.schema_version))
    {
        metadata.insert(
            "live_worker_source_event_id".into(),
            serde_json::Value::String(source_event_id.to_owned()),
        );
    }
    metadata.insert(
        "live_worker_symbol".into(),
        serde_json::Value::String(signal.symbol.clone()),
    );
    metadata.insert(
        "live_worker_direction".into(),
        serde_json::Value::String(signal.direction.clone()),
    );
    metadata.insert(
        "live_worker_event_time_ms".into(),
        serde_json::Value::from(signal.timestamp),
    );
    metadata.insert(
        "live_worker_event_identity_version".into(),
        serde_json::Value::from(identity.schema_version),
    );
    metadata.insert(
        "live_worker_episode_id".into(),
        serde_json::Value::String(identity.episode_id.clone()),
    );
    metadata.insert(
        "live_worker_episode_reset_generation".into(),
        serde_json::Value::from(identity.episode_reset_generation),
    );
    signal.strategy_decision = Some(serde_json::Value::Object(metadata));
}

pub fn apply_live_worker_identity_to_report(
    report: &mut crate::LiveStrategyDecisionReport,
    identity: &crate::LiveStrategyEventIdentity,
) {
    report.event_id = identity.event_id.clone();
    report.event_identity_version = identity.schema_version;
    report.episode_id = identity.episode_id.clone();
    apply_identity_to_signal(&mut report.signal, identity);
}

/// Echo only the exact policy binding carried by the typed Entry request. This
/// additive, versioned signal metadata lets AutoTrader compare an outstanding
/// policy-dependent order with the latest worker evaluation without treating
/// diagnostic structure observations as executable identity.
fn apply_structure_policy_binding_to_signal(
    signal: &mut crate::StrategyMarketSignal,
    strategy: Strategy,
    profile: &crate::LiveStrategyProfile,
    binding: Option<(
        &crate::StructurePolicyReference,
        &crate::StructureAttribution,
    )>,
) {
    let (status, reference, opportunity) = match binding {
        None => ("unbound", None, None),
        Some((reference, opportunity)) => {
            let profile_is_exact = reference.matches_profile(&profile.profile_id, profile.version)
                && profile.profile_id
                    == crate::profile_id(
                        &profile.profile_symbol,
                        strategy.as_str(),
                        &profile.parameters,
                    );
            let hash_is_valid =
                reference
                    .policy_hash
                    .strip_prefix("sha256:")
                    .is_some_and(|digest| {
                        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                    });
            let source_is_current = !signal.stale
                && opportunity.context.as_ref().is_some_and(|context| {
                    context
                        .confirmed_at_ms
                        .is_some_and(|at| at <= signal.timestamp)
                        && context.expiry_at_ms.is_some_and(|at| at > signal.timestamp)
                        && context.direction.as_deref() == Some(signal.direction.as_str())
                })
                && signal.candle_reversals.iter().any(|projection| {
                    projection
                        .observed_at_ms
                        .is_some_and(|at| at <= signal.timestamp)
                        && projection
                            .confirmed_at_ms
                            .is_some_and(|at| at <= signal.timestamp)
                        && projection
                            .expiry_at_ms
                            .is_some_and(|at| at > signal.timestamp)
                        && projection
                            .invalidated_at_ms
                            .is_none_or(|at| at > signal.timestamp)
                        && projection
                            .expired_at_ms
                            .is_none_or(|at| at > signal.timestamp)
                        && projection
                            .source_attribution(signal.market_regime.as_deref(), None)
                            .as_ref()
                            == Some(opportunity)
                });
            if profile_is_exact
                && hash_is_valid
                && reference.policy_version > 0
                && !reference.policy_id.trim().is_empty()
                && opportunity.is_valid()
                && opportunity.has_verified_parameters()
                && source_is_current
            {
                ("bound", Some(reference), Some(opportunity))
            } else {
                ("invalid", Some(reference), Some(opportunity))
            }
        }
    };

    let mut metadata = signal
        .strategy_decision
        .take()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    metadata.insert(
        "live_worker_structure_policy_binding".into(),
        serde_json::json!({
            "schema_version": 1,
            "status": status,
            "policy_reference": reference,
            "opportunity": opportunity,
        }),
    );
    signal.strategy_decision = Some(serde_json::Value::Object(metadata));
}

fn route_live_profiles(
    eligible_profiles: Vec<crate::LiveStrategyProfile>,
    market_state: Option<&crate::LiveMarketStateClassification>,
    symbol_has_open_position: bool,
) -> Vec<crate::LiveStrategyProfile> {
    if symbol_has_open_position {
        return eligible_profiles;
    }
    let exact = market_state
        .filter(|state| state.confidence >= LIVE_REGIME_PROFILE_MIN_CONFIDENCE)
        .and_then(|state| {
            eligible_profiles
                .iter()
                .filter(|profile| {
                    let key_match =
                        profile.market_state_key.as_deref() == Some(state.profile_key.as_str());
                    let legacy_match = profile.market_state_key.is_none()
                        && profile.market_regime.as_deref() == Some(state.evidence_regime.as_str());
                    (key_match || legacy_match)
                        && profile
                            .walk_forward_evidence_by_regime
                            .get(state.evidence_regime.as_str())
                            .is_some_and(|evidence| {
                                evidence.sample_count >= LIVE_REGIME_PROFILE_MIN_SAMPLES
                            })
                })
                .min_by_key(|profile| profile.profile_id.as_str())
                .cloned()
        });
    if let Some(profile) = exact {
        return vec![profile];
    }
    let fallback = eligible_profiles
        .iter()
        .filter(|profile| profile.market_regime.is_none() && profile.market_state_key.is_none())
        .min_by_key(|profile| profile.profile_id.as_str())
        .cloned();
    fallback.into_iter().collect()
}

/// Old persisted Learning profiles can predate the current parameter catalog.
/// Keep their learned values where they still fit, but supply new defaults and
/// discard obsolete keys before the strict evaluator validates the request.
/// The caller keeps the original profile for Learning attribution.
fn evaluation_profile(
    profile: &crate::LiveStrategyProfile,
    strategy: Strategy,
) -> crate::LiveStrategyProfile {
    let specs = strategy.parameter_specs();
    let parameters = specs
        .into_iter()
        .map(|spec| {
            let value = profile.parameters.get(spec.key.as_str()).copied();
            let normalized = value
                .filter(|value| value.is_finite())
                .map(|value| {
                    let step_position =
                        ((value.clamp(spec.min, spec.max) - spec.min) / spec.step).round();
                    (spec.min + step_position * spec.step).clamp(spec.min, spec.max)
                })
                .unwrap_or(spec.default);
            (spec.key.as_str().to_owned(), normalized)
        })
        .collect::<BTreeMap<_, _>>();
    let mut normalized = profile.clone();
    normalized.profile_id =
        crate::profile_id(&profile.profile_symbol, strategy.as_str(), &parameters);
    normalized.parameters = parameters;
    normalized
}

const LIVE_REGIME_PROFILE_MIN_CONFIDENCE: f64 = 0.6;
const LIVE_REGIME_PROFILE_MIN_SAMPLES: usize = 8;
const LIVE_REGIME_HYSTERESIS_CONFIRMATIONS: u8 = 2;
const LIVE_REGIME_HYSTERESIS_MAX_GAP_MS: u64 = 30_000;

#[derive(Clone, Debug, Default)]
struct MarketStateTransition {
    active: Option<crate::LiveMarketStateClassification>,
    pending_key: Option<String>,
    pending_count: u8,
    pending_since_ms: u64,
    pending_last_ms: u64,
}

impl MarketStateTransition {
    fn observe(
        &mut self,
        candidate: Option<crate::LiveMarketStateClassification>,
    ) -> (Option<crate::LiveMarketStateClassification>, &'static str) {
        let Some(candidate) =
            candidate.filter(|state| state.confidence >= LIVE_REGIME_PROFILE_MIN_CONFIDENCE)
        else {
            return (None, "uncertain_fallback");
        };
        let Some(active) = self.active.clone() else {
            self.active = Some(candidate.clone());
            self.clear_pending();
            return (Some(candidate), "initialized");
        };
        if candidate.observed_at_ms < active.observed_at_ms {
            return (Some(active), "out_of_order_held");
        }
        if candidate.profile_key == active.profile_key {
            self.active = Some(candidate.clone());
            self.clear_pending();
            return (Some(candidate), "stable");
        }
        if self.pending_key.as_deref() == Some(candidate.profile_key.as_str())
            && candidate
                .observed_at_ms
                .saturating_sub(self.pending_since_ms)
                <= LIVE_REGIME_HYSTERESIS_MAX_GAP_MS
            && candidate.observed_at_ms > self.pending_last_ms
        {
            self.pending_count = self.pending_count.saturating_add(1);
            self.pending_last_ms = candidate.observed_at_ms;
        } else {
            self.pending_key = Some(candidate.profile_key.clone());
            self.pending_count = 1;
            self.pending_since_ms = candidate.observed_at_ms;
            self.pending_last_ms = candidate.observed_at_ms;
        }
        if self.pending_count >= LIVE_REGIME_HYSTERESIS_CONFIRMATIONS {
            self.active = Some(candidate.clone());
            self.clear_pending();
            return (Some(candidate), "transitioned");
        }
        (Some(active), "transition_pending")
    }

    fn clear_pending(&mut self) {
        self.pending_key = None;
        self.pending_count = 0;
        self.pending_since_ms = 0;
        self.pending_last_ms = 0;
    }
}

fn carry_placeholder_signal(
    symbol: &str,
    timestamp: u64,
    profile: Option<&crate::LiveStrategyProfile>,
) -> crate::StrategyMarketSignal {
    let mut signal = crate::StrategyMarketSignal {
        symbol: symbol.to_owned(),
        direction: "bullish".to_owned(),
        strength: 1.0,
        timestamp,
        stale: false,
        score: 1.0,
        strategy_candidate: true,
        strategy: Some(Strategy::DatedCarry.as_str().to_owned()),
        candle_reversals: Vec::new(),
        continuations: Vec::new(),
        ..Default::default()
    };
    if let Some(profile) = profile {
        signal.strategy_decision = Some(serde_json::json!({
            "strategy": Strategy::DatedCarry.as_str(),
            "strategy_parameters": profile.parameters,
            "learning_profile_id": profile.profile_id,
            "learning_profile_symbol": profile.profile_symbol,
            "learning_profile_version": profile.version,
        }));
    }
    signal
}

#[derive(Clone, Debug)]
pub struct LiveWorkerConfig {
    pub strategy: Strategy,
    pub listen_addr: String,
    pub max_in_flight: usize,
    pub max_payload_bytes: usize,
    pub metrics_listen_addr: String,
    pub insights_stream_url: String,
    pub auto_trader_rsocket_url: String,
    /// Per-strategy secret shared with AutoTrader through deployment secrets.
    pub attestation_key: String,
}

impl LiveWorkerConfig {
    pub fn from_env(strategy: Strategy) -> anyhow::Result<Self> {
        let config = Self {
            strategy,
            listen_addr: std::env::var("STRATEGY_LIVE_LISTEN_ADDR")
                .unwrap_or_else(|_| "0.0.0.0:10201".into()),
            max_in_flight: env_usize("STRATEGY_LIVE_MAX_IN_FLIGHT", 32)?,
            max_payload_bytes: env_usize("STRATEGY_LIVE_MAX_PAYLOAD_BYTES", 262_144)?,
            metrics_listen_addr: std::env::var("STRATEGY_METRICS_LISTEN_ADDR")
                .unwrap_or_else(|_| "0.0.0.0:10202".into()),
            insights_stream_url: std::env::var("INSIGHTS_STRATEGY_STREAM_URL")
                .unwrap_or_else(|_| "ws://insights:10004".into()),
            auto_trader_rsocket_url: std::env::var("AUTO_TRADER_RSOCKET_URL")
                .unwrap_or_else(|_| "ws://auto-trader:10006".into()),
            attestation_key: std::env::var("LIVE_WORKER_ATTESTATION_KEY")
                .map_err(|_| anyhow::anyhow!("LIVE_WORKER_ATTESTATION_KEY is required"))?,
        };
        if config.max_in_flight == 0 || config.max_payload_bytes == 0 {
            bail!("Live worker limits must be positive");
        }
        if config.attestation_key.as_bytes().len() < 32 {
            bail!("LIVE_WORKER_ATTESTATION_KEY must contain at least 32 bytes");
        }
        Ok(config)
    }
}

fn env_usize(name: &str, default: usize) -> anyhow::Result<usize> {
    match std::env::var(name) {
        Ok(value) => value
            .parse()
            .with_context(|| format!("{name} must be a positive integer")),
        Err(std::env::VarError::NotPresent) => Ok(default),
        Err(error) => Err(error).with_context(|| format!("could not read {name}")),
    }
}

struct LiveWorker {
    config: LiveWorkerConfig,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    in_flight: Arc<Semaphore>,
    entry_callbacks: Arc<Semaphore>,
    feedback_callbacks: Arc<Semaphore>,
    metrics: Arc<WorkerMetrics>,
    profiles: RwLock<Option<crate::LiveStrategyProfileSet>>,
    market_state_transitions: RwLock<BTreeMap<String, MarketStateTransition>>,
    last_insight_events: RwLock<BTreeMap<String, String>>,
    last_reported_decisions: RwLock<BTreeMap<(String, String), (crate::LiveStrategyDecision, u64)>>,
    decision_report_failures: RwLock<BTreeMap<(String, String), Instant>>,
    pending_insight_updates: Vec<Mutex<BTreeMap<String, crate::StrategyInsightUpdate>>>,
    pending_insight_notifies: Vec<Notify>,
    insight_update_slots: Arc<Semaphore>,
}

const DECISION_REPORT_FAILURE_RETRY_AFTER: Duration = Duration::from_secs(10);
const LIVE_WORKER_CACHE_CAPACITY: usize = 8_192;

impl LiveWorker {
    fn new(config: LiveWorkerConfig) -> Self {
        Self::new_with_clock(config, Arc::new(live_worker_now_ms))
    }

    fn new_with_clock(
        config: LiveWorkerConfig,
        now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        Self {
            now_ms,
            in_flight: Arc::new(Semaphore::new(config.max_in_flight)),
            entry_callbacks: Arc::new(Semaphore::new(2)),
            // Match the four coalesced Insights update lanes so feedback callbacks
            // can make progress concurrently without dropping most lane results.
            feedback_callbacks: Arc::new(Semaphore::new(4)),
            metrics: WorkerMetrics::new("live", config.strategy.as_str(), None),
            config,
            profiles: RwLock::new(None),
            market_state_transitions: RwLock::new(BTreeMap::new()),
            last_insight_events: RwLock::new(BTreeMap::new()),
            last_reported_decisions: RwLock::new(BTreeMap::new()),
            decision_report_failures: RwLock::new(BTreeMap::new()),
            pending_insight_updates: (0..INSIGHTS_UPDATE_SHARD_COUNT)
                .map(|_| Mutex::new(BTreeMap::new()))
                .collect(),
            pending_insight_notifies: (0..INSIGHTS_UPDATE_SHARD_COUNT)
                .map(|_| Notify::new())
                .collect(),
            // Symbol snapshots are coalesced before evaluation. Four lanes
            // preserve parallel scans without flooding downstream route locks.
            insight_update_slots: Arc::new(Semaphore::new(4)),
        }
    }

    fn now_ms(&self) -> u64 {
        (self.now_ms)()
    }

    async fn apply_profile_set(&self, update: crate::LiveStrategyProfileSet) -> anyhow::Result<()> {
        anyhow::ensure!(
            update.contract_version == crate::LIVE_EVALUATION_CONTRACT_VERSION,
            "unsupported pushed live profile-set contract version {}",
            update.contract_version
        );
        anyhow::ensure!(
            update.strategy == self.config.strategy,
            "pushed profile-set strategy mismatch"
        );
        let mut profile_ids = std::collections::BTreeSet::new();
        for profile in &update.profiles {
            anyhow::ensure!(
                !profile.profile_symbol.trim().is_empty()
                    && profile_ids.insert(profile.profile_id.clone())
                    && crate::profile_id(
                        &profile.profile_symbol,
                        self.config.strategy.as_str(),
                        &profile.parameters,
                    ) == profile.profile_id,
                "pushed profile set contains an invalid or duplicate profile"
            );
            anyhow::ensure!(
                profile
                    .market_state_key
                    .as_deref()
                    .map_or(true, crate::LiveMarketStateClassification::key_is_supported),
                "pushed profile set contains an unsupported market-state key"
            );
        }
        anyhow::ensure!(
            update.open_positions.iter().all(|position| {
                profile_ids.contains(&position.profile_id) && !position.symbol.trim().is_empty()
            }),
            "pushed profile set contains an open position without its profile"
        );
        let mut reset_keys = std::collections::BTreeSet::new();
        anyhow::ensure!(
            update.episode_reset_generations.iter().all(|reset| {
                !reset.symbol.trim().is_empty()
                    && reset.generation > 0
                    && profile_ids.contains(&reset.profile_id)
                    && reset_keys.insert((reset.symbol.as_str(), reset.profile_id.as_str()))
            }),
            "pushed profile set contains an invalid or duplicate episode reset"
        );
        self.metrics.set_profile_set_version(update.set_version);
        self.metrics.record_profile_update(self.now_ms());
        *self.profiles.write().await = Some(update);
        Ok(())
    }

    async fn report_decision(
        &self,
        report: crate::LiveStrategyDecisionReport,
    ) -> anyhow::Result<()> {
        static NONCE_COUNTER: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let issued_at_ms = (self.now_ms)();
        let nonce = format!(
            "{}-{}-{}",
            std::process::id(),
            issued_at_ms,
            NONCE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let authenticated = crate::AuthenticatedLiveStrategyDecision::sign(
            self.config.strategy,
            self.config.attestation_key.as_bytes(),
            issued_at_ms,
            nonce,
            report,
        )?;
        match crate::request_live_strategy_socket(
            &self.config.auto_trader_rsocket_url,
            &crate::LiveStrategySocketRequest::AuthenticatedReportDecision(authenticated),
        )
        .await?
        {
            crate::LiveStrategySocketResponse::DecisionAccepted { status, .. }
                if (200..300).contains(&status) =>
            {
                Ok(())
            }
            crate::LiveStrategySocketResponse::Rejected { status, detail } => {
                anyhow::bail!("AutoTrader rejected live decision with status {status}: {detail}")
            }
            crate::LiveStrategySocketResponse::DecisionAccepted { status, detail } => {
                anyhow::bail!(
                    "AutoTrader returned non-success status {status} for live decision: {}",
                    detail.unwrap_or_else(|| "no detail".into())
                )
            }
            crate::LiveStrategySocketResponse::ProfilesApplied { .. } => {
                anyhow::bail!("AutoTrader returned a profile acknowledgement for a decision")
            }
        }
    }

    async fn report_worker_diagnostic(
        &self,
        update: &crate::StrategyInsightUpdate,
        profile: Option<&crate::LiveStrategyProfile>,
        reason: String,
    ) -> anyhow::Result<()> {
        let Some(signal) = update.signal.as_ref() else {
            return Ok(());
        };
        let diagnostic = crate::LiveStrategyWorkerDiagnostic {
            contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: update.event_id.clone(),
            strategy: self.config.strategy,
            symbol: signal.symbol.clone(),
            profile_id: profile.map(|profile| profile.profile_id.clone()),
            event_time_ms: update.event_time_ms,
            reason,
        };
        let response = live_insight_step(
            "AutoTrader worker diagnostic callback",
            Duration::from_secs(3),
            crate::request_live_strategy_socket(
                &self.config.auto_trader_rsocket_url,
                &crate::LiveStrategySocketRequest::ReportDiagnostic(diagnostic),
            ),
        )
        .await?;
        match response {
            crate::LiveStrategySocketResponse::DecisionAccepted { status, .. }
                if (200..300).contains(&status) =>
            {
                Ok(())
            }
            crate::LiveStrategySocketResponse::Rejected { status, detail } => {
                anyhow::bail!(
                    "AutoTrader rejected live worker diagnostic with status {status}: {detail}"
                )
            }
            crate::LiveStrategySocketResponse::DecisionAccepted { status, detail } => {
                anyhow::bail!(
                    "AutoTrader returned non-success status {status} for worker diagnostic: {}",
                    detail.unwrap_or_else(|| "no detail".into())
                )
            }
            crate::LiveStrategySocketResponse::ProfilesApplied { .. } => {
                anyhow::bail!(
                    "AutoTrader returned a profile acknowledgement for a worker diagnostic"
                )
            }
        }
    }

    async fn evaluate_insight_update(
        &self,
        update: crate::StrategyInsightUpdate,
    ) -> anyhow::Result<()> {
        if update.dated_carry_scan.is_some()
            || update.dated_carry_candidate.is_some()
            || update.dated_carry_settlement.is_some()
        {
            return self.evaluate_dated_carry_update(update).await;
        }
        if let Some(snapshot) = update.daily_snapshot.clone() {
            if !self.remember_insight_event("daily", &update.event_id).await
                || update.event_time_ms != snapshot.as_of_ms
                || live_update_is_stale(self.now_ms(), update.event_time_ms, 10 * 60_000)
            {
                return Ok(());
            }
            return self.evaluate_daily_snapshot(update, snapshot).await;
        }
        let Some(input_signal) = update.signal.clone() else {
            return Ok(());
        };
        if update.contract_version != crate::STRATEGY_INSIGHT_UPDATE_VERSION
            || update.event_time_ms != input_signal.timestamp
            || input_signal.stale
            || live_update_is_stale(self.now_ms(), update.event_time_ms, 5_000)
            || !self
                .remember_insight_event(&input_signal.symbol, &update.event_id)
                .await
        {
            return Ok(());
        }
        self.metrics.record_insight_update(update.event_time_ms);
        let profile_set = self.profiles.read().await.clone();
        let Some(profile_set) = profile_set else {
            self.report_worker_diagnostic(
                &update,
                None,
                "AutoTrader has not installed a live profile set on this worker".into(),
            )
            .await?;
            return Ok(());
        };
        let structure_policies = profile_set.structure_policies.clone();
        let episode_reset_generations = profile_set.episode_reset_generations.clone();
        if !profile_set.enabled {
            self.report_worker_diagnostic(
                &update,
                None,
                "AutoTrader has disabled live evaluation for this strategy".into(),
            )
            .await?;
            return Ok(());
        }
        let open_profile_ids = profile_set
            .open_positions
            .iter()
            .filter(|position| position.symbol == input_signal.symbol)
            .map(|position| position.profile_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let symbol_has_open_position = !open_profile_ids.is_empty();
        let candidate_market_state = crate::classify_live_market_state(&input_signal);
        let (market_state, market_state_transition) = self
            .market_state_transitions
            .write()
            .await
            .entry(input_signal.symbol.clone())
            .or_default()
            .observe(candidate_market_state.clone());
        let matching_profiles = profile_set
            .profiles
            .into_iter()
            .filter(|profile| profile.profile_symbol == input_signal.symbol)
            .collect::<Vec<_>>();
        if matching_profiles.is_empty() {
            self.report_worker_diagnostic(
                &update,
                None,
                "No active live profile is installed for this symbol".into(),
            )
            .await?;
            return Ok(());
        }
        let eligible_profiles = matching_profiles
            .into_iter()
            .filter(|profile| {
                !symbol_has_open_position || open_profile_ids.contains(profile.profile_id.as_str())
            })
            .collect::<Vec<_>>();
        if eligible_profiles.is_empty() {
            self.report_worker_diagnostic(
                &update,
                None,
                "An open position is assigned to a different profile; this profile was skipped"
                    .into(),
            )
            .await?;
            return Ok(());
        }
        // Open positions stay pinned to their opening profile. New entries
        // require a confident exact state and enough regime-scoped evidence;
        // otherwise only an unconditioned fallback is safe.
        let routed_profiles = route_live_profiles(
            eligible_profiles,
            market_state.as_ref(),
            symbol_has_open_position,
        );
        if routed_profiles.is_empty() {
            self.report_worker_diagnostic(
                &update,
                None,
                if candidate_market_state.is_none() {
                    "Market state is unavailable and no unconditioned profile is installed".into()
                } else if market_state.is_none() {
                    "Market state is uncertain and no unconditioned profile is installed".into()
                } else {
                    "Regime profile is missing or under-sampled and no unconditioned profile is installed".into()
                },
            )
            .await?;
            return Ok(());
        }
        for profile in routed_profiles {
            let has_open_position = open_profile_ids.contains(profile.profile_id.as_str());
            let evaluation_profile = evaluation_profile(&profile, self.config.strategy);
            let mut signal = match crate::prepare_live_strategy_signal(
                &input_signal,
                self.config.strategy,
                &evaluation_profile.parameters,
            ) {
                Ok(signal) => signal,
                Err(error) => {
                    self.report_worker_diagnostic(
                        &update,
                        Some(&profile),
                        format!("Not evaluated: {error}"),
                    )
                    .await?;
                    continue;
                }
            };
            signal.strategy_candidate = true;
            if let Some(state) = market_state.as_ref() {
                signal.market_regime = Some(state.evidence_regime.to_owned());
            }
            signal.market_state = market_state.clone();
            let identity = live_thesis_event_identity_with_reset_generation(
                &update.event_id,
                self.config.strategy,
                &signal,
                &profile,
                market_state
                    .as_ref()
                    .map(|state| state.profile_key.as_str()),
                live_episode_reset_generation(
                    &episode_reset_generations,
                    &signal.symbol,
                    &profile.profile_id,
                ),
            );
            signal.strategy_decision = Some(serde_json::json!({
                "strategy": self.config.strategy.as_str(),
                "strategy_parameters": profile.parameters,
                "learning_profile_id": profile.profile_id,
                "learning_profile_symbol": profile.profile_symbol,
                "learning_profile_version": profile.version,
                "strategy_walk_forward": null,
                "direction_source": "insights_subscription",
                "market_state_candidate": candidate_market_state,
                "market_state": market_state,
                "market_state_transition": market_state_transition,
                "profile_regime": profile.market_regime,
                "profile_state_key": profile.market_state_key,
                "profile_fallback_reason": if profile.market_regime.is_none() && profile.market_state_key.is_none() && !symbol_has_open_position { Some(if market_state.is_none() { "market_state_uncertain" } else { "matching_regime_profile_missing_or_under_sampled" }) } else { None },
            }));
            apply_identity_to_signal(&mut signal, &identity);
            let structure_policy_binding = live_structure_policy_binding(
                &structure_policies,
                &evaluation_profile,
                self.config.strategy,
                &signal,
            );
            let make_entry_request = |walk_forward_evidence| crate::LiveEvaluationRequest {
                contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                request_id: format!(
                    "{}:{}:{}",
                    update.event_id,
                    self.config.strategy.as_str(),
                    evaluation_profile.profile_id
                ),
                strategy: self.config.strategy,
                symbol: signal.symbol.clone(),
                profile: evaluation_profile.clone(),
                input: crate::LiveEvaluationInput::Entry {
                    signal: signal.clone(),
                    daily_features: None,
                    walk_forward_evidence,
                    structure_policy_reference: structure_policy_binding
                        .as_ref()
                        .map(|(reference, _, _)| reference.clone()),
                    structure_policy_opportunity: structure_policy_binding
                        .as_ref()
                        .map(|(_, attribution, _)| attribution.clone()),
                },
            };
            // Learning evidence arrives with the pushed profile set. The live
            // signal path never calls back into Learning while evaluating.
            let evaluation = live_insight_step(
                "local live strategy evaluation",
                Duration::from_secs(1),
                self.evaluate(&serde_json::to_vec(&make_entry_request(None))?),
            )
            .await;
            let mut response = match evaluation {
                Ok(response) => response,
                Err(error) => {
                    self.report_worker_diagnostic(
                        &update,
                        Some(&profile),
                        format!("Strategy evaluation failed: {error:#}"),
                    )
                    .await?;
                    return Err(error);
                }
            };
            if let Some(error) = response.error.as_ref() {
                self.report_worker_diagnostic(
                    &update,
                    Some(&profile),
                    format!(
                        "Strategy evaluation failed [{:?}]: {}",
                        error.code, error.message
                    ),
                )
                .await?;
                continue;
            }
            let walk_forward_evidence =
                needs_walk_forward_evidence(has_open_position, response.decision)
                    .then(|| walk_forward_evidence_for_signal(&profile, &signal))
                    .flatten();
            if walk_forward_evidence.is_some() {
                let evaluation = live_insight_step(
                    "local live strategy evidence evaluation",
                    Duration::from_secs(1),
                    self.evaluate(&serde_json::to_vec(&make_entry_request(
                        walk_forward_evidence.clone(),
                    ))?),
                )
                .await;
                response = match evaluation {
                    Ok(response) => response,
                    Err(error) => {
                        self.report_worker_diagnostic(
                            &update,
                            Some(&profile),
                            format!("Strategy evidence evaluation failed: {error:#}"),
                        )
                        .await?;
                        return Err(error);
                    }
                };
                if let Some(error) = response.error.as_ref() {
                    self.report_worker_diagnostic(
                        &update,
                        Some(&profile),
                        format!(
                            "Strategy evidence evaluation failed [{:?}]: {}",
                            error.code, error.message
                        ),
                    )
                    .await?;
                    continue;
                }
            }
            signal.strategy_decision = Some(serde_json::json!({
                "strategy": self.config.strategy.as_str(),
                "strategy_parameters": profile.parameters,
                "learning_profile_id": profile.profile_id,
                "learning_profile_symbol": profile.profile_symbol,
                "learning_profile_version": profile.version,
                "strategy_walk_forward": walk_forward_evidence,
                "direction_source": "insights_subscription",
            }));
            apply_identity_to_signal(&mut signal, &identity);
            let missing_entry_decision = !has_open_position && response.decision.is_none();
            let decision = if has_open_position {
                let position_request = crate::LiveEvaluationRequest {
                    contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                    request_id: format!(
                        "{}:{}:{}:position",
                        update.event_id,
                        self.config.strategy.as_str(),
                        profile.profile_id
                    ),
                    strategy: self.config.strategy,
                    symbol: signal.symbol.clone(),
                    // Persisted profiles can predate the current catalog. The
                    // entry request is normalized above; open-position checks
                    // must use the same safe parameter set.
                    profile: evaluation_profile.clone(),
                    input: crate::LiveEvaluationInput::OpenPosition {
                        position: crate::LivePositionContext {
                            is_open: true,
                            strategy_enabled: true,
                            signal_active: Some(
                                response.decision == Some(crate::LiveStrategyDecision::Enter),
                            ),
                            rebalance_required: response.decision
                                == Some(crate::LiveStrategyDecision::Rebalance),
                            daily_features: None,
                        },
                    },
                };
                let position_response = live_insight_step(
                    "local open-position strategy evaluation",
                    Duration::from_secs(1),
                    self.evaluate(&serde_json::to_vec(&position_request)?),
                )
                .await;
                match position_response {
                    Ok(response) => {
                        if let Some(error) = response.error.as_ref() {
                            self.report_worker_diagnostic(
                                &update,
                                Some(&profile),
                                format!(
                                    "Open-position evaluation failed [{:?}]: {}",
                                    error.code, error.message
                                ),
                            )
                            .await?;
                            continue;
                        }
                        // A missing evaluator result must not silently drop an
                        // open-position update. Hold is the safe explicit outcome.
                        response
                            .decision
                            .unwrap_or(crate::LiveStrategyDecision::Hold)
                    }
                    Err(error) => {
                        self.report_worker_diagnostic(
                            &update,
                            Some(&profile),
                            format!("Open-position evaluation failed: {error:#}"),
                        )
                        .await?;
                        return Err(error);
                    }
                }
            } else {
                // Preserve the evaluation in the decision stream even if an
                // older or malformed responder returns an empty result.
                response
                    .decision
                    .unwrap_or(crate::LiveStrategyDecision::Reject)
            };
            if (has_open_position
                && !matches!(
                    decision,
                    crate::LiveStrategyDecision::Exit
                        | crate::LiveStrategyDecision::Hold
                        | crate::LiveStrategyDecision::Rebalance
                ))
                || !self
                    .should_report_decision(
                        &signal.symbol,
                        &profile.profile_id,
                        decision,
                        update.event_time_ms,
                    )
                    .await
            {
                continue;
            }
            let priority_callback = matches!(
                decision,
                crate::LiveStrategyDecision::Enter
                    | crate::LiveStrategyDecision::Exit
                    | crate::LiveStrategyDecision::Rebalance
            );
            let _callback_slot = if priority_callback {
                Some(
                    Arc::clone(&self.entry_callbacks)
                        .acquire_owned()
                        .await
                        .context("entry callback semaphore closed")?,
                )
            } else {
                match Arc::clone(&self.feedback_callbacks).try_acquire_owned() {
                    Ok(slot) => Some(slot),
                    Err(_) => {
                        self.report_worker_diagnostic(
                            &update,
                            Some(&profile),
                            "Decision callback capacity is full; worker skipped this update".into(),
                        )
                        .await?;
                        continue;
                    }
                }
            };
            let report = crate::LiveStrategyDecisionReport {
                contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                event_id: String::new(),
                event_identity_version: 0,
                episode_id: String::new(),
                strategy: self.config.strategy,
                symbol: signal.symbol.clone(),
                profile_id: profile.profile_id.clone(),
                profile_version: profile.version,
                parameter_hash: profile.profile_id.clone(),
                event_time_ms: update.event_time_ms,
                decision,
                reason: (decision == crate::LiveStrategyDecision::Reject).then(|| {
                    if missing_entry_decision {
                        return "Entry evaluator returned neither a decision nor an error".into();
                    }
                    let mut input = crate::StrategySignal::entry(&signal, &profile.parameters);
                    input.walk_forward_evidence = walk_forward_evidence.clone();
                    self.config
                        .strategy
                        .entry_rejection_reason(&input)
                        .unwrap_or_else(|| {
                            format!(
                                "{} rejected entry: no rule explanation was produced",
                                self.config.strategy.as_str()
                            )
                        })
                }),
                walk_forward_evidence,
                structure_evidence: Some(crate::strategy_structure_evidence(
                    self.config.strategy,
                    &signal,
                )),
                signal,
                dated_carry_scan: None,
                dated_carry_candidate: None,
                dated_carry_settlement: None,
            };
            let mut report = report;
            apply_structure_policy_binding_to_signal(
                &mut report.signal,
                self.config.strategy,
                &evaluation_profile,
                if has_open_position {
                    None
                } else {
                    structure_policy_binding
                        .as_ref()
                        .map(|(reference, opportunity, _)| (reference, opportunity))
                },
            );
            apply_live_worker_identity_to_report(&mut report, &identity);
            record_strategy_evaluation_gate(&mut report);
            let callback_stage = if priority_callback {
                "AutoTrader entry/position callback"
            } else {
                "AutoTrader rejection/hold callback"
            };
            let report_symbol = report.symbol.clone();
            let report_profile_id = report.profile_id.clone();
            let callback = live_insight_step(
                callback_stage,
                Duration::from_secs(3),
                self.report_decision(report),
            )
            .await;
            match callback {
                Ok(()) => {}
                Err(error) => {
                    self.record_decision_report_failure(&report_symbol, &report_profile_id)
                        .await;
                    self.metrics
                        .record_decision_report(update.event_time_ms, false);
                    if let Err(diagnostic_error) = self
                        .report_worker_diagnostic(
                            &update,
                            Some(&profile),
                            format!("AutoTrader rejected or did not receive the decision report: {error:#}"),
                        )
                        .await
                    {
                        eprintln!(
                            "WARN {} could not report decision callback failure: {diagnostic_error:#}",
                            self.config.strategy.as_str()
                        );
                    }
                    return Err(error);
                }
            }
            self.record_reported_decision(
                &report_symbol,
                &report_profile_id,
                decision,
                update.event_time_ms,
            )
            .await;
            self.decision_report_failures
                .write()
                .await
                .remove(&(report_symbol.clone(), report_profile_id.clone()));
            self.metrics
                .record_decision_report(update.event_time_ms, true);
        }
        Ok(())
    }

    async fn evaluate_dated_carry_update(
        &self,
        update: crate::StrategyInsightUpdate,
    ) -> anyhow::Result<()> {
        let source_identity =
            crate::LiveStrategyEventIdentity::from_source_event_id(&update.event_id);
        if self.config.strategy != Strategy::DatedCarry
            || live_update_is_stale(self.now_ms(), update.event_time_ms, 120_000)
            || !self
                .remember_insight_event(
                    &format!("dated-carry:{}", update.event_id),
                    &update.event_id,
                )
                .await
        {
            return Ok(());
        }
        if let Some(scan) = update.dated_carry_scan {
            let signal = carry_placeholder_signal("BTCUSDT", update.event_time_ms, None);
            let mut report = crate::LiveStrategyDecisionReport {
                contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                event_id: source_identity.event_id.clone(),
                event_identity_version: source_identity.schema_version,
                episode_id: source_identity.episode_id.clone(),
                strategy: Strategy::DatedCarry,
                symbol: signal.symbol.clone(),
                profile_id: String::new(),
                profile_version: 0,
                parameter_hash: String::new(),
                event_time_ms: scan.emitted_at_ms,
                decision: crate::LiveStrategyDecision::Hold,
                reason: scan.last_error.clone(),
                walk_forward_evidence: None,
                structure_evidence: None,
                signal,
                dated_carry_scan: Some(scan),
                dated_carry_candidate: None,
                dated_carry_settlement: None,
            };
            apply_live_worker_identity_to_report(&mut report, &source_identity);
            return self.report_dated_carry_decision(report).await;
        }
        if let Some(candidate) = update.dated_carry_candidate {
            let profile_symbol = candidate.spot_symbol.replace("USDT", "-USDT");
            let profile_set = self.profiles.read().await.clone();
            let Some(profile_set) = profile_set.filter(|set| set.enabled) else {
                return Ok(());
            };
            let episode_reset_generations = profile_set.episode_reset_generations.clone();
            let Some(profile) = profile_set
                .profiles
                .into_iter()
                .find(|profile| profile.profile_symbol == profile_symbol)
            else {
                return Ok(());
            };
            let eval_profile = evaluation_profile(&profile, Strategy::DatedCarry);
            let request = crate::LiveEvaluationRequest {
                contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                request_id: format!("{}:{}:entry", update.event_id, profile.profile_id),
                strategy: Strategy::DatedCarry,
                symbol: candidate.spot_symbol.clone(),
                profile: eval_profile.clone(),
                input: crate::LiveEvaluationInput::DatedCarryEntry {
                    emitted_at_ms: update.event_time_ms,
                    evaluated_at_ms: self.now_ms(),
                    candidate: candidate.clone(),
                },
            };
            let decision = self
                .evaluate(&serde_json::to_vec(&request)?)
                .await?
                .decision
                .unwrap_or(crate::LiveStrategyDecision::Reject);
            let signal = carry_placeholder_signal(
                &candidate.spot_symbol,
                update.event_time_ms,
                Some(&eval_profile),
            );
            let candidate_state_key =
                format!("{}:{}", candidate.future_symbol, candidate.expiry_ms);
            let identity = crate::LiveStrategyEventIdentity::for_thesis_with_reset_generation(
                &update.event_id,
                Strategy::DatedCarry,
                &candidate.spot_symbol,
                &profile.profile_id,
                "carry",
                Some(&candidate_state_key),
                live_episode_reset_generation(
                    &episode_reset_generations,
                    &candidate.spot_symbol,
                    &profile.profile_id,
                ),
            );
            let mut report = crate::LiveStrategyDecisionReport {
                contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                event_id: identity.event_id.clone(),
                event_identity_version: identity.schema_version,
                episode_id: identity.episode_id.clone(),
                strategy: Strategy::DatedCarry,
                symbol: candidate.spot_symbol.clone(),
                profile_id: profile.profile_id.clone(),
                profile_version: profile.version,
                parameter_hash: profile.profile_id.clone(),
                event_time_ms: update.event_time_ms,
                decision,
                reason: None,
                walk_forward_evidence: None,
                structure_evidence: None,
                signal,
                dated_carry_scan: None,
                dated_carry_candidate: Some(candidate),
                dated_carry_settlement: None,
            };
            apply_live_worker_identity_to_report(&mut report, &identity);
            return self.report_dated_carry_decision(report).await;
        }
        if let Some(settlement) = update.dated_carry_settlement {
            let profile_symbol = settlement.spot_symbol.replace("USDT", "-USDT");
            let profile_set = self.profiles.read().await.clone();
            let Some(profile_set) = profile_set else {
                return Ok(());
            };
            let episode_reset_generations = profile_set.episode_reset_generations.clone();
            let Some(profile) = profile_set
                .profiles
                .into_iter()
                .find(|profile| profile.profile_symbol == profile_symbol)
            else {
                return Ok(());
            };
            let eval_profile = evaluation_profile(&profile, Strategy::DatedCarry);
            let request = crate::LiveEvaluationRequest {
                contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                request_id: format!("{}:{}:settlement", update.event_id, profile.profile_id),
                strategy: Strategy::DatedCarry,
                symbol: settlement.spot_symbol.clone(),
                profile: eval_profile.clone(),
                input: crate::LiveEvaluationInput::Settlement {
                    emitted_at_ms: settlement.emitted_at_ms,
                    evaluated_at_ms: self.now_ms(),
                    spot_symbol: settlement.spot_symbol.clone(),
                    future_symbol: settlement.future_symbol.clone(),
                    expiry_ms: settlement.expiry_ms,
                    spot_exit_twap: settlement.spot_exit_twap,
                    settlement_price: settlement.settlement_price,
                    settlement_source: Some(settlement.settlement_source),
                },
            };
            let decision = self
                .evaluate(&serde_json::to_vec(&request)?)
                .await?
                .decision
                .unwrap_or(crate::LiveStrategyDecision::Hold);
            if decision != crate::LiveStrategyDecision::Exit {
                return Ok(());
            }
            let signal = carry_placeholder_signal(
                &settlement.spot_symbol,
                update.event_time_ms,
                Some(&eval_profile),
            );
            let settlement_state_key =
                format!("{}:{}", settlement.future_symbol, settlement.expiry_ms);
            let identity = crate::LiveStrategyEventIdentity::for_thesis_with_reset_generation(
                &update.event_id,
                Strategy::DatedCarry,
                &settlement.spot_symbol,
                &profile.profile_id,
                "carry",
                Some(&settlement_state_key),
                live_episode_reset_generation(
                    &episode_reset_generations,
                    &settlement.spot_symbol,
                    &profile.profile_id,
                ),
            );
            let mut report = crate::LiveStrategyDecisionReport {
                contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                event_id: identity.event_id.clone(),
                event_identity_version: identity.schema_version,
                episode_id: identity.episode_id.clone(),
                strategy: Strategy::DatedCarry,
                symbol: settlement.spot_symbol.clone(),
                profile_id: profile.profile_id.clone(),
                profile_version: profile.version,
                parameter_hash: profile.profile_id.clone(),
                event_time_ms: update.event_time_ms,
                decision,
                reason: None,
                walk_forward_evidence: None,
                structure_evidence: None,
                signal,
                dated_carry_scan: None,
                dated_carry_candidate: None,
                dated_carry_settlement: Some(settlement),
            };
            apply_live_worker_identity_to_report(&mut report, &identity);
            return self.report_dated_carry_decision(report).await;
        }
        Ok(())
    }

    async fn report_dated_carry_decision(
        &self,
        report: crate::LiveStrategyDecisionReport,
    ) -> anyhow::Result<()> {
        let event_time_ms = report.event_time_ms;
        let symbol = report.symbol.clone();
        match self.report_decision(report).await {
            Ok(()) => self.metrics.record_decision_report(event_time_ms, true),
            Err(error) => {
                self.metrics.record_decision_report(event_time_ms, false);
                return Err(error).context(format!(
                    "AutoTrader dated-carry socket report failed for {symbol}"
                ));
            }
        }
        Ok(())
    }

    async fn evaluate_daily_snapshot(
        &self,
        update: crate::StrategyInsightUpdate,
        snapshot: crate::daily::DailyStrategySnapshot,
    ) -> anyhow::Result<()> {
        let Some(profile_set) = self.profiles.read().await.clone().filter(|set| set.enabled) else {
            return Ok(());
        };
        let structure_policies = profile_set.structure_policies.clone();
        let episode_reset_generations = profile_set.episode_reset_generations.clone();
        let open_positions = profile_set.open_positions;
        let signals = snapshot
            .generated_signals
            .iter()
            .filter(|signal| signal.strategy.as_deref() == Some(self.config.strategy.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        let mut symbols = signals
            .iter()
            .map(|signal| signal.symbol.clone())
            .collect::<std::collections::BTreeSet<_>>();
        symbols.extend(
            open_positions
                .iter()
                .map(|position| position.symbol.clone()),
        );
        for symbol in symbols {
            let open_position = open_positions
                .iter()
                .find(|position| position.symbol == symbol);
            let source_signal = signals
                .iter()
                .find(|signal| signal.symbol == symbol)
                .cloned();
            let profile_symbol = open_position
                .map(|position| position.profile_symbol.clone())
                .or_else(|| {
                    source_signal.as_ref().and_then(|signal| {
                        signal
                            .strategy_decision
                            .as_ref()
                            .and_then(|decision| {
                                decision
                                    .get("learning_profile_symbol")
                                    .or_else(|| decision.get("scout_parameter_profile_symbol"))
                            })
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                })
                .unwrap_or_else(|| symbol.clone());
            let mut profile_candidates = self
                .profiles
                .read()
                .await
                .clone()
                .filter(|set| set.enabled)
                .map(|set| {
                    set.profiles
                        .into_iter()
                        .filter(|profile| profile.profile_symbol == profile_symbol)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if let Some(open_position) = open_position {
                profile_candidates.retain(|profile| profile.profile_id == open_position.profile_id);
            } else if let Some(parameters) = source_signal
                .as_ref()
                .and_then(|signal| signal.strategy_decision.as_ref())
                .and_then(|decision| decision.get("strategy_parameters"))
                .cloned()
                .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
            {
                profile_candidates.retain(|profile| profile.parameters == parameters);
            }
            let signal_template = source_signal.or_else(|| {
                open_position.map(|_| crate::StrategyMarketSignal {
                    symbol: symbol.clone(),
                    timestamp: snapshot.as_of_ms,
                    stale: false,
                    strategy: Some(self.config.strategy.as_str().to_owned()),
                    candle_reversals: Vec::new(),
                    continuations: Vec::new(),
                    ..Default::default()
                })
            });
            let Some(signal_template) = signal_template else {
                continue;
            };
            for profile in profile_candidates {
                let mut signal = signal_template.clone();
                let is_open = open_positions.iter().any(|position| {
                    position.symbol == symbol && position.profile_id == profile.profile_id
                });
                let daily_features = signal
                    .strategy_decision
                    .as_ref()
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok());
                let walk_forward_evidence = if is_open {
                    None
                } else {
                    walk_forward_evidence_for_signal(&profile, &signal)
                };
                signal.timestamp = update.event_time_ms;
                signal.strategy = Some(self.config.strategy.as_str().to_owned());
                signal.strategy_candidate = true;
                let mut decision_data = signal
                    .strategy_decision
                    .take()
                    .unwrap_or_else(|| serde_json::json!({}));
                if !decision_data.is_object() {
                    decision_data = serde_json::json!({});
                }
                decision_data["strategy"] = serde_json::json!(self.config.strategy.as_str());
                decision_data["strategy_parameters"] = serde_json::to_value(&profile.parameters)?;
                decision_data["learning_profile_id"] = serde_json::json!(profile.profile_id);
                decision_data["learning_profile_symbol"] =
                    serde_json::json!(profile.profile_symbol);
                decision_data["learning_profile_version"] = serde_json::json!(profile.version);
                if let Some(evidence) = walk_forward_evidence.as_ref() {
                    decision_data["strategy_walk_forward"] = serde_json::to_value(evidence)?;
                }
                signal.strategy_decision = Some(decision_data);
                let identity = live_thesis_event_identity_with_reset_generation(
                    &update.event_id,
                    self.config.strategy,
                    &signal,
                    &profile,
                    signal
                        .market_state
                        .as_ref()
                        .map(|state| state.profile_key.as_str()),
                    live_episode_reset_generation(
                        &episode_reset_generations,
                        &signal.symbol,
                        &profile.profile_id,
                    ),
                );
                apply_identity_to_signal(&mut signal, &identity);
                let input = if is_open {
                    crate::LiveEvaluationInput::OpenPosition {
                        position: crate::LivePositionContext {
                            is_open: true,
                            strategy_enabled: true,
                            signal_active: snapshot
                                .signal_active(self.config.strategy.as_str(), &symbol),
                            rebalance_required: snapshot.strategy_rebalance_required(
                                self.config.strategy.as_str(),
                                &symbol,
                                signal.strategy_decision.as_ref(),
                            ),
                            daily_features,
                        },
                    }
                } else {
                    let structure_policy_binding = live_structure_policy_binding(
                        &structure_policies,
                        &profile,
                        self.config.strategy,
                        &signal,
                    );
                    crate::LiveEvaluationInput::Entry {
                        signal: signal.clone(),
                        daily_features,
                        walk_forward_evidence: walk_forward_evidence.clone(),
                        structure_policy_reference: structure_policy_binding
                            .as_ref()
                            .map(|(reference, _, _)| reference.clone()),
                        structure_policy_opportunity: structure_policy_binding
                            .as_ref()
                            .map(|(_, attribution, _)| attribution.clone()),
                    }
                };
                let request = crate::LiveEvaluationRequest {
                    contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                    request_id: format!(
                        "{}:{}:{}:{}",
                        update.event_id,
                        self.config.strategy.as_str(),
                        profile.profile_id,
                        if is_open { "position" } else { "entry" }
                    ),
                    strategy: self.config.strategy,
                    symbol: symbol.clone(),
                    profile: profile.clone(),
                    input,
                };
                let decision = self
                    .evaluate(&serde_json::to_vec(&request)?)
                    .await?
                    .decision
                    .unwrap_or(crate::LiveStrategyDecision::Hold);
                if (is_open
                    && !matches!(
                        decision,
                        crate::LiveStrategyDecision::Exit
                            | crate::LiveStrategyDecision::Hold
                            | crate::LiveStrategyDecision::Rebalance
                    ))
                    || !self
                        .should_report_decision(
                            &symbol,
                            &profile.profile_id,
                            decision,
                            update.event_time_ms,
                        )
                        .await
                {
                    continue;
                }
                let mut report = crate::LiveStrategyDecisionReport {
                    contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                    event_id: identity.event_id.clone(),
                    event_identity_version: identity.schema_version,
                    episode_id: identity.episode_id.clone(),
                    strategy: self.config.strategy,
                    symbol: symbol.clone(),
                    profile_id: profile.profile_id.clone(),
                    profile_version: profile.version,
                    parameter_hash: profile.profile_id.clone(),
                    event_time_ms: update.event_time_ms,
                    decision,
                    reason: None,
                    walk_forward_evidence,
                    structure_evidence: Some(crate::strategy_structure_evidence(
                        self.config.strategy,
                        &signal,
                    )),
                    signal,
                    dated_carry_scan: None,
                    dated_carry_candidate: None,
                    dated_carry_settlement: None,
                };
                if let LiveEvaluationInput::Entry {
                    signal: _,
                    structure_policy_reference,
                    structure_policy_opportunity,
                    ..
                } = &request.input
                {
                    let binding = structure_policy_reference
                        .as_ref()
                        .zip(structure_policy_opportunity.as_ref());
                    apply_structure_policy_binding_to_signal(
                        &mut report.signal,
                        self.config.strategy,
                        &profile,
                        binding,
                    );
                }
                apply_live_worker_identity_to_report(&mut report, &identity);
                let report_time_ms = report.event_time_ms;
                match self.report_decision(report).await {
                    Ok(()) => self.metrics.record_decision_report(report_time_ms, true),
                    Err(error) => {
                        self.metrics.record_decision_report(report_time_ms, false);
                        return Err(error).with_context(|| {
                            format!("AutoTrader daily decision socket report failed for {symbol}")
                        });
                    }
                }
            }
        }
        Ok(())
    }

    async fn remember_insight_event(&self, key: &str, event_id: &str) -> bool {
        let mut seen = self.last_insight_events.write().await;
        if seen.get(key).is_some_and(|previous| previous == event_id) {
            return false;
        }
        if seen.len() >= LIVE_WORKER_CACHE_CAPACITY && !seen.contains_key(key) {
            if let Some(oldest) = seen.keys().next().cloned() {
                seen.remove(&oldest);
            }
        }
        seen.insert(key.to_owned(), event_id.to_owned());
        true
    }

    async fn should_report_decision(
        &self,
        symbol: &str,
        profile_id: &str,
        decision: crate::LiveStrategyDecision,
        timestamp_ms: u64,
    ) -> bool {
        let key = (symbol.to_owned(), profile_id.to_owned());
        {
            let mut failures = self.decision_report_failures.write().await;
            failures.retain(|_, failed_at| failed_at.elapsed() < Duration::from_secs(10 * 60));
            if failures
                .get(&key)
                .is_some_and(|failed_at| failed_at.elapsed() < DECISION_REPORT_FAILURE_RETRY_AFTER)
            {
                return false;
            }
            failures.remove(&key);
        }
        let mut cache = self.last_reported_decisions.write().await;
        cache.retain(|_, (_, timestamp)| timestamp_ms.saturating_sub(*timestamp) <= 10 * 60_000);
        let previous = cache.get(&key).copied();
        let interval_ms = match decision {
            crate::LiveStrategyDecision::Enter
            | crate::LiveStrategyDecision::Exit
            | crate::LiveStrategyDecision::Rebalance => 5_000,
            // Refresh every rejection so the dashboard reflects each fresh
            // evaluation instead of displaying a stale blocker for five minutes.
            crate::LiveStrategyDecision::Reject => 0,
            crate::LiveStrategyDecision::Hold => 30_000,
        };
        let should_report = previous.is_none_or(|(previous_decision, previous_at)| {
            previous_decision != decision || timestamp_ms.saturating_sub(previous_at) >= interval_ms
        });
        should_report
    }

    async fn record_reported_decision(
        &self,
        symbol: &str,
        profile_id: &str,
        decision: crate::LiveStrategyDecision,
        timestamp_ms: u64,
    ) {
        let key = (symbol.to_owned(), profile_id.to_owned());
        let mut cache = self.last_reported_decisions.write().await;
        cache.retain(|_, (_, timestamp)| timestamp_ms.saturating_sub(*timestamp) <= 10 * 60_000);
        if cache.len() >= LIVE_WORKER_CACHE_CAPACITY && !cache.contains_key(&key) {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, (_, timestamp))| *timestamp)
                .map(|(key, _)| key.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(key, (decision, timestamp_ms));
    }

    async fn record_decision_report_failure(&self, symbol: &str, profile_id: &str) {
        let key = (symbol.to_owned(), profile_id.to_owned());
        let mut failures = self.decision_report_failures.write().await;
        if failures.len() >= LIVE_WORKER_CACHE_CAPACITY && !failures.contains_key(&key) {
            if let Some(oldest) = failures
                .iter()
                .min_by_key(|(_, failed_at)| **failed_at)
                .map(|(key, _)| key.clone())
            {
                failures.remove(&oldest);
            }
        }
        failures.insert(key, Instant::now());
    }

    async fn evaluate(&self, bytes: &[u8]) -> anyhow::Result<LiveEvaluationResponse> {
        self.metrics.begin();
        let started = std::time::Instant::now();
        let result = self.evaluate_inner(bytes).await;
        self.metrics.finish(
            started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            result
                .as_ref()
                .err()
                .map(|error| WorkerMetrics::classify_error(&error.to_string())),
        );
        result
    }

    async fn evaluate_inner(&self, bytes: &[u8]) -> anyhow::Result<LiveEvaluationResponse> {
        if bytes.len() > self.config.max_payload_bytes {
            bail!("live evaluation exceeds configured payload limit");
        }
        let _permit = Arc::clone(&self.in_flight)
            .try_acquire_owned()
            .map_err(|_| anyhow::anyhow!("live worker is at its configured in-flight limit"))?;
        let request: LiveEvaluationRequest =
            serde_json::from_slice(bytes).context("invalid live evaluation request")?;
        let mut response = LiveEvaluationResponse {
            contract_version: LIVE_EVALUATION_CONTRACT_VERSION,
            request_id: request.request_id.clone(),
            strategy: request.strategy,
            symbol: request.symbol.clone(),
            profile_id: request.profile.profile_id.clone(),
            profile_symbol: request.profile.profile_symbol.clone(),
            profile_version: request.profile.version,
            decision: None,
            error: None,
        };
        let active_structure_policies = self
            .profiles
            .read()
            .await
            .as_ref()
            .filter(|profile_set| profile_set.strategy == request.strategy)
            .map(|profile_set| profile_set.structure_policies.clone())
            .unwrap_or_default();
        match evaluate_request(&request, self.config.strategy, &active_structure_policies) {
            Ok(decision) => response.decision = Some(decision),
            Err(error) => response.error = Some(error),
        }
        Ok(response)
    }
}

pub fn record_strategy_evaluation_gate(report: &mut crate::LiveStrategyDecisionReport) {
    use crate::{GateEvaluationOutcome as Outcome, GateEvaluationRecord};

    let (outcome, terminal, reason_code) = match report.decision {
        crate::LiveStrategyDecision::Enter => (Outcome::Passed, false, None),
        crate::LiveStrategyDecision::Reject => {
            (Outcome::Failed, true, Some("strategy_rejected".to_owned()))
        }
        crate::LiveStrategyDecision::Hold
        | crate::LiveStrategyDecision::Exit
        | crate::LiveStrategyDecision::Rebalance => (Outcome::NotApplicable, false, None),
    };
    let mut gates = vec![GateEvaluationRecord {
        schema_version: 1,
        opportunity_id: report
            .signal
            .strategy_decision
            .as_ref()
            .and_then(|metadata| {
                metadata
                    .get("canonical_opportunity_id")
                    .or_else(|| metadata.get("opportunity_id"))
            })
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 256)
            .map(str::to_owned),
        decision_id: report.event_id.clone(),
        attempt_id: report.event_id.clone(),
        strategy_id: report.strategy.as_str().to_owned(),
        configuration_version: Some(report.profile_version),
        configuration_hash: (!report.parameter_hash.is_empty())
            .then(|| report.parameter_hash.clone()),
        gate_id: format!("strategy_evaluator:{}", report.strategy.as_str()),
        gate_label: format!("{} strategy evaluator", report.strategy.as_str()),
        parent_stage: "strategy_evaluation".to_owned(),
        sequence: 0,
        outcome,
        observed_value: Some(
            serde_json::to_value(report.decision).unwrap_or(serde_json::Value::Null),
        ),
        threshold: None,
        reason_code,
        event_timestamp_ms: report.event_time_ms,
        // When source-backed predicate measurements are attached below, the
        // first failed predicate is the terminal gate. Keep the evaluator
        // outcome as a separate non-terminal record in that case.
        terminal: terminal,
    }];
    let parameters = report
        .signal
        .strategy_decision
        .as_ref()
        .and_then(|metadata| metadata.get("strategy_parameters"))
        .cloned()
        .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
        .unwrap_or_default();
    let input = crate::StrategySignal::entry(&report.signal, &parameters);
    let measurements = report.strategy.entry_rejection_gate_measurements(&input);
    let first_failed_predicate = (report.decision == crate::LiveStrategyDecision::Reject)
        .then(|| {
            measurements
                .iter()
                .position(|measurement| measurement.status == "failed")
        })
        .flatten();
    if first_failed_predicate.is_some() {
        gates[0].terminal = false;
        gates[0].reason_code = Some("strategy_rejected_at_predicate".to_owned());
    }
    let opportunity_id = gates[0].opportunity_id.clone();
    for (index, measurement) in measurements.iter().enumerate() {
        let (outcome, reason_code) = match measurement.status.as_str() {
            "passed" => (Outcome::Passed, None),
            "failed" => (
                Outcome::Failed,
                Some(format!("{}_failed", measurement.gate_id)),
            ),
            _ => (
                Outcome::Deferred,
                Some("predicate_input_unavailable".to_owned()),
            ),
        };
        gates.push(GateEvaluationRecord {
            schema_version: 1,
            opportunity_id: opportunity_id.clone(),
            decision_id: report.event_id.clone(),
            attempt_id: report.event_id.clone(),
            strategy_id: report.strategy.as_str().to_owned(),
            configuration_version: Some(report.profile_version),
            configuration_hash: (!report.parameter_hash.is_empty())
                .then(|| report.parameter_hash.clone()),
            gate_id: format!(
                "strategy_predicate:{}:{}",
                report.strategy.as_str(),
                measurement.gate_id
            ),
            gate_label: measurement.gate_id.replace('_', " "),
            parent_stage: "strategy_evaluation_predicate".to_owned(),
            sequence: u16::try_from(index + 1).unwrap_or(u16::MAX),
            outcome,
            observed_value: measurement.observed.map(serde_json::Value::from),
            threshold: Some(serde_json::json!({
                "operator": measurement.operator,
                "value": measurement.required,
                "unit": measurement.unit,
            })),
            reason_code,
            event_timestamp_ms: report.event_time_ms,
            terminal: report.decision == crate::LiveStrategyDecision::Reject
                && Some(index) == first_failed_predicate,
        });
    }
    gates.truncate(64);
    let metadata = report
        .signal
        .strategy_decision
        .get_or_insert_with(|| serde_json::json!({}));
    if let Some(object) = metadata.as_object_mut() {
        object.insert(
            "canonical_gate_evaluations".to_owned(),
            serde_json::to_value(gates).unwrap_or_else(|_| serde_json::json!([])),
        );
    }
}

#[cfg(test)]
mod canonical_gate_evidence_tests {
    use super::*;

    #[test]
    fn strategy_boundary_record_preserves_identity_and_actual_terminal_outcome() {
        let mut report = crate::LiveStrategyDecisionReport {
            contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: "strategy-insight:v1:decision-17".into(),
            event_identity_version: 1,
            episode_id: "strategy-episode:v1:opportunity-8".into(),
            strategy: Strategy::LiveMomentum,
            symbol: "BTC-USDT".into(),
            profile_id: "profile-1".into(),
            profile_version: 7,
            parameter_hash: "sha256:profile-1".into(),
            event_time_ms: 1234,
            decision: crate::LiveStrategyDecision::Reject,
            reason: Some("actual evaluator rejection".into()),
            walk_forward_evidence: None,
            signal: crate::StrategyMarketSignal::default(),
            structure_evidence: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        record_strategy_evaluation_gate(&mut report);
        let gate =
            &report.signal.strategy_decision.as_ref().unwrap()["canonical_gate_evaluations"][0];
        assert_eq!(gate["schemaVersion"], 1);
        assert_eq!(gate["opportunityId"], report.episode_id);
        assert_eq!(gate["decisionId"], report.event_id);
        assert_eq!(gate["attemptId"], report.event_id);
        assert_eq!(gate["strategyId"], "live-momentum");
        assert_eq!(gate["configurationVersion"], 7);
        assert_eq!(gate["gateId"], "strategy_evaluator:live-momentum");
        assert_eq!(gate["outcome"], "failed");
        assert_eq!(gate["terminal"], true);
        assert_eq!(gate["eventTimestampMs"], 1234);
        assert!(gate["threshold"].is_null());
    }

    #[test]
    fn trade_flow_predicate_records_exact_observation_and_threshold_for_pass_and_reject() {
        let report_for = |decision, flow, momentum| crate::LiveStrategyDecisionReport {
            contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: "strategy-insight:v1:trade-flow-17".into(),
            event_identity_version: 1,
            episode_id: "strategy-episode:v1:trade-flow-8".into(),
            strategy: Strategy::LiveTradeFlow,
            symbol: "BTC-USDT".into(),
            profile_id: "flow-profile".into(),
            profile_version: 9,
            parameter_hash: "sha256:flow-profile".into(),
            event_time_ms: 1234,
            decision,
            reason: None,
            walk_forward_evidence: None,
            structure_evidence: None,
            signal: crate::StrategyMarketSignal {
                symbol: "BTC-USDT".into(),
                direction: "bullish".into(),
                strength: 0.8,
                timestamp: 1200,
                components: crate::SignalComponents {
                    trade_flow_imbalance: Some(flow),
                    momentum_10s_percent: Some(momentum),
                    ..Default::default()
                },
                strategy_decision: Some(serde_json::json!({
                    "canonical_opportunity_id": "opportunity:v1:flow-8",
                    "strategy_parameters": { "minimum_flow_imbalance": 0.3 }
                })),
                market_regime: Some("range".into()),
                ..Default::default()
            },
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };

        let mut rejected = report_for(crate::LiveStrategyDecision::Reject, 0.2, -0.01);
        record_strategy_evaluation_gate(&mut rejected);
        let rejected_gates =
            rejected.signal.strategy_decision.as_ref().unwrap()["canonical_gate_evaluations"]
                .as_array()
                .unwrap();
        let rejected_predicate = rejected_gates
            .iter()
            .find(|gate| {
                gate["gateId"] == "strategy_predicate:live-trade-flow:trade_flow_imbalance_floor"
            })
            .unwrap();
        assert_eq!(rejected_predicate["decisionId"], rejected.event_id);
        assert_eq!(rejected_predicate["opportunityId"], "opportunity:v1:flow-8");
        assert_eq!(rejected_predicate["outcome"], "failed");
        assert_eq!(rejected_predicate["observedValue"], 0.2);
        assert_eq!(
            rejected_predicate["threshold"],
            serde_json::json!({ "operator": ">=", "value": 0.3, "unit": "ratio" })
        );
        assert_eq!(rejected_predicate["terminal"], true);
        assert_eq!(rejected_gates[0]["terminal"], false);

        let mut passed = report_for(crate::LiveStrategyDecision::Enter, 0.5, 0.01);
        record_strategy_evaluation_gate(&mut passed);
        let passed_gates =
            passed.signal.strategy_decision.as_ref().unwrap()["canonical_gate_evaluations"]
                .as_array()
                .unwrap();
        let passed_predicate = passed_gates
            .iter()
            .find(|gate| {
                gate["gateId"] == "strategy_predicate:live-trade-flow:trade_flow_imbalance_floor"
            })
            .unwrap();
        assert_eq!(passed_predicate["outcome"], "passed");
        assert_eq!(passed_predicate["observedValue"], 0.5);
        assert_eq!(passed_predicate["terminal"], false);
        assert_eq!(passed_gates[0]["outcome"], "passed");
    }
}

fn invalid(code: LiveEvaluationErrorCode, message: impl Into<String>) -> LiveEvaluationError {
    LiveEvaluationError {
        code,
        message: message.into(),
    }
}

const LIVE_STRUCTURE_POLICY_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1_000;
const LIVE_STRUCTURE_POLICY_CLOCK_SKEW_MS: u64 = 5 * 60 * 1_000;

fn live_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or_default()
}

fn normalized_policy_direction(value: &str) -> Option<&'static str> {
    match value {
        "long" | "bullish" => Some("bullish"),
        "short" | "bearish" => Some("bearish"),
        "neutral" => Some("neutral"),
        _ => None,
    }
}

fn live_structure_policy_bindings(
    policies: &[crate::LearnedStructurePolicy],
    profile: &crate::LiveStrategyProfile,
    strategy: Strategy,
    signal: &crate::StrategyMarketSignal,
) -> Vec<(
    crate::StructurePolicyReference,
    crate::StructureAttribution,
    crate::StructurePolicyAction,
)> {
    live_structure_policy_bindings_at(policies, profile, strategy, signal, live_now_ms())
}

fn live_structure_policy_bindings_at(
    policies: &[crate::LearnedStructurePolicy],
    profile: &crate::LiveStrategyProfile,
    strategy: Strategy,
    signal: &crate::StrategyMarketSignal,
    now_ms: u64,
) -> Vec<(
    crate::StructurePolicyReference,
    crate::StructureAttribution,
    crate::StructurePolicyAction,
)> {
    let mut bindings = Vec::new();
    for policy in policies {
        let event_age_valid = policy.as_of_ms
            <= signal
                .timestamp
                .saturating_add(LIVE_STRUCTURE_POLICY_CLOCK_SKEW_MS)
            && signal.timestamp.saturating_sub(policy.as_of_ms) <= LIVE_STRUCTURE_POLICY_MAX_AGE_MS;
        let wall_age_valid = policy.as_of_ms
            <= now_ms.saturating_add(LIVE_STRUCTURE_POLICY_CLOCK_SKEW_MS)
            && now_ms.saturating_sub(policy.as_of_ms) <= LIVE_STRUCTURE_POLICY_MAX_AGE_MS;
        if !event_age_valid
            || !wall_age_valid
            || !policy.is_publishable()
            || policy.symbol != signal.symbol
            || policy.strategy != strategy.as_str()
            || policy.profile_id != profile.profile_id
            || policy.profile_version != profile.version
            || !profile.profile_id.eq(&crate::profile_id(
                &profile.profile_symbol,
                strategy.as_str(),
                &profile.parameters,
            ))
        {
            continue;
        }
        let Some(action) = policy.action.as_ref() else {
            continue;
        };
        if !action.is_valid() || !action.matches_identity(&policy.identity) {
            continue;
        }
        // The live request contains no independent policy horizon. Do not
        // feed a policy's own horizon back into source attribution.
        if policy.horizon_seconds.is_some() {
            continue;
        }
        let policy_direction = match policy.direction.as_deref() {
            Some(direction) => {
                let Some(direction) = normalized_policy_direction(direction) else {
                    continue;
                };
                Some(direction)
            }
            None => None,
        };
        for projection in &signal.candle_reversals {
            if projection
                .observed_at_ms
                .is_none_or(|at| at > signal.timestamp)
                || projection
                    .confirmed_at_ms
                    .is_none_or(|at| at > signal.timestamp)
                || projection
                    .expiry_at_ms
                    .is_none_or(|at| at < signal.timestamp)
            {
                continue;
            }
            let Some(attribution) =
                projection.source_attribution(signal.market_regime.as_deref(), None)
            else {
                continue;
            };
            let Some(context) = attribution.context.as_ref() else {
                continue;
            };
            let Some(source_direction) = context
                .direction
                .as_deref()
                .and_then(normalized_policy_direction)
            else {
                continue;
            };
            let Some(signal_direction) = normalized_policy_direction(&signal.direction) else {
                continue;
            };
            let source_scope = context.policy_scope();
            if !attribution.is_valid()
                || !attribution.has_verified_parameters()
                || source_direction != signal_direction
                || policy_direction.is_some_and(|direction| direction != source_direction)
                || policy.market_regime.as_deref() != context.market_regime.as_deref()
                || policy.timeframe.as_deref() != context.timeframe.as_deref()
                || policy.horizon_seconds != context.horizon_seconds
                || policy.identity.catalogue_id != attribution.catalogue_id
                || policy.identity.detector_id != attribution.detector_id
                || policy.identity.detector_version != attribution.detector_version
                || policy.identity.variant_id != attribution.variant_id
                || policy.identity.parameters_sha256 != attribution.parameters_sha256
                || policy.identity.parameters != attribution.parameters
                || policy.identity.context.as_ref() != Some(&source_scope)
            {
                continue;
            }
            bindings.push((
                crate::StructurePolicyReference {
                    policy_id: policy.policy_id.clone(),
                    policy_version: policy.policy_version,
                    policy_hash: policy.policy_hash.clone(),
                    profile_id: policy.profile_id.clone(),
                    profile_version: policy.profile_version,
                },
                attribution,
                action.clone(),
            ));
        }
    }
    bindings
}

fn live_structure_policy_binding(
    policies: &[crate::LearnedStructurePolicy],
    profile: &crate::LiveStrategyProfile,
    strategy: Strategy,
    signal: &crate::StrategyMarketSignal,
) -> Option<(
    crate::StructurePolicyReference,
    crate::StructureAttribution,
    crate::StructurePolicyAction,
)> {
    let matches = live_structure_policy_bindings(policies, profile, strategy, signal);
    (matches.len() == 1)
        .then(|| matches.into_iter().next())
        .flatten()
}

fn live_structure_policy_request_input(
    policies: &[crate::LearnedStructurePolicy],
    profile: &crate::LiveStrategyProfile,
    strategy: Strategy,
    signal: &crate::StrategyMarketSignal,
    reference: Option<&crate::StructurePolicyReference>,
    opportunity: Option<&crate::StructureAttribution>,
) -> Result<Option<crate::input::ValidatedStructurePolicyInput>, ()> {
    let matches = live_structure_policy_bindings(policies, profile, strategy, signal);
    match (reference, opportunity, matches.as_slice()) {
        (None, None, []) => Ok(None),
        (
            Some(reference),
            Some(opportunity),
            [(expected_reference, expected_opportunity, action)],
        ) if reference == expected_reference && opportunity == expected_opportunity => {
            Ok(Some(crate::input::ValidatedStructurePolicyInput {
                reference: expected_reference.clone(),
                action: action.clone(),
                opportunity: expected_opportunity.clone(),
            }))
        }
        _ => Err(()),
    }
}

fn evaluate_request(
    request: &LiveEvaluationRequest,
    worker_strategy: Strategy,
    active_structure_policies: &[crate::LearnedStructurePolicy],
) -> Result<LiveStrategyDecision, LiveEvaluationError> {
    if request.contract_version != LIVE_EVALUATION_CONTRACT_VERSION {
        return Err(invalid(
            LiveEvaluationErrorCode::UnsupportedVersion,
            format!("unsupported contract version {}", request.contract_version),
        ));
    }
    if request.request_id.trim().is_empty() {
        return Err(invalid(
            LiveEvaluationErrorCode::InvalidRequest,
            "request ID is required",
        ));
    }
    if request.strategy != worker_strategy {
        return Err(invalid(
            LiveEvaluationErrorCode::WrongStrategy,
            format!(
                "request for {} routed to {} worker",
                request.strategy.as_str(),
                worker_strategy.as_str()
            ),
        ));
    }
    if request.symbol.trim().is_empty() {
        return Err(invalid(
            LiveEvaluationErrorCode::InvalidSymbol,
            "symbol is required",
        ));
    }
    if request.profile.profile_id.trim().is_empty()
        || request.profile.profile_symbol.trim().is_empty()
    {
        return Err(invalid(
            LiveEvaluationErrorCode::InvalidProfile,
            "profile ID and profile symbol are required",
        ));
    }
    let specs = crate::parameter_specs(worker_strategy);
    for (key, value) in &request.profile.parameters {
        let Some(spec) = specs.iter().find(|spec| spec.key.as_str() == key) else {
            return Err(invalid(
                LiveEvaluationErrorCode::InvalidParameters,
                format!("unknown parameter {key}"),
            ));
        };
        let step_position = (*value - spec.min) / spec.step;
        if !value.is_finite()
            || *value < spec.min
            || *value > spec.max
            || spec.step <= 0.0
            || (step_position - step_position.round()).abs() > 1e-6
        {
            return Err(invalid(
                LiveEvaluationErrorCode::InvalidParameters,
                format!("parameter {key} is outside its bounds"),
            ));
        }
    }
    let expected_profile_id = crate::profile_id(
        &request.profile.profile_symbol,
        request.strategy.as_str(),
        &request.profile.parameters,
    );
    if request.profile.profile_id != expected_profile_id {
        return Err(invalid(
            LiveEvaluationErrorCode::InvalidProfile,
            "profile ID does not match profile symbol, strategy, and parameters",
        ));
    }

    let parameters = &request.profile.parameters;
    let input = match &request.input {
        LiveEvaluationInput::Entry {
            signal,
            daily_features,
            walk_forward_evidence,
            structure_policy_reference,
            structure_policy_opportunity,
        } => {
            if signal.symbol != request.symbol {
                return Err(invalid(
                    LiveEvaluationErrorCode::InvalidSymbol,
                    "signal symbol does not match request symbol",
                ));
            }
            if signal.strategy.as_deref().and_then(Strategy::from_name) != Some(request.strategy) {
                return Err(invalid(
                    LiveEvaluationErrorCode::WrongStrategy,
                    "signal strategy does not match request strategy",
                ));
            }
            let structure_policy = live_structure_policy_request_input(
                active_structure_policies,
                &request.profile,
                request.strategy,
                signal,
                structure_policy_reference.as_ref(),
                structure_policy_opportunity.as_ref(),
            )
            .map_err(|()| {
                invalid(
                    LiveEvaluationErrorCode::InvalidRequest,
                    "structure policy reference does not match a publishable current opportunity",
                )
            })?;
            let mut input = StrategyInput::entry(signal, parameters);
            input.daily_features = *daily_features;
            input.walk_forward_evidence = walk_forward_evidence.clone();
            input.structure_policy = structure_policy;
            input
        }
        LiveEvaluationInput::OpenPosition { position } => {
            if !position.is_open {
                return Err(invalid(
                    LiveEvaluationErrorCode::InvalidRequest,
                    "open-position evaluation requires an open position",
                ));
            }
            let mut input = StrategyInput::position(
                parameters,
                position.strategy_enabled,
                position.signal_active,
                position.rebalance_required,
            );
            input.daily_features = position.daily_features;
            input
        }
        LiveEvaluationInput::DatedCarryEntry {
            emitted_at_ms,
            evaluated_at_ms,
            candidate,
        } => {
            if request.strategy != Strategy::DatedCarry || candidate.spot_symbol != request.symbol {
                return Err(invalid(
                    LiveEvaluationErrorCode::InvalidSymbol,
                    "dated-carry candidate does not match strategy or symbol",
                ));
            }
            StrategyInput::dated_carry_entry(
                candidate,
                *emitted_at_ms,
                *evaluated_at_ms,
                parameters,
            )
        }
        LiveEvaluationInput::Settlement {
            emitted_at_ms,
            evaluated_at_ms,
            spot_symbol,
            future_symbol,
            expiry_ms,
            spot_exit_twap,
            settlement_price,
            settlement_source,
        } => {
            if request.strategy != Strategy::DatedCarry
                || spot_symbol != &request.symbol
                || future_symbol.trim().is_empty()
            {
                return Err(invalid(
                    LiveEvaluationErrorCode::InvalidSymbol,
                    "settlement does not match dated-carry strategy or request symbol",
                ));
            }
            StrategyInput::dated_carry_settlement(
                *emitted_at_ms,
                *evaluated_at_ms,
                spot_symbol,
                future_symbol,
                *expiry_ms,
                *spot_exit_twap,
                *settlement_price,
                *settlement_source,
                parameters,
            )
        }
    };
    let evaluated = worker_strategy
        .evaluate(&input)
        .map_err(|message| invalid(LiveEvaluationErrorCode::EvaluationFailed, message))?;
    Ok(match evaluated {
        StrategyDecision::Enter => LiveStrategyDecision::Enter,
        StrategyDecision::Hold => LiveStrategyDecision::Hold,
        StrategyDecision::Exit => LiveStrategyDecision::Exit,
        StrategyDecision::Rebalance => LiveStrategyDecision::Rebalance,
        // Scout is a strategy-internal research result, never a live action.
        StrategyDecision::Scout | StrategyDecision::Reject => LiveStrategyDecision::Reject,
    })
}

#[derive(Clone)]
struct Responder(Arc<LiveWorker>);

#[rsocket_rust::async_trait]
impl RSocket for Responder {
    async fn metadata_push(&self, _req: Payload) -> anyhow::Result<()> {
        bail!("live evaluation requires request-response")
    }
    async fn fire_and_forget(&self, _req: Payload) -> anyhow::Result<()> {
        bail!("live evaluation requires correlated request-response")
    }
    async fn request_response(&self, req: Payload) -> anyhow::Result<Option<Payload>> {
        let bytes = req.data().context("live evaluation payload is empty")?;
        if let Ok(socket_request) =
            serde_json::from_slice::<crate::LiveStrategySocketRequest>(bytes.as_ref())
        {
            let socket_response = match socket_request {
                crate::LiveStrategySocketRequest::UpdateProfiles(profile_set) => {
                    let strategy = profile_set.strategy;
                    let set_version = profile_set.set_version;
                    match self.0.apply_profile_set(profile_set).await {
                        Ok(()) => crate::LiveStrategySocketResponse::ProfilesApplied {
                            strategy,
                            set_version,
                        },
                        Err(error) => {
                            self.0.metrics.record_profile_update_failure();
                            crate::LiveStrategySocketResponse::Rejected {
                                status: 422,
                                detail: format!("{error:#}"),
                            }
                        }
                    }
                }
                crate::LiveStrategySocketRequest::ReportDecision(_) => {
                    crate::LiveStrategySocketResponse::Rejected {
                        status: 401,
                        detail: "unauthenticated decision reports are rejected".into(),
                    }
                }
                crate::LiveStrategySocketRequest::AuthenticatedReportDecision(_) => {
                    crate::LiveStrategySocketResponse::Rejected {
                        status: 400,
                        detail: "live workers accept profile updates, not decision reports".into(),
                    }
                }
                crate::LiveStrategySocketRequest::ReportDiagnostic(_) => {
                    crate::LiveStrategySocketResponse::Rejected {
                        status: 400,
                        detail: "live workers cannot accept worker diagnostics".into(),
                    }
                }
            };
            return Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&socket_response)?)
                    .build(),
            ));
        }
        let response = self.0.evaluate(bytes).await?;
        Ok(Some(
            Payload::builder()
                .set_data(serde_json::to_vec(&response)?)
                .build(),
        ))
    }
    fn request_stream(
        &self,
        _req: Payload,
    ) -> Pin<Box<dyn Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
        Box::pin(stream::once(async {
            Err(anyhow::anyhow!("live worker does not stream work"))
        }))
    }
    fn request_channel(
        &self,
        _reqs: Flux<anyhow::Result<Payload>>,
    ) -> Flux<anyhow::Result<Payload>> {
        Box::pin(stream::once(async {
            Err(anyhow::anyhow!("live worker accepts request-response only"))
        }))
    }
}

pub async fn serve_live_worker(config: LiveWorkerConfig) -> anyhow::Result<()> {
    serve_live_worker_inner(config, Arc::new(LiveWorker::new)).await
}

#[cfg(feature = "test-support")]
pub async fn serve_live_worker_with_clock_for_test(
    config: LiveWorkerConfig,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
) -> anyhow::Result<()> {
    serve_live_worker_inner(
        config,
        Arc::new(move |config| LiveWorker::new_with_clock(config, Arc::clone(&clock))),
    )
    .await
}

async fn serve_live_worker_inner(
    config: LiveWorkerConfig,
    make_worker: Arc<dyn Fn(LiveWorkerConfig) -> LiveWorker + Send + Sync>,
) -> anyhow::Result<()> {
    let worker = Arc::new(make_worker(config.clone()));
    let metrics_server = serve_metrics(config.metrics_listen_addr, Arc::clone(&worker.metrics));
    let insights_worker = Arc::clone(&worker);
    let insights_subscriber = run_insights_subscription(insights_worker);
    eprintln!(
        "Strategy live worker for {} listening on ws://{} (max in-flight {}, max payload {} bytes)",
        config.strategy.as_str(),
        config.listen_addr,
        config.max_in_flight,
        config.max_payload_bytes
    );
    let rsocket_server = RSocketFactory::receive()
        .transport(WebsocketServerTransport::from(config.listen_addr))
        .acceptor(Box::new(move |_setup, _socket| {
            Ok(Box::new(Responder(Arc::clone(&worker))))
        }))
        .serve();
    tokio::try_join!(
        async {
            rsocket_server
                .await
                .context("Strategy live RSocket worker stopped")
        },
        metrics_server,
        insights_subscriber,
    )?;
    Ok(())
}

async fn connect_insights_strategy_stream(
    url: &str,
    strategy: Strategy,
) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<crate::StrategyInsightUpdate>> + Send>>>
{
    let compressed = strategy.is_live_insight();
    let client = RSocketFactory::connect()
        .transport(WebsocketClientTransport::from(url))
        .acceptor(Box::new(|| Box::new(EchoRSocket)))
        .start()
        .await
        .context("Insights strategy-stream connection failed")?;
    let source = client.request_stream(
        Payload::builder()
            .set_data_utf8(if compressed {
                "strategy-signals:live:zlib-v1"
            } else {
                "strategy-signals:maintenance"
            })
            .build(),
    );
    Ok(Box::pin(source.map(move |item| {
        let _client = &client;
        let payload = item.map_err(anyhow::Error::from)?;
        let data = payload
            .data()
            .context("Insights returned an empty strategy signal")?;
        if compressed {
            let mut decoder = flate2::read::ZlibDecoder::new(data.as_ref());
            let mut decoded = Vec::with_capacity(data.len().saturating_mul(4));
            decoder.read_to_end(&mut decoded)?;
            serde_json::from_slice(&decoded).context("invalid compressed Insights strategy update")
        } else {
            serde_json::from_slice(data).context("invalid Insights strategy update")
        }
    })))
}

const INSIGHTS_UPDATE_SHARD_COUNT: usize = 32;

type InsightsStrategyStream =
    Pin<Box<dyn Stream<Item = anyhow::Result<crate::StrategyInsightUpdate>> + Send>>;

pub(crate) const INSIGHTS_STRATEGY_STREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const INSIGHTS_STRATEGY_STREAM_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) async fn bounded_insights_stream_connect<T, F>(
    stream_name: &'static str,
    timeout: Duration,
    connect: F,
) -> anyhow::Result<T>
where
    F: std::future::Future<Output = anyhow::Result<T>>,
{
    tokio::time::timeout(timeout, connect)
        .await
        .with_context(|| format!("{stream_name} connection timed out"))?
}

// Quiet markets are valid. The RSocket transport sends keepalives and closes
// streams when the peer lifetime expires, so an application-level idle timeout
// would confuse a lack of market events with a broken connection.
async fn next_insights_update(
    stream: &mut InsightsStrategyStream,
) -> Option<anyhow::Result<crate::StrategyInsightUpdate>> {
    next_insights_update_with_timeout(stream, INSIGHTS_STRATEGY_STREAM_HEARTBEAT_TIMEOUT).await
}

async fn next_insights_update_with_timeout(
    stream: &mut InsightsStrategyStream,
    timeout: Duration,
) -> Option<anyhow::Result<crate::StrategyInsightUpdate>> {
    match tokio::time::timeout(timeout, stream.next()).await {
        Ok(update) => update,
        Err(_) => Some(Err(anyhow::anyhow!(
            "Insights strategy stream heartbeat was not received within {} seconds",
            timeout.as_secs_f64()
        ))),
    }
}

fn needs_walk_forward_evidence(
    has_open_position: bool,
    decision: Option<crate::LiveStrategyDecision>,
) -> bool {
    !has_open_position && decision == Some(crate::LiveStrategyDecision::Enter)
}

fn walk_forward_evidence_for_signal(
    profile: &crate::LiveStrategyProfile,
    signal: &crate::StrategyMarketSignal,
) -> Option<crate::StrategyWalkForwardEvidence> {
    let Some(regime) = crate::market_regime(signal) else {
        return profile
            .walk_forward_evidence
            .clone()
            .filter(|evidence| evidence.evidence_contract_version < 3);
    };
    let direction = match signal.direction.as_str() {
        "bullish" | "long" => "long",
        "bearish" | "short" => "short",
        _ => return None,
    };
    let key = format!("{regime}|direction:{direction}|horizon:strategy_exit_unconditioned");
    if let Some(evidence) = profile.walk_forward_evidence_by_regime.get(&key) {
        let lineage = evidence.validation_lineage.as_ref()?;
        if evidence.evidence_contract_version == 3
            && evidence.evidence_scope
                == crate::StrategyWalkForwardEvidenceScope::ExactProfileRegime
            && lineage.market_regime.as_deref() == Some(regime)
            && lineage.direction.as_deref() == Some(direction)
            && lineage.horizon_seconds.is_none()
            && lineage.horizon_scope.as_deref() == Some("strategy_exit_unconditioned")
        {
            return Some(evidence.clone());
        }
        return None;
    }

    // Legacy aggregate evidence remains available only when no v3 certificate
    // was selected. Version 3 evidence is never resolved through a fallback.
    profile
        .walk_forward_evidence_by_regime
        .get(regime)
        .filter(|evidence| evidence.evidence_contract_version < 3)
        .cloned()
        .or_else(|| {
            profile
                .walk_forward_evidence
                .clone()
                .filter(|evidence| evidence.evidence_contract_version < 3)
        })
}

fn insight_update_key(update: &crate::StrategyInsightUpdate) -> String {
    if let Some(signal) = update.signal.as_ref() {
        return format!("signal:{}", signal.symbol);
    }
    if update.daily_snapshot.is_some() {
        return "daily-snapshot".to_owned();
    }
    update.event_id.clone()
}

fn store_latest_insight_update(
    pending: &mut BTreeMap<String, crate::StrategyInsightUpdate>,
    update: crate::StrategyInsightUpdate,
) {
    let key = insight_update_key(&update);
    if pending
        .get(&key)
        .is_none_or(|current| update.event_time_ms > current.event_time_ms)
    {
        pending.insert(key, update);
    }
}

fn insights_update_shard(update: &crate::StrategyInsightUpdate) -> usize {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    update
        .signal
        .as_ref()
        .map(|signal| signal.symbol.as_str())
        .unwrap_or(&update.event_id)
        .hash(&mut hasher);
    hasher.finish() as usize % INSIGHTS_UPDATE_SHARD_COUNT
}

async fn process_one_insight_update(
    worker: Arc<LiveWorker>,
    update: crate::StrategyInsightUpdate,
    _permit: tokio::sync::OwnedSemaphorePermit,
) {
    if update.signal.is_some() && live_update_is_stale(worker.now_ms(), update.event_time_ms, 5_000)
    {
        return;
    }
    worker.metrics.record_insight_update(update.event_time_ms);
    match tokio::time::timeout(
        Duration::from_secs(5),
        worker.evaluate_insight_update(update),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            worker.metrics.record_insight_update_failure(false);
            eprintln!(
                "ERROR {} failed to evaluate/report Insights update: {error:#}",
                worker.config.strategy.as_str()
            );
        }
        Err(_) => {
            worker.metrics.record_insight_update_failure(true);
            eprintln!(
                "ERROR {} timed out evaluating/reporting an Insights update after 5 seconds",
                worker.config.strategy.as_str()
            );
        }
    }
}

async fn process_insights_update_shard(worker: Arc<LiveWorker>, shard: usize) {
    loop {
        if worker.pending_insight_updates[shard]
            .lock()
            .await
            .is_empty()
        {
            worker.pending_insight_notifies[shard].notified().await;
            continue;
        }
        // Acquire capacity before dequeueing. While waiting, updates continue
        // to overwrite per-symbol slots instead of piling up behind this task.
        let permit = match Arc::clone(&worker.insight_update_slots)
            .acquire_owned()
            .await
        {
            Ok(permit) => permit,
            Err(_) => return,
        };
        let update = {
            let mut pending = worker.pending_insight_updates[shard].lock().await;
            let newest_key = pending
                .iter()
                .max_by_key(|(_, update)| update.event_time_ms)
                .map(|(key, _)| key.clone());
            newest_key.and_then(|key| pending.remove(&key))
        };
        if let Some(update) = update {
            process_one_insight_update(Arc::clone(&worker), update, permit).await;
        }
    }
}

async fn live_insight_step<T>(
    name: &'static str,
    timeout: Duration,
    future: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::time::timeout(timeout, future)
        .await
        .with_context(|| format!("{name} timed out"))?
        .with_context(|| format!("{name} failed"))
}

async fn run_insights_subscription(worker: Arc<LiveWorker>) -> anyhow::Result<()> {
    let mut retry_delay = Duration::from_millis(500);
    loop {
        match bounded_insights_stream_connect(
            "Insights strategy stream",
            INSIGHTS_STRATEGY_STREAM_CONNECT_TIMEOUT,
            connect_insights_strategy_stream(
                &worker.config.insights_stream_url,
                worker.config.strategy,
            ),
        )
        .await
        {
            Ok(mut stream) => {
                worker.metrics.set_insights_connected(true);
                eprintln!(
                    "{} subscribed to Insights strategy updates",
                    worker.config.strategy.as_str()
                );
                retry_delay = Duration::from_millis(500);
                let mut update_tasks = JoinSet::new();
                for shard in 0..INSIGHTS_UPDATE_SHARD_COUNT {
                    update_tasks.spawn(process_insights_update_shard(Arc::clone(&worker), shard));
                    // A prior stream task may have been aborted with queued
                    // snapshots still in its latest-value map.
                    worker.pending_insight_notifies[shard].notify_one();
                }
                loop {
                    let next_update = next_insights_update(&mut stream).await;
                    let update = match next_update {
                        Some(Ok(update))
                            if update.contract_version
                                == crate::STRATEGY_INSIGHT_UPDATE_VERSION =>
                        {
                            update
                        }
                        Some(Ok(update)) => {
                            worker.metrics.set_insights_connected(false);
                            eprintln!(
                                "WARN {} Insights update version mismatch: {}",
                                worker.config.strategy.as_str(),
                                update.contract_version
                            );
                            break;
                        }
                        Some(Err(error)) => {
                            worker.metrics.set_insights_connected(false);
                            eprintln!(
                                "WARN {} Insights stream needs resubscribe after update gap: {error}",
                                worker.config.strategy.as_str()
                            );
                            break;
                        }
                        None => break,
                    };
                    let shard = insights_update_shard(&update);
                    {
                        let mut pending = worker.pending_insight_updates[shard].lock().await;
                        store_latest_insight_update(&mut pending, update);
                    }
                    worker.pending_insight_notifies[shard].notify_one();
                }
                worker.metrics.set_insights_connected(false);
                update_tasks.abort_all();
                while update_tasks.join_next().await.is_some() {}
                eprintln!(
                    "WARN {} Insights strategy stream closed; reconnecting",
                    worker.config.strategy.as_str()
                );
            }
            Err(error) => {
                worker.metrics.set_insights_connected(false);
                eprintln!(
                    "WARN {} could not subscribe to Insights: {error}",
                    worker.config.strategy.as_str()
                );
            }
        }
        tokio::time::sleep(retry_delay).await;
        retry_delay = (retry_delay * 2).min(Duration::from_secs(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SignalComponents, StrategyMarketSignal};
    use rsocket_rust::utils::EchoRSocket;
    use rsocket_rust_transport_websocket::WebsocketClientTransport;
    use std::collections::BTreeMap;
    use tokio::time::sleep;

    fn test_live_worker() -> LiveWorker {
        LiveWorker::new(LiveWorkerConfig {
            strategy: Strategy::LiveMomentum,
            listen_addr: "127.0.0.1:0".into(),
            max_in_flight: 1,
            max_payload_bytes: 64 * 1024,
            metrics_listen_addr: "127.0.0.1:0".into(),
            insights_stream_url: "ws://127.0.0.1:1".into(),
            auto_trader_rsocket_url: "ws://127.0.0.1:1".into(),
            attestation_key: "test-live-worker-secret-key-32-bytes!".into(),
        })
    }

    #[test]
    fn injected_clock_drives_update_freshness_and_evaluation_timestamp() {
        let clock_ms = Arc::new(std::sync::atomic::AtomicU64::new(20_000));
        let clock_source = Arc::clone(&clock_ms);
        let worker = LiveWorker::new_with_clock(
            LiveWorkerConfig {
                strategy: Strategy::LiveMomentum,
                listen_addr: "127.0.0.1:0".into(),
                max_in_flight: 1,
                max_payload_bytes: 64 * 1024,
                metrics_listen_addr: "127.0.0.1:0".into(),
                insights_stream_url: "ws://127.0.0.1:1".into(),
                auto_trader_rsocket_url: "ws://127.0.0.1:1".into(),
            },
            Arc::new(move || clock_source.load(std::sync::atomic::Ordering::SeqCst)),
        );

        assert_eq!(worker.now_ms(), 20_000);
        assert!(!live_update_is_stale(worker.now_ms(), 15_000, 5_000));
        assert!(live_update_is_stale(worker.now_ms(), 14_999, 5_000));
        let evaluation_input = crate::LiveEvaluationInput::Settlement {
            emitted_at_ms: 19_000,
            evaluated_at_ms: worker.now_ms(),
            spot_symbol: "BTC-USDT".into(),
            future_symbol: "BTC-USD-20261225".into(),
            expiry_ms: 1,
            spot_exit_twap: 1.0,
            settlement_price: 1.0,
            settlement_source: None,
        };
        let crate::LiveEvaluationInput::Settlement {
            evaluated_at_ms, ..
        } = evaluation_input
        else {
            unreachable!();
        };
        assert_eq!(evaluated_at_ms, 20_000);

        clock_ms.store(20_001, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(worker.now_ms(), 20_001);
        assert!(live_update_is_stale(worker.now_ms(), 15_000, 5_000));
    }

    #[test]
    fn evaluation_profile_snaps_learned_values_and_defaults_missing_or_non_finite_values() {
        let parameters = BTreeMap::from([
            ("minimum_momentum".to_owned(), 0.0117),
            ("minimum_momentum_trend".to_owned(), 0.1),
            ("minimum_signal_strength".to_owned(), f64::NAN),
            ("obsolete_parameter".to_owned(), 99.0),
        ]);
        let profile = crate::LiveStrategyProfile {
            profile_id: "stale-profile-id".into(),
            profile_symbol: "BTC-USDT".into(),
            version: 7,
            market_regime: None,
            market_state_key: None,
            parameters,
            walk_forward_evidence: None,
            walk_forward_evidence_by_regime: Default::default(),
        };

        let effective = evaluation_profile(&profile, Strategy::LiveMomentum);
        assert_eq!(effective.parameters["minimum_momentum"], 0.012);
        assert_eq!(effective.parameters["minimum_momentum_trend"], 0.02);
        assert_eq!(effective.parameters["minimum_signal_strength"], 0.3);
        assert!(!effective.parameters.contains_key("obsolete_parameter"));
        assert_eq!(effective.version, profile.version);
        assert_eq!(
            effective.profile_id,
            crate::profile_id(
                "BTC-USDT",
                Strategy::LiveMomentum.as_str(),
                &effective.parameters
            )
        );
    }

    #[tokio::test]
    async fn quiet_insights_stream_stays_open_within_heartbeat_window() {
        let mut quiet_stream: InsightsStrategyStream = Box::pin(stream::pending::<
            anyhow::Result<crate::StrategyInsightUpdate>,
        >());
        let quiet_read = tokio::time::timeout(
            Duration::from_millis(20),
            next_insights_update(&mut quiet_stream),
        )
        .await;
        assert!(
            quiet_read.is_err(),
            "quiet market data must not end the stream before a server heartbeat"
        );

        let mut closed_stream: InsightsStrategyStream =
            Box::pin(stream::empty::<anyhow::Result<crate::StrategyInsightUpdate>>());
        assert!(next_insights_update(&mut closed_stream).await.is_none());
    }

    #[tokio::test]
    async fn silent_insights_stream_requests_resubscription_after_heartbeat_deadline() {
        let mut stream: InsightsStrategyStream = Box::pin(stream::pending::<
            anyhow::Result<crate::StrategyInsightUpdate>,
        >());
        let next = next_insights_update_with_timeout(&mut stream, Duration::from_millis(1)).await;
        let Some(Err(error)) = next else {
            panic!("a stalled stream must trigger resubscription");
        };
        assert!(error.to_string().contains("heartbeat was not received"));
    }

    #[tokio::test]
    async fn live_insights_connect_timeout_returns_to_retry_and_next_attempt_can_connect() {
        let timeout = Duration::from_millis(5);
        let timed_out = bounded_insights_stream_connect(
            "Insights strategy stream",
            timeout,
            std::future::pending::<anyhow::Result<()>>(),
        )
        .await
        .unwrap_err();
        assert!(format!("{timed_out:#}").contains("Insights strategy stream connection timed out"));

        let recovered =
            bounded_insights_stream_connect("Insights strategy stream", timeout, async {
                Ok::<_, anyhow::Error>("connected")
            })
            .await
            .unwrap();
        assert_eq!(recovered, "connected");
    }

    #[test]
    fn distinct_market_events_keep_one_episode_for_an_unchanged_thesis() {
        let parameters = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile = crate::LiveStrategyProfile {
            profile_id: crate::profile_id("BTC-USDT", Strategy::LiveMomentum.as_str(), &parameters),
            profile_symbol: "BTC-USDT".into(),
            version: 1,
            market_regime: None,
            market_state_key: None,
            parameters,
            walk_forward_evidence: None,
            walk_forward_evidence_by_regime: Default::default(),
        };
        let signal = |timestamp| StrategyMarketSignal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            timestamp,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..StrategyMarketSignal::default()
        };
        let first = live_thesis_event_identity(
            "BTC-USDT:1000:source-a",
            Strategy::LiveMomentum,
            &signal(1_000),
            &profile,
            Some("v2:trend_up:normal"),
        );
        let next_market_update = live_thesis_event_identity(
            "BTC-USDT:2000:source-b",
            Strategy::LiveMomentum,
            &signal(2_000),
            &profile,
            Some("v2:trend_up:normal"),
        );
        assert_ne!(first.event_id, next_market_update.event_id);
        assert_eq!(first.episode_id, next_market_update.episode_id);

        let report_for = |identity: &crate::LiveStrategyEventIdentity,
                          mut signal: StrategyMarketSignal| {
            signal.strategy_decision = Some(serde_json::json!({"strategy": "live-momentum"}));
            let mut report = crate::LiveStrategyDecisionReport {
                contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
                event_id: String::new(),
                event_identity_version: 0,
                episode_id: String::new(),
                strategy: Strategy::LiveMomentum,
                symbol: signal.symbol.clone(),
                profile_id: profile.profile_id.clone(),
                profile_version: profile.version,
                parameter_hash: profile.profile_id.clone(),
                event_time_ms: signal.timestamp,
                decision: crate::LiveStrategyDecision::Hold,
                reason: None,
                walk_forward_evidence: None,
                structure_evidence: None,
                signal,
                dated_carry_scan: None,
                dated_carry_candidate: None,
                dated_carry_settlement: None,
            };
            apply_live_worker_identity_to_report(&mut report, identity);
            report
        };
        let first_report = report_for(&first, signal(1_000));
        let next_report = report_for(&next_market_update, signal(2_000));
        assert_ne!(first_report.event_id, next_report.event_id);
        assert_eq!(
            first_report.event_identity_version,
            next_report.event_identity_version
        );
        assert_eq!(first_report.episode_id, next_report.episode_id);
        for report in [&first_report, &next_report] {
            let nested = report.signal.strategy_decision.as_ref().unwrap();
            assert_eq!(nested["live_worker_event_id"], report.event_id);
            assert_eq!(
                nested["live_worker_event_identity_version"],
                report.event_identity_version
            );
            assert_eq!(nested["live_worker_episode_id"], report.episode_id);
        }

        let changed_direction = live_thesis_event_identity(
            "BTC-USDT:3000:source-c",
            Strategy::LiveMomentum,
            &StrategyMarketSignal {
                direction: "bearish".into(),
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..signal(3_000)
            },
            &profile,
            Some("v2:trend_up:normal"),
        );
        let changed_state = live_thesis_event_identity(
            "BTC-USDT:4000:source-d",
            Strategy::LiveMomentum,
            &signal(4_000),
            &profile,
            Some("v2:range:normal"),
        );
        assert_ne!(first.episode_id, changed_direction.episode_id);
        assert_ne!(first.episode_id, changed_state.episode_id);
    }

    fn pushed_profile_set(set_version: u64, symbol: &str) -> crate::LiveStrategyProfileSet {
        let parameters = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile = crate::LiveStrategyProfile {
            profile_id: crate::profile_id(symbol, Strategy::LiveMomentum.as_str(), &parameters),
            profile_symbol: symbol.to_owned(),
            version: set_version,
            parameters,
            walk_forward_evidence: None,
            market_regime: None,
            market_state_key: None,
            walk_forward_evidence_by_regime: Default::default(),
        };
        crate::LiveStrategyProfileSet {
            contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
            set_version,
            strategy: Strategy::LiveMomentum,
            enabled: true,
            profiles: vec![profile],
            structure_policies: Vec::new(),
            open_positions: Vec::new(),
            episode_reset_generations: Vec::new(),
        }
    }

    struct DecisionCapture(Arc<Mutex<Vec<crate::LiveStrategyDecisionReport>>>);

    #[rsocket_rust::async_trait]
    impl RSocket for DecisionCapture {
        async fn metadata_push(&self, _request: Payload) -> anyhow::Result<()> {
            bail!("unsupported")
        }

        async fn fire_and_forget(&self, _request: Payload) -> anyhow::Result<()> {
            bail!("unsupported")
        }

        async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
            let request: crate::LiveStrategySocketRequest =
                serde_json::from_slice(request.data().context("empty test request")?)?;
            let response = match request {
                crate::LiveStrategySocketRequest::AuthenticatedReportDecision(authenticated)
                    if authenticated.verify(
                        b"test-live-worker-secret-key-32-bytes!",
                        authenticated.issued_at_ms,
                    ) =>
                {
                    self.0.lock().await.push(authenticated.report);
                    crate::LiveStrategySocketResponse::DecisionAccepted {
                        status: 204,
                        detail: None,
                    }
                }
                crate::LiveStrategySocketRequest::AuthenticatedReportDecision(_) => {
                    crate::LiveStrategySocketResponse::Rejected {
                        status: 401,
                        detail: "invalid test signature".into(),
                    }
                }
                crate::LiveStrategySocketRequest::ReportDecision(_) => {
                    crate::LiveStrategySocketResponse::Rejected {
                        status: 401,
                        detail: "unauthenticated test decision".into(),
                    }
                }
                crate::LiveStrategySocketRequest::ReportDiagnostic(_) => {
                    crate::LiveStrategySocketResponse::DecisionAccepted {
                        status: 204,
                        detail: None,
                    }
                }
                _ => crate::LiveStrategySocketResponse::Rejected {
                    status: 400,
                    detail: "unexpected request in routing integration test".into(),
                },
            };
            Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ))
        }

        fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
            Box::pin(futures_util::stream::empty())
        }

        fn request_channel(
            &self,
            requests: Flux<rsocket_rust::Result<Payload>>,
        ) -> Flux<rsocket_rust::Result<Payload>> {
            requests
        }
    }

    #[tokio::test]
    async fn insight_update_reports_the_matching_regime_profile() {
        let reports = Arc::new(Mutex::new(Vec::new()));
        let reports_for_server = Arc::clone(&reports);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(DecisionCapture(Arc::clone(&reports_for_server))))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        sleep(std::time::Duration::from_millis(20)).await;

        let worker_config = LiveWorkerConfig {
            strategy: Strategy::LiveMomentum,
            listen_addr: "127.0.0.1:0".into(),
            max_in_flight: 1,
            max_payload_bytes: 64 * 1024,
            metrics_listen_addr: "127.0.0.1:0".into(),
            insights_stream_url: "ws://127.0.0.1:1".into(),
            auto_trader_rsocket_url: format!("ws://{address}"),
            attestation_key: "test-live-worker-secret-key-32-bytes!".into(),
        };
        let worker = LiveWorker::new(worker_config.clone());

        let mut fallback = pushed_profile_set(1, "BTC-USDT").profiles.remove(0);
        let parameter_spec = Strategy::LiveMomentum.parameter_specs()[0].clone();
        let mut regime_profile = fallback.clone();
        let selected_value = if parameter_spec.default + parameter_spec.step <= parameter_spec.max {
            parameter_spec.default + parameter_spec.step
        } else {
            parameter_spec.default - parameter_spec.step
        };
        regime_profile
            .parameters
            .insert(parameter_spec.key.as_str().into(), selected_value);
        regime_profile.profile_id = crate::profile_id(
            "BTC-USDT",
            Strategy::LiveMomentum.as_str(),
            &regime_profile.parameters,
        );
        regime_profile.market_state_key = Some("v2:range:unknown".into());
        regime_profile.walk_forward_evidence_by_regime.insert(
            "range".into(),
            crate::StrategyWalkForwardEvidence {
                sample_count: LIVE_REGIME_PROFILE_MIN_SAMPLES,
                ..Default::default()
            },
        );
        fallback.market_regime = None;
        fallback.market_state_key = None;
        let selected_profile_id = regime_profile.profile_id.clone();
        let profile_set = crate::LiveStrategyProfileSet {
            contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
            set_version: 5,
            strategy: Strategy::LiveMomentum,
            enabled: true,
            profiles: vec![fallback, regime_profile],
            structure_policies: Vec::new(),
            open_positions: Vec::new(),
            episode_reset_generations: vec![crate::LiveStrategyEpisodeResetGeneration {
                symbol: "BTC-USDT".into(),
                profile_id: selected_profile_id.clone(),
                generation: 7,
            }],
        };
        worker.apply_profile_set(profile_set.clone()).await.unwrap();
        let mut invalid_replacement = profile_set;
        invalid_replacement.set_version = 6;
        invalid_replacement.profiles[0].market_state_key = Some("v3:range:unknown".into());
        assert!(worker.apply_profile_set(invalid_replacement).await.is_err());
        assert_eq!(
            worker.profiles.read().await.as_ref().unwrap().set_version,
            5
        );

        let now = live_worker_now_ms();
        let update = crate::StrategyInsightUpdate {
            contract_version: crate::STRATEGY_INSIGHT_UPDATE_VERSION,
            event_id: "regime-route-integration".into(),
            event_time_ms: now,
            signal: Some(StrategyMarketSignal {
                symbol: "BTC-USDT".into(),
                direction: "bullish".into(),
                timestamp: now,
                ranging_probability: Some(0.9),
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..Default::default()
            }),
            market: None,
            taker_fee_rate: None,
            daily_snapshot: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        worker
            .evaluate_insight_update(update.clone())
            .await
            .unwrap();

        let mut stale_update = update;
        stale_update.event_id = "regime-route-stale-input".into();
        let stale_signal = stale_update.signal.as_mut().unwrap();
        stale_signal.stale = true;
        stale_signal.components.trend_5m_volatility_units = Some(2.0);
        stale_signal.components.volatility_1m_percent = Some(1.2);
        worker.evaluate_insight_update(stale_update).await.unwrap();

        let reports = reports.lock().await;
        assert_eq!(reports.len(), 1, "only one profile should be evaluated");
        assert_eq!(reports[0].profile_id, selected_profile_id);
        assert_eq!(
            reports[0].signal.strategy_decision.as_ref().unwrap()["live_worker_episode_reset_generation"],
            7
        );
        let expected_identity = crate::LiveStrategyEventIdentity::for_thesis_with_reset_generation(
            "regime-route-integration",
            Strategy::LiveMomentum,
            "BTC-USDT",
            &selected_profile_id,
            "bullish",
            Some("v2:range:unknown"),
            7,
        );
        assert_eq!(reports[0].episode_id, expected_identity.episode_id);
        assert_eq!(reports[0].signal.market_regime.as_deref(), Some("range"));
        assert_eq!(
            worker.market_state_transitions.read().await["BTC-USDT"]
                .active
                .as_ref()
                .unwrap()
                .profile_key,
            "v2:range:unknown",
            "a stale trend update must not alter the active regime"
        );
        server_task.abort();
    }

    #[test]
    fn new_entries_select_exact_regime_profile_and_uncertain_states_use_fallback() {
        let fallback = pushed_profile_set(1, "BTC-USDT").profiles.remove(0);
        let mut range = fallback.clone();
        range.profile_id.push_str("-range");
        range.market_state_key = Some("v2:range:unknown".into());
        range.walk_forward_evidence_by_regime.insert(
            "range".into(),
            crate::StrategyWalkForwardEvidence {
                sample_count: 8,
                ..Default::default()
            },
        );
        let mut trend = fallback.clone();
        trend.profile_id.push_str("-trend");
        trend.market_state_key = Some("v2:trend_up:unknown".into());
        trend.walk_forward_evidence_by_regime.insert(
            "trend".into(),
            crate::StrategyWalkForwardEvidence {
                sample_count: 8,
                ..Default::default()
            },
        );
        let state = crate::classify_live_market_state(&StrategyMarketSignal {
            ranging_probability: Some(0.9),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        })
        .unwrap();

        let routed = route_live_profiles(
            vec![fallback.clone(), trend, range.clone()],
            Some(&state),
            false,
        );
        assert_eq!(routed.len(), 1);
        assert_eq!(
            routed[0].market_state_key.as_deref(),
            Some("v2:range:unknown")
        );

        let routed = route_live_profiles(vec![range.clone(), fallback.clone()], None, false);
        assert_eq!(routed.len(), 1);
        assert_eq!(routed[0].profile_id, fallback.profile_id);

        range.walk_forward_evidence_by_regime.insert(
            "range".into(),
            crate::StrategyWalkForwardEvidence {
                sample_count: 2,
                ..Default::default()
            },
        );
        let routed = route_live_profiles(vec![range], Some(&state), false);
        assert!(routed.is_empty(), "under-sampled regime must not route");
    }

    #[test]
    fn open_positions_keep_their_pinned_profiles_during_regime_changes() {
        let mut pinned = pushed_profile_set(1, "BTC-USDT").profiles.remove(0);
        pinned.market_state_key = Some("v2:range:unknown".into());
        let state = crate::classify_live_market_state(&StrategyMarketSignal {
            components: SignalComponents {
                trend_5m_volatility_units: Some(2.0),
                ..Default::default()
            },
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        })
        .unwrap();
        let routed = route_live_profiles(vec![pinned.clone()], Some(&state), true);
        assert_eq!(routed[0].profile_id, pinned.profile_id);
    }

    #[test]
    fn market_state_hysteresis_transitions_after_two_fresh_confirmations() {
        let classify = |timestamp, trend| {
            crate::classify_live_market_state(&StrategyMarketSignal {
                timestamp,
                components: SignalComponents {
                    trend_5m_volatility_units: Some(trend),
                    volatility_1m_percent: Some(1.2),
                    ..Default::default()
                },
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..Default::default()
            })
            .unwrap()
        };
        let mut state = MarketStateTransition::default();
        let (active, transition) = state.observe(Some(classify(1_000, -2.0)));
        assert_eq!(transition, "initialized");
        assert_eq!(active.unwrap().profile_key, "v2:trend_down:high");

        let (active, transition) = state.observe(Some(classify(2_000, 2.0)));
        assert_eq!(transition, "transition_pending");
        assert_eq!(active.unwrap().profile_key, "v2:trend_down:high");

        let (active, transition) = state.observe(Some(classify(2_000, 2.0)));
        assert_eq!(transition, "transition_pending");
        assert_eq!(active.unwrap().profile_key, "v2:trend_down:high");

        let (active, transition) = state.observe(Some(classify(3_000, 2.0)));
        assert_eq!(transition, "transitioned");
        assert_eq!(active.unwrap().profile_key, "v2:trend_up:high");

        let (active, transition) = state.observe(None);
        assert_eq!(transition, "uncertain_fallback");
        assert!(active.is_none());
        assert_eq!(
            state.active.as_ref().unwrap().profile_key,
            "v2:trend_up:high"
        );
    }

    #[test]
    fn market_state_replay_resets_pending_transition_after_a_large_gap() {
        let classify = |timestamp, trend| {
            crate::classify_live_market_state(&StrategyMarketSignal {
                timestamp,
                components: SignalComponents {
                    trend_5m_volatility_units: Some(trend),
                    volatility_1m_percent: Some(0.4),
                    ..Default::default()
                },
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..Default::default()
            })
            .unwrap()
        };
        let mut state = MarketStateTransition::default();
        state.observe(Some(classify(1_000, -2.0)));
        let (_, transition) = state.observe(Some(classify(2_000, 2.0)));
        assert_eq!(transition, "transition_pending");
        let (active, transition) = state.observe(Some(classify(60_000, 2.0)));
        assert_eq!(transition, "transition_pending");
        assert_eq!(active.unwrap().structure, "trend_down");
    }

    #[tokio::test]
    async fn pushed_profile_set_replaces_the_worker_cache_atomically() {
        let worker = test_live_worker();
        worker
            .apply_profile_set(pushed_profile_set(1, "BTC-USDT"))
            .await
            .unwrap();
        worker
            .apply_profile_set(pushed_profile_set(2, "ETH-USDT"))
            .await
            .unwrap();

        let current = worker.profiles.read().await.clone().unwrap();
        assert_eq!(current.set_version, 2);
        assert_eq!(current.profiles.len(), 1);
        assert_eq!(current.profiles[0].profile_symbol, "ETH-USDT");
    }

    #[tokio::test]
    async fn pushed_profile_set_rejects_a_mismatched_strategy_without_replacing_cache() {
        let worker = test_live_worker();
        worker
            .apply_profile_set(pushed_profile_set(1, "BTC-USDT"))
            .await
            .unwrap();
        let mut mismatch = pushed_profile_set(2, "ETH-USDT");
        mismatch.strategy = Strategy::LiveTradeFlow;

        assert!(worker.apply_profile_set(mismatch).await.is_err());
        assert_eq!(
            worker.profiles.read().await.as_ref().unwrap().set_version,
            1
        );
    }

    #[test]
    fn walk_forward_evidence_is_loaded_only_for_flat_possible_entries() {
        assert!(!needs_walk_forward_evidence(
            false,
            Some(LiveStrategyDecision::Reject)
        ));
        assert!(!needs_walk_forward_evidence(
            false,
            Some(LiveStrategyDecision::Hold)
        ));
        assert!(needs_walk_forward_evidence(
            false,
            Some(LiveStrategyDecision::Enter)
        ));
        assert!(!needs_walk_forward_evidence(
            true,
            Some(LiveStrategyDecision::Enter)
        ));
    }

    #[test]
    fn profile_evidence_prefers_the_signal_regime_then_uses_unconditioned_fallback() {
        let mut profile = pushed_profile_set(1, "BTC-USDT").profiles.remove(0);
        profile.walk_forward_evidence = Some(crate::StrategyWalkForwardEvidence {
            sample_count: 3,
            positive_net_rate: Some(0.4),
            average_net_return_percent: Some(-0.1),
            last_sample_timestamp_ms: 1,
            ..Default::default()
        });
        profile.walk_forward_evidence_by_regime.insert(
            "trend".into(),
            crate::StrategyWalkForwardEvidence {
                sample_count: 8,
                positive_net_rate: Some(0.7),
                average_net_return_percent: Some(0.2),
                last_sample_timestamp_ms: 2,
                ..Default::default()
            },
        );
        let signal = crate::StrategyMarketSignal {
            market_regime: Some("trend".into()),
            direction: "bullish".into(),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        assert_eq!(
            walk_forward_evidence_for_signal(&profile, &signal)
                .unwrap()
                .sample_count,
            8
        );
        let unknown = crate::StrategyMarketSignal::default();
        assert_eq!(
            walk_forward_evidence_for_signal(&profile, &unknown)
                .unwrap()
                .sample_count,
            3
        );
    }

    #[test]
    fn v3_profile_evidence_requires_exact_regime_direction_and_exit_scope_key() {
        let mut profile = pushed_profile_set(1, "BTC-USDT").profiles.remove(0);
        let evidence = crate::StrategyWalkForwardEvidence {
            evidence_contract_version: 3,
            evidence_scope: crate::StrategyWalkForwardEvidenceScope::ExactProfileRegime,
            validation_lineage: Some(crate::StrategyWalkForwardValidationLineage {
                schema_version: 3,
                profile_id: Some(profile.profile_id.clone()),
                profile_version: Some(profile.version),
                market_regime: Some("trend".into()),
                direction: Some("long".into()),
                horizon_scope: Some("strategy_exit_unconditioned".into()),
                ..Default::default()
            }),
            sample_count: 30,
            ..Default::default()
        };
        profile.walk_forward_evidence_by_regime.insert(
            "trend|direction:long|horizon:strategy_exit_unconditioned".into(),
            evidence,
        );
        let matching = crate::StrategyMarketSignal {
            direction: "bullish".into(),
            market_regime: Some("trend".into()),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        assert_eq!(
            walk_forward_evidence_for_signal(&profile, &matching)
                .unwrap()
                .sample_count,
            30
        );
        let wrong_direction = crate::StrategyMarketSignal {
            direction: "bearish".into(),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..matching.clone()
        };
        assert!(walk_forward_evidence_for_signal(&profile, &wrong_direction).is_none());
        let wrong_regime = crate::StrategyMarketSignal {
            market_regime: Some("range".into()),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..matching
        };
        assert!(walk_forward_evidence_for_signal(&profile, &wrong_regime).is_none());
    }

    #[test]
    fn pending_insight_updates_keep_only_the_latest_snapshot_per_symbol() {
        let make_update = |symbol: &str, event_id: &str, timestamp: u64| {
            let LiveEvaluationInput::Entry { mut signal, .. } = request().input else {
                unreachable!();
            };
            signal.symbol = symbol.to_owned();
            signal.timestamp = timestamp;
            crate::StrategyInsightUpdate {
                contract_version: crate::STRATEGY_INSIGHT_UPDATE_VERSION,
                event_id: event_id.to_owned(),
                event_time_ms: timestamp,
                signal: Some(signal),
                market: None,
                taker_fee_rate: None,
                daily_snapshot: None,
                dated_carry_scan: None,
                dated_carry_candidate: None,
                dated_carry_settlement: None,
            }
        };
        let mut pending = BTreeMap::new();
        store_latest_insight_update(&mut pending, make_update("BTC-USDT", "btc-1", 1_000));
        store_latest_insight_update(&mut pending, make_update("ETH-USDT", "eth-1", 1_500));
        store_latest_insight_update(&mut pending, make_update("BTC-USDT", "btc-2", 2_000));

        assert_eq!(pending.len(), 2);
        assert!(pending.values().any(|update| {
            update
                .signal
                .as_ref()
                .is_some_and(|signal| signal.symbol == "BTC-USDT" && signal.timestamp == 2_000)
        }));
    }

    fn request() -> LiveEvaluationRequest {
        let parameters = BTreeMap::from([
            ("minimum_momentum".into(), 0.005),
            ("minimum_signal_strength".into(), 0.0),
        ]);
        LiveEvaluationRequest {
            contract_version: LIVE_EVALUATION_CONTRACT_VERSION,
            request_id: "r-1".into(),
            strategy: Strategy::LiveMomentum,
            symbol: "BTC-USDT".into(),
            profile: crate::LiveStrategyProfile {
                profile_id: crate::profile_id(
                    "BTC-USDT",
                    Strategy::LiveMomentum.as_str(),
                    &parameters,
                ),
                profile_symbol: "BTC-USDT".into(),
                version: 0,
                parameters,
                walk_forward_evidence: None,
                market_regime: None,
                market_state_key: None,
                walk_forward_evidence_by_regime: Default::default(),
            },
            input: LiveEvaluationInput::Entry {
                signal: StrategyMarketSignal {
                    symbol: "BTC-USDT".into(),
                    strategy: Some("live-momentum".into()),
                    direction: "bullish".into(),
                    components: SignalComponents {
                        momentum_10s_percent: Some(0.01),
                        ..Default::default()
                    },
                    candle_reversals: Vec::new(),
                    continuations: Vec::new(),
                    ..Default::default()
                },
                daily_features: None,
                walk_forward_evidence: None,
                structure_policy_reference: None,
                structure_policy_opportunity: None,
            },
        }
    }

    fn policy_signal() -> StrategyMarketSignal {
        let timestamp = live_now_ms();
        let detector_parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("penetration_atr_max".to_owned(), 0.25),
        ]);
        let parameters_sha256 =
            crate::StructureAttribution::parameters_sha256_for(&detector_parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        let mut signal = StrategyMarketSignal {
            symbol: "BTC-USDT".into(),
            strategy: Some("live-momentum".into()),
            direction: "bullish".into(),
            timestamp,
            market_regime: Some("trend".into()),
            components: SignalComponents {
                momentum_10s_percent: Some(0.01),
                ..Default::default()
            },
            ..Default::default()
        };
        signal
            .candle_reversals
            .push(crate::StructureReversalProjection {
                detector_id: "REV-SFP:v1".into(),
                result: "match".into(),
                direction: Some("bullish".into()),
                timeframe_ms: 60_000,
                availability: "available".into(),
                market_stream_status: "continuous".into(),
                observed_at_ms: Some(timestamp.saturating_sub(100)),
                level: Some(100.0),
                sweep_extreme: Some(99.0),
                target_level: Some(102.0),
                atr_at_sweep: Some(2.0),
                penetration_atr: Some(0.2),
                occurred_at_ms: Some(timestamp.saturating_sub(200)),
                detected_at_ms: Some(timestamp.saturating_sub(150)),
                confirmed_at_ms: Some(timestamp.saturating_sub(100)),
                expiry_at_ms: Some(timestamp.saturating_add(1_000)),
                confirmation_bars: Some(1),
                opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                catalogue_id: Some("REV-SFP".into()),
                opportunity_identity_version: Some(1),
                detector_version: Some("REV-SFP:v1".into()),
                variant_id: Some("default".into()),
                parameters_sha256: Some(parameters_sha256),
                parameters: Some(detector_parameters),
                ..Default::default()
            });
        signal
    }

    fn publishable_policy(
        profile: &crate::LiveStrategyProfile,
        signal: &StrategyMarketSignal,
    ) -> crate::LearnedStructurePolicy {
        let opportunity = signal.candle_reversals[0]
            .source_attribution(signal.market_regime.as_deref(), None)
            .expect("fixture carries exact source identity");
        let context = opportunity.context.as_ref().unwrap();
        let action = crate::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.1,
            target_anchor: "confirmed_opposing_swing".into(),
            pattern_boundary: None,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
        };
        let identity = crate::StructurePolicyIdentity {
            schema_version: crate::StructurePolicyIdentity::SCHEMA_VERSION.into(),
            catalogue_id: opportunity.catalogue_id.clone(),
            detector_id: opportunity.detector_id.clone(),
            detector_version: opportunity.detector_version.clone(),
            variant_id: opportunity.variant_id.clone(),
            parameters_sha256: opportunity.parameters_sha256.clone(),
            parameters: opportunity.parameters.clone(),
            context: Some(context.policy_scope()),
        };
        let action_sha256 = action.sha256();
        crate::LearnedStructurePolicy {
            policy_id: "policy-live-test".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "a".repeat(64)),
            symbol: "BTC-USDT".into(),
            strategy: Strategy::LiveMomentum.as_str().into(),
            profile_id: profile.profile_id.clone(),
            profile_version: profile.version,
            direction: Some("bullish".into()),
            market_regime: Some("trend".into()),
            timeframe: Some("60000ms".into()),
            horizon_seconds: None,
            identity,
            action: Some(action),
            action_sha256: Some(action_sha256),
            source_evidence_run_id: Some("qualified-run".into()),
            source_certificate_id: "source-cert".into(),
            source_certificate_hash: format!("sha256:{}", "b".repeat(64)),
            synthetic_evidence: false,
            test_only_token: None,
            source_event_ids: vec!["source-event-1".into()],
            publication_eligible: true,
            blockers: Vec::new(),
            as_of_ms: signal.timestamp - 100,
        }
    }

    fn structure_policy_request(signal: StrategyMarketSignal) -> LiveEvaluationRequest {
        let mut req = request();
        req.profile.version = 1;
        req.symbol = signal.symbol.clone();
        let mut signal = signal;
        signal.strategy_decision = Some(serde_json::json!({
            "strategy": req.strategy.as_str(),
            "strategy_parameters": req.profile.parameters,
            "learning_profile_id": req.profile.profile_id,
            "learning_profile_symbol": req.profile.profile_symbol,
            "learning_profile_version": req.profile.version,
        }));
        req.input = LiveEvaluationInput::Entry {
            signal,
            daily_features: None,
            walk_forward_evidence: None,
            structure_policy_reference: None,
            structure_policy_opportunity: None,
        };
        req
    }

    #[test]
    fn decision_signal_serializes_only_exact_typed_structure_policy_binding() {
        let mut profile = request().profile;
        // Published policy references require a nonzero profile version.
        profile.version = 1;
        let signal = policy_signal();
        let opportunity = signal.candle_reversals[0]
            .source_attribution(signal.market_regime.as_deref(), None)
            .expect("fixture source must produce verified attribution");
        let reference = crate::StructurePolicyReference {
            policy_id: "policy-rev-sfp-1".into(),
            policy_version: 2,
            policy_hash: format!("sha256:{}", "a".repeat(64)),
            profile_id: profile.profile_id.clone(),
            profile_version: profile.version,
        };
        let mut bound_signal = signal.clone();
        apply_structure_policy_binding_to_signal(
            &mut bound_signal,
            Strategy::LiveMomentum,
            &profile,
            Some((&reference, &opportunity)),
        );
        let wire = serde_json::to_vec(&bound_signal).unwrap();
        let decoded: crate::StrategyMarketSignal = serde_json::from_slice(&wire).unwrap();
        let envelope =
            decoded.strategy_decision.as_ref().unwrap()["live_worker_structure_policy_binding"]
                .clone();
        assert_eq!(envelope["schema_version"], 1);
        assert_eq!(envelope["status"], "bound");
        assert_eq!(
            serde_json::from_value::<crate::StructurePolicyReference>(
                envelope["policy_reference"].clone()
            )
            .unwrap(),
            reference
        );
        assert_eq!(
            serde_json::from_value::<crate::StructureAttribution>(envelope["opportunity"].clone())
                .unwrap(),
            opportunity
        );

        let mut unbound_signal = signal;
        apply_structure_policy_binding_to_signal(
            &mut unbound_signal,
            Strategy::LiveMomentum,
            &profile,
            None,
        );
        let unbound =
            unbound_signal.strategy_decision.unwrap()["live_worker_structure_policy_binding"]
                .clone();
        assert_eq!(unbound["schema_version"], 1);
        assert_eq!(unbound["status"], "unbound");
        assert!(unbound["policy_reference"].is_null());
        assert!(unbound["opportunity"].is_null());
    }

    #[test]
    fn validates_strategy_profile_and_correlates_result() {
        let req = request();
        let response = evaluate_request(&req, Strategy::LiveMomentum, &[]).unwrap();
        assert_eq!(response, LiveStrategyDecision::Enter);
        let mut wrong = req.clone();
        wrong.strategy = Strategy::DatedCarry;
        assert_eq!(
            evaluate_request(&wrong, Strategy::LiveMomentum, &[])
                .unwrap_err()
                .code,
            LiveEvaluationErrorCode::WrongStrategy
        );
        let mut invalid = req.clone();
        invalid
            .profile
            .parameters
            .insert("minimum_momentum".into(), 1e20);
        assert_eq!(
            evaluate_request(&invalid, Strategy::LiveMomentum, &[])
                .unwrap_err()
                .code,
            LiveEvaluationErrorCode::InvalidParameters
        );
        let mut invalid_step = req.clone();
        invalid_step
            .profile
            .parameters
            .insert("minimum_momentum".into(), 0.0055);
        assert_eq!(
            evaluate_request(&invalid_step, Strategy::LiveMomentum, &[])
                .unwrap_err()
                .code,
            LiveEvaluationErrorCode::InvalidParameters
        );
        let mut invalid_profile = req.clone();
        invalid_profile.profile.profile_symbol = "ETH-USDT".into();
        assert_eq!(
            evaluate_request(&invalid_profile, Strategy::LiveMomentum, &[])
                .unwrap_err()
                .code,
            LiveEvaluationErrorCode::InvalidProfile
        );
    }

    #[test]
    fn live_policy_reference_round_trips_and_requires_exact_fresh_current_opportunity() {
        let signal = policy_signal();
        let mut req = structure_policy_request(signal.clone());
        let policy = publishable_policy(&req.profile, &signal);
        let binding = live_structure_policy_binding(
            std::slice::from_ref(&policy),
            &req.profile,
            Strategy::LiveMomentum,
            &signal,
        )
        .expect("publishable policy exactly matches live source opportunity");
        let LiveEvaluationInput::Entry {
            structure_policy_reference,
            structure_policy_opportunity,
            ..
        } = &mut req.input
        else {
            unreachable!()
        };
        *structure_policy_reference = Some(binding.0.clone());
        *structure_policy_opportunity = Some(binding.1.clone());
        let wire = serde_json::to_vec(&req).unwrap();
        let decoded: LiveEvaluationRequest = serde_json::from_slice(&wire).unwrap();
        assert!(
            live_structure_policy_request_input(
                std::slice::from_ref(&policy),
                &decoded.profile,
                decoded.strategy,
                match &decoded.input {
                    LiveEvaluationInput::Entry { signal, .. } => signal,
                    _ => unreachable!(),
                },
                match &decoded.input {
                    LiveEvaluationInput::Entry {
                        structure_policy_reference,
                        ..
                    } => structure_policy_reference.as_ref(),
                    _ => unreachable!(),
                },
                match &decoded.input {
                    LiveEvaluationInput::Entry {
                        structure_policy_opportunity,
                        ..
                    } => structure_policy_opportunity.as_ref(),
                    _ => unreachable!(),
                },
            )
            .is_ok()
        );
        let with_policy = evaluate_request(&decoded, Strategy::LiveMomentum, &[policy.clone()])
            .expect("validated reference is accepted");
        let profile_set = crate::LiveStrategyProfileSet {
            contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
            set_version: 7,
            strategy: Strategy::LiveMomentum,
            enabled: true,
            profiles: vec![decoded.profile.clone()],
            structure_policies: vec![policy.clone()],
            open_positions: Vec::new(),
            episode_reset_generations: Vec::new(),
        };
        let update = crate::LiveStrategySocketRequest::UpdateProfiles(profile_set);
        let update_wire = serde_json::to_vec(&update).unwrap();
        let update_decoded: crate::LiveStrategySocketRequest =
            serde_json::from_slice(&update_wire).unwrap();
        let crate::LiveStrategySocketRequest::UpdateProfiles(update_decoded) = update_decoded
        else {
            panic!("profile update operation must survive serialization");
        };
        assert_eq!(update_decoded.structure_policies, vec![policy.clone()]);
        let mut absent = structure_policy_request(signal.clone());
        let baseline = evaluate_request(&absent, Strategy::LiveMomentum, &[]).unwrap();
        assert_eq!(
            with_policy, baseline,
            "policy carrier is additive to baseline"
        );

        let mut stale = policy.clone();
        stale.as_of_ms = signal
            .timestamp
            .saturating_sub(LIVE_STRUCTURE_POLICY_MAX_AGE_MS + 1);
        assert!(
            live_structure_policy_binding(
                &[stale.clone()],
                &decoded.profile,
                decoded.strategy,
                &signal,
            )
            .is_none()
        );
        assert_eq!(
            evaluate_request(&decoded, Strategy::LiveMomentum, &[stale])
                .unwrap_err()
                .code,
            LiveEvaluationErrorCode::InvalidRequest
        );

        let mut synthetic = policy.clone();
        synthetic.synthetic_evidence = true;
        assert!(
            live_structure_policy_binding(
                &[synthetic],
                &decoded.profile,
                decoded.strategy,
                &signal,
            )
            .is_none()
        );
        let mut test_only = policy.clone();
        test_only.test_only_token = Some("isolated-test-capability".into());
        assert!(
            live_structure_policy_binding(
                &[test_only],
                &decoded.profile,
                decoded.strategy,
                &signal,
            )
            .is_none()
        );
        let mut wrong_profile = policy.clone();
        wrong_profile.profile_version += 1;
        assert!(
            live_structure_policy_binding(
                &[wrong_profile],
                &decoded.profile,
                decoded.strategy,
                &signal,
            )
            .is_none()
        );
        let mut wrong_detector = policy.clone();
        wrong_detector.identity.detector_id = "REV-UNSUPPORTED:v1".into();
        assert!(
            live_structure_policy_binding(
                &[wrong_detector],
                &decoded.profile,
                decoded.strategy,
                &signal,
            )
            .is_none()
        );

        let mut horizon_scoped = policy.clone();
        horizon_scoped.horizon_seconds = Some(60);
        horizon_scoped
            .identity
            .context
            .as_mut()
            .unwrap()
            .horizon_seconds = Some(60);
        assert!(
            live_structure_policy_binding(
                &[horizon_scoped.clone()],
                &decoded.profile,
                decoded.strategy,
                &signal,
            )
            .is_none(),
            "no independent live horizon exists to bind this policy"
        );
        assert_eq!(
            evaluate_request(&decoded, Strategy::LiveMomentum, &[horizon_scoped])
                .unwrap_err()
                .code,
            LiveEvaluationErrorCode::InvalidRequest
        );

        let mut mismatch = decoded.clone();
        if let LiveEvaluationInput::Entry { signal, .. } = &mut mismatch.input {
            signal.candle_reversals[0].opportunity_cluster_id =
                Some("op1-fedcba9876543210fedcba9876543210".into());
        }
        assert_eq!(
            evaluate_request(&mismatch, Strategy::LiveMomentum, &[policy])
                .unwrap_err()
                .code,
            LiveEvaluationErrorCode::InvalidRequest
        );

        let mut no_source = decoded.clone();
        if let LiveEvaluationInput::Entry { signal, .. } = &mut no_source.input {
            signal.candle_reversals.clear();
        }
        assert_eq!(
            evaluate_request(&no_source, Strategy::LiveMomentum, &[])
                .unwrap_err()
                .code,
            LiveEvaluationErrorCode::InvalidRequest,
            "a serialized policy reference cannot outlive its source opportunity"
        );

        absent = structure_policy_request(signal);
        assert_eq!(
            evaluate_request(&absent, Strategy::LiveMomentum, &[]).unwrap(),
            baseline
        );
    }

    #[tokio::test]
    async fn live_role_returns_profile_attributed_correlated_rsocket_response() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let config = LiveWorkerConfig {
            strategy: Strategy::LiveMomentum,
            listen_addr: address.to_string(),
            max_in_flight: 1,
            max_payload_bytes: 64 * 1024,
            metrics_listen_addr: "127.0.0.1:0".into(),
            insights_stream_url: "ws://127.0.0.1:1".into(),
            auto_trader_rsocket_url: "ws://127.0.0.1:1".into(),
            attestation_key: "test-live-worker-secret-key-32-bytes!".into(),
        };
        let server = tokio::spawn(async move { serve_live_worker(config).await });
        let url = format!("ws://{address}");
        let mut client = None;
        for _ in 0..25 {
            match RSocketFactory::connect()
                .transport(WebsocketClientTransport::from(url.as_str()))
                .acceptor(Box::new(|| Box::new(EchoRSocket)))
                .start()
                .await
            {
                Ok(connected) => {
                    client = Some(connected);
                    break;
                }
                Err(_) => sleep(std::time::Duration::from_millis(20)).await,
            }
        }
        let client = client.expect("live worker should accept an RSocket connection");
        let response = client
            .request_response(
                Payload::builder()
                    .set_data(serde_json::to_vec(&request()).unwrap())
                    .build(),
            )
            .await
            .unwrap()
            .expect("live worker should return request-response result");
        let result: LiveEvaluationResponse =
            serde_json::from_slice(response.data().unwrap()).unwrap();
        assert_eq!(result.request_id, "r-1");
        assert_eq!(result.strategy, Strategy::LiveMomentum);
        assert_eq!(result.profile_id, request().profile.profile_id);
        assert_eq!(result.profile_symbol, "BTC-USDT");
        assert_eq!(result.profile_version, 0);
        assert_eq!(result.decision, Some(LiveStrategyDecision::Enter));
        assert_eq!(result.error, None);

        let request = request();
        let pushed_set = crate::LiveStrategyProfileSet {
            contract_version: crate::LIVE_EVALUATION_CONTRACT_VERSION,
            set_version: 11,
            strategy: Strategy::LiveMomentum,
            enabled: true,
            profiles: vec![request.profile.clone()],
            structure_policies: Vec::new(),
            open_positions: Vec::new(),
            episode_reset_generations: Vec::new(),
        };
        let response = client
            .request_response(
                Payload::builder()
                    .set_data(
                        serde_json::to_vec(&crate::LiveStrategySocketRequest::UpdateProfiles(
                            pushed_set.clone(),
                        ))
                        .unwrap(),
                    )
                    .build(),
            )
            .await
            .unwrap()
            .expect("live worker should acknowledge pushed profiles");
        let acknowledgement: crate::LiveStrategySocketResponse =
            serde_json::from_slice(response.data().unwrap()).unwrap();
        assert_eq!(
            acknowledgement,
            crate::LiveStrategySocketResponse::ProfilesApplied {
                strategy: Strategy::LiveMomentum,
                set_version: 11,
            }
        );
        server.abort();
        drop(client);
    }
}
