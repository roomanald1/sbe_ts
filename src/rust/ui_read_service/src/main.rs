#![recursion_limit = "256"]

use axum::{
    Json, Router,
    body::Body,
    extract::{Query, State},
    http::{Request, StatusCode},
    middleware::{self, Next},
    response::Response,
    routing::get,
};
use position_management::positions::{
    PortfolioRiskIntervalV1, calculate_pm_portfolio_risk_metrics,
};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::Value;
use std::{
    cell::Cell,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use strategy::{ScoutWorkerRouteResult, Strategy};
use tokio::sync::Semaphore;

#[derive(Clone)]
struct AppState {
    database_path: PathBuf,
    position_database_path: PathBuf,
    paper_exchange_database_path: PathBuf,
    learning_database_path: PathBuf,
    scout_database_root: PathBuf,
    read_slots: Arc<Semaphore>,
    // Bounds work submitted to Tokio's shared blocking pool separately from
    // the SQLite permits. A task waiting in that pool must not own a read slot.
    blocking_tasks: Arc<Semaphore>,
}

const PM_RISK_METRICS_MAX_ROWS: usize = 10_000;
const PM_RISK_METRICS_MAX_ROW_BYTES: usize = 1024 * 1024;
const PM_RISK_METRICS_MAX_BYTES: usize = 32 * 1024 * 1024;
const PAPER_FILL_SCAN_CAP: usize = 10_000;
const PAPER_FILL_PAGE_MAX: usize = 500;

thread_local! {
    static ACTIVE_READ_ROUTE: Cell<&'static str> = const { Cell::new("unattributed") };
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

/// Record end-to-end handler duration by route without logging query strings,
/// search terms, IDs, or SQL. This includes response construction/JSON
/// serialization, complementing the blocking-work stage timings.
async fn request_timing(request: Request<Body>, next: Next) -> Response {
    let route = request.uri().path().to_owned();
    let started = Instant::now();
    let response = next.run(request).await;
    eprintln!(
        "ui_read_request route={} status={} request_duration_ms={}",
        route,
        response.status().as_u16(),
        started.elapsed().as_millis()
    );
    response
}

fn settings_database_path() -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("AUTO_TRADER_STATE_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/auto_trader_state.json"));
    let active = match std::env::var_os("PAPER_ACCOUNT_EPOCH_FILE") {
        Some(marker) => {
            paper_account_epoch::state_path_for_marker(&base, &PathBuf::from(marker))?.0
        }
        None => base,
    };
    Ok(active.with_extension("sqlite"))
}

fn learning_database_path() -> PathBuf {
    std::env::var_os("LEARNING_STATE_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/learning_state.sqlite"))
}

fn position_database_path() -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("POSITIONS_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/positions.json"))
        .with_extension("sqlite");
    let active = match std::env::var_os("PAPER_ACCOUNT_EPOCH_FILE") {
        Some(marker) => {
            paper_account_epoch::state_path_for_marker(&base, &PathBuf::from(marker))?.0
        }
        None => base,
    };
    Ok(active)
}

fn paper_exchange_database_path() -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("PAPER_EXCHANGE_EXECUTION_LEDGER_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/paper/paper_exchange_matches.sqlite"));
    let active = match std::env::var_os("PAPER_EXCHANGE_ACCOUNT_EPOCH_FILE") {
        Some(marker) => {
            paper_account_epoch::state_path_for_marker(&base, &PathBuf::from(marker))?.0
        }
        None => base,
    };
    Ok(active)
}

fn scout_database_root() -> PathBuf {
    std::env::var_os("SCOUT_READ_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/scout/workers"))
}

fn open_read_only(path: &PathBuf) -> anyhow::Result<rusqlite::Connection> {
    let started = Instant::now();
    let result = (|| {
        anyhow::ensure!(path.exists(), "persisted source unavailable");
        let connection = rusqlite::Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        connection.busy_timeout(Duration::from_millis(250))?;
        connection.execute_batch(
            "PRAGMA query_only=ON; PRAGMA cache_size=-512; PRAGMA mmap_size=0; PRAGMA temp_store=FILE;",
        )?;
        let deadline = Instant::now() + Duration::from_secs(3);
        connection.progress_handler(10_000, Some(move || Instant::now() >= deadline))?;
        Ok(connection)
    })();
    ACTIVE_READ_ROUTE.with(|route| {
        eprintln!(
            "ui_read_stage route={} stage=sqlite_connection_setup result={} elapsed_ms={}",
            route.get(),
            if result.is_ok() { "ok" } else { "failed" },
            started.elapsed().as_millis()
        );
    });
    result
}

fn learning_runtime_enabled(path: &PathBuf) -> anyhow::Result<bool> {
    let connection = open_read_only(path)?;
    let enabled = connection
        .query_row(
            "SELECT value FROM learning_config WHERE key='runtime_learning_enabled'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or_default();
    Ok(enabled == 1)
}

fn mark_scout_outcomes_unavailable(body: &mut Value, status_filter: &str) {
    body["openByStrategy"] = serde_json::json!([]);
    for group in ["all", "live"] {
        let open = body["summary"][group]["open"].as_u64().unwrap_or_default();
        body["summary"][group]["open"] = serde_json::json!(0);
        body["summary"][group]["unavailable"] = serde_json::json!(
            body["summary"][group]["unavailable"]
                .as_u64()
                .unwrap_or_default()
                .saturating_add(open)
        );
    }
    if status_filter == "open" {
        body["rows"] = serde_json::json!([]);
        body["totalRows"] = serde_json::json!(0);
        body["pageCount"] = serde_json::json!(0);
        body["page"] = serde_json::json!(0);
        body["pageNumber"] = serde_json::json!(1);
        body["hasPrevious"] = serde_json::json!(false);
        body["hasNext"] = serde_json::json!(false);
        return;
    }
    if let Some(rows) = body["rows"].as_array_mut() {
        for row in rows {
            if row["status"] == "Open" {
                row["status"] = serde_json::json!("Outcome unavailable");
                row["durationLabel"] = serde_json::Value::Null;
                row["durationMs"] = serde_json::Value::Null;
                row["netReturnEstimated"] = serde_json::json!(false);
            }
        }
    }
}

fn open_auto_trader_audit_read_connection(path: &PathBuf) -> anyhow::Result<rusqlite::Connection> {
    open_read_only(path)
}

/// Submit a bounded read task, acquiring its SQLite permit only after Tokio
/// has started the blocking closure. This separates blocking-pool queue delay
/// from actual permit ownership while retaining the six-read ceiling.
async fn run_read_blocking<T, F>(
    state: &AppState,
    route: &'static str,
    operation: F,
) -> Result<T, (StatusCode, Json<Value>)>
where
    T: Send + 'static,
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
{
    let request_started = Instant::now();
    let scheduled_at = Instant::now();
    eprintln!("ui_read_stage route={route} stage=admission_wait_started");
    let task_permit = tokio::time::timeout(
        Duration::from_secs(10),
        state.blocking_tasks.clone().acquire_owned(),
    )
    .await
    .map_err(|_| {
        eprintln!(
            "ui_read_stage route={route} stage=admission_wait_timed_out wait_ms={}",
            scheduled_at.elapsed().as_millis()
        );
        capacity_timeout_error(10)
    })?
    .map_err(|_| {
        eprintln!("ui_read_stage route={route} stage=admission_closed");
        capacity_closed_error()
    })?;
    let scheduled_wait_ms = scheduled_at.elapsed().as_millis();
    let slots = state.read_slots.clone();
    let submitted_at = Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        // Keep admission capacity owned by the blocking task itself. The HTTP
        // future may be cancelled while this closure is still running.
        let _task_permit = task_permit;
        let pool_queue_ms = submitted_at.elapsed().as_millis();
        let permit_wait_started = Instant::now();
        eprintln!(
            "ui_read_stage route={route} stage=read_slot_wait_started admission_wait_ms={scheduled_wait_ms} pool_queue_ms={pool_queue_ms}"
        );
        let permit_result = tokio::runtime::Handle::current().block_on(async move {
            tokio::time::timeout(Duration::from_secs(10), slots.acquire_owned()).await
        });
        let permit = match permit_result {
            Ok(Ok(permit)) => permit,
            Ok(Err(_)) => {
                eprintln!("ui_read_stage route={route} stage=read_slot_closed");
                return Err(capacity_closed_error());
            }
            Err(_) => {
                eprintln!(
                    "ui_read_stage route={route} stage=read_slot_timed_out wait_ms={}",
                    permit_wait_started.elapsed().as_millis()
                );
                return Err(capacity_timeout_error(10));
            }
        };
        let permit_wait_ms = permit_wait_started.elapsed().as_millis();
        let hold_started = Instant::now();
        eprintln!(
            "ui_read_stage route={route} stage=started admission_wait_ms={scheduled_wait_ms} pool_queue_ms={pool_queue_ms} semaphore_wait_ms={permit_wait_ms}"
        );
        let query_started = Instant::now();
        ACTIVE_READ_ROUTE.with(|active| active.set(route));
        let result = operation().map_err(|error| {
            let mut body = serde_json::json!({
                "status":"unavailable",
                "reason":"read_failed",
                "detail":error.to_string()
            });
            if route == "position.execution_paths" {
                body["source"] = Value::String(
                    "position_management.ledger_meta.execution_path_history".into(),
                );
            }
            if route == "learning.evidence_gains" {
                body["source"] = Value::String("learning_evidence_gain_records".into());
            }
            (
                if error.to_string().contains("interrupted") {
                    StatusCode::GATEWAY_TIMEOUT
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                },
                Json(body),
            )
        });
        ACTIVE_READ_ROUTE.with(|active| active.set("unattributed"));
        let read_work_ms = query_started.elapsed().as_millis();
        drop(permit);
        let hold_ms = hold_started.elapsed().as_millis();
        eprintln!(
            "ui_read_stage route={route} stage=completed result={} sqlite_read_and_materialize_ms={read_work_ms} query_vs_materialize=not_separated serialization_stage=not_separated permit_hold_ms={hold_ms} route_work_ms={}",
            if result.is_ok() { "ok" } else { "failed" },
            request_started.elapsed().as_millis()
        );
        result
    })
    .await
    .map_err(|error| {
        eprintln!(
            "ui_read_stage route={route} stage=join_failed request_ms={}",
            request_started.elapsed().as_millis()
        );
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status":"unavailable","reason":"query_task_failed","detail":error.to_string()})),
        )
    });
    result?
}

fn capacity_timeout_error(wait_seconds: u64) -> (StatusCode, Json<Value>) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({
            "status":"unavailable",
            "reason":"read_capacity_wait_timed_out",
            "retryable":true,
            "waitTimeoutMs":wait_seconds * 1000
        })),
    )
}

fn capacity_closed_error() -> (StatusCode, Json<Value>) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(
            serde_json::json!({"status":"unavailable","reason":"read_capacity_closed","retryable":false}),
        ),
    )
}

async fn acquire_slot_with_timeout(
    state: &AppState,
    wait: Duration,
) -> Result<tokio::sync::OwnedSemaphorePermit, (StatusCode, Json<Value>)> {
    match tokio::time::timeout(wait, state.read_slots.clone().acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(_)) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "status":"unavailable",
                "reason":"read_capacity_closed",
                "retryable":false
            })),
        )),
        Err(_) => Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "status":"unavailable",
                "reason":"read_capacity_wait_timed_out",
                "retryable":true,
                "waitTimeoutMs":wait.as_millis().min(u64::MAX as u128) as u64
            })),
        )),
    }
}

async fn health() -> Json<Value> {
    Json(serde_json::json!({"status":"ok","service":"ui-read-service","apiVersion":"v1"}))
}

#[derive(Deserialize)]
struct ScoutFunnelQuery {
    window: Option<String>,
    group_by: Option<String>,
    detail_source: Option<String>,
    page: Option<usize>,
    page_size: Option<usize>,
}

#[derive(Deserialize)]
struct ScoutOutcomesQuery {
    since_ms: Option<u64>,
    page: Option<usize>,
    page_size: Option<usize>,
    source: Option<String>,
    status: Option<String>,
    learning_symbol: Option<String>,
    sort_by: Option<String>,
    sort_direction: Option<String>,
}

async fn scout_outcomes(
    State(state): State<AppState>,
    Query(query): Query<ScoutOutcomesQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let now_ms = unix_now_ms().max(0) as u64;
    let page = query.page.unwrap_or_default().min(100_000);
    let page_size = query.page_size.unwrap_or(50).clamp(1, 100);
    let source = if query.source.as_deref() == Some("all") {
        "all"
    } else {
        "live"
    };
    let status = query
        .status
        .as_deref()
        .filter(|value| matches!(*value, "open" | "closed"))
        .unwrap_or("all");
    let sort_by = query.sort_by.as_deref().unwrap_or("openedAt");
    let sort_direction = query.sort_direction.as_deref().unwrap_or("desc");
    let path = format!(
        "/outcomes?since_ms={}&source={source}&status={status}&page={page}&page_size={page_size}&learning_symbol={}&sort_by={sort_by}&sort_direction={sort_direction}",
        query.since_ms.unwrap_or_default(),
        query.learning_symbol.as_deref().unwrap_or("all")
    );
    let database_root = state.scout_database_root.clone();
    let mut remaining = SCOUT_READ_PARTITIONS.into_iter();
    let mut tasks = tokio::task::JoinSet::new();
    let mut results = Vec::with_capacity(SCOUT_READ_PARTITIONS.len());
    while !tasks.is_empty() || remaining.len() > 0 {
        while tasks.len() < SCOUT_READ_FANOUT_LIMIT {
            let Some(name) = remaining.next() else { break };
            let db_path = database_root.join(format!("{name}.sqlite"));
            let partition = name.to_owned();
            let partition_path = db_path.clone();
            let task_state = state.clone();
            let query = strategy::scouts::ScoutOutcomesQuery {
                since_ms: query.since_ms,
                // The old coordinator fetched the first 100 filtered rows
                // from every worker, then globally sorted and paginated.
                page: Some(0),
                page_size: Some(100),
                source: Some(source.to_owned()),
                status: Some(status.to_owned()),
                learning_symbol: query.learning_symbol.clone(),
                sort_by: Some(sort_by.to_owned()),
                sort_direction: Some(sort_direction.to_owned()),
            };
            tasks.spawn(async move {
                let strategy =
                    Strategy::from_name(&partition).expect("known Scout partition strategy");
                let started = Instant::now();
                let result = run_read_blocking(&task_state, "scout.outcomes", move || {
                    strategy::scouts::read_scout_outcomes(&partition_path, now_ms, query)
                })
                .await;
                let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                let (status, body) = match result {
                    Ok(body) => (200, body),
                    Err((status, Json(body))) => (
                        status.as_u16(),
                        serde_json::json!({"error":body["detail"].as_str().unwrap_or("Scout worker read failed")}),
                    ),
                };
                ScoutWorkerRouteResult {
                    request_id: format!("ui-read-{partition}"),
                    strategy,
                    status,
                    body,
                    elapsed_ms: Some(elapsed_ms),
                }
            });
        }
        if let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(result) => results.push(result),
                Err(error) => {
                    return Err((
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(
                            serde_json::json!({"status":"unavailable","reason":"scout_partition_task_failed","detail":error.to_string()}),
                        ),
                    ));
                }
            }
        }
    }
    results.sort_by_key(|result| result.strategy.as_str());
    let mut response = learning::aggregate_scout_outcomes_partitions(path, results);
    if status != "closed" {
        if !learning_runtime_enabled(&state.learning_database_path).map_err(|error| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "status":"unavailable",
                    "reason":"learning_runtime_control_unavailable",
                    "detail":error.to_string(),
                })),
            )
        })? {
            mark_scout_outcomes_unavailable(&mut response.body, status);
        }
    }
    response.body["provenance"] = serde_json::json!({
        "source":"strategy-x-state/scout_records",
        "databaseMode":"read_only",
        "partitionCount":SCOUT_READ_PARTITIONS.len(),
        "retrievedAtMs":unix_now_ms(),
        "queryTimeoutMs":3000,
        "maxConcurrentPartitions":SCOUT_READ_FANOUT_LIMIT,
    });
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
    if !status.is_success() {
        return Err((status, Json(response.body)));
    }
    Ok(Json(response.body))
}

const SCOUT_READ_PARTITIONS: [&str; 18] = [
    "live-momentum",
    "live-trade-flow",
    "live-order-book",
    "live-vwap-dislocation",
    "live-absorption-pressure",
    "live-range-mean-reversion",
    "donchian-55-btc200",
    "donchian-20-sma200",
    "donchian-20-btc200",
    "donchian-10-btc200",
    "donchian-20-btc200-hold3",
    "risk-adjusted-trend-portfolio",
    "trend-sleeves-btc200",
    "trend-50-200",
    "relative-strength-90-sma200",
    "risk-adjusted-monthly-momentum",
    "rsi2-oversold-rebound",
    "dated-futures-carry",
];
const SCOUT_READ_FANOUT_LIMIT: usize = 4;
// One dashboard workspace can issue the six independent persisted-read
// requests represented by its active widgets at once. Keep that page-load
// burst inside the service rather than immediately returning synthetic
// unavailable responses to otherwise fast audit/learning reads.
const UI_READ_CONCURRENCY_LIMIT: usize = 6;

async fn scout_decision_funnel(
    State(state): State<AppState>,
    Query(query): Query<ScoutFunnelQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let window = query.window.as_deref().unwrap_or("7d");
    let group_by = query.group_by.as_deref().unwrap_or("strategy");
    let detail_source = query
        .detail_source
        .as_deref()
        .unwrap_or("planner_candidates");
    if !matches!(window, "latest" | "1h" | "24h" | "7d") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(
                serde_json::json!({"status":"error","reason":"window_must_be_latest_1h_24h_or_7d"}),
            ),
        ));
    }
    if !matches!(group_by, "symbol" | "strategy" | "pair") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(
                serde_json::json!({"status":"error","reason":"group_by_must_be_symbol_strategy_or_pair"}),
            ),
        ));
    }
    if !matches!(
        detail_source,
        "planner_candidates" | "instances" | "outcomes"
    ) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(
                serde_json::json!({"status":"error","reason":"detail_source_must_be_planner_candidates_instances_or_outcomes"}),
            ),
        ));
    }
    let database_root = state.scout_database_root.clone();
    let now_ms = unix_now_ms().max(0) as u64;
    let page = query.page.unwrap_or(0).min(1_000);
    let page_size = query.page_size.unwrap_or(25).clamp(1, 100);
    let path = format!(
        "/decision-funnel?window={window}&group_by={group_by}&detail_source={detail_source}&page={page}&page_size={page_size}"
    );
    let mut remaining = SCOUT_READ_PARTITIONS.into_iter();
    let mut tasks = tokio::task::JoinSet::new();
    let mut results = Vec::with_capacity(SCOUT_READ_PARTITIONS.len());
    while !tasks.is_empty() || remaining.len() > 0 {
        while tasks.len() < SCOUT_READ_FANOUT_LIMIT {
            let Some(name) = remaining.next() else { break };
            let path = database_root.join(format!("{name}.sqlite"));
            let window = window.to_owned();
            let group_by = group_by.to_owned();
            let detail_source = detail_source.to_owned();
            let task_state = state.clone();
            tasks.spawn(async move {
                let strategy = Strategy::from_name(name).expect("known Scout partition strategy");
                let result = run_read_blocking(&task_state, "scout.decision_funnel", move || {
                    if !path.exists() {
                        anyhow::bail!("persisted Scout partition is unavailable");
                    }
                    strategy::scouts::read_scout_decision_funnel(
                        &path,
                        now_ms,
                        Some(&window),
                        Some(&group_by),
                        Some(&detail_source),
                        Some(page),
                        Some(page_size),
                    )
                })
                .await;
                let (status, body) = match result {
                    Ok(body) => (200, body),
                    Err((status, Json(body))) => (
                        status.as_u16(),
                        serde_json::json!({"error":body["detail"].as_str().unwrap_or("Scout worker read failed")}),
                    ),
                };
                ScoutWorkerRouteResult {
                    request_id: format!("ui-read-{name}"),
                    strategy,
                    status,
                    body,
                    elapsed_ms: None,
                }
            });
        }
        if let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(result) => results.push(result),
                Err(error) => {
                    return Err((
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(
                            serde_json::json!({"status":"unavailable","reason":"scout_partition_task_failed","detail":error.to_string()}),
                        ),
                    ));
                }
            }
        }
    }
    results.sort_by_key(|result| result.strategy.as_str());
    let mut response = learning::aggregate_scout_decision_funnel_partitions(path, results);
    response.body["provenance"] = serde_json::json!({
        "source":"strategy-x-state/scout_records",
        "databaseMode":"read_only",
        "partitionCount":SCOUT_READ_PARTITIONS.len(),
        "retrievedAtMs":unix_now_ms(),
        "queryTimeoutMs":3000,
        "maxConcurrentPartitions":SCOUT_READ_FANOUT_LIMIT,
    });
    Ok(Json(response.body))
}

#[derive(Deserialize)]
struct AuditQuery {
    stage: Option<String>,
    since: Option<u64>,
    cursor: Option<i64>,
    execution: Option<bool>,
    decision_ids: Option<String>,
    limit: Option<usize>,
}

#[derive(Clone, Deserialize)]
struct DecisionExplorerQuery {
    from_ms: i64,
    to_ms: i64,
    strategy: Option<String>,
    symbol: Option<String>,
    gate: Option<String>,
    outcome: Option<String>,
    reason: Option<String>,
    opportunity_id: Option<String>,
    decision_id: Option<String>,
    search: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct QeprObservationQuery {
    candidate_id: String,
    limit: Option<usize>,
    cursor: Option<usize>,
}

async fn decision_explorer(
    State(state): State<AppState>,
    Query(query): Query<DecisionExplorerQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    if query.from_ms < 0 || query.to_ms < query.from_ms {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"status":"error","reason":"invalid_time_range"})),
        ));
    }
    let path = state.database_path.clone();
    let result = run_read_blocking(&state, "autotrader.decisions", move || {
        load_decision_explorer_page(&path, &query, limit)
    })
    .await?;
    Ok(Json(result))
}

async fn audit(
    State(state): State<AppState>,
    Query(query): Query<AuditQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let limit = query.limit.unwrap_or(1000);
    if !(1..=10_000).contains(&limit) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"status":"error","reason":"limit_must_be_1_to_10000"})),
        ));
    }
    let path = state.database_path.clone();
    let stage = query.stage;
    let stage_for_log = stage.as_deref().unwrap_or("none").to_owned();
    let since = query.since.map(|value| value.min(i64::MAX as u64) as i64);
    let cursor = query.cursor;
    let execution = query.execution.unwrap_or(false);
    let decision_ids = query.decision_ids;
    let query_started = Instant::now();
    let now = unix_now_ms();
    let result = run_read_blocking(&state, "autotrader.audit", move || {
        if !path.exists() {
            anyhow::bail!("persisted AutoTrader audit source is unavailable");
        }
        let connection = open_read_only(&path)?;
        let table_exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit_events')",
            [],
            |row| row.get(0),
        )?;
        anyhow::ensure!(table_exists, "persisted AutoTrader audit source is not initialized");
        drop(connection);
        if let Some(ids) = decision_ids {
            let items = load_auto_trader_execution_audits_by_decision_ids(&path, &ids)?;
            Ok(serde_json::json!({"items":items,"nextCursor":null,"sourceStatus":"available"}))
        } else {
            let result = load_auto_trader_audit_page(&path, stage.as_deref(), since, cursor, execution, limit)?;
            let mut result = result;
            result["sourceStatus"] = Value::String("available".into());
            Ok(result)
        }
    }).await?;
    eprintln!(
        "ui_read_query route=autotrader.audit elapsed_ms={} execution_only={} stage_filter={}",
        query_started.elapsed().as_millis(),
        execution,
        stage_for_log,
    );
    let mut result = result;
    result["provenance"] = serde_json::json!({"source":"auto_trader_audit_events","retrievedAtMs":now,"windowStartMs":since,"databaseMode":"read_only","queryTimeoutMs":3000});
    Ok(Json(result))
}

#[derive(Deserialize)]
struct FunnelQuery {
    window: Option<String>,
}

async fn funnel(
    State(state): State<AppState>,
    Query(query): Query<FunnelQuery>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    if query
        .window
        .as_deref()
        .is_some_and(|window| !matches!(window, "today" | "1h" | "24h" | "7d"))
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(
                serde_json::json!({"status":"error","reason":"window_must_be_today_1h_24h_or_7d"}),
            ),
        ));
    }
    let path = state.database_path.clone();
    let selected = query.window;
    let now = unix_now_ms();
    let query_started = Instant::now();
    let mut result = run_read_blocking(&state, "autotrader.funnel", move || {
        load_auto_trader_funnel_snapshot_timed(&path, selected.as_deref())
    })
    .await?;
    eprintln!(
        "ui_read_query route=autotrader.funnel result=ok elapsed_ms={}",
        query_started.elapsed().as_millis()
    );
    let source_status = if state.database_path.exists() {
        "available"
    } else {
        "unavailable"
    };
    result.value["sourceStatus"] = Value::String(source_status.into());
    result.value["provenance"] = serde_json::json!({"source":"auto_trader_audit_events","retrievedAtMs":now,"databaseMode":"read_only","queryTimeoutMs":3000});
    let serialize_started = Instant::now();
    let body = serde_json::to_vec(&result.value).map_err(|error| {
        (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({"status":"error","reason":"response_serialization_failed","detail":error.to_string()})))
    })?;
    let serialization_us = serialize_started.elapsed().as_micros();
    eprintln!(
        "{}",
        funnel_stage_log(
            result.sql_execution_us,
            result.row_materialization_json_decode_us,
            serialization_us
        )
    );
    Ok(Response::builder()
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .expect("static funnel response headers are valid"))
}

async fn strategy_catalogue(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = state.database_path.clone();
    let result = run_read_blocking(&state, "autotrader.qepr_catalog", move || {
        load_strategy_catalogue(&path)
    })
    .await?;
    Ok(Json(result))
}

async fn qepr_observations(
    State(state): State<AppState>,
    Query(query): Query<QeprObservationQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let candidate_id = query.candidate_id.trim().to_owned();
    if candidate_id.is_empty() || candidate_id.len() > 64 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"status":"error","reason":"invalid_candidate_id"})),
        ));
    }
    let limit = query.limit.unwrap_or(30).clamp(1, 50);
    let offset = query.cursor.unwrap_or(0).min(5_000);
    let path = state.database_path.clone();
    let result = run_read_blocking(&state, "autotrader.qepr_observations", move || {
        load_qepr_observation_page(&path, &candidate_id, limit, offset)
    })
    .await?;
    Ok(Json(result))
}

fn load_qepr_observation_page(
    database_path: &PathBuf,
    candidate_id: &str,
    limit: usize,
    offset: usize,
) -> anyhow::Result<Value> {
    let limit = limit.clamp(1, 50);
    let offset = offset.min(5_000);
    if !database_path.exists() {
        return Ok(serde_json::json!({
            "items": [], "page": {"pageSize":0,"hasMore":false,"nextCursor":null,"totalMatching":null,"totalStatus":"unknown"},
            "sourceStatus":"unavailable", "retention":"unknown", "partial":true
        }));
    }
    let connection = open_auto_trader_audit_read_connection(database_path)?;
    let Some(records) = read_normalized_settings_field(&connection, "qepr_observation_records")?
    else {
        return Ok(serde_json::json!({
            "items": [], "page": {"pageSize":0,"hasMore":false,"nextCursor":null,"totalMatching":null,"totalStatus":"unknown"},
            "sourceStatus":"unavailable", "retention":"unknown", "partial":true
        }));
    };
    let object = records.as_object().ok_or_else(|| {
        anyhow::anyhow!("persisted QEPR observation records have an invalid shape")
    })?;
    let mut matched = object
        .iter()
        .filter(|(_, record)| {
            record["candidateConfigurationIdentity"]["candidateId"] == candidate_id
        })
        .map(|(key, record)| (key.as_str(), record))
        .collect::<Vec<_>>();
    matched.sort_by(|(left_key, left), (right_key, right)| {
        right["evaluatedAtMs"]
            .as_u64()
            .cmp(&left["evaluatedAtMs"].as_u64())
            .then_with(|| right_key.cmp(left_key))
    });
    let total = matched.len();
    let page = matched
        .into_iter()
        .skip(offset)
        .take(limit + 1)
        .collect::<Vec<_>>();
    let has_more = page.len() > limit;
    let records = page
        .into_iter()
        .take(limit)
        .map(|(key, record)| {
            let timestamp = record["evaluatedAtMs"].as_u64().unwrap_or_default();
            serde_json::json!({
                "rowId": format!("qepr:{}:{}", candidate_id, key),
                "timestampMs": timestamp,
                "event": {
                    "sourcePopulation":"qepr_observation",
                    "observationId": key,
                    "candidateId": record["candidateConfigurationIdentity"]["candidateId"],
                    "candidateConfigurationIdentity": record["candidateConfigurationIdentity"],
                    "configurationHash": record["candidateConfigurationIdentity"]["contentHash"],
                    "configurationVersion": record["candidateConfigurationIdentity"]["configurationVersion"],
                    "symbol": record["symbol"],
                    "timeframe": record["timeframe"],
                    "evaluatedAtMs": record["evaluatedAtMs"],
                    "signalCloseTimeMs": record["signalCloseTimeMs"],
                    "entryConditionsMet": record["entryConditionsMet"],
                    "regimeConditionsMet": record["regimeConditionsMet"],
                    "eligible": record["eligible"],
                    "sourceCandleIdentity": record["sourceCandleIdentity"],
                    "evidenceSchemaVersion": record["evidenceSchemaVersion"],
                    "gateEvidence": record["gateEvidence"]
                }
            })
        })
        .collect::<Vec<_>>();
    let page_size = records.len();
    Ok(serde_json::json!({
        "items": records,
        "page":{"pageSize":page_size,"hasMore":has_more,"nextCursor":if has_more { Some(offset.saturating_add(limit).to_string()) } else { None },"totalMatching":total,"totalStatus":"known"},
        "sourceStatus":"available",
        "retention":"latest_5000_completed_candle_evaluations",
        "partial": total > 5_000,
        "sourceCap":5_000
    }))
}

const SETTINGS_FIELD_MAX_BYTES: i64 = 4 * 1024 * 1024;

fn read_normalized_settings_field(
    connection: &rusqlite::Connection,
    field: &str,
) -> anyhow::Result<Option<Value>> {
    anyhow::ensure!(
        matches!(
            field,
            "learned_profiles"
                | "learned_walk_forward_evidence"
                | "approved_candidate_configurations"
                | "approved_candidate_loaded_at_ms"
                | "candidate_paper_parity_gates"
                | "configured_candidate_observations"
                | "configured_candidate_execution_evaluations"
                | "entries_paused"
                | "enabled"
                | "signal_strategies_enabled"
                | "exploratory_execution_authorized"
                | "active_portfolio_revision"
                | "orders"
                | "positions"
                | "strategy_positions"
                | "qepr_observation_registry"
                | "qepr_observation_records"
                | "qepr_observation_evaluation_counts"
                | "qepr_observation_blockers"
        ),
        "unsupported AutoTrader settings field"
    );
    let table = format!("setting_{field}");
    let table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [&table],
        |row| row.get(0),
    )?;
    if !table_exists {
        return Ok(None);
    }
    let row: Option<(Option<String>, i64)> = connection
        .query_row(
            &format!(
                "SELECT CASE WHEN length(value)<=?1 THEN value ELSE NULL END, length(value) \
                 FROM {table} WHERE id=1"
            ),
            [SETTINGS_FIELD_MAX_BYTES],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((value, byte_len)) = row else {
        return Ok(None);
    };
    anyhow::ensure!(
        byte_len <= SETTINGS_FIELD_MAX_BYTES,
        "AutoTrader settings field {field} exceeds the 4 MiB read bound"
    );
    value
        .map(|text| serde_json::from_str(&text).map_err(Into::into))
        .transpose()
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

fn json_field<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    value.get(camel).or_else(|| value.get(snake))
}

fn candidate_identity_matches(value: &Value, candidate_id: &str, version: u64, hash: &str) -> bool {
    let id = json_field(value, "candidateId", "candidate_id").and_then(Value::as_str);
    let candidate_version =
        json_field(value, "configurationVersion", "configuration_version").and_then(Value::as_u64);
    let candidate_hash = json_field(value, "contentHash", "content_hash").and_then(Value::as_str);
    id == Some(candidate_id) && candidate_version == Some(version) && candidate_hash == Some(hash)
}

fn identity_from_order(value: &Value) -> Option<&Value> {
    let revalidation = json_field(value, "revalidationSnapshot", "revalidation_snapshot")?;
    let submission = json_field(revalidation, "submissionRequest", "submission_request")?;
    let body = submission.get("body")?;
    let lifecycle = body.get("lifecycle")?;
    json_field(
        lifecycle,
        "candidateConfigurationIdentity",
        "candidate_configuration_identity",
    )
}

fn identity_from_position(value: &Value) -> Option<&Value> {
    let snapshot = json_field(
        value,
        "candidateConfigurationSnapshot",
        "candidate_configuration_snapshot",
    )?;
    json_field(snapshot, "identity", "identity")
}

fn qepr_parity_evidence(candidate_id: &str) -> (&'static str, &'static str) {
    match candidate_id {
        "DAY001" => (
            "validated",
            "Full same-input Rust/source history and deterministic lifecycle fixture; not proof of production paper admission.",
        ),
        "DAY004" | "DAY005" | "DAY009" | "DAY010" => (
            "validated",
            "Full selected-source event-history parity is documented; ledger/admission evidence remains distinct.",
        ),
        "DE001" | "DE011" | "DE017" => (
            "validated",
            "Full same-input research-source history parity is documented.",
        ),
        "DE005" => (
            "partial_blocked",
            "Direct higher-timeframe parity is 34/205; source latest-fresh daily alignment differs from runtime exact-close contract.",
        ),
        "DE008" => (
            "partial_blocked",
            "Focused ATR component and available history are covered; complete bracket/gap/stop-first parity is not established.",
        ),
        "DE010" => (
            "partial_blocked",
            "Available event windows reconcile, but exhaustive event-level source export is absent.",
        ),
        "MR001" | "MR003" | "MR004" | "MR010" | "MR011" | "MR012" | "MR021" | "MR026" => (
            "validated",
            "Full configured source-state history parity is documented; ledger joins do not establish runtime admission.",
        ),
        "MT001" | "MT002" | "MT006" | "MT007" => (
            "validated",
            "Full same-input configured source history parity is documented.",
        ),
        _ => (
            "unknown",
            "No candidate-specific parity evidence is classified.",
        ),
    }
}

fn catalog_runtime_field(
    connection: &rusqlite::Connection,
    field: &str,
) -> anyhow::Result<(Value, bool)> {
    match read_normalized_settings_field(connection, field)? {
        Some(value) if value.is_object() => Ok((value, true)),
        Some(_) => Ok((empty_object(), false)),
        None => Ok((empty_object(), false)),
    }
}

fn catalog_runtime_value_field(
    connection: &rusqlite::Connection,
    field: &str,
) -> anyhow::Result<(Option<Value>, bool)> {
    let value = read_normalized_settings_field(connection, field)?;
    let available = value.is_some();
    Ok((value, available))
}

fn catalog_bounded_runtime_value_field(
    connection: &rusqlite::Connection,
    field: &str,
    max_bytes: i64,
) -> anyhow::Result<(Option<Value>, bool)> {
    let table = format!("setting_{field}");
    let table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [&table],
        |row| row.get(0),
    )?;
    if !table_exists {
        return Ok((None, false));
    }
    let row: Option<(Option<String>, i64)> = connection
        .query_row(
            &format!(
                "SELECT CASE WHEN length(value)<=?1 THEN value ELSE NULL END, length(value) \
                 FROM {table} WHERE id=1"
            ),
            [max_bytes],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((value, byte_len)) = row else {
        return Ok((None, false));
    };
    if byte_len > max_bytes {
        return Ok((None, false));
    }
    let value = value.map(|text| serde_json::from_str(&text)).transpose()?;
    let available = value.is_some();
    Ok((value, available))
}

fn qepr_entry_permitted(
    strictly_eligible: bool,
    autotrader_enabled: Option<bool>,
    entries_paused: Option<bool>,
    exploratory_execution_enabled: Option<bool>,
    paper_exchange_only: bool,
) -> Option<bool> {
    Some(
        strictly_eligible
            && autotrader_enabled?
            && !entries_paused?
            && !exploratory_execution_enabled?
            && paper_exchange_only,
    )
}

fn portfolio_entry_permitted(
    selected: bool,
    autotrader_enabled: Option<bool>,
    entries_paused: Option<bool>,
    exploratory_execution_enabled: Option<bool>,
    paper_exchange_only: bool,
) -> Option<bool> {
    qepr_entry_permitted(
        selected,
        autotrader_enabled,
        entries_paused,
        exploratory_execution_enabled,
        paper_exchange_only,
    )
}

#[cfg(test)]
mod qepr_execution_status_tests {
    use super::{catalog_bounded_runtime_value_field, qepr_entry_permitted};

    #[test]
    fn qepr_entry_permission_is_paper_only_and_fails_closed_on_unknown_controls() {
        assert_eq!(
            qepr_entry_permitted(true, Some(true), Some(false), Some(false), true),
            Some(true)
        );
        assert_eq!(
            qepr_entry_permitted(true, Some(true), Some(true), Some(false), true),
            Some(false)
        );
        assert_eq!(
            qepr_entry_permitted(true, Some(true), Some(false), Some(true), true),
            Some(false)
        );
        assert_eq!(
            qepr_entry_permitted(true, Some(true), Some(false), Some(false), false),
            Some(false)
        );
        assert_eq!(
            qepr_entry_permitted(true, None, Some(false), Some(false), true),
            None
        );
    }

    #[test]
    fn oversized_order_history_is_unavailable_without_failing_catalog_reads() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE setting_orders(id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);",
            )
            .unwrap();
        let oversized = format!("{}", "x".repeat(32));
        connection
            .execute(
                "INSERT INTO setting_orders(id,value) VALUES(1,?1)",
                [oversized],
            )
            .unwrap();
        let (orders, available) =
            catalog_bounded_runtime_value_field(&connection, "orders", 16).unwrap();
        assert!(!available);
        assert!(orders.is_none());
    }
}

fn strategy_open_position_projection(symbol: &str, position: &Value) -> Option<Value> {
    let quantity = position["quantity"]
        .as_f64()
        .filter(|quantity| quantity.is_finite() && quantity.abs() > 1e-12)?;
    let average_entry_price = position["average_entry_price"]
        .as_f64()
        .filter(|price| price.is_finite() && *price > 0.0);
    let realized_pnl = position["realized_pnl"]
        .as_f64()
        .filter(|pnl| pnl.is_finite());
    Some(serde_json::json!({
        "symbol": symbol,
        "side": if quantity > 0.0 { "long" } else { "short" },
        "quantity": quantity,
        "averageEntryPrice": average_entry_price,
        "realizedPnl": realized_pnl
    }))
}

fn load_strategy_catalogue(path: &PathBuf) -> anyhow::Result<Value> {
    anyhow::ensure!(
        path.exists(),
        "persisted AutoTrader settings are unavailable"
    );
    let connection = open_read_only(path)?;
    let execution_destination = std::env::var("PAPER_EXCHANGE_RSOCKET_URL").ok();
    let paper_exchange_only = execution_destination
        .as_deref()
        .is_some_and(|destination| destination == "ws://paper-exchange:10006");
    let (registrations, registrations_available) =
        catalog_runtime_field(&connection, "approved_candidate_configurations")?;
    let (loaded_at, _) = catalog_runtime_field(&connection, "approved_candidate_loaded_at_ms")?;
    let (paper_gates, paper_gates_available) =
        catalog_runtime_field(&connection, "candidate_paper_parity_gates")?;
    let (observations, observations_available) = catalog_bounded_runtime_value_field(
        &connection,
        "configured_candidate_observations",
        SETTINGS_FIELD_MAX_BYTES,
    )?;
    // Retained execution observations can grow past the UI's per-field read
    // budget. Keep candidate definitions and other runtime state available;
    // the execution summary below reports unknown when this evidence is too
    // large to read safely.
    let (execution_evaluations, execution_evaluations_available) =
        catalog_bounded_runtime_value_field(
            &connection,
            "configured_candidate_execution_evaluations",
            SETTINGS_FIELD_MAX_BYTES,
        )?;
    let (entries_paused_value, entries_paused_available) =
        catalog_runtime_value_field(&connection, "entries_paused")?;
    let (autotrader_enabled_value, autotrader_enabled_available) =
        catalog_runtime_value_field(&connection, "enabled")?;
    let (active_portfolio_value, active_portfolio_available) =
        catalog_runtime_value_field(&connection, "active_portfolio_revision")?;
    let (exploratory_value, exploratory_available) =
        catalog_runtime_value_field(&connection, "exploratory_execution_authorized")?;
    // Order history can be much larger than the compact execution registry.
    // Keep this dashboard request bounded and report activity as unknown rather
    // than failing the entire QEPR catalogue when old ledger history exceeds it.
    let (orders_value, orders_available) =
        catalog_bounded_runtime_value_field(&connection, "orders", SETTINGS_FIELD_MAX_BYTES)?;
    let (positions_value, positions_available) = catalog_runtime_field(&connection, "positions")?;
    let (strategy_positions_value, strategy_positions_available) =
        catalog_runtime_field(&connection, "strategy_positions")?;
    let (qepr_observation_registry, qepr_registry_available) =
        catalog_runtime_field(&connection, "qepr_observation_registry")?;
    let (qepr_observation_records, qepr_records_available) = catalog_bounded_runtime_value_field(
        &connection,
        "qepr_observation_records",
        SETTINGS_FIELD_MAX_BYTES,
    )?;
    let (qepr_observation_evaluation_counts, qepr_counts_available) =
        catalog_runtime_field(&connection, "qepr_observation_evaluation_counts")?;
    let (qepr_observation_blockers, qepr_blockers_available) =
        catalog_runtime_field(&connection, "qepr_observation_blockers")?;

    let registration_values = registrations.as_object().cloned().unwrap_or_default();
    let loaded_values = loaded_at.as_object().cloned().unwrap_or_default();
    let gate_values = paper_gates.as_object().cloned().unwrap_or_default();
    let observation_values = observations
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let execution_evaluation_values = execution_evaluations
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let entries_paused = entries_paused_value.as_ref().and_then(Value::as_bool);
    let autotrader_enabled = autotrader_enabled_value.as_ref().and_then(Value::as_bool);
    let active_portfolio = active_portfolio_value
        .as_ref()
        .filter(|value| value.is_object());
    let portfolio_revision_id =
        active_portfolio.and_then(|revision| revision["revisionId"].as_str());
    let portfolio_entries = active_portfolio
        .and_then(|revision| revision["entries"].as_object())
        .cloned()
        .unwrap_or_default();
    let exploratory_execution_enabled = exploratory_value.as_ref().and_then(Value::as_bool);
    let order_values = orders_value
        .as_ref()
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let position_values = positions_value.as_object().cloned().unwrap_or_default();
    let strategy_position_values = strategy_positions_value
        .as_object()
        .cloned()
        .unwrap_or_default();
    let qepr_registry_values = qepr_observation_registry
        .as_object()
        .cloned()
        .unwrap_or_default();
    let qepr_record_values = qepr_observation_records
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let qepr_count_values = qepr_observation_evaluation_counts
        .as_object()
        .cloned()
        .unwrap_or_default();
    let qepr_blocker_values = qepr_observation_blockers
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mut candidates = Vec::with_capacity(26);

    let canonical_catalogue = strategy::canonical_strategy_catalogue()?;
    let qepr_records = canonical_catalogue
        .iter()
        .filter(|record| record.provenance == "qepr_frozen")
        .collect::<Vec<_>>();
    for catalogue_record in qepr_records
        .iter()
        .copied()
        .filter(|record| record.configuration_hash.is_some())
    {
        let candidate_id = catalogue_record.strategy_id.as_str();
        let configuration: strategy::core::StrategyConfiguration =
            serde_json::from_value(catalogue_record.definition.clone())?;
        let source_hash = catalogue_record
            .configuration_hash
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("canonical QEPR configuration hash missing"))?;
        anyhow::ensure!(
            configuration.candidate_id == candidate_id,
            "canonical QEPR identity mismatch"
        );
        let runtime_registrations = registration_values
            .iter()
            .filter(|(_, value)| value["configuration"]["candidateId"] == candidate_id)
            .map(|(key, value)| {
                let runtime_hash = value["contentHash"].as_str();
                let loaded_at_ms = loaded_values.get(key).and_then(Value::as_u64);
                let paper_gate_enabled = gate_values
                    .get(key)
                    .and_then(|gate| gate["enabled"].as_bool());
                let approval_matches = value["approval"]["approvedContentHash"].as_str()
                    == runtime_hash;
                let observation_ready = loaded_at_ms.is_some()
                    && runtime_hash.is_some()
                    && runtime_hash == Some(source_hash)
                    && approval_matches
                    && value["enabled"].as_bool() == Some(false)
                    && value["automaticPromotion"].as_bool() == Some(false)
                    && value["activation"].is_null()
                    && value["rollback"].is_null()
                    && value["validationState"] == "schema_valid"
                    && value["promotionState"] == "approved";
                serde_json::json!({
                    "configurationVersion": value["configuration"]["configurationVersion"],
                    "contentHash": runtime_hash,
                    "hashMatchesResearchFixture": runtime_hash == Some(source_hash),
                    "registered": true,
                    "loaded": loaded_at_ms.is_some(),
                    "loadedAtMs": loaded_at_ms,
                    "observationReady": false,
                    "observationBlocker": if observation_ready { "normal Insights subscription pipeline is not connected to QEPR candidate observation" } else { "exact-hash manual approval and disabled load are required before observation" },
                    "enabled": value["enabled"],
                    "automaticPromotion": value["automaticPromotion"],
                    "paperAuthorized": paper_gate_enabled,
                    "validationState": value["validationState"],
                    "promotionState": value["promotionState"]
                })
            })
            .collect::<Vec<_>>();
        let candidate_observations = observation_values
            .values()
            .filter(|value| value["candidateConfigurationIdentity"]["candidateId"] == candidate_id)
            .collect::<Vec<_>>();
        let qepr_registration = qepr_registry_values.iter().find(|(_, value)| {
            value["candidateConfigurationIdentity"]["candidateId"] == candidate_id
        });
        let qepr_registration_key = qepr_registration.map(|(key, _)| key.as_str());
        let qepr_registered_hash = qepr_registration
            .and_then(|(_, value)| value["candidateConfigurationIdentity"]["contentHash"].as_str());
        let executable_registration = runtime_registrations.iter().find(|registration| {
            registration["loaded"] == true
                && registration["contentHash"] == source_hash
                && registration["configurationVersion"].as_u64().is_some()
        });
        let executable_key = executable_registration.and_then(|registration| {
            registration_values.iter().find_map(|(key, value)| {
                (value["configuration"]["candidateId"] == candidate_id
                    && value["configuration"]["configurationVersion"]
                        == registration["configurationVersion"]
                    && value["contentHash"] == source_hash)
                    .then_some(key)
            })
        });
        let executable_gate = executable_key.and_then(|key| gate_values.get(key));
        let portfolio_entry = portfolio_entries.get(candidate_id);
        let portfolio_enabled_for_exact_hash = portfolio_entry.is_some_and(|entry| {
            let expected_implementation_version = configuration.configuration_version.to_string();
            entry["status"] == "enabled"
                && entry["configurationHash"].as_str() == Some(source_hash)
                && entry["implementationVersion"].as_str()
                    == Some(expected_implementation_version.as_str())
        });
        let executable_version = executable_registration
            .and_then(|registration| registration["configurationVersion"].as_u64())
            .unwrap_or_default();
        let candidate_orders = order_values
            .iter()
            .filter(|order| {
                identity_from_order(order).is_some_and(|identity| {
                    candidate_identity_matches(
                        identity,
                        candidate_id,
                        executable_version,
                        source_hash,
                    )
                })
            })
            .collect::<Vec<_>>();
        let candidate_positions = position_values
            .iter()
            .filter(|(_, position)| {
                identity_from_position(position).is_some_and(|identity| {
                    candidate_identity_matches(
                        identity,
                        candidate_id,
                        executable_version,
                        source_hash,
                    )
                })
            })
            .collect::<Vec<_>>();
        let candidate_strategy_key = format!(
            "qepr_candidate::qepr:{candidate_id}:v{executable_version}:{}",
            source_hash
        );
        let mut candidate_strategy_positions = Vec::new();
        for (symbol, keyed_positions) in &strategy_position_values {
            if let Some(position) = keyed_positions
                .as_object()
                .and_then(|values| values.get(&candidate_strategy_key))
            {
                candidate_strategy_positions.push((symbol, position));
            }
        }
        let attributed_positions = if candidate_strategy_positions.is_empty() {
            candidate_positions.as_slice()
        } else {
            &[]
        };
        let candidate_open_positions = attributed_positions
            .iter()
            .filter_map(|(symbol, position)| strategy_open_position_projection(symbol, position))
            .chain(
                candidate_strategy_positions
                    .iter()
                    .filter_map(|(symbol, position)| {
                        strategy_open_position_projection(symbol, position)
                    }),
            )
            .collect::<Vec<_>>();
        let current_position_count = attributed_positions
            .iter()
            .filter(|(_, position)| position["quantity"].as_f64().unwrap_or_default() > 0.0)
            .count()
            + candidate_strategy_positions
                .iter()
                .filter(|(_, position)| position["quantity"].as_f64().unwrap_or_default() > 0.0)
                .count();
        let open_order_count = candidate_orders
            .iter()
            .filter(|order| {
                let status = order["status"].as_str().unwrap_or_default();
                let remaining = order["quantity"].as_f64().unwrap_or_default()
                    - order["filled_quantity"].as_f64().unwrap_or_default();
                remaining > 0.0
                    && !matches!(
                        status.to_ascii_lowercase().as_str(),
                        "closed"
                            | "filled"
                            | "rejected"
                            | "failed"
                            | "cancelled"
                            | "canceled"
                            | "expired"
                    )
            })
            .count();
        let candidate_order_realized_pnl = candidate_orders
            .iter()
            .map(|order| order["realized_pnl"].as_f64().unwrap_or_default())
            .sum::<f64>();
        let candidate_position_realized_pnl = attributed_positions
            .iter()
            .map(|(_, position)| position["realized_pnl"].as_f64().unwrap_or_default())
            .chain(
                candidate_strategy_positions
                    .iter()
                    .map(|(_, position)| position["realized_pnl"].as_f64().unwrap_or_default()),
            )
            .sum::<f64>();
        let now_ms = unix_now_ms().max(0) as u64;
        let approval = executable_gate
            .and_then(|gate| gate.get("approval"))
            .filter(|value| value.is_object());
        let approval_expires_at_ms = approval.and_then(|value| value["expiresAtMs"].as_u64());
        let approval_identity_matches = approval.is_some_and(|value| {
            value["candidateConfigurationIdentity"]["candidateId"] == candidate_id
                && value["candidateConfigurationIdentity"]["configurationVersion"]
                    == executable_registration.unwrap()["configurationVersion"]
                && value["candidateConfigurationIdentity"]["contentHash"] == source_hash
                && value["frozenPortfolioId"] == "qepr-final-portfolio-selection-v1"
        });
        let frozen_identity_matches = qepr_registration.is_some_and(|(_, registration)| {
            registration["candidateConfigurationIdentity"]["candidateId"] == candidate_id
                && registration["candidateConfigurationIdentity"]["configurationVersion"]
                    == executable_registration
                        .map(|runtime| runtime["configurationVersion"].clone())
                        .unwrap_or(Value::Null)
                && registration["candidateConfigurationIdentity"]["contentHash"] == source_hash
        });
        let gate_matches_approval = executable_gate.is_some_and(|gate| {
            gate["candidateConfigurationIdentity"]["candidateId"] == candidate_id
                && gate["candidateConfigurationIdentity"]["configurationVersion"]
                    == executable_registration
                        .map(|runtime| runtime["configurationVersion"].clone())
                        .unwrap_or(Value::Null)
                && gate["candidateConfigurationIdentity"]["contentHash"] == source_hash
                && approval.is_some_and(|value| {
                    gate["approvedBy"] == value["approverId"]
                        && gate["paperEvidenceId"] == value["paperExecutionEvidence"]["evidenceId"]
                        && gate["paperEvidenceHash"]
                            == value["paperExecutionEvidence"]["contentHash"]
                        && gate["parityEvidenceId"]
                            == value["researchRuntimeParityEvidence"]["evidenceId"]
                        && gate["parityEvidenceHash"]
                            == value["researchRuntimeParityEvidence"]["contentHash"]
                })
        });
        let approval_valid = approval_identity_matches
            && gate_matches_approval
            && approval.is_some_and(|value| {
                let issued = value["issuedAtMs"].as_u64().unwrap_or_default();
                let expires = value["expiresAtMs"].as_u64().unwrap_or_default();
                value["schemaVersion"] == 1
                    && issued > 0
                    && issued <= now_ms
                    && expires > now_ms
                    && expires.saturating_sub(issued) <= 30 * 24 * 60 * 60 * 1_000
                    && value["sourceEventCount"].as_u64().unwrap_or_default() > 0
                    && value["paperExecutionStatus"] == "approved_paper_only"
                    && value["approverId"].as_str().is_some_and(|approver| {
                        !approver.trim().is_empty() && approver.len() <= 256
                    })
                    && [
                        "sourceCausalEvidence",
                        "researchRuntimeParityEvidence",
                        "executableEntryEvidence",
                        "executableExitEvidence",
                        "paperExecutionEvidence",
                    ]
                    .iter()
                    .all(|field| {
                        value[*field]["verificationStatus"] == "verified"
                            && value[*field]["evidenceId"]
                                .as_str()
                                .is_some_and(|id| !id.trim().is_empty() && id.len() <= 256)
                            && value[*field]["contentHash"].as_str().is_some_and(|hash| {
                                let digest = hash.strip_prefix("sha256:").unwrap_or_default();
                                digest.len() == 64
                                    && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                            })
                    })
            });
        let approval_enabled = executable_gate.is_some_and(|gate| gate["enabled"] == true);
        let configured_direction = configuration.market.direction;
        let mut activation_blockers = Vec::new();
        if !active_portfolio_available {
            activation_blockers
                .push("authoritative active portfolio revision is unavailable".to_owned());
        }
        if !registrations_available {
            activation_blockers.push("executable registration state is unavailable".to_owned());
        } else if executable_registration.is_none() {
            activation_blockers
                .push("exact frozen executable configuration is not loaded".to_owned());
        }
        if !frozen_identity_matches {
            activation_blockers.push(
                "observation registration does not match the exact frozen identity".to_owned(),
            );
        }
        if !approval_valid {
            activation_blockers.push(
                "exact-hash paper authorization is missing, expired, invalid, or revoked"
                    .to_owned(),
            );
        }
        if !approval_enabled {
            activation_blockers.push("exact-hash paper approval gate is disabled".to_owned());
        }
        if configured_direction != strategy::core::TradeDirection::Long {
            activation_blockers.push(
                "authenticated derivative/short Paper Exchange capability is unavailable"
                    .to_owned(),
            );
        }
        if exploratory_execution_enabled != Some(false) {
            activation_blockers.push("exploratory execution is not confirmed disabled".to_owned());
        }
        if !paper_exchange_only {
            activation_blockers.push("Paper Exchange-only destination is not confirmed".to_owned());
        }
        let activation_eligible = activation_blockers.is_empty();
        let strict_execution_eligible = portfolio_enabled_for_exact_hash
            && executable_registration.is_some()
            && frozen_identity_matches
            && approval_valid
            && approval_enabled;
        let entry_permitted = qepr_entry_permitted(
            strict_execution_eligible,
            autotrader_enabled,
            entries_paused,
            exploratory_execution_enabled,
            paper_exchange_only,
        );
        let qepr_observation_records_for_candidate = qepr_record_values
            .values()
            .filter(|value| value["candidateConfigurationIdentity"]["candidateId"] == candidate_id)
            .collect::<Vec<_>>();
        let mut execution_evaluations_for_candidate = execution_evaluation_values
            .values()
            .filter(|value| {
                value["candidateConfigurationIdentity"]["candidateId"] == candidate_id
                    && value["candidateConfigurationIdentity"]["contentHash"] == source_hash
                    && value["portfolioRevisionId"].as_str() == portfolio_revision_id
            })
            .collect::<Vec<_>>();
        execution_evaluations_for_candidate
            .sort_by_key(|value| value["evaluatedAtMs"].as_u64().unwrap_or_default());
        let latest_execution_evaluation = execution_evaluations_for_candidate.last().copied();
        let execution_window_start_ms = now_ms.saturating_sub(24 * 60 * 60 * 1_000);
        let execution_evaluations_24h = execution_evaluations_for_candidate
            .iter()
            .filter(|value| {
                value["evaluatedAtMs"]
                    .as_u64()
                    .is_some_and(|timestamp| timestamp >= execution_window_start_ms)
            })
            .copied()
            .collect::<Vec<_>>();
        let eligible_signals_24h = execution_evaluations_24h
            .iter()
            .filter(|value| value["eligibleSignalEmitted"] == true)
            .count();
        let last_eligible_signal_at_ms = execution_evaluations_for_candidate
            .iter()
            .rev()
            .find(|value| value["eligibleSignalEmitted"] == true)
            .and_then(|value| value["evaluatedAtMs"].as_u64());
        let qepr_last_evaluation_ms = qepr_observation_records_for_candidate
            .iter()
            .filter_map(|value| value["evaluatedAtMs"].as_u64())
            .max();
        let latest_observation = qepr_observation_records_for_candidate
            .iter()
            .max_by_key(|value| value["evaluatedAtMs"].as_u64().unwrap_or_default());
        let qepr_evaluation_count = qepr_registration_key
            .and_then(|key| qepr_count_values.get(key))
            .and_then(Value::as_u64);
        let qepr_blocker = qepr_registration_key.and_then(|key| qepr_blocker_values.get(key));
        let (qepr_blocked_stage, qepr_blocked_reason) = if !qepr_registry_available {
            (
                "observation_registry_evidence",
                "observation-only registry evidence unavailable; registration is unknown",
            )
        } else if let Some(blocker) = qepr_blocker {
            (
                blocker["stage"].as_str().unwrap_or("observation_evaluator"),
                blocker["explanation"]
                    .as_str()
                    .unwrap_or("Observation blocker recorded; details unavailable"),
            )
        } else if qepr_registration.is_none() {
            (
                "observation_registration",
                "not in the observation-only runtime registry",
            )
        } else if qepr_evaluation_count.unwrap_or(0) == 0 {
            (
                "observation_market_data",
                "registered for observation; no persisted completed-candle evaluation yet",
            )
        } else {
            (
                "none",
                "persisted observation evaluations are present; no current blocker is recorded",
            )
        };
        let last_evaluation_ms = candidate_observations
            .iter()
            .filter_map(|value| value["evaluatedAtMs"].as_u64())
            .max();
        let latest_eligible_records = candidate_observations
            .iter()
            .filter(|value| value["eligible"].as_bool() == Some(true))
            .count();
        let (parity_status, parity_evidence) = qepr_parity_evidence(candidate_id);
        let paper_orders_attempted = Value::Null;
        let observation_ready = runtime_registrations
            .iter()
            .any(|registration| registration["observationReady"] == true);
        let observation_last_decision = latest_observation.map(|value| {
            serde_json::json!({
                "entryConditionsMet": value["entryConditionsMet"],
                "regimeConditionsMet": value["regimeConditionsMet"],
                "eligible": value["eligible"],
                "symbol": value["symbol"],
                "timeframe": value["timeframe"],
                "sourceCandleIdentity": value["sourceCandleIdentity"]
            })
        });
        let last_execution_decision = latest_execution_evaluation.map(|value| {
            serde_json::json!({
                "entryConditionsMet": value["entryConditionsMet"],
                "regimeConditionsMet": value["regimeConditionsMet"],
                "eligible": value["eligible"],
                "eligibleSignalEmitted": value["eligibleSignalEmitted"],
                "predicateEvidence": value["predicateEvidence"],
                "symbol": value["symbol"],
                "timeframe": value["timeframe"],
                "sourceCandleIdentity": value["sourceCandleIdentity"],
                "portfolioRevisionId": value["portfolioRevisionId"]
            })
        });
        let execution_state = serde_json::json!({
            "portfolioRevisionId": portfolio_revision_id,
            "portfolioStatus": portfolio_entry.and_then(|entry| entry["status"].as_str()),
            "portfolioConfigurationHash": portfolio_entry.and_then(|entry| entry["configurationHash"].as_str()),
            "registered": executable_registration.is_some(),
            "loaded": executable_registration.is_some(),
            "configurationHash": executable_registration.and_then(|registration| registration["contentHash"].as_str()),
                    "exactHashMatchesFrozen": executable_registration.is_some(),
            "approvalStatus": if approval.is_none() { "unapproved" } else if !approval_valid { "expired_or_invalid" } else if approval_enabled { "paper_enabled" } else { "disabled" },
            "approvalEnabled": approval_enabled,
            "approvalExpiresAtMs": approval_expires_at_ms,
            "strictExecutionEligible": strict_execution_eligible,
            "activationEligible": activation_eligible,
            "activationBlockers": activation_blockers,
            "stateAvailable": active_portfolio_available && entries_paused_available && autotrader_enabled_available && exploratory_available && registrations_available && qepr_registry_available && paper_gates_available && execution_destination.is_some(),
            "executionDestination": execution_destination.as_ref().map(|destination| if destination == "ws://paper-exchange:10006" { "Paper Exchange" } else { "Non-paper / unknown destination" }),
            "entriesPaused": entries_paused,
            "autoTraderEnabled": autotrader_enabled,
            "entryPermitted": if active_portfolio_available && entries_paused_available && autotrader_enabled_available && exploratory_available && registrations_available && qepr_registry_available && paper_gates_available && execution_destination.is_some() { entry_permitted.map(Value::from).unwrap_or(Value::Null) } else { Value::Null },
            "exploratoryExecutionEnabled": exploratory_execution_enabled,
            "currentPositionCount": if positions_available || strategy_positions_available { Value::from(current_position_count) } else { Value::Null },
            "openOrderCount": if orders_available { Value::from(open_order_count) } else { Value::Null },
            "orderRealizedPnl": if orders_available { Value::from(candidate_order_realized_pnl) } else { Value::Null },
            "positionRealizedPnl": if positions_available || strategy_positions_available { Value::from(candidate_position_realized_pnl) } else { Value::Null },
            "openPositions": if positions_available || strategy_positions_available { Value::from(candidate_open_positions) } else { Value::Null },
            "attributedActivityStatus": if orders_available && (positions_available || strategy_positions_available) { "exact candidate identity joins available" } else if !orders_available { "order history exceeds the bounded UI read or is unavailable; order activity is unknown" } else { "candidate-linked position source unavailable" },
            "lastEvaluationAtMs": latest_execution_evaluation.and_then(|value| value["evaluatedAtMs"].as_u64()),
            "lastDecision": last_execution_decision,
            "evaluationCount24h": if execution_evaluations_available { Value::from(execution_evaluations_24h.len()) } else { Value::Null },
            "eligibleSignalCount24h": if execution_evaluations_available { Value::from(eligible_signals_24h) } else { Value::Null },
            "lastEligibleSignalAtMs": if execution_evaluations_available { last_eligible_signal_at_ms.map(Value::from).unwrap_or(Value::Null) } else { Value::Null },
            "evaluationEvidenceStatus": if execution_evaluations_available { "bounded retained AutoTrader execution evaluations; not observation-only evaluations" } else { "AutoTrader execution evaluation evidence unavailable" },
            "observationLastEvaluationAtMs": latest_observation.and_then(|value| value["evaluatedAtMs"].as_u64()),
            "observationLastDecision": observation_last_decision,
        });
        candidates.push(serde_json::json!({
            "candidateId": candidate_id,
            "sourceKind": "configuration_fixture",
            "selectedInResearch": true,
            "inActivePortfolio": portfolio_entry.is_some(),
            "executableConfigurationAvailable": true,
            "configurationHash": source_hash,
            "configuration": serde_json::to_value(configuration)?,
            "parityValidated": parity_status == "validated",
            "parityStatus": parity_status,
            "parityEvidence": parity_evidence,
            "registrations": runtime_registrations,
            "registered": !runtime_registrations.is_empty(),
            "observationRegistered": if qepr_registry_available { Value::from(qepr_registration.is_some()) } else { Value::Null },
            "observationRegistrationHashMatchesResearchFixture": if qepr_registry_available { Value::from(qepr_registered_hash == Some(source_hash)) } else { Value::Null },
            "observationRegistrationAtMs": qepr_registration.and_then(|(_, value)| value["registeredAtMs"].as_u64()),
            "observationEvaluationCount": if qepr_counts_available && qepr_registration.is_some() { qepr_evaluation_count.map(Value::from).unwrap_or_else(|| Value::from(0)) } else { Value::Null },
            "observationEvaluationCountStatus": if !qepr_counts_available { "observation evaluation count source unavailable" } else if qepr_registration.is_none() { "not registered in the observation-only registry" } else { "cumulative unique completed-candle evaluations" },
            "observationRecordsRetained": if qepr_records_available && qepr_registration.is_some() { Value::from(qepr_observation_records_for_candidate.len()) } else { Value::Null },
            "observationLastEvaluationAtMs": qepr_last_evaluation_ms,
            "observationLastBlocker": if qepr_blockers_available { qepr_blocker.cloned().unwrap_or(Value::Null) } else { Value::Null },
            "observationRuntimeStatus": if !qepr_registry_available { "unknown" } else if qepr_registration.is_none() { "not_registered" } else if qepr_blocker.is_some() { "blocked" } else if qepr_evaluation_count.unwrap_or(0) > 0 { "evaluating" } else { "registered_not_yet_evaluating" },
            "observationReady": observation_ready,
            "evaluating": if observations_available { Value::from(!candidate_observations.is_empty()) } else { Value::Null },
            "registrationStatus": if registrations_available { "available" } else { "unknown" },
            "paperGateStatus": if paper_gates_available { "available" } else { "unknown" },
            "observationStatus": if observations_available { "available" } else { "unknown" },
            "observationRecordCount": if observations_available { Value::from(candidate_observations.len()) } else { Value::Null },
            "latestEligibleObservationRecordCount": if observations_available { Value::from(latest_eligible_records) } else { Value::Null },
            "lastEvaluationAtMs": last_evaluation_ms,
            "evaluationCount": null,
            "evaluationCountStatus": "not persisted cumulatively; retained snapshots are reported separately",
            "evaluationCountSemantics": "retained latest observation records; not cumulative evaluations",
            "paperOrdersAttempted": paper_orders_attempted,
            "paperOrderEvidenceStatus": "candidate-specific order attempts are not joined by the current catalog source",
            "execution": execution_state,
            "blockedStage": qepr_blocked_stage,
            "blockedReason": qepr_blocked_reason
        }));
    }
    for catalogue_record in qepr_records
        .iter()
        .copied()
        .filter(|record| record.configuration_hash.is_none())
    {
        let candidate_id = catalogue_record.strategy_id.as_str();
        let research_descriptor = catalogue_record.definition["descriptor"]
            .as_str()
            .unwrap_or("Authoritative executable semantics unavailable.");
        candidates.push(serde_json::json!({
            "candidateId": candidate_id,
            "sourceKind": "native_metadata_only",
            "selectedInResearch": true,
            "inActivePortfolio": portfolio_entries.contains_key(candidate_id),
            "executableConfigurationAvailable": false,
            "configurationHash": null,
            "researchDescriptor": research_descriptor,
            "parityValidated": false,
            "parityStatus": "blocked_native_semantics",
            "parityEvidence": "No executable source detector or causal exit parity is possible until authoritative semantics are supplied.",
            "registrations": [],
            "registered": false,
            "observationReady": false,
            "evaluating": if observations_available { Value::from(false) } else { Value::Null },
            "registrationStatus": if registrations_available { "available" } else { "unknown" },
            "paperGateStatus": if paper_gates_available { "available" } else { "unknown" },
            "observationStatus": if observations_available { "available" } else { "unknown" },
            "observationRecordCount": if observations_available { Value::from(0) } else { Value::Null },
            "evaluationCount": null,
            "evaluationCountStatus": "not applicable: no executable configuration",
            "paperOrdersAttempted": null,
            "paperOrderEvidenceStatus": "not applicable: no executable configuration",
            "lastEvaluationAtMs": null,
            "blockedStage": "executable_configuration",
            "blockedReason": "authoritative native detector and causal exit semantics are incomplete; no executable configuration is fabricated",
            "inActivePortfolio": portfolio_entries.contains_key(candidate_id),
            "execution": {
                "portfolioRevisionId": portfolio_revision_id,
                "portfolioStatus": portfolio_entries.get(candidate_id).and_then(|entry| entry["status"].as_str()),
                "portfolioConfigurationHash": null,
                "registered": false,
                "loaded": false,
                "configurationHash": null,
                "exactHashMatchesFrozen": false,
                "approvalStatus": "not_applicable",
                "approvalEnabled": false,
                "strictExecutionEligible": false,
                "stateAvailable": active_portfolio_available && entries_paused_available && autotrader_enabled_available && exploratory_available && execution_destination.is_some(),
                "executionDestination": execution_destination.as_ref().map(|destination| if destination == "ws://paper-exchange:10006" { "Paper Exchange" } else { "Non-paper / unknown destination" }),
                "entriesPaused": entries_paused,
                "autoTraderEnabled": autotrader_enabled,
                "entryPermitted": false,
                "exploratoryExecutionEnabled": exploratory_execution_enabled,
                "currentPositionCount": Value::Null,
                "openOrderCount": Value::Null,
                "orderRealizedPnl": Value::Null,
                "positionRealizedPnl": Value::Null,
                "attributedActivityStatus": "not applicable: blocked candidate has no executable identity"
            }
        }));
    }
    let legacy_strategy_count = canonical_catalogue
        .iter()
        .filter(|record| record.provenance == "historical")
        .count();
    for record in canonical_catalogue
        .iter()
        .filter(|record| record.provenance == "historical")
    {
        let strategy_id = record.strategy_id.as_str();
        let portfolio_entry = portfolio_entries.get(strategy_id);
        let selected = portfolio_entry.is_some_and(|entry| entry["status"] == "enabled");
        let historical_strategy = strategy::Strategy::from_name(strategy_id);
        let supported_live_contract = historical_strategy
            .is_some_and(strategy::Strategy::has_production_entry_signal_contract);
        let daily_worker_contract =
            historical_strategy.is_some_and(strategy::Strategy::has_daily_worker_signal_contract);
        let mut activation_blockers = Vec::new();
        if !active_portfolio_available {
            activation_blockers
                .push("authoritative active portfolio revision is unavailable".to_owned());
        }
        if !supported_live_contract {
            activation_blockers.push(
                "dated-carry uses a separate futures/settlement contract and has no supported strict Paper Exchange entry adapter".to_owned(),
            );
        } else if historical_strategy.is_some_and(strategy::Strategy::accepts_live_short_entries)
            && !historical_strategy
                .is_some_and(strategy::Strategy::supports_paper_long_only_execution)
        {
            activation_blockers.push(
                "evaluator accepts bearish entries and has no validated long-only execution contract".to_owned(),
            );
        }
        if exploratory_execution_enabled != Some(false) {
            activation_blockers.push("exploratory execution is not confirmed disabled".to_owned());
        }
        if !paper_exchange_only {
            activation_blockers.push("Paper Exchange-only destination is not confirmed".to_owned());
        }
        let entry_permitted = portfolio_entry_permitted(
            selected,
            autotrader_enabled,
            entries_paused,
            exploratory_execution_enabled,
            paper_exchange_only,
        );
        let historical_positions = if strategy_positions_available {
            strategy_position_values
                .iter()
                .filter_map(|(symbol, keyed_positions)| {
                    keyed_positions
                        .as_object()
                        .and_then(|values| values.get(strategy_id))
                        .map(|position| (symbol, position))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let historical_position_count = strategy_positions_available.then(|| {
            historical_positions
                .iter()
                .filter(|(_, position)| {
                    position["quantity"].as_f64().unwrap_or_default().abs() > 1e-12
                })
                .count()
        });
        let historical_position_realized_pnl = strategy_positions_available.then(|| {
            historical_positions
                .iter()
                .map(|(_, position)| position["realized_pnl"].as_f64().unwrap_or_default())
                .sum::<f64>()
        });
        let historical_open_positions = strategy_positions_available.then(|| {
            historical_positions
                .iter()
                .filter_map(|(symbol, position)| {
                    strategy_open_position_projection(symbol, position)
                })
                .collect::<Vec<_>>()
        });
        let (historical_symbol_policy, historical_timeframe_policy, historical_direction_policy) =
            if daily_worker_contract {
                match strategy_id {
                    "risk-adjusted-trend-portfolio" => (
                        "Insights daily worker universe: BTC-USDT, ETH-USDT, BNB-USDT, XRP-USDT, ADA-USDT, SOL-USDT, DOGE-USDT, LTC-USDT, TRX-USDT, LINK-USDT, BCH-USDT, XLM-USDT, ETC-USDT, FIL-USDT, AVAX-USDT, DOT-USDT",
                        "completed daily source candles",
                        "bullish / long entries only",
                    ),
                    "trend-sleeves-btc200" => (
                        "Insights daily worker universe: BTC-USDT, ETH-USDT, BNB-USDT",
                        "completed daily source candles",
                        "bullish / long entries only",
                    ),
                    _ => (
                        "Insights daily worker universe: BTC-USDT, ETH-USDT, BNB-USDT, XRP-USDT, SOL-USDT, ADA-USDT, DOGE-USDT",
                        "completed daily source candles",
                        "bullish / long entries only",
                    ),
                }
            } else if historical_strategy
                .is_some_and(strategy::Strategy::accepts_live_short_entries)
            {
                (
                    "source-identified live signal symbol; no fixed catalogue symbol",
                    "event-driven live signal; no fixed candle timeframe",
                    "bullish entries only in paper_long_only mode; bearish evaluator signals are rejected before order admission",
                )
            } else {
                (
                    "not declared as a supported Paper Exchange entry input",
                    "not declared as a supported Paper Exchange entry timeframe",
                    "no supported production entry direction",
                )
            };
        candidates.push(serde_json::json!({
            "candidateId": strategy_id,
            "sourceKind": "historical",
            "selectedInResearch": false,
            "executableConfigurationAvailable": true,
            "configurationHash": record.configuration_hash,
            "configurationVersion": record.configuration_version,
            "configuration": record.definition,
            "symbol": record.symbol,
            "timeframe": record.timeframe,
            "parityValidated": null,
            "parityStatus": "not_applicable",
            "parityEvidence": "QEPR research/runtime parity is not applicable to the historical evaluator; its canonical entry/exit contract is supplied below.",
            "executionContract": {
                "kind": if daily_worker_contract { "insights_daily_worker_signal" } else if supported_live_contract { "live_insight_signal" } else { "dated_carry_contract_unavailable" },
                "entry": record.definition["entry"],
                "exit": record.definition["exit"],
                "symbolPolicy": historical_symbol_policy,
                "timeframePolicy": historical_timeframe_policy,
                "directionPolicy": historical_direction_policy,
                "sourceDirectionSemantics": if historical_strategy.is_some_and(strategy::Strategy::accepts_live_short_entries) { "evaluator may emit bullish or bearish entries" } else { "catalogue direction contract" },
                "recommendedExecutionMode": if historical_strategy.is_some_and(strategy::Strategy::supports_paper_long_only_execution) { "paper_long_only" } else { "paper" },
                "bearishEntryPolicy": if historical_strategy.is_some_and(strategy::Strategy::supports_paper_long_only_execution) { "reject_before_order_admission" } else { "not_applicable" },
                "shortOpenCapabilityRequired": historical_strategy.is_some_and(strategy::Strategy::accepts_live_short_entries) && !historical_strategy.is_some_and(strategy::Strategy::supports_paper_long_only_execution),
            },
            "registrations": [],
            "registered": true,
            "registrationStatus": "available",
            "paperGateStatus": "available",
            "observationStatus": "not_applicable",
            "observationRegistered": null,
            "observationEvaluationCount": null,
            "observationEvaluationCountStatus": "not applicable to historical strategy",
            "observationRecordsRetained": null,
            "observationLastEvaluationAtMs": null,
            "observationRuntimeStatus": "not_applicable",
            "evaluating": null,
            "observationRecordCount": null,
            "evaluationCount": null,
            "evaluationCountStatus": "historical evaluation count is not supplied by the canonical catalogue projection",
            "lastEvaluationAtMs": null,
            "observationLastBlocker": null,
            "paperOrdersAttempted": null,
            "paperOrderEvidenceStatus": "historical order activity is available only from attributable durable ledger records",
            "blockedStage": if active_portfolio_available { Value::Null } else { Value::from("runtime_state") },
            "blockedReason": if active_portfolio_available { Value::Null } else { Value::from("active portfolio revision unavailable") },
            "execution": {
                "portfolioRevisionId": portfolio_revision_id,
                "portfolioStatus": portfolio_entry.and_then(|entry| entry["status"].as_str()),
                "portfolioConfigurationHash": portfolio_entry.and_then(|entry| entry["configurationHash"].as_str()),
                "registered": true,
                "loaded": true,
                "configurationHash": record.configuration_hash,
                "exactHashMatchesFrozen": true,
                "approvalStatus": "not_applicable",
                "approvalEnabled": false,
                "strictExecutionEligible": selected && activation_blockers.is_empty(),
                "activationEligible": activation_blockers.is_empty(),
                "activationBlockers": activation_blockers,
                "stateAvailable": active_portfolio_available && entries_paused_available && autotrader_enabled_available && exploratory_available && execution_destination.is_some(),
                "executionDestination": execution_destination.as_ref().map(|destination| if destination == "ws://paper-exchange:10006" { "Paper Exchange" } else { "Non-paper / unknown destination" }),
                "entriesPaused": entries_paused,
                "autoTraderEnabled": autotrader_enabled,
                "entryPermitted": if active_portfolio_available && entries_paused_available && autotrader_enabled_available && exploratory_available && execution_destination.is_some() { Value::from(entry_permitted == Some(true) && activation_blockers.is_empty()) } else { Value::Null },
                "exploratoryExecutionEnabled": exploratory_execution_enabled,
                "currentPositionCount": historical_position_count,
                "openOrderCount": Value::Null,
                "orderRealizedPnl": Value::Null,
                "positionRealizedPnl": historical_position_realized_pnl,
                "openPositions": historical_open_positions,
                "attributedActivityStatus": if historical_position_count.is_some() { "current positions joined by canonical historical strategy identity; closed-order history remains unavailable in this projection" } else { "historical position attribution source unavailable" }
            }
        }));
    }
    Ok(serde_json::json!({
        "schemaVersion": 1,
        "catalogVersion": "canonical-strategy-catalogue-v1",
        "strategyCount": candidates.len(),
        "historicalStrategyCount": legacy_strategy_count,
        "selectedCandidateCount": 26,
        "fixtureBackedCandidateCount": 23,
        "nativeMetadataOnlyCandidateCount": 3,
        "parityValidatedCandidateCount": candidates.iter().filter(|candidate| candidate["parityValidated"] == true).count(),
        "observationReadyCandidateCount": candidates.iter().filter(|candidate| candidate["observationReady"] == true).count(),
        "runtimeRegistryRecordCount": registration_values.len(),
        "runtimeRegistryTruncated": registration_values.len() > 512,
        "candidateObservationRecordCount": observation_values.len(),
        "candidateObservationsAreCumulative": false,
        "sourceStatus": "available",
        "candidates": candidates
    }))
}

fn unavailable_autotrader_learning_summary(reason: &str) -> Value {
    serde_json::json!({
        "status":"unavailable",
        "reason":reason,
        "summaries":[],
        "asOfMs":unix_now_ms(),
        "provenance":{
            "source":"auto_trader_state.learned_profiles+learned_walk_forward_evidence",
            "databaseMode":"read_only",
            "sourceTimestampStatus":"unavailable",
            "queryTimeoutMs":3000
        }
    })
}

fn load_autotrader_learning_summary(path: &PathBuf) -> anyhow::Result<Value> {
    let connection = open_read_only(path)?;
    let Some(profiles) = read_normalized_settings_field(&connection, "learned_profiles")? else {
        return Ok(unavailable_autotrader_learning_summary(
            "persisted_learned_profiles_field_unavailable",
        ));
    };
    let Some(evidence) =
        read_normalized_settings_field(&connection, "learned_walk_forward_evidence")?
    else {
        return Ok(unavailable_autotrader_learning_summary(
            "persisted_walk_forward_evidence_field_unavailable",
        ));
    };
    let Some(profiles) = profiles.as_object() else {
        anyhow::bail!("persisted learned_profiles field is not an object");
    };
    let Some(evidence) = evidence.as_object() else {
        anyhow::bail!("persisted learned_walk_forward_evidence field is not an object");
    };
    let mut summaries = std::collections::BTreeMap::<String, (u64, u64, u64, u64, f64)>::new();
    for profile in profiles.values() {
        let Some(strategy) = profile["strategy"].as_str() else {
            continue;
        };
        let totals = summaries.entry(strategy.to_owned()).or_default();
        let samples = profile["learning_samples"].as_u64().unwrap_or_default();
        let positive = profile["positive_samples"].as_u64().unwrap_or_default();
        totals.0 = totals.0.saturating_add(samples);
        totals.1 = totals.1.saturating_add(positive);
        if let Some(item) = evidence.get(profile["profile_id"].as_str().unwrap_or_default()) {
            let count = item["sample_count"].as_u64().unwrap_or_default();
            totals.2 = totals.2.saturating_add(count);
            totals.3 = totals.3.saturating_add(
                (item["positive_net_rate"].as_f64().unwrap_or_default() * count as f64).round()
                    as u64,
            );
            totals.4 += item["average_net_return_percent"]
                .as_f64()
                .unwrap_or_default()
                * count as f64;
        }
    }
    let summaries = summaries
        .into_iter()
        .map(|(strategy, (samples, positive, scout_samples, scout_positive, scout_net))| {
            serde_json::json!({
                "strategy":strategy,
                "learning_samples":samples,
                "positive_rate":(samples > 0).then_some(positive as f64 / samples as f64),
                "scout_outcome_samples":scout_samples,
                "scout_positive_rate":(scout_samples > 0).then_some(scout_positive as f64 / scout_samples as f64),
                "scout_average_net_return_percent":(scout_samples > 0).then_some(scout_net / scout_samples as f64)
            })
        })
        .collect::<Vec<_>>();
    Ok(serde_json::json!({
        "status":if summaries.is_empty() { "empty" } else { "available" },
        "summaries":summaries,
        "asOfMs":unix_now_ms(),
        "provenance":{
            "source":"auto_trader_state.learned_profiles+learned_walk_forward_evidence",
            "databaseMode":"read_only",
            "sourceTimestampStatus":"unavailable",
            "queryTimeoutMs":3000
        }
    }))
}

async fn autotrader_learning_summary(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = state.database_path.clone();
    let result = run_read_blocking(&state, "autotrader.learning_summary", move || {
        load_autotrader_learning_summary(&path)
    })
    .await?;
    Ok(Json(result))
}

async fn learning_evidence_gains(
    State(state): State<AppState>,
    Query(query): Query<learning::EvidenceGainPageQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if query.before_observed_at_ms.is_some() != query.before_record_id.is_some()
        || query
            .before_record_id
            .as_ref()
            .is_some_and(|record_id| record_id.len() > 512)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"status":"error","reason":"invalid_cursor"})),
        ));
    }
    let path = state.learning_database_path.clone();
    let result = run_read_blocking(&state, "learning.evidence_gains", move || {
        learning::read_persisted_evidence_gains(&path, query).map_err(anyhow::Error::msg)
    })
    .await?;
    Ok(Json(result))
}

const EXECUTION_PATH_HISTORY_LIMIT: usize = 64;
const EXECUTION_PATH_META_MAX_BYTES: i64 = 8 * 1024 * 1024;

fn read_execution_path_history(path: &PathBuf, retrieved_at_ms: i64) -> anyhow::Result<Value> {
    let connection = open_read_only(path)?;
    let table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='ledger_meta')",
        [],
        |row| row.get(0),
    )?;
    anyhow::ensure!(
        table_exists,
        "persisted Position Management ledger metadata is unavailable"
    );
    let payload_bytes = connection
        .query_row(
            "SELECT length(CAST(payload AS BLOB)) FROM ledger_meta WHERE id=1",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    let Some(payload_bytes) = payload_bytes else {
        anyhow::bail!("persisted Position Management ledger metadata is unavailable");
    };
    anyhow::ensure!(
        (0..=EXECUTION_PATH_META_MAX_BYTES).contains(&payload_bytes),
        "persisted Position Management ledger metadata exceeds the bounded read size"
    );
    let row = connection.query_row(
        "SELECT json_extract(payload, '$.execution_path_history'), json_extract(payload, '$.execution_path_history_truncated') FROM ledger_meta WHERE id=1",
        [],
        |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<bool>>(1)?,
            ))
        },
    )?;
    let (history_json, truncated_marker) = row;
    let Some(history_json) = history_json else {
        anyhow::bail!("persisted execution path history is unavailable");
    };
    let mut execution_paths: Vec<Value> = serde_json::from_str(&history_json)?;
    anyhow::ensure!(
        execution_paths.iter().all(Value::is_object),
        "persisted execution path history has an invalid record"
    );
    let over_limit = execution_paths.len() > EXECUTION_PATH_HISTORY_LIMIT;
    if over_limit {
        execution_paths =
            execution_paths.split_off(execution_paths.len() - EXECUTION_PATH_HISTORY_LIMIT);
    }
    // Older metadata without the truncation marker cannot establish complete
    // retention, so fail closed instead of claiming an empty history is complete.
    let history_truncated = truncated_marker != Some(false) || over_limit;
    let status = if history_truncated {
        "partial"
    } else {
        "available"
    };
    Ok(serde_json::json!({
        "apiVersion":"v1",
        "status":status,
        "source":"position_management.ledger_meta.execution_path_history",
        "execution_paths":execution_paths,
        "historyTruncated":history_truncated,
        "sourceTimestampStatus":"unavailable",
        "coverage":"bounded_terminal_execution_path_history",
        "provenance":{
            "databaseMode":"read_only",
            "retrievedAtMs":retrieved_at_ms,
            "queryTimeoutMs":3000,
            "maxRecords":EXECUTION_PATH_HISTORY_LIMIT,
            "maxSourceBytes":EXECUTION_PATH_META_MAX_BYTES
        }
    }))
}

async fn execution_paths(
    State(state): State<AppState>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = state.position_database_path.clone();
    let retrieved_at_ms = unix_now_ms();
    let result = run_read_blocking(&state, "position.execution_paths", move || {
        read_execution_path_history(&path, retrieved_at_ms)
    })
    .await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct PortfolioRiskMetricsQuery {
    annual_risk_free_rate: Option<f64>,
    confidence_level: Option<f64>,
}

async fn portfolio_risk_metrics(
    State(state): State<AppState>,
    Query(query): Query<PortfolioRiskMetricsQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let path = state.position_database_path.clone();
    let annual_risk_free_rate = query.annual_risk_free_rate.unwrap_or(0.0);
    let confidence_level = query.confidence_level.unwrap_or(0.95);
    let result = run_read_blocking(&state, "position.risk_metrics", move || {
        load_pm_portfolio_risk_metrics(&path, annual_risk_free_rate, confidence_level)
    })
    .await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct PaperExchangeFillQuery {
    since_ms: Option<i64>,
    before_cursor: Option<i64>,
    limit: Option<usize>,
}

fn read_paper_exchange_fill_page(
    path: &PathBuf,
    since_ms: Option<i64>,
    before_cursor: Option<i64>,
    requested_limit: usize,
    retrieved_at_ms: i64,
) -> anyhow::Result<Value> {
    anyhow::ensure!(
        path.exists(),
        "persisted Paper Exchange ledger is unavailable"
    );
    let connection = open_read_only(path)?;
    let tables: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='match_fills')
             AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='match_requests')
             AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='match_ledger_meta')",
        [],
        |row| row.get(0),
    )?;
    anyhow::ensure!(
        tables,
        "persisted Paper Exchange ledger schema is unavailable"
    );
    let source_epoch: String = connection.query_row(
        "SELECT source_epoch FROM match_ledger_meta WHERE id=1",
        [],
        |row| row.get(0),
    )?;

    let limit = requested_limit.clamp(1, PAPER_FILL_PAGE_MAX);
    let mut params = Vec::<rusqlite::types::Value>::new();
    let before_clause = if let Some(cursor) = before_cursor {
        params.push(rusqlite::types::Value::Integer(cursor));
        format!("WHERE f.source_cursor < ?{}", params.len())
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT f.source_cursor, f.source_execution_id, f.order_id, f.symbol, f.side,
                f.quantity, f.price, f.recorded_at_utc_ms, f.quote_json, r.execution_origin
         FROM match_fills f JOIN match_requests r ON r.source_cursor=f.request_cursor
         {before_clause}
         ORDER BY f.source_cursor DESC LIMIT {}",
        PAPER_FILL_SCAN_CAP + 1
    );
    let mut statement = connection.prepare(&sql)?;
    let mut rows = statement.query(rusqlite::params_from_iter(params.iter()))?;
    let (mut scanned, mut sqlite_step_us, mut row_materialization_us) =
        (Vec::with_capacity(256), 0u128, 0u128);
    loop {
        let started = Instant::now();
        let next = rows.next()?;
        sqlite_step_us = sqlite_step_us.saturating_add(started.elapsed().as_micros());
        let Some(row) = next else { break };
        let started = Instant::now();
        let record = (
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, f64>(5)?,
            row.get::<_, f64>(6)?,
            row.get::<_, i64>(7)?,
            row.get::<_, String>(8)?,
            row.get::<_, String>(9)?,
        );
        row_materialization_us =
            row_materialization_us.saturating_add(started.elapsed().as_micros());
        scanned.push(record);
    }
    eprintln!(
        "ui_read_stage route=paper_exchange.fills stage=sqlite_step elapsed_us={sqlite_step_us} row_materialization elapsed_us={row_materialization_us} scanned_rows={}",
        scanned.len()
    );
    let scan_truncated = scanned.len() > PAPER_FILL_SCAN_CAP;
    let scanned_len = scanned.len().min(PAPER_FILL_SCAN_CAP);
    let decode_started = Instant::now();
    let mut fills = scanned
        .into_iter()
        .take(PAPER_FILL_SCAN_CAP)
        .filter(|row| row.9 != "match_probe" && since_ms.is_none_or(|since| row.7 >= since))
        .map(|row| {
            let quote = serde_json::from_str::<Value>(&row.8).unwrap_or_else(|_| Value::Null);
            serde_json::json!({
                "sourceCursor":row.0,
                "executionId":row.1,
                "orderId":row.2,
                "symbol":row.3,
                "side":row.4,
                "quantity":row.5,
                "price":row.6,
                "timestampMs":row.7,
                "quoteEvidence":quote,
                "executionOrigin":row.9,
            })
        })
        .collect::<Vec<_>>();
    eprintln!(
        "ui_read_stage route=paper_exchange.fills stage=fill_evidence_decode elapsed_us={} returned_rows={}",
        decode_started.elapsed().as_micros(),
        fills.len()
    );
    let scan_complete = !scan_truncated;
    let total_matching = scan_complete.then_some(fills.len());
    let has_more = fills.len() > limit || !scan_complete;
    fills.truncate(limit);
    let next_cursor = has_more
        .then(|| fills.last().and_then(|fill| fill["sourceCursor"].as_i64()))
        .flatten();
    let status = if scan_complete {
        "available"
    } else {
        "partial"
    };
    Ok(serde_json::json!({
        "apiVersion":"v1",
        "sourceStatus":status,
        "source":"paper_exchange.match_fills",
        "sourceEpoch":source_epoch,
        "retrievedAtMs":retrieved_at_ms,
        "windowStartMs":since_ms,
        "items":fills,
        "totalMatching":total_matching,
        "totalStatus":if scan_complete { "complete" } else { "partial" },
        "hasMore":has_more,
        "nextCursor":next_cursor,
        "scanTruncated":!scan_complete,
        "scannedRows":scanned_len,
        "scanLimit":PAPER_FILL_SCAN_CAP,
        "pageLimit":limit,
        "excludedExecutionOrigins":["match_probe"],
        "provenance":{"databaseMode":"read_only","queryTimeoutMs":3000,"ordering":"source_cursor_desc"}
    }))
}

async fn paper_exchange_fills(
    State(state): State<AppState>,
    Query(query): Query<PaperExchangeFillQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if query.since_ms.is_some_and(|since| since < 0)
        || query.before_cursor.is_some_and(|cursor| cursor <= 0)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"status":"error","reason":"invalid_cursor_or_window"})),
        ));
    }
    let path = state.paper_exchange_database_path.clone();
    let since_ms = query.since_ms;
    let before_cursor = query.before_cursor;
    let limit = query.limit.unwrap_or(100);
    let retrieved_at_ms = unix_now_ms();
    let result = run_read_blocking(&state, "paper_exchange.fills", move || {
        read_paper_exchange_fill_page(&path, since_ms, before_cursor, limit, retrieved_at_ms)
    })
    .await?;
    Ok(Json(result))
}

fn load_pm_portfolio_risk_metrics(
    path: &PathBuf,
    annual_risk_free_rate: f64,
    confidence_level: f64,
) -> anyhow::Result<Value> {
    let connection = open_read_only(path)?;
    let table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='portfolio_evidence_intervals')",
        [],
        |row| row.get(0),
    )?;
    anyhow::ensure!(
        table_exists,
        "persisted portfolio interval source is not initialized"
    );

    let mut statement = connection.prepare(
        "SELECT CASE WHEN length(CAST(payload AS BLOB))<=?1 THEN payload ELSE NULL END, length(CAST(payload AS BLOB)) \
         FROM portfolio_evidence_intervals ORDER BY rowid ASC LIMIT ?2",
    )?;
    let mut rows = statement.query(rusqlite::params![
        PM_RISK_METRICS_MAX_ROW_BYTES as i64,
        PM_RISK_METRICS_MAX_ROWS as i64 + 1
    ])?;
    let mut intervals = Vec::with_capacity(PM_RISK_METRICS_MAX_ROWS.min(1024));
    let mut total_bytes = 0usize;
    let mut truncated = false;
    while let Some(row) = rows.next()? {
        if intervals.len() >= PM_RISK_METRICS_MAX_ROWS {
            truncated = true;
            break;
        }
        let payload_bytes = row.get::<_, i64>(1)?;
        let Some(payload) = row.get::<_, Option<String>>(0)? else {
            truncated = true;
            break;
        };
        if payload_bytes < 0
            || payload_bytes as usize > PM_RISK_METRICS_MAX_ROW_BYTES
            || total_bytes.saturating_add(payload_bytes as usize) > PM_RISK_METRICS_MAX_BYTES
        {
            truncated = true;
            break;
        }
        total_bytes += payload_bytes as usize;
        intervals.push(serde_json::from_str::<PortfolioRiskIntervalV1>(&payload)?);
    }
    drop(rows);
    drop(statement);

    let last_persisted_at_ms: Option<i64> = connection
        .query_row(
            "SELECT observed_at_ms FROM portfolio_evidence_intervals ORDER BY rowid DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    drop(connection);

    let source_interval_count = intervals.len();
    let mut metrics = serde_json::to_value(calculate_pm_portfolio_risk_metrics(
        &intervals,
        annual_risk_free_rate,
        confidence_level,
        &[7, 30, 90],
    ))?;
    if truncated {
        metrics["status"] = Value::String("withheld".into());
        metrics["reason"] = Value::String(format!(
            "persisted source exceeds the bounded read of {PM_RISK_METRICS_MAX_ROWS} rows or {PM_RISK_METRICS_MAX_BYTES} bytes"
        ));
        metrics["sample_count"] = Value::from(0);
        for field in [
            "annualised_sharpe",
            "sortino",
            "calmar",
            "maximum_drawdown",
            "annualised_volatility",
            "annualised_downside_deviation",
            "confidence",
        ] {
            metrics[field] = Value::Null;
        }
        metrics["rolling"] = serde_json::json!({});
    }

    let source_status = if source_interval_count == 0 {
        "empty"
    } else if truncated {
        "partial"
    } else {
        "available"
    };
    Ok(serde_json::json!({
        "schema_version":1,
        "source_interval_count":source_interval_count,
        "source_history_truncated":truncated,
        "independent_reconciliation":"not_asserted_by_pm_interval_contract",
        "metrics":metrics,
        "sourceStatus":source_status,
        "provenance":{
            "source":"position_management.portfolio_evidence_intervals",
            "databaseMode":"read_only",
            "retrievedAtMs":unix_now_ms(),
            "lastPersistedAtMs":last_persisted_at_ms,
            "coverage":if truncated { "partial" } else { source_status },
            "queryTimeoutMs":3000,
            "maxRows":PM_RISK_METRICS_MAX_ROWS,
            "maxRowBytes":PM_RISK_METRICS_MAX_ROW_BYTES,
            "maxBytes":PM_RISK_METRICS_MAX_BYTES
        }
    }))
}

fn app(state: AppState) -> Router {
    service_docs::routes(
        "UI Read Service",
        &[
            ("/health", &["get"]),
            ("/api/ui/v1/autotrader/audit", &["get"]),
            ("/api/ui/v1/autotrader/decisions", &["get"]),
            ("/api/ui/v1/autotrader/funnel", &["get"]),
            ("/api/ui/v1/strategy-catalogue", &["get"]),
            ("/api/ui/v1/autotrader/qepr-observations", &["get"]),
            ("/api/ui/v1/autotrader/learning-summary", &["get"]),
            ("/api/ui/v1/learning/evidence-gains", &["get"]),
            ("/api/ui/v1/scout/decision-funnel", &["get"]),
            ("/api/ui/v1/scout/outcomes", &["get"]),
            ("/api/ui/v1/position-management/execution-paths", &["get"]),
            ("/api/ui/v1/paper-exchange/fills", &["get"]),
            (
                "/api/ui/v1/position-management/portfolio-risk-metrics",
                &["get"],
            ),
        ],
    )
    .merge(
        Router::new()
            .route("/health", get(health))
            .route("/api/ui/v1/autotrader/audit", get(audit))
            .route("/api/ui/v1/autotrader/decisions", get(decision_explorer))
            .route("/api/ui/v1/autotrader/funnel", get(funnel))
            .route("/api/ui/v1/strategy-catalogue", get(strategy_catalogue))
            .route(
                "/api/ui/v1/autotrader/qepr-observations",
                get(qepr_observations),
            )
            .route(
                "/api/ui/v1/autotrader/learning-summary",
                get(autotrader_learning_summary),
            )
            .route(
                "/api/ui/v1/learning/evidence-gains",
                get(learning_evidence_gains),
            )
            .route(
                "/api/ui/v1/scout/decision-funnel",
                get(scout_decision_funnel),
            )
            .route("/api/ui/v1/scout/outcomes", get(scout_outcomes))
            .route(
                "/api/ui/v1/position-management/execution-paths",
                get(execution_paths),
            )
            .route("/api/ui/v1/paper-exchange/fills", get(paper_exchange_fills))
            .route(
                "/api/ui/v1/position-management/portfolio-risk-metrics",
                get(portfolio_risk_metrics),
            )
            .with_state(state)
            .layer(middleware::from_fn(request_timing)),
    )
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let app = app(AppState {
        database_path: settings_database_path()?,
        position_database_path: position_database_path()?,
        paper_exchange_database_path: paper_exchange_database_path()?,
        learning_database_path: learning_database_path(),
        scout_database_root: scout_database_root(),
        read_slots: Arc::new(Semaphore::new(UI_READ_CONCURRENCY_LIMIT)),
        blocking_tasks: Arc::new(Semaphore::new(UI_READ_CONCURRENCY_LIMIT)),
    });
    let addr = std::env::var("UI_READ_LISTEN_ADDR").unwrap_or_else(|_| "0.0.0.0:3011".into());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[path = "../../service_docs.rs"]
mod service_docs;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn funnel_stage_log_keeps_read_and_serialization_boundaries_distinct() {
        let log = funnel_stage_log(11, 22, 33);
        assert!(log.contains("stage=completed"));
        assert!(log.contains("sql_execution_us=11"));
        assert!(log.contains("row_materialization_json_decode_us=22"));
        assert!(log.contains("response_json_serialization_us=33"));
        assert!(!log.contains("query_vs_materialize=not_separated"));
    }
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn slot_test_state(capacity: usize) -> AppState {
        AppState {
            database_path: PathBuf::new(),
            position_database_path: PathBuf::new(),
            paper_exchange_database_path: PathBuf::new(),
            learning_database_path: PathBuf::new(),
            scout_database_root: PathBuf::new(),
            read_slots: Arc::new(Semaphore::new(capacity)),
            blocking_tasks: Arc::new(Semaphore::new(UI_READ_CONCURRENCY_LIMIT)),
        }
    }

    #[tokio::test]
    async fn read_slot_waits_for_a_busy_dashboard_slot_to_be_released() {
        let state = slot_test_state(0);
        let releasing_state = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            releasing_state.read_slots.add_permits(1);
        });

        let permit = acquire_slot_with_timeout(&state, Duration::from_millis(250))
            .await
            .expect("a queued dashboard read should acquire the released slot");
        assert_eq!(state.read_slots.available_permits(), 0);
        drop(permit);
        assert_eq!(state.read_slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn read_slot_reports_a_retryable_timeout_only_after_the_wait_bound() {
        let state = slot_test_state(0);
        let (status, Json(body)) = acquire_slot_with_timeout(&state, Duration::from_millis(5))
            .await
            .expect_err("a slot that is never released must time out");

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["reason"], "read_capacity_wait_timed_out");
        assert_eq!(body["retryable"], true);
        assert_eq!(body["waitTimeoutMs"], 5);
    }

    #[tokio::test]
    async fn blocking_pool_admission_wait_does_not_own_a_read_slot() {
        let mut state = slot_test_state(1);
        state.blocking_tasks = Arc::new(Semaphore::new(0));
        let waiting_state = state.clone();
        let task = tokio::spawn(async move {
            run_read_blocking(&waiting_state, "test.queued", || Ok(7usize)).await
        });

        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(state.read_slots.available_permits(), 1);

        state.blocking_tasks.add_permits(1);
        assert_eq!(task.await.unwrap().unwrap(), 7);
        assert_eq!(state.read_slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn cancelled_request_keeps_blocking_admission_until_read_finishes() {
        let mut state = slot_test_state(1);
        state.blocking_tasks = Arc::new(Semaphore::new(1));
        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        let task_state = state.clone();
        let request = tokio::spawn(async move {
            run_read_blocking(&task_state, "test.cancelled", move || {
                started_tx
                    .send(())
                    .expect("test receiver remains available");
                release_rx.recv().expect("test releases blocked read");
                Ok(7usize)
            })
            .await
        });

        tokio::task::spawn_blocking(move || {
            started_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("blocking read should start");
        })
        .await
        .expect("start observer should complete");
        assert_eq!(state.blocking_tasks.available_permits(), 0);
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());

        // The HTTP/request task is gone, but the detached blocking read still
        // owns admission capacity and must prevent a replacement read from
        // being submitted beyond the configured bound.
        assert_eq!(state.blocking_tasks.available_permits(), 0);
        release_tx
            .send(())
            .expect("blocking read still owns receiver");
        tokio::time::timeout(Duration::from_secs(1), async {
            while state.blocking_tasks.available_permits() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("blocking read releases admission after it finishes");
        assert_eq!(state.blocking_tasks.available_permits(), 1);
        assert_eq!(state.read_slots.available_permits(), 1);
    }

    #[test]
    fn disabled_learning_removes_stale_open_scout_projection() {
        let mut body = serde_json::json!({
            "openByStrategy":[{"strategy":"live-momentum","count":1000}],
            "rows":[
                {"status":"Open","durationLabel":"2d","durationMs":172800000,"netReturnEstimated":true},
                {"status":"Won"}
            ],
            "summary":{
                "all":{"total":1008,"open":1000,"resolved":8,"wins":8,"losses":0,"flats":0,"unavailable":0},
                "live":{"total":1000,"open":1000,"resolved":0,"wins":0,"losses":0,"flats":0,"unavailable":0}
            },
            "totalRows":1000,"pageCount":10,"page":0,"pageNumber":1,"hasNext":true
        });

        mark_scout_outcomes_unavailable(&mut body, "all");
        assert_eq!(body["openByStrategy"], serde_json::json!([]));
        assert_eq!(body["summary"]["all"]["open"], 0);
        assert_eq!(body["summary"]["all"]["unavailable"], 1000);
        assert_eq!(body["summary"]["live"]["open"], 0);
        assert_eq!(body["rows"][0]["status"], "Outcome unavailable");
        assert_eq!(body["rows"][0]["durationMs"], Value::Null);
        assert_eq!(body["rows"][1]["status"], "Won");

        mark_scout_outcomes_unavailable(&mut body, "open");
        assert_eq!(body["rows"], serde_json::json!([]));
        assert_eq!(body["totalRows"], 0);
        assert_eq!(body["hasNext"], false);
    }

    fn test_db(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ui-read-{label}-{}.sqlite", std::process::id()))
    }

    fn fixture(path: &PathBuf) {
        let _ = std::fs::remove_file(path);
        let mut connection = rusqlite::Connection::open(path).unwrap();
        connection.execute_batch(
            "CREATE TABLE auto_trader_audit_events (
                event_key TEXT PRIMARY KEY, decision_id TEXT NOT NULL, stage TEXT NOT NULL,
                timestamp_ms INTEGER NOT NULL, symbol TEXT NOT NULL, payload_json TEXT NOT NULL
             );
             CREATE INDEX auto_trader_audit_events_time ON auto_trader_audit_events(timestamp_ms DESC);
             CREATE INDEX auto_trader_audit_events_stage_time ON auto_trader_audit_events(stage,timestamp_ms DESC);
             CREATE INDEX auto_trader_audit_events_exit_time ON auto_trader_audit_events(timestamp_ms DESC) WHERE stage LIKE 'exit%';",
        ).unwrap();
        let now = unix_now_ms();
        let event = serde_json::json!({
            "decision_id":"decision-1", "stage":"decision", "timestamp":now,
            "canonical_decision_id":"strategy-insight:v1:decision-1",
            "canonical_decision_identity_version":1,
            "opportunity_id":"strategy-insight:v1:opportunity-1",
            "opportunity_identity_version":1, "strategy":"momentum", "symbol":"BTC-USDT"
        });
        connection.execute(
            "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,?3,?4,?5,?6)",
            rusqlite::params!["event-1", "decision-1", "decision", now, "BTC-USDT", event.to_string()],
        ).unwrap();
    }

    async fn get_sources(path: PathBuf, learning_path: PathBuf, uri: &str) -> (StatusCode, Value) {
        let response = app(AppState {
            database_path: path,
            position_database_path: PathBuf::from("/missing/positions.sqlite"),
            paper_exchange_database_path: PathBuf::from("/missing/paper_exchange.sqlite"),
            learning_database_path: learning_path,
            scout_database_root: PathBuf::from("/missing/scout/workers"),
            read_slots: Arc::new(Semaphore::new(2)),
            blocking_tasks: Arc::new(Semaphore::new(UI_READ_CONCURRENCY_LIMIT)),
        })
        .oneshot(
            axum::http::Request::builder()
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn get(path: PathBuf, uri: &str) -> (StatusCode, Value) {
        get_sources(path, PathBuf::from("/missing/learning_state.sqlite"), uri).await
    }

    async fn get_with_scout_root(root: PathBuf, uri: &str) -> (StatusCode, Value) {
        let response = app(AppState {
            database_path: PathBuf::from("/missing/autotrader.sqlite"),
            position_database_path: PathBuf::from("/missing/positions.sqlite"),
            paper_exchange_database_path: PathBuf::from("/missing/paper_exchange.sqlite"),
            learning_database_path: PathBuf::from("/missing/learning.sqlite"),
            scout_database_root: root,
            read_slots: Arc::new(Semaphore::new(2)),
            blocking_tasks: Arc::new(Semaphore::new(UI_READ_CONCURRENCY_LIMIT)),
        })
        .oneshot(
            axum::http::Request::builder()
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn get_with_position_database(path: PathBuf, uri: &str) -> (StatusCode, Value) {
        let response = app(AppState {
            database_path: PathBuf::from("/missing/autotrader.sqlite"),
            position_database_path: path,
            paper_exchange_database_path: PathBuf::from("/missing/paper_exchange.sqlite"),
            learning_database_path: PathBuf::from("/missing/learning.sqlite"),
            scout_database_root: PathBuf::from("/missing/scout/workers"),
            read_slots: Arc::new(Semaphore::new(2)),
            blocking_tasks: Arc::new(Semaphore::new(UI_READ_CONCURRENCY_LIMIT)),
        })
        .oneshot(
            axum::http::Request::builder()
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    fn position_ledger_fixture(path: &PathBuf, payload: &Value) {
        let _ = std::fs::remove_file(path);
        let connection = rusqlite::Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE ledger_meta(id INTEGER PRIMARY KEY CHECK(id=1), payload TEXT NOT NULL);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO ledger_meta(id,payload) VALUES(1,?1)",
                [payload.to_string()],
            )
            .unwrap();
    }

    fn position_risk_intervals_fixture(path: &PathBuf, intervals: &[Value]) {
        let _ = std::fs::remove_file(path);
        let connection = rusqlite::Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE portfolio_evidence_intervals(
                evidence_id TEXT PRIMARY KEY,
                observed_at_ms INTEGER NOT NULL,
                fill_cursor_end INTEGER NOT NULL,
                payload TEXT NOT NULL
            );",
            )
            .unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        for (index, interval) in intervals.iter().enumerate() {
            transaction.execute(
                "INSERT INTO portfolio_evidence_intervals(evidence_id,observed_at_ms,fill_cursor_end,payload) VALUES(?1,?2,?3,?4)",
                rusqlite::params![
                    interval["evidence_id"].as_str().unwrap(),
                    interval["interval_end_utc_ms"].as_i64().unwrap(),
                    index as i64,
                    interval.to_string(),
                ],
            ).unwrap();
        }
        transaction.commit().unwrap();
    }

    fn pm_risk_interval(
        evidence_id: &str,
        start_ms: u64,
        end_ms: u64,
        is_baseline: bool,
        baseline_evidence_id: &str,
        return_percent: Option<f64>,
    ) -> Value {
        serde_json::json!({
            "schema_version":1,
            "evidence_id":evidence_id,
            "portfolio_id":"paper-portfolio-1",
            "execution_mode":"paper",
            "interval_start_utc_ms":start_ms,
            "interval_end_utc_ms":end_ms,
            "baseline_source":if is_baseline { "pm_reporting_baseline_v1" } else { "pm_reporting_interval_v1" },
            "baseline_evidence_id":baseline_evidence_id,
            "is_baseline":is_baseline,
            "opening_cash_total_usd":1000.0,
            "complete":true,
            "portfolio_return_complete":!is_baseline,
            "flat_cash_period_return_pct":return_percent,
            "portfolio_return_scope":"pm_internal_flat_cash_only"
        })
    }

    fn autotrader_settings_fixture(path: &PathBuf, profiles: &Value, evidence: &Value) {
        let _ = std::fs::remove_file(path);
        let connection = rusqlite::Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE setting_learned_profiles(id INTEGER PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE setting_learned_walk_forward_evidence(id INTEGER PRIMARY KEY, value TEXT NOT NULL);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO setting_learned_profiles(id,value) VALUES(1,?1)",
                [profiles.to_string()],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO setting_learned_walk_forward_evidence(id,value) VALUES(1,?1)",
                [evidence.to_string()],
            )
            .unwrap();
    }

    async fn get_with_autotrader_database(path: PathBuf, uri: &str) -> (StatusCode, Value) {
        let response = app(AppState {
            database_path: path,
            position_database_path: PathBuf::from("/missing/positions.sqlite"),
            paper_exchange_database_path: PathBuf::from("/missing/paper_exchange.sqlite"),
            learning_database_path: PathBuf::from("/missing/learning.sqlite"),
            scout_database_root: PathBuf::from("/missing/scout/workers"),
            read_slots: Arc::new(Semaphore::new(1)),
            blocking_tasks: Arc::new(Semaphore::new(UI_READ_CONCURRENCY_LIMIT)),
        })
        .oneshot(
            axum::http::Request::builder()
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn get_with_paper_exchange_database(path: PathBuf, uri: &str) -> (StatusCode, Value) {
        let response = app(AppState {
            database_path: PathBuf::from("/missing/autotrader.sqlite"),
            position_database_path: PathBuf::from("/missing/positions.sqlite"),
            paper_exchange_database_path: path,
            learning_database_path: PathBuf::from("/missing/learning.sqlite"),
            scout_database_root: PathBuf::from("/missing/scout/workers"),
            read_slots: Arc::new(Semaphore::new(1)),
            blocking_tasks: Arc::new(Semaphore::new(UI_READ_CONCURRENCY_LIMIT)),
        })
        .oneshot(
            axum::http::Request::builder()
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    fn paper_exchange_fixture(path: &PathBuf, now: i64) {
        let _ = std::fs::remove_file(path);
        let connection = rusqlite::Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE match_ledger_meta (id INTEGER PRIMARY KEY, source_epoch TEXT NOT NULL);
                 INSERT INTO match_ledger_meta(id,source_epoch) VALUES (1,'paper-epoch-1');
                 CREATE TABLE match_requests (
                    source_cursor INTEGER PRIMARY KEY, order_id TEXT NOT NULL,
                    execution_origin TEXT NOT NULL
                 );
                 CREATE TABLE match_fills (
                    source_cursor INTEGER PRIMARY KEY, source_execution_id TEXT NOT NULL,
                    request_cursor INTEGER NOT NULL, order_id TEXT NOT NULL, symbol TEXT NOT NULL,
                    side TEXT NOT NULL, quantity REAL NOT NULL, price REAL NOT NULL,
                    recorded_at_utc_ms INTEGER NOT NULL, quote_json TEXT NOT NULL
                 );",
            )
            .unwrap();
        for (cursor, origin, at, id, order) in [
            (1, "match_probe", now, "probe-fill", "probe-order"),
            (2, "paper_execution", now - 20, "execution-2", "order-2"),
            (3, "paper_execution", now - 10, "execution-3", "order-3"),
        ] {
            connection
                .execute(
                    "INSERT INTO match_requests(source_cursor,order_id,execution_origin) VALUES(?1,?2,?3)",
                    rusqlite::params![cursor, order, origin],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO match_fills(source_cursor,source_execution_id,request_cursor,order_id,symbol,side,quantity,price,recorded_at_utc_ms,quote_json)
                     VALUES(?1,?2,?1,?3,'BTC-USDT','buy',0.25,42000.5,?4,'{\"fee\":0.01}')",
                    rusqlite::params![cursor, id, order, at],
                )
                .unwrap();
        }
    }

    #[tokio::test]
    async fn paper_exchange_fill_history_excludes_probes_and_reports_bounded_page() {
        let path = test_db("paper-exchange-fills");
        let now = unix_now_ms();
        paper_exchange_fixture(&path, now);
        let (status, body) = get_with_paper_exchange_database(
            path.clone(),
            &format!(
                "/api/ui/v1/paper-exchange/fills?since_ms={}&limit=1",
                now - 100
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sourceStatus"], "available");
        assert_eq!(body["sourceEpoch"], "paper-epoch-1");
        assert_eq!(body["totalMatching"], 2);
        assert_eq!(body["hasMore"], true);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        assert_eq!(body["items"][0]["executionId"], "execution-3");
        assert_eq!(body["items"][0]["quoteEvidence"]["fee"], 0.01);
        assert_eq!(body["excludedExecutionOrigins"][0], "match_probe");

        let connection = rusqlite::Connection::open(&path).unwrap();
        let rows: i64 = connection
            .query_row("SELECT COUNT(*) FROM match_fills", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 3, "the read endpoint must not mutate the ledger");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn autotrader_learning_summary_is_bounded_and_read_only() {
        let path = test_db("autotrader-learning-summary");
        autotrader_settings_fixture(
            &path,
            &serde_json::json!({
                "BTC-USDT:live-momentum":{
                    "profile_id":"profile-a",
                    "strategy":"live-momentum",
                    "learning_samples":4,
                    "positive_samples":3
                }
            }),
            &serde_json::json!({
                "profile-a":{
                    "sample_count":2,
                    "positive_net_rate":0.5,
                    "average_net_return_percent":1.25
                }
            }),
        );

        let (status, body) =
            get_with_autotrader_database(path.clone(), "/api/ui/v1/autotrader/learning-summary")
                .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "available");
        assert_eq!(body["summaries"].as_array().unwrap().len(), 1);
        assert_eq!(body["summaries"][0]["strategy"], "live-momentum");
        assert_eq!(body["summaries"][0]["learning_samples"], 4);
        assert_eq!(body["summaries"][0]["positive_rate"], 0.75);
        assert_eq!(body["summaries"][0]["scout_outcome_samples"], 2);
        assert_eq!(body["summaries"][0]["scout_positive_rate"], 0.5);
        assert_eq!(
            body["summaries"][0]["scout_average_net_return_percent"],
            1.25
        );
        assert_eq!(body["provenance"]["databaseMode"], "read_only");
        assert_eq!(body["provenance"]["sourceTimestampStatus"], "unavailable");

        let connection = open_read_only(&path).unwrap();
        assert!(
            connection
                .execute(
                    "INSERT INTO setting_learned_profiles(id,value) VALUES(2,'{}')",
                    [],
                )
                .is_err()
        );
        drop(connection);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn autotrader_learning_summary_does_not_fabricate_missing_legacy_fields() {
        let path = test_db("autotrader-learning-summary-missing");
        let _ = std::fs::remove_file(&path);
        rusqlite::Connection::open(&path).unwrap();
        let (status, body) =
            get_with_autotrader_database(path.clone(), "/api/ui/v1/autotrader/learning-summary")
                .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "unavailable");
        assert_eq!(
            body["reason"],
            "persisted_learned_profiles_field_unavailable"
        );
        assert_eq!(body["summaries"], serde_json::json!([]));
        assert_eq!(body["provenance"]["sourceTimestampStatus"], "unavailable");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn execution_path_history_is_read_from_the_existing_ledger_read_only() {
        let path = test_db("position-execution-paths");
        let record = serde_json::json!({
            "order":{"id":"order-1","symbol":"BTC-USDT"},
            "terminal_reason":"expired",
            "terminal_at_ms":1234
        });
        position_ledger_fixture(
            &path,
            &serde_json::json!({
                "execution_path_history":[record],
                "execution_path_history_truncated":false
            }),
        );

        let (status, body) = get_with_position_database(
            path.clone(),
            "/api/ui/v1/position-management/execution-paths",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["apiVersion"], "v1");
        assert_eq!(body["status"], "available");
        assert_eq!(
            body["source"],
            "position_management.ledger_meta.execution_path_history"
        );
        assert_eq!(body["execution_paths"].as_array().unwrap().len(), 1);
        assert_eq!(body["execution_paths"][0]["order"]["id"], "order-1");
        assert_eq!(body["historyTruncated"], false);
        assert_eq!(body["provenance"]["databaseMode"], "read_only");
        assert_eq!(body["provenance"]["queryTimeoutMs"], 3000);

        let connection = open_read_only(&path).unwrap();
        assert!(
            connection
                .execute("INSERT INTO ledger_meta(id,payload) VALUES(2,'{}')", [])
                .is_err()
        );
        drop(connection);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn execution_path_history_preserves_unknown_or_truncated_retention() {
        let path = test_db("position-execution-paths-truncated");
        let rows = (0..EXECUTION_PATH_HISTORY_LIMIT + 1)
            .map(|index| serde_json::json!({"id":index}))
            .collect::<Vec<_>>();
        position_ledger_fixture(
            &path,
            &serde_json::json!({
                "execution_path_history":rows,
                "execution_path_history_truncated":false
            }),
        );
        let (status, body) = get_with_position_database(
            path.clone(),
            "/api/ui/v1/position-management/execution-paths",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "partial");
        assert_eq!(
            body["execution_paths"].as_array().unwrap().len(),
            EXECUTION_PATH_HISTORY_LIMIT
        );
        assert_eq!(body["execution_paths"][0]["id"], 1);
        assert_eq!(body["historyTruncated"], true);

        position_ledger_fixture(&path, &serde_json::json!({"execution_path_history":[]}));
        let (status, body) = get_with_position_database(
            path.clone(),
            "/api/ui/v1/position-management/execution-paths",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "partial");
        assert_eq!(body["historyTruncated"], true);
        assert_eq!(body["execution_paths"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn execution_path_history_fails_unavailable_instead_of_returning_zero_when_source_is_missing()
     {
        let missing = test_db("position-execution-paths-missing");
        let _ = std::fs::remove_file(&missing);
        let (status, body) =
            get_with_position_database(missing, "/api/ui/v1/position-management/execution-paths")
                .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "unavailable");
        assert_eq!(body["reason"], "read_failed");
        assert_eq!(
            body["source"],
            "position_management.ledger_meta.execution_path_history"
        );
        assert!(body.get("execution_paths").is_none());
    }

    #[tokio::test]
    async fn portfolio_risk_metrics_reads_authoritative_pm_intervals_read_only() {
        let path = test_db("position-risk-metrics");
        let baseline = pm_risk_interval("baseline", 0, 0, true, "baseline", None);
        let first = pm_risk_interval("interval-1", 0, 86_400_000, false, "baseline", Some(0.10));
        let second = pm_risk_interval(
            "interval-2",
            86_400_000,
            172_800_000,
            false,
            "baseline",
            Some(-0.05),
        );
        position_risk_intervals_fixture(&path, &[baseline, first, second]);

        let (status, body) = get_with_position_database(
            path.clone(),
            "/api/ui/v1/position-management/portfolio-risk-metrics",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["schema_version"], 1);
        assert_eq!(body["source_interval_count"], 3);
        assert_eq!(body["source_history_truncated"], false);
        assert_eq!(body["sourceStatus"], "available");
        assert_eq!(body["metrics"]["status"], "available");
        assert_eq!(body["metrics"]["sample_count"], 2);
        assert_eq!(body["metrics"]["population"], "pm_portfolio");
        assert_eq!(body["provenance"]["databaseMode"], "read_only");
        assert_eq!(body["provenance"]["lastPersistedAtMs"], 172_800_000);

        let connection = open_read_only(&path).unwrap();
        assert!(connection.execute(
            "INSERT INTO portfolio_evidence_intervals(evidence_id,observed_at_ms,fill_cursor_end,payload) VALUES('must-not-write',1,1,'{}')",
            [],
        ).is_err());
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn portfolio_risk_metrics_withholds_values_when_persisted_read_exceeds_bounds() {
        let path = test_db("position-risk-metrics-bound");
        let rows = (0..=PM_RISK_METRICS_MAX_ROWS)
            .map(|index| {
                pm_risk_interval(
                    &format!("interval-{index}"),
                    index as u64,
                    index as u64 + 1,
                    false,
                    "baseline",
                    Some(0.1),
                )
            })
            .collect::<Vec<_>>();
        position_risk_intervals_fixture(&path, &rows);

        let (status, body) = get_with_position_database(
            path.clone(),
            "/api/ui/v1/position-management/portfolio-risk-metrics",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["sourceStatus"], "partial");
        assert_eq!(body["source_interval_count"], PM_RISK_METRICS_MAX_ROWS);
        assert_eq!(body["source_history_truncated"], true);
        assert_eq!(body["metrics"]["status"], "withheld");
        assert_eq!(body["metrics"]["sample_count"], 0);
        assert_eq!(body["metrics"]["annualised_sharpe"], Value::Null);
        assert_eq!(body["provenance"]["coverage"], "partial");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn portfolio_risk_metrics_reports_missing_persisted_source() {
        let path = test_db("position-risk-metrics-missing");
        let _ = std::fs::remove_file(&path);
        let (status, body) = get_with_position_database(
            path,
            "/api/ui/v1/position-management/portfolio-risk-metrics",
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "unavailable");
        assert_eq!(body["reason"], "read_failed");
    }

    fn scout_fixture(path: &PathBuf, rows: &[(&str, Value)]) {
        let connection = rusqlite::Connection::open(path).unwrap();
        connection.execute_batch(
            "CREATE TABLE scout_records (collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection, record_key));
             CREATE INDEX scout_search_ledger_by_as_of ON scout_records (CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER), record_key) WHERE collection='scout_search_ledger';
             CREATE INDEX scout_instances_by_timestamp ON scout_records (CAST(json_extract(payload, '$.timestamp') AS INTEGER), record_key) WHERE collection='scout_instances';
             CREATE INDEX scout_outcomes_by_evaluated_at ON scout_records (CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER), record_key) WHERE collection='outcomes';",
        ).unwrap();
        for (key, payload) in rows {
            connection.execute(
                "INSERT INTO scout_records(collection,record_key,payload) VALUES('scout_instances',?1,?2)",
                rusqlite::params![key, payload.to_string()],
            ).unwrap();
        }
    }

    fn scout_outcome_fixture(path: &PathBuf, key: &str, outcome: Value) {
        let connection = rusqlite::Connection::open(path).unwrap();
        connection
            .execute(
                "INSERT INTO scout_records(collection,record_key,payload) VALUES('outcomes',?1,?2)",
                rusqlite::params![key, outcome.to_string()],
            )
            .unwrap();
    }

    #[tokio::test]
    async fn scout_outcomes_matches_persisted_partition_aggregation_and_reports_missing_workers() {
        let root = std::env::temp_dir().join(format!(
            "ui-read-scout-outcomes-{}-{}",
            std::process::id(),
            unix_now_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let missing = "dated-futures-carry";
        let event_ms = unix_now_ms().max(0) as u64;
        for name in SCOUT_READ_PARTITIONS {
            if name == missing {
                continue;
            }
            let rows = match name {
                "live-momentum" => vec![(
                    "b",
                    serde_json::json!({"timestamp":event_ms,"decision_id":"tie-b","symbol":"BTC-USDT","strategy":"donchian-55-btc200"}),
                )],
                "live-trade-flow" => vec![(
                    "a",
                    serde_json::json!({"timestamp":event_ms,"decision_id":"tie-a","symbol":"ETH-USDT","strategy":"live-trade-flow","scout_net_return_percent":0.25}),
                )],
                _ => Vec::new(),
            };
            scout_fixture(&root.join(format!("{name}.sqlite")), &rows);
        }
        let outcome = serde_json::json!({
            "decision_id":"sim-outcome", "learning_context":"fixture",
            "simulated_net_pnl_usd":-1.0, "net_return_percent":-0.1,
            "signal_timestamp_ms":event_ms, "evaluated_timestamp_ms":event_ms + 1,
            "taker_fee_rate":0.001, "symbol":"SOL-USDT", "strategy":"donchian-20-sma200",
            "exit_scenario":"strategy", "sample_group_id":"sample-1"
        });
        scout_outcome_fixture(
            &root.join("live-momentum.sqlite"),
            "sim-outcome",
            outcome.clone(),
        );
        // A persisted outcome duplicating an instance decision remains
        // deduplicated by the canonical per-worker report reader.
        let duplicate = serde_json::json!({
            "decision_id":"tie-a", "learning_context":"fixture",
            "simulated_net_pnl_usd":1.0, "net_return_percent":0.25,
            "signal_timestamp_ms":event_ms, "evaluated_timestamp_ms":event_ms + 1,
            "taker_fee_rate":0.001, "symbol":"ETH-USDT", "strategy":"live-trade-flow",
            "exit_scenario":"strategy", "sample_group_id":"sample-duplicate"
        });
        scout_outcome_fixture(&root.join("live-trade-flow.sqlite"), "duplicate", duplicate);

        let uri = "/api/ui/v1/scout/outcomes?since_ms=0&source=all&status=closed&page=0&page_size=1&sort_by=openedAt&sort_direction=desc";
        let (status, page_zero) = get_with_scout_root(root.clone(), uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page_zero["coverage"]["targetWorkers"], 18);
        assert_eq!(page_zero["coverage"]["respondedWorkers"], 17);
        assert_eq!(page_zero["coverage"]["failedWorkers"], 1);
        assert_eq!(page_zero["coverage"]["complete"], false);
        assert_eq!(page_zero["totalRows"], 2, "{page_zero}");
        assert_eq!(page_zero["summary"]["all"]["total"], 3);
        assert_eq!(page_zero["summary"]["live"]["total"], 1);
        assert_eq!(page_zero["rows"].as_array().unwrap().len(), 1);
        assert_eq!(page_zero["rows"][0]["decisionId"], "sim-outcome");
        assert_eq!(page_zero["provenance"]["databaseMode"], "read_only");

        let (status, page_one) = get_with_scout_root(
            root.clone(),
            "/api/ui/v1/scout/outcomes?since_ms=0&source=all&status=closed&page=1&page_size=1&sort_by=openedAt&sort_direction=desc",
        ).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page_one["rows"][0]["decisionId"], "tie-a");
        assert_eq!(page_one["totalRows"], 2);

        // Compare against the same pure report and Learning coordinator
        // aggregation used before ownership moved into the read service.
        let now_ms = unix_now_ms().max(0) as u64;
        let mut reference = Vec::new();
        for name in SCOUT_READ_PARTITIONS {
            let strategy = Strategy::from_name(name).unwrap();
            let path = root.join(format!("{name}.sqlite"));
            let (status, body) = if path.exists() {
                let body = strategy::scouts::read_scout_outcomes(
                    &path,
                    now_ms,
                    strategy::scouts::ScoutOutcomesQuery {
                        since_ms: Some(0),
                        page: Some(0),
                        page_size: Some(100),
                        source: Some("all".into()),
                        status: Some("closed".into()),
                        learning_symbol: None,
                        sort_by: Some("openedAt".into()),
                        sort_direction: Some("desc".into()),
                    },
                )
                .unwrap();
                (200, body)
            } else {
                (
                    503,
                    serde_json::json!({"error":"persisted Scout partition is unavailable"}),
                )
            };
            reference.push(ScoutWorkerRouteResult {
                request_id: format!("reference-{name}"),
                strategy,
                status,
                body,
                elapsed_ms: None,
            });
        }
        let expected = learning::aggregate_scout_outcomes_partitions(
            "/outcomes?since_ms=0&source=all&status=closed&page=0&page_size=1&sort_by=openedAt&sort_direction=desc".into(),
            reference,
        );
        assert_eq!(expected.body["coverage"]["complete"], false);
        assert_eq!(expected.body["coverage"]["failedWorkers"], 1);
        assert_eq!(expected.body["totalRows"], 2);
        assert_eq!(expected.body["summary"]["all"]["total"], 3);

        for entry in std::fs::read_dir(&root).unwrap() {
            let _ = std::fs::remove_file(entry.unwrap().path());
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[tokio::test]
    async fn scout_funnel_matches_coordinator_aggregation_across_partitions_and_reports_gaps() {
        let root = std::env::temp_dir().join(format!(
            "ui-read-scout-partitions-{}-{}",
            std::process::id(),
            unix_now_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        for name in SCOUT_READ_PARTITIONS {
            if name == "dated-futures-carry" {
                continue;
            }
            let rows = match name {
                "live-momentum" => vec![
                    (
                        "a",
                        serde_json::json!({"timestamp":100,"decision_id":"momentum-a","symbol":"BTC-USDT","strategy":"live-momentum"}),
                    ),
                    (
                        "b",
                        serde_json::json!({"timestamp":100,"decision_id":"momentum-b","symbol":"BTC-USDT","strategy":"live-momentum","scout_evaluated_timestamp_ms":101,"scout_net_return_percent":0.2}),
                    ),
                ],
                "live-trade-flow" => vec![(
                    "a",
                    serde_json::json!({"timestamp":99,"decision_id":"flow-a","symbol":"ETH-USDT","strategy":"live-trade-flow"}),
                )],
                _ => Vec::new(),
            };
            scout_fixture(&root.join(format!("{name}.sqlite")), &rows);
        }

        let uri = "/api/ui/v1/scout/decision-funnel?window=latest&group_by=pair&detail_source=instances&page=0&page_size=1";
        let (status, page_zero) = get_with_scout_root(root.clone(), uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page_zero["coverage"]["targetWorkers"], 18);
        assert_eq!(page_zero["coverage"]["respondedWorkers"], 17);
        assert_eq!(page_zero["coverage"]["failedWorkers"], 1);
        assert_eq!(page_zero["coverage"]["complete"], false);
        assert_eq!(
            page_zero["byStrategy"]["live-momentum"]["data"]["populations"]["simulatedInstances"]["records"],
            2
        );
        assert_eq!(
            page_zero["byStrategy"]["live-momentum"]["data"]["populations"]["simulatedInstances"]["distinctDecisionIds"],
            2
        );
        assert_eq!(
            page_zero["byStrategy"]["live-momentum"]["data"]["items"][0]["record_key"],
            "a"
        );
        assert_eq!(
            page_zero["byStrategy"]["live-momentum"]["data"]["hasMore"],
            true
        );
        assert_eq!(
            page_zero["byStrategy"]["dated-futures-carry"]["status"],
            503
        );
        assert_eq!(page_zero["provenance"]["databaseMode"], "read_only");

        let (status, page_one) = get_with_scout_root(
            root.clone(),
            "/api/ui/v1/scout/decision-funnel?window=latest&group_by=pair&detail_source=instances&page=1&page_size=1",
        ).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            page_one["byStrategy"]["live-momentum"]["data"]["items"][0]["record_key"],
            "b"
        );
        assert_eq!(
            page_one["byStrategy"]["live-momentum"]["data"]["hasMore"],
            false
        );

        // The existing Learning coordinator's aggregation contract must be
        // byte-for-byte equivalent at the JSON value level for the same
        // persisted per-worker responses, including missing-partition state.
        let now = page_zero["byStrategy"]["live-momentum"]["data"]["generatedAtMs"]
            .as_u64()
            .unwrap();
        let mut source_results = Vec::new();
        for name in SCOUT_READ_PARTITIONS {
            let strategy = Strategy::from_name(name).unwrap();
            let path = root.join(format!("{name}.sqlite"));
            let (status, body) = if path.exists() {
                let body = strategy::scouts::read_scout_decision_funnel(
                    &path,
                    now,
                    Some("latest"),
                    Some("pair"),
                    Some("instances"),
                    Some(0),
                    Some(1),
                )
                .unwrap();
                (200, body)
            } else {
                (
                    503,
                    serde_json::json!({"error":"persisted Scout partition is unavailable"}),
                )
            };
            source_results.push(ScoutWorkerRouteResult {
                request_id: format!("reference-{name}"),
                strategy,
                status,
                body,
                elapsed_ms: None,
            });
        }
        let expected = learning::aggregate_scout_decision_funnel_partitions(
            "/decision-funnel?window=latest&group_by=pair&detail_source=instances&page=0&page_size=1".into(),
            source_results,
        );
        let mut actual = page_zero;
        actual.as_object_mut().unwrap().remove("provenance");
        assert_eq!(actual, expected.body);

        for entry in std::fs::read_dir(&root).unwrap() {
            let _ = std::fs::remove_file(entry.unwrap().path());
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[tokio::test]
    async fn funnel_and_audit_read_existing_records_without_writing() {
        let path = test_db("persisted");
        fixture(&path);
        let plan_connection = open_read_only(&path).unwrap();
        let plan = plan_connection
            .prepare(
                "EXPLAIN QUERY PLAN SELECT payload_json FROM auto_trader_audit_events INDEXED BY auto_trader_audit_events_time
                 WHERE timestamp_ms>=?1 AND timestamp_ms<=?2
                   AND stage IN ('decision','strategy_rejection','order_attempt','order_rejection','entry','entry_fill','entry_status')
                 ORDER BY timestamp_ms DESC LIMIT ?3",
            )
            .unwrap()
            .query_map(rusqlite::params![1_i64, 2_i64, 10_i64], |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|line| line.contains("auto_trader_audit_events_time"))
        );
        assert!(
            !plan.iter().any(|line| line.contains("TEMP B-TREE")),
            "funnel query plan must not sort the full result set: {plan:?}"
        );
        let audit_plan = plan_connection
            .prepare(
                "EXPLAIN QUERY PLAN SELECT rowid,payload_json FROM auto_trader_audit_events INDEXED BY auto_trader_audit_events_stage_time
                 WHERE stage=?1 ORDER BY timestamp_ms DESC LIMIT ?2",
            )
            .unwrap()
            .query_map(rusqlite::params!["decision", 11_i64], |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            audit_plan
                .iter()
                .any(|line| line.contains("auto_trader_audit_events_stage_time"))
        );
        assert!(
            !audit_plan.iter().any(|line| line.contains("TEMP B-TREE")),
            "stage audit page must use index ordering: {audit_plan:?}"
        );
        let execution_plan = plan_connection
            .prepare(
                "EXPLAIN QUERY PLAN SELECT rowid,payload_json FROM auto_trader_audit_events INDEXED BY auto_trader_audit_events_exit_time
                 WHERE stage LIKE 'exit%'
                 ORDER BY timestamp_ms DESC LIMIT ?1",
            )
            .unwrap()
            .query_map([501_i64], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            execution_plan
                .iter()
                .any(|line| line.contains("auto_trader_audit_events_exit_time")),
            "exit audit scan must use the partial timestamp index: {execution_plan:?}"
        );
        assert!(
            !execution_plan
                .iter()
                .any(|line| line.contains("TEMP B-TREE")),
            "execution audit stage scans must not sort the matching history: {execution_plan:?}"
        );
        drop(plan_connection);
        let (status, funnel) = get(path.clone(), "/api/ui/v1/autotrader/funnel?window=1h").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(funnel["sourceStatus"], "available");
        assert_eq!(funnel["provenance"]["databaseMode"], "read_only");
        assert_eq!(funnel["windows"][0]["metrics"]["uniqueOpportunities"], 1);

        let (status, page) = get(
            path.clone(),
            "/api/ui/v1/autotrader/audit?stage=decision&limit=1",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["decision_id"], "decision-1");

        let connection = rusqlite::Connection::open(&path).unwrap();
        let execution_event = serde_json::json!({
            "decision_id":"decision-1",
            "stage":"entry_fill",
            "timestamp":unix_now_ms(),
            "fill_id":"fill-1"
        });
        connection.execute(
            "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES('fill-event-1','decision-1','entry_fill',?1,'BTC-USDT',?2)",
            rusqlite::params![unix_now_ms(), execution_event.to_string()],
        ).unwrap();
        drop(connection);
        let (status, executions) = get(
            path.clone(),
            "/api/ui/v1/autotrader/audit?execution=true&decision_ids=decision-1",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(executions["items"][0]["fill_id"], "fill-1");
        let (status, execution_page) = get(
            path.clone(),
            "/api/ui/v1/autotrader/audit?execution=true&limit=10",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(execution_page["items"][0]["fill_id"], "fill-1");

        let connection = open_read_only(&path).unwrap();
        assert!(
            connection
                .execute("CREATE TABLE must_not_write(id INTEGER)", [])
                .is_err()
        );
        assert!(!connection.table_exists(None, "must_not_write").unwrap());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn decision_explorer_keyset_pages_all_records_without_gaps_or_duplicates() {
        let path = test_db("decision-pages");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let timestamp = unix_now_ms();
        for n in 0..1_207 {
            let id = format!("decision-{n:04}");
            let payload = serde_json::json!({
                "decision_id":id,"canonical_decision_id":id,"opportunity_id":format!("opp-{n:04}"),
                "strategy":"momentum","symbol":"BTC-USDT","stage":"decision",
                "outcome":"rejected","rejection_reason":"low_probability",
                "canonical_gate_evaluations":[{"schemaVersion":1,"strategyId":"momentum","gateId":"range_probability_floor","gateLabel":"Range probability","parentStage":"strategy_evaluation","outcome":"failed"}]
            });
            connection.execute(
                "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,'decision',?3,'BTC-USDT',?4)",
                rusqlite::params![format!("decision-event-{n}"),format!("decision-{n:04}"),timestamp,payload.to_string()],
            ).unwrap();
        }
        drop(connection);
        let mut cursor = None;
        let mut ids = std::collections::HashSet::new();
        let mut pages = 0;
        loop {
            let query = DecisionExplorerQuery {
                from_ms: timestamp,
                to_ms: timestamp,
                strategy: None,
                symbol: None,
                gate: None,
                outcome: None,
                reason: None,
                opportunity_id: None,
                decision_id: None,
                search: None,
                cursor,
                limit: Some(173),
            };
            let page = load_decision_explorer_page(&path, &query, 173).unwrap();
            assert!(page["items"].as_array().unwrap().len() <= 173);
            assert_eq!(page["page"]["totalStatus"], "unknown");
            for item in page["items"].as_array().unwrap() {
                assert!(ids.insert(item["event"]["decision_id"].as_str().unwrap().to_owned()));
            }
            pages += 1;
            if !page["page"]["hasMore"].as_bool().unwrap() {
                break;
            }
            cursor = page["page"]["nextCursor"].as_str().map(str::to_owned);
            assert!(cursor.is_some());
            assert!(pages < 20);
        }
        // Includes the original fixture record as well as the 1,207 generated rows.
        assert_eq!(ids.len(), 1_207);
        assert_eq!(pages, 7);
        let matching = DecisionExplorerQuery {
            from_ms: timestamp,
            to_ms: timestamp,
            strategy: None,
            symbol: None,
            gate: Some("range_probability_floor".into()),
            outcome: Some("failed".into()),
            reason: None,
            opportunity_id: None,
            decision_id: None,
            search: None,
            cursor: None,
            limit: Some(5),
        };
        let gated_page = load_decision_explorer_page(&path, &matching, 5).unwrap();
        assert_eq!(gated_page["items"].as_array().unwrap().len(), 5);
        assert_eq!(
            gated_page["items"][0]["event"]["canonical_gate_evaluations"][0]["gateId"],
            "range_probability_floor"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn decision_explorer_strategy_filter_matches_canonical_gate_strategy() {
        let path = test_db("gate-strategy-filter");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let timestamp = unix_now_ms();
        let event = serde_json::json!({
            "decision_id":"decision-gate-strategy","strategy":"worker-envelope",
            "symbol":"BTC-USDT","stage":"decision",
            "canonical_gate_evaluations":[{"schemaVersion":1,"strategyId":"momentum",
                "gateId":"momentum:entry-quality","gateLabel":"Entry quality",
                "parentStage":"entry","outcome":"failed","reasonCode":"spread_too_wide"},
                {"schemaVersion":1,"strategyId":"order-book","gateId":"order-book:entry-quality",
                "gateLabel":"Entry quality","parentStage":"entry","outcome":"passed"}]
        });
        connection.execute(
            "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,'decision',?3,'BTC-USDT',?4)",
            rusqlite::params!["decision-gate-strategy-event", "decision-gate-strategy", timestamp, event.to_string()],
        ).unwrap();
        drop(connection);
        let query = DecisionExplorerQuery {
            from_ms: timestamp,
            to_ms: timestamp,
            strategy: Some("momentum".into()),
            symbol: Some("BTC-USDT".into()),
            gate: Some("momentum:entry-quality".into()),
            outcome: Some("failed".into()),
            reason: None,
            opportunity_id: None,
            decision_id: None,
            search: None,
            cursor: None,
            limit: Some(10),
        };
        let page = load_decision_explorer_page(&path, &query, 10).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            page["items"][0]["event"]["decision_id"],
            "decision-gate-strategy"
        );
        let mismatched_gate_strategy_outcome = DecisionExplorerQuery {
            strategy: Some("order-book".into()),
            gate: Some("momentum:entry-quality".into()),
            outcome: Some("passed".into()),
            ..query
        };
        let page =
            load_decision_explorer_page(&path, &mismatched_gate_strategy_outcome, 10).unwrap();
        assert!(page["items"].as_array().unwrap().is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn funnel_counts_only_versioned_canonical_gate_records_and_discloses_legacy_gaps() {
        let path = test_db("canonical-gate-funnel");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let timestamp = unix_now_ms();
        for (event_id, outcome, terminal) in [
            ("gate-pass", "passed", false),
            ("gate-fail", "failed", true),
            ("gate-fail-2", "failed", true),
        ] {
            let event = serde_json::json!({
                "decision_id":event_id,"canonical_decision_id":format!("strategy-insight:v1:{event_id}"),
                "canonical_decision_identity_version":1,"strategy":"momentum","symbol":"BTC-USDT",
                "stage":"decision","status":outcome,
                "canonical_gate_evaluations":[{"schemaVersion":1,"opportunityId":"strategy-episode:v1:one",
                    "decisionId":event_id,"attemptId":event_id,"strategyId":"momentum","configurationVersion":2,
                    "configurationHash":"profile-v2","gateId":"strategy_evaluator:momentum","gateLabel":"Momentum strategy evaluator",
                    "parentStage":"strategy_evaluation","sequence":0,"outcome":outcome,"reasonCode":null,
                    "eventTimestampMs":timestamp,"terminal":terminal}]
            });
            connection.execute(
                "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,'decision',?3,'BTC-USDT',?4)",
                rusqlite::params![event_id,event_id,timestamp,event.to_string()],
            ).unwrap();
        }
        for (event_key, stage, decision_id, payload) in [
            (
                "preflight-gate-pass",
                "execution_gate_rejection",
                "gate-pass",
                serde_json::json!({
                    "canonical_decision_id":"strategy-insight:v1:gate-pass",
                    "canonical_decision_identity_version":1,"strategy":"momentum","symbol":"BTC-USDT",
                    "stage":"execution_gate_rejection","status":"rejected"
                }),
            ),
            (
                "entry-trade-1",
                "entry",
                "gate-fail",
                serde_json::json!({
                    "canonical_decision_id":"strategy-insight:v1:gate-fail",
                    "canonical_decision_identity_version":1,"strategy":"momentum","symbol":"BTC-USDT",
                    "stage":"entry","status":"partially_filled","trade_id":"trade-1","filled_quantity":0.5
                }),
            ),
            (
                "exit-trade-1",
                "exit:123",
                "gate-fail",
                serde_json::json!({
                    "stage":"exit:123","trade_closed":true,
                    "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"trade-1"},
                    "strategy":"momentum","symbol":"BTC-USDT"
                }),
            ),
        ] {
            connection.execute(
                "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,?3,?4,'BTC-USDT',?5)",
                rusqlite::params![event_key,decision_id,stage,timestamp,payload.to_string()],
            ).unwrap();
        }
        drop(connection);
        let funnel = load_auto_trader_funnel_snapshot(&path, Some("1h")).unwrap();
        let evidence = &funnel["windows"][0]["gateEvidence"];
        assert_eq!(evidence["observedRecordCount"], 3);
        assert_eq!(evidence["records"][0]["evaluated"], 3);
        assert_eq!(evidence["records"][0]["passed"], 1);
        assert_eq!(evidence["records"][0]["failed"], 2);
        assert_eq!(evidence["records"][0]["firstTerminalRejections"], 2);
        assert!(evidence["missingEvidenceEventCount"].as_u64().unwrap() > 0);
        assert_eq!(evidence["coverage"], "partial");
        let linked = &funnel["windows"][0]["linkedLifecycle"];
        assert_eq!(linked["sourceSignalEvents"], 4);
        assert_eq!(linked["strategyEvaluations"], 4);
        assert_eq!(linked["strategyGateBlockedEvaluations"], 2);
        assert_eq!(linked["executionPreflightBlockedEvaluations"], 1);
        assert_eq!(linked["positionsOpened"], 1);
        assert_eq!(linked["positionsClosed"], 1);
        assert_eq!(linked["blockerCountsMayOverlap"], true);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn funnel_keeps_pipeline_snapshot_available_when_optional_qepr_history_exceeds_read_bound() {
        let path = test_db("funnel-oversized-qepr");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE setting_qepr_observation_records(id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO setting_qepr_observation_records(id,value) VALUES(1,?1)",
                [format!(
                    "{}",
                    "x".repeat(SETTINGS_FIELD_MAX_BYTES as usize + 1)
                )],
            )
            .unwrap();
        drop(connection);

        let funnel = load_auto_trader_funnel_snapshot(&path, Some("1h")).unwrap();
        assert_eq!(funnel["windows"].as_array().unwrap().len(), 1);
        assert_eq!(
            funnel["qeprCompletedCandleActivity"]["status"],
            "unavailable"
        );
        assert_eq!(
            funnel["qeprCompletedCandleActivity"]["timeWindowCountsStatus"],
            "unavailable"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn decision_explorer_counts_each_first_terminal_rejection_once() {
        let path = test_db("decision-terminal-count-once");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let timestamp = unix_now_ms();
        for (event_key, event_id, strategy_id, reason_code, reason) in [
            (
                "terminal-a-momentum",
                "terminal-a",
                "momentum",
                "momentum_block",
                "momentum reason",
            ),
            (
                "terminal-b-momentum",
                "terminal-b",
                "momentum",
                "momentum_block",
                "momentum reason",
            ),
            (
                "terminal-a-order-book",
                "terminal-a",
                "order-book",
                "order_book_block",
                "order-book reason",
            ),
        ] {
            let event = serde_json::json!({
                "decision_id":event_id,"canonical_decision_id":format!("strategy-insight:v1:{event_id}"),
                "canonical_decision_identity_version":1,"strategy":strategy_id,"symbol":"BTC-USDT",
                "stage":"decision","status":"rejected",
                "canonical_gate_evaluations":[{"schemaVersion":1,"opportunityId":"strategy-episode:v1:one",
                    "decisionId":event_id,"attemptId":event_key,"strategyId":strategy_id,"configurationVersion":2,
                    "configurationHash":"profile-v2","gateId":"risk_limit","gateLabel":"Risk limit",
                    "parentStage":"risk","sequence":0,"outcome":"failed","reasonCode":reason_code,"reason":reason,
                    "eventTimestampMs":timestamp,"terminal":true}]
            });
            connection.execute(
                "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,'decision',?3,'BTC-USDT',?4)",
                rusqlite::params![event_key,event_id,timestamp,event.to_string()],
            ).unwrap();
        }
        drop(connection);
        let query = DecisionExplorerQuery {
            from_ms: timestamp,
            to_ms: timestamp,
            strategy: None,
            symbol: None,
            gate: None,
            outcome: None,
            reason: None,
            opportunity_id: None,
            decision_id: None,
            search: None,
            cursor: None,
            limit: Some(10),
        };
        let page = load_decision_explorer_page(&path, &query, 10).unwrap();
        let evidence = page["gateEvidence"]["records"].as_array().unwrap();
        assert_eq!(evidence.len(), 2);
        let momentum = evidence
            .iter()
            .find(|row| row["strategyId"] == "momentum")
            .unwrap();
        let order_book = evidence
            .iter()
            .find(|row| row["strategyId"] == "order-book")
            .unwrap();
        assert_eq!(momentum["evaluated"], 2);
        assert_eq!(momentum["failed"], 2);
        assert_eq!(momentum["firstTerminalRejections"], 2);
        assert_eq!(momentum["reasonCounts"][0]["reasonCode"], "momentum_block");
        assert_eq!(momentum["reasonCounts"][0]["count"], 2);
        assert_eq!(order_book["evaluated"], 1);
        assert_eq!(order_book["firstTerminalRejections"], 1);
        assert_eq!(
            order_book["reasonCounts"][0]["reasonCode"],
            "order_book_block"
        );
        assert_eq!(order_book["reasonCounts"][0]["count"], 1);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn decision_explorer_reports_and_filters_recorded_gate_reasons() {
        let path = test_db("decision-gate-reasons");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let timestamp = unix_now_ms();
        for (event_id, reason_code, reason) in [
            ("reason-a", "stale_book", "Executable book is stale"),
            ("reason-b", "stale_book", "Executable book is stale"),
            ("reason-c", "risk_limit", "Exposure limit reached"),
        ] {
            let event = serde_json::json!({
                "decision_id":event_id,"canonical_decision_id":format!("strategy-insight:v1:{event_id}"),
                "canonical_decision_identity_version":1,"strategy":"momentum","symbol":"BTC-USDT",
                "stage":"decision","status":"rejected",
                "canonical_gate_evaluations":[{"schemaVersion":1,"opportunityId":format!("opportunity:{event_id}"),
                    "decisionId":event_id,"attemptId":event_id,"strategyId":"momentum","configurationVersion":2,
                    "configurationHash":"profile-v2","gateId":"execution_admission","gateLabel":"Execution admission",
                    "parentStage":"admission","sequence":4,"outcome":"failed","reasonCode":reason_code,
                    "reason":reason,"eventTimestampMs":timestamp,"terminal":true}]
            });
            connection.execute(
                "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,'decision',?3,'BTC-USDT',?4)",
                rusqlite::params![event_id,event_id,timestamp,event.to_string()],
            ).unwrap();
        }
        drop(connection);

        let query = DecisionExplorerQuery {
            from_ms: timestamp,
            to_ms: timestamp,
            strategy: None,
            symbol: None,
            gate: None,
            outcome: None,
            reason: None,
            opportunity_id: None,
            decision_id: None,
            search: None,
            cursor: None,
            limit: Some(10),
        };
        let page = load_decision_explorer_page(&path, &query, 10).unwrap();
        let reasons = page["gateEvidence"]["records"][0]["reasonCounts"]
            .as_array()
            .unwrap();
        assert_eq!(reasons.len(), 2);
        assert_eq!(
            reasons
                .iter()
                .find(|reason| reason["reasonCode"] == "stale_book")
                .unwrap()["count"],
            2
        );

        let filtered = DecisionExplorerQuery {
            gate: Some("execution_admission".into()),
            reason: Some("stale_book".into()),
            ..query
        };
        let matching = load_decision_explorer_page(&path, &filtered, 10).unwrap();
        assert_eq!(matching["items"].as_array().unwrap().len(), 2);
        assert!(matching["items"].as_array().unwrap().iter().all(|item| {
            item["event"]["canonical_gate_evaluations"][0]["reasonCode"] == "stale_book"
        }));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn qepr_catalog_reports_all_fixture_identities_and_keeps_runtime_gaps_explicit() {
        let path = test_db("qepr-catalog");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        for field in [
            "approved_candidate_configurations",
            "approved_candidate_loaded_at_ms",
            "candidate_paper_parity_gates",
            "configured_candidate_observations",
            "configured_candidate_execution_evaluations",
            "qepr_observation_registry",
            "qepr_observation_records",
            "qepr_observation_evaluation_counts",
            "qepr_observation_blockers",
            "orders",
            "positions",
            "strategy_positions",
            "active_portfolio_revision",
        ] {
            connection
                .execute_batch(&format!(
                    "CREATE TABLE setting_{field}(id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);"
                ))
                .unwrap();
            connection
                .execute(
                    &format!("INSERT INTO setting_{field}(id,value) VALUES(1,'{{}}')"),
                    [],
                )
                .unwrap();
        }
        connection
            .execute(
                "UPDATE setting_active_portfolio_revision SET value=?1",
                [r#"{"revisionId":"portfolio-test-r1","entries":{}}"#],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE setting_strategy_positions SET value=?1",
                [r#"{"BTC-USDT":{"live-momentum":{"quantity":1.25,"average_entry_price":100.0,"realized_pnl":3.5}}}"#],
            )
            .unwrap();
        let oversized_runtime_history =
            format!("{{\"history\":\"{}\"}}", "x".repeat(4 * 1024 * 1024));
        for field in [
            "configured_candidate_observations",
            "qepr_observation_records",
        ] {
            connection
                .execute(
                    &format!("UPDATE setting_{field} SET value=?1"),
                    [&oversized_runtime_history],
                )
                .unwrap();
        }
        for (field, value) in [
            ("entries_paused", "false"),
            ("enabled", "true"),
            ("signal_strategies_enabled", "false"),
            ("exploratory_execution_authorized", "false"),
        ] {
            connection
                .execute_batch(&format!(
                    "CREATE TABLE setting_{field}(id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL); INSERT INTO setting_{field}(id,value) VALUES(1,'{value}');"
                ))
                .unwrap();
        }
        drop(connection);

        let catalog = load_strategy_catalogue(&path).unwrap();
        assert_eq!(catalog["strategyCount"], 44);
        assert_eq!(catalog["historicalStrategyCount"], 18);
        assert_eq!(catalog["selectedCandidateCount"], 26);
        assert_eq!(catalog["fixtureBackedCandidateCount"], 23);
        assert_eq!(catalog["nativeMetadataOnlyCandidateCount"], 3);
        let candidates = catalog["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 44);
        let identities = candidates
            .iter()
            .filter_map(|candidate| candidate["candidateId"].as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            identities.len(),
            44,
            "canonical projection has duplicate identities"
        );
        let day001 = candidates
            .iter()
            .find(|candidate| candidate["candidateId"] == "DAY001")
            .unwrap();
        assert_eq!(day001["configuration"]["market"]["symbols"][0], "BTCUSDT");
        assert_eq!(day001["configuration"]["market"]["signalTimeframe"], "1d");
        assert_eq!(
            day001["configurationHash"],
            "sha256:9f67656ac8fa14763df7be06d69faaffb9da00418febf6e2380f88a9ebd7d2cc"
        );
        assert_eq!(day001["registrationStatus"], "available");
        assert_eq!(day001["inActivePortfolio"], false);
        assert_eq!(day001["registrations"], serde_json::json!([]));
        assert_eq!(day001["evaluating"], Value::Null);
        assert_eq!(day001["observationStatus"], "unknown");
        assert_eq!(catalog["observationReadyCandidateCount"], 0);
        assert_eq!(day001["blockedStage"], "observation_registration");
        assert_eq!(day001["observationRegistered"], false);
        assert_eq!(day001["execution"]["entryPermitted"], Value::Null);
        assert_eq!(day001["execution"]["entriesPaused"], false);
        assert_eq!(
            day001["execution"]["portfolioRevisionId"],
            "portfolio-test-r1"
        );
        assert_eq!(day001["execution"]["exploratoryExecutionEnabled"], false);
        assert_eq!(day001["execution"]["activationEligible"], false);
        assert!(
            day001["execution"]["activationBlockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| blocker
                    .as_str()
                    .unwrap()
                    .contains("exact frozen executable configuration"))
        );
        assert_eq!(day001["execution"]["evaluationCount24h"], 0);
        assert_eq!(day001["execution"]["eligibleSignalCount24h"], 0);
        assert_eq!(day001["execution"]["lastEvaluationAtMs"], Value::Null);
        assert_eq!(
            day001["execution"]["evaluationEvidenceStatus"],
            "bounded retained AutoTrader execution evaluations; not observation-only evaluations"
        );
        let native = candidates
            .iter()
            .find(|candidate| candidate["candidateId"] == "QEPR00270")
            .unwrap();
        assert_eq!(native["executableConfigurationAvailable"], false);
        assert!(
            native["researchDescriptor"]
                .as_str()
                .unwrap()
                .contains("detector")
        );
        assert_eq!(native["inActivePortfolio"], false);
        assert_eq!(native["execution"]["portfolioStatus"], Value::Null);
        let unsupported_historical = candidates
            .iter()
            .find(|candidate| candidate["candidateId"] == "dated-futures-carry")
            .unwrap();
        assert!(
            unsupported_historical["execution"]["activationBlockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| blocker
                    .as_str()
                    .unwrap()
                    .contains("dated-carry uses a separate futures/settlement contract"))
        );
        assert_eq!(unsupported_historical["parityStatus"], "not_applicable");
        assert_eq!(
            unsupported_historical["execution"]["strictExecutionEligible"],
            false
        );
        let daily = candidates
            .iter()
            .find(|candidate| candidate["candidateId"] == "donchian-20-btc200")
            .unwrap();
        assert_eq!(
            daily["executionContract"]["kind"],
            "insights_daily_worker_signal"
        );
        assert_eq!(
            daily["executionContract"]["timeframePolicy"],
            "completed daily source candles"
        );
        assert_eq!(
            daily["executionContract"]["directionPolicy"],
            "bullish / long entries only"
        );
        assert_eq!(daily["execution"]["activationEligible"], false);
        assert!(
            daily["execution"]["activationBlockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| blocker
                    .as_str()
                    .unwrap()
                    .contains("Paper Exchange-only destination is not confirmed"))
        );
        assert_eq!(daily["execution"]["entryPermitted"], Value::Null);
        assert_eq!(daily["execution"]["currentPositionCount"], 0);
        assert_eq!(daily["execution"]["openPositions"], serde_json::json!([]));
        let live_momentum = candidates
            .iter()
            .find(|candidate| candidate["candidateId"] == "live-momentum")
            .unwrap();
        assert_eq!(
            live_momentum["executionContract"]["kind"],
            "live_insight_signal"
        );
        assert_eq!(
            live_momentum["executionContract"]["recommendedExecutionMode"],
            "paper_long_only"
        );
        assert_eq!(
            live_momentum["executionContract"]["bearishEntryPolicy"],
            "reject_before_order_admission"
        );
        assert_eq!(
            live_momentum["executionContract"]["shortOpenCapabilityRequired"],
            false
        );
        assert_eq!(live_momentum["execution"]["activationEligible"], false);
        assert_eq!(live_momentum["execution"]["currentPositionCount"], 1);
        assert_eq!(live_momentum["execution"]["positionRealizedPnl"], 3.5);
        assert_eq!(
            live_momentum["execution"]["openPositions"],
            serde_json::json!([{
                "symbol": "BTC-USDT",
                "side": "long",
                "quantity": 1.25,
                "averageEntryPrice": 100.0,
                "realizedPnl": 3.5
            }])
        );
        assert!(
            live_momentum["execution"]["activationBlockers"]
                .as_array()
                .unwrap()
                .iter()
                .all(|blocker| !blocker
                    .as_str()
                    .unwrap()
                    .contains("authenticated short-open"))
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn qepr_catalog_marks_missing_runtime_settings_unknown_instead_of_zero() {
        let path = test_db("qepr-catalog-unknown");
        fixture(&path);
        let catalog = load_strategy_catalogue(&path).unwrap();
        let day001 = catalog["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|candidate| candidate["candidateId"] == "DAY001")
            .unwrap();
        assert_eq!(day001["registrationStatus"], "unknown");
        assert_eq!(day001["registrations"], serde_json::json!([]));
        assert_eq!(day001["execution"]["evaluationCount24h"], Value::Null);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn qepr_observation_page_is_exact_candidate_scoped_and_bounded() {
        let path = test_db("qepr-observations");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE setting_qepr_observation_records(id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);",
            )
            .unwrap();
        let records = serde_json::json!({
            "day001-btc-1d": {
                "candidateConfigurationIdentity": {"candidateId":"DAY001","configurationVersion":1,"contentHash":"sha256:day001"},
                "symbol":"BTCUSDT","timeframe":"1d","evaluatedAtMs":200,"signalCloseTimeMs":180,
                "entryConditionsMet":false,"regimeConditionsMet":true,"eligible":false,"sourceCandleIdentity":"btc-1d-close-180",
                "evidenceSchemaVersion":1,"gateEvidence":[{"gateId":"entry_conditions","observedValue":false,"outcome":"fail","numericMeasurementsRecorded":false}]
            },
            "day001-eth-1d": {
                "candidateConfigurationIdentity": {"candidateId":"DAY001","configurationVersion":1,"contentHash":"sha256:day001"},
                "symbol":"ETHUSDT","timeframe":"1d","evaluatedAtMs":100,"signalCloseTimeMs":80,
                "entryConditionsMet":true,"regimeConditionsMet":true,"eligible":true,"sourceCandleIdentity":"eth-1d-close-80"
            },
            "mr004-btc-1h": {
                "candidateConfigurationIdentity": {"candidateId":"MR004","configurationVersion":1,"contentHash":"sha256:mr004"},
                "symbol":"BTCUSDT","timeframe":"1h","evaluatedAtMs":300,"signalCloseTimeMs":280,
                "entryConditionsMet":true,"regimeConditionsMet":true,"eligible":true,"sourceCandleIdentity":"btc-1h-close-280"
            }
        });
        connection
            .execute(
                "INSERT INTO setting_qepr_observation_records(id,value) VALUES(1,?1)",
                [records.to_string()],
            )
            .unwrap();
        drop(connection);

        let page = load_qepr_observation_page(&path, "DAY001", 1, 0).unwrap();
        assert_eq!(page["page"]["totalMatching"], 2);
        assert_eq!(page["page"]["hasMore"], true);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["event"]["candidateId"], "DAY001");
        assert_eq!(page["items"][0]["event"]["entryConditionsMet"], false);
        assert_eq!(page["items"][0]["event"]["evidenceSchemaVersion"], 1);
        assert_eq!(
            page["items"][0]["event"]["gateEvidence"][0]["outcome"],
            "fail"
        );
        assert_eq!(
            page["items"][0]["event"]["sourceCandleIdentity"],
            "btc-1d-close-180"
        );
        assert_eq!(
            page["retention"],
            "latest_5000_completed_candle_evaluations"
        );
        let next = load_qepr_observation_page(&path, "DAY001", 1, 1).unwrap();
        assert_eq!(next["items"][0]["event"]["symbol"], "ETHUSDT");
        assert!(load_qepr_observation_page(&path, "DAY001", 0, 0).is_ok());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn qepr_activity_projection_matches_enabled_portfolio_hash_without_changing_audit_counts() {
        let path = test_db("qepr-funnel-activity");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE setting_active_portfolio_revision(id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);
                 CREATE TABLE setting_qepr_observation_records(id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);",
            )
            .unwrap();
        let portfolio = serde_json::json!({
            "revisionId":"portfolio-test-r7",
            "entries":{
                "DAY001":{"status":"enabled","configurationHash":"sha256:day001"},
                "DAY005":{"status":"enabled","configurationHash":"sha256:day005"},
                "DAY010":{"status":"disabled","configurationHash":"sha256:day010"}
            }
        });
        let records = serde_json::json!({
            "day001-btc":{
                "candidateConfigurationIdentity":{"candidateId":"DAY001","contentHash":"sha256:day001"},
                "symbol":"BTCUSDT","timeframe":"1d","evaluatedAtMs":200,"signalCloseTimeMs":180,
                "sourceCandleIdentity":"btc-source-1","entryConditionsMet":false,"regimeConditionsMet":true,
                "eligible":false,"gateEvidence":[{"gateId":"entry_conditions","outcome":"fail"}]
            },
            "day005-wrong-hash":{
                "candidateConfigurationIdentity":{"candidateId":"DAY005","contentHash":"sha256:old"},
                "symbol":"BNBUSDT","timeframe":"1d","evaluatedAtMs":300
            }
        });
        connection
            .execute(
                "INSERT INTO setting_active_portfolio_revision(id,value) VALUES(1,?1)",
                [portfolio.to_string()],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO setting_qepr_observation_records(id,value) VALUES(1,?1)",
                [records.to_string()],
            )
            .unwrap();
        drop(connection);

        let funnel = load_auto_trader_funnel_snapshot(&path, Some("1h")).unwrap();
        assert_eq!(funnel["windows"][0]["metrics"]["evaluatedDecisions"], 1);
        let activity = &funnel["qeprCompletedCandleActivity"];
        assert_eq!(activity["activePortfolioRevisionId"], "portfolio-test-r7");
        assert_eq!(activity["status"], "available");
        let items = activity["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["candidateId"], "DAY001");
        assert_eq!(items[0]["configurationHash"], "sha256:day001");
        assert_eq!(items[0]["sourceCandleIdentity"], "btc-source-1");
        assert_eq!(items[0]["gateEvidence"][0]["outcome"], "fail");
        assert_eq!(items[1]["candidateId"], "DAY005");
        assert_eq!(items[1]["state"], "no_completed_candle_record");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn decision_explorer_filter_scan_is_bounded_and_reports_truncation() {
        let path = test_db("decision-scan-cap");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let timestamp = unix_now_ms();
        for n in 0..(DECISION_EXPLORER_SCAN_CAP + 2) {
            let payload = serde_json::json!({"decision_id":format!("d{n}"),"strategy":"other","stage":"decision"});
            connection.execute(
                "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,'decision',?3,'BTC-USDT',?4)",
                rusqlite::params![format!("scan-event-{n}"),format!("d{n}"),timestamp,payload.to_string()],
            ).unwrap();
        }
        drop(connection);
        let query = DecisionExplorerQuery {
            from_ms: timestamp,
            to_ms: timestamp,
            strategy: Some("absent".into()),
            symbol: None,
            gate: None,
            outcome: None,
            reason: None,
            opportunity_id: None,
            decision_id: None,
            search: None,
            cursor: None,
            limit: Some(20),
        };
        let page = load_decision_explorer_page(&path, &query, 20).unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 0);
        assert_eq!(page["completeness"]["queryTruncated"], true);
        assert_eq!(page["completeness"]["scanCap"], DECISION_EXPLORER_SCAN_CAP);
        assert_eq!(page["page"]["hasMore"], true);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn missing_persisted_source_is_explicitly_unavailable_not_zero() {
        let path = test_db("missing");
        let _ = std::fs::remove_file(&path);
        let (status, result) = get(path, "/api/ui/v1/autotrader/funnel?window=1h").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["sourceStatus"], "unavailable");
        assert_eq!(
            result["windows"][0]["metrics"]["uniqueOpportunities"],
            Value::Null
        );
    }

    #[tokio::test]
    async fn existing_database_without_audit_table_is_unavailable_not_an_empty_funnel() {
        let path = test_db("uninitialized-audit");
        let _ = std::fs::remove_file(&path);
        drop(rusqlite::Connection::open(&path).unwrap());
        let (status, response) = get(path.clone(), "/api/ui/v1/autotrader/funnel?window=1h").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response["status"], "unavailable");
        assert_eq!(response["reason"], "read_failed");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn funnel_payload_memory_cap_reports_partial_coverage() {
        let path = test_db("payload-cap");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let payload = serde_json::json!({
            "decision_id":"decision-large",
            "canonical_decision_id":"strategy-insight:v1:decision-large",
            "canonical_decision_identity_version":1,
            "opportunity_id":"strategy-insight:v1:opportunity-large",
            "opportunity_identity_version":1,
            "stage":"decision",
            "strategy":"momentum",
            "padding":"x".repeat(1024 * 1024 + 1)
        });
        connection.execute(
            "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES('large','decision-large','decision',?1,'BTC-USDT',?2)",
            rusqlite::params![unix_now_ms(), payload.to_string()],
        ).unwrap();
        drop(connection);

        let snapshot = load_auto_trader_funnel_snapshot(&path, Some("1h")).unwrap();
        assert_eq!(snapshot["windows"][0]["completeness"]["status"], "partial");
        assert_eq!(
            snapshot["windows"][0]["metrics"]["uniqueOpportunities"],
            Value::Null,
            "an oversized newest row yields unknown counts rather than an invented zero"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn canonical_funnel_keeps_opportunities_decisions_rejections_and_fills_distinct() {
        let path = test_db("canonical-funnel");
        fixture(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let now = unix_now_ms();
        connection
            .execute("DELETE FROM auto_trader_audit_events", [])
            .unwrap();
        let opportunity = "strategy-insight:v1:source-event-1";
        let events = [
            (
                "decision",
                serde_json::json!({"decision_id":"d1","canonical_decision_id":opportunity,"canonical_decision_identity_version":1,"stage":"decision","timestamp":now-4000,"strategy":"momentum","opportunity_id":opportunity,"opportunity_identity_version":1}),
            ),
            (
                "reject-mean",
                serde_json::json!({"decision_id":"d1","canonical_decision_id":opportunity,"canonical_decision_identity_version":1,"stage":"strategy_rejection","timestamp":now-3000,"strategy":"mean-reversion","opportunity_id":opportunity,"opportunity_identity_version":1}),
            ),
            (
                "reject-breakout",
                serde_json::json!({"decision_id":"d1","canonical_decision_id":opportunity,"canonical_decision_identity_version":1,"stage":"strategy_rejection","timestamp":now-2000,"strategy":"breakout","opportunity_id":opportunity,"opportunity_identity_version":1}),
            ),
            (
                "missing-identity",
                serde_json::json!({"decision_id":"missing","canonical_decision_id":"missing","stage":"decision","timestamp":now-1000,"strategy":"momentum"}),
            ),
            (
                "attempt-rejected",
                serde_json::json!({"decision_id":"order-rejected","stage":"order_attempt","timestamp":now-900,"event_id":"attempt:rejected","client_order_id":"client:rejected"}),
            ),
            (
                "rejected",
                serde_json::json!({"decision_id":"order-rejected","stage":"order_rejection","timestamp":now-800,"event_id":"rejection:client:rejected","client_order_id":"client:rejected"}),
            ),
            (
                "attempt-partial",
                serde_json::json!({"decision_id":"order-partial","stage":"order_attempt","timestamp":now-700,"event_id":"attempt:partial","client_order_id":"client:partial"}),
            ),
            (
                "entry-partial",
                serde_json::json!({"decision_id":"order-partial","stage":"entry","timestamp":now-600,"status":"partially_filled","client_order_id":"client:partial","exchange_order_id":"exchange:partial","order_quantity":2.0,"filled_quantity":1.0,"fill_ids":["fill:1"],"opportunity_id":opportunity,"opportunity_identity_version":1}),
            ),
            (
                "fill",
                serde_json::json!({"decision_id":"order-partial","stage":"entry_fill","timestamp":now-500,"source_timestamp_ms":now-500,"fill_id":"fill:1","exchange_order_id":"exchange:partial"}),
            ),
        ];
        for (key, event) in events {
            connection.execute(
                "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES(?1,?2,?3,?4,'BTC-USDT',?5)",
                rusqlite::params![key, event["decision_id"].as_str().unwrap(), event["stage"].as_str().unwrap(), event["timestamp"].as_i64().unwrap(), event.to_string()],
            ).unwrap();
        }
        let repeated_rejection = serde_json::json!({
            "decision_id":"order-rejected","stage":"order_rejection","timestamp":now-750,
            "event_id":"rejection:client:rejected:retry","client_order_id":"client:rejected"
        });
        connection.execute(
            "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES('rejection-retry','order-rejected','order_rejection',?1,'BTC-USDT',?2)",
            rusqlite::params![now-750, repeated_rejection.to_string()],
        ).unwrap();
        let window = serde_json::json!({
            "window_ms":3_600_000,"from_ms":now-3_600_000,"coverage_start_ms":now-3_600_000,
            "dropped_events":2,"coalesced_decisions":0,"complete":false
        });
        let watermark = serde_json::json!({
            "stage":"decision_queue_loss_watermark","timestamp":now,
            "decision_audit_loss_watermark":{"one_hour":window},
            "execution_audit_loss_watermark":{"one_hour":{ "window_ms":3_600_000,"from_ms":now-3_600_000,"coverage_start_ms":now-3_600_000,"dropped_events":0,"coalesced_decisions":0,"complete":true }}
        });
        connection.execute(
            "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json) VALUES('watermark','watermark','decision_queue_loss_watermark',?1,'',?2)",
            rusqlite::params![now, watermark.to_string()],
        ).unwrap();
        drop(connection);

        let summary = load_auto_trader_funnel_snapshot(&path, Some("1h")).unwrap();
        let hour = &summary["windows"][0];
        let metrics = &hour["metrics"];
        assert_eq!(metrics["uniqueOpportunities"], 1);
        assert_eq!(metrics["evaluatedDecisions"], 3);
        assert_eq!(metrics["orderAttempts"], 2);
        assert_eq!(metrics["acceptedOrders"], 1);
        assert_eq!(metrics["actualFills"], 1);
        assert_eq!(metrics["partiallyFilledOrders"], 1);
        assert_eq!(metrics["strategyRejections"], 2);
        assert_eq!(metrics["orderRejections"], 1);
        assert_eq!(hour["completeness"]["queueLossCount"], 2);
        assert_eq!(hour["completeness"]["missingOpportunityIdentityCount"], 1);
        assert_eq!(hour["completeness"]["missingDecisionIdentityCount"], 1);
        assert_eq!(hour["completeness"]["missingOrderIdentityCount"], 0);
        assert_eq!(hour["completeness"]["missingFillIdentityCount"], 0);
        assert_eq!(hour["completeness"]["missingRejectionIdentityCount"], 0);
        assert_eq!(hour["completeness"]["sourceRecordLimitReached"], false);
        assert_eq!(hour["completeness"]["status"], "partial");
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn funnel_rejects_unbounded_or_unknown_windows() {
        let path = test_db("invalid");
        let (status, _) = get(path, "/api/ui/v1/autotrader/funnel?window=all").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn learning_evidence_gain_read_distinguishes_empty_from_unavailable_and_validates_cursor()
    {
        let auto_path = test_db("learning-auto");
        let learning_path = test_db("learning-empty");
        let _ = std::fs::remove_file(&learning_path);
        let connection = rusqlite::Connection::open(&learning_path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE learning_evidence_gain_records(id TEXT PRIMARY KEY,payload TEXT NOT NULL);
                 CREATE INDEX learning_evidence_gain_records_observed ON learning_evidence_gain_records(CAST(json_extract(payload, '$.observed_at_ms') AS INTEGER) DESC,id DESC);
                 CREATE TABLE learning_config(key TEXT PRIMARY KEY,value INTEGER NOT NULL);",
            )
            .unwrap();
        drop(connection);

        let (status, empty) = get_sources(
            auto_path.clone(),
            learning_path.clone(),
            "/api/ui/v1/learning/evidence-gains?limit=25",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(empty["total_count"], 0);
        assert_eq!(empty["records"].as_array().unwrap().len(), 0);
        assert_eq!(empty["provenance"]["databaseMode"], "read_only");

        let (status, unavailable) = get_sources(
            auto_path.clone(),
            PathBuf::from("/missing/learning_state.sqlite"),
            "/api/ui/v1/learning/evidence-gains",
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(unavailable["status"], "unavailable");

        let (status, _) = get_sources(
            auto_path,
            learning_path.clone(),
            "/api/ui/v1/learning/evidence-gains?before_record_id=record-only",
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        std::fs::remove_file(learning_path).unwrap();
    }
}

fn load_auto_trader_audit_page(
    database_path: &PathBuf,
    stage: Option<&str>,
    since_ms: Option<i64>,
    before_rowid: Option<i64>,
    execution_only: bool,
    limit: usize,
) -> anyhow::Result<serde_json::Value> {
    if !database_path.exists() {
        return Ok(serde_json::json!({"items": [], "nextCursor": null}));
    }
    let connection = open_auto_trader_audit_read_connection(database_path)?;
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit_events')",
        [], |row| row.get(0)
    )?;
    if !exists {
        return Ok(serde_json::json!({"items": [], "nextCursor": null}));
    }
    let limit = limit.clamp(1, 10_000);
    // An execution audit page spans several stages. A single OR predicate
    // forces SQLite to sort the entire matching history; issue bounded scans
    // through the stage/time index and merge only the first page per stage.
    if execution_only && stage.is_none() {
        let mut rows = Vec::<(i64, i64, String)>::new();
        let has_exit_index = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='auto_trader_audit_events_exit_time')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        let exit_index = if has_exit_index {
            "auto_trader_audit_events_exit_time"
        } else {
            // Read safely against a database produced by an older AutoTrader
            // before its next audit write installs the partial index.
            "auto_trader_audit_events_time"
        };
        let stage_ranges = vec![
            (
                "stage=?1",
                vec![rusqlite::types::Value::Text("entry".into())],
                "auto_trader_audit_events_stage_time",
            ),
            (
                "stage=?1",
                vec![rusqlite::types::Value::Text("entry_fill".into())],
                "auto_trader_audit_events_stage_time",
            ),
            (
                "stage=?1",
                vec![rusqlite::types::Value::Text("entry_status".into())],
                "auto_trader_audit_events_stage_time",
            ),
            (
                "stage=?1",
                vec![rusqlite::types::Value::Text("dated_carry_entry".into())],
                "auto_trader_audit_events_stage_time",
            ),
            (
                "stage=?1",
                vec![rusqlite::types::Value::Text("dated_carry_exit".into())],
                "auto_trader_audit_events_stage_time",
            ),
            // AutoTrader emits lower-case exit stages; a partial index keeps
            // this prefix scan in global timestamp order without sorting.
            ("stage LIKE 'exit%'", vec![], exit_index),
        ];
        for (stage_predicate, mut stage_parameters, index) in stage_ranges {
            let mut predicates = vec![stage_predicate.to_owned()];
            if let Some(since_ms) = since_ms {
                stage_parameters.push(rusqlite::types::Value::Integer(since_ms));
                predicates.push(format!("timestamp_ms>=?{}", stage_parameters.len()));
            }
            if let Some(before_rowid) = before_rowid {
                stage_parameters.push(rusqlite::types::Value::Integer(before_rowid));
                predicates.push(format!("rowid<?{}", stage_parameters.len()));
            }
            stage_parameters.push(rusqlite::types::Value::Integer((limit + 1) as i64));
            let sql = format!(
                "SELECT rowid,timestamp_ms,payload_json FROM auto_trader_audit_events INDEXED BY {index} WHERE {} ORDER BY timestamp_ms DESC LIMIT ?{}",
                predicates.join(" AND "),
                stage_parameters.len()
            );
            let mut statement = connection.prepare(&sql)?;
            rows.extend(
                statement
                    .query_map(rusqlite::params_from_iter(stage_parameters.iter()), |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?,
            );
        }
        rows.sort_by(|left, right| right.1.cmp(&left.1));
        rows.truncate(limit + 1);
        let has_more = rows.len() > limit;
        rows.truncate(limit);
        let next_cursor = has_more
            .then(|| rows.last().map(|(rowid, _, _)| *rowid))
            .flatten();
        let mut items = rows
            .into_iter()
            .map(|(_, _, json)| serde_json::from_str(&json))
            .collect::<Result<Vec<serde_json::Value>, _>>()?;
        items.reverse();
        return Ok(serde_json::json!({"items": items, "nextCursor": next_cursor}));
    }
    let mut predicates = Vec::new();
    let mut parameters = Vec::<rusqlite::types::Value>::new();
    if let Some(stage) = stage {
        parameters.push(rusqlite::types::Value::Text(stage.to_owned()));
        predicates.push(format!("stage=?{}", parameters.len()));
    }
    if let Some(since_ms) = since_ms {
        parameters.push(rusqlite::types::Value::Integer(since_ms));
        predicates.push(format!("timestamp_ms>=?{}", parameters.len()));
    }
    if let Some(before_rowid) = before_rowid {
        parameters.push(rusqlite::types::Value::Integer(before_rowid));
        predicates.push(format!("rowid<?{}", parameters.len()));
    }
    if execution_only {
        predicates.push(
            "(stage IN ('entry','entry_fill','entry_status','dated_carry_entry','dated_carry_exit') OR stage LIKE 'exit%')".into(),
        );
    }
    parameters.push(rusqlite::types::Value::Integer((limit + 1) as i64));
    // Stage-filtered pages can use the composite index without sorting. For
    // execution pages, however, the multi-stage predicate cannot preserve a
    // single global timestamp order through that index; SQLite then sorts all
    // matching history before applying LIMIT. On a multi-gigabyte audit table
    // that temporary sort can monopolize every read worker. Walk the timestamp
    // index instead so LIMIT can stop the scan as soon as a page is assembled,
    // and fetch payloads only for matching rows.
    let index = if stage.is_some() {
        "auto_trader_audit_events_stage_time"
    } else {
        "auto_trader_audit_events_time"
    };
    let predicate_sql = if predicates.is_empty() {
        "1=1".to_owned()
    } else {
        predicates.join(" AND ")
    };
    let sql = format!(
        "SELECT rowid,payload_json FROM auto_trader_audit_events INDEXED BY {index} WHERE {predicate_sql} ORDER BY timestamp_ms DESC LIMIT ?{}",
        parameters.len()
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(parameters.iter()), |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let has_more = rows.len() > limit;
    let mut rows = rows;
    rows.truncate(limit);
    let next_cursor = has_more
        .then(|| rows.last().map(|(rowid, _)| *rowid))
        .flatten();
    let mut items = rows
        .into_iter()
        .map(|(_, json)| serde_json::from_str(&json))
        .collect::<Result<Vec<serde_json::Value>, _>>()?;
    items.reverse();
    Ok(serde_json::json!({"items": items, "nextCursor": next_cursor}))
}

const DECISION_EXPLORER_SCAN_CAP: usize = 5_000;

fn load_decision_explorer_page(
    database_path: &PathBuf,
    query: &DecisionExplorerQuery,
    page_limit: usize,
) -> anyhow::Result<Value> {
    if !database_path.exists() {
        return Ok(
            serde_json::json!({"items":[],"page":{"pageSize":0,"hasMore":false,"nextCursor":null,"totalMatching":null,"totalStatus":"unknown"},"completeness":{"partial":true,"queryTruncated":false,"missingSourceEvidence":true},"sourceStatus":"unavailable"}),
        );
    }
    let connection = open_auto_trader_audit_read_connection(database_path)?;
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit_events')",
        [], |row| row.get(0)
    )?;
    if !exists {
        return Ok(
            serde_json::json!({"items":[],"page":{"pageSize":0,"hasMore":false,"nextCursor":null,"totalMatching":null,"totalStatus":"unknown"},"completeness":{"partial":true,"queryTruncated":false,"missingSourceEvidence":true},"sourceStatus":"unavailable"}),
        );
    }
    let cursor = query
        .cursor
        .as_deref()
        .map(parse_decision_cursor)
        .transpose()?;
    let mut sql = String::from(
        "SELECT rowid,timestamp_ms,payload_json FROM auto_trader_audit_events INDEXED BY auto_trader_audit_events_time WHERE timestamp_ms>=?1 AND timestamp_ms<=?2",
    );
    if cursor.is_some() {
        sql.push_str(" AND (timestamp_ms<?3 OR (timestamp_ms=?3 AND rowid<?4))");
    }
    sql.push_str(" ORDER BY timestamp_ms DESC,rowid DESC LIMIT ?");
    let rows = if let Some((ts, rowid)) = cursor {
        connection
            .prepare(&sql)?
            .query_map(
                rusqlite::params![
                    query.from_ms,
                    query.to_ms,
                    ts,
                    rowid,
                    (DECISION_EXPLORER_SCAN_CAP + 1) as i64
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        connection
            .prepare(&sql)?
            .query_map(
                rusqlite::params![
                    query.from_ms,
                    query.to_ms,
                    (DECISION_EXPLORER_SCAN_CAP + 1) as i64
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let source_has_more = rows.len() > DECISION_EXPLORER_SCAN_CAP;
    let mut items = Vec::with_capacity(page_limit);
    let mut last_scanned = None;
    let query_truncated = source_has_more;
    let mut extra_match = false;
    let mut missing_gate_evidence_events = 0_u64;
    let mut gate_counts =
        std::collections::BTreeMap::<(String, String, String, String), [u64; 6]>::new();
    let mut gate_reason_counts =
        std::collections::BTreeMap::<(String, String, String, String, String), u64>::new();
    let mut gate_reason_counts_truncated = false;
    let mut terminal_decisions = std::collections::BTreeMap::<
        (String, String),
        (u64, (String, String, String, String)),
    >::new();
    let mut breakdown_query = query.clone();
    breakdown_query.gate = None;
    breakdown_query.outcome = None;
    for (rowid, timestamp_ms, payload) in rows.into_iter().take(DECISION_EXPLORER_SCAN_CAP) {
        last_scanned = Some((timestamp_ms, rowid));
        let event: Value = serde_json::from_str(&payload)?;
        if decision_event_matches(&event, &breakdown_query) {
            let gates = event["canonical_gate_evaluations"].as_array();
            if gates.is_none_or(Vec::is_empty) {
                missing_gate_evidence_events = missing_gate_evidence_events.saturating_add(1);
            } else if let Some(gates) = gates {
                for gate in gates.iter().take(64) {
                    if gate["schemaVersion"].as_u64() != Some(1) {
                        continue;
                    }
                    let (
                        Some(gate_id),
                        Some(label),
                        Some(parent_stage),
                        Some(strategy),
                        Some(outcome),
                    ) = (
                        gate["gateId"].as_str(),
                        gate["gateLabel"].as_str(),
                        gate["parentStage"].as_str(),
                        gate["strategyId"].as_str(),
                        gate["outcome"].as_str(),
                    )
                    else {
                        continue;
                    };
                    if gate_id.len() > 96
                        || label.len() > 128
                        || parent_stage.len() > 64
                        || strategy.len() > 64
                    {
                        continue;
                    }
                    let slot = match outcome {
                        "passed" => 0,
                        "failed" => 1,
                        "deferred" => 2,
                        "skipped" => 3,
                        "not_applicable" => 4,
                        _ => continue,
                    };
                    let key = (
                        parent_stage.to_owned(),
                        strategy.to_owned(),
                        gate_id.to_owned(),
                        label.to_owned(),
                    );
                    if !gate_counts.contains_key(&key) && gate_counts.len() >= 512 {
                        continue;
                    }
                    let counts = gate_counts.entry(key.clone()).or_default();
                    counts[slot] = counts[slot].saturating_add(1);
                    if outcome == "failed" {
                        let reason_code = gate["reasonCode"]
                            .as_str()
                            .unwrap_or("reason_code_unavailable");
                        let reason = gate["reason"].as_str().unwrap_or("");
                        if reason_code.len() <= 96 && reason.len() <= 512 {
                            let reason_key = (
                                parent_stage.to_owned(),
                                strategy.to_owned(),
                                gate_id.to_owned(),
                                reason_code.to_owned(),
                                reason.to_owned(),
                            );
                            if gate_reason_counts.contains_key(&reason_key)
                                || gate_reason_counts.len() < 2_048
                            {
                                let count = gate_reason_counts.entry(reason_key).or_default();
                                *count = count.saturating_add(1);
                            } else {
                                gate_reason_counts_truncated = true;
                            }
                        } else {
                            gate_reason_counts_truncated = true;
                        }
                    }
                    if gate["terminal"].as_bool() == Some(true)
                        && outcome == "failed"
                        && let (Some(decision_id), Some(strategy_id), Some(sequence)) = (
                            gate["decisionId"].as_str(),
                            gate["strategyId"].as_str(),
                            gate["sequence"].as_u64(),
                        )
                        && decision_id.len() <= 256
                        && strategy_id.len() <= 64
                    {
                        let candidate = (sequence, key.clone());
                        terminal_decisions
                            .entry((decision_id.to_owned(), strategy_id.to_owned()))
                            .and_modify(|first| {
                                if candidate.0 < first.0 {
                                    *first = candidate.clone();
                                }
                            })
                            .or_insert(candidate);
                    }
                }
            }
        }
        if !decision_event_matches(&event, query) {
            continue;
        }
        if items.len() == page_limit {
            extra_match = true;
            continue;
        }
        items.push(serde_json::json!({"rowId":rowid,"timestampMs":timestamp_ms,"event":event}));
    }
    for (_, key) in terminal_decisions.values() {
        if let Some(counts) = gate_counts.get_mut(key) {
            counts[5] = counts[5].saturating_add(1);
        }
    }
    let has_more = extra_match || query_truncated;
    let next_pair = if extra_match {
        items
            .last()
            .and_then(|item| Some((item["timestampMs"].as_i64()?, item["rowId"].as_i64()?)))
    } else {
        last_scanned
    };
    let next_cursor = if has_more {
        next_pair.map(|(ts, rowid)| format!("{ts}:{rowid}"))
    } else {
        None
    };
    let missing = missing_gate_evidence_events > 0;
    let gate_summary = gate_counts
        .iter()
        .map(|((parent_stage, strategy, gate_id, label), counts)| {
            let reasons = gate_reason_counts
                .iter()
                .filter(|((reason_stage, reason_strategy, reason_gate, _, _), _)| {
                    reason_stage == parent_stage
                        && reason_strategy == strategy
                        && reason_gate == gate_id
                })
                .map(|((_, _, _, reason_code, reason), count)| {
                    serde_json::json!({"reasonCode":reason_code,"reason":if reason.is_empty() { Value::Null } else { Value::String(reason.clone()) },"count":count})
                })
                .collect::<Vec<_>>();
            serde_json::json!({"parentStage":parent_stage,"strategyId":strategy,"gateId":gate_id,"label":label,
            "evaluated":counts[..5].iter().sum::<u64>(),"passed":counts[0],"failed":counts[1],
            "deferred":counts[2],"skipped":counts[3],"notApplicable":counts[4],"reasonCounts":reasons,
            "firstTerminalRejections":counts[5]})
        })
        .collect::<Vec<_>>();
    let page_size = items.len();
    Ok(serde_json::json!({
        "items":items,
        "gateEvidence":{"records":gate_summary,"missingEvidenceEventCount":missing_gate_evidence_events,
            "coverage":if missing_gate_evidence_events>0 || query_truncated || gate_reason_counts_truncated {"partial"} else {"unknown"},
            "reasonCountsTruncated":gate_reason_counts_truncated,
            "queryTruncated":query_truncated},
        "page":{"pageSize":page_size,"hasMore":has_more,"nextCursor":next_cursor,"totalMatching":null,"totalStatus":"unknown"},
        "completeness":{"partial":query_truncated,"queryTruncated":query_truncated,"missingSourceEvidence":missing,"scanCap":DECISION_EXPLORER_SCAN_CAP},
        "sourceStatus":"available"
    }))
}

fn parse_decision_cursor(raw: &str) -> anyhow::Result<(i64, i64)> {
    anyhow::ensure!(raw.len() <= 48, "invalid decision cursor");
    let (ts, rowid) = raw
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("invalid decision cursor"))?;
    Ok((ts.parse()?, rowid.parse()?))
}

fn decision_event_matches(event: &Value, query: &DecisionExplorerQuery) -> bool {
    let text_matches = |filter: &Option<String>, fields: &[&str]| {
        filter.as_ref().is_none_or(|wanted| {
            fields.iter().any(|field| {
                event
                    .get(field)
                    .and_then(Value::as_str)
                    .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
            })
        })
    };
    let gate_records = event["canonical_gate_evaluations"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let event_strategy_matches = query.strategy.as_ref().is_none_or(|wanted| {
        ["strategy", "strategy_id"].iter().any(|field| {
            event
                .get(*field)
                .and_then(Value::as_str)
                .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
        })
    });
    let event_reason_matches = query.reason.as_ref().is_none_or(|wanted| {
        ["reason", "rejection_reason"].iter().any(|field| {
            event
                .get(*field)
                .and_then(Value::as_str)
                .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
        })
    });
    let gate_filter_requested = query.gate.is_some()
        || !gate_records.is_empty()
            && (query.outcome.is_some()
                || query.reason.is_some() && !event_reason_matches
                || query.strategy.is_some());
    let gate_matches = if gate_filter_requested {
        gate_records.iter().any(|gate| {
            query.gate.as_ref().is_none_or(|wanted| {
                gate["gateId"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
            }) && query.strategy.as_ref().is_none_or(|wanted| {
                gate["strategyId"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
            }) && query.outcome.as_ref().is_none_or(|wanted| {
                gate["outcome"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
            }) && query.reason.as_ref().is_none_or(|wanted| {
                if gate_records.is_empty() {
                    event_reason_matches
                } else {
                    ["reasonCode", "reason"].iter().any(|field| {
                        gate.get(*field)
                            .and_then(Value::as_str)
                            .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
                    })
                }
            })
        })
    } else {
        true
    };
    let outcome_matches = query.outcome.as_ref().is_none_or(|wanted| {
        gate_records.is_empty()
            && event
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|value| value.eq_ignore_ascii_case(wanted))
    }) || query.outcome.is_some() && gate_matches;
    let strategy_matches = query.strategy.as_ref().is_none_or(|_| {
        if gate_records.is_empty() {
            event_strategy_matches
        } else {
            gate_matches
        }
    });
    let reason_matches = query
        .reason
        .as_ref()
        .is_none_or(|_| event_reason_matches || gate_matches);
    strategy_matches
        && text_matches(&query.symbol, &["symbol"])
        && gate_matches
        && outcome_matches
        && reason_matches
        && text_matches(
            &query.opportunity_id,
            &["opportunity_id", "canonical_opportunity_id"],
        )
        && text_matches(
            &query.decision_id,
            &["decision_id", "canonical_decision_id"],
        )
        && query.search.as_ref().is_none_or(|wanted| {
            [
                "decision_id",
                "canonical_decision_id",
                "opportunity_id",
                "canonical_opportunity_id",
            ]
            .iter()
            .any(|field| event.get(field).and_then(Value::as_str) == Some(wanted))
        })
}

fn load_auto_trader_execution_audits_by_decision_ids(
    database_path: &PathBuf,
    raw_ids: &str,
) -> anyhow::Result<Vec<serde_json::Value>> {
    const MAX_IDS: usize = 500;
    const MAX_ID_BYTES: usize = 512;
    const MAX_RESULTS: usize = 10_000;
    const MAX_RESULT_BYTES: usize = 64 * 1024 * 1024;
    const MAX_RESULT_ROW_BYTES: usize = 2 * 1024 * 1024;
    let ids = raw_ids
        .split(',')
        .filter(|id| !id.is_empty())
        .collect::<Vec<_>>();
    anyhow::ensure!(
        ids.len() <= MAX_IDS,
        "execution audit lookup exceeds {MAX_IDS} decision IDs"
    );
    anyhow::ensure!(
        ids.iter().all(|id| id.len() <= MAX_ID_BYTES),
        "execution audit decision ID exceeds {MAX_ID_BYTES} bytes"
    );
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if !database_path.exists() {
        return Ok(Vec::new());
    }
    let connection = open_auto_trader_audit_read_connection(database_path)?;
    let placeholders = std::iter::repeat_n("?", ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT payload_json FROM auto_trader_audit_events INDEXED BY auto_trader_audit_events_stage_time WHERE decision_id IN ({placeholders}) AND (stage IN ('entry','entry_fill','entry_status','dated_carry_entry','dated_carry_exit') OR stage LIKE 'exit%') ORDER BY timestamp_ms ASC LIMIT {}",
        MAX_RESULTS + 1
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(ids.iter()), |row| {
        row.get::<_, String>(0)
    })?;
    let mut payloads = Vec::new();
    let mut total_bytes = 0_usize;
    for row in rows {
        let payload = row?;
        anyhow::ensure!(
            payloads.len() < MAX_RESULTS,
            "execution audit lookup exceeds {MAX_RESULTS} records"
        );
        anyhow::ensure!(
            payload.len() <= MAX_RESULT_ROW_BYTES
                && total_bytes.saturating_add(payload.len()) <= MAX_RESULT_BYTES,
            "execution audit lookup exceeds its response byte budget"
        );
        total_bytes += payload.len();
        payloads.push(payload);
    }
    payloads
        .into_iter()
        .map(|row| Ok(serde_json::from_str(&row)?))
        .collect()
}

fn empty_auto_trader_funnel_snapshot(now: i64, selected_window: Option<&str>) -> serde_json::Value {
    const WINDOW_MS: [(&str, i64); 4] = [
        ("today", 0),
        ("1h", 3_600_000),
        ("24h", 86_400_000),
        ("7d", 604_800_000),
    ];
    let windows = WINDOW_MS
        .iter()
        .filter(|(name, _)| selected_window.map_or(true, |selected| selected == *name))
        .map(|(name, duration)| {
            let start = if *name == "today" {
                now.div_euclid(86_400_000) * 86_400_000
            } else {
                now.saturating_sub(*duration).max(0)
            };
            serde_json::json!({
                "window":name,"windowStartMs":start,"windowEndMs":now.max(0),
                "completeness":{"status":"unknown","missingOpportunityIdentityCount":null,"queueLossCount":null},
                "metrics":{"uniqueOpportunities":null,"evaluatedDecisions":null,"orderAttempts":null,"acceptedOrders":null,"actualFills":null,"partiallyFilledOrders":null,"strategyRejections":null,"orderRejections":null}
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({"schemaVersion":2,"source":"auto_trader.audit","asOfMs":now.max(0),"windows":windows})
}

struct TimedFunnelSnapshot {
    value: Value,
    sql_execution_us: u128,
    row_materialization_json_decode_us: u128,
}

fn funnel_stage_log(
    sql_execution_us: u128,
    row_materialization_json_decode_us: u128,
    response_json_serialization_us: u128,
) -> String {
    format!(
        "ui_read_stage route=autotrader.funnel stage=completed sql_execution_us={sql_execution_us} row_materialization_json_decode_us={row_materialization_json_decode_us} response_json_serialization_us={response_json_serialization_us}"
    )
}

fn load_auto_trader_funnel_snapshot(
    database_path: &PathBuf,
    selected_window: Option<&str>,
) -> anyhow::Result<serde_json::Value> {
    Ok(load_auto_trader_funnel_snapshot_timed(database_path, selected_window)?.value)
}

fn load_auto_trader_funnel_snapshot_timed(
    database_path: &PathBuf,
    selected_window: Option<&str>,
) -> anyhow::Result<TimedFunnelSnapshot> {
    use std::collections::BTreeSet;
    const WINDOW_MS: [(&str, i64); 4] = [
        ("today", 0),
        ("1h", 3_600_000),
        ("24h", 86_400_000),
        ("7d", 604_800_000),
    ];
    const MAX_EVENTS: usize = 250_000;
    const MAX_EVENT_PAYLOAD_BYTES: usize = 1024 * 1024;
    const MAX_WINDOW_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
    const QUEUE_WATERMARK_STAGE: &str = "decision_queue_loss_watermark";
    let now = unix_now_ms();
    if !database_path.exists() {
        return Ok(TimedFunnelSnapshot {
            value: empty_auto_trader_funnel_snapshot(now, selected_window),
            sql_execution_us: 0,
            row_materialization_json_decode_us: 0,
        });
    }
    let connection = open_auto_trader_audit_read_connection(database_path)?;
    let qepr_completed_candle_activity = load_qepr_completed_candle_activity(&connection, now)?;
    let audit_table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit_events')",
        [], |row| row.get(0)
    )?;
    if !audit_table_exists {
        anyhow::bail!("persisted AutoTrader audit source is not initialized");
    }
    let mut windows = Vec::new();
    let mut sql_execution_us = 0_u128;
    let mut row_materialization_json_decode_us = 0_u128;
    for (window_name, duration) in WINDOW_MS {
        if selected_window.is_some_and(|selected| selected != window_name) {
            continue;
        }
        let start = if window_name == "today" {
            now.div_euclid(86_400_000) * 86_400_000
        } else {
            now.saturating_sub(duration)
        };
        let sql_started = Instant::now();
        let mut statement = connection.prepare(
                "SELECT payload_json FROM auto_trader_audit_events INDEXED BY auto_trader_audit_events_time
             WHERE timestamp_ms>=?1 AND timestamp_ms<=?2
               AND stage IN (
                   'decision', 'strategy_rejection', 'order_attempt',
                   'order_rejection', 'execution_gate_rejection', 'entry',
                   'entry_fill', 'entry_status'
               ) OR (timestamp_ms>=?1 AND timestamp_ms<=?2 AND stage LIKE 'exit:%')
             ORDER BY timestamp_ms DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(
            rusqlite::params![start, now, (MAX_EVENTS + 1) as i64],
            |row| row.get::<_, String>(0),
        )?;
        let mut rows = rows;
        sql_execution_us = sql_execution_us.saturating_add(sql_started.elapsed().as_micros());
        let mut opportunities = BTreeSet::new();
        let mut decisions = BTreeSet::new();
        let mut attempts = BTreeSet::new();
        let mut accepted = BTreeSet::new();
        let mut fills = BTreeSet::new();
        let mut partial_orders = BTreeSet::new();
        let mut strategy_rejections = BTreeSet::new();
        let mut order_rejections = BTreeSet::new();
        let mut linked_source_events = BTreeSet::new();
        let mut linked_strategy_evaluations = BTreeSet::new();
        let mut linked_strategy_gate_blocks = BTreeSet::new();
        let mut linked_execution_preflight_blocks = BTreeSet::new();
        let mut linked_positions_opened = BTreeSet::new();
        let mut linked_positions_closed = BTreeSet::new();
        let mut missing_opportunity_identity = 0_u64;
        let mut missing_decision_identity = 0_u64;
        let mut missing_order_identity = 0_u64;
        let mut missing_fill_identity = 0_u64;
        let mut missing_rejection_identity = 0_u64;
        let mut missing_gate_evidence_events = 0_u64;
        let mut observed_gate_records = 0_u64;
        let mut gate_counts =
            std::collections::BTreeMap::<(String, String, String, String), [u64; 6]>::new();
        let mut event_bytes = 0_usize;
        let mut event_count = 0_usize;
        let mut capped = false;
        let materialize_started = Instant::now();
        loop {
            let row_started = Instant::now();
            let next_row = rows.next();
            sql_execution_us = sql_execution_us.saturating_add(row_started.elapsed().as_micros());
            let Some(raw) = next_row else {
                break;
            };
            let payload = raw?;
            if event_count >= MAX_EVENTS
                || payload.len() > MAX_EVENT_PAYLOAD_BYTES
                || event_bytes.saturating_add(payload.len()) > MAX_WINDOW_PAYLOAD_BYTES
            {
                capped = true;
                break;
            }
            event_count += 1;
            event_bytes += payload.len();
            let Ok(event) = serde_json::from_str::<serde_json::Value>(&payload) else {
                continue;
            };
            let stage = event["stage"].as_str().unwrap_or("");
            if matches!(stage, "decision" | "strategy_rejection") {
                let gates = event["canonical_gate_evaluations"].as_array();
                if gates.is_none_or(Vec::is_empty) {
                    missing_gate_evidence_events = missing_gate_evidence_events.saturating_add(1);
                } else if let Some(gates) = gates {
                    for gate in gates.iter().take(64) {
                        if gate["schemaVersion"].as_u64() != Some(1) {
                            continue;
                        }
                        let (
                            Some(gate_id),
                            Some(label),
                            Some(parent_stage),
                            Some(strategy),
                            Some(outcome),
                        ) = (
                            gate["gateId"].as_str(),
                            gate["gateLabel"].as_str(),
                            gate["parentStage"].as_str(),
                            gate["strategyId"].as_str(),
                            gate["outcome"].as_str(),
                        )
                        else {
                            continue;
                        };
                        if gate_id.len() > 96
                            || label.len() > 128
                            || parent_stage.len() > 64
                            || strategy.len() > 64
                        {
                            continue;
                        }
                        let slot = match outcome {
                            "passed" => 0,
                            "failed" => 1,
                            "deferred" => 2,
                            "skipped" => 3,
                            "not_applicable" => 4,
                            _ => continue,
                        };
                        let key = (
                            parent_stage.to_owned(),
                            strategy.to_owned(),
                            gate_id.to_owned(),
                            label.to_owned(),
                        );
                        if !gate_counts.contains_key(&key) && gate_counts.len() >= 512 {
                            continue;
                        }
                        let counts = gate_counts.entry(key).or_default();
                        counts[slot] = counts[slot].saturating_add(1);
                        counts[5] = counts[5].saturating_add(u64::from(
                            gate["terminal"].as_bool() == Some(true) && outcome == "failed",
                        ));
                        observed_gate_records = observed_gate_records.saturating_add(1);
                    }
                }
            }
            let decision_id = event["canonical_decision_id"].as_str().filter(|id| {
                event["canonical_decision_identity_version"].as_u64() == Some(1)
                    && id.starts_with("strategy-insight:v1:")
                    && !id.chars().any(char::is_control)
            });
            let opportunity = event["opportunity_id"].as_str().filter(|id| {
                event["opportunity_identity_version"].as_u64() == Some(1)
                    && id.starts_with("strategy-insight:v1:")
                    && !id.chars().any(char::is_control)
            });
            let strategy_id = event["strategy"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 64 && !id.chars().any(char::is_control));
            if let Some(id) = decision_id {
                if matches!(stage, "decision" | "strategy_rejection")
                    && let Some(strategy) = strategy_id
                {
                    linked_source_events.insert(id.to_owned());
                    linked_strategy_evaluations.insert((id.to_owned(), strategy.to_owned()));
                    if event["canonical_gate_evaluations"]
                        .as_array()
                        .is_some_and(|gates| {
                            gates.iter().any(|gate| {
                                gate["schemaVersion"].as_u64() == Some(1)
                                    && gate["strategyId"].as_str() == Some(strategy)
                                    && gate["outcome"].as_str() == Some("failed")
                                    && gate["terminal"].as_bool() == Some(true)
                            })
                        })
                    {
                        linked_strategy_gate_blocks.insert((id.to_owned(), strategy.to_owned()));
                    }
                }
                if stage == "execution_gate_rejection"
                    && let Some(strategy) = strategy_id
                {
                    linked_execution_preflight_blocks.insert((id.to_owned(), strategy.to_owned()));
                }
            }
            if stage == "entry"
                && event["filled_quantity"]
                    .as_f64()
                    .is_some_and(|filled| filled > 0.0)
                && let Some(trade_id) = event["trade_id"].as_str().filter(|id| !id.is_empty())
            {
                linked_positions_opened.insert(trade_id.to_owned());
            }
            if stage.starts_with("exit:")
                && event["trade_closed"].as_bool() == Some(true)
                && event["canonical_lifecycle_identity"]["schema_version"].as_u64() == Some(1)
                && let Some(trade_id) = event["canonical_lifecycle_identity"]["trade_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
            {
                linked_positions_closed.insert(trade_id.to_owned());
            }
            if matches!(stage, "decision" | "strategy_rejection" | "entry") {
                if let Some(id) = opportunity {
                    opportunities.insert(id.to_owned());
                } else {
                    missing_opportunity_identity += 1;
                }
            }
            if matches!(stage, "decision" | "strategy_rejection") {
                if let (Some(id), Some(strategy)) = (decision_id, event["strategy"].as_str()) {
                    // A strategy decision is the canonical decision paired with
                    // the strategy evaluated; multiple strategies may evaluate
                    // one opportunity without multiplying the opportunity.
                    decisions.insert((id.to_owned(), strategy.to_owned()));
                } else {
                    missing_decision_identity += 1;
                }
            }
            if stage == "strategy_rejection" {
                if let (Some(id), Some(strategy)) = (decision_id, event["strategy"].as_str()) {
                    strategy_rejections.insert((id.to_owned(), strategy.to_owned()));
                } else {
                    missing_rejection_identity += 1;
                }
            }
            if stage == "order_rejection"
                || (stage == "entry"
                    && matches!(event["status"].as_str(), Some("rejected" | "failed")))
            {
                if let Some(id) = event["client_order_id"]
                    .as_str()
                    .or_else(|| event["order_id"].as_str())
                {
                    order_rejections.insert(id.to_owned());
                } else {
                    missing_order_identity += 1;
                }
            }
            if stage == "order_attempt" {
                let order_id = event["client_order_id"]
                    .as_str()
                    .or_else(|| event["order_id"].as_str());
                if let Some(id) = order_id {
                    attempts.insert(id.to_owned());
                } else {
                    missing_order_identity += 1;
                }
            }
            if stage == "entry" {
                if let Some(id) = event["exchange_order_id"]
                    .as_str()
                    .filter(|_| !matches!(event["status"].as_str(), Some("rejected" | "failed")))
                {
                    accepted.insert(id.to_owned());
                } else if matches!(
                    event["status"].as_str(),
                    Some(
                        "accepted"
                            | "armed"
                            | "resting"
                            | "partially_filled"
                            | "partially_filled_closed"
                            | "filled"
                    )
                ) {
                    missing_order_identity += 1;
                }
                let order_id = event["exchange_order_id"]
                    .as_str()
                    .or_else(|| event["client_order_id"].as_str())
                    .or_else(|| event["order_id"].as_str());
                if matches!(
                    event["status"].as_str(),
                    Some("partially_filled" | "partially_filled_closed")
                ) || (event["filled_quantity"].as_f64().is_some_and(|q| q > 0.0)
                    && event["order_quantity"]
                        .as_f64()
                        .is_some_and(|q| q > event["filled_quantity"].as_f64().unwrap_or_default()))
                {
                    if let Some(id) = order_id {
                        partial_orders.insert(id.to_owned());
                    }
                }
                if let Some(records) = event["fill_ids"].as_array() {
                    for fill in records.iter().filter_map(serde_json::Value::as_str) {
                        fills.insert(fill.to_owned());
                    }
                } else if event["filled_quantity"].as_f64().is_some_and(|q| q > 0.0) {
                    missing_fill_identity += 1;
                }
            } else if matches!(stage, "entry_fill" | "entry_status") {
                let order_id = event["exchange_order_id"]
                    .as_str()
                    .or_else(|| event["execution_order_id"].as_str())
                    .or_else(|| event["order_id"].as_str())
                    .or_else(|| event["client_order_id"].as_str());
                if stage == "entry_fill" {
                    if let Some(fill_id) = event["fill_id"].as_str() {
                        fills.insert(fill_id.to_owned());
                    } else if let Some(records) = event["fill_ids"].as_array() {
                        for fill in records.iter().filter_map(serde_json::Value::as_str) {
                            fills.insert(fill.to_owned());
                        }
                    } else {
                        missing_fill_identity += 1;
                    }
                    if event["source_timestamp_ms"].as_u64().is_none() {
                        missing_fill_identity += 1;
                    }
                }
                if matches!(
                    event["status"].as_str(),
                    Some("partially_filled" | "partially_filled_closed")
                ) && let Some(id) = order_id
                {
                    partial_orders.insert(id.to_owned());
                }
            }
        }
        row_materialization_json_decode_us = row_materialization_json_decode_us
            .saturating_add(materialize_started.elapsed().as_micros());
        let watermark = connection.query_row(
            "SELECT timestamp_ms,payload_json FROM auto_trader_audit_events WHERE stage=?1 AND timestamp_ms<=?2 ORDER BY timestamp_ms DESC,event_key DESC LIMIT 1",
            rusqlite::params![QUEUE_WATERMARK_STAGE, now],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        ).optional()?.and_then(|(timestamp, raw)| serde_json::from_str::<serde_json::Value>(&raw).ok().map(|value| (timestamp, value)));
        let window_key = match window_name {
            "today" => None,
            "1h" => Some("one_hour"),
            "24h" => Some("twenty_four_hours"),
            _ => Some("seven_days"),
        };
        let watermark_fresh = watermark
            .as_ref()
            .is_some_and(|(timestamp, _)| now.saturating_sub(*timestamp) <= 15 * 60_000);
        let decision_queue_window = watermark
            .as_ref()
            .filter(|_| watermark_fresh)
            .and_then(|(_, value)| value.get("decision_audit_loss_watermark"))
            .and_then(|value| value.get(window_key?));
        let execution_queue_window = watermark
            .as_ref()
            .filter(|_| watermark_fresh)
            .and_then(|(_, value)| value.get("execution_audit_loss_watermark"))
            .and_then(|value| value.get(window_key?));
        let queue_window_loss = |value: Option<&serde_json::Value>| {
            Some(
                value?["dropped_events"]
                    .as_u64()?
                    .saturating_add(value?["coalesced_decisions"].as_u64()?),
            )
        };
        let queue_loss = match (
            queue_window_loss(decision_queue_window),
            queue_window_loss(execution_queue_window),
        ) {
            (Some(decision), Some(execution)) => Some(decision.saturating_add(execution)),
            _ => None,
        };
        let queue_complete = decision_queue_window.and_then(|value| value["complete"].as_bool())
            == Some(true)
            && execution_queue_window.and_then(|value| value["complete"].as_bool()) == Some(true);
        let coverage_complete = decision_queue_window
            .and_then(|value| value["coverage_start_ms"].as_u64())
            .is_some_and(|coverage| coverage <= start.max(0) as u64)
            && execution_queue_window
                .and_then(|value| value["coverage_start_ms"].as_u64())
                .is_some_and(|coverage| coverage <= start.max(0) as u64);
        let status = if queue_loss.is_some_and(|loss| loss > 0)
            || capped
            || missing_gate_evidence_events > 0
            || missing_opportunity_identity > 0
            || missing_decision_identity > 0
            || missing_order_identity > 0
            || missing_fill_identity > 0
            || missing_rejection_identity > 0
        {
            "partial"
        } else if queue_loss.is_some() && queue_complete && coverage_complete {
            "complete"
        } else {
            "unknown"
        };
        let observed_or_unknown = |count: usize| -> Option<usize> {
            if count > 0 || status == "complete" {
                Some(count)
            } else {
                None
            }
        };
        let gates = gate_counts.iter().map(|((parent_stage, strategy, gate_id, label), counts)| {
            serde_json::json!({
                "parentStage":parent_stage,"strategyId":strategy,"gateId":gate_id,"label":label,
                "evaluated":counts[..5].iter().sum::<u64>(),"passed":counts[0],"failed":counts[1],
                "deferred":counts[2],"skipped":counts[3],"notApplicable":counts[4],
                "firstTerminalRejections":counts[5],
            })
        }).collect::<Vec<_>>();
        windows.push(serde_json::json!({
            "window":window_name,"windowStartMs":start.max(0),"windowEndMs":now.max(0),
            "completeness":{
                "status":status,
                "missingOpportunityIdentityCount":missing_opportunity_identity,
                "missingDecisionIdentityCount":missing_decision_identity,
                "missingOrderIdentityCount":missing_order_identity,
                "missingFillIdentityCount":missing_fill_identity,
                "missingRejectionIdentityCount":missing_rejection_identity,
                "queueLossCount":queue_loss,
                "sourceRecordLimitReached":capped
            },
            "gateEvidence":{
                "records":gates,
                "observedRecordCount":observed_gate_records,
                "missingEvidenceEventCount":missing_gate_evidence_events,
                "coverage":if missing_gate_evidence_events>0 || capped {"partial"} else {"unknown"}
            },
            "linkedLifecycle":{
                "identity":"canonical_decision_id:v1 + strategy; trade_id:v1 for position lifecycle",
                "sourceSignalEvents":linked_source_events.len(),
                "strategyEvaluations":linked_strategy_evaluations.len(),
                "strategyGateBlockedEvaluations":linked_strategy_gate_blocks.len(),
                "executionPreflightBlockedEvaluations":linked_execution_preflight_blocks.len(),
                "positionsOpened":linked_positions_opened.len(),
                "positionsClosed":linked_positions_closed.len(),
                "blockerCountsMayOverlap":true
            },
            "metrics":{
                "uniqueOpportunities":observed_or_unknown(opportunities.len()),
                "evaluatedDecisions":if missing_decision_identity>0 && decisions.is_empty(){None}else{observed_or_unknown(decisions.len())},
                "orderAttempts":if missing_order_identity>0 && attempts.is_empty(){None}else{observed_or_unknown(attempts.len())},
                "acceptedOrders":observed_or_unknown(accepted.len()),
                "actualFills":if missing_fill_identity>0 && fills.is_empty(){None}else{observed_or_unknown(fills.len())},
                "partiallyFilledOrders":observed_or_unknown(partial_orders.len()),
                "strategyRejections":if missing_rejection_identity>0 && strategy_rejections.is_empty(){None}else{observed_or_unknown(strategy_rejections.len())},
                "orderRejections":if missing_order_identity>0 && order_rejections.is_empty(){None}else{observed_or_unknown(order_rejections.len())}
            }
        }));
    }
    Ok(TimedFunnelSnapshot {
        value: serde_json::json!({"schemaVersion":2,"source":"auto_trader.audit","asOfMs":now.max(0),"windows":windows,"qeprCompletedCandleActivity":qepr_completed_candle_activity}),
        sql_execution_us,
        row_materialization_json_decode_us,
    })
}

/// Return durable completed-candle evaluation history for enabled QEPR
/// entries, separately from AutoTrader audit populations. Observation rows
/// are not decision/order audit events and must never be counted as funnel
/// stages. The producer bounds retained history to 5,000 records.
fn load_qepr_completed_candle_activity(
    connection: &rusqlite::Connection,
    now_ms: i64,
) -> anyhow::Result<serde_json::Value> {
    let portfolio = match read_normalized_settings_field(connection, "active_portfolio_revision") {
        Ok(portfolio) => portfolio,
        Err(_) => {
            return Ok(serde_json::json!({
                "status":"unavailable",
                "source":"auto_trader.qepr_observation_records",
                "asOfMs":now_ms.max(0),
                "items":[],
                "reason":"active portfolio source exceeded or failed the Read Service read bound",
                "timeWindowCountsStatus":"unavailable"
            }));
        }
    };
    let observations = match read_normalized_settings_field(connection, "qepr_observation_records")
    {
        Ok(observations) => observations,
        Err(_) => {
            return Ok(serde_json::json!({
                "status":"unavailable",
                "source":"auto_trader.qepr_observation_records",
                "asOfMs":now_ms.max(0),
                "items":[],
                "reason":"QEPR observation history exceeded or failed the Read Service read bound",
                "timeWindowCountsStatus":"unavailable"
            }));
        }
    };
    let (Some(portfolio), Some(observations)) = (portfolio, observations) else {
        return Ok(serde_json::json!({
            "status":"unavailable",
            "source":"auto_trader.qepr_observation_records",
            "asOfMs":now_ms.max(0),
            "items":[],
            "reason":"active portfolio or persisted QEPR observation source is unavailable",
            "timeWindowCountsStatus":"unavailable"
        }));
    };
    let revision_id = portfolio["revisionId"].as_str();
    let Some(entries) = portfolio["entries"].as_object() else {
        return Ok(serde_json::json!({
            "status":"incomplete",
            "source":"auto_trader.qepr_observation_records",
            "asOfMs":now_ms.max(0),
            "items":[],
            "reason":"active portfolio entries are unavailable",
            "timeWindowCountsStatus":"unavailable"
        }));
    };
    let Some(records) = observations.as_object() else {
        return Ok(serde_json::json!({
            "status":"incomplete",
            "source":"auto_trader.qepr_observation_records",
            "activePortfolioRevisionId":revision_id,
            "asOfMs":now_ms.max(0),
            "items":[],
            "reason":"persisted QEPR observation records have an invalid shape",
            "timeWindowCountsStatus":"unavailable"
        }));
    };

    let mut items = Vec::new();
    for (candidate_id, entry) in entries {
        if entry["status"] != "enabled" {
            continue;
        }
        let Some(configuration_hash) = entry["configurationHash"].as_str() else {
            continue;
        };
        // A record is QEPR evidence only when its persisted identity exactly
        // matches the enabled portfolio entry; do not join by display name.
        let mut candidate_records = records
            .iter()
            .filter(|(_, record)| {
                record["candidateConfigurationIdentity"]["candidateId"] == candidate_id.as_str()
                    && record["candidateConfigurationIdentity"]["contentHash"] == configuration_hash
            })
            .collect::<Vec<_>>();
        candidate_records.sort_by(|(left_key, left), (right_key, right)| {
            left["evaluatedAtMs"]
                .as_u64()
                .cmp(&right["evaluatedAtMs"].as_u64())
                .then_with(|| left_key.cmp(right_key))
        });
        if candidate_records.is_empty() {
            items.push(serde_json::json!({
                "candidateId":candidate_id,
                "configurationHash":configuration_hash,
                "portfolioRevisionId":revision_id,
                "state":"no_completed_candle_record",
                "evaluatedAtMs":null
            }));
            continue;
        }
        for (key, record) in candidate_records {
            items.push(serde_json::json!({
                "candidateId":candidate_id,
                "configurationHash":configuration_hash,
                "portfolioRevisionId":revision_id,
                "state":"persisted_completed_candle_evaluation",
                "observationId":key,
                "symbol":record["symbol"],
                "timeframe":record["timeframe"],
                "evaluatedAtMs":record["evaluatedAtMs"],
                "signalCloseTimeMs":record["signalCloseTimeMs"],
                "sourceCandleIdentity":record["sourceCandleIdentity"],
                "entryConditionsMet":record["entryConditionsMet"],
                "regimeConditionsMet":record["regimeConditionsMet"],
                "eligible":record["eligible"],
                "gateEvidence":record["gateEvidence"]
            }));
        }
    }
    items.sort_by(|left, right| {
        left["candidateId"]
            .as_str()
            .cmp(&right["candidateId"].as_str())
            .then_with(|| left["symbol"].as_str().cmp(&right["symbol"].as_str()))
            .then_with(|| left["timeframe"].as_str().cmp(&right["timeframe"].as_str()))
    });
    Ok(serde_json::json!({
        "status":"available",
        "source":"auto_trader.qepr_observation_records",
        "activePortfolioRevisionId":revision_id,
        "asOfMs":now_ms.max(0),
        "workerPollIntervalMs":60_000,
        "timeWindowCountsStatus":"bounded_retained_evaluation_history",
        "retention":"latest_5000_completed_candle_evaluations",
        "retentionLimit":5000,
        "retentionLimitReached":records.len() >= 5000,
        "sourceFetchTimestampRetained":false,
        "freshnessValidation":"Insights/FeedHandlers freshness and completed-candle validation occurred at evaluation; fetched_at is not persisted in this record",
        "items":items
    }))
}
