fn benchmark_signal(strategy: &str, candidate: bool) -> Signal {
    Signal {
        symbol: "BTC-USDT".into(),
        direction: "bullish".into(),
        strength: 1.0,
        timestamp: 1,
        stale: false,
        score: 1.0,
        ranging_probability: None,
        range_location: None,
        components: SignalComponents::default(),
        strategy_candidate: candidate,
        strategy: Some(strategy.into()),
        strategy_decision: Some(serde_json::json!({
            "observed_close": 120.0, "primary_level": 100.0, "secondary_level": 100.0,
            "btc_gate_required": true, "btc_close": 120.0, "btc_sma": 100.0,
            "primary_metric_value": 10.0, "strategy_order_size_multiplier": 0.5,
            "monthly_anchor_close_time_ms": 1, "cross_sectional_metric_value": 10.0,
            "cross_sectional_threshold": 5.0
        })),
        market_regime: None,
        market_state: None,
        news_attribution: None,
        entry_gate: None,
        candle_reversals: Vec::new(),
        continuations: Vec::new(),
    }
}

fn service_endpoint_environment_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    let guard = LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // These integration tests use independent virtual clocks. Reset their
    // process-global order timestamp while holding the shared fixture lock so
    // a preceding test's future clock cannot make a fresh signal stale.
    #[cfg(test)]
    reset_order_timestamp_for_benchmark(current_time_ms());
    guard
}

#[cfg(feature = "benchmark-support")]
type BenchmarkOrderReadyObserver = Box<dyn FnOnce(&str, std::time::Instant) + Send + 'static>;

#[cfg(feature = "benchmark-support")]
fn benchmark_order_ready_observers()
-> &'static std::sync::Mutex<std::collections::HashMap<String, BenchmarkOrderReadyObserver>> {
    static OBSERVERS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, BenchmarkOrderReadyObserver>>,
    > = std::sync::OnceLock::new();
    OBSERVERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Register a one-shot observer for a stable live-worker event ID. The hook
/// reports the exact AutoTrader decision ID once the prepared request is ready.
/// This
/// feature is enabled only as an Insights dev-dependency; normal service builds
/// do not include the observer registry or call site.
#[cfg(feature = "benchmark-support")]
pub fn observe_benchmark_order_ready(
    event_id: String,
    observer: impl FnOnce(&str, std::time::Instant) + Send + 'static,
) {
    let previous = benchmark_order_ready_observers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(event_id, Box::new(observer));
    assert!(previous.is_none(), "duplicate benchmark decision observer");
}

/// A single durable group-commit observation. Stage values are batch-scoped;
/// decision IDs identify membership only and do not imply per-row SQLite cost.
#[cfg(feature = "benchmark-support")]
#[derive(Clone, Debug, serde::Serialize)]
pub struct BenchmarkEntryIntentBatchTiming {
    pub decision_ids: Vec<String>,
    /// Time from requesting queue capacity until an owned slot is granted.
    pub decision_capacity_wait_ms: BTreeMap<String, f64>,
    /// Time from capacity admission until this persistence function is entered.
    pub decision_preparation_ms: BTreeMap<String, f64>,
    /// Time waiting to append to the bounded pending-intent batch queue.
    pub decision_enqueue_lock_wait_ms: BTreeMap<String, f64>,
    /// Batch-queue admission through batch dequeue, including the configured
    /// group-commit delay and task wake-up scheduling.
    pub decision_queue_wait_ms: BTreeMap<String, f64>,
    /// Per-decision time from durable-intent queue admission through the
    /// shared transaction's completion, including queue-capacity backpressure.
    /// SQLite stage timings remain batch-scoped.
    pub decision_durable_wait_ms: BTreeMap<String, f64>,
    /// Writer holder performing this batch and the immediately prior holder
    /// observed under the same serialized settings writer lock.
    pub writer_holder_id: u64,
    pub writer_holder_phase: String,
    pub writer_predecessor_holder_id: Option<u64>,
    pub writer_predecessor_phase: Option<String>,
    pub writer_predecessor_hold_ms: Option<f64>,
    pub writer_lock_wait_ms: f64,
    pub writer_lock_hold_ms: f64,
    pub durable_write_ms: f64,
    pub stage_timings_ms: BTreeMap<String, f64>,
    pub committed: bool,
}

/// A successful production order submission's request preparation and
/// Position Management round trip, joined by the exact durable decision ID.
/// These per-submission timings are distinct from batch-scoped commit stages.
#[cfg(feature = "benchmark-support")]
#[derive(Clone, Debug, serde::Serialize)]
pub struct BenchmarkSubmissionResponseCorrelation {
    pub decision_id: String,
    pub request_prepare_local_ms: f64,
    pub rsocket_request_response_ms: f64,
}

#[cfg(feature = "benchmark-support")]
fn benchmark_entry_intent_batch_timings()
-> &'static std::sync::Mutex<Vec<BenchmarkEntryIntentBatchTiming>> {
    static TIMINGS: std::sync::OnceLock<std::sync::Mutex<Vec<BenchmarkEntryIntentBatchTiming>>> =
        std::sync::OnceLock::new();
    TIMINGS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

#[cfg(feature = "benchmark-support")]
const MAX_BENCHMARK_ENTRY_INTENT_BATCH_TIMINGS: usize = 512;

#[cfg(feature = "benchmark-support")]
fn benchmark_entry_intent_batch_timing_dropped() -> &'static std::sync::atomic::AtomicUsize {
    static DROPPED: std::sync::OnceLock<std::sync::atomic::AtomicUsize> =
        std::sync::OnceLock::new();
    DROPPED.get_or_init(|| std::sync::atomic::AtomicUsize::new(0))
}

#[cfg(feature = "benchmark-support")]
fn benchmark_entry_intent_batch_timing_enabled() -> &'static std::sync::atomic::AtomicBool {
    static ENABLED: std::sync::OnceLock<std::sync::atomic::AtomicBool> = std::sync::OnceLock::new();
    ENABLED.get_or_init(|| std::sync::atomic::AtomicBool::new(false))
}

#[cfg(feature = "benchmark-support")]
fn begin_benchmark_entry_intent_batch_timing_capture() {
    let _ = take_benchmark_entry_intent_batch_timings();
    benchmark_entry_intent_batch_timing_dropped().store(0, Ordering::Release);
    benchmark_entry_intent_batch_timing_enabled().store(true, Ordering::Release);
}

#[cfg(feature = "benchmark-support")]
pub(super) fn record_benchmark_entry_intent_batch_timing(timing: BenchmarkEntryIntentBatchTiming) {
    if !benchmark_entry_intent_batch_timing_enabled().load(Ordering::Acquire) {
        return;
    }
    let mut timings = benchmark_entry_intent_batch_timings()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !benchmark_entry_intent_batch_timing_enabled().load(Ordering::Acquire) {
        return;
    }
    if timings.len() < MAX_BENCHMARK_ENTRY_INTENT_BATCH_TIMINGS {
        timings.push(timing);
    } else {
        benchmark_entry_intent_batch_timing_dropped().fetch_add(1, Ordering::AcqRel);
    }
}

#[cfg(feature = "benchmark-support")]
fn take_benchmark_entry_intent_batch_timings() -> (Vec<BenchmarkEntryIntentBatchTiming>, usize) {
    benchmark_entry_intent_batch_timing_enabled().store(false, Ordering::Release);
    let timings = std::mem::take(
        &mut *benchmark_entry_intent_batch_timings()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
    let dropped = benchmark_entry_intent_batch_timing_dropped().swap(0, Ordering::AcqRel);
    (timings, dropped)
}

#[cfg(feature = "benchmark-support")]
#[derive(Clone, Debug, serde::Serialize)]
pub struct BenchmarkEntryIntentDecisionCorrelation {
    pub decision_id: String,
    pub event_latency_ms: f64,
    pub decision_capacity_wait_ms: f64,
    pub decision_preparation_ms: f64,
    pub decision_enqueue_lock_wait_ms: f64,
    pub decision_queue_wait_ms: f64,
    pub decision_durable_wait_ms: f64,
    pub batch_decision_ids: Vec<String>,
    pub writer_holder_id: u64,
    pub writer_holder_phase: String,
    pub writer_predecessor_holder_id: Option<u64>,
    pub writer_predecessor_phase: Option<String>,
    pub writer_predecessor_hold_ms: Option<f64>,
    pub writer_lock_wait_ms: f64,
    pub writer_lock_hold_ms: f64,
    pub durable_write_ms: f64,
    pub position_management_request_prepare_ms: Option<f64>,
    pub position_management_rsocket_ms: Option<f64>,
    pub batch_stage_timings_ms: BTreeMap<String, f64>,
    pub stage_scope: &'static str,
}

#[cfg(feature = "benchmark-support")]
pub(super) fn remove_benchmark_order_ready_observer(event_id: &str) {
    benchmark_order_ready_observers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(event_id);
}

#[cfg(feature = "benchmark-support")]
pub(super) fn notify_benchmark_order_ready(decision_id: &str, event_id: Option<&str>) {
    let Some(event_id) = event_id else {
        return;
    };
    let observer = benchmark_order_ready_observers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(event_id);
    if let Some(observer) = observer {
        observer(decision_id, std::time::Instant::now());
    }
}

#[cfg(feature = "benchmark-support")]
#[derive(Clone, Debug, serde::Serialize)]
pub struct CorrelatedMarketOrderReadySample {
    pub source_event_id: String,
    /// Exact source-event-bound Insights raw-ingress observations supplied by
    /// the composed feed benchmark; empty when the caller has no such source.
    pub raw_market_ingress_observations: Vec<serde_json::Value>,
    pub decision_id: Option<String>,
    pub strategy_decision: String,
    pub cycle_status: String,
    pub order_ready_ms: Option<f64>,
    pub durable_reservation_visible_at_hook: Option<bool>,
    pub transport_followed_order_ready: Option<bool>,
    pub client_order_identity_present_at_transport: Option<bool>,
    pub selection_mode: Option<String>,
    pub strict_eligibility: Option<bool>,
    pub exploratory_eligibility: Option<bool>,
    pub failure: Option<String>,
}

#[cfg(feature = "benchmark-support")]
pub struct CorrelatedMarketOrderReadySession {
    _environment_guard: std::sync::MutexGuard<'static, ()>,
    previous_pm_endpoint: Option<std::ffi::OsString>,
    server: tokio::task::JoinHandle<()>,
    pm_requests: Arc<std::sync::Mutex<Vec<(std::time::Instant, crate::service_rpc::RpcRequest)>>>,
    state: AutoTraderState,
    socket_api: AutoTraderSocketApi,
    settings_path: PathBuf,
}

#[cfg(feature = "benchmark-support")]
pub type BenchmarkClock = Arc<dyn Fn() -> u64 + Send + Sync>;

#[cfg(feature = "benchmark-support")]
impl CorrelatedMarketOrderReadySession {
    pub async fn start() -> anyhow::Result<Self> {
        Self::start_with_test_clock(None).await
    }

    pub async fn start_with_test_clock(clock: Option<BenchmarkClock>) -> anyhow::Result<Self> {
        use rsocket_rust::prelude::*;
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Clone)]
        struct LocalPositionManager(
            Arc<std::sync::Mutex<Vec<(std::time::Instant, crate::service_rpc::RpcRequest)>>>,
        );
        #[rsocket_rust::async_trait]
        impl RSocket for LocalPositionManager {
            async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
                anyhow::bail!("unsupported")
            }
            async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
                anyhow::bail!("unsupported")
            }
            async fn request_response(&self, payload: Payload) -> anyhow::Result<Option<Payload>> {
                let request = serde_json::from_slice::<crate::service_rpc::RpcRequest>(
                    payload
                        .data()
                        .ok_or_else(|| anyhow::anyhow!("request data missing"))?
                        .as_ref(),
                )?;
                self.0
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push((std::time::Instant::now(), request.clone()));
                let (status, body) = match (request.method.as_str(), request.path.as_str()) {
                    ("POST", "/positions/orders") => (
                        200,
                        serde_json::json!({
                            "status": "accepted",
                            "filled_quantity": 0.0,
                            "average_execution_price": null,
                            "estimated_fee": 0.0,
                            "order": {}
                        }),
                    ),
                    ("DELETE", _) => (200, serde_json::json!({})),
                    _ => (
                        404,
                        serde_json::json!({"error":"unexpected benchmark route"}),
                    ),
                };
                let response = crate::service_rpc::RpcResponse {
                    status,
                    body,
                    headers: BTreeMap::from([(
                        "x-position-manager-handler-ms".into(),
                        "0.01".into(),
                    )]),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response)?)
                        .build(),
                ))
            }
            fn request_stream(&self, _: Payload) -> Flux<anyhow::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
            fn request_channel(
                &self,
                _: Flux<anyhow::Result<Payload>>,
            ) -> Flux<anyhow::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        static FIXTURE_INDEX: AtomicUsize = AtomicUsize::new(1);
        let fixture_index = FIXTURE_INDEX.fetch_add(1, Ordering::Relaxed);
        let environment_guard = service_endpoint_environment_lock();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        drop(listener);
        let endpoint = format!("ws://{address}");
        let pm_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let service = LocalPositionManager(Arc::clone(&pm_requests));
        let server = tokio::spawn(async move {
            RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(address.to_string()))
                .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
                .serve()
                .await
                .expect("local correlated benchmark PM service must run");
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let previous_pm_endpoint = std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL");
        unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &endpoint) };

        let strategy = Strategy::from_name("live-momentum")
            .expect("live-momentum strategy must be registered");
        let mut settings = Settings::default();
        settings.strategies = vec![strategy];
        settings.signal_strategies_enabled = true;
        let virtual_now_ms = clock.as_ref().map_or_else(current_time_ms, |clock| clock());
        #[cfg(feature = "benchmark-support")]
        reset_order_timestamp_for_benchmark(virtual_now_ms);
        settings.paper_learning_exploration_until_ms =
            virtual_now_ms.saturating_add(if clock.is_some() { 10 * 60_000 } else { 60_000 });
        let mut state = benchmark_fixture_state(settings, "correlated-raw", fixture_index);
        state.benchmark_clock = clock;
        let socket_api = AutoTraderSocketApi {
            state: state.clone(),
        };
        let settings_path = state.settings_path.clone();
        Ok(Self {
            _environment_guard: environment_guard,
            previous_pm_endpoint,
            server,
            pm_requests,
            state,
            socket_api,
            settings_path,
        })
    }

    pub async fn live_strategy_profiles(&self) -> Vec<strategy::LiveStrategyProfileSet> {
        self.socket_api.live_profile_sets().await
    }

    pub async fn set_live_momentum_threshold(
        &self,
        symbol: &str,
        minimum_momentum: f64,
    ) -> anyhow::Result<()> {
        let spec = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .find(|spec| spec.key.as_str() == "minimum_momentum")
            .ok_or_else(|| anyhow::anyhow!("live momentum threshold parameter missing"))?;
        anyhow::ensure!(
            minimum_momentum.is_finite()
                && minimum_momentum >= spec.min
                && minimum_momentum <= spec.max
                && spec.step > 0.0
                && (((minimum_momentum - spec.min) / spec.step).round()
                    - (minimum_momentum - spec.min) / spec.step)
                    .abs()
                    <= 1e-6,
            "live momentum threshold is outside its configured parameter contract"
        );
        self.state
            .settings
            .lock()
            .await
            .strategy_parameter_overrides
            .insert(
                strategy_parameter_key(symbol, Strategy::LiveMomentum, "minimum_momentum"),
                minimum_momentum,
            );
        Ok(())
    }

    pub fn live_worker_socket_api(&self) -> AutoTraderSocketApi {
        self.socket_api.clone()
    }

    pub async fn provision_live_worker_attestation_key_for_test(
        &self,
        strategy: Strategy,
        key: impl Into<String>,
    ) {
        self.state
            .live_worker_attestation_keys
            .lock()
            .await
            .insert(strategy.as_str().to_owned(), key.into());
    }

    pub fn uses_isolated_fixture_storage(&self) -> bool {
        self.settings_path.starts_with(std::env::temp_dir())
            && self
                .settings_path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("auto-trader-bench-"))
    }

    pub async fn latest_live_worker_report(
        &self,
        symbol: &str,
        event_id: &str,
    ) -> Option<strategy::LiveStrategyDecisionReport> {
        self.state
            .latest_worker_decisions
            .lock()
            .await
            .values()
            .find(|report| report.symbol == symbol && report.event_id == event_id)
            .cloned()
    }

    pub async fn has_live_worker_report(&self, symbol: &str, event_id: &str) -> bool {
        self.latest_live_worker_report(symbol, event_id)
            .await
            .is_some()
    }

    /// Evaluate the actual emitted Insights signal with the registered
    /// Strategy evaluator, submit its versioned report through AutoTrader's
    /// production receiver, and drive the normal cycle. The ready sample ends
    /// at the feature-gated hook after durable reservation and exact request
    /// preparation, immediately before Position Management transport.
    pub async fn process_signal(
        &self,
        mut signal: strategy::StrategyMarketSignal,
        executable_market: serde_json::Value,
        raw_ingress_started: std::time::Instant,
    ) -> anyhow::Result<CorrelatedMarketOrderReadySample> {
        let strategy = Strategy::LiveMomentum;
        let source_event_id = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("live_worker_source_event_id"))
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("live_worker_event_id"))
                    .and_then(serde_json::Value::as_str)
                    .and_then(|event_id| event_id.strip_prefix("strategy-insight:v1:"))
            })
            .filter(|event_id| !event_id.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Insights signal has no source event identity"))?
            .to_owned();
        let parameters = {
            let settings = self.state.settings.lock().await;
            learned_strategy_parameter_profile(&settings, &signal.symbol, strategy)
                .parameters
                .into_iter()
                .map(|parameter| (parameter.key, parameter.value))
                .collect::<BTreeMap<_, _>>()
        };
        let profile_id = strategy::profile_id(&signal.symbol, strategy.as_str(), &parameters);
        let profile_version = {
            let settings = self.state.settings.lock().await;
            live_profile_for_symbol(&settings, &signal.symbol, strategy).version
        };
        signal.strategy = Some(strategy.as_str().to_owned());
        signal.strategy_candidate = true;
        let input = strategy::StrategySignal::entry(&signal, &parameters);
        let evaluated = strategy::evaluate(strategy, &input);
        let (decision, reason) = match evaluated {
            Ok(strategy::StrategyDecision::Enter) => (strategy::LiveStrategyDecision::Enter, None),
            Ok(strategy::StrategyDecision::Hold) => (strategy::LiveStrategyDecision::Hold, None),
            Ok(strategy::StrategyDecision::Exit) => (strategy::LiveStrategyDecision::Exit, None),
            Ok(strategy::StrategyDecision::Rebalance) => {
                (strategy::LiveStrategyDecision::Rebalance, None)
            }
            Ok(strategy::StrategyDecision::Scout | strategy::StrategyDecision::Reject) => (
                strategy::LiveStrategyDecision::Reject,
                strategy.entry_rejection_reason(&input),
            ),
            Err(error) => (strategy::LiveStrategyDecision::Reject, Some(error)),
        };
        let identity = strategy::LiveStrategyEventIdentity::for_thesis(
            &source_event_id,
            strategy,
            &signal.symbol,
            &profile_id,
            &signal.direction,
            None,
        );
        let metadata = signal
            .strategy_decision
            .get_or_insert_with(|| serde_json::json!({}));
        let metadata = metadata
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("Insights strategy metadata is not an object"))?;
        metadata.insert(
            "live_worker_event_id".into(),
            serde_json::Value::String(identity.event_id.clone()),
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
        metadata.insert("strategy_parameters".into(), serde_json::json!(parameters));
        metadata.insert("learning_profile_id".into(), serde_json::json!(profile_id));
        metadata.insert(
            "learning_profile_symbol".into(),
            serde_json::json!(signal.symbol),
        );
        metadata.insert(
            "learning_profile_version".into(),
            serde_json::json!(profile_version),
        );
        metadata.insert(
            "live_worker_decision".into(),
            serde_json::to_value(decision)?
                .as_str()
                .map(str::to_owned)
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        );
        let mut report = strategy::LiveStrategyDecisionReport {
            contract_version: strategy::LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: identity.event_id.clone(),
            event_identity_version: identity.schema_version,
            episode_id: identity.episode_id.clone(),
            strategy,
            symbol: signal.symbol.clone(),
            profile_id: profile_id.clone(),
            profile_version,
            parameter_hash: profile_id,
            event_time_ms: signal.timestamp,
            decision,
            reason,
            walk_forward_evidence: None,
            structure_evidence: None,
            signal: signal.clone(),
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        strategy::apply_live_worker_identity_to_report(&mut report, &identity);
        strategy::record_strategy_evaluation_gate(&mut report);
        let accepted = self.socket_api.report_decision(report).await;
        anyhow::ensure!(
            accepted
                .as_ref()
                .is_ok_and(|status| (200..300).contains(status)),
            "AutoTrader live-decision receiver rejected the evaluated report: {accepted:?}"
        );

        // Drive the test cycle with the exact signal AutoTrader accepted and
        // attested, matching the production pending-entry path.
        let report = self
            .latest_live_worker_report(&signal.symbol, &identity.event_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("accepted live-worker report was not retained"))?;

        self.process_reported_worker_decision(
            report,
            executable_market,
            raw_ingress_started,
        )
        .await
    }

    pub async fn process_reported_worker_decision(
        &self,
        report: strategy::LiveStrategyDecisionReport,
        executable_market: serde_json::Value,
        raw_ingress_started: std::time::Instant,
    ) -> anyhow::Result<CorrelatedMarketOrderReadySample> {
        let key = (
            report.symbol.clone(),
            report.strategy.as_str().to_owned(),
            report.profile_id.clone(),
        );
        let accepted = self
            .state
            .latest_worker_decisions
            .lock()
            .await
            .get(&key)
            .is_some_and(|stored| {
                stored.event_id == report.event_id
                    && stored.episode_id == report.episode_id
                    && stored.decision == report.decision
            });
        anyhow::ensure!(accepted, "worker report was not accepted by AutoTrader");
        let signal = report.signal;
        let decision = report.decision;
        let source_event_id = report.event_id;
        if decision == strategy::LiveStrategyDecision::Enter {
            let mut dashboard = self
                .state
                .pending_live_signals
                .lock()
                .await
                .remove(&(
                    PendingSignalKind::Live,
                    format!("{}|{}", report.symbol, report.profile_id),
                ))
                .ok_or_else(|| {
                    anyhow::anyhow!("accepted Enter report was not queued by AutoTrader")
                })?;
            let mut markets = (*dashboard.markets).clone();
            markets.insert(report.symbol.clone(), executable_market);
            dashboard.markets = Arc::new(markets);
            return self
                .run_reported_dashboard(dashboard, decision, source_event_id, raw_ingress_started)
                .await;
        }
        self.run_reported_signal(
            signal,
            decision,
            source_event_id,
            executable_market,
            raw_ingress_started,
        )
        .await
    }

    async fn run_reported_signal(
        &self,
        signal: strategy::StrategyMarketSignal,
        decision: strategy::LiveStrategyDecision,
        source_event_id: String,
        executable_market: serde_json::Value,
        raw_ingress_started: std::time::Instant,
    ) -> anyhow::Result<CorrelatedMarketOrderReadySample> {
        let symbol = signal.symbol.clone();
        let dashboard = Dashboard {
            best: vec![signal],
            markets: Arc::new(BTreeMap::from([(symbol.clone(), executable_market)])),
            queued_at: None,
            queue_wait_ms: None,
        };
        self.run_reported_dashboard(dashboard, decision, source_event_id, raw_ingress_started)
            .await
    }

    async fn run_reported_dashboard(
        &self,
        dashboard: Dashboard,
        decision: strategy::LiveStrategyDecision,
        source_event_id: String,
        raw_ingress_started: std::time::Instant,
    ) -> anyhow::Result<CorrelatedMarketOrderReadySample> {
        let signal = dashboard
            .best
            .first()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("AutoTrader queued an empty live dashboard"))?;
        let symbol = signal.symbol.clone();
        let observer_event_id = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("live_worker_event_id"))
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("evaluated signal lost its stable worker event ID"))?
            .to_owned();
        let request_count_before = self
            .pm_requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        // Durable entry intents live in the dedicated intent store at
        // settings_path; the normalized Settings database is a sibling
        // settings_path.with_extension("sqlite") file.
        let database_path = self.settings_path.clone();
        observe_benchmark_order_ready(observer_event_id.clone(), move |decision_id, ready_at| {
            let observed_decision_id = decision_id.to_owned();
            let durable = rusqlite::Connection::open(database_path)
                .and_then(|connection| {
                    connection.query_row(
                        "SELECT EXISTS(SELECT 1 FROM durable_entry_reservations WHERE decision_id=?1)",
                        [&observed_decision_id],
                        |row| row.get::<_, bool>(0),
                    )
                })
                .unwrap_or(false);
            let _ = ready_tx.send((observed_decision_id, ready_at, durable));
        });
        let cycle = match run_cycle_inner(&self.state, dashboard).await {
            Ok(cycle) => cycle,
            Err((_, message)) => {
                remove_benchmark_order_ready_observer(&observer_event_id);
                return Ok(CorrelatedMarketOrderReadySample {
                    source_event_id,
                    raw_market_ingress_observations: Vec::new(),
                    decision_id: None,
                    strategy_decision: format!("{decision:?}"),
                    cycle_status: "cycle_error".into(),
                    order_ready_ms: None,
                    durable_reservation_visible_at_hook: None,
                    transport_followed_order_ready: None,
                    client_order_identity_present_at_transport: None,
                    selection_mode: None,
                    strict_eligibility: None,
                    exploratory_eligibility: None,
                    failure: Some(message),
                });
            }
        };
        let cycle_status = cycle.status.to_owned();
        let selection = cycle
            .entry_diagnostic
            .as_ref()
            .and_then(|diagnostic| {
                diagnostic
                    .candidate_details
                    .iter()
                    .find(|candidate| candidate.symbol == symbol)
            })
            .map(|candidate| {
                (
                    candidate.selection_mode.clone(),
                    candidate.strict_eligibility,
                    candidate.exploratory_eligibility,
                )
            })
            .unwrap_or((None, None, None));
        if cycle_status != "order_submitting" {
            remove_benchmark_order_ready_observer(&observer_event_id);
            return Ok(CorrelatedMarketOrderReadySample {
                source_event_id,
                raw_market_ingress_observations: Vec::new(),
                decision_id: None,
                strategy_decision: format!("{decision:?}"),
                cycle_status,
                order_ready_ms: None,
                durable_reservation_visible_at_hook: None,
                transport_followed_order_ready: None,
                client_order_identity_present_at_transport: None,
                selection_mode: selection.0,
                strict_eligibility: selection.1,
                exploratory_eligibility: selection.2,
                failure: cycle.reason,
            });
        }
        let observation = tokio::time::timeout(std::time::Duration::from_secs(5), ready_rx)
            .await
            .map_err(|_| anyhow::anyhow!("order-ready hook was not reached within five seconds"))?
            .map_err(|_| anyhow::anyhow!("order-ready observer was dropped"))?;
        let transport = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let observed = self
                    .pm_requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(request_count_before)
                    .cloned();
                if let Some(observed) = observed {
                    return observed;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("local PM did not observe the prepared order"))?;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let completed = self
                    .state
                    .settings
                    .lock()
                    .await
                    .orders
                    .iter()
                    .find(|order| order.decision_id.as_deref() == Some(&observation.0))
                    .is_some_and(|order| order.status != "submitting");
                if completed {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("AutoTrader did not finish applying PM response"))?;
        Ok(CorrelatedMarketOrderReadySample {
            source_event_id,
            raw_market_ingress_observations: Vec::new(),
            decision_id: Some(observation.0),
            strategy_decision: format!("{decision:?}"),
            cycle_status,
            order_ready_ms: Some(
                observation
                    .1
                    .saturating_duration_since(raw_ingress_started)
                    .as_secs_f64()
                    * 1_000.0,
            ),
            durable_reservation_visible_at_hook: Some(observation.2),
            transport_followed_order_ready: Some(transport.0 > observation.1),
            client_order_identity_present_at_transport: Some(
                transport
                    .1
                    .body
                    .as_ref()
                    .and_then(|body| body.get("client_order_id"))
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|value| !value.is_empty()),
            ),
            selection_mode: selection.0,
            strict_eligibility: selection.1,
            exploratory_eligibility: selection.2,
            failure: None,
        })
    }
}

#[cfg(feature = "benchmark-support")]
impl Drop for CorrelatedMarketOrderReadySession {
    fn drop(&mut self) {
        self.server.abort();
        if let Some(endpoint) = self.previous_pm_endpoint.take() {
            unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", endpoint) };
        } else {
            unsafe { std::env::remove_var("POSITION_MANAGEMENT_RSOCKET_URL") };
        }
        let _ = std::fs::remove_file(&self.settings_path);
        let database_path = settings_database_path(&self.settings_path);
        let _ = std::fs::remove_file(&database_path);
        let _ = std::fs::remove_file(database_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(database_path.with_extension("sqlite-shm"));
        let carry_path = self.settings_path.with_extension("dated-carry.json");
        let _ = std::fs::remove_file(carry_path);
    }
}

/// Per-event latency summary used by the end-to-end benchmark runner. Samples
/// are recorded before inspecting the operation result, so rejected/error
/// outcomes remain in the measured population.
#[derive(Clone, Debug, serde::Serialize)]
pub struct BenchmarkLatencyDistribution {
    pub sample_count: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub p999_ms: f64,
}

impl BenchmarkLatencyDistribution {
    pub fn from_samples_ms(mut samples: Vec<f64>) -> Self {
        assert!(!samples.is_empty(), "benchmark needs at least one event");
        assert!(
            samples
                .iter()
                .all(|sample| sample.is_finite() && *sample >= 0.0)
        );
        samples.sort_by(f64::total_cmp);
        let percentile = |fraction: f64| {
            let index = ((samples.len() as f64 * fraction).ceil() as usize)
                .saturating_sub(1)
                .min(samples.len() - 1);
            samples[index]
        };
        Self {
            sample_count: samples.len(),
            p50_ms: percentile(0.50),
            p95_ms: percentile(0.95),
            p99_ms: percentile(0.99),
            p999_ms: percentile(0.999),
        }
    }
}

/// Measure every invocation, including invocations whose production path
/// returns an error or a rejected/skipped decision. The returned elapsed time
/// includes the complete operation boundary and is the denominator for the
/// sustained workload rate.
pub async fn measure_async_benchmark_events<T, E, F, Fut>(
    event_count: usize,
    mut operation: F,
) -> (BenchmarkLatencyDistribution, std::time::Duration, usize)
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
{
    use std::time::Instant;
    assert!(event_count > 0, "benchmark event count must be positive");
    let mut samples_ms = Vec::with_capacity(event_count);
    let mut successful_events = 0;
    let workload_started = Instant::now();
    for index in 0..event_count {
        let event_started = Instant::now();
        let result = operation(index).await;
        samples_ms.push(event_started.elapsed().as_secs_f64() * 1_000.0);
        successful_events += usize::from(result.is_ok());
        let _ = std::hint::black_box(result);
    }
    let elapsed = workload_started.elapsed();
    (
        BenchmarkLatencyDistribution::from_samples_ms(samples_ms),
        elapsed,
        successful_events,
    )
}

/// Per-event production-path evidence. Timing distributions are optional when
/// no order reached that boundary; their sample counts must not be inferred
/// from the event count.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ProductionPathBenchmarkMeasurements {
    pub event_latency: BenchmarkLatencyDistribution,
    pub submit_ready_local: Option<BenchmarkLatencyDistribution>,
    pub position_management_rsocket: Option<BenchmarkLatencyDistribution>,
    pub event_count: usize,
    pub candidate_event_count: usize,
    pub eligible_event_count: Option<usize>,
    pub eligible_candidate_count: Option<usize>,
    pub eligibility_diagnostics_observed_events: usize,
    pub eligibility_diagnostics_missing_events: usize,
    pub successful_events: usize,
    pub submitted_order_events: usize,
    pub non_submitted_events: usize,
    pub response_timing_sample_count: usize,
    pub queue_wait: Option<BenchmarkLatencyDistribution>,
    pub cycle_lock_wait: Option<BenchmarkLatencyDistribution>,
    pub auxiliary_timings: BTreeMap<String, BenchmarkLatencyDistribution>,
    #[cfg(feature = "benchmark-support")]
    pub entry_intent_decision_correlations: Vec<BenchmarkEntryIntentDecisionCorrelation>,
    #[cfg(feature = "benchmark-support")]
    pub submission_response_decision_correlations: Vec<BenchmarkSubmissionResponseCorrelation>,
    #[cfg(feature = "benchmark-support")]
    pub entry_intent_batch_observations_dropped: usize,
    pub dropped_telemetry_events: usize,
    pub concurrent_events: Option<usize>,
    pub distinct_symbols: Option<usize>,
    pub max_in_flight: Option<usize>,
    pub dispatch_interval_ms: Option<u64>,
    pub burst_throughput_events_per_second: Option<f64>,
    pub elapsed_ms: f64,
    pub events_per_second: f64,
}

fn collect_shared_state_timings(
    state: &AutoTraderState,
    measurements: &mut ProductionPathBenchmarkMeasurements,
) {
    let mut add = |prefix: &str, groups: BTreeMap<String, Vec<f64>>| {
        for (name, samples) in groups {
            if samples
                .iter()
                .all(|sample| sample.is_finite() && *sample >= 0.0)
                && !samples.is_empty()
            {
                measurements.auxiliary_timings.insert(
                    format!("{prefix}.{name}"),
                    BenchmarkLatencyDistribution::from_samples_ms(samples),
                );
            }
        }
    };
    add(
        "cycle_lock_hold",
        state
            .cycle_lock_hold_ms
            .lock()
            .map(|groups| groups.clone())
            .unwrap_or_default(),
    );
    add(
        "cycle_lock_scope",
        state
            .cycle_lock_scope_ms
            .lock()
            .map(|groups| groups.clone())
            .unwrap_or_default(),
    );
    add(
        "settings_persistence",
        state
            .settings_persist_timings_ms
            .lock()
            .map(|groups| groups.clone())
            .unwrap_or_default(),
    );
}

async fn measure_production_path_events<T, E, F, Fut, X>(
    event_count: usize,
    mut operation: F,
    mut extract_timing: X,
) -> ProductionPathBenchmarkMeasurements
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = Result<T, E>>,
    X: FnMut(&T) -> (bool, Option<(f64, f64)>),
{
    use std::time::Instant;
    assert!(event_count > 0, "benchmark event count must be positive");
    let mut event_samples_ms = Vec::with_capacity(event_count);
    let mut submit_ready_samples_ms = Vec::with_capacity(event_count);
    let mut transport_samples_ms = Vec::with_capacity(event_count);
    let mut successful_events = 0;
    let mut submitted_order_events = 0;
    let workload_started = Instant::now();
    for index in 0..event_count {
        let event_started = Instant::now();
        let result = operation(index).await;
        event_samples_ms.push(event_started.elapsed().as_secs_f64() * 1_000.0);
        if let Ok(output) = &result {
            successful_events += 1;
            let (order_submitted, timings) = extract_timing(output);
            if order_submitted {
                submitted_order_events += 1;
                if let Some((submit_ready_ms, transport_ms)) = timings {
                    if submit_ready_ms.is_finite() && submit_ready_ms >= 0.0 {
                        submit_ready_samples_ms.push(submit_ready_ms);
                    }
                    if transport_ms.is_finite() && transport_ms >= 0.0 {
                        transport_samples_ms.push(transport_ms);
                    }
                }
            }
        }
        let _ = std::hint::black_box(result);
    }
    let elapsed = workload_started.elapsed();
    let elapsed_seconds = elapsed.as_secs_f64();
    let response_timing_sample_count = submit_ready_samples_ms
        .len()
        .min(transport_samples_ms.len());
    ProductionPathBenchmarkMeasurements {
        event_latency: BenchmarkLatencyDistribution::from_samples_ms(event_samples_ms),
        submit_ready_local: (!submit_ready_samples_ms.is_empty())
            .then(|| BenchmarkLatencyDistribution::from_samples_ms(submit_ready_samples_ms)),
        position_management_rsocket: (!transport_samples_ms.is_empty())
            .then(|| BenchmarkLatencyDistribution::from_samples_ms(transport_samples_ms)),
        event_count,
        candidate_event_count: 0,
        eligible_event_count: None,
        eligible_candidate_count: None,
        eligibility_diagnostics_observed_events: 0,
        eligibility_diagnostics_missing_events: event_count,
        successful_events,
        submitted_order_events,
        non_submitted_events: event_count.saturating_sub(submitted_order_events),
        response_timing_sample_count,
        queue_wait: None,
        cycle_lock_wait: None,
        auxiliary_timings: BTreeMap::new(),
        #[cfg(feature = "benchmark-support")]
        entry_intent_decision_correlations: Vec::new(),
        #[cfg(feature = "benchmark-support")]
        submission_response_decision_correlations: Vec::new(),
        #[cfg(feature = "benchmark-support")]
        entry_intent_batch_observations_dropped: 0,
        dropped_telemetry_events: 0,
        concurrent_events: None,
        distinct_symbols: None,
        max_in_flight: None,
        dispatch_interval_ms: None,
        burst_throughput_events_per_second: None,
        elapsed_ms: elapsed.as_secs_f64() * 1_000.0,
        events_per_second: if elapsed_seconds > 0.0 {
            event_count as f64 / elapsed_seconds
        } else {
            0.0
        },
    }
}

/// Machine-readable evidence shape accepted by scripts/local/performance_gate.py.
/// The caller supplies the measured production path distributions and metadata;
/// this type deliberately cannot manufacture values from the proxy benchmarks.
#[derive(serde::Serialize)]
pub struct AutoTraderPerformanceEvidence {
    pub hardware: String,
    pub git_head: String,
    pub build_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_tree_dirty: Option<bool>,
    pub measurement_scope: String,
    pub workload_id: String,
    pub event_latency_boundary: String,
    pub measurement_definition: String,
    pub benchmark_config_sha256: String,
    pub sampling_method: String,
    pub execution_runtime_flavor: String,
    /// Release-build measurements remain observational until independently
    /// reviewed against the applicable performance acceptance gates.
    pub acceptance_state: String,
    pub event_count: usize,
    pub candidate_event_count: usize,
    pub eligible_event_count: Option<usize>,
    pub eligible_candidate_count: Option<usize>,
    pub eligibility_diagnostics_observed_events: usize,
    pub eligibility_diagnostics_missing_events: usize,
    pub successful_events: usize,
    pub submitted_order_events: usize,
    pub non_submitted_events: usize,
    pub response_timing_sample_count: usize,
    pub events_per_second: f64,
    /// Eligible precomputed signal candidates per second, as reported by each
    /// production cycle's eligibility diagnostics. This is the rate relevant
    /// to the v35 eligible-ingress threshold; it can differ from submissions
    /// when downstream capital or position gates reject an entry.
    pub eligible_signals_per_second: Option<f64>,
    /// Actual order-submitting events per second. Kept separately from eligible
    /// signal rate so utilization/risk gates do not redefine ingress throughput.
    pub submitted_order_rate_per_second: f64,
    /// Compatibility metric consumed by performance_gate.py. This is the
    /// measured eligible-candidate rate, and is omitted when eligibility
    /// diagnostics do not cover every candidate event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signals_per_second: Option<f64>,
    pub dropped_telemetry_events: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub concurrent_events: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distinct_symbols: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_in_flight: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dispatch_interval_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burst_throughput_events_per_second: Option<f64>,
    pub measurements: std::collections::BTreeMap<String, BenchmarkLatencyDistribution>,
    /// Exact event-to-decision joins with group-commit stages. Stage values
    /// are shared batch measurements, not per-decision write durations.
    #[cfg(feature = "benchmark-support")]
    pub entry_intent_decision_correlations: Vec<BenchmarkEntryIntentDecisionCorrelation>,
    #[cfg(feature = "benchmark-support")]
    pub submission_response_decision_correlations: Vec<BenchmarkSubmissionResponseCorrelation>,
    /// Boundaries that this AutoTrader executable cannot measure. In
    /// particular, raw market ingress and its upstream feature evaluation
    /// belong to Insights, not this process.
    pub unsupported_boundaries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exchange_network_latency: Option<BenchmarkLatencyDistribution>,
}

pub const AUTOTRADER_BENCHMARK_ACCEPTANCE_STATE: &str =
    "unaccepted_release_execution_and_independent_review_required";
pub const AUTOTRADER_SUBMIT_TIMING_BOUNDARIES: &[&str] = &[
    "order_payload_ready_after_local_construction",
    "position_management_rsocket_request_response",
];

fn eligibility_diagnostics_cover_all_candidates(
    measurements: &ProductionPathBenchmarkMeasurements,
) -> bool {
    measurements.event_count > 0
        && measurements.candidate_event_count == measurements.event_count
        && measurements.eligibility_diagnostics_observed_events == measurements.event_count
        && measurements.eligibility_diagnostics_missing_events == 0
        && measurements.eligible_event_count.is_some()
        && measurements.eligible_candidate_count.is_some()
}

fn response_timing_boundaries(response: &serde_json::Value) -> Option<(f64, f64)> {
    let timings = response.get("performance_timing_boundaries")?;
    if timings.get("submit_ready_boundary")?.as_str()? != AUTOTRADER_SUBMIT_TIMING_BOUNDARIES[0]
        || timings.get("rsocket_boundary")?.as_str()? != AUTOTRADER_SUBMIT_TIMING_BOUNDARIES[1]
        || timings.get("acceptance_state")?.as_str()? != BENCHMARK_ACCEPTANCE_STATE
    {
        return None;
    }
    Some((
        timings.get("request_prepare_local_ms")?.as_f64()?,
        timings.get("rsocket_request_response_ms")?.as_f64()?,
    ))
}

#[cfg(feature = "benchmark-support")]
fn exact_submission_response_correlations(
    expected_decisions: &BTreeSet<String>,
    captured: Vec<BenchmarkOrderResponseTiming>,
) -> anyhow::Result<Vec<BenchmarkSubmissionResponseCorrelation>> {
    let mut correlations = BTreeMap::new();
    for timing in captured {
        // The collector is process-wide in benchmark-support builds. Ignore
        // unrelated concurrent benchmark/test traffic and retain only this
        // workload's exact durable decision IDs.
        if !expected_decisions.contains(&timing.decision_id) {
            continue;
        }
        anyhow::ensure!(
            timing.request_prepare_local_ms.is_finite()
                && timing.request_prepare_local_ms >= 0.0
                && timing.rsocket_request_response_ms.is_finite()
                && timing.rsocket_request_response_ms >= 0.0,
            "captured PM response timing must be finite and nonnegative for {}",
            timing.decision_id
        );
        anyhow::ensure!(
            correlations
                .insert(
                    timing.decision_id.clone(),
                    BenchmarkSubmissionResponseCorrelation {
                        decision_id: timing.decision_id,
                        request_prepare_local_ms: timing.request_prepare_local_ms,
                        rsocket_request_response_ms: timing.rsocket_request_response_ms,
                    },
                )
                .is_none(),
            "duplicate PM response timing for one decision"
        );
    }
    anyhow::ensure!(
        correlations.keys().cloned().collect::<BTreeSet<_>>() == *expected_decisions,
        "every successful IOC submission must join exactly one production request/response timing"
    );
    Ok(correlations.into_values().collect())
}

fn cycle_submission_decision_id(cycle: &CycleResult) -> Option<String> {
    cycle
        .entry_diagnostic
        .as_ref()?
        .candidate_decision_ids
        .first()
        .cloned()
}

fn cycle_eligible_candidate_count(cycle: &CycleResult) -> Option<usize> {
    cycle.entry_diagnostic.as_ref()?.eligible_candidate_count
}

async fn wait_for_shared_state_order_timings(
    state: &AutoTraderState,
    expected_count: usize,
) -> Vec<(f64, f64)> {
    if expected_count == 0 {
        return Vec::new();
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let timings = {
            let settings = state.settings.lock().await;
            settings
                .orders
                .iter()
                .filter_map(|order| {
                    Some((
                        *order.stage_timings_ms.get("order_request_prepare_local")?,
                        *order.stage_timings_ms.get("client_request_to_headers")?,
                    ))
                })
                .collect::<Vec<_>>()
        };
        if timings.len() >= expected_count {
            return timings.into_iter().take(expected_count).collect();
        }
        tokio::task::yield_now().await;
    }
    let settings = state.settings.lock().await;
    settings
        .orders
        .iter()
        .filter_map(|order| {
            Some((
                *order.stage_timings_ms.get("order_request_prepare_local")?,
                *order.stage_timings_ms.get("client_request_to_headers")?,
            ))
        })
        .take(expected_count)
        .collect()
}

fn production_path_measurements(
    event_samples_ms: Vec<f64>,
    submit_ready_samples_ms: Vec<f64>,
    transport_samples_ms: Vec<f64>,
    queue_wait_samples_ms: Vec<f64>,
    cycle_lock_wait_samples_ms: Vec<f64>,
    successful_events: usize,
    submitted_order_events: usize,
    candidate_event_count: usize,
    eligible_event_count: Option<usize>,
    eligible_candidate_count: Option<usize>,
    eligibility_diagnostics_observed_events: usize,
    eligibility_diagnostics_missing_events: usize,
    dropped_telemetry_events: usize,
    measured_elapsed: std::time::Duration,
    concurrent_events: Option<usize>,
    distinct_symbols: Option<usize>,
    max_in_flight: Option<usize>,
    dispatch_interval_ms: Option<u64>,
) -> ProductionPathBenchmarkMeasurements {
    let event_count = event_samples_ms.len();
    let response_timing_sample_count = submit_ready_samples_ms
        .len()
        .min(transport_samples_ms.len());
    let elapsed_seconds = measured_elapsed.as_secs_f64();
    ProductionPathBenchmarkMeasurements {
        event_latency: BenchmarkLatencyDistribution::from_samples_ms(event_samples_ms),
        submit_ready_local: (!submit_ready_samples_ms.is_empty())
            .then(|| BenchmarkLatencyDistribution::from_samples_ms(submit_ready_samples_ms)),
        position_management_rsocket: (!transport_samples_ms.is_empty())
            .then(|| BenchmarkLatencyDistribution::from_samples_ms(transport_samples_ms)),
        event_count,
        candidate_event_count,
        eligible_event_count,
        eligible_candidate_count,
        eligibility_diagnostics_observed_events,
        eligibility_diagnostics_missing_events,
        successful_events,
        submitted_order_events,
        non_submitted_events: event_count.saturating_sub(submitted_order_events),
        response_timing_sample_count,
        queue_wait: (!queue_wait_samples_ms.is_empty())
            .then(|| BenchmarkLatencyDistribution::from_samples_ms(queue_wait_samples_ms)),
        cycle_lock_wait: (!cycle_lock_wait_samples_ms.is_empty())
            .then(|| BenchmarkLatencyDistribution::from_samples_ms(cycle_lock_wait_samples_ms)),
        auxiliary_timings: BTreeMap::new(),
        #[cfg(feature = "benchmark-support")]
        entry_intent_decision_correlations: Vec::new(),
        #[cfg(feature = "benchmark-support")]
        submission_response_decision_correlations: Vec::new(),
        #[cfg(feature = "benchmark-support")]
        entry_intent_batch_observations_dropped: 0,
        dropped_telemetry_events,
        concurrent_events,
        distinct_symbols,
        max_in_flight,
        dispatch_interval_ms,
        burst_throughput_events_per_second: concurrent_events.map(|_| {
            if elapsed_seconds > 0.0 {
                event_count as f64 / elapsed_seconds
            } else {
                0.0
            }
        }),
        elapsed_ms: measured_elapsed.as_secs_f64() * 1_000.0,
        events_per_second: if elapsed_seconds > 0.0 {
            event_count as f64 / elapsed_seconds
        } else {
            0.0
        },
    }
}

/// Invoke actual precomputed-signal ingress for a sequence of deterministic
/// Dashboard events on one shared AutoTraderState/settings path. The cycle-
/// return distribution stops after in-memory reservation. Since the
/// production submit task runs asynchronously, this function then reads the
/// resulting per-order local request-preparation and RSocket timings from the
/// same state; the wait for those timings is excluded from event latency.
async fn benchmark_precomputed_signal_ingress<F>(
    state: AutoTraderState,
    event_count: usize,
    mut fixture: F,
) -> ProductionPathBenchmarkMeasurements
where
    F: FnMut(usize) -> Dashboard,
{
    use std::time::Instant;
    assert!(event_count > 0, "benchmark event count must be positive");
    let state = Arc::new(state);
    let mut event_samples_ms = Vec::with_capacity(event_count);
    let mut successful_events = 0;
    let mut eligible_event_count = 0;
    let mut eligible_candidate_count = 0;
    let mut eligibility_diagnostics_observed_events = 0;
    let mut eligibility_diagnostics_missing_events = 0;
    let mut pending_decision_ids = Vec::with_capacity(event_count);
    let mut queue_wait_samples_ms = Vec::with_capacity(event_count);
    let mut dropped_telemetry_events = 0_usize;
    let mut submit_ready_samples_ms = Vec::with_capacity(event_count);
    let mut transport_samples_ms = Vec::with_capacity(event_count);
    let workload_started = Instant::now();
    for index in 0..event_count {
        let mut dashboard = fixture(index);
        if let Some(queue_wait_ms) = dashboard.queue_wait_ms {
            queue_wait_samples_ms.push(queue_wait_ms);
        }
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        for signal in &mut dashboard.best {
            signal.timestamp = timestamp_ms;
        }
        let dropped_before = state.audit_tx.dropped.load(Ordering::Relaxed)
            + state.execution_audit_tx.dropped.load(Ordering::Relaxed);
        let started = Instant::now();
        let result = run_cycle_inner(&state, dashboard).await;
        event_samples_ms.push(started.elapsed().as_secs_f64() * 1_000.0);
        successful_events += usize::from(result.is_ok());
        if let Some(eligible_candidates) = result
            .as_ref()
            .ok()
            .and_then(cycle_eligible_candidate_count)
        {
            eligibility_diagnostics_observed_events += 1;
            eligible_event_count += usize::from(eligible_candidates > 0);
            eligible_candidate_count += eligible_candidates;
        } else {
            eligibility_diagnostics_missing_events += 1;
        }
        let decision_id = match &result {
            Ok(cycle) if cycle.status == "order_submitting" => cycle_submission_decision_id(cycle),
            _ => None,
        };
        if let Some(decision_id) = decision_id {
            pending_decision_ids.push(decision_id);
        }
        let dropped_after = state.audit_tx.dropped.load(Ordering::Relaxed)
            + state.execution_audit_tx.dropped.load(Ordering::Relaxed);
        dropped_telemetry_events = dropped_telemetry_events
            .saturating_add(dropped_after.saturating_sub(dropped_before) as usize);
        let _ = std::hint::black_box(result);
    }
    let measured_elapsed = workload_started.elapsed();
    let submitted_order_events = pending_decision_ids.len();
    for (local_ms, transport_ms) in
        wait_for_shared_state_order_timings(&state, pending_decision_ids.len()).await
    {
        submit_ready_samples_ms.push(local_ms);
        transport_samples_ms.push(transport_ms);
    }
    let cycle_lock_wait_samples_ms = state
        .cycle_lock_wait_ms
        .lock()
        .await
        .values()
        .flatten()
        .copied()
        .collect();
    let mut measurements = production_path_measurements(
        event_samples_ms,
        submit_ready_samples_ms,
        transport_samples_ms,
        queue_wait_samples_ms,
        cycle_lock_wait_samples_ms,
        successful_events,
        submitted_order_events,
        event_count,
        (eligibility_diagnostics_missing_events == 0).then_some(eligible_event_count),
        (eligibility_diagnostics_missing_events == 0).then_some(eligible_candidate_count),
        eligibility_diagnostics_observed_events,
        eligibility_diagnostics_missing_events,
        dropped_telemetry_events,
        measured_elapsed,
        None,
        None,
        None,
        None,
    );
    collect_shared_state_timings(&state, &mut measurements);
    measurements
}

/// Run a simultaneous cross-symbol burst through the production precomputed
/// signal cycle. Event latency begins when each item is dispatched into the
/// task set and includes task scheduling/queue wait plus every production
/// decision gate until local reservation or rejection. Async Position
/// Management response timing is read afterward from each event's order
/// stage record and remains a separate distribution.
async fn benchmark_precomputed_signal_ingress_burst_with_symbols<F>(
    event_count: usize,
    workload: &str,
    max_concurrency: Option<usize>,
    dispatch_interval: Option<std::time::Duration>,
    mut symbol_for_event: F,
) -> ProductionPathBenchmarkMeasurements
where
    F: FnMut(usize) -> String,
{
    use std::time::Instant;
    #[cfg(feature = "benchmark-support")]
    begin_benchmark_entry_intent_batch_timing_capture();
    assert!(
        event_count >= 128,
        "cross-symbol burst requires at least 128 events"
    );
    let state = Arc::new(benchmark_precomputed_ingress_state(workload));
    let symbols = (0..event_count)
        .map(&mut symbol_for_event)
        .collect::<Vec<_>>();
    let distinct_symbols = symbols
        .iter()
        .collect::<std::collections::HashSet<_>>()
        .len();
    let dashboards = (0..event_count)
        .map(|index| benchmark_precomputed_ingress_dashboard(index, &symbols[index]))
        .collect::<Vec<_>>();
    let concurrency_limit =
        max_concurrency.map(|limit| Arc::new(tokio::sync::Semaphore::new(limit)));
    let mut tasks = JoinSet::new();
    let workload_started = Instant::now();
    for (index, mut dashboard) in dashboards.into_iter().enumerate() {
        let state = Arc::clone(&state);
        let concurrency_limit = concurrency_limit.clone();
        let enqueued_at = Instant::now();
        dashboard.queued_at = Some(enqueued_at);
        tasks.spawn(async move {
            let _permit = match concurrency_limit {
                Some(limit) => Some(
                    limit
                        .acquire_owned()
                        .await
                        .expect("benchmark concurrency semaphore remains open"),
                ),
                None => None,
            };
            let queue_wait_ms = enqueued_at.elapsed().as_secs_f64() * 1_000.0;
            dashboard.queue_wait_ms = Some(queue_wait_ms);
            let result = run_cycle_inner(&state, dashboard).await;
            let event_latency_ms = enqueued_at.elapsed().as_secs_f64() * 1_000.0;
            let decision_id = match &result {
                Ok(cycle) if cycle.status == "order_submitting" => {
                    cycle_submission_decision_id(cycle)
                }
                _ => None,
            };
            (
                event_latency_ms,
                queue_wait_ms,
                result.is_ok(),
                result
                    .as_ref()
                    .ok()
                    .and_then(cycle_eligible_candidate_count),
                decision_id,
            )
        });
        if index + 1 < event_count {
            if let Some(interval) = dispatch_interval {
                tokio::time::sleep(interval).await;
            }
        }
    }

    let mut event_samples_ms = Vec::with_capacity(event_count);
    let mut queue_wait_samples_ms = Vec::with_capacity(event_count);
    let mut successful_events = 0;
    let mut eligible_event_count = 0;
    let mut eligible_candidate_count = 0;
    let mut eligibility_diagnostics_observed_events = 0;
    let mut eligibility_diagnostics_missing_events = 0;
    let mut submitted_order_events = 0;
    let mut pending_decision_latencies = Vec::new();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok((latency_ms, queue_wait_ms, successful, eligible_candidates, decision_id)) => {
                event_samples_ms.push(latency_ms);
                queue_wait_samples_ms.push(queue_wait_ms);
                successful_events += usize::from(successful);
                if let Some(eligible_candidates) = eligible_candidates {
                    eligibility_diagnostics_observed_events += 1;
                    eligible_event_count += usize::from(eligible_candidates > 0);
                    eligible_candidate_count += eligible_candidates;
                } else {
                    eligibility_diagnostics_missing_events += 1;
                }
                if let Some(decision_id) = decision_id {
                    submitted_order_events += 1;
                    pending_decision_latencies.push((decision_id, latency_ms));
                }
            }
            Err(_) => {
                // A worker panic still contributes an event sample and reduces
                // the success count; the enclosing burst keeps every outcome.
                event_samples_ms.push(workload_started.elapsed().as_secs_f64() * 1_000.0);
                eligibility_diagnostics_missing_events += 1;
            }
        }
    }
    let measured_elapsed = workload_started.elapsed();

    let mut submit_ready_samples_ms = Vec::with_capacity(pending_decision_latencies.len());
    let mut transport_samples_ms = Vec::with_capacity(pending_decision_latencies.len());
    for (local_ms, transport_ms) in
        wait_for_shared_state_order_timings(&state, pending_decision_latencies.len()).await
    {
        submit_ready_samples_ms.push(local_ms);
        transport_samples_ms.push(transport_ms);
    }
    let dropped_telemetry_events = (state.audit_tx.dropped.load(Ordering::Relaxed)
        + state.execution_audit_tx.dropped.load(Ordering::Relaxed))
        as usize;
    let cycle_lock_wait_samples_ms = state
        .cycle_lock_wait_ms
        .lock()
        .await
        .values()
        .flatten()
        .copied()
        .collect();
    let mut measurements = production_path_measurements(
        event_samples_ms,
        submit_ready_samples_ms,
        transport_samples_ms,
        queue_wait_samples_ms,
        cycle_lock_wait_samples_ms,
        successful_events,
        submitted_order_events,
        event_count,
        (eligibility_diagnostics_missing_events == 0).then_some(eligible_event_count),
        (eligibility_diagnostics_missing_events == 0).then_some(eligible_candidate_count),
        eligibility_diagnostics_observed_events,
        eligibility_diagnostics_missing_events,
        dropped_telemetry_events,
        measured_elapsed,
        Some(event_count),
        Some(distinct_symbols),
        max_concurrency,
        dispatch_interval.map(|interval| interval.as_millis() as u64),
    );
    #[cfg(feature = "benchmark-support")]
    {
        let event_latency_by_decision = pending_decision_latencies
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            event_latency_by_decision.len(),
            measurements.submitted_order_events,
            "each submitted event must carry one unique production decision ID"
        );
        let (batches, dropped_batches) = take_benchmark_entry_intent_batch_timings();
        measurements.entry_intent_batch_observations_dropped = dropped_batches;
        let mut correlations = Vec::with_capacity(event_latency_by_decision.len());
        let mut observed_decisions = BTreeSet::new();
        for batch in batches {
            if !batch.committed {
                continue;
            }
            assert_eq!(
                batch
                    .decision_capacity_wait_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>(),
                batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "each committed batch decision must retain an exact capacity-wait sample"
            );
            assert_eq!(
                batch
                    .decision_durable_wait_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>(),
                batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "each committed batch decision must retain an exact per-decision durable-wait sample"
            );
            assert_eq!(
                batch
                    .decision_preparation_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>(),
                batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "each committed batch decision must retain a preparation phase sample"
            );
            assert_eq!(
                batch
                    .decision_enqueue_lock_wait_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>(),
                batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "each committed batch decision must retain an enqueue-lock sample"
            );
            assert_eq!(
                batch
                    .decision_queue_wait_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>(),
                batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "each committed batch decision must retain a queue scheduling sample"
            );
            for decision_id in &batch.decision_ids {
                if let Some(event_latency_ms) = event_latency_by_decision.get(decision_id) {
                    assert!(
                        observed_decisions.insert(decision_id.clone()),
                        "decision must appear in exactly one committed intent batch: {decision_id}"
                    );
                    correlations.push(BenchmarkEntryIntentDecisionCorrelation {
                        decision_id: decision_id.clone(),
                        event_latency_ms: *event_latency_ms,
                        decision_capacity_wait_ms: *batch
                            .decision_capacity_wait_ms
                            .get(decision_id)
                            .expect("each committed decision has an exact capacity-wait sample"),
                        decision_preparation_ms: *batch
                            .decision_preparation_ms
                            .get(decision_id)
                            .expect("each committed decision has an exact preparation sample"),
                        decision_enqueue_lock_wait_ms: *batch
                            .decision_enqueue_lock_wait_ms
                            .get(decision_id)
                            .expect("each committed decision has an exact enqueue-lock sample"),
                        decision_queue_wait_ms: *batch
                            .decision_queue_wait_ms
                            .get(decision_id)
                            .expect("each committed decision has an exact queue-wait sample"),
                        decision_durable_wait_ms: *batch
                            .decision_durable_wait_ms
                            .get(decision_id)
                            .expect("each committed decision has an exact durable-wait sample"),
                        batch_decision_ids: batch.decision_ids.clone(),
                        writer_holder_id: batch.writer_holder_id,
                        writer_holder_phase: batch.writer_holder_phase.clone(),
                        writer_predecessor_holder_id: batch.writer_predecessor_holder_id,
                        writer_predecessor_phase: batch.writer_predecessor_phase.clone(),
                        writer_predecessor_hold_ms: batch.writer_predecessor_hold_ms,
                        writer_lock_wait_ms: batch.writer_lock_wait_ms,
                        writer_lock_hold_ms: batch.writer_lock_hold_ms,
                        durable_write_ms: batch.durable_write_ms,
                        position_management_request_prepare_ms: None,
                        position_management_rsocket_ms: None,
                        batch_stage_timings_ms: batch.stage_timings_ms.clone(),
                        stage_scope: "shared_group_commit_batch_not_per_decision",
                    });
                }
            }
        }
        assert_eq!(
            observed_decisions,
            event_latency_by_decision.keys().cloned().collect(),
            "every submitted event decision must join to its exact durable entry-intent batch"
        );
        correlations.sort_by(|left, right| left.decision_id.cmp(&right.decision_id));
        measurements.entry_intent_decision_correlations = correlations;
    }
    collect_shared_state_timings(&state, &mut measurements);
    measurements
}

/// Produce repeated durable-before-submit observations on one shared
/// AutoTrader state. Each bounded wave submits true no-fill IOC orders through
/// the production path, then uses production inactive-order reconciliation to
/// observe their absence from the PM active ledger and persist terminal
/// status before reusing a symbol. The measured event boundary ends at the
/// production order reservation; PM response and terminal reconciliation are
/// separately disclosed, not folded into its latency distribution.
async fn benchmark_durable_entry_ioc_waves(
    event_count: usize,
    wave_size: usize,
    requests: Arc<std::sync::Mutex<Vec<crate::service_rpc::RpcRequest>>>,
) -> anyhow::Result<ProductionPathBenchmarkMeasurements> {
    use std::time::Instant;
    #[cfg(feature = "benchmark-support")]
    begin_benchmark_entry_intent_batch_timing_capture();
    #[cfg(feature = "benchmark-support")]
    begin_benchmark_order_response_timing_capture();
    let allowed_symbols = strategy::autotrader_allowed_symbols();
    anyhow::ensure!(wave_size > 0 && wave_size <= allowed_symbols.len());
    anyhow::ensure!(event_count >= 100 && event_count % wave_size == 0);
    let state = Arc::new(benchmark_precomputed_ingress_state(
        "ingress-repeatable-ioc",
    ));
    // The fixture initializer creates and validates the temp DB/schema first;
    // from this point the real production writer owns every revision advance.
    // Each wave waits for its terminal snapshot to be durable before reuse, so
    // this detached worker is idle before fixture-file cleanup and is stopped
    // with the test's Tokio runtime.
    start_settings_persistence_worker(&state);
    let mut event_samples_ms = Vec::with_capacity(event_count);
    let mut queue_wait_samples_ms = Vec::with_capacity(event_count);
    let mut successful_events = 0;
    let mut eligible_event_count = 0;
    let mut eligible_candidate_count = 0;
    let mut eligibility_diagnostics_observed_events = 0;
    let mut eligibility_diagnostics_missing_events = 0;
    let mut submitted_decisions = Vec::with_capacity(event_count);
    let mut submitted_order_events = 0;
    let workload_started = Instant::now();

    for wave_start in (0..event_count).step_by(wave_size) {
        let mut tasks = JoinSet::new();
        let wave_end = wave_start + wave_size;
        for index in wave_start..wave_end {
            let symbol = allowed_symbols[(index - wave_start) % wave_size].to_owned();
            let (dashboard, assignment) = benchmark_precomputed_scout_ioc_dashboard(index, &symbol);
            let state = Arc::clone(&state);
            let enqueued_at = Instant::now();
            tasks.spawn(async move {
                let mut dashboard = dashboard;
                dashboard.queued_at = Some(enqueued_at);
                let queue_wait_ms = enqueued_at.elapsed().as_secs_f64() * 1_000.0;
                dashboard.queue_wait_ms = Some(queue_wait_ms);
                let signal = dashboard
                    .best
                    .first()
                    .expect("Scout benchmark fixture includes its source signal")
                    .clone();
                let market = dashboard
                    .markets
                    .get(&symbol)
                    .expect("Scout benchmark fixture includes its source market")
                    .clone();
                let now_ms = current_time_ms();
                let now = now_ms / 1_000;
                let stop_loss_percent = default_stop_loss_percent();
                let take_profit_percent = default_take_profit_percent();
                let result = submit_selected_signal(SelectedSignalOrderRequest {
                    state: &state,
                    dashboard: &dashboard,
                    signal: &signal,
                    exploratory: true,
                    scout_assignment: Some(assignment),
                    counterfactual_stop_loss_percent: stop_loss_percent,
                    counterfactual_take_profit_percent: take_profit_percent,
                    signal_selection_ms: 0.0,
                    context_threshold_refresh_ms: 0.0,
                    cycle_started_at: Instant::now(),
                    now,
                    now_ms,
                    market: market.clone(),
                    bid: 99.99,
                    ask: 100.01,
                    mid: 100.0,
                    market_cache_lookup_ms: 0.0,
                    market_http_fetch_ms: 0.0,
                })
                .await;
                let event_latency_ms = enqueued_at.elapsed().as_secs_f64() * 1_000.0;
                let decision_id = match &result {
                    Ok(cycle) if cycle.status == "order_submitting" => {
                        cycle_submission_decision_id(cycle)
                            .or_else(|| Some(signal_decision_id(&signal)))
                    }
                    _ => None,
                };
                let eligible_candidates = result
                    .as_ref()
                    .ok()
                    .filter(|cycle| cycle.status == "order_submitting")
                    .map(|_| 1);
                let result_detail = match &result {
                    Ok(cycle) => format!(
                        "status={} reason={}",
                        cycle.status,
                        cycle.reason.as_deref().unwrap_or("<none>")
                    ),
                    Err((status, reason)) => {
                        format!("http_status={status} reason={reason}")
                    }
                };
                (
                    index,
                    symbol,
                    event_latency_ms,
                    queue_wait_ms,
                    decision_id.is_some(),
                    eligible_candidates,
                    decision_id,
                    result_detail,
                )
            });
        }

        let mut wave_decisions = Vec::with_capacity(wave_size);
        while let Some(result) = tasks.join_next().await {
            let (
                event_index,
                symbol,
                latency_ms,
                queue_wait_ms,
                successful,
                eligible_candidates,
                decision_id,
                result_detail,
            ) = result
                .map_err(|error| anyhow::anyhow!("repeatable IOC wave task failed: {error}"))?;
            event_samples_ms.push(latency_ms);
            queue_wait_samples_ms.push(queue_wait_ms);
            successful_events += usize::from(successful);
            if let Some(eligible_candidates) = eligible_candidates {
                eligibility_diagnostics_observed_events += 1;
                eligible_event_count += usize::from(eligible_candidates > 0);
                eligible_candidate_count += eligible_candidates;
            } else {
                eligibility_diagnostics_missing_events += 1;
            }
            let decision_id = decision_id.ok_or_else(|| {
                let result_detail = result_detail.chars().take(512).collect::<String>();
                anyhow::anyhow!(
                    "repeatable workload event did not reach order_submitting: index={event_index} symbol={symbol} result={result_detail}"
                )
            })?;
            submitted_order_events += 1;
            submitted_decisions.push((decision_id.clone(), latency_ms));
            wave_decisions.push(decision_id);
        }
        anyhow::ensure!(
            wave_decisions.len() == wave_size,
            "each repeatable IOC wave must submit one order per allowlisted symbol"
        );
        wait_for_benchmark_ioc_submissions(&state, &wave_decisions).await?;
        reconcile_inactive_execution_orders(&state)
            .await
            .map_err(|(status, reason)| {
                anyhow::anyhow!(
                    "production IOC terminal reconciliation failed ({status}): {reason}"
                )
            })?;
        wait_for_benchmark_terminal_ioc_orders(&state, &wave_decisions, &requests).await?;
    }

    let measured_elapsed = workload_started.elapsed();
    let mut measurements = production_path_measurements(
        event_samples_ms,
        Vec::new(),
        Vec::new(),
        queue_wait_samples_ms,
        state
            .cycle_lock_wait_ms
            .lock()
            .await
            .values()
            .flatten()
            .copied()
            .collect(),
        successful_events,
        submitted_order_events,
        event_count,
        (eligibility_diagnostics_missing_events == 0).then_some(eligible_event_count),
        (eligibility_diagnostics_missing_events == 0).then_some(eligible_candidate_count),
        eligibility_diagnostics_observed_events,
        eligibility_diagnostics_missing_events,
        (state.audit_tx.dropped.load(Ordering::Relaxed)
            + state.execution_audit_tx.dropped.load(Ordering::Relaxed)) as usize,
        measured_elapsed,
        Some(wave_size),
        Some(wave_size),
        Some(wave_size),
        None,
    );
    #[cfg(feature = "benchmark-support")]
    {
        let event_latency_by_decision = submitted_decisions.into_iter().collect::<BTreeMap<_, _>>();
        anyhow::ensure!(
            event_latency_by_decision.len() == submitted_order_events,
            "every repeated IOC submission must have one unique decision ID"
        );

        let expected_decisions = event_latency_by_decision
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>();
        let response_correlations = exact_submission_response_correlations(
            &expected_decisions,
            take_benchmark_order_response_timings(),
        )?;
        let request_prepare_samples = response_correlations
            .iter()
            .map(|timing| timing.request_prepare_local_ms)
            .collect::<Vec<_>>();
        let rsocket_response_samples = response_correlations
            .iter()
            .map(|timing| timing.rsocket_request_response_ms)
            .collect::<Vec<_>>();
        anyhow::ensure!(
            response_correlations.len() == submitted_order_events,
            "request/response timing population must equal successful submitted-order population"
        );
        let response_by_decision = response_correlations
            .iter()
            .map(|response| {
                (
                    response.decision_id.clone(),
                    (
                        response.request_prepare_local_ms,
                        response.rsocket_request_response_ms,
                    ),
                )
            })
            .collect::<BTreeMap<_, _>>();
        measurements.submit_ready_local = Some(BenchmarkLatencyDistribution::from_samples_ms(
            request_prepare_samples,
        ));
        measurements.position_management_rsocket = Some(
            BenchmarkLatencyDistribution::from_samples_ms(rsocket_response_samples),
        );
        measurements.response_timing_sample_count = response_correlations.len();
        measurements.submission_response_decision_correlations = response_correlations;

        let (batches, dropped_batches) = take_benchmark_entry_intent_batch_timings();
        measurements.entry_intent_batch_observations_dropped = dropped_batches;
        let mut correlations = Vec::with_capacity(event_latency_by_decision.len());
        let mut observed_decisions = BTreeSet::new();
        for batch in batches {
            if !batch.committed {
                continue;
            }
            anyhow::ensure!(
                batch
                    .decision_capacity_wait_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    == batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "every repeated IOC batch decision must retain an exact capacity-wait sample"
            );
            anyhow::ensure!(
                batch
                    .decision_durable_wait_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    == batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "every repeated IOC batch decision must retain an exact durable-wait sample"
            );
            anyhow::ensure!(
                batch
                    .decision_preparation_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    == batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "every repeated IOC batch decision must retain a preparation phase sample"
            );
            anyhow::ensure!(
                batch
                    .decision_enqueue_lock_wait_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    == batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "every repeated IOC batch decision must retain an enqueue-lock sample"
            );
            anyhow::ensure!(
                batch
                    .decision_queue_wait_ms
                    .keys()
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    == batch.decision_ids.iter().cloned().collect::<BTreeSet<_>>(),
                "every repeated IOC batch decision must retain a queue scheduling sample"
            );
            for decision_id in &batch.decision_ids {
                if let Some(event_latency_ms) = event_latency_by_decision.get(decision_id) {
                    anyhow::ensure!(
                        observed_decisions.insert(decision_id.clone()),
                        "IOC decision appears in multiple committed entry batches: {decision_id}"
                    );
                    correlations.push(BenchmarkEntryIntentDecisionCorrelation {
                        decision_id: decision_id.clone(),
                        event_latency_ms: *event_latency_ms,
                        decision_capacity_wait_ms: *batch
                            .decision_capacity_wait_ms
                            .get(decision_id)
                            .expect(
                                "each committed IOC decision has an exact capacity-wait sample",
                            ),
                        decision_preparation_ms: *batch
                            .decision_preparation_ms
                            .get(decision_id)
                            .expect("each committed IOC decision has an exact preparation sample"),
                        decision_enqueue_lock_wait_ms: *batch
                            .decision_enqueue_lock_wait_ms
                            .get(decision_id)
                            .expect("each committed IOC decision has an exact enqueue-lock sample"),
                        decision_queue_wait_ms: *batch
                            .decision_queue_wait_ms
                            .get(decision_id)
                            .expect("each committed IOC decision has an exact queue-wait sample"),
                        decision_durable_wait_ms: *batch
                            .decision_durable_wait_ms
                            .get(decision_id)
                            .expect("each committed IOC decision has an exact durable-wait sample"),
                        batch_decision_ids: batch.decision_ids.clone(),
                        writer_holder_id: batch.writer_holder_id,
                        writer_holder_phase: batch.writer_holder_phase.clone(),
                        writer_predecessor_holder_id: batch.writer_predecessor_holder_id,
                        writer_predecessor_phase: batch.writer_predecessor_phase.clone(),
                        writer_predecessor_hold_ms: batch.writer_predecessor_hold_ms,
                        writer_lock_wait_ms: batch.writer_lock_wait_ms,
                        writer_lock_hold_ms: batch.writer_lock_hold_ms,
                        durable_write_ms: batch.durable_write_ms,
                        position_management_request_prepare_ms: Some(
                            response_by_decision
                                .get(decision_id.as_str())
                                .expect("each submitted IOC decision has exact PM timings")
                                .0,
                        ),
                        position_management_rsocket_ms: Some(
                            response_by_decision
                                .get(decision_id.as_str())
                                .expect("each submitted IOC decision has exact PM timings")
                                .1,
                        ),
                        batch_stage_timings_ms: batch.stage_timings_ms.clone(),
                        stage_scope: "shared_group_commit_batch_not_per_decision",
                    });
                }
            }
        }
        anyhow::ensure!(
            observed_decisions == event_latency_by_decision.keys().cloned().collect(),
            "every repeated IOC submission must join its exact committed entry batch"
        );
        correlations.sort_by(|left, right| left.decision_id.cmp(&right.decision_id));
        measurements.entry_intent_decision_correlations = correlations;
    }
    collect_shared_state_timings(&state, &mut measurements);
    Ok(measurements)
}

async fn wait_for_benchmark_ioc_submissions(
    state: &AutoTraderState,
    decision_ids: &[String],
) -> anyhow::Result<()> {
    anyhow::ensure!(!decision_ids.is_empty());
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let (submitted, observed) = {
            let settings = state.settings.lock().await;
            let submitted = decision_ids.iter().all(|decision_id| {
                settings.orders.iter().any(|order| {
                    order.decision_id.as_deref() == Some(decision_id.as_str())
                        && order.order_type.starts_with("Ioc")
                        && matches!(order.status.as_str(), "accepted" | "resting")
                        && order.filled_quantity.abs() <= 1e-12
                        && order.execution_order_id.is_some()
                })
            });
            let observed = settings
                .orders
                .iter()
                .filter(|order| {
                    order.decision_id.as_deref().is_some_and(|decision_id| {
                        decision_ids.iter().any(|expected| expected == decision_id)
                    })
                })
                .map(|order| {
                    (
                        order.decision_id.clone(),
                        order.order_type.clone(),
                        order.status.clone(),
                        order.execution_order_id.clone(),
                        order.filled_quantity,
                    )
                })
                .collect::<Vec<_>>();
            (submitted, observed)
        };
        if submitted {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "successful no-fill IOC submissions did not apply an exact PM order identity; expected={decision_ids:?} observed={observed:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

async fn wait_for_benchmark_terminal_ioc_orders(
    state: &AutoTraderState,
    decision_ids: &[String],
    requests: &Arc<std::sync::Mutex<Vec<crate::service_rpc::RpcRequest>>>,
) -> anyhow::Result<()> {
    anyhow::ensure!(!decision_ids.is_empty());
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let persisted = state
            .settings_persist_durable_revision
            .load(Ordering::Acquire)
            >= state.settings_persist_revision.load(Ordering::Acquire);
        let (terminal, observed) = {
            let settings = state.settings.lock().await;
            let observed = settings
                .orders
                .iter()
                .filter(|order| {
                    order.decision_id.as_deref().is_some_and(|decision_id| {
                        decision_ids.iter().any(|expected| expected == decision_id)
                    })
                })
                .map(|order| {
                    (
                        order.decision_id.clone(),
                        order.purpose.clone(),
                        order.order_type.clone(),
                        order.status.clone(),
                        order.execution_order_id.clone(),
                        order.filled_quantity,
                        order.failure_reason.clone(),
                        order.expires_at,
                    )
                })
                .collect::<Vec<_>>();
            let terminal = decision_ids.iter().all(|decision_id| {
                observed.iter().any(|order| {
                    order.0.as_deref() == Some(decision_id.as_str())
                        && order.2.starts_with("Ioc")
                        && order.3 == "expired_or_cancelled"
                        && order.5.abs() <= 1e-12
                        && order.6.as_deref() == Some("removed_from_execution_ledger")
                })
            });
            (terminal, observed)
        };
        if terminal && persisted {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            let (request_count, get_order_count, last_get_order_path) = {
                let requests = requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let get_orders = requests
                    .iter()
                    .filter(|request| {
                        request.method == "GET" && request.path == "/positions/orders"
                    })
                    .collect::<Vec<_>>();
                (
                    requests.len(),
                    get_orders.len(),
                    get_orders.last().map(|request| request.path.clone()),
                )
            };
            anyhow::bail!(
                "production IOC order disappearance did not reach a durable no-fill terminal state: expected={decision_ids:?} observed={observed:?} settings_revision={} durable_revision={} request_count={request_count} get_positions_orders_count={get_order_count} last_get_positions_orders_path={last_get_order_path:?} configured_get_positions_orders_response={{\"orders\":[]}}",
                state.settings_persist_revision.load(Ordering::Acquire),
                state
                    .settings_persist_durable_revision
                    .load(Ordering::Acquire),
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

async fn benchmark_precomputed_signal_ingress_burst(
    event_count: usize,
) -> ProductionPathBenchmarkMeasurements {
    const SYMBOLS: [&str; 4] = ["BTC-USDT", "ETH-USDT", "SOL-USDT", "XRP-USDT"];
    benchmark_precomputed_signal_ingress_burst_with_symbols(
        event_count,
        "ingress-burst",
        None,
        None,
        |index| SYMBOLS[index % SYMBOLS.len()].to_owned(),
    )
    .await
}

/// Saturate a multi-thread runtime with independent entry candidates on one
/// shared state. Symbols are selected only from the authoritative AutoTrader
/// allowlist; the list is intentionally cycled because it is finite. Cycle
/// diagnostics count eligible candidates separately from submissions.
async fn benchmark_precomputed_signal_ingress_multithread(
    event_count: usize,
) -> ProductionPathBenchmarkMeasurements {
    let allowed_symbols = strategy::autotrader_allowed_symbols();
    benchmark_precomputed_signal_ingress_burst_with_symbols(
        event_count,
        "ingress-multithread-allowlist-burst",
        None,
        None,
        |index| allowed_symbols[index % allowed_symbols.len()].to_owned(),
    )
    .await
}

async fn benchmark_precomputed_signal_ingress_multithread_sustained(
    event_count: usize,
) -> ProductionPathBenchmarkMeasurements {
    let allowed_symbols = strategy::autotrader_allowed_symbols();
    benchmark_precomputed_signal_ingress_burst_with_symbols(
        event_count,
        "ingress-multithread-sustained",
        Some(16),
        Some(std::time::Duration::from_millis(8)),
        |index| allowed_symbols[index % allowed_symbols.len()].to_owned(),
    )
    .await
}

/// Invoke the production exit decision and IOC submission path repeatedly on
/// one shared AutoTraderState/settings path. Response timing is split into
/// local request preparation and Position Management RSocket round trip.
async fn benchmark_emergency_ioc_exit_path(
    state: AutoTraderState,
    symbol: String,
    strategy_key: String,
    position: TraderPosition,
    market: serde_json::Value,
    event_count: usize,
) -> ProductionPathBenchmarkMeasurements {
    let state = Arc::new(state);
    let mut measurements = measure_production_path_events(
        event_count,
        |_| {
            let state = Arc::clone(&state);
            let symbol = symbol.clone();
            let strategy_key = strategy_key.clone();
            let position = position.clone();
            let market = market.clone();
            let mut inputs = BTreeMap::from([(symbol.clone(), market)]);
            async move {
                evaluate_position_exit(&state, symbol, strategy_key, position, &mut inputs).await
            }
        },
        |result| {
            let order_submitted = result.as_ref().is_some_and(|cycle| {
                matches!(cycle.status, "order_submitted" | "order_resting")
                    && cycle.order_response.is_some()
            });
            let timings = result
                .as_ref()
                .and_then(|cycle| cycle.order_response.as_ref())
                .and_then(response_timing_boundaries);
            (order_submitted, timings)
        },
    )
    .await;
    collect_shared_state_timings(&state, &mut measurements);
    measurements
}

/// Measure the production emergency trigger/evaluate path while four ordinary
/// entry cycles and a durable snapshot request contend on the same state. The
/// local-stage sample is elapsed evaluate_position_exit time less the separately
/// instrumented PM RSocket request/response interval. This conservatively
/// includes any local post-response work and excludes PM/exchange transport.
async fn benchmark_emergency_ioc_exit_under_entry_and_persistence_load(
    event_count: usize,
) -> (ProductionPathBenchmarkMeasurements, usize, usize) {
    use std::time::Instant;

    const ENTRY_EVENTS_PER_WAVE: usize = 4;
    assert!(
        event_count >= 100,
        "emergency p99 requires at least 100 samples"
    );
    let entry_symbols = strategy::autotrader_allowed_symbols()
        .into_iter()
        .filter(|symbol| **symbol != "BTC-USDT")
        .collect::<Vec<_>>();
    assert!(
        entry_symbols.len() >= ENTRY_EVENTS_PER_WAVE,
        "concurrent emergency fixture requires four distinct allowed entry symbols"
    );
    let mut local_samples = Vec::with_capacity(event_count);
    let mut transport_samples = Vec::with_capacity(event_count);
    let mut successful_entry_events = 0usize;
    let mut persistence_successes = 0usize;
    let started = Instant::now();

    for index in 0..event_count {
        let (mut fixture, symbol, strategy_key, position, market) =
            benchmark_emergency_exit_fixture(index + 1);
        // Keep each emergency order isolated while retaining the production
        // persistence/RSocket paths. Every sample uses a fresh temp Settings DB.
        fixture.settings_path = std::env::temp_dir().join(format!(
            "auto-trader-bench-{}-emergency-concurrent-{index}.json",
            std::process::id()
        ));
        fixture.dated_carry_path = fixture.settings_path.with_extension("dated-carry.json");
        let state = Arc::new(fixture);
        let emergency_state = Arc::clone(&state);
        let entry_state = Arc::clone(&state);
        let persistence_state = Arc::clone(&state);
        let entry_symbols = entry_symbols.clone();
        request_settings_persist(&state)
            .expect("benchmark must request a real durable Settings revision");
        let required_durable_revision = state.settings_persist_revision.load(Ordering::Acquire);
        let emergency = async move {
            let trigger_started = Instant::now();
            let mut inputs = BTreeMap::from([(symbol.clone(), market)]);
            let result = evaluate_position_exit(
                &emergency_state,
                symbol,
                strategy_key,
                position,
                &mut inputs,
            )
            .await
            .map_err(|error| anyhow::anyhow!(error.1))?
            .ok_or_else(|| anyhow::anyhow!("emergency exit produced no cycle result"))?;
            anyhow::ensure!(
                matches!(result.status, "order_submitted" | "order_resting")
                    && result.order_response.is_some(),
                "emergency exit did not reach IOC output"
            );
            let (local_ms, transport_ms) = result
                .order_response
                .as_ref()
                .and_then(response_timing_boundaries)
                .ok_or_else(|| anyhow::anyhow!("emergency IOC timing boundaries unavailable"))?;
            let trigger_to_response_ms = trigger_started.elapsed().as_secs_f64() * 1_000.0;
            let conservative_local_stage_ms = trigger_to_response_ms - transport_ms;
            anyhow::ensure!(
                conservative_local_stage_ms.is_finite() && conservative_local_stage_ms >= 0.0,
                "emergency local stage must be finite and at least the separately timed RSocket interval"
            );
            let _payload_ready_local_ms = local_ms;
            Ok::<_, anyhow::Error>((conservative_local_stage_ms, transport_ms))
        };
        let entry_pressure = async move {
            let mut tasks = JoinSet::new();
            for entry_index in 0..ENTRY_EVENTS_PER_WAVE {
                let state = Arc::clone(&entry_state);
                let symbol = entry_symbols[(index + entry_index) % entry_symbols.len()].clone();
                let dashboard = benchmark_precomputed_ingress_dashboard(
                    event_count * ENTRY_EVENTS_PER_WAVE
                        + index * ENTRY_EVENTS_PER_WAVE
                        + entry_index,
                    &symbol,
                );
                tasks.spawn(async move { run_cycle_inner(&state, dashboard).await.is_ok() });
            }
            let mut successful = 0;
            while let Some(result) = tasks.join_next().await {
                successful += usize::from(result.expect("entry pressure task must join"));
            }
            successful
        };
        let persistence_pressure = async move {
            // The ordinary entries mutate the same Settings revision; this
            // invokes the production durable snapshot waiter while they run.
            tokio::time::sleep(std::time::Duration::from_micros(50)).await;
            persist_settings_snapshot_durable(&persistence_state)
                .await
                .is_ok()
                && persistence_state
                    .settings_persist_durable_revision
                    .load(Ordering::Acquire)
                    >= required_durable_revision
        };
        let (emergency_result, entry_successes, persisted) =
            tokio::join!(emergency, entry_pressure, persistence_pressure);
        let (local_ms, transport_ms) =
            emergency_result.expect("emergency local trigger-to-output stage must complete");
        local_samples.push(local_ms);
        transport_samples.push(transport_ms);
        successful_entry_events += entry_successes;
        persistence_successes += usize::from(persisted);
    }
    let elapsed = started.elapsed();
    assert!(
        successful_entry_events > 0,
        "concurrent entry pressure must exercise production cycle handling"
    );
    assert_eq!(
        persistence_successes, event_count,
        "every wave must complete its durable snapshot request"
    );
    let local = BenchmarkLatencyDistribution::from_samples_ms(local_samples);
    let transport = BenchmarkLatencyDistribution::from_samples_ms(transport_samples);
    let submitted = local.sample_count;
    let measurements = ProductionPathBenchmarkMeasurements {
        event_latency: local.clone(),
        submit_ready_local: Some(local),
        position_management_rsocket: Some(transport),
        event_count: submitted,
        candidate_event_count: 0,
        eligible_event_count: None,
        eligible_candidate_count: None,
        eligibility_diagnostics_observed_events: 0,
        eligibility_diagnostics_missing_events: submitted,
        successful_events: submitted,
        submitted_order_events: submitted,
        non_submitted_events: 0,
        response_timing_sample_count: submitted,
        queue_wait: None,
        cycle_lock_wait: None,
        auxiliary_timings: BTreeMap::new(),
        #[cfg(feature = "benchmark-support")]
        entry_intent_decision_correlations: Vec::new(),
        #[cfg(feature = "benchmark-support")]
        submission_response_decision_correlations: Vec::new(),
        #[cfg(feature = "benchmark-support")]
        entry_intent_batch_observations_dropped: 0,
        dropped_telemetry_events: 0,
        concurrent_events: Some(ENTRY_EVENTS_PER_WAVE + 1),
        distinct_symbols: Some(ENTRY_EVENTS_PER_WAVE + 1),
        max_in_flight: Some(ENTRY_EVENTS_PER_WAVE + 1),
        dispatch_interval_ms: Some(0),
        burst_throughput_events_per_second: Some(
            submitted as f64 * 1_000.0 / elapsed.as_secs_f64().max(f64::EPSILON),
        ),
        elapsed_ms: elapsed.as_secs_f64() * 1_000.0,
        events_per_second: submitted as f64 / elapsed.as_secs_f64().max(f64::EPSILON),
    };
    (measurements, successful_entry_events, persistence_successes)
}

fn benchmark_fixture_state(settings: Settings, workload: &str, index: usize) -> AutoTraderState {
    let mut state = benchmark_snapshot_state(settings);
    // Production-path fixtures must preserve the actual audit availability
    // gate. The generic snapshot microbenchmark uses one-byte queues because
    // it never enqueues production events; that capacity rejects every audit
    // and correctly pauses real signal entries.
    state.audit_tx = AuditQueue::new(
        DECISION_AUDIT_QUEUE_CAPACITY,
        DECISION_AUDIT_QUEUE_MAX_BYTES,
    );
    state.execution_audit_tx = AuditQueue::new(
        EXECUTION_AUDIT_QUEUE_CAPACITY,
        EXECUTION_AUDIT_QUEUE_MAX_BYTES,
    );
    let fixture_id = format!("{}-{workload}-{index}", std::process::id());
    state.settings_path = std::env::temp_dir().join(format!("auto-trader-bench-{fixture_id}.json"));
    state.dated_carry_path =
        std::env::temp_dir().join(format!("auto-trader-bench-{fixture_id}.dated-carry.json"));
    state
}

fn cleanup_benchmark_fixture_files(workload: &str, fixture_instances: usize) {
    for index in 0..fixture_instances {
        let fixture_id = format!("{}-{workload}-{index}", std::process::id());
        let settings_path =
            std::env::temp_dir().join(format!("auto-trader-bench-{fixture_id}.json"));
        let carry_path =
            std::env::temp_dir().join(format!("auto-trader-bench-{fixture_id}.dated-carry.json"));
        let _ = std::fs::remove_file(settings_path);
        let _ = std::fs::remove_file(carry_path);
    }
}

fn benchmark_local_market(updated_at_ms: u64) -> serde_json::Value {
    serde_json::json!({
        "updated_at_ms": updated_at_ms,
        "bids": [{"price": 99.99, "size": 100.0}],
        "asks": [{"price": 100.01, "size": 100.0}],
        "bid": 99.99,
        "ask": 100.01
    })
}

fn benchmark_precomputed_ingress_state(workload: &str) -> AutoTraderState {
    let strategy =
        Strategy::from_name("live-momentum").expect("benchmark live strategy must be registered");
    let mut settings = Settings::default();
    settings.strategies = vec![strategy];
    settings.signal_strategies_enabled = true;
    let state = benchmark_fixture_state(settings.clone(), workload, 0);
    persist_settings(&state.settings_path, &settings)
        .expect("benchmark startup must durably initialize Settings and intent schema");
    let connection = rusqlite::Connection::open(&state.settings_path)
        .expect("benchmark startup database must open after initialization");
    let reservation_schema_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='durable_entry_reservations')",
            [],
            |row| row.get(0),
        )
        .expect("benchmark startup schema lookup must succeed");
    assert!(
        reservation_schema_exists,
        "durable intent schema must exist before the first measured reservation"
    );
    state
}

fn benchmark_precomputed_ingress_dashboard(index: usize, symbol: &str) -> Dashboard {
    let timestamp_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let strategy =
        Strategy::from_name("live-momentum").expect("benchmark live strategy must be registered");
    let mut signal = benchmark_signal("live-momentum", true);
    signal.symbol = symbol.to_owned();
    signal.timestamp = timestamp_ms;
    signal.strategy_decision = Some(serde_json::json!({
        "live_worker_decision": "enter",
        "live_worker_event_id": format!("benchmark-live-event-{index}"),
        "live_worker_decision_id": format!("benchmark-live-decision-{index}"),
        "score": 1.0,
        "strength": 1.0,
        "observed_close": 100.0,
        "primary_level": 99.0,
        "secondary_level": 99.0,
        "primary_metric_value": 1.0,
        "strategy_order_size_multiplier": 0.5
    }));
    let parameters = strategy
        .parameter_specs()
        .into_iter()
        .map(|spec| (spec.key.as_str().to_owned(), spec.default))
        .collect::<BTreeMap<_, _>>();
    signal.strategy_decision.as_mut().unwrap()["strategy_parameters"] =
        serde_json::json!(parameters);
    let market = benchmark_local_market(timestamp_ms);
    Dashboard {
        best: vec![signal],
        markets: Arc::new(BTreeMap::from([(symbol.to_owned(), market)])),
        queued_at: None,
        queue_wait_ms: None,
    }
}

fn benchmark_precomputed_scout_ioc_dashboard(
    index: usize,
    symbol: &str,
) -> (Dashboard, ScoutExecutionAssignment) {
    let timestamp_ms = current_time_ms();
    let opportunity_cluster_id = format!("op1-{index:032x}");
    let profile_id = format!("benchmark-live-momentum-profile-{index}");
    let source_insight_event_id = format!("insights:benchmark-event-{index}");
    let parameters = Strategy::LiveMomentum
        .parameter_specs()
        .into_iter()
        .map(|spec| (spec.key.as_str().to_owned(), spec.default))
        .collect::<BTreeMap<_, _>>();
    let parameters_sha256 = strategy::StructureAttribution::parameters_sha256_for(&parameters)
        .strip_prefix("sha256:")
        .expect("benchmark REV-SFP parameters hash is canonical")
        .to_owned();
    let projection = strategy::StructureReversalProjection {
        detector_id: "REV-SFP:v1".into(),
        result: "match".into(),
        direction: Some("bullish".into()),
        timeframe_ms: 60_000,
        availability: "available".into(),
        market_stream_status: "continuous".into(),
        volume_status: "complete".into(),
        observed_at_ms: Some(timestamp_ms),
        level: Some(100.0),
        sweep_extreme: Some(99.0),
        target_level: Some(102.0),
        atr_at_sweep: Some(1.0),
        penetration_atr: Some(0.2),
        occurred_at_ms: Some(timestamp_ms.saturating_sub(100)),
        detected_at_ms: Some(timestamp_ms.saturating_sub(50)),
        confirmed_at_ms: Some(timestamp_ms),
        expiry_at_ms: Some(timestamp_ms.saturating_add(30_000)),
        confirmation_bars: Some(2),
        opportunity_cluster_id: Some(opportunity_cluster_id.clone()),
        catalogue_id: Some("REV-SFP".into()),
        opportunity_identity_version: Some(1),
        detector_version: Some("REV-SFP:v1".into()),
        variant_id: Some("default".into()),
        parameters_sha256: Some(parameters_sha256),
        parameters: Some(parameters),
        ..strategy::StructureReversalProjection::default()
    };
    let attribution = projection
        .source_attribution(None, None)
        .expect("benchmark assignment uses exact source REV-SFP attribution");
    let mut source_signal = benchmark_signal("live-momentum", true);
    source_signal.symbol = symbol.to_owned();
    source_signal.direction = "bullish".into();
    source_signal.timestamp = timestamp_ms;
    source_signal.candle_reversals = vec![projection];
    source_signal.strategy_decision = Some(serde_json::json!({
        "source_insight_event_id": source_insight_event_id,
        "live_worker_event_id": format!("benchmark-live-event-{index}"),
        "live_worker_decision_id": format!("benchmark-live-decision-{index}"),
        "learning_profile_id": profile_id,
        "learning_profile_version": 1,
        "strategy_parameters": Strategy::LiveMomentum.parameter_specs().into_iter().map(|spec| {
            (spec.key.as_str().to_owned(), spec.default)
        }).collect::<BTreeMap<_, _>>(),
        "score": 1.0,
        "strength": 1.0,
        "observed_close": 100.0,
        "primary_level": 99.0,
        "secondary_level": 99.0,
        "primary_metric_value": 1.0,
        "strategy_order_size_multiplier": 0.5
    }));

    let paired_action_sha256 = default_scout_candidate_action_hash();
    let request_id = format!("benchmark-scout-request-{index}");
    let mut assignment = ScoutExecutionAssignment {
        schema_version: 1,
        request_id,
        source_insight_event_id: format!("insights:benchmark-event-{index}"),
        opportunity_cluster_id,
        family_id: String::new(),
        comparison_id: String::new(),
        paired_action_sha256: paired_action_sha256.clone(),
        arm_id: format!("benchmark-scout-baseline-{index}"),
        arm_role: "baseline".into(),
        profile_id: format!("benchmark-live-momentum-profile-{index}"),
        profile_version: 1,
        decision_time_ms: timestamp_ms,
        expires_at_ms: timestamp_ms.saturating_add(20_000),
        pair_notional_budget_usd: 100.0,
        pair_stop_risk_budget_usd: 1.0,
        arm_notional_cap_usd: 25.0,
        arm_stop_risk_cap_usd: 0.25,
        symbol: symbol.to_owned(),
        strategy: "live-momentum".into(),
        direction: "bullish".into(),
        source_signal,
        attribution,
        action: ScoutExecutionArmAction::Baseline,
    };
    assignment.family_id = scout_assignment_family_id(&assignment)
        .expect("benchmark assignment has stable family identity");
    assignment.comparison_id =
        scout_assignment_comparison_id(&assignment.family_id, &paired_action_sha256)
            .expect("benchmark assignment has stable pair identity");
    let mut signal = assignment.source_signal.clone();
    signal
        .strategy_decision
        .get_or_insert_with(|| serde_json::json!({}))["scout_execution_assignment"] =
        serde_json::to_value(&assignment).expect("benchmark Scout assignment serializes");
    let market = benchmark_local_scout_market(timestamp_ms, symbol, index as u64 + 1);
    (
        Dashboard {
            best: vec![signal],
            markets: Arc::new(BTreeMap::from([(symbol.to_owned(), market)])),
            queued_at: None,
            queue_wait_ms: None,
        },
        assignment,
    )
}

fn benchmark_local_scout_market(
    updated_at_ms: u64,
    symbol: &str,
    source_cursor: u64,
) -> serde_json::Value {
    let source_epoch = "benchmark-source-epoch-v1";
    serde_json::json!({
        "updated_at_ms": updated_at_ms,
        "bids": [{"price": 99.99, "size": 100.0}],
        "asks": [{"price": 100.01, "size": 100.0}],
        "bid": 99.99,
        "ask": 100.01,
        "source_epoch": source_epoch,
        "source_cursor": source_cursor,
        "source_record_id": format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}")
    })
}

fn benchmark_emergency_exit_fixture(
    index: usize,
) -> (
    AutoTraderState,
    String,
    String,
    TraderPosition,
    serde_json::Value,
) {
    let symbol = "BTC-USDT".to_owned();
    let strategy = "live-vwap-dislocation".to_owned();
    let position = TraderPosition {
        quantity: 1.0,
        average_entry_price: 100.0,
        entry_decision_id: Some(format!("benchmark-exit-entry-{index}")),
        strategy: Some(strategy.clone()),
        stop_loss_percent: Some(1.0),
        ..TraderPosition::default()
    };
    let mut settings = Settings::default();
    settings.stop_loss_percent = 1.0;
    settings.take_profit_percent = 2.0;
    settings.positions.insert(symbol.clone(), position.clone());
    settings.strategy_positions.insert(
        symbol.clone(),
        BTreeMap::from([(strategy.clone(), position.clone())]),
    );
    let state = benchmark_fixture_state(settings, "emergency", index);
    let market = serde_json::json!({"bid": 98.5, "ask": 99.5});
    (state, symbol, strategy, position, market)
}

/// Run actual production ingress and emergency-stop wrappers against an
/// ephemeral local RSocket service double, and return separate machine-readable
/// evidence records. The service responds deterministically with zero fills;
/// the resulting records remain unaccepted and cannot satisfy release gates.
pub async fn run_local_production_path_benchmarks(
    event_count: usize,
    hardware: String,
    git_head: String,
    build_mode: String,
) -> anyhow::Result<Vec<AutoTraderPerformanceEvidence>> {
    use rsocket_rust::prelude::*;
    use rsocket_rust_transport_websocket::WebsocketServerTransport;
    use std::sync::{
        Mutex as StdMutex,
        atomic::{AtomicU64, Ordering},
    };

    #[derive(Clone)]
    struct ServiceDouble(Arc<StdMutex<Vec<crate::service_rpc::RpcRequest>>>);

    #[rsocket_rust::async_trait]
    impl RSocket for ServiceDouble {
        async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }
        async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }
        async fn request_response(&self, payload: Payload) -> anyhow::Result<Option<Payload>> {
            let request = serde_json::from_slice::<crate::service_rpc::RpcRequest>(
                payload
                    .data()
                    .ok_or_else(|| anyhow::anyhow!("request data missing"))?
                    .as_ref(),
            )?;
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(request.clone());
            let (status, body) = match (request.method.as_str(), request.path.as_str()) {
                ("POST", "/positions/orders") => {
                    let request_body = request.body.as_ref();
                    let is_entry_ioc = request_body.is_some_and(|body| {
                        body.get("order_type").and_then(serde_json::Value::as_str) == Some("ioc")
                            && body.get("reduce_only").and_then(serde_json::Value::as_bool)
                                != Some(true)
                    });
                    let order = if is_entry_ioc {
                        let client_order_id = request_body
                            .and_then(|body| body.get("client_order_id"))
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| {
                                anyhow::anyhow!("IOC request lacks client order identity")
                            })?;
                        serde_json::json!({
                            "id": format!("benchmark-ioc-no-fill:{client_order_id}"),
                            "status": "open",
                            "filled_quantity": 0.0
                        })
                    } else {
                        serde_json::json!({})
                    };
                    (
                        200,
                        serde_json::json!({
                        "status": "accepted",
                        "filled_quantity": 0.0,
                        "average_execution_price": null,
                        "estimated_fee": 0.0,
                            "order": order
                        }),
                    )
                }
                ("GET", "/positions/orders") => (200, serde_json::json!({"orders": []})),
                ("DELETE", _) => (200, serde_json::json!({})),
                _ => (
                    404,
                    serde_json::json!({"error": "unexpected benchmark route"}),
                ),
            };
            let response = crate::service_rpc::RpcResponse {
                status,
                body,
                headers: BTreeMap::from([("x-position-manager-handler-ms".into(), "0.01".into())]),
            };
            Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ))
        }
        fn request_stream(&self, _: Payload) -> Flux<anyhow::Result<Payload>> {
            Box::pin(futures_util::stream::empty())
        }
        fn request_channel(
            &self,
            _: Flux<anyhow::Result<Payload>>,
        ) -> Flux<anyhow::Result<Payload>> {
            Box::pin(futures_util::stream::empty())
        }
    }

    static RUN_ID: AtomicU64 = AtomicU64::new(1);
    anyhow::ensure!(event_count > 0, "benchmark event count must be positive");
    let _env_guard = service_endpoint_environment_lock();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    drop(listener);
    let endpoint = format!("ws://{address}");
    let requests = Arc::new(StdMutex::new(Vec::new()));
    let service = ServiceDouble(Arc::clone(&requests));
    let server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
            .serve()
            .await
            .expect("local benchmark RSocket service must run");
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;

    let previous_endpoint = std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL");
    unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &endpoint) };
    let ingress_state = benchmark_precomputed_ingress_state("ingress");
    let ingress = benchmark_precomputed_signal_ingress(ingress_state, event_count, |index| {
        benchmark_precomputed_ingress_dashboard(index, "BTC-USDT")
    })
    .await;
    let (emergency_state, symbol, strategy, position, market) = benchmark_emergency_exit_fixture(0);
    let emergency = benchmark_emergency_ioc_exit_path(
        emergency_state,
        symbol,
        strategy,
        position,
        market,
        event_count,
    )
    .await;
    let concurrent_emergency_event_count = event_count.max(128);
    let (
        concurrent_emergency,
        concurrent_emergency_successful_entry_cycles,
        concurrent_emergency_successful_snapshot_requests,
    ) = benchmark_emergency_ioc_exit_under_entry_and_persistence_load(
        concurrent_emergency_event_count,
    )
    .await;
    anyhow::ensure!(
        concurrent_emergency.event_latency.p99_ms <= 2.0,
        "concurrent emergency local trigger-to-output p99 {:.3}ms exceeds 2ms",
        concurrent_emergency.event_latency.p99_ms
    );
    let burst_event_count = event_count.max(128);
    let burst = benchmark_precomputed_signal_ingress_burst(burst_event_count).await;
    let multithread = benchmark_precomputed_signal_ingress_multithread(burst_event_count).await;
    let multithread_sustained =
        benchmark_precomputed_signal_ingress_multithread_sustained(burst_event_count).await;
    const REPEATABLE_SUBMISSION_WAVES: usize = 13;
    let repeatable_wave_size = strategy::autotrader_allowed_symbols()
        .len()
        .min(Settings::default().max_intraday_open_positions);
    let repeatable_submission_count = repeatable_wave_size * REPEATABLE_SUBMISSION_WAVES;
    anyhow::ensure!(
        repeatable_submission_count >= 100,
        "configured repeatable submission waves must provide at least 100 samples"
    );
    let requests_before_repeatable = requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/positions/orders")
        .count();
    let repeatable_result = benchmark_durable_entry_ioc_waves(
        repeatable_submission_count,
        repeatable_wave_size,
        Arc::clone(&requests),
    )
    .await;
    let requests_after_repeatable = requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/positions/orders")
        .count();
    if let Some(previous) = previous_endpoint {
        unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", previous) };
    } else {
        unsafe { std::env::remove_var("POSITION_MANAGEMENT_RSOCKET_URL") };
    }
    server.abort();
    cleanup_benchmark_fixture_files("ingress", 1);
    cleanup_benchmark_fixture_files("emergency", 1);
    cleanup_benchmark_fixture_files("emergency-concurrent", concurrent_emergency_event_count);
    cleanup_benchmark_fixture_files("ingress-burst", 1);
    cleanup_benchmark_fixture_files("ingress-multithread-allowlist-burst", 1);
    cleanup_benchmark_fixture_files("ingress-multithread-sustained", 1);
    cleanup_benchmark_fixture_files("ingress-repeatable-ioc", 1);
    let repeatable = repeatable_result?;
    anyhow::ensure!(
        requests_after_repeatable.saturating_sub(requests_before_repeatable)
            == repeatable.submitted_order_events,
        "repeatable benchmark POST request count must equal exact submitted-order count"
    );
    anyhow::ensure!(
        repeatable.submitted_order_events >= 100
            && repeatable.response_timing_sample_count == repeatable.submitted_order_events
            && repeatable.event_latency.sample_count == repeatable.event_count,
        "successful no-fill IOC workload lacks representative exact submit/response/event samples"
    );

    let seen_requests = requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let repeatable_post_requests = seen_requests
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/positions/orders")
        .skip(requests_before_repeatable)
        .take(requests_after_repeatable.saturating_sub(requests_before_repeatable))
        .collect::<Vec<_>>();
    let repeatable_client_order_ids = repeatable_post_requests
        .iter()
        .filter_map(|request| {
            request
                .body
                .as_ref()?
                .get("client_order_id")?
                .as_str()
                .map(str::to_owned)
        })
        .collect::<BTreeSet<_>>();
    anyhow::ensure!(
        repeatable_post_requests.len() == repeatable.submitted_order_events
            && repeatable_post_requests.iter().all(|request| {
                request.body.as_ref().is_some_and(|body| {
                    body.get("order_type").and_then(serde_json::Value::as_str) == Some("ioc")
                        && body.get("reduce_only").and_then(serde_json::Value::as_bool)
                            != Some(true)
                })
            })
            && repeatable_client_order_ids.len() == repeatable.submitted_order_events,
        "repeatable workload must contain only unique successful entry IOC requests"
    );
    anyhow::ensure!(
        ingress.event_latency.sample_count == event_count
            && ingress.response_timing_sample_count <= ingress.submitted_order_events,
        "precomputed ingress event/submit/response samples: {}/{}/{} for {event_count} events",
        ingress.event_latency.sample_count,
        ingress.submitted_order_events,
        ingress.response_timing_sample_count,
    );
    anyhow::ensure!(
        emergency.event_latency.sample_count == event_count
            && emergency.submitted_order_events == event_count
            && emergency.response_timing_sample_count == event_count,
        "emergency exit event/submit/response samples: {}/{}/{} for {event_count} events",
        emergency.event_latency.sample_count,
        emergency.submitted_order_events,
        emergency.response_timing_sample_count,
    );
    anyhow::ensure!(
        burst.event_count == burst_event_count
            && burst.concurrent_events == Some(burst_event_count)
            && burst.distinct_symbols == Some(4)
            && burst.event_latency.sample_count == burst_event_count
            && burst.submitted_order_events <= 4
            && burst.response_timing_sample_count <= burst.submitted_order_events,
        "cross-symbol burst evidence incomplete: {} event samples for {} events, {} submits, {} responses, {:?} concurrent, {:?} symbols",
        burst.event_latency.sample_count,
        burst.event_count,
        burst.submitted_order_events,
        burst.response_timing_sample_count,
        burst.concurrent_events,
        burst.distinct_symbols,
    );
    let multithread_eligible_events = multithread
        .eligible_event_count
        .ok_or_else(|| anyhow::anyhow!("multi-thread eligibility diagnostics are unavailable"))?;
    let multithread_eligible_candidates = multithread
        .eligible_candidate_count
        .ok_or_else(|| anyhow::anyhow!("multi-thread eligibility diagnostics are unavailable"))?;
    anyhow::ensure!(
        multithread.event_count == burst_event_count
            && multithread.candidate_event_count == burst_event_count
            && multithread.eligibility_diagnostics_observed_events == burst_event_count
            && multithread.eligibility_diagnostics_missing_events == 0
            && multithread_eligible_events <= burst_event_count
            && multithread_eligible_candidates <= burst_event_count
            && multithread.concurrent_events == Some(burst_event_count)
            && multithread.distinct_symbols == Some(strategy::autotrader_allowed_symbols().len())
            && multithread.event_latency.sample_count == burst_event_count
            && multithread.submitted_order_events <= multithread_eligible_candidates
            && multithread.submitted_order_events > 0
            && multithread.response_timing_sample_count <= multithread.submitted_order_events,
        "multi-thread allowlisted ingress evidence incomplete: {} candidate events, {} eligible events, {} eligible candidates, {} symbols, {} submits, {} responses",
        multithread.event_count,
        multithread_eligible_events,
        multithread_eligible_candidates,
        multithread.distinct_symbols.unwrap_or_default(),
        multithread.submitted_order_events,
        multithread.response_timing_sample_count,
    );
    let sustained_eligible_events =
        multithread_sustained.eligible_event_count.ok_or_else(|| {
            anyhow::anyhow!("sustained multi-thread eligibility diagnostics are unavailable")
        })?;
    let sustained_eligible_candidates =
        multithread_sustained
            .eligible_candidate_count
            .ok_or_else(|| {
                anyhow::anyhow!("sustained multi-thread eligibility diagnostics are unavailable")
            })?;
    anyhow::ensure!(
        multithread_sustained.event_count == burst_event_count
            && multithread_sustained.candidate_event_count == burst_event_count
            && multithread_sustained.eligibility_diagnostics_observed_events == burst_event_count
            && multithread_sustained.eligibility_diagnostics_missing_events == 0
            && sustained_eligible_events <= burst_event_count
            && sustained_eligible_candidates <= burst_event_count
            && multithread_sustained.concurrent_events == Some(burst_event_count)
            && multithread_sustained.distinct_symbols
                == Some(strategy::autotrader_allowed_symbols().len())
            && multithread_sustained.event_latency.sample_count == burst_event_count
            && multithread_sustained.submitted_order_events <= sustained_eligible_candidates
            && multithread_sustained.submitted_order_events > 0
            && multithread_sustained.response_timing_sample_count
                <= multithread_sustained.submitted_order_events,
        "bounded multi-thread ingress evidence incomplete: {} candidate events, {} eligible events, {} eligible candidates, {} symbols, {} submits, {} responses",
        multithread_sustained.event_count,
        sustained_eligible_events,
        sustained_eligible_candidates,
        multithread_sustained.distinct_symbols.unwrap_or_default(),
        multithread_sustained.submitted_order_events,
        multithread_sustained.response_timing_sample_count,
    );
    let received_market_orders = seen_requests
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/positions/orders")
        .count();
    let expected_market_orders = emergency.submitted_order_events
        + concurrent_emergency.submitted_order_events
        + ingress.submitted_order_events
        + burst.submitted_order_events
        + multithread.submitted_order_events
        + multithread_sustained.submitted_order_events;
    anyhow::ensure!(
        received_market_orders >= expected_market_orders,
        "local service double received {received_market_orders} market orders for {expected_market_orders} reported submissions"
    );
    anyhow::ensure!(
        seen_requests
            .iter()
            .filter(|request| {
                request.method == "POST"
                    && request.path == "/positions/orders"
                    && request
                        .body
                        .as_ref()
                        .and_then(|body| body.get("order_type"))
                        .and_then(serde_json::Value::as_str)
                        == Some("ioc")
                    && request
                        .body
                        .as_ref()
                        .and_then(|body| body.get("reduce_only"))
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            })
            .count()
            >= emergency.submitted_order_events + concurrent_emergency.submitted_order_events,
        "local service double did not observe the emergency IOC reduce-only submissions"
    );
    drop(seen_requests);

    let config = serde_json::json!({
        "fixture_version": 4,
        "event_count": event_count,
        "burst_event_count": burst_event_count,
        "burst_symbols": ["BTC-USDT", "ETH-USDT", "SOL-USDT", "XRP-USDT"],
        "multithread_symbol_source": "strategy::autotrader_allowed_symbols-cycled",
        "multithread_runtime": "tokio-multi-thread-shared-state",
        "sustained_batch_max_in_flight": 16,
        "sustained_batch_offered_rate_hz": 125,
        "sustained_batch_dispatch_interval_ms": 8,
        "sustained_batch_definition": "paced bounded-concurrency event batch; this is not a duration soak",
        "repeatable_durable_submission_count": repeatable_submission_count,
        "repeatable_durable_wave_size": repeatable_wave_size,
        "repeatable_durable_order_type": "production baseline Scout assignment selects bounded IOC after exact assignment and decision-market validation",
        "repeatable_durable_pm_response": "200 accepted zero-fill IOC with exact order ID; production open-order reconciliation confirms terminal absence and durable settings revision between waves",
        "repeatable_terminal_contract": "expired_or_cancelled with zero fill and removed_from_execution_ledger; no state reset, fake fill, or 409 rejection",
        "repeatable_fixture_scope": "synthetic REV-SFP and canonical paper-book identities exist only in per-workload temp Settings state and local RSocket test double; no Learning or operational publication",
        "state_model": "one-shared-autotrader-state-and-settings-path-per-workload",
        "position_management": "local-rsocket-zero-fill-double",
        "ingress": "source-validated-scout-baseline-selection",
        "emergency_exit": "one-percent-stop-loss-ioc"
    });
    use sha2::Digest as _;
    let config_hash = format!(
        "sha256:v1:{:x}",
        sha2::Sha256::digest(serde_json::to_vec(&config)?)
    );
    let run_id = RUN_ID.fetch_add(1, Ordering::Relaxed);
    let build_mode = if cfg!(debug_assertions) {
        "debug".to_owned()
    } else {
        build_mode
    };
    let mut records = vec![
        AutoTraderPerformanceEvidence::from_production_measurements(
            &format!("autotrader-precomputed-ingress-{run_id}"),
            &ingress,
            hardware.clone(),
            git_head.clone(),
            build_mode.clone(),
            config_hash.clone(),
        ),
        AutoTraderPerformanceEvidence::from_production_measurements(
            &format!("autotrader-emergency-ioc-exit-{run_id}"),
            &emergency,
            hardware.clone(),
            git_head.clone(),
            build_mode.clone(),
            config_hash.clone(),
        ),
        AutoTraderPerformanceEvidence::from_production_measurements(
            &format!("autotrader-emergency-ioc-exit-concurrent-local-{run_id}"),
            &concurrent_emergency,
            hardware.clone(),
            git_head.clone(),
            build_mode.clone(),
            config_hash.clone(),
        ),
        AutoTraderPerformanceEvidence::from_production_measurements(
            &format!("autotrader-precomputed-ingress-burst-{run_id}"),
            &burst,
            hardware.clone(),
            git_head.clone(),
            build_mode.clone(),
            config_hash.clone(),
        ),
        AutoTraderPerformanceEvidence::from_production_measurements(
            &format!("autotrader-precomputed-ingress-multithread-eligible-{run_id}"),
            &multithread,
            hardware.clone(),
            git_head.clone(),
            build_mode.clone(),
            config_hash.clone(),
        ),
        AutoTraderPerformanceEvidence::from_production_measurements(
            &format!("autotrader-precomputed-ingress-multithread-sustained-{run_id}"),
            &multithread_sustained,
            hardware.clone(),
            git_head.clone(),
            build_mode.clone(),
            config_hash.clone(),
        ),
        AutoTraderPerformanceEvidence::from_production_measurements(
            &format!("autotrader-precomputed-ingress-durable-ioc-no-fill-{run_id}"),
            &repeatable,
            hardware,
            git_head,
            build_mode,
            config_hash,
        ),
    ];
    if let Some(record) = records.get_mut(2) {
        record.event_latency_boundary = "internal emergency trigger/evaluate through response, less separately timed Position Management RSocket request/response; exchange transmission/acknowledgement are excluded".into();
        record.measurement_definition = format!(
            "{}; each of {} emergency samples ran concurrently with four distinct allowlisted entry cycles and one durably committed Settings snapshot waiter on the same state; conservative internal trigger/evaluate p99 after subtracting separate PM RSocket interval={:.3}ms (threshold 2.000ms); PM RSocket p99={:.3}ms is diagnostic and excluded; test-only workload success totals: entry_cycles={}, durable_snapshot_requests={}",
            record.measurement_definition,
            concurrent_emergency.event_count,
            concurrent_emergency.event_latency.p99_ms,
            concurrent_emergency
                .position_management_rsocket
                .as_ref()
                .map_or(f64::NAN, |d| d.p99_ms),
            concurrent_emergency_successful_entry_cycles,
            concurrent_emergency_successful_snapshot_requests,
        );
    }
    if let Some(record) = records.last_mut() {
        record.measurement_definition = format!(
            "{}; bounded repeated same-symbol entry waves use exact validated Scout baseline assignments and canonical decision-market fixtures only in temp benchmark state, invoke production selected-signal reservation and durable-before-submit path, receive successful zero-fill Position Management responses with exact order IDs, then production inactive-order reconciliation terminalizes absent orders; waits for terminal settings snapshot durability between waves; terminalization latency excluded from event boundary; not operational or empirical evidence",
            record.measurement_definition
        );
    }
    Ok(records)
}

/// The AutoTrader executable receives already-computed strategy signals.
/// There is no supported raw-market-to-feature-evaluation boundary in this
/// crate, so performance evidence emitted here must preserve this limitation.
pub const AUTOTRADER_UNSUPPORTED_PERFORMANCE_BOUNDARIES: &[&str] = &[
    "raw market event ingress and upstream Insights feature evaluation",
    "exchange transmission, acknowledgement, and fill latency (unless supplied as separate transport evidence)",
];

impl AutoTraderPerformanceEvidence {
    /// Persist input for performance_gate.py. The writer does not run the gate
    /// or imply that measurements passed acceptance.
    pub fn write_json(&self, path: &std::path::Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, bytes)
    }

    pub fn from_production_measurements(
        workload_id: &str,
        measurements: &ProductionPathBenchmarkMeasurements,
        hardware: String,
        git_head: String,
        build_mode: String,
        benchmark_config_sha256: String,
    ) -> Self {
        let mut distributions = BTreeMap::from([(
            format!("{workload_id}.event_latency"),
            measurements.event_latency.clone(),
        )]);
        if let Some(distribution) = &measurements.queue_wait {
            distributions.insert(format!("{workload_id}.queue_wait"), distribution.clone());
        }
        if let Some(distribution) = &measurements.cycle_lock_wait {
            distributions.insert(
                format!("{workload_id}.cycle_lock_wait"),
                distribution.clone(),
            );
        }
        if let Some(distribution) = &measurements.submit_ready_local {
            distributions.insert(
                format!("{workload_id}.submit_ready_local"),
                distribution.clone(),
            );
        }
        if let Some(distribution) = &measurements.position_management_rsocket {
            distributions.insert(
                format!("{workload_id}.position_management_rsocket_request_response"),
                distribution.clone(),
            );
        }
        for (name, distribution) in &measurements.auxiliary_timings {
            distributions.insert(format!("{workload_id}.{name}"), distribution.clone());
        }
        let eligible_events_label = measurements
            .eligible_event_count
            .map_or_else(|| "unavailable".to_owned(), |count| count.to_string());
        let eligible_candidates_label = measurements
            .eligible_candidate_count
            .map_or_else(|| "unavailable".to_owned(), |count| count.to_string());
        let eligible_rate_label = measurements
            .eligible_candidate_count
            .and_then(|count| {
                (measurements.elapsed_ms > 0.0)
                    .then_some(count as f64 * 1_000.0 / measurements.elapsed_ms)
            })
            .map_or_else(|| "unavailable".to_owned(), |rate| format!("{rate:.3}"));
        Self {
            hardware,
            git_head,
            build_mode,
            source_tree_dirty: None,
            measurement_scope: "AutoTrader production orchestration using one shared AutoTraderState and persisted settings path per workload with deterministic local Position Management RSocket double".into(),
            workload_id: workload_id.to_owned(),
            event_latency_boundary: if workload_id.contains("precomputed-ingress") {
                "run_cycle_inner return after local order reservation; asynchronous submit-ready preparation and RSocket response are separate distributions".into()
            } else {
                "evaluate_position_exit return after production IOC submission response".into()
            },
            measurement_definition: format!(
                "event latency measured at the documented production wrapper boundary; {} total events, {} input candidate events, {} eligible events with {} eligible candidates from cycle diagnostics, {} completed operations, {} order-submitting events, {} non-submitted events, {:.3} dispatched events/sec, {} eligible candidate signals/sec, {:.3} submitted-order events/sec; submit-ready and RSocket distributions use {} response timing samples; {} audit telemetry events dropped; concurrency={:?}; distinct_symbols={:?}; max_in_flight={:?}; dispatch_interval_ms={:?}; burst_throughput_events_per_second={:?}; cycle_lock_wait_samples={}; elapsed_ms={:.3}; bounded concurrent batches are not duration soaks",
                measurements.event_count,
                measurements.candidate_event_count,
                eligible_events_label,
                eligible_candidates_label,
                measurements.successful_events,
                measurements.submitted_order_events,
                measurements.non_submitted_events,
                measurements.events_per_second,
                eligible_rate_label,
                if measurements.elapsed_ms > 0.0 {
                    measurements.submitted_order_events as f64 * 1_000.0
                        / measurements.elapsed_ms
                } else {
                    0.0
                },
                measurements.response_timing_sample_count,
                measurements.dropped_telemetry_events,
                measurements.concurrent_events,
                measurements.distinct_symbols,
                measurements.max_in_flight,
                measurements.dispatch_interval_ms,
                measurements.burst_throughput_events_per_second,
                measurements.cycle_lock_wait.as_ref().map_or(0, |distribution| distribution.sample_count),
                measurements.elapsed_ms,
            ),
            benchmark_config_sha256,
            sampling_method: if eligibility_diagnostics_cover_all_candidates(measurements) {
                // The existing gate requires this exact method identifier.
                // Batch duration/concurrency limitations remain in the
                // measurement_definition field and do not change eligibility.
                "all_eligible_events".into()
            } else if measurements.concurrent_events.is_some() {
                "all_dispatched_events; eligibility_diagnostics_incomplete_or_not_applicable".into()
            } else {
                "all_sequential_events; eligibility_diagnostics_incomplete_or_not_applicable".into()
            },
            execution_runtime_flavor: tokio::runtime::Handle::try_current()
                .map(|handle| format!("{:?}", handle.runtime_flavor()))
                .unwrap_or_else(|_| "unavailable".to_owned()),
            acceptance_state: AUTOTRADER_BENCHMARK_ACCEPTANCE_STATE.to_owned(),
            event_count: measurements.event_count,
            candidate_event_count: measurements.candidate_event_count,
            eligible_event_count: measurements.eligible_event_count,
            eligible_candidate_count: measurements.eligible_candidate_count,
            eligibility_diagnostics_observed_events: measurements
                .eligibility_diagnostics_observed_events,
            eligibility_diagnostics_missing_events: measurements
                .eligibility_diagnostics_missing_events,
            successful_events: measurements.successful_events,
            submitted_order_events: measurements.submitted_order_events,
            non_submitted_events: measurements.non_submitted_events,
            response_timing_sample_count: measurements.response_timing_sample_count,
            events_per_second: measurements.events_per_second,
            eligible_signals_per_second: measurements
                .eligible_candidate_count
                .and_then(|count| (measurements.elapsed_ms > 0.0).then_some(
                    count as f64 * 1_000.0 / measurements.elapsed_ms,
                )),
            submitted_order_rate_per_second: if measurements.elapsed_ms > 0.0 {
                measurements.submitted_order_events as f64 * 1_000.0
                    / measurements.elapsed_ms
            } else {
                0.0
            },
            dropped_telemetry_events: measurements.dropped_telemetry_events,
            concurrent_events: measurements.concurrent_events,
            distinct_symbols: measurements.distinct_symbols,
            max_in_flight: measurements.max_in_flight,
            dispatch_interval_ms: measurements.dispatch_interval_ms,
            burst_throughput_events_per_second: measurements.burst_throughput_events_per_second,
            // The v35 eligible-ingress performance threshold must not count
            // candidates that were rejected/skipped by production gates.
            signals_per_second: measurements
                .eligible_candidate_count
                .and_then(|count| (measurements.elapsed_ms > 0.0).then_some(
                    count as f64 * 1_000.0 / measurements.elapsed_ms,
                )),
            measurements: distributions,
            #[cfg(feature = "benchmark-support")]
            entry_intent_decision_correlations: measurements
                .entry_intent_decision_correlations
                .clone(),
            #[cfg(feature = "benchmark-support")]
            submission_response_decision_correlations: measurements
                .submission_response_decision_correlations
                .clone(),
            unsupported_boundaries: AUTOTRADER_UNSUPPORTED_PERFORMANCE_BOUNDARIES
                .iter()
                .map(|boundary| (*boundary).to_owned())
                .collect(),
            exchange_network_latency: None,
        }
    }
}

#[cfg(test)]
mod benchmark_measurement_tests {
    use super::*;

    #[test]
    fn shared_state_timings_preserve_new_writer_lock_wait_and_hold_distributions() {
        let state = benchmark_snapshot_state(Settings::default());
        let persistence_samples = BTreeMap::from([
            ("snapshot_writer_lock_wait".to_owned(), vec![0.1, 0.2, 0.3]),
            ("snapshot_writer_lock_hold".to_owned(), vec![1.0, 2.0]),
            ("durable_writer_lock_wait".to_owned(), vec![0.4, 0.5]),
            ("durable_writer_lock_hold".to_owned(), vec![3.0, 4.0, 5.0]),
            (
                "entry_intent_writer_lock_wait".to_owned(),
                vec![0.6, 0.7, 0.8, 0.9],
            ),
            ("entry_intent_writer_lock_hold".to_owned(), vec![6.0, 7.0]),
            ("durable_writer_lock_wait".to_owned(), vec![0.2, 0.4, 0.8]),
            ("durable_writer_lock_hold".to_owned(), vec![1.0, 2.0, 3.0]),
            (
                "durable_snapshot_capture_lock_hold".to_owned(),
                vec![0.1, 0.2, 0.3],
            ),
            ("durable_snapshot_prune".to_owned(), vec![0.3, 0.4, 0.5]),
            (
                "durable_snapshot_transaction".to_owned(),
                vec![1.0, 2.0, 4.0],
            ),
            (
                "durable_writer_lock_wait_after_settings_snapshot".to_owned(),
                vec![0.15, 0.25, 0.35],
            ),
            (
                "durable_writer_lock_wait_predecessor_holder_id".to_owned(),
                vec![10.0, 11.0, 12.0],
            ),
        ]);
        *state
            .settings_persist_timings_ms
            .lock()
            .expect("persistence timing samples lock") = persistence_samples.clone();

        let mut measurements = production_path_measurements(
            vec![10.0],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            1,
            0,
            1,
            None,
            None,
            0,
            1,
            0,
            std::time::Duration::from_millis(1),
            None,
            None,
            None,
            None,
        );
        collect_shared_state_timings(&state, &mut measurements);

        assert_eq!(measurements.event_latency.sample_count, 1);
        for (stage, samples) in persistence_samples {
            let distribution = measurements
                .auxiliary_timings
                .get(&format!("settings_persistence.{stage}"))
                .unwrap_or_else(|| panic!("missing persistence timing stage {stage}"));
            let expected = BenchmarkLatencyDistribution::from_samples_ms(samples);
            assert_eq!(distribution.sample_count, expected.sample_count, "{stage}");
            assert_eq!(distribution.p50_ms, expected.p50_ms, "{stage}");
            assert_eq!(distribution.p95_ms, expected.p95_ms, "{stage}");
            assert_eq!(distribution.p99_ms, expected.p99_ms, "{stage}");
            assert_eq!(distribution.p999_ms, expected.p999_ms, "{stage}");
        }
    }

    #[test]
    fn measured_ingress_fixture_preinitializes_intent_schema_before_first_order() {
        let state = benchmark_precomputed_ingress_state("startup-schema-test");
        let connection = rusqlite::Connection::open(&state.settings_path)
            .expect("benchmark settings store must open after production startup persistence");
        let reservation_schema_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='durable_entry_reservations')",
                [],
                |row| row.get(0),
            )
            .expect("durable reservation table lookup must succeed");
        let journal_mode: String = connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("WAL journal mode must be readable");
        assert!(reservation_schema_exists);
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
        drop(connection);
        cleanup_benchmark_fixture_files("startup-schema-test", 1);
    }

    #[test]
    fn percentile_summary_uses_nearest_rank_and_preserves_every_sample() {
        let distribution = BenchmarkLatencyDistribution::from_samples_ms(
            (1..=1000).rev().map(f64::from).collect(),
        );
        assert_eq!(distribution.sample_count, 1000);
        assert_eq!(distribution.p50_ms, 500.0);
        assert_eq!(distribution.p95_ms, 950.0);
        assert_eq!(distribution.p99_ms, 990.0);
        assert_eq!(distribution.p999_ms, 999.0);
    }

    #[cfg(feature = "benchmark-support")]
    #[test]
    fn submission_response_timings_join_exact_decisions_and_reject_duplicate_or_missing_rows() {
        let expected = BTreeSet::from(["decision-a".to_owned(), "decision-b".to_owned()]);
        let timing =
            |decision_id: &str, prepare: f64, response: f64| BenchmarkOrderResponseTiming {
                decision_id: decision_id.to_owned(),
                request_prepare_local_ms: prepare,
                rsocket_request_response_ms: response,
            };
        let joined = exact_submission_response_correlations(
            &expected,
            vec![
                timing("unrelated", 99.0, 99.0),
                timing("decision-b", 2.0, 20.0),
                timing("decision-a", 1.0, 10.0),
            ],
        )
        .expect("all expected production response rows join exactly");
        assert_eq!(
            joined
                .iter()
                .map(|item| item.decision_id.as_str())
                .collect::<Vec<_>>(),
            ["decision-a", "decision-b"]
        );
        assert_eq!(joined[0].request_prepare_local_ms, 1.0);
        assert_eq!(joined[0].rsocket_request_response_ms, 10.0);
        assert_eq!(joined[1].request_prepare_local_ms, 2.0);
        assert_eq!(joined[1].rsocket_request_response_ms, 20.0);

        assert!(
            exact_submission_response_correlations(
                &expected,
                vec![
                    timing("decision-a", 1.0, 10.0),
                    timing("decision-a", 1.5, 15.0)
                ],
            )
            .is_err(),
            "duplicate exact decision timing cannot inflate the population"
        );
        assert!(
            exact_submission_response_correlations(
                &expected,
                vec![timing("decision-a", 1.0, 10.0)],
            )
            .is_err(),
            "missing exact decision timing cannot be silently omitted"
        );
    }

    #[test]
    fn production_benchmark_metadata_keeps_submit_boundaries_and_limits_explicit() {
        assert_eq!(AUTOTRADER_SUBMIT_TIMING_BOUNDARIES.len(), 2);
        assert_ne!(
            AUTOTRADER_SUBMIT_TIMING_BOUNDARIES[0],
            AUTOTRADER_SUBMIT_TIMING_BOUNDARIES[1]
        );
        assert!(AUTOTRADER_BENCHMARK_ACCEPTANCE_STATE.starts_with("unaccepted_"));
        assert!(
            AUTOTRADER_UNSUPPORTED_PERFORMANCE_BOUNDARIES
                .iter()
                .any(|boundary| boundary.contains("raw market event ingress"))
        );
    }

    #[test]
    fn gate_rate_is_eligible_candidates_per_second_and_missing_diagnostics_stay_unavailable() {
        let complete = production_path_measurements(
            vec![1.0; 10],
            vec![2.0; 2],
            vec![3.0; 2],
            Vec::new(),
            Vec::new(),
            10,
            2,
            10,
            Some(6),
            Some(7),
            10,
            0,
            0,
            std::time::Duration::from_secs(1),
            Some(10),
            Some(4),
            Some(4),
            Some(8),
        );
        let complete_evidence = AutoTraderPerformanceEvidence::from_production_measurements(
            "autotrader-precomputed-ingress-multithread-sustained-test",
            &complete,
            "test-hardware".into(),
            "test-head".into(),
            "release".into(),
            "sha256:v1:test".into(),
        );
        assert_eq!(complete_evidence.signals_per_second, Some(7.0));
        assert_eq!(complete_evidence.eligible_signals_per_second, Some(7.0));
        assert_eq!(complete_evidence.submitted_order_rate_per_second, 2.0);
        assert_eq!(complete_evidence.sampling_method, "all_eligible_events");

        let missing = production_path_measurements(
            vec![1.0; 10],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            10,
            0,
            10,
            None,
            None,
            0,
            10,
            0,
            std::time::Duration::from_secs(1),
            Some(10),
            Some(4),
            Some(4),
            Some(8),
        );
        let missing_evidence = AutoTraderPerformanceEvidence::from_production_measurements(
            "autotrader-precomputed-ingress-multithread-sustained-test",
            &missing,
            "test-hardware".into(),
            "test-head".into(),
            "release".into(),
            "sha256:v1:test".into(),
        );
        assert_eq!(missing_evidence.signals_per_second, None);
        assert_eq!(missing_evidence.eligible_signals_per_second, None);
        assert_ne!(missing_evidence.sampling_method, "all_eligible_events");
        let encoded = serde_json::to_value(&missing_evidence).unwrap();
        assert!(encoded.get("signals_per_second").is_none());
    }

    #[test]
    fn response_timing_parser_keeps_local_and_rsocket_samples_at_distinct_boundaries() {
        let response = serde_json::json!({
            "performance_timing_boundaries": {
                "submit_ready_boundary": AUTOTRADER_SUBMIT_TIMING_BOUNDARIES[0],
                "request_prepare_local_ms": 1.25,
                "rsocket_boundary": AUTOTRADER_SUBMIT_TIMING_BOUNDARIES[1],
                "rsocket_request_response_ms": 7.5,
                "acceptance_state": BENCHMARK_ACCEPTANCE_STATE,
            }
        });
        assert_eq!(response_timing_boundaries(&response), Some((1.25, 7.5)));

        let mut mismatched = response;
        mismatched["performance_timing_boundaries"]["rsocket_boundary"] =
            serde_json::json!("exchange_acknowledgement");
        assert_eq!(response_timing_boundaries(&mismatched), None);
    }

    #[tokio::test]
    async fn async_measurement_counts_failed_events_in_the_sample_population() {
        let (distribution, elapsed, successful) =
            measure_async_benchmark_events(4, |index| async move {
                if index == 1 {
                    Err("deterministic rejection")
                } else {
                    Ok(index)
                }
            })
            .await;
        assert_eq!(distribution.sample_count, 4);
        assert_eq!(successful, 3);
        assert!(!elapsed.is_zero());
    }

    #[tokio::test]
    async fn submitted_order_count_does_not_depend_on_optional_timing_metadata() {
        let measurements = measure_production_path_events(
            2,
            |index| async move {
                Ok::<_, ()>(if index == 0 {
                    (true, None)
                } else {
                    (false, Some((1.0, 2.0)))
                })
            },
            |observation| *observation,
        )
        .await;
        assert_eq!(measurements.event_count, 2);
        assert_eq!(measurements.submitted_order_events, 1);
        assert_eq!(measurements.non_submitted_events, 1);
        assert_eq!(measurements.response_timing_sample_count, 0);
        assert!(measurements.submit_ready_local.is_none());
        assert!(measurements.position_management_rsocket.is_none());
    }

    // Exact successful-order request/response joins are captured only in the
    // benchmark-support build. Keep the evidence-emitting integration test
    // scoped to that instrumented configuration; a normal service build must
    // not infer or substitute missing PM timing samples.
    #[cfg(feature = "benchmark-support")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn local_rsocket_double_runs_production_paths_and_emits_unaccepted_evidence() {
        const EVENT_COUNT: usize = 128;
        let git_head_output = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("git rev-parse HEAD must run to produce benchmark evidence metadata");
        assert!(
            git_head_output.status.success(),
            "git rev-parse HEAD failed: {}",
            String::from_utf8_lossy(&git_head_output.stderr)
        );
        let git_head = String::from_utf8_lossy(&git_head_output.stdout)
            .trim()
            .to_owned();
        assert!(
            !git_head.is_empty(),
            "git rev-parse HEAD returned an empty hash"
        );
        let source_status = std::process::Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=normal"])
            .output()
            .expect("git status must run to determine the benchmark source-tree state");
        assert!(
            source_status.status.success(),
            "git status failed: {}",
            String::from_utf8_lossy(&source_status.stderr)
        );
        let source_tree_dirty = !source_status.stdout.is_empty();
        let mut records = run_local_production_path_benchmarks(
            EVENT_COUNT,
            format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
            git_head,
            "release".into(),
        )
        .await
        .expect("deterministic local fixture should run both production paths");
        assert_eq!(records.len(), 7);
        for record in &mut records {
            record.source_tree_dirty = Some(source_tree_dirty);
        }
        println!(
            "AUTOTRADER_PERFORMANCE_EVIDENCE_JSON={}",
            serde_json::to_string(&records).expect("evidence JSON must serialize")
        );
        for record in records {
            let repeatable_ioc = record.workload_id.contains("durable-ioc-no-fill");
            let expected_events = if repeatable_ioc {
                assert!(record.event_count >= 100);
                record.event_count
            } else {
                EVENT_COUNT
            };
            assert_eq!(
                record.acceptance_state,
                AUTOTRADER_BENCHMARK_ACCEPTANCE_STATE
            );
            assert!(record.execution_runtime_flavor.contains("MultiThread"));
            assert!(
                record
                    .measurement_scope
                    .contains("local Position Management RSocket double")
            );
            assert!(
                record
                    .measurement_scope
                    .contains("one shared AutoTraderState")
            );
            assert!(
                record
                    .unsupported_boundaries
                    .iter()
                    .any(|boundary| { boundary.contains("raw market event ingress") })
            );
            assert_eq!(record.event_count, expected_events);
            assert!(record.successful_events <= expected_events);
            assert!(record.submitted_order_events <= expected_events);
            assert!(record.candidate_event_count <= expected_events);
            assert_eq!(
                record.eligibility_diagnostics_observed_events
                    + record.eligibility_diagnostics_missing_events,
                record.event_count
            );
            assert!(
                record
                    .eligible_event_count
                    .is_none_or(|count| count <= record.candidate_event_count)
            );
            assert!(
                record
                    .eligible_candidate_count
                    .is_none_or(|count| count <= record.candidate_event_count)
            );
            if record.workload_id.contains("precomputed-ingress") || repeatable_ioc {
                assert_eq!(record.candidate_event_count, expected_events);
                assert_eq!(record.eligibility_diagnostics_missing_events, 0);
                assert_eq!(
                    record.eligibility_diagnostics_observed_events,
                    expected_events
                );
                assert!(
                    record.submitted_order_events
                        <= record
                            .eligible_candidate_count
                            .expect("measured eligibility count")
                );
            } else {
                assert_eq!(record.candidate_event_count, 0);
                assert_eq!(record.eligible_candidate_count, None);
                assert_eq!(record.eligible_event_count, None);
            }
            assert_eq!(
                record.non_submitted_events,
                expected_events - record.submitted_order_events
            );
            assert!(record.events_per_second.is_finite() && record.events_per_second > 0.0);
            assert!(record.submitted_order_rate_per_second.is_finite());
            assert!(
                (record.submitted_order_rate_per_second
                    - record.events_per_second * record.submitted_order_events as f64
                        / record.event_count as f64)
                    .abs()
                    < 1e-9
            );
            if let Some(rate) = record.eligible_signals_per_second {
                assert!(rate.is_finite());
                assert!(rate <= record.events_per_second + 1e-9);
            }
            assert_eq!(
                record.signals_per_second,
                record.eligible_signals_per_second
            );
            match (
                record.eligible_signals_per_second,
                record.eligible_candidate_count,
            ) {
                (Some(rate), Some(candidates)) => assert!(
                    (rate
                        - record.events_per_second * candidates as f64 / record.event_count as f64)
                        .abs()
                        < 1e-9
                ),
                (None, None) => {
                    assert!(record.signals_per_second.is_none());
                }
                _ => panic!("eligibility rate and candidate count coverage must match"),
            }
            assert_eq!(record.source_tree_dirty, Some(source_tree_dirty));
            if record.eligible_candidate_count.is_some() {
                assert_eq!(record.sampling_method, "all_eligible_events");
            } else {
                assert_ne!(record.sampling_method, "all_eligible_events");
            }
            assert!(record.response_timing_sample_count <= expected_events);
            assert!(record.response_timing_sample_count <= record.submitted_order_events);
            if repeatable_ioc {
                assert_eq!(record.submitted_order_events, expected_events);
                assert_eq!(record.response_timing_sample_count, expected_events);
            }
            let emergency_concurrent = record
                .workload_id
                .contains("emergency-ioc-exit-concurrent-local");
            if emergency_concurrent {
                assert_eq!(record.event_count, EVENT_COUNT);
                assert_eq!(record.concurrent_events, Some(5));
                assert_eq!(record.distinct_symbols, Some(5));
                assert_eq!(record.submitted_order_events, EVENT_COUNT);
                assert_eq!(record.response_timing_sample_count, EVENT_COUNT);
                let event_latency = record
                    .measurements
                    .get(&format!("{}.event_latency", record.workload_id))
                    .expect("concurrent emergency evidence must include event latency");
                assert!(event_latency.p99_ms <= 2.0);
            }
            let burst = record.concurrent_events.is_some() && !emergency_concurrent;
            for (name, distribution) in &record.measurements {
                if name.ends_with(".event_latency") || name.ends_with(".queue_wait") {
                    assert_eq!(distribution.sample_count, expected_events);
                } else if name.ends_with(".cycle_lock_wait")
                    || name.contains(".cycle_lock_hold.")
                    || name.contains(".cycle_lock_scope.")
                    || name.contains(".settings_persistence.")
                {
                    assert!(distribution.sample_count > 0);
                } else {
                    assert_eq!(
                        distribution.sample_count,
                        record.response_timing_sample_count
                    );
                }
            }
            if record.workload_id.contains("multithread-sustained") || repeatable_ioc {
                #[cfg(feature = "benchmark-support")]
                {
                    assert_eq!(
                        record.entry_intent_decision_correlations.len(),
                        record.submitted_order_events,
                        "measured multi-wave ingress must correlate every submitted event with its committed batch"
                    );
                    for correlation in &record.entry_intent_decision_correlations {
                        assert!(
                            correlation
                                .batch_decision_ids
                                .contains(&correlation.decision_id)
                        );
                        assert_eq!(
                            correlation.stage_scope,
                            "shared_group_commit_batch_not_per_decision"
                        );
                        assert!(correlation.event_latency_ms.is_finite());
                        assert!(correlation.decision_capacity_wait_ms.is_finite());
                        assert!(correlation.decision_capacity_wait_ms >= 0.0);
                        assert!(correlation.decision_durable_wait_ms.is_finite());
                        assert!(correlation.decision_durable_wait_ms >= 0.0);
                        assert!(
                            correlation.decision_durable_wait_ms
                                >= correlation.decision_capacity_wait_ms,
                            "total durable wait includes the earlier capacity-backpressure interval"
                        );
                        assert!(correlation.writer_lock_wait_ms.is_finite());
                        assert!(
                            correlation
                                .batch_stage_timings_ms
                                .contains_key("entry_intent_durable_commit")
                        );
                    }
                }
                // Persistence sub-stages must retain their own sample counts;
                // none may be synthesized from the order/event population.
                for stage in [
                    "entry_intent_batch_size",
                    "entry_intent_writer_lock_wait",
                    "entry_intent_serialization",
                    "entry_intent_directory_prepare",
                    "entry_intent_connection_open",
                    "entry_intent_schema_setup",
                    "entry_intent_sqlite_lock_wait",
                    "entry_intent_sql_prepare",
                    "entry_intent_sql_execute",
                    "entry_intent_durable_commit",
                    "entry_intent_sqlite_write_total",
                ] {
                    let distribution = record
                        .measurements
                        .iter()
                        .find(|(name, _)| name.ends_with(&format!(".settings_persistence.{stage}")))
                        .unwrap_or_else(|| panic!("missing persistence timing stage {stage}"));
                    assert!(distribution.1.sample_count > 0, "{stage}");
                }
            }
            if record.workload_id.contains("durable-ioc") {
                for stage in [
                    "snapshot_writer_lock_wait",
                    "snapshot_writer_lock_hold",
                    "snapshot_writer_lock_wait_after_entry_intent_batch",
                    "snapshot_writer_lock_wait_after_settings_snapshot",
                    "snapshot_writer_lock_wait_predecessor_holder_id",
                    "snapshot_write",
                    "snapshot_lock_hold",
                    "durable_snapshot_field_serialization_bytes",
                    "durable_snapshot_normalized_field_write_bytes",
                    "durable_snapshot_pruned_intents",
                    "durable_snapshot_prune",
                    "durable_snapshot_transaction",
                    "entry_intent_writer_lock_wait_after_settings_snapshot_commit",
                    "entry_intent_writer_lock_wait_predecessor_holder_id",
                ] {
                    let distribution = record
                        .measurements
                        .iter()
                        .find(|(name, _)| name.ends_with(&format!(".settings_persistence.{stage}")))
                        .unwrap_or_else(|| {
                            panic!("missing durable IOC persistence timing stage {stage}")
                        });
                    assert!(distribution.1.sample_count > 0, "{stage}");
                }
            }
            if burst {
                if repeatable_ioc {
                    assert_eq!(record.concurrent_events, record.max_in_flight);
                    assert_eq!(
                        record.max_in_flight,
                        Some(
                            strategy::autotrader_allowed_symbols()
                                .len()
                                .min(Settings::default().max_intraday_open_positions)
                        )
                    );
                    assert_eq!(record.distinct_symbols, record.max_in_flight);
                    assert_eq!(record.submitted_order_events, expected_events);
                    for lifecycle_claim in [
                        "exact validated Scout baseline assignments",
                        "canonical decision-market fixtures only in temp benchmark state",
                        "production selected-signal reservation and durable-before-submit path",
                        "successful zero-fill Position Management responses with exact order IDs",
                        "production inactive-order reconciliation terminalizes absent orders",
                        "waits for terminal settings snapshot durability between waves",
                        "terminalization latency excluded from event boundary",
                        "not operational or empirical evidence",
                    ] {
                        assert!(
                            record.measurement_definition.contains(lifecycle_claim),
                            "repeatable IOC evidence must disclose lifecycle claim: {lifecycle_claim}"
                        );
                    }
                } else {
                    assert_eq!(record.concurrent_events, Some(EVENT_COUNT));
                }
                if record.workload_id.contains("ingress-burst")
                    && !record.workload_id.contains("multithread")
                {
                    assert_eq!(record.distinct_symbols, Some(4));
                    assert!(record.submitted_order_events <= 4);
                } else {
                    let expected_distinct_symbols = if repeatable_ioc {
                        record.max_in_flight
                    } else {
                        Some(strategy::autotrader_allowed_symbols().len())
                    };
                    assert_eq!(record.distinct_symbols, expected_distinct_symbols);
                    assert_eq!(record.eligibility_diagnostics_missing_events, 0);
                    assert_eq!(
                        record.eligibility_diagnostics_observed_events,
                        expected_events
                    );
                    let eligible_events = record
                        .eligible_event_count
                        .expect("burst eligibility diagnostics must be complete");
                    let eligible_candidates = record
                        .eligible_candidate_count
                        .expect("burst eligibility diagnostics must be complete");
                    assert!(eligible_events > 0);
                    assert!(eligible_candidates > 0);
                    assert!(record.submitted_order_events > 0);
                    assert!(record.submitted_order_events <= eligible_candidates);
                }
                assert!(record.response_timing_sample_count <= record.submitted_order_events);
                assert!(
                    record
                        .burst_throughput_events_per_second
                        .unwrap_or_default()
                        > 0.0
                );
                let queue = record
                    .measurements
                    .iter()
                    .find(|(name, _)| name.ends_with(".queue_wait"))
                    .expect("burst queue wait distribution is required");
                assert_eq!(queue.1.sample_count, expected_events);
                if record.workload_id.contains("multithread-sustained") {
                    assert!(record.measurement_definition.contains("not duration soaks"));
                    assert_eq!(record.max_in_flight, Some(16));
                    assert_eq!(record.dispatch_interval_ms, Some(8));
                }
            } else if record.workload_id.contains("emergency-ioc-exit") {
                assert_eq!(record.response_timing_sample_count, EVENT_COUNT);
            } else {
                assert!(record.response_timing_sample_count <= EVENT_COUNT);
            }
            assert!(
                record
                    .measurements
                    .contains_key(&format!("{}.event_latency", record.workload_id))
            );
            let encoded = serde_json::to_vec(&record).expect("evidence must be machine-readable");
            let decoded: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
            assert_eq!(
                decoded["acceptance_state"],
                AUTOTRADER_BENCHMARK_ACCEPTANCE_STATE
            );
            assert_eq!(
                decoded["unsupported_boundaries"][0],
                AUTOTRADER_UNSUPPORTED_PERFORMANCE_BOUNDARIES[0]
            );
        }
    }
}

/// Benchmark AutoTrader-only paths that are outside the reusable strategy crate.
pub fn benchmark_autotrader_paths(iterations: usize) -> Vec<(String, f64)> {
    use std::{hint::black_box, time::Instant};
    assert!(iterations > 0, "benchmark iterations must be positive");
    let signal = benchmark_signal("donchian-55-btc200", true);
    let parameters = ExecutionParameters::default();
    let signal_payload = serde_json::json!({ "symbol": signal.symbol, "direction": signal.direction,
        "strength": signal.strength, "timestamp": signal.timestamp, "strategy": signal.strategy,
        "strategy_decision": signal.strategy_decision });
    let market = serde_json::json!({
        "bids": (0..20).map(|i| serde_json::json!({"price": 100.0 - i as f64 * 0.01, "size": 1.0 + i as f64})).collect::<Vec<_>>(),
        "asks": (0..20).map(|i| serde_json::json!({"price": 100.02 + i as f64 * 0.01, "size": 1.5 + i as f64})).collect::<Vec<_>>()
    });
    let mut results = Vec::new();
    let started = Instant::now();
    for _ in 0..iterations {
        black_box(serde_json::to_vec(black_box(&signal_payload)).unwrap());
    }
    results.push((
        "signal serialization".into(),
        started.elapsed().as_nanos() as f64 / iterations as f64,
    ));
    let started = Instant::now();
    for _ in 0..iterations {
        black_box(assess_deep_book(
            black_box(&market),
            "BTC-USDT",
            true,
            2_000.0,
            10.0,
        ));
    }
    results.push((
        "market depth assessment".into(),
        started.elapsed().as_nanos() as f64 / iterations as f64,
    ));
    let started = Instant::now();
    for index in 0..iterations {
        black_box(build_order_request(
            "BTC-USDT",
            "buy",
            0.25,
            100.0,
            100.02,
            AutoOrderType::Limit,
            parameters,
            "bench-order",
            index as u64,
            false,
            None,
        ));
    }
    results.push((
        "limit order request construction".into(),
        started.elapsed().as_nanos() as f64 / iterations as f64,
    ));
    let overrides = BTreeMap::new();
    let started = Instant::now();
    for _ in 0..iterations {
        black_box(validate_strategy_parameter_overrides(black_box(&overrides)).unwrap());
    }
    results.push((
        "strategy parameter validation".into(),
        started.elapsed().as_nanos() as f64 / iterations as f64,
    ));
    results
}

/// Measure the production signal settings lock/gate/profile/snapshot path with
/// deterministic retained-order fixtures, including an empty and full ledger.
pub fn benchmark_signal_settings_snapshot_path(iterations: usize) -> Vec<(String, f64)> {
    use std::{hint::black_box, time::Instant};

    assert!(iterations > 0, "benchmark iterations must be positive");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build benchmark runtime");
    let signal = benchmark_signal("live-momentum", false);
    let mut results = Vec::new();

    for retained_orders in [0, 256, MAX_RETAINED_AUTO_TRADER_ORDERS] {
        let mut settings = Settings::default();
        settings.orders = (0..retained_orders)
            .map(|index| {
                serde_json::from_value(serde_json::json!({
                    "timestamp": index,
                    "symbol": format!("BENCH-{index}-USDT"),
                    "side": "buy",
                    "order_type": "Limit",
                    "purpose": "signal",
                    "strategy": "live-momentum",
                    "quantity": 1.0,
                    "filled_quantity": 1.0,
                    "average_price": 100.0,
                    "status": "filled",
                    "decision_id": format!("benchmark-decision-{index}"),
                    "processed_fill_trade_ids": [format!("benchmark-fill-{index}")],
                    "realized_pnl": 0.0
                }))
                .expect("deserialize benchmark order")
            })
            .collect();
        let state = benchmark_snapshot_state(settings);
        let us_per_operation = runtime.block_on(async {
            snapshot_signal_settings(&state, &signal, u64::MAX - 1, false)
                .await
                .expect("benchmark warmup signal must pass position gates");
            let started = Instant::now();
            for _ in 0..iterations {
                black_box(
                    snapshot_signal_settings(&state, &signal, u64::MAX - 1, false)
                        .await
                        .expect("benchmark signal must pass position gates"),
                );
            }
            started.elapsed().as_secs_f64() * 1_000_000.0 / iterations as f64
        });
        results.push((
            format!("signal settings snapshot ({retained_orders} retained orders)"),
            us_per_operation,
        ));
    }
    results
}

/// Benchmark the decision-parameters route's learning-state snapshot, profile
/// construction, walk-forward evidence lookup, and JSON encoding.
pub fn benchmark_decision_parameters_path(
    iterations: usize,
    retained_variants: usize,
) -> (f64, f64, f64, usize, usize) {
    use std::{hint::black_box, time::Instant};

    assert!(iterations > 0, "benchmark iterations must be positive");
    assert!(
        retained_variants <= 20_000,
        "fixture supports at most 20,000 variants"
    );
    let mut settings = Settings::default();
    // Model a persisted learning state with many historical evidence entries;
    // only a small subset belongs to the profiles returned by this endpoint.
    for index in 0..20_000 {
        let symbol = format!("BENCH-{}-USDT", index % 16);
        settings.learned_walk_forward_evidence.insert(
            format!("historical-{index}|live-momentum"),
            strategy::StrategyWalkForwardEvidence {
                evidence_contract_version: 2,
                estimator: strategy::StrategyWalkForwardEstimator::CompletedOutcomeClusters,
                history_coverage: strategy::StrategyWalkForwardCoverage::Unknown,
                cost_coverage: strategy::StrategyWalkForwardCoverage::Unknown,
                search_family_coverage: strategy::StrategyWalkForwardCoverage::Unknown,
                point_in_time_cutoff_timestamp_ms: None,
                final_holdout_status: strategy::StrategyWalkForwardValidationStatus::NotValidated,
                validation_lineage: None,
                independence_status: strategy::StrategyWalkForwardValidationStatus::NotValidated,
                oos_fold_count: 0,
                spa_p_value: None,
                sample_count: index,
                positive_net_rate: Some(0.51),
                average_net_return_percent: Some(0.12),
                last_sample_timestamp_ms: index as u64,
                expectancy_ci_low_percent: None,
                expectancy_ci_high_percent: None,
                effective_sample_size: Some(index as f64),
                window_count: 0,
                max_drawdown_percent: None,
                downside_loss_percent: None,
                evidence_scope: strategy::StrategyWalkForwardEvidenceScope::Unknown,
            },
        );
        if index < retained_variants {
            settings
                .learned_profiles
                .entry(format!("{symbol}:live-momentum"))
                .or_insert_with(|| strategy::StrategyProfile {
                    profile_id: format!("{symbol}:live-momentum"),
                    version: 1,
                    symbol: symbol.clone(),
                    strategy: "live-momentum".into(),
                    parameters: BTreeMap::new(),
                    learning_samples: 0,
                    positive_samples: 0,
                    realized_pnl: 0.0,
                });
            settings
                .learned_scout_parameter_variants
                .push(strategy::ScoutParameterVariant {
                    symbol,
                    strategy: "live-momentum".into(),
                    market_regime: None,
                    baseline_profile_id: String::new(),
                    parameter: "minimum_momentum".into(),
                    candidate_value: 0.01,
                    sample_count: index,
                    minimum_samples: 10,
                    average_net_improvement_percent: 0.02,
                    lower_90_one_sided_improvement_percent: Some(0.01),
                    upper_90_one_sided_improvement_percent: Some(0.03),
                    paired_baseline_increase_samples: 5,
                    paired_baseline_decrease_samples: 4,
                    paired_baseline_same_samples: 1,
                    paired_baseline_unknown_samples: 0,
                    paired_baseline_delta_mean: Some(0.02),
                    paired_baseline_delta_samples: 10,
                    promoted: false,
                    rejected: false,
                });
        }
    }
    let symbols = strategy_profile_symbols(&settings);
    let strategies = Strategy::all()
        .filter(|strategy| !strategy.is_legacy_composite())
        .collect::<Vec<_>>();
    let mut output_bytes = 0;
    let mut compact_bytes = 0;
    let mut output_variants = 0;
    let snapshot_time = std::time::Duration::ZERO;
    let mut profile_time = std::time::Duration::ZERO;
    let mut json_time = std::time::Duration::ZERO;
    for _ in 0..iterations {
        let started = Instant::now();
        let mut profiles = strategy_parameter_profiles_for(
            black_box(&settings),
            symbols.clone(),
            strategies.clone(),
        );
        for profile in &mut profiles {
            let profile_strategy = Strategy::from_name(&profile.strategy).unwrap_or_default();
            profile.walk_forward_evidence = walk_forward_evidence_for_profile(
                &settings,
                &profile.symbol,
                &profile.symbol,
                profile_strategy,
            );
            profile.walk_forward_evidence_by_regime = walk_forward_evidence_by_regime_for_profile(
                &settings,
                &profile.symbol,
                profile.profile_version.unwrap_or_default(),
            );
        }
        output_variants = profiles
            .iter()
            .flat_map(|profile| &profile.parameters)
            .map(|parameter| parameter.scout_variants.len())
            .sum();
        profile_time += started.elapsed();

        let started = Instant::now();
        let encoded = serde_json::to_vec(black_box(&profiles)).unwrap();
        output_bytes = encoded.len();
        black_box(encoded);
        json_time += started.elapsed();

        let compact_started = Instant::now();
        let catalog = strategies
            .iter()
            .map(|strategy| {
                (
                    strategy.as_str().to_owned(),
                    strategy
                        .parameter_specs()
                        .iter()
                        .map(|spec| {
                            (
                                spec.key.as_str(),
                                spec.label,
                                spec.default,
                                spec.min,
                                spec.max,
                                spec.step,
                                spec.unit,
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let values = profiles
            .iter()
            .map(|profile| {
                (
                    &profile.symbol,
                    &profile.strategy,
                    profile.learning_samples,
                    profile.positive_rate,
                    profile.realized_pnl,
                    profile.walk_forward_evidence.as_ref(),
                    &profile.walk_forward_evidence_by_regime,
                    profile
                        .parameters
                        .iter()
                        .map(|parameter| {
                            (
                                &parameter.key,
                                parameter.value,
                                parameter.learned_value,
                                parameter.configured_value,
                                parameter.overridden,
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();
        let compact = serde_json::to_vec(black_box(&(catalog, values))).unwrap();
        compact_bytes = compact.len();
        black_box(compact);
        black_box(compact_started.elapsed());
    }
    let to_us =
        |elapsed: std::time::Duration| elapsed.as_secs_f64() * 1_000_000.0 / iterations as f64;
    (
        to_us(snapshot_time),
        to_us(profile_time),
        to_us(json_time),
        output_bytes.saturating_sub(compact_bytes),
        output_variants,
    )
}

fn benchmark_snapshot_state(settings: Settings) -> AutoTraderState {
    let (state_updates, _) = tokio::sync::broadcast::channel(1);
    let path = std::env::temp_dir().join(format!(
        "auto-trader-lock-bench-{}.json",
        std::process::id()
    ));
    AutoTraderState {
        #[cfg(any(feature = "benchmark-support", test))]
        benchmark_clock: None,
        #[cfg(test)]
        test_position_management_endpoint: None,
        #[cfg(test)]
        test_paper_exchange_endpoint: None,
        latest_live_strategy_signals: Arc::new(Mutex::new(BTreeMap::new())),
        strategy_diagnostic: Arc::new(std::sync::Mutex::new(Vec::new())),
        latest_strategy_blockers: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        latest_worker_decisions: Arc::new(Mutex::new(BTreeMap::new())),
        latest_worker_diagnostics: Arc::new(Mutex::new(BTreeMap::new())),
        seen_worker_decision_events: Arc::new(Mutex::new(BTreeMap::new())),
        live_worker_attestation_keys: Arc::new(Mutex::new(BTreeMap::new())),
        seen_worker_attestation_nonces: Arc::new(Mutex::new(BTreeMap::new())),
        enabled: Arc::new(AtomicBool::new(true)),
        entries_paused: Arc::new(AtomicBool::new(settings.entries_paused)),
        settings: Arc::new(Mutex::new(settings)),
        activity_snapshot: Arc::new(Mutex::new(None)),
        activity_snapshot_generated_at_ms: Arc::new(AtomicU64::new(0)),
        activity_snapshot_last_attempt_at_ms: Arc::new(AtomicU64::new(0)),
        activity_snapshot_last_failure_at_ms: Arc::new(AtomicU64::new(0)),
        activity_snapshot_failure_count: Arc::new(AtomicU64::new(0)),
        activity_snapshot_last_error: Arc::new(Mutex::new(None)),
        settings_persist_notify: Arc::new(Notify::new()),
        settings_persist_write_lock: Arc::new(Mutex::new(())),
        entry_diagnostic_history_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(
            None,
        )),
        learning_feedback_stats_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(None)),
        settings_persist_revision: Arc::new(AtomicU64::new(0)),
        settings_persist_durable_revision: Arc::new(AtomicU64::new(0)),
        settings_persist_durable_waiters: Arc::new(AtomicU64::new(0)),
        settings_persist_batch_notify: Arc::new(Notify::new()),
        durable_entry_reservation_batch: Arc::new(Mutex::new(Vec::new())),
        durable_entry_reservation_batch_scheduled: Arc::new(AtomicBool::new(false)),
        durable_feedback_event_ids: Arc::new(Mutex::new(BTreeSet::new())),
        running_excursion_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(None)),
        state_updates,
        live_profile_updates: tokio::sync::broadcast::channel(1).0,
        settings_persist_timings_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        latest_execution_parameters: Arc::new(Mutex::new(None)),
        capital_allocation_snapshot: Arc::new(Mutex::new(CapitalAllocationSnapshot::default())),
        cycle_lock: Arc::new(Mutex::new(())),
        pending_daily_signals: Arc::new(Mutex::new(BTreeMap::new())),
        daily_signal_notify: Arc::new(Notify::new()),
        pending_live_signals: Arc::new(Mutex::new(BTreeMap::new())),
        live_signal_notify: Arc::new(Notify::new()),
        audit_tx: AuditQueue::new(1, 1),
        execution_audit_tx: AuditQueue::new(1, 1),
        audit_health: Arc::new(AtomicU64::new(3)),
        audit_failure_latched: Arc::new(AtomicBool::new(false)),
        gap_summary: Arc::new(std::sync::Mutex::new(GapSummary::default())),
        stale_signal_candidates_total: Arc::new(AtomicU64::new(0)),
        stale_signal_cycles_total: Arc::new(AtomicU64::new(0)),
        insight_processing_ms: Arc::new(Mutex::new(Vec::new())),
        cycle_lock_wait_ms: Arc::new(Mutex::new(BTreeMap::new())),
        cycle_lock_hold_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        cycle_lock_scope_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        settings_path: path.clone(),
        dated_carry: Arc::new(Mutex::new(DatedCarryBook::default())),
        dated_carry_work_lock: Arc::new(Mutex::new(())),
        dated_carry_path: path.with_extension("dated_carry.json"),
    }
}

#[cfg(test)]
mod decision_context_capture_benchmark_tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    #[test]
    fn typed_decision_context_reduces_settings_lock_hold_vs_full_clone() {
        const SAMPLES: usize = 80;
        let mut settings = Settings::default();
        settings.orders = (0..MAX_RETAINED_AUTO_TRADER_ORDERS)
            .map(|index| {
                serde_json::from_value(serde_json::json!({
                    "timestamp": index,
                    "symbol": format!("BENCH-{index}-USDT"),
                    "side": "buy",
                    "order_type": "Limit",
                    "purpose": "signal",
                    "strategy": "live-momentum",
                    "quantity": 1.0,
                    "filled_quantity": 1.0,
                    "average_price": 100.0,
                    "status": "filled",
                    "decision_id": format!("benchmark-decision-{index}"),
                    "processed_fill_trade_ids": [format!("benchmark-fill-{index}")],
                    "realized_pnl": 0.0
                }))
                .expect("deserialize completed benchmark order")
            })
            .collect();
        let settings = tokio::sync::Mutex::new(settings);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build focused measurement runtime");
        let (full_clone_hold_ms, decision_context_hold_ms) = runtime.block_on(async {
            let mut full_clone_hold_ms = Vec::with_capacity(SAMPLES);
            let mut decision_context_hold_ms = Vec::with_capacity(SAMPLES);
            for sample in 0..SAMPLES {
                if sample % 2 == 0 {
                    let guard = settings.lock().await;
                    let started = Instant::now();
                    black_box(guard.clone());
                    full_clone_hold_ms.push(started.elapsed().as_secs_f64() * 1_000.0);
                    drop(guard);

                    let guard = settings.lock().await;
                    let started = Instant::now();
                    black_box(EntryDecisionContext::from_settings(&guard, 1));
                    decision_context_hold_ms.push(started.elapsed().as_secs_f64() * 1_000.0);
                } else {
                    let guard = settings.lock().await;
                    let started = Instant::now();
                    black_box(EntryDecisionContext::from_settings(&guard, 1));
                    decision_context_hold_ms.push(started.elapsed().as_secs_f64() * 1_000.0);
                    drop(guard);

                    let guard = settings.lock().await;
                    let started = Instant::now();
                    black_box(guard.clone());
                    full_clone_hold_ms.push(started.elapsed().as_secs_f64() * 1_000.0);
                }
            }
            (full_clone_hold_ms, decision_context_hold_ms)
        });
        let full = BenchmarkLatencyDistribution::from_samples_ms(full_clone_hold_ms);
        let context = BenchmarkLatencyDistribution::from_samples_ms(decision_context_hold_ms);
        eprintln!(
            "SETTINGS_LOCK_HOLD_FOCUSED full_clone_ms={{p50:{:.4},p95:{:.4},p99:{:.4}}} typed_context_ms={{p50:{:.4},p95:{:.4},p99:{:.4}}}",
            full.p50_ms, full.p95_ms, full.p99_ms, context.p50_ms, context.p95_ms, context.p99_ms
        );
        assert!(full.p50_ms > 0.0 && context.p50_ms > 0.0);
        assert!(
            context.p50_ms <= full.p50_ms * 0.75,
            "typed decision context must materially reduce lock-held snapshot work: full p50={}ms, context p50={}ms",
            full.p50_ms,
            context.p50_ms
        );
    }
}
