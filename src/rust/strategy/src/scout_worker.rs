use crate::worker_metrics::{WorkerMetrics, serve_metrics};
use anyhow::{Context, bail};
use axum::{Router, body::Body, extract::DefaultBodyLimit};
use futures_util::{Stream, StreamExt, stream};
use http_body_util::BodyExt;
use rsocket_rust::{prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::{WebsocketClientTransport, WebsocketServerTransport};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::{io::Read, path::PathBuf, pin::Pin, sync::Arc};
use strategies::{
    MAX_REPLAY_SIGNALS, MAX_SCOUT_CANDIDATE_BATCH_RECONCILIATION_IDS, ScoutCandidateBatch,
    ScoutCoordinatorRequest, ScoutCoordinatorResponse, ScoutDataUpdate, ScoutStreamEnvelope,
    ScoutStreamSubscription, ScoutWorkAssignment, ScoutWorkDecision, ScoutWorkMode,
    ScoutWorkResult, ScoutWorkerHttpMethod, ScoutWorkerRequest, ScoutWorkerResponse,
    ScoutWorkerRouteCommand, ScoutWorkerRouteResult, Strategy, StrategyDecision, StrategyInput,
    StrategyReplayDecisionPoint, StrategyReplayRequest, StrategyReplayResponse,
    canonical_scout_candidate_batch_payload_hash_from_serialized,
    hex_scout_candidate_batch_payload_hash, reconcile_scout_candidate_batch_receipts,
    request_scout_candidate_batch, serialize_scout_candidate_batch_durable,
};
use tokio::sync::{Mutex, Notify, Semaphore, oneshot};
use tower::ServiceExt;

const SCOUT_LEARNING_CANDIDATE_BATCH_SIGNALS: usize = 8;
const SCOUT_LEARNING_CANDIDATE_MAX_IN_FLIGHT: usize = 4;
const SCOUT_LEARNING_CANDIDATE_PENDING_ROWS: usize = 4_096;
const SCOUT_LEARNING_CANDIDATE_PENDING_BYTES: usize = 32 * 1024 * 1024;
const SCOUT_LEARNING_CANDIDATE_MAX_BATCH_BYTES: usize = 256 * 1024;
const SCOUT_LEARNING_CANDIDATE_REQUEST_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(10);

fn scout_worker_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

/// Per-process bounds and storage settings for one strategy partition.
#[derive(Clone, Debug)]
pub struct ScoutWorkerConfig {
    pub strategy: Strategy,
    pub listen_addr: String,
    pub state_path: PathBuf,
    pub max_in_flight: usize,
    pub max_payload_bytes: usize,
    pub max_persisted_results: usize,
    pub metrics_listen_addr: String,
    pub insights_stream_url: String,
    /// Insights request-response endpoint for internal routes. The stream URL
    /// above is a separate server and cannot serve `/internal/*` queries.
    pub insights_rpc_url: String,
    pub learning_stream_url: String,
}

impl ScoutWorkerConfig {
    pub fn from_env(strategy: Strategy) -> anyhow::Result<Self> {
        let strategy_name = strategy.as_str();
        let listen_addr =
            std::env::var("SCOUT_WORKER_LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:10200".into());
        let state_path = std::env::var_os("SCOUT_WORKER_STATE_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("scout-worker-{strategy_name}.sqlite")));
        let max_in_flight = env_usize("SCOUT_WORKER_MAX_IN_FLIGHT", 1)?;
        let max_payload_bytes = env_usize("SCOUT_WORKER_MAX_PAYLOAD_BYTES", 1_048_576)?;
        let max_persisted_results = env_usize("SCOUT_WORKER_MAX_PERSISTED_RESULTS", 10_000)?;
        let metrics_listen_addr = std::env::var("STRATEGY_METRICS_LISTEN_ADDR")
            .unwrap_or_else(|_| "0.0.0.0:10202".into());
        let insights_stream_url = std::env::var("INSIGHTS_STRATEGY_STREAM_URL")
            .unwrap_or_else(|_| "ws://insights:10004".into());
        let insights_rpc_url = std::env::var("INSIGHTS_RPC_RSOCKET_URL")
            .unwrap_or_else(|_| "ws://insights:10007".into());
        let learning_stream_url = std::env::var("LEARNING_SCOUT_STREAM_URL")
            .or_else(|_| std::env::var("LEARNING_RSOCKET_URL"))
            .unwrap_or_else(|_| "ws://learning:10010".into());
        if max_in_flight == 0
            || max_payload_bytes == 0
            || max_persisted_results == 0
            || max_persisted_results > i64::MAX as usize
        {
            bail!("Scout worker limits must be positive");
        }
        Ok(Self {
            strategy,
            listen_addr,
            state_path,
            max_in_flight,
            max_payload_bytes,
            max_persisted_results,
            metrics_listen_addr,
            insights_stream_url,
            insights_rpc_url,
            learning_stream_url,
        })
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

fn reset_stale_in_flight_learning_candidate_batches(
    connection: &Connection,
) -> rusqlite::Result<usize> {
    connection.execute(
        "UPDATE scout_learning_candidate_batches SET in_flight = 0 WHERE in_flight = 1",
        [],
    )
}

struct StrategyWorker {
    config: ScoutWorkerConfig,
    connection: Arc<Mutex<Connection>>,
    in_flight: Arc<Semaphore>,
    replay_in_flight: Arc<Semaphore>,
    router: Router,
    metrics: Arc<WorkerMetrics>,
    latest_updates: Arc<std::sync::RwLock<BTreeMap<String, ScoutDataUpdate>>>,
    learning_candidate_batch_wake: Arc<Notify>,
    learning_candidate_capacity_wake: Arc<Notify>,
}

impl StrategyWorker {
    fn open(config: ScoutWorkerConfig) -> anyhow::Result<Self> {
        if let Some(parent) = config.state_path.parent() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!(
                    "could not create worker state directory {}",
                    parent.display()
                )
            })?;
        }
        let connection = Connection::open(&config.state_path).with_context(|| {
            format!(
                "could not open worker state {}",
                config.state_path.display()
            )
        })?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA journal_size_limit=1048576;
             CREATE TABLE IF NOT EXISTS scout_worker_results (
                 assignment_id TEXT PRIMARY KEY,
                 request_hash BLOB NOT NULL,
                 result_json BLOB NOT NULL,
                 completed_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS scout_learning_candidate_batches (
                 sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                 request_id TEXT NOT NULL UNIQUE,
                 request_hash BLOB NOT NULL,
                 payload_json BLOB NOT NULL,
                 created_at_ms INTEGER NOT NULL,
                 in_flight INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS scout_learning_candidate_batches_fifo
                 ON scout_learning_candidate_batches(in_flight, sequence);",
        )?;
        reset_stale_in_flight_learning_candidate_batches(&connection).with_context(|| {
            format!(
                "could not recover in-flight Learning Scout candidate batches in {}",
                config.state_path.display()
            )
        })?;
        Ok(Self {
            in_flight: Arc::new(Semaphore::new(config.max_in_flight)),
            replay_in_flight: Arc::new(Semaphore::new(1)),
            connection: Arc::new(Mutex::new(connection)),
            router: crate::scouts::strategy_worker_router_with_endpoints(
                config.strategy,
                config.state_path.clone(),
                config.learning_stream_url.clone(),
                config.insights_rpc_url.clone(),
            )
            // Insights batches are intentionally allowed up to the worker limit;
            // Axum's default JSON extractor limit is smaller than that setting.
            .layer(DefaultBodyLimit::max(config.max_payload_bytes)),
            metrics: WorkerMetrics::new(
                "scout",
                config.strategy.as_str(),
                Some(config.state_path.clone()),
            ),
            latest_updates: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            learning_candidate_batch_wake: Arc::new(Notify::new()),
            learning_candidate_capacity_wake: Arc::new(Notify::new()),
            config,
        })
    }

    async fn enqueue_learning_candidate_batch(
        &self,
        batch: ScoutCandidateBatch,
    ) -> anyhow::Result<()> {
        let payload = serialize_scout_candidate_batch_durable(&batch)?;
        anyhow::ensure!(
            payload.len() <= SCOUT_LEARNING_CANDIDATE_MAX_BATCH_BYTES,
            "Learning Scout Evaluate batch exceeds its durable queue payload bound"
        );
        let request_hash = canonical_scout_candidate_batch_payload_hash_from_serialized(&payload)?;
        loop {
            let capacity = self.learning_candidate_capacity_wake.notified();
            let persisted = {
                let mut connection = self.connection.lock().await;
                persist_learning_candidate_batch(
                    &mut connection,
                    &batch.request_id,
                    &request_hash,
                    &payload,
                    SCOUT_LEARNING_CANDIDATE_PENDING_ROWS,
                    SCOUT_LEARNING_CANDIDATE_PENDING_BYTES,
                )
                .with_context(|| {
                    format!(
                        "could not persist Learning Scout Evaluate batch {}",
                        batch.request_id
                    )
                })?
            };
            match persisted {
                CandidateBatchPersistStatus::Inserted | CandidateBatchPersistStatus::Duplicate => {
                    self.learning_candidate_batch_wake.notify_one();
                    return Ok(());
                }
                CandidateBatchPersistStatus::Full => {
                    let (rows, bytes, oldest_age_ms) = {
                        let connection = self.connection.lock().await;
                        learning_candidate_queue_snapshot(&connection)?
                    };
                    eprintln!(
                        "WARN Learning Scout Evaluate durable queue saturated: request_id={} pending_batches={} pending_bytes={} oldest_age_ms={}",
                        batch.request_id, rows, bytes, oldest_age_ms
                    );
                    capacity.await;
                }
            }
        }
    }

    async fn claim_oldest_learning_candidate_batch(
        &self,
    ) -> anyhow::Result<Option<(ScoutCandidateBatch, Vec<u8>, u64)>> {
        let mut connection = self.connection.lock().await;
        claim_oldest_learning_candidate_batch(&mut connection)
    }

    async fn pending_learning_candidate_request_ids(&self) -> anyhow::Result<Vec<String>> {
        let connection = self.connection.lock().await;
        let mut statement = connection.prepare(
            "SELECT request_id FROM scout_learning_candidate_batches ORDER BY sequence ASC",
        )?;
        let ids = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        anyhow::ensure!(
            ids.len() <= MAX_SCOUT_CANDIDATE_BATCH_RECONCILIATION_IDS,
            "Scout Learning candidate outbox exceeds receipt reconciliation bound"
        );
        Ok(ids)
    }

    async fn acknowledge_learning_candidate_batch(
        &self,
        request_id: &str,
        request_hash: &[u8],
    ) -> anyhow::Result<()> {
        let connection = self.connection.lock().await;
        let deleted = connection.execute(
            "DELETE FROM scout_learning_candidate_batches WHERE request_id = ?1 AND request_hash = ?2",
            params![request_id, request_hash],
        )?;
        anyhow::ensure!(
            deleted == 1,
            "Learning Scout Evaluate batch changed before acknowledgement"
        );
        self.learning_candidate_capacity_wake.notify_one();
        Ok(())
    }

    async fn execute(&self, payload: &[u8]) -> anyhow::Result<ScoutWorkResult> {
        if payload.len() > self.config.max_payload_bytes {
            bail!("Scout assignment exceeds the configured payload limit");
        }
        let assignment: ScoutWorkAssignment =
            serde_json::from_slice(payload).context("invalid Scout work assignment payload")?;
        if assignment.assignment_id.trim().is_empty() || assignment.symbol.trim().is_empty() {
            bail!("Scout assignment ID and symbol are required");
        }
        if assignment.strategy != self.config.strategy {
            bail!(
                "assignment for {} was sent to {} worker",
                assignment.strategy.as_str(),
                self.config.strategy.as_str()
            );
        }
        if assignment.candidate["symbol"].as_str() != Some(&assignment.symbol) {
            bail!("assignment symbol does not match candidate symbol");
        }
        if let Some(candidate_strategy) = assignment.candidate["strategy"].as_str() {
            let candidate_strategy = Strategy::from_name(candidate_strategy)
                .context("candidate contains an unknown strategy")?;
            if candidate_strategy != assignment.strategy {
                bail!("assignment strategy does not match candidate strategy");
            }
        }

        // Reject excess work immediately instead of retaining an unbounded
        // queue of decoded request payloads in each isolated process.
        let _permit = Arc::clone(&self.in_flight)
            .try_acquire_owned()
            .map_err(|_| anyhow::anyhow!("strategy worker is at its configured in-flight limit"))?;
        let config = self.config.clone();
        let connection = Arc::clone(&self.connection);
        tokio::task::spawn_blocking(move || execute_and_persist(connection, config, assignment))
            .await
            .context("Scout evaluation task failed")?
    }

    async fn route(
        &self,
        command: ScoutWorkerRouteCommand,
    ) -> anyhow::Result<ScoutWorkerRouteResult> {
        self.dispatch_local_route(command, true).await
    }

    /// Dispatch local Insights routes without consuming Learning's bounded
    /// assignment lane. Live stream updates are batched by the subscription.
    async fn route_insight_update(
        &self,
        command: ScoutWorkerRouteCommand,
    ) -> anyhow::Result<ScoutWorkerRouteResult> {
        let started = std::time::Instant::now();
        let result = self.dispatch_local_route(command, false).await;
        self.metrics
            .record_insight_route_latency(started.elapsed().as_nanos() as u64);
        result
    }

    async fn dispatch_local_route(
        &self,
        command: ScoutWorkerRouteCommand,
        reserve_assignment_capacity: bool,
    ) -> anyhow::Result<ScoutWorkerRouteResult> {
        if command.strategy != self.config.strategy {
            bail!("lifecycle command was routed to the wrong strategy worker");
        }
        if command.request_id.trim().is_empty() || !worker_route_allowed(&command.path) {
            bail!("invalid Scout worker lifecycle command");
        }
        let route_path = command.path.split('?').next().unwrap_or(&command.path);
        let reserve_assignment_capacity = reserve_assignment_capacity
            && !matches!(
                (command.method, route_path),
                (
                    ScoutWorkerHttpMethod::Get,
                    "/replay/outcomes" | "/replay/searches"
                )
            );
        let _permit = if reserve_assignment_capacity {
            Some(
                Arc::clone(&self.in_flight)
                    .try_acquire_owned()
                    .map_err(|_| {
                        anyhow::anyhow!("strategy worker is at its configured in-flight limit")
                    })?,
            )
        } else {
            None
        };
        let method = match command.method {
            ScoutWorkerHttpMethod::Get => http::Method::GET,
            ScoutWorkerHttpMethod::Post => http::Method::POST,
            ScoutWorkerHttpMethod::Put => http::Method::PUT,
            ScoutWorkerHttpMethod::Delete => http::Method::DELETE,
        };
        let bytes = if method == http::Method::GET || method == http::Method::DELETE {
            Vec::new()
        } else {
            serde_json::to_vec(&command.payload)?
        };
        if bytes.len() > self.config.max_payload_bytes {
            bail!("Scout lifecycle command exceeds the configured payload limit");
        }
        let request = http::Request::builder()
            .method(method)
            .uri(&command.path)
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(bytes))?;
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .context("local Scout lifecycle route failed")?;
        let status = response.status().as_u16();
        let body = response.into_body().collect().await?.to_bytes();
        let body = serde_json::from_slice(&body)
            .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&body).into()));
        Ok(ScoutWorkerRouteResult {
            request_id: command.request_id,
            strategy: command.strategy,
            status,
            body,
            elapsed_ms: None,
        })
    }

    async fn replay(
        &self,
        request: StrategyReplayRequest,
    ) -> anyhow::Result<StrategyReplayResponse> {
        let bytes = serde_json::to_vec(&request)?;
        if bytes.len() > self.config.max_payload_bytes {
            bail!("strategy replay exceeds the configured payload limit");
        }
        if request.points.is_empty() || request.points.len() > MAX_REPLAY_SIGNALS {
            bail!("strategy replay signal count is outside the configured bounds");
        }
        if request.strategy != self.config.strategy
            || request.job_id.trim().is_empty()
            || request.symbol.trim().is_empty()
            || request.profile_symbol.trim().is_empty()
            || request.actual_exit_timestamp_ms <= request.entry_timestamp_ms
            || request.observation_through_timestamp_ms <= request.actual_exit_timestamp_ms
            || !matches!(request.position_side.as_str(), "long" | "short")
        {
            bail!("strategy replay identity or time range is invalid");
        }
        if crate::profile_id(
            &request.profile_symbol,
            request.strategy.as_str(),
            &request.parameters,
        ) != request.profile_id
        {
            bail!("strategy replay profile does not match its parameters");
        }
        let specs = crate::parameter_specs(request.strategy);
        for (key, value) in &request.parameters {
            let Some(spec) = specs.iter().find(|spec| spec.key.as_str() == key) else {
                bail!("strategy replay contains unknown parameter {key}");
            };
            let position = (*value - spec.min) / spec.step;
            if !value.is_finite()
                || *value < spec.min
                || *value > spec.max
                || spec.step <= 0.0
                || (position - position.round()).abs() > 1e-6
            {
                bail!("strategy replay parameter {key} is outside its bounds");
            }
        }
        let _replay_permit = Arc::clone(&self.replay_in_flight)
            .try_acquire_owned()
            .map_err(|_| anyhow::anyhow!("strategy worker replay capacity is busy"))?;
        // Replay has its own single-task lane and does not consume Scout
        // assignment permits. Learning globally limits replay to one strategy
        // worker at a time, preserving assignment capacity across the pool.
        let strategy = self.config.strategy;
        tokio::task::spawn_blocking(move || evaluate_strategy_replay(strategy, request))
            .await
            .context("strategy replay task failed")?
    }

    async fn consume_insight_update(
        &self,
        update: crate::StrategyInsightUpdate,
    ) -> anyhow::Result<()> {
        let carry_candidates = update
            .dated_carry_scan
            .as_ref()
            .map(|scan| scan.candidates.clone())
            .or_else(|| {
                update
                    .dated_carry_candidate
                    .clone()
                    .map(|candidate| vec![candidate])
            });
        if let Some(candidates) = carry_candidates {
            if self.config.strategy == Strategy::DatedCarry {
                let response = self
                    .route_insight_update(ScoutWorkerRouteCommand {
                        request_id: format!("insights-carry:{}", update.event_id),
                        strategy: self.config.strategy,
                        method: ScoutWorkerHttpMethod::Post,
                        path: "/dated-carry-inputs".into(),
                        payload: serde_json::json!({
                            "request_id": update.event_id,
                            "now_ms": update.event_time_ms,
                            "candidates": serde_json::to_value(candidates)?,
                        }),
                    })
                    .await?;
                anyhow::ensure!(
                    (200..300).contains(&response.status),
                    "local Scout dated-carry-input route returned {}",
                    response.status
                );
            }
            return Ok(());
        }
        if update.dated_carry_settlement.is_some() {
            return Ok(());
        }
        if let Some(snapshot) = update.daily_snapshot.clone() {
            let signals = snapshot
                .generated_signals
                .into_iter()
                .filter(|signal| signal.strategy.as_deref() == Some(self.config.strategy.as_str()))
                .map(serde_json::to_value)
                .collect::<Result<Vec<_>, _>>()?;
            if !signals.is_empty() {
                let response = self.route_insight_update(ScoutWorkerRouteCommand {
                    request_id: format!("insights-daily:{}:{}", self.config.strategy.as_str(), update.event_id),
                    strategy: self.config.strategy,
                    method: ScoutWorkerHttpMethod::Post,
                    path: "/daily-inputs".into(),
                    payload: serde_json::json!({"request_id": update.event_id, "now_ms": update.event_time_ms, "signals": signals}),
                }).await?;
                anyhow::ensure!(
                    (200..300).contains(&response.status),
                    "local Scout daily-input route returned {}",
                    response.status
                );
            }
            return Ok(());
        }
        let Some(signal) = live_scout_signal(update.clone())? else {
            return Ok(());
        };
        let response = self
            .route_insight_update(ScoutWorkerRouteCommand {
                request_id: format!("insights-live:{}", update.event_id),
                strategy: self.config.strategy,
                method: ScoutWorkerHttpMethod::Post,
                path: "/live-inputs".into(),
                payload: serde_json::json!({"signals": [signal]}),
            })
            .await?;
        anyhow::ensure!(
            (200..300).contains(&response.status),
            "local Scout live-input route returned {}",
            response.status
        );
        Ok(())
    }

    async fn consume_live_insight_batch(
        &self,
        updates: Vec<crate::StrategyInsightUpdate>,
    ) -> anyhow::Result<()> {
        let mut signals = Vec::with_capacity(updates.len());
        let mut source_event_ids = Vec::with_capacity(updates.len());
        for update in updates {
            let source_event_id = update.event_id.clone();
            if let Some(signal) = live_scout_signal(update)? {
                signals.push(signal);
                source_event_ids.push(source_event_id);
            }
        }
        if signals.is_empty() {
            return Ok(());
        }
        let signal_count = signals.len();
        let candidate_batches = if scout_learning_candidate_ingress_owner(self.config.strategy) {
            learning_candidate_batches(&signals, &source_event_ids)
        } else {
            Vec::new()
        };
        let candidate_batch_signal_count = candidate_batches
            .iter()
            .map(|batch| batch.signals.len())
            .sum::<usize>();
        let response = self
            .route_insight_update(ScoutWorkerRouteCommand {
                request_id: format!(
                    "insights-live-batch:{}:{}",
                    self.config.strategy.as_str(),
                    source_event_ids
                        .last()
                        .map(String::as_str)
                        .unwrap_or("empty")
                ),
                strategy: self.config.strategy,
                method: ScoutWorkerHttpMethod::Post,
                path: "/live-inputs".into(),
                payload: serde_json::json!({"signals": signals}),
            })
            .await?;
        anyhow::ensure!(
            (200..300).contains(&response.status),
            "local Scout live-input batch route returned {}: {}",
            response.status,
            response.body
        );
        if scout_learning_candidate_ingress_owner(self.config.strategy) {
            if candidate_batch_signal_count < signal_count {
                eprintln!(
                    "WARN Learning Scout Evaluate ingress skipped signals without source identity or directional eligible scope: skipped={} total={}",
                    signal_count.saturating_sub(candidate_batch_signal_count),
                    signal_count,
                );
            }
            for batch in candidate_batches {
                self.enqueue_learning_candidate_batch(batch).await?;
            }
        }
        Ok(())
    }
}

/// All per-strategy Scout workers consume the shared live Insights stream.
/// Use one stable worker as the Evaluate ingress owner to avoid duplicate
/// CandidateBatch fan-out for the same source updates.
fn scout_learning_candidate_ingress_owner(strategy: Strategy) -> bool {
    strategy == Strategy::LiveMomentum
}

fn learning_candidate_batches(
    signals: &[serde_json::Value],
    source_event_ids: &[String],
) -> Vec<ScoutCandidateBatch> {
    if signals.len() != source_event_ids.len() {
        return Vec::new();
    }
    let eligible = signals
        .iter()
        .zip(source_event_ids)
        .filter(|(_, event_id)| {
            let event_id = event_id.as_str();
            !event_id.trim().is_empty()
                && event_id.len() <= 512
                && !event_id.chars().any(char::is_control)
        })
        .filter(|(signal, event_id)| {
            signal
                .get("source_insight_event_id")
                .and_then(serde_json::Value::as_str)
                == Some(event_id.as_str())
        })
        .filter(|(signal, _)| {
            learning_signal_can_create_directional_scope(signal)
                || source_structure_attributions(signal)
                    .iter()
                    .any(|attribution| structure_attribution_can_create_scope(signal, attribution))
                || source_structure_observations(signal).iter().any(
                    |(observation, _, direction)| {
                        structure_observation_can_create_scope(signal, observation, direction)
                    },
                )
        })
        .collect::<Vec<_>>();
    let mut valid = Vec::new();
    for (signal, event_id) in eligible {
        let attributions = source_structure_attributions(signal);
        if attributions.is_empty() {
            let observations = source_structure_observations(signal);
            if observations.is_empty() {
                valid.push((signal.clone(), event_id.clone()));
            } else {
                // A source-issued occurrence can be useful acquisition evidence
                // even when strict attribution rejects it (for example a stale,
                // incomplete, or unsupported producer contract). Preserve the
                // exact source projection and explicit disposition; never mint
                // an opportunity ID or convert it into a certified attribution.
                for (observation, disposition, direction) in observations {
                    if !structure_observation_can_create_scope(signal, &observation, &direction) {
                        continue;
                    }
                    let mut scoped_signal = signal.clone();
                    scoped_signal["direction"] = serde_json::json!(direction);
                    // This candidate represents the failed observation only;
                    // do not let any separate valid attribution on its source
                    // signal change the disposition or policy identity.
                    if let Some(object) = scoped_signal.as_object_mut() {
                        object.remove("structure_attribution");
                    }
                    scoped_signal["structure_evidence_disposition"] =
                        serde_json::json!(disposition);
                    scoped_signal["structure_observation"] = observation;
                    valid.push((scoped_signal, event_id.clone()));
                }
            }
            continue;
        }
        // Route one bounded Evaluate signal per exact source-issued detector
        // occurrence. The existing durable candidate outbox and Learning
        // receipt make retries idempotent; no identity is synthesized here.
        for attribution in attributions {
            let mut scoped_signal = signal.clone();
            if let Some(direction) = attribution
                .context
                .as_ref()
                .and_then(|context| context.direction.as_deref())
            {
                scoped_signal["direction"] = serde_json::json!(direction);
            }
            scoped_signal["structure_attribution"] =
                serde_json::to_value(attribution).unwrap_or(serde_json::Value::Null);
            valid.push((scoped_signal, event_id.clone()));
        }
        // Do not silently discard additional source-issued observations merely
        // because a different projection on this signal formed a valid match.
        for (observation, disposition, direction) in source_structure_observations(signal) {
            if !structure_observation_can_create_scope(signal, &observation, &direction) {
                continue;
            }
            let mut scoped_signal = signal.clone();
            scoped_signal["direction"] = serde_json::json!(direction);
            if let Some(object) = scoped_signal.as_object_mut() {
                object.remove("structure_attribution");
            }
            scoped_signal["structure_evidence_disposition"] = serde_json::json!(disposition);
            scoped_signal["structure_observation"] = observation;
            valid.push((scoped_signal, event_id.clone()));
        }
    }
    // Count alone is not a durable payload bound: eight individually valid
    // source signals can exceed the worker's 256 KiB outbox envelope. Pack by
    // the exact serialized durable request size while retaining the existing
    // count cap and every source occurrence. A single oversized signal remains
    // an explicit enqueue error; it is never truncated or silently dropped.
    let mut batches = Vec::new();
    let mut current = Vec::with_capacity(SCOUT_LEARNING_CANDIDATE_BATCH_SIGNALS);
    for pair in valid {
        current.push(pair);
        let candidate = scout_learning_candidate_batch(&current);
        let payload_size = serialize_scout_candidate_batch_durable(&candidate)
            .map(|payload| payload.len())
            .unwrap_or(usize::MAX);
        if payload_size > SCOUT_LEARNING_CANDIDATE_MAX_BATCH_BYTES {
            let last = current.pop().expect("candidate was just appended");
            if !current.is_empty() {
                batches.push(scout_learning_candidate_batch(&current));
            }
            current.clear();
            current.push(last);
        }
        if current.len() == SCOUT_LEARNING_CANDIDATE_BATCH_SIGNALS {
            batches.push(scout_learning_candidate_batch(&current));
            current.clear();
        }
    }
    if !current.is_empty() {
        batches.push(scout_learning_candidate_batch(&current));
    }
    batches
}

fn scout_learning_candidate_batch(pairs: &[(serde_json::Value, String)]) -> ScoutCandidateBatch {
    let event_ids = pairs
        .iter()
        .map(|(_, event_id)| event_id.clone())
        .collect::<Vec<_>>();
    let batch_signals = pairs
        .iter()
        .map(|(signal, _)| signal.clone())
        .collect::<Vec<_>>();
    ScoutCandidateBatch {
        request_id: learning_candidate_batch_request_id_for_signals(&event_ids, &batch_signals),
        mode: ScoutWorkMode::Evaluate,
        signals: batch_signals,
    }
}

fn source_structure_attributions(
    signal: &serde_json::Value,
) -> Vec<crate::core::feedback::StructureAttribution> {
    let horizon_seconds = signal["horizon_seconds"].as_u64();
    let Ok(signal) = serde_json::from_value::<crate::StrategyMarketSignal>(signal.clone()) else {
        return Vec::new();
    };
    signal
        .candle_reversals
        .iter()
        .filter(|projection| {
            projection
                .expiry_at_ms
                .is_none_or(|expiry| expiry > signal.timestamp)
                && converging_pattern_projection_is_current(
                    projection.detector_version.as_deref(),
                    projection.pattern_geometry.as_ref(),
                    signal.timestamp,
                )
        })
        .filter_map(|projection| {
            projection.source_attribution(signal.market_regime.as_deref(), horizon_seconds)
        })
        .chain(
            signal
                .continuations
                .iter()
                .filter(|projection| {
                    projection
                        .expiry_at_ms
                        .is_none_or(|expiry| expiry > signal.timestamp)
                        && converging_pattern_projection_is_current(
                            projection.detector_version.as_deref(),
                            None,
                            signal.timestamp,
                        )
                })
                .filter_map(|projection| {
                    projection.source_attribution(signal.market_regime.as_deref(), horizon_seconds)
                }),
        )
        .collect()
}

fn converging_pattern_projection_is_current(
    detector_version: Option<&str>,
    pattern_geometry: Option<&crate::StructurePatternGeometry>,
    signal_timestamp_ms: u64,
) -> bool {
    let is_converging_pattern = matches!(
        detector_version,
        Some(
            "CLASS-ASCENDING-TRIANGLE:v1"
                | "CLASS-DESCENDING-TRIANGLE:v1"
                | "CLASS-SYMMETRIC-TRIANGLE:v1"
                | "CLASS-RISING-WEDGE:v1"
                | "CLASS-FALLING-WEDGE:v1"
        )
    );
    !is_converging_pattern
        || pattern_geometry.is_some_and(|geometry| {
            geometry
                .observed_at_ms
                .is_some_and(|at| at <= signal_timestamp_ms)
                && geometry
                    .confirmed_at_ms
                    .is_some_and(|at| at <= signal_timestamp_ms)
                && geometry.invalidated_at_ms.is_none()
                && geometry
                    .expired_at_ms
                    .is_none_or(|at| at > signal_timestamp_ms)
        })
}

/// Build bounded acquisition observations only from source projections that
/// carry an exact registered catalogue ID and detector version. These records
/// intentionally remain separate from `StructureAttribution`: an invalid or
/// unavailable occurrence must not enter paired evidence as a valid arm.
fn source_structure_observations(
    signal: &serde_json::Value,
) -> Vec<(serde_json::Value, &'static str, String)> {
    let Ok(signal) = serde_json::from_value::<crate::StrategyMarketSignal>(signal.clone()) else {
        return Vec::new();
    };
    let timestamp = signal.timestamp;
    let mut observations = Vec::new();
    let valid_occurrences = signal
        .candle_reversals
        .iter()
        .filter(|projection| {
            projection
                .expiry_at_ms
                .is_none_or(|expiry| expiry > timestamp)
                && converging_pattern_projection_is_current(
                    projection.detector_version.as_deref(),
                    projection.pattern_geometry.as_ref(),
                    timestamp,
                )
        })
        .filter_map(|projection| {
            projection.source_attribution(signal.market_regime.as_deref(), None)
        })
        .chain(
            signal
                .continuations
                .iter()
                .filter(|projection| {
                    projection
                        .expiry_at_ms
                        .is_none_or(|expiry| expiry > timestamp)
                        && converging_pattern_projection_is_current(
                            projection.detector_version.as_deref(),
                            None,
                            timestamp,
                        )
                })
                .filter_map(|projection| {
                    projection.source_attribution(signal.market_regime.as_deref(), None)
                }),
        )
        .map(|attribution| {
            (
                attribution.detector_version,
                attribution.opportunity_cluster_id,
                attribution
                    .parameters_sha256
                    .strip_prefix("sha256:")
                    .unwrap_or(&attribution.parameters_sha256)
                    .to_owned(),
            )
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut append_projection = |projection: serde_json::Value, direction: Option<&str>| {
        if projection["result"].as_str() != Some("match") {
            return;
        }
        let Some(catalogue_id) = projection["catalogue_id"].as_str() else {
            return;
        };
        let Some(detector_version) = projection["detector_version"].as_str() else {
            return;
        };
        if crate::structure_catalogue::structure_catalogue_entry(catalogue_id).is_none() {
            return;
        }
        let occurrence_key = (
            detector_version.to_owned(),
            projection["opportunity_cluster_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            projection["parameters_sha256"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        );
        if valid_occurrences.contains(&occurrence_key) {
            return;
        }
        let disposition =
            if crate::structure_catalogue::structure_catalogue_id_for_detector(detector_version)
                .is_some_and(|mapped| mapped != catalogue_id)
            {
                "mismatched"
            } else if crate::structure_catalogue::structure_catalogue_capability(catalogue_id)
                == Some(crate::structure_catalogue::StructureCatalogueCapability::Unsupported)
            {
                "unsupported"
            } else if projection["expiry_at_ms"]
                .as_u64()
                .is_some_and(|expiry| expiry <= timestamp)
                || projection["pattern_geometry"]["expired_at_ms"]
                    .as_u64()
                    .is_some_and(|expired| expired <= timestamp)
                || projection["pattern_geometry"]["invalidated_at_ms"]
                    .as_u64()
                    .is_some()
            {
                "stale"
            } else if projection["opportunity_identity_version"].as_u64() != Some(1)
                || projection["opportunity_cluster_id"].as_str().is_none()
                || projection["availability"].as_str() != Some("available")
                || projection["market_stream_status"].as_str() != Some("continuous")
            {
                "incomplete"
            } else {
                // Complete supported matches are handled by the strict attribution
                // path above and must not be duplicated as failed observations.
                if !matches!(
                    detector_version,
                    "CLASS-ASCENDING-TRIANGLE:v1"
                        | "CLASS-DESCENDING-TRIANGLE:v1"
                        | "CLASS-SYMMETRIC-TRIANGLE:v1"
                        | "CLASS-RISING-WEDGE:v1"
                        | "CLASS-FALLING-WEDGE:v1"
                ) {
                    return;
                }
                "incomplete"
            };
        let observation = serde_json::json!({
            "schema_version": "structure_observation:v1",
            "catalogue_id": catalogue_id,
            "detector_id": projection["detector_id"],
            "detector_version": detector_version,
            "variant_id": projection["variant_id"],
            "parameters_sha256": projection["parameters_sha256"],
            "opportunity_cluster_id": projection["opportunity_cluster_id"],
            "observed_at_ms": projection["observed_at_ms"],
            "occurred_at_ms": projection["occurred_at_ms"],
            "detected_at_ms": projection["detected_at_ms"],
            "confirmed_at_ms": projection["confirmed_at_ms"],
            "expiry_at_ms": projection["expiry_at_ms"],
            "source_projection": projection,
        });
        observations.push((
            observation,
            disposition,
            direction.unwrap_or_default().to_owned(),
        ));
    };
    for projection in &signal.candle_reversals {
        let Ok(value) = serde_json::to_value(projection) else {
            continue;
        };
        append_projection(value, projection.direction.as_deref());
    }
    for projection in &signal.continuations {
        let Ok(value) = serde_json::to_value(projection) else {
            continue;
        };
        append_projection(value, projection.direction.as_deref());
    }
    observations
}

fn structure_observation_can_create_scope(
    signal: &serde_json::Value,
    observation: &serde_json::Value,
    direction: &str,
) -> bool {
    signal["strategy_candidate"].as_bool() != Some(true)
        && signal["symbol"]
            .as_str()
            .is_some_and(crate::is_autotrader_symbol_allowed)
        && observation["catalogue_id"].as_str().is_some()
        && matches!(direction, "bullish" | "bearish")
}

fn structure_attribution_can_create_scope(
    signal: &serde_json::Value,
    attribution: &crate::core::feedback::StructureAttribution,
) -> bool {
    signal["strategy_candidate"].as_bool() != Some(true)
        && signal["symbol"]
            .as_str()
            .is_some_and(crate::is_autotrader_symbol_allowed)
        && attribution
            .context
            .as_ref()
            .and_then(|context| context.direction.as_deref())
            .is_some_and(|direction| matches!(direction, "bullish" | "bearish"))
}

/// Mirrors the Learning Evaluate preconditions that can be decided from the
/// source signal alone. This only removes inputs Learning would skip before
/// assigning any profile; local `/live-inputs` routing still receives all
/// fresh validated signals.
fn learning_signal_can_create_directional_scope(signal: &serde_json::Value) -> bool {
    if signal["strategy_candidate"].as_bool() == Some(true) {
        return false;
    }
    let Some(symbol) = signal["symbol"].as_str() else {
        return true;
    };
    if !crate::is_autotrader_symbol_allowed(symbol) {
        return false;
    }
    let strategies = match signal["strategy"].as_str() {
        Some(name) => match Strategy::from_name(name) {
            Some(strategy) => vec![strategy],
            None => return true,
        },
        None => Strategy::live_strategies().collect::<Vec<_>>(),
    };
    if matches!(signal["direction"].as_str(), Some("bullish" | "bearish")) {
        return true;
    }
    let components = &signal["components"];
    strategies.into_iter().any(|strategy| {
        let values = match strategy {
            Strategy::LiveMomentum => vec![
                components["momentum_10s_percent"].as_f64(),
                components["trend_5m_volatility_units"].as_f64(),
            ],
            Strategy::LiveTradeFlow => vec![components["trade_flow_imbalance"].as_f64()],
            Strategy::LiveOrderBook => vec![components["book_imbalance"].as_f64()],
            Strategy::LiveVwapDislocation => {
                vec![components["mispricing_vs_vwap_bps"].as_f64()]
            }
            Strategy::LiveAbsorptionPressure => vec![
                components["pressure_without_price_move"]
                    .as_f64()
                    .map(|value| -value),
            ],
            _ => Vec::new(),
        };
        let directions = values
            .into_iter()
            .flatten()
            .filter(|value| value.is_finite() && *value != 0.0)
            .map(|value| if value > 0.0 { "bullish" } else { "bearish" })
            .collect::<std::collections::BTreeSet<_>>();
        directions.len() == 1
    })
}

fn learning_candidate_batch_request_id(source_event_ids: &[String]) -> String {
    let mut digest = Sha256::new();
    digest.update(b"insights-scout-evaluate-batch:v1\0");
    for event_id in source_event_ids {
        digest.update((event_id.len() as u64).to_be_bytes());
        digest.update(event_id.as_bytes());
    }
    let digest = digest.finalize();
    let fingerprint = digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("insights-scout-evaluate-v1:{fingerprint}")
}

fn learning_candidate_batch_request_id_for_signals(
    source_event_ids: &[String],
    signals: &[serde_json::Value],
) -> String {
    if signals
        .iter()
        .all(|signal| signal["structure_attribution"].is_null())
    {
        return learning_candidate_batch_request_id(source_event_ids);
    }
    let mut digest = Sha256::new();
    digest.update(b"insights-scout-evaluate-structure-batch:v1\0");
    for (event_id, signal) in source_event_ids.iter().zip(signals) {
        digest.update((event_id.len() as u64).to_be_bytes());
        digest.update(event_id.as_bytes());
        if signal["structure_attribution"].is_object() {
            digest.update([1]);
            for field in ["opportunity_cluster_id", "arm_role"] {
                let value = signal["structure_attribution"][field]
                    .as_str()
                    .unwrap_or_default();
                digest.update((value.len() as u64).to_be_bytes());
                digest.update(value.as_bytes());
            }
        } else {
            digest.update([0]);
        }
    }
    let fingerprint = digest.finalize()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("insights-scout-evaluate-structure-v1:{fingerprint}")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CandidateBatchPersistStatus {
    Inserted,
    Duplicate,
    Full,
}

fn persist_learning_candidate_batch(
    connection: &mut Connection,
    request_id: &str,
    request_hash: &[u8],
    payload: &[u8],
    maximum_rows: usize,
    maximum_bytes: usize,
) -> anyhow::Result<CandidateBatchPersistStatus> {
    let batch = decode_persisted_candidate_batch(payload)?;
    anyhow::ensure!(
        batch.request_id == request_id,
        "Learning Scout request ID does not match its serialized payload"
    );
    let canonical_hash = canonical_scout_candidate_batch_payload_hash_from_serialized(payload)?;
    anyhow::ensure!(
        canonical_hash == request_hash,
        "Learning Scout queue hash is not the canonical typed payload hash"
    );
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing = transaction
        .query_row(
            "SELECT request_hash, payload_json
             FROM scout_learning_candidate_batches WHERE request_id = ?1",
            [request_id],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    if let Some((existing_hash, existing_payload)) = existing {
        let existing_canonical_hash =
            canonical_scout_candidate_batch_payload_hash_from_serialized(&existing_payload)?;
        let existing_raw_hash = Sha256::digest(&existing_payload).to_vec();
        anyhow::ensure!(
            existing_hash == existing_canonical_hash || existing_hash == existing_raw_hash,
            "existing Learning Scout queue payload hash is invalid"
        );
        anyhow::ensure!(
            existing_canonical_hash == request_hash,
            "Learning Scout request ID was reused with a different payload"
        );
        if existing_hash != existing_canonical_hash {
            transaction.execute(
                "UPDATE scout_learning_candidate_batches SET request_hash = ?2
                 WHERE request_id = ?1",
                params![request_id, existing_canonical_hash],
            )?;
        }
        transaction.commit()?;
        return Ok(CandidateBatchPersistStatus::Duplicate);
    }
    let (rows, bytes) = transaction.query_row(
        "SELECT COUNT(*), COALESCE(SUM(length(payload_json)), 0)
         FROM scout_learning_candidate_batches",
        [],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    )?;
    if rows as usize >= maximum_rows
        || (bytes as usize).saturating_add(payload.len()) > maximum_bytes
    {
        return Ok(CandidateBatchPersistStatus::Full);
    }
    transaction.execute(
        "INSERT INTO scout_learning_candidate_batches(request_id, request_hash, payload_json, created_at_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![request_id, request_hash, payload, scout_worker_now_ms().min(i64::MAX as u64) as i64],
    )?;
    transaction.commit()?;
    Ok(CandidateBatchPersistStatus::Inserted)
}

fn learning_candidate_queue_snapshot(
    connection: &Connection,
) -> anyhow::Result<(usize, usize, u64)> {
    let (rows, bytes, oldest_created_at_ms) = connection.query_row(
        "SELECT COUNT(*), COALESCE(SUM(length(payload_json)), 0), MIN(created_at_ms)
         FROM scout_learning_candidate_batches",
        [],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<i64>>(2)?,
            ))
        },
    )?;
    let now = scout_worker_now_ms().min(i64::MAX as u64) as i64;
    let age = oldest_created_at_ms
        .map(|created| now.saturating_sub(created).max(0) as u64)
        .unwrap_or_default();
    Ok((rows.max(0) as usize, bytes.max(0) as usize, age))
}

fn claim_oldest_learning_candidate_batch(
    connection: &mut Connection,
) -> anyhow::Result<Option<(ScoutCandidateBatch, Vec<u8>, u64)>> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let stored = transaction
        .query_row(
            "SELECT sequence, request_hash, payload_json, created_at_ms
             FROM scout_learning_candidate_batches WHERE in_flight = 0
             ORDER BY sequence ASC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((sequence, request_hash, payload, created_at_ms)) = stored else {
        transaction.commit()?;
        return Ok(None);
    };
    transaction.execute(
        "UPDATE scout_learning_candidate_batches SET in_flight = 1
         WHERE sequence = ?1 AND in_flight = 0",
        [sequence],
    )?;
    transaction.commit()?;
    let batch = decode_persisted_candidate_batch(&payload)
        .context("invalid persisted Learning Scout batch")?;
    let canonical_hash = canonical_scout_candidate_batch_payload_hash_from_serialized(&payload)?;
    let raw_hash = Sha256::digest(&payload).to_vec();
    anyhow::ensure!(
        request_hash == canonical_hash || request_hash == raw_hash,
        "persisted Learning Scout batch payload hash does not match"
    );
    if request_hash != canonical_hash {
        connection.execute(
            "UPDATE scout_learning_candidate_batches SET request_hash = ?2
             WHERE sequence = ?1",
            params![sequence, canonical_hash],
        )?;
    }
    Ok(Some((batch, canonical_hash, created_at_ms.max(0) as u64)))
}

fn decode_persisted_candidate_batch(payload: &[u8]) -> anyhow::Result<ScoutCandidateBatch> {
    match serde_json::from_slice::<ScoutCoordinatorRequest>(payload)? {
        ScoutCoordinatorRequest::CandidateBatchDurable(batch)
        | ScoutCoordinatorRequest::CandidateBatch(batch) => Ok(batch),
        _ => bail!("persisted Learning Scout queue row has the wrong request type"),
    }
}

async fn run_learning_candidate_batch_queue(
    learning_rsocket_url: String,
    worker: Arc<StrategyWorker>,
) -> anyhow::Result<()> {
    let mut active = tokio::task::JoinSet::new();
    loop {
        let wake = worker.learning_candidate_batch_wake.notified();
        while active.len() < SCOUT_LEARNING_CANDIDATE_MAX_IN_FLIGHT {
            let Some((batch, request_hash, created_at_ms)) =
                worker.claim_oldest_learning_candidate_batch().await?
            else {
                break;
            };
            let learning_rsocket_url = learning_rsocket_url.clone();
            let worker = Arc::clone(&worker);
            active.spawn(async move {
                deliver_learning_candidate_batch(
                    learning_rsocket_url,
                    worker,
                    batch,
                    request_hash,
                    created_at_ms,
                )
                .await
            });
        }
        if active.is_empty() {
            wake.await;
        } else {
            tokio::select! {
                _ = wake => {},
                completed = active.join_next() => {
                    if let Some(Err(error)) = completed {
                        eprintln!("WARN Learning Scout Evaluate delivery task stopped: {error}");
                    }
                }
            }
        }
    }
}

async fn deliver_learning_candidate_batch(
    learning_rsocket_url: String,
    worker: Arc<StrategyWorker>,
    batch: ScoutCandidateBatch,
    request_hash: Vec<u8>,
    created_at_ms: u64,
) -> anyhow::Result<()> {
    let request_id = batch.request_id.clone();
    let signal_count = batch.signals.len();
    let started = tokio::time::Instant::now();
    let queue_age_ms = scout_worker_now_ms().saturating_sub(created_at_ms);
    let mut failures = 0_u32;
    let mut retry_delay = std::time::Duration::from_millis(500);
    loop {
        match tokio::time::timeout(
            SCOUT_LEARNING_CANDIDATE_REQUEST_TIMEOUT,
            request_scout_candidate_batch(&learning_rsocket_url, &batch),
        )
        .await
        {
            Ok(Ok(delivery)) if delivery.result.request_id == request_id => {
                let local_payload_hash = hex_scout_candidate_batch_payload_hash(&request_hash);
                if local_payload_hash != delivery.payload_hash {
                    eprintln!(
                        "WARN Learning Scout Evaluate receipt hash differs from local outbox hash: request_id={} local_hash_prefix={} learning_hash_prefix={}",
                        request_id,
                        &local_payload_hash[..12],
                        &delivery.payload_hash[..12],
                    );
                }
                let mut local_ack_retry_delay = std::time::Duration::from_millis(500);
                loop {
                    match worker
                        .acknowledge_learning_candidate_batch(&request_id, &request_hash)
                        .await
                    {
                        Ok(()) => break,
                        Err(error) => {
                            eprintln!(
                                "WARN Learning Scout Evaluate local durable acknowledgement retry: request_id={} error={error:#}",
                                request_id
                            );
                            tokio::time::sleep(local_ack_retry_delay).await;
                            local_ack_retry_delay =
                                (local_ack_retry_delay * 2).min(std::time::Duration::from_secs(30));
                        }
                    }
                }
                let mut ack_retry_delay = std::time::Duration::from_millis(500);
                loop {
                    let ack_result = tokio::time::timeout(
                        SCOUT_LEARNING_CANDIDATE_REQUEST_TIMEOUT,
                        crate::acknowledge_scout_candidate_batch(
                            &learning_rsocket_url,
                            &request_id,
                            &delivery.payload_hash,
                        ),
                    )
                    .await;
                    match ack_result {
                        Ok(Ok(())) => break,
                        Ok(Err(error)) => {
                            eprintln!(
                                "WARN Learning Scout Evaluate durable-delete acknowledgement retry: request_id={} error={error:#}",
                                request_id
                            );
                            tokio::time::sleep(ack_retry_delay).await;
                            ack_retry_delay =
                                (ack_retry_delay * 2).min(std::time::Duration::from_secs(30));
                        }
                        Err(_) => {
                            eprintln!(
                                "WARN Learning Scout Evaluate durable-delete acknowledgement timed out: request_id={}",
                                request_id
                            );
                            tokio::time::sleep(ack_retry_delay).await;
                            ack_retry_delay =
                                (ack_retry_delay * 2).min(std::time::Duration::from_secs(30));
                        }
                    }
                }
                eprintln!(
                    "INFO Learning Scout Evaluate batch completed: request_id={} signals={} assignments={} queue_age_ms={} elapsed_ms={} retries={}",
                    request_id,
                    signal_count,
                    delivery.result.assignments.len(),
                    queue_age_ms,
                    started.elapsed().as_millis(),
                    failures,
                );
                worker.learning_candidate_capacity_wake.notify_one();
                return Ok(());
            }
            Ok(Ok(_)) => eprintln!(
                "WARN Learning Scout Evaluate response request ID mismatch: request_id={request_id}"
            ),
            Ok(Err(error)) => eprintln!(
                "WARN Learning Scout Evaluate batch retryable failure: request_id={} signals={} elapsed_ms={} error={error:#}",
                request_id,
                signal_count,
                started.elapsed().as_millis(),
            ),
            Err(_) => eprintln!(
                "WARN Learning Scout Evaluate batch timeout: request_id={} signals={} elapsed_ms={}",
                request_id,
                signal_count,
                started.elapsed().as_millis(),
            ),
        }
        failures = failures.saturating_add(1);
        tokio::time::sleep(retry_delay).await;
        retry_delay = (retry_delay * 2).min(std::time::Duration::from_secs(30));
    }
}

fn live_scout_signal(
    update: crate::StrategyInsightUpdate,
) -> anyhow::Result<Option<serde_json::Value>> {
    let source_event_id = update.event_id.clone();
    let Some(source_signal) = update.signal else {
        return Ok(None);
    };
    if update.contract_version != crate::STRATEGY_INSIGHT_UPDATE_VERSION
        || update.event_time_ms != source_signal.timestamp
        || source_signal.stale
    {
        return Ok(None);
    }
    let Some(market) = update.market else {
        return Ok(None);
    };
    let bid = market
        .get("bids")
        .and_then(serde_json::Value::as_array)
        .and_then(|levels| levels.first())
        .and_then(|level| level.get("price"))
        .and_then(serde_json::Value::as_f64);
    let ask = market
        .get("asks")
        .and_then(serde_json::Value::as_array)
        .and_then(|levels| levels.first())
        .and_then(|level| level.get("price"))
        .and_then(serde_json::Value::as_f64);
    let updated_at = market
        .get("updated_at_ms")
        .and_then(serde_json::Value::as_u64);
    let Some((bid, ask, updated_at)) = bid
        .zip(ask)
        .zip(updated_at)
        .map(|((bid, ask), updated_at)| (bid, ask, updated_at))
        .filter(|(bid, ask, updated_at)| {
            bid.is_finite()
                && ask.is_finite()
                && *bid > 0.0
                && *ask >= *bid
                && update.event_time_ms.saturating_sub(*updated_at) <= 5_000
                && *updated_at <= update.event_time_ms.saturating_add(5_000)
        })
    else {
        return Ok(None);
    };
    let canonical_market_regime = crate::market_regime(&source_signal);
    let mut signal = serde_json::to_value(source_signal)?;
    if crate::core::feedback::valid_source_insight_event_id(&source_event_id) {
        signal["source_insight_event_id"] = serde_json::json!(source_event_id);
    }
    if let Some(market_regime) = canonical_market_regime {
        signal["market_regime"] = serde_json::json!(market_regime);
    }
    signal["best_bid"] = serde_json::json!(bid);
    signal["best_ask"] = serde_json::json!(ask);
    signal["price"] = serde_json::json!(bid + (ask - bid) / 2.0);
    signal["book_updated_at_ms"] = serde_json::json!(updated_at);
    if let Some(fee) = update
        .taker_fee_rate
        .filter(|fee| fee.is_finite() && *fee >= 0.0)
    {
        signal["scout_taker_fee_rate"] = serde_json::json!(fee);
    }
    Ok(Some(signal))
}

fn evaluate_strategy_replay(
    strategy: Strategy,
    request: StrategyReplayRequest,
) -> anyhow::Result<StrategyReplayResponse> {
    let mut previous_timestamp = 0;
    let mut decisions = Vec::with_capacity(request.points.len());
    let mut counterfactual_position_open = request.counterfactual_position_open;
    let mut counterfactual_entry_found = request.counterfactual_entry_found;
    let mut counterfactual_exit_timestamp_ms = None;
    let mut counterfactual_exit_mark_price = None;
    for point in &request.points {
        if point.timestamp_ms <= previous_timestamp
            || point.timestamp_ms != point.signal.timestamp
            || point.signal.symbol != request.symbol
        {
            bail!("strategy replay points must be ordered, unique, and match the requested symbol");
        }
        previous_timestamp = point.timestamp_ms;
        let mut entry = StrategyInput::entry(&point.signal, &request.parameters);
        entry.strategy = Some(strategy);
        let entry_decision = strategy.evaluate(&entry).map_err(anyhow::Error::msg)?;
        if point.timestamp_ms >= request.entry_timestamp_ms
            && point.timestamp_ms <= request.actual_exit_timestamp_ms
            && !counterfactual_entry_found
            && matches!(entry_decision, StrategyDecision::Enter)
            && signal_matches_position(&point.signal.direction, &request.position_side)
        {
            counterfactual_position_open = true;
            counterfactual_entry_found = true;
        }
        let position_decision = if counterfactual_position_open
            && point.timestamp_ms >= request.entry_timestamp_ms
            && point.timestamp_ms <= request.observation_through_timestamp_ms
        {
            let mut position = StrategyInput::entry(&point.signal, &request.parameters);
            position.strategy = Some(strategy);
            position.position_open = true;
            position.signal_active = Some(
                matches!(entry_decision, StrategyDecision::Enter)
                    && signal_matches_position(&point.signal.direction, &request.position_side),
            );
            let decision = strategy.evaluate(&position).map_err(anyhow::Error::msg)?;
            if decision == StrategyDecision::Exit {
                counterfactual_exit_timestamp_ms = Some(point.timestamp_ms);
                counterfactual_exit_mark_price =
                    point.top_bid.zip(point.top_ask).and_then(|(bid, ask)| {
                        (bid.is_finite() && ask.is_finite() && bid > 0.0 && ask >= bid)
                            .then_some((bid + ask) * 0.5)
                    });
                counterfactual_position_open = false;
            }
            Some(decision)
        } else {
            None
        };
        let mark_price = point.top_bid.zip(point.top_ask).and_then(|(bid, ask)| {
            (bid.is_finite() && ask.is_finite() && bid > 0.0 && ask >= bid)
                .then_some((bid + ask) * 0.5)
        });
        decisions.push(StrategyReplayDecisionPoint {
            timestamp_ms: point.timestamp_ms,
            entry_decision: scout_work_decision(entry_decision),
            position_decision: position_decision.map(scout_work_decision),
            mark_price,
        });
    }
    Ok(StrategyReplayResponse {
        job_id: request.job_id,
        strategy,
        symbol: request.symbol,
        profile_id: request.profile_id,
        input_count: request.points.len(),
        evaluated_count: decisions.len(),
        counterfactual_exit_timestamp_ms,
        counterfactual_exit_mark_price,
        counterfactual_position_open,
        counterfactual_entry_found,
        decisions,
    })
}

fn signal_matches_position(direction: &str, position_side: &str) -> bool {
    match (direction.to_ascii_lowercase().as_str(), position_side) {
        ("bullish" | "long" | "up", "long") => true,
        ("bearish" | "short" | "down", "short") => true,
        _ => false,
    }
}

fn scout_work_decision(decision: StrategyDecision) -> ScoutWorkDecision {
    match decision {
        StrategyDecision::Enter => ScoutWorkDecision::Enter,
        StrategyDecision::Scout => ScoutWorkDecision::Scout,
        StrategyDecision::Hold => ScoutWorkDecision::Hold,
        StrategyDecision::Exit => ScoutWorkDecision::Exit,
        StrategyDecision::Rebalance => ScoutWorkDecision::Rebalance,
        StrategyDecision::Reject => ScoutWorkDecision::Reject,
    }
}

fn worker_route_allowed(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    matches!(
        path,
        "/configuration"
            | "/internal/learning-snapshot"
            | "/status"
            | "/outcomes"
            | "/decision-funnel"
            | "/replay/outcomes"
            | "/replay/searches"
            | "/samples"
            | "/scout-outcome"
            | "/scout-markout"
            | "/scout-plan"
            | "/daily-inputs"
            | "/live-inputs"
            | "/dated-carry-inputs"
            | "/scout-lifecycle/state"
            | "/scout-lifecycle/observe"
            | "/variants"
            | "/variants/batch"
            | "/live-candidates"
            | "/select-entry"
    )
}

fn execute_and_persist(
    connection: Arc<Mutex<Connection>>,
    config: ScoutWorkerConfig,
    assignment: ScoutWorkAssignment,
) -> anyhow::Result<ScoutWorkResult> {
    let request_json = serde_json::to_vec(&assignment)?;
    let request_hash = Sha256::digest(&request_json).to_vec();
    let db = connection.blocking_lock();
    let existing =
        crate::worker_metrics::measure_scout_sql("scout.sql.26fa31c2a5bbc2469637", || {
            let value = db.query_row(
            "SELECT request_hash, result_json FROM scout_worker_results WHERE assignment_id = ?1",
            [&assignment.assignment_id],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
        ).optional()?;
            let rows = u64::from(value.is_some());
            Ok((value, rows))
        })?;
    if let Some((stored_request, result)) = existing {
        if stored_request != request_hash {
            bail!("assignment ID was reused with a different Scout request");
        }
        return serde_json::from_slice(&result).context("stored Scout result is invalid");
    }

    let decision = match assignment.mode {
        ScoutWorkMode::Evaluate => {
            let input = StrategyInput::from_candidate_json(
                assignment.candidate.clone(),
                assignment.parameters.clone(),
            )
            .map_err(anyhow::Error::msg)?;
            Some(
                config
                    .strategy
                    .evaluate(&input)
                    .map_err(anyhow::Error::msg)?,
            )
        }
        ScoutWorkMode::EvidenceOnly => None,
    };
    let result = ScoutWorkResult {
        assignment_id: assignment.assignment_id.clone(),
        strategy: assignment.strategy,
        symbol: assignment.symbol,
        decision: decision.map_or(ScoutWorkDecision::NotEvaluated, |decision| match decision {
            StrategyDecision::Enter => ScoutWorkDecision::Enter,
            StrategyDecision::Scout => ScoutWorkDecision::Scout,
            StrategyDecision::Hold => ScoutWorkDecision::Hold,
            StrategyDecision::Exit => ScoutWorkDecision::Exit,
            StrategyDecision::Rebalance => ScoutWorkDecision::Rebalance,
            StrategyDecision::Reject => ScoutWorkDecision::Reject,
        }),
        candidate: assignment.candidate.clone(),
        walk_forward_evidence: None,
    };
    let result_json = serde_json::to_vec(&result)?;
    let completed_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    db.execute(
        "INSERT INTO scout_worker_results (assignment_id, request_hash, result_json, completed_at_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(assignment_id) DO NOTHING",
        params![assignment.assignment_id, request_hash, result_json, completed_at_ms],
    )?;
    db.execute(
        "DELETE FROM scout_worker_results WHERE assignment_id IN (
             SELECT assignment_id FROM scout_worker_results
             ORDER BY completed_at_ms DESC, assignment_id DESC LIMIT -1 OFFSET ?1
         )",
        [config.max_persisted_results as i64],
    )?;
    let stored =
        crate::worker_metrics::measure_scout_sql("scout.sql.51ce94a47aa4b64adcd2", || {
            Ok((
                db.query_row(
                    "SELECT result_json FROM scout_worker_results WHERE assignment_id = ?1",
                    [&result.assignment_id],
                    |row| row.get::<_, Vec<u8>>(0),
                )?,
                1,
            ))
        })?;
    serde_json::from_slice(&stored).context("could not decode persisted Scout result")
}

#[derive(Clone)]
struct WorkerResponder(Arc<StrategyWorker>);

async fn handle_worker_request(
    worker: &StrategyWorker,
    req: Payload,
) -> anyhow::Result<Option<Payload>> {
    let bytes = req.data().context("Scout assignment payload is empty")?;
    if bytes.len() > worker.config.max_payload_bytes {
        bail!("Scout worker request exceeds the configured payload limit");
    }
    let request: ScoutWorkerRequest =
        serde_json::from_slice(bytes).context("invalid typed Scout worker request")?;
    let response = match request {
        ScoutWorkerRequest::Route(command) => {
            ScoutWorkerResponse::Route(worker.route(command).await?)
        }
    };
    Ok(Some(
        Payload::builder()
            .set_data(serde_json::to_vec(&response)?)
            .build(),
    ))
}

#[rsocket_rust::async_trait]
impl RSocket for WorkerResponder {
    async fn metadata_push(&self, _req: Payload) -> anyhow::Result<()> {
        bail!("Scout workers accept assigned work using request-response only")
    }

    async fn fire_and_forget(&self, _req: Payload) -> anyhow::Result<()> {
        bail!("Scout workers require request-response so Learning receives the result")
    }

    async fn request_response(&self, req: Payload) -> anyhow::Result<Option<Payload>> {
        self.0.metrics.begin();
        let started = std::time::Instant::now();
        let result = handle_worker_request(&self.0, req).await;
        self.0.metrics.finish(
            started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            result
                .as_ref()
                .err()
                .map(|error| WorkerMetrics::classify_error(&error.to_string())),
        );
        result
    }

    fn request_stream(
        &self,
        _req: Payload,
    ) -> Pin<Box<dyn Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
        Box::pin(stream::once(async {
            Err(anyhow::anyhow!(
                "Scout workers do not select or stream work"
            ))
        }))
    }

    fn request_channel(
        &self,
        _reqs: rsocket_rust::prelude::Flux<anyhow::Result<Payload>>,
    ) -> rsocket_rust::prelude::Flux<anyhow::Result<Payload>> {
        Box::pin(stream::once(async {
            Err(anyhow::anyhow!(
                "Scout workers do not accept request channels"
            ))
        }))
    }
}

/// Starts one RSocket request-response worker. The process owns only the
/// assigned strategy's evaluator and its bounded idempotency result database.
pub async fn serve_strategy_worker(config: ScoutWorkerConfig) -> anyhow::Result<()> {
    let worker = Arc::new(StrategyWorker::open(config.clone())?);
    let learning_rsocket_url = worker.config.learning_stream_url.clone();
    let owns_learning_candidate_ingress = scout_learning_candidate_ingress_owner(config.strategy);
    let metrics_server = serve_metrics(config.metrics_listen_addr, Arc::clone(&worker.metrics));
    let insights_worker = Arc::clone(&worker);
    let (receipts_reconciled_tx, receipts_reconciled_rx) = oneshot::channel();
    let insights_subscriber = async move {
        if owns_learning_candidate_ingress {
            receipts_reconciled_rx.await.context(
                "Learning Scout receipt reconciliation stopped before Insights subscription",
            )?;
        }
        run_scout_insights_subscription(insights_worker).await
    };
    let address = config.listen_addr.clone();
    let learning_worker = Arc::clone(&worker);
    eprintln!(
        "Scouts worker for {} listening on ws://{} (max in-flight {}, state {})",
        config.strategy.as_str(),
        address,
        config.max_in_flight,
        config.state_path.display()
    );
    let server = RSocketFactory::receive()
        .transport(WebsocketServerTransport::from(address))
        .acceptor(Box::new(move |_setup, _socket| {
            Ok(Box::new(WorkerResponder(Arc::clone(&worker))))
        }))
        .serve();
    let learning_subscriber = run_learning_scout_subscription(Arc::clone(&learning_worker));
    let learning_candidate_batches = async move {
        if owns_learning_candidate_ingress {
            let mut retry_delay = std::time::Duration::from_millis(500);
            loop {
                let pending_request_ids = match learning_worker
                    .pending_learning_candidate_request_ids()
                    .await
                {
                    Ok(ids) => ids,
                    Err(error) => {
                        eprintln!(
                            "WARN Learning Scout receipt reconciliation could not read durable outbox: {error:#}"
                        );
                        tokio::time::sleep(retry_delay).await;
                        retry_delay = (retry_delay * 2).min(std::time::Duration::from_secs(30));
                        continue;
                    }
                };
                match tokio::time::timeout(
                    SCOUT_LEARNING_CANDIDATE_REQUEST_TIMEOUT,
                    reconcile_scout_candidate_batch_receipts(
                        &learning_rsocket_url,
                        &pending_request_ids,
                    ),
                )
                .await
                {
                    Ok(Ok(acknowledged_receipts)) => {
                        eprintln!(
                            "INFO Learning Scout receipt reconciliation completed: pending_outbox={} legacy_receipts_marked_acknowledged={}",
                            pending_request_ids.len(),
                            acknowledged_receipts
                        );
                        break;
                    }
                    Ok(Err(error)) => eprintln!(
                        "WARN Learning Scout receipt reconciliation will retry: pending_outbox={} error={error:#}",
                        pending_request_ids.len()
                    ),
                    Err(_) => eprintln!(
                        "WARN Learning Scout receipt reconciliation timed out: pending_outbox={}",
                        pending_request_ids.len()
                    ),
                }
                tokio::time::sleep(retry_delay).await;
                retry_delay = (retry_delay * 2).min(std::time::Duration::from_secs(30));
            }
            let _ = receipts_reconciled_tx.send(());
            run_learning_candidate_batch_queue(learning_rsocket_url, learning_worker).await
        } else {
            let _ = receipts_reconciled_tx.send(());
            std::future::pending::<anyhow::Result<()>>().await
        }
    };
    tokio::try_join!(
        async { server.await.context("Scout RSocket worker stopped") },
        metrics_server,
        insights_subscriber,
        learning_subscriber,
        learning_candidate_batches
    )?;
    Ok(())
}

/// Start only the production Strategy RSocket route responder for a test.
/// This deliberately omits the production stream subscriptions and metrics
/// listener while retaining `StrategyWorker::open`, `WorkerResponder`, route
/// validation, and the local production router.
#[cfg(feature = "test-support")]
pub async fn serve_strategy_worker_routes_for_test(
    config: ScoutWorkerConfig,
) -> anyhow::Result<()> {
    let worker = Arc::new(StrategyWorker::open(config.clone())?);
    RSocketFactory::receive()
        .transport(WebsocketServerTransport::from(config.listen_addr))
        .acceptor(Box::new(move |_setup, _socket| {
            Ok(Box::new(WorkerResponder(Arc::clone(&worker))))
        }))
        .serve()
        .await
        .context("Strategy test route responder stopped")?;
    Ok(())
}

/// Test-only bridge that drives a typed Insights update through the same live
/// Scout transformation, bounded batch builder, and durable outbox used by the
/// production worker. The returned batch is recovered only after reopening the
/// outbox, so callers can submit it to a real Learning endpoint.
#[cfg(feature = "test-support")]
pub async fn recover_learning_candidate_batch_for_test(
    mut config: ScoutWorkerConfig,
    update: crate::StrategyInsightUpdate,
) -> anyhow::Result<ScoutCandidateBatch> {
    let event_id = update.event_id.clone();
    config.strategy = Strategy::LiveMomentum;
    let worker = StrategyWorker::open(config.clone())?;
    worker.consume_live_insight_batch(vec![update]).await?;
    drop(worker);

    let recovered_worker = StrategyWorker::open(config)?;
    let (recovered, _request_hash, _created_at_ms) = recovered_worker
        .claim_oldest_learning_candidate_batch()
        .await?
        .ok_or_else(|| anyhow::anyhow!("durable Evaluate batch was not recovered"))?;
    anyhow::ensure!(recovered.mode == ScoutWorkMode::Evaluate);
    anyhow::ensure!(
        recovered
            .signals
            .iter()
            .any(|signal| signal["source_insight_event_id"] == event_id),
        "recovered durable batch lost its exact source event identity"
    );
    Ok(recovered)
}

/// Reopen the production durable candidate outbox and run one pending row
/// through the real Learning request/receipt/Strategy ACK delivery loop.
#[cfg(feature = "test-support")]
pub async fn redeliver_learning_candidate_batch_for_test(
    config: ScoutWorkerConfig,
    learning_rsocket_url: &str,
) -> anyhow::Result<()> {
    let worker = Arc::new(StrategyWorker::open(config)?);
    let pending = worker.pending_learning_candidate_request_ids().await?;
    anyhow::ensure!(
        pending.len() == 1,
        "expected one pending durable CandidateBatch"
    );
    let (batch, request_hash, created_at_ms) = worker
        .claim_oldest_learning_candidate_batch()
        .await?
        .ok_or_else(|| anyhow::anyhow!("durable CandidateBatch disappeared before retry"))?;
    deliver_learning_candidate_batch(
        learning_rsocket_url.to_owned(),
        Arc::clone(&worker),
        batch,
        request_hash,
        created_at_ms,
    )
    .await?;
    anyhow::ensure!(
        worker
            .pending_learning_candidate_request_ids()
            .await?
            .is_empty(),
        "production delivery did not durably acknowledge the receipt"
    );
    Ok(())
}

async fn connect_scout_insights_stream(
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
        .context("Insights Scout-stream connection failed")?;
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
        let bytes = payload
            .data()
            .context("Insights returned an empty Scout signal")?;
        if compressed {
            let mut decoder = flate2::read::ZlibDecoder::new(bytes.as_ref());
            let mut decoded = Vec::with_capacity(bytes.len().saturating_mul(4));
            decoder.read_to_end(&mut decoded)?;
            serde_json::from_slice(&decoded).context("invalid compressed Insights Scout update")
        } else {
            serde_json::from_slice(bytes).context("invalid Insights Scout update")
        }
    })))
}

async fn run_learning_scout_subscription(worker: Arc<StrategyWorker>) -> anyhow::Result<()> {
    let mut retry_delay = std::time::Duration::from_millis(500);
    loop {
        let connected = RSocketFactory::connect()
            .transport(WebsocketClientTransport::from(
                worker.config.learning_stream_url.as_str(),
            ))
            .acceptor(Box::new(|| Box::new(EchoRSocket)))
            .start()
            .await;
        let client = match connected {
            Ok(client) => client,
            Err(error) => {
                eprintln!(
                    "WARN Scout {} could not connect to Learning stream: {error}",
                    worker.config.strategy.as_str()
                );
                tokio::time::sleep(retry_delay).await;
                retry_delay = (retry_delay * 2).min(std::time::Duration::from_secs(15));
                continue;
            }
        };
        let request = serde_json::to_vec(&ScoutStreamSubscription {
            strategy: worker.config.strategy,
            after_sequence: 0,
        })?;
        let mut source = client.request_stream(Payload::builder().set_data(request).build());
        retry_delay = std::time::Duration::from_millis(500);
        while let Some(item) = source.next().await {
            let payload = match item {
                Ok(payload) => payload,
                Err(error) => {
                    eprintln!(
                        "WARN Scout {} Learning stream interrupted: {error}",
                        worker.config.strategy.as_str()
                    );
                    break;
                }
            };
            let Some(bytes) = payload.data() else {
                continue;
            };
            let envelope: ScoutStreamEnvelope = match serde_json::from_slice(bytes) {
                Ok(envelope) => envelope,
                Err(error) => {
                    eprintln!(
                        "WARN Scout {} received invalid Learning update: {error}",
                        worker.config.strategy.as_str()
                    );
                    continue;
                }
            };
            if envelope.strategy != worker.config.strategy {
                continue;
            }
            let replayed_from_cache = envelope.replayed_from_cache;
            match envelope.update {
                ScoutDataUpdate::Assignment(assignment) => {
                    let request = match worker.execute(&serde_json::to_vec(&assignment)?).await {
                        Ok(result) => ScoutCoordinatorRequest::AssignmentResult(result),
                        Err(error) => ScoutCoordinatorRequest::AssignmentFailed {
                            assignment_id: assignment.assignment_id,
                            strategy: worker.config.strategy,
                            detail: error.to_string(),
                        },
                    };
                    let response = client
                        .request_response(
                            Payload::builder()
                                .set_data(serde_json::to_vec(&request)?)
                                .build(),
                        )
                        .await?;
                    if let Some(response) = response {
                        if let Some(data) = response.data() {
                            if !matches!(
                                serde_json::from_slice::<ScoutCoordinatorResponse>(data),
                                Ok(ScoutCoordinatorResponse::AssignmentAcknowledged { .. })
                            ) {
                                eprintln!(
                                    "WARN Scout {} received an unexpected assignment acknowledgement",
                                    worker.config.strategy.as_str()
                                );
                            }
                        }
                    }
                }
                ScoutDataUpdate::HistoricalReplay(request) => {
                    worker
                        .latest_updates
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(
                            "historical_replay".into(),
                            ScoutDataUpdate::HistoricalReplay(request.clone()),
                        );
                    if !replayed_from_cache {
                        let message = match worker.replay(request.clone()).await {
                            Ok(result) => ScoutCoordinatorRequest::ReplayResult(result),
                            Err(error) => ScoutCoordinatorRequest::ReplayFailed {
                                job_id: request.job_id,
                                strategy: worker.config.strategy,
                                detail: error.to_string(),
                            },
                        };
                        let response = client
                            .request_response(
                                Payload::builder()
                                    .set_data(serde_json::to_vec(&message)?)
                                    .build(),
                            )
                            .await?;
                        if !matches!(response.and_then(|payload| payload.data().map(ToOwned::to_owned)), Some(data) if matches!(serde_json::from_slice::<ScoutCoordinatorResponse>(&data), Ok(ScoutCoordinatorResponse::ReplayAcknowledged { .. })))
                        {
                            eprintln!(
                                "WARN Scout {} received an unexpected replay acknowledgement",
                                worker.config.strategy.as_str()
                            );
                        }
                    }
                }
                update => {
                    if let ScoutDataUpdate::Profiles(snapshot) = &update {
                        let result = worker
                            .route_insight_update(ScoutWorkerRouteCommand {
                                request_id: format!("learning-profile-cache:{}", envelope.sequence),
                                strategy: worker.config.strategy,
                                method: ScoutWorkerHttpMethod::Post,
                                path: "/internal/learning-snapshot".into(),
                                payload: snapshot.clone(),
                            })
                            .await;
                        match result {
                            Ok(result) if (200..300).contains(&result.status) => {}
                            Ok(result) => eprintln!(
                                "WARN Scout {} could not apply Learning profile snapshot (HTTP {})",
                                worker.config.strategy.as_str(),
                                result.status
                            ),
                            Err(error) => eprintln!(
                                "WARN Scout {} skipped oversized or invalid Learning profile snapshot: {error}",
                                worker.config.strategy.as_str()
                            ),
                        }
                    }
                    let key = match &update {
                        ScoutDataUpdate::Profiles(_) => "profiles",
                        ScoutDataUpdate::Feedback(_) => "feedback",
                        ScoutDataUpdate::Configuration(_) => "configuration",
                        ScoutDataUpdate::HistoricalReplay(_) => unreachable!(),
                        ScoutDataUpdate::Assignment(_) => unreachable!(),
                    };
                    worker
                        .latest_updates
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(key.into(), update);
                }
            }
        }
        tokio::time::sleep(retry_delay).await;
        retry_delay = (retry_delay * 2).min(std::time::Duration::from_secs(15));
    }
}

async fn run_scout_insights_subscription(worker: Arc<StrategyWorker>) -> anyhow::Result<()> {
    let mut retry_delay = std::time::Duration::from_millis(500);
    loop {
        match crate::live_worker::bounded_insights_stream_connect(
            "Insights Scout stream",
            crate::live_worker::INSIGHTS_STRATEGY_STREAM_CONNECT_TIMEOUT,
            connect_scout_insights_stream(
                &worker.config.insights_stream_url,
                worker.config.strategy,
            ),
        )
        .await
        {
            Ok(mut updates) => {
                worker.metrics.set_insights_connected(true);
                eprintln!(
                    "Scout {} subscribed to Insights updates",
                    worker.config.strategy.as_str()
                );
                retry_delay = std::time::Duration::from_millis(500);
                let (update_sender, mut update_receiver) = tokio::sync::mpsc::channel::<
                    anyhow::Result<crate::StrategyInsightUpdate>,
                >(4_096);
                let reader_metrics = Arc::clone(&worker.metrics);
                let live_stream = worker.config.strategy.is_live_insight();
                tokio::spawn(async move {
                    loop {
                        let next_update = if live_stream {
                            match tokio::time::timeout(
                                std::time::Duration::from_secs(90),
                                updates.next(),
                            )
                            .await
                            {
                                Ok(update) => update,
                                Err(_) => {
                                    reader_metrics.set_insights_connected(false);
                                    let _ = update_sender
                                        .send(Err(anyhow::anyhow!(
                                            "Insights stream idle for 90 seconds"
                                        )))
                                        .await;
                                    return;
                                }
                            }
                        } else {
                            updates.next().await
                        };
                        let Some(update) = next_update else {
                            return;
                        };
                        match update {
                            Ok(update) => {
                                reader_metrics.record_insight_update(update.event_time_ms);
                                if update_sender.send(Ok(update)).await.is_err() {
                                    return;
                                }
                            }
                            Err(error) => {
                                reader_metrics.set_insights_connected(false);
                                let _ = update_sender.send(Err(error)).await;
                                return;
                            }
                        }
                    }
                });
                loop {
                    let Some(next_update) = update_receiver.recv().await else {
                        break;
                    };
                    match next_update {
                        Ok(update) if worker.config.strategy.is_live_insight() => {
                            let mut batch = vec![update];
                            let batch_deadline =
                                tokio::time::Instant::now() + std::time::Duration::from_millis(50);
                            let mut stream_error = None;
                            while batch.len() < 128 {
                                let remaining = batch_deadline
                                    .saturating_duration_since(tokio::time::Instant::now());
                                if remaining.is_zero() {
                                    break;
                                }
                                match tokio::time::timeout(remaining, update_receiver.recv()).await
                                {
                                    Ok(Some(Ok(update))) => batch.push(update),
                                    Ok(Some(Err(error))) => {
                                        stream_error = Some(error);
                                        break;
                                    }
                                    Ok(None) | Err(_) => break,
                                }
                            }
                            if let Err(error) = worker.consume_live_insight_batch(batch).await {
                                eprintln!(
                                    "WARN Scout {} failed to consume Insights update batch: {error}",
                                    worker.config.strategy.as_str()
                                );
                            }
                            if let Some(error) = stream_error {
                                eprintln!(
                                    "WARN Scout {} Insights stream needs resubscribe after update gap: {error}",
                                    worker.config.strategy.as_str()
                                );
                                break;
                            }
                        }
                        Ok(update) => {
                            if let Err(error) = worker.consume_insight_update(update).await {
                                eprintln!(
                                    "WARN Scout {} failed to consume Insights update: {error}",
                                    worker.config.strategy.as_str()
                                );
                            }
                        }
                        Err(error) => {
                            worker.metrics.set_insights_connected(false);
                            eprintln!(
                                "WARN Scout {} Insights stream needs resubscribe after update gap: {error}",
                                worker.config.strategy.as_str()
                            );
                            break;
                        }
                    }
                }
                eprintln!(
                    "WARN Scout {} Insights stream closed; reconnecting",
                    worker.config.strategy.as_str()
                );
                worker.metrics.set_insights_connected(false);
            }
            Err(error) => {
                worker.metrics.set_insights_connected(false);
                eprintln!(
                    "WARN Scout {} could not subscribe to Insights: {error}",
                    worker.config.strategy.as_str()
                );
            }
        }
        tokio::time::sleep(retry_delay).await;
        retry_delay = (retry_delay * 2).min(std::time::Duration::from_secs(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical_scout_candidate_batch_payload_hash;
    use crate::{StrategyMarketSignal, StrategyReplayPoint};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn scout_insights_connect_timeout_returns_to_retry_and_next_attempt_can_connect() {
        let timeout = std::time::Duration::from_millis(5);
        let timed_out = crate::live_worker::bounded_insights_stream_connect(
            "Insights Scout stream",
            timeout,
            std::future::pending::<anyhow::Result<()>>(),
        )
        .await
        .unwrap_err();
        assert!(format!("{timed_out:#}").contains("Insights Scout stream connection timed out"));

        let recovered = crate::live_worker::bounded_insights_stream_connect(
            "Insights Scout stream",
            timeout,
            async { Ok::<_, anyhow::Error>("connected") },
        )
        .await
        .unwrap();
        assert_eq!(recovered, "connected");
    }

    #[test]
    fn live_momentum_is_the_single_learning_evaluate_ingress_owner() {
        assert!(scout_learning_candidate_ingress_owner(
            Strategy::LiveMomentum
        ));
        assert!(!scout_learning_candidate_ingress_owner(
            Strategy::LiveTradeFlow
        ));
        assert!(!scout_learning_candidate_ingress_owner(
            Strategy::LiveVwapDislocation
        ));
    }

    #[test]
    fn learning_candidate_batches_are_bounded_and_source_keyed() {
        let signals = (0..9)
            .map(|index| {
                serde_json::json!({
                    "symbol":"BTC-USDT",
                    "direction":"bullish",
                    "timestamp":index,
                    "source_insight_event_id":format!("insights-event:{index}")
                })
            })
            .collect::<Vec<_>>();
        let source_event_ids = (0..9)
            .map(|index| format!("insights-event:{index}"))
            .collect::<Vec<_>>();

        let batches = learning_candidate_batches(&signals, &source_event_ids);
        assert_eq!(batches.len(), 2);
        assert_eq!(
            batches[0].signals.len(),
            SCOUT_LEARNING_CANDIDATE_BATCH_SIGNALS
        );
        assert_eq!(batches[1].signals.len(), 1);
        assert!(
            batches
                .iter()
                .all(|batch| batch.mode == ScoutWorkMode::Evaluate)
        );
        assert!(
            batches
                .iter()
                .all(|batch| batch.request_id.starts_with("insights-scout-evaluate-v1:"))
        );
        assert!(batches.iter().all(|batch| {
            !source_event_ids
                .iter()
                .any(|id| batch.request_id.contains(id))
        }));
        assert_eq!(
            batches[0].request_id,
            learning_candidate_batches(&signals, &source_event_ids)[0].request_id
        );

        let mut changed_event_ids = source_event_ids.clone();
        changed_event_ids[7] = "insights-event:replacement".into();
        let mut changed_signals = signals.clone();
        changed_signals[7]["source_insight_event_id"] = json!("insights-event:replacement");
        assert_ne!(
            batches[0].request_id,
            learning_candidate_batches(&changed_signals, &changed_event_ids)[0].request_id
        );
        let missing_id_batches = learning_candidate_batches(&signals, &vec![String::new(); 9]);
        assert_eq!(missing_id_batches.len(), 0);
        let mut partial_source_event_ids = source_event_ids.clone();
        partial_source_event_ids[0].clear();
        let partial_batches = learning_candidate_batches(&signals, &partial_source_event_ids);
        assert_eq!(partial_batches.len(), 1);
        assert_eq!(partial_batches[0].signals.len(), 8);
        assert!(learning_candidate_batches(&signals, &source_event_ids[..8]).is_empty());
    }

    #[test]
    fn learning_candidate_batches_split_on_durable_bytes_without_losing_sources() {
        let signals = (0..5)
            .map(|index| {
                serde_json::json!({
                    "symbol":"BTC-USDT",
                    "direction":"bullish",
                    "timestamp":index,
                    "source_insight_event_id":format!("large-insights-event:{index}"),
                    "source_payload":"x".repeat(90 * 1024)
                })
            })
            .collect::<Vec<_>>();
        let event_ids = (0..5)
            .map(|index| format!("large-insights-event:{index}"))
            .collect::<Vec<_>>();

        let batches = learning_candidate_batches(&signals, &event_ids);
        assert_eq!(
            batches
                .iter()
                .map(|batch| batch.signals.len())
                .sum::<usize>(),
            5
        );
        assert!(batches.iter().all(|batch| {
            batch.signals.len() <= SCOUT_LEARNING_CANDIDATE_BATCH_SIGNALS
                && serialize_scout_candidate_batch_durable(batch)
                    .is_ok_and(|payload| payload.len() <= SCOUT_LEARNING_CANDIDATE_MAX_BATCH_BYTES)
        }));
        let flattened = batches
            .iter()
            .flat_map(|batch| batch.signals.iter())
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(flattened, signals);
        assert_eq!(
            batches
                .iter()
                .flat_map(|batch| batch.signals.iter())
                .filter_map(|signal| signal["source_insight_event_id"].as_str())
                .collect::<Vec<_>>(),
            event_ids.iter().map(String::as_str).collect::<Vec<_>>()
        );
        assert_eq!(batches, learning_candidate_batches(&signals, &event_ids));
    }

    fn source_opportunity_fixture() -> serde_json::Value {
        let parameters = BTreeMap::from([("bars_required".to_owned(), 2.0)]);
        let parameters_sha256 =
            crate::core::feedback::StructureAttribution::parameters_sha256_for(&parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        json!({
            "symbol":"BTC-USDT",
            "direction":"bearish",
            "timestamp":1_800_000_000_000_u64,
            "market_regime":"trend",
            "source_insight_event_id":"insights-event:structure-1",
            "candle_reversals":[{
                "detector_id":"REV-2BAR:v1",
                "result":"match",
                "direction":"bearish",
                "timeframe_ms":60_000,
                "availability":"available",
                "market_stream_status":"continuous",
                "opportunity_cluster_id":"op1-00000000000000000000000000000001",
                "catalogue_id":"REV-2BAR",
                "opportunity_identity_version":1,
                "detector_version":"REV-2BAR:v1",
                "variant_id":"default",
                "parameters_sha256":parameters_sha256,
                "parameters":parameters
            }]
        })
    }

    fn triangle_source_opportunity_fixture(detector: &str, direction: &str) -> serde_json::Value {
        let (catalogue, shape, default_pivots) = match detector {
            "CLASS-ASCENDING-TRIANGLE:v1" => (
                "CLASS-ASCENDING-TRIANGLE",
                1.0,
                vec![(100, 110.0), (200, 90.0), (300, 112.0), (400, 95.0)],
            ),
            "CLASS-DESCENDING-TRIANGLE:v1" => (
                "CLASS-DESCENDING-TRIANGLE",
                2.0,
                vec![(100, 120.0), (200, 90.0), (300, 115.0), (400, 95.0)],
            ),
            "CLASS-SYMMETRIC-TRIANGLE:v1" => (
                "CLASS-SYMMETRIC-TRIANGLE",
                3.0,
                vec![(100, 120.0), (200, 90.0), (300, 110.0), (400, 100.0)],
            ),
            "CLASS-RISING-WEDGE:v1" => (
                "CLASS-RISING-WEDGE",
                1.0,
                vec![(100, 110.0), (200, 95.0), (300, 112.0), (400, 99.0)],
            ),
            "CLASS-FALLING-WEDGE:v1" => (
                "CLASS-FALLING-WEDGE",
                2.0,
                vec![(100, 110.0), (200, 95.0), (300, 105.5), (400, 93.0)],
            ),
            _ => panic!("unexpected converging detector {detector}"),
        };
        let pivots = if detector == "CLASS-SYMMETRIC-TRIANGLE:v1" && direction == "bearish" {
            vec![(100, 90.0), (200, 120.0), (300, 100.0), (400, 110.0)]
        } else {
            default_pivots
        };
        let parameters = if detector.contains("-WEDGE:") {
            BTreeMap::from([
                ("confirmed_pivots".to_owned(), 4.0),
                ("wedge_shape".to_owned(), shape),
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
                ("confirmed_shared_high_low_trendlines".to_owned(), 1.0),
                ("confirmed_pivots".to_owned(), 4.0),
                ("triangle_shape".to_owned(), shape),
                ("maximum_flat_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_initial_width_atr".to_owned(), 0.5),
                ("maximum_initial_width_atr".to_owned(), 8.0),
                ("minimum_width_reduction_fraction".to_owned(), 0.10),
                ("strict_closed_bar_breakout".to_owned(), 1.0),
                ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
                ("expiry_bars_after_breakout".to_owned(), 10.0),
                ("pivot_left".to_owned(), 2.0),
                ("pivot_right".to_owned(), 2.0),
            ])
        };
        let parameters_sha256 = crate::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
        let bullish = direction == "bullish";
        let base = 1_800_000_000_000_u64;
        let absolute_pivots = pivots
            .iter()
            .map(|(at, price)| (base + at, *price))
            .collect::<Vec<_>>();
        let detected = [base + 110, base + 210, base + 310, base + 410];
        let confirmed = [base + 150, base + 250, base + 350, base + 450];
        let breakout = base + 460;
        let observed = base + 500;
        let high_first = pivots[0].1 > pivots[1].1;
        let invalidation_anchor = match (bullish, high_first) {
            (true, true) | (false, false) => 3,
            (true, false) | (false, true) => 2,
        };
        let invalidation = if bullish { 91.0 } else { 114.0 };
        let target = if bullish { 130.0 } else { 80.0 };
        json!({
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "direction":"neutral",
            "timestamp":observed,
            "market_regime":"trend",
            "source_insight_event_id":"insights-event:triangle-exact",
            "candle_reversals":[{
                "detector_id":detector,
                "result":"match",
                "direction":direction,
                "timeframe_ms":60_000,
                "availability":"available",
                "market_stream_status":"continuous",
                "observed_at_ms":observed,
                "occurred_at_ms":base + 100,
                "detected_at_ms":base + 410,
                "confirmed_at_ms":breakout,
                "expiry_at_ms":base + 1000,
                "opportunity_cluster_id":"op1-0123456789abcdef0123456789abcdef",
                "catalogue_id":catalogue,
                "opportunity_identity_version":1,
                "detector_version":detector,
                "variant_id":"default",
                "parameters_sha256":parameters_sha256,
                "parameters":parameters,
                "pattern_geometry":{
                    "detector_id":detector,
                    "observed_at_ms":observed,
                    "pivots":absolute_pivots,
                    "pivot_detection_at_ms":detected,
                    "pivot_confirmation_at_ms":confirmed,
                    "invalidation_anchor_index":invalidation_anchor,
                    "invalidation_level":invalidation,
                    "target_level":target,
                    "occurred_at_ms":base + 100,
                    "detected_at_ms":base + 410,
                    "confirmed_at_ms":breakout,
                    "expiry_at_ms":base + 1000
                }
            }]
        })
    }

    #[test]
    fn classical_triangle_projection_preserves_exact_source_into_learning_candidate_plan() {
        for detector in [
            "CLASS-ASCENDING-TRIANGLE:v1",
            "CLASS-DESCENDING-TRIANGLE:v1",
            "CLASS-SYMMETRIC-TRIANGLE:v1",
        ] {
            for direction in ["bullish", "bearish"] {
                let signal = triangle_source_opportunity_fixture(detector, direction);
                let attributions = source_structure_attributions(&signal);
                assert_eq!(attributions.len(), 1, "{detector} {direction}");
                assert_eq!(attributions[0].detector_version, detector);
                assert_eq!(
                    attributions[0]
                        .context
                        .as_ref()
                        .unwrap()
                        .direction
                        .as_deref(),
                    Some(direction)
                );
                assert_eq!(
                    attributions[0].opportunity_cluster_id,
                    "op1-0123456789abcdef0123456789abcdef"
                );
                let event_id = "insights-event:triangle-exact";
                let batches = learning_candidate_batches(&[signal], &[event_id.to_owned()]);
                assert_eq!(batches.len(), 1, "{detector} {direction}");
                assert_eq!(batches[0].signals[0]["source_insight_event_id"], event_id);
                assert_eq!(
                    batches[0].signals[0]["structure_attribution"]["detector_version"],
                    detector
                );
                assert_eq!(
                    batches[0].signals[0]["structure_attribution"]["context"]["target_level"],
                    if direction == "bullish" { 130.0 } else { 80.0 }
                );
            }
        }
    }

    #[test]
    fn classical_wedge_projection_is_typed_causal_and_preserved_for_learning() {
        for (detector, direction) in [
            ("CLASS-RISING-WEDGE:v1", "bullish"),
            ("CLASS-RISING-WEDGE:v1", "bearish"),
            ("CLASS-FALLING-WEDGE:v1", "bullish"),
            ("CLASS-FALLING-WEDGE:v1", "bearish"),
        ] {
            let signal = triangle_source_opportunity_fixture(detector, direction);
            let attributions = source_structure_attributions(&signal);
            assert_eq!(attributions.len(), 1, "{detector} {direction}");
            assert_eq!(
                attributions[0].catalogue_id,
                detector.trim_end_matches(":v1")
            );
            assert_eq!(attributions[0].detector_version, detector);
            assert_eq!(
                attributions[0]
                    .context
                    .as_ref()
                    .unwrap()
                    .direction
                    .as_deref(),
                Some(direction)
            );
            assert!(attributions[0].has_verified_parameters());
            assert_eq!(
                attributions[0].parameters_sha256,
                if detector == "CLASS-RISING-WEDGE:v1" {
                    "sha256:d6a7379ceaf3ca2efcec8086009f62a792509df46059e6f8b5785dafd6e953c1"
                } else {
                    "sha256:dc5434cc17eaed6dc8dcb2b03e3dbc3adba9e9eecf46b4d3fe54b35c1e794ceb"
                }
            );
            let batches = learning_candidate_batches(
                std::slice::from_ref(&signal),
                &["insights-event:triangle-exact".to_owned()],
            );
            assert_eq!(batches.len(), 1, "{detector} {direction}");
            assert_eq!(
                batches[0].signals[0]["structure_attribution"]["detector_version"],
                detector
            );
            assert_eq!(
                batches[0].signals[0]["source_insight_event_id"],
                "insights-event:triangle-exact"
            );
        }
    }

    #[test]
    fn wedge_projection_rejects_prebreakout_future_terminal_and_mismatched_contracts() {
        let mut prebreakout =
            triangle_source_opportunity_fixture("CLASS-RISING-WEDGE:v1", "bullish");
        prebreakout["candle_reversals"][0]["direction"] = serde_json::Value::Null;
        prebreakout["candle_reversals"][0]["confirmed_at_ms"] = serde_json::Value::Null;
        prebreakout["candle_reversals"][0]["pattern_geometry"]["confirmed_at_ms"] =
            serde_json::Value::Null;
        assert!(source_structure_attributions(&prebreakout).is_empty());

        let mut future = triangle_source_opportunity_fixture("CLASS-FALLING-WEDGE:v1", "bearish");
        future["timestamp"] = json!(1_800_000_000_400_u64);
        assert!(source_structure_attributions(&future).is_empty());

        let mut invalidated =
            triangle_source_opportunity_fixture("CLASS-RISING-WEDGE:v1", "bearish");
        invalidated["candle_reversals"][0]["pattern_geometry"]["invalidated_at_ms"] =
            json!(1_800_000_000_480_u64);
        assert!(source_structure_attributions(&invalidated).is_empty());

        let mut expired = triangle_source_opportunity_fixture("CLASS-FALLING-WEDGE:v1", "bearish");
        expired["candle_reversals"][0]["pattern_geometry"]["expired_at_ms"] =
            json!(1_800_000_000_480_u64);
        assert!(source_structure_attributions(&expired).is_empty());

        let mut wrong_orientation =
            triangle_source_opportunity_fixture("CLASS-RISING-WEDGE:v1", "bullish");
        wrong_orientation["candle_reversals"][0]["pattern_geometry"]["pivots"] = json!([
            [1_800_000_000_100_u64, 110.0],
            [1_800_000_000_200_u64, 95.0],
            [1_800_000_000_300_u64, 105.5],
            [1_800_000_000_400_u64, 93.0]
        ]);
        assert!(source_structure_attributions(&wrong_orientation).is_empty());

        let mut wrong_id = triangle_source_opportunity_fixture("CLASS-FALLING-WEDGE:v1", "bullish");
        wrong_id["candle_reversals"][0]["catalogue_id"] = json!("CLASS-RISING-WEDGE");
        assert!(source_structure_attributions(&wrong_id).is_empty());

        let mut wrong_geometry_id =
            triangle_source_opportunity_fixture("CLASS-FALLING-WEDGE:v1", "bullish");
        wrong_geometry_id["candle_reversals"][0]["pattern_geometry"]["detector_id"] =
            json!("CLASS-RISING-WEDGE:v1");
        assert!(source_structure_attributions(&wrong_geometry_id).is_empty());

        let mut wrong_parameters =
            triangle_source_opportunity_fixture("CLASS-RISING-WEDGE:v1", "bullish");
        wrong_parameters["candle_reversals"][0]["parameters"]["wedge_shape"] = json!(2.0);
        let parameters: BTreeMap<String, f64> =
            serde_json::from_value(wrong_parameters["candle_reversals"][0]["parameters"].clone())
                .unwrap();
        wrong_parameters["candle_reversals"][0]["parameters_sha256"] = json!(
            crate::StructureAttribution::parameters_sha256_for(&parameters)
                .strip_prefix("sha256:")
                .unwrap()
        );
        assert!(source_structure_attributions(&wrong_parameters).is_empty());
    }

    #[test]
    fn triangle_consumer_rejects_prebreakout_lookahead_and_terminal_geometry() {
        let mut prebreakout =
            triangle_source_opportunity_fixture("CLASS-ASCENDING-TRIANGLE:v1", "bullish");
        prebreakout["candle_reversals"][0]["direction"] = serde_json::Value::Null;
        prebreakout["candle_reversals"][0]["confirmed_at_ms"] = serde_json::Value::Null;
        prebreakout["candle_reversals"][0]["pattern_geometry"]["confirmed_at_ms"] =
            serde_json::Value::Null;
        prebreakout["candle_reversals"][0]["pattern_geometry"]["target_level"] =
            serde_json::Value::Null;
        prebreakout["candle_reversals"][0]["pattern_geometry"]["invalidation_level"] =
            serde_json::Value::Null;
        assert!(source_structure_attributions(&prebreakout).is_empty());

        let mut future =
            triangle_source_opportunity_fixture("CLASS-SYMMETRIC-TRIANGLE:v1", "bullish");
        future["timestamp"] = json!(1_800_000_000_400_u64);
        assert!(source_structure_attributions(&future).is_empty());

        let mut invalidated =
            triangle_source_opportunity_fixture("CLASS-DESCENDING-TRIANGLE:v1", "bearish");
        invalidated["candle_reversals"][0]["pattern_geometry"]["invalidated_at_ms"] =
            json!(1_800_000_000_480_u64);
        assert!(source_structure_attributions(&invalidated).is_empty());
        let batches = learning_candidate_batches(
            &[invalidated],
            &["insights-event:triangle-exact".to_owned()],
        );
        assert_eq!(batches.len(), 1);
        assert_eq!(
            batches[0].signals[0]["structure_evidence_disposition"],
            "stale"
        );
        assert!(batches[0].signals[0].get("structure_attribution").is_none());

        let mut expired =
            triangle_source_opportunity_fixture("CLASS-ASCENDING-TRIANGLE:v1", "bullish");
        expired["candle_reversals"][0]["pattern_geometry"]["expired_at_ms"] =
            json!(1_800_000_000_480_u64);
        assert!(source_structure_attributions(&expired).is_empty());
        let expired_batches =
            learning_candidate_batches(&[expired], &["insights-event:triangle-exact".to_owned()]);
        assert_eq!(expired_batches.len(), 1);
        assert_eq!(
            expired_batches[0].signals[0]["structure_evidence_disposition"],
            "stale"
        );

        let mut malformed =
            triangle_source_opportunity_fixture("CLASS-SYMMETRIC-TRIANGLE:v1", "bullish");
        malformed["candle_reversals"][0]["parameters"]["triangle_shape"] = json!(1.0);
        let parameters: BTreeMap<String, f64> =
            serde_json::from_value(malformed["candle_reversals"][0]["parameters"].clone()).unwrap();
        malformed["candle_reversals"][0]["parameters_sha256"] = json!(
            crate::StructureAttribution::parameters_sha256_for(&parameters)
                .strip_prefix("sha256:")
                .unwrap()
        );
        assert!(source_structure_attributions(&malformed).is_empty());
    }

    fn rev_sfp_source_opportunity_fixture() -> serde_json::Value {
        let parameters = BTreeMap::from([
            ("minimum_penetration_atr".to_owned(), 0.10),
            ("maximum_penetration_atr".to_owned(), 0.50),
            ("reclaim_bars".to_owned(), 3.0),
            ("post_confirmation_bars".to_owned(), 10.0),
            ("pivot_left".to_owned(), 2.0),
            ("pivot_right".to_owned(), 2.0),
        ]);
        let parameters_sha256 =
            crate::core::feedback::StructureAttribution::parameters_sha256_for(&parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned();
        json!({
            "test_only_synthetic":true,
            "symbol":"BTC-USDT",
            "direction":"bearish",
            "timestamp":1_800_000_000_000_u64,
            "market_regime":"trend",
            "source_insight_event_id":"test-only-synthetic:insights-event:rev-sfp-1",
            "candle_reversals":[{
                "detector_id":"REV-SFP:v1",
                "result":"match",
                "direction":"bearish",
                "timeframe_ms":60_000,
                "availability":"available",
                "market_stream_status":"continuous",
                "volume_status":"complete",
                "observed_at_ms":1_800_000_000_000_u64,
                "level":100.0,
                "sweep_extreme":101.0,
                "target_level":98.0,
                "atr_at_sweep":2.0,
                "penetration_atr":0.2,
                "occurred_at_ms":1_799_999_990_000_u64,
                "detected_at_ms":1_799_999_991_000_u64,
                "confirmed_at_ms":1_799_999_992_000_u64,
                "expiry_at_ms":1_800_000_600_000_u64,
                "confirmation_bars":1,
                "opportunity_cluster_id":"op1-00000000000000000000000000000002",
                "catalogue_id":"REV-SFP",
                "opportunity_identity_version":1,
                "detector_version":"REV-SFP:v1",
                "variant_id":"default",
                "parameters_sha256":parameters_sha256,
                "parameters":parameters
            }]
        })
    }

    #[test]
    fn source_issued_opportunity_is_forwarded_with_exact_validated_lineage() {
        let signal = source_opportunity_fixture();
        let attributions = source_structure_attributions(&signal);
        assert_eq!(attributions.len(), 1);
        let attribution = &attributions[0];
        assert!(attribution.is_valid());
        assert_eq!(attribution.catalogue_id, "REV-2BAR");
        assert_eq!(attribution.detector_id, "REV-2BAR:v1");
        assert_eq!(attribution.variant_id, "default");
        assert_eq!(attribution.arm_role, "context");
        assert_eq!(
            attribution.opportunity_cluster_id,
            "op1-00000000000000000000000000000001"
        );

        let batches = learning_candidate_batches(
            std::slice::from_ref(&signal),
            &["insights-event:structure-1".to_owned()],
        );
        assert_eq!(batches.len(), 1);
        assert_eq!(
            batches[0].signals[0]["structure_attribution"]["catalogue_id"],
            "REV-2BAR"
        );
        assert_eq!(
            batches[0].signals[0]["source_insight_event_id"],
            "insights-event:structure-1"
        );
        let mut neutral_source = signal;
        neutral_source["direction"] = json!("neutral");
        let structure_scoped_batches = learning_candidate_batches(
            &[neutral_source],
            &["insights-event:structure-1".to_owned()],
        );
        assert_eq!(structure_scoped_batches.len(), 1);
        assert_eq!(
            structure_scoped_batches[0].signals[0]["direction"],
            "bearish"
        );
    }

    #[test]
    fn supported_breakout_pullback_occurrences_enter_the_existing_learning_scout_queue() {
        let parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("bars_required".to_owned(), 22.0),
            ("minimum_breakout_clearance_atr".to_owned(), 0.05),
            ("maximum_retest_tolerance_atr".to_owned(), 0.25),
            ("maximum_retest_bars".to_owned(), 10.0),
            ("atr_ranges".to_owned(), 14.0),
        ]);
        let parameters_sha256 = crate::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
        let event_id = "insights-event:cont-bp-1".to_owned();
        let signal = serde_json::json!({
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "direction":"neutral",
            "timestamp":1_800_000_000_100_u64,
            "source_insight_event_id":event_id,
            "market_regime":"range",
            "continuations":[{
                "detector_id":"CONT-BP:v1",
                "result":"match",
                "direction":"bullish",
                "timeframe_ms":60000,
                "availability":"available",
                "market_stream_status":"continuous",
                "volume_status":"complete",
                "gap_count":0,
                "rejected_out_of_order":0,
                "restart_generation":1,
                "observed_at_ms":1_800_000_000_100_u64,
                "boundary_level":100.0,
                "breakout_at_ms":1_800_000_000_020_u64,
                "retest_at_ms":1_800_000_000_100_u64,
                "atr_at_breakout":2.0,
                "retest_tolerance_atr":0.25,
                "expiry_at_ms":1_800_000_000_620_u64,
                "opportunity_cluster_id":"op1-0123456789abcdef0123456789abcdef",
                "catalogue_id":"CONT-BP",
                "opportunity_identity_version":1,
                "detector_version":"CONT-BP:v1",
                "variant_id":"breakout-retest",
                "parameters_sha256":parameters_sha256,
                "parameters":parameters
            }]
        });
        let batches = learning_candidate_batches(&[signal], &[event_id]);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].mode, ScoutWorkMode::Evaluate);
        assert!(
            batches[0]
                .request_id
                .starts_with("insights-scout-evaluate-structure-v1:")
        );
        assert_eq!(batches[0].signals[0]["direction"], "bullish");
        assert_eq!(
            batches[0].signals[0]["structure_attribution"]["catalogue_id"],
            "CONT-BP"
        );
        assert_eq!(
            batches[0].signals[0]["structure_attribution"]["opportunity_cluster_id"],
            "op1-0123456789abcdef0123456789abcdef"
        );
    }

    #[test]
    fn supported_h1h2_occurrences_preserve_attempt_pivot_lineage_in_learning_queue() {
        let parameters = BTreeMap::from([
            ("confirmed_trend_swings".to_owned(), 4.0),
            ("maximum_attempts".to_owned(), 2.0),
            ("recent_window_bars".to_owned(), 12.0),
            ("strict_close_beyond_prior_extreme".to_owned(), 1.0),
        ]);
        let parameters_sha256 = crate::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
        let event_id = "insights-event:cont-h1h2-1".to_owned();
        let signal = serde_json::json!({
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "direction":"neutral",
            "timestamp":1_800_000_000_180_u64,
            "source_insight_event_id":event_id,
            "market_regime":"trend",
            "continuations":[{
                "detector_id":"CONT-H1H2-L1L2:v1",
                "result":"match",
                "direction":"bearish",
                "timeframe_ms":60000,
                "availability":"available",
                "market_stream_status":"continuous",
                "volume_status":"complete",
                "gap_count":0,
                "rejected_out_of_order":0,
                "restart_generation":1,
                "observed_at_ms":1_800_000_000_180_u64,
                "boundary_level":99.0,
                "breakout_at_ms":1_800_000_000_180_u64,
                "expiry_at_ms":1_800_000_720_000_u64,
                "attempt_number":2,
                "trend_swing_occurrence_at_ms":[1,2,3,4],
                "trend_swing_confirmation_at_ms":[2,3,4,5],
                "countertrend_close_at_ms":1_800_000_000_120_u64,
                "opportunity_cluster_id":"op1-0123456789abcdef0123456789abcdef",
                "catalogue_id":"CONT-H1H2-L1L2",
                "opportunity_identity_version":1,
                "detector_version":"CONT-H1H2-L1L2:v1",
                "variant_id":"default",
                "parameters_sha256":parameters_sha256,
                "parameters":parameters
            }]
        });
        let batches = learning_candidate_batches(&[signal], &[event_id]);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].mode, ScoutWorkMode::Evaluate);
        let attribution = &batches[0].signals[0]["structure_attribution"];
        assert_eq!(attribution["catalogue_id"], "CONT-H1H2-L1L2");
        assert_eq!(
            attribution["opportunity_cluster_id"],
            "op1-0123456789abcdef0123456789abcdef"
        );
        assert_eq!(attribution["context"]["attempt_number"], 2);
        assert_eq!(
            attribution["context"]["countertrend_close_at_ms"],
            1_800_000_000_120_u64
        );
        assert_eq!(
            attribution["context"]["trend_swing_confirmation_at_ms"][3],
            5
        );
    }

    #[test]
    fn unknown_or_unsupported_source_identity_never_becomes_structure_attribution() {
        let mut signal = source_opportunity_fixture();
        assert_eq!(source_structure_attributions(&signal).len(), 1);
        signal["candle_reversals"][0]["opportunity_cluster_id"] = serde_json::Value::Null;
        assert!(source_structure_attributions(&signal).is_empty());
        signal["candle_reversals"][0]["opportunity_cluster_id"] =
            json!("op1-00000000000000000000000000000001");
        signal["candle_reversals"][0]["catalogue_id"] = json!("REV-3DRIVE");
        assert!(source_structure_attributions(&signal).is_empty());
        signal["candle_reversals"][0]["catalogue_id"] = json!("REV-2BAR");
        signal["candle_reversals"][0]["detector_version"] = json!("REV-SFP:v1");
        signal["candle_reversals"][0]["detector_id"] = json!("REV-SFP:v1");
        assert!(source_structure_attributions(&signal).is_empty());
        signal["candle_reversals"][0]["detector_version"] = json!("REV-2BAR:v1");
        signal["candle_reversals"][0]["detector_id"] = json!("REV-2BAR:v1");
        signal["candle_reversals"][0]["availability"] = json!("restarted");
        assert!(source_structure_attributions(&signal).is_empty());
    }

    #[test]
    fn incomplete_and_expired_source_occurrences_enter_durable_queue_as_dispositions() {
        let mut incomplete = source_opportunity_fixture();
        incomplete["direction"] = json!("neutral");
        incomplete["timestamp"] = json!(1_800_000_000_100_u64);
        incomplete["source_insight_event_id"] = json!("insights-event:structure-restarted");
        incomplete["candle_reversals"][0]["availability"] = json!("restarted");
        incomplete["candle_reversals"][0]["expiry_at_ms"] = json!(1_800_000_000_500_u64);
        let event_id = "insights-event:structure-restarted";
        let batches = learning_candidate_batches(&[incomplete], &[event_id.to_owned()]);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].mode, ScoutWorkMode::Evaluate);
        let queued = &batches[0].signals[0];
        assert_eq!(queued["source_insight_event_id"], event_id);
        assert_eq!(queued["direction"], "bearish");
        assert_eq!(queued["structure_evidence_disposition"], "incomplete");
        assert!(queued.get("structure_attribution").is_none());
        assert_eq!(
            queued["structure_observation"]["schema_version"],
            "structure_observation:v1"
        );
        assert_eq!(queued["structure_observation"]["catalogue_id"], "REV-2BAR");
        assert_eq!(
            queued["structure_observation"]["opportunity_cluster_id"],
            "op1-00000000000000000000000000000001"
        );

        let mut expired = source_opportunity_fixture();
        expired["direction"] = json!("neutral");
        expired["timestamp"] = json!(1_800_000_000_100_u64);
        expired["source_insight_event_id"] = json!("insights-event:structure-expired");
        expired["candle_reversals"][0]["expiry_at_ms"] = json!(1_800_000_000_000_u64);
        let expired_event_id = "insights-event:structure-expired";
        let expired_batches =
            learning_candidate_batches(&[expired], &[expired_event_id.to_owned()]);
        assert_eq!(expired_batches.len(), 1);
        let expired_queued = &expired_batches[0].signals[0];
        assert_eq!(expired_queued["structure_evidence_disposition"], "stale");
        assert_eq!(
            expired_queued["structure_observation"]["catalogue_id"],
            "REV-2BAR"
        );
        assert!(expired_queued.get("structure_attribution").is_none());
    }

    #[test]
    fn failed_source_observation_does_not_inherit_a_separate_valid_attribution() {
        let mut mixed = source_opportunity_fixture();
        mixed["timestamp"] = json!(1_800_000_000_100_u64);
        mixed["source_insight_event_id"] = json!("insights-event:mixed-structure-source");
        let valid = mixed["candle_reversals"][0].clone();
        let mut incomplete = valid.clone();
        incomplete["availability"] = json!("restarted");
        incomplete["opportunity_cluster_id"] = json!("op1-00000000000000000000000000000002");
        mixed["candle_reversals"] = json!([valid, incomplete]);

        let batches = learning_candidate_batches(
            &[mixed],
            &["insights-event:mixed-structure-source".to_owned()],
        );
        let signals = batches
            .iter()
            .flat_map(|batch| batch.signals.iter())
            .collect::<Vec<_>>();
        assert_eq!(signals.len(), 2);
        assert!(signals.iter().any(|signal| {
            signal["structure_attribution"]["opportunity_cluster_id"]
                == "op1-00000000000000000000000000000001"
                && signal.get("structure_observation").is_none()
        }));
        let failed_observation = signals
            .iter()
            .find(|signal| signal.get("structure_observation").is_some())
            .expect("the source-issued incomplete occurrence remains separately queued");
        assert_eq!(
            failed_observation["structure_evidence_disposition"],
            "incomplete"
        );
        assert_eq!(
            failed_observation["structure_observation"]["opportunity_cluster_id"],
            "op1-00000000000000000000000000000002"
        );
        assert!(failed_observation.get("structure_attribution").is_none());
    }

    #[test]
    fn source_opportunity_request_key_is_stable_and_payload_changes_are_detectable() {
        let signal = source_opportunity_fixture();
        let first = learning_candidate_batches(
            std::slice::from_ref(&signal),
            &["insights-event:structure-1".to_owned()],
        )
        .remove(0);
        let mut changed = signal;
        changed["candle_reversals"][0]["parameters"]["bars_required"] = json!(3.0);
        let changed_parameters = BTreeMap::from([("bars_required".to_owned(), 3.0)]);
        changed["candle_reversals"][0]["parameters_sha256"] = json!(
            crate::core::feedback::StructureAttribution::parameters_sha256_for(&changed_parameters)
                .strip_prefix("sha256:")
                .unwrap()
        );
        let changed_batch =
            learning_candidate_batches(&[changed], &["insights-event:structure-1".to_owned()])
                .remove(0);
        assert_eq!(first.request_id, changed_batch.request_id);
        assert_ne!(
            canonical_scout_candidate_batch_payload_hash(&first).unwrap(),
            canonical_scout_candidate_batch_payload_hash(&changed_batch).unwrap()
        );

        let mut repeated_snapshot = source_opportunity_fixture();
        repeated_snapshot["source_insight_event_id"] = json!("insights-event:structure-2");
        repeated_snapshot["timestamp"] = json!(1_800_000_000_200_u64);
        let repeated_batch = learning_candidate_batches(
            &[repeated_snapshot],
            &["insights-event:structure-2".to_owned()],
        )
        .remove(0);
        // Distinct source events within one active cluster are separate
        // observations; replay of each exact event/opportunity tuple remains
        // idempotent, while Learning collapses cluster-level effective N.
        assert_ne!(first.request_id, repeated_batch.request_id);
        assert_ne!(
            canonical_scout_candidate_batch_payload_hash(&first).unwrap(),
            canonical_scout_candidate_batch_payload_hash(&repeated_batch).unwrap()
        );
    }

    #[test]
    fn learning_candidate_filter_skips_only_signals_without_directional_eligible_scope() {
        let mut signals = vec![
            json!({"symbol":"BTC-USDT","direction":"neutral"}),
            json!({"symbol":"USDC-PLN","direction":"bullish"}),
            json!({"symbol":"BTC-USDT","direction":"bullish","strategy_candidate":true}),
            json!({
                "symbol":"BTC-USDT",
                "strategy":"live-momentum",
                "direction":"neutral",
                "components":{"momentum_10s_percent":0.2,"trend_5m_volatility_units":0.1}
            }),
            json!({"symbol":"BTC-USDT","strategy":"live-momentum","direction":"bearish"}),
        ];
        let event_ids = (0..signals.len())
            .map(|index| format!("source-event-{index}"))
            .collect::<Vec<_>>();
        for (signal, event_id) in signals.iter_mut().zip(&event_ids) {
            signal["source_insight_event_id"] = json!(event_id);
        }

        let batches = learning_candidate_batches(&signals, &event_ids);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].signals.len(), 2);
        assert_eq!(batches[0].signals[0], signals[3]);
        assert_eq!(batches[0].signals[1], signals[4]);
        assert_eq!(
            batches[0].request_id,
            learning_candidate_batch_request_id(&[
                "source-event-3".into(),
                "source-event-4".into()
            ])
        );
        // Filtering is Learning-only: the validated neutral signal remains a
        // valid local Scout input and is not dropped by signal normalization.
        let timestamp_ms = 1_000;
        let neutral_update = crate::StrategyInsightUpdate {
            contract_version: crate::STRATEGY_INSIGHT_UPDATE_VERSION,
            event_id: "source-event-neutral".into(),
            event_time_ms: timestamp_ms,
            signal: Some(StrategyMarketSignal {
                symbol: "BTC-USDT".into(),
                direction: "neutral".into(),
                timestamp: timestamp_ms,
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..StrategyMarketSignal::default()
            }),
            market: Some(json!({
                "bids":[{"price":99.0}],
                "asks":[{"price":101.0}],
                "updated_at_ms":timestamp_ms
            })),
            taker_fee_rate: None,
            daily_snapshot: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        let locally_routed_signal = live_scout_signal(neutral_update).unwrap().unwrap();
        assert_eq!(locally_routed_signal["direction"], "neutral");
        assert!(
            learning_candidate_batches(&[locally_routed_signal], &["source-event-neutral".into()])
                .is_empty()
        );
    }

    #[tokio::test]
    async fn durable_learning_candidate_queue_recovers_after_restart_and_rejects_payload_reuse() {
        let path = std::env::temp_dir().join(format!(
            "scout-learning-candidate-outbox-{}-{}.sqlite",
            std::process::id(),
            scout_worker_now_ms()
        ));
        let config = || ScoutWorkerConfig {
            strategy: Strategy::LiveMomentum,
            listen_addr: "127.0.0.1:0".into(),
            state_path: path.clone(),
            max_in_flight: 1,
            max_payload_bytes: 1_048_576,
            max_persisted_results: 100,
            metrics_listen_addr: "127.0.0.1:0".into(),
            insights_stream_url: "ws://127.0.0.1:1".into(),
            insights_rpc_url: "ws://127.0.0.1:2".into(),
            learning_stream_url: "ws://127.0.0.1:1".into(),
        };
        let raw_structure_signal = rev_sfp_source_opportunity_fixture();
        assert_eq!(raw_structure_signal["test_only_synthetic"], true);
        let event_timestamp = raw_structure_signal["timestamp"].as_u64().unwrap();
        let source_event_id = raw_structure_signal["source_insight_event_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let update = crate::StrategyInsightUpdate {
            contract_version: crate::STRATEGY_INSIGHT_UPDATE_VERSION,
            event_id: source_event_id.clone(),
            event_time_ms: event_timestamp,
            signal: Some(serde_json::from_value(raw_structure_signal).unwrap()),
            market: Some(json!({
                "bids":[{"price":99.0}],
                "asks":[{"price":101.0}],
                "updated_at_ms":event_timestamp
            })),
            taker_fee_rate: Some(0.001),
            daily_snapshot: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        let source_signal = live_scout_signal(update).unwrap().unwrap();
        assert_eq!(source_signal["source_insight_event_id"], source_event_id);
        assert_eq!(source_signal["best_bid"], 99.0);
        assert_eq!(source_signal["best_ask"], 101.0);
        let batch = learning_candidate_batches(
            &[source_signal.clone()],
            std::slice::from_ref(&source_event_id),
        )
        .remove(0);
        let source_attribution = &batch.signals[0]["structure_attribution"];
        assert_eq!(source_attribution["catalogue_id"], "REV-SFP");
        assert_eq!(source_attribution["detector_version"], "REV-SFP:v1");
        assert_eq!(source_attribution["variant_id"], "default");
        assert_eq!(
            source_attribution["opportunity_cluster_id"],
            "op1-00000000000000000000000000000002"
        );
        assert_eq!(source_attribution["context"]["penetration_atr"], 0.2);
        let worker = StrategyWorker::open(config()).unwrap();
        worker
            .enqueue_learning_candidate_batch(batch.clone())
            .await
            .unwrap();
        worker
            .enqueue_learning_candidate_batch(batch.clone())
            .await
            .expect("same durable request must be idempotent");
        let mut changed_source = source_signal.clone();
        changed_source["candle_reversals"][0]["parameters"]["pivot_left"] = json!(3.0);
        let mut changed_parameters = source_attribution["parameters"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.as_f64().unwrap()))
            .collect::<BTreeMap<_, _>>();
        changed_parameters.insert("pivot_left".to_owned(), 3.0);
        changed_source["candle_reversals"][0]["parameters_sha256"] = json!(
            crate::core::feedback::StructureAttribution::parameters_sha256_for(&changed_parameters)
                .strip_prefix("sha256:")
                .unwrap()
        );
        let changed_source_batch =
            learning_candidate_batches(&[changed_source], std::slice::from_ref(&source_event_id))
                .remove(0);
        assert_eq!(batch.request_id, changed_source_batch.request_id);
        assert!(
            worker
                .enqueue_learning_candidate_batch(changed_source_batch)
                .await
                .is_err()
        );
        drop(worker);

        let restarted = StrategyWorker::open(config()).unwrap();
        let (recovered, request_hash, _created_at_ms) = restarted
            .claim_oldest_learning_candidate_batch()
            .await
            .unwrap()
            .expect("pending source batch should survive worker restart");
        assert_eq!(recovered, batch);
        restarted
            .acknowledge_learning_candidate_batch(&recovered.request_id, &request_hash)
            .await
            .unwrap();
        assert!(
            restarted
                .claim_oldest_learning_candidate_batch()
                .await
                .unwrap()
                .is_none()
        );

        let mut changed = batch;
        changed.signals[0]["direction"] = json!("bearish");
        // The durable row was acknowledged above, so exercise the exact
        // same-ID/different-payload conflict while an item is pending.
        restarted
            .enqueue_learning_candidate_batch(ScoutCandidateBatch {
                request_id: "changed-payload-pending".into(),
                mode: ScoutWorkMode::Evaluate,
                signals: vec![json!({"symbol":"BTC-USDT","direction":"bullish"})],
            })
            .await
            .unwrap();
        changed.request_id = "changed-payload-pending".into();
        assert!(
            restarted
                .enqueue_learning_candidate_batch(changed)
                .await
                .is_err()
        );
        drop(restarted);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn startup_recovery_updates_only_claimed_rows_through_the_fifo_index() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE scout_learning_candidate_batches (
                    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                    request_id TEXT NOT NULL UNIQUE,
                    request_hash BLOB NOT NULL,
                    payload_json BLOB NOT NULL,
                    created_at_ms INTEGER NOT NULL,
                    in_flight INTEGER NOT NULL DEFAULT 0
                );
                CREATE INDEX scout_learning_candidate_batches_fifo
                    ON scout_learning_candidate_batches(in_flight, sequence);",
            )
            .unwrap();
        for index in 0..64 {
            connection
                .execute(
                    "INSERT INTO scout_learning_candidate_batches
                         (request_id, request_hash, payload_json, created_at_ms, in_flight)
                     VALUES (?1, X'00', X'00', 1, ?2)",
                    params![
                        format!("idle-{index}"),
                        if index == 31 { 1_i64 } else { 0_i64 }
                    ],
                )
                .unwrap();
        }

        let mut plan = connection
            .prepare(
                "EXPLAIN QUERY PLAN UPDATE scout_learning_candidate_batches
                 SET in_flight = 0 WHERE in_flight = 1",
            )
            .unwrap();
        let details = plan
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            details
                .iter()
                .any(|detail| detail.contains("scout_learning_candidate_batches_fifo")),
            "startup reset should seek the existing in-flight queue index: {details:?}"
        );
        drop(plan);

        assert_eq!(
            reset_stale_in_flight_learning_candidate_batches(&connection).unwrap(),
            1
        );
        let active_rows: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM scout_learning_candidate_batches WHERE in_flight = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let idle_rows: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM scout_learning_candidate_batches WHERE in_flight = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(active_rows, 0);
        assert_eq!(idle_rows, 64);
    }

    #[tokio::test]
    async fn durable_learning_candidate_enqueue_waits_at_bound_and_resumes_after_delete() {
        let path = std::env::temp_dir().join(format!(
            "scout-learning-candidate-full-{}-{}.sqlite",
            std::process::id(),
            scout_worker_now_ms()
        ));
        let worker = Arc::new(
            StrategyWorker::open(ScoutWorkerConfig {
                strategy: Strategy::LiveMomentum,
                listen_addr: "127.0.0.1:0".into(),
                state_path: path.clone(),
                max_in_flight: 1,
                max_payload_bytes: 1_048_576,
                max_persisted_results: 100,
                metrics_listen_addr: "127.0.0.1:0".into(),
                insights_stream_url: "ws://127.0.0.1:1".into(),
                insights_rpc_url: "ws://127.0.0.1:2".into(),
                learning_stream_url: "ws://127.0.0.1:1".into(),
            })
            .unwrap(),
        );
        {
            let connection = worker.connection.lock().await;
            let transaction = connection.unchecked_transaction().unwrap();
            for index in 0..SCOUT_LEARNING_CANDIDATE_PENDING_ROWS {
                transaction
                    .execute(
                        "INSERT INTO scout_learning_candidate_batches
                             (request_id, request_hash, payload_json, created_at_ms)
                         VALUES (?1, ?2, X'00', ?3)",
                        params![format!("fill-{index}"), vec![index as u8; 32], 1_i64],
                    )
                    .unwrap();
            }
            transaction.commit().unwrap();
        }
        let batch = ScoutCandidateBatch {
            request_id: "after-capacity".into(),
            mode: ScoutWorkMode::Evaluate,
            signals: vec![json!({"symbol":"BTC-USDT","direction":"bullish"})],
        };
        let mut enqueue = tokio::spawn({
            let worker = Arc::clone(&worker);
            async move { worker.enqueue_learning_candidate_batch(batch).await }
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut enqueue)
                .await
                .is_err()
        );
        {
            let connection = worker.connection.lock().await;
            connection
                .execute(
                    "DELETE FROM scout_learning_candidate_batches WHERE request_id='fill-0'",
                    [],
                )
                .unwrap();
        }
        worker.learning_candidate_capacity_wake.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(1), enqueue)
            .await
            .expect("batch should resume after a durable row is acknowledged")
            .unwrap()
            .unwrap();
        let connection = worker.connection.lock().await;
        assert_eq!(
            connection
                .query_row(
                    "SELECT COUNT(*) FROM scout_learning_candidate_batches WHERE request_id='after-capacity'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1
        );
        drop(connection);
        drop(worker);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn durable_learning_candidate_queue_backpressures_at_row_bound_then_recovers() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE scout_learning_candidate_batches (
                    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                    request_id TEXT NOT NULL UNIQUE,
                    request_hash BLOB NOT NULL,
                    payload_json BLOB NOT NULL,
                    created_at_ms INTEGER NOT NULL,
                    in_flight INTEGER NOT NULL DEFAULT 0
                );",
            )
            .unwrap();
        let batch = |request_id: &str| ScoutCandidateBatch {
            request_id: request_id.into(),
            mode: ScoutWorkMode::Evaluate,
            signals: vec![json!({"symbol":"BTC-USDT","direction":"bullish"})],
        };
        let first_batch = batch("first");
        let first = serialize_scout_candidate_batch_durable(&first_batch).unwrap();
        let first_hash = canonical_scout_candidate_batch_payload_hash(&first_batch).unwrap();
        let second_batch = batch("second");
        let second = serialize_scout_candidate_batch_durable(&second_batch).unwrap();
        let second_hash = canonical_scout_candidate_batch_payload_hash(&second_batch).unwrap();
        assert_eq!(
            persist_learning_candidate_batch(
                &mut connection,
                "first",
                &first_hash,
                &first,
                1,
                usize::MAX,
            )
            .unwrap(),
            CandidateBatchPersistStatus::Inserted
        );
        assert_eq!(
            persist_learning_candidate_batch(
                &mut connection,
                "second",
                &second_hash,
                &second,
                1,
                usize::MAX,
            )
            .unwrap(),
            CandidateBatchPersistStatus::Full
        );
        connection
            .execute(
                "DELETE FROM scout_learning_candidate_batches WHERE request_id='first'",
                [],
            )
            .unwrap();
        assert_eq!(
            persist_learning_candidate_batch(
                &mut connection,
                "second",
                &second_hash,
                &second,
                1,
                usize::MAX,
            )
            .unwrap(),
            CandidateBatchPersistStatus::Inserted
        );
        let (recovered, hash, _created_at_ms) =
            claim_oldest_learning_candidate_batch(&mut connection)
                .unwrap()
                .unwrap();
        assert_eq!(recovered.request_id, "second");
        assert_eq!(hash, second_hash);
    }

    #[test]
    fn durable_learning_candidate_queue_migrates_legacy_raw_hash_after_typed_decode() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE scout_learning_candidate_batches (
                    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                    request_id TEXT NOT NULL UNIQUE,
                    request_hash BLOB NOT NULL,
                    payload_json BLOB NOT NULL,
                    created_at_ms INTEGER NOT NULL,
                    in_flight INTEGER NOT NULL DEFAULT 0
                );",
            )
            .unwrap();
        let batch = ScoutCandidateBatch {
            request_id: "legacy-raw-hash".into(),
            mode: ScoutWorkMode::Evaluate,
            signals: vec![
                serde_json::from_str(r#"{"z":1,"a":{"y":2,"b":3},"symbol":"BTC-USDT"}"#).unwrap(),
            ],
        };
        let legacy_payload =
            serde_json::to_vec(&ScoutCoordinatorRequest::CandidateBatch(batch.clone())).unwrap();
        let legacy_hash = Sha256::digest(&legacy_payload).to_vec();
        connection
            .execute(
                "INSERT INTO scout_learning_candidate_batches
                     (request_id, request_hash, payload_json, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4)",
                params![batch.request_id, legacy_hash, legacy_payload, 1_i64],
            )
            .unwrap();

        let (recovered, canonical_hash, _) = claim_oldest_learning_candidate_batch(&mut connection)
            .unwrap()
            .unwrap();
        assert_eq!(recovered, batch);
        assert_ne!(canonical_hash, legacy_hash);
        let stored_hash = connection
            .query_row(
                "SELECT request_hash FROM scout_learning_candidate_batches WHERE request_id=?1",
                [&batch.request_id],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .unwrap();
        assert_eq!(stored_hash, canonical_hash);

        let durable_payload = serialize_scout_candidate_batch_durable(&batch).unwrap();
        assert_eq!(
            persist_learning_candidate_batch(
                &mut connection,
                &batch.request_id,
                &canonical_hash,
                &durable_payload,
                usize::MAX,
                usize::MAX,
            )
            .unwrap(),
            CandidateBatchPersistStatus::Duplicate
        );
    }

    #[test]
    fn durable_learning_candidate_hash_matches_serialized_typed_roundtrip() {
        let batch = ScoutCandidateBatch {
            request_id: "roundtrip-canonical-hash".into(),
            mode: ScoutWorkMode::Evaluate,
            signals: vec![serde_json::from_str(
                r#"{"symbol":"BTC-USDT","components":{"z":-0.0,"a":{"y":0.30000000000000004,"b":18446744073709551615}},"direction":"bullish","optional":null}"#,
            )
            .unwrap()],
        };
        let payload = serialize_scout_candidate_batch_durable(&batch).unwrap();
        let typed_hash = canonical_scout_candidate_batch_payload_hash(&batch).unwrap();
        let decoded_hash =
            canonical_scout_candidate_batch_payload_hash_from_serialized(&payload).unwrap();
        assert_eq!(typed_hash, decoded_hash);
        let decoded_batch = decode_persisted_candidate_batch(&payload).unwrap();
        let reencoded = serialize_scout_candidate_batch_durable(&decoded_batch).unwrap();
        assert_eq!(
            decoded_hash,
            canonical_scout_candidate_batch_payload_hash_from_serialized(&reencoded).unwrap()
        );
    }

    #[test]
    fn evaluate_ingress_uses_only_validated_live_insight_signals() {
        let timestamp_ms = 1_000_000;
        let update = crate::StrategyInsightUpdate {
            contract_version: crate::STRATEGY_INSIGHT_UPDATE_VERSION,
            event_id: "insights-event:source-1".into(),
            event_time_ms: timestamp_ms,
            signal: Some(StrategyMarketSignal {
                symbol: "LINK-USDT".into(),
                direction: "bearish".into(),
                timestamp: timestamp_ms,
                ranging_probability: Some(0.8),
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..StrategyMarketSignal::default()
            }),
            market: Some(json!({
                "bids": [{"price": 14.0}],
                "asks": [{"price": 14.01}],
                "updated_at_ms": timestamp_ms
            })),
            taker_fee_rate: Some(0.001),
            daily_snapshot: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        let signal = live_scout_signal(update).unwrap().unwrap();
        let batches =
            learning_candidate_batches(&[signal.clone()], &["insights-event:source-1".into()]);

        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].mode, ScoutWorkMode::Evaluate);
        assert_eq!(batches[0].signals[0]["symbol"], "LINK-USDT");
        assert_eq!(batches[0].signals[0]["direction"], "bearish");
        assert_eq!(batches[0].signals[0]["market_regime"], "range");
        assert_eq!(
            batches[0].signals[0]["source_insight_event_id"],
            "insights-event:source-1"
        );
        assert_eq!(batches[0].signals[0]["best_bid"], 14.0);
        assert_eq!(batches[0].signals[0]["best_ask"], 14.01);
        assert_eq!(
            learning_candidate_batch_request_id(&["insights-event:source-1".into()]),
            batches[0].request_id
        );

        let stale = StrategyMarketSignal {
            symbol: "LINK-USDT".into(),
            direction: "bearish".into(),
            timestamp: timestamp_ms,
            stale: true,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..StrategyMarketSignal::default()
        };
        let invalid_update = crate::StrategyInsightUpdate {
            contract_version: crate::STRATEGY_INSIGHT_UPDATE_VERSION,
            event_id: "insights-event:stale".into(),
            event_time_ms: timestamp_ms,
            signal: Some(stale),
            market: Some(json!({
                "bids": [{"price": 14.0}],
                "asks": [{"price": 14.01}],
                "updated_at_ms": timestamp_ms
            })),
            taker_fee_rate: None,
            daily_snapshot: None,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };
        assert!(live_scout_signal(invalid_update).unwrap().is_none());
    }

    #[test]
    fn replay_outcomes_is_allowed_on_strategy_worker_routes() {
        assert!(worker_route_allowed("/decision-funnel"));
        assert!(worker_route_allowed("/replay/outcomes"));
        assert!(worker_route_allowed("/replay/searches"));
    }

    #[tokio::test]
    async fn replay_history_reads_do_not_fail_when_assignment_lane_is_saturated() {
        let path = std::env::temp_dir().join(format!(
            "scout-worker-replay-read-saturated-{}.sqlite",
            std::process::id()
        ));
        let worker = StrategyWorker::open(ScoutWorkerConfig {
            strategy: Strategy::LiveMomentum,
            listen_addr: "127.0.0.1:0".into(),
            state_path: path.clone(),
            max_in_flight: 1,
            max_payload_bytes: 1_048_576,
            max_persisted_results: 100,
            metrics_listen_addr: "127.0.0.1:0".into(),
            insights_stream_url: "ws://127.0.0.1:1".into(),
            insights_rpc_url: "ws://127.0.0.1:2".into(),
            learning_stream_url: "ws://127.0.0.1:1".into(),
        })
        .unwrap();
        let held_assignment = Arc::clone(&worker.in_flight).acquire_owned().await.unwrap();

        for (path, query) in [
            ("/replay/outcomes", "?page=0&page_size=25"),
            ("/replay/searches", ""),
        ] {
            let response = worker
                .route(ScoutWorkerRouteCommand {
                    request_id: format!("replay-read-saturated-{path}"),
                    strategy: Strategy::LiveMomentum,
                    method: ScoutWorkerHttpMethod::Get,
                    path: format!("{path}{query}"),
                    payload: serde_json::Value::Null,
                })
                .await
                .unwrap();
            assert_eq!(response.status, 200, "{path}: {}", response.body);
        }

        drop(held_assignment);
        drop(worker);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn replay_accepts_a_continuation_chunk_beyond_actual_exit() {
        let strategy = Strategy::LiveMomentum;
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let signal = |timestamp| StrategyMarketSignal {
            symbol: "BTC-USDT".into(),
            timestamp,
            direction: "bullish".into(),
            strategy: Some(strategy.as_str().into()),
            strategy_candidate: true,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..StrategyMarketSignal::default()
        };
        let request = StrategyReplayRequest {
            job_id: "trade:replay".into(),
            strategy,
            symbol: "BTC-USDT".into(),
            profile_symbol: "BTC-USDT".into(),
            profile_id: crate::profile_id("BTC-USDT", strategy.as_str(), &parameters),
            parameters,
            entry_timestamp_ms: 1_000,
            actual_exit_timestamp_ms: 2_000,
            observation_through_timestamp_ms: 5_000,
            position_side: "long".into(),
            counterfactual_position_open: true,
            counterfactual_entry_found: true,
            points: vec![StrategyReplayPoint {
                timestamp_ms: 3_000,
                signal: signal(3_000),
                top_bid: Some(99.0),
                top_ask: Some(101.0),
            }],
        };
        let response = evaluate_strategy_replay(strategy, request).unwrap();
        assert_eq!(response.input_count, 1);
        assert_eq!(response.evaluated_count, 1);
        assert!(response.counterfactual_entry_found);
        assert_eq!(response.decisions[0].mark_price, Some(100.0));
    }

    fn config(strategy: Strategy, path: PathBuf) -> ScoutWorkerConfig {
        ScoutWorkerConfig {
            strategy,
            listen_addr: "127.0.0.1:0".into(),
            state_path: path,
            max_in_flight: 1,
            max_payload_bytes: 64 * 1024,
            max_persisted_results: 2,
            metrics_listen_addr: "127.0.0.1:0".into(),
            insights_stream_url: "ws://127.0.0.1:1".into(),
            insights_rpc_url: "ws://127.0.0.1:2".into(),
            learning_stream_url: "ws://127.0.0.1:1".into(),
        }
    }

    fn assignment(id: &str, strategy: Strategy) -> ScoutWorkAssignment {
        ScoutWorkAssignment {
            assignment_id: id.into(),
            strategy,
            mode: ScoutWorkMode::Evaluate,
            symbol: "BTC-USDT".into(),
            parameters: BTreeMap::from([
                ("minimum_momentum".into(), 0.5),
                ("minimum_flow_imbalance".into(), 0.2),
            ]),
            candidate: json!({
                "symbol":"BTC-USDT", "strategy":strategy.as_str(),
                "direction":"bullish", "components":{
                    "momentum_10s_percent":0.75,
                    "trade_flow_imbalance":0.4
                }
            }),
        }
    }

    #[tokio::test]
    async fn strategy_partition_rejects_misrouted_work() {
        let path = std::env::temp_dir().join(format!(
            "scout-worker-routing-{}.sqlite",
            std::process::id()
        ));
        let worker = StrategyWorker::open(config(Strategy::LiveMomentum, path.clone())).unwrap();
        let error = worker
            .execute(&serde_json::to_vec(&assignment("a", Strategy::LiveTradeFlow)).unwrap())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("sent to live-momentum worker"));
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn lifecycle_command_uses_the_local_strategy_scoped_router() {
        let path =
            std::env::temp_dir().join(format!("scout-worker-route-{}.sqlite", std::process::id()));
        let worker = StrategyWorker::open(config(Strategy::LiveMomentum, path.clone())).unwrap();
        let result = worker
            .route(ScoutWorkerRouteCommand {
                request_id: "configuration-read".into(),
                strategy: Strategy::LiveMomentum,
                method: ScoutWorkerHttpMethod::Get,
                path: "/configuration".into(),
                payload: serde_json::Value::Null,
            })
            .await
            .unwrap();
        assert_eq!(result.status, 200);
        assert_eq!(result.body["strategies"], json!(["live-momentum"]));
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn insight_updates_keep_a_serial_lane_while_assignment_capacity_is_busy() {
        let path = std::env::temp_dir().join(format!(
            "scout-worker-insight-capacity-{}.sqlite",
            std::process::id()
        ));
        let worker = StrategyWorker::open(config(Strategy::LiveMomentum, path.clone())).unwrap();
        let _assignment_permit = Arc::clone(&worker.in_flight).acquire_owned().await.unwrap();
        let command = ScoutWorkerRouteCommand {
            request_id: "insight-update".into(),
            strategy: Strategy::LiveMomentum,
            method: ScoutWorkerHttpMethod::Get,
            path: "/configuration".into(),
            payload: serde_json::Value::Null,
        };

        let assignment_route_error = worker.route(command.clone()).await.unwrap_err();
        assert!(
            assignment_route_error
                .to_string()
                .contains("in-flight limit")
        );
        let insight_response = worker.route_insight_update(command).await.unwrap();

        assert_eq!(insight_response.status, 200);
        assert_eq!(
            insight_response.body["strategies"],
            json!(["live-momentum"])
        );
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn evidence_only_assignment_skips_strategy_evaluation() {
        let path = std::env::temp_dir().join(format!(
            "scout-worker-evidence-only-{}.sqlite",
            std::process::id()
        ));
        let worker = StrategyWorker::open(config(Strategy::DatedCarry, path.clone())).unwrap();
        let mut request = assignment("evidence-only", Strategy::DatedCarry);
        request.mode = ScoutWorkMode::EvidenceOnly;
        request.candidate = json!({"symbol":"BTC-USDT", "strategy":"dated-futures-carry"});
        let result = worker
            .execute(&serde_json::to_vec(&request).unwrap())
            .await
            .unwrap();
        assert_eq!(result.decision, ScoutWorkDecision::NotEvaluated);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn each_strategy_partition_is_independent_across_failure_and_restart() {
        let root =
            std::env::temp_dir().join(format!("scout-worker-isolation-{}", std::process::id()));
        let momentum_path = root.with_extension("momentum.sqlite");
        let flow_path = root.with_extension("flow.sqlite");
        let momentum =
            StrategyWorker::open(config(Strategy::LiveMomentum, momentum_path.clone())).unwrap();
        let flow =
            StrategyWorker::open(config(Strategy::LiveTradeFlow, flow_path.clone())).unwrap();
        assert!(!Arc::ptr_eq(&momentum.connection, &flow.connection));

        let momentum_request = assignment("same-local-id", Strategy::LiveMomentum);
        let momentum_result = momentum
            .execute(&serde_json::to_vec(&momentum_request).unwrap())
            .await
            .unwrap();
        let flow_request = assignment("same-local-id", Strategy::LiveTradeFlow);
        let flow_result = flow
            .execute(&serde_json::to_vec(&flow_request).unwrap())
            .await
            .unwrap();
        assert_eq!(momentum_result.strategy, Strategy::LiveMomentum);
        assert_eq!(flow_result.strategy, Strategy::LiveTradeFlow);
        assert_eq!(
            Connection::open(&momentum_path)
                .unwrap()
                .query_row("SELECT COUNT(*) FROM scout_worker_results", [], |row| row
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            1
        );
        assert_eq!(
            Connection::open(&flow_path)
                .unwrap()
                .query_row("SELECT COUNT(*) FROM scout_worker_results", [], |row| row
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            1
        );

        // Removing one worker's state must not affect another strategy's state
        // or ability to keep processing its own assignments.
        drop(momentum);
        std::fs::remove_file(&momentum_path).unwrap();
        let next_flow_request = assignment("next-flow", Strategy::LiveTradeFlow);
        flow.execute(&serde_json::to_vec(&next_flow_request).unwrap())
            .await
            .unwrap();
        drop(flow);
        let restarted_flow =
            StrategyWorker::open(config(Strategy::LiveTradeFlow, flow_path.clone())).unwrap();
        let replay = restarted_flow
            .execute(&serde_json::to_vec(&flow_request).unwrap())
            .await
            .unwrap();
        assert_eq!(replay, flow_result);

        for index in 0..3 {
            let request = assignment(&format!("flow-result-{index}"), Strategy::LiveTradeFlow);
            restarted_flow
                .execute(&serde_json::to_vec(&request).unwrap())
                .await
                .unwrap();
        }
        let retained: i64 = Connection::open(&flow_path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM scout_worker_results", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            retained, 2,
            "worker result persistence must honor its configured row cap"
        );

        let _ = std::fs::remove_file(momentum_path);
        let _ = std::fs::remove_file(flow_path);
    }

    #[tokio::test]
    async fn worker_restart_reuses_persisted_assignment_result() {
        let path = std::env::temp_dir().join(format!(
            "scout-worker-restart-{}.sqlite",
            std::process::id()
        ));
        let cfg = config(Strategy::LiveMomentum, path.clone());
        let mut work = assignment("a", Strategy::LiveMomentum);
        work.candidate["source_insight_event_id"] = serde_json::json!("insights-event:scout-73");
        work.candidate["learning_profile_id"] = serde_json::json!("profile-btc-v2");
        work.candidate["learning_profile_version"] = serde_json::json!(2);
        work.candidate["learning_profile_parameters"] = serde_json::json!({"minimum_momentum":0.5});
        work.candidate["horizon_seconds"] = serde_json::json!(300);
        let first_worker = StrategyWorker::open(cfg.clone()).unwrap();
        let first = first_worker
            .execute(&serde_json::to_vec(&work).unwrap())
            .await
            .unwrap();
        assert_eq!(first.assignment_id, "a");
        assert_eq!(
            first.candidate["source_insight_event_id"],
            "insights-event:scout-73"
        );
        assert_eq!(first.candidate["learning_profile_id"], "profile-btc-v2");
        assert_eq!(first.candidate["learning_profile_version"], 2);
        assert_eq!(first.candidate["horizon_seconds"], 300);
        drop(first_worker);
        let restarted_worker = StrategyWorker::open(cfg.clone()).unwrap();
        let second = restarted_worker
            .execute(&serde_json::to_vec(&work).unwrap())
            .await
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(second.candidate["learning_profile_version"], 2);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn worker_rejects_legacy_request_response_assignments() {
        let path = std::env::temp_dir().join(format!(
            "scout-worker-rsocket-{}.sqlite",
            std::process::id()
        ));
        let worker = StrategyWorker::open(config(Strategy::LiveMomentum, path.clone())).unwrap();
        let legacy = serde_json::json!({
            "operation": "evaluate",
            "request": assignment("wire-test", Strategy::LiveMomentum),
        });
        let response = handle_worker_request(
            &worker,
            Payload::builder()
                .set_data(serde_json::to_vec(&legacy).unwrap())
                .build(),
        )
        .await;
        assert!(response.is_err());
        let _ = std::fs::remove_file(path);
    }
}
