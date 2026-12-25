#[derive(Clone)]
struct AutoTraderState {
    #[cfg(any(feature = "benchmark-support", test))]
    benchmark_clock: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    #[cfg(test)]
    test_position_management_endpoint: Option<String>,
    #[cfg(test)]
    test_paper_exchange_endpoint: Option<String>,
    latest_live_strategy_signals: Arc<Mutex<BTreeMap<(String, String), Vec<Signal>>>>,
    strategy_diagnostic: Arc<std::sync::Mutex<Vec<StrategyDiagnostic>>>,
    latest_strategy_blockers: Arc<std::sync::Mutex<BTreeMap<String, StrategyBlocker>>>,
    latest_worker_decisions:
        Arc<Mutex<BTreeMap<(String, String, String), strategy::LiveStrategyDecisionReport>>>,
    latest_worker_diagnostics:
        Arc<Mutex<BTreeMap<(String, String, String), strategy::LiveStrategyWorkerDiagnostic>>>,
    seen_worker_decision_events: Arc<Mutex<BTreeMap<(String, String, String, String), u64>>>,
    /// Per-live-strategy HMAC keys loaded only from deployment environment.
    live_worker_attestation_keys: Arc<Mutex<BTreeMap<String, String>>>,
    /// Recently accepted transport nonces prevent replay of a signed envelope.
    seen_worker_attestation_nonces: Arc<Mutex<BTreeMap<(String, String), u64>>>,
    enabled: Arc<AtomicBool>,
    entries_paused: Arc<AtomicBool>,
    settings: Arc<Mutex<Settings>>,
    activity_snapshot: Arc<Mutex<Option<axum::body::Bytes>>>,
    activity_snapshot_generated_at_ms: Arc<AtomicU64>,
    activity_snapshot_last_attempt_at_ms: Arc<AtomicU64>,
    activity_snapshot_last_failure_at_ms: Arc<AtomicU64>,
    activity_snapshot_failure_count: Arc<AtomicU64>,
    activity_snapshot_last_error: Arc<Mutex<Option<String>>>,
    settings_persist_notify: Arc<Notify>,
    settings_persist_write_lock: Arc<Mutex<()>>,
    entry_diagnostic_history_last_checkpoint_requested_at: Arc<std::sync::Mutex<Option<Instant>>>,
    learning_feedback_stats_last_checkpoint_requested_at: Arc<std::sync::Mutex<Option<Instant>>>,
    running_excursion_last_checkpoint_requested_at: Arc<std::sync::Mutex<Option<Instant>>>,
    /// Mutation generation acknowledged by a serialized SQLite snapshot.
    settings_persist_revision: Arc<AtomicU64>,
    settings_persist_durable_revision: Arc<AtomicU64>,
    settings_persist_durable_waiters: Arc<AtomicU64>,
    settings_persist_batch_notify: Arc<Notify>,
    durable_entry_reservation_batch: Arc<Mutex<Vec<PendingDurableEntryReservation>>>,
    durable_entry_reservation_batch_scheduled: Arc<AtomicBool>,
    /// IDs whose current outbox payloads have been durably committed before
    /// attempting delivery during this process lifetime.
    durable_feedback_event_ids: Arc<Mutex<BTreeSet<String>>>,
    state_updates: broadcast::Sender<()>,
    live_profile_updates: broadcast::Sender<()>,
    settings_persist_timings_ms: Arc<std::sync::Mutex<BTreeMap<String, Vec<f64>>>>,
    latest_execution_parameters: Arc<Mutex<Option<LatestExecutionParameters>>>,
    /// Last bounded, candidate-specific capital split shown to status callers.
    /// This is an in-memory diagnostic snapshot, never part of durable settings.
    capital_allocation_snapshot: Arc<Mutex<CapitalAllocationSnapshot>>,
    cycle_lock: Arc<Mutex<()>>,
    pending_daily_signals: Arc<Mutex<PendingSignalQueue>>,
    daily_signal_notify: Arc<Notify>,
    pending_live_signals: Arc<Mutex<PendingSignalQueue>>,
    live_signal_notify: Arc<Notify>,
    audit_tx: AuditQueue,
    execution_audit_tx: AuditQueue,
    // Bit 0 tracks decision audit persistence; bit 1 tracks execution audit persistence.
    audit_health: Arc<AtomicU64>,
    audit_failure_latched: Arc<AtomicBool>,
    gap_summary: Arc<std::sync::Mutex<GapSummary>>,
    stale_signal_candidates_total: Arc<AtomicU64>,
    stale_signal_cycles_total: Arc<AtomicU64>,
    insight_processing_ms: Arc<Mutex<Vec<f64>>>,
    cycle_lock_wait_ms: Arc<Mutex<BTreeMap<String, Vec<f64>>>>,
    cycle_lock_hold_ms: Arc<std::sync::Mutex<BTreeMap<String, Vec<f64>>>>,
    cycle_lock_scope_ms: Arc<std::sync::Mutex<BTreeMap<String, Vec<f64>>>>,
    settings_path: PathBuf,
    dated_carry: Arc<Mutex<DatedCarryBook>>,
    dated_carry_work_lock: Arc<Mutex<()>>,
    // Database path for persisted dated-carry operational state; not a market path.
    dated_carry_path: PathBuf,
}

fn live_worker_attestation_keys_from_env() -> anyhow::Result<BTreeMap<String, String>> {
    let Ok(raw) = std::env::var("LIVE_WORKER_ATTESTATION_KEYS_JSON") else {
        return Ok(BTreeMap::new());
    };
    let keys: BTreeMap<String, String> = serde_json::from_str(&raw)
        .map_err(|error| anyhow::anyhow!("invalid LIVE_WORKER_ATTESTATION_KEYS_JSON: {error}"))?;
    for (worker_id, key) in &keys {
        Strategy::from_name(worker_id)
            .ok_or_else(|| anyhow::anyhow!("attestation key is configured for unknown strategy worker {worker_id}"))?;
        anyhow::ensure!(key.as_bytes().len() >= 32, "attestation key for {worker_id} is too short");
    }
    Ok(keys)
}

impl AutoTraderState {
    #[cfg(test)]
    pub(super) fn set_position_management_endpoint_for_test(
        &mut self,
        endpoint: impl Into<String>,
    ) {
        self.test_position_management_endpoint = Some(endpoint.into());
    }

    #[cfg(test)]
    pub(super) fn position_management_endpoint_for_test(&self) -> Option<&str> {
        self.test_position_management_endpoint.as_deref()
    }

    #[cfg(test)]
    pub(super) fn set_paper_exchange_endpoint_for_test(&mut self, endpoint: impl Into<String>) {
        self.test_paper_exchange_endpoint = Some(endpoint.into());
    }

    #[cfg(test)]
    pub(super) fn paper_exchange_endpoint_for_test(&self) -> Option<&str> {
        self.test_paper_exchange_endpoint.as_deref()
    }

    pub(super) async fn paper_exchange_get(&self, path: &str) -> anyhow::Result<serde_json::Value> {
        #[cfg(test)]
        if let Some(endpoint) = self.test_paper_exchange_endpoint.as_deref() {
            return crate::service_rpc::execution_get_at(
                endpoint,
                path,
                std::time::Duration::from_secs(5),
                std::time::Duration::from_secs(10),
                2,
            )
            .await;
        }
        crate::service_rpc::execution_get(path).await
    }

    pub(super) async fn position_management_request(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> anyhow::Result<crate::service_rpc::RpcResponse> {
        #[cfg(test)]
        if let Some(endpoint) = self.position_management_endpoint_for_test() {
            return crate::service_rpc::position_request_at(endpoint, method, path, body).await;
        }
        crate::service_rpc::position_request(method, path, body).await
    }

    pub(super) async fn position_management_get(
        &self,
        path: &str,
    ) -> anyhow::Result<serde_json::Value> {
        #[cfg(test)]
        if let Some(endpoint) = self.position_management_endpoint_for_test() {
            return crate::service_rpc::position_get_at(endpoint, path).await;
        }
        crate::service_rpc::position_get(path).await
    }

    pub(super) fn now_ms(&self) -> u64 {
        #[cfg(any(feature = "benchmark-support", test))]
        if let Some(clock) = &self.benchmark_clock {
            return clock();
        }
        current_time_ms()
    }
}

#[derive(Clone)]
pub struct AutoTraderSocketApi {
    state: AutoTraderState,
}

fn notify_live_profile_updates(state: &AutoTraderState) {
    let _ = state.live_profile_updates.send(());
}

const LATEST_STRATEGY_SIGNAL_MAX_AGE_MS: u64 = 10_000;
const SIGNAL_BATCH_COALESCE_WINDOW: Duration = Duration::from_millis(100);
const MAX_SIGNAL_DASHBOARDS_PER_CYCLE: usize = 16;
const MAX_CONCURRENT_SIGNAL_CYCLES: usize = 2;

fn bound_latest_strategy_signals(
    latest: &mut BTreeMap<(String, String), Vec<Signal>>,
    active_position_keys: &BTreeSet<(String, String)>,
    now_ms: u64,
) {
    latest.retain(|key, _| active_position_keys.contains(key));
    for signals in latest.values_mut() {
        signals.retain(|signal| {
            now_ms.saturating_sub(signal.timestamp) <= LATEST_STRATEGY_SIGNAL_MAX_AGE_MS
        });
        if signals.len() > 1 {
            let newest = signals
                .iter()
                .max_by_key(|signal| signal.timestamp)
                .cloned();
            signals.clear();
            if let Some(signal) = newest {
                signals.push(signal);
            }
        }
    }
    latest.retain(|_, signals| !signals.is_empty());
}

const DECISION_AUDIT_QUEUE_CAPACITY: usize = 16_384;
const EXECUTION_AUDIT_QUEUE_CAPACITY: usize = 4_096;
// The audit path is asynchronous and must absorb short persistence-writer stalls.
// At the observed ~29 decisions/s and roughly 10 KiB per queued decision, the
// former 8 MiB budget filled in under half a minute. Keep this explicitly
// bounded while allowing roughly 100 seconds of that measured burst rate.
const DECISION_AUDIT_QUEUE_MAX_BYTES: usize = 32 * 1024 * 1024;
const EXECUTION_AUDIT_QUEUE_MAX_BYTES: usize = 8 * 1024 * 1024;
const AUDIT_LOSS_HISTORY_CAPACITY: usize = 65_536;
const ROUTINE_AUDIT_AGGREGATE_MAX_KEYS: usize = 2_048;
const ROUTINE_AUDIT_AGGREGATE_MAX_IDENTITIES: usize = 16_384;
const ROUTINE_AUDIT_AGGREGATE_BUCKET_MS: u64 = 60_000;
const ROUTINE_AUDIT_AGGREGATE_RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
const AUDIT_RECENT_EVENT_IDS_CAPACITY: usize = 16_384;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AuditLossKind {
    Dropped,
    Coalesced,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AuditLossEvent {
    timestamp_ms: u64,
    kind: AuditLossKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct AuditQueueLossWindow {
    window_ms: u64,
    from_ms: u64,
    dropped_events: u64,
    coalesced_decisions: u64,
    complete: bool,
    coverage_start_ms: u64,
    history_truncated_through_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct AuditQueueLossWatermark {
    observed_at_ms: u64,
    queue_started_at_ms: u64,
    retained_loss_events: usize,
    retained_loss_history_capacity: usize,
    history_truncated_through_ms: Option<u64>,
    one_hour: AuditQueueLossWindow,
    twenty_four_hours: AuditQueueLossWindow,
    seven_days: AuditQueueLossWindow,
}

struct QueuedAudit {
    payload: serde_json::Value,
    estimated_bytes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct RoutineAuditAggregateKey {
    bucket_start_ms: u64,
    symbol: String,
    strategy: String,
    phase: String,
}

#[derive(Default)]
struct RoutineAuditAggregate {
    evaluation_count: u64,
    unique_opportunity_ids: std::collections::BTreeSet<String>,
    missing_identity_count: u64,
    identity_overflow_count: u64,
}

#[derive(Default)]
struct RoutineAuditAggregateContents {
    aggregates: std::collections::BTreeMap<RoutineAuditAggregateKey, RoutineAuditAggregate>,
    identity_count: usize,
    dropped_by_bucket: std::collections::BTreeMap<u64, u64>,
}

#[derive(Default)]
struct AuditQueueContents {
    messages: std::collections::VecDeque<QueuedAudit>,
    estimated_bytes: usize,
    in_flight_events: usize,
    in_flight_bytes: usize,
    losses: std::collections::VecDeque<AuditLossEvent>,
    history_truncated_through_ms: Option<u64>,
    recent_event_ids: std::collections::BTreeSet<String>,
    recent_event_id_order: std::collections::VecDeque<String>,
}

#[derive(Clone)]
struct AuditQueue {
    messages: Arc<std::sync::Mutex<AuditQueueContents>>,
    notify: Arc<Notify>,
    capacity: usize,
    max_bytes: usize,
    queue_started_at_ms: u64,
    coalesced: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    routine_diagnostics: Arc<std::sync::Mutex<RoutineAuditAggregateContents>>,
}

fn bounded_audit_dimension(value: Option<&str>) -> String {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.len() <= 64 && !value.chars().any(char::is_control))
        .map(str::to_owned)
        .unwrap_or_else(|| "unknown".to_owned())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AuditEnqueueResult {
    Queued,
    Coalesced,
    Deduplicated,
    EvictedOld,
    Dropped,
}

impl AuditQueue {
    fn new(capacity: usize, max_bytes: usize) -> Self {
        Self::new_at(capacity, max_bytes, current_epoch_ms())
    }

    fn new_at(capacity: usize, max_bytes: usize, queue_started_at_ms: u64) -> Self {
        Self {
            messages: Arc::new(std::sync::Mutex::new(AuditQueueContents::default())),
            notify: Arc::new(Notify::new()),
            capacity,
            max_bytes,
            queue_started_at_ms,
            coalesced: Arc::new(AtomicU64::new(0)),
            dropped: Arc::new(AtomicU64::new(0)),
            routine_diagnostics: Arc::new(std::sync::Mutex::new(RoutineAuditAggregateContents::default())),
        }
    }

    fn enqueue(&self, payload: serde_json::Value) -> AuditEnqueueResult {
        self.enqueue_with_timestamp(payload, None)
    }

    /// Keep routine no-signal observations out of the durable event queue.
    /// Counts and canonical identity sketches are bounded in memory and are
    /// exposed as volatile diagnostics; no identity or feature payload is
    /// written to SQLite for these events.
    fn aggregate_routine_evaluation(&self, payload: &serde_json::Value) {
        let timestamp_ms = payload
            .get("timestamp")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_else(current_epoch_ms);
        let bucket_start_ms = timestamp_ms / ROUTINE_AUDIT_AGGREGATE_BUCKET_MS
            * ROUTINE_AUDIT_AGGREGATE_BUCKET_MS;
        let key = RoutineAuditAggregateKey {
            bucket_start_ms,
            symbol: bounded_audit_dimension(payload.get("symbol").and_then(serde_json::Value::as_str)),
            strategy: bounded_audit_dimension(payload.get("strategy").and_then(serde_json::Value::as_str)),
            phase: bounded_audit_dimension(payload.get("rejection_phase").and_then(serde_json::Value::as_str)),
        };
        let opportunity = payload
            .get("canonical_decision_id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| {
                payload.get("canonical_decision_identity_version").and_then(serde_json::Value::as_u64) == Some(1)
                    && id.len() <= 256
                    && id.starts_with("strategy-insight:v1:")
                    && !id.chars().any(char::is_control)
            });
        let mut contents = self.routine_diagnostics.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(oldest_bucket) = bucket_start_ms.checked_sub(ROUTINE_AUDIT_AGGREGATE_RETENTION_MS) {
            let expired = contents.aggregates.keys()
                .take_while(|key| key.bucket_start_ms < oldest_bucket)
                .cloned()
                .collect::<Vec<_>>();
            for key in expired {
                if let Some(aggregate) = contents.aggregates.remove(&key) {
                    contents.identity_count = contents.identity_count
                        .saturating_sub(aggregate.unique_opportunity_ids.len());
                }
            }
            contents.dropped_by_bucket.retain(|bucket, _| *bucket >= oldest_bucket);
        }
        if !contents.aggregates.contains_key(&key)
            && contents.aggregates.len() >= ROUTINE_AUDIT_AGGREGATE_MAX_KEYS
        {
            let dropped = contents.dropped_by_bucket.entry(bucket_start_ms).or_default();
            *dropped = dropped.saturating_add(1);
            return;
        }
        let new_identity = match opportunity {
            Some(id) if contents.aggregates.get(&key).is_some_and(|aggregate| aggregate.unique_opportunity_ids.contains(id)) => None,
            Some(id) if contents.identity_count < ROUTINE_AUDIT_AGGREGATE_MAX_IDENTITIES => {
                contents.identity_count += 1;
                Some(id.to_owned())
            }
            _ => None,
        };
        let identity_missing = opportunity.is_none();
        let identity_overflow = opportunity.is_some()
            && new_identity.is_none()
            && !contents.aggregates.get(&key).is_some_and(|aggregate| {
                opportunity.is_some_and(|id| aggregate.unique_opportunity_ids.contains(id))
            });
        let aggregate = contents.aggregates.entry(key).or_default();
        aggregate.evaluation_count = aggregate.evaluation_count.saturating_add(1);
        if identity_missing {
            aggregate.missing_identity_count = aggregate.missing_identity_count.saturating_add(1);
        } else if identity_overflow {
            aggregate.identity_overflow_count = aggregate.identity_overflow_count.saturating_add(1);
        }
        if let Some(id) = new_identity {
            aggregate.unique_opportunity_ids.insert(id);
        }
    }

    fn routine_diagnostic_windows(&self, now_ms: u64) -> Vec<serde_json::Value> {
        const WINDOWS: [(&str, u64); 3] = [("1h", 3_600_000), ("24h", 86_400_000), ("7d", 604_800_000)];
        let contents = self.routine_diagnostics.lock().unwrap_or_else(|error| error.into_inner());
        WINDOWS.iter().map(|(name, duration)| {
            let start_ms = now_ms.saturating_sub(*duration);
            let mut evaluation_count = 0_u64;
            let mut missing_identity_count = 0_u64;
            let mut identity_overflow_count = 0_u64;
            let mut unique_opportunities = std::collections::BTreeSet::<String>::new();
            let mut groups = std::collections::BTreeMap::<(u64, String, String, String), (u64, u64, u64, std::collections::BTreeSet<String>)>::new();
            for (key, aggregate) in &contents.aggregates {
                if key.bucket_start_ms < start_ms || key.bucket_start_ms > now_ms { continue; }
                evaluation_count = evaluation_count.saturating_add(aggregate.evaluation_count);
                missing_identity_count = missing_identity_count.saturating_add(aggregate.missing_identity_count);
                identity_overflow_count = identity_overflow_count.saturating_add(aggregate.identity_overflow_count);
                let group = groups.entry((key.bucket_start_ms, key.symbol.clone(), key.strategy.clone(), key.phase.clone())).or_default();
                group.0 = group.0.saturating_add(aggregate.evaluation_count);
                group.1 = group.1.saturating_add(aggregate.missing_identity_count);
                group.2 = group.2.saturating_add(aggregate.identity_overflow_count);
                for id in &aggregate.unique_opportunity_ids {
                    unique_opportunities.insert(id.clone());
                    group.3.insert(id.clone());
                }
            }
            let dropped_aggregate_count = contents.dropped_by_bucket.iter()
                .filter(|(bucket, _)| **bucket >= start_ms && **bucket <= now_ms)
                .map(|(_, count)| *count).fold(0_u64, u64::saturating_add);
            let identity_complete = missing_identity_count == 0 && identity_overflow_count == 0 && dropped_aggregate_count == 0;
            let unique_count = unique_opportunities.len() as u64;
            let groups = groups.into_iter().map(|((bucket_start_ms, symbol, strategy, phase), (evaluations, missing, overflow, identities))| {
                serde_json::json!({
                    "bucketStartMs":bucket_start_ms,"symbol":symbol,"strategy":strategy,"phase":phase,
                    "evaluationCount":evaluations,
                    "uniqueOpportunities":identities.len() as u64,
                    "repeatedEvaluations":if missing == 0 && overflow == 0 { Some(evaluations.saturating_sub(identities.len() as u64)) } else { None },
                    "missingOpportunityIdentityCount":missing,
                    "identityOverflowCount":overflow,
                })
            }).collect::<Vec<_>>();
            let window_covered = self.queue_started_at_ms <= start_ms;
            let observation_complete = window_covered && identity_complete;
            serde_json::json!({
                "window":name,"windowStartMs":start_ms,"windowEndMs":now_ms,
                "coverageStartMs":self.queue_started_at_ms,
                "source":"auto_trader.audit.memory",
                "durability":"transient",
                "completeness":{
                    "status":if window_covered && dropped_aggregate_count == 0 && identity_complete { "complete" } else { "partial" },
                    "missingOpportunityIdentityCount":missing_identity_count,
                    "identityOverflowCount":identity_overflow_count,
                    "droppedAggregateCount":dropped_aggregate_count,
                    "historyDurable":false,
                },
                "metrics":{
                    "routineEvaluations":evaluation_count,
                    "durableRowsSuppressed":evaluation_count.saturating_add(dropped_aggregate_count),
                    "uniqueOpportunities":if observation_complete || unique_count > 0 { Some(unique_count) } else { None },
                    "repeatedEvaluations":if observation_complete { Some(evaluation_count.saturating_sub(unique_count)) } else { None },
                },
                "groups":groups,
            })
        }).collect()
    }

    fn enqueue_at(&self, payload: serde_json::Value, timestamp_ms: u64) -> AuditEnqueueResult {
        self.enqueue_with_timestamp(payload, Some(timestamp_ms))
    }

    fn enqueue_with_timestamp(
        &self,
        payload: serde_json::Value,
        timestamp_ms: Option<u64>,
    ) -> AuditEnqueueResult {
        let durable_event_id = payload
            .get("event_id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
            .map(str::to_owned);
        let replaceable = is_replaceable_audit(&payload);
        let replaceable_identity = replaceable
            .then(|| {
                payload
                    .get("decision_id")
                    .and_then(serde_json::Value::as_str)
            })
            .flatten()
            .filter(|identity| !identity.is_empty());
        let estimated_bytes = estimate_json_value_bytes(&payload);
        let mut messages = self
            .messages
            .lock()
            .unwrap_or_else(|error| error.into_inner());

        if durable_event_id.as_ref().is_some_and(|event_id| messages.recent_event_ids.contains(event_id)) {
            // An idempotent retry whose canonical event is already queued or
            // recently persisted needs no second queue or SQLite write.
            return AuditEnqueueResult::Deduplicated;
        }

        if estimated_bytes > self.max_bytes {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            record_audit_loss(&mut messages, timestamp_ms, AuditLossKind::Dropped);
            return AuditEnqueueResult::Dropped;
        }

        if replaceable {
            if let Some(identity) = replaceable_identity {
                if let Some(index) = messages.messages.iter().position(|existing| {
                    is_replaceable_audit(&existing.payload)
                        && existing
                            .payload
                            .get("decision_id")
                            .and_then(serde_json::Value::as_str)
                            == Some(identity)
                }) {
                    let existing_bytes = messages.messages[index].estimated_bytes;
                    if audit_timestamp(&payload)
                        >= audit_timestamp(&messages.messages[index].payload)
                    {
                        let projected = messages.estimated_bytes - existing_bytes + estimated_bytes;
                        if projected.saturating_add(messages.in_flight_bytes) <= self.max_bytes {
                            messages.messages[index] = QueuedAudit {
                                payload,
                                estimated_bytes,
                            };
                            messages.estimated_bytes = projected;
                        } else {
                            self.dropped.fetch_add(1, Ordering::Relaxed);
                            record_audit_loss(&mut messages, timestamp_ms, AuditLossKind::Dropped);
                            return AuditEnqueueResult::Dropped;
                        }
                    }
                    self.coalesced.fetch_add(1, Ordering::Relaxed);
                    record_audit_loss(&mut messages, timestamp_ms, AuditLossKind::Coalesced);
                    self.notify.notify_one();
                    return AuditEnqueueResult::Coalesced;
                }
            }
        }

        let mut result = AuditEnqueueResult::Queued;
        while messages
            .messages
            .len()
            .saturating_add(messages.in_flight_events)
            >= self.capacity
            || messages
                .estimated_bytes
                .saturating_add(messages.in_flight_bytes)
                .saturating_add(estimated_bytes)
                > self.max_bytes
        {
            if let Some(index) = messages
                .messages
                .iter()
                .position(|queued| is_replaceable_audit(&queued.payload))
            {
                if let Some(evicted) = messages.messages.remove(index) {
                    messages.estimated_bytes = messages
                        .estimated_bytes
                        .saturating_sub(evicted.estimated_bytes);
                }
                self.dropped.fetch_add(1, Ordering::Relaxed);
                record_audit_loss(&mut messages, timestamp_ms, AuditLossKind::Dropped);
                result = AuditEnqueueResult::EvictedOld;
            } else {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                record_audit_loss(&mut messages, timestamp_ms, AuditLossKind::Dropped);
                return AuditEnqueueResult::Dropped;
            }
        }
        messages.estimated_bytes += estimated_bytes;
        messages.messages.push_back(QueuedAudit {
            payload,
            estimated_bytes,
        });
        if let Some(event_id) = durable_event_id {
            messages.recent_event_ids.insert(event_id.clone());
            messages.recent_event_id_order.push_back(event_id);
            while messages.recent_event_id_order.len() > AUDIT_RECENT_EVENT_IDS_CAPACITY {
                if let Some(expired) = messages.recent_event_id_order.pop_front() {
                    messages.recent_event_ids.remove(&expired);
                }
            }
        }
        self.notify.notify_one();
        result
    }

    fn loss_watermark(&self, now_ms: u64) -> AuditQueueLossWatermark {
        let contents = self
            .messages
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let make_window = |window_ms| {
            let from_ms = now_ms.saturating_sub(window_ms);
            let mut dropped_events = 0u64;
            let mut coalesced_decisions = 0u64;
            for event in contents
                .losses
                .iter()
                .filter(|event| event.timestamp_ms >= from_ms && event.timestamp_ms <= now_ms)
            {
                match event.kind {
                    AuditLossKind::Dropped => dropped_events = dropped_events.saturating_add(1),
                    AuditLossKind::Coalesced => {
                        coalesced_decisions = coalesced_decisions.saturating_add(1)
                    }
                }
            }
            let history_truncated_through_ms = contents.history_truncated_through_ms;
            AuditQueueLossWindow {
                window_ms,
                from_ms,
                dropped_events,
                coalesced_decisions,
                complete: self.queue_started_at_ms <= from_ms
                    && history_truncated_through_ms.is_none_or(|truncated| truncated < from_ms),
                coverage_start_ms: self.queue_started_at_ms.max(from_ms),
                history_truncated_through_ms,
            }
        };
        AuditQueueLossWatermark {
            observed_at_ms: now_ms,
            queue_started_at_ms: self.queue_started_at_ms,
            retained_loss_events: contents.losses.len(),
            retained_loss_history_capacity: AUDIT_LOSS_HISTORY_CAPACITY,
            history_truncated_through_ms: contents.history_truncated_through_ms,
            one_hour: make_window(60 * 60 * 1_000),
            twenty_four_hours: make_window(24 * 60 * 60 * 1_000),
            seven_days: make_window(7 * 24 * 60 * 60 * 1_000),
        }
    }

    async fn recv(&self) -> serde_json::Value {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            let queued = {
                let mut contents = self
                    .messages
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let queued = contents.messages.pop_front();
                if let Some(queued) = &queued {
                    contents.estimated_bytes = contents
                        .estimated_bytes
                        .saturating_sub(queued.estimated_bytes);
                    contents.in_flight_events = contents.in_flight_events.saturating_add(1);
                    contents.in_flight_bytes = contents
                        .in_flight_bytes
                        .saturating_add(queued.estimated_bytes);
                }
                queued
            };
            if let Some(payload) = queued {
                return payload.payload;
            }
            notified.await;
        }
    }

    async fn collect_batch(
        &self,
        first: serde_json::Value,
        max_events: usize,
        max_bytes: usize,
        max_wait: std::time::Duration,
    ) -> Vec<serde_json::Value> {
        let mut bytes = serialized_json_value_bytes(&first);
        let mut batch = vec![first];
        // A single event may exceed the aggregation target, but remains atomic;
        // the sender falls back to the existing single-event endpoint above
        // the batch endpoint's independent hard payload limit.
        tokio::time::sleep(max_wait).await;
        while batch.len() < max_events {
            let queued = {
                let mut contents = self
                    .messages
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(front) = contents.messages.front() else {
                    break;
                };
                let encoded_bytes = serialized_json_value_bytes(&front.payload);
                if bytes.saturating_add(encoded_bytes) > max_bytes {
                    break;
                }
                let queued = contents.messages.pop_front().expect("front was present");
                contents.estimated_bytes = contents
                    .estimated_bytes
                    .saturating_sub(queued.estimated_bytes);
                contents.in_flight_events = contents.in_flight_events.saturating_add(1);
                contents.in_flight_bytes = contents
                    .in_flight_bytes
                    .saturating_add(queued.estimated_bytes);
                bytes = bytes.saturating_add(encoded_bytes);
                Some(queued.payload)
            };
            match queued {
                Some(payload) => batch.push(payload),
                None => break,
            }
        }
        batch
    }

    fn acknowledge_in_flight(&self, event_count: usize, estimated_bytes: usize) {
        let mut contents = self
            .messages
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        contents.in_flight_events = contents.in_flight_events.saturating_sub(event_count);
        contents.in_flight_bytes = contents.in_flight_bytes.saturating_sub(estimated_bytes);
    }

    fn depth(&self) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .messages
            .len()
    }

    fn estimated_bytes(&self) -> usize {
        let contents = self
            .messages
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        contents
            .estimated_bytes
            .saturating_add(contents.in_flight_bytes)
    }

    fn in_flight_depth(&self) -> usize {
        self.messages
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .in_flight_events
    }
}

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

fn record_audit_loss(
    contents: &mut AuditQueueContents,
    timestamp_ms: Option<u64>,
    kind: AuditLossKind,
) {
    let timestamp_ms = timestamp_ms.unwrap_or_else(current_epoch_ms);
    contents
        .losses
        .push_back(AuditLossEvent { timestamp_ms, kind });
    while contents.losses.len() > AUDIT_LOSS_HISTORY_CAPACITY {
        if let Some(removed) = contents.losses.pop_front() {
            contents.history_truncated_through_ms = Some(
                contents
                    .history_truncated_through_ms
                    .unwrap_or_default()
                    .max(removed.timestamp_ms),
            );
        }
    }
}

fn decision_audit_queue_loss_watermark_payload(
    watermark: AuditQueueLossWatermark,
    execution_watermark: AuditQueueLossWatermark,
    observed_at_ms: u64,
) -> serde_json::Value {
    let decision_id = format!(
        "decision-queue-loss-watermark:{}:{}",
        watermark.queue_started_at_ms, observed_at_ms
    );
    serde_json::json!({
        "record_schema_version": 1,
        "decision_id": decision_id,
        "stage": "decision_queue_loss_watermark",
        "status": "reported",
        "timestamp": observed_at_ms,
        "symbol": "AUTO-TRADER",
        "strategy": "decision-audit-queue",
        "decision_audit_loss_watermark": watermark,
        "execution_audit_loss_watermark": execution_watermark,
    })
}

fn estimate_json_value_bytes(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => 32,
        serde_json::Value::String(value) => 32 + value.len(),
        serde_json::Value::Array(values) => {
            24 + values.iter().map(estimate_json_value_bytes).sum::<usize>()
        }
        serde_json::Value::Object(values) => {
            24 + values
                .iter()
                .map(|(key, value)| 32 + key.len() + estimate_json_value_bytes(value))
                .sum::<usize>()
        }
    }
}

fn serialized_json_value_bytes(value: &serde_json::Value) -> usize {
    #[derive(Default)]
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut counter = Counter::default();
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        usize::MAX
    }
}

fn audit_timestamp(payload: &serde_json::Value) -> u64 {
    payload
        .get("timestamp")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default()
}

fn is_replaceable_audit(payload: &serde_json::Value) -> bool {
    payload.get("stage").and_then(serde_json::Value::as_str) == Some("decision")
        && matches!(
            payload.get("status").and_then(serde_json::Value::as_str),
            Some("rejected" | "skipped")
        )
}

#[cfg(test)]
mod audit_queue_tests {
    use super::*;

    fn audit(
        stage: &str,
        status: &str,
        symbol: &str,
        timestamp: u64,
        detail: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "decision_id": format!("{symbol}:{timestamp}"),
            "stage": stage,
            "status": status,
            "symbol": symbol,
            "timestamp": timestamp,
            "trade_id": format!("trade-{symbol}"),
            "detail": detail,
        })
    }

    #[test]
    fn decision_queue_coalesces_only_same_identity_and_accounts_for_replaced_bytes() {
        let queue = AuditQueue::new(8, 4_096);
        let mut previous = audit("decision", "rejected", "BTC", 1, "old");
        previous["decision_id"] = serde_json::json!("decision:profile-a:opportunity-1");
        assert_eq!(queue.enqueue(previous), AuditEnqueueResult::Queued);
        let bytes_before = queue.estimated_bytes();
        let mut replacement = audit("decision", "rejected", "BTC", 2, "newer");
        replacement["decision_id"] = serde_json::json!("decision:profile-a:opportunity-1");

        assert_eq!(queue.enqueue(replacement), AuditEnqueueResult::Coalesced);

        assert_eq!(queue.depth(), 1);
        assert!(queue.estimated_bytes() > bytes_before);
        assert!(queue.estimated_bytes() <= 4_096);
        assert_eq!(queue.coalesced.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn same_symbol_distinct_strategy_profile_or_opportunity_decisions_are_not_coalesced() {
        let queue = AuditQueue::new(8, 2_048);
        let mut first = audit("decision", "rejected", "BTC", 1, "old");
        first["decision_id"] = serde_json::json!("decision:profile-a:opportunity-1");
        first["strategy"] = serde_json::json!("strategy-a");
        first["learning_profile_id"] = serde_json::json!("profile-a");
        first["opportunity_id"] = serde_json::json!("opportunity-1");
        let mut second = audit("decision", "rejected", "BTC", 2, "newer");
        second["decision_id"] = serde_json::json!("decision:profile-b:opportunity-2");
        second["strategy"] = serde_json::json!("strategy-b");
        second["learning_profile_id"] = serde_json::json!("profile-b");
        second["opportunity_id"] = serde_json::json!("opportunity-2");

        assert_eq!(queue.enqueue(first), AuditEnqueueResult::Queued);
        assert_eq!(queue.enqueue(second), AuditEnqueueResult::Queued);
        assert_eq!(queue.depth(), 2);
        assert_eq!(queue.coalesced.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn recent_canonical_event_retries_do_not_reenter_the_durable_queue() {
        let queue = AuditQueue::new(8, 2_048);
        let mut event = audit("entry_fill", "filled", "BTC", 100, "fill");
        event["event_id"] = serde_json::json!("entry-fill:v1:pm-fill:v1:epoch:1");
        assert_eq!(queue.enqueue(event.clone()), AuditEnqueueResult::Queued);
        assert_eq!(queue.enqueue(event), AuditEnqueueResult::Deduplicated);
        assert_eq!(queue.depth(), 1);
        assert_eq!(queue.dropped.load(Ordering::Relaxed), 0);
        assert_eq!(queue.coalesced.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn routine_no_signal_diagnostics_aggregate_before_durable_queue_admission() {
        const EVALUATIONS: usize = 1_000;
        let now_ms = 10 * 24 * 60 * 60 * 1_000;
        let queue = AuditQueue::new_at(8, 2_048, now_ms - 60 * 60 * 1_000);
        let evaluation = serde_json::json!({
            "decision_id":"timestamp-derived-id",
            "canonical_decision_id":"strategy-insight:v1:opportunity-1",
            "canonical_decision_identity_version":1,
            "stage":"strategy_rejection",
            "rejection_phase":"neutral_probe",
            "timestamp":now_ms - 1_000,
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "status":"rejected",
        });
        let raw_event_bytes = serde_json::to_vec(&evaluation).unwrap().len();
        for _ in 0..EVALUATIONS {
            queue.aggregate_routine_evaluation(&evaluation);
        }
        let window = queue.routine_diagnostic_windows(now_ms).remove(0);
        let retained_aggregate_bytes = serde_json::to_vec(&window).unwrap().len();
        assert_eq!(queue.depth(), 0, "routine rows must not enter durable queue");
        assert_eq!(window["metrics"]["routineEvaluations"], EVALUATIONS);
        assert_eq!(window["metrics"]["durableRowsSuppressed"], EVALUATIONS);
        assert_eq!(window["metrics"]["uniqueOpportunities"], 1);
        assert_eq!(window["metrics"]["repeatedEvaluations"], EVALUATIONS - 1);
        assert_eq!(window["groups"][0]["evaluationCount"], EVALUATIONS);
        assert_eq!(window["groups"][0]["uniqueOpportunities"], 1);
        assert_eq!(window["groups"][0]["repeatedEvaluations"], EVALUATIONS - 1);
        assert!(retained_aggregate_bytes < raw_event_bytes * EVALUATIONS);
        assert_eq!(window["durability"], "transient");
        println!(
            "routine audit fixture: {} individual rows / {} payload bytes -> 0 durable rows / 0 retained audit payload bytes; {} transient aggregate bytes",
            EVALUATIONS,
            raw_event_bytes * EVALUATIONS,
            retained_aggregate_bytes,
        );
    }

    #[test]
    fn routine_aggregate_missing_identity_is_partial_and_never_guessed() {
        let now_ms = 10 * 24 * 60 * 60 * 1_000;
        let queue = AuditQueue::new_at(8, 2_048, now_ms - 2 * 60 * 60 * 1_000);
        queue.aggregate_routine_evaluation(&serde_json::json!({
            "stage":"strategy_rejection","rejection_phase":"neutral_probe",
            "timestamp":now_ms - 1_000,"symbol":"BTC-USDT","strategy":"live-momentum",
        }));
        let window = queue.routine_diagnostic_windows(now_ms).remove(0);
        assert_eq!(window["metrics"]["routineEvaluations"], 1);
        assert_eq!(window["metrics"]["uniqueOpportunities"], serde_json::Value::Null);
        assert_eq!(window["metrics"]["repeatedEvaluations"], serde_json::Value::Null);
        assert_eq!(window["completeness"]["missingOpportunityIdentityCount"], 1);
        assert_eq!(window["completeness"]["status"], "partial");
    }

    #[test]
    fn routine_aggregate_uncovered_empty_window_is_unknown_not_zero() {
        let now_ms = 10 * 24 * 60 * 60 * 1_000;
        let queue = AuditQueue::new_at(8, 2_048, now_ms - 30 * 60 * 1_000);
        let window = queue.routine_diagnostic_windows(now_ms).remove(0);
        assert_eq!(window["completeness"]["status"], "partial");
        assert_eq!(window["metrics"]["routineEvaluations"], 0);
        assert_eq!(window["metrics"]["uniqueOpportunities"], serde_json::Value::Null);
        assert_eq!(window["metrics"]["repeatedEvaluations"], serde_json::Value::Null);
    }

    #[test]
    fn decision_audit_queue_absorbs_measured_backlog_within_its_bounded_byte_budget() {
        const EVENT_COUNT: usize = 2_000;
        let queue = AuditQueue::new(
            DECISION_AUDIT_QUEUE_CAPACITY,
            DECISION_AUDIT_QUEUE_MAX_BYTES,
        );
        for index in 0..EVENT_COUNT {
            let payload = serde_json::json!({
                "decision_id": format!("decision:v1:backlog-{index}"),
                "stage": "decision",
                "status": "rejected",
                "symbol": "BTC-USDT",
                "timestamp": 1_800_000_000_000_u64 + index as u64,
                "detail": "x".repeat(10_000),
            });
            assert_eq!(queue.enqueue(payload), AuditEnqueueResult::Queued);
        }

        assert_eq!(queue.depth(), EVENT_COUNT);
        assert_eq!(queue.dropped.load(Ordering::Relaxed), 0);
        assert!(queue.estimated_bytes() > 8 * 1024 * 1024);
        assert!(queue.estimated_bytes() <= DECISION_AUDIT_QUEUE_MAX_BYTES);
    }

    #[tokio::test]
    async fn decision_batch_uses_encoded_bytes_and_keeps_large_event_atomic() {
        const BATCH_BYTES: usize = 2 * 1024 * 1024;
        let queue = AuditQueue::new(8, 8 * 1024 * 1024);
        let large = serde_json::json!({
            "decision_id": "decision:large",
            "stage": "decision",
            "status": "selected",
            "symbol": "BTC-USDT",
            "detail": "\u{0}".repeat(400_000)
        });
        let next = audit("decision", "selected", "ETH", 2, "next");
        assert!(serialized_json_value_bytes(&large) > BATCH_BYTES);
        assert_eq!(queue.enqueue(large.clone()), AuditEnqueueResult::Queued);
        assert_eq!(queue.enqueue(next.clone()), AuditEnqueueResult::Queued);

        let first = queue.recv().await;
        let batch = queue
            .collect_batch(first, 32, BATCH_BYTES, std::time::Duration::ZERO)
            .await;
        assert_eq!(batch, vec![large]);
        assert_eq!(queue.depth(), 1);
        assert_eq!(queue.in_flight_depth(), 1);
        queue.acknowledge_in_flight(1, estimate_json_value_bytes(&batch[0]));
        let next_bytes = estimate_json_value_bytes(&next);
        assert_eq!(queue.recv().await, next);
        queue.acknowledge_in_flight(1, next_bytes);
    }

    #[test]
    fn loss_watermark_counts_exact_window_boundary_and_marks_restart_history_partial() {
        const HOUR_MS: u64 = 60 * 60 * 1_000;
        let now_ms = 7 * 24 * 60 * 60 * 1_000;
        let queue = AuditQueue::new_at(1, 700, 0);
        assert_eq!(
            queue.enqueue_at(
                audit("execution", "filled", "BTC", 1, "first"),
                now_ms - HOUR_MS,
            ),
            AuditEnqueueResult::Queued
        );
        assert_eq!(
            queue.enqueue_at(
                audit("execution", "filled", "ETH", 2, "dropped at boundary"),
                now_ms - HOUR_MS,
            ),
            AuditEnqueueResult::Dropped
        );

        let complete = queue.loss_watermark(now_ms);
        assert_eq!(complete.one_hour.dropped_events, 1);
        assert_eq!(
            complete.one_hour.coverage_start_ms,
            complete.one_hour.from_ms
        );
        assert!(complete.one_hour.complete);

        let restarted = AuditQueue::new_at(1, 512, now_ms - 1);
        let partial = restarted.loss_watermark(now_ms);
        assert_eq!(partial.one_hour.dropped_events, 0);
        assert!(!partial.one_hour.complete);
        assert_eq!(partial.one_hour.coverage_start_ms, now_ms - 1);
        assert!(partial.one_hour.coverage_start_ms > partial.one_hour.from_ms);
    }

    #[test]
    fn coalesced_decisions_have_timestamped_loss_records() {
        let now_ms = 10 * 24 * 60 * 60 * 1_000;
        let queue = AuditQueue::new_at(8, 700, 0);
        assert_eq!(
            queue.enqueue_at(
                audit("decision", "rejected", "BTC", 1, "old"),
                now_ms - 2_000,
            ),
            AuditEnqueueResult::Queued
        );
        let mut newer = audit("decision", "rejected", "BTC", 2, "newer");
        newer["decision_id"] = serde_json::json!("BTC:1");
        assert_eq!(
            queue.enqueue_at(newer, now_ms - 1_000,),
            AuditEnqueueResult::Coalesced
        );
        let watermark = queue.loss_watermark(now_ms);
        assert_eq!(watermark.one_hour.coalesced_decisions, 1);
        assert_eq!(watermark.one_hour.dropped_events, 0);
        assert_eq!(watermark.retained_loss_events, 1);
    }

    #[test]
    fn loss_history_overflow_fails_window_completeness_closed() {
        let now_ms = 7 * 24 * 60 * 60 * 1_000;
        let queue = AuditQueue::new_at(1, 512, 0);
        let mut contents = queue.messages.lock().unwrap();
        for timestamp_ms in 1..=(AUDIT_LOSS_HISTORY_CAPACITY as u64 + 1) {
            record_audit_loss(&mut contents, Some(timestamp_ms), AuditLossKind::Dropped);
        }
        drop(contents);
        let watermark = queue.loss_watermark(now_ms);
        assert_eq!(watermark.history_truncated_through_ms, Some(1));
        assert_eq!(watermark.retained_loss_events, AUDIT_LOSS_HISTORY_CAPACITY);
        assert!(!watermark.seven_days.complete);
    }

    #[test]
    fn durable_watermark_payload_is_source_typed_and_not_an_opportunity() {
        let now_ms = 10 * 24 * 60 * 60 * 1_000;
        let queue = AuditQueue::new_at(8, 512, 1);
        let watermark = queue.loss_watermark(now_ms);
        let payload = decision_audit_queue_loss_watermark_payload(
            watermark,
            queue.loss_watermark(now_ms),
            now_ms,
        );
        assert_eq!(payload["stage"], "decision_queue_loss_watermark");
        assert_eq!(payload["timestamp"], now_ms);
        assert_eq!(
            payload["decision_id"],
            format!("decision-queue-loss-watermark:1:{now_ms}")
        );
        assert_eq!(payload["decision_audit_loss_watermark"]["one_hour"]["complete"], true);
        assert_eq!(payload["execution_audit_loss_watermark"]["one_hour"]["complete"], true);
        assert!(payload.get("opportunity_id").is_none());
        assert!(payload.get("strategy_decision").is_none());
    }

    #[test]
    fn audit_queue_evicts_replaceable_decisions_before_exceeding_byte_budget() {
        let queue = AuditQueue::new(8, 700);
        for index in 0..3 {
            let payload = audit(
                "decision",
                "rejected",
                &format!("S{index}"),
                index,
                &"x".repeat(40),
            );
            let result = queue.enqueue(payload);
            assert!(matches!(
                result,
                AuditEnqueueResult::Queued | AuditEnqueueResult::EvictedOld
            ));
        }
        assert!(queue.estimated_bytes() <= 700);
        assert!(matches!(
            queue.enqueue(audit("decision", "selected", "LIVE", 10, "critical")),
            AuditEnqueueResult::Queued | AuditEnqueueResult::EvictedOld
        ));
        assert!(queue.estimated_bytes() <= 700);
        assert!(queue.dropped.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn execution_queue_never_evicts_critical_records_to_admit_another() {
        let queue = AuditQueue::new(8, 1_000);
        let first = audit("exit_fill", "filled", "BTC", 1, &"x".repeat(30));
        let second = audit("exit_fill", "filled", "ETH", 2, &"y".repeat(30));
        assert_eq!(queue.enqueue(first.clone()), AuditEnqueueResult::Queued);
        assert_eq!(queue.enqueue(second), AuditEnqueueResult::Dropped);
        assert_eq!(queue.depth(), 1);
        assert!(queue.estimated_bytes() <= 1_000);
        assert_eq!(queue.dropped.load(Ordering::Relaxed), 1);
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct TraderOrder {
    timestamp: u64,
    #[serde(default)]
    triggered_at: Option<u64>,
    symbol: String,
    side: String,
    order_type: String,
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    exploratory: bool,
    #[serde(default)]
    #[serde(alias = "research_strategy")]
    strategy: Option<String>,
    #[serde(default)]
    decision_id: Option<String>,
    /// Point-in-time entry input used to correlate later worker decisions
    /// with this exact strategy/profile opportunity. New submissions also
    /// persist their exact PM request and response-application context here;
    /// legacy orders intentionally lack those records and are not replayed.
    #[serde(default)]
    revalidation_snapshot: Option<RestingOrderRevalidationSnapshot>,
    #[serde(default)]
    strength: f64,
    #[serde(default)]
    ioc_fallback_for: Option<u64>,
    quantity: f64,
    filled_quantity: f64,
    #[serde(default)]
    fill_rate: f64,
    average_price: Option<f64>,
    #[serde(default)]
    fees_paid: f64,
    #[serde(default)]
    reserved_notional: f64,
    #[serde(default)]
    execution_order_id: Option<String>,
    #[serde(default)]
    processed_fill_trade_ids: Vec<String>,
    #[serde(default)]
    learning_context: Option<String>,
    #[serde(default)]
    book_bid_depth_10bps: Option<f64>,
    #[serde(default)]
    book_ask_depth_10bps: Option<f64>,
    #[serde(default)]
    book_depth_imbalance_10bps: Option<f64>,
    #[serde(default)]
    estimated_sweep_bps: Option<f64>,
    #[serde(default)]
    estimated_ioc_all_in_bps: Option<f64>,
    #[serde(default)]
    decision_bid: Option<f64>,
    #[serde(default)]
    decision_ask: Option<f64>,
    #[serde(default)]
    decision_mid: Option<f64>,
    /// Exact Paper Exchange decision quote used for causal execution markout.
    #[serde(default)]
    decision_mark: Option<strategy::ExecutionMarketMark>,
    #[serde(default)]
    submitted_limit_price: Option<f64>,
    #[serde(default)]
    target_price: Option<f64>,
    #[serde(default)]
    horizon_take_profit_percent: Option<f64>,
    #[serde(default)]
    limit_to_mid_bps: Option<f64>,
    #[serde(default)]
    limit_to_crossing_quote_bps: Option<f64>,
    #[serde(default)]
    expires_at: Option<u64>,
    #[serde(default)]
    failure_reason: Option<String>,
    #[serde(default)]
    stage_timings_ms: BTreeMap<String, f64>,
    status: String,
    realized_pnl: f64,
    #[serde(default)]
    strategy_realized_pnl: Option<f64>,
    #[serde(default)]
    strategy_realized_pnl_today: Option<f64>,
    #[serde(default)]
    strategy_realized_pnl_day: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedEntryRequest {
    schema_version: u16,
    method: String,
    path: String,
    body: serde_json::Value,
}

#[derive(Clone, Serialize, Deserialize)]
struct RestingOrderRevalidationSnapshot {
    symbol: String,
    strategy: String,
    direction: String,
    signal_timestamp_ms: u64,
    /// Exact accepted lifecycle opportunity. Legacy orders intentionally omit it.
    #[serde(default)]
    opportunity_id: Option<String>,
    profile_id: Option<String>,
    profile_version: Option<u64>,
    /// Selected execution parameter cohort and its explicit mapping version.
    #[serde(default)]
    execution_profile_id: Option<String>,
    #[serde(default)]
    execution_profile_version: Option<u64>,
    parameter_hash: Option<String>,
    #[serde(default)]
    event_identity_version: Option<u16>,
    #[serde(default)]
    event_id: Option<String>,
    #[serde(default)]
    episode_id: Option<String>,
    /// Exact Position Management request prepared before the durable entry
    /// reservation. Missing legacy payloads are not guessed or replayed.
    #[serde(default)]
    submission_request: Option<PersistedEntryRequest>,
    /// Context needed to apply a recovered PM response through the original
    /// fill/outcome path after a process restart.
    #[serde(default)]
    submission_recovery_context: Option<serde_json::Value>,
}

/// Versioned identities created atomically with an accepted AutoTrader
/// reservation. Legacy settings intentionally have no link and stay unknown.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct CanonicalLifecycleIdentity {
    schema_version: u16,
    opportunity_id: String,
    episode_id: String,
    trade_id: String,
    #[serde(default)]
    profile_id: Option<String>,
    /// A profile hash is absent until the producer supplies a canonical,
    /// immutable parameter serialization contract.
    #[serde(default)]
    profile_hash: Option<String>,
    #[serde(default)]
    profile_version: Option<u64>,
    /// Exact structure arm and policy supplied with the accepted entry decision.
    /// Legacy reservations remain explicitly unattributed.
    #[serde(default)]
    structure_attribution: Option<strategy::StructureAttribution>,
    #[serde(default)]
    structure_policy_reference: Option<strategy::StructurePolicyReference>,
    execution_mode: String,
    entry_policy: String,
    source: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct TraderPosition {
    quantity: f64,
    average_entry_price: f64,
    entry_fees: f64,
    realized_pnl: f64,
    #[serde(default)]
    initial_entry_notional: f64,
    #[serde(default)]
    total_fees_paid: f64,
    #[serde(default)]
    total_entry_fees_paid: f64,
    /// Canonical PM fill identities retained with the open position so a
    /// later outcome can link its entry side without reconstructing history.
    #[serde(default)]
    entry_fill_ids: Vec<String>,
    #[serde(default)]
    entry_fill_links: Vec<PositionEntryFillLink>,
    #[serde(default)]
    entry_fee_currencies: Vec<String>,
    #[serde(default)]
    entry_fill_costs_complete: bool,
    /// Versioned quote-currency risk at the opening protective stop, based
    /// only on validated PM execution rows. Legacy positions have no baseline.
    #[serde(default)]
    initial_risk_reference: Option<InitialRiskReference>,
    #[serde(default)]
    entries: u32,
    #[serde(default)]
    entries_by_category: BTreeMap<String, u32>,
    #[serde(default)]
    entry_order_type: String,
    #[serde(default)]
    entry_order_types: Vec<String>,
    #[serde(default)]
    entry_context: String,
    #[serde(default)]
    entry_decision_id: Option<String>,
    // Stable identifier for the lifetime of this strategy/symbol position.
    // It is initialized from the first entry decision and survives add-on fills.
    #[serde(default)]
    trade_id: Option<String>,
    #[serde(default)]
    lifecycle_identity: Option<CanonicalLifecycleIdentity>,
    #[serde(default)]
    #[serde(alias = "research_strategy")]
    strategy: Option<String>,
    #[serde(default)]
    strategy_decision: Option<serde_json::Value>,
    /// Immutable QEPR configuration captured when this position first opened.
    /// Kept separate from mutable legacy learning/profile state.
    #[serde(default)]
    candidate_configuration_snapshot: Option<serde_json::Value>,
    #[serde(default)]
    scout_entry: bool,
    #[serde(default)]
    exploratory: bool,
    #[serde(default)]
    horizon_take_profit_percent: Option<f64>,
    #[serde(default)]
    stop_loss_percent: Option<f64>,
    #[serde(default)]
    take_profit_percent: Option<f64>,
    /// Snapshot of the exit parameters chosen by the strategy profile at entry.
    /// This is provenance, not a second execution policy.
    #[serde(default)]
    exit_parameter_provenance: Option<serde_json::Value>,
    /// Decision-time executable quote/depth and exact arm identity retained
    /// until the authoritative trade outcome is sent to Learning.
    #[serde(default)]
    executable_entry_context: Option<serde_json::Value>,
    /// Stable internal lot key for an exploratory Scout arm. The public
    /// `strategy` field remains the canonical strategy/profile identity.
    #[serde(default)]
    scout_arm_position_key: Option<String>,
    #[serde(default)]
    take_profit_deferred_at_ms: Option<u64>,
    #[serde(default, alias = "scout_profit_peak_return_percent")]
    profit_protection_peak_return_percent: Option<f64>,
    /// Best net executable return observed after the profile-scoped trailing
    /// threshold was selected. Kept separate from profit-protection state.
    #[serde(default)]
    trailing_peak_return_percent: Option<f64>,
    /// Monotonic activation state for the entry-captured breakeven policy.
    #[serde(default)]
    breakeven_protection_activated: bool,
    #[serde(default)]
    thesis_failure_confirmation_count: u32,
    #[serde(default)]
    thesis_failure_last_signal_timestamp_ms: u64,
    #[serde(default)]
    protective_stops: Vec<ProtectiveStop>,
    /// A persisted open position crossed a process restart, so observations
    /// from before and after the interruption cannot be treated as continuous.
    #[serde(default, alias = "price_path_restart_interrupted")]
    excursion_continuity_uncertain: bool,
    /// Current running scalar excursions are operational summaries, not a price path.
    #[serde(default, alias = "price_path_gross_mfe_percent")]
    running_mfe_percent: Option<f64>,
    #[serde(default, alias = "price_path_gross_mae_percent")]
    running_mae_percent: Option<f64>,
    #[serde(default, alias = "price_path_gross_mfe_at_ms")]
    running_mfe_at_ms: Option<u64>,
    #[serde(default, alias = "price_path_gross_mae_at_ms")]
    running_mae_at_ms: Option<u64>,
    #[serde(default, alias = "price_path_event_metrics_complete")]
    excursion_continuity_complete: bool,
    #[serde(default, alias = "price_path_last_event_quote_source_system")]
    last_mark_source_system: Option<String>,
    #[serde(default, alias = "price_path_last_event_quote_source_epoch")]
    last_mark_source_epoch: Option<String>,
    #[serde(default, alias = "price_path_last_event_quote_source_cursor")]
    last_mark_source_cursor: Option<u64>,
    #[serde(default, alias = "price_path_last_event_quote_source_record_id")]
    last_mark_source_record_id: Option<String>,
    #[serde(default, alias = "price_path_last_event_timestamp_ms")]
    last_mark_timestamp_ms: Option<u64>,
    #[serde(default)]
    entry_timestamp_ms: u64,
}

fn scout_assignment_for_signal(signal: &Signal) -> Option<ScoutExecutionAssignment> {
    serde_json::from_value(
        signal
            .strategy_decision
            .as_ref()?
            .get("scout_execution_assignment")?
            .clone(),
    )
    .ok()
}

fn strategy_position_key(strategy: &str, assignment: Option<&ScoutExecutionAssignment>) -> String {
    let Some(assignment) = assignment else {
        return strategy.to_owned();
    };
    let identity = serde_json::to_vec(&(
        assignment.opportunity_cluster_id.as_str(),
        assignment.comparison_id.as_str(),
        assignment.arm_id.as_str(),
    ))
    .unwrap_or_default();
    use sha2::Digest;
    let digest = sha2::Sha256::digest(identity);
    format!("{strategy}::scout-arm:v1:{:x}", digest)
}

fn canonical_strategy_from_position_key(position_key: &str) -> &str {
    position_key
        .split_once("::scout-arm:v1:")
        .map(|(strategy, _)| strategy)
        .unwrap_or(position_key)
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct InitialRiskReference {
    schema_version: u16,
    quote_currency: Option<String>,
    stop_loss_percent: Option<f64>,
    quote_amount: Option<f64>,
    fill_ids: Vec<String>,
    status: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct PositionEntryFillLink {
    fill_id: String,
    /// Exact Position Management trade-row identity for this stable fill ID.
    #[serde(default)]
    position_manager_row_id: Option<String>,
    client_order_id: String,
    symbol: String,
    side: String,
    quantity: f64,
    execution_price: f64,
    /// Authoritative Position Management fill timestamp; absent on legacy rows.
    #[serde(default)]
    timestamp_ms: Option<u64>,
    /// Paper Exchange's authoritative source-recorded execution timestamp,
    /// distinct from PM's handler/bookkeeping timestamp.
    #[serde(default)]
    paper_exchange_recorded_at_utc_ms: Option<u64>,
    /// Point-in-time PM execution-quality reference captured with this fill.
    #[serde(default)]
    decision_timestamp_ms: Option<u64>,
    #[serde(default)]
    decision_price: Option<f64>,
    #[serde(default)]
    decision_mid_price: Option<f64>,
    /// Favorable-positive per-unit slippage reported by Position Management.
    #[serde(default)]
    slippage: Option<f64>,
    #[serde(default)]
    slippage_bps: Option<f64>,
    fee_known: bool,
    fee_amount: Option<f64>,
    fee_currency: Option<String>,
    /// Match identity is retained separately from PM fee accounting.
    #[serde(default)]
    paper_exchange_schema_version: Option<String>,
    #[serde(default)]
    paper_exchange_source_epoch: Option<String>,
    #[serde(default)]
    paper_exchange_source_cursor: Option<u64>,
    #[serde(default)]
    paper_exchange_request_fingerprint: Option<String>,
    #[serde(default)]
    paper_exchange_execution_id: Option<String>,
    #[serde(default)]
    paper_exchange_source_quantity: Option<f64>,
    #[serde(default)]
    paper_exchange_source_price: Option<f64>,
    #[serde(default)]
    paper_exchange_source_complete: Option<bool>,
    /// Independent Paper Exchange schedule evidence, retained separately from
    /// PM's fee amount/currency accounting projection.
    #[serde(default)]
    paper_exchange_fee_amount: Option<f64>,
    #[serde(default)]
    paper_exchange_fee_currency: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_id: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_version: Option<String>,
    #[serde(default)]
    paper_exchange_fee_order_class: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_evidence: Option<serde_json::Value>,
    /// Exact same-fill Paper Exchange FX receipt retained for Learning's
    /// after-cost quote-currency conversion checks.
    #[serde(default)]
    paper_exchange_fx_evidence: Option<serde_json::Value>,
    /// Exact PM same-fill action cashflow FX snapshot, independently retained
    /// from the Paper Exchange settlement receipt.
    #[serde(default)]
    action_fill_cashflow_evidence: Option<serde_json::Value>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct ProtectiveStop {
    barrier_id: String,
    #[serde(default)]
    strategy: String,
    order_timestamp: u64,
    quantity: f64,
    processed_quantity: f64,
    processed_notional: f64,
    processed_fee: f64,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct LearningStats {
    samples: usize,
    positive: usize,
    realized_pnl: f64,
    #[serde(default)]
    updated_at_ms: u64,
    #[serde(default)]
    daily_utc_day: String,
    #[serde(default)]
    daily_samples: usize,
    #[serde(default)]
    daily_positive: usize,
    #[serde(default)]
    daily_realized_pnl: f64,
    // Ordered recent outcomes used by strategy sizing so old results cannot dominate
    // current win-rate or net-P&L estimates.
    #[serde(default)]
    recent_trade_pnls: Vec<(u64, f64)>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct ExecutionLearningStats {
    samples: usize,
    filled_samples: usize,
    fill_rate_total: f64,
    cost_notional: f64,
    all_in_cost_notional_bps: f64,
    #[serde(default)]
    updated_at_ms: u64,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum PendingSignalKind {
    Daily,
    Live,
}

type PendingSignalQueue = BTreeMap<(PendingSignalKind, String), Dashboard>;

// A feed may report a large universe, while the cycle worker can submit only
// a small batch per pass. Keep the freshest symbols while bounding retained
// dashboards during bursts or malformed/unexpected symbol floods.
const DEFAULT_MAX_PENDING_LIVE_SIGNAL_ITEMS: usize = 256;
const MAX_PENDING_SIGNAL_DASHBOARD_BYTES: usize = 256 * 1024;
// Keep queued reports for the same window used by entry freshness. Cycle-slot
// contention can outlast two seconds; the entry path rechecks freshness before
// sizing and again immediately before order creation.
const MAX_LIVE_SIGNAL_QUEUE_AGE_MS: u64 = MAX_SIGNAL_AGE_SECONDS * 1_000;

fn max_pending_live_signal_items() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("AUTO_TRADER_MAX_PENDING_LIVE_SIGNAL_ITEMS")
            .or_else(|_| std::env::var("AUTO_TRADER_MAX_PENDING_LIVE_SYMBOLS"))
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_MAX_PENDING_LIVE_SIGNAL_ITEMS)
    })
}

#[cfg(test)]
fn queue_pending_signal(
    queue: &mut PendingSignalQueue,
    kind: PendingSignalKind,
    symbol: String,
    dashboard: Dashboard,
) {
    queue_pending_signal_with_cap(
        queue,
        kind,
        symbol,
        dashboard,
        max_pending_live_signal_items(),
    );
}

#[cfg(test)]
fn queue_pending_signal_with_cap(
    queue: &mut PendingSignalQueue,
    kind: PendingSignalKind,
    symbol: String,
    dashboard: Dashboard,
    live_cap: usize,
) {
    queue_pending_signal_with_key(queue, kind, symbol.clone(), symbol, dashboard, live_cap);
}

fn queue_pending_signal_with_key(
    queue: &mut PendingSignalQueue,
    kind: PendingSignalKind,
    queue_key: String,
    market_symbol: String,
    mut dashboard: Dashboard,
    live_cap: usize,
) {
    retain_pending_dashboard_market(&mut dashboard, &market_symbol);
    if pending_signal_dashboard_bytes(&dashboard) > MAX_PENDING_SIGNAL_DASHBOARD_BYTES {
        return;
    }
    let key = (kind, queue_key);
    let incoming_timestamp = dashboard
        .best
        .iter()
        .map(|signal| signal.timestamp)
        .max()
        .unwrap_or_default();
    match queue.entry(key) {
        std::collections::btree_map::Entry::Occupied(mut entry) => {
            let existing_timestamp = entry
                .get()
                .best
                .iter()
                .map(|signal| signal.timestamp)
                .max()
                .unwrap_or_default();
            if incoming_timestamp >= existing_timestamp {
                dashboard.queued_at = Some(Instant::now());
                entry.insert(dashboard);
            }
        }
        std::collections::btree_map::Entry::Vacant(entry) => {
            dashboard.queued_at = Some(Instant::now());
            entry.insert(dashboard);
        }
    }
    let pending_count = queue
        .keys()
        .filter(|(queued_kind, _)| *queued_kind == kind)
        .count();
    if pending_count > live_cap {
        let oldest = queue
            .iter()
            .filter(|((queued_kind, _), _)| *queued_kind == kind)
            .min_by_key(|((_, symbol), dashboard)| {
                (
                    dashboard
                        .best
                        .iter()
                        .map(|signal| signal.timestamp)
                        .max()
                        .unwrap_or_default(),
                    symbol.as_str(),
                )
            })
            .map(|(key, _)| key.clone());
        if let Some(oldest) = oldest {
            queue.remove(&oldest);
        }
    }
}

fn retain_pending_dashboard_market(dashboard: &mut Dashboard, symbol: &str) {
    let market = dashboard.markets.get(symbol).cloned();
    dashboard.markets = Arc::new(
        market
            .map(|market| BTreeMap::from([(symbol.to_owned(), market)]))
            .unwrap_or_default(),
    );
}

fn pending_signal_dashboard_bytes(dashboard: &Dashboard) -> usize {
    serde_json::to_vec(&dashboard.best)
        .map_or(usize::MAX, |bytes| bytes.len())
        .saturating_add(
            serde_json::to_vec(dashboard.markets.as_ref()).map_or(usize::MAX, |bytes| bytes.len()),
        )
        .saturating_add(std::mem::size_of::<Dashboard>())
}

#[cfg(test)]
fn take_next_pending_signal(queue: &mut PendingSignalQueue) -> Option<Dashboard> {
    // The worker submits one symbol at a time, and an order round trip can take
    // close to a second. Process the freshest queued snapshot first so backlog
    // does not make the most actionable signals stale before they reach sizing.
    let key = queue
        .iter()
        .max_by_key(|((kind, symbol), dashboard)| {
            let timestamp = dashboard
                .best
                .iter()
                .map(|signal| signal.timestamp)
                .max()
                .unwrap_or_default();
            (
                timestamp,
                std::cmp::Reverse(*kind),
                std::cmp::Reverse(symbol.as_str()),
            )
        })
        .map(|(key, _)| key.clone())?;
    let mut dashboard = queue.remove(&key)?;
    dashboard.queue_wait_ms = dashboard
        .queued_at
        .take()
        .map(|queued_at| queued_at.elapsed().as_secs_f64() * 1_000.0);
    Some(dashboard)
}

fn discard_expired_live_signal_dashboards(queue: &mut PendingSignalQueue, now_ms: u64) -> usize {
    let mut stale_directional_count = 0;
    queue.retain(|(kind, _), dashboard| {
        if *kind != PendingSignalKind::Live {
            return true;
        }
        dashboard.best.retain(|signal| {
            let fresh = !signal.stale
                && now_ms.saturating_sub(signal.timestamp) <= MAX_LIVE_SIGNAL_QUEUE_AGE_MS;
            if !fresh && matches!(signal.direction.as_str(), "bullish" | "bearish") {
                stale_directional_count += 1;
            }
            fresh
        });
        !dashboard.best.is_empty()
    });
    stale_directional_count
}

fn take_next_pending_signal_batch(
    queue: &mut PendingSignalQueue,
    max_signals: usize,
) -> Option<Dashboard> {
    let mut keys = queue
        .iter()
        .map(|(key, dashboard)| {
            let timestamp = dashboard
                .best
                .iter()
                .map(|signal| signal.timestamp)
                .max()
                .unwrap_or_default();
            (key.clone(), timestamp)
        })
        .collect::<Vec<_>>();
    keys.sort_by(|(left_key, left_timestamp), (right_key, right_timestamp)| {
        right_timestamp
            .cmp(left_timestamp)
            .then_with(|| left_key.cmp(right_key))
    });
    keys.truncate(max_signals.max(1));

    let mut dashboards = keys
        .into_iter()
        .filter_map(|(key, _)| queue.remove(&key))
        .collect::<Vec<_>>();
    if dashboards.is_empty() {
        return None;
    }

    let mut batch = dashboards.remove(0);
    let mut markets = batch.markets.as_ref().clone();
    let mut oldest_queued_at = batch.queued_at.take();
    for dashboard in dashboards {
        batch.best.extend(dashboard.best);
        for (symbol, market) in dashboard.markets.iter() {
            markets
                .entry(symbol.clone())
                .or_insert_with(|| market.clone());
        }
        if let Some(queued_at) = dashboard.queued_at {
            oldest_queued_at =
                Some(oldest_queued_at.map_or(queued_at, |oldest| oldest.min(queued_at)));
        }
    }
    batch.markets = Arc::new(markets);
    batch.queued_at = oldest_queued_at;
    batch.queue_wait_ms = batch
        .queued_at
        .take()
        .map(|queued_at| queued_at.elapsed().as_secs_f64() * 1_000.0);
    Some(batch)
}

#[cfg(test)]
mod pending_signal_queue_tests {
    use super::*;

    fn dashboard(daily: bool) -> Dashboard {
        Dashboard {
            best: vec![Signal {
                range_location: None,
                symbol: "BNB-USDT".into(),
                direction: "bullish".into(),
                strength: 1.0,
                timestamp: 1,
                stale: false,
                score: 1.0,
                ranging_probability: None,
                components: SignalComponents::default(),
                strategy_candidate: daily,
                strategy: None,
                strategy_decision: None,
                market_regime: None,
                market_state: None,
                news_attribution: None,
                entry_gate: None,
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
            }],
            markets: Arc::new(BTreeMap::new()),
            queued_at: None,
            queue_wait_ms: None,
        }
    }

    fn strategy_signal(symbol: &str, timestamp: u64) -> Signal {
        Signal {
            range_location: None,
            symbol: symbol.into(),
            direction: "bullish".into(),
            strength: 1.0,
            timestamp,
            stale: false,
            score: 1.0,
            ranging_probability: None,
            components: SignalComponents::default(),
            strategy_candidate: true,
            strategy: Some("live-momentum".into()),
            strategy_decision: None,
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    #[test]
    fn latest_strategy_signal_cache_keeps_only_the_freshest_signal_and_expires_old_keys() {
        let key = ("BTC-USDT".to_owned(), "live-momentum".to_owned());
        let mut latest = BTreeMap::from([(
            key.clone(),
            vec![
                strategy_signal("BTC-USDT", 198_000),
                strategy_signal("BTC-USDT", 199_000),
            ],
        )]);
        latest.insert(
            ("OLD-USDT".into(), "live-momentum".into()),
            vec![strategy_signal("OLD-USDT", 1)],
        );

        bound_latest_strategy_signals(&mut latest, &BTreeSet::from([key.clone()]), 200_000);

        assert_eq!(latest.len(), 1);
        assert_eq!(latest[&key].len(), 1);
        assert_eq!(latest[&key][0].timestamp, 199_000);
    }

    #[test]
    fn daily_and_live_signals_use_independent_queues() {
        let mut daily_queue = PendingSignalQueue::new();
        let mut live_queue = PendingSignalQueue::new();
        queue_pending_signal(
            &mut daily_queue,
            PendingSignalKind::Daily,
            "BNB-USDT".into(),
            dashboard(true),
        );
        queue_pending_signal(
            &mut live_queue,
            PendingSignalKind::Live,
            "BNB-USDT".into(),
            dashboard(false),
        );
        queue_pending_signal(
            &mut live_queue,
            PendingSignalKind::Live,
            "BNB-USDT".into(),
            dashboard(false),
        );

        assert_eq!(daily_queue.len(), 1);
        assert_eq!(live_queue.len(), 1);
        assert!(!take_next_pending_signal(&mut live_queue).unwrap().best[0].strategy_candidate);
        assert!(take_next_pending_signal(&mut daily_queue).unwrap().best[0].strategy_candidate);
    }

    #[test]
    fn live_signal_batch_takes_freshest_symbols_and_merges_their_market_books() {
        let mut queue = PendingSignalQueue::new();
        for (symbol, timestamp) in [("BTC-USDT", 10), ("ETH-USDT", 30), ("SOL-USDT", 20)] {
            let mut dashboard = dashboard(false);
            dashboard.best[0].symbol = symbol.into();
            dashboard.best[0].timestamp = timestamp;
            dashboard.markets = Arc::new(BTreeMap::from([(
                symbol.into(),
                serde_json::json!({ "updated_at_ms": timestamp }),
            )]));
            queue_pending_signal(
                &mut queue,
                PendingSignalKind::Live,
                symbol.into(),
                dashboard,
            );
        }

        let batch = take_next_pending_signal_batch(&mut queue, 2).unwrap();
        assert_eq!(
            batch
                .best
                .iter()
                .map(|signal| signal.symbol.as_str())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from(["ETH-USDT", "SOL-USDT"])
        );
        assert!(batch.markets.contains_key("ETH-USDT"));
        assert!(batch.markets.contains_key("SOL-USDT"));
        assert_eq!(queue.len(), 1);
        assert!(queue.contains_key(&(PendingSignalKind::Live, "BTC-USDT".into())));
    }

    #[test]
    fn pending_signal_queue_discards_oldest_live_symbols_at_capacity() {
        let mut queue = PendingSignalQueue::new();
        queue_pending_signal_with_cap(
            &mut queue,
            PendingSignalKind::Daily,
            "DAILY-KEEP".into(),
            dashboard(true),
            2,
        );
        for timestamp in 1..=3 {
            let symbol = format!("ASSET-{timestamp}");
            let mut dashboard = dashboard(false);
            dashboard.best[0].symbol = symbol.clone();
            dashboard.best[0].timestamp = timestamp;
            queue_pending_signal_with_cap(
                &mut queue,
                PendingSignalKind::Live,
                symbol,
                dashboard,
                2,
            );
        }

        assert_eq!(queue.len(), 3);
        assert!(queue.contains_key(&(PendingSignalKind::Daily, "DAILY-KEEP".into())));
        assert!(!queue.contains_key(&(PendingSignalKind::Live, "ASSET-1".into())));
        assert!(queue.contains_key(&(PendingSignalKind::Live, "ASSET-3".into())));
    }

    #[test]
    fn pending_signal_queue_keeps_only_each_symbol_market_and_merges_batch_books() {
        let full_markets = Arc::new(BTreeMap::from([
            (
                "BTC-USDT".into(),
                serde_json::json!({"bids":[{"price":100.0,"size":1.0}]}),
            ),
            (
                "ETH-USDT".into(),
                serde_json::json!({"bids":[{"price":50.0,"size":2.0}]}),
            ),
            (
                "SOL-USDT".into(),
                serde_json::json!({"bids":[{"price":25.0,"size":3.0}]}),
            ),
        ]));
        let mut queue = PendingSignalQueue::new();
        for symbol in ["BTC-USDT", "ETH-USDT"] {
            let mut item = dashboard(false);
            item.best[0].symbol = symbol.into();
            item.markets = Arc::clone(&full_markets);
            queue_pending_signal_with_cap(
                &mut queue,
                PendingSignalKind::Live,
                symbol.into(),
                item,
                256,
            );
            let queued = &queue[&(PendingSignalKind::Live, symbol.into())];
            assert_eq!(queued.markets.len(), 1);
            assert!(queued.markets.contains_key(symbol));
        }

        let batch = take_next_pending_signal_batch(&mut queue, 2).unwrap();
        assert_eq!(batch.markets.len(), 2);
        assert!(batch.markets.contains_key("BTC-USDT"));
        assert!(batch.markets.contains_key("ETH-USDT"));
        assert!(!batch.markets.contains_key("SOL-USDT"));
    }

    #[test]
    fn pending_signal_queue_rejects_an_oversized_per_symbol_dashboard() {
        let mut item = dashboard(false);
        item.markets = Arc::new(BTreeMap::from([(
            "BNB-USDT".into(),
            serde_json::json!({"padding":"x".repeat(MAX_PENDING_SIGNAL_DASHBOARD_BYTES)}),
        )]));
        let mut queue = PendingSignalQueue::new();
        queue_pending_signal_with_cap(
            &mut queue,
            PendingSignalKind::Live,
            "BNB-USDT".into(),
            item,
            256,
        );
        assert!(queue.is_empty());
    }

    #[test]
    fn same_symbol_update_replaces_older_snapshot_without_growing_queue() {
        let mut queue = PendingSignalQueue::new();
        for timestamp in [2, 1] {
            let mut dashboard = dashboard(false);
            dashboard.best[0].timestamp = timestamp;
            queue_pending_signal_with_cap(
                &mut queue,
                PendingSignalKind::Live,
                "BTC-USDT".into(),
                dashboard,
                1,
            );
        }

        assert_eq!(queue.len(), 1);
        assert_eq!(queue.values().next().unwrap().best[0].timestamp, 2);
        assert!(queue.values().next().unwrap().queued_at.is_some());
    }

    #[test]
    fn expired_live_signals_are_removed_before_freshest_batch_selection() {
        let mut queue = PendingSignalQueue::new();
        queue_pending_signal_with_key(
            &mut queue,
            PendingSignalKind::Live,
            "old-symbol|live-momentum".into(),
            "old-symbol".into(),
            Dashboard {
                best: vec![strategy_signal("OLD-USDT", 79_999)],
                markets: Arc::new(BTreeMap::new()),
                queued_at: None,
                queue_wait_ms: None,
            },
            10,
        );
        queue_pending_signal_with_key(
            &mut queue,
            PendingSignalKind::Live,
            "fresh-symbol|live-momentum".into(),
            "fresh-symbol".into(),
            Dashboard {
                best: vec![strategy_signal("FRESH-USDT", 80_000)],
                markets: Arc::new(BTreeMap::new()),
                queued_at: None,
                queue_wait_ms: None,
            },
            10,
        );

        let dropped = discard_expired_live_signal_dashboards(&mut queue, 100_000);

        assert_eq!(dropped, 1);
        assert_eq!(queue.len(), 1);
        let selected = take_next_pending_signal_batch(&mut queue, 1).unwrap();
        assert_eq!(selected.best[0].symbol, "FRESH-USDT");
    }

    #[test]
    fn batched_signal_retains_queue_wait_measurement() {
        let mut queue = PendingSignalQueue::new();
        queue_pending_signal_with_cap(
            &mut queue,
            PendingSignalKind::Live,
            "BTC-USDT".into(),
            dashboard(false),
            1,
        );
        let batch = take_next_pending_signal_batch(&mut queue, 1).unwrap();
        assert!(batch.queue_wait_ms.is_some_and(|wait| wait >= 0.0));
    }
}
