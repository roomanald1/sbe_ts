use sha2::{Digest, Sha256};
use std::io::Write;

#[derive(Clone, Debug, PartialEq)]
struct PendingStructureCheckpoint {
    request_id: u64,
    identity: StructureIdentityCheckpoint,
    candle: Option<insights::signals::StructureClosedCandleCheckpoint>,
    model: Option<insights::signals::StructureModelCheckpoint>,
}

#[derive(Clone, Debug, PartialEq)]
enum StructureCheckpointGate {
    Pending(PendingStructureCheckpoint),
    InvalidationMarkerPending { head: PendingStructureCheckpoint },
    LostCandle { cursor: Option<u64> },
}

const MAX_PENDING_STRUCTURE_CHECKPOINT_SYMBOLS: usize = 512;

fn structure_checkpoint_gates() -> &'static DashMap<String, StructureCheckpointGate> {
    static GATES: OnceLock<DashMap<String, StructureCheckpointGate>> = OnceLock::new();
    GATES.get_or_init(DashMap::new)
}

fn next_structure_checkpoint_request_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

fn stage_structure_checkpoint(
    symbol: &str,
    identity: StructureIdentityCheckpoint,
    candle: Option<insights::signals::StructureClosedCandleCheckpoint>,
    model: Option<insights::signals::StructureModelCheckpoint>,
) -> PendingStructureCheckpoint {
    let pending = PendingStructureCheckpoint {
        request_id: next_structure_checkpoint_request_id(),
        identity,
        candle,
        model,
    };
    structure_checkpoint_gates().insert(
        symbol.to_owned(),
        StructureCheckpointGate::Pending(pending.clone()),
    );
    pending
}

fn finish_structure_checkpoint_attempt(
    runtime: &SignalRuntime,
    symbol: &str,
    pending: &PendingStructureCheckpoint,
    result: std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    result?;
    runtime
        .structure_identity_checkpoint_acks
        .insert(symbol.to_owned(), Some(pending.identity.clone()));
    structure_checkpoint_gates().remove_if(symbol, |_, gate| {
        matches!(gate, StructureCheckpointGate::Pending(current) if current.request_id == pending.request_id)
    });
    Ok(())
}

async fn retry_pending_structure_checkpoint(
    runtime: &SignalRuntime,
    symbol: &str,
    engine: &mut SignalEngine,
) -> std::result::Result<(), String> {
    let Some(gate) = structure_checkpoint_gates()
        .get(symbol)
        .map(|entry| entry.value().clone())
    else {
        return Ok(());
    };
    let (pending, marker_pending) = match gate {
        StructureCheckpointGate::Pending(pending) => (pending, false),
        StructureCheckpointGate::InvalidationMarkerPending { head } => (head, true),
        StructureCheckpointGate::LostCandle { cursor } => {
            return Err(format!(
                "checkpoint cursor {cursor:?} advanced without a retained candle; symbol remains fail-closed"
            ));
        }
    };
    let Some(store) = runtime.signal_store.as_ref() else {
        return Err("signal store unavailable for pending structure checkpoint".to_owned());
    };
    if marker_pending {
        return persist_invalidation_marker_and_reseed(runtime, store, symbol, engine, pending)
            .await;
    }
    if pending_structure_checkpoint_is_durable(store, &pending).await? {
        return finish_structure_checkpoint_attempt(runtime, symbol, &pending, Ok(()));
    }
    let result = store
        .persist_structure_checkpoint(
            &pending.identity,
            pending.candle.as_ref(),
            pending.model.as_ref(),
        )
        .await
        .map_err(|error| format!("{error:#}"));
    match finish_structure_checkpoint_attempt(runtime, symbol, &pending, result.clone()) {
        Ok(()) => Ok(()),
        Err(error)
            if is_recoverable_structure_checkpoint_error(&error)
                && pending.candle.is_some() =>
        {
            structure_checkpoint_gates().insert(
                symbol.to_owned(),
                StructureCheckpointGate::InvalidationMarkerPending { head: pending },
            );
            let Some(StructureCheckpointGate::InvalidationMarkerPending { head }) =
                structure_checkpoint_gates()
                    .get(symbol)
                    .map(|entry| entry.value().clone())
            else {
                return Err(error);
            };
            persist_invalidation_marker_and_reseed(runtime, store, symbol, engine, head).await
        }
        Err(error) => Err(error),
    }
}

fn is_structure_tail_contiguity_error(error: &str) -> bool {
    error.contains("structure candle tail is not contiguous with its checkpoint")
}

fn is_recoverable_structure_checkpoint_error(error: &str) -> bool {
    is_structure_tail_contiguity_error(error)
        || error.contains("reason=missing_required_periodic_model")
}

fn structure_checkpoint_invalidation_sentinel(
    identity: &StructureIdentityCheckpoint,
) -> StructureIdentityCheckpoint {
    StructureIdentityCheckpoint {
        version: 1,
        symbol: identity.symbol.clone(),
        watermark: identity.watermark,
        closed_bar_epoch: Some(0),
        closed_bar_cursor: Some(0),
        occurrences: Vec::new(),
    }
}

async fn pending_structure_checkpoint_is_durable(
    store: &SignalStore,
    pending: &PendingStructureCheckpoint,
) -> std::result::Result<bool, String> {
    let restored = store
        .load_structure_checkpoint(&pending.identity.symbol)
        .await
        .map_err(|error| format!("could not verify pending checkpoint ACK: {error:#}"))?;
    if restored.identity.as_ref() != Some(&pending.identity) {
        return Ok(false);
    }
    let mut validator = SignalEngine::default();
    if !validator.restore_structure_checkpoint(&pending.identity.symbol, restored.clone()) {
        return Ok(false);
    }
    match (&pending.candle, &pending.model) {
        (None, None) => Ok(true),
        (Some(_), Some(model)) => Ok(restored.model.as_ref() == Some(model)),
        (Some(candle), None) => Ok(restored.candles.iter().any(|saved| saved == candle)),
        (None, Some(_)) => Ok(false),
    }
}

async fn persist_invalidation_marker_and_reseed(
    runtime: &SignalRuntime,
    store: &SignalStore,
    symbol: &str,
    engine: &mut SignalEngine,
    head: PendingStructureCheckpoint,
) -> std::result::Result<(), String> {
    let Some(candle) = head.candle.as_ref() else {
        return Err(
            "cannot reset structure continuity without the retained candle head".to_owned(),
        );
    };
    let marker = structure_checkpoint_invalidation_sentinel(&head.identity);
    store
        .persist_structure_checkpoint(&marker, None, None)
        .await
        .map_err(|error| {
            format!("could not ACK derived checkpoint invalidation marker: {error:#}")
        })?;
    runtime
        .structure_identity_checkpoint_acks
        .insert(symbol.to_owned(), Some(marker));

    if !engine.reseed_structure_checkpoint_from_candle(candle) {
        return Err("could not reseed structure model from retained candle head".to_owned());
    }
    let identity = engine.structure_identity_checkpoint(symbol);
    let candle = engine
        .take_structure_closed_candle_checkpoint(symbol)
        .ok_or_else(|| "reseeded structure candle checkpoint missing".to_owned())?;
    let model = engine.structure_model_checkpoint(symbol);
    let pending = stage_structure_checkpoint(symbol, identity, Some(candle), model);
    let result = store
        .persist_structure_checkpoint(
            &pending.identity,
            pending.candle.as_ref(),
            pending.model.as_ref(),
        )
        .await
        .map_err(|error| format!("{error:#}"));
    finish_structure_checkpoint_attempt(runtime, symbol, &pending, result)
}

fn restore_structure_checkpoint_and_ack(
    engine: &mut SignalEngine,
    symbol: &str,
    restored: RestorableStructureCheckpoint,
) -> Option<StructureIdentityCheckpoint> {
    let identity = restored.identity.clone();
    engine
        .restore_structure_checkpoint(symbol, restored)
        .then_some(identity)
        .flatten()
}

fn stable_signal_source_event_id(symbol: &str, event: &SignalFeedEvent) -> String {
    let timestamp = match event {
        SignalFeedEvent::Price { timestamp, .. }
        | SignalFeedEvent::Trade { timestamp, .. }
        | SignalFeedEvent::Book { timestamp, .. } => *timestamp,
    };
    let mut hasher = Sha256::new();
    hasher.update(b"insights-signal-event:v1\0");
    hasher.update((symbol.len() as u64).to_be_bytes());
    hasher.update(symbol.as_bytes());
    hasher.update(timestamp.to_be_bytes());
    match event {
        SignalFeedEvent::Price { price, .. } => {
            hasher.update(b"price");
            hasher.update(price.to_bits().to_be_bytes());
        }
        SignalFeedEvent::Trade {
            price,
            size,
            is_buy,
            ..
        } => {
            hasher.update(b"trade");
            hasher.update(price.to_bits().to_be_bytes());
            hasher.update(size.to_bits().to_be_bytes());
            hasher.update([u8::from(*is_buy)]);
        }
        SignalFeedEvent::Book {
            best_bid,
            best_ask,
            bid_sizes,
            ask_sizes,
            bid_levels,
            ask_levels,
            ..
        } => {
            hasher.update(b"book");
            hasher.update(best_bid.to_bits().to_be_bytes());
            hasher.update(best_ask.to_bits().to_be_bytes());
            for value in bid_sizes.iter().chain(ask_sizes.iter()) {
                hasher.update(value.to_bits().to_be_bytes());
            }
            for (price, size) in bid_levels.iter().chain(ask_levels.iter()) {
                hasher.update(price.to_bits().to_be_bytes());
                hasher.update(size.to_bits().to_be_bytes());
            }
        }
    }
    format!("insights-event:v1:sha256:{:x}", hasher.finalize())
}

/// Deterministic test evidence for one exact raw feed event. The eligibility
/// field means the production live-snapshot cadence admitted this event to
/// snapshot computation; it does not claim downstream AutoTrader eligibility.
#[cfg(test)]
#[derive(Clone, Debug, serde::Serialize)]
struct RawMarketIngressObservation {
    source_event_id: String,
    symbol: String,
    event_kind: &'static str,
    event_timestamp_ms: u64,
    raw_ingress_ms: Option<f64>,
    raw_market_to_signal_ms: Option<f64>,
    queue_wait_ms: Option<f64>,
    handler_processing_ms: f64,
    engine_lock_wait_ms: f64,
    engine_work_ms: f64,
    snapshot_compute_ms: f64,
    live_snapshot_eligible: bool,
    snapshot_generated: bool,
    strategy_update_encoding_ms: Option<f64>,
    strategy_update_published: bool,
    ingest_succeeded: bool,
}

#[cfg(test)]
fn raw_market_ingress_observers() -> &'static std::sync::Mutex<
    std::collections::HashMap<String, tokio::sync::oneshot::Sender<RawMarketIngressObservation>>,
> {
    static OBSERVERS: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<
                String,
                tokio::sync::oneshot::Sender<RawMarketIngressObservation>,
            >,
        >,
    > = std::sync::OnceLock::new();
    OBSERVERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(test)]
fn observe_raw_market_ingress_once(
    source_event_id: String,
) -> tokio::sync::oneshot::Receiver<RawMarketIngressObservation> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let previous = raw_market_ingress_observers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(source_event_id, sender);
    assert!(previous.is_none(), "duplicate raw-ingress observation key");
    receiver
}

#[cfg(test)]
fn publish_raw_market_ingress_observation(observation: RawMarketIngressObservation) {
    if let Some(sender) = raw_market_ingress_observers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&observation.source_event_id)
    {
        let _ = sender.send(observation);
    }
}

#[cfg(test)]
struct RawMarketIngressCapture {
    source_event_id: String,
    symbol: String,
    event_kind: &'static str,
    event_timestamp_ms: u64,
    raw_ingress_started_at: Instant,
    queued_at: Option<Instant>,
    engine_lock_wait_ms: f64,
    engine_work_ms: f64,
    snapshot_compute_ms: f64,
    live_snapshot_eligible: bool,
    strategy_update_encoding_ms: Option<f64>,
    strategy_update_published: bool,
}

#[cfg(not(test))]
struct RawMarketIngressCapture;

#[cfg(test)]
impl RawMarketIngressCapture {
    fn new(request: &SignalEventRequest) -> Self {
        let event_timestamp_ms = match &request.event {
            SignalFeedEvent::Price { timestamp, .. }
            | SignalFeedEvent::Trade { timestamp, .. }
            | SignalFeedEvent::Book { timestamp, .. } => *timestamp,
        };
        let event_kind = match &request.event {
            SignalFeedEvent::Price { .. } => "price",
            SignalFeedEvent::Trade { .. } => "trade",
            SignalFeedEvent::Book { .. } => "book",
        };
        Self {
            source_event_id: stable_signal_source_event_id(&request.symbol, &request.event),
            symbol: request.symbol.clone(),
            event_kind,
            event_timestamp_ms,
            raw_ingress_started_at: Instant::now(),
            queued_at: request.queued_at,
            engine_lock_wait_ms: 0.0,
            engine_work_ms: 0.0,
            snapshot_compute_ms: 0.0,
            live_snapshot_eligible: false,
            strategy_update_encoding_ms: None,
            strategy_update_published: false,
        }
    }

    fn engine_work_started(&self) -> Option<Instant> {
        Some(Instant::now())
    }

    fn record_engine_lock_wait(&mut self, elapsed: Duration) {
        self.engine_lock_wait_ms = elapsed.as_secs_f64() * 1_000.0;
    }

    fn record_engine_work(&mut self, started_at: Option<Instant>) {
        self.engine_work_ms = started_at
            .map(|started_at| started_at.elapsed().as_secs_f64() * 1_000.0)
            .unwrap_or_default();
    }

    fn record_snapshot_eligibility(&mut self, eligible: bool) {
        self.live_snapshot_eligible = eligible;
    }

    fn record_snapshot_compute(&mut self, elapsed: Duration) {
        self.snapshot_compute_ms = elapsed.as_secs_f64() * 1_000.0;
    }

    fn record_strategy_update_encoding(&mut self, elapsed: Duration) {
        self.strategy_update_encoding_ms = Some(elapsed.as_secs_f64() * 1_000.0);
    }

    fn record_strategy_update_published(&mut self) {
        self.strategy_update_published = true;
    }

    fn finish_rejected(self) {
        let queue_wait_ms = self.queued_at.map(|queued_at| {
            self.raw_ingress_started_at
                .saturating_duration_since(queued_at)
                .as_secs_f64()
                * 1_000.0
        });
        publish_raw_market_ingress_observation(RawMarketIngressObservation {
            source_event_id: self.source_event_id,
            symbol: self.symbol,
            event_kind: self.event_kind,
            event_timestamp_ms: self.event_timestamp_ms,
            raw_ingress_ms: self
                .queued_at
                .map(|queued_at| queued_at.elapsed().as_secs_f64() * 1_000.0),
            raw_market_to_signal_ms: None,
            queue_wait_ms,
            handler_processing_ms: self.raw_ingress_started_at.elapsed().as_secs_f64() * 1_000.0,
            engine_lock_wait_ms: 0.0,
            engine_work_ms: 0.0,
            snapshot_compute_ms: 0.0,
            live_snapshot_eligible: false,
            snapshot_generated: false,
            strategy_update_encoding_ms: None,
            strategy_update_published: false,
            ingest_succeeded: false,
        });
    }

    fn finish_success(self, handler_processing: Duration, snapshot_generated: bool) {
        let queue_wait_ms = self.queued_at.map(|queued_at| {
            self.raw_ingress_started_at
                .saturating_duration_since(queued_at)
                .as_secs_f64()
                * 1_000.0
        });
        publish_raw_market_ingress_observation(RawMarketIngressObservation {
            source_event_id: self.source_event_id,
            symbol: self.symbol,
            event_kind: self.event_kind,
            event_timestamp_ms: self.event_timestamp_ms,
            raw_ingress_ms: self
                .queued_at
                .map(|queued_at| queued_at.elapsed().as_secs_f64() * 1_000.0),
            raw_market_to_signal_ms: None,
            queue_wait_ms,
            handler_processing_ms: handler_processing.as_secs_f64() * 1_000.0,
            engine_lock_wait_ms: self.engine_lock_wait_ms,
            engine_work_ms: self.engine_work_ms,
            snapshot_compute_ms: self.snapshot_compute_ms,
            live_snapshot_eligible: self.live_snapshot_eligible,
            snapshot_generated,
            strategy_update_encoding_ms: self.strategy_update_encoding_ms,
            strategy_update_published: self.strategy_update_published,
            ingest_succeeded: true,
        });
    }
}

#[cfg(not(test))]
impl RawMarketIngressCapture {
    #[inline]
    fn new(_: &SignalEventRequest) -> Self {
        Self
    }

    #[inline]
    fn engine_work_started(&self) -> Option<Instant> {
        None
    }

    #[inline]
    fn record_engine_lock_wait(&mut self, _: Duration) {}

    #[inline]
    fn record_engine_work(&mut self, _: Option<Instant>) {}

    #[inline]
    fn record_snapshot_eligibility(&mut self, _: bool) {}

    #[inline]
    fn record_snapshot_compute(&mut self, _: Duration) {}

    #[inline]
    fn record_strategy_update_encoding(&mut self, _: Duration) {}

    #[inline]
    fn record_strategy_update_published(&mut self) {}

    #[inline]
    fn finish_rejected(self) {}

    #[inline]
    fn finish_success(self, _: Duration, _: bool) {}
}

fn compress_live_strategy_update(bytes: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(bytes)?;
    encoder.finish()
}

fn encode_market_levels(levels: &[(f64, f64)]) -> Vec<serde_json::Value> {
    levels
        .iter()
        .filter(|(price, size)| {
            price.is_finite() && *price > 0.0 && size.is_finite() && *size > 0.0
        })
        .map(|(price, size)| serde_json::json!({"price": price, "size": size}))
        .collect()
}

fn market_value(
    timestamp: u64,
    best_bid: f64,
    best_ask: f64,
    bids: &[(f64, f64)],
    asks: &[(f64, f64)],
) -> Option<serde_json::Value> {
    (best_bid.is_finite() && best_ask.is_finite() && best_bid > 0.0 && best_ask >= best_bid).then(
        || {
            serde_json::json!({
                "bids": encode_market_levels(bids),
                "asks": encode_market_levels(asks),
                "updated_at_ms": timestamp,
            })
        },
    )
}

fn valid_scout_sample(sample: &ScoutScoutRegistration, now: u64) -> bool {
    let has_single_comparison = sample.scout_comparison_id.is_some();
    let has_comparison_list = !sample.scout_comparison_ids.is_empty();
    let valid_comparison_shape = match sample.scout_comparison_role.as_deref() {
        None => !has_single_comparison && !has_comparison_list,
        Some("baseline") => has_single_comparison ^ has_comparison_list,
        Some("variant") => has_single_comparison && !has_comparison_list,
        Some(_) => false,
    };
    !(sample.decision_id.is_empty()
        || sample.decision_id.len() > 240
        || sample.symbol.is_empty()
        || sample.symbol.len() > 32
        || sample.timestamp > now.saturating_add(5_000)
        || now.saturating_sub(sample.timestamp) > 7 * 86_400_000
        || !sample.entry_price.is_finite()
        || sample.entry_price <= 0.0
        || !sample.stop_loss_percent.is_finite()
        || sample.stop_loss_percent <= 0.0
        || !sample.take_profit_percent.is_finite()
        || sample.take_profit_percent <= 0.0
        || !sample.profit_protection_activation_percent.is_finite()
        || sample.profit_protection_activation_percent < 0.0
        || !sample.profit_protection_giveback_percent.is_finite()
        || sample.profit_protection_giveback_percent < 0.0
        || !sample.profit_protection_minimum_lock_percent.is_finite()
        || sample.profit_protection_minimum_lock_percent < 0.0
        || sample.strategy.is_empty()
        || !matches!(sample.exit_scenario.as_str(), "strategy" | "tight" | "wide")
        || sample
            .scout_minimum_hold_days
            .is_some_and(|days| !days.is_finite() || !(1.0..=365.0).contains(&days))
        || sample
            .scout_maximum_hold_days
            .is_some_and(|days| !days.is_finite() || !(1.0..=365.0).contains(&days))
        || sample
            .scout_maximum_duration_ms
            .is_some_and(|duration| duration == 0 || duration > 7 * 86_400_000)
        || sample
            .trailing_activation_percent
            .is_some_and(|value| !value.is_finite() || value <= 0.0)
        || sample
            .trailing_distance_percent
            .is_some_and(|value| !value.is_finite() || value <= 0.0)
        || sample.trailing_activation_percent.is_some()
            != sample.trailing_distance_percent.is_some()
        || sample
            .breakeven_activation_percent
            .is_some_and(|value| !value.is_finite() || value <= 0.0)
        || !matches!(sample.direction.as_str(), "bullish" | "bearish")
        || sample
            .scout_comparison_id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 240)
        || sample.scout_comparison_ids.len() > 128
        || sample
            .scout_comparison_ids
            .iter()
            .any(|id| id.is_empty() || id.len() > 240)
        || sample
            .scout_comparison_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != sample.scout_comparison_ids.len()
        || !valid_comparison_shape)
}

#[derive(serde::Deserialize)]
struct ScoutScoutRegistration {
    decision_id: String,
    symbol: String,
    timestamp: u64,
    direction: String,
    entry_price: f64,
    strategy: String,
    exit_scenario: String,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    profit_protection_activation_percent: f64,
    profit_protection_giveback_percent: f64,
    profit_protection_minimum_lock_percent: f64,
    #[serde(default)]
    scout_parameter_key: Option<String>,
    #[serde(default)]
    scout_parameter_value: Option<f64>,
    #[serde(default)]
    scout_minimum_hold_days: Option<f64>,
    #[serde(default)]
    scout_maximum_hold_days: Option<f64>,
    #[serde(default)]
    scout_maximum_duration_ms: Option<u64>,
    #[serde(default)]
    trailing_activation_percent: Option<f64>,
    #[serde(default)]
    trailing_distance_percent: Option<f64>,
    #[serde(default)]
    breakeven_activation_percent: Option<f64>,
    #[serde(default)]
    scout_comparison_id: Option<String>,
    #[serde(default)]
    scout_comparison_ids: Vec<String>,
    #[serde(default)]
    scout_comparison_role: Option<String>,
}

async fn register_scout(
    axum::extract::State(runtime): axum::extract::State<Arc<SignalRuntime>>,
    Json(sample): Json<ScoutScoutRegistration>,
) -> Result<StatusCode, (StatusCode, String)> {
    // Scouts owns the durable instance and outcome state. Insights keeps only
    // this transient price-path tracker so market exits stay beside feed data.
    let now = now_ms();
    if !valid_scout_sample(&sample, now) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid scout scout sample".to_owned(),
        ));
    }
    admit_runtime_symbol(&runtime, &sample.symbol)
        .await
        .map_err(|()| {
            (
                StatusCode::TOO_MANY_REQUESTS,
                "Insights active-symbol capacity reached".to_owned(),
            )
        })?;
    let engine = runtime
        .engines
        .entry(sample.symbol.clone())
        .or_insert_with(|| Arc::new(Mutex::new(SignalEngine::default())))
        .clone();
    let decision_id = sample.decision_id.clone();
    let symbol = sample.symbol.clone();
    let strategy = sample.strategy.clone();
    let exit_scenario = sample.exit_scenario.clone();
    let timestamp = sample.timestamp;
    let entry_quote = engine
        .lock()
        .await
        .scout_entry_quote(timestamp, sample.entry_price);
    let restored_path = if let Some(store) = runtime.signal_store.as_ref() {
        Some(
            store
                .register_scout_path(
                    decision_id.clone(),
                    symbol.clone(),
                    timestamp,
                    sample.direction.clone(),
                    sample.entry_price,
                    entry_quote,
                )
                .await
                .map_err(|error| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Could not persist Scout path registration: {error}"),
                    )
                })?,
        )
    } else {
        None
    };
    let mut engine = engine.lock().await;
    if !engine.track_scout_with_maximum_duration(
        sample.decision_id,
        sample.symbol,
        sample.strategy,
        sample.timestamp,
        sample.direction,
        sample.entry_price,
        sample.stop_loss_percent,
        sample.take_profit_percent,
        sample.profit_protection_activation_percent,
        sample.profit_protection_giveback_percent,
        sample.profit_protection_minimum_lock_percent,
        sample.scout_parameter_key,
        sample.scout_parameter_value,
        sample.scout_minimum_hold_days,
        sample.scout_maximum_hold_days,
        sample.scout_maximum_duration_ms,
        sample.trailing_activation_percent,
        sample.trailing_distance_percent,
        sample.breakeven_activation_percent,
    ) {
        return Ok(StatusCode::NO_CONTENT);
    }
    let mut restored_truncated = false;
    let mut restored_capture_complete = true;
    let mut restored_freshness = None;
    let mut restored_sample_count = 0;
    let mut restored_entry_quote = None;
    let mut restored_samples = Vec::new();
    if let Some((
        samples,
        truncated,
        capture_complete,
        freshness,
        sample_count,
        stored_entry_quote,
    )) = restored_path
    {
        restored_samples = samples;
        restored_truncated = truncated;
        restored_capture_complete = capture_complete;
        restored_freshness = freshness;
        restored_sample_count = sample_count;
        restored_entry_quote = stored_entry_quote;
    }
    if restored_capture_complete
        && (!restored_samples.is_empty() || timestamp < runtime.signal_process_started_at_ms)
    {
        engine.restore_scout_path_samples(
            &decision_id,
            &restored_samples,
            restored_truncated,
            restored_freshness,
            restored_sample_count,
            restored_entry_quote,
        );
    }
    if let Some(store) = runtime.signal_store.as_ref() {
        match store.load_scout_checkpoint(&decision_id).await {
            Ok(Some(payload)) => {
                if !engine.restore_scout_checkpoint(&decision_id, &payload) {
                    engine.mark_scout_path_capture_failed(&decision_id);
                }
            }
            Ok(None) => {},
            Err(_) => {
                engine.mark_scout_path_capture_failed(&decision_id);
            },
        }
    }
    let path_epoch = restored_samples
        .last()
        .map(|sample| sample.path_epoch.saturating_add(1))
        .unwrap_or(runtime.signal_process_started_at_ms)
        .max(runtime.signal_process_started_at_ms);
    engine.set_scout_path_epoch(&decision_id, path_epoch);
    // Replayed registrations and any restored samples cross a process gap;
    // preserve their covered excursions but never claim continuous coverage.
    if timestamp < runtime.signal_process_started_at_ms || !restored_samples.is_empty() {
        engine.mark_scout_path_interrupted(&decision_id);
    }
    if !restored_capture_complete {
        engine.mark_scout_path_capture_failed(&decision_id);
    }
    crate::service_log!(
        "INFO",
        "Scout scout registered: sample_id={} symbol={} strategy={} exit_scenario={} age_ms={}",
        decision_id,
        symbol,
        strategy,
        exit_scenario,
        now.saturating_sub(timestamp)
    );
    Ok(StatusCode::ACCEPTED)
}

#[derive(serde::Deserialize)]
struct CounterfactualRegistration {
    symbol: String,
    timestamp: u64,
    direction: String,
    entry_price: f64,
}

async fn register_counterfactual(
    axum::extract::State(runtime): axum::extract::State<Arc<SignalRuntime>>,
    Json(sample): Json<CounterfactualRegistration>,
) -> Result<StatusCode, (StatusCode, String)> {
    let now = now_ms();
    if sample.symbol.is_empty()
        || sample.symbol.len() > 32
        || sample.timestamp > now.saturating_add(5_000)
        || now.saturating_sub(sample.timestamp) > 7 * 86_400_000
        || !matches!(sample.direction.as_str(), "bullish" | "bearish")
        || !sample.entry_price.is_finite()
        || sample.entry_price <= 0.0
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid counterfactual sample".to_owned(),
        ));
    }
    let engine = runtime
        .engines
        .entry(sample.symbol.clone())
        .or_insert_with(|| Arc::new(Mutex::new(SignalEngine::default())))
        .clone();
    let accepted = engine.lock().await.track_counterfactual(
        sample.symbol,
        sample.timestamp,
        sample.direction,
        sample.entry_price,
    );
    Ok(if accepted {
        StatusCode::ACCEPTED
    } else {
        StatusCode::NO_CONTENT
    })
}

#[derive(serde::Deserialize)]
struct ScoutStrategyStatusUpdate {
    active_strategy_symbols: Vec<(String, String)>,
    #[serde(default)]
    active_parameter_profiles: Vec<(String, String, String, String)>,
    enabled_strategies: Vec<String>,
}

async fn update_scout_strategy_status(
    axum::extract::State(runtime): axum::extract::State<Arc<SignalRuntime>>,
    Json(update): Json<ScoutStrategyStatusUpdate>,
) -> StatusCode {
    let active = update
        .active_strategy_symbols
        .into_iter()
        .collect::<BTreeSet<_>>();
    let active_parameter_profiles = update
        .active_parameter_profiles
        .into_iter()
        .collect::<BTreeSet<_>>();
    let enabled = update
        .enabled_strategies
        .into_iter()
        .collect::<BTreeSet<_>>();
    let engines = runtime
        .engines
        .iter()
        .map(|entry| Arc::clone(entry.value()))
        .collect::<Vec<_>>();
    for engine in engines {
        engine.lock().await.update_scout_strategy_state(
            &active,
            &active_parameter_profiles,
            &enabled,
        );
    }
    StatusCode::NO_CONTENT
}

// Keep this conversion structural instead of serializing SignalSnapshot into a
// generic JSON value and deserializing it again for every live feed update.
fn strategy_signal_from_snapshot(
    snapshot: &SignalSnapshot,
    event_identity: &strategy::LiveStrategyEventIdentity,
) -> strategy::StrategyMarketSignal {
    let components = &snapshot.components;
    strategy::StrategyMarketSignal {
        symbol: snapshot.symbol.clone(),
        direction: snapshot.direction.clone(),
        strength: snapshot.strength,
        timestamp: snapshot.timestamp,
        stale: snapshot.stale,
        score: snapshot.score,
        ranging_probability: snapshot.ranging_probability,
        range_location: snapshot.range_location,
        components: strategy::SignalComponents {
            momentum_10s_percent: components.momentum_10s_percent,
            trend_5m_volatility_units: components.trend_5m_volatility_units,
            trade_flow_imbalance: components.trade_flow_imbalance,
            book_imbalance: components.book_imbalance,
            volatility_1m_percent: components.volatility_1m_percent,
            mispricing_vs_vwap_bps: components.mispricing_vs_vwap_bps,
            pressure_without_price_move: components.pressure_without_price_move,
            aggressor_cost_bps: components.aggressor_cost_bps,
            momentum_by_window: components
                .momentum_by_window
                .iter()
                .map(|value| strategy::WindowedSignalValue {
                    window_seconds: value.window_seconds,
                    value: value.value,
                    sample_count: value.sample_count,
                    span_ms: value.span_ms,
                })
                .collect(),
            trend_volatility_units_by_window: components
                .trend_volatility_units_by_window
                .iter()
                .map(|value| strategy::WindowedSignalValue {
                    window_seconds: value.window_seconds,
                    value: value.value,
                    sample_count: value.sample_count,
                    span_ms: value.span_ms,
                })
                .collect(),
            trade_flow_by_window: components
                .trade_flow_by_window
                .iter()
                .map(|value| strategy::WindowedSignalValue {
                    window_seconds: value.window_seconds,
                    value: value.value,
                    sample_count: value.sample_count,
                    span_ms: value.span_ms,
                })
                .collect(),
            book_imbalance_by_depth: components
                .book_imbalance_by_depth
                .iter()
                .map(|value| strategy::DepthSignalValue {
                    depth_levels: value.depth_levels,
                    value: value.value,
                })
                .collect(),
            vwap_dislocation_by_window: components
                .vwap_dislocation_by_window
                .iter()
                .map(|value| strategy::WindowedSignalValue {
                    window_seconds: value.window_seconds,
                    value: value.value,
                    sample_count: value.sample_count,
                    span_ms: value.span_ms,
                })
                .collect(),
            absorption_pressure_by_window: components
                .absorption_pressure_by_window
                .iter()
                .map(|value| strategy::AbsorptionPressureValue {
                    window_seconds: value.window_seconds,
                    replenishment_window_ms: value.replenishment_window_ms,
                    touch_tolerance_bps: value.touch_tolerance_bps,
                    value: value.value,
                })
                .collect(),
        },
        strategy_candidate: false,
        strategy: None,
        strategy_decision: Some(serde_json::json!({
            "live_worker_event_id": event_identity.event_id,
            "live_worker_event_identity_version": event_identity.schema_version,
        })),
        market_regime: None,
        market_state: None,
        news_attribution: snapshot
            .news_attribution
            .as_ref()
            .and_then(|value| serde_json::to_value(value).ok()),
        entry_gate: None,
        candle_reversals: snapshot
            .candle_reversals
            .iter()
            .map(|value| strategy::StructureReversalProjection {
                detector_id: value.detector_id.clone(),
                result: value.result.clone(),
                direction: value.direction.clone(),
                timeframe_ms: value.timeframe_ms,
                availability: value.availability.clone(),
                market_stream_status: value.market_stream_status.clone(),
                volume_status: value.volume_status.clone(),
                gap_count: value.gap_count,
                rejected_out_of_order: value.rejected_out_of_order,
                restart_generation: value.restart_generation,
                observed_at_ms: value.observed_at_ms,
                level: value.level,
                sweep_extreme: value.sweep_extreme,
                target_level: value.target_level,
                atr_at_sweep: value.atr_at_sweep,
                penetration_atr: value.penetration_atr,
                occurred_at_ms: value.occurred_at_ms,
                detected_at_ms: value.detected_at_ms,
                confirmed_at_ms: value.confirmed_at_ms,
                invalidated_at_ms: value.invalidated_at_ms,
                expired_at_ms: value.expired_at_ms,
                expiry_at_ms: value.expiry_at_ms,
                confirmation_bars: value.confirmation_bars,
                geometry: value.geometry.as_ref().map(|geometry| {
                    strategy::StructureReversalGeometry {
                        point1: geometry.point1,
                        point2: geometry.point2,
                        point3: geometry.point3,
                        invalidation_level: geometry.invalidation_level,
                        pivots: geometry.pivots.clone(),
                    }
                }),
                pattern_geometry: value.pattern_geometry.as_ref().map(|geometry| {
                    strategy::StructurePatternGeometry {
                        detector_id: geometry.detector_id.clone(),
                        observed_at_ms: geometry.observed_at_ms,
                        pivots: geometry.pivots.clone(),
                        pivot_detection_at_ms: geometry.pivot_detection_at_ms.clone(),
                        pivot_confirmation_at_ms: geometry.pivot_confirmation_at_ms.clone(),
                        invalidation_anchor_index: geometry.invalidation_anchor_index,
                        invalidation_level: geometry.invalidation_level,
                        target_level: geometry.target_level,
                        occurred_at_ms: geometry.occurred_at_ms,
                        detected_at_ms: geometry.detected_at_ms,
                        confirmed_at_ms: geometry.confirmed_at_ms,
                        invalidated_at_ms: geometry.invalidated_at_ms,
                        expired_at_ms: geometry.expired_at_ms,
                        expiry_at_ms: geometry.expiry_at_ms,
                        harmonic_geometry: geometry.harmonic_geometry.as_ref().map(|harmonic| {
                            strategy::StructureHarmonicGeometry {
                                measured_ratios: harmonic.measured_ratios.clone(),
                                ratio_residuals: harmonic.ratio_residuals.clone(),
                                completion_zone_lower: harmonic.completion_zone_lower,
                                completion_zone_upper: harmonic.completion_zone_upper,
                                completion_zone_atr: harmonic.completion_zone_atr,
                            }
                        }),
                    }
                }),
                opportunity_cluster_id: value.opportunity_cluster_id.clone(),
                catalogue_id: value.catalogue_id.clone(),
                opportunity_identity_version: value.opportunity_identity_version,
                detector_version: value.detector_version.clone(),
                variant_id: value.variant_id.clone(),
                parameters_sha256: value.parameters_sha256.clone(),
                parameters: value.parameters.clone(),
                terminal_disposition: value.terminal_disposition.as_ref().map(|terminal| {
                    strategy::TerminalStructureDisposition {
                        detector_id: terminal.detector_id.clone(),
                        reason: serde_json::from_value(
                            serde_json::to_value(&terminal.reason)
                                .expect("terminal reason is serializable"),
                        )
                        .expect("Strategy terminal reason mirrors Insights wire enum"),
                        opportunity_cluster_id: terminal.opportunity_cluster_id.clone(),
                        source_time_ms: terminal.source_time_ms,
                        event_epoch: terminal.event_epoch,
                        cursor: terminal.cursor,
                    }
                }),
            })
            .collect(),
        continuations: snapshot
            .continuations
            .iter()
            .map(|value| strategy::StructureContinuationProjection {
                detector_id: value.detector_id.clone(),
                result: value.result.clone(),
                direction: value.direction.clone(),
                timeframe_ms: value.timeframe_ms,
                availability: value.availability.clone(),
                market_stream_status: value.market_stream_status.clone(),
                volume_status: value.volume_status.clone(),
                gap_count: value.gap_count,
                rejected_out_of_order: value.rejected_out_of_order,
                restart_generation: value.restart_generation,
                observed_at_ms: value.observed_at_ms,
                boundary_level: value.boundary_level,
                breakout_at_ms: value.breakout_at_ms,
                retest_at_ms: value.retest_at_ms,
                atr_at_breakout: value.atr_at_breakout,
                retest_tolerance_atr: value.retest_tolerance_atr,
                expiry_at_ms: value.expiry_at_ms,
                attempt_number: value.attempt_number,
                trend_swing_occurrence_at_ms: value.trend_swing_occurrence_at_ms,
                trend_swing_confirmation_at_ms: value.trend_swing_confirmation_at_ms,
                countertrend_close_at_ms: value.countertrend_close_at_ms,
                lifecycle_state: value.lifecycle_state.clone(),
                cup_geometry: value.cup_geometry.as_ref().map(|geometry| {
                    strategy::StructureCupGeometry {
                        pivots: geometry.pivots.clone(),
                        pivot_detection_at_ms: geometry.pivot_detection_at_ms.clone(),
                        pivot_confirmation_at_ms: geometry.pivot_confirmation_at_ms.clone(),
                        rim_level: geometry.rim_level,
                        base_level: geometry.base_level,
                        invalidation_level: geometry.invalidation_level,
                        target_level: geometry.target_level,
                        occurred_at_ms: geometry.occurred_at_ms,
                        detected_at_ms: geometry.detected_at_ms,
                        confirmed_at_ms: geometry.confirmed_at_ms,
                        invalidated_at_ms: geometry.invalidated_at_ms,
                        expired_at_ms: geometry.expired_at_ms,
                        expiry_at_ms: geometry.expiry_at_ms,
                    }
                }),
                opportunity_cluster_id: value.opportunity_cluster_id.clone(),
                catalogue_id: value.catalogue_id.clone(),
                opportunity_identity_version: value.opportunity_identity_version,
                detector_version: value.detector_version.clone(),
                variant_id: value.variant_id.clone(),
                parameters_sha256: value.parameters_sha256.clone(),
                parameters: value.parameters.clone(),
            })
            .collect(),
    }
}

/// Keep the strategy-facing cached quote monotonic, matching the SignalEngine
/// quote guard. Older/equal source events remain observable through provenance
/// diagnostics but cannot replace the market snapshot used downstream.
fn update_market_cache_if_newer(
    cache: &DashMap<String, CachedMarket>,
    symbol: &str,
    update: CachedMarket,
) -> Result<(), u64> {
    match cache.entry(symbol.to_owned()) {
        dashmap::mapref::entry::Entry::Vacant(entry) => {
            entry.insert(update);
            Ok(())
        }
        dashmap::mapref::entry::Entry::Occupied(mut entry) => {
            let current_timestamp = entry.get().timestamp;
            if update.timestamp > current_timestamp {
                entry.insert(update);
                Ok(())
            } else {
                Err(current_timestamp)
            }
        }
    }
}

async fn ingest_signal_event(
    axum::extract::State(runtime): axum::extract::State<Arc<SignalRuntime>>,
    Json(request): Json<SignalEventRequest>,
) -> Result<Json<Option<SignalSnapshot>>, (StatusCode, String)> {
    let mut raw_ingress_capture = RawMarketIngressCapture::new(&request);
    let received_at_ms = now_ms();
    let event_kind = match &request.event {
        SignalFeedEvent::Price { .. } => "price",
        SignalFeedEvent::Trade { .. } => "trade",
        SignalFeedEvent::Book { .. } => "book",
    };
    let event_queue_wait_ms = request
        .queued_at
        .as_ref()
        .map(|queued_at| queued_at.elapsed().as_millis() as u64);
    if request.symbol.is_empty() || !request.symbol.is_ascii() || request.symbol.len() > 32 {
        raw_ingress_capture.finish_rejected();
        return Err((StatusCode::BAD_REQUEST, "Invalid signal symbol".to_owned()));
    }
    if admit_runtime_symbol(&runtime, &request.symbol)
        .await
        .is_err()
    {
        raw_ingress_capture.finish_rejected();
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            "Insights active-symbol capacity reached".to_owned(),
        ));
    }
    if !structure_checkpoint_gates().contains_key(&request.symbol)
        && structure_checkpoint_gates().len() >= MAX_PENDING_STRUCTURE_CHECKPOINT_SYMBOLS
    {
        raw_ingress_capture.finish_rejected();
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Insights structure-checkpoint recovery capacity reached".to_owned(),
        ));
    }
    let source_event_id = stable_signal_source_event_id(&request.symbol, &request.event);
    let event_identity =
        strategy::LiveStrategyEventIdentity::from_source_event_id(&source_event_id);
    let event_processing_started = Instant::now();
    // Nonblocking snapshot read: market feed handling never waits on RSS/model work.
    let current_news = Arc::clone(&runtime.news.borrow());
    let current_news_weight = runtime
        .news_learning
        .try_lock()
        .map(|learning| learning.weight)
        .unwrap_or(0.0);
    let mut scout_markouts = Vec::<(String, SignalEvaluation, bool, Option<String>)>::new();
    let mut path_samples = Vec::new();
    let (mut snapshot, mut records) = {
        let event_timestamp = match &request.event {
            SignalFeedEvent::Price { timestamp, .. }
            | SignalFeedEvent::Trade { timestamp, .. }
            | SignalFeedEvent::Book { timestamp, .. } => *timestamp,
        };
        let engine = runtime
            .engines
            .entry(request.symbol.clone())
            .or_insert_with(|| Arc::new(Mutex::new(SignalEngine::default())))
            .clone();
        let engine_wait_started = Instant::now();
        let mut engine = engine.lock().await;
        let engine_lock_wait = engine_wait_started.elapsed();
        raw_ingress_capture.record_engine_lock_wait(engine_lock_wait);
        crate::latency::record_engine_lock_wait(engine_lock_wait);
        if !runtime
            .structure_identity_checkpoint_loaded
            .contains_key(&request.symbol)
        {
            let restored = if let Some(store) = runtime.signal_store.as_ref() {
                match store.load_structure_checkpoint(&request.symbol).await {
                    Ok(checkpoint) => checkpoint,
                    Err(error) => {
                        crate::service_log!(
                            "ERROR",
                            "Could not restore structure model checkpoint: symbol={} error={}",
                            request.symbol,
                            error
                        );
                        RestorableStructureCheckpoint::default()
                    }
                }
            } else {
                RestorableStructureCheckpoint::default()
            };
            let acknowledged_identity =
                restore_structure_checkpoint_and_ack(&mut engine, &request.symbol, restored);
            runtime
                .structure_identity_checkpoint_acks
                .insert(request.symbol.clone(), acknowledged_identity);
            runtime
                .structure_identity_checkpoint_loaded
                .insert(request.symbol.clone(), ());
        }
        if let Err(error) =
            retry_pending_structure_checkpoint(&runtime, &request.symbol, &mut engine).await
        {
            raw_ingress_capture.finish_rejected();
            if signal_diagnostic_due(&runtime, &request.symbol, now_ms()) {
                crate::service_log!(
                    "ERROR",
                    "Pending structure checkpoint remains unacknowledged; symbol ingestion paused: symbol={} error={}",
                    request.symbol,
                    error
                );
            }
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                format!("Pending structure checkpoint not acknowledged: {error}"),
            ));
        }
        let mut records = Vec::new();
        let engine_work_started = raw_ingress_capture.engine_work_started();
        let snapshot = match request.event {
            SignalFeedEvent::Price { timestamp, price } => {
                let (volatility_1m, volatility_5m) = runtime
                    .rolling_volatility
                    .entry(request.symbol.clone())
                    .or_default()
                    .update(timestamp, price);
                if let Some(raw) = request.raw_payload.as_ref() {
                    if let Some(enriched) = enrich_raw_price(raw, volatility_1m, volatility_5m) {
                        let _ = runtime.enriched_market_events.send(enriched);
                    }
                }
                let (price_count_before, previous_price) = engine.price_state();
                let engine_work_started = Instant::now();
                let outcomes = engine.on_price(timestamp, price, volatility_1m);
                crate::latency::record_engine_work("price", engine_work_started.elapsed());
                let (price_count_after, latest_price) = engine.price_state();
                let accepted = price.is_finite()
                    && price > 0.0
                    && latest_price == Some((timestamp, price))
                    && (price_count_after > price_count_before || previous_price != latest_price);
                if accepted {
                    runtime
                        .latest_prices
                        .insert(request.symbol.clone(), (timestamp, price));
                }
                if !accepted && signal_diagnostic_due(&runtime, &request.symbol, timestamp) {
                    let reason = if !price.is_finite() || price <= 0.0 {
                        "invalid_price"
                    } else {
                        "out_of_order_timestamp"
                    };
                    crate::service_log!(
                        "WARN",
                        "Signal price sample rejected: symbol={} reason={} timestamp={} previous_timestamp={:?} price={} volatility_1m={}",
                        request.symbol,
                        reason,
                        timestamp,
                        previous_price.map(|sample| sample.0),
                        price,
                        volatility_1m
                    );
                }
                for outcome in outcomes {
                    if outcome.scout_id.is_some() {
                        crate::service_log!(
                            "INFO",
                            "Scout observation completed: sample_id={} symbol={} observation_only={} exit_reason={} age_seconds={}",
                            outcome.scout_id.as_deref().unwrap_or("unknown"),
                            outcome.evaluation.symbol,
                            outcome.scout_observation_only,
                            outcome.scout_exit_reason.unwrap_or("horizon"),
                            outcome.evaluation.horizon_seconds
                        );
                        if let Some(sample_id) = outcome.scout_id.clone() {
                            scout_markouts.push((
                                sample_id,
                                outcome.evaluation.clone(),
                                outcome.scout_observation_only,
                                outcome.strategy.clone(),
                            ));
                        }
                    }
                    if outcome.legacy.horizon_seconds == 60 {
                        if let Ok(mut learning) = runtime.news_learning.try_lock() {
                            prune_news_pending(&mut learning, now_ms());
                            if let Some((vote, _)) = learning.pending.remove(&(
                                outcome.legacy.symbol.clone(),
                                outcome.legacy.signal_timestamp,
                            )) {
                                learning.samples += 1;
                                if vote * outcome.legacy.return_percent > 0.0 {
                                    learning.correct += 1;
                                }
                                if learning.samples >= 30 {
                                    let accuracy =
                                        learning.correct as f64 / learning.samples as f64;
                                    learning.weight =
                                        (0.20 * ((accuracy - 0.45) / 0.20)).clamp(0.0, 0.20);
                                }
                            }
                        }
                    }
                    records.push(StoredSignalRecord::Outcome(outcome.legacy));
                    records.push(StoredSignalRecord::Evaluation(outcome.evaluation));
                }
                let should_compute_snapshot = accepted && engine.live_snapshot_due(timestamp);
                raw_ingress_capture.record_snapshot_eligibility(should_compute_snapshot);
                let should_capture_research = accepted && engine.research_sample_is_due(timestamp);
                let snapshot_started = Instant::now();
                let mut snapshot = should_compute_snapshot
                    .then(|| {
                        engine.snapshot_with_reasons(
                            &request.symbol,
                            timestamp,
                            should_capture_research,
                        )
                    })
                    .flatten();
                if should_compute_snapshot {
                    let snapshot_elapsed = snapshot_started.elapsed();
                    raw_ingress_capture.record_snapshot_compute(snapshot_elapsed);
                    crate::latency::record_snapshot_compute(snapshot_elapsed);
                }
                if should_compute_snapshot
                    && snapshot.is_none()
                    && signal_diagnostic_due(
                        &runtime,
                        &format!("missing:{}", request.symbol),
                        timestamp,
                    )
                {
                    crate::service_log!(
                        "INFO",
                        "Signal snapshot not ready: symbol={} timestamp={} diagnostics={}",
                        request.symbol,
                        timestamp,
                        engine.input_diagnostic(timestamp)
                    );
                } else if should_compute_snapshot
                    && snapshot.is_some()
                    && signal_diagnostic_due(
                        &runtime,
                        &format!("generated:{}", request.symbol),
                        timestamp,
                    )
                {
                    let age_ms = now_ms().saturating_sub(timestamp);
                    crate::service_log!(
                        "INFO",
                        "Signal snapshot generated: symbol={} event_timestamp={} age_ms={} diagnostics={}",
                        request.symbol,
                        timestamp,
                        age_ms,
                        engine.input_diagnostic(timestamp)
                    );
                }
                if let Some(snapshot) = snapshot.as_mut() {
                    // News is a weak, slowly refreshed signal. Recompute its
                    // attribution on the research cadence instead of cloning
                    // article metadata into every two-second live snapshot.
                    let news_vote = should_capture_research
                        .then(|| {
                            apply_news_signal(
                                snapshot,
                                &current_news,
                                now_ms(),
                                current_news_weight,
                            )
                        })
                        .flatten();
                    if should_capture_research {
                        engine.research_sample_due(snapshot.timestamp);
                        // Reference returns are only consumed by research samples.
                        // Avoid two DashMap lookups and return-history scans for every
                        // market event; same-symbol context comes from the locked engine.
                        let btc_context =
                            if request.symbol == "BTC-USDT" {
                                engine.return_context(event_timestamp)
                            } else {
                                runtime
                                    .engines
                                    .get("BTC-USDT")
                                    .and_then(|entry| {
                                        entry.value().try_lock().ok().map(|reference| {
                                            reference.return_context(event_timestamp)
                                        })
                                    })
                                    .unwrap_or((None, None))
                            };
                        let eth_context =
                            if request.symbol == "ETH-USDT" {
                                engine.return_context(event_timestamp)
                            } else {
                                runtime
                                    .engines
                                    .get("ETH-USDT")
                                    .and_then(|entry| {
                                        entry.value().try_lock().ok().map(|reference| {
                                            reference.return_context(event_timestamp)
                                        })
                                    })
                                    .unwrap_or((None, None))
                            };
                        let features = engine.research_features(
                            &request.symbol,
                            snapshot.timestamp,
                            btc_context,
                            eth_context,
                        );
                        if let Some(book_snapshot) =
                            engine.book_snapshot(&request.symbol, snapshot.timestamp)
                        {
                            records.push(StoredSignalRecord::BookSnapshot(book_snapshot));
                        }
                        records.push(StoredSignalRecord::ResearchFeatures(features));
                        engine.track(snapshot);
                        if let Some(vote) = news_vote {
                            if let Ok(mut learning) = runtime.news_learning.try_lock() {
                                prune_news_pending(&mut learning, now_ms());
                                learning.pending.insert(
                                    (snapshot.symbol.clone(), snapshot.timestamp),
                                    (vote, now_ms()),
                                );
                            }
                        }
                        let mut persisted_snapshot = snapshot.clone();
                        // Granular live-only variants are used by AutoTrader and
                        // are not needed in the long-term research snapshot store.
                        persisted_snapshot.components.momentum_by_window.clear();
                        persisted_snapshot
                            .components
                            .trend_volatility_units_by_window
                            .clear();
                        persisted_snapshot.components.trade_flow_by_window.clear();
                        persisted_snapshot
                            .components
                            .book_imbalance_by_depth
                            .clear();
                        persisted_snapshot
                            .components
                            .vwap_dislocation_by_window
                            .clear();
                        persisted_snapshot
                            .components
                            .absorption_pressure_by_window
                            .clear();
                        records.push(StoredSignalRecord::Snapshot(persisted_snapshot));
                    }
                }
                snapshot
            }
            SignalFeedEvent::Trade {
                timestamp,
                price,
                size,
                is_buy,
                trade_id,
                source_record,
            } => {
                let engine_work_started = Instant::now();
                engine.on_trade_with_source_record(
                    timestamp,
                    price,
                    size,
                    is_buy,
                    trade_id.as_deref(),
                    source_record.as_ref(),
                );
                crate::latency::record_engine_work("trade", engine_work_started.elapsed());
                None
            }
            SignalFeedEvent::Book {
                timestamp,
                best_bid,
                best_ask,
                bid_sizes,
                ask_sizes,
                bid_levels,
                ask_levels,
            } => {
                let engine_work_started = Instant::now();
                engine.on_book_with_receive_time(
                    timestamp,
                    received_at_ms,
                    best_bid,
                    best_ask,
                    &bid_sizes,
                    &ask_sizes,
                    &bid_levels,
                    &ask_levels,
                );
                path_samples.extend(engine.scout_checkpoints(now_ms()));
                crate::latency::record_engine_work("book", engine_work_started.elapsed());
                if best_bid.is_finite()
                    && best_ask.is_finite()
                    && best_bid > 0.0
                    && best_ask >= best_bid
                {
                    let update = CachedMarket {
                        timestamp,
                        best_bid,
                        best_ask,
                        bid_levels,
                        ask_levels,
                    };
                    if let Err(previous_timestamp) =
                        update_market_cache_if_newer(&runtime.market_cache, &request.symbol, update)
                        && signal_diagnostic_due(&runtime, &request.symbol, received_at_ms)
                    {
                        crate::service_log!(
                            "WARN",
                            "Signal book cache rejected non-advancing quote: symbol={} event_id={} reason={} source_timestamp_ms={} cached_timestamp_ms={} received_at_ms={} source_receive_delta_ms={} queue_wait_ms={:?} process_started_at_ms={}",
                            request.symbol,
                            event_identity.event_id,
                            if timestamp == previous_timestamp {
                                "equal_timestamp"
                            } else {
                                "older_timestamp"
                            },
                            timestamp,
                            previous_timestamp,
                            received_at_ms,
                            i128::from(received_at_ms) - i128::from(timestamp),
                            event_queue_wait_ms,
                            runtime.signal_process_started_at_ms,
                        );
                    }
                }
                None
            }
        };
        raw_ingress_capture.record_engine_work(engine_work_started);
        let identity_checkpoint = engine.structure_identity_checkpoint(&request.symbol);
        let closed_candle_checkpoint =
            engine.take_structure_closed_candle_checkpoint(&request.symbol);
        let model_checkpoint = closed_candle_checkpoint
            .as_ref()
            .and_then(|_| engine.structure_model_checkpoint(&request.symbol));
        let acknowledged_checkpoint = runtime
            .structure_identity_checkpoint_acks
            .get(&request.symbol)
            .map(|acknowledged| acknowledged.value().clone());
        let checkpoint_already_acked = matches!(
            acknowledged_checkpoint.as_ref(),
            Some(Some(acknowledged)) if acknowledged == &identity_checkpoint
        );
        let cursor_advanced_without_candle = closed_candle_checkpoint.is_none()
            && identity_checkpoint.closed_bar_cursor.is_some_and(|cursor| {
                acknowledged_checkpoint
                    .as_ref()
                    .and_then(|checkpoint| checkpoint.as_ref())
                    .and_then(|checkpoint| checkpoint.closed_bar_cursor)
                    .is_none_or(|acknowledged_cursor| cursor > acknowledged_cursor)
            });
        if cursor_advanced_without_candle {
            structure_checkpoint_gates().insert(
                request.symbol.clone(),
                StructureCheckpointGate::LostCandle {
                    cursor: identity_checkpoint.closed_bar_cursor,
                },
            );
            if signal_diagnostic_due(&runtime, &request.symbol, now_ms()) {
                crate::service_log!(
                    "ERROR",
                    "Structure identity checkpoint cursor advanced without an acknowledged candle: symbol={} cursor={:?}",
                    request.symbol,
                    identity_checkpoint.closed_bar_cursor
                );
            }
            raw_ingress_capture.finish_rejected();
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Structure checkpoint cursor advanced without an acknowledged candle; symbol remains fail-closed".to_owned(),
            ));
        }
        let pending_checkpoint = (runtime.signal_store.is_some()
            && ((!checkpoint_already_acked && identity_checkpoint.closed_bar_cursor.is_some())
                || closed_candle_checkpoint.is_some()))
        .then(|| {
            stage_structure_checkpoint(
                &request.symbol,
                identity_checkpoint.clone(),
                closed_candle_checkpoint.clone(),
                model_checkpoint.clone(),
            )
        });
        if let (Some(store), Some(pending)) =
            (runtime.signal_store.as_ref(), pending_checkpoint.as_ref())
        {
            let result = store
                .persist_structure_checkpoint(
                    &pending.identity,
                    pending.candle.as_ref(),
                    pending.model.as_ref(),
                )
                .await
                .map_err(|error| format!("{error:#}"));
            if let Err(error) =
                finish_structure_checkpoint_attempt(&runtime, &request.symbol, pending, result)
            {
                let mut continuity_reset_acknowledged = false;
                if is_recoverable_structure_checkpoint_error(&error)
                    && pending.candle.is_some()
                {
                    structure_checkpoint_gates().insert(
                        request.symbol.clone(),
                        StructureCheckpointGate::InvalidationMarkerPending {
                            head: pending.clone(),
                        },
                    );
                    match persist_invalidation_marker_and_reseed(
                        &runtime,
                        store,
                        &request.symbol,
                        &mut engine,
                        pending.clone(),
                    )
                    .await
                    {
                        Ok(()) => continuity_reset_acknowledged = true,
                        Err(recovery_error) => {
                            if signal_diagnostic_due(&runtime, &request.symbol, now_ms()) {
                                crate::service_log!(
                                    "ERROR",
                                    "Derived structure checkpoint reset remains unacknowledged; symbol paused with exact candle retained: symbol={} cursor={:?} error={}",
                                    request.symbol,
                                    pending.identity.closed_bar_cursor,
                                    recovery_error
                                );
                            }
                        }
                    }
                }
                if signal_diagnostic_due(&runtime, &request.symbol, now_ms()) {
                    if continuity_reset_acknowledged {
                        crate::service_log!(
                            "WARN",
                            "Structure checkpoint invalidated through acknowledged unknown-identity generation; current event withheld until next update: symbol={} rejected_cursor={:?}",
                            request.symbol,
                            pending.identity.closed_bar_cursor
                        );
                    } else {
                        crate::service_log!(
                            "ERROR",
                            "Structure occurrence identity checkpoint was not acknowledged; symbol ingestion paused with exact checkpoint retained: symbol={} cursor={:?} error={}",
                            request.symbol,
                            pending.identity.closed_bar_cursor,
                            error
                        );
                    }
                }
                raw_ingress_capture.finish_rejected();
                return Err((
                    StatusCode::SERVICE_UNAVAILABLE,
                    if continuity_reset_acknowledged {
                        "Structure continuity reset was acknowledged; current event withheld"
                            .to_owned()
                    } else {
                        format!("Structure checkpoint ACK failed; symbol paused: {error}")
                    },
                ));
            }
        }
        (snapshot, records)
    };
    if runtime.signal_store.is_none() {
        if let Some(snapshot) = snapshot.as_mut() {
            snapshot.withhold_structure_identity();
            for record in &mut records {
                if let StoredSignalRecord::Snapshot(persisted) = record {
                    persisted.withhold_structure_identity();
                }
            }
        }
    }
    if !path_samples.is_empty() {
        let sample_ids = path_samples
            .iter()
            .map(|sample| sample.0.clone())
            .collect::<std::collections::BTreeSet<_>>();
        if let Some(store) = runtime.signal_store.as_ref() {
            if let Err(error) = store.persist_scout_checkpoints(path_samples).await {
                crate::service_log!(
                    "ERROR",
                    "Scout path persistence failed; path marked incomplete: {error}"
                );
                if let Some(engine) = runtime
                    .engines
                    .get(&request.symbol)
                    .map(|entry| entry.value().clone())
                {
                    let mut engine = engine.lock().await;
                    for sample_id in &sample_ids {
                        engine.mark_scout_path_capture_failed(sample_id);
                    }
                }
                if let Err(marker_error) = store
                    .mark_scout_path_capture_failed(sample_ids.into_iter().collect())
                    .await
                {
                    crate::service_log!(
                        "ERROR",
                        "Could not persist Scout path failure marker: {marker_error}"
                    );
                }
            }
        }
    }
    if let Some(store) = runtime.signal_store.as_ref() {
        let completed_candidates = scout_markouts
            .iter()
            .map(|(sample_id, _, _, _)| sample_id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        for sample_id in completed_candidates {
            let symbol = scout_markouts
                .iter()
                .find(|(candidate, _, _, _)| candidate == &sample_id)
                .map(|(_, evaluation, _, _)| evaluation.symbol.clone());
            let engine = symbol.and_then(|symbol| {
                runtime
                    .engines
                    .get(&symbol)
                    .map(|engine| engine.value().clone())
            });
            let still_pending = if let Some(engine) = engine {
                engine.lock().await.has_pending_scout(&sample_id)
            } else {
                true
            };
            if !still_pending {
                if let Err(error) = store.complete_scout_path(sample_id.clone()).await {
                    crate::service_log!(
                        "WARN",
                        "Could not retire completed Scout path {sample_id}: {error}"
                    );
                }
            }
        }
    }
    if !records.is_empty() {
        if let Err(error) = runtime.research_record_sender.try_send(records) {
            let dropped_records = error.into_inner().len();
            crate::latency::record_dropped_research_records(dropped_records);
            crate::service_log!(
                "WARN",
                "Research record queue is full; dropped a batch of {dropped_records} records"
            );
        }
    }
    if !scout_markouts.is_empty() {
        tokio::spawn(async move {
            publish_scout_markouts(scout_markouts).await;
        });
    }
    let snapshot_generated = snapshot.is_some();
    if let Some(snapshot) = snapshot.as_ref() {
        let market_value = runtime
            .market_cache
            .get(&snapshot.symbol)
            .and_then(|entry| {
                let cached = entry.value();
                if snapshot.timestamp.saturating_sub(cached.timestamp) > 5_000 {
                    return None;
                }
                market_value(
                    cached.timestamp,
                    cached.best_bid,
                    cached.best_ask,
                    &cached.bid_levels,
                    &cached.ask_levels,
                )
            });
        let signal_encoding_started = Instant::now();
        let update = strategy::StrategyInsightUpdate {
            contract_version: strategy::STRATEGY_INSIGHT_UPDATE_VERSION,
            event_id: source_event_id.clone(),
            event_time_ms: snapshot.timestamp,
            signal: Some(strategy_signal_from_snapshot(snapshot, &event_identity)),
            market: market_value,
            taker_fee_rate: Some(insights::signals::configured_signal_taker_fee_rate()),
            daily_snapshot: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        if let Ok(encoded) = serde_json::to_vec(&update) {
            let compressed = compress_live_strategy_update(&encoded);
            let encoding_elapsed = signal_encoding_started.elapsed();
            raw_ingress_capture.record_strategy_update_encoding(encoding_elapsed);
            crate::latency::record_strategy_update_encoding(
                encoding_elapsed,
                encoded.len(),
                compressed.as_ref().map_or(0, Vec::len),
            );
            let encoded = Bytes::from(encoded);
            runtime
                .latest_strategy_signal_updates
                .insert(snapshot.symbol.clone(), encoded.clone());
            let _ = runtime.strategy_signal_events.send(encoded.clone());
            let _ = runtime.legacy_strategy_signal_events.send(encoded);
            raw_ingress_capture.record_strategy_update_published();
            match compressed {
                Ok(compressed) => {
                    let compressed = Bytes::from(compressed);
                    runtime
                        .latest_compressed_strategy_signal_updates
                        .insert(snapshot.symbol.clone(), compressed.clone());
                    let _ = runtime.compressed_strategy_signal_events.send(compressed);
                }
                Err(error) => crate::service_log!(
                    "ERROR",
                    "Could not compress live strategy signal update: {error}"
                ),
            }
        }
    }
    let handler_processing = event_processing_started.elapsed();
    crate::latency::record_event_processing(event_kind, handler_processing);
    raw_ingress_capture.finish_success(handler_processing, snapshot_generated);
    Ok(Json(snapshot))
}

fn scout_path_evidence_payload(
    evidence: Option<&insights::signals::ScoutPathEvidence>,
) -> serde_json::Value {
    let Some(evidence) = evidence else {
        return serde_json::json!({
            "schema_version": 1,
            "status": "unavailable",
            "reason": "path_evidence_not_collected",
            "maximum_favorable_excursion_percent": null,
            "maximum_adverse_excursion_percent": null,
        });
    };
    serde_json::json!({
        "schema_version": evidence.schema_version,
        "status": if evidence.complete { "complete" } else { "incomplete" },
        "source": evidence.source,
        "completeness_basis": evidence.completeness_basis,
        "per_symbol_freshness_guaranteed": evidence.per_symbol_freshness_guaranteed,
        "observation_only": evidence.observation_only,
        "direction": evidence.direction,
        "executable_side": evidence.executable_side,
        "entry_quote_timestamp": evidence.entry_quote_timestamp,
        "first_source_event_timestamp": evidence.first_source_event_timestamp,
        "last_source_event_timestamp": evidence.last_source_event_timestamp,
        "evaluated_timestamp": evidence.evaluated_timestamp,
        "source_freshness_ms": evidence.source_freshness_ms,
        "sample_count": evidence.sample_count,
        "maximum_gap_ms": evidence.maximum_gap_ms,
        "source_timestamps_monotonic": evidence.source_timestamps_monotonic,
        "maximum_favorable_excursion_percent": evidence.maximum_favorable_excursion_percent,
        "maximum_adverse_excursion_percent": evidence.maximum_adverse_excursion_percent,
        "complete": evidence.complete,
        "compact_learning_evidence": evidence.compact_learning_evidence,
        "completeness_reason": evidence.completeness_reason,
    })
}

async fn publish_scout_markouts(outcomes: Vec<(String, SignalEvaluation, bool, Option<String>)>) {
    let _permit = SCOUT_LEARNING_DELIVERY_LIMIT
        .get_or_init(|| Semaphore::new(2))
        .acquire()
        .await
        .expect("scout learning delivery semaphore remains open");
    let learning_rsocket_url =
        std::env::var("LEARNING_RSOCKET_URL").unwrap_or_else(|_| "ws://127.0.0.1:10010".to_owned());
    for (decision_id, evaluation, observation_only, strategy_name) in outcomes {
        let strategy_target = strategy_name
            .as_deref()
            .and_then(strategy::Strategy::from_name);
        let payload = serde_json::json!({
            "decision_id": decision_id,
            "strategy": strategy_name,
            "symbol": evaluation.symbol,
            "signal_timestamp_ms": evaluation.signal_timestamp,
            "evaluated_timestamp_ms": evaluation.evaluated_timestamp,
            "taker_fee_rate": evaluation.taker_fee_rate,
            "observation_only": observation_only,
            "horizon_seconds": evaluation.horizon_seconds,
            "reference_entry_price": evaluation.reference_entry_price,
            "reference_exit_price": evaluation.reference_exit_price,
            "entry_bid": evaluation.entry_bid,
            "entry_ask": evaluation.entry_ask,
            "exit_bid": evaluation.exit_bid,
            "exit_ask": evaluation.exit_ask,
            "long_gross_percent": evaluation.long_gross_percent,
            "short_gross_percent": evaluation.short_gross_percent,
            "long_net_percent": evaluation.long_net_percent,
            "short_net_percent": evaluation.short_net_percent,
            "path_high": evaluation.path_high,
            "path_low": evaluation.path_low,
            "long_time_to_positive_net_seconds": evaluation.long_time_to_positive_net_seconds,
            "short_time_to_positive_net_seconds": evaluation.short_time_to_positive_net_seconds,
            "scout_path_evidence": scout_path_evidence_payload(
                evaluation.scout_path_evidence.as_ref(),
            ),
        });
        for attempt in 0..3 {
            // A markout can synchronously collect the retained quote path and
            // FX/cost evidence before the strategy worker acknowledges it.
            // The generic two-second route budget expired during this bounded
            // evidence scan, causing retries and dropped observations.
            let response = strategy::request_scout_worker_route_with_timeouts(
                &learning_rsocket_url,
                &strategy::ScoutCoordinatorRouteCommand {
                    request_id: format!(
                        "scout-markout:{decision_id}:{}",
                        evaluation.evaluated_timestamp
                    ),
                    strategy: strategy_target,
                    method: strategy::ScoutWorkerHttpMethod::Post,
                    path: "/scout-markout".into(),
                    payload: payload.clone(),
                },
                Duration::from_secs(35),
                Duration::from_secs(35),
            )
            .await;
            match response {
                Ok(response) if response.status < 400 => {
                    crate::service_log!(
                        "INFO",
                        "Scout markout delivered: sample_id={} symbol={} status={} attempt={}",
                        decision_id,
                        evaluation.symbol,
                        response.status,
                        attempt + 1
                    );
                    break;
                }
                Ok(response) if attempt == 2 => crate::service_log!(
                    "ERROR",
                    "Could not deliver scout markout sample_id={} symbol={}: status {} body={}",
                    decision_id,
                    evaluation.symbol,
                    response.status,
                    response.body
                ),
                Err(error) if attempt == 2 => crate::service_log!(
                    "ERROR",
                    "Could not deliver scout markout sample_id={} symbol={}: {error:#}",
                    decision_id,
                    evaluation.symbol
                ),
                Err(_) => tokio::time::sleep(Duration::from_millis(100 * (attempt + 1))).await,
                Ok(_) => tokio::time::sleep(Duration::from_millis(100 * (attempt + 1))).await,
            }
        }
    }
}

#[cfg(test)]
mod signal_ingestion_tests {
    use super::*;
    use futures_util::{Stream, stream};
    use rsocket_rust::prelude::*;
    use rsocket_rust_transport_websocket::WebsocketServerTransport;
    use std::{
        pin::Pin,
        sync::atomic::{AtomicU64, Ordering},
    };

    const INGEST_BENCHMARK_SAMPLES: usize = 128;
    const INGEST_BENCHMARK_WARMUP_EVENTS: usize = 40;
    const INGEST_BENCHMARK_START_MS: u64 = 1_800_000_000_000;
    const INGEST_BENCHMARK_STEP_MS: u64 = 2_000;

    fn checkpoint_identity(symbol: &str, cursor: u64) -> StructureIdentityCheckpoint {
        StructureIdentityCheckpoint {
            version: 1,
            symbol: symbol.to_owned(),
            watermark: 0,
            closed_bar_epoch: Some(cursor),
            closed_bar_cursor: Some(cursor),
            occurrences: Vec::new(),
        }
    }

    #[test]
    fn missing_periodic_model_uses_durable_unknown_identity_recovery() {
        assert!(is_recoverable_structure_checkpoint_error(
            "structure model checkpoint unavailable: reason=missing_required_periodic_model symbol=BTC-USDT epoch=Some(64) cursor=Some(64)"
        ));
        assert!(is_recoverable_structure_checkpoint_error(
            "structure candle tail is not contiguous with its checkpoint"
        ));
        assert!(!is_recoverable_structure_checkpoint_error(
            "invalid structure identity checkpoint"
        ));
    }

    #[tokio::test]
    async fn failed_checkpoint_ack_retains_fifo_head_until_retry_is_acknowledged() {
        let symbol = "ACK-RETRY-TEST";
        structure_checkpoint_gates().remove(symbol);
        let (runtime, _) = benchmark_runtime();
        let mut engine = SignalEngine::default();
        let pending = stage_structure_checkpoint(
            symbol,
            checkpoint_identity(symbol, 1),
            Some(insights::signals::StructureClosedCandleCheckpoint {
                symbol: symbol.to_owned(),
                closed_bar_epoch: 1,
                closed_bar_cursor: 1,
                candle: insights::market_structure::Candle {
                    open_time_ms: 0,
                    close_time_ms: 59_999,
                    open: 100.0,
                    high: 101.0,
                    low: 99.0,
                    close: 100.0,
                    volume: 1.0,
                    signed_flow: None,
                    closed: true,
                },
                source_lineage_complete: false,
                source_records: Vec::new(),
            }),
            None,
        );

        assert!(
            finish_structure_checkpoint_attempt(
                &runtime,
                symbol,
                &pending,
                Err("simulated transient write failure".to_owned()),
            )
            .is_err()
        );
        assert_eq!(
            structure_checkpoint_gates()
                .get(symbol)
                .map(|gate| gate.value().clone()),
            Some(StructureCheckpointGate::Pending(pending.clone())),
            "the exact candle remains the FIFO head after a missing ACK"
        );
        assert!(
            retry_pending_structure_checkpoint(&runtime, symbol, &mut engine)
                .await
                .is_err(),
            "no subsequent event may proceed without a durable retry ACK"
        );
        assert!(structure_checkpoint_gates().contains_key(symbol));

        finish_structure_checkpoint_attempt(&runtime, symbol, &pending, Ok(()))
            .expect("successful retry ACK advances the durable cursor");
        assert!(!structure_checkpoint_gates().contains_key(symbol));
        assert_eq!(
            runtime
                .structure_identity_checkpoint_acks
                .get(symbol)
                .and_then(|entry| entry.value().clone()),
            Some(pending.identity)
        );
    }

    #[test]
    fn failed_structure_checkpoint_restore_does_not_seed_an_acknowledged_cursor() {
        let identity = checkpoint_identity("RESTORE-ACK-TEST", 2);
        let restored = RestorableStructureCheckpoint {
            identity: Some(identity),
            model: None,
            candles: Vec::new(),
        };
        let mut engine = SignalEngine::default();
        assert!(
            restore_structure_checkpoint_and_ack(&mut engine, "RESTORE-ACK-TEST", restored)
                .is_none(),
            "an identity without the candle/model continuity that validates it is not an ACK"
        );
        assert_eq!(
            engine
                .structure_identity_checkpoint("RESTORE-ACK-TEST")
                .closed_bar_cursor,
            None
        );
    }

    async fn ingest_with_raw_observation(
        runtime: Arc<SignalRuntime>,
        request: SignalEventRequest,
    ) -> (
        Result<Json<Option<SignalSnapshot>>, (StatusCode, String)>,
        RawMarketIngressObservation,
    ) {
        let source_event_id = stable_signal_source_event_id(&request.symbol, &request.event);
        let observed = observe_raw_market_ingress_once(source_event_id);
        let result = ingest_signal_event(axum::extract::State(runtime), Json(request)).await;
        let observation = observed
            .await
            .expect("raw ingest boundary publishes the matching source-event observation");
        (result, observation)
    }

    #[test]
    fn strategy_signal_conversion_forwards_causal_structure_projection() {
        let breakout_pullback_parameters = std::collections::BTreeMap::from([
            ("lookback_bars".into(), 20.0),
            ("bars_required".into(), 22.0),
            ("minimum_breakout_clearance_atr".into(), 0.05),
            ("maximum_retest_tolerance_atr".into(), 0.25),
            ("maximum_retest_bars".into(), 10.0),
            ("atr_ranges".into(), 14.0),
        ]);
        let breakout_pullback_parameters_sha256 =
            strategy::StructureAttribution::parameters_sha256_for(&breakout_pullback_parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        let h1h2_parameters = std::collections::BTreeMap::from([
            ("confirmed_trend_swings".into(), 4.0),
            ("maximum_attempts".into(), 2.0),
            ("recent_window_bars".into(), 12.0),
            ("strict_close_beyond_prior_extreme".into(), 1.0),
        ]);
        let h1h2_parameters_sha256 =
            strategy::StructureAttribution::parameters_sha256_for(&h1h2_parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        let class_cup_parameters = std::collections::BTreeMap::from([
            ("confirmed_pivots".into(), 9.0),
            ("left_right_rim_tolerance_depth".into(), 0.15),
            ("minimum_cup_depth_fraction".into(), 0.05),
            ("maximum_cup_depth_fraction".into(), 0.35),
            ("minimum_cup_duration_bars".into(), 6.0),
            ("maximum_cup_duration_bars".into(), 200.0),
            ("maximum_inner_pivot_asymmetry_depth".into(), 0.75),
            ("maximum_handle_retrace_depth".into(), 0.50),
            ("minimum_prior_advance_depth".into(), 0.50),
            ("maximum_cup_midpoint_offset_fraction".into(), 0.30),
            ("expiry_bars_after_handle_confirmation".into(), 30.0),
            ("confirmation_close_strictly_above_rim".into(), 1.0),
            ("invalidation_low_strictly_below_handle".into(), 1.0),
            ("target_rim_height_projection".into(), 1.0),
            ("pivot_left".into(), 2.0),
            ("pivot_right".into(), 2.0),
        ]);
        let class_cup_parameters_sha256 =
            strategy::StructureAttribution::parameters_sha256_for(&class_cup_parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        let class_double_parameters = std::collections::BTreeMap::from([
            ("confirmed_pivots".into(), 4.0),
            ("maximum_equal_extreme_difference_atr".into(), 0.25),
            ("minimum_reaction_depth_atr".into(), 0.75),
            ("minimum_prior_extension_atr".into(), 0.75),
            ("minimum_pivot_separation_bars".into(), 2.0),
            ("maximum_formation_bars".into(), 100.0),
            ("confirmation_close_strictly_beyond_reaction".into(), 1.0),
            ("invalidation_strictly_beyond_outer_extreme".into(), 1.0),
            ("expiry_bars_after_second_extreme_confirmation".into(), 20.0),
            ("pivot_left".into(), 2.0),
            ("pivot_right".into(), 2.0),
        ]);
        let class_double_parameters_sha256 =
            strategy::StructureAttribution::parameters_sha256_for(&class_double_parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        let class_triple_parameters = std::collections::BTreeMap::from([
            ("confirmed_pivots".into(), 6.0),
            ("maximum_extreme_difference_atr".into(), 0.25),
            ("minimum_reaction_depth_atr".into(), 0.75),
            ("minimum_prior_extension_atr".into(), 0.75),
            ("minimum_reaction_separation_bars".into(), 2.0),
            ("maximum_formation_bars".into(), 100.0),
            (
                "confirmation_close_strictly_beyond_projected_neckline".into(),
                1.0,
            ),
            ("invalidation_strictly_beyond_outer_extreme".into(), 1.0),
            ("expiry_bars_after_third_extreme_confirmation".into(), 20.0),
            ("pivot_left".into(), 2.0),
            ("pivot_right".into(), 2.0),
        ]);
        let class_triple_parameters_sha256 =
            strategy::StructureAttribution::parameters_sha256_for(&class_triple_parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        let harmonic_parameters = std::collections::BTreeMap::from([
            ("confirmed_pivots".into(), 4.0),
            ("bc_ab_min".into(), 0.382),
            ("bc_ab_max".into(), 0.886),
            ("cd_ab_target".into(), 1.0),
            ("cd_ab_tolerance".into(), 0.10),
            ("completion_zone_width_atr".into(), 0.50),
            ("expiry_bars_after_completion".into(), 10.0),
            ("pivot_left".into(), 2.0),
            ("pivot_right".into(), 2.0),
        ]);
        let harmonic_parameters_sha256 =
            strategy::StructureAttribution::parameters_sha256_for(&harmonic_parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        let snapshot = SignalSnapshot {
            symbol: "BTC-USDT".into(),
            timestamp: 1_800_000_000_000,
            direction: "bullish".into(),
            score: 0.7,
            strength: 0.6,
            components: insights::signals::SignalComponents::default(),
            reasons: vec![],
            news_attribution: None,
            stale: false,
            ranging_probability: None,
            range_lower_bound: None,
            range_upper_bound: None,
            range_location: None,
            evidence_coverage: None,
            estimated_accuracy: None,
            candle_reversals: vec![
                insights::signals::StructureReversalProjection {
                    detector_id: "REV-SFP:v1".into(),
                    result: "terminal_invalidated".into(),
                    direction: Some("bullish".into()),
                    timeframe_ms: 60_000,
                    availability: "available".into(),
                    market_stream_status: "continuous".into(),
                    volume_status: "complete".into(),
                    gap_count: 2,
                    rejected_out_of_order: 1,
                    restart_generation: 3,
                    observed_at_ms: Some(1_800_000_000_123),
                    level: Some(100.0),
                    sweep_extreme: Some(101.0),
                    target_level: Some(105.0),
                    atr_at_sweep: Some(2.0),
                    penetration_atr: Some(0.2),
                    occurred_at_ms: Some(1_800_000_000_000),
                    detected_at_ms: Some(1_800_000_000_020),
                    confirmed_at_ms: Some(1_800_000_000_100),
                    invalidated_at_ms: None,
                    expired_at_ms: None,
                    expiry_at_ms: Some(1_800_000_000_700),
                    confirmation_bars: Some(2),
                    geometry: None,
                    pattern_geometry: None,
                    opportunity_cluster_id: Some("op1-test-fixture-01".into()),
                    catalogue_id: Some("REV-SFP".into()),
                    opportunity_identity_version: Some(1),
                    detector_version: Some("REV-SFP:v1".into()),
                    variant_id: Some("REV-SFP".into()),
                    parameters_sha256: Some(
                        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                    ),
                    parameters: Some(std::collections::BTreeMap::from([(
                        "lookback_bars".into(),
                        20.0,
                    )])),
                    terminal_disposition: Some(
                        serde_json::from_value(serde_json::json!({
                            "detectorId": "REV-SFP:v1",
                            "reason": "invalidated",
                            "opportunityClusterId": "op1-test-fixture-01",
                            "sourceTimeMs": 1_800_000_000_456u64,
                            "eventEpoch": 17,
                            "cursor": 932,
                        }))
                        .unwrap(),
                    ),
                },
                insights::signals::StructureReversalProjection {
                    detector_id: "CLASS-DOUBLE:v1".into(),
                    result: "match".into(),
                    direction: Some("bearish".into()),
                    timeframe_ms: 60_000,
                    availability: "available".into(),
                    market_stream_status: "continuous".into(),
                    volume_status: "complete".into(),
                    observed_at_ms: Some(1_800_000_359_000),
                    occurred_at_ms: Some(1_800_000_180_000),
                    detected_at_ms: Some(1_800_000_240_000),
                    confirmed_at_ms: Some(1_800_000_359_000),
                    expiry_at_ms: Some(1_800_001_440_240),
                    pattern_geometry: Some(insights::signals::StructurePatternGeometry {
                        detector_id: "CLASS-DOUBLE:v1".into(),
                        observed_at_ms: Some(1_800_000_359_000),
                        pivots: Some(vec![
                            (1_800_000_000_000, 85.0),
                            (1_800_000_060_000, 100.0),
                            (1_800_000_120_000, 94.0),
                            (1_800_000_180_000, 100.1),
                        ]),
                        pivot_detection_at_ms: Some(vec![
                            1_800_000_060_000,
                            1_800_000_120_000,
                            1_800_000_180_000,
                            1_800_000_240_000,
                        ]),
                        pivot_confirmation_at_ms: Some(vec![
                            1_800_000_060_000,
                            1_800_000_120_000,
                            1_800_000_180_000,
                            1_800_000_240_000,
                        ]),
                        invalidation_anchor_index: Some(3),
                        invalidation_level: Some(100.1),
                        target_level: Some(87.95),
                        occurred_at_ms: Some(1_800_000_180_000),
                        detected_at_ms: Some(1_800_000_240_000),
                        confirmed_at_ms: Some(1_800_000_359_000),
                        expiry_at_ms: Some(1_800_001_440_240),
                        harmonic_geometry: None,
                        ..Default::default()
                    }),
                    opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                    catalogue_id: Some("CLASS-DOUBLE".into()),
                    opportunity_identity_version: Some(1),
                    detector_version: Some("CLASS-DOUBLE:v1".into()),
                    variant_id: Some("default".into()),
                    parameters_sha256: Some(class_double_parameters_sha256),
                    parameters: Some(class_double_parameters),
                    ..Default::default()
                },
                insights::signals::StructureReversalProjection {
                    detector_id: "CLASS-TRIPLE:v1".into(),
                    result: "match".into(),
                    direction: Some("bearish".into()),
                    timeframe_ms: 60_000,
                    availability: "available".into(),
                    market_stream_status: "continuous".into(),
                    observed_at_ms: Some(1_800_000_420_000),
                    occurred_at_ms: Some(1_800_000_000_000),
                    detected_at_ms: Some(1_800_000_360_000),
                    confirmed_at_ms: Some(1_800_000_420_000),
                    expiry_at_ms: Some(1_800_001_620_000),
                    pattern_geometry: Some(insights::signals::StructurePatternGeometry {
                        detector_id: "CLASS-TRIPLE:v1".into(),
                        observed_at_ms: Some(1_800_000_420_000),
                        pivots: Some(vec![
                            (1_800_000_000_000, 80.0),
                            (1_800_000_060_000, 100.0),
                            (1_800_000_120_000, 90.0),
                            (1_800_000_180_000, 101.0),
                            (1_800_000_240_000, 91.0),
                            (1_800_000_300_000, 100.5),
                        ]),
                        pivot_detection_at_ms: Some(vec![
                            1_800_000_060_000,
                            1_800_000_120_000,
                            1_800_000_180_000,
                            1_800_000_240_000,
                            1_800_000_300_000,
                            1_800_000_360_000,
                        ]),
                        pivot_confirmation_at_ms: Some(vec![
                            1_800_000_060_000,
                            1_800_000_120_000,
                            1_800_000_180_000,
                            1_800_000_240_000,
                            1_800_000_300_000,
                            1_800_000_360_000,
                        ]),
                        invalidation_anchor_index: Some(3),
                        invalidation_level: Some(101.0),
                        target_level: Some(82.5),
                        occurred_at_ms: Some(1_800_000_000_000),
                        detected_at_ms: Some(1_800_000_360_000),
                        confirmed_at_ms: Some(1_800_000_420_000),
                        expiry_at_ms: Some(1_800_001_620_000),
                        harmonic_geometry: None,
                        ..Default::default()
                    }),
                    opportunity_cluster_id: Some("op1-1123456789abcdef0123456789abcdef".into()),
                    catalogue_id: Some("CLASS-TRIPLE".into()),
                    opportunity_identity_version: Some(1),
                    detector_version: Some("CLASS-TRIPLE:v1".into()),
                    variant_id: Some("default".into()),
                    parameters_sha256: Some(class_triple_parameters_sha256),
                    parameters: Some(class_triple_parameters),
                    ..Default::default()
                },
                insights::signals::StructureReversalProjection {
                    detector_id: "HARM-ABCD:v1".into(),
                    result: "match".into(),
                    direction: Some("bullish".into()),
                    timeframe_ms: 60_000,
                    availability: "available".into(),
                    market_stream_status: "continuous".into(),
                    volume_status: "complete".into(),
                    observed_at_ms: Some(1_800_000_359_999),
                    occurred_at_ms: Some(1_800_000_000_000),
                    detected_at_ms: Some(1_800_000_240_000),
                    confirmed_at_ms: Some(1_800_000_359_999),
                    expiry_at_ms: Some(1_800_000_840_000),
                    pattern_geometry: Some(insights::signals::StructurePatternGeometry {
                        detector_id: "HARM-ABCD:v1".into(),
                        observed_at_ms: Some(1_800_000_359_999),
                        pivots: Some(vec![
                            (1_800_000_000_000, 100.0),
                            (1_800_000_060_000, 90.0),
                            (1_800_000_120_000, 95.0),
                            (1_800_000_180_000, 85.0),
                        ]),
                        pivot_detection_at_ms: Some(vec![
                            1_800_000_060_000,
                            1_800_000_120_000,
                            1_800_000_180_000,
                            1_800_000_240_000,
                        ]),
                        pivot_confirmation_at_ms: Some(vec![
                            1_800_000_060_000,
                            1_800_000_120_000,
                            1_800_000_180_000,
                            1_800_000_240_000,
                        ]),
                        invalidation_anchor_index: Some(3),
                        invalidation_level: Some(84.5),
                        target_level: Some(95.0),
                        occurred_at_ms: Some(1_800_000_000_000),
                        detected_at_ms: Some(1_800_000_240_000),
                        confirmed_at_ms: Some(1_800_000_359_999),
                        expiry_at_ms: Some(1_800_000_840_000),
                        harmonic_geometry: Some(insights::signals::StructureHarmonicGeometry {
                            measured_ratios: std::collections::BTreeMap::from([
                                ("bc_ab".into(), 0.5),
                                ("cd_ab".into(), 1.0),
                                ("cd_bc".into(), 2.0),
                            ]),
                            ratio_residuals: std::collections::BTreeMap::from([
                                ("cd_ab_to_equal_leg".into(), 0.0),
                                ("cd_bc_to_reciprocal_bc_ab".into(), 0.0),
                            ]),
                            completion_zone_lower: Some(84.5),
                            completion_zone_upper: Some(85.5),
                            completion_zone_atr: Some(2.0),
                        }),
                        ..Default::default()
                    }),
                    opportunity_cluster_id: Some("op1-2123456789abcdef0123456789abcdef".into()),
                    catalogue_id: Some("HARM-ABCD".into()),
                    opportunity_identity_version: Some(1),
                    detector_version: Some("HARM-ABCD:v1".into()),
                    variant_id: Some("default".into()),
                    parameters_sha256: Some(harmonic_parameters_sha256),
                    parameters: Some(harmonic_parameters),
                    ..Default::default()
                },
            ],
            continuations: vec![
                insights::signals::StructureContinuationProjection {
                    detector_id: "trend_pullback_v1".into(),
                    result: "watch".into(),
                    direction: Some("bearish".into()),
                    timeframe_ms: 300_000,
                    availability: "warming_up".into(),
                    market_stream_status: "restarted".into(),
                    volume_status: "partial".into(),
                    gap_count: 4,
                    rejected_out_of_order: 2,
                    restart_generation: 5,
                    observed_at_ms: None,
                    boundary_level: None,
                    breakout_at_ms: None,
                    retest_at_ms: None,
                    atr_at_breakout: None,
                    retest_tolerance_atr: None,
                    expiry_at_ms: None,
                    attempt_number: None,
                    trend_swing_occurrence_at_ms: None,
                    trend_swing_confirmation_at_ms: None,
                    countertrend_close_at_ms: None,
                    lifecycle_state: None,
                    cup_geometry: None,
                    opportunity_cluster_id: None,
                    catalogue_id: None,
                    opportunity_identity_version: None,
                    detector_version: None,
                    variant_id: None,
                    parameters_sha256: None,
                    parameters: None,
                },
                insights::signals::StructureContinuationProjection {
                    detector_id: "CONT-BP:v1".into(),
                    result: "match".into(),
                    direction: Some("bullish".into()),
                    timeframe_ms: 60_000,
                    availability: "available".into(),
                    market_stream_status: "continuous".into(),
                    volume_status: "complete".into(),
                    gap_count: 0,
                    rejected_out_of_order: 0,
                    restart_generation: 1,
                    observed_at_ms: Some(1_800_000_000_100),
                    boundary_level: Some(100.0),
                    breakout_at_ms: Some(1_800_000_000_020),
                    retest_at_ms: Some(1_800_000_000_100),
                    atr_at_breakout: Some(2.0),
                    retest_tolerance_atr: Some(0.25),
                    expiry_at_ms: Some(1_800_000_000_620),
                    attempt_number: None,
                    trend_swing_occurrence_at_ms: None,
                    trend_swing_confirmation_at_ms: None,
                    countertrend_close_at_ms: None,
                    lifecycle_state: None,
                    cup_geometry: None,
                    opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                    catalogue_id: Some("CONT-BP".into()),
                    opportunity_identity_version: Some(1),
                    detector_version: Some("CONT-BP:v1".into()),
                    variant_id: Some("breakout-retest".into()),
                    parameters_sha256: Some(breakout_pullback_parameters_sha256),
                    parameters: Some(breakout_pullback_parameters),
                },
                insights::signals::StructureContinuationProjection {
                    detector_id: "CONT-H1H2-L1L2:v1".into(),
                    result: "match".into(),
                    direction: Some("bearish".into()),
                    timeframe_ms: 60_000,
                    availability: "available".into(),
                    market_stream_status: "continuous".into(),
                    volume_status: "complete".into(),
                    gap_count: 0,
                    rejected_out_of_order: 0,
                    restart_generation: 1,
                    observed_at_ms: Some(1_800_000_000_180),
                    boundary_level: Some(99.0),
                    breakout_at_ms: Some(1_800_000_000_180),
                    retest_at_ms: None,
                    atr_at_breakout: None,
                    retest_tolerance_atr: None,
                    expiry_at_ms: Some(1_800_000_720_000),
                    attempt_number: Some(2),
                    trend_swing_occurrence_at_ms: Some([1_000, 2_000, 3_000, 4_000]),
                    trend_swing_confirmation_at_ms: Some([2_000, 3_000, 4_000, 5_000]),
                    countertrend_close_at_ms: Some(1_800_000_000_120),
                    lifecycle_state: None,
                    cup_geometry: None,
                    opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                    catalogue_id: Some("CONT-H1H2-L1L2".into()),
                    opportunity_identity_version: Some(1),
                    detector_version: Some("CONT-H1H2-L1L2:v1".into()),
                    variant_id: Some("default".into()),
                    parameters_sha256: Some(h1h2_parameters_sha256),
                    parameters: Some(h1h2_parameters),
                },
                insights::signals::StructureContinuationProjection {
                    detector_id: "CLASS-CUP:v1".into(),
                    result: "match".into(),
                    direction: Some("bullish".into()),
                    timeframe_ms: 60_000,
                    availability: "available".into(),
                    market_stream_status: "continuous".into(),
                    volume_status: "complete".into(),
                    gap_count: 0,
                    rejected_out_of_order: 0,
                    restart_generation: 1,
                    observed_at_ms: Some(1_800_000_659_999),
                    boundary_level: Some(100.0),
                    breakout_at_ms: Some(1_800_000_659_999),
                    retest_at_ms: None,
                    atr_at_breakout: None,
                    retest_tolerance_atr: None,
                    expiry_at_ms: Some(1_800_002_340_000),
                    attempt_number: None,
                    trend_swing_occurrence_at_ms: None,
                    trend_swing_confirmation_at_ms: None,
                    countertrend_close_at_ms: None,
                    lifecycle_state: Some("confirmed".into()),
                    cup_geometry: Some(insights::signals::StructureCupGeometry {
                        pivots: Some(vec![
                            (1_800_000_000_000, 80.0),
                            (1_800_000_060_000, 100.0),
                            (1_800_000_120_000, 85.0),
                            (1_800_000_180_000, 90.0),
                            (1_800_000_240_000, 80.0),
                            (1_800_000_300_000, 92.0),
                            (1_800_000_360_000, 86.0),
                            (1_800_000_420_000, 100.0),
                            (1_800_000_480_000, 92.0),
                        ]),
                        pivot_detection_at_ms: Some(vec![
                            1_800_000_060_000,
                            1_800_000_120_000,
                            1_800_000_180_000,
                            1_800_000_240_000,
                            1_800_000_300_000,
                            1_800_000_360_000,
                            1_800_000_420_000,
                            1_800_000_480_000,
                            1_800_000_540_000,
                        ]),
                        pivot_confirmation_at_ms: Some(vec![
                            1_800_000_060_000,
                            1_800_000_120_000,
                            1_800_000_180_000,
                            1_800_000_240_000,
                            1_800_000_300_000,
                            1_800_000_360_000,
                            1_800_000_420_000,
                            1_800_000_480_000,
                            1_800_000_540_000,
                        ]),
                        rim_level: Some(100.0),
                        base_level: Some(80.0),
                        invalidation_level: Some(92.0),
                        target_level: Some(120.0),
                        occurred_at_ms: Some(1_800_000_480_000),
                        detected_at_ms: Some(1_800_000_540_000),
                        confirmed_at_ms: Some(1_800_000_659_999),
                        invalidated_at_ms: None,
                        expired_at_ms: None,
                        expiry_at_ms: Some(1_800_002_340_000),
                    }),
                    opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                    catalogue_id: Some("CLASS-CUP".into()),
                    opportunity_identity_version: Some(1),
                    detector_version: Some("CLASS-CUP:v1".into()),
                    variant_id: Some("default".into()),
                    parameters_sha256: Some(class_cup_parameters_sha256),
                    parameters: Some(class_cup_parameters),
                },
            ],
        };
        let identity = strategy::LiveStrategyEventIdentity::from_source_event_id("structure-test");

        let signal = strategy_signal_from_snapshot(&snapshot, &identity);

        assert_eq!(signal.candle_reversals.len(), 4);
        assert_eq!(signal.candle_reversals[0].detector_id, "REV-SFP:v1");
        assert_eq!(
            signal.candle_reversals[0].direction.as_deref(),
            Some("bullish")
        );
        let class_double = signal
            .candle_reversals
            .iter()
            .find(|projection| projection.detector_id == "CLASS-DOUBLE:v1")
            .expect("classical detector projection is retained");
        assert_eq!(class_double.catalogue_id.as_deref(), Some("CLASS-DOUBLE"));
        assert_eq!(
            class_double
                .pattern_geometry
                .as_ref()
                .and_then(|geometry| geometry.pivot_detection_at_ms.as_ref())
                .map(Vec::len),
            Some(4)
        );
        assert!(class_double.source_attribution(None, None).is_some());
        let class_triple = signal
            .candle_reversals
            .iter()
            .find(|projection| projection.detector_id == "CLASS-TRIPLE:v1")
            .expect("triple detector projection is retained");
        assert_eq!(class_triple.catalogue_id.as_deref(), Some("CLASS-TRIPLE"));
        assert_eq!(
            class_triple
                .parameters
                .as_ref()
                .map(|parameters| parameters.len()),
            Some(11)
        );
        let triple_geometry = class_triple.pattern_geometry.as_ref().unwrap();
        assert_eq!(triple_geometry.pivots.as_ref().map(Vec::len), Some(6));
        assert_eq!(triple_geometry.invalidation_anchor_index, Some(3));
        assert_eq!(triple_geometry.invalidation_level, Some(101.0));
        assert_eq!(triple_geometry.target_level, Some(82.5));
        let triple_attribution = class_triple
            .source_attribution(None, None)
            .expect("triple source identity and geometry survive Strategy conversion");
        assert_eq!(triple_attribution.catalogue_id, "CLASS-TRIPLE");
        assert_eq!(triple_attribution.detector_id, "CLASS-TRIPLE:v1");
        assert_eq!(triple_attribution.detector_version, "CLASS-TRIPLE:v1");
        assert_eq!(triple_attribution.variant_id, "default");
        assert!(triple_attribution.has_verified_parameters());
        assert!(triple_attribution.is_valid());
        let harmonic = signal
            .candle_reversals
            .iter()
            .find(|projection| projection.detector_id == "HARM-ABCD:v1")
            .expect("HARM geometry and exact source identity survive projection");
        assert_eq!(harmonic.catalogue_id.as_deref(), Some("HARM-ABCD"));
        assert_eq!(harmonic.variant_id.as_deref(), Some("default"));
        let harmonic_geometry = harmonic.pattern_geometry.as_ref().unwrap();
        let harmonic_measurements = harmonic_geometry.harmonic_geometry.as_ref().unwrap();
        assert_eq!(
            harmonic_measurements.measured_ratios.get("bc_ab"),
            Some(&0.5)
        );
        assert_eq!(
            harmonic_measurements.measured_ratios.get("cd_ab"),
            Some(&1.0)
        );
        assert_eq!(harmonic_measurements.completion_zone_lower, Some(84.5));
        assert_eq!(harmonic_measurements.completion_zone_upper, Some(85.5));
        let harmonic_attribution = harmonic
            .source_attribution(None, None)
            .expect("HARM source contract validates without reconstructing its geometry");
        assert_eq!(harmonic_attribution.detector_version, "HARM-ABCD:v1");
        assert_eq!(
            harmonic_attribution.opportunity_cluster_id,
            "op1-2123456789abcdef0123456789abcdef"
        );
        assert!(harmonic_attribution.has_verified_parameters());
        assert!(harmonic_attribution.is_valid());
        assert_eq!(signal.candle_reversals[0].timeframe_ms, 60_000);
        assert_eq!(signal.candle_reversals[0].availability, "available");
        assert_eq!(
            signal.candle_reversals[0].market_stream_status,
            "continuous"
        );
        assert_eq!(signal.candle_reversals[0].gap_count, 2);
        assert_eq!(signal.candle_reversals[0].rejected_out_of_order, 1);
        assert_eq!(signal.candle_reversals[0].restart_generation, 3);
        assert_eq!(class_double.detector_id, "CLASS-DOUBLE:v1");
        assert_eq!(class_double.catalogue_id.as_deref(), Some("CLASS-DOUBLE"));
        let geometry = class_double.pattern_geometry.as_ref().unwrap();
        assert_eq!(geometry.detector_id, "CLASS-DOUBLE:v1");
        assert_eq!(geometry.observed_at_ms, Some(1_800_000_359_000));
        assert_eq!(geometry.invalidation_anchor_index, Some(3));
        assert_eq!(geometry.invalidation_level, Some(100.1));
        assert_eq!(geometry.pivots.as_ref().unwrap().len(), 4);
        assert_eq!(
            geometry.pivot_detection_at_ms.as_ref().unwrap(),
            &[
                1_800_000_060_000,
                1_800_000_120_000,
                1_800_000_180_000,
                1_800_000_240_000
            ]
        );
        assert_eq!(
            geometry.pivot_confirmation_at_ms.as_ref().unwrap(),
            &[
                1_800_000_060_000,
                1_800_000_120_000,
                1_800_000_180_000,
                1_800_000_240_000
            ]
        );
        assert_eq!(
            signal.candle_reversals[0].observed_at_ms,
            Some(1_800_000_000_123)
        );
        assert_eq!(signal.candle_reversals[0].level, Some(100.0));
        assert_eq!(signal.candle_reversals[0].sweep_extreme, Some(101.0));
        assert_eq!(signal.candle_reversals[0].target_level, Some(105.0));
        assert_eq!(signal.candle_reversals[0].atr_at_sweep, Some(2.0));
        assert_eq!(signal.candle_reversals[0].penetration_atr, Some(0.2));
        assert_eq!(
            signal.candle_reversals[0].occurred_at_ms,
            Some(1_800_000_000_000)
        );
        assert_eq!(
            signal.candle_reversals[0].detected_at_ms,
            Some(1_800_000_000_020)
        );
        assert_eq!(
            signal.candle_reversals[0].confirmed_at_ms,
            Some(1_800_000_000_100)
        );
        assert_eq!(
            signal.candle_reversals[0].expiry_at_ms,
            Some(1_800_000_000_700)
        );
        assert_eq!(signal.candle_reversals[0].confirmation_bars, Some(2));
        let terminal = signal.candle_reversals[0]
            .terminal_disposition
            .as_ref()
            .unwrap();
        assert_eq!(terminal.detector_id, "REV-SFP:v1");
        assert_eq!(terminal.opportunity_cluster_id, "op1-test-fixture-01");
        assert_eq!(terminal.source_time_ms, 1_800_000_000_456);
        assert_eq!(terminal.event_epoch, 17);
        assert_eq!(terminal.cursor, 932);
        assert!(
            signal.candle_reversals[0]
                .source_attribution(Some("range"), Some(60))
                .is_none()
        );
        let terminal_wire = serde_json::to_value(terminal).unwrap();
        assert_eq!(terminal_wire["reason"], "invalidated");
        assert_eq!(terminal_wire["sourceTimeMs"], 1_800_000_000_456u64);
        assert_eq!(terminal_wire["eventEpoch"], 17);
        assert_eq!(terminal_wire["cursor"], 932);
        assert_eq!(
            signal.candle_reversals[0].opportunity_cluster_id.as_deref(),
            Some("op1-test-fixture-01")
        );
        assert_eq!(
            signal.candle_reversals[0].catalogue_id.as_deref(),
            Some("REV-SFP")
        );
        assert_eq!(
            signal.candle_reversals[0].opportunity_identity_version,
            Some(1)
        );
        assert_eq!(
            signal.candle_reversals[0].detector_version.as_deref(),
            Some("REV-SFP:v1")
        );
        assert_eq!(
            signal.candle_reversals[0].variant_id.as_deref(),
            Some("REV-SFP")
        );
        assert_eq!(
            signal.candle_reversals[0].parameters_sha256.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            signal.candle_reversals[0].parameters.as_ref().unwrap()["lookback_bars"],
            20.0
        );
        assert_eq!(signal.continuations.len(), 4);
        assert_eq!(signal.continuations[0].detector_id, "trend_pullback_v1");
        assert_eq!(
            signal.continuations[0].direction.as_deref(),
            Some("bearish")
        );
        assert_eq!(signal.continuations[0].timeframe_ms, 300_000);
        assert_eq!(signal.continuations[0].availability, "warming_up");
        assert_eq!(signal.continuations[0].market_stream_status, "restarted");
        assert_eq!(signal.continuations[0].gap_count, 4);
        assert_eq!(signal.continuations[0].rejected_out_of_order, 2);
        assert_eq!(signal.continuations[0].restart_generation, 5);
        assert_eq!(signal.continuations[0].observed_at_ms, None);
        assert_eq!(signal.continuations[1].detector_id, "CONT-BP:v1");
        assert_eq!(signal.continuations[1].boundary_level, Some(100.0));
        assert_eq!(
            signal.continuations[1].breakout_at_ms,
            Some(1_800_000_000_020)
        );
        assert_eq!(
            signal.continuations[1].retest_at_ms,
            Some(1_800_000_000_100)
        );
        let breakout_pullback_attribution = signal.continuations[1]
            .source_attribution(Some("range"), Some(300))
            .expect("durable CONT-BP source identity projects to exact Strategy attribution");
        assert_eq!(breakout_pullback_attribution.catalogue_id, "CONT-BP");
        let breakout_context = breakout_pullback_attribution.context.unwrap();
        assert_eq!(breakout_context.level, Some(100.0));
        assert_eq!(breakout_context.atr_at_structure, Some(2.0));
        assert_eq!(breakout_context.retest_tolerance_atr, Some(0.25));
        assert_eq!(breakout_context.occurred_at_ms, Some(1_800_000_000_020));
        assert_eq!(breakout_context.confirmed_at_ms, Some(1_800_000_000_100));
        let h1h2_attribution = signal.continuations[2]
            .source_attribution(Some("trend"), Some(60))
            .expect("exact source H1/H2 identity preserves the attempt and trend pivots");
        assert_eq!(h1h2_attribution.catalogue_id, "CONT-H1H2-L1L2");
        let h1h2_context = h1h2_attribution.context.unwrap();
        assert_eq!(h1h2_context.attempt_number, Some(2));
        assert_eq!(
            h1h2_context.trend_swing_occurrence_at_ms,
            Some([1_000, 2_000, 3_000, 4_000])
        );
        assert_eq!(
            h1h2_context.trend_swing_confirmation_at_ms,
            Some([2_000, 3_000, 4_000, 5_000])
        );
        assert_eq!(
            h1h2_context.countertrend_close_at_ms,
            Some(1_800_000_000_120)
        );
        let class_cup = &signal.continuations[3];
        assert_eq!(class_cup.detector_id, "CLASS-CUP:v1");
        assert_eq!(class_cup.lifecycle_state.as_deref(), Some("confirmed"));
        assert_eq!(
            class_cup
                .cup_geometry
                .as_ref()
                .unwrap()
                .pivots
                .as_ref()
                .unwrap()
                .len(),
            9
        );
        assert_eq!(
            class_cup.cup_geometry.as_ref().unwrap().invalidation_level,
            Some(92.0)
        );
        assert_eq!(
            class_cup
                .cup_geometry
                .as_ref()
                .unwrap()
                .pivot_confirmation_at_ms
                .as_ref()
                .unwrap()
                .len(),
            9
        );
        assert!(
            class_cup
                .source_attribution(Some("trend"), Some(60))
                .is_some()
        );
        let serialized = serde_json::to_value(&signal).unwrap();
        assert!(serialized.get("structure_attribution").is_none());
        assert!(serialized.get("opportunity_cluster").is_none());
    }

    #[test]
    fn legacy_signal_snapshot_defaults_structure_projection_to_empty() {
        let legacy: SignalSnapshot = serde_json::from_value(serde_json::json!({
            "symbol": "BTC-USDT",
            "timestamp": 1_800_000_000_000_u64,
            "direction": "neutral",
            "score": 0.0,
            "strength": 0.0,
            "components": {},
            "reasons": [],
            "stale": false
        }))
        .unwrap();

        assert!(legacy.candle_reversals.is_empty());
        assert!(legacy.continuations.is_empty());
    }

    #[derive(Clone)]
    struct LocalCompressedInsightsStream {
        runtime: Arc<SignalRuntime>,
        subscribed: Arc<tokio::sync::Notify>,
    }

    #[rsocket_rust::async_trait]
    impl RSocket for LocalCompressedInsightsStream {
        async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn request_response(&self, _: Payload) -> anyhow::Result<Option<Payload>> {
            anyhow::bail!("Insights fixture only exposes its production strategy stream")
        }

        fn request_stream(
            &self,
            request: Payload,
        ) -> Pin<Box<dyn Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
            let route = request
                .data()
                .and_then(|data| std::str::from_utf8(data.as_ref()).ok())
                .unwrap_or_default();
            if route != "strategy-signals:live:zlib-v1" {
                return Box::pin(stream::once(async {
                    Err(anyhow::anyhow!("unsupported Insights fixture stream"))
                }));
            }
            self.subscribed.notify_one();
            let receiver = self.runtime.compressed_strategy_signal_events.subscribe();
            Box::pin(stream::unfold(receiver, |mut receiver| async move {
                loop {
                    match receiver.recv().await {
                        Ok(bytes) => {
                            let payload = Payload::builder().set_data(bytes).build();
                            break Some((Ok(payload), receiver));
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break None,
                    }
                }
            }))
        }

        fn request_channel(
            &self,
            _: Flux<anyhow::Result<Payload>>,
        ) -> Flux<anyhow::Result<Payload>> {
            Box::pin(stream::empty())
        }
    }

    #[derive(Clone)]
    struct LocalAutoTraderDecisionSocket(auto_trader::auto_trader::AutoTraderSocketApi);

    #[derive(Default)]
    struct LocalTaskGuard {
        tasks: Vec<tokio::task::JoinHandle<()>>,
    }

    impl LocalTaskGuard {
        async fn shutdown(mut self) {
            for task in &self.tasks {
                task.abort();
            }
            for task in self.tasks.drain(..) {
                let _ = task.await;
            }
        }
    }

    impl Drop for LocalTaskGuard {
        fn drop(&mut self) {
            for task in &self.tasks {
                task.abort();
            }
        }
    }

    #[rsocket_rust::async_trait]
    impl RSocket for LocalAutoTraderDecisionSocket {
        async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
            let data = request
                .data()
                .ok_or_else(|| anyhow::anyhow!("request data missing"))?;
            let request: strategy::LiveStrategySocketRequest =
                serde_json::from_slice(data.as_ref())?;
            let response = match request {
                strategy::LiveStrategySocketRequest::ReportDecision(report) => {
                    match self.0.report_decision(report).await {
                        Ok(status) if (200..300).contains(&status) => {
                            strategy::LiveStrategySocketResponse::DecisionAccepted {
                                status,
                                detail: None,
                            }
                        }
                        Ok(status) => strategy::LiveStrategySocketResponse::Rejected {
                            status,
                            detail: "AutoTrader rejected the worker decision".into(),
                        },
                        Err((status, detail)) => {
                            strategy::LiveStrategySocketResponse::Rejected { status, detail }
                        }
                    }
                }
                _ => strategy::LiveStrategySocketResponse::Rejected {
                    status: 400,
                    detail: "unexpected worker socket operation".into(),
                },
            };
            Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ))
        }

        fn request_stream(
            &self,
            _: Payload,
        ) -> Pin<Box<dyn Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
            Box::pin(stream::empty())
        }

        fn request_channel(
            &self,
            _: Flux<anyhow::Result<Payload>>,
        ) -> Flux<anyhow::Result<Payload>> {
            Box::pin(stream::empty())
        }
    }

    async fn local_rsocket_address() -> anyhow::Result<std::net::SocketAddr> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        Ok(listener.local_addr()?)
    }

    async fn ingest_controlled_raw_event(
        runtime: &Arc<SignalRuntime>,
        raw_event: &[u8],
    ) -> anyhow::Result<String> {
        let request = decode_signal_event(raw_event).context("raw SBE event failed to decode")?;
        let source_event_id = stable_signal_source_event_id(&request.symbol, &request.event);
        ingest_signal_event(axum::extract::State(Arc::clone(runtime)), Json(request))
            .await
            .map_err(|(status, detail)| {
                anyhow::anyhow!("Insights rejected raw event ({status}): {detail}")
            })?;
        Ok(source_event_id)
    }

    fn benchmark_event(index: usize) -> Vec<u8> {
        let timestamp = INGEST_BENCHMARK_START_MS + index as u64 * INGEST_BENCHMARK_STEP_MS;
        raw_price_event(timestamp, 100.0 + index as f64 * 0.01)
    }

    #[test]
    fn live_market_cache_does_not_regress_on_late_or_equal_books() {
        let cache = DashMap::new();
        let market = |timestamp, bid| CachedMarket {
            timestamp,
            best_bid: bid,
            best_ask: bid + 0.2,
            bid_levels: [(bid, 1.0); 7],
            ask_levels: [(bid + 0.2, 1.0); 7],
        };
        assert!(update_market_cache_if_newer(&cache, "BTC-USDT", market(20_000, 100.0)).is_ok());
        assert_eq!(
            update_market_cache_if_newer(&cache, "BTC-USDT", market(10_000, 90.0)),
            Err(20_000)
        );
        assert_eq!(
            update_market_cache_if_newer(&cache, "BTC-USDT", market(20_000, 105.0)),
            Err(20_000)
        );
        assert!(update_market_cache_if_newer(&cache, "BTC-USDT", market(21_000, 101.0)).is_ok());

        let current = cache.get("BTC-USDT").unwrap();
        assert_eq!(current.timestamp, 21_000);
        assert_eq!(current.best_bid, 101.0);
    }

    fn raw_price_event(timestamp_ms: u64, price: f64) -> Vec<u8> {
        raw_price_event_for_symbol("BTC-USDT", timestamp_ms, price)
    }

    fn raw_price_event_for_symbol(symbol_name: &str, timestamp_ms: u64, price: f64) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(56);
        bytes.extend_from_slice(&48_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&9_u16.to_le_bytes());
        let mut symbol = [b' '; 32];
        let symbol_bytes = symbol_name.as_bytes();
        assert!(symbol_bytes.len() <= symbol.len());
        symbol[..symbol_bytes.len()].copy_from_slice(symbol_bytes);
        bytes.extend_from_slice(&symbol);
        bytes.extend_from_slice(&price.to_le_bytes());
        bytes.extend_from_slice(&timestamp_ms.to_le_bytes());
        bytes
    }

    fn raw_trade_event_for_symbol(
        symbol_name: &str,
        timestamp_ms: u64,
        price: f64,
        size: f64,
        is_buy: bool,
    ) -> Vec<u8> {
        let mut bytes = vec![0_u8; 97];
        bytes[2..4].copy_from_slice(&3_u16.to_le_bytes());
        let mut symbol = [b' '; 32];
        let symbol_bytes = symbol_name.as_bytes();
        assert!(symbol_bytes.len() <= symbol.len());
        symbol[..symbol_bytes.len()].copy_from_slice(symbol_bytes);
        bytes[8..40].copy_from_slice(&symbol);
        bytes[72..80].copy_from_slice(&timestamp_ms.to_le_bytes());
        bytes[80..88].copy_from_slice(&price.to_le_bytes());
        bytes[88..96].copy_from_slice(&size.to_le_bytes());
        bytes[96] = u8::from(is_buy);
        bytes
    }

    fn raw_book_event_for_symbol(symbol_name: &str, timestamp_ms: u64, mid: f64) -> Vec<u8> {
        raw_book_event_for_symbol_with_top_bid_size(symbol_name, timestamp_ms, mid, 100.0)
    }

    fn raw_book_event_for_symbol_with_top_bid_size(
        symbol_name: &str,
        timestamp_ms: u64,
        mid: f64,
        top_bid_size: f64,
    ) -> Vec<u8> {
        let mut bytes = vec![0_u8; 272];
        bytes[2..4].copy_from_slice(&2_u16.to_le_bytes());
        let mut symbol = [b' '; 32];
        let symbol_bytes = symbol_name.as_bytes();
        assert!(symbol_bytes.len() <= symbol.len());
        symbol[..symbol_bytes.len()].copy_from_slice(symbol_bytes);
        bytes[8..40].copy_from_slice(&symbol);
        bytes[40..48].copy_from_slice(&timestamp_ms.to_le_bytes());
        for index in 0..7 {
            let offset = 48 + index * 16;
            let bid = mid - 0.01 - index as f64 * 0.01;
            bytes[offset..offset + 8].copy_from_slice(&bid.to_le_bytes());
            let bid_size = if index == 0 { top_bid_size } else { 100.0 };
            bytes[offset + 8..offset + 16].copy_from_slice(&bid_size.to_le_bytes());
            let offset = 160 + index * 16;
            let ask = mid + 0.01 + index as f64 * 0.01;
            bytes[offset..offset + 8].copy_from_slice(&ask.to_le_bytes());
            bytes[offset + 8..offset + 16].copy_from_slice(&10.0_f64.to_le_bytes());
        }
        bytes
    }

    fn executable_book_market(timestamp_ms: u64, mid: f64) -> serde_json::Value {
        let bids = (0..7)
            .map(|index| (mid - 0.01 - index as f64 * 0.01, 100.0))
            .collect::<Vec<_>>();
        let asks = (0..7)
            .map(|index| (mid + 0.01 + index as f64 * 0.01, 10.0))
            .collect::<Vec<_>>();
        market_value(timestamp_ms, bids[0].0, asks[0].0, &bids, &asks)
            .expect("deterministic executable quote fixture is valid")
    }

    fn qualifying_cached_strategy_update(
        runtime: &SignalRuntime,
        symbol: &str,
        measured_event_ids: &[String],
    ) -> Option<serde_json::Value> {
        let encoded = runtime.latest_strategy_signal_updates.get(symbol)?;
        let update: serde_json::Value = serde_json::from_slice(encoded.value()).ok()?;
        let event_id = update["event_id"].as_str()?;
        if event_id.is_empty()
            || !measured_event_ids
                .iter()
                .any(|expected| expected == event_id)
        {
            return None;
        }
        let signal = &update["signal"];
        let timestamp = signal["timestamp"].as_u64()?;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis() as u64;
        let positive_finite = |field: &str| {
            signal["components"][field]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 0.0)
        };
        (timestamp <= now_ms
            && now_ms.saturating_sub(timestamp) <= 5_000
            && positive_finite("trade_flow_imbalance")
            && positive_finite("book_imbalance"))
        .then_some(update)
    }

    async fn wait_for_qualifying_cached_strategy_update(
        runtime: &SignalRuntime,
        symbol: &str,
        measured_event_ids: &[String],
    ) -> anyhow::Result<serde_json::Value> {
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Some(update) =
                    qualifying_cached_strategy_update(runtime, symbol, measured_event_ids)
                {
                    return Ok(update);
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .context("no fresh enriched measured raw-market update appeared within one second")?
    }

    #[test]
    fn source_event_identity_is_versioned_stable_and_content_addressed() {
        let first = raw_price_event(42, 100.0);
        let exact_retry = first.clone();
        let same_time_different_payload = raw_price_event(42, 100.25);
        let first_request = decode_signal_event(&first).unwrap();
        let retry_request = decode_signal_event(&exact_retry).unwrap();
        let changed_request = decode_signal_event(&same_time_different_payload).unwrap();

        let first_id = stable_signal_source_event_id(&first_request.symbol, &first_request.event);
        let retry_id = stable_signal_source_event_id(&retry_request.symbol, &retry_request.event);
        let changed_id =
            stable_signal_source_event_id(&changed_request.symbol, &changed_request.event);

        assert_eq!(first_id, retry_id);
        assert_ne!(first_id, changed_id);
        assert!(first_id.starts_with("insights-event:v1:sha256:"));
        assert!(first_id.len() > "insights-event:v1:sha256:".len());
    }

    #[test]
    fn normalized_event_identity_is_stable_and_a_new_event_time_resets_identity() {
        let event = SignalFeedEvent::Price {
            timestamp: 42,
            price: 100.0,
        };
        let original = stable_signal_source_event_id("BTC-USDT", &event);
        assert_ne!(
            original,
            stable_signal_source_event_id(
                "BTC-USDT",
                &SignalFeedEvent::Price {
                    timestamp: 43,
                    price: 100.0,
                },
            )
        );
    }

    fn benchmark_input_hash() -> String {
        // FNV-1a keeps this fixture hash stable across Rust versions and hosts.
        let mut hash = 0xcbf29ce484222325_u64;
        let mut add = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        };
        add(b"insights-raw-price-to-strategy-signal-v1");
        add(&(INGEST_BENCHMARK_WARMUP_EVENTS as u64).to_le_bytes());
        add(&(INGEST_BENCHMARK_SAMPLES as u64).to_le_bytes());
        add(&INGEST_BENCHMARK_START_MS.to_le_bytes());
        add(&INGEST_BENCHMARK_STEP_MS.to_le_bytes());
        for index in 0..INGEST_BENCHMARK_WARMUP_EVENTS + INGEST_BENCHMARK_SAMPLES {
            add(&benchmark_event(index));
        }
        format!("fnv1a64:{hash:016x}")
    }

    fn benchmark_runtime() -> (
        Arc<SignalRuntime>,
        tokio::sync::mpsc::Receiver<Vec<StoredSignalRecord>>,
    ) {
        let (research_record_sender, research_records) = tokio::sync::mpsc::channel(256);
        let (signal_event_sender, _) = tokio::sync::mpsc::channel(1);
        let (news_tx, news) = tokio::sync::watch::channel(Arc::new(NewsFeedSnapshot::default()));
        drop(news_tx);
        let (enriched_market_events, _) = broadcast::channel(256);
        let (strategy_signal_events, _) = broadcast::channel(256);
        let (compressed_strategy_signal_events, _) = broadcast::channel(256);
        let (strategy_maintenance_events, _) = broadcast::channel(16);
        let (legacy_strategy_signal_events, _) = broadcast::channel(256);
        (
            Arc::new(SignalRuntime {
                signal_process_started_at_ms: now_ms(),
                signal_store: None,
                active_symbols: DashMap::new(),
                symbol_admission_gate: Mutex::new(()),
                max_active_symbols: 4,
                symbol_idle_ttl_ms: 60_000,
                engines: DashMap::new(),
                structure_identity_checkpoint_loaded: DashMap::new(),
                structure_identity_checkpoint_acks: DashMap::new(),
                research_record_sender,
                signal_event_sender,
                signal_event_shards: Arc::new(std::sync::RwLock::new(Vec::new())),
                market_cache: Arc::new(DashMap::new()),
                news,
                news_learning: Mutex::new(NewsLearning::default()),
                snapshot_diagnostic_at: DashMap::new(),
                latest_prices: DashMap::new(),
                rolling_volatility: DashMap::new(),
                enriched_market_events,
                strategy_signal_events,
                compressed_strategy_signal_events,
                strategy_maintenance_events,
                legacy_strategy_signal_events,
                latest_strategy_signal_updates: Arc::new(DashMap::new()),
                latest_compressed_strategy_signal_updates: Arc::new(DashMap::new()),
            }),
            research_records,
        )
    }

    fn exact_percentile(sorted_ns: &[u128], percentile_basis_points: usize) -> u128 {
        let rank = sorted_ns
            .len()
            .saturating_mul(percentile_basis_points)
            .div_ceil(10_000)
            .max(1);
        sorted_ns[rank.saturating_sub(1)]
    }

    fn timing_distribution_ms(samples: &[f64]) -> serde_json::Value {
        assert!(!samples.is_empty(), "timing distribution needs samples");
        assert!(
            samples
                .iter()
                .all(|sample| sample.is_finite() && *sample >= 0.0)
        );
        let mut sorted = samples.to_vec();
        sorted.sort_by(f64::total_cmp);
        let percentile = |basis_points: usize| {
            let rank = sorted
                .len()
                .saturating_mul(basis_points)
                .div_ceil(10_000)
                .max(1);
            sorted[rank.saturating_sub(1)]
        };
        serde_json::json!({
            "sample_count": sorted.len(),
            "p50_ms": percentile(5_000),
            "p95_ms": percentile(9_500),
            "p99_ms": percentile(9_900),
            "p999_ms": percentile(9_990),
        })
    }

    fn sample() -> ScoutScoutRegistration {
        serde_json::from_value(serde_json::json!({
            "decision_id":"decision-1", "symbol":"BTC-USDT", "timestamp":1000,
            "direction":"bullish", "entry_price":100.0, "strategy":"trend_following",
            "exit_scenario":"strategy", "stop_loss_percent":1.0, "take_profit_percent":2.0,
            "profit_protection_activation_percent":0.5, "profit_protection_giveback_percent":0.2,
            "profit_protection_minimum_lock_percent":0.1,
            "trailing_activation_percent":0.8, "trailing_distance_percent":0.3,
            "breakeven_activation_percent":0.5
        }))
        .unwrap()
    }

    #[test]
    fn market_levels_filters_invalid_prices_and_sizes() {
        let encoded = encode_market_levels(&[
            (100.0, 2.0),
            (0.0, 1.0),
            (-1.0, 1.0),
            (101.0, 0.0),
            (102.0, f64::INFINITY),
            (f64::NAN, 1.0),
        ]);
        assert_eq!(encoded, vec![serde_json::json!({"price":100.0,"size":2.0})]);
    }

    #[test]
    fn market_value_requires_a_valid_ordered_quote_and_keeps_valid_levels() {
        assert!(market_value(1, 0.0, 1.0, &[], &[]).is_none());
        assert!(market_value(1, 2.0, 1.0, &[], &[]).is_none());
        assert!(market_value(1, f64::NAN, 2.0, &[], &[]).is_none());
        let value = market_value(42, 99.0, 100.0, &[(99.0, 1.0)], &[(100.0, 2.0)]).unwrap();
        assert_eq!(value["updated_at_ms"], 42);
        assert_eq!(
            value["bids"][0],
            serde_json::json!({"price":99.0,"size":1.0})
        );
        assert_eq!(
            value["asks"][0],
            serde_json::json!({"price":100.0,"size":2.0})
        );
    }

    #[tokio::test]
    async fn raw_market_ingress_to_strategy_signal_benchmark_fixture() {
        let (runtime, _research_records) = benchmark_runtime();
        let mut published = runtime.strategy_signal_events.subscribe();
        let mut elapsed_ns = Vec::with_capacity(INGEST_BENCHMARK_SAMPLES);
        let mut raw_observations = Vec::with_capacity(INGEST_BENCHMARK_SAMPLES);
        let input_hash = benchmark_input_hash();

        // The directional feature requires a 60-second return window. Prime
        // that state through the same raw decoder and production handler, but
        // exclude warm-up events and their possible publications from timing.
        for index in 0..INGEST_BENCHMARK_WARMUP_EVENTS {
            let request = decode_signal_event(&benchmark_event(index))
                .expect("deterministic warm-up event decodes through production codec");
            let result =
                ingest_signal_event(axum::extract::State(Arc::clone(&runtime)), Json(request))
                    .await;
            assert!(
                result.is_ok(),
                "production ingress should accept warm-up event"
            );
        }
        while published.try_recv().is_ok() {}

        let workload_started = Instant::now();
        for index in INGEST_BENCHMARK_WARMUP_EVENTS
            ..INGEST_BENCHMARK_WARMUP_EVENTS + INGEST_BENCHMARK_SAMPLES
        {
            let raw_event = benchmark_event(index);
            let timestamp = INGEST_BENCHMARK_START_MS + index as u64 * INGEST_BENCHMARK_STEP_MS;
            // The measured path begins with the real feed codec payload and uses
            // the production decoder, ingestion/evaluation handler and publisher.
            let ingress_started = Instant::now();
            let mut request = decode_signal_event(&raw_event)
                .expect("deterministic raw market event decodes through production codec");
            let source_event_id = stable_signal_source_event_id(&request.symbol, &request.event);
            let observation_receiver = observe_raw_market_ingress_once(source_event_id.clone());
            request.queued_at = Some(Instant::now());
            let result =
                ingest_signal_event(axum::extract::State(Arc::clone(&runtime)), Json(request))
                    .await;
            assert!(
                result.is_ok(),
                "production market ingress should accept fixture event"
            );
            let raw_market_to_signal_ms = ingress_started.elapsed().as_secs_f64() * 1_000.0;
            let mut observation = observation_receiver
                .await
                .expect("production raw-ingress boundary reports matching source event");
            assert_eq!(observation.source_event_id, source_event_id);
            assert_eq!(observation.event_kind, "price");
            assert_eq!(observation.event_timestamp_ms, timestamp);
            assert!(observation.ingest_succeeded);
            assert!(observation.live_snapshot_eligible);
            assert!(observation.snapshot_generated);
            assert!(observation.strategy_update_published);
            assert!(
                observation
                    .strategy_update_encoding_ms
                    .is_some_and(|elapsed| elapsed.is_finite() && elapsed >= 0.0)
            );
            assert!(
                observation
                    .raw_ingress_ms
                    .is_some_and(|elapsed| elapsed.is_finite() && elapsed >= 0.0)
            );
            assert!(observation.handler_processing_ms.is_finite());
            let update = published.recv();
            let update = tokio::time::timeout(Duration::from_secs(1), update)
                .await
                .expect("production signal publication should complete within one second")
                .expect("accepted raw price event publishes a strategy signal update");
            let value: serde_json::Value = serde_json::from_slice(&update).unwrap();
            assert!(
                value["event_id"]
                    .as_str()
                    .is_some_and(|event_id| event_id.starts_with("insights-event:v1:sha256:"))
            );
            let source_event_id = value["event_id"].as_str().unwrap();
            assert_eq!(source_event_id, observation.source_event_id);
            let worker_identity =
                strategy::LiveStrategyEventIdentity::from_source_event_id(source_event_id);
            assert_eq!(
                value["signal"]["strategy_decision"]["live_worker_event_id"],
                worker_identity.event_id
            );
            assert_eq!(
                value["signal"]["strategy_decision"]["live_worker_event_identity_version"],
                worker_identity.schema_version
            );
            assert!(value["signal"]["strategy_decision"]["live_worker_episode_id"].is_null());
            assert_eq!(value["signal"]["timestamp"], timestamp);
            assert!(!value["signal"].is_null());
            observation.raw_market_to_signal_ms = Some(raw_market_to_signal_ms);
            elapsed_ns.push((raw_market_to_signal_ms * 1_000_000.0) as u128);
            raw_observations.push(observation);
        }

        let workload_elapsed = workload_started.elapsed();
        elapsed_ns.sort_unstable();
        let signals_per_second = elapsed_ns.len() as f64 / workload_elapsed.as_secs_f64();
        let raw_ingress_ms = raw_observations
            .iter()
            .map(|observation| observation.raw_ingress_ms.unwrap())
            .collect::<Vec<_>>();
        let raw_market_to_signal_ms = raw_observations
            .iter()
            .map(|observation| observation.raw_market_to_signal_ms.unwrap())
            .collect::<Vec<_>>();
        let engine_lock_wait_ms = raw_observations
            .iter()
            .map(|observation| observation.engine_lock_wait_ms)
            .collect::<Vec<_>>();
        let engine_work_ms = raw_observations
            .iter()
            .map(|observation| observation.engine_work_ms)
            .collect::<Vec<_>>();
        let snapshot_compute_ms = raw_observations
            .iter()
            .map(|observation| observation.snapshot_compute_ms)
            .collect::<Vec<_>>();
        let strategy_update_encoding_ms = raw_observations
            .iter()
            .map(|observation| observation.strategy_update_encoding_ms.unwrap())
            .collect::<Vec<_>>();
        let eligibility_count = raw_observations
            .iter()
            .filter(|observation| observation.live_snapshot_eligible)
            .count();
        let successful_ingress_count = raw_observations
            .iter()
            .filter(|observation| observation.ingest_succeeded)
            .count();
        let published_signal_count = raw_observations
            .iter()
            .filter(|observation| observation.strategy_update_published)
            .count();
        let stage_distributions = serde_json::json!({
            "raw_market_ingress": timing_distribution_ms(&raw_market_to_signal_ms),
            "queued_handler_ingress": timing_distribution_ms(&raw_ingress_ms),
            "engine_lock_wait": timing_distribution_ms(&engine_lock_wait_ms),
            "engine_work": timing_distribution_ms(&engine_work_ms),
            "snapshot_compute": timing_distribution_ms(&snapshot_compute_ms),
            "strategy_update_encode_compress": timing_distribution_ms(&strategy_update_encoding_ms),
        });
        println!(
            "INSIGHTS_RAW_INGRESS_BENCHMARK {{\"input_config_hash\":\"{input_hash}\",\"warmup_event_count\":{},\"event_count\":{},\"successful_ingress_count\":{},\"eligible_event_count\":{},\"published_signal_count\":{},\"elapsed_ms\":{},\"signals_per_second\":{},\"p50_ns\":{},\"p95_ns\":{},\"p99_ns\":{},\"p99_9_ns\":{},\"stage_distributions_ms\":{},\"stage_distribution_semantics\":\"engine_work contains snapshot_compute; raw_market_ingress spans decode through publish; queued_handler_ingress starts after decode\",\"raw_event_observations\":{},\"scope\":\"raw market decode + feature evaluation + local StrategyMarketSignal update publication; raw percentiles use source-event-ID-bound elapsed through handler return\",\"excludes\":\"downstream AutoTrader risk/order-ready, exchange submission, acknowledgement and fills\"}}",
            INGEST_BENCHMARK_WARMUP_EVENTS,
            raw_observations.len(),
            successful_ingress_count,
            eligibility_count,
            published_signal_count,
            workload_elapsed.as_secs_f64() * 1_000.0,
            signals_per_second,
            exact_percentile(&elapsed_ns, 5_000),
            exact_percentile(&elapsed_ns, 9_500),
            exact_percentile(&elapsed_ns, 9_900),
            exact_percentile(&elapsed_ns, 9_990),
            stage_distributions,
            serde_json::to_string(&raw_observations)
                .expect("raw ingress benchmark observations serialize"),
        );
        assert_eq!(elapsed_ns.len(), INGEST_BENCHMARK_SAMPLES);
        assert_eq!(successful_ingress_count, INGEST_BENCHMARK_SAMPLES);
        assert_eq!(eligibility_count, INGEST_BENCHMARK_SAMPLES);
        assert_eq!(published_signal_count, INGEST_BENCHMARK_SAMPLES);
        assert_eq!(benchmark_input_hash(), input_hash);
    }

    #[tokio::test]
    async fn controlled_raw_market_events_reach_live_worker_and_autotrader_classifier()
    -> anyhow::Result<()> {
        const VIRTUAL_START_MS: u64 = 1_800_000_000_000;
        const SYMBOLS: [&str; 3] = ["BTC-USDT", "ETH-USDT", "SOL-USDT"];
        const ALL_SYMBOLS: [&str; 4] = ["BTC-USDT", "ETH-USDT", "SOL-USDT", "XRP-USDT"];
        // Test the catalog maximum without relaxing Strategy parameters.
        let threshold = (100.02_f64 / 100.0 - 1.0) * 100.0;
        let virtual_now_ms = Arc::new(AtomicU64::new(VIRTUAL_START_MS - 90_000));
        let worker_clock_value = Arc::clone(&virtual_now_ms);
        let worker_clock: Arc<dyn Fn() -> u64 + Send + Sync> =
            Arc::new(move || worker_clock_value.load(Ordering::Acquire));
        let autotrader_clock = Arc::clone(&worker_clock);
        let session =
            auto_trader::auto_trader::CorrelatedMarketOrderReadySession::start_with_test_clock(
                Some(autotrader_clock),
            )
            .await?;
        assert!(session.uses_isolated_fixture_storage());
        for symbol in SYMBOLS {
            session
                .set_live_momentum_threshold(symbol, threshold)
                .await?;
        }

        let (mut runtime, _research_records) = benchmark_runtime();
        assert!(runtime.signal_store.is_none());
        Arc::get_mut(&mut runtime)
            .expect("test runtime has not been shared")
            .signal_process_started_at_ms = VIRTUAL_START_MS - 90_000;

        // Feed a controlled 80-second flat path through the production SBE
        // decoder and Insights handler for every measured/stale symbol.
        for symbol in ALL_SYMBOLS {
            for index in 0..INGEST_BENCHMARK_WARMUP_EVENTS {
                let timestamp = VIRTUAL_START_MS - 80_000 + index as u64 * 2_000;
                virtual_now_ms.store(timestamp, Ordering::Release);
                let raw = raw_price_event_for_symbol(symbol, timestamp, 100.0);
                ingest_controlled_raw_event(&runtime, &raw).await?;
            }
        }

        let insights_address = local_rsocket_address().await?;
        let mut local_tasks = LocalTaskGuard::default();
        let subscribed = Arc::new(tokio::sync::Notify::new());
        let insights_service = LocalCompressedInsightsStream {
            runtime: Arc::clone(&runtime),
            subscribed: Arc::clone(&subscribed),
        };
        local_tasks.tasks.push(tokio::spawn(async move {
            RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(insights_address.to_string()))
                .acceptor(Box::new(move |_, _| Ok(Box::new(insights_service.clone()))))
                .serve()
                .await
                .expect("local production-format Insights stream must serve");
        }));
        let autotrader_address = local_rsocket_address().await?;
        let autotrader_service = LocalAutoTraderDecisionSocket(session.live_worker_socket_api());
        local_tasks.tasks.push(tokio::spawn(async move {
            RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(
                    autotrader_address.to_string(),
                ))
                .acceptor(Box::new(move |_, _| {
                    Ok(Box::new(autotrader_service.clone()))
                }))
                .serve()
                .await
                .expect("local production AutoTrader decision adapter must serve");
        }));
        let worker_address = local_rsocket_address().await?;
        let metrics_address = local_rsocket_address().await?;
        let worker_url = format!("ws://{worker_address}");
        local_tasks.tasks.push(tokio::spawn(async move {
            if let Err(error) = strategy::serve_live_worker_with_clock_for_test(
                strategy::LiveWorkerConfig {
                    strategy: strategy::Strategy::LiveMomentum,
                    listen_addr: worker_address.to_string(),
                    max_in_flight: 8,
                    max_payload_bytes: 262_144,
                    metrics_listen_addr: metrics_address.to_string(),
                    insights_stream_url: format!("ws://{insights_address}"),
                    auto_trader_rsocket_url: format!("ws://{autotrader_address}"),
                },
                worker_clock,
            )
            .await
            {
                eprintln!("Test Strategy live worker stopped: {error:#}");
            }
        }));
        tokio::time::timeout(Duration::from_secs(5), subscribed.notified())
            .await
            .context("Strategy worker did not subscribe to the production Insights stream")?;
        let profile_set = session
            .live_strategy_profiles()
            .await
            .into_iter()
            .find(|set| set.strategy == strategy::Strategy::LiveMomentum)
            .context("AutoTrader did not expose the LiveMomentum profile set")?;
        let profile_response = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match strategy::request_live_strategy_socket(
                    &worker_url,
                    &strategy::LiveStrategySocketRequest::UpdateProfiles(profile_set.clone()),
                )
                .await
                {
                    Ok(response @ strategy::LiveStrategySocketResponse::ProfilesApplied { .. }) => {
                        break Ok(response);
                    }
                    Err(_) => tokio::task::yield_now().await,
                    Ok(response) => {
                        break Err(anyhow::anyhow!("unexpected profile response: {response:?}"));
                    }
                }
            }
        })
        .await
        .context("Strategy worker profile adapter did not become ready")??;
        assert!(matches!(
            profile_response,
            strategy::LiveStrategySocketResponse::ProfilesApplied { .. }
        ));

        let cases = [
            ("BTC-USDT", VIRTUAL_START_MS, 100.0199_f64, "Reject"),
            ("ETH-USDT", VIRTUAL_START_MS + 20_000, 100.02_f64, "Reject"),
            ("SOL-USDT", VIRTUAL_START_MS + 40_000, 100.0201_f64, "Enter"),
        ];
        let mut outcomes = Vec::with_capacity(cases.len());
        for (symbol, event_base, final_price, expected_decision) in cases {
            if event_base > VIRTUAL_START_MS {
                let baseline_at = event_base - 10_000;
                virtual_now_ms.store(baseline_at, Ordering::Release);
                let baseline = raw_price_event_for_symbol(symbol, baseline_at, 100.0);
                ingest_controlled_raw_event(&runtime, &baseline).await?;
            }
            let price_at = event_base;
            virtual_now_ms.store(price_at, Ordering::Release);
            let price = raw_price_event_for_symbol(symbol, price_at, 100.0);
            ingest_controlled_raw_event(&runtime, &price).await?;

            let initial_book_at = event_base + 500;
            virtual_now_ms.store(initial_book_at, Ordering::Release);
            let initial_book =
                raw_book_event_for_symbol_with_top_bid_size(symbol, initial_book_at, 100.0, 100.0);
            ingest_controlled_raw_event(&runtime, &initial_book).await?;

            let sell_at = event_base + 1_000;
            virtual_now_ms.store(sell_at, Ordering::Release);
            let sell = raw_trade_event_for_symbol(symbol, sell_at, 99.99, 10.0, false);
            ingest_controlled_raw_event(&runtime, &sell).await?;

            for buy_at in [event_base + 1_300, event_base + 1_500, event_base + 1_700] {
                virtual_now_ms.store(buy_at, Ordering::Release);
                let buy = raw_trade_event_for_symbol(symbol, buy_at, 100.01, 20.0, true);
                ingest_controlled_raw_event(&runtime, &buy).await?;
            }

            let book_at = event_base + 2_000;
            virtual_now_ms.store(book_at, Ordering::Release);
            let replenished_book =
                raw_book_event_for_symbol_with_top_bid_size(symbol, book_at, 100.0, 106.0);
            ingest_controlled_raw_event(&runtime, &replenished_book).await?;

            let final_at = event_base + 4_000;
            virtual_now_ms.store(final_at, Ordering::Release);
            let final_price_event = raw_price_event_for_symbol(symbol, final_at, final_price);
            let raw_source_event_id =
                ingest_controlled_raw_event(&runtime, &final_price_event).await?;
            let worker_event_id =
                strategy::LiveStrategyEventIdentity::from_source_event_id(&raw_source_event_id)
                    .event_id;
            let cached =
                tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        let encoded = runtime.latest_strategy_signal_updates.get(symbol);
                        if let Some(encoded) = encoded
                            && let Ok(update) = serde_json::from_slice::<
                                strategy::StrategyInsightUpdate,
                            >(encoded.value())
                            && update.event_id == raw_source_event_id
                        {
                            break Ok::<strategy::StrategyInsightUpdate, anyhow::Error>(update);
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .context("Insights did not publish a source-backed StrategyInsightUpdate")??;
            let signal = cached
                .signal
                .as_ref()
                .context("Insights update omitted StrategyMarketSignal")?;
            assert_eq!(cached.event_id, raw_source_event_id);
            assert_eq!(cached.event_time_ms, final_at);
            assert_eq!(signal.timestamp, final_at);
            assert_eq!(
                signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|value| value["live_worker_event_id"].as_str()),
                Some(worker_event_id.as_str())
            );
            assert!(signal.components.trade_flow_imbalance.unwrap_or_default() > 0.0);
            assert!(signal.components.book_imbalance.unwrap_or_default() > 0.0);
            assert!(
                signal.strength >= 0.3,
                "worker signal strength was below profile minimum: {signal:?}"
            );
            let momentum = signal
                .components
                .momentum_10s_percent
                .context("10s momentum was not computed")?;

            let report = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if let Some(report) = session
                        .latest_live_worker_report(symbol, &worker_event_id)
                        .await
                    {
                        break Ok::<strategy::LiveStrategyDecisionReport, anyhow::Error>(report);
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .context("actual Strategy worker did not report the source event to AutoTrader")??;
            assert_eq!(report.event_id, worker_event_id);
            assert_eq!(report.signal.timestamp, final_at);
            assert_eq!(
                report.signal.components.momentum_10s_percent,
                Some(momentum)
            );
            assert_eq!(format!("{:?}", report.decision), expected_decision);
            let raw_ingress_started = std::time::Instant::now();
            let sample = session
                .process_reported_worker_decision(
                    report,
                    executable_book_market(book_at, 100.0),
                    raw_ingress_started,
                )
                .await?;
            assert_eq!(sample.source_event_id, worker_event_id);
            assert_ne!(sample.cycle_status, "cycle_error", "{sample:?}");
            if expected_decision == "Enter" {
                assert_eq!(sample.cycle_status, "order_submitting", "{sample:?}");
                assert_eq!(sample.order_ready_ms.is_some(), true, "{sample:?}");
                assert_eq!(sample.durable_reservation_visible_at_hook, Some(true));
                assert_eq!(sample.transport_followed_order_ready, Some(true));
            }
            outcomes.push((
                symbol,
                momentum,
                expected_decision,
                sample.cycle_status,
                sample.selection_mode,
                sample.strict_eligibility,
                sample.exploratory_eligibility,
            ));
        }
        assert!(
            outcomes[0].1 < threshold,
            "below-threshold momentum unexpectedly passed: {outcomes:?}"
        );
        assert_eq!(
            outcomes[1].1, threshold,
            "exact-boundary momentum drifted: {outcomes:?}"
        );
        assert!(
            outcomes[2].1 > threshold,
            "above-threshold momentum did not pass: {outcomes:?}"
        );
        assert_eq!(outcomes[2].2, "Enter");
        assert_eq!(outcomes[2].4.as_deref(), Some("exploratory"));
        assert_eq!(outcomes[2].5, Some(false));
        assert_eq!(outcomes[2].6, Some(true));

        let stale_source_at = VIRTUAL_START_MS + 50_000;
        let stale_book_at = VIRTUAL_START_MS + 40_000;
        virtual_now_ms.store(stale_source_at, Ordering::Release);
        let prior_xrp_update = runtime
            .latest_strategy_signal_updates
            .get("XRP-USDT")
            .map(|encoded| {
                serde_json::from_slice::<strategy::StrategyInsightUpdate>(encoded.value())
            })
            .transpose()?
            .context("XRP warm-up did not leave a prior cached strategy update")?;
        let stale_raw = raw_book_event_for_symbol("XRP-USDT", stale_book_at, 100.0);
        let stale_source_id = ingest_controlled_raw_event(&runtime, &stale_raw).await?;
        let stale_worker_id =
            strategy::LiveStrategyEventIdentity::from_source_event_id(&stale_source_id).event_id;
        let cached_after_stale = runtime
            .latest_strategy_signal_updates
            .get("XRP-USDT")
            .map(|encoded| {
                serde_json::from_slice::<strategy::StrategyInsightUpdate>(encoded.value())
            })
            .transpose()?
            .context("stale ingress removed the prior Insights strategy update")?;
        assert_ne!(prior_xrp_update.event_id, stale_source_id);
        assert_eq!(cached_after_stale.event_id, prior_xrp_update.event_id);
        assert_eq!(
            cached_after_stale.event_time_ms,
            prior_xrp_update.event_time_ms
        );
        assert!(
            !session
                .has_live_worker_report("XRP-USDT", &stale_worker_id)
                .await
        );
        assert!(
            decode_signal_event(&[]).is_none(),
            "missing raw input must fail closed"
        );

        local_tasks.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn correlated_raw_market_to_autotrader_order_ready_fixture() -> anyhow::Result<()> {
        let (runtime, _research_records) = benchmark_runtime();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as u64;

        // Prime four allowed production symbols with bounded historical paths.
        // Measured events use a controlled clock shared with AutoTrader so
        // source timestamps and decision-time freshness remain reproducible.
        let symbols = ["BTC-USDT", "ETH-USDT", "SOL-USDT", "XRP-USDT"];
        for symbol in symbols {
            for index in 0..INGEST_BENCHMARK_WARMUP_EVENTS {
                let timestamp =
                    now_ms.saturating_sub((INGEST_BENCHMARK_WARMUP_EVENTS - index) as u64 * 2_000);
                let price = 100.0 + index as f64 * 0.05;
                let request =
                    decode_signal_event(&raw_price_event_for_symbol(symbol, timestamp, price))
                        .expect("raw benchmark warm-up price decodes");
                let result =
                    ingest_signal_event(axum::extract::State(Arc::clone(&runtime)), Json(request))
                        .await;
                assert!(
                    result.is_ok(),
                    "production warm-up ingress should accept price"
                );
            }
        }
        let autotrader_now_ms = Arc::new(AtomicU64::new(now_ms));
        let clock_value = Arc::clone(&autotrader_now_ms);
        let autotrader_clock: Arc<dyn Fn() -> u64 + Send + Sync> =
            Arc::new(move || clock_value.load(Ordering::Acquire));
        let session =
            auto_trader::auto_trader::CorrelatedMarketOrderReadySession::start_with_test_clock(
                Some(autotrader_clock),
            )
            .await?;
        let mut samples = Vec::with_capacity(symbols.len());
        let mut all_raw_observations = Vec::with_capacity(symbols.len() * 4);
        for symbol in symbols {
            // Keep raw events monotonic with enough separation for Insights'
            // feature publication cadence, while making the final event
            // point-in-time fresh at AutoTrader.
            const EVENT_STEP_MS: u64 = 1_000;
            let latest_warmup_timestamp = now_ms.saturating_sub(2_000);
            let next_live_snapshot_timestamp = latest_warmup_timestamp
                .saturating_add(insights::signals::LIVE_SIGNAL_SNAPSHOT_INTERVAL_MS);
            let source_timestamp_base = loop {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_millis() as u64;
                let candidate = now.saturating_sub(EVENT_STEP_MS * 4);
                if candidate >= next_live_snapshot_timestamp {
                    break candidate;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            };
            let timestamp = source_timestamp_base;
            let mid = 100.0 + INGEST_BENCHMARK_WARMUP_EVENTS as f64 * 0.05;
            let raw_ingress_started = std::time::Instant::now();
            let price_event = raw_price_event_for_symbol(symbol, timestamp, mid);
            let mut request = decode_signal_event(&price_event)
                .expect("measured raw price decodes through the production feed codec");
            let expected_price_event_id =
                stable_signal_source_event_id(&request.symbol, &request.event);
            let mut measured_event_ids = vec![expected_price_event_id.clone()];
            let mut raw_observations = Vec::with_capacity(4);
            request.queued_at = Some(Instant::now());
            let (result, observation) =
                ingest_with_raw_observation(Arc::clone(&runtime), request).await;
            assert!(
                result.is_ok(),
                "production measured price ingress should accept"
            );
            raw_observations.push(observation);
            let trade_timestamp = source_timestamp_base.saturating_add(EVENT_STEP_MS);
            let trade_event = raw_trade_event_for_symbol(symbol, trade_timestamp, mid, 10.0, true);
            let mut request = decode_signal_event(&trade_event)
                .expect("measured raw trade decodes through the production feed codec");
            measured_event_ids.push(stable_signal_source_event_id(
                &request.symbol,
                &request.event,
            ));
            request.queued_at = Some(Instant::now());
            let (result, observation) =
                ingest_with_raw_observation(Arc::clone(&runtime), request).await;
            assert!(
                result.is_ok(),
                "production measured trade ingress should accept"
            );
            raw_observations.push(observation);

            let book_timestamp = source_timestamp_base.saturating_add(EVENT_STEP_MS * 2);
            assert!(book_timestamp >= latest_warmup_timestamp);
            let book_event = raw_book_event_for_symbol(symbol, book_timestamp, mid);
            let mut request = decode_signal_event(&book_event)
                .expect("measured raw book decodes through the production feed codec");
            let expected_book_event_id =
                stable_signal_source_event_id(&request.symbol, &request.event);
            measured_event_ids.push(expected_book_event_id);
            request.queued_at = Some(Instant::now());
            let (result, observation) =
                ingest_with_raw_observation(Arc::clone(&runtime), request).await;
            assert!(
                result.is_ok(),
                "production measured book ingress should accept"
            );
            raw_observations.push(observation);
            let final_price_timestamp = source_timestamp_base.saturating_add(EVENT_STEP_MS * 3);
            let final_price_event = raw_price_event_for_symbol(symbol, final_price_timestamp, mid);
            let mut request = decode_signal_event(&final_price_event)
                .expect("final raw price decodes through the production feed codec");
            measured_event_ids.push(stable_signal_source_event_id(
                &request.symbol,
                &request.event,
            ));
            request.queued_at = Some(Instant::now());
            let (result, observation) =
                ingest_with_raw_observation(Arc::clone(&runtime), request).await;
            assert!(
                result.is_ok(),
                "final production price ingress should accept"
            );
            raw_observations.push(observation);
            assert_eq!(raw_observations.len(), measured_event_ids.len());
            for ((observation, expected_id), (expected_kind, expected_timestamp)) in
                raw_observations.iter().zip(&measured_event_ids).zip([
                    ("price", timestamp),
                    ("trade", trade_timestamp),
                    ("book", book_timestamp),
                    ("price", final_price_timestamp),
                ])
            {
                assert_eq!(&observation.source_event_id, expected_id);
                assert_eq!(observation.symbol, symbol);
                assert_eq!(observation.event_kind, expected_kind);
                assert_eq!(observation.event_timestamp_ms, expected_timestamp);
                assert!(
                    observation.ingest_succeeded
                        && observation.raw_ingress_ms.is_some_and(f64::is_finite)
                        && observation.queue_wait_ms.is_some_and(f64::is_finite)
                        && observation.handler_processing_ms.is_finite()
                        && observation.engine_lock_wait_ms.is_finite()
                        && observation.engine_work_ms.is_finite()
                        && observation.snapshot_compute_ms.is_finite(),
                    "raw event observation must retain actual finite stage measurements: {observation:?}"
                );
                if observation.strategy_update_published {
                    assert!(observation.snapshot_generated);
                    assert!(
                        observation
                            .strategy_update_encoding_ms
                            .is_some_and(f64::is_finite)
                    );
                }
            }
            assert!(raw_observations.iter().any(|observation| {
                observation.live_snapshot_eligible
                    && observation.snapshot_generated
                    && observation.strategy_update_published
            }));
            let value =
                wait_for_qualifying_cached_strategy_update(&runtime, symbol, &measured_event_ids)
                    .await?;
            let signal: strategy::StrategyMarketSignal =
                serde_json::from_value(value["signal"].clone())?;
            assert_eq!(signal.symbol, symbol);
            // Drive AutoTrader's test clock from the signal under test so the
            // decision freshness gate sees a reproducible point-in-time event.
            autotrader_now_ms.store(signal.timestamp, Ordering::Release);
            let published_event_id = value["event_id"]
                .as_str()
                .context("qualified update event id missing")?;
            assert!(
                measured_event_ids
                    .iter()
                    .any(|event_id| event_id == published_event_id)
            );
            assert!(signal.components.trade_flow_imbalance.unwrap_or_default() > 0.0);
            assert!(signal.components.book_imbalance.unwrap_or_default() > 0.0);
            let latest_event_timestamp = source_timestamp_base + EVENT_STEP_MS * 3;
            assert!(signal.timestamp >= source_timestamp_base);
            assert!(
                signal.timestamp <= latest_event_timestamp,
                "raw-to-order fixture signal must not exceed its controlled event window: timestamp={}, latest={latest_event_timestamp}",
                signal.timestamp,
            );
            let market = executable_book_market(book_timestamp, mid);
            let mut sample = session
                .process_signal(signal, market, raw_ingress_started)
                .await?;
            sample.raw_market_ingress_observations = raw_observations
                .iter()
                .map(serde_json::to_value)
                .collect::<Result<Vec<_>, _>>()?;
            assert!(!sample.source_event_id.is_empty());
            assert_ne!(sample.cycle_status, "cycle_error", "{sample:?}");
            if sample.order_ready_ms.is_some() {
                assert_eq!(sample.durable_reservation_visible_at_hook, Some(true));
                assert_eq!(sample.transport_followed_order_ready, Some(true));
                assert_eq!(
                    sample.client_order_identity_present_at_transport,
                    Some(true)
                );
                assert!(sample.failure.is_none());
            }
            samples.push(sample);
            all_raw_observations.extend(raw_observations);
        }
        let raw_ingress_ms = all_raw_observations
            .iter()
            .filter_map(|observation| observation.raw_ingress_ms)
            .collect::<Vec<_>>();
        let queue_wait_ms = all_raw_observations
            .iter()
            .filter_map(|observation| observation.queue_wait_ms)
            .collect::<Vec<_>>();
        let handler_processing_ms = all_raw_observations
            .iter()
            .map(|observation| observation.handler_processing_ms)
            .collect::<Vec<_>>();
        let engine_lock_wait_ms = all_raw_observations
            .iter()
            .map(|observation| observation.engine_lock_wait_ms)
            .collect::<Vec<_>>();
        let engine_work_ms = all_raw_observations
            .iter()
            .map(|observation| observation.engine_work_ms)
            .collect::<Vec<_>>();
        let snapshot_compute_ms = all_raw_observations
            .iter()
            .map(|observation| observation.snapshot_compute_ms)
            .collect::<Vec<_>>();
        let update_encode_ms = all_raw_observations
            .iter()
            .filter_map(|observation| observation.strategy_update_encoding_ms)
            .collect::<Vec<_>>();
        let raw_stage_distributions = serde_json::json!({
            "raw_market_ingress": timing_distribution_ms(&raw_ingress_ms),
            "queue_wait": timing_distribution_ms(&queue_wait_ms),
            "handler_processing": timing_distribution_ms(&handler_processing_ms),
            "engine_lock_wait": timing_distribution_ms(&engine_lock_wait_ms),
            "engine_work": timing_distribution_ms(&engine_work_ms),
            "snapshot_compute": timing_distribution_ms(&snapshot_compute_ms),
            "strategy_update_encode_compress": timing_distribution_ms(&update_encode_ms),
        });
        let raw_eligible_count = all_raw_observations
            .iter()
            .filter(|observation| observation.live_snapshot_eligible)
            .count();
        let raw_success_count = all_raw_observations
            .iter()
            .filter(|observation| observation.ingest_succeeded)
            .count();
        let raw_published_count = all_raw_observations
            .iter()
            .filter(|observation| observation.strategy_update_published)
            .count();
        println!(
            "CORRELATED_RAW_MARKET_TO_ORDER_READY {{\"fixture_version\":1,\"sample_count\":{},\"raw_ingress_sample_count\":{},\"raw_ingress_eligible_count\":{},\"raw_ingress_success_count\":{},\"raw_ingress_published_count\":{},\"raw_stage_distributions_ms\":{},\"raw_stage_distribution_semantics\":\"queue_wait and handler_processing are nested in queued raw_market_ingress; engine_work contains snapshot_compute; strategy_update_encode_compress applies to published updates\",\"raw_event_observations\":{},\"records\":{}}}",
            samples.len(),
            raw_ingress_ms.len(),
            raw_eligible_count,
            raw_success_count,
            raw_published_count,
            raw_stage_distributions,
            serde_json::to_string(&all_raw_observations)?,
            serde_json::to_string(&samples)?
        );
        assert_eq!(samples.len(), symbols.len());
        assert_eq!(all_raw_observations.len(), symbols.len() * 4);
        assert_eq!(raw_success_count, all_raw_observations.len());
        assert_eq!(raw_ingress_ms.len(), all_raw_observations.len());
        assert_eq!(queue_wait_ms.len(), all_raw_observations.len());
        assert_eq!(handler_processing_ms.len(), all_raw_observations.len());
        assert_eq!(engine_lock_wait_ms.len(), all_raw_observations.len());
        assert_eq!(engine_work_ms.len(), all_raw_observations.len());
        assert_eq!(snapshot_compute_ms.len(), all_raw_observations.len());
        assert_eq!(update_encode_ms.len(), raw_published_count);
        assert!(raw_eligible_count > 0);
        assert!(raw_published_count <= raw_eligible_count);
        assert!(
            samples.iter().any(|sample| sample.order_ready_ms.is_some()),
            "fixture must exercise a real durable order-ready path: {samples:?}"
        );
        Ok(())
    }

    #[test]
    fn scout_validation_accepts_valid_sample_and_rejects_field_boundaries() {
        let mut value = sample();
        assert!(valid_scout_sample(&value, 1_000));
        value.trailing_distance_percent = None;
        assert!(!valid_scout_sample(&value, 1_000));
        value.entry_price = f64::NAN;
        assert!(!valid_scout_sample(&value, 1_000));

        let mut value = sample();
        value.timestamp = 1_000 + 5_001;
        assert!(!valid_scout_sample(&value, 1_000));
        value.timestamp = 0;
        assert!(!valid_scout_sample(&value, 7 * 86_400_000 + 1));

        let mut value = sample();
        value.scout_comparison_id = Some("pair".into());
        assert!(!valid_scout_sample(&value, 1_000));
        value.scout_comparison_role = Some("baseline".into());
        assert!(valid_scout_sample(&value, 1_000));
        value.scout_comparison_role = Some("unknown".into());
        assert!(!valid_scout_sample(&value, 1_000));

        let mut value = sample();
        value.scout_comparison_ids = vec!["pair-a".into(), "pair-b".into()];
        value.scout_comparison_role = Some("baseline".into());
        assert!(valid_scout_sample(&value, 1_000));
        value.scout_comparison_role = Some("variant".into());
        assert!(!valid_scout_sample(&value, 1_000));
        value.scout_comparison_role = Some("baseline".into());
        value.scout_comparison_ids.push("pair-a".into());
        assert!(!valid_scout_sample(&value, 1_000));
    }
}
