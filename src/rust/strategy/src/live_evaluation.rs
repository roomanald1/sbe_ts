//! Versioned request/response contract for stateless live strategy evaluation.
//! Scout assignments intentionally use their separate contracts.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    DailyStrategySignalFeatures, DatedCarryCandidate, DatedCarrySettlementSource, Strategy,
    StrategyMarketSignal, StrategyWalkForwardEvidence,
};

pub const LIVE_EVALUATION_CONTRACT_VERSION: u16 = 1;
pub const STRATEGY_INSIGHT_UPDATE_VERSION: u16 = 1;
pub const LIVE_STRATEGY_EVENT_ID_VERSION: u16 = 1;

/// Small event sent after Learning has persisted a decision snapshot. The
/// consumer uses it only as a wake-up hint and fetches the durable snapshot
/// asynchronously; no policy payload or acknowledgement is carried here.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LearningProfileVersion {
    pub profile_id: String,
    pub version: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LearningProfileUpdated {
    pub profiles: Vec<LearningProfileVersion>,
}

impl LearningProfileUpdated {
    pub fn from_snapshot(snapshot: &crate::LearnedProfileSnapshot) -> Self {
        let profiles = snapshot
            .profiles
            .iter()
            .map(|profile| (profile.profile_id.clone(), profile.version))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .map(|(profile_id, version)| LearningProfileVersion {
                profile_id,
                version,
            })
            .collect();
        Self { profiles }
    }

    pub fn is_valid(&self) -> bool {
        if self.profiles.len() > 512 {
            return false;
        }
        let mut ids = BTreeSet::new();
        self.profiles.iter().all(|profile| {
            !profile.profile_id.trim().is_empty()
                && profile.profile_id.len() <= 512
                && !profile.profile_id.chars().any(char::is_control)
                && profile.version > 0
                && ids.insert(profile.profile_id.as_str())
        })
    }
}

/// Deterministic identity assigned to one upstream strategy insight update.
/// Event identity follows the source update; episode identity follows the
/// strategy thesis and intentionally excludes event timestamp/payload.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LiveStrategyEventIdentity {
    pub schema_version: u16,
    pub event_id: String,
    /// Stable across market updates while the canonical thesis is unchanged.
    /// If upstream state provides no authoritative reset, the same thesis
    /// conservatively reuses this ID, including after worker restarts.
    pub episode_id: String,
    /// Durable AutoTrader reset token for a completed, fully filled stop.
    /// Zero preserves the original v1 thesis hash byte-for-byte.
    pub episode_reset_generation: u64,
}

impl LiveStrategyEventIdentity {
    pub fn from_source_event_id(source_event_id: &str) -> Self {
        let key = format!(
            "strategy-insight:v{}:{source_event_id}",
            LIVE_STRATEGY_EVENT_ID_VERSION
        );
        Self {
            schema_version: LIVE_STRATEGY_EVENT_ID_VERSION,
            event_id: key,
            // Source-only consumers (daily and carry) have no authoritative
            // thesis/reset state. Keep their episode best-effort and stable
            // for retries without pretending a reset occurred.
            episode_id: format!(
                "strategy-episode:v{}:source:{source_event_id}",
                LIVE_STRATEGY_EVENT_ID_VERSION
            ),
            episode_reset_generation: 0,
        }
    }

    /// Build a deterministic episode identity from durable thesis dimensions.
    /// Source event changes never alter the episode ID. A new event ID still
    /// results for every distinct source key. Missing reset evidence therefore
    /// conservatively reuses the ID for an identical thesis.
    pub fn for_thesis(
        source_event_id: &str,
        strategy: crate::Strategy,
        symbol: &str,
        profile_id: &str,
        direction: &str,
        active_market_state_key: Option<&str>,
    ) -> Self {
        Self::for_thesis_with_reset_generation(
            source_event_id,
            strategy,
            symbol,
            profile_id,
            direction,
            active_market_state_key,
            0,
        )
    }

    /// Versioned episode continuity with an optional authoritative reset
    /// token. Reset generation zero retains the v1 encoding exactly; a
    /// completed stop advances the token durably in AutoTrader and causes a
    /// new episode even when all thesis and market-state dimensions match.
    pub fn for_thesis_with_reset_generation(
        source_event_id: &str,
        strategy: crate::Strategy,
        symbol: &str,
        profile_id: &str,
        direction: &str,
        active_market_state_key: Option<&str>,
        episode_reset_generation: u64,
    ) -> Self {
        use sha2::{Digest, Sha256};

        let mut identity = Self::from_source_event_id(source_event_id);
        let canonical_thesis = if episode_reset_generation == 0 {
            // Preserve deployed v1 episode IDs when no authoritative reset
            // has occurred; source event changes still do not affect them.
            serde_json::to_vec(&(
                "strategy-thesis",
                LIVE_STRATEGY_EVENT_ID_VERSION,
                strategy.as_str(),
                symbol,
                profile_id,
                direction,
                active_market_state_key,
            ))
        } else {
            serde_json::to_vec(&(
                "strategy-thesis",
                LIVE_STRATEGY_EVENT_ID_VERSION,
                strategy.as_str(),
                symbol,
                profile_id,
                direction,
                active_market_state_key,
                "completed-stop-reset",
                episode_reset_generation,
            ))
        }
        .expect("serializing thesis dimensions cannot fail");
        let digest = Sha256::digest(canonical_thesis);
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write as _;
            write!(&mut hex, "{byte:02x}").expect("writing to String cannot fail");
        }
        identity.episode_id = format!(
            "strategy-episode:v{}:sha256:{hex}",
            LIVE_STRATEGY_EVENT_ID_VERSION
        );
        identity.episode_reset_generation = episode_reset_generation;
        identity
    }
}

/// A derived, bounded Insights update delivered to strategy workers.
/// The event timestamp is the deduplication key within a symbol stream.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StrategyInsightUpdate {
    pub contract_version: u16,
    pub event_id: String,
    pub event_time_ms: u64,
    #[serde(default)]
    pub signal: Option<crate::StrategyMarketSignal>,
    #[serde(default)]
    pub market: Option<serde_json::Value>,
    #[serde(default)]
    pub taker_fee_rate: Option<f64>,
    #[serde(default)]
    pub daily_snapshot: Option<crate::daily::DailyStrategySnapshot>,
    #[serde(default)]
    pub dated_carry_scan: Option<DatedCarryScanUpdate>,
    #[serde(default)]
    pub dated_carry_candidate: Option<crate::DatedCarryCandidate>,
    #[serde(default)]
    pub dated_carry_settlement: Option<DatedCarrySettlementUpdate>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DatedCarryScanUpdate {
    pub emitted_at_ms: u64,
    pub candidates: Vec<crate::DatedCarryCandidate>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DatedCarrySettlementUpdate {
    pub emitted_at_ms: u64,
    pub spot_symbol: String,
    pub future_symbol: String,
    pub expiry_ms: u64,
    pub spot_exit_twap: f64,
    pub settlement_price: f64,
    pub settlement_source: crate::DatedCarrySettlementSource,
}

/// Coordinator-owned live configuration installed atomically by AutoTrader.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LiveStrategyProfileSet {
    pub contract_version: u16,
    pub set_version: u64,
    pub strategy: Strategy,
    pub enabled: bool,
    pub profiles: Vec<LiveStrategyProfile>,
    /// Independently qualified, source-backed structure policies scoped to
    /// the exact profile identity. Consumers must still bind each policy to
    /// the current signal opportunity before accepting a reference.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structure_policies: Vec<crate::LearnedStructurePolicy>,
    #[serde(default)]
    pub open_positions: Vec<LiveStrategyOpenPosition>,
    /// Persisted reset generations for a thesis after a fully filled closing
    /// stop. Missing entries are legacy generation zero.
    #[serde(default)]
    pub episode_reset_generations: Vec<LiveStrategyEpisodeResetGeneration>,
}

impl LiveStrategyProfileSet {
    pub fn episode_reset_generation(&self, symbol: &str, profile_id: &str) -> u64 {
        self.episode_reset_generations
            .iter()
            .find(|reset| reset.symbol == symbol && reset.profile_id == profile_id)
            .map(|reset| reset.generation)
            .unwrap_or(0)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LiveStrategyEpisodeResetGeneration {
    pub symbol: String,
    pub profile_id: String,
    pub generation: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LiveStrategyOpenPosition {
    pub symbol: String,
    pub profile_id: String,
    pub profile_symbol: String,
}

/// A strategy decision returned to AutoTrader; it is never an executable order.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LiveStrategyDecisionReport {
    pub contract_version: u16,
    pub event_id: String,
    /// Version of the deterministic event/episode key encoding. Missing on
    /// legacy reports, where consumers should treat identity as unversioned.
    #[serde(default)]
    pub event_identity_version: u16,
    /// Stable identity for the unchanged trading thesis; source events can
    /// advance while this episode continues.
    #[serde(default)]
    pub episode_id: String,
    pub strategy: Strategy,
    pub symbol: String,
    pub profile_id: String,
    pub profile_version: u64,
    pub parameter_hash: String,
    pub event_time_ms: u64,
    pub decision: LiveStrategyDecision,
    pub reason: Option<String>,
    pub walk_forward_evidence: Option<crate::StrategyWalkForwardEvidence>,
    pub signal: crate::StrategyMarketSignal,
    /// Additive source-backed diagnostics; never an executable decision input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_evidence: Option<StrategyStructureEvidence>,
    #[serde(default)]
    pub dated_carry_scan: Option<DatedCarryScanUpdate>,
    #[serde(default)]
    pub dated_carry_candidate: Option<crate::DatedCarryCandidate>,
    #[serde(default)]
    pub dated_carry_settlement: Option<DatedCarrySettlementUpdate>,
}

/// A bounded source observation emitted at an actual gate boundary. Missing
/// values and identities remain absent rather than being reconstructed from a
/// rejection message. The containing audit record carries at most 64 records.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GateEvaluationRecord {
    pub schema_version: u16,
    pub opportunity_id: Option<String>,
    pub decision_id: String,
    pub attempt_id: String,
    pub strategy_id: String,
    pub configuration_version: Option<u64>,
    pub configuration_hash: Option<String>,
    pub gate_id: String,
    pub gate_label: String,
    pub parent_stage: String,
    pub sequence: u16,
    pub outcome: GateEvaluationOutcome,
    pub observed_value: Option<serde_json::Value>,
    pub threshold: Option<serde_json::Value>,
    pub reason_code: Option<String>,
    pub event_timestamp_ms: u64,
    pub terminal: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GateEvaluationOutcome {
    Passed,
    Failed,
    Deferred,
    Skipped,
    NotApplicable,
}

impl LiveStrategyDecisionReport {
    /// Returns the canonical candidate identity carried in the signal's
    /// additive decision metadata. Legacy reports do not contain this key.
    pub fn candidate_configuration_identity(
        &self,
    ) -> Result<Option<crate::CandidateConfigurationIdentity>, &'static str> {
        candidate_configuration_identity_from_decision(self.signal.strategy_decision.as_ref())
    }
}

fn candidate_configuration_identity_from_decision(
    decision: Option<&serde_json::Value>,
) -> Result<Option<crate::CandidateConfigurationIdentity>, &'static str> {
    let Some(identity) = decision
        .and_then(serde_json::Value::as_object)
        .and_then(|decision| decision.get("candidate_configuration_identity"))
    else {
        return Ok(None);
    };
    let identity: crate::CandidateConfigurationIdentity = serde_json::from_value(identity.clone())
        .map_err(|_| "invalid_candidate_configuration_identity")?;
    let hash = identity
        .content_hash
        .strip_prefix("sha256:")
        .unwrap_or_default();
    if identity.candidate_id.trim().is_empty()
        || identity.candidate_id.len() > 128
        || identity.candidate_id.chars().any(char::is_control)
        || identity.configuration_version == 0
        || hash.len() != 64
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err("invalid_candidate_configuration_identity");
    }
    Ok(Some(identity))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StructureEvidenceStatus {
    Available,
    Unavailable,
    Unsupported,
}

/// Verified source occurrence exposed for diagnostics only. These observations
/// never change StrategyDecision or become executable order instructions.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StrategyStructureObservation {
    pub catalogue_id: String,
    pub detector_id: String,
    pub opportunity_cluster_id: String,
    pub direction: String,
    pub timeframe_ms: u64,
    pub observed_at_ms: u64,
    pub confirmed_at_ms: u64,
    pub expiry_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StrategyStructureEvidence {
    pub schema_version: u16,
    pub status: StructureEvidenceStatus,
    pub relevant_catalogue_ids: Vec<String>,
    pub observations: Vec<StrategyStructureObservation>,
    pub gap: Option<String>,
}

/// A per-symbol worker skip or preparation failure that explains why no
/// decision report was produced for an Insights update.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LiveStrategyWorkerDiagnostic {
    pub contract_version: u16,
    pub event_id: String,
    pub strategy: Strategy,
    pub symbol: String,
    #[serde(default)]
    pub profile_id: Option<String>,
    pub event_time_ms: u64,
    pub reason: String,
}

/// Typed AutoTrader/worker RSocket operations. Profile sets flow from
/// AutoTrader to workers; decisions flow from workers back to AutoTrader.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", content = "payload", rename_all = "snake_case")]
pub enum LiveStrategySocketRequest {
    UpdateProfiles(LiveStrategyProfileSet),
    ReportDecision(LiveStrategyDecisionReport),
    AuthenticatedReportDecision(AuthenticatedLiveStrategyDecision),
    ReportDiagnostic(LiveStrategyWorkerDiagnostic),
}

/// Authenticated live-worker decision envelope. The worker id, issue time,
/// nonce, and complete report are covered by the signature; AutoTrader still
/// validates the report's configured profile and evaluator evidence.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AuthenticatedLiveStrategyDecision {
    pub worker_id: String,
    pub issued_at_ms: u64,
    pub nonce: String,
    pub report: LiveStrategyDecisionReport,
    pub signature_hex: String,
}

impl AuthenticatedLiveStrategyDecision {
    pub fn sign(
        worker: Strategy,
        key: &[u8],
        issued_at_ms: u64,
        nonce: String,
        report: LiveStrategyDecisionReport,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(key.len() >= 32, "live-worker authentication key is too short");
        anyhow::ensure!(nonce.len() >= 16 && nonce.len() <= 128, "invalid worker nonce");
        anyhow::ensure!(report.strategy == worker, "worker/report strategy mismatch");
        let worker_id = worker.as_str().to_owned();
        let signature_hex = live_worker_signature(key, &worker_id, issued_at_ms, &nonce, &report)?;
        Ok(Self { worker_id, issued_at_ms, nonce, report, signature_hex })
    }

    pub fn verify(&self, key: &[u8], now_ms: u64) -> bool {
        if key.len() < 32
            || self.nonce.len() < 16
            || self.nonce.len() > 128
            || self.issued_at_ms > now_ms.saturating_add(1_000)
            || now_ms.saturating_sub(self.issued_at_ms) > 10_000
            || Strategy::from_name(&self.worker_id)
                .is_none_or(|worker| worker != self.report.strategy)
        {
            return false;
        }
        let Ok(expected) = live_worker_signature(
            key,
            &self.worker_id,
            self.issued_at_ms,
            &self.nonce,
            &self.report,
        ) else {
            return false;
        };
        constant_time_hex_eq(&expected, &self.signature_hex)
    }
}

fn live_worker_signature(
    key: &[u8],
    worker_id: &str,
    issued_at_ms: u64,
    nonce: &str,
    report: &LiveStrategyDecisionReport,
) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};

    let message = serde_json::to_vec(&(
        "sbe.live-worker-decision.v1",
        worker_id,
        issued_at_ms,
        nonce,
        report,
    ))?;
    let mut normalized_key = [0_u8; 64];
    if key.len() > normalized_key.len() {
        normalized_key[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        normalized_key[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36_u8; 64];
    let mut outer_pad = [0x5c_u8; 64];
    for index in 0..64 {
        inner_pad[index] ^= normalized_key[index];
        outer_pad[index] ^= normalized_key[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_hash);
    let digest = outer.finalize();
    Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn constant_time_hex_eq(expected: &str, supplied: &str) -> bool {
    if expected.len() != supplied.len() {
        return false;
    }
    expected.bytes().zip(supplied.bytes()).fold(0_u8, |diff, (a, b)| diff | (a ^ b)) == 0
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "operation", content = "payload", rename_all = "snake_case")]
pub enum LiveStrategySocketResponse {
    ProfilesApplied {
        strategy: Strategy,
        set_version: u64,
    },
    DecisionAccepted {
        status: u16,
        detail: Option<String>,
    },
    Rejected {
        status: u16,
        detail: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LiveStrategyProfile {
    pub profile_id: String,
    pub profile_symbol: String,
    pub version: u64,
    /// Optional live routing label. `None` is the backward-compatible fallback profile.
    #[serde(default)]
    pub market_regime: Option<String>,
    /// Versioned direction/structure plus volatility routing key.
    #[serde(default)]
    pub market_state_key: Option<String>,
    pub parameters: BTreeMap<String, f64>,
    /// Updated by Learning and delivered through AutoTrader's profile push.
    #[serde(default)]
    pub walk_forward_evidence: Option<StrategyWalkForwardEvidence>,
    /// Regime-conditioned Scout evidence. The live worker selects the bucket
    /// matching the incoming signal and otherwise uses the unconditioned value.
    #[serde(default)]
    pub walk_forward_evidence_by_regime:
        std::collections::BTreeMap<String, StrategyWalkForwardEvidence>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct LivePositionContext {
    pub is_open: bool,
    pub strategy_enabled: bool,
    pub signal_active: Option<bool>,
    pub rebalance_required: bool,
    pub daily_features: Option<DailyStrategySignalFeatures>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "stage", content = "input", rename_all = "snake_case")]
pub enum LiveEvaluationInput {
    Entry {
        signal: StrategyMarketSignal,
        daily_features: Option<DailyStrategySignalFeatures>,
        walk_forward_evidence: Option<StrategyWalkForwardEvidence>,
        /// Present only when one publishable profile policy exactly matches a
        /// source-issued current opportunity in `signal`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        structure_policy_reference: Option<crate::StructurePolicyReference>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        structure_policy_opportunity: Option<crate::StructureAttribution>,
    },
    OpenPosition {
        position: LivePositionContext,
    },
    DatedCarryEntry {
        emitted_at_ms: u64,
        evaluated_at_ms: u64,
        candidate: DatedCarryCandidate,
    },
    Settlement {
        emitted_at_ms: u64,
        evaluated_at_ms: u64,
        spot_symbol: String,
        future_symbol: String,
        expiry_ms: u64,
        spot_exit_twap: f64,
        settlement_price: f64,
        settlement_source: Option<DatedCarrySettlementSource>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LiveEvaluationRequest {
    pub contract_version: u16,
    pub request_id: String,
    pub strategy: Strategy,
    pub symbol: String,
    pub profile: LiveStrategyProfile,
    pub input: LiveEvaluationInput,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveStrategyDecision {
    Enter,
    Hold,
    Exit,
    Rebalance,
    Reject,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveEvaluationErrorCode {
    InvalidRequest,
    UnsupportedVersion,
    WrongStrategy,
    InvalidSymbol,
    InvalidProfile,
    InvalidParameters,
    EvaluationFailed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LiveEvaluationError {
    pub code: LiveEvaluationErrorCode,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LiveEvaluationResponse {
    pub contract_version: u16,
    pub request_id: String,
    pub strategy: Strategy,
    pub symbol: String,
    pub profile_id: String,
    pub profile_symbol: String,
    pub profile_version: u64,
    pub decision: Option<LiveStrategyDecision>,
    pub error: Option<LiveEvaluationError>,
}

/// Map only source-supported detector occurrences relevant to an existing
/// strategy. Missing coverage and unsupported mappings remain explicit.
pub fn strategy_structure_evidence(
    strategy: Strategy,
    signal: &StrategyMarketSignal,
) -> StrategyStructureEvidence {
    use crate::structure_catalogue::{
        STRUCTURE_CATALOGUE, StructureCatalogueCapability, StructureCatalogueFamily as Family,
        structure_catalogue_capability,
    };

    let (mapping, family) = match strategy {
        Strategy::LiveMomentum => ("momentum_continuation", Family::Continuation),
        Strategy::LiveTradeFlow => ("trade_flow_breakout", Family::Continuation),
        Strategy::LiveOrderBook => ("order_book_sweep", Family::Reversal),
        // Absorption pressure has no dedicated pattern detector, but its
        // validated evaluator can consume exact source-issued REV-SFP/REV-123
        // opportunities. Expose those existing source occurrences without
        // treating diagnostic evidence as an executable decision input.
        Strategy::LiveAbsorptionPressure => ("absorption_pressure", Family::Reversal),
        Strategy::LiveRangeMeanReversion => ("range_reversal", Family::Reversal),
        Strategy::LiveVwapDislocation => {
            return unsupported_structure_evidence(
                "No supported VWAP reclaim/rejection source detector is registered.",
            );
        }
        Strategy::DatedCarry => {
            return unsupported_structure_evidence(
                "Dated carry has no applicable price-structure projection contract.",
            );
        }
        _ => {
            return unsupported_structure_evidence(
                "Daily strategy higher-timeframe structure projections are not established.",
            );
        }
    };
    let relevant = |catalogue_id: &str| match mapping {
        "momentum_continuation" => {
            structure_catalogue_capability(catalogue_id)
                == Some(StructureCatalogueCapability::Supported)
                && (catalogue_id.starts_with("CONT-")
                    || matches!(
                        catalogue_id,
                        "CLASS-CHANNEL"
                            | "CLASS-ASCENDING-TRIANGLE"
                            | "CLASS-DESCENDING-TRIANGLE"
                            | "CLASS-SYMMETRIC-TRIANGLE"
                            | "CLASS-RISING-WEDGE"
                            | "CLASS-FALLING-WEDGE"
                    ))
        }
        "trade_flow_breakout" => matches!(catalogue_id, "CONT-BP" | "CONT-H1H2-L1L2"),
        "order_book_sweep" => catalogue_id == "REV-SFP",
        "absorption_pressure" => matches!(catalogue_id, "REV-SFP" | "REV-123"),
        "range_reversal" => matches!(
            catalogue_id,
            "REV-SFP" | "CLASS-CUP" | "CLASS-DOUBLE" | "CLASS-HS"
        ),
        _ => false,
    };
    let relevant_catalogue_ids = STRUCTURE_CATALOGUE
        .iter()
        .filter(|entry| {
            (entry.family == family
                || (mapping == "momentum_continuation"
                    && matches!(
                        entry.id,
                        "CLASS-CHANNEL"
                            | "CLASS-ASCENDING-TRIANGLE"
                            | "CLASS-DESCENDING-TRIANGLE"
                            | "CLASS-SYMMETRIC-TRIANGLE"
                            | "CLASS-RISING-WEDGE"
                            | "CLASS-FALLING-WEDGE"
                    ))
                || (mapping == "range_reversal"
                    && matches!(entry.id, "CLASS-CUP" | "CLASS-DOUBLE" | "CLASS-HS")))
                && relevant(entry.id)
                && structure_catalogue_capability(entry.id)
                    == Some(StructureCatalogueCapability::Supported)
        })
        .map(|entry| entry.id.to_owned())
        .collect::<Vec<_>>();
    let relevant_set = relevant_catalogue_ids
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let mut observations = Vec::new();
    let mut saw_relevant_projection = false;
    for projection in &signal.candle_reversals {
        let Some(catalogue_id) = projection.catalogue_id.as_deref() else {
            continue;
        };
        if !relevant_set.contains(catalogue_id) {
            continue;
        }
        saw_relevant_projection = true;
        let (Some(observed_at_ms), Some(confirmed_at_ms), Some(expiry_at_ms)) = (
            projection.observed_at_ms,
            projection.confirmed_at_ms,
            projection.expiry_at_ms,
        ) else {
            continue;
        };
        if observed_at_ms > signal.timestamp
            || confirmed_at_ms > signal.timestamp
            || expiry_at_ms <= signal.timestamp
            || projection
                .invalidated_at_ms
                .is_some_and(|invalidated| invalidated <= signal.timestamp)
            || projection
                .expired_at_ms
                .is_some_and(|expired| expired <= signal.timestamp)
            || projection
                .terminal_disposition
                .as_ref()
                .is_some_and(|terminal| terminal.source_time_ms <= signal.timestamp)
        {
            continue;
        }
        let Some(attribution) =
            projection.source_attribution(signal.market_regime.as_deref(), None)
        else {
            continue;
        };
        observations.push(StrategyStructureObservation {
            catalogue_id: attribution.catalogue_id,
            detector_id: attribution.detector_id,
            opportunity_cluster_id: attribution.opportunity_cluster_id,
            direction: projection.direction.clone().unwrap_or_default(),
            timeframe_ms: projection.timeframe_ms,
            observed_at_ms,
            confirmed_at_ms,
            expiry_at_ms,
        });
    }
    for projection in &signal.continuations {
        let Some(catalogue_id) = projection.catalogue_id.as_deref() else {
            continue;
        };
        if !relevant_set.contains(catalogue_id) {
            continue;
        }
        saw_relevant_projection = true;
        let confirmed_at_ms = if projection.lifecycle_state.is_some() {
            projection
                .lifecycle_state
                .as_deref()
                .filter(|state| *state == "confirmed")
                .and_then(|_| {
                    projection
                        .cup_geometry
                        .as_ref()
                        .and_then(|geometry| geometry.confirmed_at_ms)
                        .or(projection.retest_at_ms)
                })
        } else {
            projection
                .retest_at_ms
                .or(projection.countertrend_close_at_ms)
                .or_else(|| {
                    projection
                        .trend_swing_confirmation_at_ms
                        .map(|times| times.into_iter().max().unwrap_or_default())
                        .filter(|time| *time > 0)
                })
        };
        let (Some(observed_at_ms), Some(confirmed_at_ms), Some(expiry_at_ms)) = (
            projection.observed_at_ms,
            confirmed_at_ms,
            projection.expiry_at_ms,
        ) else {
            continue;
        };
        if projection.result != "match"
            || projection
                .lifecycle_state
                .as_deref()
                .is_some_and(|state| state != "confirmed")
            || projection
                .cup_geometry
                .as_ref()
                .and_then(|geometry| geometry.invalidated_at_ms)
                .is_some_and(|invalidated| invalidated <= signal.timestamp)
            || projection
                .cup_geometry
                .as_ref()
                .and_then(|geometry| geometry.expired_at_ms)
                .is_some_and(|expired| expired <= signal.timestamp)
        {
            continue;
        }
        if observed_at_ms > signal.timestamp
            || confirmed_at_ms > signal.timestamp
            || expiry_at_ms <= signal.timestamp
        {
            continue;
        }
        let Some(attribution) =
            projection.source_attribution(signal.market_regime.as_deref(), None)
        else {
            continue;
        };
        observations.push(StrategyStructureObservation {
            catalogue_id: attribution.catalogue_id,
            detector_id: attribution.detector_id,
            opportunity_cluster_id: attribution.opportunity_cluster_id,
            direction: projection.direction.clone().unwrap_or_default(),
            timeframe_ms: projection.timeframe_ms,
            observed_at_ms,
            confirmed_at_ms,
            expiry_at_ms,
        });
    }
    observations.sort_by(|left, right| {
        (
            &left.catalogue_id,
            &left.detector_id,
            &left.opportunity_cluster_id,
        )
            .cmp(&(
                &right.catalogue_id,
                &right.detector_id,
                &right.opportunity_cluster_id,
            ))
    });
    observations.dedup_by(|left, right| {
        left.catalogue_id == right.catalogue_id
            && left.detector_id == right.detector_id
            && left.opportunity_cluster_id == right.opportunity_cluster_id
    });
    let status = if observations.is_empty() {
        StructureEvidenceStatus::Unavailable
    } else {
        StructureEvidenceStatus::Available
    };
    let gap = observations.is_empty().then(|| {
        if saw_relevant_projection {
            "Relevant projection is unavailable, stale, expired or lacks exact supported source identity.".to_owned()
        } else {
            "No applicable source-issued structure observation is present; acquisition/projection coverage remains open.".to_owned()
        }
    });
    StrategyStructureEvidence {
        schema_version: 1,
        status,
        relevant_catalogue_ids,
        observations,
        gap,
    }
}

fn unsupported_structure_evidence(reason: &str) -> StrategyStructureEvidence {
    StrategyStructureEvidence {
        schema_version: 1,
        status: StructureEvidenceStatus::Unsupported,
        relevant_catalogue_ids: Vec::new(),
        observations: Vec::new(),
        gap: Some(reason.to_owned()),
    }
}

#[cfg(test)]
mod strategy_structure_evidence_tests {
    use super::*;
    use crate::{SignalDirection, StrategyDecision, StrategySignal};

    fn source_continuation(expiry_at_ms: u64, include_identity: bool) -> StrategyMarketSignal {
        let detector_parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("minimum_breakout_clearance_atr".to_owned(), 0.05),
            ("maximum_retest_tolerance_atr".to_owned(), 0.25),
            ("maximum_retest_bars".to_owned(), 10.0),
        ]);
        let mut signal = StrategyMarketSignal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 0.8,
            timestamp: 150,
            components: crate::SignalComponents {
                momentum_10s_percent: Some(0.1),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut projection = crate::StructureContinuationProjection {
            detector_id: "CONT-BP:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            observed_at_ms: Some(100),
            boundary_level: Some(100.0),
            breakout_at_ms: Some(90),
            retest_at_ms: Some(100),
            atr_at_breakout: Some(2.0),
            retest_tolerance_atr: Some(0.25),
            expiry_at_ms: Some(expiry_at_ms),
            ..Default::default()
        };
        if include_identity {
            projection.opportunity_cluster_id = Some("op1-0123456789abcdef0123456789abcdef".into());
            projection.catalogue_id = Some("CONT-BP".into());
            projection.opportunity_identity_version = Some(1);
            projection.detector_version = Some("CONT-BP:v1".into());
            projection.variant_id = Some("breakout-retest".into());
            projection.parameters_sha256 = Some(
                crate::StructureAttribution::parameters_sha256_for(&detector_parameters)
                    .strip_prefix("sha256:")
                    .expect("source hash is SHA-256")
                    .to_owned(),
            );
            projection.parameters = Some(detector_parameters);
        }
        signal.continuations.push(projection);
        signal
    }

    fn source_fakey() -> StrategyMarketSignal {
        let parameters = BTreeMap::from([
            ("bars_required".to_owned(), 3.0),
            ("inside_bar_containment_inclusive".to_owned(), 1.0),
            ("single_boundary_break_only".to_owned(), 1.0),
            ("breakout_close_strictly_beyond_boundary".to_owned(), 1.0),
            ("reentry_close_inclusive_inside_range".to_owned(), 1.0),
            ("maximum_reentry_bars".to_owned(), 5.0),
            (
                "invalidation_close_beyond_failed_break_extreme".to_owned(),
                1.0,
            ),
            ("expiry_bars_after_breakout".to_owned(), 5.0),
        ]);
        let mut signal = StrategyMarketSignal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 0.8,
            timestamp: 239_999,
            components: crate::SignalComponents {
                momentum_10s_percent: Some(0.1),
                ..Default::default()
            },
            ..Default::default()
        };
        signal
            .continuations
            .push(crate::StructureContinuationProjection {
                detector_id: "CONT-FAKEY:v1".into(),
                result: "match".into(),
                direction: Some("bearish".into()),
                timeframe_ms: 60_000,
                availability: "available".into(),
                market_stream_status: "continuous".into(),
                observed_at_ms: Some(239_999),
                boundary_level: Some(102.0),
                breakout_at_ms: Some(179_999),
                retest_at_ms: Some(239_999),
                expiry_at_ms: Some(480_000),
                lifecycle_state: Some("confirmed".into()),
                opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                catalogue_id: Some("CONT-FAKEY".into()),
                opportunity_identity_version: Some(1),
                detector_version: Some("CONT-FAKEY:v1".into()),
                variant_id: Some("default".into()),
                parameters_sha256: Some(
                    crate::StructureAttribution::parameters_sha256_for(&parameters)
                        .strip_prefix("sha256:")
                        .unwrap()
                        .to_owned(),
                ),
                parameters: Some(parameters),
                ..Default::default()
            });
        signal
    }

    #[test]
    fn validated_source_evidence_is_additive_and_does_not_change_strategy_decision() {
        let with_source = source_continuation(200, true);
        let mut feature_off = with_source.clone();
        feature_off.continuations.clear();
        let parameters = BTreeMap::from([
            ("minimum_momentum".into(), 0.0),
            ("minimum_signal_strength".into(), 0.0),
        ]);
        let with_input = StrategySignal::entry(&with_source, &parameters);
        let off_input = StrategySignal::entry(&feature_off, &parameters);
        assert_eq!(with_input.direction, Some(SignalDirection::Long));
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&with_input).unwrap(),
            StrategyDecision::Enter
        );
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&with_input).unwrap(),
            Strategy::LiveMomentum.evaluate(&off_input).unwrap(),
            "diagnostics must not affect entry decision fields"
        );

        let evidence = strategy_structure_evidence(Strategy::LiveMomentum, &with_source);
        assert_eq!(evidence.schema_version, 1);
        assert_eq!(evidence.status, StructureEvidenceStatus::Available);
        assert!(
            evidence
                .relevant_catalogue_ids
                .contains(&"CONT-BP".to_owned())
        );
        assert_eq!(evidence.observations.len(), 1);
        assert_eq!(
            evidence.observations[0].opportunity_cluster_id,
            "op1-0123456789abcdef0123456789abcdef"
        );
        let report = LiveStrategyDecisionReport {
            contract_version: LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: "event-1".into(),
            event_identity_version: LIVE_STRATEGY_EVENT_ID_VERSION,
            episode_id: "episode-1".into(),
            strategy: Strategy::LiveMomentum,
            symbol: with_source.symbol.clone(),
            profile_id: "profile-1".into(),
            profile_version: 1,
            parameter_hash: "profile-1".into(),
            event_time_ms: with_source.timestamp,
            decision: LiveStrategyDecision::Enter,
            reason: None,
            walk_forward_evidence: None,
            signal: with_source.clone(),
            structure_evidence: Some(evidence.clone()),
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        let report_wire = serde_json::to_value(&report).unwrap();
        assert_eq!(report_wire["structure_evidence"]["status"], "available");
        let restored: LiveStrategyDecisionReport = serde_json::from_value(report_wire).unwrap();
        assert_eq!(restored.structure_evidence, Some(evidence));

        let feature_off_evidence =
            strategy_structure_evidence(Strategy::LiveMomentum, &feature_off);
        assert_eq!(
            feature_off_evidence.status,
            StructureEvidenceStatus::Unavailable
        );
        assert!(feature_off_evidence.observations.is_empty());
        assert!(feature_off_evidence.gap.is_some());
    }

    #[test]
    fn live_worker_signature_binds_sender_time_nonce_and_complete_report() {
        let key = b"test-live-worker-secret-key-32-bytes!";
        let report = LiveStrategyDecisionReport {
            contract_version: LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: "event-auth-1".into(),
            event_identity_version: LIVE_STRATEGY_EVENT_ID_VERSION,
            episode_id: "episode-auth-1".into(),
            strategy: Strategy::LiveMomentum,
            symbol: "BTC-USDT".into(),
            profile_id: "profile-auth-1".into(),
            profile_version: 4,
            parameter_hash: "profile-auth-1".into(),
            event_time_ms: 1_800_000_000_000,
            decision: LiveStrategyDecision::Enter,
            reason: None,
            walk_forward_evidence: None,
            signal: StrategyMarketSignal::default(),
            structure_evidence: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        let envelope = AuthenticatedLiveStrategyDecision::sign(
            Strategy::LiveMomentum,
            key,
            1_800_000_000_100,
            "worker-1234567890-1".into(),
            report.clone(),
        )
        .unwrap();
        assert!(envelope.verify(key, 1_800_000_000_100));
        assert!(!envelope.verify(b"another-live-worker-secret-key-32!", 1_800_000_000_100));
        assert!(!envelope.verify(key, 1_800_000_010_101), "expired request must fail closed");

        let mut changed_sender = envelope.clone();
        changed_sender.worker_id = Strategy::LiveTradeFlow.as_str().into();
        assert!(!changed_sender.verify(key, 1_800_000_000_100));
        let mut changed_nonce = envelope.clone();
        changed_nonce.nonce.push('x');
        assert!(!changed_nonce.verify(key, 1_800_000_000_100));
        let mut changed_report = envelope;
        changed_report.report.symbol = "ETH-USDT".into();
        assert!(!changed_report.verify(key, 1_800_000_000_100));
        assert!(AuthenticatedLiveStrategyDecision::sign(
            Strategy::LiveTradeFlow,
            key,
            1_800_000_000_100,
            "worker-1234567890-2".into(),
            report,
        )
        .is_err(), "a worker cannot attest for another configured strategy");
    }

    #[test]
    fn fakey_source_evidence_reaches_existing_live_momentum_without_changing_decision() {
        let with_source = source_fakey();
        let mut feature_off = with_source.clone();
        feature_off.continuations.clear();
        let parameters = BTreeMap::from([
            ("minimum_momentum".into(), 0.0),
            ("minimum_signal_strength".into(), 0.0),
        ]);
        let with_input = StrategySignal::entry(&with_source, &parameters);
        let off_input = StrategySignal::entry(&feature_off, &parameters);
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&with_input).unwrap(),
            StrategyDecision::Enter
        );
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&with_input).unwrap(),
            Strategy::LiveMomentum.evaluate(&off_input).unwrap(),
            "FAKEY is source evidence only and cannot alter the existing strategy decision"
        );

        let evidence = strategy_structure_evidence(Strategy::LiveMomentum, &with_source);
        assert_eq!(evidence.status, StructureEvidenceStatus::Available);
        assert!(
            evidence
                .relevant_catalogue_ids
                .contains(&"CONT-FAKEY".to_owned())
        );
        let observation = evidence
            .observations
            .iter()
            .find(|observation| observation.catalogue_id == "CONT-FAKEY")
            .expect("existing LiveMomentum route exposes exact FAKey lineage");
        assert_eq!(
            observation.opportunity_cluster_id,
            "op1-0123456789abcdef0123456789abcdef"
        );
        assert_eq!(observation.detector_id, "CONT-FAKEY:v1");
        assert_eq!(observation.direction, "bearish");
        assert_eq!(observation.confirmed_at_ms, 239_999);
    }

    #[test]
    fn causal_structure_evidence_preserves_mirrored_negative_and_boundary_baselines() {
        let parameters = BTreeMap::from([
            ("minimum_momentum".into(), 0.02),
            ("minimum_signal_strength".into(), 0.0),
        ]);
        let bullish = source_continuation(200, true);
        let mut bearish = source_continuation(200, true);
        bearish.direction = "bearish".into();
        bearish.components.momentum_10s_percent = Some(-0.1);
        bearish.continuations[0].direction = Some("bearish".into());

        let mut negative_momentum = source_continuation(200, true);
        negative_momentum.components.momentum_10s_percent = Some(0.01);

        let mut threshold_boundary = source_continuation(200, true);
        threshold_boundary.components.momentum_10s_percent = Some(0.02);

        let stale_boundary = source_continuation(150, true);
        let mut watch = source_continuation(200, true);
        watch.continuations[0].result = "watch".into();
        watch.continuations[0].retest_at_ms = None;

        for (signal, expected_evidence, expected_decision) in [
            (
                &bullish,
                StructureEvidenceStatus::Available,
                StrategyDecision::Enter,
            ),
            (
                &bearish,
                StructureEvidenceStatus::Available,
                StrategyDecision::Enter,
            ),
            (
                &negative_momentum,
                StructureEvidenceStatus::Available,
                StrategyDecision::Reject,
            ),
            (
                &threshold_boundary,
                StructureEvidenceStatus::Available,
                StrategyDecision::Reject,
            ),
            (
                &stale_boundary,
                StructureEvidenceStatus::Unavailable,
                StrategyDecision::Enter,
            ),
            (
                &watch,
                StructureEvidenceStatus::Unavailable,
                StrategyDecision::Enter,
            ),
        ] {
            let evidence = strategy_structure_evidence(Strategy::LiveMomentum, signal);
            assert_eq!(evidence.status, expected_evidence);
            let with_structure = StrategySignal::entry(signal, &parameters);
            let mut feature_off_signal = signal.clone();
            feature_off_signal.continuations.clear();
            let feature_off = StrategySignal::entry(&feature_off_signal, &parameters);
            let with_decision = Strategy::LiveMomentum.evaluate(&with_structure).unwrap();
            let baseline_decision = Strategy::LiveMomentum.evaluate(&feature_off).unwrap();
            assert_eq!(with_decision, expected_decision);
            assert_eq!(with_decision, baseline_decision);
        }
    }

    #[test]
    fn stale_or_unattributed_evidence_and_unsupported_strategy_mappings_are_explicit() {
        let expired = source_continuation(149, true);
        let expiry_boundary = source_continuation(150, true);
        let invalid_identity = source_continuation(200, false);
        let mut watch = source_continuation(200, true);
        watch.continuations[0].result = "watch".into();
        watch.continuations[0].retest_at_ms = None;
        let mut breakout_only = source_continuation(200, true);
        breakout_only.continuations[0].retest_at_ms = None;
        for signal in [
            &expired,
            &expiry_boundary,
            &invalid_identity,
            &watch,
            &breakout_only,
        ] {
            let evidence = strategy_structure_evidence(Strategy::LiveTradeFlow, signal);
            assert_eq!(evidence.status, StructureEvidenceStatus::Unavailable);
            assert!(evidence.observations.is_empty());
            assert!(evidence.gap.is_some());
        }
        let mut invalidated = source_reversal();
        assert_eq!(
            strategy_structure_evidence(Strategy::LiveOrderBook, &invalidated).status,
            StructureEvidenceStatus::Available,
            "the fixture must first pass exact source attribution"
        );
        invalidated.candle_reversals[0].invalidated_at_ms = Some(invalidated.timestamp);
        let invalidated_evidence =
            strategy_structure_evidence(Strategy::LiveOrderBook, &invalidated);
        assert_eq!(
            invalidated_evidence.status,
            StructureEvidenceStatus::Unavailable
        );
        assert!(invalidated_evidence.observations.is_empty());
        let vwap = strategy_structure_evidence(
            Strategy::LiveVwapDislocation,
            &source_continuation(200, true),
        );
        assert_eq!(vwap.status, StructureEvidenceStatus::Unsupported);
        assert!(vwap.gap.unwrap().contains("No supported VWAP"));
        let absorption_reversal =
            strategy_structure_evidence(Strategy::LiveAbsorptionPressure, &source_reversal());
        assert_eq!(
            absorption_reversal.status,
            StructureEvidenceStatus::Available,
            "absorption consumes only its exact supported reversal policy sources"
        );
        assert!(
            absorption_reversal
                .relevant_catalogue_ids
                .contains(&"REV-SFP".to_owned())
        );
        let absorption_continuation = strategy_structure_evidence(
            Strategy::LiveAbsorptionPressure,
            &source_continuation(200, true),
        );
        assert_eq!(
            absorption_continuation.status,
            StructureEvidenceStatus::Unavailable
        );
        assert!(absorption_continuation.observations.is_empty());
        assert!(absorption_continuation.gap.is_some());

        for strategy in [Strategy::DatedCarry, Strategy::Donchian55Btc200] {
            let evidence = strategy_structure_evidence(strategy, &source_continuation(200, true));
            assert_eq!(evidence.status, StructureEvidenceStatus::Unsupported);
            assert!(evidence.observations.is_empty());
            assert!(evidence.gap.is_some_and(|gap| !gap.trim().is_empty()));
        }
    }

    #[test]
    fn every_declared_live_strategy_mapping_exposes_only_exact_supported_occurrences() {
        let continuation = source_continuation(200, true);
        for strategy in [Strategy::LiveMomentum, Strategy::LiveTradeFlow] {
            let evidence = strategy_structure_evidence(strategy, &continuation);
            assert_eq!(evidence.status, StructureEvidenceStatus::Available);
            assert!(evidence.relevant_catalogue_ids.contains(&"CONT-BP".into()));
            assert_eq!(evidence.observations.len(), 1);
            assert_eq!(evidence.observations[0].catalogue_id, "CONT-BP");
            assert_eq!(evidence.observations[0].confirmed_at_ms, 100);
        }

        let reversal = source_reversal();
        let order_book = strategy_structure_evidence(Strategy::LiveOrderBook, &reversal);
        assert_eq!(order_book.status, StructureEvidenceStatus::Available);
        assert_eq!(order_book.observations.len(), 1);
        assert_eq!(order_book.observations[0].catalogue_id, "REV-SFP");

        let mut range = source_reversal();
        let double = source_pattern(
            "CLASS-DOUBLE:v1",
            "bearish",
            vec![(10, 95.0), (20, 100.0), (30, 94.0), (40, 100.0)],
            3,
            100.0,
            Some(90.0),
        );
        let inverse_hs = source_pattern(
            "CLASS-HS:v1",
            "bullish",
            vec![
                (10, 105.0),
                (20, 101.0),
                (30, 95.0),
                (40, 102.0),
                (50, 106.0),
            ],
            2,
            95.0,
            Some(112.0),
        );
        range.candle_reversals.extend(double.candle_reversals);
        range.candle_reversals.extend(inverse_hs.candle_reversals);
        let range_evidence = strategy_structure_evidence(Strategy::LiveRangeMeanReversion, &range);
        assert_eq!(range_evidence.status, StructureEvidenceStatus::Available);
        for catalogue_id in ["REV-SFP", "CLASS-DOUBLE", "CLASS-HS"] {
            assert!(
                range_evidence
                    .relevant_catalogue_ids
                    .iter()
                    .any(|id| id == catalogue_id)
            );
            assert!(
                range_evidence
                    .observations
                    .iter()
                    .any(|observation| observation.catalogue_id == catalogue_id)
            );
        }

        for direction_fixture in [
            source_pattern(
                "CLASS-CHANNEL:v1",
                "bullish",
                vec![(10, 102.0), (20, 99.0), (30, 104.0), (40, 101.0)],
                3,
                101.0,
                None,
            ),
            source_pattern(
                "CLASS-CHANNEL:v1",
                "bearish",
                vec![(10, 105.0), (20, 102.0), (30, 103.0), (40, 100.0)],
                2,
                103.0,
                None,
            ),
        ] {
            let momentum = strategy_structure_evidence(Strategy::LiveMomentum, &direction_fixture);
            assert_eq!(momentum.status, StructureEvidenceStatus::Available);
            assert!(
                momentum
                    .relevant_catalogue_ids
                    .contains(&"CLASS-CHANNEL".into())
            );
            assert_eq!(momentum.observations.len(), 1);
            assert_eq!(momentum.observations[0].catalogue_id, "CLASS-CHANNEL");
        }

        for (detector, direction, pivots, anchor, invalidation, target) in [
            (
                "CLASS-RISING-WEDGE:v1",
                "bullish",
                vec![(10, 110.0), (20, 95.0), (30, 112.0), (40, 99.0)],
                3,
                99.0,
                130.0,
            ),
            (
                "CLASS-FALLING-WEDGE:v1",
                "bearish",
                vec![(10, 110.0), (20, 95.0), (30, 105.5), (40, 93.0)],
                2,
                105.5,
                80.0,
            ),
        ] {
            let signal = source_pattern(
                detector,
                direction,
                pivots,
                anchor,
                invalidation,
                Some(target),
            );
            let evidence = strategy_structure_evidence(Strategy::LiveMomentum, &signal);
            assert_eq!(
                evidence.status,
                StructureEvidenceStatus::Available,
                "{detector}"
            );
            let catalogue = detector.trim_end_matches(":v1");
            assert!(
                evidence
                    .relevant_catalogue_ids
                    .iter()
                    .any(|id| id == catalogue)
            );
            assert_eq!(evidence.observations.len(), 1, "{detector}");
            assert_eq!(evidence.observations[0].catalogue_id, catalogue);
            assert_eq!(evidence.observations[0].detector_id, detector);
            assert_eq!(evidence.observations[0].direction, direction);
        }
    }

    fn source_reversal() -> StrategyMarketSignal {
        let parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("penetration_atr_max".to_owned(), 0.25),
        ]);
        let parameters_sha256 = crate::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
        let mut signal = StrategyMarketSignal {
            symbol: "BTC-USDT".into(),
            direction: "bearish".into(),
            timestamp: 150,
            market_regime: Some("trend".into()),
            ..Default::default()
        };
        signal
            .candle_reversals
            .push(crate::StructureReversalProjection {
                detector_id: "REV-SFP:v1".into(),
                result: "match".into(),
                direction: Some("bearish".into()),
                timeframe_ms: 60_000,
                availability: "available".into(),
                market_stream_status: "continuous".into(),
                observed_at_ms: Some(100),
                level: Some(100.0),
                sweep_extreme: Some(101.0),
                target_level: Some(98.0),
                atr_at_sweep: Some(2.0),
                penetration_atr: Some(0.2),
                occurred_at_ms: Some(90),
                detected_at_ms: Some(95),
                confirmed_at_ms: Some(100),
                expiry_at_ms: Some(200),
                confirmation_bars: Some(1),
                opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                catalogue_id: Some("REV-SFP".into()),
                opportunity_identity_version: Some(1),
                detector_version: Some("REV-SFP:v1".into()),
                variant_id: Some("default".into()),
                parameters_sha256: Some(parameters_sha256),
                parameters: Some(parameters),
                ..Default::default()
            });
        signal
    }

    fn source_pattern(
        detector_id: &str,
        direction: &str,
        pivots: Vec<(u64, f64)>,
        invalidation_anchor_index: usize,
        invalidation_level: f64,
        target_level: Option<f64>,
    ) -> StrategyMarketSignal {
        let parameters = if detector_id.ends_with("-WEDGE:v1") {
            let rising = detector_id == "CLASS-RISING-WEDGE:v1";
            BTreeMap::from([
                ("confirmed_pivots".to_owned(), 4.0),
                ("wedge_shape".to_owned(), if rising { 1.0 } else { 2.0 }),
                ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_initial_width_atr".to_owned(), 0.5),
                ("maximum_initial_width_atr".to_owned(), 8.0),
                ("minimum_width_reduction_fraction".to_owned(), 0.10),
                ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
                ("expiry_bars_after_breakout".to_owned(), 10.0),
                ("pivot_left".to_owned(), 2.0),
                ("pivot_right".to_owned(), 2.0),
            ])
        } else {
            BTreeMap::from([
                ("pivot_left".to_owned(), 2.0),
                ("pivot_right".to_owned(), 2.0),
            ])
        };
        let parameters_sha256 = crate::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
        let pivot_times = pivots.iter().map(|(at, _)| *at).collect::<Vec<_>>();
        let detection_times = pivot_times
            .iter()
            .map(|at| at.saturating_add(10))
            .collect::<Vec<_>>();
        let confirmation_times = detection_times.clone();
        let latest_detection = *detection_times
            .last()
            .expect("classical pattern fixtures include pivots");
        let mut signal = StrategyMarketSignal {
            symbol: "BTC-USDT".into(),
            direction: direction.into(),
            timestamp: 150,
            market_regime: Some("trend".into()),
            ..Default::default()
        };
        signal
            .candle_reversals
            .push(crate::StructureReversalProjection {
                detector_id: detector_id.into(),
                result: "match".into(),
                direction: Some(direction.into()),
                timeframe_ms: 60_000,
                availability: "available".into(),
                market_stream_status: "continuous".into(),
                observed_at_ms: Some(100),
                occurred_at_ms: Some(10),
                detected_at_ms: Some(latest_detection),
                confirmed_at_ms: Some(70),
                expiry_at_ms: Some(200),
                pattern_geometry: Some(crate::StructurePatternGeometry {
                    detector_id: detector_id.into(),
                    observed_at_ms: Some(100),
                    pivots: Some(pivots),
                    pivot_detection_at_ms: Some(detection_times),
                    pivot_confirmation_at_ms: Some(confirmation_times),
                    invalidation_anchor_index: Some(invalidation_anchor_index),
                    invalidation_level: Some(invalidation_level),
                    target_level,
                    occurred_at_ms: Some(10),
                    detected_at_ms: Some(latest_detection),
                    confirmed_at_ms: Some(70),
                    expiry_at_ms: Some(200),
                    ..Default::default()
                }),
                opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                catalogue_id: crate::structure_catalogue::structure_catalogue_id_for_detector(
                    detector_id,
                )
                .map(str::to_owned),
                opportunity_identity_version: Some(1),
                detector_version: Some(detector_id.into()),
                variant_id: Some("default".into()),
                parameters_sha256: Some(parameters_sha256),
                parameters: Some(parameters),
                ..Default::default()
            });
        signal
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Objective9SourceDisposition {
        ExistingConsumer {
            catalogue_ids: &'static [&'static str],
            directions: &'static [&'static str],
            horizon: &'static str,
        },
        AcquisitionGap {
            reason: &'static str,
            direction_scope: &'static str,
            horizon: &'static str,
        },
        NotApplicable {
            reason: &'static str,
            horizon: &'static str,
        },
    }

    fn objective9_source_disposition(strategy: Strategy) -> Objective9SourceDisposition {
        use Objective9SourceDisposition as Disposition;

        match strategy {
            Strategy::LiveMomentum => Disposition::ExistingConsumer {
                catalogue_ids: &["CONT-BP", "CLASS-CHANNEL", "CLASS-ASCENDING-TRIANGLE"],
                directions: &["bullish", "bearish"],
                horizon: "source-declared projection timeframe",
            },
            Strategy::LiveTradeFlow => Disposition::ExistingConsumer {
                catalogue_ids: &["CONT-BP", "CONT-H1H2-L1L2"],
                directions: &["bullish", "bearish"],
                horizon: "source-declared projection timeframe",
            },
            Strategy::LiveOrderBook => Disposition::ExistingConsumer {
                catalogue_ids: &["REV-SFP"],
                directions: &["bullish", "bearish"],
                horizon: "source-declared projection timeframe",
            },
            Strategy::LiveAbsorptionPressure => Disposition::ExistingConsumer {
                catalogue_ids: &["REV-SFP", "REV-123"],
                directions: &["bullish", "bearish"],
                horizon: "source-declared projection timeframe",
            },
            Strategy::LiveRangeMeanReversion => Disposition::ExistingConsumer {
                catalogue_ids: &["REV-SFP", "CLASS-CUP", "CLASS-DOUBLE", "CLASS-HS"],
                directions: &["bullish", "bearish"],
                horizon: "source-declared projection timeframe",
            },
            Strategy::LiveVwapDislocation => Disposition::AcquisitionGap {
                reason: "No source-backed VWAP reclaim/rejection pattern consumer is registered.",
                direction_scope: "live long/short; no applicable structural source",
                horizon: "VWAP lookback is not a structure-projection horizon",
            },
            Strategy::DatedCarry => Disposition::NotApplicable {
                reason: "Dated carry is sourced from candidate/settlement contracts, not price structures.",
                horizon: "dated-futures expiry/settlement contract",
            },
            _ => Disposition::AcquisitionGap {
                reason: "Daily higher-timeframe structure source acquisition/projection is absent.",
                direction_scope: "registered daily entries are bullish-only",
                horizon: "daily higher-timeframe source unavailable",
            },
        }
    }

    #[test]
    fn objective9_source_disposition_matrix_covers_every_registered_strategy() {
        use Objective9SourceDisposition as Disposition;

        // This explicit registry lock forces each newly registered strategy
        // to receive an Objective 9 source disposition before it can inherit
        // a broad fallback classification.
        let expected_registry = [
            Strategy::LiveMomentum,
            Strategy::LiveTradeFlow,
            Strategy::LiveOrderBook,
            Strategy::LiveVwapDislocation,
            Strategy::LiveAbsorptionPressure,
            Strategy::LiveRangeMeanReversion,
            Strategy::Donchian55Btc200,
            Strategy::Donchian20Sma200,
            Strategy::Donchian20Btc200,
            Strategy::Donchian10Btc200,
            Strategy::Donchian20Btc200Hold3,
            Strategy::RiskAdjustedTrendPortfolio,
            Strategy::TrendSleevesBtc200,
            Strategy::Trend50200,
            Strategy::RelativeStrength90Sma200,
            Strategy::RiskAdjustedMonthlyMomentum,
            Strategy::Rsi2OversoldRebound,
            Strategy::DatedCarry,
        ];
        let registered = Strategy::all().collect::<Vec<_>>();
        assert_eq!(registered, expected_registry);
        assert_eq!(
            registered
                .iter()
                .enumerate()
                .filter(|(index, strategy)| {
                    !registered[..*index]
                        .iter()
                        .any(|previous| previous == *strategy)
                })
                .count(),
            registered.len(),
            "registry entries must be unique"
        );

        let source_absent = StrategyMarketSignal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 1.0,
            timestamp: 150,
            ..Default::default()
        };
        for strategy in registered {
            let disposition = objective9_source_disposition(strategy);
            let evidence = strategy_structure_evidence(strategy, &source_absent);
            assert!(evidence.observations.is_empty(), "{}", strategy.as_str());
            assert!(
                evidence
                    .gap
                    .as_deref()
                    .is_some_and(|reason| !reason.trim().is_empty()),
                "{} must expose a source gap when no source occurrence is present",
                strategy.as_str()
            );

            match disposition {
                Disposition::ExistingConsumer {
                    catalogue_ids,
                    directions,
                    horizon,
                } => {
                    assert_eq!(evidence.status, StructureEvidenceStatus::Unavailable);
                    assert!(!horizon.is_empty());
                    assert_eq!(directions, ["bullish", "bearish"]);
                    for catalogue_id in catalogue_ids {
                        assert!(
                            evidence
                                .relevant_catalogue_ids
                                .iter()
                                .any(|id| id == catalogue_id),
                            "{} must retain its declared supported source {catalogue_id}",
                            strategy.as_str()
                        );
                    }
                }
                Disposition::AcquisitionGap {
                    reason,
                    direction_scope,
                    horizon,
                } => {
                    assert_eq!(evidence.status, StructureEvidenceStatus::Unsupported);
                    assert!(!reason.trim().is_empty());
                    assert!(!direction_scope.trim().is_empty());
                    assert!(!horizon.trim().is_empty());
                }
                Disposition::NotApplicable { reason, horizon } => {
                    assert_eq!(evidence.status, StructureEvidenceStatus::Unsupported);
                    assert!(!reason.trim().is_empty());
                    assert!(!horizon.trim().is_empty());
                }
            }

            let parameters = strategy
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            let input = StrategySignal::entry(&source_absent, &parameters);
            let decision = strategy.evaluate(&input).unwrap();
            assert_ne!(
                decision,
                StrategyDecision::Enter,
                "source-absent disposition cannot create an entry for {}",
                strategy.as_str()
            );
        }
    }

    #[test]
    fn objective9_existing_consumers_cover_mirrored_source_directions_and_source_horizons() {
        for strategy in [Strategy::LiveMomentum, Strategy::LiveTradeFlow] {
            for direction in ["bullish", "bearish"] {
                let mut signal = source_continuation(200, true);
                signal.direction = direction.into();
                signal.continuations[0].direction = Some(direction.into());
                let evidence = strategy_structure_evidence(strategy, &signal);
                assert_eq!(evidence.status, StructureEvidenceStatus::Available);
                assert!(
                    evidence.observations.iter().any(|observation| {
                        observation.catalogue_id == "CONT-BP"
                            && observation.direction == direction
                            && observation.timeframe_ms > 0
                            && observation.observed_at_ms <= observation.confirmed_at_ms
                            && observation.confirmed_at_ms < observation.expiry_at_ms
                    }),
                    "{} {direction}",
                    strategy.as_str()
                );
            }
        }

        for strategy in [
            Strategy::LiveOrderBook,
            Strategy::LiveAbsorptionPressure,
            Strategy::LiveRangeMeanReversion,
        ] {
            for direction in ["bullish", "bearish"] {
                let mut signal = source_reversal();
                signal.direction = direction.into();
                signal.candle_reversals[0].direction = Some(direction.into());
                if direction == "bullish" {
                    // Mirror the source occurrence too: a bullish REV-SFP
                    // sweeps below support and targets above the level.
                    signal.candle_reversals[0].sweep_extreme = Some(99.0);
                    signal.candle_reversals[0].target_level = Some(102.0);
                }
                let evidence = strategy_structure_evidence(strategy, &signal);
                assert_eq!(
                    evidence.status,
                    StructureEvidenceStatus::Available,
                    "{} {direction}: {evidence:?}",
                    strategy.as_str()
                );
                assert!(
                    evidence.observations.iter().any(|observation| {
                        observation.catalogue_id == "REV-SFP"
                            && observation.direction == direction
                            && observation.timeframe_ms > 0
                            && observation.observed_at_ms <= observation.confirmed_at_ms
                            && observation.confirmed_at_ms < observation.expiry_at_ms
                    }),
                    "{} {direction}",
                    strategy.as_str()
                );
            }
        }
    }

    #[test]
    fn legacy_live_strategy_report_decodes_without_structure_evidence() {
        let legacy = serde_json::json!({
            "contract_version": 1,
            "event_id": "legacy",
            "event_identity_version": 1,
            "episode_id": "episode-legacy",
            "strategy": "live-momentum",
            "symbol": "BTC-USDT",
            "profile_id": "profile",
            "profile_version": 1,
            "parameter_hash": "profile",
            "event_time_ms": 100,
            "decision": "reject",
            "reason": null,
            "walk_forward_evidence": null,
            "signal": {"symbol":"BTC-USDT", "direction":"bullish", "timestamp":100}
        });
        let decoded: LiveStrategyDecisionReport = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.structure_evidence, None);
        assert!(
            serde_json::to_value(decoded)
                .unwrap()
                .get("structure_evidence")
                .is_none()
        );
    }
}

#[cfg(test)]
mod socket_contract_tests {
    use super::*;

    #[test]
    fn candidate_configuration_identity_is_optional_for_legacy_decisions() {
        assert_eq!(
            candidate_configuration_identity_from_decision(None),
            Ok(None)
        );
        let legacy = serde_json::json!({"learning_profile_id":"legacy-profile"});
        assert_eq!(
            candidate_configuration_identity_from_decision(Some(&legacy)),
            Ok(None)
        );

        let identity = crate::CandidateConfigurationIdentity {
            candidate_id: "QEPR00270".into(),
            configuration_version: 3,
            content_hash: format!("sha256:{}", "a".repeat(64)),
        };
        let decision = serde_json::json!({
            "candidate_configuration_identity": identity,
        });
        assert_eq!(
            candidate_configuration_identity_from_decision(Some(&decision)),
            Ok(Some(identity))
        );

        let malformed = serde_json::json!({
            "candidate_configuration_identity": {
                "candidateId":"QEPR00270",
                "configurationVersion":0,
                "contentHash":"sha256:bad"
            }
        });
        assert_eq!(
            candidate_configuration_identity_from_decision(Some(&malformed)),
            Err("invalid_candidate_configuration_identity")
        );
    }

    #[test]
    fn learning_profile_notification_contains_only_identity_and_version() {
        let snapshot: crate::LearnedProfileSnapshot = serde_json::from_value(serde_json::json!({
            "profiles": [{
                "profile_id": "profile-b", "version": 3, "symbol": "BTC-USDT",
                "strategy": "live-momentum", "parameters": {}
            }, {
                "profile_id": "profile-a", "version": 7, "symbol": "ETH-USDT",
                "strategy": "live-momentum", "parameters": {}
            }],
            "strategy_size_multipliers": {},
        }))
        .unwrap();
        let notification = crate::LearningProfileUpdated::from_snapshot(&snapshot);
        assert!(notification.is_valid());
        assert_eq!(
            notification.profiles,
            [
                crate::LearningProfileVersion {
                    profile_id: "profile-a".into(),
                    version: 7
                },
                crate::LearningProfileVersion {
                    profile_id: "profile-b".into(),
                    version: 3
                },
            ]
        );
        let encoded = serde_json::to_value(&notification).unwrap();
        assert!(encoded.get("profiles").is_some());
        assert!(encoded.get("walk_forward_evidence").is_none());
        assert!(encoded.get("parameters").is_none());

        let invalid = crate::LearningProfileUpdated {
            profiles: vec![crate::LearningProfileVersion {
                profile_id: "profile-a".into(),
                version: 0,
            }],
        };
        assert!(!invalid.is_valid());
    }

    #[test]
    fn profile_push_and_decision_report_use_distinct_typed_socket_operations() {
        let profile_set = LiveStrategyProfileSet {
            contract_version: LIVE_EVALUATION_CONTRACT_VERSION,
            set_version: 42,
            strategy: Strategy::LiveMomentum,
            enabled: true,
            profiles: Vec::new(),
            structure_policies: Vec::new(),
            open_positions: Vec::new(),
            episode_reset_generations: Vec::new(),
        };
        let profile_request = LiveStrategySocketRequest::UpdateProfiles(profile_set);
        let profile_wire = serde_json::to_value(&profile_request).unwrap();
        assert_eq!(profile_wire["operation"], "update_profiles");
        assert!(profile_wire.get("path").is_none());
        assert_eq!(
            serde_json::to_value(
                serde_json::from_value::<LiveStrategySocketRequest>(profile_wire).unwrap()
            )
            .unwrap(),
            serde_json::to_value(profile_request).unwrap()
        );

        let decision_request =
            LiveStrategySocketRequest::ReportDecision(LiveStrategyDecisionReport {
                contract_version: LIVE_EVALUATION_CONTRACT_VERSION,
                event_id: "event-1".into(),
                event_identity_version: LIVE_STRATEGY_EVENT_ID_VERSION,
                episode_id: "episode-1".into(),
                strategy: Strategy::LiveMomentum,
                symbol: "BTC-USDT".into(),
                profile_id: "profile-1".into(),
                profile_version: 1,
                parameter_hash: "profile-1".into(),
                event_time_ms: 1_700_000_000_000,
                decision: LiveStrategyDecision::Reject,
                reason: Some("neutral signal".into()),
                walk_forward_evidence: None,
                signal: crate::StrategyMarketSignal::default(),
                structure_evidence: None,
                dated_carry_scan: None,
                dated_carry_candidate: None,
                dated_carry_settlement: None,
            });
        let decision_wire = serde_json::to_value(&decision_request).unwrap();
        assert_eq!(decision_wire["operation"], "report_decision");
        assert!(decision_wire.get("path").is_none());
        assert_eq!(
            serde_json::to_value(
                serde_json::from_value::<LiveStrategySocketRequest>(decision_wire).unwrap()
            )
            .unwrap(),
            serde_json::to_value(decision_request).unwrap()
        );
    }

    #[test]
    fn source_identity_is_versioned_deterministic_and_thesis_identity_ignores_source_key() {
        let retry = LiveStrategyEventIdentity::from_source_event_id("BTC-USDT:123");
        let replay = LiveStrategyEventIdentity::from_source_event_id("BTC-USDT:123");
        let thesis_a = LiveStrategyEventIdentity::for_thesis(
            "BTC-USDT:123",
            crate::Strategy::LiveMomentum,
            "BTC-USDT",
            "profile-a",
            "bullish",
            Some("v2:trend_up:normal"),
        );
        let thesis_b = LiveStrategyEventIdentity::for_thesis(
            "BTC-USDT:124",
            crate::Strategy::LiveMomentum,
            "BTC-USDT",
            "profile-a",
            "bullish",
            Some("v2:trend_up:normal"),
        );

        assert_eq!(retry, replay);
        assert_eq!(retry.schema_version, LIVE_STRATEGY_EVENT_ID_VERSION);
        assert!(retry.event_id.starts_with("strategy-insight:v1:"));
        assert_ne!(thesis_a.event_id, thesis_b.event_id);
        assert_eq!(thesis_a.episode_id, thesis_b.episode_id);
        assert!(
            thesis_a
                .episode_id
                .starts_with("strategy-episode:v1:sha256:")
        );
    }

    #[test]
    fn thesis_identity_resets_on_supported_thesis_dimensions_only() {
        let baseline = || {
            LiveStrategyEventIdentity::for_thesis(
                "event-1",
                crate::Strategy::LiveMomentum,
                "BTC-USDT",
                "profile-a",
                "bullish",
                Some("v2:trend_up:normal"),
            )
        };
        let base = baseline();
        let variants = [
            LiveStrategyEventIdentity::for_thesis(
                "event-1",
                crate::Strategy::LiveTradeFlow,
                "BTC-USDT",
                "profile-a",
                "bullish",
                Some("v2:trend_up:normal"),
            ),
            LiveStrategyEventIdentity::for_thesis(
                "event-1",
                crate::Strategy::LiveMomentum,
                "ETH-USDT",
                "profile-a",
                "bullish",
                Some("v2:trend_up:normal"),
            ),
            LiveStrategyEventIdentity::for_thesis(
                "event-1",
                crate::Strategy::LiveMomentum,
                "BTC-USDT",
                "profile-b",
                "bullish",
                Some("v2:trend_up:normal"),
            ),
            LiveStrategyEventIdentity::for_thesis(
                "event-1",
                crate::Strategy::LiveMomentum,
                "BTC-USDT",
                "profile-a",
                "bearish",
                Some("v2:trend_up:normal"),
            ),
            LiveStrategyEventIdentity::for_thesis(
                "event-1",
                crate::Strategy::LiveMomentum,
                "BTC-USDT",
                "profile-a",
                "bullish",
                Some("v2:range:normal"),
            ),
        ];
        assert!(
            variants
                .iter()
                .all(|variant| variant.episode_id != base.episode_id)
        );
        let no_state_a = LiveStrategyEventIdentity::for_thesis(
            "event-1",
            crate::Strategy::LiveMomentum,
            "BTC-USDT",
            "profile-a",
            "bullish",
            None,
        );
        let no_state_b = LiveStrategyEventIdentity::for_thesis(
            "event-2",
            crate::Strategy::LiveMomentum,
            "BTC-USDT",
            "profile-a",
            "bullish",
            None,
        );
        assert_eq!(no_state_a.episode_id, no_state_b.episode_id);
    }

    #[test]
    fn completed_stop_reset_generation_changes_episode_but_not_event_identity() {
        let baseline = LiveStrategyEventIdentity::for_thesis(
            "event-1",
            crate::Strategy::LiveMomentum,
            "BTC-USDT",
            "profile-a",
            "bullish",
            Some("v2:trend_up:normal"),
        );
        let explicit_zero = LiveStrategyEventIdentity::for_thesis_with_reset_generation(
            "event-1",
            crate::Strategy::LiveMomentum,
            "BTC-USDT",
            "profile-a",
            "bullish",
            Some("v2:trend_up:normal"),
            0,
        );
        let reset_one = LiveStrategyEventIdentity::for_thesis_with_reset_generation(
            "event-1",
            crate::Strategy::LiveMomentum,
            "BTC-USDT",
            "profile-a",
            "bullish",
            Some("v2:trend_up:normal"),
            1,
        );
        let reset_one_after_update = LiveStrategyEventIdentity::for_thesis_with_reset_generation(
            "event-2",
            crate::Strategy::LiveMomentum,
            "BTC-USDT",
            "profile-a",
            "bullish",
            Some("v2:trend_up:normal"),
            1,
        );
        assert_eq!(baseline.episode_id, explicit_zero.episode_id);
        assert_ne!(baseline.episode_id, reset_one.episode_id);
        assert_eq!(reset_one.episode_id, reset_one_after_update.episode_id);
        assert_ne!(reset_one.event_id, reset_one_after_update.event_id);
        assert_eq!(reset_one.episode_reset_generation, 1);
    }
}
