use anyhow::{Context, bail};
use axum::{Router, body::Body};
use futures_util::{Stream, StreamExt, stream};
use http_body_util::BodyExt;
use rsocket_rust::{Client, prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::{WebsocketClientTransport, WebsocketServerTransport};
use rusqlite::OptionalExtension;
use sha2::Digest;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex as StdMutex, OnceLock},
    time::{Duration, Instant},
};
use strategy::{
    MAX_REPLAY_SIGNALS, MAX_SCOUT_CANDIDATE_BATCH_RECONCILIATION_IDS, ScoutCandidateBatch,
    ScoutCandidateBatchDurableResult, ScoutCandidateBatchResult, ScoutCoordinatorRequest,
    ScoutCoordinatorResponse, ScoutCoordinatorRouteCommand, ScoutCoordinatorRouteResult,
    ScoutDataUpdate, ScoutFeedbackAcknowledgement, ScoutStreamEnvelope, ScoutStreamSubscription,
    ScoutWorkAssignment, ScoutWorkDecision, ScoutWorkMode, ScoutWorkResult, ScoutWorkerHttpMethod,
    ScoutWorkerRequest, ScoutWorkerResponse, ScoutWorkerRouteCommand, ScoutWorkerRouteResult,
    Strategy, StrategyProfile, StrategyReplayPoint, StrategyReplayRequest, StrategyReplayResponse,
    canonical_scout_candidate_batch_payload_hash, hex_scout_candidate_batch_payload_hash,
    request_scout_service_route_with_timeouts, serialize_scout_candidate_batch_durable,
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore, broadcast, oneshot};
use tower::ServiceExt;

use crate::ServiceState;

const DEFAULT_MAX_SCOUT_BATCH_SIGNALS: usize = 64;
const SCOUT_UPDATE_QUEUE_CAPACITY: usize = 16_384;
const DEFAULT_MAX_SCOUT_ASSIGNMENTS: usize = 512;
const DEFAULT_MAX_SCOUT_BATCH_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_WORKER_TIMEOUT_MS: usize = 3_000;
const DEFAULT_OUTCOMES_WORKER_TIMEOUT_MS: usize = 60_000;
// Replay reads walk durable per-worker SQLite history and can be much slower
// than the small live coordinator routes, especially during concurrent scans.
const DEFAULT_REPLAY_WORKER_TIMEOUT_MS: usize = 120_000;
// Exact bounded SQLite aggregates on the durable Scout populations are more
// expensive than the live worker snapshot routes, especially over 7 days.
// Keep the fanout window long enough to return complete aggregate totals while
// leaving detail byte/page caps as the separate response bound.
const DEFAULT_DECISION_FUNNEL_WORKER_TIMEOUT_MS: usize = 20_000;
// There is at most one configured endpoint per Strategy. Keep this above the
// strategy catalog size so a slow worker cannot force /outcomes into serial
// waves while still keeping an explicit upper bound on concurrent requests.
const MAX_SCOUT_WORKER_ROUTE_FANOUT: usize = 32;
const MAX_REPLAY_TOTAL_SIGNALS: usize = 10_000;
const MAX_MISSED_OPPORTUNITY_HISTORY_PAGES_PER_TURN: usize = 1;
const MAX_REPLAY_TOTAL_PAGES: usize = 128;
const MAX_REPLAY_TOTAL_RECORDS_SCANNED: usize = 524_288;
const MAX_REPLAY_TOTAL_MS: u64 = 24 * 60 * 60 * 1_000;
const MAX_REPLAY_SIGNAL_GAP_MS: u64 = 30_000;
const MAX_WORKER_SCOUT_VARIANTS: usize = 2_000;
const MAX_AUTOTRADER_SCOUT_VARIANTS: usize = 5_000;
const MAX_EVIDENCE_REQUESTS_PER_BATCH: usize = 32;
const MAX_CONTEXT_COVERAGE_ROWS: usize = 2_048;
const MAX_CONTEXT_EVIDENCE_REQUEST_ROWS: usize = 4_096;
const MAX_CONTEXT_MATCHING_REQUESTS_PER_ROW: usize = 32;
const MAX_ACTIVE_SCOUT_ACTIVITY_ITEMS: usize = 512;
const MAX_CANDIDATE_BATCH_RECEIPTS: usize = 4_096;
const MAX_CANDIDATE_BATCH_RECEIPT_BYTES: usize = 64 * 1024 * 1024;

fn learning_snapshot_publish_due(
    last_published_hash: Option<u64>,
    current_hash: u64,
    delivery_pending: bool,
) -> bool {
    delivery_pending || last_published_hash != Some(current_hash)
}

fn observation_only_scout_profile_snapshot() -> serde_json::Value {
    serde_json::json!({
        "profiles": [],
        "scout_parameter_variants": [],
        "walk_forward_evidence": {},
        "context_walk_forward_coverage": {},
        "structure_policies": [],
        "structure_policy_assessments": [],
        "structure_policy_assessments_truncated": false,
    })
}

fn ensure_candidate_receipt_source_event_column(
    connection: &rusqlite::Connection,
) -> anyhow::Result<()> {
    let mut statement =
        connection.prepare("PRAGMA table_info(learning_scout_candidate_receipts)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    let has_column = columns
        .iter()
        .any(|column| column == "source_event_ids_json");
    if !has_column {
        connection.execute(
            "ALTER TABLE learning_scout_candidate_receipts
             ADD COLUMN source_event_ids_json BLOB NOT NULL DEFAULT X'5B5D'",
            [],
        )?;
    }
    let has_signals = columns.iter().any(|column| column == "source_signals_json");
    if !has_signals {
        connection.execute(
            "ALTER TABLE learning_scout_candidate_receipts
             ADD COLUMN source_signals_json BLOB NOT NULL DEFAULT X'5B5D'",
            [],
        )?;
    }
    let has_acknowledged_at = columns.iter().any(|column| column == "acknowledged_at_ms");
    if !has_acknowledged_at {
        connection.execute(
            "ALTER TABLE learning_scout_candidate_receipts
             ADD COLUMN acknowledged_at_ms INTEGER",
            [],
        )?;
    }
    Ok(())
}

fn prune_acknowledged_candidate_receipts(
    connection: &rusqlite::Connection,
    required_rows: usize,
    required_bytes: usize,
    row_limit: usize,
    byte_limit: usize,
) -> anyhow::Result<()> {
    let (mut row_count, mut stored_bytes) = connection.query_row(
        "SELECT COUNT(*), COALESCE(SUM(COALESCE(length(result_json), 0) + length(source_event_ids_json) + length(source_signals_json)), 0)
         FROM learning_scout_candidate_receipts",
        [],
        |row| Ok((row.get::<_, i64>(0)? as usize, row.get::<_, i64>(1)? as usize)),
    )?;
    while row_count.saturating_add(required_rows) > row_limit
        || stored_bytes.saturating_add(required_bytes) > byte_limit
    {
        let oldest_acknowledged = connection
            .query_row(
                "SELECT request_id, COALESCE(length(result_json), 0) + length(source_event_ids_json) + length(source_signals_json)
                 FROM learning_scout_candidate_receipts
                 WHERE acknowledged_at_ms IS NOT NULL
                 ORDER BY acknowledged_at_ms ASC, completed_at_ms ASC
                 LIMIT 1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize)),
            )
            .optional()?;
        let Some((request_id, receipt_bytes)) = oldest_acknowledged else {
            break;
        };
        let deleted = connection.execute(
            "DELETE FROM learning_scout_candidate_receipts
             WHERE request_id = ?1 AND acknowledged_at_ms IS NOT NULL",
            [&request_id],
        )?;
        if deleted == 1 {
            row_count = row_count.saturating_sub(1);
            stored_bytes = stored_bytes.saturating_sub(receipt_bytes);
        }
    }
    Ok(())
}

fn reconcile_completed_candidate_receipt_acknowledgements(
    connection: &mut rusqlite::Connection,
    pending_request_ids: &[String],
    acknowledged_at_ms: i64,
) -> anyhow::Result<usize> {
    anyhow::ensure!(
        pending_request_ids.len() <= MAX_SCOUT_CANDIDATE_BATCH_RECONCILIATION_IDS,
        "too many pending Scout candidate batch IDs to reconcile"
    );
    let mut unique_ids = BTreeSet::new();
    for request_id in pending_request_ids {
        anyhow::ensure!(
            !request_id.trim().is_empty() && request_id.len() <= 256,
            "invalid pending Scout candidate batch ID"
        );
        anyhow::ensure!(
            unique_ids.insert(request_id.as_str()),
            "duplicate pending Scout candidate batch ID"
        );
    }

    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    transaction.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS scout_candidate_receipt_reconcile_pending_ids (
             request_id TEXT PRIMARY KEY
         );
         DELETE FROM scout_candidate_receipt_reconcile_pending_ids;",
    )?;
    for request_id in pending_request_ids {
        transaction.execute(
            "INSERT INTO scout_candidate_receipt_reconcile_pending_ids(request_id)
             VALUES (?1)",
            [request_id],
        )?;
    }
    let acknowledged = transaction.execute(
        "UPDATE learning_scout_candidate_receipts
         SET acknowledged_at_ms = COALESCE(acknowledged_at_ms, ?1)
         WHERE result_json IS NOT NULL
           AND acknowledged_at_ms IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM scout_candidate_receipt_reconcile_pending_ids pending
               WHERE pending.request_id = learning_scout_candidate_receipts.request_id
           )",
        [acknowledged_at_ms],
    )?;
    transaction.execute(
        "UPDATE learning_scout_candidate_receipts
         SET acknowledged_at_ms = NULL
         WHERE result_json IS NOT NULL
           AND acknowledged_at_ms IS NOT NULL
           AND EXISTS (
               SELECT 1 FROM scout_candidate_receipt_reconcile_pending_ids pending
               WHERE pending.request_id = learning_scout_candidate_receipts.request_id
           )",
        [],
    )?;
    transaction.execute(
        "DELETE FROM scout_candidate_receipt_reconcile_pending_ids",
        [],
    )?;
    transaction.commit()?;
    Ok(acknowledged)
}

fn candidate_source_event_ids_json(signals: &[serde_json::Value]) -> anyhow::Result<Vec<u8>> {
    let source_event_ids = signals
        .iter()
        .map(|signal| {
            let Some(value) = signal.get("source_insight_event_id") else {
                return Ok(None);
            };
            if value.is_null() {
                return Ok(None);
            }
            let Some(value) = value.as_str() else {
                bail!("Scout source Insights event ID must be a string")
            };
            anyhow::ensure!(
                strategy::core::feedback::valid_source_insight_event_id(value),
                "Scout source Insights event ID is invalid"
            );
            Ok(Some(value.to_owned()))
        })
        .collect::<anyhow::Result<Vec<Option<String>>>>()?;
    let serialized = serde_json::to_vec(&source_event_ids)?;
    anyhow::ensure!(
        serialized.len() <= signals.len().saturating_mul(1_030).saturating_add(2),
        "Scout source event receipt exceeds its identifier storage bound"
    );
    Ok(serialized)
}
const CANDIDATE_BATCH_RECEIPT_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1_000;
const MAX_REPLAY_ATTEMPTS: u32 = 5;
const REPLAY_RETRY_BASE_MS: u64 = 5_000;
const REPLAY_RETRY_MAX_MS: u64 = 60 * 60 * 1_000;

type ScoutWorkerClientPool = HashMap<String, Arc<Client>>;

#[derive(serde::Deserialize)]
struct PositionManagerPortfolioEvidenceResponse {
    status: u16,
    body: serde_json::Value,
}

fn scout_worker_client_pool() -> &'static StdMutex<ScoutWorkerClientPool> {
    static CLIENTS: OnceLock<StdMutex<ScoutWorkerClientPool>> = OnceLock::new();
    CLIENTS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn scout_worker_client_connect_locks() -> &'static StdMutex<HashMap<String, Arc<AsyncMutex<()>>>> {
    static LOCKS: OnceLock<StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| StdMutex::new(HashMap::new()))
}

async fn pooled_scout_worker_client(endpoint: &str) -> anyhow::Result<Arc<Client>> {
    pooled_scout_worker_client_with(endpoint, async {
        let connected = RSocketFactory::connect()
            .transport(WebsocketClientTransport::from(endpoint))
            .acceptor(Box::new(|| Box::new(EchoRSocket)))
            .start()
            .await
            .with_context(|| format!("could not connect to Scout worker at {endpoint}"))?;
        Ok(Arc::new(connected))
    })
    .await
}

async fn pooled_scout_worker_client_with(
    endpoint: &str,
    connect: impl Future<Output = anyhow::Result<Arc<Client>>>,
) -> anyhow::Result<Arc<Client>> {
    if let Some(client) = scout_worker_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(endpoint)
        .cloned()
    {
        return Ok(client);
    }

    // Coalesce cold connections per worker. Concurrent first requests (for
    // example retries of durable markout deliveries) must not all perform an
    // RSocket handshake when one pooled connection is sufficient.
    let connect_lock = scout_worker_client_connect_locks()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(endpoint.to_owned())
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone();
    let _connect_guard = connect_lock.lock().await;

    if let Some(client) = scout_worker_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(endpoint)
        .cloned()
    {
        return Ok(client);
    }

    let connected = connect.await?;
    let mut clients = scout_worker_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Ok(clients
        .entry(endpoint.to_owned())
        .or_insert(connected)
        .clone())
}

async fn position_manager_portfolio_interval_page(
    endpoint: &str,
    after_cursor: Option<i64>,
) -> anyhow::Result<serde_json::Value> {
    let client = pooled_scout_worker_client(endpoint).await?;
    let request = serde_json::json!({
        "method": "GET",
        "path": after_cursor.map_or_else(
            || "/positions/portfolio-evidence/intervals?limit=1000".to_owned(),
            |cursor| format!("/positions/portfolio-evidence/intervals?after_cursor={cursor}&limit=1000"),
        ),
        "body": null,
    });
    let payload = tokio::time::timeout(
        Duration::from_secs(5),
        client.request_response(
            Payload::builder()
                .set_data(serde_json::to_vec(&request)?)
                .build(),
        ),
    )
    .await
    .map_err(|_| anyhow::anyhow!("position management request timed out"))??
    .ok_or_else(|| anyhow::anyhow!("position management returned an empty response"))?;
    let data = payload
        .data()
        .ok_or_else(|| anyhow::anyhow!("position management response has no data"))?;
    let response =
        serde_json::from_slice::<PositionManagerPortfolioEvidenceResponse>(data.as_ref())?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "position management returned HTTP {}",
        response.status
    );
    Ok(response.body)
}

async fn fetch_position_manager_portfolio_intervals() -> serde_json::Value {
    let Some(endpoint) = std::env::var("POSITION_MANAGEMENT_RSOCKET_URL")
        .ok()
        .filter(|value| value.starts_with("ws://") || value.starts_with("wss://"))
    else {
        return serde_json::json!({
            "schema_version": 1,
            "coverage": "unavailable",
            "quantitative_eligibility": "blocked_pending_independent_reconciliation",
            "unavailable_reason": "position_management_endpoint_missing_or_invalid",
            "intervals": [],
        });
    };
    let mut after_cursor = None;
    let mut intervals = Vec::new();
    let mut interval_ids = BTreeSet::new();
    let mut pages = 0usize;
    let mut source_coverage = "pm_internal_complete".to_owned();
    let mut truncated = false;
    let mut unavailable_reason = None;
    let mut final_cursor = None;
    loop {
        let page = match position_manager_portfolio_interval_page(&endpoint, after_cursor).await {
            Ok(page) => page,
            Err(_) => {
                unavailable_reason = Some("position_management_request_failed_or_timed_out");
                break;
            }
        };
        pages += 1;
        let page_coverage = page["coverage"].as_str().unwrap_or("unknown");
        final_cursor = page["next_cursor"].as_i64();
        if !matches!(page_coverage, "pm_internal_complete" | "truncated") {
            source_coverage = page_coverage.to_owned();
        }
        let Some(page_intervals) = page["intervals"].as_array() else {
            unavailable_reason = Some("position_management_interval_list_missing");
            break;
        };
        for interval in page_intervals {
            let Some(evidence_id) = interval["evidence_id"].as_str() else {
                source_coverage = "incomplete_or_unknown".to_owned();
                continue;
            };
            if interval_ids.insert(evidence_id.to_owned()) {
                intervals.push(interval.clone());
            }
        }
        if page["truncated"].as_bool() != Some(true) {
            break;
        }
        if pages >= MAX_REPLAY_TOTAL_PAGES {
            truncated = true;
            unavailable_reason = Some("position_management_history_page_limit_reached");
            break;
        }
        let Some(next_cursor) = page["next_cursor"]
            .as_i64()
            .filter(|value| after_cursor.is_none_or(|cursor| *value > cursor))
        else {
            truncated = true;
            unavailable_reason = Some("position_management_history_cursor_did_not_advance");
            break;
        };
        after_cursor = Some(next_cursor);
    }
    if unavailable_reason.is_some() {
        truncated = true;
        source_coverage = "incomplete_or_unknown".to_owned();
    }
    let action_scoped_portfolio_evidence = intervals
        .last()
        .and_then(|interval| interval.get("action_scoped_portfolio_evidence"))
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    serde_json::json!({
        "schema_version": 1,
        "coverage": if unavailable_reason.is_some() { "incomplete_or_unknown" } else if truncated { "truncated" } else { source_coverage.as_str() },
        "quantitative_eligibility": "blocked_pending_independent_reconciliation",
        "independent_execution_ledger_reconciled": false,
        "truncated": truncated,
        "pages_read": pages,
        "next_cursor": final_cursor,
        "unavailable_reason": unavailable_reason,
        "action_scoped_portfolio_evidence": action_scoped_portfolio_evidence,
        "intervals": intervals,
    })
}

fn invalidate_scout_worker_client(endpoint: &str, failed_client: &Arc<Client>) {
    let mut clients = scout_worker_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if clients
        .get(endpoint)
        .is_some_and(|client| Arc::ptr_eq(client, failed_client))
    {
        clients.remove(endpoint);
    }
}

struct ScoutUpdateHub {
    sender: broadcast::Sender<ScoutStreamEnvelope>,
    sequence: AtomicU64,
    latest: std::sync::RwLock<BTreeMap<(String, String), ScoutStreamEnvelope>>,
    assignments: AsyncMutex<BTreeMap<String, oneshot::Sender<Result<ScoutWorkResult, String>>>>,
    active_assignments: std::sync::RwLock<BTreeMap<String, ActiveScoutAssignment>>,
    replays: AsyncMutex<BTreeMap<String, oneshot::Sender<Result<StrategyReplayResponse, String>>>>,
}

#[derive(Clone)]
struct ActiveScoutAssignment {
    assignment: ScoutWorkAssignment,
    profile: Option<StrategyProfile>,
    assigned_at_ms: u64,
}

impl ScoutUpdateHub {
    fn new() -> Arc<Self> {
        let (sender, _) = broadcast::channel(SCOUT_UPDATE_QUEUE_CAPACITY);
        Arc::new(Self {
            sender,
            sequence: AtomicU64::new(0),
            latest: std::sync::RwLock::new(BTreeMap::new()),
            assignments: AsyncMutex::new(BTreeMap::new()),
            active_assignments: std::sync::RwLock::new(BTreeMap::new()),
            replays: AsyncMutex::new(BTreeMap::new()),
        })
    }

    fn publish(&self, strategy: Strategy, update: ScoutDataUpdate) -> u64 {
        let key = scout_cache_key(&update);
        let update = match update {
            ScoutDataUpdate::Profiles(snapshot) => {
                let previous = key.as_ref().and_then(|key| {
                    self.latest
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(&(strategy.as_str().to_owned(), key.clone()))
                        .and_then(|envelope| match &envelope.update {
                            ScoutDataUpdate::Profiles(value) => Some(value.clone()),
                            _ => None,
                        })
                });
                ScoutDataUpdate::Profiles(merge_profile_snapshots(previous.as_ref(), snapshot))
            }
            update => update,
        };
        if let Some(key) = key.as_ref() {
            let latest = self.latest.read().unwrap_or_else(|e| e.into_inner());
            if latest
                .get(&(strategy.as_str().to_owned(), key.clone()))
                .is_some_and(|previous| previous.update == update)
            {
                return self.sequence.load(Ordering::Relaxed);
            }
        }
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let envelope = ScoutStreamEnvelope {
            strategy,
            sequence,
            replayed_from_cache: false,
            update,
        };
        if let Some(key) = key {
            self.latest
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert((strategy.as_str().to_owned(), key), envelope.clone());
        }
        let _ = self.sender.send(envelope);
        sequence
    }

    fn snapshot(&self, strategy: Strategy) -> Vec<ScoutStreamEnvelope> {
        self.latest
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|((name, _), _)| name == strategy.as_str())
            .map(|(_, update)| {
                let mut cached = update.clone();
                cached.replayed_from_cache = true;
                cached
            })
            .collect()
    }

    fn forget_assignment(&self, strategy: Strategy, assignment_id: &str) {
        self.latest
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(
                strategy.as_str().to_owned(),
                format!("assignment:{assignment_id}"),
            ));
        self.active_assignments
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(assignment_id);
    }

    fn register_active_assignment(
        &self,
        assignment: ScoutWorkAssignment,
        profile: Option<StrategyProfile>,
        assigned_at_ms: u64,
    ) {
        self.active_assignments
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                assignment.assignment_id.clone(),
                ActiveScoutAssignment {
                    assignment,
                    profile,
                    assigned_at_ms,
                },
            );
    }

    fn active_assignment_snapshot(&self, now_ms: u64) -> Vec<serde_json::Value> {
        self.active_assignments
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .take(MAX_ACTIVE_SCOUT_ACTIVITY_ITEMS)
            .map(|active| {
                serde_json::json!({
                    "assignment_id": active.assignment.assignment_id,
                    "strategy": active.assignment.strategy.as_str(),
                    "symbol": active.assignment.symbol,
                    "mode": active.assignment.mode,
                    "profile": active.profile.as_ref().map(|profile| serde_json::json!({
                        "profile_id": profile.profile_id,
                        "version": profile.version,
                        "parameters": profile.parameters,
                        "learning_samples": profile.learning_samples,
                        "positive_samples": profile.positive_samples,
                        "realized_pnl": profile.realized_pnl,
                    })),
                    "lifecycle_status": "assigned",
                    "assigned_at_ms": active.assigned_at_ms,
                    "elapsed_ms": now_ms.saturating_sub(active.assigned_at_ms),
                })
            })
            .collect()
    }

    fn has_cached(&self, strategy: Strategy, key: &str) -> bool {
        self.latest
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(strategy.as_str().to_owned(), key.to_owned()))
    }
}

pub(crate) fn strategy_profile_snapshot(
    snapshot: &serde_json::Value,
    strategy: Strategy,
) -> serde_json::Value {
    let name = strategy.as_str();
    let exact_profile_ids = snapshot["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|profile| profile["strategy"].as_str() == Some(name))
        .filter_map(|profile| profile["profile_id"].as_str().map(str::to_owned))
        .collect::<BTreeSet<_>>();
    let mut variants = snapshot["scout_parameter_variants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|variant| variant["strategy"].as_str() == Some(name))
        .cloned()
        .collect::<Vec<_>>();
    variants.sort_by(|left, right| {
        right["promoted"]
            .as_bool()
            .cmp(&left["promoted"].as_bool())
            .then_with(|| right["rejected"].as_bool().cmp(&left["rejected"].as_bool()))
            .then_with(|| {
                right["sample_count"]
                    .as_u64()
                    .cmp(&left["sample_count"].as_u64())
            })
            .then_with(|| left["symbol"].as_str().cmp(&right["symbol"].as_str()))
            .then_with(|| left["parameter"].as_str().cmp(&right["parameter"].as_str()))
    });
    variants.truncate(MAX_WORKER_SCOUT_VARIANTS);
    let walk_forward_evidence = snapshot["walk_forward_evidence"]
        .as_object()
        .into_iter()
        .flat_map(|evidence| evidence.iter())
        .filter(|(key, evidence)| {
            let Some((profile_id, context)) = key.split_once('|') else {
                return false;
            };
            exact_profile_ids.contains(profile_id)
                && context.starts_with("regime:")
                && context.contains("|direction:")
                && context.contains("|horizon:")
                && evidence["evidenceContractVersion"].as_u64() == Some(3)
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    let structure_policies = snapshot["structure_policies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|policy| policy["strategy"].as_str() == Some(name))
        .cloned()
        .collect::<Vec<_>>();
    let structure_policy_assessments = snapshot["structure_policy_assessments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|assessment| assessment["strategy"].as_str() == Some(name))
        .cloned()
        .collect::<Vec<_>>();
    serde_json::json!({
        "scoped_strategy": name,
        "profiles": snapshot["profiles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|profile| profile["strategy"].as_str() == Some(name))
            .cloned()
            .collect::<Vec<_>>(),
        "scout_parameter_variants": variants,
        "walk_forward_evidence": walk_forward_evidence,
        "structure_policies": structure_policies,
        "structure_policy_assessments": structure_policy_assessments,
        "structure_policy_assessments_truncated": snapshot["structure_policy_assessments_truncated"],
    })
}

fn trim_autotrader_variant_snapshot(snapshot: &mut strategy::LearnedProfileSnapshot) {
    snapshot
        .scout_parameter_variants
        .retain(|variant| strategy::is_autotrader_symbol_allowed(&variant.symbol));
    snapshot.scout_parameter_variants.sort_by(|left, right| {
        right
            .promoted
            .cmp(&left.promoted)
            .then_with(|| right.rejected.cmp(&left.rejected))
            .then_with(|| right.sample_count.cmp(&left.sample_count))
            .then_with(|| left.symbol.cmp(&right.symbol))
            .then_with(|| left.strategy.cmp(&right.strategy))
            .then_with(|| left.parameter.cmp(&right.parameter))
            .then_with(|| left.candidate_value.total_cmp(&right.candidate_value))
    });
    snapshot
        .scout_parameter_variants
        .truncate(MAX_AUTOTRADER_SCOUT_VARIANTS);
}

fn trim_autotrader_snapshot(
    snapshot: &mut strategy::LearnedProfileSnapshot,
    allowed_profile_ids: &std::collections::BTreeSet<String>,
) {
    snapshot
        .profiles
        .retain(|profile| strategy::is_autotrader_symbol_allowed(&profile.symbol));
    snapshot.registered_profile_ids = allowed_profile_ids.clone();
    snapshot.walk_forward_evidence.retain(|key, _| {
        let identity = key.split('|').next().unwrap_or_default();
        strategy::is_autotrader_symbol_allowed(identity) || allowed_profile_ids.contains(identity)
    });
    snapshot.recent_profile_context_returns.retain(|key, _| {
        key.split('|')
            .next()
            .is_some_and(|profile_id| allowed_profile_ids.contains(profile_id))
    });
    snapshot.missed_opportunity_bands.retain(|band| {
        band.symbol
            .as_deref()
            .is_none_or(strategy::is_autotrader_symbol_allowed)
    });
    snapshot
        .exit_protection_policies
        .retain(|policy| strategy::is_autotrader_symbol_allowed(&policy.symbol));
    snapshot
        .exit_policy_assessments
        .retain(|assessment| strategy::is_autotrader_symbol_allowed(&assessment.symbol));
    trim_autotrader_variant_snapshot(snapshot);
}

fn snapshot_section_sizes(snapshot: &strategy::LearnedProfileSnapshot) -> String {
    let sizes = [
        (
            "profiles",
            serde_json::to_vec(&snapshot.profiles).map_or(0, |v| v.len()),
        ),
        (
            "registered_profile_ids",
            serde_json::to_vec(&snapshot.registered_profile_ids).map_or(0, |v| v.len()),
        ),
        (
            "walk_forward_evidence",
            serde_json::to_vec(&snapshot.walk_forward_evidence).map_or(0, |v| v.len()),
        ),
        (
            "recent_profile_context_returns",
            serde_json::to_vec(&snapshot.recent_profile_context_returns).map_or(0, |v| v.len()),
        ),
        (
            "context_learning",
            serde_json::to_vec(&snapshot.context_learning).map_or(0, |v| v.len()),
        ),
        (
            "context_thresholds",
            serde_json::to_vec(&snapshot.context_thresholds).map_or(0, |v| v.len()),
        ),
        (
            "missed_opportunity_bands",
            serde_json::to_vec(&snapshot.missed_opportunity_bands).map_or(0, |v| v.len()),
        ),
        (
            "execution_learning",
            serde_json::to_vec(&snapshot.execution_learning).map_or(0, |v| v.len()),
        ),
        (
            "scout_parameter_variants",
            serde_json::to_vec(&snapshot.scout_parameter_variants).map_or(0, |v| v.len()),
        ),
        (
            "exit_protection_policies",
            serde_json::to_vec(&snapshot.exit_protection_policies).map_or(0, |v| v.len()),
        ),
        (
            "exit_policy_assessments",
            serde_json::to_vec(&snapshot.exit_policy_assessments).map_or(0, |v| v.len()),
        ),
    ];
    sizes
        .into_iter()
        .map(|(name, bytes)| format!("{name}={bytes}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn merge_profile_snapshots(
    previous: Option<&serde_json::Value>,
    incoming: serde_json::Value,
) -> serde_json::Value {
    let mut profiles = BTreeMap::<String, serde_json::Value>::new();
    let mut variants = BTreeMap::<String, serde_json::Value>::new();
    let scoped_strategy = incoming["scoped_strategy"].as_str();
    let mut structure_policies = BTreeMap::<String, serde_json::Value>::new();
    let mut structure_policy_assessments = BTreeMap::<String, serde_json::Value>::new();
    for (snapshot, is_incoming) in previous
        .into_iter()
        .map(|snapshot| (snapshot, false))
        .chain(std::iter::once((&incoming, true)))
    {
        for profile in snapshot["profiles"].as_array().into_iter().flatten() {
            let key = format!(
                "{}:{}:{}",
                profile["symbol"].as_str().unwrap_or_default(),
                profile["strategy"].as_str().unwrap_or_default(),
                profile["profile_id"].as_str().unwrap_or_default()
            );
            profiles.insert(key, profile.clone());
        }
        for variant in snapshot["scout_parameter_variants"]
            .as_array()
            .into_iter()
            .flatten()
        {
            variants.insert(
                serde_json::to_string(variant).unwrap_or_default(),
                variant.clone(),
            );
        }
        for policy in snapshot["structure_policies"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if !is_incoming
                && scoped_strategy
                    .is_some_and(|strategy| policy["strategy"].as_str() == Some(strategy))
            {
                continue;
            }
            let key = format!(
                "{}|{}|{}",
                policy["profile_id"].as_str().unwrap_or_default(),
                policy["policy_id"].as_str().unwrap_or_default(),
                policy["policy_version"].as_u64().unwrap_or_default(),
            );
            structure_policies.insert(key, policy.clone());
        }
        for assessment in snapshot["structure_policy_assessments"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if !is_incoming
                && scoped_strategy
                    .is_some_and(|strategy| assessment["strategy"].as_str() == Some(strategy))
            {
                continue;
            }
            let key = serde_json::to_string(&serde_json::json!([
                assessment["profile_id"],
                assessment["profile_version"],
                assessment["symbol"],
                assessment["strategy"],
                assessment["identity"],
                assessment["action_sha256"],
            ]))
            .unwrap_or_default();
            structure_policy_assessments.insert(key, assessment.clone());
        }
    }
    let latest_policy_state = |key: &str| {
        incoming
            .get(key)
            .filter(|value| value.is_array())
            .or_else(|| previous.and_then(|snapshot| snapshot.get(key)))
            .cloned()
            .unwrap_or_else(|| serde_json::json!([]))
    };
    serde_json::json!({
        "profiles": profiles.into_values().collect::<Vec<_>>(),
        "scout_parameter_variants": variants.into_values().collect::<Vec<_>>(),
        "exit_protection_policies": latest_policy_state("exit_protection_policies"),
        "exit_policy_assessments": latest_policy_state("exit_policy_assessments"),
        "structure_policies": structure_policies.into_values().collect::<Vec<_>>(),
        "structure_policy_assessments": structure_policy_assessments.into_values().collect::<Vec<_>>(),
        "structure_policy_assessments_truncated": incoming["structure_policy_assessments_truncated"]
            .as_bool()
            .or_else(|| previous.and_then(|snapshot| snapshot["structure_policy_assessments_truncated"].as_bool()))
            .unwrap_or(false),
    })
}

fn scout_cache_key(update: &ScoutDataUpdate) -> Option<String> {
    match update {
        ScoutDataUpdate::Profiles(_) => Some("profiles".into()),
        ScoutDataUpdate::Feedback(_) => Some("feedback".into()),
        ScoutDataUpdate::Configuration(_) => Some("configuration".into()),
        ScoutDataUpdate::HistoricalReplay(_) => Some("historical_replay".into()),
        ScoutDataUpdate::Assignment(assignment) => {
            Some(format!("assignment:{}", assignment.assignment_id))
        }
    }
}

fn strategy_replay_horizons_ms(strategy: &str) -> Option<Vec<u64>> {
    if !matches!(
        strategy,
        "live-momentum"
            | "live-trade-flow"
            | "live-order-book"
            | "live-vwap-dislocation"
            | "live-absorption-pressure"
            | "live-range-mean-reversion"
    ) {
        return None;
    }
    let default = vec![5 * 60_000, 30 * 60_000, 2 * 60 * 60_000, 8 * 60 * 60_000];
    let environment_name = format!(
        "LEARNING_REPLAY_HORIZONS_{}",
        strategy.to_ascii_uppercase().replace('-', "_")
    );
    let Ok(value) = std::env::var(environment_name) else {
        return Some(default);
    };
    let horizons = value
        .split(',')
        .filter_map(|part| part.trim().parse::<u64>().ok())
        .collect::<Vec<_>>();
    (horizons.len() == 4
        && horizons
            .iter()
            .all(|value| *value > 0 && *value <= MAX_REPLAY_TOTAL_MS)
        && horizons.windows(2).all(|window| window[0] < window[1]))
    .then_some(horizons)
}

fn replay_retry_delay_ms(attempts: u32) -> u64 {
    let exponent = attempts.saturating_sub(1).min(20);
    REPLAY_RETRY_BASE_MS
        .saturating_mul(1_u64 << exponent)
        .min(REPLAY_RETRY_MAX_MS)
}

fn replay_retry_ready(
    status: crate::StrategyReplayStatus,
    attempts: u32,
    updated_at_ms: u64,
    now_ms: u64,
) -> bool {
    match status {
        crate::StrategyReplayStatus::Pending => true,
        crate::StrategyReplayStatus::Failed => {
            attempts < MAX_REPLAY_ATTEMPTS
                && now_ms.saturating_sub(updated_at_ms) >= replay_retry_delay_ms(attempts)
        }
        _ => false,
    }
}

fn missed_opportunity_scan_should_yield(more_available: bool, pages_this_turn: usize) -> bool {
    more_available && pages_this_turn >= MAX_MISSED_OPPORTUNITY_HISTORY_PAGES_PER_TURN
}

fn missed_opportunity_job_is_resumable(status: crate::StrategyReplayStatus) -> bool {
    matches!(
        status,
        crate::StrategyReplayStatus::Pending | crate::StrategyReplayStatus::Running
    )
}

fn evidence_gap_priority(freshness_status: Option<&str>) -> u8 {
    match freshness_status {
        Some("fresh") => 2,
        Some("stale") => 1,
        Some("missing") | None => 0,
        Some(_) => 0,
    }
}

fn missed_opportunity_band(
    job: &crate::MissedOpportunityJob,
    horizon_ms: u64,
    result: &crate::MissedOpportunityHorizon,
    gate: &str,
    threshold: f64,
) -> Option<strategy::ContextMissedOpportunityBand> {
    if !result.complete || !threshold.is_finite() {
        return None;
    }
    let markout = result
        .gross_directional_return_percent
        .filter(|value| value.is_finite())?;
    Some(strategy::ContextMissedOpportunityBand {
        gate: gate.into(),
        threshold,
        horizon_seconds: horizon_ms / 1_000,
        sample_count: 1,
        average_net_return_percent: None,
        positive_net_rate: None,
        time_to_profit_sample_count: 0,
        time_to_profit_rate: None,
        average_time_to_profit_seconds: None,
        stop_target_sample_count: 0,
        stop_target_average_net_return_percent: None,
        stop_target_positive_net_rate: None,
        symbol: Some(job.symbol.clone()),
        direction: Some(job.direction.clone()),
        strategy: Some(job.strategy.clone()),
        profile_id: Some(job.profile_id.clone()),
        market_context: Some(job.learning_context.clone()),
        complete: true,
        gross_directional_markout_percent: Some(markout),
        event_id: Some(job.event_id.clone()),
        observed_at_ms: job.observed_at_ms,
    })
}

fn encode_query_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn gross_return_from_exit(context: &crate::TradeReplayContext, mark: f64) -> f64 {
    let direction = if context.side.eq_ignore_ascii_case("long") {
        1.0
    } else {
        -1.0
    };
    (mark / context.exit_price - 1.0) * direction * 100.0
}

fn classify_replay_exit(
    complete: bool,
    entry_found: bool,
    position_open: bool,
    counterfactual_exit_ms: Option<u64>,
    actual_exit_ms: u64,
) -> &'static str {
    if !complete || !entry_found {
        return "indeterminate";
    }
    if let Some(exit_ms) = counterfactual_exit_ms {
        let difference = exit_ms as i128 - actual_exit_ms as i128;
        if difference.abs() <= 20_000 {
            "on_time"
        } else if difference > 0 {
            "early"
        } else {
            "late"
        }
    } else if position_open {
        "early"
    } else {
        "indeterminate"
    }
}

#[derive(Clone)]
pub struct ScoutCoordinator {
    state: ServiceState,
    local_router: Router,
    worker_endpoints: BTreeMap<String, String>,
    max_batch_signals: usize,
    max_assignments: usize,
    max_batch_bytes: usize,
    worker_timeout: Duration,
    outcomes_worker_timeout: Duration,
    replay_worker_timeout: Duration,
    enabled: bool,
    insights_rsocket_url: String,
    auto_trader_rsocket_url: String,
    replay_gate: Arc<AsyncMutex<()>>,
    evidence_request_gate: Arc<Semaphore>,
    scout_replay_updates: Arc<tokio::sync::Notify>,
    scout_updates: Arc<ScoutUpdateHub>,
    candidate_batch_receipts: Arc<AsyncMutex<rusqlite::Connection>>,
    candidate_batch_gates: Arc<AsyncMutex<HashMap<String, std::sync::Weak<AsyncMutex<()>>>>>,
}

fn spawn_scout_replay_scheduler(
    coordinator: ScoutCoordinator,
    startup_delay: Duration,
    coalesce_delay: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut initial_refresh = true;
        loop {
            if initial_refresh {
                initial_refresh = false;
                // One startup reconciliation discovers already-retained
                // source history; subsequent refreshes are source-event driven.
                tokio::time::sleep(startup_delay).await;
            } else {
                coordinator.scout_replay_updates.notified().await;
                // Coalesce a burst of durable Scout outcomes into one bounded
                // certificate-producer pipeline.
                tokio::time::sleep(coalesce_delay).await;
            }
            if !coordinator.enabled {
                continue;
            }
            if coordinator.worker_endpoints.is_empty() {
                eprintln!("Skipping autonomous Scout replay: no worker endpoints configured");
                continue;
            }
            let request_id = format!("scout-replay-source-update:{}", crate::now_ms());
            match coordinator.scout_paired_return_stream(&request_id).await {
                Ok(result) => eprintln!(
                    "Learning Scout replay refreshed after accepted outcome: status={} selection_available={} certificate_count={}",
                    result.status,
                    result.body["selectionAvailable"].as_bool().unwrap_or(false),
                    result.body["certificates"].as_array().map_or(0, Vec::len),
                ),
                Err(error) => eprintln!(
                    "Learning Scout replay refresh failed after accepted outcome: {error:#}"
                ),
            }
        }
    })
}

impl ScoutCoordinator {
    pub fn scout_update_queue_sender(&self) -> broadcast::Sender<ScoutStreamEnvelope> {
        self.scout_updates.sender.clone()
    }

    pub(crate) fn new(
        state: ServiceState,
        worker_endpoints: &str,
        local_router: Router,
    ) -> Result<Self, String> {
        let worker_endpoints = parse_worker_endpoints(worker_endpoints)?;
        let receipt_connection = if state.path.as_os_str().is_empty() {
            rusqlite::Connection::open_in_memory().map_err(|error| error.to_string())?
        } else {
            crate::open_state_db(&state.path)?
        };
        receipt_connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS learning_scout_candidate_receipts (
                    request_id TEXT PRIMARY KEY,
                    payload_hash BLOB NOT NULL,
                    source_event_ids_json BLOB NOT NULL DEFAULT X'5B5D',
                    source_signals_json BLOB NOT NULL DEFAULT X'5B5D',
                    result_json BLOB,
                    completed_at_ms INTEGER,
                    acknowledged_at_ms INTEGER
                );
                CREATE INDEX IF NOT EXISTS learning_scout_candidate_receipts_completed
                    ON learning_scout_candidate_receipts(completed_at_ms);",
            )
            .map_err(|error| error.to_string())?;
        ensure_candidate_receipt_source_event_column(&receipt_connection)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            state,
            local_router,
            worker_endpoints,
            max_batch_signals: env_limit(
                "SCOUT_COORDINATOR_MAX_BATCH_SIGNALS",
                DEFAULT_MAX_SCOUT_BATCH_SIGNALS,
            )?,
            max_assignments: env_limit(
                "SCOUT_COORDINATOR_MAX_ASSIGNMENTS",
                DEFAULT_MAX_SCOUT_ASSIGNMENTS,
            )?,
            max_batch_bytes: env_limit(
                "SCOUT_COORDINATOR_MAX_BATCH_BYTES",
                DEFAULT_MAX_SCOUT_BATCH_BYTES,
            )?,
            worker_timeout: Duration::from_millis(env_limit(
                "SCOUT_COORDINATOR_WORKER_TIMEOUT_MS",
                DEFAULT_WORKER_TIMEOUT_MS,
            )? as u64),
            outcomes_worker_timeout: Duration::from_millis(env_limit(
                "SCOUT_COORDINATOR_OUTCOMES_WORKER_TIMEOUT_MS",
                DEFAULT_OUTCOMES_WORKER_TIMEOUT_MS,
            )? as u64),
            replay_worker_timeout: Duration::from_millis(env_limit(
                "LEARNING_REPLAY_WORKER_TIMEOUT_MS",
                DEFAULT_REPLAY_WORKER_TIMEOUT_MS,
            )? as u64),
            enabled: std::env::var("SCOUT_WORKERS_ENABLED")
                .map(|value| value.eq_ignore_ascii_case("true"))
                .unwrap_or(true),
            insights_rsocket_url: std::env::var("INSIGHTS_RPC_RSOCKET_URL")
                .unwrap_or_else(|_| "ws://insights:10007".into()),
            auto_trader_rsocket_url: std::env::var("AUTO_TRADER_RSOCKET_URL")
                .unwrap_or_else(|_| "ws://auto-trader:10006".into()),
            replay_gate: Arc::new(AsyncMutex::new(())),
            evidence_request_gate: Arc::new(Semaphore::new(4)),
            scout_replay_updates: Arc::new(tokio::sync::Notify::new()),
            scout_updates: ScoutUpdateHub::new(),
            candidate_batch_receipts: Arc::new(AsyncMutex::new(receipt_connection)),
            candidate_batch_gates: Arc::new(AsyncMutex::new(HashMap::new())),
        })
    }

    pub async fn serve(self, address: String) -> anyhow::Result<()> {
        let responder = CoordinatorResponder(self);
        let replay_coordinator = responder.0.clone();
        let paired_replay_coordinator = responder.0.clone();
        let snapshot_publisher = responder.0.clone();
        tokio::spawn(async move {
            // Publication is driven by durable Learning state changes. The
            // first pass recovers any notification missed while this service
            // was offline; subsequent retries happen only after a failed
            // delivery, never as a periodic profile poll.
            let mut publish_pending = true;
            let mut retry_delay = Duration::from_secs(5);
            let mut last_trader_snapshot_hash = None;
            loop {
                if !publish_pending {
                    snapshot_publisher.state.state_updates.notified().await;
                    // Coalesce bursts of outcomes and profile writes into one
                    // push while preserving a notification that arrives
                    // during the coalescing window.
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                let mut snapshot = crate::profiles::get_decision_snapshot(axum::extract::State(
                    snapshot_publisher.state.clone(),
                ))
                .await
                .0
                .snapshot;
                let scout_snapshot =
                    serde_json::to_value(&snapshot).unwrap_or(serde_json::Value::Null);
                let observation_only = strategy::learning_observation_only_enabled();
                if !observation_only {
                    for strategy in Strategy::all() {
                        snapshot_publisher.scout_updates.publish(
                            strategy,
                            ScoutDataUpdate::Profiles(strategy_profile_snapshot(
                                &scout_snapshot,
                                strategy,
                            )),
                        );
                    }
                }
                let unfiltered_bytes = serde_json::to_vec(&snapshot).map_or(0, |bytes| bytes.len());
                let allowed_profile_ids = {
                    let state = snapshot_publisher.state.state.lock().await;
                    state
                        .variants
                        .values()
                        .filter(|variant| {
                            strategy::is_autotrader_symbol_allowed(&variant.profile.symbol)
                        })
                        .map(|variant| variant.profile.profile_id.clone())
                        .collect::<std::collections::BTreeSet<_>>()
                };
                trim_autotrader_snapshot(&mut snapshot, &allowed_profile_ids);
                let encoded = serde_json::to_vec(&snapshot).unwrap_or_default();
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                std::hash::Hash::hash(&encoded, &mut hasher);
                let snapshot_hash = std::hash::Hasher::finish(&hasher);
                let mut delivery_succeeded = true;
                if !observation_only
                    && learning_snapshot_publish_due(
                        last_trader_snapshot_hash,
                        snapshot_hash,
                        publish_pending,
                    )
                {
                    eprintln!(
                        "Publishing Learning decision snapshot to AutoTrader ({} bytes after symbol filtering, {} before; {})",
                        encoded.len(),
                        unfiltered_bytes,
                        snapshot_section_sizes(&snapshot)
                    );
                    match strategy::request_learning_snapshot_push(
                        &snapshot_publisher.auto_trader_rsocket_url,
                        &snapshot,
                    )
                    .await
                    {
                        Ok(()) => {
                            last_trader_snapshot_hash = Some(snapshot_hash);
                        }
                        Err(error) => {
                            eprintln!("Learning snapshot push to AutoTrader failed: {error:#}");
                            delivery_succeeded = false;
                        }
                    }
                }
                publish_pending = !delivery_succeeded;
                if publish_pending {
                    tokio::time::sleep(retry_delay).await;
                    retry_delay = retry_delay.saturating_mul(2).min(Duration::from_secs(120));
                } else {
                    retry_delay = Duration::from_secs(5);
                }
            }
        });
        spawn_scout_replay_scheduler(
            paired_replay_coordinator,
            Duration::from_secs(15),
            Duration::from_secs(10),
        );
        let configuration_publisher = responder.0.clone();
        tokio::spawn(async move {
            loop {
                let pending = configuration_publisher
                    .worker_endpoints
                    .iter()
                    .filter_map(|(name, endpoint)| {
                        let strategy = Strategy::from_name(name)?;
                        (!configuration_publisher
                            .scout_updates
                            .has_cached(strategy, "configuration"))
                        .then(|| (strategy, endpoint.clone()))
                    })
                    .collect::<Vec<_>>();
                if pending.is_empty() {
                    break;
                }
                let responses = futures_util::future::join_all(pending.into_iter().map(
                    |(strategy, endpoint)| {
                        let coordinator = configuration_publisher.clone();
                        async move {
                            let command = ScoutWorkerRouteCommand {
                                request_id: format!(
                                    "learning-config-bootstrap:{}:{}",
                                    strategy.as_str(),
                                    crate::now_ms()
                                ),
                                strategy,
                                method: ScoutWorkerHttpMethod::Get,
                                path: "/configuration".into(),
                                payload: serde_json::Value::Null,
                            };
                            (
                                strategy,
                                coordinator.dispatch_route(&endpoint, command).await,
                            )
                        }
                    },
                ))
                .await;
                for (strategy, result) in responses {
                    if let Ok(result) = result {
                        if (200..300).contains(&result.status) {
                            configuration_publisher
                                .scout_updates
                                .publish(strategy, ScoutDataUpdate::Configuration(result.body));
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                replay_coordinator.process_replay_worker_turn().await;
            }
        });
        eprintln!("Learning Scout coordinator listening on ws://{address}");
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(responder.clone()))
            }))
            .serve()
            .await
            .context("Learning Scout coordinator stopped")
    }

    async fn coordinate(
        &self,
        request: ScoutCandidateBatch,
    ) -> anyhow::Result<ScoutCandidateBatchResult> {
        Ok(self.coordinate_durable(request).await?.result)
    }

    async fn coordinate_durable(
        &self,
        request: ScoutCandidateBatch,
    ) -> anyhow::Result<ScoutCandidateBatchDurableResult> {
        if request.request_id.trim().is_empty() {
            bail!("Scout batch request ID is required");
        }
        if request.signals.len() > self.max_batch_signals {
            bail!("Scout batch exceeds the configured signal limit");
        }
        let payload = serialize_scout_candidate_batch_durable(&request)?;
        anyhow::ensure!(
            payload.len() <= self.max_batch_bytes,
            "Scout candidate batch exceeds the configured payload limit"
        );
        let source_event_ids_json = candidate_source_event_ids_json(&request.signals)?;
        let source_signals_json = serde_json::to_vec(&request.signals)?;
        anyhow::ensure!(
            source_signals_json.len() <= self.max_batch_bytes,
            "Scout source signal receipt exceeds the configured payload limit"
        );
        anyhow::ensure!(
            source_signals_json.len() <= MAX_CANDIDATE_BATCH_RECEIPT_BYTES,
            "Scout source signal receipt exceeds its durable byte bound"
        );
        let canonical_hash = canonical_scout_candidate_batch_payload_hash(&request)?;
        let legacy_hash = sha2::Sha256::digest(&payload).to_vec();
        let gate = self.candidate_batch_gate(&request.request_id).await;
        let _guard = gate.lock().await;
        if let Some(result) = self
            .candidate_batch_receipt(&request.request_id, &canonical_hash, &legacy_hash)
            .await?
        {
            return Ok(ScoutCandidateBatchDurableResult {
                result: result.0,
                payload_hash: hex_scout_candidate_batch_payload_hash(&result.1),
            });
        }
        let receipt_hash = self
            .begin_candidate_batch_receipt(
                &request.request_id,
                &canonical_hash,
                &legacy_hash,
                &source_event_ids_json,
                &source_signals_json,
            )
            .await?;
        let result = self.coordinate_candidate_batch(request).await?;
        self.complete_candidate_batch_receipt(&result.request_id, &receipt_hash, &result)
            .await?;
        Ok(ScoutCandidateBatchDurableResult {
            result,
            payload_hash: hex_scout_candidate_batch_payload_hash(&receipt_hash),
        })
    }

    async fn coordinate_legacy_candidate_batch(
        &self,
        request: ScoutCandidateBatch,
    ) -> anyhow::Result<ScoutCandidateBatchResult> {
        if request.request_id.trim().is_empty() {
            bail!("Scout batch request ID is required");
        }
        if request.signals.len() > self.max_batch_signals {
            bail!("Scout batch exceeds the configured signal limit");
        }
        self.coordinate_candidate_batch(request).await
    }

    async fn candidate_batch_gate(&self, request_id: &str) -> Arc<AsyncMutex<()>> {
        let mut gates = self.candidate_batch_gates.lock().await;
        gates.retain(|_, gate| gate.strong_count() > 0);
        if let Some(gate) = gates.get(request_id).and_then(std::sync::Weak::upgrade) {
            return gate;
        }
        let gate = Arc::new(AsyncMutex::new(()));
        gates.insert(request_id.to_owned(), Arc::downgrade(&gate));
        gate
    }

    async fn candidate_batch_receipt(
        &self,
        request_id: &str,
        canonical_hash: &[u8],
        legacy_hash: &[u8],
    ) -> anyhow::Result<Option<(ScoutCandidateBatchResult, Vec<u8>)>> {
        let connection = self.candidate_batch_receipts.lock().await;
        let stored = connection
            .query_row(
                "SELECT payload_hash, result_json
                 FROM learning_scout_candidate_receipts WHERE request_id = ?1",
                [request_id],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
            )
            .optional()?;
        let Some((stored_hash, result_json)) = stored else {
            return Ok(None);
        };
        anyhow::ensure!(
            stored_hash == canonical_hash || stored_hash == legacy_hash,
            "Scout candidate request ID was reused with a different payload"
        );
        if let Some(result_json) = result_json {
            return Ok(Some((serde_json::from_slice(&result_json)?, stored_hash)));
        }
        // A durable pending receipt means an earlier coordinator attempt may
        // have stopped after some stable assignment IDs were published. The
        // exact same payload is safe to resume; worker result rows deduplicate
        // those assignment IDs and reject changed assignment payloads.
        Ok(None)
    }

    async fn begin_candidate_batch_receipt(
        &self,
        request_id: &str,
        canonical_hash: &[u8],
        legacy_hash: &[u8],
        source_event_ids_json: &[u8],
        source_signals_json: &[u8],
    ) -> anyhow::Result<Vec<u8>> {
        let mut connection = self.candidate_batch_receipts.lock().await;
        let transaction = connection.transaction()?;
        let now_ms = crate::now_ms();
        let ttl_cutoff = now_ms.saturating_sub(CANDIDATE_BATCH_RECEIPT_TTL_MS);
        transaction.execute(
            "DELETE FROM learning_scout_candidate_receipts
             WHERE completed_at_ms IS NOT NULL
               AND acknowledged_at_ms IS NOT NULL
               AND completed_at_ms < ?1",
            [ttl_cutoff.min(i64::MAX as u64) as i64],
        )?;
        let existing_hash = transaction
            .query_row(
                "SELECT payload_hash FROM learning_scout_candidate_receipts WHERE request_id = ?1",
                [request_id],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()?;
        if let Some(existing_hash) = existing_hash {
            anyhow::ensure!(
                existing_hash == canonical_hash || existing_hash == legacy_hash,
                "Scout candidate request ID was reused with a different payload"
            );
            transaction.commit()?;
            return Ok(existing_hash);
        }
        prune_acknowledged_candidate_receipts(
            &transaction,
            1,
            source_event_ids_json
                .len()
                .saturating_add(source_signals_json.len()),
            MAX_CANDIDATE_BATCH_RECEIPTS,
            MAX_CANDIDATE_BATCH_RECEIPT_BYTES,
        )?;
        let (row_count, response_bytes) = transaction.query_row(
            "SELECT COUNT(*), COALESCE(SUM(COALESCE(length(result_json), 0) + length(source_event_ids_json) + length(source_signals_json)), 0)
             FROM learning_scout_candidate_receipts",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )?;
        if row_count as usize >= MAX_CANDIDATE_BATCH_RECEIPTS
            || (response_bytes as usize)
                .saturating_add(source_event_ids_json.len())
                .saturating_add(source_signals_json.len())
                > MAX_CANDIDATE_BATCH_RECEIPT_BYTES
        {
            bail!("Learning Scout candidate receipt store is full; retry remains pending");
        }
        transaction.execute(
            "INSERT INTO learning_scout_candidate_receipts
                 (request_id, payload_hash, source_event_ids_json, source_signals_json, result_json, completed_at_ms)
             VALUES (?1, ?2, ?3, ?4, NULL, NULL)",
            rusqlite::params![request_id, canonical_hash, source_event_ids_json, source_signals_json],
        )?;
        transaction.commit()?;
        Ok(canonical_hash.to_vec())
    }

    async fn complete_candidate_batch_receipt(
        &self,
        request_id: &str,
        payload_hash: &[u8],
        result: &ScoutCandidateBatchResult,
    ) -> anyhow::Result<()> {
        let result_json = serde_json::to_vec(result)?;
        anyhow::ensure!(
            result_json.len() <= MAX_CANDIDATE_BATCH_RECEIPT_BYTES,
            "Learning Scout candidate result exceeds its durable receipt byte bound"
        );
        let mut connection = self.candidate_batch_receipts.lock().await;
        let transaction = connection.transaction()?;
        prune_acknowledged_candidate_receipts(
            &transaction,
            0,
            result_json.len(),
            MAX_CANDIDATE_BATCH_RECEIPTS,
            MAX_CANDIDATE_BATCH_RECEIPT_BYTES,
        )?;
        let other_response_bytes = transaction.query_row(
            "SELECT COALESCE(SUM(COALESCE(length(result_json), 0) + length(source_event_ids_json) + length(source_signals_json)), 0)
             FROM learning_scout_candidate_receipts WHERE request_id != ?1",
            [request_id],
            |row| row.get::<_, i64>(0),
        )? as usize;
        let source_event_ids_bytes = transaction.query_row(
            "SELECT length(source_event_ids_json) + length(source_signals_json) FROM learning_scout_candidate_receipts
             WHERE request_id = ?1 AND payload_hash = ?2",
            rusqlite::params![request_id, payload_hash],
            |row| row.get::<_, i64>(0),
        )? as usize;
        anyhow::ensure!(
            other_response_bytes
                .saturating_add(source_event_ids_bytes)
                .saturating_add(result_json.len())
                <= MAX_CANDIDATE_BATCH_RECEIPT_BYTES,
            "Learning Scout candidate receipt store is full; retry remains pending"
        );
        let updated = transaction.execute(
            "UPDATE learning_scout_candidate_receipts
             SET result_json = ?3, completed_at_ms = ?4
             WHERE request_id = ?1 AND payload_hash = ?2",
            rusqlite::params![
                request_id,
                payload_hash,
                result_json,
                crate::now_ms().min(i64::MAX as u64) as i64
            ],
        )?;
        anyhow::ensure!(
            updated == 1,
            "Learning Scout candidate receipt changed before completion"
        );
        transaction.commit()?;
        Ok(())
    }

    async fn acknowledge_candidate_batch(
        &self,
        request_id: &str,
        payload_hash_hex: &str,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            payload_hash_hex.len() == 64
                && payload_hash_hex
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit()),
            "Learning Scout candidate acknowledgement hash is invalid"
        );
        let payload_hash = (0..payload_hash_hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&payload_hash_hex[index..index + 2], 16))
            .collect::<Result<Vec<_>, _>>()?;
        let connection = self.candidate_batch_receipts.lock().await;
        let stored_hash = connection
            .query_row(
                "SELECT payload_hash, result_json IS NOT NULL
                 FROM learning_scout_candidate_receipts WHERE request_id = ?1",
                [request_id],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, bool>(1)?)),
            )
            .optional()?;
        if let Some((stored_hash, completed)) = stored_hash {
            anyhow::ensure!(
                stored_hash == payload_hash,
                "Learning Scout candidate acknowledgement payload hash does not match"
            );
            anyhow::ensure!(
                completed,
                "Learning Scout candidate receipt is not complete"
            );
            connection.execute(
                "UPDATE learning_scout_candidate_receipts
                 SET acknowledged_at_ms = COALESCE(acknowledged_at_ms, ?2)
                 WHERE request_id = ?1 AND payload_hash = ?3",
                rusqlite::params![
                    request_id,
                    crate::now_ms().min(i64::MAX as u64) as i64,
                    payload_hash
                ],
            )?;
        }
        // An acknowledgement for an already expired receipt is idempotent.
        Ok(())
    }

    async fn reconcile_candidate_batch_receipts(
        &self,
        pending_request_ids: &[String],
    ) -> anyhow::Result<usize> {
        let mut connection = self.candidate_batch_receipts.lock().await;
        reconcile_completed_candidate_receipt_acknowledgements(
            &mut connection,
            pending_request_ids,
            crate::now_ms().min(i64::MAX as u64) as i64,
        )
    }

    async fn coordinate_candidate_batch(
        &self,
        request: ScoutCandidateBatch,
    ) -> anyhow::Result<ScoutCandidateBatchResult> {
        if !self.enabled {
            return Ok(ScoutCandidateBatchResult {
                request_id: request.request_id,
                assignments: Vec::new(),
            });
        }

        let mut state = self.state.state.lock().await;
        let priority_snapshot =
            crate::profiles::walk_forward_priority_snapshot(&state, crate::now_ms());
        let mut assignments = Vec::new();
        let mut results = Vec::new();
        let mut evidence_requests_scheduled = 0;
        let mut evidence_requests_changed = false;
        for (signal_index, signal) in request.signals.iter().enumerate() {
            let symbol = signal["symbol"]
                .as_str()
                .filter(|symbol| !symbol.is_empty())
                .context("Scout signal is missing its symbol")?;
            if !strategy::is_autotrader_symbol_allowed(symbol) {
                continue;
            }
            let mut profiles = selected_profiles(&state, symbol, signal)?;
            if request.mode == ScoutWorkMode::EvidenceOnly {
                let Some(parameters) = requested_profile_parameters(signal) else {
                    continue;
                };
                profiles.retain(|profile| profile.parameters == parameters);
            }
            for profile in profiles {
                let strategy = Strategy::from_name(&profile.strategy).with_context(|| {
                    format!("Learning profile has unknown strategy {}", profile.strategy)
                })?;
                self.worker_endpoints
                    .get(strategy.as_str())
                    .with_context(|| {
                        format!("no RSocket worker configured for {}", strategy.as_str())
                    })?;
                let candidate = candidates_for_profile(signal, &profile)?;
                let source_insight_event_id = signal
                    .get("source_insight_event_id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|event_id| {
                        strategy::core::feedback::valid_source_insight_event_id(event_id)
                    })
                    .map(str::to_owned);
                for candidate in candidate {
                    let candidate = candidate_with_learning_lineage(candidate, &profile, signal);
                    let direction = candidate["direction"].as_str().unwrap_or("neutral");
                    if request.mode == ScoutWorkMode::EvidenceOnly {
                        if assignments.len() >= self.max_assignments {
                            bail!("Scout batch exceeds the configured assignment limit");
                        }
                        let assignment_id = scout_candidate_assignment_id(
                            &request.request_id,
                            signal_index,
                            symbol,
                            strategy.as_str(),
                            &profile.profile_id,
                            profile.version,
                            direction,
                            None,
                        );
                        let evidence =
                            walk_forward_evidence(&state, &profile, signal_timestamp_ms(signal));
                        results.push(ScoutWorkResult {
                            assignment_id,
                            strategy,
                            symbol: symbol.to_owned(),
                            decision: ScoutWorkDecision::NotEvaluated,
                            candidate: compact_evidence_candidate(signal, &profile),
                            walk_forward_evidence: evidence,
                        });
                        continue;
                    }
                    let regime = candidate["market_regime"]
                        .as_str()
                        .or_else(|| signal["market_regime"].as_str())
                        .filter(|value| matches!(*value, "range" | "trend" | "volatile" | "mixed"))
                        .unwrap_or("unknown");
                    let canonical_regime =
                        matches!(regime, "range" | "trend" | "volatile" | "mixed");
                    let direction_scope = candidate
                        .get("direction")
                        .or_else(|| signal.get("direction"))
                        .and_then(serde_json::Value::as_str)
                        .and_then(context_direction_scope);
                    let Some(direction_scope) = direction_scope else {
                        continue;
                    };
                    let horizon_scopes = profile_direction_horizon_scopes(
                        &priority_snapshot,
                        &profile,
                        regime,
                        direction_scope,
                    );
                    let explicit_horizon = candidate["horizon_seconds"].as_u64();

                    // Fresh scopes are used only to reconcile an already
                    // requested gain transition. They do not create worker
                    // assignments or new evidence requests.
                    for scope in horizon_scopes.iter().filter(|scope| {
                        scope.freshness == "fresh"
                            && explicit_horizon
                                .is_none_or(|horizon| horizon == scope.horizon_seconds)
                    }) {
                        let horizon = scope.horizon_seconds.to_string();
                        let evidence_key = crate::evidence_request_key_for_profile_with_direction(
                            &profile.symbol,
                            &profile.strategy,
                            &profile.profile_id,
                            profile.version,
                            regime,
                            &horizon,
                            Some(direction_scope),
                        );
                        if !state.evidence_requests.contains_key(&evidence_key) {
                            continue;
                        }
                        let previous_request = state.evidence_requests.get(&evidence_key).cloned();
                        let _ = crate::schedule_evidence_request_for_profile_with_direction(
                            &mut state,
                            &profile.symbol,
                            &profile.strategy,
                            &profile.profile_id,
                            Some(profile.version),
                            source_insight_event_id.as_deref(),
                            regime,
                            &horizon,
                            Some(direction_scope),
                            "fresh",
                            crate::now_ms(),
                        );
                        let mut changed =
                            state.evidence_requests.get(&evidence_key) != previous_request.as_ref();
                        changed |= crate::record_evidence_gain_request_completion(
                            &mut state,
                            &evidence_key,
                            crate::now_ms(),
                        );
                        evidence_requests_changed |= changed;
                    }

                    for scope in horizon_scopes.iter().filter(|scope| {
                        matches!(scope.freshness.as_str(), "missing" | "stale")
                            && explicit_horizon
                                .is_none_or(|horizon| horizon == scope.horizon_seconds)
                    }) {
                        if assignments.len() >= self.max_assignments {
                            bail!("Scout batch exceeds the configured assignment limit");
                        }
                        let horizon = scope.horizon_seconds.to_string();
                        let mut candidate = candidate.clone();
                        candidate["horizon_seconds"] = serde_json::json!(scope.horizon_seconds);
                        let assignment_id = scout_candidate_assignment_id(
                            &request.request_id,
                            signal_index,
                            symbol,
                            strategy.as_str(),
                            &profile.profile_id,
                            profile.version,
                            direction,
                            Some(scope.horizon_seconds),
                        );
                        let evidence =
                            walk_forward_evidence(&state, &profile, signal_timestamp_ms(signal));
                        let evidence_permit =
                            if evidence_requests_scheduled < MAX_EVIDENCE_REQUESTS_PER_BATCH {
                                self.evidence_request_gate.clone().try_acquire_owned().ok()
                            } else {
                                None
                            };
                        let should_schedule_evidence = evidence_permit.is_some()
                            && evidence_requests_scheduled < MAX_EVIDENCE_REQUESTS_PER_BATCH
                            && canonical_regime
                            && source_insight_event_id.is_some();
                        let evidence_key = crate::evidence_request_key_for_profile_with_direction(
                            &profile.symbol,
                            &profile.strategy,
                            &profile.profile_id,
                            profile.version,
                            regime,
                            &horizon,
                            Some(direction_scope),
                        );
                        let evidence_request_id = if should_schedule_evidence {
                            let previous_request =
                                state.evidence_requests.get(&evidence_key).cloned();
                            let id = crate::schedule_evidence_request_for_profile_with_direction(
                                &mut state,
                                &profile.symbol,
                                &profile.strategy,
                                &profile.profile_id,
                                Some(profile.version),
                                source_insight_event_id.as_deref(),
                                regime,
                                &horizon,
                                Some(direction_scope),
                                &scope.freshness,
                                crate::now_ms(),
                            );
                            let mut changed = state.evidence_requests.get(&evidence_key)
                                != previous_request.as_ref();
                            if id.is_some() {
                                evidence_requests_scheduled += 1;
                            }
                            if let Some(id) = id.as_deref() {
                                changed |=
                                    crate::start_evidence_request(&mut state, id, crate::now_ms());
                            }
                            evidence_requests_changed |= changed;
                            id
                        } else {
                            None
                        };
                        let evidence_permit = evidence_request_id.as_ref().and(evidence_permit);
                        assignments.push((
                            ScoutWorkAssignment {
                                assignment_id,
                                strategy,
                                mode: request.mode,
                                symbol: symbol.to_owned(),
                                parameters: profile.parameters.clone(),
                                candidate,
                            },
                            profile.clone(),
                            evidence,
                            evidence_request_id,
                            evidence_permit,
                        ));
                    }
                }
            }
        }
        if evidence_requests_changed {
            crate::persist(&self.state.path, &state).map_err(|error| anyhow::anyhow!(error.1))?;
        }
        drop(state);

        results.reserve(assignments.len());
        for (assignment, profile, evidence, evidence_request_id, _evidence_permit) in assignments {
            let expected_id = assignment.assignment_id.clone();
            let expected_strategy = assignment.strategy;
            let (sender, receiver) = oneshot::channel();
            self.scout_updates
                .assignments
                .lock()
                .await
                .insert(expected_id.clone(), sender);
            self.scout_updates.register_active_assignment(
                assignment.clone(),
                Some(profile),
                crate::now_ms(),
            );
            let sequence = self
                .scout_updates
                .publish(expected_strategy, ScoutDataUpdate::Assignment(assignment));
            let worker_result: anyhow::Result<ScoutWorkResult> = async {
                if self.scout_updates.sender.receiver_count() == 0 {
                    self.scout_updates
                        .assignments
                        .lock()
                        .await
                        .remove(&expected_id);
                    bail!(
                        "no Scout stream is subscribed for {}",
                        expected_strategy.as_str()
                    );
                }
                let result = tokio::time::timeout(self.worker_timeout, receiver)
                    .await
                    .with_context(|| {
                        format!(
                            "Scout worker {} assignment stream timed out (sequence {sequence})",
                            expected_strategy.as_str()
                        )
                    })?
                    .with_context(|| {
                        format!(
                            "Scout worker {} assignment result channel closed",
                            expected_strategy.as_str()
                        )
                    })?;
                let result = result.map_err(|error| {
                    anyhow::anyhow!(
                        "Scout worker {} assignment failed: {error}",
                        expected_strategy.as_str()
                    )
                })?;
                anyhow::ensure!(
                    result.assignment_id == expected_id && result.strategy == expected_strategy,
                    "Scout worker returned a result for a different assignment"
                );
                Ok(result)
            }
            .await;
            self.scout_updates
                .forget_assignment(expected_strategy, &expected_id);
            self.scout_updates
                .assignments
                .lock()
                .await
                .remove(&expected_id);
            if let Some(id) = evidence_request_id.as_deref() {
                let mut state = self.state.state.lock().await;
                let finish = worker_result
                    .as_ref()
                    .map(|_| ())
                    .map_err(|error| error.to_string());
                crate::finish_evidence_request(&mut state, id, crate::now_ms(), finish);
                crate::persist(&self.state.path, &state)
                    .map_err(|error| anyhow::anyhow!(error.1))?;
            }
            let mut result = worker_result?;
            result.walk_forward_evidence = evidence;
            results.push(result);
        }
        Ok(ScoutCandidateBatchResult {
            request_id: request.request_id,
            assignments: results,
        })
    }

    async fn replay_strategy(
        &self,
        request: StrategyReplayRequest,
    ) -> anyhow::Result<StrategyReplayResponse> {
        if request.job_id.trim().is_empty()
            || request.points.is_empty()
            || request.points.len() > MAX_REPLAY_SIGNALS
        {
            bail!("strategy replay request is outside its configured bounds");
        }
        anyhow::ensure!(
            self.worker_endpoints
                .contains_key(request.strategy.as_str()),
            "no RSocket worker configured for {}",
            request.strategy.as_str()
        );
        let expected_job_id = request.job_id.clone();
        let expected_strategy = request.strategy;
        let expected_symbol = request.symbol.clone();
        let expected_profile_id = request.profile_id.clone();
        let (sender, receiver) = oneshot::channel();
        self.scout_updates
            .replays
            .lock()
            .await
            .insert(expected_job_id.clone(), sender);
        self.scout_updates.publish(
            expected_strategy,
            ScoutDataUpdate::HistoricalReplay(request.clone()),
        );
        let response = tokio::time::timeout(self.replay_worker_timeout, receiver).await;
        self.scout_updates
            .replays
            .lock()
            .await
            .remove(&expected_job_id);
        let response = response
            .context("strategy replay worker timed out")?
            .context("strategy replay result channel closed")?
            .map_err(|error| anyhow::anyhow!("strategy replay worker failed: {error}"))?;
        if response.job_id != expected_job_id
            || response.strategy != expected_strategy
            || response.symbol != expected_symbol
            || response.profile_id != expected_profile_id
            || response.evaluated_count != response.decisions.len()
        {
            bail!("strategy replay worker returned a mismatched result");
        }
        Ok(response)
    }

    async fn process_next_strategy_replay(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let Ok(_permit) = self.replay_gate.try_lock() else {
            return Ok(());
        };
        let mut job = {
            let mut state = self.state.state.lock().await;
            let now_ms = crate::now_ms();
            let coverage = crate::profiles::walk_forward_priority_snapshot(&state, now_ms);
            let Some(event_id) = state
                .strategy_replay_jobs
                .values()
                .filter(|job| {
                    replay_retry_ready(job.status, job.attempts, job.updated_at_ms, now_ms)
                })
                .min_by_key(|job| {
                    let key = format!("{}|{}|profile:{}", job.symbol, job.strategy, job.profile_id);
                    let priority = evidence_gap_priority(
                        coverage
                            .get(&key)
                            .and_then(|evidence| evidence["freshnessStatus"].as_str()),
                    );
                    (priority, job.created_at_ms, job.event_id.clone())
                })
                .map(|job| job.event_id.clone())
            else {
                return Ok(());
            };
            let job = state
                .strategy_replay_jobs
                .get_mut(&event_id)
                .expect("selected replay job exists");
            job.status = crate::StrategyReplayStatus::Running;
            job.attempts = job.attempts.saturating_add(1);
            job.updated_at_ms = now_ms;
            let job = job.clone();
            crate::persist(&self.state.path, &state).map_err(|error| anyhow::anyhow!(error.1))?;
            job
        };
        match self.run_strategy_replay(&mut job).await {
            Ok((status, result, reason)) => {
                job.status = status;
                job.result = result;
                job.reason = reason;
            }
            Err(error) => {
                job.status = crate::StrategyReplayStatus::Failed;
                job.reason = Some(error.to_string());
            }
        }
        job.updated_at_ms = crate::now_ms();
        self.save_strategy_replay_job(&job).await?;
        Ok(())
    }

    async fn process_replay_worker_turn(&self) {
        if let Err(error) = self.process_next_strategy_replay().await {
            eprintln!("Learning strategy replay worker failed: {error:#}");
        }
        if let Err(error) = self.process_next_missed_opportunity().await {
            eprintln!("Learning missed-opportunity worker failed: {error:#}");
        }
    }

    async fn process_next_missed_opportunity(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let mut job = {
            let mut state = self.state.state.lock().await;
            let now = crate::now_ms();
            let Some(event_id) = state
                .missed_opportunity_jobs
                .values()
                .filter(|job| {
                    missed_opportunity_job_is_resumable(job.status)
                        && strategy_replay_horizons_ms(&job.strategy).is_some_and(|horizons| {
                            horizons
                                .last()
                                .is_some_and(|last| now >= job.observed_at_ms.saturating_add(*last))
                        })
                })
                .min_by_key(|job| {
                    (
                        job.status != crate::StrategyReplayStatus::Running,
                        job.observed_at_ms,
                        job.event_id.clone(),
                    )
                })
                .map(|job| job.event_id.clone())
            else {
                return Ok(());
            };
            let job = state
                .missed_opportunity_jobs
                .get_mut(&event_id)
                .expect("selected missed-opportunity job exists");
            job.status = crate::StrategyReplayStatus::Running;
            let job = job.clone();
            crate::persist(&self.state.path, &state).map_err(|error| anyhow::anyhow!(error.1))?;
            job
        };
        let horizons = strategy_replay_horizons_ms(&job.strategy)
            .context("strategy has no configured missed-opportunity horizons")?;
        let result = self
            .run_missed_opportunity_history(&mut job, &horizons)
            .await;
        match result {
            Ok(true) => {
                job.status = crate::StrategyReplayStatus::Completed;
                job.reason = None;
            }
            Ok(false) => {
                job.status = crate::StrategyReplayStatus::Pending;
                job.reason = Some("history scan yielded after a bounded page; cursor saved".into());
            }
            Err(error) => {
                job.status = crate::StrategyReplayStatus::Unsupported;
                job.reason = Some(error.to_string());
            }
        }
        let mut state = self.state.state.lock().await;
        if job.status == crate::StrategyReplayStatus::Completed {
            for (&horizon_ms, result) in &job.horizons {
                for (gate, threshold) in [("score", job.score.abs()), ("strength", job.strength)] {
                    let Some(band) =
                        missed_opportunity_band(&job, horizon_ms, result, gate, threshold)
                    else {
                        continue;
                    };
                    state.missed_opportunity_bands.retain(|existing| {
                        !(existing.event_id == band.event_id
                            && existing.gate == band.gate
                            && existing.horizon_seconds == band.horizon_seconds)
                    });
                    state.missed_opportunity_bands.push(band);
                }
            }
            if state.missed_opportunity_bands.len() > 2_000 {
                let excess = state.missed_opportunity_bands.len() - 2_000;
                state.missed_opportunity_bands.drain(..excess);
            }
        }
        state
            .missed_opportunity_jobs
            .insert(job.event_id.clone(), job);
        crate::persist(&self.state.path, &state).map_err(|error| anyhow::anyhow!(error.1))?;
        Ok(())
    }

    async fn run_missed_opportunity_history(
        &self,
        job: &mut crate::MissedOpportunityJob,
        horizons: &[u64],
    ) -> anyhow::Result<bool> {
        let through_ms = job
            .observed_at_ms
            .saturating_add(*horizons.last().context("horizons are empty")?);
        let mut more = true;
        let mut pages_this_turn = 0;
        let mut last_signal = job.coverage_through_ms;
        while more {
            if job.pages_scanned >= 20 {
                bail!("missed-opportunity history exceeded its page cap");
            }
            let cursor = job
                .history_cursor
                .as_ref()
                .map(|cursor| format!("&cursor={cursor}"))
                .unwrap_or_default();
            let path = format!(
                "/internal/strategy-snapshot-history?symbol={}&fromMs={}&throughMs={}&limit=512{}",
                encode_query_component(&job.symbol),
                job.observed_at_ms,
                through_ms,
                cursor
            );
            let route = ScoutCoordinatorRouteCommand {
                request_id: format!("{}:missed:{}", job.event_id, job.pages_scanned),
                strategy: None,
                method: ScoutWorkerHttpMethod::Get,
                path,
                payload: serde_json::Value::Null,
            };
            let page = request_scout_service_route_with_timeouts(
                &self.insights_rsocket_url,
                &route,
                Duration::from_secs(2),
                self.replay_worker_timeout,
            )
            .await?;
            if page.status != 200 {
                bail!(
                    "Insights missed-opportunity history returned HTTP {}: {}",
                    page.status,
                    page.body
                );
            }
            let records = page.body["records"]
                .as_array()
                .context("history response omitted records")?;
            for record in records {
                let timestamp = record["snapshot"]["timestamp"]
                    .as_u64()
                    .context("history record omitted timestamp")?;
                if let Some(previous) = last_signal {
                    if timestamp <= previous {
                        bail!("history timestamps are not strictly ordered");
                    }
                    if timestamp.saturating_sub(previous) > MAX_REPLAY_SIGNAL_GAP_MS {
                        job.cadence_gap_detected = true;
                        job.cadence_gap_at_ms.get_or_insert(previous);
                    }
                }
                last_signal = Some(timestamp);
                job.coverage_start_ms.get_or_insert(timestamp);
                job.coverage_through_ms = Some(timestamp);
                let Some(bid) = record["topBid"]
                    .as_f64()
                    .filter(|price| price.is_finite() && *price > 0.0)
                else {
                    continue;
                };
                let Some(ask) = record["topAsk"]
                    .as_f64()
                    .filter(|price| price.is_finite() && *price >= bid)
                else {
                    continue;
                };
                let mark = (bid + ask) / 2.0;
                if job.reference_price.is_none()
                    && timestamp.abs_diff(job.observed_at_ms) <= MAX_REPLAY_SIGNAL_GAP_MS
                {
                    job.reference_price = Some(if job.direction == "bullish" { ask } else { bid });
                }
                for horizon in horizons {
                    let target = job.observed_at_ms.saturating_add(*horizon);
                    if timestamp.abs_diff(target) <= MAX_REPLAY_SIGNAL_GAP_MS {
                        let replace = job
                            .horizons
                            .get(horizon)
                            .and_then(|sample| sample.timestamp_ms)
                            .is_none_or(|old| old.abs_diff(target) > timestamp.abs_diff(target));
                        if replace {
                            let direction = if job.direction == "bullish" {
                                1.0
                            } else {
                                -1.0
                            };
                            job.horizons.insert(
                                *horizon,
                                crate::MissedOpportunityHorizon {
                                    mark_price: Some(mark),
                                    timestamp_ms: Some(timestamp),
                                    gross_directional_return_percent: job.reference_price.map(
                                        |reference| (mark / reference - 1.0) * direction * 100.0,
                                    ),
                                    complete: false,
                                },
                            );
                        }
                    }
                }
            }
            job.corrupt_records = job
                .corrupt_records
                .saturating_add(page.body["corruptRecords"].as_u64().unwrap_or_default() as usize);
            job.archived_days_unscanned = job.archived_days_unscanned.max(
                page.body["archivedDaysUnscanned"]
                    .as_u64()
                    .unwrap_or_default() as usize,
            );
            job.archived_days_unavailable = job.archived_days_unavailable.max(
                page.body["archivedDaysUnavailable"]
                    .as_u64()
                    .unwrap_or_default() as usize,
            );
            more = page.body["moreAvailable"].as_bool().unwrap_or(false);
            job.history_cursor = page.body["nextCursor"].as_str().map(str::to_owned);
            job.pages_scanned += 1;
            pages_this_turn += 1;
            job.reason = Some("history scan in progress".into());
            let mut state = self.state.state.lock().await;
            state
                .missed_opportunity_jobs
                .insert(job.event_id.clone(), job.clone());
            crate::persist(&self.state.path, &state).map_err(|error| anyhow::anyhow!(error.1))?;
            if missed_opportunity_scan_should_yield(more, pages_this_turn) {
                return Ok(false);
            }
        }
        let coverage_complete = job.reference_price.is_some()
            && job.coverage_start_ms.is_some_and(|start| {
                start <= job.observed_at_ms.saturating_add(MAX_REPLAY_SIGNAL_GAP_MS)
            })
            && job
                .coverage_through_ms
                .is_some_and(|end| end.saturating_add(MAX_REPLAY_SIGNAL_GAP_MS) >= through_ms)
            && job.corrupt_records == 0
            && job.archived_days_unscanned == 0
            && job.archived_days_unavailable == 0;
        for (horizon, sample) in &mut job.horizons {
            let target = job.observed_at_ms.saturating_add(*horizon);
            sample.complete = coverage_complete
                && sample.timestamp_ms.is_some_and(|timestamp| {
                    timestamp.abs_diff(target) <= MAX_REPLAY_SIGNAL_GAP_MS
                })
                && job.cadence_gap_at_ms.is_none_or(|gap| gap > target);
        }
        if job.horizons.values().all(|sample| !sample.complete) {
            job.reason =
                Some("history or book-mark coverage was incomplete; no band was learned".into());
        }
        Ok(true)
    }

    async fn save_strategy_replay_job(&self, job: &crate::StrategyReplayJob) -> anyhow::Result<()> {
        let mut state = self.state.state.lock().await;
        state
            .strategy_replay_jobs
            .insert(job.event_id.clone(), job.clone());
        crate::persist(&self.state.path, &state).map_err(|error| anyhow::anyhow!(error.1))
    }

    async fn run_strategy_replay(
        &self,
        job: &mut crate::StrategyReplayJob,
    ) -> anyhow::Result<(
        crate::StrategyReplayStatus,
        Option<crate::StrategyReplayResult>,
        Option<String>,
    )> {
        let context = job.context.as_ref().context("replay context is missing")?;
        let strategy = Strategy::from_name(&job.strategy).context("unknown replay strategy")?;
        if !job.strategy.starts_with("live-") {
            return Ok((
                crate::StrategyReplayStatus::Unsupported,
                None,
                Some("exact daily strategy features are not persisted in replay history".into()),
            ));
        }
        if job.horizons_ms.is_empty() {
            job.horizons_ms = strategy_replay_horizons_ms(&job.strategy)
                .context("strategy has no configured replay horizons")?;
            self.save_strategy_replay_job(job).await?;
        }
        let horizons = job.horizons_ms.clone();
        let observation_through_ms = context
            .exit_timestamp_ms
            .saturating_add(*horizons.last().context("replay horizon list is empty")?);
        let requested_from_ms = context.entry_timestamp_ms;
        if observation_through_ms.saturating_sub(requested_from_ms) > MAX_REPLAY_TOTAL_MS {
            return Ok((
                crate::StrategyReplayStatus::Unsupported,
                None,
                Some("trade replay range exceeds the bounded 24-hour signal cap".into()),
            ));
        }
        let mut more_available = true;
        let mut virtual_open = job.counterfactual_position_open;
        let mut entry_found = job.counterfactual_entry_found;
        while more_available {
            if job.signals_scanned >= MAX_REPLAY_TOTAL_SIGNALS
                || job.pages_scanned >= MAX_REPLAY_TOTAL_PAGES
                || job.records_scanned >= MAX_REPLAY_TOTAL_RECORDS_SCANNED
            {
                job.history_status = "truncated".into();
                return Ok((
                    crate::StrategyReplayStatus::Unsupported,
                    None,
                    Some("trade replay exceeded the bounded snapshot cap".into()),
                ));
            }
            let cursor_query = job
                .history_cursor
                .as_ref()
                .map(|cursor| format!("&cursor={cursor}"))
                .unwrap_or_default();
            let path = format!(
                "/internal/strategy-snapshot-history?symbol={}&fromMs={}&throughMs={}&limit={}{cursor_query}",
                encode_query_component(&context.market_symbol),
                requested_from_ms,
                observation_through_ms,
                MAX_REPLAY_SIGNALS.min(256),
            );
            let route = ScoutCoordinatorRouteCommand {
                request_id: format!("{}:history:{}", job.event_id, job.pages_scanned),
                strategy: None,
                method: ScoutWorkerHttpMethod::Get,
                path,
                payload: serde_json::Value::Null,
            };
            let page = match request_scout_service_route_with_timeouts(
                &self.insights_rsocket_url,
                &route,
                Duration::from_secs(2),
                self.replay_worker_timeout,
            )
            .await
            {
                Ok(page) => page,
                Err(error) => {
                    job.history_status = "unavailable".into();
                    return Err(error.context("Insights snapshot history request failed"));
                }
            };
            if page.status != 200 {
                job.history_status = "unavailable".into();
                anyhow::bail!(
                    "Insights snapshot history returned HTTP {}: {}",
                    page.status,
                    page.body
                );
            }
            let records = page.body["records"]
                .as_array()
                .context("Insights snapshot history omitted records")?;
            if records.is_empty() && page.body["moreAvailable"].as_bool().unwrap_or(false) {
                anyhow::bail!("Insights snapshot history returned an empty page with more data");
            }
            let cursor = page.body["nextCursor"].as_str().map(str::to_owned);
            let more = page.body["moreAvailable"].as_bool().unwrap_or(false);
            job.records_scanned = job
                .records_scanned
                .saturating_add(page.body["scannedRecords"].as_u64().unwrap_or_default() as usize);
            let mut points = Vec::with_capacity(records.len());
            for record in records {
                let snapshot = record
                    .get("snapshot")
                    .context("snapshot history record omitted snapshot")?;
                let timestamp_ms = snapshot["timestamp"]
                    .as_u64()
                    .context("snapshot history record omitted timestamp")?;
                let symbol_value = snapshot["symbol"]
                    .as_str()
                    .context("snapshot history record omitted symbol")?;
                if symbol_value != context.market_symbol {
                    continue;
                }
                if let Some(previous) = job.last_signal_timestamp_ms {
                    if timestamp_ms <= previous {
                        anyhow::bail!("Insights replay snapshots are not strictly ordered");
                    }
                    if timestamp_ms.saturating_sub(previous) > MAX_REPLAY_SIGNAL_GAP_MS {
                        job.cadence_gap_detected = true;
                        job.cadence_gap_at_ms.get_or_insert(previous);
                    }
                }
                job.coverage_start_ms.get_or_insert(timestamp_ms);
                job.coverage_through_ms = Some(timestamp_ms);
                job.last_signal_timestamp_ms = Some(timestamp_ms);
                let mut signal_json = snapshot.clone();
                signal_json["strategy"] = serde_json::json!(job.strategy);
                signal_json["strategy_candidate"] = serde_json::json!(true);
                signal_json["strategy_decision"] = context
                    .entry_walk_forward_evidence
                    .as_ref()
                    .map(|evidence| serde_json::json!({"strategy_walk_forward": evidence}))
                    .unwrap_or(serde_json::Value::Null);
                signal_json["market_regime"] = serde_json::Value::Null;
                signal_json["entry_gate"] = serde_json::Value::Null;
                let signal: strategy::StrategyMarketSignal = serde_json::from_value(signal_json)
                    .context("persisted signal snapshot cannot reconstruct StrategyMarketSignal")?;
                points.push(StrategyReplayPoint {
                    timestamp_ms,
                    signal,
                    top_bid: record["topBid"].as_f64(),
                    top_ask: record["topAsk"].as_f64(),
                });
            }
            job.archived_days_unscanned = job.archived_days_unscanned.max(
                page.body["archivedDaysUnscanned"]
                    .as_u64()
                    .unwrap_or_default() as usize,
            );
            job.archived_days_unavailable = job.archived_days_unavailable.max(
                page.body["archivedDaysUnavailable"]
                    .as_u64()
                    .unwrap_or_default() as usize,
            );
            let range_exhausted = page.body["rangeExhausted"].as_bool().unwrap_or(false);
            job.corrupt_history_records = job
                .corrupt_history_records
                .saturating_add(page.body["corruptRecords"].as_u64().unwrap_or_default() as usize);
            let request = StrategyReplayRequest {
                job_id: job.event_id.clone(),
                strategy,
                symbol: context.market_symbol.clone(),
                profile_symbol: job.symbol.clone(),
                profile_id: job.profile_id.clone(),
                parameters: job.parameters.clone(),
                entry_timestamp_ms: context.entry_timestamp_ms,
                actual_exit_timestamp_ms: context.exit_timestamp_ms,
                observation_through_timestamp_ms: observation_through_ms,
                position_side: context.side.clone(),
                counterfactual_position_open: virtual_open,
                counterfactual_entry_found: entry_found,
                points,
            };
            if !request.points.is_empty() {
                let response = self.replay_strategy(request).await?;
                if response.input_count != response.evaluated_count {
                    anyhow::bail!("Scout replay worker omitted decisions");
                }
                for point in &response.decisions {
                    if let Some(mark) = point.mark_price {
                        if point.timestamp_ms.abs_diff(context.exit_timestamp_ms)
                            <= MAX_REPLAY_SIGNAL_GAP_MS
                        {
                            job.mark_at_actual_exit = Some(mark);
                        }
                        if point.timestamp_ms.abs_diff(observation_through_ms)
                            <= MAX_REPLAY_SIGNAL_GAP_MS
                        {
                            job.mark_at_observation_end = Some(mark);
                        }
                        for horizon_ms in &horizons {
                            let target = context.exit_timestamp_ms.saturating_add(*horizon_ms);
                            if point.timestamp_ms.abs_diff(target) <= MAX_REPLAY_SIGNAL_GAP_MS {
                                let prior = job.horizon_mark_timestamps.get(horizon_ms).copied();
                                if prior.is_none_or(|timestamp| {
                                    timestamp.abs_diff(target) > point.timestamp_ms.abs_diff(target)
                                }) {
                                    job.horizon_mark_timestamps
                                        .insert(*horizon_ms, point.timestamp_ms);
                                    job.horizon_mark_prices.insert(*horizon_ms, mark);
                                }
                            }
                        }
                    }
                }
                if job.counterfactual_exit_timestamp_ms.is_none() {
                    job.counterfactual_exit_timestamp_ms =
                        response.counterfactual_exit_timestamp_ms;
                    job.counterfactual_exit_mark_price = response.counterfactual_exit_mark_price;
                }
                virtual_open = response.counterfactual_position_open;
                entry_found = response.counterfactual_entry_found;
                job.counterfactual_position_open = virtual_open;
                job.counterfactual_entry_found = entry_found;
                job.signals_scanned = job.signals_scanned.saturating_add(response.evaluated_count);
            }
            job.history_status = replay_history_status(
                range_exhausted,
                more,
                job.archived_days_unscanned,
                job.archived_days_unavailable,
                false,
                job.signals_scanned,
            )
            .into();
            job.pages_scanned = job.pages_scanned.saturating_add(1);
            job.history_cursor = cursor;
            job.updated_at_ms = crate::now_ms();
            self.save_strategy_replay_job(job).await?;
            more_available = more;
        }
        let observation_end = job.coverage_through_ms.unwrap_or_default();
        let base_coverage_complete = job.coverage_start_ms.is_some_and(|start| {
            start <= requested_from_ms.saturating_add(MAX_REPLAY_SIGNAL_GAP_MS)
        }) && job.archived_days_unscanned == 0
            && job.archived_days_unavailable == 0
            && job.corrupt_history_records == 0;
        let mut horizon_results = Vec::with_capacity(horizons.len());
        for horizon_ms in &horizons {
            let target = context.exit_timestamp_ms.saturating_add(*horizon_ms);
            let complete = base_coverage_complete
                && observation_end.saturating_add(MAX_REPLAY_SIGNAL_GAP_MS) >= target
                && job.cadence_gap_at_ms.is_none_or(|gap_at| gap_at > target);
            let classification = classify_replay_exit(
                complete,
                job.counterfactual_entry_found,
                job.counterfactual_position_open,
                job.counterfactual_exit_timestamp_ms,
                context.exit_timestamp_ms,
            );
            let estimated_mark_return_percent = job
                .horizon_mark_prices
                .get(horizon_ms)
                .copied()
                .map(|mark| gross_return_from_exit(context, mark));
            horizon_results.push(crate::StrategyReplayHorizonResult {
                horizon_ms: *horizon_ms,
                classification: classification.into(),
                counterfactual_exit_timestamp_ms: job.counterfactual_exit_timestamp_ms,
                estimated_mark_return_percent,
                complete,
            });
        }
        let any_complete_horizon = horizon_results.iter().any(|horizon| horizon.complete);
        let classification = horizon_results
            .iter()
            .rev()
            .find(|horizon| horizon.complete)
            .map(|horizon| horizon.classification.clone())
            .unwrap_or_else(|| "indeterminate".into());
        let estimated_mark_return_percent = horizon_results
            .iter()
            .rev()
            .find_map(|horizon| horizon.estimated_mark_return_percent);
        let reason = if !any_complete_horizon {
            match job.history_status.as_str() {
                "exhausted" => {
                    "snapshot history was exhausted before any signals were available".to_owned()
                }
                "unavailable" => {
                    "snapshot history includes archived data that is unavailable".to_owned()
                }
                "truncated" => {
                    "snapshot history was truncated by the configured scan cap".to_owned()
                }
                _ => "snapshot coverage does not reach any complete replay checkpoint".to_owned(),
            }
        } else if !job.counterfactual_entry_found {
            "the replay profile did not produce a counterfactual entry".to_owned()
        } else if estimated_mark_return_percent.is_some() {
            "10-second book markouts are indicative; they are not executable fills or slippage estimates".to_owned()
        } else {
            "no top-of-book marks were available at the replay checkpoints".to_owned()
        };
        Ok((
            if any_complete_horizon {
                crate::StrategyReplayStatus::Completed
            } else {
                crate::StrategyReplayStatus::Unsupported
            },
            Some(crate::StrategyReplayResult {
                classification,
                input_count: job.signals_scanned,
                evaluated_count: job.signals_scanned,
                first_exit_timestamp_ms: job.counterfactual_exit_timestamp_ms,
                estimated_mark_return_percent,
                execution_costs_complete: context.execution_costs_complete,
                reason: Some(reason),
                horizons: horizon_results,
            }),
            if any_complete_horizon {
                None
            } else {
                Some(
                    "snapshot history is incomplete or has gaps across all replay checkpoints"
                        .into(),
                )
            },
        ))
    }

    async fn route_worker_command(
        &self,
        command: ScoutCoordinatorRouteCommand,
    ) -> anyhow::Result<ScoutCoordinatorRouteResult> {
        if !self.enabled {
            bail!("Scout execution is disabled");
        }
        // Insights only needs the coordinator's configured strategy names.
        // Fetching /configuration from every worker serially made this
        // lightweight discovery request fail whenever any one worker was
        // slow or restarting.
        if command.strategy.is_none()
            && command.method == ScoutWorkerHttpMethod::Get
            && command.path.split('?').next() == Some("/configuration")
        {
            let strategies = self.worker_endpoints.keys().collect::<Vec<_>>();
            return Ok(ScoutCoordinatorRouteResult {
                request_id: command.request_id,
                status: 200,
                body: serde_json::json!({"strategies": strategies}),
            });
        }
        let targets = self.route_targets(&command).await?;
        if targets.is_empty() {
            if command.path.split('?').next() == Some("/decision-funnel") {
                return Ok(aggregate_decision_funnel_route(command, Vec::new()));
            }
            return Ok(ScoutCoordinatorRouteResult {
                request_id: command.request_id,
                status: 204,
                body: serde_json::Value::Null,
            });
        }
        let parallel_route = worker_route_uses_parallel_fanout(
            command.path.split('?').next().unwrap_or(&command.path),
        );
        if parallel_route {
            let coordinator = self.clone();
            let route_path = command.path.split('?').next();
            let timeout = if route_path == Some("/decision-funnel") {
                Duration::from_millis(
                    env_limit(
                        "LEARNING_DECISION_FUNNEL_WORKER_TIMEOUT_MS",
                        DEFAULT_DECISION_FUNNEL_WORKER_TIMEOUT_MS,
                    )
                    .map_err(|error| anyhow::anyhow!(error))? as u64,
                )
            } else if matches!(
                route_path,
                Some("/replay/outcomes" | "/replay/searches" | "/replay/instances")
            ) {
                self.replay_worker_timeout
            } else if route_path == Some("/outcomes") {
                self.outcomes_worker_timeout
            } else {
                self.worker_timeout
            };
            let results = futures_util::stream::iter(targets.into_iter().map(|strategy| {
                let coordinator = coordinator.clone();
                let endpoint = self.worker_endpoints.get(strategy.as_str()).cloned();
                let payload = command.payload.clone();
                let path = command.path.clone();
                let method = command.method;
                let request_id = command.request_id.clone();
                async move {
                    let worker_request_id = format!("{request_id}:{}", strategy.as_str());
                    let started = Instant::now();
                    let result = match endpoint {
                        Some(endpoint) => {
                            coordinator
                                .dispatch_route_with_timeout(
                                    &endpoint,
                                    ScoutWorkerRouteCommand {
                                        request_id: worker_request_id.clone(),
                                        strategy,
                                        method,
                                        path,
                                        payload,
                                    },
                                    timeout,
                                )
                                .await
                        }
                        None => Err(anyhow::anyhow!(
                            "no RSocket worker configured for {}",
                            strategy.as_str()
                        )),
                    };
                    let elapsed_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    result
                        .map(|mut result| {
                            result.elapsed_ms = Some(elapsed_ms);
                            result
                        })
                        .unwrap_or_else(|error| ScoutWorkerRouteResult {
                            request_id: worker_request_id,
                            body: serde_json::json!({
                                "error": error.to_string(),
                                "strategy": strategy.as_str(),
                                "elapsed_ms": elapsed_ms,
                            }),
                            strategy,
                            status: 503,
                            elapsed_ms: Some(elapsed_ms),
                        })
                }
            }))
            .buffer_unordered(MAX_SCOUT_WORKER_ROUTE_FANOUT)
            .collect::<Vec<_>>()
            .await;
            return Ok(aggregate_route_results(command, results));
        }
        let mut results = Vec::with_capacity(targets.len());
        for strategy in targets {
            let endpoint = self
                .worker_endpoints
                .get(strategy.as_str())
                .with_context(|| {
                    format!("no RSocket worker configured for {}", strategy.as_str())
                })?;
            let mut payload = command.payload.clone();
            if command.path == "/configuration" && command.method == ScoutWorkerHttpMethod::Post {
                payload["strategies"] = serde_json::json!([strategy.as_str()]);
            }
            let worker_path = if command.path.split('?').next() == Some("/outcomes") {
                replace_query_parameter(&command.path, "page", "0", "page_size", "100")
            } else {
                command.path.clone()
            };
            let worker_command = ScoutWorkerRouteCommand {
                request_id: format!("{}:{}", command.request_id, strategy.as_str()),
                strategy,
                method: command.method,
                path: worker_path,
                payload,
            };
            // Markout handling may synchronously gather a retained quote path
            // plus FX and modeled-cost evidence. Give that bounded scan more
            // time than ordinary interactive Scout routes, whose three-second
            // budget caused Insights to retry and eventually drop valid marks.
            let timeout = worker_route_timeout(&command.path, self.worker_timeout);
            let result = self
                .dispatch_route_with_timeout(endpoint, worker_command, timeout)
                .await?;
            if command.path == "/configuration" {
                self.scout_updates.publish(
                    strategy,
                    ScoutDataUpdate::Configuration(result.body.clone()),
                );
            }
            results.push(result);
        }
        Ok(aggregate_route_results(command, results))
    }

    async fn accept_scout_feedback(
        &self,
        event: strategy::FeedbackEvent,
    ) -> anyhow::Result<ScoutFeedbackAcknowledgement> {
        let event_id = crate::event_parts(&event).0.to_owned();
        match crate::accept_feedback(
            axum::extract::State(self.state.clone()),
            axum::Json(event.clone()),
        )
        .await
        {
            Ok(result) => {
                if let Some(strategy) = Strategy::from_name(crate::event_parts(&event).2) {
                    self.scout_updates
                        .publish(strategy, ScoutDataUpdate::Feedback(event));
                }
                Ok(ScoutFeedbackAcknowledgement {
                    event_id,
                    accepted: result.0.accepted,
                    duplicate: result.0.duplicate,
                    status: 200,
                    detail: None,
                })
            }
            Err((status, message)) => Ok(ScoutFeedbackAcknowledgement {
                event_id,
                accepted: false,
                duplicate: false,
                status: status.as_u16(),
                detail: Some(message),
            }),
        }
    }

    async fn profile_snapshot(&self) -> anyhow::Result<serde_json::Value> {
        if strategy::learning_observation_only_enabled() {
            return Ok(serde_json::json!({"profiles": []}));
        }
        let state = self.state.state.lock().await;
        let profiles = state
            .active_profiles
            .values()
            .filter(|profile| strategy::is_autotrader_symbol_allowed(&profile.symbol))
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(serde_json::json!({"profiles": profiles}))
    }

    async fn profile_snapshot_for(
        &self,
        symbols: Vec<String>,
        strategies: Vec<String>,
    ) -> anyhow::Result<serde_json::Value> {
        if !self.enabled || strategy::learning_observation_only_enabled() {
            return Ok(observation_only_scout_profile_snapshot());
        }
        anyhow::ensure!(
            symbols.len() <= 512 && strategies.len() <= Strategy::all().count(),
            "Learning profile snapshot request exceeds its bounds"
        );
        let state = self.state.state.lock().await;
        let mut profiles = Vec::new();
        let mut profile_symbols = std::collections::BTreeSet::new();
        for symbol in symbols
            .into_iter()
            .filter(|symbol| strategy::is_autotrader_symbol_allowed(symbol))
        {
            profile_symbols.insert(symbol.clone());
            for strategy_name in &strategies {
                let Some(strategy) = Strategy::from_name(strategy_name) else {
                    continue;
                };
                let request = serde_json::json!({
                    "symbol": symbol,
                    "strategy": strategy.as_str(),
                    "strategy_candidate": false,
                });
                profiles.extend(
                    selected_profiles(&state, &symbol, &request)?
                        .into_iter()
                        .map(serde_json::to_value)
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
        }
        let scout_parameter_variants = crate::profiles::scout_parameter_variant_snapshots(&state)
            .into_iter()
            .filter(|variant| {
                profile_symbols.contains(&variant.symbol)
                    && strategies
                        .iter()
                        .any(|strategy| strategy == &variant.strategy)
            })
            .collect::<Vec<_>>();
        let mut walk_forward_evidence =
            crate::profiles::walk_forward_priority_snapshot(&state, crate::now_ms())
                .into_iter()
                .filter(|(key, _)| {
                    profile_symbols.iter().any(|symbol| {
                        strategies.iter().any(|strategy| {
                            key == &format!("{symbol}|{strategy}")
                                || key.starts_with(&format!("{symbol}|{strategy}|profile:"))
                        })
                    })
                })
                .collect::<BTreeMap<_, _>>();
        // Include the requested coverage universe, including profiles that
        // have never produced a Scout outcome. Those are actionable data gaps
        // for the workers, not absent keys that look like completed coverage.
        for symbol in &profile_symbols {
            for strategy_name in &strategies {
                if Strategy::from_name(strategy_name)
                    .is_none_or(|strategy| strategy.is_legacy_composite())
                {
                    continue;
                }
                if !strategy::is_autotrader_symbol_allowed(symbol) {
                    continue;
                }
                walk_forward_evidence
                    .entry(format!("{symbol}|{strategy_name}"))
                    .or_insert_with(|| {
                        serde_json::json!({
                            "sampleCount": 0,
                            "effectiveSampleSize": 0.0,
                            "lastSampleTimestampMs": 0,
                            "freshnessStatus": "missing",
                        })
                    });
                for profile in profiles.iter().filter(|profile| {
                    profile["symbol"].as_str() == Some(symbol.as_str())
                        && profile["strategy"].as_str() == Some(strategy_name.as_str())
                }) {
                    let Some(profile_id) = profile["profile_id"].as_str() else {
                        continue;
                    };
                    walk_forward_evidence
                        .entry(format!("{symbol}|{strategy_name}|profile:{profile_id}"))
                        .or_insert_with(|| {
                            serde_json::json!({
                                "sampleCount": 0,
                                "effectiveSampleSize": 0.0,
                                "lastSampleTimestampMs": 0,
                                "freshnessStatus": "missing",
                            })
                        });
                }
            }
        }
        let context_learning = serde_json::to_value(&state.context_learning)?;
        let mut evidence_request_entries = state
            .evidence_requests
            .iter()
            .filter(|(key, _)| {
                let mut parts = key.split('|');
                let request_symbol = parts.next();
                let request_strategy = parts.next();
                request_symbol.is_some_and(|symbol| profile_symbols.contains(symbol))
                    && request_strategy.is_some_and(|strategy| {
                        strategies.iter().any(|requested| requested == strategy)
                    })
            })
            .collect::<Vec<_>>();
        evidence_request_entries.sort_by(|left, right| left.0.cmp(right.0));
        let evidence_request_rows = evidence_request_entries
            .into_iter()
            .take(MAX_CONTEXT_EVIDENCE_REQUEST_ROWS + 1)
            .map(|(key, request)| {
                Ok(serde_json::json!({
                    "request_key": key,
                    "request": serde_json::to_value(request)?,
                }))
            })
            .collect::<Result<Vec<_>, serde_json::Error>>()?;
        let context_walk_forward_coverage = context_walk_forward_coverage(
            &context_learning,
            &evidence_request_rows,
            &walk_forward_evidence,
            &profile_symbols,
            &strategies,
        );
        drop(state);
        let decision_snapshot =
            crate::profiles::get_decision_snapshot(axum::extract::State(self.state.clone()))
                .await
                .0
                .snapshot;
        let structure_policies = decision_snapshot
            .structure_policies
            .into_iter()
            .filter(|policy| {
                profile_symbols.contains(&policy.symbol)
                    && strategies
                        .iter()
                        .any(|strategy| strategy == &policy.strategy)
            })
            .collect::<Vec<_>>();
        let structure_policy_assessments = decision_snapshot
            .structure_policy_assessments
            .into_iter()
            .filter(|assessment| {
                profile_symbols.contains(&assessment.symbol)
                    && strategies
                        .iter()
                        .any(|strategy| strategy == &assessment.strategy)
            })
            .collect::<Vec<_>>();
        Ok(serde_json::json!({
            "profiles": profiles,
            "scout_parameter_variants": scout_parameter_variants,
            "walk_forward_evidence": walk_forward_evidence,
            "context_walk_forward_coverage": context_walk_forward_coverage,
            "structure_policies": structure_policies,
            "structure_policy_assessments": structure_policy_assessments,
            "structure_policy_assessments_truncated": decision_snapshot.structure_policy_assessments_truncated,
        }))
    }

    async fn dispatch_route(
        &self,
        endpoint: &str,
        command: ScoutWorkerRouteCommand,
    ) -> anyhow::Result<ScoutWorkerRouteResult> {
        self.dispatch_route_with_timeout(endpoint, command, self.worker_timeout)
            .await
    }

    async fn dispatch_route_with_timeout(
        &self,
        endpoint: &str,
        command: ScoutWorkerRouteCommand,
        timeout: Duration,
    ) -> anyhow::Result<ScoutWorkerRouteResult> {
        self.dispatch_route_with_timeout_connection(
            endpoint,
            command,
            timeout,
            pooled_scout_worker_client(endpoint),
        )
        .await
    }

    async fn dispatch_route_with_timeout_connection(
        &self,
        endpoint: &str,
        command: ScoutWorkerRouteCommand,
        timeout: Duration,
        connection: impl Future<Output = anyhow::Result<Arc<Client>>>,
    ) -> anyhow::Result<ScoutWorkerRouteResult> {
        // Treat the configured worker timeout as one end-to-end budget. A
        // fresh timeout for connection setup and request/response would let a
        // cold connection plus a slow worker consume nearly twice the bound.
        let deadline = tokio::time::Instant::now() + timeout;
        let client = tokio::time::timeout_at(deadline, connection)
            .await
            .map_err(|_| anyhow::anyhow!("Scout worker connection timed out"))??;
        let response = match tokio::time::timeout_at(
            deadline,
            client.request_response(
                Payload::builder()
                    .set_data(serde_json::to_vec(&ScoutWorkerRequest::Route(
                        command.clone(),
                    ))?)
                    .build(),
            ),
        )
        .await
        {
            Ok(Ok(Some(response))) => response,
            Ok(Ok(None)) => {
                invalidate_scout_worker_client(endpoint, &client);
                bail!("Scout worker route returned an empty response");
            }
            Ok(Err(error)) => {
                invalidate_scout_worker_client(endpoint, &client);
                return Err(error).context("Scout worker route request failed");
            }
            Err(_) => {
                invalidate_scout_worker_client(endpoint, &client);
                bail!("Scout worker route request timed out");
            }
        };
        let response: ScoutWorkerResponse = serde_json::from_slice(
            response
                .data()
                .context("Scout worker route response had no data")?,
        )
        .context("Scout worker route response was invalid")?;
        let ScoutWorkerResponse::Route(result) = response;
        if result.request_id != command.request_id || result.strategy != command.strategy {
            bail!("Scout worker returned a result for a different lifecycle command");
        }
        Ok(result)
    }

    async fn route_targets(
        &self,
        command: &ScoutCoordinatorRouteCommand,
    ) -> anyhow::Result<Vec<Strategy>> {
        if let Some(strategy) = command.strategy {
            return Ok(self
                .worker_endpoints
                .contains_key(strategy.as_str())
                .then_some(strategy)
                .into_iter()
                .collect());
        }
        let mut names = route_strategy_names(command);
        if names.is_empty() {
            let state = self.state.state.lock().await;
            names = state
                .active_profiles
                .values()
                .map(|profile| profile.strategy.clone())
                .collect();
        }
        if names.is_empty() {
            names.extend(Strategy::live_strategies().map(|strategy| strategy.as_str().to_owned()));
        }
        let mut strategies = names
            .into_iter()
            .filter_map(|name| Strategy::from_name(&name))
            .filter(|strategy| self.worker_endpoints.contains_key(strategy.as_str()))
            .collect::<Vec<_>>();
        let path = command.path.split('?').next().unwrap_or(&command.path);
        if path == "/outcomes"
            || path == "/replay/outcomes"
            || path == "/replay/searches"
            || path == "/replay/instances"
            || path == "/decision-funnel"
            || path == "/status"
            || path == "/configuration"
        {
            strategies = self
                .worker_endpoints
                .keys()
                .filter_map(|name| Strategy::from_name(name))
                .collect();
        }
        if path == "/outcomes" {
            let all_sources = command
                .path
                .split_once('?')
                .map(|(_, query)| query.split('&').any(|part| part == "source=all"))
                .unwrap_or(false);
            if !all_sources {
                strategies = Strategy::live_strategies()
                    .filter(|strategy| self.worker_endpoints.contains_key(strategy.as_str()))
                    .collect();
            }
        }
        strategies.sort_by_key(|strategy| strategy.as_str());
        strategies.dedup();
        Ok(strategies)
    }

    pub(super) async fn local_route(
        &self,
        command: ScoutCoordinatorRouteCommand,
    ) -> anyhow::Result<ScoutCoordinatorRouteResult> {
        let path = command.path.split('?').next().unwrap_or(&command.path);
        if path == "/scout-replay/paired-returns" && command.method == ScoutWorkerHttpMethod::Get {
            return self.scout_paired_return_stream(&command.request_id).await;
        }
        if path == "/scout-replay/runs" && command.method == ScoutWorkerHttpMethod::Get {
            let state = self.state.state.lock().await;
            let mut runs = state
                .scout_replay_runs
                .values()
                .cloned()
                .collect::<Vec<_>>();
            runs.sort_by_key(|run| run["createdAtMs"].as_u64().unwrap_or_default());
            return Ok(ScoutCoordinatorRouteResult {
                request_id: command.request_id,
                status: 200,
                body: serde_json::json!({"runs": runs}),
            });
        }
        if path == "/scout-replay/certificate" && command.method == ScoutWorkerHttpMethod::Get {
            let certificate_id = command.path.split_once('?').and_then(|(_, query)| {
                query.split('&').find_map(|part| {
                    let (key, value) = part.split_once('=')?;
                    (key == "certificate_id").then_some(value)
                })
            });
            let Some(certificate_id) = certificate_id.filter(|value| !value.is_empty()) else {
                return Ok(ScoutCoordinatorRouteResult {
                    request_id: command.request_id,
                    status: 400,
                    body: serde_json::json!({"error":"certificate_id_required"}),
                });
            };
            let state = self.state.state.lock().await;
            let certificate = state.scout_replay_runs.values().find_map(|run| {
                run["certificates"].as_array()?.iter().find(|certificate| {
                    certificate["certificateId"].as_str() == Some(certificate_id)
                })
            });
            return Ok(ScoutCoordinatorRouteResult {
                request_id: command.request_id,
                status: if certificate.is_some() { 200 } else { 404 },
                body: certificate
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({"error":"certificate_not_found"})),
            });
        }
        let feedback = (path == "/feedback")
            .then(|| {
                serde_json::from_value::<strategy::FeedbackEvent>(command.payload.clone()).ok()
            })
            .flatten();
        if !learning_route_allowed(path, command.method) {
            bail!("unsupported Learning RSocket route: {path}");
        }
        let method = match command.method {
            ScoutWorkerHttpMethod::Get => http::Method::GET,
            ScoutWorkerHttpMethod::Post => http::Method::POST,
            ScoutWorkerHttpMethod::Put => http::Method::PUT,
            ScoutWorkerHttpMethod::Delete => http::Method::DELETE,
        };
        let body = if method == http::Method::GET || method == http::Method::DELETE {
            Vec::new()
        } else {
            serde_json::to_vec(&command.payload)?
        };
        let response = self
            .local_router
            .clone()
            .oneshot(
                http::Request::builder()
                    .method(method)
                    .uri(&command.path)
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))?,
            )
            .await?;
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into()));
        if (200..300).contains(&status) {
            let accepted_new_scout_outcome =
                Self::should_schedule_source_replay(status, feedback.as_ref(), &body);
            if let Some(event) = feedback {
                if let Some(strategy) = Strategy::from_name(crate::event_parts(&event).2) {
                    self.scout_updates
                        .publish(strategy, ScoutDataUpdate::Feedback(event));
                }
            }
            if accepted_new_scout_outcome {
                self.scout_replay_updates.notify_one();
            }
        }
        Ok(ScoutCoordinatorRouteResult {
            request_id: command.request_id,
            status,
            body,
        })
    }

    /// Exercise the real coordinator-owned Learning route pipeline from an
    /// integration harness without binding another listener. Worker requests,
    /// exact lineage joins, assessment refresh, and durable finalization still
    /// use the production route implementation.
    #[cfg(feature = "test-support")]
    pub async fn run_learning_route_for_test(
        &self,
        command: ScoutCoordinatorRouteCommand,
    ) -> anyhow::Result<ScoutCoordinatorRouteResult> {
        self.local_route(command).await
    }

    #[cfg(feature = "test-support")]
    pub async fn persisted_actual_trades_for_test(&self) -> Vec<serde_json::Value> {
        let state = self.state.state.lock().await;
        persisted_actual_trade_lineage(&state)
            .into_iter()
            .map(|row| serde_json::json!({
                "profile_id":row.profile_id,
                "profile_version":row.profile_version,
                "symbol":row.symbol,
                "strategy":row.strategy,
                "realized_pnl_usd":row.outcome.realized_pnl_usd,
                "net_return_percent":row.outcome.net_return_percent,
                "source_event_id":row.outcome.lineage.as_ref().and_then(|lineage|lineage.source_event_id.clone()),
                "lineage_profile_version":row.outcome.lineage.as_ref().and_then(|lineage|lineage.profile_version),
                "catalogue_id":row.outcome.lineage.as_ref().and_then(|lineage|lineage.structure_attribution.as_ref()).map(|attribution|attribution.catalogue_id.clone()),
                "opportunity_cluster_id":row.outcome.lineage.as_ref().and_then(|lineage|lineage.structure_attribution.as_ref()).map(|attribution|attribution.opportunity_cluster_id.clone()),
                "evidence_source_complete":row.outcome.lineage.as_ref().and_then(|lineage|lineage.executable_arm_evidence.as_ref()).is_some_and(strategy::ExecutableAlternativeEvidence::is_source_lineage_complete),
                "observed_at_ms":row.outcome.observed_at_ms,
                "reconciliation_status":row.outcome.lineage.as_ref().and_then(|lineage|lineage.independent_reconciliation.as_ref()).map(|receipt|receipt.status.clone()),
                "source_insight_event_id":row.outcome.lineage.as_ref()
                    .and_then(|lineage|lineage.executable_arm_evidence.as_ref())
                    .and_then(|evidence|evidence.actual_fill_disposition.evidence.as_ref())
                    .and_then(|evidence|evidence.get("scout_execution_assignment"))
                    .and_then(|assignment|assignment.get("source_insight_event_id")),
                "executable_arm_evidence":row.outcome.lineage.and_then(|lineage|lineage.executable_arm_evidence),
            }))
            .collect()
    }

    fn should_schedule_source_replay(
        status: u16,
        event: Option<&strategy::FeedbackEvent>,
        response: &serde_json::Value,
    ) -> bool {
        (200..300).contains(&status)
            && matches!(event, Some(strategy::FeedbackEvent::ScoutOutcome { .. }))
            && response["accepted"].as_bool() == Some(true)
            && response["duplicate"].as_bool() != Some(true)
    }

    async fn scout_paired_return_stream(
        &self,
        request_id: &str,
    ) -> anyhow::Result<ScoutCoordinatorRouteResult> {
        let mut outcomes = self
            .fetch_complete_replay_outcomes(&format!("{request_id}:outcomes"))
            .await?;
        if !(200..300).contains(&outcomes.status) {
            return Ok(ScoutCoordinatorRouteResult {
                request_id: request_id.to_owned(),
                status: outcomes.status,
                body: outcomes.body,
            });
        }
        attach_candle_evidence_to_scout_outcomes(&mut outcomes.body).await;
        let searches = self
            .route_worker_command(ScoutCoordinatorRouteCommand {
                request_id: format!("{request_id}:searches"),
                strategy: None,
                method: ScoutWorkerHttpMethod::Get,
                path: "/replay/searches".into(),
                payload: serde_json::Value::Null,
            })
            .await?;
        if !(200..300).contains(&searches.status) {
            return Ok(ScoutCoordinatorRouteResult {
                request_id: request_id.to_owned(),
                status: searches.status,
                body: searches.body,
            });
        }
        let source_instances = self
            .fetch_complete_replay_instances(&format!("{request_id}:instances"))
            .await?;
        let portfolio_intervals = fetch_position_manager_portfolio_intervals().await;
        let mut replay = crate::scout_replay::build_paired_return_stream_with_portfolio_intervals(
            &outcomes.body,
            &searches.body,
            &portfolio_intervals,
        );
        replay["scoutPortfolioSourceInstances"] = source_instances;
        let (
            active_profiles,
            actual_trade_lineage,
            abstention_decision_evidence,
            structure_action_assignment_census,
        ) = {
            let state = self.state.state.lock().await;
            (
                state.active_profiles.values().cloned().collect::<Vec<_>>(),
                persisted_actual_trade_lineage(&state),
                crate::execution::retained_scout_abstention_evidence(&state),
                crate::execution::retained_structure_action_assignment_census(&state),
            )
        };
        replay["structureActionAssignmentCensus"] = structure_action_assignment_census;
        join_actual_trade_lineage_to_scout_replay(
            &mut replay,
            &actual_trade_lineage,
            crate::now_ms(),
        );
        attach_actual_trade_candle_excursions(&mut replay).await;
        let exact_profile_source_coverage = {
            let state = self.state.state.lock().await;
            crate::walk_forward_coverage::derive_walk_forward_source_coverage(
                &state,
                &replay,
                &outcomes.body,
                &searches.body,
            )
        };
        strip_historical_paths_from_learning_replay(&mut replay);
        append_closed_trade_assignment_census(&mut replay, &actual_trade_lineage);
        crate::scout_replay::attach_scout_abstention_decisions(
            &mut replay,
            &abstention_decision_evidence,
        );
        let source_scout_run_id = replay["runId"].as_str().unwrap_or_default().to_owned();
        let structure_pairs = replay["pairedObservations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|pair| {
                pair["structure_attribution"]["catalogue_id"] == "REV-SFP"
                    || pair["candidate"]["structure_attribution"]["catalogue_id"] == "REV-SFP"
            })
            .cloned()
            .collect::<Vec<_>>();
        let action_evidence = serde_json::json!({
            "source_scout_run_id":source_scout_run_id,
            "assignment_census":replay["structureActionAssignmentCensus"],
            "structure_pairs":structure_pairs,
            "action_scoped_portfolio_evidence":replay["actionScopedPortfolioEvidence"],
        });
        let action_evidence_digest = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                serde_json::to_vec(&action_evidence).unwrap_or_default()
            )
        );
        replay["sourceScoutRunId"] = serde_json::json!(source_scout_run_id);
        replay["structureActionEvidenceHash"] = serde_json::json!(action_evidence_digest);
        replay["structureReplayId"] = serde_json::json!(format!(
            "structure-action-replay:v1:{}",
            action_evidence_digest.trim_start_matches("sha256:")
        ));
        crate::scout_replay::refresh_structure_policy_assessments(&mut replay);
        self.finalize_scout_replay(&mut replay, exact_profile_source_coverage, &active_profiles)
            .await?;
        Ok(ScoutCoordinatorRouteResult {
            request_id: request_id.to_owned(),
            status: 200,
            body: replay,
        })
    }

    pub(super) async fn finalize_scout_replay(
        &self,
        replay: &mut serde_json::Value,
        exact_profile_source_coverage: serde_json::Value,
        active_profiles: &[StrategyProfile],
    ) -> anyhow::Result<()> {
        replay["exactProfileSourceCoverage"] = exact_profile_source_coverage;
        let arm_portfolios =
            replay["exactProfileSourceCoverage"]["armScopedPortfolioEvidence"].clone();
        let portfolio_complete = arm_portfolios["status"] == "complete";
        replay["coverage"]["armScopedPortfolioEvidenceStatus"] =
            serde_json::json!(arm_portfolios["status"]);
        replay["coverage"]["armScopedPortfolioScopes"] =
            serde_json::json!(arm_portfolios["scopes"].as_array().map_or(0, Vec::len));
        replay["coverage"]["portfolioReturnEstimatesAvailable"] =
            serde_json::json!(portfolio_complete);
        replay["armScopedPortfolioEvidence"] = arm_portfolios;
        replay["rollingOrigin"] = crate::scout_replay::build_portfolio_rolling_origin_folds(
            &replay,
            &replay["armScopedPortfolioEvidence"],
            &crate::ScoutWalkForwardReplayConfig::default(),
        );
        replay["rollingOrigin"]["exactProfileSelections"] =
            crate::scout_replay::select_rolling_origin_candidate_families(&replay);
        let certificates = crate::scout_replay::build_rolling_origin_certificates(
            &replay,
            &replay["exactProfileSourceCoverage"],
            active_profiles,
        );
        replay["certificates"] = serde_json::json!(certificates);
        let exact_coverage_for_action = replay["exactProfileSourceCoverage"].clone();
        crate::scout_replay::refresh_structure_action_certificates(
            replay,
            &exact_coverage_for_action,
        );
        if replay["certificates"]
            .as_array()
            .is_some_and(|certificates| {
                certificates
                    .iter()
                    .any(|cert| cert["status"] == "validated")
            })
        {
            replay["selectionAvailable"] = serde_json::json!(true);
            replay["coverage"]["quantitativeEligibility"] =
                serde_json::json!("validated_source_backed_rolling_origin");
        }
        self.persist_scout_replay_run(replay).await?;
        Ok(())
    }

    async fn fetch_complete_replay_outcomes(
        &self,
        request_id: &str,
    ) -> anyhow::Result<ScoutCoordinatorRouteResult> {
        const PAGE_SIZE: u64 = 100;
        let mut page = 0_u64;
        let mut first_coverage = None;
        let mut source_lineage = None;
        let mut total_records = None;
        let mut rows = Vec::new();
        let mut malformed_records = 0_u64;
        let mut complete_pages = true;
        let mut consistent_snapshot = true;
        let mut page_count = 1_u64;
        loop {
            let result = self
                .route_worker_command(ScoutCoordinatorRouteCommand {
                    request_id: format!("{request_id}:page:{page}"),
                    strategy: None,
                    method: ScoutWorkerHttpMethod::Get,
                    path: format!("/replay/outcomes?page={page}&page_size={PAGE_SIZE}"),
                    payload: serde_json::Value::Null,
                })
                .await?;
            if !(200..300).contains(&result.status) {
                return Ok(result);
            }
            let coverage = &result.body["coverage"];
            if page == 0 {
                total_records = coverage["totalDurableRecords"].as_u64();
                source_lineage = coverage.get("sourceLineage").cloned();
                first_coverage = Some(coverage.clone());
                if let Some(total) = total_records {
                    page_count = total.div_ceil(PAGE_SIZE).max(1);
                }
            } else if total_records != coverage["totalDurableRecords"].as_u64()
                || source_lineage.as_ref() != coverage.get("sourceLineage")
            {
                consistent_snapshot = false;
            }
            complete_pages &= coverage["complete"].as_bool() == Some(true);
            malformed_records = malformed_records
                .saturating_add(coverage["malformedRecords"].as_u64().unwrap_or_default());
            rows.extend(
                result.body["outcomes"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            );
            if page + 1 >= page_count {
                break;
            }
            if page + 1 >= MAX_REPLAY_TOTAL_PAGES as u64 {
                complete_pages = false;
                break;
            }
            page += 1;
        }
        let mut coverage = first_coverage.unwrap_or_else(|| serde_json::json!({}));
        let source_records_complete = source_lineage
            .as_ref()
            .is_some_and(|lineage| lineage["archiveCoverageComplete"] == true);
        let counts_match = total_records.is_some_and(|total| total == rows.len() as u64)
            && source_lineage.as_ref().is_some_and(|lineage| {
                lineage["sourceRecordCount"].as_u64() == total_records
                    && lineage["sourceEventCount"].as_u64() == total_records
            });
        let complete = complete_pages
            && consistent_snapshot
            && source_records_complete
            && counts_match
            && malformed_records == 0;
        coverage["complete"] = serde_json::json!(complete);
        coverage["status"] = serde_json::json!(if complete { "complete" } else { "incomplete" });
        coverage["totalDurableRecords"] = serde_json::json!(total_records);
        coverage["returnedRecords"] = serde_json::json!(rows.len());
        coverage["page"] = serde_json::json!(0);
        coverage["pageSize"] = serde_json::json!(PAGE_SIZE);
        coverage["hasMore"] =
            serde_json::json!(!complete && rows.len() < total_records.unwrap_or_default() as usize);
        coverage["malformedRecords"] = serde_json::json!(malformed_records);
        coverage["sourceLineage"] = source_lineage.unwrap_or(serde_json::Value::Null);
        Ok(ScoutCoordinatorRouteResult {
            request_id: request_id.to_owned(),
            status: 200,
            body: serde_json::json!({
                "datasetVersion": 2,
                "source": "scout_records.outcomes",
                "ordering": "evaluated_timestamp_ms_asc_then_strategy_then_decision_id",
                "coverage": coverage,
                "outcomes": rows,
            }),
        })
    }

    async fn fetch_complete_replay_instances(
        &self,
        request_id: &str,
    ) -> anyhow::Result<serde_json::Value> {
        const PAGE_SIZE: u64 = 100;
        let mut instances = Vec::new();
        let mut worker_lineages = Vec::new();
        let mut malformed_records = 0_u64;
        let mut returned_records = 0_u64;
        let mut total_records = 0_u64;
        let mut complete = !self.worker_endpoints.is_empty();
        for strategy_name in self.worker_endpoints.keys() {
            let strategy = Strategy::from_name(strategy_name)
                .with_context(|| format!("unknown configured Scout strategy {strategy_name}"))?;
            let mut page = 0_u64;
            let mut lineage = None;
            let mut worker_total = None;
            let mut worker_rows = Vec::new();
            let mut worker_malformed = 0_u64;
            let mut worker_complete = true;
            loop {
                let result = self
                    .route_worker_command(ScoutCoordinatorRouteCommand {
                        request_id: format!("{request_id}:{}:page:{page}", strategy.as_str()),
                        strategy: Some(strategy),
                        method: ScoutWorkerHttpMethod::Get,
                        path: format!("/replay/instances?page={page}&page_size={PAGE_SIZE}"),
                        payload: serde_json::Value::Null,
                    })
                    .await?;
                if !(200..300).contains(&result.status) {
                    anyhow::bail!(
                        "Scout instance history failed for {} with status {}",
                        strategy.as_str(),
                        result.status
                    );
                }
                let coverage = &result.body["coverage"];
                if page == 0 {
                    worker_total = coverage["totalDurableRecords"].as_u64();
                    lineage = coverage.get("sourceLineage").cloned();
                } else if worker_total != coverage["totalDurableRecords"].as_u64()
                    || lineage.as_ref() != coverage.get("sourceLineage")
                {
                    worker_complete = false;
                }
                worker_malformed = worker_malformed
                    .saturating_add(coverage["malformedRecords"].as_u64().unwrap_or_default());
                worker_rows.extend(
                    result.body["instances"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default(),
                );
                let total = worker_total.unwrap_or_default();
                let page_count = total.div_ceil(PAGE_SIZE).max(1);
                worker_complete &= coverage["complete"] == true
                    && coverage["status"] == "complete"
                    && coverage["hasMore"].as_bool() == Some(page + 1 < page_count);
                if page + 1 >= page_count {
                    break;
                }
                if page + 1 >= MAX_REPLAY_TOTAL_PAGES as u64 {
                    worker_complete = false;
                    break;
                }
                page += 1;
            }
            let source_lineage = lineage.unwrap_or(serde_json::Value::Null);
            worker_complete &= worker_total.is_some_and(|total| total == worker_rows.len() as u64)
                && worker_malformed == 0
                && source_lineage["sourceRecordCount"].as_u64() == worker_total
                && source_lineage["sourceInsertCount"].as_u64() == worker_total
                && source_lineage["sourceDeletes"].as_u64() == Some(0)
                && source_lineage["archiveCoverageComplete"] == true;
            complete &= worker_complete;
            total_records = total_records.saturating_add(worker_total.unwrap_or_default());
            returned_records = returned_records.saturating_add(worker_rows.len() as u64);
            malformed_records = malformed_records.saturating_add(worker_malformed);
            for mut instance in worker_rows {
                let epoch = instance["source_epoch"].as_str().unwrap_or_default();
                let cursor = instance["source_cursor"].as_u64();
                if epoch.is_empty() || cursor.is_none() {
                    complete = false;
                    malformed_records = malformed_records.saturating_add(1);
                } else {
                    instance["source_event_id"] = serde_json::json!(format!(
                        "{}|{epoch}|{}",
                        strategy.as_str(),
                        cursor.unwrap()
                    ));
                }
                instances.push(instance);
            }
            worker_lineages.push(serde_json::json!({
                "strategy": strategy.as_str(),
                "sourceLineage": source_lineage,
            }));
        }
        instances.sort_by(|left, right| {
            left["source_epoch"]
                .as_str()
                .cmp(&right["source_epoch"].as_str())
                .then_with(|| {
                    left["source_cursor"]
                        .as_u64()
                        .cmp(&right["source_cursor"].as_u64())
                })
                .then_with(|| {
                    left["decision_id"]
                        .as_str()
                        .cmp(&right["decision_id"].as_str())
                })
        });
        let workers_complete = !worker_lineages.is_empty()
            && worker_lineages.iter().all(|worker| {
                let lineage = &worker["sourceLineage"];
                lineage["archiveCoverageComplete"] == true
                    && lineage["sourceRecordCount"].as_u64()
                        == lineage["sourceInsertCount"].as_u64()
                    && lineage["sourceDeletes"].as_u64() == Some(0)
                    && lineage["sourceEpoch"]
                        .as_str()
                        .is_some_and(|epoch| !epoch.trim().is_empty())
                    && lineage["sourceCursorStart"]
                        .as_u64()
                        .zip(lineage["sourceCursorEnd"].as_u64())
                        .is_some_and(|(start, end)| start <= end)
                    && lineage["sourceCursorSequenceComplete"] == true
            });
        let lineage_bytes = serde_json::to_vec(&worker_lineages).unwrap_or_default();
        let source_lineage = serde_json::json!({
            "schemaVersion": 1,
            "status": if workers_complete { "complete" } else { "partial" },
            "sourceEpoch": (!worker_lineages.is_empty()).then(|| format!("workers-sha256:{:x}", sha2::Sha256::digest(&lineage_bytes))),
            "sourceCursorStart": null,
            "sourceCursorEnd": null,
            "sourceEventCount": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceEventCount"].as_u64().unwrap_or_default()).sum::<u64>(),
            "sourceInsertCount": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceInsertCount"].as_u64().unwrap_or_default()).sum::<u64>(),
            "sourceRecordCount": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceRecordCount"].as_u64().unwrap_or_default()).sum::<u64>(),
            "sourceUpdates": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceUpdates"].as_u64().unwrap_or_default()).sum::<u64>(),
            "sourceDeletes": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceDeletes"].as_u64().unwrap_or_default()).sum::<u64>(),
            "archiveCoverageComplete": workers_complete,
            "archivedRecordsUnscanned": if workers_complete { serde_json::json!(0) } else { serde_json::Value::Null },
            "archivedRecordsUnavailable": if workers_complete { serde_json::json!(0) } else { serde_json::Value::Null },
            "historyStartAtMs": worker_lineages.iter().filter_map(|worker| worker["sourceLineage"]["historyStartAtMs"].as_u64()).max(),
            "workers": worker_lineages,
        });
        complete &= returned_records == total_records
            && malformed_records == 0
            && source_lineage["archiveCoverageComplete"] == true
            && source_lineage["sourceRecordCount"].as_u64() == Some(total_records)
            && source_lineage["sourceInsertCount"].as_u64() == Some(total_records)
            && source_lineage["sourceDeletes"].as_u64() == Some(0);
        Ok(serde_json::json!({
            "datasetVersion": 1,
            "source": "scout_records.scout_instances",
            "coverage": {
                "status": if complete { "complete" } else { "incomplete" },
                "complete": complete,
                "totalDurableRecords": total_records,
                "returnedRecords": returned_records,
                "malformedRecords": malformed_records,
                "sourceLineage": source_lineage,
            },
            "instances": instances,
        }))
    }

    pub(super) async fn persist_scout_replay_run(
        &self,
        replay: &serde_json::Value,
    ) -> anyhow::Result<()> {
        let Some(run_id) = replay["structureReplayId"]
            .as_str()
            .or_else(|| replay["runId"].as_str())
        else {
            anyhow::bail!("Scout replay response has no stable run ID");
        };
        let mut state = self.state.state.lock().await;
        let created_at_ms = crate::now_ms();
        if state.scout_replay_runs.contains_key(run_id) {
            let coverage_changed = {
                let existing = state.scout_replay_runs.get_mut(run_id).unwrap();
                let incoming_certificates = replay["certificates"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let existing_certificates = existing["certificates"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if !existing_certificates.is_empty()
                    && !incoming_certificates.is_empty()
                    && existing_certificates != incoming_certificates
                {
                    anyhow::bail!("immutable Scout certificate content changed for existing run");
                }
                let certificate_changed =
                    existing_certificates.is_empty() && !incoming_certificates.is_empty();
                if certificate_changed {
                    existing["certificates"] = serde_json::json!(incoming_certificates);
                }
                let incoming_structure_coverage = replay["structureCatalogueCoverage"].clone();
                let structure_coverage_changed = if existing["structureCatalogueCoverage"].is_null()
                    && !incoming_structure_coverage.is_null()
                {
                    existing["structureCatalogueCoverage"] = incoming_structure_coverage;
                    true
                } else if !incoming_structure_coverage.is_null()
                    && existing["structureCatalogueCoverage"] != incoming_structure_coverage
                {
                    anyhow::bail!("immutable Scout structure coverage changed for existing run");
                } else {
                    false
                };
                let incoming_structure_assessments = replay["structurePolicyAssessments"].clone();
                let structure_assessments_changed = if existing["structurePolicyAssessments"]
                    .is_null()
                    && incoming_structure_assessments.is_array()
                {
                    existing["structurePolicyAssessments"] = incoming_structure_assessments;
                    existing["structurePolicyAssessmentsTruncated"] =
                        replay["structurePolicyAssessmentsTruncated"].clone();
                    true
                } else if incoming_structure_assessments.is_array()
                    && existing["structurePolicyAssessments"] != incoming_structure_assessments
                {
                    anyhow::bail!("immutable Scout structure assessments changed for existing run");
                } else {
                    false
                };
                if existing["exactProfileSourceCoverage"] == replay["exactProfileSourceCoverage"] {
                    certificate_changed
                        || structure_coverage_changed
                        || structure_assessments_changed
                } else {
                    existing["exactProfileSourceCoverage"] =
                        replay["exactProfileSourceCoverage"].clone();
                    existing["coverageObservedAtMs"] = serde_json::json!(created_at_ms);
                    true
                }
            };
            if coverage_changed {
                crate::persist(&self.state.path, &state)
                    .map_err(|error| anyhow::anyhow!(error.1))?;
            }
            return Ok(());
        }
        state.scout_replay_runs.insert(
            run_id.to_owned(),
            serde_json::json!({
                "runId": run_id,
                "sourceScoutRunId": replay["sourceScoutRunId"],
                "structureActionEvidenceHash": replay["structureActionEvidenceHash"],
                "structureActionAssignmentCensus": replay["structureActionAssignmentCensus"],
                "datasetHash": replay["datasetHash"],
                "configVersion": replay["configVersion"],
                "configHash": replay["configHash"],
                "createdAtMs": created_at_ms,
                "coverageObservedAtMs": created_at_ms,
                "status": replay["status"],
                "coverage": replay["coverage"],
                "exactProfileSourceCoverage": replay["exactProfileSourceCoverage"],
                "dependenceAwareInference": replay["dependenceAwareInference"],
                "rollingOrigin": replay["rollingOrigin"],
                "certificates": replay["certificates"].as_array().cloned().unwrap_or_default(),
                "structureCatalogueCoverage": replay["structureCatalogueCoverage"],
                "structurePolicyAssessments": replay["structurePolicyAssessments"],
                "structurePolicyAssessmentsTruncated": replay["structurePolicyAssessmentsTruncated"],
            }),
        );
        const MAX_PERSISTED_SCOUT_REPLAY_RUNS: usize = 32;
        while state.scout_replay_runs.len() > MAX_PERSISTED_SCOUT_REPLAY_RUNS {
            let Some(oldest) = state
                .scout_replay_runs
                .iter()
                .min_by_key(|(_, run)| run["createdAtMs"].as_u64().unwrap_or_default())
                .map(|(run_id, _)| run_id.clone())
            else {
                break;
            };
            state.scout_replay_runs.remove(&oldest);
        }
        crate::persist(&self.state.path, &state).map_err(|error| anyhow::anyhow!(error.1))?;
        Ok(())
    }
}

fn replay_history_status(
    range_exhausted: bool,
    more_available: bool,
    archived_days_unscanned: usize,
    archived_days_unavailable: usize,
    hit_cap: bool,
    signals_scanned: usize,
) -> &'static str {
    if archived_days_unavailable > 0 {
        "unavailable"
    } else if hit_cap || archived_days_unscanned > 0 {
        "truncated"
    } else if more_available {
        "scanning"
    } else if range_exhausted && signals_scanned == 0 {
        "exhausted"
    } else if range_exhausted {
        "complete"
    } else {
        "incomplete"
    }
}

fn learning_route_allowed(path: &str, method: ScoutWorkerHttpMethod) -> bool {
    matches!(
        (method, path),
        (ScoutWorkerHttpMethod::Get, "/profiles")
            | (ScoutWorkerHttpMethod::Get, "/decision-funnel")
            | (ScoutWorkerHttpMethod::Get, "/decision-snapshot")
            | (ScoutWorkerHttpMethod::Get, "/summary")
            | (ScoutWorkerHttpMethod::Get, "/evidence-requests")
            | (ScoutWorkerHttpMethod::Get, "/evidence-gains")
            | (ScoutWorkerHttpMethod::Get, "/scout-feedback-ingress")
            | (ScoutWorkerHttpMethod::Get, "/scout-replay/paired-returns")
            | (ScoutWorkerHttpMethod::Get, "/scout-replay/runs")
            | (ScoutWorkerHttpMethod::Get, "/scout-replay/certificate")
            | (ScoutWorkerHttpMethod::Post, "/profiles")
            | (ScoutWorkerHttpMethod::Post, "/feedback")
            | (ScoutWorkerHttpMethod::Post, "/exit-timing")
            | (ScoutWorkerHttpMethod::Post, "/context-thresholds")
            | (ScoutWorkerHttpMethod::Post, "/execution-decision")
            | (ScoutWorkerHttpMethod::Post, "/execution-outcomes")
    )
}

fn worker_route_timeout(path: &str, default: Duration) -> Duration {
    if path.split('?').next() == Some("/scout-markout") {
        Duration::from_secs(30)
    } else {
        default
    }
}

fn route_strategy_names(command: &ScoutCoordinatorRouteCommand) -> Vec<String> {
    fn collect(value: &serde_json::Value, names: &mut std::collections::BTreeSet<String>) {
        match value {
            serde_json::Value::Object(object) => {
                for (key, value) in object {
                    if matches!(key.as_str(), "strategy" | "strategy_name") {
                        if let Some(name) = value.as_str() {
                            if Strategy::from_name(name).is_some() {
                                names.insert(name.to_owned());
                            }
                        }
                    }
                    collect(value, names);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    collect(value, names);
                }
            }
            _ => {}
        }
    }
    let mut names = std::collections::BTreeSet::new();
    collect(&command.payload, &mut names);
    if command.path == "/live-inputs" {
        return Strategy::live_strategies()
            .map(|strategy| strategy.as_str().to_owned())
            .collect();
    }
    if command.path == "/dated-carry-inputs" {
        return vec![Strategy::DatedCarry.as_str().to_owned()];
    }
    if command.path == "/variants" || command.path == "/variants/batch" {
        return Vec::new();
    }
    names.into_iter().collect()
}

fn replace_query_parameter(
    path: &str,
    first_key: &str,
    first_value: &str,
    second_key: &str,
    second_value: &str,
) -> String {
    let (base, query) = path.split_once('?').unwrap_or((path, ""));
    let mut parameters = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .collect::<BTreeMap<_, _>>();
    parameters.insert(first_key, first_value);
    parameters.insert(second_key, second_value);
    let query = parameters
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{query}")
}

fn aggregate_route_results(
    command: ScoutCoordinatorRouteCommand,
    results: Vec<ScoutWorkerRouteResult>,
) -> ScoutCoordinatorRouteResult {
    let path = command.path.split('?').next().unwrap_or(&command.path);
    if path == "/decision-funnel" {
        return aggregate_decision_funnel_route(command, results);
    }
    if path == "/outcomes" {
        let worker_timings = results
            .iter()
            .filter_map(|result| {
                let elapsed_ms = result.elapsed_ms?;
                Some(serde_json::json!({
                    "strategy": result.strategy.as_str(),
                    "elapsedMs": elapsed_ms,
                }))
            })
            .collect::<Vec<_>>();
        let target_workers = results.len();
        let failed_workers = results.iter().filter(|result| result.status >= 400).count();
        let responded_workers = target_workers.saturating_sub(failed_workers);
        let errors = results
            .iter()
            .filter(|result| result.status >= 400)
            .map(|result| {
                serde_json::json!({
                    "strategy": result.strategy.as_str(),
                    "status": result.status,
                    "error": result.body["error"].as_str().unwrap_or("Scout worker route failed"),
                })
            })
            .collect::<Vec<_>>();
        let successful = results
            .into_iter()
            .filter(|result| result.status < 400)
            .collect::<Vec<_>>();
        if successful.is_empty() {
            return ScoutCoordinatorRouteResult {
                request_id: command.request_id,
                status: 503,
                body: serde_json::json!({
                    "error": "No Scout workers returned outcomes",
                    "coverage": {
                        "complete": false,
                        "status": "incomplete",
                        "targetWorkers": target_workers,
                        "respondedWorkers": responded_workers,
                        "failedWorkers": failed_workers,
                    },
                    "workerTimings": worker_timings,
                    "workerErrors": errors,
                }),
            };
        }
        let mut aggregated = aggregate_route_results_without_replay_failures(command, successful);
        let complete = target_workers > 0 && failed_workers == 0;
        aggregated.body["coverage"] = serde_json::json!({
            "complete": complete,
            "status": if complete { "complete" } else { "incomplete" },
            "targetWorkers": target_workers,
            "respondedWorkers": responded_workers,
            "failedWorkers": failed_workers,
        });
        if !errors.is_empty() {
            aggregated.body["workerErrors"] = serde_json::Value::Array(errors);
        }
        aggregated.body["workerTimings"] = serde_json::Value::Array(worker_timings);
        return aggregated;
    }
    if matches!(
        path,
        "/replay/outcomes" | "/replay/searches" | "/replay/instances"
    ) {
        let errors = results
            .iter()
            .filter(|result| result.status >= 400)
            .map(|result| {
                serde_json::json!({
                    "strategy": result.strategy.as_str(),
                    "status": result.status,
                    "error": result.body["error"].as_str().unwrap_or("Scout worker route failed"),
                })
            })
            .collect::<Vec<_>>();
        let successful = results
            .into_iter()
            .filter(|result| result.status < 400)
            .collect::<Vec<_>>();
        if successful.is_empty() {
            return ScoutCoordinatorRouteResult {
                request_id: command.request_id,
                status: 503,
                body: serde_json::json!({"error": "No Scout workers returned replay history", "workerErrors": errors}),
            };
        }
        let mut aggregated = aggregate_route_results_without_replay_failures(command, successful);
        if !errors.is_empty() {
            aggregated.body["coverage"]["complete"] = serde_json::Value::Bool(false);
            aggregated.body["coverage"]["status"] = serde_json::json!("incomplete");
            aggregated.body["workerErrors"] = serde_json::Value::Array(errors);
        }
        return aggregated;
    }
    aggregate_route_results_without_replay_failures(command, results)
}

/// Preserve each worker's source-backed Scout funnel independently. Planner
/// candidate IDs and Scout decision IDs are worker-local and must not be
/// deduplicated or summed into a synthetic cross-worker funnel.
fn aggregate_decision_funnel_route(
    command: ScoutCoordinatorRouteCommand,
    results: Vec<ScoutWorkerRouteResult>,
) -> ScoutCoordinatorRouteResult {
    let requested_value = |key: &str| {
        command.path.split_once('?').and_then(|(_, query)| {
            query.split('&').find_map(|pair| {
                let (name, value) = pair.split_once('=')?;
                (name == key).then_some(value)
            })
        })
    };
    let mut by_strategy = serde_json::Map::new();
    let mut worker_errors = Vec::new();
    let mut incomplete_strategies = Vec::new();
    let mut responded_workers = 0usize;
    let target_workers = results.len();

    for result in results {
        let strategy = result.strategy.as_str().to_owned();
        let mut error_message = None;
        let mut incomplete_populations = Vec::new();
        let data = if result.status >= 400 {
            error_message = Some(
                result.body["error"]
                    .as_str()
                    .unwrap_or("Scout worker funnel request failed")
                    .to_owned(),
            );
            serde_json::Value::Null
        } else if !result.body["populations"].is_object() {
            error_message = Some("Scout worker returned no funnel populations".to_owned());
            serde_json::Value::Null
        } else {
            responded_workers += 1;
            for population in ["planner", "simulatedInstances", "evaluatedOutcomes"] {
                if result.body["populations"][population]["complete"].as_bool() != Some(true) {
                    incomplete_populations.push(population);
                }
            }
            if !incomplete_populations.is_empty() {
                incomplete_strategies.push(serde_json::json!({
                    "strategy": strategy,
                    "populations": incomplete_populations,
                }));
            }
            result.body
        };
        if let Some(error) = error_message {
            worker_errors.push(serde_json::json!({
                "strategy": strategy,
                "status": result.status,
                "error": error,
            }));
            by_strategy.insert(
                strategy,
                serde_json::json!({"status": result.status, "data": null, "error": error}),
            );
        } else {
            by_strategy.insert(
                strategy,
                serde_json::json!({"status": result.status, "data": data}),
            );
        }
    }

    let failed_workers = worker_errors.len();
    let incomplete_workers = incomplete_strategies.len();
    let complete = target_workers > 0
        && failed_workers == 0
        && incomplete_workers == 0
        && responded_workers == target_workers;
    let page = requested_value("page").and_then(|value| value.parse::<usize>().ok());
    let page_size = requested_value("page_size").and_then(|value| value.parse::<usize>().ok());
    let body = serde_json::json!({
        "datasetVersion": 1,
        "source": "learning.scout_decision_funnel_fanout",
        "requested": {
            "window": requested_value("window"),
            "groupBy": requested_value("group_by"),
            "detailSource": requested_value("detail_source"),
            "page": page,
            "pageSize": page_size,
        },
        "coverage": {
            "complete": complete,
            "targetWorkers": target_workers,
            "respondedWorkers": responded_workers,
            "failedWorkers": failed_workers,
            "incompleteWorkers": incomplete_workers,
            "incompleteStrategies": incomplete_strategies,
            "reason": if target_workers == 0 { Some("no_configured_workers") } else { None },
        },
        "byStrategy": by_strategy,
        "workerErrors": worker_errors,
    });
    ScoutCoordinatorRouteResult {
        request_id: command.request_id,
        status: 200,
        body,
    }
}

fn aggregate_route_results_without_replay_failures(
    command: ScoutCoordinatorRouteCommand,
    results: Vec<ScoutWorkerRouteResult>,
) -> ScoutCoordinatorRouteResult {
    if results.len() == 1 && command.path.split('?').next() != Some("/outcomes") {
        let result = results.into_iter().next().unwrap();
        return ScoutCoordinatorRouteResult {
            request_id: command.request_id,
            status: result.status,
            body: result.body,
        };
    }
    if let Some(error) = results.iter().find(|result| result.status >= 400) {
        return ScoutCoordinatorRouteResult {
            request_id: command.request_id,
            status: error.status,
            body: error.body.clone(),
        };
    }
    let path = command.path.split('?').next().unwrap_or(&command.path);
    let bodies = results
        .into_iter()
        .map(|result| (result.strategy.as_str().to_owned(), result.body))
        .collect::<BTreeMap<_, _>>();
    let body = match path {
        "/live-inputs" | "/daily-inputs" | "/dated-carry-inputs" | "/scout-markout" => {
            serde_json::Value::Null
        }
        "/live-candidates" => serde_json::Value::Array(
            bodies
                .values()
                .flat_map(|body| body.as_array().cloned().unwrap_or_default())
                .collect(),
        ),
        "/configuration" => {
            let mut configuration = bodies.values().next().cloned().unwrap_or_default();
            configuration["strategies"] = serde_json::json!(bodies.keys().collect::<Vec<_>>());
            configuration
        }
        "/outcomes" => aggregate_outcomes(&bodies, &command.path),
        "/replay/outcomes" => aggregate_replay_outcomes(&bodies),
        "/replay/searches" => aggregate_replay_searches(&bodies),
        "/replay/instances" => aggregate_replay_instances(&bodies),
        "/status" => aggregate_status(&bodies),
        _ => serde_json::json!({"by_strategy": bodies}),
    };
    ScoutCoordinatorRouteResult {
        request_id: command.request_id,
        status: 200,
        body,
    }
}

fn worker_route_uses_parallel_fanout(path: &str) -> bool {
    matches!(
        path,
        "/outcomes"
            | "/replay/outcomes"
            | "/replay/searches"
            | "/replay/instances"
            | "/decision-funnel"
            | "/status"
    )
}

#[derive(Clone)]
struct PersistedActualTradeLineage {
    profile_id: String,
    profile_version: u64,
    symbol: String,
    strategy: String,
    outcome: crate::LearningOutcome,
}

fn persisted_actual_trade_lineage(
    state: &crate::LearningState,
) -> Vec<PersistedActualTradeLineage> {
    state
        .variants
        .values()
        .flat_map(|registered| {
            registered.outcomes.iter().filter_map(|outcome| {
                let lineage = outcome.lineage.as_ref()?;
                let profile_version = lineage.profile_version.filter(|version| *version > 0)?;
                ((outcome.assignment_receipt.is_some()
                    || lineage.executable_arm_evidence.is_some())
                    && outcome.realized_pnl_usd.is_some())
                .then(|| PersistedActualTradeLineage {
                    profile_id: registered.profile.profile_id.clone(),
                    // The closed trade's immutable lineage is authoritative.
                    // A reconstructed/legacy registered profile can have no
                    // version even when the actual entry receipt does.
                    profile_version,
                    symbol: registered.profile.symbol.clone(),
                    strategy: registered.profile.strategy.clone(),
                    outcome: outcome.clone(),
                })
            })
        })
        .collect()
}

/// If Scouts have not yet emitted a markout replay for an assigned arm, the
/// exact reconciled AutoTrader trade pair is still a real Learning input.
/// Materialize one descriptive paired observation from the two persisted arm
/// outcomes so Learning can issue an explicit assessment (including a strict
/// rejection) without inventing markouts or allowing synthetic certification.
fn append_actual_scout_arm_pairs(
    replay: &mut serde_json::Value,
    actual_trades: &[PersistedActualTradeLineage],
    observed_now_ms: u64,
) {
    let mut grouped = BTreeMap::<
        (
            String,
            String,
            String,
            u64,
            String,
            String,
            String,
            String,
            String,
        ),
        (
            Vec<&PersistedActualTradeLineage>,
            Vec<&PersistedActualTradeLineage>,
        ),
    >::new();
    for row in actual_trades {
        if row.outcome.observed_at_ms > observed_now_ms {
            continue;
        }
        let Some(lineage) = row.outcome.lineage.as_ref() else {
            continue;
        };
        let (Some(evidence), Some(attribution), Some(source_event_id)) = (
            lineage.executable_arm_evidence.as_ref(),
            lineage.structure_attribution.as_ref(),
            lineage.source_event_id.as_deref(),
        ) else {
            continue;
        };
        let Some(assignment) = evidence
            .actual_fill_disposition
            .evidence
            .as_ref()
            .and_then(|value| value.get("scout_execution_assignment"))
        else {
            continue;
        };
        let (Some(source_insight_event_id), Some(action_sha256)) = (
            assignment["source_insight_event_id"].as_str(),
            assignment["paired_action_sha256"].as_str(),
        ) else {
            continue;
        };
        if !matches!(evidence.arm_role.as_str(), "baseline" | "candidate")
            || !evidence.is_source_lineage_complete()
            || attribution.catalogue_id != "REV-SFP"
            || attribution.opportunity_cluster_id != evidence.opportunity_cluster_id
            || lineage.profile_version != Some(row.profile_version)
            || assignment["comparison_id"] != evidence.comparison_id
            || assignment["opportunity_cluster_id"] != evidence.opportunity_cluster_id
            || assignment["profile_id"] != row.profile_id
            || assignment["profile_version"].as_u64() != Some(row.profile_version)
            || evidence.symbol != row.symbol
            || assignment["arm_id"] != evidence.arm_id
            || assignment["arm_role"] != evidence.arm_role
            || assignment["attribution"]["opportunity_cluster_id"]
                != evidence.opportunity_cluster_id
            || (evidence.arm_role == "candidate"
                && (assignment["action"]["kind"] != "structural"
                    || assignment["action"]["action_sha256"] != action_sha256))
            || (evidence.arm_role == "baseline" && assignment["action"]["kind"] != "baseline")
            || lineage
                .independent_reconciliation
                .as_ref()
                .is_none_or(|receipt| {
                    receipt.status
                        != strategy::IndependentClosedTradeReconciliationStatus::Reconciled
                })
        {
            continue;
        }
        let key = (
            evidence.comparison_id.clone(),
            evidence.opportunity_cluster_id.clone(),
            row.profile_id.clone(),
            row.profile_version,
            row.symbol.clone(),
            row.strategy.clone(),
            source_event_id.to_owned(),
            source_insight_event_id.to_owned(),
            action_sha256.to_owned(),
        );
        let arms = grouped.entry(key).or_default();
        match evidence.arm_role.as_str() {
            "baseline" => arms.0.push(row),
            "candidate" => arms.1.push(row),
            _ => {}
        }
    }

    if !replay["pairedObservations"].is_array() {
        replay["pairedObservations"] = serde_json::json!([]);
    }
    let pairs = replay["pairedObservations"]
        .as_array_mut()
        .expect("actual trade pair replay array initialized");
    for (
        (
            comparison_id,
            cluster_id,
            profile_id,
            profile_version,
            symbol,
            strategy_name,
            source_event_id,
            source_insight_event_id,
            action_sha256,
        ),
        (baseline, candidate),
    ) in grouped
    {
        if baseline.len() != 1 || candidate.len() != 1 {
            continue;
        }
        if pairs.iter().any(|pair| {
            let replay_action_hash = pair["paired_action_sha256"].as_str().or_else(|| {
                pair["candidate"]["cost_breakdown"]["executable_arm_evidence"]
                        ["actual_fill_disposition"]["evidence"]["scout_execution_assignment"]
                        ["paired_action_sha256"]
                        .as_str()
            });
            pair["comparison_id"].as_str() == Some(comparison_id.as_str())
                && pair["evidence_group_id"].as_str() == Some(cluster_id.as_str())
                && pair["symbol"].as_str() == Some(symbol.as_str())
                && replay_action_hash == Some(action_sha256.as_str())
                && pair["candidate"]["source_insight_event_id"].as_str()
                    == Some(source_insight_event_id.as_str())
                && pair["sourceEventIds"].as_array().is_some_and(|events| {
                    events
                        .iter()
                        .any(|event| event.as_str() == Some(source_event_id.as_str()))
                })
        }) {
            continue;
        }
        let baseline = baseline[0];
        let candidate = candidate[0];
        let baseline_lineage = baseline.outcome.lineage.as_ref().expect("grouped lineage");
        let candidate_lineage = candidate.outcome.lineage.as_ref().expect("grouped lineage");
        let baseline_evidence = baseline_lineage
            .executable_arm_evidence
            .as_ref()
            .expect("grouped arm evidence");
        let candidate_evidence = candidate_lineage
            .executable_arm_evidence
            .as_ref()
            .expect("grouped arm evidence");
        let baseline_assignment = baseline_evidence
            .actual_fill_disposition
            .evidence
            .as_ref()
            .and_then(|value| value.get("scout_execution_assignment"))
            .expect("grouped exact baseline assignment");
        let candidate_assignment = candidate_evidence
            .actual_fill_disposition
            .evidence
            .as_ref()
            .and_then(|value| value.get("scout_execution_assignment"))
            .expect("grouped exact candidate assignment");
        if baseline_assignment["paired_action_sha256"] != action_sha256
            || candidate_assignment["paired_action_sha256"] != action_sha256
            || baseline_assignment["source_insight_event_id"] != source_insight_event_id
            || candidate_assignment["source_insight_event_id"] != source_insight_event_id
            || baseline_assignment["action"]["kind"] != "baseline"
            || candidate_assignment["action"]["kind"] != "structural"
            || candidate_assignment["action"]["action_sha256"] != action_sha256
        {
            continue;
        }
        let attribution = candidate_lineage
            .structure_attribution
            .as_ref()
            .expect("grouped attribution");
        let synthetic = baseline_evidence.synthetic || candidate_evidence.synthetic;
        let cost_complete = baseline_evidence.is_source_lineage_complete()
            && candidate_evidence.is_source_lineage_complete()
            && baseline_lineage.independent_reconciliation.is_some()
            && candidate_lineage.independent_reconciliation.is_some();
        let arm_leg = |row: &PersistedActualTradeLineage,
                       lineage: &strategy::TradeOutcomeLineage,
                       evidence: &strategy::ExecutableAlternativeEvidence| {
            let certifiable = !synthetic && evidence.is_certification_eligible();
            serde_json::json!({
                "profile_id":row.profile_id,
                "profile_version":row.profile_version,
                "source_profile_id":row.profile_id,
                "source_profile_version":row.profile_version,
                "source_event_id":lineage.source_event_id,
                "strategy_source_event_id":lineage.source_event_id,
                "outcome_event_id":row.outcome.source_event_id,
                "source_insight_event_id":evidence.actual_fill_disposition.evidence.as_ref()
                    .and_then(|value|value.get("scout_execution_assignment"))
                    .and_then(|value|value.get("source_insight_event_id")),
                "opportunity_id":lineage.opportunity_id,
                "episode_id":lineage.episode_id,
                "trade_id":lineage.trade_id,
                "symbol":row.symbol,
                "strategy":row.strategy,
                "learning_context":row.outcome.learning_context,
                "signal_timestamp_ms":evidence.signal_timestamp_ms,
                "evaluated_timestamp_ms":evidence.evaluated_timestamp_ms,
                "net_return_percent":certifiable.then_some(row.outcome.net_return_percent),
                "actual_net_return_percent":certifiable.then_some(row.outcome.net_return_percent),
                "realized_pnl_usd":if certifiable { row.outcome.realized_pnl_usd } else { None },
                "structure_attribution":lineage.structure_attribution,
                "structure_policy_reference":lineage.structure_policy_reference,
                "structure_evidence_disposition":"actual_trade_outcome",
                "cost_breakdown":{
                    "includesAllExecutionCosts":cost_complete,
                    "executable_arm_evidence":evidence,
                    "actualIndependentReconciliation":lineage.independent_reconciliation,
                },
                "actualTradeEvidenceDisposition":if certifiable { "complete" } else { "unmatched_or_ineligible" },
            })
        };
        let evaluated_timestamp_ms = baseline_evidence
            .evaluated_timestamp_ms
            .max(candidate_evidence.evaluated_timestamp_ms);
        pairs.push(serde_json::json!({
            "pair_id":format!("{comparison_id}|{cluster_id}|{source_event_id}|{action_sha256}"),
            "comparison_id":comparison_id,
            "profile_id":profile_id,
            "profile_version":profile_version,
            "paired_action_sha256":action_sha256,
            "candidate_action":candidate_assignment["action"],
            "evidence_group_id":cluster_id,
            "sample_group_id":source_event_id,
            "signal_timestamp_ms":baseline_evidence.signal_timestamp_ms.min(candidate_evidence.signal_timestamp_ms),
            "evaluated_timestamp_ms":evaluated_timestamp_ms,
            "label_window_start_timestamp_ms":baseline_evidence.signal_timestamp_ms.min(candidate_evidence.signal_timestamp_ms),
            "label_window_end_timestamp_ms":evaluated_timestamp_ms,
            "label_window_status":"paired_actual_trade_outcomes",
            "utc_day":baseline_evidence.signal_timestamp_ms / 86_400_000,
            "symbol":symbol,
            "strategy":strategy_name,
            "market_regime":attribution.context.as_ref().and_then(|context| context.market_regime.clone()),
            "direction":attribution.context.as_ref().and_then(|context| context.direction.clone()),
            "exit_scenario":"actual_structural_arm_execution",
            "candidate_search_found":false,
            "sourceEventIds":[source_event_id],
            "baselineSourceEventId":source_event_id,
            "candidateSourceEventId":source_event_id,
            "sourceInsightEventIds":[source_insight_event_id],
            "structure_attribution":attribution,
            "structure_evidence_disposition":"actual_trade_outcome",
            "baseline":arm_leg(baseline, baseline_lineage, baseline_evidence),
            "candidate":arm_leg(candidate, candidate_lineage, candidate_evidence),
            "executablePathEvidence":{
                "baseline":{"status":"source_backed","evidence":baseline_evidence.quote_path_evidence},
                "candidate":{"status":"source_backed","evidence":candidate_evidence.quote_path_evidence},
                "comparisonEligible":!synthetic && baseline_evidence.is_certification_eligible() && candidate_evidence.is_certification_eligible()
            },
            "net_return_delta_percent":null,
            "cost_status":if cost_complete { "complete_for_both_arms" } else { "partial_for_both_arms" },
            "actual_execution_evidence_eligible":false
        }));
    }
}

/// Add the closed-trade arm receipts to the durable action-assignment census.
/// ExecutionOutcomeEvent rows carry terminal nonfills/abstentions; TradeOutcome
/// rows carry the exact reconciled fills and after-cost result. Synthetic
/// outcomes remain explicitly return-null in this census.
fn append_closed_trade_assignment_census(
    replay: &mut serde_json::Value,
    actual_trades: &[PersistedActualTradeLineage],
) {
    if !replay["structureActionAssignmentCensus"]["records"].is_array() {
        replay["structureActionAssignmentCensus"] = serde_json::json!({
            "schema_version":1,"status":"partial","census_complete":false,
            "record_count":0,"malformed_evidence_count":0,"truncated":false,"records":[]
        });
    }
    let records = replay["structureActionAssignmentCensus"]["records"]
        .as_array_mut()
        .expect("assignment census records initialized");
    let mut identity_incomplete = false;
    let mut malformed = 0_u64;
    for row in actual_trades {
        let Some(receipt) = row.outcome.assignment_receipt.as_ref() else {
            malformed = malformed.saturating_add(1);
            continue;
        };
        let assignment = &receipt.assignment;
        let identity_matches = receipt.schema_version == 1
            && receipt
                .request_id
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            && receipt
                .source_insight_event_id
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            && receipt.comparison_id.as_deref() == assignment["comparison_id"].as_str()
            && receipt.opportunity_cluster_id.as_deref()
                == assignment["opportunity_cluster_id"].as_str()
            && receipt.paired_action_sha256.as_deref()
                == assignment["paired_action_sha256"].as_str()
            && receipt.arm_id.as_deref() == assignment["arm_id"].as_str()
            && receipt.arm_role.as_deref() == assignment["arm_role"].as_str()
            && receipt.profile_id.as_deref() == assignment["profile_id"].as_str()
            && receipt.profile_version == assignment["profile_version"].as_u64()
            && receipt.symbol == row.symbol
            && receipt
                .strategy_source_event_id
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            && match (
                receipt.arm_role.as_deref(),
                assignment["action"]["kind"].as_str(),
            ) {
                (Some("baseline"), Some("baseline")) => true,
                (Some("candidate"), Some("structural" | "unsupported")) => {
                    receipt.paired_action_sha256.as_deref()
                        == assignment["action"]["action_sha256"].as_str()
                }
                _ => false,
            };
        let reconciled = receipt.reconciliation_status == "reconciled"
            && receipt
                .reconciliation_source
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            && receipt
                .evidence_epoch_id
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
            && receipt.fees_complete
            && receipt.execution_costs_complete;
        let certifiable = !receipt.synthetic
            && identity_matches
            && reconciled
            && receipt.net_return_percent.is_some()
            && receipt.realized_pnl_usd.is_some();
        let evidence_bytes = serde_json::to_vec(receipt).unwrap_or_default();
        use sha2::Digest;
        let receipt_hash = format!(
            "sha256:{:x}",
            <sha2::Sha256 as Digest>::digest(&evidence_bytes)
        );
        let key = format!(
            "{}|{}",
            receipt.request_id.as_deref().unwrap_or_default(),
            receipt.outcome_event_id
        );
        if records
            .iter()
            .any(|record| record["receipt_key"] == key && record["receipt_sha256"] == receipt_hash)
        {
            continue;
        }
        records.push(serde_json::json!({
            "event_kind":"closed_trade_outcome",
            "event_id":receipt.outcome_event_id,
            "observed_at_ms":receipt.observed_at_ms,
            "request_id":receipt.request_id,
            "source_strategy_event_id":receipt.strategy_source_event_id,
            "source_insight_event_id":receipt.source_insight_event_id,
            "opportunity_id":receipt.opportunity_id,
            "trade_id":receipt.trade_id,
            "symbol":receipt.symbol,
            "profile_id":receipt.profile_id,
            "profile_version":receipt.profile_version,
            "comparison_id":receipt.comparison_id,
            "opportunity_cluster_id":receipt.opportunity_cluster_id,
            "paired_action_sha256":receipt.paired_action_sha256,
            "arm_id":receipt.arm_id,
            "arm_role":receipt.arm_role,
            "reconciliation_status":receipt.reconciliation_status,
            "identity_status":if identity_matches { "exact" } else { "mismatched_or_incomplete" },
            "source_lineage_complete":receipt.source_lineage_complete,
            "synthetic":receipt.synthetic,
            "certification_eligible":certifiable,
            "net_return_percent":if certifiable { receipt.net_return_percent } else { None },
            "realized_pnl_usd":if certifiable { receipt.realized_pnl_usd } else { None },
            "assignment":assignment,
            "receipt_key":key,
            "receipt_sha256":receipt_hash,
        }));
        if !identity_matches {
            identity_incomplete = true;
        }
    }
    let record_count = records.len();
    if malformed > 0 {
        replay["structureActionAssignmentCensus"]["malformed_evidence_count"] =
            serde_json::json!(malformed);
        identity_incomplete = true;
    }
    if identity_incomplete {
        replay["structureActionAssignmentCensus"]["census_complete"] = serde_json::json!(false);
        replay["structureActionAssignmentCensus"]["status"] = serde_json::json!("partial");
    }
    replay["structureActionAssignmentCensus"]["record_count"] = serde_json::json!(record_count);
}

fn exact_structure_arm_identity(
    pair: &serde_json::Value,
    leg_name: &str,
    leg: &serde_json::Value,
) -> Option<(String, String, String, String)> {
    let comparison_id = pair["comparison_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())?;
    let attribution = leg["structure_attribution"].as_object()?;
    let cluster_id = attribution["opportunity_cluster_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())?;
    let raw_evidence = &leg["cost_breakdown"]["executable_arm_evidence"];
    let arm = raw_evidence
        .get("arm_id")
        .and_then(serde_json::Value::as_str)
        .or_else(|| attribution["context"]["scout_arm_evidence"]["arm_id"].as_str())
        .filter(|value| !value.trim().is_empty())?;
    let expected_role = raw_evidence
        .get("arm_role")
        .and_then(serde_json::Value::as_str)
        .or_else(|| attribution["context"]["scout_arm_evidence"]["arm_role"].as_str())
        .filter(|value| !value.trim().is_empty())?;
    let role_matches = match leg_name {
        "baseline" => expected_role == "baseline",
        "candidate" => matches!(expected_role, "candidate" | "variant" | "context"),
        _ => false,
    };
    role_matches.then(|| {
        (
            comparison_id.to_owned(),
            cluster_id.to_owned(),
            arm.to_owned(),
            expected_role.to_owned(),
        )
    })
}

fn reconciled_actual_trade_is_source_complete(
    row: &PersistedActualTradeLineage,
    evidence: &strategy::ExecutableAlternativeEvidence,
    observed_now_ms: u64,
) -> bool {
    use strategy::{
        IndependentClosedTradeReconciliationStatus as Status, ReconciledExecutionRole as Role,
    };

    let Some(lineage) = row.outcome.lineage.as_ref() else {
        return false;
    };
    let Some(receipt) = lineage.independent_reconciliation.as_ref() else {
        return false;
    };
    let nonempty = |value: &str| !value.trim().is_empty();
    if row.outcome.observed_at_ms == 0
        || row.outcome.observed_at_ms < evidence.evaluated_timestamp_ms
        || row.outcome.observed_at_ms > observed_now_ms
        || !row.outcome.net_return_percent.is_finite()
        || !row.outcome.realized_pnl_usd.is_some_and(f64::is_finite)
        || lineage.execution_mode.as_deref() != Some("paper")
        || lineage
            .entry_policy
            .as_deref()
            .is_none_or(|value| !nonempty(value))
        || lineage
            .source
            .as_deref()
            .is_none_or(|value| !nonempty(value))
        || lineage
            .profile_hash
            .as_deref()
            .is_none_or(|value| !nonempty(value))
        || lineage.profile_version != Some(row.profile_version)
        || row.profile_version == 0
        || !lineage.fees_complete
        || lineage
            .fee_currency
            .as_deref()
            .is_none_or(|value| !nonempty(value))
        || !matches!(
            evidence
                .actual_fill_disposition
                .evidence
                .as_ref()
                .and_then(|evidence| evidence["disposition"].as_str()),
            Some("filled" | "partially_filled")
        )
        || receipt.status != Status::Reconciled
        || receipt.schema_version != 1
        || receipt.source != "paper_exchange_settled_execution_exact_id_lookup"
        || !nonempty(&receipt.match_ledger_epoch)
        || !nonempty(&receipt.financial_evidence_epoch)
        || receipt.observed_max_cursor == 0
        || receipt.reconciled_at_ms < evidence.evaluated_timestamp_ms
        || receipt.reconciled_at_ms > row.outcome.observed_at_ms
        || receipt.canonical_trade_id != lineage.trade_id.as_deref().unwrap_or_default()
        || receipt.episode_id != lineage.episode_id.as_deref().unwrap_or_default()
        || receipt.opportunity_id != lineage.opportunity_id.as_deref().unwrap_or_default()
        || lineage
            .trade_id
            .as_deref()
            .is_none_or(|value| !nonempty(value))
        || lineage
            .episode_id
            .as_deref()
            .is_none_or(|value| !nonempty(value))
        || lineage
            .opportunity_id
            .as_deref()
            .is_none_or(|value| !nonempty(value))
        || receipt.entry_fill_ids != lineage.entry_fill_ids
        || receipt.exit_fill_ids != lineage.exit_fill_ids
        || receipt.entry_fill_ids.is_empty()
        || receipt.exit_fill_ids.is_empty()
        || receipt.entry_fill_ids.len() + receipt.exit_fill_ids.len() != receipt.fills.len()
        || receipt
            .entry_fill_ids
            .iter()
            .chain(&receipt.exit_fill_ids)
            .any(|id| !nonempty(id))
        || receipt
            .entry_fill_ids
            .iter()
            .any(|id| receipt.exit_fill_ids.contains(id))
    {
        return false;
    }

    let mut seen_fill_ids = BTreeSet::new();
    receipt.fills.iter().enumerate().all(|(index, fill)| {
        let (expected_role, expected_id) = if index < receipt.entry_fill_ids.len() {
            (Role::Entry, &receipt.entry_fill_ids[index])
        } else {
            let exit_index = index - receipt.entry_fill_ids.len();
            (Role::Exit, &receipt.exit_fill_ids[exit_index])
        };
        let close_enough = |left: f64, right: f64| {
            left.is_finite()
                && right.is_finite()
                && (left - right).abs() <= 1e-10 * left.abs().max(right.abs()).max(1.0)
        };
        fill.role == expected_role
            && &fill.pm_fill_id == expected_id
            && seen_fill_ids.insert(fill.pm_fill_id.as_str())
            && nonempty(&fill.pm_row_id)
            && nonempty(&fill.pm_order_id)
            && nonempty(&fill.pm_client_order_id)
            && nonempty(&fill.paper_exchange_execution_id)
            && nonempty(&fill.paper_exchange_order_id)
            && nonempty(&fill.paper_exchange_client_order_id)
            && nonempty(&fill.pm_symbol)
            && fill.pm_symbol == evidence.symbol
            && fill.paper_exchange_symbol == evidence.symbol
            && fill.pm_symbol == fill.paper_exchange_symbol
            && nonempty(&fill.pm_side)
            && fill.pm_side == fill.paper_exchange_side
            && fill.pm_fill_timestamp_ms > 0
            && fill.pm_fill_timestamp_ms <= receipt.reconciled_at_ms
            && fill.match_fill_cursor > 0
            && fill.settlement_local_cursor > 0
            && fill.settlement_provider_cursor > 0
            && fill.fee_schedule_provider_cursor > 0
            && fill.fee_schedule_local_cursor > 0
            && nonempty(&fill.settlement_source_epoch)
            && nonempty(&fill.settlement_source_system)
            && nonempty(&fill.settlement_source_record_id)
            && nonempty(&fill.settlement_source_event_id)
            && nonempty(&fill.fee_schedule_id)
            && nonempty(&fill.fee_schedule_version)
            && nonempty(&fill.fee_order_class)
            && nonempty(&fill.fee_schedule_source_system)
            && nonempty(&fill.fee_schedule_source_epoch)
            && nonempty(&fill.fee_schedule_source_record_id)
            && nonempty(&fill.fee_schedule_source_event_id)
            && fill.settlement_source_timestamp_utc_ms > 0
            && fill.fee_schedule_timestamp_utc_ms > 0
            && fill.fee_schedule_effective_at_ms <= fill.pm_fill_timestamp_ms
            && close_enough(fill.pm_quantity, fill.paper_exchange_quantity)
            && close_enough(fill.pm_execution_price, fill.paper_exchange_execution_price)
            && close_enough(fill.pm_fee_amount, fill.paper_exchange_fee_amount)
            && fill.pm_quantity.is_finite()
            && fill.pm_quantity > 0.0
            && fill.pm_execution_price.is_finite()
            && fill.pm_execution_price > 0.0
            && fill.pm_fee_amount.is_finite()
            && fill.pm_fee_amount >= 0.0
            && fill.pm_fee_currency == lineage.fee_currency.as_deref().unwrap_or_default()
            && fill.paper_exchange_fee_currency == fill.pm_fee_currency
            && fill.settlement_event.is_object()
            && fill.fee_schedule_event.is_object()
    })
}

async fn attach_actual_trade_candle_excursions(replay: &mut serde_json::Value) {
    let Some(pairs) = replay["pairedObservations"].as_array_mut() else {
        return;
    };
    for pair in pairs {
        let symbol = pair["symbol"].as_str().unwrap_or_default().to_owned();
        let direction = match pair["direction"].as_str() {
            Some("long") => 1.0,
            Some("short") => -1.0,
            _ => continue,
        };
        for arm in ["baseline", "candidate"] {
            let leg = &mut pair[arm];
            let execution = &leg["cost_breakdown"]["executable_arm_evidence"];
            let entry = &execution["entry_quote"];
            let exit = &execution["exit_quote"];
            let (Some(start_ms), Some(end_ms)) = (
                entry["timestamp_ms"].as_u64(),
                exit["timestamp_ms"].as_u64(),
            ) else {
                continue;
            };
            let entry_price = if direction > 0.0 {
                entry["ask"].as_f64()
            } else {
                entry["bid"].as_f64()
            };
            let Some(entry_price) = entry_price else {
                continue;
            };
            if symbol.is_empty() || start_ms >= end_ms {
                continue;
            }
            let Ok(series) = crate::market_history::candles(&symbol, start_ms, end_ms).await else {
                continue;
            };
            let evidence = crate::market_history::summarize(&series, entry_price, direction);
            if let (Some(mfe), Some(mae)) = (
                evidence["gross_mfe_percent"].as_f64(),
                evidence["gross_mae_percent"].as_f64(),
            ) {
                leg["actualMfeMaeEvidence"] = serde_json::json!({
                    "source":"okx_historical_candles",
                    "gross_mfe_percent":mfe,
                    "gross_mae_percent":mae,
                    "uncertainty":evidence["uncertainty"],
                    "coverage_complete":series.coverage_complete,
                    "candle_count":series.candles.len(),
                });
            }
            leg["cost_breakdown"]["candle_history_evidence"] = evidence;
            let quote_currency = leg["cost_breakdown"]["feeCurrency"]
                .as_str()
                .unwrap_or_default();
            if quote_currency == "USD" {
                leg["cost_breakdown"]["quote_currency_fx_candle_evidence"] =
                    serde_json::json!({"status":"not_required","currency":"USD"});
            } else if !quote_currency.is_empty() {
                if let Ok(fx_series) = crate::market_history::candles(
                    &format!("{quote_currency}-USD"),
                    start_ms,
                    end_ms,
                )
                .await
                {
                    leg["cost_breakdown"]["quote_currency_fx_candle_evidence"] =
                        crate::market_history::summarize(&fx_series, 1.0, 1.0);
                }
            }
            leg["cost_breakdown"]["costModel"] =
                serde_json::json!("paper_exchange_spot_taker_candle_mark_v1");
        }
    }
}

async fn attach_candle_evidence_to_scout_outcomes(outcomes: &mut serde_json::Value) {
    let Some(rows) = outcomes["outcomes"].as_array_mut() else {
        return;
    };
    for row in rows {
        let Some(symbol) = row["symbol"].as_str().map(str::to_owned) else {
            continue;
        };
        let direction = match row["direction"].as_str() {
            Some("long") => 1.0,
            Some("short") => -1.0,
            _ => match row["direction"].as_f64() {
                Some(value) if value.is_finite() && value != 0.0 => value.signum(),
                _ => continue,
            },
        };
        let cost = &mut row["cost_breakdown"];
        let mut modeled_net_return = None;
        let execution = cost["executable_arm_evidence"].clone();
        let entry = execution["entry_quote"].clone();
        let exit = execution["exit_quote"].clone();
        let (Some(start_ms), Some(end_ms)) = (
            entry["timestamp_ms"].as_u64(),
            exit["timestamp_ms"].as_u64(),
        ) else {
            continue;
        };
        let entry_price = if direction > 0.0 {
            entry["ask"].as_f64()
        } else {
            entry["bid"].as_f64()
        };
        let Some(entry_price) = entry_price else {
            continue;
        };
        if start_ms >= end_ms {
            continue;
        }
        let Ok(series) = crate::market_history::candles(&symbol, start_ms, end_ms).await else {
            continue;
        };
        cost["candle_history_evidence"] =
            crate::market_history::summarize(&series, entry_price, direction);
        cost["_transient_entry_timestamp_ms"] = serde_json::json!(start_ms);
        cost["_transient_exit_timestamp_ms"] = serde_json::json!(end_ms);
        cost["_transient_entry_price"] = serde_json::json!(entry_price);
        cost["_transient_exit_price"] = serde_json::json!(if direction > 0.0 {
            exit["bid"].as_f64()
        } else {
            exit["ask"].as_f64()
        });
        cost["_transient_entry_quote_source_id"] = entry["source_record_id"].clone();
        cost["_transient_exit_quote_source_id"] = exit["source_record_id"].clone();
        cost["_transient_market_candles"] = serde_json::Value::Array(
            series
                .candles
                .iter()
                .map(|candle| {
                    serde_json::json!({
                        "timestamp_ms":candle.timestamp_ms,
                        "close":candle.close,
                    })
                })
                .collect(),
        );
        cost["_transient_market_interval_ms"] = serde_json::json!(series.interval_ms);
        let quote_currency = cost["feeCurrency"].as_str().unwrap_or_default();
        let fx_rates = if quote_currency == "USD" {
            cost["quote_currency_fx_candle_evidence"] =
                serde_json::json!({"status":"not_required","currency":"USD"});
            Some((1.0, 1.0))
        } else if !quote_currency.is_empty() {
            match crate::market_history::candles(&format!("{quote_currency}-USD"), start_ms, end_ms)
                .await
            {
                Ok(fx_series) => {
                    cost["quote_currency_fx_candle_evidence"] =
                        crate::market_history::summarize(&fx_series, 1.0, 1.0);
                    let fx_close_at = |at_ms: u64| {
                        fx_series
                            .candles
                            .iter()
                            .filter(|candle| {
                                candle
                                    .timestamp_ms
                                    .checked_add(fx_series.interval_ms)
                                    .is_some_and(|close_at| close_at <= at_ms)
                            })
                            .max_by_key(|candle| candle.timestamp_ms)
                            .map(|candle| candle.close)
                    };
                    let entry_fx = fx_close_at(start_ms);
                    let exit_fx = fx_close_at(end_ms);
                    cost["_transient_entry_fx"] = serde_json::json!(entry_fx);
                    cost["_transient_exit_fx"] = serde_json::json!(exit_fx);
                    cost["_transient_fx_candles"] = serde_json::Value::Array(
                        fx_series
                            .candles
                            .iter()
                            .map(|candle| {
                                serde_json::json!({
                                    "timestamp_ms":candle.timestamp_ms,
                                    "close":candle.close,
                                })
                            })
                            .collect(),
                    );
                    cost["_transient_fx_interval_ms"] = serde_json::json!(fx_series.interval_ms);
                    entry_fx.zip(exit_fx)
                }
                Err(_) => None,
            }
        } else {
            None
        };
        if let (Some((entry_fx, exit_fx)), Some(exit_price)) =
            (fx_rates, cost["_transient_exit_price"].as_f64())
        {
            let entry_notional = entry_price * entry_fx;
            let exit_notional = exit_price * exit_fx;
            let gross = (exit_notional / entry_notional - 1.0) * direction * 100.0;
            let entry_fee = cost["entryFeeScheduleEvidence"]["schedule"]["taker_rate"]
                .as_f64()
                .map(|rate| rate * 100.0);
            let exit_fee = cost["exitFeeScheduleEvidence"]["schedule"]["taker_rate"]
                .as_f64()
                .map(|rate| rate * exit_notional / entry_notional * 100.0);
            if let (Some(entry_fee), Some(exit_fee)) = (entry_fee, exit_fee) {
                let net = gross - entry_fee - exit_fee;
                if gross.is_finite() && net.is_finite() {
                    cost["grossReturnPercent"] = serde_json::json!(gross);
                    cost["entryFeePercent"] = serde_json::json!(entry_fee);
                    cost["exitFeePercent"] = serde_json::json!(exit_fee);
                    cost["modeledNetReturnPercent"] = serde_json::json!(net);
                    modeled_net_return = Some(net);
                }
            }
        }
        cost["costModel"] = serde_json::json!("paper_exchange_spot_taker_candle_mark_v1");
        if let Some(net) = modeled_net_return {
            row["net_return_percent"] = serde_json::json!(net);
        }
    }
}

fn strip_historical_paths_from_learning_replay(value: &mut serde_json::Value) {
    const PATH_FIELDS: &[&str] = &[
        "price_path",
        "pre_exit_price_path",
        "price_path_evidence",
        "pre_exit_price_path_evidence",
        "sourceQuotePathEvidence",
        "scoutPathEvidence",
        "quote_path_evidence",
        "quotePathEvidence",
        "quoteCurrencyFxEvidence",
        "fx_path",
    ];
    match value {
        serde_json::Value::Object(object) => {
            for field in PATH_FIELDS {
                object.remove(*field);
            }
            object.retain(|key, _| !key.starts_with("_transient_"));
            for nested in object.values_mut() {
                strip_historical_paths_from_learning_replay(nested);
            }
        }
        serde_json::Value::Array(items) => {
            for nested in items {
                strip_historical_paths_from_learning_replay(nested);
            }
        }
        _ => {}
    }
}

fn join_actual_trade_lineage_to_scout_replay(
    replay: &mut serde_json::Value,
    actual_trades: &[PersistedActualTradeLineage],
    observed_now_ms: u64,
) {
    append_actual_scout_arm_pairs(replay, actual_trades, observed_now_ms);
    let Some(pairs) = replay["pairedObservations"].as_array_mut() else {
        return;
    };
    for pair in pairs {
        let mut leg_joined = BTreeMap::<String, bool>::new();
        for leg_name in ["baseline", "candidate"] {
            let leg = &pair[leg_name];
            let Some((comparison_id, cluster_id, arm_id, arm_role)) =
                exact_structure_arm_identity(pair, leg_name, leg)
            else {
                leg_joined.insert(leg_name.to_owned(), false);
                continue;
            };
            let (
                Some(profile_id),
                Some(profile_version),
                Some(symbol),
                Some(strategy_name),
                Some(opportunity_id),
            ) = (
                leg["profile_id"].as_str(),
                leg["profile_version"].as_u64(),
                pair["symbol"].as_str(),
                pair["strategy"].as_str(),
                leg["opportunity_id"].as_str(),
            )
            else {
                leg_joined.insert(leg_name.to_owned(), false);
                continue;
            };
            let expected_strategy_source_event_id = leg["strategy_source_event_id"]
                .as_str()
                .filter(|value| !value.trim().is_empty());
            let expected_insight_source_event_id = leg["source_insight_event_id"]
                .as_str()
                .filter(|value| !value.trim().is_empty());
            let matches = actual_trades
                .iter()
                .filter_map(|row| {
                    if row.profile_id != profile_id
                        || row.profile_version != profile_version
                        || row.symbol != symbol
                        || row.strategy != strategy_name
                    {
                        return None;
                    }
                    let lineage = row.outcome.lineage.as_ref()?;
                    let evidence = lineage.executable_arm_evidence.as_ref()?;
                    let attribution = lineage.structure_attribution.as_ref()?;
                    if evidence.symbol != symbol
                        || evidence.opportunity_cluster_id != cluster_id
                        || evidence.comparison_id != comparison_id
                        || evidence.arm_id != arm_id
                        || evidence.arm_role != arm_role
                        || attribution.opportunity_cluster_id != cluster_id
                        || lineage.profile_version != Some(profile_version)
                        || expected_strategy_source_event_id.is_none_or(|source_event_id| {
                            lineage.source_event_id.as_deref() != Some(source_event_id)
                        })
                        || expected_insight_source_event_id.is_none_or(|insight_event_id| {
                            evidence
                                .actual_fill_disposition
                                .evidence
                                .as_ref()
                                .and_then(|slot| slot.get("scout_execution_assignment"))
                                .and_then(|assignment| assignment.get("source_insight_event_id"))
                                .and_then(serde_json::Value::as_str)
                                != Some(insight_event_id)
                        })
                        || lineage.opportunity_id.as_deref() != Some(opportunity_id)
                        || row
                            .outcome
                            .source_event_id
                            .as_deref()
                            .is_none_or(str::is_empty)
                        || row.outcome.observed_at_ms > observed_now_ms
                        || !evidence.is_certification_eligible()
                        || !reconciled_actual_trade_is_source_complete(
                            row,
                            evidence,
                            observed_now_ms,
                        )
                    {
                        return None;
                    }
                    Some(row)
                })
                .collect::<Vec<_>>();
            if matches.len() != 1 {
                if let Some(leg) = pair.get_mut(leg_name) {
                    leg["actualTradeEvidenceDisposition"] =
                        serde_json::json!(if matches.is_empty() {
                            "unmatched_or_ineligible"
                        } else {
                            "ambiguous"
                        });
                }
                leg_joined.insert(leg_name.to_owned(), false);
                continue;
            }
            let row = matches[0];
            let lineage = row.outcome.lineage.as_ref().expect("matched lineage");
            let evidence = lineage
                .executable_arm_evidence
                .as_ref()
                .expect("matched executable evidence");
            let leg = &mut pair[leg_name];
            if leg["actualTradeEvidenceDisposition"] != "complete" {
                leg["scout_markout_net_return_percent"] = leg["net_return_percent"].clone();
            }
            leg["trade_id"] = serde_json::json!(lineage.trade_id);
            leg["opportunity_id"] = serde_json::json!(lineage.opportunity_id);
            leg["source_event_id"] = serde_json::json!(row.outcome.source_event_id);
            leg["profile_id"] = serde_json::json!(row.profile_id);
            leg["profile_version"] = serde_json::json!(row.profile_version);
            leg["actual_net_return_percent"] = serde_json::json!(row.outcome.net_return_percent);
            leg["actual_realized_pnl_usd"] = serde_json::json!(row.outcome.realized_pnl_usd);
            leg["actualTradeEvidenceDisposition"] = serde_json::json!("complete");
            leg["cost_breakdown"]["executable_arm_evidence"] =
                serde_json::to_value(evidence).unwrap_or(serde_json::Value::Null);
            leg["cost_breakdown"]["includesAllExecutionCosts"] = serde_json::json!(true);
            leg["cost_breakdown"]["actualIndependentReconciliation"] =
                serde_json::to_value(&lineage.independent_reconciliation)
                    .unwrap_or(serde_json::Value::Null);
            leg_joined.insert(leg_name.to_owned(), true);
        }
        let both_actual =
            leg_joined.get("baseline") == Some(&true) && leg_joined.get("candidate") == Some(&true);
        pair["actual_execution_evidence_eligible"] = serde_json::json!(both_actual);
        pair["actualTradePairStatus"] = serde_json::json!(if both_actual {
            "complete_actual_execution_pair"
        } else {
            "incomplete_actual_execution_pair"
        });
        if both_actual {
            let baseline_return = pair["baseline"]["actual_net_return_percent"].as_f64();
            let candidate_return = pair["candidate"]["actual_net_return_percent"].as_f64();
            if let (Some(baseline_return), Some(candidate_return)) =
                (baseline_return, candidate_return)
            {
                pair["baseline"]["net_return_percent"] = serde_json::json!(baseline_return);
                pair["candidate"]["net_return_percent"] = serde_json::json!(candidate_return);
                pair["net_return_delta_percent"] =
                    serde_json::json!(candidate_return - baseline_return);
                pair["cost_status"] = serde_json::json!("complete_for_both_arms");
            }
        }
    }
}

fn aggregate_replay_outcomes(bodies: &BTreeMap<String, serde_json::Value>) -> serde_json::Value {
    let mut outcomes = Vec::new();
    let mut total_durable_records = 0_u64;
    let mut returned_records = 0_u64;
    let mut malformed_records = 0_u64;
    let mut runtime_hydration_limit = 0_u64;
    let mut completed_before_origin_records = 0_u64;
    let mut at_or_after_origin_records = 0_u64;
    let mut missing_regime_records = 0_u64;
    let mut fee_rate_and_net_return_reported_records = 0_u64;
    let mut explicit_cost_breakdown_records = 0_u64;
    let mut explicit_cost_breakdown = true;
    let mut open_scout_instances = 0_u64;
    let mut expired_instances_without_outcome = 0_u64;
    let mut has_instance_coverage = false;
    let mut origin_at_ms = None;
    let mut origin_was_requested = false;
    let mut complete = true;
    let mut has_more = false;
    let mut page = 0_u64;
    let mut page_size = 0_u64;
    let mut first_timestamp_ms: Option<u64> = None;
    let mut last_timestamp_ms: Option<u64> = None;
    let mut worker_source_lineages = Vec::with_capacity(bodies.len());
    for (strategy, body) in bodies {
        let coverage = &body["coverage"];
        if coverage["sourceLineage"].is_object() {
            worker_source_lineages.push(serde_json::json!({
                "strategy": strategy,
                "sourceLineage": coverage["sourceLineage"],
            }));
        }
        total_durable_records += coverage["totalDurableRecords"].as_u64().unwrap_or_default();
        returned_records += coverage["returnedRecords"].as_u64().unwrap_or_default();
        malformed_records += coverage["malformedRecords"].as_u64().unwrap_or_default();
        runtime_hydration_limit = runtime_hydration_limit.max(
            coverage["runtimeHydrationLimit"]
                .as_u64()
                .unwrap_or_default(),
        );
        origin_was_requested |= coverage["originAtMs"].is_u64();
        origin_at_ms = origin_at_ms.or_else(|| coverage["originAtMs"].as_u64());
        completed_before_origin_records += coverage["completedBeforeOriginRecords"]
            .as_u64()
            .unwrap_or_default();
        at_or_after_origin_records += coverage["atOrAfterOriginRecords"]
            .as_u64()
            .unwrap_or_default();
        missing_regime_records += coverage["missingRegimeRecords"]
            .as_u64()
            .unwrap_or_default();
        fee_rate_and_net_return_reported_records += coverage["feeRateAndNetReturnReportedRecords"]
            .as_u64()
            .unwrap_or_default();
        explicit_cost_breakdown_records += coverage["explicitCostBreakdownRecords"]
            .as_u64()
            .unwrap_or_default();
        explicit_cost_breakdown &= coverage["explicitCostBreakdown"].as_bool().unwrap_or(false);
        if let Some(count) = coverage["openScoutInstances"].as_u64() {
            open_scout_instances += count;
            has_instance_coverage = true;
        }
        if let Some(count) = coverage["expiredInstancesWithoutOutcome"].as_u64() {
            expired_instances_without_outcome += count;
            has_instance_coverage = true;
        }
        complete &= coverage["complete"].as_bool().unwrap_or(false);
        has_more |= coverage["hasMore"].as_bool().unwrap_or(false);
        page = coverage["page"].as_u64().unwrap_or(page);
        page_size = coverage["pageSize"].as_u64().unwrap_or(page_size);
        if let Some(timestamp) = coverage["firstEvaluatedTimestampMs"].as_u64() {
            first_timestamp_ms =
                Some(first_timestamp_ms.map_or(timestamp, |value| value.min(timestamp)));
        }
        if let Some(timestamp) = coverage["lastEvaluatedTimestampMs"].as_u64() {
            last_timestamp_ms =
                Some(last_timestamp_ms.map_or(timestamp, |value| value.max(timestamp)));
        }
        if let Some(rows) = body["outcomes"].as_array() {
            outcomes.extend(rows.iter().cloned().map(|mut row| {
                if let Some(timestamp) = row["evaluated_timestamp_ms"].as_u64() {
                    first_timestamp_ms =
                        Some(first_timestamp_ms.map_or(timestamp, |value| value.min(timestamp)));
                    last_timestamp_ms =
                        Some(last_timestamp_ms.map_or(timestamp, |value| value.max(timestamp)));
                }
                if let Some(outcome_id) = row["outcome_id"].as_str() {
                    row["outcome_id"] = serde_json::json!(format!("{strategy}|{outcome_id}"));
                }
                if let (Some(epoch), Some(cursor)) = (
                    coverage["sourceLineage"]["sourceEpoch"].as_str(),
                    row["source_cursor"].as_u64(),
                ) {
                    row["source_event_id"] =
                        serde_json::json!(format!("{strategy}|{epoch}|{cursor}"));
                }
                (strategy, row)
            }));
        }
    }
    outcomes.sort_by(|(left_strategy, left), (right_strategy, right)| {
        left["evaluated_timestamp_ms"]
            .as_u64()
            .unwrap_or_default()
            .cmp(&right["evaluated_timestamp_ms"].as_u64().unwrap_or_default())
            .then_with(|| left_strategy.cmp(right_strategy))
            .then_with(|| {
                left["decision_id"]
                    .as_str()
                    .unwrap_or_default()
                    .cmp(right["decision_id"].as_str().unwrap_or_default())
            })
    });
    let outcomes = outcomes
        .into_iter()
        .map(|(_, outcome)| outcome)
        .collect::<Vec<_>>();
    let mut coverage = serde_json::json!({
        "status": if complete { "complete" } else { "incomplete" },
        "complete": complete,
        "totalDurableRecords": total_durable_records,
        "returnedRecords": returned_records,
        "page": page,
        "pageSize": page_size,
        "hasMore": has_more,
        "malformedRecords": malformed_records,
        "firstEvaluatedTimestampMs": first_timestamp_ms,
        "lastEvaluatedTimestampMs": last_timestamp_ms,
        "runtimeHydrationLimit": runtime_hydration_limit,
        "originAtMs": if origin_was_requested { serde_json::json!(origin_at_ms) } else { serde_json::Value::Null },
        "completedBeforeOriginRecords": if origin_was_requested { serde_json::json!(completed_before_origin_records) } else { serde_json::Value::Null },
        "atOrAfterOriginRecords": if origin_was_requested { serde_json::json!(at_or_after_origin_records) } else { serde_json::Value::Null },
        "missingRegimeRecords": missing_regime_records,
        "feeRateAndNetReturnReportedRecords": fee_rate_and_net_return_reported_records,
        "explicitCostBreakdownRecords": explicit_cost_breakdown_records,
        "explicitCostBreakdown": explicit_cost_breakdown,
    });
    if has_instance_coverage {
        coverage["openScoutInstances"] = serde_json::json!(open_scout_instances);
        coverage["expiredInstancesWithoutOutcome"] =
            serde_json::json!(expired_instances_without_outcome);
    }
    coverage["sourceLineage"] = aggregate_source_lineage(worker_source_lineages);
    serde_json::json!({
        "datasetVersion": 2,
        "source": "scout_records.outcomes",
        "ordering": "evaluated_timestamp_ms_asc_then_strategy_then_decision_id",
        "coverage": coverage,
        "outcomes": outcomes,
    })
}

fn aggregate_replay_searches(bodies: &BTreeMap<String, serde_json::Value>) -> serde_json::Value {
    let mut searches = Vec::new();
    let mut total_durable_records = 0_u64;
    let mut returned_records = 0_u64;
    let mut malformed_records = 0_u64;
    let mut runtime_cache_limit = 0_u64;
    let mut complete = true;
    let mut worker_source_lineages = Vec::with_capacity(bodies.len());
    for (strategy, body) in bodies {
        let coverage = &body["coverage"];
        if coverage["sourceLineage"].is_object() {
            worker_source_lineages.push(serde_json::json!({
                "strategy": strategy,
                "sourceLineage": coverage["sourceLineage"],
            }));
        }
        total_durable_records += coverage["totalDurableRecords"].as_u64().unwrap_or_default();
        returned_records += coverage["returnedRecords"].as_u64().unwrap_or_default();
        malformed_records += coverage["malformedRecords"].as_u64().unwrap_or_default();
        runtime_cache_limit =
            runtime_cache_limit.max(coverage["runtimeCacheLimit"].as_u64().unwrap_or_default());
        complete &= coverage["complete"].as_bool().unwrap_or(false);
        if let Some(rows) = body["searches"].as_array() {
            searches.extend(rows.iter().cloned().map(|mut row| {
                if let Some(search_id) = row["search_id"].as_str() {
                    row["search_id"] = serde_json::json!(format!("{strategy}|{search_id}"));
                }
                if let (Some(epoch), Some(cursor)) = (
                    coverage["sourceLineage"]["sourceEpoch"].as_str(),
                    row["source_cursor"].as_u64(),
                ) {
                    row["source_event_id"] =
                        serde_json::json!(format!("{strategy}|{epoch}|{cursor}"));
                }
                (strategy, row)
            }));
        }
    }
    searches.sort_by(|(left_strategy, left), (right_strategy, right)| {
        left["as_of_timestamp_ms"]
            .as_u64()
            .unwrap_or_default()
            .cmp(&right["as_of_timestamp_ms"].as_u64().unwrap_or_default())
            .then_with(|| left_strategy.cmp(right_strategy))
            .then_with(|| {
                left["search_id"]
                    .as_str()
                    .unwrap_or_default()
                    .cmp(right["search_id"].as_str().unwrap_or_default())
            })
    });
    let first_as_of_timestamp_ms = searches
        .first()
        .and_then(|(_, search)| search["as_of_timestamp_ms"].as_u64());
    let last_as_of_timestamp_ms = searches
        .last()
        .and_then(|(_, search)| search["as_of_timestamp_ms"].as_u64());
    let searches = searches
        .into_iter()
        .map(|(_, search)| search)
        .collect::<Vec<_>>();
    let source_lineage = aggregate_source_lineage(worker_source_lineages);
    serde_json::json!({
        "datasetVersion": 1,
        "source": "scout_records.scout_search_ledger",
        "ordering": "as_of_timestamp_ms_asc_then_strategy_then_search_id",
        "coverage": {
            "status": if complete { "complete" } else { "incomplete" },
            "complete": complete,
            "totalDurableRecords": total_durable_records,
            "returnedRecords": returned_records,
            "malformedRecords": malformed_records,
            "firstAsOfTimestampMs": first_as_of_timestamp_ms,
            "lastAsOfTimestampMs": last_as_of_timestamp_ms,
            "runtimeCacheLimit": runtime_cache_limit,
            "sourceLineage": source_lineage,
        },
        "searches": searches,
    })
}

fn aggregate_replay_instances(bodies: &BTreeMap<String, serde_json::Value>) -> serde_json::Value {
    let mut instances = Vec::new();
    let mut worker_lineages = Vec::with_capacity(bodies.len());
    let mut total_records = 0_u64;
    let mut returned_records = 0_u64;
    let mut malformed_records = 0_u64;
    let mut has_more = false;
    let mut pages_complete = !bodies.is_empty();
    let mut page = 0_u64;
    let mut page_size = 0_u64;
    for (strategy, body) in bodies {
        let coverage = &body["coverage"];
        let lineage = coverage.get("sourceLineage").cloned().unwrap_or_default();
        let worker_total = coverage["totalDurableRecords"].as_u64().unwrap_or_default();
        let worker_returned = coverage["returnedRecords"].as_u64().unwrap_or_default();
        total_records = total_records.saturating_add(worker_total);
        returned_records = returned_records.saturating_add(worker_returned);
        malformed_records = malformed_records
            .saturating_add(coverage["malformedRecords"].as_u64().unwrap_or_default());
        has_more |= coverage["hasMore"].as_bool().unwrap_or(true);
        pages_complete &= coverage["complete"] == true
            && coverage["status"] == "complete"
            && coverage["sourceLineage"]["archiveCoverageComplete"] == true
            && lineage["sourceRecordCount"].as_u64() == Some(worker_total)
            && lineage["sourceInsertCount"].as_u64() == Some(worker_total)
            && lineage["sourceDeletes"].as_u64() == Some(0);
        page = coverage["page"].as_u64().unwrap_or(page);
        page_size = coverage["pageSize"].as_u64().unwrap_or(page_size);
        worker_lineages.push(serde_json::json!({
            "strategy": strategy,
            "sourceLineage": lineage,
        }));
        if let Some(rows) = body["instances"].as_array() {
            instances.extend(rows.iter().cloned().map(|mut instance| {
                let epoch = instance["source_epoch"].as_str().unwrap_or_default();
                let cursor = instance["source_cursor"].as_u64();
                if !epoch.is_empty() && cursor.is_some() {
                    instance["source_event_id"] =
                        serde_json::json!(format!("{strategy}|{epoch}|{}", cursor.unwrap()));
                } else {
                    malformed_records = malformed_records.saturating_add(1);
                    pages_complete = false;
                }
                instance
            }));
        }
    }
    instances.sort_by(|left, right| {
        left["source_epoch"]
            .as_str()
            .cmp(&right["source_epoch"].as_str())
            .then_with(|| {
                left["source_cursor"]
                    .as_u64()
                    .cmp(&right["source_cursor"].as_u64())
            })
            .then_with(|| {
                left["decision_id"]
                    .as_str()
                    .cmp(&right["decision_id"].as_str())
            })
    });
    let lineage_bytes = serde_json::to_vec(&worker_lineages).unwrap_or_default();
    let source_lineage = serde_json::json!({
        "schemaVersion": 1,
        "status": if pages_complete { "complete" } else { "partial" },
        "sourceEpoch": (!worker_lineages.is_empty()).then(|| format!("workers-sha256:{:x}", sha2::Sha256::digest(&lineage_bytes))),
        "sourceCursorStart": null,
        "sourceCursorEnd": null,
        "sourceEventCount": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceEventCount"].as_u64().unwrap_or_default()).sum::<u64>(),
        "sourceInsertCount": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceInsertCount"].as_u64().unwrap_or_default()).sum::<u64>(),
        "sourceRecordCount": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceRecordCount"].as_u64().unwrap_or_default()).sum::<u64>(),
        "sourceUpdates": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceUpdates"].as_u64().unwrap_or_default()).sum::<u64>(),
        "sourceDeletes": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceDeletes"].as_u64().unwrap_or_default()).sum::<u64>(),
        "archiveCoverageComplete": pages_complete,
        "archivedRecordsUnscanned": if pages_complete { serde_json::json!(0) } else { serde_json::Value::Null },
        "archivedRecordsUnavailable": if pages_complete { serde_json::json!(0) } else { serde_json::Value::Null },
        "workers": worker_lineages,
    });
    serde_json::json!({
        "datasetVersion": 1,
        "source": "scout_records.scout_instances",
        "coverage": {
            "status": if pages_complete && malformed_records == 0 { "complete" } else { "incomplete" },
            "complete": pages_complete && malformed_records == 0,
            "totalDurableRecords": total_records,
            "returnedRecords": returned_records,
            "malformedRecords": malformed_records,
            "page": page,
            "pageSize": page_size,
            "hasMore": has_more,
            "sourceLineage": source_lineage,
        },
        "instances": instances,
    })
}

fn aggregate_source_lineage(worker_lineages: Vec<serde_json::Value>) -> serde_json::Value {
    let complete = !worker_lineages.is_empty()
        && worker_lineages.iter().all(|worker| {
            let lineage = &worker["sourceLineage"];
            lineage["sourceEpoch"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
                && lineage["sourceCursorStart"].as_u64().is_some()
                && lineage["sourceCursorEnd"].as_u64().is_some()
                && lineage["sourceCursorStart"].as_u64() <= lineage["sourceCursorEnd"].as_u64()
                && lineage["historyStartAtMs"]
                    .as_u64()
                    .is_some_and(|timestamp| timestamp > 0)
                && lineage["archiveCoverageComplete"] == true
                && lineage["archivedRecordsUnscanned"].as_u64() == Some(0)
                && lineage["archivedRecordsUnavailable"].as_u64() == Some(0)
                && lineage["sourceEventCount"].as_u64().is_some()
                && lineage["sourceEventCount"].as_u64() == lineage["sourceRecordCount"].as_u64()
        });
    let bytes = serde_json::to_vec(&worker_lineages).unwrap_or_default();
    let source_epoch = (!worker_lineages.is_empty())
        .then(|| format!("workers-sha256:{:x}", sha2::Sha256::digest(&bytes)));
    serde_json::json!({
        "schemaVersion": 1,
        "status": if complete { "complete" } else { "partial" },
        "sourceEpoch": source_epoch,
        "sourceCursorStart": null,
        "sourceCursorEnd": null,
        "archiveCoverageComplete": complete,
        "archivedRecordsUnscanned": if complete { serde_json::json!(0) } else { serde_json::Value::Null },
        "archivedRecordsUnavailable": if complete { serde_json::json!(0) } else { serde_json::Value::Null },
        "sourceEventCount": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceEventCount"].as_u64().unwrap_or_default()).sum::<u64>(),
        "sourceRecordCount": worker_lineages.iter().map(|worker| worker["sourceLineage"]["sourceRecordCount"].as_u64().unwrap_or_default()).sum::<u64>(),
        "historyStartAtMs": worker_lineages.iter().filter_map(|worker| worker["sourceLineage"]["historyStartAtMs"].as_u64()).max(),
        "workers": worker_lineages,
    })
}

fn aggregate_outcomes(
    bodies: &BTreeMap<String, serde_json::Value>,
    path: &str,
) -> serde_json::Value {
    let mut rows = Vec::new();
    let mut learning_rows = Vec::new();
    let mut learning_outcomes = Vec::new();
    let mut pending_probes = Vec::new();
    let mut symbols = std::collections::BTreeSet::new();
    let mut summaries = serde_json::json!({"all":{"total":0,"open":0,"resolved":0,"wins":0,"losses":0,"flats":0,"unavailable":0},"live":{"total":0,"open":0,"resolved":0,"wins":0,"losses":0,"flats":0,"unavailable":0}});
    for body in bodies.values() {
        rows.extend(body["rows"].as_array().cloned().unwrap_or_default());
        learning_rows.extend(body["learningRows"].as_array().cloned().unwrap_or_default());
        learning_outcomes.extend(
            body["learningOutcomes"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        pending_probes.extend(
            body["pendingParameterProbes"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        symbols.extend(
            body["symbols"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|value| value.as_str().map(str::to_owned)),
        );
        for group in ["all", "live"] {
            for key in [
                "total",
                "open",
                "resolved",
                "wins",
                "losses",
                "flats",
                "unavailable",
            ] {
                summaries[group][key] = serde_json::json!(
                    summaries[group][key]
                        .as_u64()
                        .unwrap_or_default()
                        .saturating_add(body["summary"][group][key].as_u64().unwrap_or_default())
                );
            }
        }
    }
    let params = path
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or_default()
        .split('&')
        .filter_map(|part| part.split_once('='))
        .collect::<BTreeMap<_, _>>();
    let page = params
        .get("page")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or_default();
    let page_size = params
        .get("page_size")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 100);
    let sort_by = params.get("sort_by").copied().unwrap_or("openedAt");
    let descending = params.get("sort_direction").copied() != Some("asc");
    rows.sort_by(|left, right| {
        let key = match sort_by {
            "symbol" => "symbol",
            "strategy" => "strategy",
            "status" => "status",
            "exitScenario" => "exitScenario",
            "scoutLevelPercent" => "scoutLevelPercent",
            "durationLabel" => "durationMs",
            "entryPrice" => "entryPrice",
            "markPrice" => "markPrice",
            "netReturnLabel" | "displayNetReturnPercent" => "displayNetReturnPercent",
            "pairedDeltaPercent" => "pairedDeltaPercent",
            "strength" => "strength",
            _ => "openedAt",
        };
        let ordering = if let (Some(a), Some(b)) = (left[key].as_f64(), right[key].as_f64()) {
            a.total_cmp(&b)
        } else if let (Some(a), Some(b)) = (left[key].as_str(), right[key].as_str()) {
            a.cmp(b)
        } else {
            left["openedAt"].as_u64().cmp(&right["openedAt"].as_u64())
        };
        let ordering = if descending {
            ordering.reverse()
        } else {
            ordering
        };
        ordering.then_with(|| {
            left["decisionId"]
                .as_str()
                .cmp(&right["decisionId"].as_str())
        })
    });
    let total_rows = rows.len();
    let page_count = total_rows.div_ceil(page_size);
    let page = page.min(page_count.saturating_sub(1));
    let page_rows = rows
        .drain(page.saturating_mul(page_size)..)
        .take(page_size)
        .collect::<Vec<_>>();
    serde_json::json!({
        "rows": page_rows, "summary": summaries, "learningRows": learning_rows,
        "learningOutcomes": learning_outcomes, "pendingParameterProbes": pending_probes,
        "symbols": symbols, "learningSymbol": params.get("learning_symbol").filter(|symbol| **symbol != "all").copied(), "updatedAt": crate::now_ms(),
        "source": params.get("source").copied().unwrap_or("live"),
        "status": params.get("status").copied().unwrap_or("all"),
        "sortBy": sort_by,
        "sortDirection": if descending { "desc" } else { "asc" },
        "page": page, "pageSize": page_size, "pageCount": page_count,
        "totalRows": total_rows, "pageNumber": page + 1,
        "hasPrevious": page > 0, "hasNext": page + 1 < page_count,
    })
}

fn aggregate_status(bodies: &BTreeMap<String, serde_json::Value>) -> serde_json::Value {
    let total = |key: &str| {
        bodies
            .values()
            .map(|body| body[key].as_u64().unwrap_or_default())
            .sum::<u64>()
    };
    serde_json::json!({
        "active_samples": total("active_samples"),
        "learning_samples": total("learning_samples"),
        "positive_samples": total("positive_samples"),
        "realized_pnl_usd": bodies.values().map(|body| body["realized_pnl_usd"].as_f64().unwrap_or_default()).sum::<f64>(),
    })
}

fn signal_timestamp_ms(signal: &serde_json::Value) -> u64 {
    signal["book_updated_at_ms"]
        .as_u64()
        .or_else(|| signal["timestamp"].as_u64())
        .unwrap_or_default()
}

fn selected_profiles(
    state: &crate::LearningState,
    symbol: &str,
    signal: &serde_json::Value,
) -> anyhow::Result<Vec<StrategyProfile>> {
    if signal["strategy_candidate"].as_bool() == Some(true) {
        return Ok(Vec::new());
    }
    let strategy_names = match signal["strategy"].as_str() {
        Some(name) => {
            if Strategy::from_name(name).is_none() {
                bail!("Scout signal names unknown strategy {name}");
            }
            vec![name.to_owned()]
        }
        None => Strategy::live_strategies()
            .map(|strategy| strategy.as_str().to_owned())
            .collect(),
    };
    let mut profiles = Vec::new();
    for strategy_name in strategy_names {
        let Some(strategy) = Strategy::from_name(&strategy_name) else {
            continue;
        };
        let key = format!("{symbol}:{strategy_name}");
        let baseline = state.active_profiles.get(&key).cloned().unwrap_or_else(|| {
            let parameters = strategy
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            StrategyProfile {
                profile_id: strategy::profile_id(symbol, &strategy_name, &parameters),
                version: 0,
                symbol: symbol.to_owned(),
                strategy: strategy_name.clone(),
                parameters,
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            }
        });
        profiles.push(baseline.clone());
        let mut variants = state
            .variants
            .values()
            .filter(|registered| {
                registered.profile.symbol == symbol
                    && registered.profile.strategy == strategy_name
                    && registered.profile.parameters != baseline.parameters
            })
            .map(|registered| registered.profile.clone())
            .collect::<Vec<_>>();
        variants.sort_by(|left, right| left.profile_id.cmp(&right.profile_id));
        profiles.extend(variants);
    }
    Ok(profiles)
}

fn candidates_for_profile(
    signal: &serde_json::Value,
    profile: &StrategyProfile,
) -> anyhow::Result<Vec<serde_json::Value>> {
    if signal["symbol"].as_str() != Some(profile.symbol.as_str()) {
        bail!("Scout signal symbol does not match its selected Learning profile");
    }
    let strategy = Strategy::from_name(&profile.strategy)
        .with_context(|| format!("unknown strategy {}", profile.strategy))?;
    let mut candidate = signal.clone();
    candidate["strategy"] = serde_json::json!(profile.strategy);
    let mut direction = signal["direction"].as_str().unwrap_or_default().to_owned();
    if !matches!(direction.as_str(), "bullish" | "bearish") {
        let components = &signal["components"];
        let values = match strategy {
            Strategy::LiveMomentum => vec![
                components["momentum_10s_percent"].as_f64(),
                components["trend_5m_volatility_units"].as_f64(),
            ],
            Strategy::LiveTradeFlow => vec![components["trade_flow_imbalance"].as_f64()],
            Strategy::LiveOrderBook => vec![components["book_imbalance"].as_f64()],
            Strategy::LiveVwapDislocation => vec![components["mispricing_vs_vwap_bps"].as_f64()],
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
        if directions.len() != 1 {
            return Ok(Vec::new());
        }
        direction = directions.into_iter().next().unwrap_or_default().to_owned();
    }
    if direction.is_empty() {
        return Ok(Vec::new());
    }
    let side = if direction == "bullish" { 1.0 } else { -1.0 };
    candidate["direction"] = serde_json::json!(direction);
    candidate["score"] =
        serde_json::json!(signal["score"].as_f64().unwrap_or_default().abs() * side);
    candidate["strength"] = signal["strength"].clone();
    let mut decision = candidate["strategy_decision"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    decision.insert("strategy".into(), serde_json::json!(profile.strategy));
    decision.insert(
        "strategy_parameters".into(),
        serde_json::to_value(&profile.parameters)?,
    );
    decision.insert("direction".into(), serde_json::json!(direction));
    decision.insert(
        "direction_source".into(),
        serde_json::json!("strategy_insight"),
    );
    candidate["strategy_decision"] = serde_json::Value::Object(decision);
    Ok(vec![candidate])
}

fn candidate_with_learning_lineage(
    mut candidate: serde_json::Value,
    profile: &StrategyProfile,
    signal: &serde_json::Value,
) -> serde_json::Value {
    candidate["learning_profile_id"] = serde_json::json!(profile.profile_id);
    candidate["learning_profile_version"] = serde_json::json!(profile.version);
    candidate["learning_profile_parameters"] =
        serde_json::to_value(&profile.parameters).unwrap_or_default();
    copy_structure_attribution(candidate, signal)
}

fn copy_structure_attribution(
    mut candidate: serde_json::Value,
    signal: &serde_json::Value,
) -> serde_json::Value {
    if signal["structure_attribution"].is_object() {
        candidate["structure_attribution"] = signal["structure_attribution"].clone();
    }
    if let Some(disposition) = signal["structure_evidence_disposition"].as_str() {
        candidate["structure_evidence_disposition"] = serde_json::json!(disposition);
    }
    if let Some(disposition) = signal["structure_evidence_disposition"].as_str() {
        if crate::scout_replay::structure_observation_is_valid(
            &signal["structure_observation"],
            disposition,
        ) {
            candidate["structure_observation"] = signal["structure_observation"].clone();
            candidate["structure_observation_disposition"] = serde_json::json!(disposition);
        }
    }
    if signal["structure_policy_reference"].is_object() {
        candidate["structure_policy_reference"] = signal["structure_policy_reference"].clone();
    }
    candidate
}

fn scout_candidate_assignment_id(
    request_id: &str,
    signal_index: usize,
    symbol: &str,
    strategy: &str,
    profile_id: &str,
    profile_version: u64,
    direction: &str,
    horizon_seconds: Option<u64>,
) -> String {
    match horizon_seconds {
        Some(horizon) => format!(
            "{request_id}:{signal_index}:{symbol}:{strategy}:{profile_id}:v{profile_version}:{direction}:{horizon}"
        ),
        None => format!(
            "{request_id}:{signal_index}:{symbol}:{strategy}:{profile_id}:v{profile_version}:{direction}"
        ),
    }
}

fn context_direction_scope(direction: &str) -> Option<&'static str> {
    if ["long", "bullish", "up", "buy"]
        .iter()
        .any(|candidate| direction.eq_ignore_ascii_case(candidate))
    {
        Some("long")
    } else if ["short", "bearish", "down", "sell"]
        .iter()
        .any(|candidate| direction.eq_ignore_ascii_case(candidate))
    {
        Some("short")
    } else {
        None
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ProfileDirectionHorizonScope {
    horizon_seconds: u64,
    freshness: String,
}

fn profile_direction_horizon_scopes(
    priority_snapshot: &BTreeMap<String, serde_json::Value>,
    profile: &StrategyProfile,
    regime: &str,
    direction: &str,
) -> Vec<ProfileDirectionHorizonScope> {
    if !matches!(regime, "range" | "trend" | "volatile" | "mixed") {
        return Vec::new();
    }
    let prefix = format!(
        "{}|{}|profile:{}|regime:{}|horizon:",
        profile.symbol, profile.strategy, profile.profile_id, regime
    );
    let suffix = format!("|direction:{direction}");
    let mut scopes = BTreeMap::<u64, String>::new();
    for (key, coverage) in priority_snapshot.range(prefix.clone()..) {
        if !key.starts_with(&prefix) {
            break;
        }
        let Some(horizon) = key
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(&suffix))
        else {
            continue;
        };
        let Ok(horizon_seconds) = horizon.parse::<u64>() else {
            continue;
        };
        if !supported_scout_outcome_horizon(horizon_seconds)
            || horizon_seconds.to_string() != horizon
        {
            continue;
        }
        let Some(freshness) = coverage["freshnessStatus"].as_str() else {
            continue;
        };
        if matches!(freshness, "missing" | "stale" | "fresh") {
            scopes.insert(horizon_seconds, freshness.to_owned());
        }
    }
    scopes
        .into_iter()
        .map(
            |(horizon_seconds, freshness)| ProfileDirectionHorizonScope {
                horizon_seconds,
                freshness,
            },
        )
        .collect()
}

fn supported_scout_outcome_horizon(horizon_seconds: u64) -> bool {
    matches!(horizon_seconds, 60 | 300 | 900 | 3_600)
}

fn context_walk_forward_coverage(
    context_learning: &serde_json::Value,
    evidence_requests: &[serde_json::Value],
    scout_priority: &BTreeMap<String, serde_json::Value>,
    profile_symbols: &BTreeSet<String>,
    strategies: &[String],
) -> serde_json::Value {
    let mut context_ids = context_learning
        .as_object()
        .map(|contexts| contexts.keys().cloned().collect::<Vec<_>>())
        .or_else(|| {
            context_learning.as_array().map(|contexts| {
                contexts
                    .iter()
                    .filter_map(|row| {
                        row.get("context")
                            .or_else(|| row.get("context_id"))
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                    .collect::<Vec<_>>()
            })
        })
        .unwrap_or_default();
    context_ids.sort();
    context_ids.dedup();

    let mut rows = Vec::new();
    let mut unclassified_context_count = 0;
    for context_id in &context_ids {
        let scout_context = context_id.starts_with("scout:");
        let context_dimensions = if let Some(context) = context_id.strip_prefix("scout:v1:") {
            context.strip_suffix(":trade").unwrap_or(context)
        } else if let Some(context) = context_id.strip_prefix("scout:") {
            context.strip_suffix(":trade").unwrap_or(context)
        } else {
            context_id.as_str()
        };
        let parts = context_dimensions.split(':').collect::<Vec<_>>();
        if parts.len() != 4 {
            unclassified_context_count += 1;
            continue;
        }
        let (direction, market_regime, symbol, strategy) = (parts[0], parts[1], parts[2], parts[3]);
        let Some(direction_scope) = context_direction_scope(direction) else {
            unclassified_context_count += 1;
            continue;
        };
        if !profile_symbols.contains(symbol)
            || !strategies.iter().any(|name| name.as_str() == strategy)
        {
            continue;
        }

        let mut matching_requests = evidence_requests
            .iter()
            .filter_map(|row| {
                let request_key = row.get("request_key")?.as_str()?;
                let mut dimensions = request_key.split('|');
                let request_symbol = dimensions.next()?;
                let request_strategy = dimensions.next()?;
                let dimensions = dimensions.collect::<Vec<_>>();
                let regime_matches = dimensions
                    .iter()
                    .any(|part| part.strip_prefix("regime:") == Some(market_regime));
                if request_symbol != symbol || request_strategy != strategy || !regime_matches {
                    return None;
                }
                let request_direction_scope = row["request"]["direction_scope"].as_str();
                if request_direction_scope.is_some_and(|scope| scope != direction_scope) {
                    return None;
                }
                let profile_id = dimensions
                    .iter()
                    .find_map(|part| part.strip_prefix("profile:"));
                let horizon_seconds = dimensions
                    .iter()
                    .find_map(|part| part.strip_prefix("horizon:"));
                Some(serde_json::json!({
                    "request_key": request_key,
                    "request_id": row["request"]["request_id"],
                    "request_status": row["request"]["status"],
                    "profile_id": profile_id,
                    "market_regime": market_regime,
                    "horizon_seconds": horizon_seconds,
                    "direction_scope": request_direction_scope.unwrap_or("unscoped"),
                }))
            })
            .collect::<Vec<_>>();
        matching_requests.sort_by(|left, right| {
            left["request_key"]
                .as_str()
                .cmp(&right["request_key"].as_str())
        });
        let matching_request_count = matching_requests.len();
        matching_requests.truncate(MAX_CONTEXT_MATCHING_REQUESTS_PER_ROW);
        let directional_scout_coverage = scout_priority
            .iter()
            .filter(|(key, _)| {
                key.starts_with(&format!("{symbol}|{strategy}|profile:"))
                    && key.contains(&format!("|regime:{market_regime}|"))
                    && key.ends_with(&format!("|direction:{direction_scope}"))
            })
            .map(|(key, evidence)| {
                serde_json::json!({
                    "cohort_key": key,
                    "sample_count": evidence["sampleCount"],
                    "effective_sample_size": evidence["effectiveSampleSize"],
                    "freshness_status": evidence["freshnessStatus"],
                })
            })
            .collect::<Vec<_>>();
        let has_directional_request = matching_requests
            .iter()
            .any(|row| row["direction_scope"] == direction_scope);
        let has_unscoped_request = matching_requests
            .iter()
            .any(|row| row["direction_scope"] == "unscoped");
        rows.push(serde_json::json!({
            "context_id": context_id,
            "context_source": if scout_context { "scout" } else { "realized_trade" },
            "context_dimensions": {
                "direction": direction_scope,
                "market_regime": market_regime,
                "symbol": symbol,
                "strategy": strategy,
                "required_horizon_seconds": null,
            },
            "walk_forward_history_status": "not_validated_by_scout_priority_coverage",
            "context_acquisition_status": if has_directional_request {
                "direction_scoped_request_present"
            } else if has_unscoped_request {
                "profile_regime_request_present_direction_unscoped"
            } else {
                "no_matching_profile_regime_request"
            },
            "direction_scoped_request_supported": true,
            "matching_profile_request_count": matching_request_count,
            "matching_profile_requests_truncated": matching_request_count > matching_requests.len(),
            "matching_profile_requests": matching_requests,
            "directional_scout_coverage": directional_scout_coverage,
        }));
    }
    let total_matching_contexts = rows.len();
    rows.truncate(MAX_CONTEXT_COVERAGE_ROWS);
    serde_json::json!({
        "schema_version": 1,
        "context_history_scope": "directional_scout_priority_only",
        "context_history_reason": "direction-scoped Scout coverage is not validated walk-forward fold or holdout history",
        "evidence_request_dimensions": ["symbol", "strategy", "profile", "market_regime", "horizon_seconds", "direction"],
        "unsupported_evidence_request_dimensions": [],
        "quantitative_eligibility": "blocked_pending_directional_fold_validation",
        "context_count": total_matching_contexts,
        "returned_context_count": rows.len(),
        "context_rows_truncated": total_matching_contexts > rows.len(),
        "unclassified_context_count": unclassified_context_count,
        "evidence_request_rows_truncated": evidence_requests.len() > MAX_CONTEXT_EVIDENCE_REQUEST_ROWS,
        "contexts": rows,
    })
}

fn walk_forward_evidence(
    state: &crate::LearningState,
    profile: &StrategyProfile,
    signal_timestamp_ms: u64,
) -> Option<strategy::StrategyWalkForwardEvidence> {
    let registered = state.variants.values().find(|registered| {
        registered.profile.symbol == profile.symbol
            && registered.profile.strategy == profile.strategy
            && registered.profile.parameters == profile.parameters
    })?;
    let mut seen_groups = BTreeSet::new();
    let mut samples = registered
        .outcomes
        .iter()
        .filter(|outcome| {
            outcome.observed_at_ms < signal_timestamp_ms
                && outcome.net_return_percent.is_finite()
                && matches!(outcome.source, crate::LearningOutcomeSource::Scout)
                && outcome
                    .evidence_group_id
                    .as_deref()
                    .is_none_or(|group| seen_groups.insert(group.to_owned()))
        })
        .map(
            |outcome| crate::walk_forward_statistics::WalkForwardSample {
                observed_at_ms: outcome.observed_at_ms,
                net_return_percent: outcome.net_return_percent,
                weight: 1.0,
            },
        )
        .collect::<Vec<_>>();
    if samples.is_empty() {
        return None;
    }
    samples.sort_by_key(|outcome| outcome.observed_at_ms);
    let last_sample_timestamp_ms = samples.last()?.observed_at_ms;
    let statistics = crate::walk_forward_statistics::summarize_walk_forward_samples(samples);
    Some(strategy::StrategyWalkForwardEvidence {
        evidence_contract_version: 3,
        estimator: strategy::StrategyWalkForwardEstimator::CompletedOutcomeClusters,
        history_coverage: strategy::StrategyWalkForwardCoverage::Partial,
        cost_coverage: strategy::StrategyWalkForwardCoverage::Unknown,
        search_family_coverage: strategy::StrategyWalkForwardCoverage::Unknown,
        point_in_time_cutoff_timestamp_ms: Some(signal_timestamp_ms),
        final_holdout_status: strategy::StrategyWalkForwardValidationStatus::NotValidated,
        validation_lineage: None,
        independence_status: strategy::StrategyWalkForwardValidationStatus::NotValidated,
        oos_fold_count: 0,
        spa_p_value: None,
        sample_count: statistics.sample_count,
        positive_net_rate: Some(statistics.positive_net_rate),
        average_net_return_percent: Some(statistics.average_net_return_percent),
        last_sample_timestamp_ms,
        expectancy_ci_low_percent: statistics.expectancy_ci_low_percent,
        expectancy_ci_high_percent: statistics.expectancy_ci_high_percent,
        effective_sample_size: Some(statistics.effective_sample_size),
        window_count: statistics.window_count,
        max_drawdown_percent: statistics.max_drawdown_percent,
        downside_loss_percent: statistics.downside_loss_percent,
        evidence_scope: strategy::StrategyWalkForwardEvidenceScope::ExactProfileUnconditioned,
    })
}

fn requested_profile_parameters(signal: &serde_json::Value) -> Option<BTreeMap<String, f64>> {
    serde_json::from_value(signal["strategy_decision"]["strategy_parameters"].clone()).ok()
}

fn compact_evidence_candidate(
    signal: &serde_json::Value,
    profile: &StrategyProfile,
) -> serde_json::Value {
    serde_json::json!({
        "strategy": profile.strategy,
        "symbol": profile.symbol,
        "timestamp": signal["timestamp"],
        "strategy_decision": {
            "strategy_parameters": profile.parameters,
        },
    })
}

fn parse_worker_endpoints(input: &str) -> Result<BTreeMap<String, String>, String> {
    let mut endpoints = BTreeMap::new();
    if input.trim().is_empty() {
        return Ok(endpoints);
    }
    for entry in input.split(';') {
        let (strategy_name, endpoint) = entry.split_once('=').ok_or_else(|| {
            "Scout worker endpoints must use strategy=ws://host:port entries".to_owned()
        })?;
        let strategy = Strategy::from_name(strategy_name)
            .ok_or_else(|| format!("unknown Scout worker strategy {strategy_name}"))?;
        if !(endpoint.starts_with("ws://") || endpoint.starts_with("wss://")) {
            return Err(format!(
                "Scout worker {} endpoint must use RSocket WebSocket",
                strategy.as_str()
            ));
        }
        if endpoints
            .insert(strategy.as_str().to_owned(), endpoint.to_owned())
            .is_some()
        {
            return Err(format!(
                "duplicate Scout worker endpoint for {}",
                strategy.as_str()
            ));
        }
    }
    Ok(endpoints)
}

fn env_limit(name: &str, default: usize) -> Result<usize, String> {
    match std::env::var(name) {
        Ok(value) => {
            let parsed = value
                .parse::<usize>()
                .map_err(|_| format!("{name} must be a positive integer"))?;
            if parsed == 0 {
                return Err(format!("{name} must be a positive integer"));
            }
            Ok(parsed)
        }
        Err(std::env::VarError::NotPresent) => Ok(default),
        Err(error) => Err(format!("could not read {name}: {error}")),
    }
}

#[derive(Clone)]
struct CoordinatorResponder(ScoutCoordinator);

#[rsocket_rust::async_trait]
impl RSocket for CoordinatorResponder {
    async fn metadata_push(&self, _req: Payload) -> anyhow::Result<()> {
        bail!("Learning Scout coordinator accepts request-response and subscribed streams")
    }

    async fn fire_and_forget(&self, _req: Payload) -> anyhow::Result<()> {
        bail!("Learning Scout coordination requires request-response results")
    }

    async fn request_response(&self, req: Payload) -> anyhow::Result<Option<Payload>> {
        let data = req.data().context("Scout candidate batch is empty")?;
        if data.len() > self.0.max_batch_bytes {
            bail!("Scout candidate batch exceeds the configured payload limit");
        }
        let request: ScoutCoordinatorRequest =
            serde_json::from_slice(data).context("invalid Scout coordinator request")?;
        let result = match request {
            ScoutCoordinatorRequest::CandidateBatch(request) => {
                ScoutCoordinatorResponse::CandidateBatch(
                    self.0.coordinate_legacy_candidate_batch(request).await?,
                )
            }
            ScoutCoordinatorRequest::CandidateBatchDurable(request) => {
                ScoutCoordinatorResponse::CandidateBatchDurable(
                    self.0.coordinate_durable(request).await?,
                )
            }
            ScoutCoordinatorRequest::CandidateBatchReceiptsReconcile {
                pending_request_ids,
            } => ScoutCoordinatorResponse::CandidateBatchReceiptsReconciled {
                acknowledged_receipts: self
                    .0
                    .reconcile_candidate_batch_receipts(&pending_request_ids)
                    .await?,
            },
            ScoutCoordinatorRequest::CandidateBatchAcknowledged {
                request_id,
                payload_hash,
            } => {
                self.0
                    .acknowledge_candidate_batch(&request_id, &payload_hash)
                    .await?;
                ScoutCoordinatorResponse::CandidateBatchAcknowledged { request_id }
            }
            ScoutCoordinatorRequest::StrategyReplay(request) => {
                ScoutCoordinatorResponse::StrategyReplay(self.0.replay_strategy(request).await?)
            }
            ScoutCoordinatorRequest::WorkerRoute(command) => {
                ScoutCoordinatorResponse::WorkerRoute(self.0.route_worker_command(command).await?)
            }
            ScoutCoordinatorRequest::Feedback(event) => {
                ScoutCoordinatorResponse::Feedback(self.0.accept_scout_feedback(event).await?)
            }
            ScoutCoordinatorRequest::LearningRoute(command) => {
                ScoutCoordinatorResponse::LearningRoute(self.0.local_route(command).await?)
            }
            ScoutCoordinatorRequest::ProfileSnapshot => {
                ScoutCoordinatorResponse::ProfileSnapshot(self.0.profile_snapshot().await?)
            }
            ScoutCoordinatorRequest::ProfileSnapshotFor {
                symbols,
                strategies,
            } => {
                let observation_only = strategy::learning_observation_only_enabled();
                let snapshot = self
                    .0
                    .profile_snapshot_for(symbols, strategies.clone())
                    .await?;
                if !observation_only {
                    for strategy in strategies
                        .iter()
                        .filter_map(|name| Strategy::from_name(name))
                    {
                        self.0.scout_updates.publish(
                            strategy,
                            ScoutDataUpdate::Profiles(strategy_profile_snapshot(
                                &snapshot, strategy,
                            )),
                        );
                    }
                }
                ScoutCoordinatorResponse::ProfileSnapshot(snapshot)
            }
            ScoutCoordinatorRequest::AssignmentResult(result) => {
                let assignment_id = result.assignment_id.clone();
                self.0
                    .scout_updates
                    .forget_assignment(result.strategy, &assignment_id);
                if let Some(waiter) = self
                    .0
                    .scout_updates
                    .assignments
                    .lock()
                    .await
                    .remove(&assignment_id)
                {
                    let _ = waiter.send(Ok(result));
                }
                ScoutCoordinatorResponse::AssignmentAcknowledged { assignment_id }
            }
            ScoutCoordinatorRequest::AssignmentFailed {
                assignment_id,
                strategy,
                detail,
            } => {
                self.0
                    .scout_updates
                    .forget_assignment(strategy, &assignment_id);
                if let Some(waiter) = self
                    .0
                    .scout_updates
                    .assignments
                    .lock()
                    .await
                    .remove(&assignment_id)
                {
                    let _ = waiter.send(Err(detail));
                }
                ScoutCoordinatorResponse::AssignmentAcknowledged { assignment_id }
            }
            ScoutCoordinatorRequest::ReplayResult(result) => {
                let job_id = result.job_id.clone();
                if let Some(waiter) = self.0.scout_updates.replays.lock().await.remove(&job_id) {
                    let _ = waiter.send(Ok(result));
                }
                ScoutCoordinatorResponse::ReplayAcknowledged { job_id }
            }
            ScoutCoordinatorRequest::ReplayFailed {
                job_id,
                strategy: _,
                detail,
            } => {
                if let Some(waiter) = self.0.scout_updates.replays.lock().await.remove(&job_id) {
                    let _ = waiter.send(Err(detail));
                }
                ScoutCoordinatorResponse::ReplayAcknowledged { job_id }
            }
        };
        Ok(Some(
            Payload::builder()
                .set_data(serde_json::to_vec(&result)?)
                .build(),
        ))
    }

    fn request_stream(
        &self,
        req: Payload,
    ) -> Pin<Box<dyn Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
        let Some(data) = req.data() else {
            return Box::pin(stream::once(async {
                Err(anyhow::anyhow!("Scout subscription is empty"))
            }));
        };
        let Ok(subscription) = serde_json::from_slice::<ScoutStreamSubscription>(data) else {
            return Box::pin(stream::once(async {
                Err(anyhow::anyhow!("invalid Scout stream subscription"))
            }));
        };
        let strategy = subscription.strategy;
        let hub = Arc::clone(&self.0.scout_updates);
        let receiver = hub.sender.subscribe();
        let initial = hub.snapshot(strategy);
        let cached = stream::iter(initial.into_iter().map(|item| {
            serde_json::to_vec(&item)
                .map(|bytes| Payload::builder().set_data(bytes).build())
                .map_err(anyhow::Error::from)
        }));
        let live = stream::unfold(
            (receiver, strategy),
            |(mut receiver, strategy)| async move {
                loop {
                    match receiver.recv().await {
                        Ok(item) if item.strategy == strategy => {
                            let payload = serde_json::to_vec(&item)
                                .map(|bytes| Payload::builder().set_data(bytes).build())
                                .map_err(anyhow::Error::from);
                            return Some((payload, (receiver, strategy)));
                        }
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            return Some((
                                Err(anyhow::anyhow!(
                                    "Scout stream lagged by {skipped} updates; reconnect to replay cached state"
                                )),
                                (receiver, strategy),
                            ));
                        }
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            },
        );
        Box::pin(cached.chain(live))
    }

    fn request_channel(
        &self,
        _reqs: Flux<anyhow::Result<Payload>>,
    ) -> Flux<anyhow::Result<Payload>> {
        Box::pin(stream::once(async {
            Err(anyhow::anyhow!(
                "Learning Scout coordinator does not accept request channels"
            ))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observation_only_scout_snapshot_contains_no_execution_policy_feedback() {
        let snapshot = observation_only_scout_profile_snapshot();
        for field in [
            "profiles",
            "scout_parameter_variants",
            "walk_forward_evidence",
            "structure_policies",
            "structure_policy_assessments",
        ] {
            let value = &snapshot[field];
            assert!(
                value.as_array().is_some_and(|array| array.is_empty())
                    || value.as_object().is_some_and(|object| object.is_empty())
            );
        }
        assert_eq!(snapshot["structure_policy_assessments_truncated"], false);
    }
    use crate::{LearningState, RegisteredProfile, variant_key};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex as StdMutex};
    use strategy::StrategyProfile;
    use tokio::sync::Mutex;

    #[test]
    fn closed_trade_assignment_census_uses_durable_path_free_receipts_and_fails_closed() {
        let receipt = |event_id: &str, request_id: Option<&str>| {
            let assignment = serde_json::json!({
                "request_id":request_id,
                "source_insight_event_id":"insights-event:exact",
                "profile_id":"profile:exact","profile_version":7,
                "comparison_id":"comparison:exact","opportunity_cluster_id":"cluster:exact",
                "paired_action_sha256":"sha256:action-exact","arm_id":"arm:candidate",
                "arm_role":"candidate","action":{"kind":"structural","action_sha256":"sha256:action-exact"}
            });
            crate::PathFreeAssignmentReceipt {
                schema_version: 1,
                outcome_event_id: event_id.into(),
                observed_at_ms: 500,
                strategy_source_event_id: Some("strategy-event:exact".into()),
                source_insight_event_id: Some("insights-event:exact".into()),
                request_id: request_id.map(str::to_owned),
                opportunity_id: Some("opportunity:exact".into()),
                trade_id: Some("trade:exact".into()),
                symbol: "BTC-USDT".into(),
                profile_id: Some("profile:exact".into()),
                profile_version: Some(7),
                comparison_id: Some("comparison:exact".into()),
                opportunity_cluster_id: Some("cluster:exact".into()),
                paired_action_sha256: Some("sha256:action-exact".into()),
                arm_id: Some("arm:candidate".into()),
                arm_role: Some("candidate".into()),
                assignment,
                reconciliation_status: "reconciled".into(),
                reconciliation_source: Some("paper_exchange_execution_ledger".into()),
                evidence_epoch_id: Some("epoch:exact".into()),
                fees_complete: true,
                execution_costs_complete: true,
                source_lineage_complete: false,
                synthetic: true,
                net_return_percent: Some(0.42),
                realized_pnl_usd: Some(1.25),
            }
        };
        let outcome = |receipt| crate::LearningOutcome {
            observed_at_ms: 500,
            source_event_id: Some("trade-event".into()),
            source_insight_event_id: None,
            source_profile_id: None,
            source_profile_version: None,
            net_return_percent: 0.42,
            evidence_group_id: None,
            independence_block_id: None,
            candidate_family_id: None,
            candidate_family_size: None,
            learning_context: None,
            market_regime: None,
            horizon_seconds: None,
            source: crate::LearningOutcomeSource::Trade,
            realized_pnl_usd: Some(1.25),
            paired_comparison: false,
            tested_parameter_keys: Vec::new(),
            baseline_parameters: BTreeMap::new(),
            lineage: None,
            structure_attribution: None,
            executable_arm_evidence: None,
            assignment_receipt: Some(receipt),
        };
        let recovered: crate::LearningOutcome = serde_json::from_value(
            serde_json::to_value(outcome(receipt("trade-event:exact", Some("request:exact"))))
                .unwrap(),
        )
        .unwrap();
        assert!(recovered.assignment_receipt.is_some());
        let actual = |outcome| PersistedActualTradeLineage {
            profile_id: "profile:exact".into(),
            profile_version: 7,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            outcome,
        };
        let mut replay = serde_json::json!({
            "structureActionAssignmentCensus":{"schema_version":1,"status":"complete",
                "census_complete":true,"record_count":0,"malformed_evidence_count":0,
                "truncated":false,"records":[]}
        });
        append_closed_trade_assignment_census(
            &mut replay,
            &[
                actual(recovered),
                actual(outcome(receipt("trade-event:incomplete", None))),
            ],
        );
        let census = &replay["structureActionAssignmentCensus"];
        assert_eq!(census["record_count"], 2);
        assert_eq!(census["census_complete"], false);
        let records = census["records"].as_array().unwrap();
        assert!(records.iter().any(|record| {
            record["event_id"] == "trade-event:exact"
                && record["identity_status"] == "exact"
                && record["source_lineage_complete"] == false
                && record["synthetic"] == true
                && record["certification_eligible"] == false
                && record["net_return_percent"].is_null()
                && record["realized_pnl_usd"].is_null()
        }));
        assert!(records.iter().any(|record| {
            record["event_id"] == "trade-event:incomplete"
                && record["identity_status"] == "mismatched_or_incomplete"
                && record["certification_eligible"] == false
                && record["net_return_percent"].is_null()
        }));
    }

    #[test]
    fn automatic_paired_replay_triggers_only_for_new_accepted_scout_outcomes() {
        let scout = strategy::FeedbackEvent::ScoutOutcome {
            event_id: "scout-event-1".into(),
            observed_at_ms: 10,
            source_insight_event_id: Some("insights-event-1".into()),
            learning_context: Some("scout:long:trend:trade".into()),
            market_regime: Some("trend".into()),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: Some("active-profile".into()),
            source_profile_version: Some(1),
            horizon_seconds: None,
            executable_arm_evidence: None,
            profile_id: "candidate-profile".into(),
            parameters: BTreeMap::new(),
            baseline_parameters: BTreeMap::new(),
            comparison: strategy::ScoutComparisonMetadata::Independent,
            specs: Vec::new(),
            net_return_percent: 0.1,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let accepted = serde_json::json!({"accepted":true,"duplicate":false});
        assert!(ScoutCoordinator::should_schedule_source_replay(
            200,
            Some(&scout),
            &accepted
        ));
        assert!(!ScoutCoordinator::should_schedule_source_replay(
            200,
            Some(&scout),
            &serde_json::json!({"accepted":true,"duplicate":true}),
        ));
        assert!(!ScoutCoordinator::should_schedule_source_replay(
            200,
            Some(&scout),
            &serde_json::json!({"accepted":false,"duplicate":false}),
        ));
        assert!(!ScoutCoordinator::should_schedule_source_replay(
            503,
            Some(&scout),
            &accepted
        ));
        let trade = strategy::FeedbackEvent::TradeOutcome {
            event_id: "trade-event-1".into(),
            schema_version: Some(1),
            trade_id: None,
            opportunity_id: None,
            episode_id: None,
            profile_hash: None,
            profile_version: Some(1),
            execution_mode: Some("paper".into()),
            entry_policy: Some("strict".into()),
            source: Some("auto_trader".into()),
            observed_at_ms: 10,
            learning_context: None,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "active-profile".into(),
            entry_profile_id: None,
            parameters: BTreeMap::new(),
            specs: Vec::new(),
            scout: false,
            realized_pnl_usd: 0.1,
            net_return_percent: 0.1,
            threshold_observations: Vec::new(),
            replay_context: None,
        };
        assert!(!ScoutCoordinator::should_schedule_source_replay(
            200,
            Some(&trade),
            &accepted
        ));
    }

    #[tokio::test]
    async fn local_route_notifies_replay_scheduler_only_after_new_scout_feedback() {
        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: PathBuf::new(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator =
            ScoutCoordinator::new(service.clone(), "", crate::service_router(service)).unwrap();
        let event = strategy::FeedbackEvent::ScoutOutcome {
            event_id: "scout-replay-trigger-event".into(),
            observed_at_ms: crate::now_ms(),
            source_insight_event_id: Some("insights-event:replay-trigger".into()),
            learning_context: Some("scout:v1:long:trend:BTC-USDT:live-momentum:trade".into()),
            market_regime: Some("trend".into()),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: Some("source-profile".into()),
            source_profile_version: Some(1),
            horizon_seconds: Some(60),
            executable_arm_evidence: None,
            profile_id: "candidate-profile".into(),
            parameters: BTreeMap::new(),
            baseline_parameters: BTreeMap::new(),
            comparison: strategy::ScoutComparisonMetadata::Independent,
            specs: Vec::new(),
            net_return_percent: 0.1,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let payload = serde_json::to_value(&event).unwrap();
        let result = coordinator
            .local_route(strategy::ScoutCoordinatorRouteCommand {
                request_id: "new-scout-replay-trigger".into(),
                strategy: None,
                method: strategy::ScoutWorkerHttpMethod::Post,
                path: "/feedback".into(),
                payload: payload.clone(),
            })
            .await
            .unwrap();
        assert_eq!(result.status, 200);
        assert_eq!(result.body["accepted"], true);
        assert_eq!(result.body["duplicate"], false);
        tokio::time::timeout(
            Duration::from_millis(50),
            coordinator.scout_replay_updates.notified(),
        )
        .await
        .expect("accepted new Scout feedback should wake the replay scheduler");

        let duplicate = coordinator
            .local_route(strategy::ScoutCoordinatorRouteCommand {
                request_id: "duplicate-scout-replay-trigger".into(),
                strategy: None,
                method: strategy::ScoutWorkerHttpMethod::Post,
                path: "/feedback".into(),
                payload,
            })
            .await
            .unwrap();
        assert_eq!(duplicate.status, 200);
        assert_eq!(duplicate.body["duplicate"], true);
        assert!(
            tokio::time::timeout(
                Duration::from_millis(20),
                coordinator.scout_replay_updates.notified(),
            )
            .await
            .is_err()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn automatic_scout_replay_scheduler_runs_and_persists_full_producer_pipeline() {
        #[derive(Clone)]
        struct ReplayPipelineWorker {
            outcome_reads: Arc<std::sync::atomic::AtomicUsize>,
            search_reads: Arc<std::sync::atomic::AtomicUsize>,
            instance_reads: Arc<std::sync::atomic::AtomicUsize>,
        }

        fn complete_empty_lineage() -> serde_json::Value {
            serde_json::json!({
                "sourceEpoch":"fixture-epoch",
                "sourceCursorStart":1,
                "sourceCursorEnd":1,
                "sourceCursorSequenceComplete":true,
                "historyStartAtMs":1,
                "archiveCoverageComplete":true,
                "archivedRecordsUnscanned":0,
                "archivedRecordsUnavailable":0,
                "sourceEventCount":0,
                "sourceInsertCount":0,
                "sourceRecordCount":0,
                "sourceUpdates":0,
                "sourceDeletes":0
            })
        }

        #[rsocket_rust::async_trait]
        impl RSocket for ReplayPipelineWorker {
            async fn metadata_push(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
                let request: ScoutWorkerRequest =
                    serde_json::from_slice(request.data().context("missing request data")?)?;
                let ScoutWorkerRequest::Route(request) = request else {
                    bail!("expected replay route")
                };
                let path = request.path.split('?').next().unwrap_or_default();
                let body = match path {
                    "/replay/outcomes" => {
                        self.outcome_reads.fetch_add(1, Ordering::Relaxed);
                        serde_json::json!({
                            "coverage": {
                                "status":"complete", "complete":true,
                                "totalDurableRecords":0, "returnedRecords":0,
                                "page":0, "pageSize":100, "hasMore":false,
                                "malformedRecords":0, "sourceLineage":complete_empty_lineage()
                            },
                            "outcomes":[]
                        })
                    }
                    "/replay/searches" => {
                        self.search_reads.fetch_add(1, Ordering::Relaxed);
                        serde_json::json!({
                            "coverage": {
                                "status":"complete", "complete":true,
                                "totalDurableRecords":0, "returnedRecords":0,
                                "malformedRecords":0, "sourceLineage":complete_empty_lineage()
                            },
                            "searches":[]
                        })
                    }
                    "/replay/instances" => {
                        self.instance_reads.fetch_add(1, Ordering::Relaxed);
                        serde_json::json!({
                            "coverage": {
                                "status":"complete", "complete":true,
                                "totalDurableRecords":0, "returnedRecords":0,
                                "page":0, "pageSize":100, "hasMore":false,
                                "malformedRecords":0,
                                "sourceLineage":{
                                    "sourceEpoch":"instance-epoch",
                                    "sourceCursorStart":1, "sourceCursorEnd":1,
                                    "sourceCursorSequenceComplete":true,
                                    "historyStartAtMs":1, "archiveCoverageComplete":true,
                                    "archivedRecordsUnscanned":0, "archivedRecordsUnavailable":0,
                                    "sourceEventCount":0, "sourceInsertCount":0,
                                    "sourceRecordCount":0, "sourceUpdates":0, "sourceDeletes":0
                                }
                            },
                            "instances":[]
                        })
                    }
                    _ => bail!("unexpected scheduler route: {path}"),
                };
                let response = ScoutWorkerResponse::Route(ScoutWorkerRouteResult {
                    request_id: request.request_id,
                    strategy: request.strategy,
                    status: 200,
                    body,
                    elapsed_ms: None,
                });
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response)?)
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(stream::empty())
            }

            fn request_channel(
                &self,
                requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                requests
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let outcome_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let search_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let instance_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker = ReplayPipelineWorker {
            outcome_reads: Arc::clone(&outcome_reads),
            search_reads: Arc::clone(&search_reads),
            instance_reads: Arc::clone(&instance_reads),
        };
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(worker.clone()))
            }))
            .serve();
        let server_task = tokio::spawn(async move {
            server
                .await
                .expect("fixture replay worker remains available");
        });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let state_path = std::env::temp_dir().join(format!(
            "learning-scout-scheduler-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = std::fs::remove_file(&state_path);
        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: state_path.clone(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator = ScoutCoordinator::new(
            service.clone(),
            &format!("live-momentum=ws://{address}"),
            crate::service_router(service.clone()),
        )
        .unwrap();
        let scheduler = spawn_scout_replay_scheduler(
            coordinator.clone(),
            Duration::from_millis(1),
            Duration::from_millis(1),
        );

        tokio::time::timeout(Duration::from_secs(3), async {
            while outcome_reads.load(Ordering::Relaxed) < 1 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("startup scheduler runs the complete-source pipeline");

        let event = strategy::FeedbackEvent::ScoutOutcome {
            event_id: "scout-scheduler-pipeline-event".into(),
            observed_at_ms: crate::now_ms(),
            source_insight_event_id: Some("insights-event:scheduler-pipeline".into()),
            learning_context: Some("scout:v1:long:trend:BTC-USDT:live-momentum:trade".into()),
            market_regime: Some("trend".into()),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: Some("source-profile".into()),
            source_profile_version: Some(1),
            horizon_seconds: Some(60),
            executable_arm_evidence: None,
            profile_id: "candidate-profile".into(),
            parameters: BTreeMap::new(),
            baseline_parameters: BTreeMap::new(),
            comparison: strategy::ScoutComparisonMetadata::Independent,
            specs: Vec::new(),
            net_return_percent: 0.1,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let feedback = coordinator
            .local_route(ScoutCoordinatorRouteCommand {
                request_id: "scheduled-full-replay-trigger".into(),
                strategy: None,
                method: ScoutWorkerHttpMethod::Post,
                path: "/feedback".into(),
                payload: serde_json::to_value(event).unwrap(),
            })
            .await
            .unwrap();
        assert_eq!(feedback.status, 200);
        assert_eq!(feedback.body["accepted"], true);
        assert_eq!(feedback.body["duplicate"], false);

        tokio::time::timeout(Duration::from_secs(3), async {
            while outcome_reads.load(Ordering::Relaxed) < 2
                || search_reads.load(Ordering::Relaxed) < 2
                || instance_reads.load(Ordering::Relaxed) < 2
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("accepted feedback schedules all replay source populations");
        let persisted = service.state.lock().await;
        assert_eq!(persisted.scout_replay_runs.len(), 1);
        let run = persisted.scout_replay_runs.values().next().unwrap();
        let run_id = run["runId"].as_str().unwrap().to_owned();
        assert!(run["exactProfileSourceCoverage"].is_object());
        assert!(run["exactProfileSourceCoverage"]["armScopedPortfolioEvidence"].is_object());
        assert!(run["coverage"]["armScopedPortfolioEvidenceStatus"].is_string());
        assert!(run["rollingOrigin"].is_object());
        assert!(run["rollingOrigin"]["exactProfileSelections"].is_array());
        assert!(run["certificates"].is_array());
        drop(persisted);
        let recovered = crate::load_state(&state_path).expect("scheduler replay survives reload");
        assert!(recovered.scout_replay_runs.contains_key(&run_id));
        assert!(recovered.scout_replay_runs[&run_id]["certificates"].is_array());

        scheduler.abort();
        let _ = scheduler.await;
        server_task.abort();
        let _ = server_task.await;
        let _ = std::fs::remove_file(&state_path);
        let _ = std::fs::remove_file(state_path.with_extension("sqlite-shm"));
        let _ = std::fs::remove_file(state_path.with_extension("sqlite-wal"));
    }

    #[test]
    fn replay_instance_aggregation_accepts_revisions_but_rejects_deleted_or_untracked_rows() {
        let body = |source_deletes| {
            serde_json::json!({
                "coverage": {
                    "status":"complete", "complete":true,
                    "totalDurableRecords":1, "returnedRecords":1,
                    "malformedRecords":0, "page":0, "pageSize":100,
                    "hasMore":false,
                    "sourceLineage": {
                        "schemaVersion":1, "status":"complete",
                        "sourceEpoch":"instance-epoch", "sourceCursorStart":2,
                        "sourceCursorEnd":4, "sourceCursorSequenceComplete":true,
                        "historyStartAtMs":100, "archiveCoverageComplete":true,
                        "archivedRecordsUnscanned":0, "archivedRecordsUnavailable":0,
                        "sourceEventCount":3, "sourceInsertCount":1,
                        "sourceRecordCount":1, "sourceUpdates":2,
                        "sourceDeletes":source_deletes
                    }
                },
                "instances":[{"decision_id":"decision-1", "source_epoch":"instance-epoch", "source_cursor":2, "source_event_id":"instance-epoch|2"}]
            })
        };
        let complete =
            aggregate_replay_instances(&BTreeMap::from([("live-momentum".to_owned(), body(0))]));
        assert_eq!(complete["coverage"]["complete"], true);
        assert_eq!(
            complete["coverage"]["sourceLineage"]["sourceRecordCount"],
            1
        );
        assert_eq!(complete["coverage"]["sourceLineage"]["sourceEventCount"], 3);
        assert_eq!(
            complete["instances"][0]["source_event_id"],
            "live-momentum|instance-epoch|2"
        );

        let deleted =
            aggregate_replay_instances(&BTreeMap::from([("live-momentum".to_owned(), body(1))]));
        assert_eq!(deleted["coverage"]["complete"], false);
        assert_eq!(
            deleted["coverage"]["sourceLineage"]["archiveCoverageComplete"],
            false
        );
    }

    fn active_assignment(id: &str) -> ScoutWorkAssignment {
        ScoutWorkAssignment {
            assignment_id: id.into(),
            strategy: Strategy::LiveMomentum,
            mode: ScoutWorkMode::Evaluate,
            symbol: "BTC-USDT".into(),
            parameters: BTreeMap::from([("minimum_momentum".into(), 0.5)]),
            candidate: serde_json::json!({"direction":"bullish"}),
        }
    }

    fn active_profile() -> StrategyProfile {
        StrategyProfile {
            profile_id: "profile-btc-v2".into(),
            version: 2,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([("minimum_momentum".into(), 0.5)]),
            learning_samples: 12,
            positive_samples: 8,
            realized_pnl: 1.25,
        }
    }

    #[test]
    fn learning_candidate_retains_exact_profile_source_and_parameters() {
        let profile = active_profile();
        let candidate = candidate_with_learning_lineage(
            serde_json::json!({
                "source_insight_event_id":"insights-event:scout-73",
                "horizon_seconds":300,
                "strategy_decision":{"strategy_parameters":{"minimum_momentum":0.5}}
            }),
            &profile,
            &serde_json::json!({}),
        );
        assert_eq!(
            candidate["source_insight_event_id"],
            "insights-event:scout-73"
        );
        assert_eq!(candidate["learning_profile_id"], "profile-btc-v2");
        assert_eq!(candidate["learning_profile_version"], 2);
        assert_eq!(
            candidate["learning_profile_parameters"]["minimum_momentum"],
            0.5
        );
        assert_eq!(candidate["horizon_seconds"], 300);
        assert_eq!(
            candidate["strategy_decision"]["strategy_parameters"]["minimum_momentum"],
            0.5
        );
    }

    #[test]
    fn learning_candidate_preserves_only_exact_structure_observation_lineage() {
        let profile = active_profile();
        let projection = serde_json::json!({
            "catalogue_id":"REV-2BAR",
            "detector_id":"REV-2BAR:v1",
            "detector_version":"REV-2BAR:v1",
            "variant_id":"default",
            "parameters_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "opportunity_cluster_id":null,
            "observed_at_ms":100,
            "occurred_at_ms":80,
            "detected_at_ms":90,
            "confirmed_at_ms":95,
            "expiry_at_ms":200,
            "opportunity_identity_version":0,
            "availability":"available",
            "market_stream_status":"continuous",
            "result":"match"
        });
        let observation = serde_json::json!({
            "schema_version":"structure_observation:v1",
            "catalogue_id":"REV-2BAR",
            "detector_id":"REV-2BAR:v1",
            "detector_version":"REV-2BAR:v1",
            "variant_id":"default",
            "parameters_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "opportunity_cluster_id":null,
            "observed_at_ms":100,
            "occurred_at_ms":80,
            "detected_at_ms":90,
            "confirmed_at_ms":95,
            "expiry_at_ms":200,
            "source_projection":projection
        });
        let signal = serde_json::json!({
            "structure_observation":observation,
            "structure_evidence_disposition":"incomplete"
        });
        let candidate = candidate_with_learning_lineage(
            serde_json::json!({"direction":"bullish"}),
            &profile,
            &signal,
        );
        assert_eq!(
            candidate["structure_observation"],
            signal["structure_observation"]
        );
        assert_eq!(candidate["structure_evidence_disposition"], "incomplete");

        let mut contradictory = signal;
        contradictory["structure_observation"]["detector_version"] =
            serde_json::json!("REV-3DRIVE:v1");
        contradictory["structure_attribution"] = serde_json::json!({
            "schema_version":"structure_attribution:v1",
            "catalogue_id":"REV-SFP",
            "detector_id":"REV-SFP:v1",
            "detector_version":"REV-SFP:v1"
        });
        let rejected = candidate_with_learning_lineage(
            serde_json::json!({"direction":"bullish"}),
            &profile,
            &contradictory,
        );
        assert!(rejected["structure_observation"].is_null());
        // Rejection does not rewrite a separate source-issued disposition or
        // overwrite any independently valid StructureAttribution.
        assert_eq!(rejected["structure_evidence_disposition"], "incomplete");
        assert_eq!(rejected["structure_attribution"]["catalogue_id"], "REV-SFP");
    }

    #[test]
    fn scout_worker_assignment_identity_changes_with_profile_version_and_horizon() {
        let id = |version, horizon| {
            scout_candidate_assignment_id(
                "insights-scout-evaluate-v1:batch",
                3,
                "BTC-USDT",
                "live-momentum",
                "profile-btc",
                version,
                "bullish",
                horizon,
            )
        };
        assert_ne!(id(2, Some(300)), id(3, Some(300)));
        assert_ne!(id(2, Some(300)), id(2, Some(900)));
        assert_eq!(id(2, Some(300)), id(2, Some(300)));
    }

    #[test]
    fn active_scout_assignment_snapshot_reports_authoritative_fields_and_bounds_size() {
        let hub = ScoutUpdateHub::new();
        hub.register_active_assignment(
            active_assignment("assignment-1"),
            Some(active_profile()),
            100,
        );
        let active = hub.active_assignment_snapshot(175);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0]["assignment_id"], "assignment-1");
        assert_eq!(active[0]["strategy"], "live-momentum");
        assert_eq!(active[0]["symbol"], "BTC-USDT");
        assert_eq!(active[0]["lifecycle_status"], "assigned");
        assert_eq!(active[0]["assigned_at_ms"], 100);
        assert_eq!(active[0]["elapsed_ms"], 75);
        assert_eq!(active[0]["profile"]["profile_id"], "profile-btc-v2");
        assert_eq!(active[0]["profile"]["version"], 2);
        assert_eq!(active[0]["profile"]["learning_samples"], 12);

        hub.register_active_assignment(active_assignment("assignment-2"), None, 110);
        let active = hub.active_assignment_snapshot(175);
        assert_eq!(active.len(), 2);
        assert!(active.iter().any(|row| row["profile"].is_null()));

        let empty = ScoutUpdateHub::new();
        assert!(empty.active_assignment_snapshot(175).is_empty());

        for index in 0..(MAX_ACTIVE_SCOUT_ACTIVITY_ITEMS + 8) {
            empty.register_active_assignment(
                active_assignment(&format!("bounded-{index}")),
                None,
                100,
            );
        }
        assert_eq!(
            empty.active_assignment_snapshot(175).len(),
            MAX_ACTIVE_SCOUT_ACTIVITY_ITEMS
        );
    }

    #[tokio::test]
    async fn candidate_batch_receipt_is_idempotent_across_restart_and_rejects_changed_payload() {
        let path = std::env::temp_dir().join(format!(
            "learning-scout-candidate-receipts-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms()
        ));
        let service = || ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: path.clone(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator =
            ScoutCoordinator::new(service(), "live-momentum=ws://127.0.0.1:1", Router::new())
                .unwrap();
        let sfp_parameters = BTreeMap::from([
            ("minimum_penetration_atr".to_owned(), 0.10),
            ("maximum_penetration_atr".to_owned(), 0.50),
            ("reclaim_bars".to_owned(), 3.0),
            ("post_confirmation_bars".to_owned(), 10.0),
            ("pivot_left".to_owned(), 2.0),
            ("pivot_right".to_owned(), 2.0),
        ]);
        let sfp_parameters_sha256 =
            strategy::StructureAttribution::parameters_sha256_for(&sfp_parameters);
        let request = ScoutCandidateBatch {
            request_id: "stable-receipt-source".into(),
            mode: ScoutWorkMode::Evaluate,
            signals: vec![
                serde_json::json!({
                    "symbol":"BTC-USDT",
                    "strategy_candidate":true,
                    "direction":"bullish",
                    "source_insight_event_id":"insights-event-001"
                }),
                serde_json::json!({
                    "symbol":"ETH-USDT",
                    "strategy_candidate":true,
                    "direction":"bearish",
                    "source_insight_event_id":"insights-event-002"
                }),
                serde_json::json!({
                    "test_only_synthetic":true,
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "strategy_candidate":false,
                    "direction":"bullish",
                    "market_regime":"trend",
                    "source_insight_event_id":"TEST_ONLY_SYNTHETIC:insights-event-rev-sfp-003",
                    "structure_attribution":{
                        "schema_version":"structure_attribution:v1",
                        "catalogue_id":"REV-SFP",
                        "detector_id":"REV-SFP:v1",
                        "detector_version":"REV-SFP:v1",
                        "variant_id":"default",
                        "parameters_sha256":sfp_parameters_sha256,
                        "parameters":sfp_parameters,
                        "opportunity_cluster_id":"test-only-synthetic-cluster-003",
                        "arm_role":"context",
                        "context":{
                            "timeframe":"60000ms","direction":"bullish",
                            "market_regime":"trend","horizon_seconds":300,
                            "level":100.0,"sweep_extreme":99.0,"target_level":102.0,
                            "atr_at_sweep":2.0,"penetration_atr":0.2,
                            "occurred_at_ms":10,"detected_at_ms":20,
                            "confirmed_at_ms":30,"expiry_at_ms":60,"confirmation_bars":1
                        }
                    }
                }),
            ],
        };
        let local_canonical_hash = canonical_scout_candidate_batch_payload_hash(&request).unwrap();
        let first_delivery = coordinator
            .coordinate_durable(request.clone())
            .await
            .unwrap();
        let first = first_delivery.result.clone();
        assert_eq!(
            first_delivery.payload_hash,
            hex_scout_candidate_batch_payload_hash(&local_canonical_hash),
            "Strategy and Learning must agree on canonical durable request hash"
        );
        let duplicate = coordinator
            .coordinate_durable(request.clone())
            .await
            .unwrap();
        assert_eq!(duplicate.result, first);
        assert_eq!(duplicate.payload_hash, first_delivery.payload_hash);
        assert_eq!(
            coordinator
                .candidate_batch_receipts
                .lock()
                .await
                .query_row(
                    "SELECT source_event_ids_json FROM learning_scout_candidate_receipts
                     WHERE request_id=?1",
                    [&request.request_id],
                    |row| row.get::<_, Vec<u8>>(0),
                )
                .unwrap(),
            br#"["insights-event-001","insights-event-002","TEST_ONLY_SYNTHETIC:insights-event-rev-sfp-003"]"#,
            "durable receipt must retain ordered source-event correlation"
        );
        assert_eq!(
            coordinator.candidate_batch_receipts.lock().await.query_row(
                "SELECT source_signals_json FROM learning_scout_candidate_receipts WHERE request_id=?1",
                [&request.request_id],
                |row| row.get::<_, Vec<u8>>(0),
            ).unwrap(),
            serde_json::to_vec(&request.signals).unwrap(),
            "receipt preserves exact ordered candidate signals with source IDs"
        );

        let legacy_payload = serialize_scout_candidate_batch_durable(&request).unwrap();
        let legacy_receipt_hash = sha2::Sha256::digest(&legacy_payload).to_vec();
        coordinator
            .candidate_batch_receipts
            .lock()
            .await
            .execute(
                "UPDATE learning_scout_candidate_receipts SET payload_hash=?2 WHERE request_id=?1",
                rusqlite::params![request.request_id, legacy_receipt_hash],
            )
            .unwrap();
        let legacy_receipt_delivery = coordinator
            .coordinate_durable(request.clone())
            .await
            .unwrap();
        assert_eq!(legacy_receipt_delivery.result, first);
        assert_eq!(
            legacy_receipt_delivery.payload_hash,
            hex_scout_candidate_batch_payload_hash(&sha2::Sha256::digest(&legacy_payload))
        );

        let restarted =
            ScoutCoordinator::new(service(), "live-momentum=ws://127.0.0.1:1", Router::new())
                .unwrap();
        let restarted_delivery = restarted.coordinate_durable(request.clone()).await.unwrap();
        assert_eq!(restarted_delivery.result, first);
        assert_eq!(
            restarted_delivery.payload_hash,
            legacy_receipt_delivery.payload_hash
        );
        assert_eq!(
            restarted.candidate_batch_receipts.lock().await.query_row(
                "SELECT source_signals_json FROM learning_scout_candidate_receipts WHERE request_id=?1",
                [&request.request_id],
                |row| row.get::<_, Vec<u8>>(0),
            ).unwrap(),
            serde_json::to_vec(&request.signals).unwrap(),
            "receipt source payload survives coordinator restart"
        );
        restarted
            .coordinate_legacy_candidate_batch(ScoutCandidateBatch {
                request_id: "legacy-candidate-batch".into(),
                mode: ScoutWorkMode::Evaluate,
                signals: vec![serde_json::json!({
                    "symbol":"BTC-USDT",
                    "strategy_candidate":true
                })],
            })
            .await
            .unwrap();
        assert_eq!(
            restarted
                .candidate_batch_receipts
                .lock()
                .await
                .query_row(
                    "SELECT COUNT(*) FROM learning_scout_candidate_receipts",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            1,
            "legacy senders must not fill the durable receipt store"
        );

        let mut changed = request.clone();
        changed.signals[0]["direction"] = serde_json::json!("bearish");
        assert!(restarted.coordinate_durable(changed).await.is_err());

        restarted
            .acknowledge_candidate_batch(&request.request_id, &legacy_receipt_delivery.payload_hash)
            .await
            .unwrap();
        restarted
            .acknowledge_candidate_batch(&request.request_id, &legacy_receipt_delivery.payload_hash)
            .await
            .expect("repeated acknowledgement should be idempotent");
        assert_eq!(
            restarted
                .candidate_batch_receipts
                .lock()
                .await
                .query_row(
                    "SELECT source_event_ids_json, source_signals_json FROM learning_scout_candidate_receipts
                     WHERE request_id=?1",
                    [&request.request_id],
                    |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
                )
                .unwrap(),
            (
                br#"["insights-event-001","insights-event-002","TEST_ONLY_SYNTHETIC:insights-event-rev-sfp-003"]"#.to_vec(),
                serde_json::to_vec(&request.signals).unwrap()
            ),
            "acknowledgement retains source IDs and exact signals until receipt TTL"
        );
        drop(restarted);
        drop(coordinator);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn candidate_batch_receipt_ttl_prunes_only_completed_records() {
        let path = std::env::temp_dir().join(format!(
            "learning-scout-candidate-receipt-ttl-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms()
        ));
        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: path.clone(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator =
            ScoutCoordinator::new(service, "live-momentum=ws://127.0.0.1:1", Router::new())
                .unwrap();
        {
            let connection = coordinator.candidate_batch_receipts.lock().await;
            connection
                .execute(
                    "INSERT INTO learning_scout_candidate_receipts
                         (request_id, payload_hash, result_json, completed_at_ms, acknowledged_at_ms)
                     VALUES ('expired', ?1, X'7B7D', 1, 1)",
                    [vec![7_u8; 32]],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO learning_scout_candidate_receipts
                         (request_id, payload_hash, result_json, completed_at_ms)
                     VALUES ('pending', ?1, NULL, NULL)",
                    [vec![8_u8; 32]],
                )
                .unwrap();
        }
        coordinator
            .coordinate(ScoutCandidateBatch {
                request_id: "ttl-trigger".into(),
                mode: ScoutWorkMode::Evaluate,
                signals: vec![serde_json::json!({
                    "symbol":"BTC-USDT",
                    "strategy_candidate":true
                })],
            })
            .await
            .unwrap();
        let connection = coordinator.candidate_batch_receipts.lock().await;
        let expired_count = connection
            .query_row(
                "SELECT COUNT(*) FROM learning_scout_candidate_receipts WHERE request_id='expired'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        let pending_count = connection
            .query_row(
                "SELECT COUNT(*) FROM learning_scout_candidate_receipts WHERE request_id='pending'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(expired_count, 0);
        assert_eq!(pending_count, 1);
        drop(connection);
        drop(coordinator);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn candidate_receipt_capacity_prunes_only_acknowledged_rows() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE learning_scout_candidate_receipts (
                    request_id TEXT PRIMARY KEY,
                    payload_hash BLOB NOT NULL,
                    source_event_ids_json BLOB NOT NULL,
                    source_signals_json BLOB NOT NULL,
                    result_json BLOB,
                    completed_at_ms INTEGER,
                    acknowledged_at_ms INTEGER
                );
                INSERT INTO learning_scout_candidate_receipts VALUES
                    ('acknowledged', X'01', X'5B5D', X'5B5D', X'7B7D', 1, 1),
                    ('pending', X'02', X'5B5D', X'5B5D', NULL, NULL, NULL);",
            )
            .unwrap();

        prune_acknowledged_candidate_receipts(&connection, 1, 0, 2, usize::MAX).unwrap();

        let remaining = connection
            .prepare("SELECT request_id FROM learning_scout_candidate_receipts ORDER BY request_id")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(remaining, vec!["pending"]);
    }

    #[test]
    fn candidate_receipt_reconciliation_preserves_rows_in_durable_outbox() {
        let mut connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE learning_scout_candidate_receipts (
                    request_id TEXT PRIMARY KEY,
                    payload_hash BLOB NOT NULL,
                    source_event_ids_json BLOB NOT NULL,
                    source_signals_json BLOB NOT NULL,
                    result_json BLOB,
                    completed_at_ms INTEGER,
                    acknowledged_at_ms INTEGER
                );
                INSERT INTO learning_scout_candidate_receipts VALUES
                    ('legacy-consumed', X'01', X'5B5D', X'5B5D', X'7B7D', 1, NULL),
                    ('pending-consumed', X'02', X'5B5D', X'5B5D', X'7B7D', 1, NULL),
                    ('pending-incomplete', X'03', X'5B5D', X'5B5D', NULL, NULL, NULL),
                    ('already-acknowledged', X'04', X'5B5D', X'5B5D', X'7B7D', 1, 10);
                CREATE TEMP TABLE receipt_ack_update_log(request_id TEXT NOT NULL);
                CREATE TEMP TRIGGER log_receipt_ack_updates
                AFTER UPDATE OF acknowledged_at_ms ON learning_scout_candidate_receipts
                BEGIN
                    INSERT INTO receipt_ack_update_log(request_id) VALUES (OLD.request_id);
                END;",
            )
            .unwrap();

        let pending_ids = vec![
            "pending-consumed".to_owned(),
            "pending-incomplete".to_owned(),
        ];
        let newly_acknowledged = reconcile_completed_candidate_receipt_acknowledgements(
            &mut connection,
            &pending_ids,
            100,
        )
        .unwrap();

        assert_eq!(newly_acknowledged, 1);
        let acknowledgements = connection
            .prepare(
                "SELECT request_id, acknowledged_at_ms
                 FROM learning_scout_candidate_receipts ORDER BY request_id",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            acknowledgements,
            vec![
                ("already-acknowledged".into(), Some(10)),
                ("legacy-consumed".into(), Some(100)),
                ("pending-consumed".into(), None),
                ("pending-incomplete".into(), None),
            ]
        );

        let update_count_after_first_reconciliation = connection
            .query_row("SELECT COUNT(*) FROM receipt_ack_update_log", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(update_count_after_first_reconciliation, 1);

        let newly_acknowledged = reconcile_completed_candidate_receipt_acknowledgements(
            &mut connection,
            &pending_ids,
            200,
        )
        .unwrap();
        assert_eq!(newly_acknowledged, 0);
        let update_count_after_repeat = connection
            .query_row("SELECT COUNT(*) FROM receipt_ack_update_log", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(
            update_count_after_repeat,
            update_count_after_first_reconciliation
        );
    }

    #[test]
    fn candidate_source_event_receipt_rejects_invalid_ids() {
        let signals = vec![serde_json::json!({
            "source_insight_event_id":"insights:\ninvalid"
        })];
        assert!(candidate_source_event_ids_json(&signals).is_err());
        let legacy_signals = vec![serde_json::json!({"symbol":"BTC-USDT"})];
        assert_eq!(
            candidate_source_event_ids_json(&legacy_signals).unwrap(),
            b"[null]"
        );
    }

    #[tokio::test]
    async fn candidate_receipt_migrates_legacy_rows_with_empty_source_mapping() {
        let path = std::env::temp_dir().join(format!(
            "learning-scout-candidate-receipt-migration-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms()
        ));
        let legacy = rusqlite::Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE learning_scout_candidate_receipts (
                    request_id TEXT PRIMARY KEY,
                    payload_hash BLOB NOT NULL,
                    result_json BLOB,
                    completed_at_ms INTEGER
                );
                INSERT INTO learning_scout_candidate_receipts
                    (request_id, payload_hash, result_json, completed_at_ms)
                VALUES ('legacy', X'0102', X'7B7D', 42);",
            )
            .unwrap();
        drop(legacy);

        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: path.clone(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator =
            ScoutCoordinator::new(service, "live-momentum=ws://127.0.0.1:1", Router::new())
                .unwrap();
        let connection = coordinator.candidate_batch_receipts.lock().await;
        let (mapping, signals, hash, completed): (Vec<u8>, Vec<u8>, Vec<u8>, i64) = connection
            .query_row(
                "SELECT source_event_ids_json, source_signals_json, payload_hash, completed_at_ms
                 FROM learning_scout_candidate_receipts WHERE request_id='legacy'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(mapping, b"[]");
        assert_eq!(signals, b"[]");
        assert_eq!(hash, vec![1, 2]);
        assert_eq!(completed, 42);
        drop(connection);
        drop(coordinator);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn candidate_receipt_source_signals_count_toward_existing_byte_cap() {
        let path = std::env::temp_dir().join(format!(
            "learning-scout-candidate-receipt-cap-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms()
        ));
        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: path.clone(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator =
            ScoutCoordinator::new(service, "live-momentum=ws://127.0.0.1:1", Router::new())
                .unwrap();
        coordinator
            .candidate_batch_receipts
            .lock()
            .await
            .execute(
                "INSERT INTO learning_scout_candidate_receipts
                    (request_id, payload_hash, source_signals_json)
                 VALUES ('fills-cap', ?1, zeroblob(?2))",
                rusqlite::params![vec![1_u8; 32], MAX_CANDIDATE_BATCH_RECEIPT_BYTES as i64],
            )
            .unwrap();
        assert!(
            coordinator
                .begin_candidate_batch_receipt("over-cap", &[2; 32], &[3; 32], b"[]", b"[]")
                .await
                .is_err()
        );
        drop(coordinator);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn context_coverage_separates_directional_history_and_request_states() {
        assert_eq!(context_direction_scope("BULLISH"), Some("long"));
        assert_eq!(context_direction_scope("short"), Some("short"));
        assert_eq!(context_direction_scope("neutral"), None);
        let context_learning = serde_json::json!({
            "long:trend:BTC-USDT:live-momentum": {"learning_samples": 4},
            "short:trend:BTC-USDT:live-momentum": {"learning_samples": 2},
            "long:range:ETH-USDT:live-range-mean-reversion": {"learning_samples": 1},
            "scout:v1:long:trend:BTC-USDT:live-momentum:trade": {"learning_samples": 3},
        });
        let evidence_requests = vec![
            serde_json::json!({
                "request_key": "BTC-USDT|live-momentum|profile:btc-v1|regime:trend|horizon:60",
                "request": {"request_id": "request-1", "status": "queued"},
            }),
            serde_json::json!({
                "request_key": "BTC-USDT|live-momentum|profile:btc-v1|regime:trend|horizon:60|direction:4:long",
                "request": {"request_id": "request-2", "status": "completed", "direction_scope": "long"},
            }),
        ];
        let walk_forward = BTreeMap::from([(
            "BTC-USDT|live-momentum|profile:btc-v1|regime:trend|horizon:60|direction:long".into(),
            serde_json::json!({"sampleCount": 3, "effectiveSampleSize": 2.5, "freshnessStatus": "fresh"}),
        )]);
        let symbols = BTreeSet::from(["BTC-USDT".to_owned(), "ETH-USDT".to_owned()]);
        let strategies = vec![
            "live-momentum".to_owned(),
            "live-range-mean-reversion".to_owned(),
        ];

        let coverage = context_walk_forward_coverage(
            &context_learning,
            &evidence_requests,
            &walk_forward,
            &symbols,
            &strategies,
        );

        let contexts = coverage["contexts"].as_array().unwrap();
        assert_eq!(
            coverage["context_history_scope"],
            "directional_scout_priority_only"
        );
        assert_eq!(
            coverage["quantitative_eligibility"],
            "blocked_pending_directional_fold_validation"
        );
        assert!(
            coverage["evidence_request_dimensions"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("direction"))
        );
        let long = contexts
            .iter()
            .find(|row| row["context_id"] == "long:trend:BTC-USDT:live-momentum")
            .unwrap();
        let short = contexts
            .iter()
            .find(|row| row["context_id"] == "short:trend:BTC-USDT:live-momentum")
            .unwrap();
        let range = contexts
            .iter()
            .find(|row| row["context_id"] == "long:range:ETH-USDT:live-range-mean-reversion")
            .unwrap();

        assert_eq!(coverage["context_count"], 4);
        assert_eq!(long["context_dimensions"]["direction"], "long");
        assert_eq!(short["context_dimensions"]["direction"], "short");
        assert_eq!(long["context_dimensions"]["market_regime"], "trend");
        assert_eq!(
            long["walk_forward_history_status"],
            "not_validated_by_scout_priority_coverage"
        );
        assert_eq!(
            long["context_acquisition_status"],
            "direction_scoped_request_present"
        );
        assert_eq!(long["directional_scout_coverage"][0]["sample_count"], 3);
        assert_eq!(
            short["context_acquisition_status"],
            "profile_regime_request_present_direction_unscoped"
        );
        assert_eq!(long["matching_profile_request_count"], 2);
        assert!(
            long["matching_profile_requests"]
                .as_array()
                .unwrap()
                .iter()
                .any(|request| request["direction_scope"] == "long"
                    && request["horizon_seconds"] == "60")
        );
        assert!(
            long["matching_profile_requests"]
                .as_array()
                .unwrap()
                .iter()
                .any(|request| request["direction_scope"] == "unscoped")
        );
        assert_eq!(
            range["context_acquisition_status"],
            "no_matching_profile_regime_request"
        );
        let scout = contexts
            .iter()
            .find(|row| row["context_id"] == "scout:v1:long:trend:BTC-USDT:live-momentum:trade")
            .unwrap();
        assert_eq!(scout["context_source"], "scout");
        assert_eq!(scout["context_dimensions"]["direction"], "long");
    }

    #[test]
    fn replay_history_status_distinguishes_exhaustion_truncation_and_unavailability() {
        assert_eq!(
            replay_history_status(true, false, 0, 0, false, 0),
            "exhausted"
        );
        assert_eq!(
            replay_history_status(false, true, 0, 0, false, 0),
            "scanning"
        );
        assert_eq!(
            replay_history_status(false, false, 1, 0, false, 0),
            "truncated"
        );
        assert_eq!(
            replay_history_status(false, false, 0, 1, false, 0),
            "unavailable"
        );
        assert_eq!(
            replay_history_status(false, false, 0, 0, true, 1),
            "truncated"
        );
        assert_eq!(
            replay_history_status(true, false, 0, 0, false, 1),
            "complete"
        );
    }

    #[test]
    fn strategy_snapshot_retains_only_v3_exact_context_profile_certificates() {
        let key = "profile-1|regime:trend|direction:long|horizon:strategy_exit_unconditioned";
        let snapshot = serde_json::json!({
            "profiles":[{"profile_id":"profile-1","strategy":"live-momentum","symbol":"BTC-USDT"}],
            "walk_forward_evidence":{
                (key):{"evidenceContractVersion":3,"historyCoverage":"complete"},
                "profile-1|regime:trend":{"evidenceContractVersion":3},
                "profile-1|regime:trend|direction:short|horizon:strategy_exit_unconditioned":{"evidenceContractVersion":2},
                "profile-2|regime:trend|direction:long|horizon:strategy_exit_unconditioned":{"evidenceContractVersion":3}
            },
            "scout_parameter_variants":[],
            "structure_policies":[
                {"policy_id":"momentum-policy","policy_version":2,"strategy":"live-momentum"},
                {"policy_id":"flow-policy","policy_version":1,"strategy":"live-trade-flow"}
            ],
            "structure_policy_assessments":[
                {"evidence_run_id":"momentum-run","strategy":"live-momentum"},
                {"evidence_run_id":"flow-run","strategy":"live-trade-flow"}
            ],
            "structure_policy_assessments_truncated":false
        });
        let scoped = strategy_profile_snapshot(&snapshot, Strategy::LiveMomentum);
        assert_eq!(scoped["scoped_strategy"], "live-momentum");
        assert_eq!(
            scoped["walk_forward_evidence"].as_object().unwrap().len(),
            1
        );
        assert!(scoped["walk_forward_evidence"][key].is_object());
        assert_eq!(scoped["structure_policies"].as_array().unwrap().len(), 1);
        assert_eq!(
            scoped["structure_policies"][0]["policy_id"],
            "momentum-policy"
        );
        assert_eq!(
            scoped["structure_policy_assessments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            scoped["structure_policy_assessments"][0]["evidence_run_id"],
            "momentum-run"
        );
    }

    #[test]
    fn learning_snapshot_delivery_is_startup_and_change_driven_with_failure_replay() {
        // A missing prior publication is the startup recovery path, and a
        // changed durable snapshot is the only normal publication trigger.
        assert!(learning_snapshot_publish_due(None, 11, false));
        assert!(learning_snapshot_publish_due(Some(11), 12, false));
        assert!(!learning_snapshot_publish_due(Some(11), 11, false));

        // If persistence succeeded but delivery failed, retry the latest
        // persisted snapshot even when its content hash did not change.
        assert!(learning_snapshot_publish_due(Some(11), 11, true));
    }

    #[test]
    fn merged_strategy_snapshots_replace_only_their_structure_policy_scope() {
        let previous = serde_json::json!({
            "profiles":[],"scout_parameter_variants":[],"walk_forward_evidence":{},
            "structure_policies":[
                {"policy_id":"old-momentum","policy_version":1,"profile_id":"p1","strategy":"live-momentum"},
                {"policy_id":"flow-policy","policy_version":1,"profile_id":"p2","strategy":"live-trade-flow"}
            ],
            "structure_policy_assessments":[
                {"evidence_run_id":"old-momentum-run","profile_id":"p1","profile_version":1,"symbol":"BTC-USDT","strategy":"live-momentum","identity":{"catalogue_id":"REV-SFP"},"action_sha256":"sha256:old"},
                {"evidence_run_id":"flow-run","profile_id":"p2","profile_version":1,"symbol":"BTC-USDT","strategy":"live-trade-flow","identity":{"catalogue_id":"REV-SFP"},"action_sha256":"sha256:flow"}
            ],
            "structure_policy_assessments_truncated":false
        });
        let incoming = serde_json::json!({
            "scoped_strategy":"live-momentum",
            "profiles":[],"scout_parameter_variants":[],"walk_forward_evidence":{},
            "structure_policies":[
                {"policy_id":"new-momentum","policy_version":2,"profile_id":"p1","strategy":"live-momentum"}
            ],
            "structure_policy_assessments":[],
            "structure_policy_assessments_truncated":false
        });
        let merged = merge_profile_snapshots(Some(&previous), incoming);
        let policies = merged["structure_policies"].as_array().unwrap();
        assert_eq!(policies.len(), 2);
        assert!(
            policies
                .iter()
                .any(|policy| policy["policy_id"] == "new-momentum")
        );
        assert!(
            policies
                .iter()
                .any(|policy| policy["policy_id"] == "flow-policy")
        );
        assert!(
            !policies
                .iter()
                .any(|policy| policy["policy_id"] == "old-momentum")
        );
        let assessments = merged["structure_policy_assessments"].as_array().unwrap();
        assert_eq!(assessments.len(), 1);
        assert_eq!(assessments[0]["evidence_run_id"], "flow-run");
        assert!(merged.get("scoped_strategy").is_none());
    }

    #[tokio::test]
    async fn paired_replay_config_and_fold_assignment_are_persisted_by_run_id() {
        let path = std::env::temp_dir().join(format!(
            "learning-scout-replay-run-{}-{}.json",
            std::process::id(),
            crate::now_ms()
        ));
        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: path.clone(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator =
            ScoutCoordinator::new(service, "live-momentum=ws://127.0.0.1:1", Router::new())
                .unwrap();
        let replay = serde_json::json!({
            "runId":"scout-replay-v1-fnv1a64:test",
            "datasetHash":"fnv1a64:test",
            "configVersion":1,
            "configHash":"fnv1a64:config",
            "status":"incomplete",
            "coverage":{"matchedPairs":2},
            "rollingOrigin":{"folds":[{"foldIndex":0,"evaluationPairIds":["pair-1"]}]},
            "certificates":[{"certificateId":"cert-exact-test","status":"validated","profileId":"profile-1"}],
            "exactProfileSourceCoverage":{
                "schemaVersion":1,
                "cohorts":[{"profileId":"profile-1","profileVersion":3,"historyCoverage":"partial","costCoverage":"partial","searchFamilyCoverage":"unknown"}]
            },
            "structureCatalogueCoverage":{"registry_count":55,"catalogue":[]},
            "structurePolicyAssessments":[{"profile_id":"profile-1","profile_version":3,"disposition":"incomplete"}],
            "structurePolicyAssessmentsTruncated":false
        });
        coordinator.persist_scout_replay_run(&replay).await.unwrap();
        let state = crate::load_state(&path).unwrap();
        let run = &state.scout_replay_runs["scout-replay-v1-fnv1a64:test"];
        assert_eq!(run["configHash"], "fnv1a64:config");
        assert_eq!(run["datasetHash"], "fnv1a64:test");
        assert_eq!(run["structureCatalogueCoverage"]["registry_count"], 55);
        assert_eq!(
            run["structurePolicyAssessments"][0]["profile_id"],
            "profile-1"
        );
        assert_eq!(run["structurePolicyAssessmentsTruncated"], false);
        assert_eq!(
            run["rollingOrigin"]["folds"][0]["evaluationPairIds"][0],
            "pair-1"
        );
        assert_eq!(
            run["exactProfileSourceCoverage"]["cohorts"][0]["profileId"],
            "profile-1"
        );
        assert_eq!(run["coverageObservedAtMs"].as_u64().is_some(), true);
        let mut refreshed_replay = replay.clone();
        refreshed_replay["exactProfileSourceCoverage"]["cohorts"][0]["historyCoverage"] =
            serde_json::json!("complete");
        coordinator
            .persist_scout_replay_run(&refreshed_replay)
            .await
            .unwrap();
        let refreshed_state = crate::load_state(&path).unwrap();
        assert_eq!(
            refreshed_state.scout_replay_runs["scout-replay-v1-fnv1a64:test"]["exactProfileSourceCoverage"]
                ["cohorts"][0]["historyCoverage"],
            "complete"
        );
        let listed = coordinator
            .local_route(ScoutCoordinatorRouteCommand {
                request_id: "list-replay-runs".into(),
                strategy: None,
                method: ScoutWorkerHttpMethod::Get,
                path: "/scout-replay/runs".into(),
                payload: serde_json::Value::Null,
            })
            .await
            .unwrap();
        assert_eq!(listed.body["runs"].as_array().unwrap().len(), 1);
        assert_eq!(
            listed.body["runs"][0]["runId"],
            "scout-replay-v1-fnv1a64:test"
        );
        assert_eq!(
            listed.body["runs"][0]["exactProfileSourceCoverage"]["cohorts"][0]["historyCoverage"],
            "complete"
        );
        let resolved = coordinator
            .local_route(ScoutCoordinatorRouteCommand {
                request_id: "resolve-replay-certificate".into(),
                strategy: None,
                method: ScoutWorkerHttpMethod::Get,
                path: "/scout-replay/certificate?certificate_id=cert-exact-test".into(),
                payload: serde_json::Value::Null,
            })
            .await
            .unwrap();
        assert_eq!(resolved.status, 200);
        assert_eq!(resolved.body["profileId"], "profile-1");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn replay_outcomes_route_targets_all_configured_workers() {
        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: PathBuf::new(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator = ScoutCoordinator::new(
            service,
            "live-momentum=ws://momentum:10200;dated-futures-carry=ws://carry:10200",
            Router::new(),
        )
        .unwrap();
        let command = ScoutCoordinatorRouteCommand {
            request_id: "replay-route-test".into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path: "/replay/outcomes".into(),
            payload: serde_json::Value::Null,
        };
        let targets = coordinator.route_targets(&command).await.unwrap();
        assert_eq!(targets, vec![Strategy::DatedCarry, Strategy::LiveMomentum]);
        let search_command = ScoutCoordinatorRouteCommand {
            path: "/replay/searches".into(),
            ..command
        };
        let search_targets = coordinator.route_targets(&search_command).await.unwrap();
        assert_eq!(
            search_targets,
            vec![Strategy::DatedCarry, Strategy::LiveMomentum]
        );
        let funnel_targets = coordinator
            .route_targets(&ScoutCoordinatorRouteCommand {
                request_id: "scout-funnel-test".into(),
                strategy: None,
                method: ScoutWorkerHttpMethod::Get,
                path: "/decision-funnel?window=24h".into(),
                payload: serde_json::Value::Null,
            })
            .await
            .unwrap();
        assert_eq!(
            funnel_targets,
            vec![Strategy::DatedCarry, Strategy::LiveMomentum]
        );
    }

    #[test]
    fn worker_route_fanout_capacity_covers_the_strategy_catalog() {
        let strategy_count = Strategy::all().count();
        assert!(
            strategy_count <= MAX_SCOUT_WORKER_ROUTE_FANOUT,
            "all configured Scout workers must fit in one concurrent fanout wave"
        );
    }

    #[test]
    fn status_worker_route_uses_bounded_parallel_fanout() {
        assert!(worker_route_uses_parallel_fanout("/status"));
        assert!(!worker_route_uses_parallel_fanout("/configuration"));
    }

    #[test]
    fn decision_funnel_fanout_preserves_per_strategy_populations_and_partial_coverage() {
        let command = ScoutCoordinatorRouteCommand {
            request_id: "funnel-aggregate-test".into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path: "/decision-funnel?window=24h&group_by=pair&detail_source=planner_candidates&page=2&page_size=10".into(),
            payload: serde_json::Value::Null,
        };
        let results = vec![
            ScoutWorkerRouteResult {
                request_id: "funnel-aggregate-test:live-momentum".into(),
                strategy: Strategy::LiveMomentum,
                status: 200,
                body: serde_json::json!({
                    "populations": {
                        "planner": {"requests": 2, "complete": true},
                        "simulatedInstances": {"records": 1, "complete": true},
                        "evaluatedOutcomes": {"records": 0, "complete": false}
                    },
                    "groups": [{"key": "BTC-USDT / alpha"}],
                    "items": [{"request_id": "req-1", "candidate_id": "input:0"}]
                }),
                elapsed_ms: None,
            },
            ScoutWorkerRouteResult {
                request_id: "funnel-aggregate-test:dated-futures-carry".into(),
                strategy: Strategy::DatedCarry,
                status: 503,
                body: serde_json::json!({"error": "worker timeout"}),
                elapsed_ms: None,
            },
        ];

        let response = aggregate_route_results(command, results);
        assert_eq!(response.status, 200);
        assert_eq!(response.body["requested"]["window"], "24h");
        assert_eq!(response.body["requested"]["groupBy"], "pair");
        assert_eq!(
            response.body["requested"]["detailSource"],
            "planner_candidates"
        );
        assert_eq!(response.body["requested"]["page"], 2);
        assert_eq!(response.body["requested"]["pageSize"], 10);
        assert_eq!(response.body["coverage"]["complete"], false);
        assert_eq!(response.body["coverage"]["targetWorkers"], 2);
        assert_eq!(response.body["coverage"]["respondedWorkers"], 1);
        assert_eq!(response.body["coverage"]["failedWorkers"], 1);
        assert_eq!(response.body["coverage"]["incompleteWorkers"], 1);
        assert_eq!(
            response.body["coverage"]["incompleteStrategies"][0]["strategy"],
            "live-momentum"
        );
        assert_eq!(
            response.body["byStrategy"]["live-momentum"]["data"]["populations"]["planner"]["requests"],
            2
        );
        assert_eq!(
            response.body["byStrategy"]["dated-futures-carry"]["status"],
            503
        );
        assert!(response.body["byStrategy"]["dated-futures-carry"]["data"].is_null());
        assert_eq!(
            response.body["workerErrors"][0]["strategy"],
            "dated-futures-carry"
        );
        assert!(response.body.get("populations").is_none());

        let no_workers = aggregate_decision_funnel_route(
            ScoutCoordinatorRouteCommand {
                request_id: "funnel-no-workers".into(),
                strategy: None,
                method: ScoutWorkerHttpMethod::Get,
                path: "/decision-funnel".into(),
                payload: serde_json::Value::Null,
            },
            Vec::new(),
        );
        assert_eq!(no_workers.body["coverage"]["complete"], false);
        assert_eq!(
            no_workers.body["coverage"]["reason"],
            "no_configured_workers"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn decision_funnel_worker_timeout_is_bounded_and_keeps_fast_worker_rows() {
        struct FunnelWorker {
            response_delay: Duration,
        }

        #[rsocket_rust::async_trait]
        impl RSocket for FunnelWorker {
            async fn metadata_push(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
                let request: ScoutWorkerRequest =
                    serde_json::from_slice(request.data().context("missing request data")?)?;
                let ScoutWorkerRequest::Route(request) = request else {
                    bail!("expected worker route")
                };
                tokio::time::sleep(self.response_delay).await;
                let worker = request.strategy.as_str().to_owned();
                let response = ScoutWorkerResponse::Route(ScoutWorkerRouteResult {
                    request_id: request.request_id,
                    strategy: request.strategy,
                    status: 200,
                    body: serde_json::json!({
                        "populations": {
                            "planner": {"count": 1, "complete": true},
                            "simulatedInstances": {"records": 0, "complete": true},
                            "evaluatedOutcomes": {"records": 0, "complete": true}
                        },
                        "groups": [{"key": format!("source:{worker}")}],
                        "items": [{"candidate_id": format!("{worker}:candidate")}]
                    }),
                    elapsed_ms: None,
                });
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response)?)
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(stream::empty())
            }

            fn request_channel(
                &self,
                requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                requests
            }
        }

        struct RestoreDecisionFunnelTimeout(Option<std::ffi::OsString>);
        impl Drop for RestoreDecisionFunnelTimeout {
            fn drop(&mut self) {
                unsafe {
                    match self.0.take() {
                        Some(value) => {
                            std::env::set_var("LEARNING_DECISION_FUNNEL_WORKER_TIMEOUT_MS", value)
                        }
                        None => std::env::remove_var("LEARNING_DECISION_FUNNEL_WORKER_TIMEOUT_MS"),
                    }
                }
            }
        }

        struct FunnelWorkerTask(Option<tokio::task::JoinHandle<()>>);
        impl FunnelWorkerTask {
            async fn abort_and_wait(mut self) {
                if let Some(task) = self.0.take() {
                    task.abort();
                    let _ = task.await;
                }
            }
        }
        impl Drop for FunnelWorkerTask {
            fn drop(&mut self) {
                if let Some(task) = self.0.as_ref() {
                    task.abort();
                }
            }
        }

        const CONFIGURED_TIMEOUT: Duration = Duration::from_millis(250);
        let previous_timeout = std::env::var_os("LEARNING_DECISION_FUNNEL_WORKER_TIMEOUT_MS");
        let _restore_timeout = RestoreDecisionFunnelTimeout(previous_timeout);
        unsafe {
            std::env::set_var(
                "LEARNING_DECISION_FUNNEL_WORKER_TIMEOUT_MS",
                CONFIGURED_TIMEOUT.as_millis().to_string(),
            );
        }

        async fn start_worker(response_delay: Duration) -> (String, FunnelWorkerTask) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            drop(listener);
            let server = RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(address.to_string()))
                .acceptor(Box::new(move |_setup, _socket| {
                    Ok(Box::new(FunnelWorker { response_delay }))
                }))
                .serve();
            let task = tokio::spawn(async move {
                server
                    .await
                    .expect("deterministic funnel worker server runs");
            });
            tokio::time::sleep(Duration::from_millis(20)).await;
            (format!("ws://{address}"), FunnelWorkerTask(Some(task)))
        }

        let (fast_endpoint, fast_server) = start_worker(Duration::from_millis(10)).await;
        let (slow_endpoint, slow_server) = start_worker(Duration::from_secs(1)).await;
        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: PathBuf::new(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let mut coordinator = ScoutCoordinator::new(
            service,
            &format!("live-momentum={fast_endpoint};live-order-book={slow_endpoint}"),
            Router::new(),
        )
        .unwrap();
        coordinator.enabled = true;
        let command = ScoutCoordinatorRouteCommand {
            request_id: "decision-funnel-timeout-test".into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path: "/decision-funnel?window=24h&group_by=pair&page=0&page_size=20".into(),
            payload: serde_json::Value::Null,
        };

        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            coordinator.route_worker_command(command),
        )
        .await
        .expect("the Funnel view must not wait for the delayed worker")
        .unwrap();
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_millis(500),
            "configured {CONFIGURED_TIMEOUT:?} deadline was exceeded: {elapsed:?}"
        );
        assert_eq!(result.status, 200);
        assert_eq!(result.body["coverage"]["complete"], false);
        assert_eq!(result.body["coverage"]["targetWorkers"], 2);
        assert_eq!(result.body["coverage"]["respondedWorkers"], 1);
        assert_eq!(result.body["coverage"]["failedWorkers"], 1);
        assert_eq!(
            result.body["byStrategy"]["live-momentum"]["data"]["items"][0]["candidate_id"],
            "live-momentum:candidate",
            "the completed worker population remains visible"
        );
        let timeout_worker = result.body["workerErrors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|worker| worker["strategy"] == "live-order-book")
            .expect("the delayed worker is attributed in the partial result");
        assert_eq!(timeout_worker["status"], 503);
        assert!(
            timeout_worker["error"]
                .as_str()
                .is_some_and(|error| error.contains("timed out"))
        );
        assert_eq!(
            result.body["byStrategy"]["live-order-book"]["data"],
            serde_json::Value::Null
        );

        for endpoint in [&fast_endpoint, &slow_endpoint] {
            scout_worker_client_pool()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(endpoint);
        }
        fast_server.abort_and_wait().await;
        slow_server.abort_and_wait().await;
    }

    #[test]
    fn paired_return_stream_is_an_allowed_learning_route() {
        assert!(learning_route_allowed(
            "/decision-funnel",
            ScoutWorkerHttpMethod::Get
        ));
        assert!(learning_route_allowed(
            "/scout-replay/paired-returns",
            ScoutWorkerHttpMethod::Get
        ));
        assert!(learning_route_allowed(
            "/scout-replay/runs",
            ScoutWorkerHttpMethod::Get
        ));
        assert!(learning_route_allowed(
            "/evidence-requests",
            ScoutWorkerHttpMethod::Get
        ));
        assert!(learning_route_allowed(
            "/evidence-gains",
            ScoutWorkerHttpMethod::Get
        ));
        assert!(learning_route_allowed(
            "/scout-feedback-ingress",
            ScoutWorkerHttpMethod::Get
        ));
        assert!(!learning_route_allowed(
            "/scout-feedback-ingress",
            ScoutWorkerHttpMethod::Post
        ));
        assert!(!learning_route_allowed(
            "/evidence-gains",
            ScoutWorkerHttpMethod::Post
        ));
    }

    #[test]
    fn actual_trade_lineage_join_recovers_persisted_rows_idempotently_and_rejects_synthetic() {
        let profile = StrategyProfile {
            profile_id: "profile-v3".into(),
            version: 3,
            symbol: "BTC-USD".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::new(),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let synthetic_evidence: strategy::ExecutableAlternativeEvidence =
            serde_json::from_value(serde_json::json!({
                "schema_version":1,"symbol":"BTC-USD",
                "opportunity_cluster_id":"cluster-1","comparison_id":"comparison-1",
                "arm_id":"candidate-arm","arm_role":"candidate",
                "signal_timestamp_ms":100,"decision_timestamp_ms":125,"evaluated_timestamp_ms":200,
                "disposition":"incomplete","certification_eligible":true,"synthetic":true,
                "entry_quote":null,"exit_quote":null,"quote_path_evidence":{},
                "depth_evidence":{"status":"missing"},
                "modeled_fill_eligibility":{"status":"missing"},
                "actual_fill_disposition":{"status":"missing"},
                "fee_evidence":{"status":"missing"},"slippage_evidence":{"status":"missing"},
                "fx_evidence":{"status":"missing"},"exit_trigger_execution":{"status":"missing"},
                "exit_cost_evidence":{"status":"missing"},"blockers":["deterministic_test_fixture"]
            }))
            .unwrap();
        assert!(!synthetic_evidence.is_certification_eligible());
        let lineage: strategy::TradeOutcomeLineage = serde_json::from_value(serde_json::json!({
            "outcome_event_id":"trade-event-1","source_event_id":"source-event-1",
            "episode_id":"episode-1","opportunity_id":"opportunity-1","trade_id":"trade-1",
            "profile_hash":"profile-hash-v3","profile_version":3,"execution_mode":"paper",
            "entry_policy":"exploratory","source":"auto_trader_entry_reservation",
            "entry_fill_ids":[],"exit_fill_ids":[],"fee_currency":"USD","fees_complete":false,
            "structure_attribution":{
                "schema_version":"1","catalogue_id":"structure-patterns-v1",
                "detector_id":"REV-SFP","detector_version":"1","variant_id":"reclaim",
                "parameters_sha256":"sha256:test","opportunity_cluster_id":"cluster-1",
                "arm_role":"candidate"
            },
            "independent_reconciliation":null,"executable_arm_evidence":synthetic_evidence
        }))
        .unwrap();
        let mut state = LearningState::default();
        state.variants.insert(
            variant_key(&profile),
            RegisteredProfile {
                profile,
                specs: Vec::new(),
                samples: 1,
                positive: 1,
                realized_pnl: 1.0,
                outcomes: vec![crate::LearningOutcome {
                    observed_at_ms: 220,
                    source_event_id: Some("trade-event-1".into()),
                    source_insight_event_id: None,
                    source_profile_id: None,
                    source_profile_version: None,
                    net_return_percent: 0.25,
                    evidence_group_id: Some("cluster-1".into()),
                    independence_block_id: Some(1),
                    candidate_family_id: None,
                    candidate_family_size: None,
                    learning_context: Some("scout:long:trend:BTC-USD:live-momentum:trade".into()),
                    market_regime: Some("trend".into()),
                    horizon_seconds: Some(60),
                    // Scout-entry outcomes still represent actual executions when
                    // they carry authoritative TradeOutcome lineage.
                    source: crate::LearningOutcomeSource::Scout,
                    realized_pnl_usd: Some(0.25),
                    paired_comparison: false,
                    tested_parameter_keys: Vec::new(),
                    baseline_parameters: BTreeMap::new(),
                    structure_attribution: None,
                    executable_arm_evidence: None,
                    lineage: Some(lineage),
                    assignment_receipt: None,
                }],
            },
        );
        // This is the same serde boundary used by Learning's durable state file.
        let recovered: LearningState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        let actual_trades = persisted_actual_trade_lineage(&recovered);
        assert_eq!(actual_trades.len(), 1);

        let leg = |role: &str, arm_id: &str, result: f64| {
            serde_json::json!({
                "profile_id":"profile-v3","profile_version":3,"opportunity_id":"opportunity-1",
                "trade_id":null,"net_return_percent":result,"actual_net_return_percent":null,
                "cost_breakdown":{"includesAllExecutionCosts":false,"executable_arm_evidence":{"arm_id":arm_id,"arm_role":role}},
                "structure_attribution":{
                    "opportunity_cluster_id":"cluster-1",
                    "context":{"scout_arm_evidence":{"comparison_id":"comparison-1","arm_id":arm_id,"arm_role":role}}
                }
            })
        };
        let mut replay = serde_json::json!({
            "pairedObservations":[{
                "comparison_id":"comparison-1","symbol":"BTC-USD","strategy":"live-momentum",
                "actual_execution_evidence_eligible":false,
                "baseline":leg("baseline","baseline-arm",0.1),
                "candidate":leg("candidate","candidate-arm",0.2),
                "net_return_delta_percent":0.1,"cost_status":"partial_for_both_arms"
            }]
        });
        let original_markout =
            replay["pairedObservations"][0]["candidate"]["net_return_percent"].clone();
        join_actual_trade_lineage_to_scout_replay(&mut replay, &actual_trades, 300);
        let first_result = replay.clone();
        join_actual_trade_lineage_to_scout_replay(&mut replay, &actual_trades, 300);
        assert_eq!(replay, first_result);
        assert_eq!(
            replay["pairedObservations"][0]["candidate"]["net_return_percent"],
            original_markout
        );
        assert_eq!(
            replay["pairedObservations"][0]["candidate"]["actual_net_return_percent"],
            serde_json::Value::Null
        );
        assert_eq!(
            replay["pairedObservations"][0]["actual_execution_evidence_eligible"],
            false
        );
        assert_eq!(
            replay["pairedObservations"][0]["actualTradePairStatus"],
            "incomplete_actual_execution_pair"
        );
    }

    #[test]
    fn replay_outcomes_aggregate_coverage_and_sort_across_workers() {
        let body = |decision_id: &str, timestamp: u64| {
            serde_json::json!({
                "datasetVersion": 1,
                "source": "scout_records.outcomes",
                "ordering": "evaluated_timestamp_ms_asc_then_record_key_asc",
                "coverage": {
                    "complete": true,
                    "totalDurableRecords": 1,
                    "returnedRecords": 1,
                    "malformedRecords": 0,
                    "runtimeHydrationLimit": 4096,
                    "originAtMs": 150,
                    "completedBeforeOriginRecords": if timestamp < 150 { 1 } else { 0 },
                    "atOrAfterOriginRecords": if timestamp < 150 { 0 } else { 1 },
                    "missingRegimeRecords": 0,
                    "feeRateAndNetReturnReportedRecords": 1,
                    "explicitCostBreakdownRecords": 1,
                    "explicitCostBreakdown": false,
                    "openScoutInstances": 2,
                    "expiredInstancesWithoutOutcome": 1
                },
                "outcomes": [{"decision_id": decision_id, "outcome_id": decision_id, "evaluated_timestamp_ms": timestamp}]
            })
        };
        let bodies = BTreeMap::from([
            ("live-momentum".to_owned(), body("later", 200)),
            ("dated-futures-carry".to_owned(), body("earlier", 100)),
        ]);
        let aggregate = aggregate_replay_outcomes(&bodies);
        assert_eq!(aggregate["datasetVersion"], 2);
        assert_eq!(aggregate["coverage"]["complete"], true);
        assert_eq!(aggregate["coverage"]["totalDurableRecords"], 2);
        assert_eq!(aggregate["coverage"]["returnedRecords"], 2);
        assert_eq!(aggregate["coverage"]["firstEvaluatedTimestampMs"], 100);
        assert_eq!(aggregate["coverage"]["lastEvaluatedTimestampMs"], 200);
        assert_eq!(aggregate["coverage"]["originAtMs"], 150);
        assert_eq!(aggregate["coverage"]["completedBeforeOriginRecords"], 1);
        assert_eq!(aggregate["coverage"]["atOrAfterOriginRecords"], 1);
        assert_eq!(aggregate["coverage"]["explicitCostBreakdownRecords"], 2);
        assert_eq!(aggregate["coverage"]["explicitCostBreakdown"], false);
        assert_eq!(aggregate["coverage"]["openScoutInstances"], 4);
        assert_eq!(aggregate["coverage"]["expiredInstancesWithoutOutcome"], 2);
        assert_eq!(aggregate["outcomes"][0]["decision_id"], "earlier");
        assert_eq!(aggregate["outcomes"][1]["decision_id"], "later");
        assert_eq!(
            aggregate["outcomes"][0]["outcome_id"],
            "dated-futures-carry|earlier"
        );
    }

    #[test]
    fn replay_searches_aggregate_complete_history_and_qualify_ids() {
        let body = |search_id: &str, as_of_timestamp_ms: u64| {
            serde_json::json!({
                "datasetVersion": 1,
                "coverage": {
                    "complete": true,
                    "totalDurableRecords": 1,
                    "returnedRecords": 1,
                    "malformedRecords": 0,
                    "runtimeCacheLimit": 32
                },
                "searches": [{"search_id": search_id, "as_of_timestamp_ms": as_of_timestamp_ms}]
            })
        };
        let bodies = BTreeMap::from([
            ("live-momentum".to_owned(), body("search-later", 200)),
            (
                "dated-futures-carry".to_owned(),
                body("search-earlier", 100),
            ),
        ]);
        let aggregate = aggregate_replay_searches(&bodies);
        assert_eq!(aggregate["datasetVersion"], 1);
        assert_eq!(aggregate["coverage"]["complete"], true);
        assert_eq!(aggregate["coverage"]["totalDurableRecords"], 2);
        assert_eq!(aggregate["coverage"]["returnedRecords"], 2);
        assert_eq!(aggregate["coverage"]["firstAsOfTimestampMs"], 100);
        assert_eq!(aggregate["coverage"]["lastAsOfTimestampMs"], 200);
        assert_eq!(
            aggregate["searches"][0]["search_id"],
            "dated-futures-carry|search-earlier"
        );
        assert_eq!(
            aggregate["searches"][1]["search_id"],
            "live-momentum|search-later"
        );
    }

    #[test]
    fn autotrader_snapshot_drops_unallowed_symbol_data_before_transport() {
        let allowed_id = "allowed-profile".to_owned();
        let excluded_id = "excluded-profile".to_owned();
        let mut snapshot = strategy::LearnedProfileSnapshot {
            profiles: vec![
                StrategyProfile {
                    profile_id: allowed_id.clone(),
                    version: 1,
                    symbol: "BTC-USDT".into(),
                    strategy: "example".into(),
                    parameters: BTreeMap::new(),
                    learning_samples: 0,
                    positive_samples: 0,
                    realized_pnl: 0.0,
                },
                StrategyProfile {
                    profile_id: excluded_id.clone(),
                    version: 1,
                    symbol: "XMSTR-USDT".into(),
                    strategy: "example".into(),
                    parameters: BTreeMap::new(),
                    learning_samples: 0,
                    positive_samples: 0,
                    realized_pnl: 0.0,
                },
            ],
            walk_forward_evidence: BTreeMap::from([
                ("BTC-USDT|example".into(), Default::default()),
                (format!("{excluded_id}|regime:trend"), Default::default()),
            ]),
            registered_profile_ids: [allowed_id.clone(), excluded_id].into(),
            strategy_size_multipliers: BTreeMap::new(),
            recent_profile_context_returns: BTreeMap::from([
                (format!("{allowed_id}|context"), Vec::new()),
                ("excluded-profile|context".into(), Vec::new()),
            ]),
            contextual_stop_loss_percents: BTreeMap::new(),
            context_learning: BTreeMap::new(),
            context_thresholds: BTreeMap::new(),
            missed_opportunity_bands: Vec::new(),
            execution_learning: BTreeMap::new(),
            scout_parameter_variants: Vec::new(),
            exit_protection_policies: Vec::new(),
            structure_policies: Vec::new(),
            structure_policy_assessments: Vec::new(),
            structure_policy_assessments_truncated: false,
            exit_policy_assessments: vec![
                strategy::LearnedExitPolicyAssessment {
                    symbol: "BTC-USDT".into(),
                    strategy: "example".into(),
                    profile_id: Some("btc-profile-v1".into()),
                    profile_version: Some(1),
                    stop_loss_percent: Some(0.5),
                    take_profit_percent: Some(0.8),
                    activation_percent: Some(0.2),
                    giveback_percent: Some(0.1),
                    minimum_lock_percent: Some(0.05),
                    maximum_holding_duration_ms: None,
                    trailing_activation_percent: None,
                    trailing_distance_percent: None,
                    breakeven_activation_percent: None,
                    sample_count: 40,
                    training_count: 30,
                    validation_count: 10,
                    as_of_ms: 10,
                    status: "metrics_blocked".into(),
                    metrics: Default::default(),
                },
                strategy::LearnedExitPolicyAssessment {
                    symbol: "XMSTR-USDT".into(),
                    strategy: "example".into(),
                    profile_id: Some("excluded-profile".into()),
                    profile_version: Some(1),
                    stop_loss_percent: Some(0.5),
                    take_profit_percent: Some(0.8),
                    activation_percent: Some(0.2),
                    giveback_percent: Some(0.1),
                    minimum_lock_percent: Some(0.05),
                    maximum_holding_duration_ms: None,
                    trailing_activation_percent: None,
                    trailing_distance_percent: None,
                    breakeven_activation_percent: None,
                    sample_count: 40,
                    training_count: 30,
                    validation_count: 10,
                    as_of_ms: 10,
                    status: "metrics_blocked".into(),
                    metrics: Default::default(),
                },
            ],
        };

        trim_autotrader_snapshot(&mut snapshot, &[allowed_id.clone()].into());

        assert_eq!(snapshot.profiles.len(), 1);
        assert_eq!(snapshot.registered_profile_ids, [allowed_id.clone()].into());
        assert_eq!(snapshot.walk_forward_evidence.len(), 1);
        assert_eq!(snapshot.recent_profile_context_returns.len(), 1);
        assert_eq!(snapshot.exit_policy_assessments.len(), 1);
        assert_eq!(snapshot.exit_policy_assessments[0].symbol, "BTC-USDT");
        let sizes = snapshot_section_sizes(&snapshot);
        assert!(sizes.contains("exit_policy_assessments="));
    }

    #[test]
    fn rsocket_allows_profile_registration_but_rejects_other_mutations() {
        assert!(learning_route_allowed(
            "/profiles",
            ScoutWorkerHttpMethod::Get,
        ));
        assert!(learning_route_allowed(
            "/profiles",
            ScoutWorkerHttpMethod::Post,
        ));
        assert!(!learning_route_allowed(
            "/profiles",
            ScoutWorkerHttpMethod::Delete,
        ));
        assert!(!learning_route_allowed(
            "/unlisted",
            ScoutWorkerHttpMethod::Post,
        ));
    }

    #[test]
    fn scout_markouts_route_to_their_attributed_strategy_worker() {
        let command = ScoutCoordinatorRouteCommand {
            request_id: "markout-1".into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Post,
            path: "/scout-markout".into(),
            payload: serde_json::json!({
                "decision_id": "sample-1",
                "strategy": "live-trade-flow",
            }),
        };

        assert_eq!(route_strategy_names(&command), vec!["live-trade-flow"]);
    }

    #[test]
    fn scout_markout_route_gets_evidence_scan_timeout_without_changing_other_routes() {
        assert_eq!(
            worker_route_timeout("/scout-markout?source=live", Duration::from_secs(3)),
            Duration::from_secs(30)
        );
        assert_eq!(
            worker_route_timeout("/scout-outcome", Duration::from_secs(3)),
            Duration::from_secs(3)
        );
    }

    #[test]
    fn replay_classification_requires_complete_attributed_evidence() {
        assert_eq!(
            classify_replay_exit(true, true, true, Some(100_010), 100_000),
            "on_time"
        );
        assert_eq!(
            classify_replay_exit(true, true, false, Some(70_000), 100_000),
            "late"
        );
        assert_eq!(
            classify_replay_exit(true, true, true, Some(130_000), 100_000),
            "early"
        );
        assert_eq!(
            classify_replay_exit(true, true, true, None, 100_000),
            "early"
        );
        assert_eq!(
            classify_replay_exit(false, true, true, Some(70_000), 100_000),
            "indeterminate"
        );
        assert_eq!(
            classify_replay_exit(true, false, false, None, 100_000),
            "indeterminate"
        );
    }

    #[test]
    fn default_live_replay_uses_four_increasing_checkpoints() {
        assert_eq!(
            strategy_replay_horizons_ms("live-momentum"),
            Some(vec![300_000, 1_800_000, 7_200_000, 28_800_000])
        );
        assert!(strategy_replay_horizons_ms("donchian-20-btc200").is_none());
    }

    #[test]
    fn missed_opportunity_bands_require_complete_history_and_keep_gross_markouts_out_of_net_fields()
    {
        let job = crate::MissedOpportunityJob {
            event_id: "missed-1".into(),
            observed_at_ms: 1_000,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "profile-1".into(),
            parameters: BTreeMap::new(),
            direction: "bullish".into(),
            strength: 0.6,
            score: 0.3,
            learning_context: "trend:btc".into(),
            status: crate::StrategyReplayStatus::Completed,
            reason: None,
            horizons: BTreeMap::new(),
            history_cursor: None,
            pages_scanned: 1,
            coverage_start_ms: Some(1_000),
            coverage_through_ms: Some(30_000_000),
            corrupt_records: 0,
            archived_days_unscanned: 0,
            archived_days_unavailable: 0,
            cadence_gap_detected: false,
            cadence_gap_at_ms: None,
            reference_price: None,
        };
        let incomplete = crate::MissedOpportunityHorizon {
            mark_price: Some(101.0),
            timestamp_ms: Some(301_000),
            gross_directional_return_percent: Some(1.0),
            complete: false,
        };
        assert!(missed_opportunity_band(&job, 300_000, &incomplete, "score", 0.3).is_none());
        let complete = crate::MissedOpportunityHorizon {
            complete: true,
            ..incomplete
        };
        let band = missed_opportunity_band(&job, 300_000, &complete, "score", 0.3).unwrap();
        assert!(band.complete);
        assert_eq!(band.gross_directional_markout_percent, Some(1.0));
        assert_eq!(band.average_net_return_percent, None);
        assert_eq!(band.stop_target_average_net_return_percent, None);
        assert_eq!(band.profile_id.as_deref(), Some("profile-1"));
    }

    #[test]
    fn worker_endpoint_configuration_accepts_only_known_strategy_rsocket_addresses() {
        let parsed = parse_worker_endpoints(
            "live-momentum=ws://scout-live-momentum:10200;dated-futures-carry=wss://carry:10200",
        )
        .unwrap();
        assert_eq!(parsed.len(), 2);
        assert!(parse_worker_endpoints("not-a-strategy=ws://worker:10200").is_err());
        assert!(parse_worker_endpoints("live-momentum=http://worker:10200").is_err());
        assert!(parse_worker_endpoints("live-momentum=ws://a:1;live-momentum=ws://b:2").is_err());
    }

    #[tokio::test]
    async fn symbol_scoped_profile_snapshot_is_learning_owned_and_supplies_default_profiles() {
        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: PathBuf::new(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator =
            ScoutCoordinator::new(service, "live-momentum=ws://127.0.0.1:1", Router::new())
                .unwrap();
        let snapshot = coordinator
            .profile_snapshot_for(
                vec!["DOGE-USDT".into(), "XMSTR-USDT".into()],
                vec!["live-momentum".into()],
            )
            .await
            .unwrap();
        let profiles = snapshot["profiles"].as_array().unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0]["symbol"], "DOGE-USDT");
        assert_eq!(profiles[0]["strategy"], "live-momentum");
        assert_eq!(profiles[0]["version"], 0);
        assert!(profiles[0]["parameters"].is_object());
        assert!(
            snapshot["structure_policies"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            snapshot["structure_policy_assessments"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(snapshot["structure_policy_assessments_truncated"], false);
    }

    #[test]
    fn outcome_aggregation_merges_worker_pages_and_preserves_global_pagination() {
        let bodies = BTreeMap::from([
            (
                "live-momentum".to_owned(),
                serde_json::json!({
                    "rows":[{"decisionId":"b","openedAt":20,"strategy":"live-momentum"}],
                    "summary":{"all":{"total":1,"wins":1},"live":{"total":1,"wins":1}},
                    "learningRows":[],"learningOutcomes":[],"pendingParameterProbes":[],"symbols":["BTC-USDT"]
                }),
            ),
            (
                "live-trade-flow".to_owned(),
                serde_json::json!({
                    "rows":[{"decisionId":"a","openedAt":10,"strategy":"live-trade-flow"}],
                    "summary":{"all":{"total":1,"wins":0},"live":{"total":1,"wins":0}},
                    "learningRows":[],"learningOutcomes":[],"pendingParameterProbes":[],"symbols":["ETH-USDT"]
                }),
            ),
        ]);
        let response = aggregate_outcomes(&bodies, "/outcomes?source=all&page=1&page_size=1");
        assert_eq!(response["totalRows"], 2);
        assert_eq!(response["pageCount"], 2);
        assert_eq!(response["rows"][0]["decisionId"], "a");
        assert_eq!(response["summary"]["all"]["total"], 2);
        assert_eq!(response["summary"]["all"]["wins"], 1);
        assert_eq!(response["symbols"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn outcomes_fanout_reports_complete_and_partial_worker_coverage() {
        let command = || ScoutCoordinatorRouteCommand {
            request_id: "outcomes-coverage-test".into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path: "/outcomes?source=live&page=0&page_size=50".into(),
            payload: serde_json::Value::Null,
        };
        let successful = |strategy: strategy::Strategy, decision_id| ScoutWorkerRouteResult {
            request_id: format!("outcomes-coverage-test:{}", strategy.as_str()),
            strategy,
            status: 200,
            body: serde_json::json!({
                "rows": [{"decisionId": decision_id, "openedAt": 1, "strategy": strategy.as_str()}],
                "summary": {"all": {"total": 1}, "live": {"total": 1}},
                "learningRows": [],
                "learningOutcomes": [],
                "pendingParameterProbes": [],
                "symbols": ["BTC-USDT"]
            }),
            elapsed_ms: Some(if strategy == Strategy::LiveMomentum {
                12
            } else {
                37
            }),
        };

        let complete = aggregate_route_results(
            command(),
            vec![
                successful(Strategy::LiveMomentum, "decision-1"),
                successful(Strategy::LiveTradeFlow, "decision-2"),
            ],
        );
        assert_eq!(complete.status, 200);
        assert_eq!(complete.body["coverage"]["complete"], true);
        assert_eq!(complete.body["coverage"]["status"], "complete");
        assert_eq!(complete.body["coverage"]["targetWorkers"], 2);
        assert_eq!(complete.body["coverage"]["respondedWorkers"], 2);
        assert_eq!(complete.body["coverage"]["failedWorkers"], 0);
        assert!(complete.body.get("workerErrors").is_none());
        assert_eq!(complete.body["workerTimings"].as_array().unwrap().len(), 2);
        assert_eq!(
            complete.body["workerTimings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|timing| timing["strategy"] == "live-momentum")
                .unwrap()["elapsedMs"],
            12
        );

        let partial = aggregate_route_results(
            command(),
            vec![
                successful(Strategy::LiveMomentum, "decision-1"),
                ScoutWorkerRouteResult {
                    request_id: "outcomes-coverage-test:live-trade-flow".into(),
                    strategy: Strategy::LiveTradeFlow,
                    status: 503,
                    body: serde_json::json!({"error": "worker timeout"}),
                    elapsed_ms: Some(81),
                },
            ],
        );
        assert_eq!(partial.status, 200);
        assert_eq!(partial.body["coverage"]["complete"], false);
        assert_eq!(partial.body["coverage"]["status"], "incomplete");
        assert_eq!(partial.body["coverage"]["targetWorkers"], 2);
        assert_eq!(partial.body["coverage"]["respondedWorkers"], 1);
        assert_eq!(partial.body["coverage"]["failedWorkers"], 1);
        assert_eq!(
            partial.body["workerErrors"][0]["strategy"],
            "live-trade-flow"
        );
        assert_eq!(partial.body["totalRows"], 1);
        assert_eq!(
            partial.body["workerTimings"]
                .as_array()
                .unwrap()
                .iter()
                .find(|timing| timing["strategy"] == "live-trade-flow")
                .unwrap()["elapsedMs"],
            81
        );

        let all_failed = aggregate_route_results(
            command(),
            vec![ScoutWorkerRouteResult {
                request_id: "outcomes-coverage-test:live-momentum".into(),
                strategy: Strategy::LiveMomentum,
                status: 503,
                body: serde_json::json!({"error": "worker timeout"}),
                elapsed_ms: Some(95),
            }],
        );
        assert_eq!(all_failed.status, 503);
        assert_eq!(all_failed.body["coverage"]["targetWorkers"], 1);
        assert_eq!(all_failed.body["coverage"]["respondedWorkers"], 0);
        assert_eq!(all_failed.body["coverage"]["failedWorkers"], 1);
        assert_eq!(all_failed.body["workerErrors"].as_array().unwrap().len(), 1);
        assert_eq!(all_failed.body["workerTimings"][0]["elapsedMs"], 95);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_cold_scout_worker_requests_share_one_connection_attempt() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(|_setup, _socket| Ok(Box::new(EchoRSocket))))
            .serve();
        let server_task = tokio::spawn(async move { server.await });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        let attempts = Arc::new(AtomicU64::new(0));
        let connect_once = || {
            let endpoint = endpoint.clone();
            let attempts = Arc::clone(&attempts);
            async move {
                attempts.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                let client = RSocketFactory::connect()
                    .transport(WebsocketClientTransport::from(endpoint.as_str()))
                    .acceptor(Box::new(|| Box::new(EchoRSocket)))
                    .start()
                    .await?;
                Ok(Arc::new(client))
            }
        };

        let (first, second) = tokio::join!(
            pooled_scout_worker_client_with(&endpoint, connect_once()),
            pooled_scout_worker_client_with(&endpoint, connect_once()),
        );
        let first = first.unwrap();
        let second = second.unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        scout_worker_client_pool()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&endpoint);
        scout_worker_client_connect_locks()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&endpoint);
        server_task.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outcomes_worker_timeout_is_one_connect_and_response_deadline() {
        struct DelayedWorker {
            response_delay: Duration,
        }

        #[rsocket_rust::async_trait]
        impl RSocket for DelayedWorker {
            async fn metadata_push(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
                let request: ScoutWorkerRequest =
                    serde_json::from_slice(request.data().context("missing request data")?)?;
                let ScoutWorkerRequest::Route(request) = request else {
                    bail!("expected worker route")
                };
                tokio::time::sleep(self.response_delay).await;
                let response = ScoutWorkerResponse::Route(ScoutWorkerRouteResult {
                    request_id: request.request_id,
                    strategy: request.strategy,
                    status: 200,
                    body: serde_json::json!({"rows": []}),
                    elapsed_ms: None,
                });
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response)?)
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(stream::empty())
            }

            fn request_channel(
                &self,
                requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                requests
            }
        }

        const CONNECTION_SETUP_DELAY: Duration = Duration::from_millis(130);
        const RESPONSE_DELAY: Duration = Duration::from_millis(130);
        const WORKER_TIMEOUT: Duration = Duration::from_millis(200);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);

        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(DelayedWorker {
                    response_delay: RESPONSE_DELAY,
                }))
            }))
            .serve();
        let server_task = tokio::spawn(async move { server.await });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let service = ServiceState {
            state: Arc::new(Mutex::new(LearningState::default())),
            path: PathBuf::new(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator = ScoutCoordinator::new(service, "", Router::new()).unwrap();
        let endpoint = format!("ws://{address}");
        let client = pooled_scout_worker_client(&endpoint).await.unwrap();
        let command = ScoutWorkerRouteCommand {
            request_id: "outcomes-deadline-test:live-momentum".into(),
            strategy: Strategy::LiveMomentum,
            method: ScoutWorkerHttpMethod::Get,
            path: "/outcomes?source=live&page=0&page_size=100".into(),
            payload: serde_json::Value::Null,
        };

        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_millis(500),
            coordinator.dispatch_route_with_timeout_connection(
                &endpoint,
                command,
                WORKER_TIMEOUT,
                async move {
                    // Deterministically model a cold connection consuming
                    // part of the same budget before the local RSocket read.
                    tokio::time::sleep(CONNECTION_SETUP_DELAY).await;
                    Ok(client)
                },
            ),
        )
        .await
        .expect("worker dispatch must stay within the outer test bound");
        let elapsed = started.elapsed();
        assert!(
            result.is_err(),
            "connect and response must share one deadline"
        );
        assert!(
            elapsed < Duration::from_millis(240),
            "configured 200ms timeout was exceeded across setup + response: {elapsed:?}"
        );

        scout_worker_client_pool()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&endpoint);
        server_task.abort();
    }

    #[test]
    fn profile_direction_horizons_use_only_exact_canonical_gap_scopes() {
        let profile = StrategyProfile {
            profile_id: "profile-v2".into(),
            version: 2,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::new(),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let key = |symbol: &str, profile_id: &str, regime: &str, horizon: &str, direction: &str| {
            format!(
                "{symbol}|live-momentum|profile:{profile_id}|regime:{regime}|horizon:{horizon}|direction:{direction}"
            )
        };
        let priority_snapshot = BTreeMap::from([
            (
                key("BTC-USDT", "profile-v2", "trend", "60", "long"),
                serde_json::json!({"freshnessStatus":"missing"}),
            ),
            (
                key("BTC-USDT", "profile-v2", "trend", "300", "long"),
                serde_json::json!({"freshnessStatus":"stale"}),
            ),
            (
                key("BTC-USDT", "profile-v2", "trend", "900", "long"),
                serde_json::json!({"freshnessStatus":"fresh"}),
            ),
            (
                key("BTC-USDT", "profile-v2", "trend", "default", "long"),
                serde_json::json!({"freshnessStatus":"missing"}),
            ),
            (
                key("BTC-USDT", "another-profile", "trend", "120", "long"),
                serde_json::json!({"freshnessStatus":"missing"}),
            ),
            (
                key("BTC-USDT", "profile-v2", "range", "120", "long"),
                serde_json::json!({"freshnessStatus":"missing"}),
            ),
            (
                key("BTC-USDT", "profile-v2", "trend", "120", "short"),
                serde_json::json!({"freshnessStatus":"missing"}),
            ),
            (
                key("ETH-USDT", "profile-v2", "trend", "120", "long"),
                serde_json::json!({"freshnessStatus":"missing"}),
            ),
        ]);

        assert_eq!(
            profile_direction_horizon_scopes(&priority_snapshot, &profile, "trend", "long"),
            vec![
                ProfileDirectionHorizonScope {
                    horizon_seconds: 60,
                    freshness: "missing".into(),
                },
                ProfileDirectionHorizonScope {
                    horizon_seconds: 300,
                    freshness: "stale".into(),
                },
                ProfileDirectionHorizonScope {
                    horizon_seconds: 900,
                    freshness: "fresh".into(),
                },
            ]
        );
        assert!(
            profile_direction_horizon_scopes(&priority_snapshot, &profile, "unknown", "long")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn evaluate_skips_without_an_existing_exact_horizon_gap() {
        let mut state = LearningState::default();
        state.active_profiles.insert(
            "BTC-USDT:live-momentum".into(),
            StrategyProfile {
                profile_id: "profile-v2".into(),
                version: 2,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters: BTreeMap::from([("minimum_momentum".into(), 0.002)]),
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            },
        );
        let service = ServiceState {
            state: Arc::new(Mutex::new(state)),
            path: PathBuf::new(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator = ScoutCoordinator::new(
            service.clone(),
            "live-momentum=ws://127.0.0.1:1",
            Router::new(),
        )
        .unwrap();

        let response = coordinator
            .coordinate(ScoutCandidateBatch {
                request_id: "no-exact-gap".into(),
                mode: ScoutWorkMode::Evaluate,
                signals: vec![serde_json::json!({
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "direction":"bullish",
                    "market_regime":"trend",
                    "components":{"momentum_10s_percent":0.8}
                })],
            })
            .await
            .unwrap();

        assert!(response.assignments.is_empty());
        assert!(service.state.lock().await.evidence_requests.is_empty());
    }

    #[tokio::test]
    async fn evidence_only_uses_the_requested_profile_without_worker_or_full_signal_copy() {
        let baseline = StrategyProfile {
            profile_id: "baseline".into(),
            version: 1,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([("minimum_momentum".into(), 0.45)]),
            learning_samples: 1,
            positive_samples: 1,
            realized_pnl: 1.0,
        };
        let requested = StrategyProfile {
            profile_id: "requested".into(),
            version: 0,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([("minimum_momentum".into(), 0.6)]),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let mut state = LearningState::default();
        state
            .active_profiles
            .insert("BTC-USDT:live-momentum".into(), baseline);
        state.variants.insert(
            variant_key(&requested),
            RegisteredProfile {
                profile: requested,
                specs: Vec::new(),
                samples: 0,
                positive: 0,
                realized_pnl: 0.0,
                outcomes: Vec::new(),
            },
        );
        let service = ServiceState {
            state: Arc::new(Mutex::new(state)),
            path: PathBuf::new(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let coordinator =
            ScoutCoordinator::new(service, "live-momentum=ws://127.0.0.1:1", Router::new())
                .unwrap();

        let response = coordinator
            .coordinate(ScoutCandidateBatch {
                request_id: "evidence-only".into(),
                mode: ScoutWorkMode::EvidenceOnly,
                signals: vec![serde_json::json!({
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "direction":"bullish",
                    "timestamp":123,
                    "strategy_decision":{"strategy_parameters":{"minimum_momentum":0.6}},
                    "components":{"large_market_payload":"discarded from the compact response"}
                })],
            })
            .await
            .unwrap();

        assert_eq!(response.assignments.len(), 1);
        assert_eq!(
            response.assignments[0].decision,
            ScoutWorkDecision::NotEvaluated
        );
        assert_eq!(
            response.assignments[0].candidate["strategy"],
            "live-momentum"
        );
        assert_eq!(response.assignments[0].candidate["timestamp"], 123);
        assert_eq!(
            response.assignments[0].candidate["strategy_decision"]["strategy_parameters"]["minimum_momentum"],
            0.6
        );
        assert!(
            response.assignments[0]
                .candidate
                .get("components")
                .is_none()
        );
    }

    #[tokio::test]
    async fn learning_stream_retries_recovered_running_request_and_correlates_worker_result() {
        let assignments = Arc::new(StdMutex::new(Vec::new()));
        let worker_assignments = Arc::clone(&assignments);

        let mut state = LearningState::default();
        let profile = StrategyProfile {
            profile_id: "profile-v2".into(),
            version: 2,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([("minimum_momentum".into(), 0.45)]),
            learning_samples: 12,
            positive_samples: 9,
            realized_pnl: 2.3,
        };
        state
            .active_profiles
            .insert("BTC-USDT:live-momentum".into(), profile.clone());
        // Seed stale, direction-scoped source outcomes to create real gaps.
        // The production coordinator must discover each gap, schedule its
        // versioned request, and dispatch the worker without pre-seeded requests.
        state.variants.insert(
            variant_key(&profile),
            RegisteredProfile {
                profile,
                specs: Vec::new(),
                samples: 0,
                positive: 0,
                realized_pnl: 0.0,
                outcomes: [60, 300]
                    .into_iter()
                    .map(|horizon| crate::LearningOutcome {
                        // Stay inside Learning's seven-day retained history
                        // while exceeding the default 24-hour freshness bound.
                        observed_at_ms: crate::now_ms().saturating_sub(2 * 24 * 60 * 60 * 1_000),
                        source_event_id: Some(format!("scout:prior-{horizon}")),
                        source_insight_event_id: Some("insights-event:prior".into()),
                        source_profile_id: Some("profile-v2".into()),
                        source_profile_version: Some(2),
                        net_return_percent: 0.1,
                        evidence_group_id: Some(format!("prior-group-{horizon}")),
                        independence_block_id: Some(1),
                        candidate_family_id: None,
                        candidate_family_size: None,
                        learning_context: Some(format!(
                            "scout:v1:long:trend:BTC-USDT:live-momentum:trade"
                        )),
                        market_regime: Some("trend".into()),
                        horizon_seconds: Some(horizon),
                        source: crate::LearningOutcomeSource::Scout,
                        realized_pnl_usd: Some(0.1),
                        paired_comparison: false,
                        tested_parameter_keys: Vec::new(),
                        baseline_parameters: BTreeMap::new(),
                        structure_attribution: None,
                        executable_arm_evidence: None,
                        lineage: None,
                        assignment_receipt: None,
                    })
                    .collect(),
            },
        );
        let learning_path = std::env::temp_dir().join(format!(
            "learning-scout-targeted-gain-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms()
        ));
        let recovered_request_id = crate::evidence_request_key_for_profile_with_direction(
            "BTC-USDT",
            "live-momentum",
            "profile-v2",
            2,
            "trend",
            "60",
            Some("long"),
        );
        let attempt_started_at_ms = crate::now_ms().saturating_sub(1_000);
        state.evidence_requests.insert(
            recovered_request_id.clone(),
            crate::EvidenceRequest {
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                profile_id: "profile-v2".into(),
                profile_version: Some(2),
                source_insight_event_id: Some("insights-event:interrupted".into()),
                regime: "trend".into(),
                horizon: "60".into(),
                direction_scope: Some("long".into()),
                status: crate::EvidenceRequestStatus::Running,
                attempts: 1,
                attempt_started_at_ms: Some(attempt_started_at_ms),
                created_at_ms: attempt_started_at_ms,
                updated_at_ms: attempt_started_at_ms,
                next_attempt_at_ms: attempt_started_at_ms,
                reason: None,
                coverage_before_status: Some("stale".into()),
                completion_source_event_id: None,
                completion_trade_id: None,
                completion_episode_id: None,
            },
        );
        crate::persist(&learning_path, &state).unwrap();
        let service = crate::service_state(learning_path.clone()).unwrap();
        let retry_at_ms = {
            let state = service.state.lock().await;
            let recovered = &state.evidence_requests[&recovered_request_id];
            assert_eq!(recovered.status, crate::EvidenceRequestStatus::Pending);
            assert_eq!(recovered.attempts, 1);
            assert!(recovered.attempt_started_at_ms.is_none());
            recovered.next_attempt_at_ms
        };
        tokio::time::sleep(Duration::from_millis(
            retry_at_ms
                .saturating_sub(crate::now_ms())
                .saturating_add(1),
        ))
        .await;
        let endpoint = "live-momentum=ws://127.0.0.1:1";
        let coordinator = ScoutCoordinator::new(service, &endpoint, Router::new()).unwrap();
        let hub = Arc::clone(&coordinator.scout_updates);
        let mut receiver = hub.sender.subscribe();
        let result_task = tokio::spawn(async move {
            for _ in 0..2 {
                let envelope = receiver.recv().await.unwrap();
                let ScoutDataUpdate::Assignment(assignment) = envelope.update else {
                    panic!("expected assignment")
                };
                worker_assignments.lock().unwrap().push(assignment.clone());
                let result = ScoutWorkResult {
                    assignment_id: assignment.assignment_id.clone(),
                    strategy: assignment.strategy,
                    symbol: assignment.symbol,
                    decision: ScoutWorkDecision::Enter,
                    candidate: assignment.candidate,
                    walk_forward_evidence: None,
                };
                if let Some(waiter) = hub.assignments.lock().await.remove(&result.assignment_id) {
                    let _ = waiter.send(Ok(result));
                }
            }
        });
        let response = coordinator
            .coordinate(ScoutCandidateBatch {
                request_id: "signal-batch-1".into(),
                mode: strategy::ScoutWorkMode::Evaluate,
                signals: vec![serde_json::json!({
                    "symbol":"BTC-USDT", "strategy":"live-momentum", "direction":"bullish",
                    "market_regime":"trend",
                    "source_insight_event_id":"insights-event:targeted-batch",
                    "components":{"momentum_10s_percent":0.8}
                })],
            })
            .await
            .unwrap();
        assert_eq!(response.request_id, "signal-batch-1");
        assert_eq!(response.assignments.len(), 2);
        assert_eq!(
            response.assignments[0].decision,
            strategy::ScoutWorkDecision::Enter
        );
        let received = assignments.lock().unwrap();
        assert_eq!(received.len(), 2);
        assert!(received.iter().all(|assignment| {
            assignment.strategy == Strategy::LiveMomentum
                && assignment.parameters["minimum_momentum"] == 0.45
                && assignment.symbol == "BTC-USDT"
        }));
        let recovered_assignment = received
            .iter()
            .find(|assignment| assignment.candidate["horizon_seconds"] == 60)
            .expect("recovered 60-second request is dispatched through the coordinator");
        let new_assignment = received
            .iter()
            .find(|assignment| assignment.candidate["horizon_seconds"] == 300)
            .expect("new 300-second gap is also dispatched");
        assert_eq!(recovered_assignment.candidate["horizon_seconds"], 60);
        assert_eq!(new_assignment.candidate["horizon_seconds"], 300);
        let current_profile_id = recovered_assignment.candidate["learning_profile_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let current_profile_version = recovered_assignment.candidate["learning_profile_version"]
            .as_u64()
            .unwrap();
        assert!(
            current_profile_version > 2,
            "coordinator dispatch uses the post-reconciliation active profile version"
        );
        assert_ne!(
            recovered_assignment.assignment_id,
            new_assignment.assignment_id
        );
        assert!(received.iter().all(|assignment| {
            assignment.candidate["source_insight_event_id"] == "insights-event:targeted-batch"
                && assignment.candidate["learning_profile_id"] == current_profile_id
                && assignment.candidate["learning_profile_version"] == current_profile_version
                && assignment.candidate["learning_profile_parameters"]["minimum_momentum"] == 0.45
        }));

        drop(received);
        result_task.await.unwrap();
        for result in &response.assignments {
            let horizon = result.candidate["horizon_seconds"].as_u64().unwrap();
            let request_id = crate::evidence_request_key_for_profile_with_direction(
                "BTC-USDT",
                "live-momentum",
                &current_profile_id,
                current_profile_version,
                "trend",
                &horizon.to_string(),
                Some("long"),
            );
            let state = coordinator.state.state.lock().await;
            let request = &state.evidence_requests[&request_id];
            assert_eq!(request.status, crate::EvidenceRequestStatus::Dispatched);
            assert_eq!(
                request.attempts,
                if request_id == recovered_request_id {
                    2
                } else {
                    1
                }
            );
            let attempt_started_at_ms = request.attempt_started_at_ms.unwrap();
            let observed_at_ms = attempt_started_at_ms + 2;
            assert!(
                request
                    .attempt_started_at_ms
                    .is_some_and(|started| observed_at_ms >= started)
            );
            drop(state);
            tokio::time::sleep(Duration::from_millis(3)).await;
            let event = crate::FeedbackEvent::ScoutOutcome {
                event_id: format!("scout:targeted-batch:horizon-{horizon}"),
                observed_at_ms,
                source_insight_event_id: result.candidate["source_insight_event_id"]
                    .as_str()
                    .map(str::to_owned),
                learning_context: Some("scout:v1:long:trend:BTC-USDT:live-momentum:trade".into()),
                market_regime: Some("trend".into()),
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                structure_attribution: None,
                source_profile_id: result.candidate["learning_profile_id"]
                    .as_str()
                    .map(str::to_owned),
                source_profile_version: result.candidate["learning_profile_version"].as_u64(),
                horizon_seconds: Some(horizon),
                executable_arm_evidence: None,
                profile_id: current_profile_id.clone(),
                parameters: BTreeMap::from([("minimum_momentum".into(), 0.45)]),
                baseline_parameters: BTreeMap::new(),
                comparison: strategy::ScoutComparisonMetadata::Independent,
                specs: Vec::new(),
                net_return_percent: 0.1,
                structure_policy_reference: None,
                structure_evidence_disposition: None,
                structure_observation: None,
                structure_observation_disposition: None,
            };
            let accepted = crate::accept_learning_feedback(
                axum::extract::State(coordinator.state.clone()),
                axum::Json(event),
            )
            .await
            .expect("production Learning feedback route accepts the assigned Scout outcome");
            assert!(accepted.0.accepted);
            let state = coordinator.state.state.lock().await;
            assert_eq!(
                state.evidence_requests[&request_id].status,
                crate::EvidenceRequestStatus::Completed
            );
        }
        let request_id = crate::evidence_request_key_for_profile_with_direction(
            "BTC-USDT",
            "live-momentum",
            &current_profile_id,
            current_profile_version,
            "trend",
            "60",
            Some("long"),
        );
        let attempt_started_at_ms = coordinator.state.state.lock().await.evidence_requests
            [&request_id]
            .attempt_started_at_ms
            .unwrap();
        // The reconciled fixture timestamps its receipt 300 ms after the
        // assignment attempt. Let that deterministic local chronology elapse
        // before submitting the close through the production feedback route.
        tokio::time::sleep(Duration::from_millis(350)).await;
        let mut trade = crate::feedback::tests::reconciled_trade_fixture(
            "insights-event:targeted-batch",
            attempt_started_at_ms,
        );
        if let crate::FeedbackEvent::TradeOutcome {
            profile_id,
            profile_version,
            entry_profile_id,
            learning_context,
            parameters,
            replay_context: Some(context),
            ..
        } = &mut trade
        {
            *profile_id = current_profile_id.clone();
            *profile_version = Some(current_profile_version);
            *entry_profile_id = Some(current_profile_id.clone());
            *learning_context = Some("long:trend:BTC-USDT:live-momentum:trade".into());
            *parameters = BTreeMap::from([("minimum_momentum".into(), 0.45)]);
            let lineage = context.lineage.as_mut().unwrap();
            lineage.profile_version = Some(current_profile_version);
            lineage.evidence_gain_correlation = Some(request_id.clone());
        } else {
            panic!("reconciliation fixture must be an exploratory TradeOutcome");
        }
        let accepted_trade = crate::accept_learning_feedback(
            axum::extract::State(coordinator.state.clone()),
            axum::Json(trade),
        )
        .await
        .expect("production Learning feedback route accepts the reconciled close");
        assert!(accepted_trade.0.accepted);
        let state = coordinator.state.state.lock().await;
        let gain = state
            .evidence_gain_records
            .values()
            .find(|record| record.evidence_request_id.as_deref() == Some(request_id.as_str()))
            .expect("assigned Scout coverage and reconciled trade join one gain record");
        assert_eq!(gain.eligibility_status, "accepted", "{gain:#?}");
        assert_eq!(gain.reconciliation_status, "reconciled");
        assert_eq!(gain.cost_status, "complete");
        assert_eq!(
            gain.coverage_attempt_started_at_ms,
            Some(attempt_started_at_ms)
        );
        drop(state);

        drop(coordinator);
        let _ = std::fs::remove_file(&learning_path);
        let _ = std::fs::remove_file(learning_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(learning_path.with_extension("sqlite-shm"));
    }

    #[test]
    fn scout_stream_replays_latest_state_and_pending_assignments() {
        let hub = ScoutUpdateHub::new();
        let strategy = Strategy::LiveMomentum;
        hub.publish(
            strategy,
            ScoutDataUpdate::Profiles(serde_json::json!({
                "profiles":[{"symbol":"BTC-USDT","strategy":"live-momentum","profile_id":"btc-v1"}],
                "scout_parameter_variants":[],
                "exit_protection_policies":[{"symbol":"BTC-USDT"}],
                "exit_policy_assessments":[{"symbol":"BTC-USDT","status":"metrics_blocked"}]
            })),
        );
        hub.publish(
            strategy,
            ScoutDataUpdate::Profiles(serde_json::json!({
                "profiles":[{"symbol":"ETH-USDT","strategy":"live-momentum","profile_id":"eth-v1"}],
                "scout_parameter_variants":[]
            })),
        );
        let preserved = hub.snapshot(strategy);
        let preserved_profiles = preserved
            .iter()
            .find_map(|update| match &update.update {
                ScoutDataUpdate::Profiles(value) => Some(value),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            preserved_profiles["exit_protection_policies"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            preserved_profiles["exit_policy_assessments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        hub.publish(
            strategy,
            ScoutDataUpdate::Profiles(serde_json::json!({
                "profiles":[{"symbol":"ETH-USDT","strategy":"live-momentum","profile_id":"eth-v1"}],
                "scout_parameter_variants":[],
                "exit_protection_policies":[],
                "exit_policy_assessments":[]
            })),
        );
        let assignment = ScoutWorkAssignment {
            assignment_id: "assignment-1".into(),
            strategy,
            mode: ScoutWorkMode::Evaluate,
            symbol: "BTC-USDT".into(),
            parameters: BTreeMap::new(),
            candidate: serde_json::json!({"direction":"bullish"}),
        };
        hub.publish(strategy, ScoutDataUpdate::Assignment(assignment));

        let snapshot = hub.snapshot(strategy);
        assert_eq!(snapshot.len(), 2);
        assert!(snapshot.iter().any(|update| matches!(
            &update.update,
            ScoutDataUpdate::Profiles(value) if value["profiles"].as_array().is_some_and(|profiles| profiles.len() == 2)
        )));
        assert!(snapshot.iter().any(|update| matches!(
            &update.update,
            ScoutDataUpdate::Profiles(value) if value["exit_protection_policies"].as_array().is_some_and(|rows| rows.is_empty()) && value["exit_policy_assessments"].as_array().is_some_and(|rows| rows.is_empty())
        )));
        assert!(snapshot.iter().any(|update| matches!(
            &update.update,
            ScoutDataUpdate::Assignment(value) if value.assignment_id == "assignment-1"
        )));
        hub.forget_assignment(strategy, "assignment-1");
        assert_eq!(hub.snapshot(strategy).len(), 1);
    }

    #[test]
    fn evidence_gap_priority_orders_missing_and_stale_before_fresh() {
        assert_eq!(evidence_gap_priority(Some("missing")), 0);
        assert_eq!(evidence_gap_priority(None), 0);
        assert_eq!(evidence_gap_priority(Some("stale")), 1);
        assert_eq!(evidence_gap_priority(Some("fresh")), 2);
    }

    #[test]
    fn structure_pattern_context_is_carried_without_relabeling() {
        let attribution = serde_json::json!({
            "schema_version":"structure_attribution:v1",
            "catalogue_id":"REV-SFP",
            "detector_id":"sfp",
            "detector_version":"v1",
            "variant_id":"reclaim-close",
            "parameters_sha256":"sha256:abc",
            "opportunity_cluster_id":"cluster-1",
            "arm_role":"context"
        });
        let source = serde_json::json!({
            "structure_attribution": attribution,
            "structure_evidence_disposition":"untested",
            "structure_policy_reference":{"policy_id":"structure-policy:rev-sfp","policy_version":2,"policy_hash":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","profile_id":"profile-1","profile_version":4}
        });
        let candidate =
            copy_structure_attribution(serde_json::json!({"direction":"long"}), &source);
        assert_eq!(
            candidate["structure_attribution"],
            source["structure_attribution"]
        );
        assert_eq!(candidate["structure_evidence_disposition"], "untested");
        assert_eq!(
            candidate["structure_policy_reference"],
            source["structure_policy_reference"]
        );
        assert_eq!(candidate["direction"], "long");
    }

    #[test]
    fn replay_retry_budget_and_backoff_are_bounded() {
        use crate::StrategyReplayStatus as Status;

        assert!(replay_retry_ready(Status::Pending, 0, 0, 0));
        assert!(!replay_retry_ready(Status::Failed, 1, 10_000, 14_999));
        assert!(replay_retry_ready(Status::Failed, 1, 10_000, 15_000));
        assert_eq!(replay_retry_delay_ms(1), 5_000);
        assert_eq!(replay_retry_delay_ms(2), 10_000);
        assert_eq!(replay_retry_delay_ms(100), REPLAY_RETRY_MAX_MS);
        assert!(!replay_retry_ready(
            Status::Failed,
            MAX_REPLAY_ATTEMPTS,
            0,
            u64::MAX
        ));
        assert!(!replay_retry_ready(Status::Completed, 0, 0, u64::MAX));
    }

    #[tokio::test]
    async fn missed_opportunity_replay_yields_between_pages_and_resumes_saved_cursor() {
        use crate::StrategyReplayStatus as Status;

        assert!(missed_opportunity_scan_should_yield(true, 1));
        assert!(!missed_opportunity_scan_should_yield(false, 1));
        assert!(!missed_opportunity_scan_should_yield(true, 0));
        assert!(missed_opportunity_job_is_resumable(Status::Running));
        assert!(missed_opportunity_job_is_resumable(Status::Pending));
        assert!(!missed_opportunity_job_is_resumable(Status::Completed));

        let event_id = format!("missed-resume-test-{}", crate::now_ms());
        let mut state = crate::LearningState::default();
        state.missed_opportunity_jobs.insert(
            event_id.clone(),
            crate::MissedOpportunityJob {
                event_id: event_id.clone(),
                observed_at_ms: 1_000,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                profile_id: "profile-1".into(),
                parameters: BTreeMap::new(),
                direction: "bullish".into(),
                strength: 0.5,
                score: 0.2,
                learning_context: "resume-test".into(),
                status: Status::Running,
                reason: Some("history scan in progress".into()),
                horizons: BTreeMap::new(),
                history_cursor: Some("next-page-cursor".into()),
                pages_scanned: 1,
                coverage_start_ms: Some(1_000),
                coverage_through_ms: Some(2_000),
                corrupt_records: 0,
                archived_days_unscanned: 0,
                archived_days_unavailable: 0,
                cadence_gap_detected: false,
                cadence_gap_at_ms: None,
                reference_price: Some(100.0),
            },
        );
        let learning_path = std::env::temp_dir().join(format!(
            "learning-missed-opportunity-resume-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms()
        ));
        crate::persist(&learning_path, &state).unwrap();

        let recovered = crate::service_state(learning_path.clone()).unwrap();
        let recovered_state = recovered.state.lock().await;
        let job = &recovered_state.missed_opportunity_jobs[&event_id];
        assert_eq!(job.status, Status::Pending);
        assert!(missed_opportunity_job_is_resumable(job.status));
        assert_eq!(job.history_cursor.as_deref(), Some("next-page-cursor"));
        assert_eq!(job.pages_scanned, 1);
        assert_eq!(job.coverage_through_ms, Some(2_000));
        drop(recovered_state);

        let _ = std::fs::remove_file(&learning_path);
        let _ = std::fs::remove_file(learning_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(learning_path.with_extension("sqlite-shm"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missed_opportunity_history_persists_page_and_shared_turn_resumes_cursor() {
        #[derive(Clone)]
        struct TwoPageInsights {
            paths: Arc<StdMutex<Vec<String>>>,
        }

        #[rsocket_rust::async_trait]
        impl RSocket for TwoPageInsights {
            async fn metadata_push(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
                let request: ScoutCoordinatorRequest =
                    serde_json::from_slice(request.data().context("missing request data")?)?;
                let ScoutCoordinatorRequest::WorkerRoute(route) = request else {
                    bail!("expected Insights worker route")
                };
                self.paths.lock().unwrap().push(route.path.clone());
                let observed_at_ms = route
                    .path
                    .split("fromMs=")
                    .nth(1)
                    .and_then(|value| value.split('&').next())
                    .context("history request omitted fromMs")?
                    .parse::<u64>()?;
                let row = |timestamp| {
                    serde_json::json!({
                        "snapshot": {"timestamp": timestamp},
                        "topBid": 99.99,
                        "topAsk": 100.01
                    })
                };
                let page_two = route.path.contains("cursor=page-two");
                let (first_index, end_index, more_available, next_cursor) = if page_two {
                    (512, 960, false, serde_json::Value::Null)
                } else {
                    (0, 511, true, serde_json::json!("page-two"))
                };
                let records = (first_index..=end_index)
                    .map(|index| row(observed_at_ms + index * MAX_REPLAY_SIGNAL_GAP_MS))
                    .collect::<Vec<_>>();
                let response = ScoutCoordinatorResponse::WorkerRoute(ScoutCoordinatorRouteResult {
                    request_id: route.request_id,
                    status: 200,
                    body: serde_json::json!({
                        "records": records,
                        "moreAvailable": more_available,
                        "nextCursor": next_cursor,
                        "corruptRecords": 0,
                        "archivedDaysUnscanned": 0,
                        "archivedDaysUnavailable": 0
                    }),
                });
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response)?)
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(stream::empty())
            }

            fn request_channel(
                &self,
                requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                requests
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let paths = Arc::new(StdMutex::new(Vec::new()));
        let worker = TwoPageInsights {
            paths: Arc::clone(&paths),
        };
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(worker.clone()))
            }))
            .serve();
        let server_task = tokio::spawn(async move { server.await });
        tokio::time::sleep(Duration::from_millis(20)).await;

        let observed_at_ms = crate::now_ms().saturating_sub(9 * 60 * 60 * 1_000);
        let event_id = format!("missed-two-page-{}", crate::now_ms());
        let mut state = LearningState::default();
        state.missed_opportunity_jobs.insert(
            event_id.clone(),
            crate::MissedOpportunityJob {
                event_id: event_id.clone(),
                observed_at_ms,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                profile_id: "profile-1".into(),
                parameters: BTreeMap::new(),
                direction: "bullish".into(),
                strength: 0.5,
                score: 0.2,
                learning_context: "two-page-test".into(),
                status: crate::StrategyReplayStatus::Pending,
                reason: None,
                horizons: BTreeMap::new(),
                history_cursor: None,
                pages_scanned: 0,
                coverage_start_ms: None,
                coverage_through_ms: None,
                corrupt_records: 0,
                archived_days_unscanned: 0,
                archived_days_unavailable: 0,
                cadence_gap_detected: false,
                cadence_gap_at_ms: None,
                reference_price: None,
            },
        );
        let make_strategy_job = |event_id: &str, created_at_ms| {
            serde_json::from_value::<crate::StrategyReplayJob>(serde_json::json!({
                "event_id": event_id,
                "symbol": "BTC-USDT",
                "strategy": "unknown-test-strategy",
                "profile_id": "profile-1",
                "parameters": {},
                "context": {
                    "market_symbol": "BTC-USDT",
                    "entry_timestamp_ms": 1,
                    "exit_timestamp_ms": 2,
                    "side": "long",
                    "entry_price": 100.0,
                    "exit_price": 100.0,
                    "quantity": 1.0,
                    "entry_fees": 0.0,
                    "exit_fees": 0.0
                },
                "status": "pending",
                "attempts": 0,
                "created_at_ms": created_at_ms,
                "updated_at_ms": created_at_ms,
                "reason": null,
                "result": null
            }))
            .unwrap()
        };
        state.strategy_replay_jobs.insert(
            "strategy-turn-one".into(),
            make_strategy_job("strategy-turn-one", 1),
        );
        state.strategy_replay_jobs.insert(
            "strategy-turn-two".into(),
            make_strategy_job("strategy-turn-two", 2),
        );
        let state_path = std::env::temp_dir().join(format!(
            "learning-missed-two-page-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms()
        ));
        crate::persist(&state_path, &state).unwrap();
        let service = ServiceState {
            state: Arc::new(Mutex::new(state)),
            path: state_path.clone(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let mut coordinator = ScoutCoordinator::new(service.clone(), "", Router::new()).unwrap();
        coordinator.insights_rsocket_url = format!("ws://{address}");
        coordinator.enabled = true;

        tokio::time::timeout(
            Duration::from_secs(3),
            coordinator.process_replay_worker_turn(),
        )
        .await
        .expect("first worker turn must persist and yield after page one");
        {
            let state = service.state.lock().await;
            let job = &state.missed_opportunity_jobs[&event_id];
            assert_eq!(job.status, crate::StrategyReplayStatus::Pending);
            assert_eq!(job.pages_scanned, 1);
            assert_eq!(job.history_cursor.as_deref(), Some("page-two"));
            assert!(state.strategy_replay_jobs["strategy-turn-one"].attempts == 1);
            assert!(state.strategy_replay_jobs["strategy-turn-two"].attempts == 0);
        }
        assert_eq!(paths.lock().unwrap().len(), 1);
        assert!(!paths.lock().unwrap()[0].contains("cursor="));

        tokio::time::timeout(
            Duration::from_secs(3),
            coordinator.process_replay_worker_turn(),
        )
        .await
        .expect("second worker turn must resume at page two and complete");
        {
            let state = service.state.lock().await;
            let job = &state.missed_opportunity_jobs[&event_id];
            assert_eq!(job.status, crate::StrategyReplayStatus::Completed);
            assert_eq!(job.pages_scanned, 2);
            assert_eq!(job.history_cursor, None);
            assert!(job.horizons.values().any(|horizon| horizon.complete));
            assert!(state.strategy_replay_jobs["strategy-turn-two"].attempts == 1);
        }
        let requested_paths = paths.lock().unwrap();
        assert_eq!(requested_paths.len(), 2);
        assert!(requested_paths[1].contains("cursor=page-two"));
        drop(requested_paths);

        server_task.abort();
        let _ = server_task.await;
        let _ = std::fs::remove_file(&state_path);
        let _ = std::fs::remove_file(state_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(state_path.with_extension("sqlite-shm"));
    }

    #[test]
    fn replay_source_lineage_keeps_worker_epochs_and_event_ids_resolvable() {
        let worker_lineage = |epoch: &str, cursor: u64| {
            serde_json::json!({
                "schemaVersion": 1,
                "status": "complete",
                "sourceEpoch": epoch,
                "sourceCursorStart": cursor,
                "sourceCursorEnd": cursor,
                "historyStartAtMs": 1,
                "archiveCoverageComplete": true,
                "archivedRecordsUnscanned": 0,
                "archivedRecordsUnavailable": 0,
                "sourceEventCount": 1,
                "sourceRecordCount": 1
            })
        };
        let body = |epoch: &str, cursor: u64, key: &str| {
            serde_json::json!({
                "coverage": {
                    "complete": true,
                    "totalDurableRecords": 1,
                    "returnedRecords": 1,
                    "page": 0,
                    "pageSize": 1,
                    "hasMore": false,
                    "malformedRecords": 0,
                    "sourceLineage": worker_lineage(epoch, cursor)
                },
                "outcomes": [{
                    "outcome_id": key,
                    "source_cursor": cursor,
                    "evaluated_timestamp_ms": cursor,
                    "decision_id": key
                }]
            })
        };
        let bodies = BTreeMap::from([
            ("strategy-a".to_owned(), body("epoch-a", 4, "outcome-a")),
            ("strategy-b".to_owned(), body("epoch-b", 9, "outcome-b")),
        ]);
        let aggregate = aggregate_replay_outcomes(&bodies);
        let lineage = &aggregate["coverage"]["sourceLineage"];
        assert_eq!(lineage["archiveCoverageComplete"], true);
        assert_eq!(lineage["workers"].as_array().unwrap().len(), 2);
        let event_ids = aggregate["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["source_event_id"].as_str().unwrap())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            event_ids,
            BTreeSet::from(["strategy-a|epoch-a|4", "strategy-b|epoch-b|9"])
        );

        let mut incomplete = bodies;
        incomplete.get_mut("strategy-b").unwrap()["coverage"]["sourceLineage"]["archiveCoverageComplete"] =
            serde_json::json!(false);
        let aggregate = aggregate_replay_outcomes(&incomplete);
        assert_eq!(
            aggregate["coverage"]["sourceLineage"]["archiveCoverageComplete"],
            false
        );
    }

    #[tokio::test]
    async fn evidence_requests_have_an_explicit_concurrency_ceiling() {
        let gate = Arc::new(Semaphore::new(4));
        let permits = (0..4)
            .map(|_| gate.clone().try_acquire_owned().unwrap())
            .collect::<Vec<_>>();
        assert!(gate.clone().try_acquire_owned().is_err());
        drop(permits);
        assert!(gate.clone().try_acquire_owned().is_ok());
        assert_eq!(MAX_EVIDENCE_REQUESTS_PER_BATCH, 32);
    }
}
