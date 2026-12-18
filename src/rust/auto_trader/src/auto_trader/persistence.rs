use anyhow::Context;
use rusqlite::OptionalExtension;
const NORMALIZED_SETTINGS_FORMAT_VERSION: i64 = 1;

fn settings_path() -> PathBuf {
    let base = base_settings_path();
    let Some(marker_path) = std::env::var_os("PAPER_ACCOUNT_EPOCH_FILE") else {
        return base;
    };
    paper_account_epoch::state_path_for_marker(&base, &PathBuf::from(marker_path))
        .expect("paper account epoch marker must be valid; refusing legacy-state fallback")
        .0
}

fn base_settings_path() -> PathBuf {
    std::env::var_os("AUTO_TRADER_STATE_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("auto_trader_state.json"))
}

fn load_settings_for_active_paper_epoch(
    base_path: &PathBuf,
    active_path: &PathBuf,
) -> anyhow::Result<Option<Settings>> {
    if let Some(marker_path) = std::env::var_os("PAPER_ACCOUNT_EPOCH_FILE") {
        let (_, marker) = paper_account_epoch::state_path_for_marker(
            base_path,
            &PathBuf::from(marker_path),
        )?;
        if let Some(marker) = marker {
            let configured_cash = std::env::var("PAPER_ACCOUNT_INITIAL_CASH")?
                .parse::<f64>()?;
            marker.validate_configured_balance(configured_cash)?;
        }
    }
    let active_database = settings_database_path(active_path);
    if active_database.exists() || active_path.exists() {
        return read_settings_database(&active_database)
            .map_err(|error| anyhow::anyhow!("read active AutoTrader epoch: {error}"));
    }
    let Some(marker_path) = std::env::var_os("PAPER_ACCOUNT_EPOCH_FILE") else {
        return read_settings_database(&active_database)
            .map_err(|error| anyhow::anyhow!("read AutoTrader Settings: {error}"));
    };
    let (_, Some(epoch)) = paper_account_epoch::state_path_for_marker(
        base_path,
        &PathBuf::from(marker_path),
    )? else {
        return read_settings_database(&active_database)
            .map_err(|error| anyhow::anyhow!("read AutoTrader Settings: {error}"));
    };
    let configured_cash = std::env::var("PAPER_ACCOUNT_INITIAL_CASH")?
        .parse::<f64>()?;
    epoch.validate_configured_balance(configured_cash)?;
    let previous = paper_account_epoch::prior_state_path(base_path, &epoch)?
        .context("active paper account epoch has no previous state path")?;
    let previous_database = settings_database_path(&previous);
    let mut settings = read_settings_database(&previous_database)
        .map_err(|error| anyhow::anyhow!("read previous AutoTrader Settings: {error}"))?
        .context("previous AutoTrader Settings snapshot is missing; refusing to initialize an epoch without preserving configuration")?;
    settings.start_new_paper_account_epoch(&epoch);
    persist_settings_snapshot(&active_database, &settings)
        .map_err(|(_, error)| anyhow::anyhow!("persist new AutoTrader epoch: {error}"))?;
    Ok(Some(settings))
}

fn persist_settings(path: &PathBuf, settings: &Settings) -> Result<(), (StatusCode, String)> {
    persist_settings_snapshot(path, settings)
}

#[derive(Clone, Copy, Debug, Default)]
struct SettingsSnapshotPersistenceMetrics {
    field_serialization_bytes: usize,
    field_write_bytes: usize,
    prune_ms: f64,
    pruned_intents: usize,
    transaction_ms: f64,
}

fn record_settings_snapshot_metrics(
    timings: &std::sync::Mutex<BTreeMap<String, Vec<f64>>>,
    metrics: SettingsSnapshotPersistenceMetrics,
) {
    record_settings_persist_sample(
        timings,
        "settings_snapshot_field_serialization_bytes",
        metrics.field_serialization_bytes as f64,
    );
    record_settings_persist_sample(
        timings,
        "settings_snapshot_normalized_field_write_bytes",
        metrics.field_write_bytes as f64,
    );
    record_settings_persist_sample(
        timings,
        "settings_snapshot_pruned_intents",
        metrics.pruned_intents as f64,
    );
    record_settings_persist_sample(timings, "settings_snapshot_prune", metrics.prune_ms);
    record_settings_persist_sample(
        timings,
        "settings_snapshot_transaction",
        metrics.transaction_ms,
    );
}

fn persist_settings_snapshot(
    path: &PathBuf,
    settings: &Settings,
) -> Result<(), (StatusCode, String)> {
    persist_settings_snapshot_with_metrics(path, settings).map(|_| ())
}

fn strip_legacy_historical_paths(value: &mut serde_json::Value) {
    const RETIRED_FIELDS: &[&str] = &[
        "price_path",
        "pre_exit_price_path",
        "quote_path",
        "price_path_evidence",
        "pre_exit_price_path_evidence",
        "price_path_total_samples",
        "price_path_truncated",
        "price_path_memory_window_truncated",
        "price_path_finalized",
        "price_path_epoch",
        "price_path_threshold_crossings",
        "path_samples",
        "quote_samples",
        "price_samples",
        "historical_quote_samples",
        "post_exit_price_path_samples",
        "compact_price_path",
        "compact_quote_path",
        "historical_quote_points",
        "history_path_compacted",
        "pre_exit_path_original_count",
        "post_exit_path_original_count",
    ];
    match value {
        serde_json::Value::Object(object) => {
            if object.contains_key("event_id")
                && object.contains_key("exit_timestamp_ms")
                && object.contains_key("observe_at_ms")
            {
                for field in [
                    "next_sample_at_ms",
                    "elapsed_observation_ms",
                    "target_horizon_ms",
                    "collection_progress_percent",
                    "collection_status",
                    "extended_excursion",
                    "restart_interrupted",
                ] {
                    object.remove(field);
                }
            }
            if object.contains_key("quote_path_evidence") {
                object.insert(
                    "quote_path_evidence".into(),
                    serde_json::json!({
                        "schema_version":1,
                        "status":"unavailable",
                        "reason":"historical_quote_path_retired"
                    }),
                );
            }
            for field in RETIRED_FIELDS {
                object.remove(*field);
            }
            for child in object.values_mut() {
                strip_legacy_historical_paths(child);
            }
        }
        serde_json::Value::Array(array) => {
            for child in array {
                strip_legacy_historical_paths(child);
            }
        }
        _ => {}
    }
}

fn persist_normalized_settings_fields(
    transaction: &rusqlite::Transaction<'_>,
    object: &serde_json::Map<String, serde_json::Value>,
    committed: Option<&std::collections::HashMap<String, [u8; 32]>>,
) -> Result<(std::collections::HashMap<String, [u8; 32]>, usize, usize), (StatusCode, String)> {
    let mut digests = std::collections::HashMap::with_capacity(object.len());
    let mut field_serialization_bytes = 0usize;
    let mut field_write_bytes = 0usize;
    for (field, value) in object {
        // Hash unchanged fields as a stream. Building a String for every field
        // duplicates the entire settings payload on each durable snapshot even
        // though only a small subset of those bytes are written to SQLite.
        let mut hasher = SettingsFieldHasher::default();
        serde_json::to_writer(&mut hasher, value).map_err(settings_persistence_error)?;
        field_serialization_bytes = field_serialization_bytes.saturating_add(hasher.bytes_written);
        let digest: [u8; 32] = hasher.finish();
        if committed.and_then(|snapshot| snapshot.get(field)) != Some(&digest) {
            // Materialize JSON only for fields whose durable value changed.
            let serialized = serde_json::to_string(value).map_err(settings_persistence_error)?;
            field_write_bytes = field_write_bytes.saturating_add(serialized.len());
            let table = format!("setting_{field}");
            transaction
                .execute_batch(&format!(
                    "CREATE TABLE IF NOT EXISTS {table} (id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);"
                ))
                .map_err(settings_persistence_error)?;
            transaction
                .execute(
                    &format!("INSERT INTO {table}(id,value) VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET value=excluded.value"),
                    [serialized],
                )
                .map_err(settings_persistence_error)?;
        }
        digests.insert(field.clone(), digest);
    }
    transaction
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS auto_trader_settings_layout (
                id INTEGER PRIMARY KEY CHECK(id=1), format_version INTEGER NOT NULL
             );",
        )
        .map_err(settings_persistence_error)?;
    transaction
        .execute(
            "INSERT INTO auto_trader_settings_layout(id,format_version) VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET format_version=excluded.format_version",
            [NORMALIZED_SETTINGS_FORMAT_VERSION],
        )
        .map_err(settings_persistence_error)?;
    Ok((digests, field_serialization_bytes, field_write_bytes))
}

#[derive(Default)]
struct SettingsFieldHasher {
    hasher: sha2::Sha256,
    bytes_written: usize,
}

impl SettingsFieldHasher {
    fn finish(self) -> [u8; 32] {
        use sha2::Digest;
        self.hasher.finalize().into()
    }
}

impl std::io::Write for SettingsFieldHasher {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        self.hasher.update(bytes);
        self.bytes_written = self.bytes_written.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn sqlite_write_guard() -> std::sync::MutexGuard<'static, ()> {
    static SQLITE_WRITE_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
        std::sync::OnceLock::new();
    SQLITE_WRITE_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

/// Snapshot persistence is serialized, so this cache can safely retain a
/// content digest per field and database. Keeping hashes rather than cloned
/// JSON values avoids retaining another full Settings tree in memory.
fn committed_settings_snapshots() -> &'static std::sync::Mutex<
    std::collections::HashMap<PathBuf, std::collections::HashMap<String, [u8; 32]>>,
> {
    static SNAPSHOTS: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<PathBuf, std::collections::HashMap<String, [u8; 32]>>,
        >,
    > = std::sync::OnceLock::new();
    SNAPSHOTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn settings_database_path(json_path: &PathBuf) -> PathBuf {
    json_path.with_extension("sqlite")
}


const AUTO_TRADER_AUDIT_RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1_000;
const AUTO_TRADER_AUDIT_MAX_ROWS: i64 = 1_000_000;

fn compact_auto_trader_audit_event(event: &serde_json::Value) -> anyhow::Result<(String, String, i64, String, String)> {
    let decision_id = event.get("decision_id").and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("audit event missing decision_id"))?;
    let stage = event.get("stage").and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("audit event missing stage"))?;
    let timestamp_ms = event.get("timestamp").and_then(serde_json::Value::as_i64)
        .or_else(|| event.get("timestamp").and_then(serde_json::Value::as_u64).map(|v| v as i64))
        .ok_or_else(|| anyhow::anyhow!("audit event missing timestamp"))?;
    let symbol = event.get("symbol").and_then(serde_json::Value::as_str).unwrap_or("");
    // Persist decision provenance and operational evidence, not the full repeated
    // live-feature vector. Execution fields are retained when present.
    const KEEP: &[&str] = &[
        "record_schema_version", "event_id", "decision_id", "canonical_decision_id", "canonical_decision_identity_version", "source_event_id", "stage", "timestamp",
        "signal_timestamp", "symbol", "direction", "strategy", "status", "reason",
        "reason_code", "rejection_phase", "decision", "decision_source", "score", "strength",
        "signal_strategy_candidate", "news_attribution", "learning_profile_id",
        "learning_profile_version", "profile_id", "profile_version", "source_profile_id",
        "source_profile_version", "source", "opportunity_id", "opportunity_identity_version", "episode_id", "trade_id",
        "execution_mode", "entry_policy", "order_id", "client_order_id", "execution_order_id", "exchange_order_id", "fill_id",
        "fills", "fill_ids", "quantity", "price", "fee", "fees", "commission", "fee_currency",
        "realized_pnl", "realized_pnl_usd", "realized_net_pnl", "net_pnl",
        "net_return_percent", "pnl", "market_regime", "market_context",
        "exploratory", "stop_loss_percent", "take_profit_percent",
        "queue_loss_watermark", "decision_audit_loss_watermark", "execution_audit_loss_watermark", "dropped_events", "coalesced_decisions",
        "source_window_start_ms", "source_window_end_ms", "source_window_complete",
        "source_window_history_truncated_through_ms", "retained_loss_history_capacity",
        "retained_loss_history_truncated_through_ms", "source_timestamp_ms",
        "observed_at_ms", "reason_class", "rejection_stage", "position_id",
    ];
    let mut compact = serde_json::Map::new();
    for key in KEEP {
        if let Some(value) = event.get(*key) { compact.insert((*key).to_owned(), value.clone()); }
    }
    // Funnel identity is sourced from the Strategy event, not inferred from a
    // symbol/time bucket. Retain only that versioned identity tuple rather than
    // persisting the repeated strategy decision / feature payload.
    if let Some(decision) = event.get("strategy_decision") {
        for (source, target) in [
            ("live_worker_event_id", "opportunity_id"),
            ("live_worker_event_identity_version", "opportunity_identity_version"),
        ] {
            if let Some(value) = decision.get(source) {
                compact.insert(target.to_owned(), value.clone());
            }
        }
    }
    if let Some(response) = event.get("execution_response") {
        let exchange_order_id = response.get("order").and_then(|order| order.get("id"))
            .or_else(|| response.get("id")).and_then(serde_json::Value::as_str);
        let client_order_id = response.get("order").and_then(|order| order.get("client_order_id"))
            .or_else(|| response.get("client_order_id")).and_then(serde_json::Value::as_str);
        if let Some(id) = exchange_order_id {
            compact.insert("exchange_order_id".into(), serde_json::json!(id));
        }
        if let Some(id) = client_order_id {
            compact.insert("client_order_id".into(), serde_json::json!(id));
        }
        if let Some(raw_fills) = response.get("fill_evidence").and_then(serde_json::Value::as_array) {
            let fill_ids = raw_fills.iter().filter_map(|fill| {
                fill.get("fill_id").or_else(|| fill.get("id")).and_then(serde_json::Value::as_str)
            }).collect::<Vec<_>>();
            if !fill_ids.is_empty() {
                compact.insert("fill_ids".into(), serde_json::json!(fill_ids));
            }
        }
    }
    let event_leaf = event.get("event_id").and_then(serde_json::Value::as_str)
        .or_else(|| event.get("fill_id").and_then(serde_json::Value::as_str))
        .or_else(|| event.get("order_id").and_then(serde_json::Value::as_str))
        .or_else(|| event.get("client_order_id").and_then(serde_json::Value::as_str))
        .unwrap_or("");
    let event_key = event.get("event_id").and_then(serde_json::Value::as_str)
        .filter(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{decision_id}|{stage}|{timestamp_ms}|{event_leaf}"));
    Ok((event_key, stage.to_owned(), timestamp_ms, symbol.to_owned(), serde_json::to_string(&compact)?))
}

fn persist_auto_trader_audit_batch(database_path: &PathBuf, events: &[serde_json::Value]) -> anyhow::Result<()> {
    if events.is_empty() { return Ok(()); }
    anyhow::ensure!(events.len() <= 128, "audit batch exceeds 128 events");
    // Audit batches and settings snapshots share the AutoTrader SQLite file.
    // Serialize all in-process writers so snapshots cannot contend with the
    // audit transaction and turn durable event acknowledgement into lock errors.
    let _sqlite_write_guard = sqlite_write_guard();
    let mut connection = rusqlite::Connection::open(database_path)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS auto_trader_audit_events (
            event_key TEXT PRIMARY KEY, decision_id TEXT NOT NULL, stage TEXT NOT NULL,
            timestamp_ms INTEGER NOT NULL, symbol TEXT NOT NULL, payload_json TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS auto_trader_audit_events_time ON auto_trader_audit_events(timestamp_ms DESC);
         CREATE INDEX IF NOT EXISTS auto_trader_audit_events_stage_time ON auto_trader_audit_events(stage, timestamp_ms DESC);
         "
    )?;
    let tx = connection.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO auto_trader_audit_events(event_key,decision_id,stage,timestamp_ms,symbol,payload_json)
             VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(event_key) DO UPDATE SET payload_json=excluded.payload_json"
        )?;
        for event in events {
            let (key, stage, timestamp, symbol, payload) = compact_auto_trader_audit_event(event)?;
            let decision_id = event["decision_id"].as_str().unwrap();
            stmt.execute(rusqlite::params![key, decision_id, stage, timestamp, symbol, payload])?;
        }
    }
    let now_ms = crate::auto_trader::current_time_ms() as i64;
    tx.execute("DELETE FROM auto_trader_audit_events WHERE timestamp_ms < ?1", [now_ms.saturating_sub(AUTO_TRADER_AUDIT_RETENTION_MS)])?;
    tx.execute(
        "DELETE FROM auto_trader_audit_events WHERE event_key IN (
            SELECT event_key FROM auto_trader_audit_events ORDER BY timestamp_ms DESC LIMIT -1 OFFSET ?1
         )", [AUTO_TRADER_AUDIT_MAX_ROWS]
    )?;
    tx.commit()?;
    Ok(())
}

fn load_auto_trader_audit_page(
    database_path: &PathBuf,
    stage: Option<&str>,
    since_ms: Option<i64>,
    before_rowid: Option<i64>,
    execution_only: bool,
    limit: usize,
) -> anyhow::Result<serde_json::Value> {
    let connection = rusqlite::Connection::open(database_path)?;
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit_events')",
        [], |row| row.get(0)
    )?;
    if !exists { return Ok(serde_json::json!({"items": [], "nextCursor": null})); }
    let limit = limit.clamp(1, 10_000);
    let mut statement = connection.prepare(
        "SELECT rowid,payload_json FROM auto_trader_audit_events
         WHERE (?1 IS NULL OR stage=?1) AND (?2 IS NULL OR timestamp_ms>=?2)
           AND (?3 IS NULL OR rowid<?3)
           AND (?4=0 OR stage IN ('entry','entry_fill','entry_status','dated_carry_entry','dated_carry_exit') OR stage LIKE 'exit%')
         ORDER BY timestamp_ms DESC,rowid DESC LIMIT ?5"
    )?;
    let rows = statement.query_map(
        rusqlite::params![stage, since_ms, before_rowid, execution_only as i64, (limit + 1) as i64],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    )?.collect::<rusqlite::Result<Vec<_>>>()?;
    let has_more = rows.len() > limit;
    let mut rows = rows;
    rows.truncate(limit);
    let next_cursor = has_more.then(|| rows.last().map(|(rowid, _)| *rowid)).flatten();
    let mut items = rows.into_iter().map(|(_, json)| serde_json::from_str(&json)).collect::<Result<Vec<serde_json::Value>, _>>()?;
    items.reverse();
    Ok(serde_json::json!({"items": items, "nextCursor": next_cursor}))
}

fn load_auto_trader_execution_audits_by_decision_ids(
    database_path: &PathBuf,
    raw_ids: &str,
) -> anyhow::Result<Vec<serde_json::Value>> {
    const MAX_IDS: usize = 500;
    const MAX_ID_BYTES: usize = 512;
    let ids = raw_ids.split(',').filter(|id| !id.is_empty()).collect::<Vec<_>>();
    anyhow::ensure!(ids.len() <= MAX_IDS, "execution audit lookup exceeds {MAX_IDS} decision IDs");
    anyhow::ensure!(ids.iter().all(|id| id.len() <= MAX_ID_BYTES), "execution audit decision ID exceeds {MAX_ID_BYTES} bytes");
    if ids.is_empty() { return Ok(Vec::new()); }
    let connection = rusqlite::Connection::open(database_path)?;
    let placeholders = std::iter::repeat_n("?", ids.len()).collect::<Vec<_>>().join(",");
    let sql = format!("SELECT payload_json FROM auto_trader_audit_events WHERE decision_id IN ({placeholders}) AND (stage IN ('entry','entry_fill','entry_status','dated_carry_entry','dated_carry_exit') OR stage LIKE 'exit%') ORDER BY timestamp_ms ASC");
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(ids.iter()), |row| row.get::<_, String>(0))?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

fn load_auto_trader_audit_events(
    database_path: &PathBuf,
    stage: Option<&str>,
    since_ms: Option<i64>,
    limit: usize,
) -> anyhow::Result<Vec<serde_json::Value>> {
    let connection = rusqlite::Connection::open(database_path)?;
    let schema_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit_events')",
        [], |row| row.get(0)
    )?;
    if !schema_exists { return Ok(Vec::new()); }
    let mut statement = connection.prepare(
        "SELECT payload_json FROM auto_trader_audit_events
         WHERE (?1 IS NULL OR stage=?1) AND (?2 IS NULL OR timestamp_ms>=?2)
         ORDER BY timestamp_ms DESC LIMIT ?3"
    )?;
    let rows = statement.query_map(rusqlite::params![stage, since_ms, limit.clamp(1, 10_000) as i64], |row| row.get::<_, String>(0))?;
    rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
}

fn load_auto_trader_funnel_snapshot(database_path: &PathBuf) -> anyhow::Result<serde_json::Value> {
    use std::collections::BTreeSet;
    const WINDOW_MS: [(&str, i64); 3] = [("1h", 3_600_000), ("24h", 86_400_000), ("7d", 604_800_000)];
    const MAX_EVENTS: usize = 250_000;
    const QUEUE_WATERMARK_STAGE: &str = "decision_queue_loss_watermark";
    let now = crate::auto_trader::current_time_ms().min(i64::MAX as u64) as i64;
    let connection = rusqlite::Connection::open(database_path)?;
    let audit_table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit_events')",
        [], |row| row.get(0)
    )?;
    if !audit_table_exists {
        let windows = WINDOW_MS.iter().map(|(name, duration)| serde_json::json!({
            "window":name,"windowStartMs":now.saturating_sub(*duration).max(0),"windowEndMs":now.max(0),
            "completeness":{"status":"unknown","missingOpportunityIdentityCount":null,"queueLossCount":null},
            "metrics":{"uniqueOpportunities":null,"evaluatedDecisions":null,"orderAttempts":null,"acceptedOrders":null,"actualFills":null,"partiallyFilledOrders":null,"strategyRejections":null,"orderRejections":null}
        })).collect::<Vec<_>>();
        return Ok(serde_json::json!({"schemaVersion":2,"source":"auto_trader.audit","asOfMs":now.max(0),"windows":windows}));
    }
    let mut windows = Vec::new();
    for (window_name, duration) in WINDOW_MS {
        let start = now.saturating_sub(duration);
        let raw = connection.prepare(
            "SELECT payload_json FROM auto_trader_audit_events
             WHERE timestamp_ms>=?1 AND timestamp_ms<=?2
               AND stage IN (
                   'decision', 'strategy_rejection', 'order_attempt',
                   'order_rejection', 'entry', 'entry_fill', 'entry_status'
               )
             ORDER BY timestamp_ms,event_key LIMIT ?3"
        )?.query_map(rusqlite::params![start, now, (MAX_EVENTS + 1) as i64], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let capped = raw.len() > MAX_EVENTS;
        let events = raw.iter().take(MAX_EVENTS).filter_map(|payload| {
            serde_json::from_str::<serde_json::Value>(payload).ok()
        }).collect::<Vec<_>>();
        let mut opportunities = BTreeSet::new();
        let mut decisions = BTreeSet::new();
        let mut attempts = BTreeSet::new();
        let mut accepted = BTreeSet::new();
        let mut fills = BTreeSet::new();
        let mut partial_orders = BTreeSet::new();
        let mut strategy_rejections = BTreeSet::new();
        let mut order_rejections = BTreeSet::new();
        let mut missing_opportunity_identity = 0_u64;
        let mut missing_decision_identity = 0_u64;
        let mut missing_order_identity = 0_u64;
        let mut missing_fill_identity = 0_u64;
        let mut missing_rejection_identity = 0_u64;
        for event in &events {
            let stage = event["stage"].as_str().unwrap_or("");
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
            if matches!(stage, "decision" | "strategy_rejection" | "entry") {
                if let Some(id) = opportunity { opportunities.insert(id.to_owned()); }
                else { missing_opportunity_identity += 1; }
            }
            if matches!(stage, "decision" | "strategy_rejection") {
                if let (Some(id), Some(strategy)) = (decision_id, event["strategy"].as_str()) {
                    // A strategy decision is the canonical decision paired with
                    // the strategy evaluated; multiple strategies may evaluate
                    // one opportunity without multiplying the opportunity.
                    decisions.insert((id.to_owned(), strategy.to_owned()));
                } else { missing_decision_identity += 1; }
            }
            if stage == "strategy_rejection" {
                if let (Some(id), Some(strategy)) = (decision_id, event["strategy"].as_str()) {
                    strategy_rejections.insert((id.to_owned(), strategy.to_owned()));
                } else {
                    missing_rejection_identity += 1;
                }
            }
            if stage == "order_rejection" || (stage == "entry" && matches!(event["status"].as_str(), Some("rejected" | "failed"))) {
                if let Some(id) = event["client_order_id"].as_str().or_else(|| event["order_id"].as_str()) {
                    order_rejections.insert(id.to_owned());
                } else {
                    missing_order_identity += 1;
                }
            }
            if stage == "order_attempt" {
                let order_id = event["client_order_id"].as_str().or_else(|| event["order_id"].as_str());
                if let Some(id) = order_id {
                    attempts.insert(id.to_owned());
                } else { missing_order_identity += 1; }
            }
            if stage == "entry" {
                if let Some(id) = event["exchange_order_id"].as_str().filter(|_| !matches!(event["status"].as_str(), Some("rejected" | "failed"))) {
                    accepted.insert(id.to_owned());
                } else if matches!(event["status"].as_str(), Some("accepted" | "armed" | "resting" | "partially_filled" | "partially_filled_closed" | "filled")) {
                    missing_order_identity += 1;
                }
                let order_id = event["exchange_order_id"].as_str().or_else(|| event["client_order_id"].as_str()).or_else(|| event["order_id"].as_str());
                if matches!(event["status"].as_str(), Some("partially_filled" | "partially_filled_closed"))
                    || (event["filled_quantity"].as_f64().is_some_and(|q| q > 0.0)
                        && event["order_quantity"].as_f64().is_some_and(|q| q > event["filled_quantity"].as_f64().unwrap_or_default())) {
                    if let Some(id) = order_id { partial_orders.insert(id.to_owned()); }
                }
                if let Some(records) = event["fill_ids"].as_array() {
                    for fill in records.iter().filter_map(serde_json::Value::as_str) { fills.insert(fill.to_owned()); }
                } else if event["filled_quantity"].as_f64().is_some_and(|q| q > 0.0) { missing_fill_identity += 1; }
            } else if matches!(stage, "entry_fill" | "entry_status") {
                let order_id = event["exchange_order_id"].as_str().or_else(|| event["execution_order_id"].as_str()).or_else(|| event["order_id"].as_str()).or_else(|| event["client_order_id"].as_str());
                if stage == "entry_fill" {
                    if let Some(fill_id) = event["fill_id"].as_str() {
                        fills.insert(fill_id.to_owned());
                    } else if let Some(records) = event["fill_ids"].as_array() {
                        for fill in records.iter().filter_map(serde_json::Value::as_str) { fills.insert(fill.to_owned()); }
                    } else {
                        missing_fill_identity += 1;
                    }
                    if event["source_timestamp_ms"].as_u64().is_none() {
                        missing_fill_identity += 1;
                    }
                }
                if matches!(event["status"].as_str(), Some("partially_filled" | "partially_filled_closed"))
                    && let Some(id) = order_id {
                    partial_orders.insert(id.to_owned());
                }
            }
        }
        let watermark = connection.query_row(
            "SELECT timestamp_ms,payload_json FROM auto_trader_audit_events WHERE stage=?1 AND timestamp_ms<=?2 ORDER BY timestamp_ms DESC,event_key DESC LIMIT 1",
            rusqlite::params![QUEUE_WATERMARK_STAGE, now],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        ).optional()?.and_then(|(timestamp, raw)| serde_json::from_str::<serde_json::Value>(&raw).ok().map(|value| (timestamp, value)));
        let window_key = match window_name { "1h" => "one_hour", "24h" => "twenty_four_hours", _ => "seven_days" };
        let watermark_fresh = watermark.as_ref().is_some_and(|(timestamp, _)| now.saturating_sub(*timestamp) <= 15 * 60_000);
        let decision_queue_window = watermark.as_ref().filter(|_| watermark_fresh)
            .and_then(|(_, value)| value.get("decision_audit_loss_watermark"))
            .and_then(|value| value.get(window_key));
        let execution_queue_window = watermark.as_ref().filter(|_| watermark_fresh)
            .and_then(|(_, value)| value.get("execution_audit_loss_watermark"))
            .and_then(|value| value.get(window_key));
        let queue_window_loss = |value: Option<&serde_json::Value>| {
            Some(value?["dropped_events"].as_u64()?.saturating_add(value?["coalesced_decisions"].as_u64()?))
        };
        let queue_loss = match (queue_window_loss(decision_queue_window), queue_window_loss(execution_queue_window)) {
            (Some(decision), Some(execution)) => Some(decision.saturating_add(execution)),
            _ => None,
        };
        let queue_complete = decision_queue_window.and_then(|value| value["complete"].as_bool()) == Some(true)
            && execution_queue_window.and_then(|value| value["complete"].as_bool()) == Some(true);
        let coverage_complete = decision_queue_window.and_then(|value| value["coverage_start_ms"].as_u64())
            .is_some_and(|coverage| coverage <= start.max(0) as u64)
            && execution_queue_window.and_then(|value| value["coverage_start_ms"].as_u64())
                .is_some_and(|coverage| coverage <= start.max(0) as u64);
        let status = if queue_loss.is_some_and(|loss| loss > 0) || capped || missing_opportunity_identity > 0 || missing_decision_identity > 0 || missing_order_identity > 0 || missing_fill_identity > 0 || missing_rejection_identity > 0 {
            "partial"
        } else if queue_loss.is_some() && queue_complete && coverage_complete {
            "complete"
        } else { "unknown" };
        let observed_or_unknown = |count: usize| -> Option<usize> {
            if count > 0 || status == "complete" { Some(count) } else { None }
        };
        windows.push(serde_json::json!({
            "window":window_name,"windowStartMs":start.max(0),"windowEndMs":now.max(0),
            "completeness":{"status":status,"missingOpportunityIdentityCount":missing_opportunity_identity,"queueLossCount":queue_loss},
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
    Ok(serde_json::json!({"schemaVersion":2,"source":"auto_trader.audit","asOfMs":now.max(0),"windows":windows}))
}

fn ensure_dated_carry_schema(connection: &rusqlite::Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS dated_carry_settings (
            id INTEGER PRIMARY KEY CHECK (id = 1), enabled INTEGER NOT NULL,
            max_spot_notional_usdt REAL NOT NULL, checked_at_ms INTEGER NOT NULL,
            last_error TEXT
         );
         CREATE TABLE IF NOT EXISTS dated_carry_candidates (
            future_symbol TEXT PRIMARY KEY, spot_symbol TEXT NOT NULL, expiry_ms INTEGER NOT NULL,
            days_to_expiry REAL NOT NULL, quantity REAL NOT NULL, spot_ask REAL NOT NULL,
            future_bid REAL NOT NULL, spot_bid REAL NOT NULL, future_ask REAL NOT NULL,
            basis_percent REAL NOT NULL, net_after_budget_percent REAL NOT NULL,
            eligible INTEGER NOT NULL, reason TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS dated_carry_positions (
            id INTEGER PRIMARY KEY AUTOINCREMENT, future_symbol TEXT NOT NULL, spot_symbol TEXT NOT NULL, expiry_ms INTEGER NOT NULL,
            entry_ms INTEGER NOT NULL, quantity REAL NOT NULL, spot_entry_price REAL NOT NULL,
            future_entry_price REAL NOT NULL, entry_fees REAL NOT NULL, status TEXT NOT NULL,
            scout_parameter_key TEXT, scout_parameter_value REAL, spot_exit_twap REAL,
            settlement_price REAL, net_pnl_usdt REAL, settlement_source TEXT, spot_mark_bid REAL,
            future_mark_ask REAL, spot_leg_pnl_usdt REAL, future_leg_pnl_usdt REAL,
            estimated_exit_fees_usdt REAL, estimated_exit_slippage_usdt REAL,
            marked_net_pnl_usdt REAL, mark_checked_at_ms INTEGER, closed_at_ms INTEGER
         );
         ",
    )?;
    let has_closed_at: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('dated_carry_positions') WHERE name='closed_at_ms')",
        [],
        |row| row.get(0),
    )?;
    if !has_closed_at {
        connection.execute(
            "ALTER TABLE dated_carry_positions ADD COLUMN closed_at_ms INTEGER",
            [],
        )?;
    }
    Ok(())
}

fn replace_dated_carry_rows(
    transaction: &rusqlite::Transaction<'_>,
    book: &DatedCarryBook,
) -> rusqlite::Result<()> {
    transaction.execute(
        "INSERT INTO dated_carry_settings(id, enabled, max_spot_notional_usdt, checked_at_ms, last_error)
         VALUES (1, ?1, ?2, ?3, ?4) ON CONFLICT(id) DO UPDATE SET enabled=excluded.enabled,
         max_spot_notional_usdt=excluded.max_spot_notional_usdt, checked_at_ms=excluded.checked_at_ms,
         last_error=excluded.last_error",
        rusqlite::params![book.enabled as i64, book.max_spot_notional_usdt, book.checked_at_ms as i64, book.last_error],
    )?;
    for table in ["dated_carry_candidates", "dated_carry_positions"] {
        transaction.execute(&format!("DELETE FROM {table}"), [])?;
    }
    for item in &book.candidates {
        transaction.execute("INSERT INTO dated_carry_candidates VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            rusqlite::params![item.future_symbol,item.spot_symbol,item.expiry_ms as i64,item.days_to_expiry,item.quantity,item.spot_ask,item.future_bid,item.spot_bid,item.future_ask,item.basis_percent,item.net_after_budget_percent,item.eligible as i64,item.reason])?;
    }
    for item in &book.positions {
        transaction.execute("INSERT INTO dated_carry_positions(future_symbol,spot_symbol,expiry_ms,entry_ms,quantity,spot_entry_price,future_entry_price,entry_fees,status,spot_exit_twap,settlement_price,net_pnl_usdt,settlement_source,spot_mark_bid,future_mark_ask,spot_leg_pnl_usdt,future_leg_pnl_usdt,estimated_exit_fees_usdt,estimated_exit_slippage_usdt,marked_net_pnl_usdt,mark_checked_at_ms,closed_at_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)",
            rusqlite::params![item.future_symbol,item.spot_symbol,item.expiry_ms as i64,item.entry_ms as i64,item.quantity,item.spot_entry_price,item.future_entry_price,item.entry_fees,item.status,item.spot_exit_twap,item.settlement_price,item.net_pnl_usdt,item.settlement_source,item.spot_mark_bid,item.future_mark_ask,item.spot_leg_pnl_usdt,item.future_leg_pnl_usdt,item.estimated_exit_fees_usdt,item.estimated_exit_slippage_usdt,item.marked_net_pnl_usdt,item.mark_checked_at_ms.map(|v|v as i64),item.closed_at_ms.map(|v|v as i64)])?;
    }
    Ok(())
}

fn read_dated_carry_database(path: &PathBuf) -> rusqlite::Result<Option<DatedCarryBook>> {
    // This recovery read may create/upgrade dated-carry tables. Serialize its
    // schema writes with the same database's other in-process transactions.
    let _sqlite_write_guard = sqlite_write_guard();
    let connection = rusqlite::Connection::open(path)?;
    // The database may already exist from an older auto-trader version that
    // did not create the dated-carry tables. Make reads safe across upgrades,
    // including the first startup after deploying a new binary.
    ensure_dated_carry_schema(&connection)?;
    let transaction = connection.unchecked_transaction()?;
    let settings: Option<(i64, f64, i64, Option<String>)> = transaction.query_row("SELECT enabled,max_spot_notional_usdt,checked_at_ms,last_error FROM dated_carry_settings WHERE id=1", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((enabled, max_spot_notional_usdt, checked_at_ms, last_error)) = settings else {
        return Ok(None);
    };
    let mut book = DatedCarryBook {
        enabled: enabled != 0,
        max_spot_notional_usdt,
        checked_at_ms: checked_at_ms as u64,
        last_error,
        ..DatedCarryBook::default()
    };
    book.candidates = {
        let mut stmt = transaction.prepare("SELECT spot_symbol,future_symbol,expiry_ms,days_to_expiry,quantity,spot_ask,future_bid,spot_bid,future_ask,basis_percent,net_after_budget_percent,eligible,reason FROM dated_carry_candidates ORDER BY future_symbol")?;
        stmt.query_map([], |r| {
            Ok(DatedCarryCandidate {
                spot_symbol: r.get(0)?,
                future_symbol: r.get(1)?,
                expiry_ms: r.get::<_, i64>(2)? as u64,
                days_to_expiry: r.get(3)?,
                quantity: r.get(4)?,
                spot_ask: r.get(5)?,
                future_bid: r.get(6)?,
                spot_bid: r.get(7)?,
                future_ask: r.get(8)?,
                basis_percent: r.get(9)?,
                net_after_budget_percent: r.get(10)?,
                eligible: r.get::<_, i64>(11)? != 0,
                reason: r.get(12)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    book.positions = {
        let mut stmt = transaction.prepare("SELECT future_symbol,spot_symbol,expiry_ms,entry_ms,quantity,spot_entry_price,future_entry_price,entry_fees,status,spot_exit_twap,settlement_price,net_pnl_usdt,settlement_source,spot_mark_bid,future_mark_ask,spot_leg_pnl_usdt,future_leg_pnl_usdt,estimated_exit_fees_usdt,estimated_exit_slippage_usdt,marked_net_pnl_usdt,mark_checked_at_ms,closed_at_ms FROM dated_carry_positions ORDER BY id")?;
        stmt.query_map([], |r| {
            Ok(DatedCarryPosition {
                future_symbol: r.get(0)?,
                spot_symbol: r.get(1)?,
                expiry_ms: r.get::<_, i64>(2)? as u64,
                entry_ms: r.get::<_, i64>(3)? as u64,
                quantity: r.get(4)?,
                spot_entry_price: r.get(5)?,
                future_entry_price: r.get(6)?,
                entry_fees: r.get(7)?,
                status: r.get(8)?,
                spot_exit_twap: r.get(9)?,
                settlement_price: r.get(10)?,
                net_pnl_usdt: r.get(11)?,
                settlement_source: r.get(12)?,
                spot_mark_bid: r.get(13)?,
                future_mark_ask: r.get(14)?,
                spot_leg_pnl_usdt: r.get(15)?,
                future_leg_pnl_usdt: r.get(16)?,
                estimated_exit_fees_usdt: r.get(17)?,
                estimated_exit_slippage_usdt: r.get(18)?,
                marked_net_pnl_usdt: r.get(19)?,
                mark_checked_at_ms: r.get::<_, Option<i64>>(20)?.map(|v| v as u64),
                closed_at_ms: r.get::<_, Option<i64>>(21)?.map(|v| v as u64),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    transaction.commit()?;
    Ok(Some(book))
}

fn persist_dated_carry_book(path: &PathBuf, book: &DatedCarryBook) -> Result<(), String> {
    let _sqlite_write_guard = sqlite_write_guard();
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let connection = rusqlite::Connection::open(path).map_err(|error| error.to_string())?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(|error| error.to_string())?;
    connection
        .execute_batch("PRAGMA journal_mode = WAL;")
        .map_err(|e| e.to_string())?;
    ensure_dated_carry_schema(&connection).map_err(|e| e.to_string())?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    replace_dated_carry_rows(&transaction, book).map_err(|e| e.to_string())?;
    transaction.commit().map_err(|e| e.to_string())
}

#[derive(Clone, Serialize, Deserialize)]
struct DurableEntryReservation {
    schema_version: u16,
    decision_id: String,
    order: TraderOrder,
    lifecycle_identity: CanonicalLifecycleIdentity,
    canonical_lifecycle_epoch: String,
    canonical_lifecycle_sequence: u64,
    exploratory_event_key: Option<String>,
    reserved_at_ms: u64,
}

fn merge_durable_entry_reservations(
    connection: &rusqlite::Connection,
    settings: &mut Settings,
) -> rusqlite::Result<()> {
    let has_intents: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='durable_entry_reservations')",
        [],
        |row| row.get(0),
    )?;
    if !has_intents {
        return Ok(());
    }
    let mut statement =
        connection.prepare("SELECT payload FROM durable_entry_reservations ORDER BY rowid")?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for payload in rows {
        let reservation =
            serde_json::from_str::<DurableEntryReservation>(&payload).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
        let has_order = settings
            .orders
            .iter()
            .any(|order| order.decision_id.as_deref() == Some(&reservation.decision_id));
        if !has_order {
            settings.orders.push(reservation.order);
        }
        settings
            .canonical_lifecycle_links
            .entry(reservation.decision_id)
            .or_insert(reservation.lifecycle_identity);
        if settings.canonical_lifecycle_epoch.is_empty()
            || (settings.canonical_lifecycle_sequence == 0
                && settings.canonical_lifecycle_links.is_empty())
        {
            settings.canonical_lifecycle_epoch = reservation.canonical_lifecycle_epoch;
        }
        settings.canonical_lifecycle_sequence = settings
            .canonical_lifecycle_sequence
            .max(reservation.canonical_lifecycle_sequence);
        if let Some(event_key) = reservation.exploratory_event_key {
            settings
                .exploratory_event_reservations
                .entry(event_key)
                .or_insert(reservation.reserved_at_ms);
        }
    }
    settings.used_notional_today = allocated_notional(settings);
    Ok(())
}

fn mark_restored_running_excursions_interrupted(settings: &mut Settings) {
    for position in settings.positions.values_mut() {
        if position.quantity.abs() > 1e-12 {
            position.excursion_continuity_uncertain = true;
            position.excursion_continuity_complete = false;
        }
    }
    for lots in settings.strategy_positions.values_mut() {
        for position in lots.values_mut() {
            if position.quantity.abs() > 1e-12 {
                position.excursion_continuity_uncertain = true;
                position.excursion_continuity_complete = false;
            }
        }
    }
}

fn read_settings_database(path: &PathBuf) -> rusqlite::Result<Option<Settings>> {
    if !path.exists() {
        return Ok(None);
    }
    let connection = rusqlite::Connection::open(path)?;
    if let Some(mut settings) = read_normalized_settings_snapshot(&connection)? {
        merge_durable_entry_reservations(&connection, &mut settings)?;
        mark_restored_running_excursions_interrupted(&mut settings);
        validate_persisted_learned_profiles(&mut settings);
        return Ok(Some(settings));
    }
    let has_durable_snapshot: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_durable_snapshot')",
        [],
        |row| row.get(0),
    )?;
    if has_durable_snapshot {
        let payload = connection
            .query_row(
                "SELECT payload FROM auto_trader_durable_snapshot WHERE id=1",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(payload) = payload {
            let mut settings = serde_json::from_str(&payload).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            merge_durable_entry_reservations(&connection, &mut settings)?;
            mark_restored_running_excursions_interrupted(&mut settings);
            validate_persisted_learned_profiles(&mut settings);
            return Ok(Some(settings));
        }
    }
    let has_old_table: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_state')",
        [], |row| row.get(0),
    )?;
    let old_payload: Option<Vec<u8>> = if has_old_table {
        connection
            .query_row(
                "SELECT payload FROM auto_trader_state WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()?
    } else {
        None
    };
    let transaction = connection.unchecked_transaction()?;
    let mut fields = serde_json::Map::new();
    let mut statement = transaction.prepare(
        "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'setting_%' ORDER BY name",
    )?;
    let tables = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for table in tables {
        let field = table.strip_prefix("setting_").unwrap_or(&table);
        let sql = format!("SELECT value FROM {table} WHERE id=1");
        let value: Option<String> = transaction
            .query_row(&sql, [], |row| row.get(0))
            .optional()?;
        if let Some(value) = value {
            fields.insert(
                field.to_owned(),
                serde_json::from_str(&value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?,
            );
        }
    }
    let has_normalized = !fields.is_empty();
    transaction.commit()?;
    if has_normalized {
        let mut settings =
            serde_json::from_value(serde_json::Value::Object(fields)).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
        merge_durable_entry_reservations(&connection, &mut settings)?;
        mark_restored_running_excursions_interrupted(&mut settings);
        validate_persisted_learned_profiles(&mut settings);
        return Ok(Some(settings));
    }
    if let Some(payload) = old_payload {
        let settings: Settings = rmp_serde::from_slice(&payload).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Blob,
                Box::new(error),
            )
        })?;
        persist_settings_snapshot(path, &settings).map_err(|(_, error)| {
            rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(error)))
        })?;
        let mut settings = settings;
        merge_durable_entry_reservations(&connection, &mut settings)?;
        mark_restored_running_excursions_interrupted(&mut settings);
        validate_persisted_learned_profiles(&mut settings);
        return Ok(Some(settings));
    }
    let has_pending_intents: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='durable_entry_reservations')",
        [],
        |row| row.get(0),
    )?;
    if has_pending_intents {
        let mut settings = Settings::default();
        merge_durable_entry_reservations(&connection, &mut settings)?;
        return Ok(Some(settings));
    }
    Ok(None)
}

/// Read the versioned, transactionally complete setting_* representation.
/// Older databases continue to restore from the monolithic snapshot until a
/// successful writer commits every normalized field and this format marker.
fn read_normalized_settings_snapshot(
    connection: &rusqlite::Connection,
) -> rusqlite::Result<Option<Settings>> {
    let has_layout_table: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_settings_layout')",
        [],
        |row| row.get(0),
    )?;
    if !has_layout_table {
        return Ok(None);
    }
    let version: Option<i64> = connection
        .query_row(
            "SELECT format_version FROM auto_trader_settings_layout WHERE id=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(version) = version else {
        return Ok(None);
    };
    if version != NORMALIZED_SETTINGS_FORMAT_VERSION {
        return Err(rusqlite::Error::InvalidQuery);
    }

    let transaction = connection.unchecked_transaction()?;
    let mut fields = serde_json::Map::new();
    let mut statement = transaction.prepare(
        "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'setting_%' ORDER BY name",
    )?;
    let tables = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for table in tables {
        let field = table.strip_prefix("setting_").unwrap_or(&table);
        let sql = format!("SELECT value FROM {table} WHERE id=1");
        let value: Option<String> = transaction
            .query_row(&sql, [], |row| row.get(0))
            .optional()?;
        if let Some(value) = value {
            fields.insert(
                field.to_owned(),
                serde_json::from_str(&value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?,
            );
        }
    }
    transaction.commit()?;
    if fields.is_empty() {
        // A marker without fields is corruption, not a reason to silently
        // fall back to a potentially stale legacy snapshot.
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut value = serde_json::Value::Object(fields);
    strip_legacy_historical_paths(&mut value);
    serde_json::from_value(value).map(Some).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn read_trade_excursion_summaries(
    connection: &rusqlite::Connection,
    trade_id: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_excursion_summaries')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if !exists {
        return Ok(serde_json::json!({
            "gross_mfe_percent":null,"gross_mae_percent":null,
            "complete":false,"missing_reasons":["running_excursion_summary_unavailable"]
        }));
    }
    let summary = connection
        .query_row(
            "SELECT gross_mfe_percent,gross_mae_percent,continuity_complete,continuity_uncertain,
                    gross_mfe_at_ms,gross_mae_at_ms
             FROM trade_excursion_summaries WHERE trade_id=?1",
            [trade_id],
            |row| {
                let complete = row.get::<_, i64>(2)? != 0 && row.get::<_, i64>(3)? == 0;
                let missing = if row.get::<_, i64>(3)? != 0 {
                    vec!["process_restart_continuity_unknown"]
                } else if row.get::<_, i64>(2)? == 0 {
                    vec!["running_excursion_incomplete"]
                } else {
                    Vec::<&str>::new()
                };
                Ok(serde_json::json!({
                    "gross_mfe_percent": row.get::<_, Option<f64>>(0)?,
                    "gross_mae_percent": row.get::<_, Option<f64>>(1)?,
                    "gross_mfe_at_ms": row.get::<_, Option<i64>>(4)?.map(|value| value.max(0) as u64),
                    "gross_mae_at_ms": row.get::<_, Option<i64>>(5)?.map(|value| value.max(0) as u64),
                    "complete": complete,
                    "missing_reasons": missing,
                }))
            },
        )
        .optional()
        .map_err(settings_persistence_error)?;
    Ok(summary.unwrap_or_else(|| {
        serde_json::json!({
            "gross_mfe_percent":null,"gross_mae_percent":null,
            "complete":false,
            "missing_reasons":["post_exit_excursion_summary_not_recorded"]
        })
    }))
}

fn read_closed_trade_excursion_summary(
    connection: &rusqlite::Connection,
    trade_id: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let lifetime_excursion_evidence = read_trade_excursion_summaries(connection, trade_id)?;
    Ok(serde_json::json!({
        "lifetime_excursion_evidence": lifetime_excursion_evidence,
        "extended_observation": {
            "status":"not_recorded",
            "sample_count":0,
            "complete":false,
            "missing_reasons":["post_exit_quote_history_retired"]
        }
    }))
}

fn read_closed_trade_excursion_summaries(
    database_path: &PathBuf,
    trade_ids: &[String],
) -> Result<std::collections::BTreeMap<String, serde_json::Value>, (StatusCode, String)> {
    if !database_path.exists() || trade_ids.is_empty() {
        return Ok(std::collections::BTreeMap::new());
    }
    let connection = rusqlite::Connection::open_with_flags(
        database_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(settings_persistence_error)?;
    let mut summaries = std::collections::BTreeMap::new();
    for trade_id in trade_ids
        .iter()
        .filter(|trade_id| !trade_id.trim().is_empty())
    {
        summaries.insert(
            trade_id.clone(),
            read_closed_trade_excursion_summary(&connection, trade_id)?,
        );
    }
    Ok(summaries)
}

fn persist_settings_snapshot_with_metrics(
    path: &PathBuf,
    settings: &Settings,
) -> Result<SettingsSnapshotPersistenceMetrics, (StatusCode, String)> {
    let _sqlite_write_guard = sqlite_write_guard();
    let database_existed = path.exists();
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(settings_persistence_error)?;
    }
    let connection = rusqlite::Connection::open(path).map_err(settings_persistence_error)?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(settings_persistence_error)?;
    connection
        .execute_batch("PRAGMA journal_mode=WAL;")
        .map_err(settings_persistence_error)?;
    let mut value = serde_json::to_value(settings).map_err(settings_persistence_error)?;
    strip_legacy_historical_paths(&mut value);
    let object = value
        .as_object()
        .ok_or_else(|| settings_persistence_error("Settings did not serialize as an object"))?;
    if !database_existed {
        committed_settings_snapshots()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(path);
    }
    let committed = committed_settings_snapshots()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(path)
        .cloned();
    let transaction_started = Instant::now();
    let transaction = connection
        .unchecked_transaction()
        .map_err(settings_persistence_error)?;
    persist_closed_running_excursion_summaries(&transaction, settings)?;
    // Historical path storage is retired. Keep cleanup as an explicit SQL
    // migration (never run implicitly against a live database).
    let (digests, field_serialization_bytes, field_write_bytes) =
        persist_normalized_settings_fields(&transaction, object, committed.as_ref())?;
    if committed.is_none() {
        transaction
            .execute_batch("DROP TABLE IF EXISTS auto_trader_state;")
            .map_err(settings_persistence_error)?;
    }
    let prune_started = Instant::now();
    let pruned_intents = prune_durable_entry_reservations(&transaction, settings)
        .map_err(settings_persistence_error)?;
    let prune_ms = prune_started.elapsed().as_secs_f64() * 1_000.0;
    transaction.commit().map_err(settings_persistence_error)?;
    committed_settings_snapshots()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(path.clone(), digests);
    Ok(SettingsSnapshotPersistenceMetrics {
        field_serialization_bytes,
        field_write_bytes,
        prune_ms,
        pruned_intents,
        transaction_ms: transaction_started.elapsed().as_secs_f64() * 1_000.0,
    })
}

fn persist_closed_running_excursion_summaries(
    transaction: &rusqlite::Transaction<'_>,
    settings: &Settings,
) -> Result<(), (StatusCode, String)> {
    transaction
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS trade_excursion_summaries (
            trade_id TEXT PRIMARY KEY,
            entry_timestamp_ms INTEGER NOT NULL,
            gross_mfe_percent REAL,
            gross_mae_percent REAL,
            continuity_complete INTEGER NOT NULL,
            continuity_uncertain INTEGER NOT NULL,
            gross_mfe_at_ms INTEGER,
            gross_mae_at_ms INTEGER,
            finalized INTEGER NOT NULL DEFAULT 0
        );",
        )
        .map_err(settings_persistence_error)?;
    for observation in &settings.post_exit_observations {
        let Some(trade_id) = observation["trade_id"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
        else {
            continue;
        };
        let evidence = &observation["running_excursion_evidence"];
        let Some(entry_timestamp_ms) = observation["entry_timestamp_ms"]
            .as_u64()
            .filter(|value| *value > 0)
        else {
            continue;
        };
        let entry_timestamp_ms =
            i64::try_from(entry_timestamp_ms).map_err(settings_persistence_error)?;
        let continuity_complete = evidence["complete"].as_bool() == Some(true)
            && evidence["identity_complete"].as_bool() == Some(true)
            && evidence["continuity_complete"].as_bool() == Some(true);
        let continuity_uncertain = evidence["restart_interrupted"].as_bool() == Some(true);
        let mfe_at_ms = evidence["gross_mfe_at_ms"]
            .as_u64()
            .map(i64::try_from)
            .transpose()
            .map_err(settings_persistence_error)?;
        let mae_at_ms = evidence["gross_mae_at_ms"]
            .as_u64()
            .map(i64::try_from)
            .transpose()
            .map_err(settings_persistence_error)?;
        transaction
            .execute(
                "INSERT INTO trade_excursion_summaries(
                trade_id,entry_timestamp_ms,gross_mfe_percent,gross_mae_percent,
                continuity_complete,continuity_uncertain,gross_mfe_at_ms,gross_mae_at_ms,finalized
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,1)
             ON CONFLICT(trade_id) DO UPDATE SET
                entry_timestamp_ms=excluded.entry_timestamp_ms,
                gross_mfe_percent=excluded.gross_mfe_percent,
                gross_mae_percent=excluded.gross_mae_percent,
                continuity_complete=excluded.continuity_complete,
                continuity_uncertain=excluded.continuity_uncertain,
                gross_mfe_at_ms=excluded.gross_mfe_at_ms,
                gross_mae_at_ms=excluded.gross_mae_at_ms,
                finalized=1",
                rusqlite::params![
                    trade_id,
                    entry_timestamp_ms,
                    evidence["gross_mfe_percent"].as_f64(),
                    evidence["gross_mae_percent"].as_f64(),
                    if continuity_complete { 1_i64 } else { 0_i64 },
                    if continuity_uncertain { 1_i64 } else { 0_i64 },
                    mfe_at_ms,
                    mae_at_ms,
                ],
            )
            .map_err(settings_persistence_error)?;
    }
    Ok(())
}

fn prune_durable_entry_reservations(
    transaction: &rusqlite::Transaction<'_>,
    settings: &Settings,
) -> rusqlite::Result<usize> {
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS durable_entry_reservations (decision_id TEXT PRIMARY KEY, payload TEXT NOT NULL);",
    )?;
    let retained_intent_ids = settings
        .orders
        .iter()
        .filter(|order| matches!(order.status.as_str(), "submitting" | "unknown_submission"))
        .filter(|order| {
            order
                .revalidation_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.submission_request.as_ref())
                .is_some_and(persisted_entry_request_is_replayable)
        })
        .filter_map(|order| order.decision_id.clone())
        .collect::<BTreeSet<_>>();
    let existing_intent_ids = {
        let mut statement =
            transaction.prepare("SELECT decision_id FROM durable_entry_reservations")?;
        statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut pruned = 0;
    for decision_id in existing_intent_ids {
        if !retained_intent_ids.contains(&decision_id) {
            pruned += transaction.execute(
                "DELETE FROM durable_entry_reservations WHERE decision_id=?1",
                [decision_id],
            )?;
        }
    }
    Ok(pruned)
}

fn persist_durable_settings_snapshot(
    path: &PathBuf,
    settings: &Settings,
) -> Result<DurableSnapshotPersistenceMetrics, (StatusCode, String)> {
    persist_normalized_durable_settings_snapshot(path, settings)
}

fn persist_normalized_durable_settings_snapshot(
    path: &PathBuf,
    settings: &Settings,
) -> Result<DurableSnapshotPersistenceMetrics, (StatusCode, String)> {
    let _sqlite_write_guard = sqlite_write_guard();
    let database_existed = path.exists();
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(settings_persistence_error)?;
    }
    let connection = rusqlite::Connection::open(path).map_err(settings_persistence_error)?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(settings_persistence_error)?;
    connection
        .execute_batch("PRAGMA journal_mode=WAL;")
        .map_err(settings_persistence_error)?;
    let mut value = serde_json::to_value(settings).map_err(settings_persistence_error)?;
    strip_legacy_historical_paths(&mut value);
    let object = value
        .as_object()
        .ok_or_else(|| settings_persistence_error("Settings did not serialize as an object"))?;
    if !database_existed {
        committed_settings_snapshots()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(path);
    }
    let committed = committed_settings_snapshots()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(path)
        .cloned();
    let transaction_started = Instant::now();
    let transaction = connection
        .unchecked_transaction()
        .map_err(settings_persistence_error)?;
    persist_closed_running_excursion_summaries(&transaction, settings)?;
    let (digests, field_serialization_bytes, field_write_bytes) =
        persist_normalized_settings_fields(&transaction, object, committed.as_ref())?;
    if committed.is_none() {
        transaction
            .execute_batch("DROP TABLE IF EXISTS auto_trader_state;")
            .map_err(settings_persistence_error)?;
    }
    let prune_started = Instant::now();
    let pruned_intents = prune_durable_entry_reservations(&transaction, settings)
        .map_err(settings_persistence_error)?;
    let prune_ms = prune_started.elapsed().as_secs_f64() * 1_000.0;
    transaction.commit().map_err(settings_persistence_error)?;
    committed_settings_snapshots()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(path.clone(), digests);
    Ok(DurableSnapshotPersistenceMetrics {
        field_serialization_bytes,
        field_write_bytes,
        pruned_intents,
        prune_ms,
        transaction_ms: transaction_started.elapsed().as_secs_f64() * 1_000.0,
    })
}

#[derive(Clone, Copy, Debug, Default)]
struct DurableSnapshotPersistenceMetrics {
    field_serialization_bytes: usize,
    field_write_bytes: usize,
    pruned_intents: usize,
    prune_ms: f64,
    transaction_ms: f64,
}

struct DurableEntryWriteResult {
    result: Result<(), (StatusCode, String)>,
    stage_timings_ms: Vec<(&'static str, f64)>,
}

fn persist_durable_entry_reservation_record(
    path: &PathBuf,
    reservations: &[DurableEntryReservation],
) -> DurableEntryWriteResult {
    // One bounded group commit amortizes SQLite transaction/fsync overhead.
    // Callers are acknowledged only after this transaction commits.
    let mut stage_timings_ms = Vec::with_capacity(8);
    let total_started = Instant::now();
    let result = (|| {
        let preparation_started = Instant::now();
        let serialized = reservations
            .iter()
            .map(|reservation| {
                serde_json::to_string(reservation)
                    .map(|payload| (reservation.decision_id.clone(), payload))
                    .map_err(settings_persistence_error)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let payload_bytes = serialized
            .iter()
            .map(|(_, payload)| payload.len())
            .sum::<usize>();
        stage_timings_ms.push((
            "entry_intent_serialization",
            preparation_started.elapsed().as_secs_f64() * 1_000.0,
        ));
        stage_timings_ms.push(("entry_intent_payload_bytes", payload_bytes as f64));

        let directory_started = Instant::now();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(settings_persistence_error)?;
        }
        stage_timings_ms.push((
            "entry_intent_directory_prepare",
            directory_started.elapsed().as_secs_f64() * 1_000.0,
        ));

        // Entry reservations, settings snapshots and audit batches share this
        // SQLite file. Hold the common in-process writer guard through commit.
        let _sqlite_write_guard = sqlite_write_guard();

        let database_existed = path.exists();
        let open_started = Instant::now();
        let mut connection =
            rusqlite::Connection::open(path).map_err(settings_persistence_error)?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(settings_persistence_error)?;
        stage_timings_ms.push((
            "entry_intent_connection_open",
            open_started.elapsed().as_secs_f64() * 1_000.0,
        ));

        let schema_started = Instant::now();
        if !database_existed {
            connection
                .execute_batch("PRAGMA journal_mode=WAL;")
                .map_err(settings_persistence_error)?;
        }
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS durable_entry_reservations (decision_id TEXT PRIMARY KEY, payload TEXT NOT NULL);",
            )
            .map_err(settings_persistence_error)?;
        stage_timings_ms.push((
            "entry_intent_schema_setup",
            schema_started.elapsed().as_secs_f64() * 1_000.0,
        ));

        // BEGIN IMMEDIATE makes SQLite writer-lock acquisition observable as
        // its own stage. The subsequent insert and commit remain in the same
        // transaction and retain the existing durable acknowledgement point.
        let sqlite_lock_started = Instant::now();
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(settings_persistence_error)?;
        stage_timings_ms.push((
            "entry_intent_sqlite_lock_wait",
            sqlite_lock_started.elapsed().as_secs_f64() * 1_000.0,
        ));

        let statement_started = Instant::now();
        let mut statement = transaction
            .prepare_cached(
                "INSERT INTO durable_entry_reservations(decision_id,payload) VALUES(?1,?2) ON CONFLICT(decision_id) DO UPDATE SET payload=excluded.payload",
            )
            .map_err(settings_persistence_error)?;
        stage_timings_ms.push((
            "entry_intent_sql_prepare",
            statement_started.elapsed().as_secs_f64() * 1_000.0,
        ));
        let sql_started = Instant::now();
        for (decision_id, payload) in &serialized {
            statement
                .execute(rusqlite::params![decision_id, payload])
                .map_err(settings_persistence_error)?;
        }
        drop(statement);
        stage_timings_ms.push((
            "entry_intent_sql_execute",
            sql_started.elapsed().as_secs_f64() * 1_000.0,
        ));

        let commit_started = Instant::now();
        transaction.commit().map_err(settings_persistence_error)?;
        stage_timings_ms.push((
            "entry_intent_durable_commit",
            commit_started.elapsed().as_secs_f64() * 1_000.0,
        ));
        Ok(())
    })();
    stage_timings_ms.push((
        "entry_intent_sqlite_write_total",
        total_started.elapsed().as_secs_f64() * 1_000.0,
    ));
    DurableEntryWriteResult {
        result,
        stage_timings_ms,
    }
}

struct PendingDurableEntryReservation {
    reservation: DurableEntryReservation,
    capacity: DurableEntryReservationCapacity,
    #[cfg(feature = "benchmark-support")]
    persist_started_at: Instant,
    #[cfg(feature = "benchmark-support")]
    enqueued_at: Instant,
    #[cfg(feature = "benchmark-support")]
    enqueue_lock_wait_ms: f64,
    completion: tokio::sync::oneshot::Sender<Result<(), (StatusCode, String)>>,
}

pub(crate) struct DurableEntryReservationCapacity {
    _permit: tokio::sync::OwnedSemaphorePermit,
    /// Captured before awaiting a slot, so end-to-end durable wait includes
    /// bounded-queue backpressure.
    requested_at: Instant,
    /// Captured immediately after the slot is granted to separate capacity
    /// backpressure from subsequent reservation and durable-write time.
    acquired_at: Instant,
}

const MAX_PENDING_DURABLE_ENTRY_RESERVATIONS: usize = 256;

fn new_durable_entry_reservation_slots(capacity: usize) -> Arc<tokio::sync::Semaphore> {
    Arc::new(tokio::sync::Semaphore::new(capacity))
}

fn durable_entry_reservation_slots() -> &'static Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    SLOTS
        .get_or_init(|| new_durable_entry_reservation_slots(MAX_PENDING_DURABLE_ENTRY_RESERVATIONS))
}

async fn acquire_durable_entry_reservation_capacity_from(
    slots: Arc<tokio::sync::Semaphore>,
    requested_at: Instant,
) -> Result<DurableEntryReservationCapacity, (StatusCode, String)> {
    let permit = slots.acquire_owned().await.map_err(|error| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("Durable entry reservation queue is unavailable: {error}"),
        )
    })?;
    Ok(DurableEntryReservationCapacity {
        _permit: permit,
        requested_at,
        acquired_at: Instant::now(),
    })
}

/// Wait for bounded durable-intent capacity before publishing an in-memory
/// submitting reservation. The opaque permit must be transferred into the
/// durable write and retained through its transaction result.
pub(crate) async fn acquire_durable_entry_reservation_capacity()
-> Result<DurableEntryReservationCapacity, (StatusCode, String)> {
    let requested_at = Instant::now();
    acquire_durable_entry_reservation_capacity_from(
        Arc::clone(durable_entry_reservation_slots()),
        requested_at,
    )
    .await
}

fn schedule_durable_entry_reservation_batch(state: &AutoTraderState) {
    if state
        .durable_entry_reservation_batch_scheduled
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(SETTINGS_PERSIST_DURABLE_BATCH_WINDOW).await;
        let pending = {
            let mut queue = state.durable_entry_reservation_batch.lock().await;
            let pending = std::mem::take(&mut *queue);
            // Reset while holding the queue lock so a concurrent enqueue is
            // either included above or schedules the next transaction.
            state
                .durable_entry_reservation_batch_scheduled
                .store(false, Ordering::Release);
            pending
        };
        if pending.is_empty() {
            return;
        }
        let reservations = pending
            .iter()
            .map(|item| item.reservation.clone())
            .collect::<Vec<_>>();
        #[cfg(feature = "benchmark-support")]
        let batch_started_at = Instant::now();
        #[cfg(feature = "benchmark-support")]
        let benchmark_decision_ids = reservations
            .iter()
            .map(|reservation| reservation.decision_id.clone())
            .collect::<Vec<_>>();
        record_settings_persist_sample(
            &state.settings_persist_timings_ms,
            "entry_intent_batch_size",
            reservations.len() as f64,
        );
        let write_lock_started = Instant::now();
        let write_lock = Arc::clone(&state.settings_persist_write_lock);
        let _write_guard = Arc::clone(&write_lock).lock_owned().await;
        let writer_lock_wait_ms = write_lock_started.elapsed().as_secs_f64() * 1_000.0;
        let writer_trace = record_settings_writer_predecessor(
            &write_lock,
            &state.settings_persist_timings_ms,
            "entry_intent_writer_lock_wait",
            writer_lock_wait_ms,
            "entry_intent_batch",
        );
        #[cfg(feature = "benchmark-support")]
        let writer_lock_hold_started = Instant::now();
        let _writer_lock_hold = SettingsPersistWriterLockTiming::new(
            Arc::clone(&state.settings_persist_timings_ms),
            "entry_intent_writer_lock_hold",
            &write_lock,
            writer_trace.holder_id,
        );
        record_settings_persist_sample(
            &state.settings_persist_timings_ms,
            "entry_intent_writer_lock_wait",
            writer_lock_wait_ms,
        );
        let path = state.settings_path.clone();
        let write_started = Instant::now();
        let persistence = tokio::task::spawn_blocking(move || {
            persist_durable_entry_reservation_record(&path, &reservations)
        })
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()));
        let durable_completed_at = Instant::now();
        #[cfg(feature = "benchmark-support")]
        let mut benchmark_stage_timings_ms = BTreeMap::new();
        let result = match persistence {
            Ok(persistence) => {
                for (stage, elapsed_ms) in &persistence.stage_timings_ms {
                    #[cfg(feature = "benchmark-support")]
                    benchmark_stage_timings_ms.insert((*stage).to_owned(), *elapsed_ms);
                    record_settings_persist_sample(
                        &state.settings_persist_timings_ms,
                        stage,
                        *elapsed_ms,
                    );
                }
                persistence.result
            }
            Err(error) => Err(error),
        };
        if result.is_err() {
            record_settings_persist_sample(
                &state.settings_persist_timings_ms,
                "entry_intent_commit_rejected",
                1.0,
            );
            record_settings_persist_sample(
                &state.settings_persist_timings_ms,
                "entry_intent_commit_rejected_elapsed_ms",
                write_started.elapsed().as_secs_f64() * 1_000.0,
            );
        }
        #[cfg(feature = "benchmark-support")]
        let decision_capacity_wait_ms = pending
            .iter()
            .map(|item| {
                (
                    item.reservation.decision_id.clone(),
                    item.capacity
                        .acquired_at
                        .duration_since(item.capacity.requested_at)
                        .as_secs_f64()
                        * 1_000.0,
                )
            })
            .collect::<BTreeMap<_, _>>();
        #[cfg(feature = "benchmark-support")]
        let decision_durable_wait_ms = pending
            .iter()
            .map(|item| {
                (
                    item.reservation.decision_id.clone(),
                    durable_completed_at
                        .duration_since(item.capacity.requested_at)
                        .as_secs_f64()
                        * 1_000.0,
                )
            })
            .collect::<BTreeMap<_, _>>();
        #[cfg(feature = "benchmark-support")]
        let decision_preparation_ms = pending
            .iter()
            .map(|item| {
                (
                    item.reservation.decision_id.clone(),
                    item.persist_started_at
                        .saturating_duration_since(item.capacity.acquired_at)
                        .as_secs_f64()
                        * 1_000.0,
                )
            })
            .collect::<BTreeMap<_, _>>();
        #[cfg(feature = "benchmark-support")]
        let decision_enqueue_lock_wait_ms = pending
            .iter()
            .map(|item| {
                (
                    item.reservation.decision_id.clone(),
                    item.enqueue_lock_wait_ms,
                )
            })
            .collect::<BTreeMap<_, _>>();
        #[cfg(feature = "benchmark-support")]
        let decision_queue_wait_ms = pending
            .iter()
            .map(|item| {
                (
                    item.reservation.decision_id.clone(),
                    batch_started_at
                        .saturating_duration_since(item.enqueued_at)
                        .as_secs_f64()
                        * 1_000.0,
                )
            })
            .collect::<BTreeMap<_, _>>();
        #[cfg(feature = "benchmark-support")]
        let writer_lock_hold_ms = writer_lock_hold_started.elapsed().as_secs_f64() * 1_000.0;
        #[cfg(feature = "benchmark-support")]
        let durable_write_ms = write_started.elapsed().as_secs_f64() * 1_000.0;
        record_settings_persist_sample(
            &state.settings_persist_timings_ms,
            "entry_intent_write",
            write_started.elapsed().as_secs_f64() * 1_000.0,
        );
        #[cfg(feature = "benchmark-support")]
        record_benchmark_entry_intent_batch_timing(BenchmarkEntryIntentBatchTiming {
            decision_ids: benchmark_decision_ids,
            decision_capacity_wait_ms,
            decision_preparation_ms,
            decision_enqueue_lock_wait_ms,
            decision_queue_wait_ms,
            decision_durable_wait_ms,
            writer_holder_id: writer_trace.holder_id,
            writer_holder_phase: "entry_intent_batch".to_owned(),
            writer_predecessor_holder_id: writer_trace
                .predecessor
                .map(|predecessor| predecessor.id),
            writer_predecessor_phase: writer_trace
                .predecessor
                .map(|predecessor| predecessor.phase.to_owned()),
            writer_predecessor_hold_ms: writer_trace
                .predecessor
                .and_then(|predecessor| predecessor.hold_ms),
            writer_lock_wait_ms,
            writer_lock_hold_ms,
            durable_write_ms,
            stage_timings_ms: benchmark_stage_timings_ms,
            committed: result.is_ok(),
        });
        for item in pending {
            let _ = item.completion.send(result.clone());
        }
    });
}

async fn persist_entry_reservation_durable(
    state: &AutoTraderState,
    decision_id: &str,
    exploratory_event_key: Option<&str>,
    capacity: DurableEntryReservationCapacity,
) -> Result<(), (StatusCode, String)> {
    #[cfg(feature = "benchmark-support")]
    let persist_started_at = Instant::now();
    // The caller acquires backpressure capacity before adding the in-memory
    // Settings reservation. Retain that permit through transaction completion.
    let settings_guard = Arc::clone(&state.settings).lock_owned().await;
    let Some(order) = settings_guard
        .orders
        .iter()
        .find(|order| order.decision_id.as_deref() == Some(decision_id))
        .cloned()
    else {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Durable entry reservation is missing from shared settings".to_owned(),
        ));
    };
    let Some(identity) = settings_guard
        .canonical_lifecycle_links
        .get(decision_id)
        .cloned()
    else {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Durable entry reservation has no canonical lifecycle identity".to_owned(),
        ));
    };
    let replayable = order
        .revalidation_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.submission_request.as_ref())
        .is_some_and(persisted_entry_request_is_replayable);
    if !replayable {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Durable entry reservation has no replayable Position Management request".to_owned(),
        ));
    }
    let reserved_at_ms = exploratory_event_key
        .and_then(|key| {
            settings_guard
                .exploratory_event_reservations
                .get(key)
                .copied()
        })
        .unwrap_or_else(current_time_ms);
    let reservation = DurableEntryReservation {
        schema_version: 1,
        decision_id: decision_id.to_owned(),
        order,
        lifecycle_identity: identity,
        canonical_lifecycle_epoch: settings_guard.canonical_lifecycle_epoch.clone(),
        canonical_lifecycle_sequence: settings_guard.canonical_lifecycle_sequence,
        exploratory_event_key: exploratory_event_key.map(str::to_owned),
        reserved_at_ms,
    };
    drop(settings_guard);
    let (completion, result) = tokio::sync::oneshot::channel();
    let enqueue_lock_started = Instant::now();
    let mut queue = state.durable_entry_reservation_batch.lock().await;
    let enqueue_lock_wait_ms = enqueue_lock_started.elapsed().as_secs_f64() * 1_000.0;
    record_settings_persist_sample(
        &state.settings_persist_timings_ms,
        "entry_intent_enqueue_lock_wait",
        enqueue_lock_wait_ms,
    );
    #[cfg(feature = "benchmark-support")]
    let enqueued_at = Instant::now();
    queue.push(PendingDurableEntryReservation {
        reservation,
        capacity,
        #[cfg(feature = "benchmark-support")]
        persist_started_at,
        #[cfg(feature = "benchmark-support")]
        enqueued_at,
        #[cfg(feature = "benchmark-support")]
        enqueue_lock_wait_ms,
        completion,
    });
    drop(queue);
    schedule_durable_entry_reservation_batch(state);
    result
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

fn settings_persistence_error(error: impl std::fmt::Display) -> (StatusCode, String) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("Could not save Auto Trader state to SQLite: {error}"),
    )
}

#[cfg(test)]
mod sqlite_state_tests {
    use super::*;

    #[test]
    fn streamed_settings_field_hash_matches_json_bytes() {
        let value = serde_json::json!({
            "text": "audit-state-λ".repeat(128),
            "numbers": [0, 1, -2, 3.5, null],
            "nested": {"enabled": true, "identity": "decision:BTC:1"}
        });
        let mut hasher = SettingsFieldHasher::default();
        serde_json::to_writer(&mut hasher, &value).unwrap();
        let streamed_digest = hasher.finish();
        let encoded = serde_json::to_vec(&value).unwrap();
        let expected_digest: [u8; 32] = sha2::Sha256::digest(&encoded).into();
        assert_eq!(streamed_digest, expected_digest);
        assert_eq!(encoded.len(), serde_json::to_string(&value).unwrap().len());
    }

    #[tokio::test]
    async fn durable_entry_queue_capacity_backpressures_without_releasing_slots_early() {
        let slots = new_durable_entry_reservation_slots(MAX_PENDING_DURABLE_ENTRY_RESERVATIONS);
        let mut held = Vec::with_capacity(MAX_PENDING_DURABLE_ENTRY_RESERVATIONS);
        for _ in 0..MAX_PENDING_DURABLE_ENTRY_RESERVATIONS {
            held.push(
                Arc::clone(&slots)
                    .acquire_owned()
                    .await
                    .expect("open durable queue capacity grants its configured slots"),
            );
        }
        assert_eq!(slots.available_permits(), 0);

        let waiter_slots = Arc::clone(&slots);
        let requested_at = Instant::now();
        let mut waiter = tokio::spawn(async move {
            acquire_durable_entry_reservation_capacity_from(waiter_slots, requested_at).await
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut waiter)
                .await
                .is_err(),
            "full durable queue applies backpressure instead of admitting an unbounded item"
        );
        drop(held.pop());
        let capacity = tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .expect("capacity release wakes the waiting writer")
            .expect("waiting writer task does not panic")
            .expect("capacity release admits the waiting durable item");
        let capacity_wait_ms = capacity
            .acquired_at
            .duration_since(capacity.requested_at)
            .as_secs_f64()
            * 1_000.0;
        assert!(
            capacity_wait_ms >= 5.0,
            "the capacity metric includes the observed blocked interval: {capacity_wait_ms}ms"
        );
        let total_durable_wait_ms = capacity.requested_at.elapsed().as_secs_f64() * 1_000.0;
        assert!(
            total_durable_wait_ms >= capacity_wait_ms,
            "the total durable-wait clock begins before capacity backpressure"
        );
        assert_eq!(slots.available_permits(), 0);
        drop(capacity);
        drop(held);
        assert_eq!(
            slots.available_permits(),
            MAX_PENDING_DURABLE_ENTRY_RESERVATIONS,
            "all retained capacity returns only after owned durable work releases its permit"
        );
    }

    fn temporary_database_path() -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("auto-trader-state-{nonce}.sqlite"))
    }

    #[test]
    fn settings_snapshot_round_trips_as_individual_sqlite_tables() {
        let path = temporary_database_path();
        let settings = Settings::default();
        persist_settings_snapshot(&path, &settings).unwrap();
        assert_eq!(
            serde_json::to_value(read_settings_database(&path).unwrap().unwrap()).unwrap(),
            serde_json::to_value(settings).unwrap()
        );
        let connection = rusqlite::Connection::open(&path).unwrap();
        let old_table: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='auto_trader_state'", [], |row| row.get(0)).unwrap();
        assert_eq!(old_table, 0);
        let tables: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name LIKE 'setting_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(tables > 50);
        let layout_version: i64 = connection
            .query_row(
                "SELECT format_version FROM auto_trader_settings_layout WHERE id=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(layout_version, NORMALIZED_SETTINGS_FORMAT_VERSION);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn learned_profile_snapshot_recovers_from_autotrader_storage_without_learning() {
        let path = temporary_database_path();
        let kind = Strategy::from_name("live-momentum").expect("known strategy");
        let parameters = kind
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile = strategy::StrategyProfile {
            profile_id: strategy::profile_id("BTC-USDT", kind.as_str(), &parameters),
            version: 7,
            symbol: "BTC-USDT".into(),
            strategy: kind.as_str().into(),
            parameters,
            learning_samples: 24,
            positive_samples: 17,
            realized_pnl: 1.25,
        };
        let mut settings = Settings::default();
        settings
            .learned_profiles
            .insert("BTC-USDT:live-momentum".into(), profile.clone());
        settings.learned_profiles.insert(
            "ETH-USDT:live-momentum".into(),
            strategy::StrategyProfile {
                profile_id: strategy::profile_id("ETH-USDT", kind.as_str(), &profile.parameters),
                version: 0,
                symbol: "ETH-USDT".into(),
                ..profile.clone()
            },
        );

        // This is the same persisted Settings source loaded by AutoTrader
        // startup. No Learning endpoint or client is involved in recovery.
        persist_settings_snapshot(&path, &settings).unwrap();
        let restored = read_settings_database(&path).unwrap().unwrap();
        let recovered = &restored.learned_profiles["BTC-USDT:live-momentum"];
        assert_eq!(recovered.profile_id, profile.profile_id);
        assert_eq!(recovered.version, 7);
        assert_eq!(recovered.parameters, profile.parameters);
        assert!(
            !restored
                .learned_profiles
                .contains_key("ETH-USDT:live-momentum"),
            "startup rejects persisted profiles without a valid nonzero version"
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn normalized_snapshot_migration_keeps_legacy_snapshot_as_fallback_evidence() {
        let path = temporary_database_path();
        let mut legacy = Settings::default();
        legacy.enabled = true;
        let legacy_payload = serde_json::to_string(&legacy).unwrap();
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE auto_trader_durable_snapshot (id INTEGER PRIMARY KEY CHECK(id=1), payload TEXT NOT NULL);
                 CREATE TABLE setting_enabled (id INTEGER PRIMARY KEY CHECK(id=1), value TEXT NOT NULL);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO auto_trader_durable_snapshot(id,payload) VALUES(1,?1)",
                [&legacy_payload],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO setting_enabled(id,value) VALUES(1,'false')",
                [],
            )
            .unwrap();
        drop(connection);

        assert!(read_settings_database(&path).unwrap().unwrap().enabled);

        let mut migrated = legacy;
        migrated.enabled = false;
        migrated.last_decision = "normalized durable revision".to_owned();
        persist_normalized_durable_settings_snapshot(&path, &migrated).unwrap();
        let restored = read_settings_database(&path).unwrap().unwrap();
        assert!(!restored.enabled);
        assert_eq!(restored.last_decision, "normalized durable revision");

        let connection = rusqlite::Connection::open(&path).unwrap();
        let retained_legacy_payload: String = connection
            .query_row(
                "SELECT payload FROM auto_trader_durable_snapshot WHERE id=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retained_legacy_payload, legacy_payload);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn durable_settings_updates_write_only_changed_normalized_fields() {
        let path = temporary_database_path();
        let mut settings = Settings::default();
        settings.post_exit_adaptation_history =
            vec![serde_json::json!({"retained_evidence": "x".repeat(2_000_000)})];
        persist_normalized_durable_settings_snapshot(&path, &settings).unwrap();

        settings.last_decision = "one small durable update".to_owned();
        let metrics = persist_normalized_durable_settings_snapshot(&path, &settings).unwrap();
        assert!(metrics.field_serialization_bytes > 1_000_000);
        assert!(metrics.field_write_bytes < 1_024);

        let restored = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(restored.last_decision, "one small durable update");
        let connection = rusqlite::Connection::open(&path).unwrap();
        let legacy_snapshot_tables: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='auto_trader_durable_snapshot'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(legacy_snapshot_tables, 0);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn repeated_snapshot_updates_changed_rows_without_rewriting_unchanged_rows() {
        let path = temporary_database_path();
        let mut settings = Settings::default();
        persist_settings_snapshot(&path, &settings).unwrap();

        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE persistence_update_counts (table_name TEXT PRIMARY KEY, updates INTEGER NOT NULL DEFAULT 0);
                 INSERT INTO persistence_update_counts(table_name) VALUES ('setting_enabled'), ('setting_strategies');
                 CREATE TRIGGER count_enabled_update AFTER UPDATE ON setting_enabled BEGIN
                    UPDATE persistence_update_counts SET updates = updates + 1 WHERE table_name = 'setting_enabled';
                 END;
                 CREATE TRIGGER count_strategies_update AFTER UPDATE ON setting_strategies BEGIN
                    UPDATE persistence_update_counts SET updates = updates + 1 WHERE table_name = 'setting_strategies';
                 END;",
            )
            .unwrap();
        drop(connection);

        settings.enabled = true;
        persist_settings_snapshot(&path, &settings).unwrap();

        let connection = rusqlite::Connection::open(&path).unwrap();
        let enabled_updates: i64 = connection
            .query_row(
                "SELECT updates FROM persistence_update_counts WHERE table_name='setting_enabled'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let unchanged_updates: i64 = connection
            .query_row(
                "SELECT updates FROM persistence_update_counts WHERE table_name='setting_strategies'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(enabled_updates, 1);
        assert_eq!(unchanged_updates, 0);
        assert!(read_settings_database(&path).unwrap().unwrap().enabled);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn restored_open_trade_keeps_operational_and_scalar_state_without_price_paths() {
        let path = temporary_database_path();
        let mut settings = Settings::default();
        let position = TraderPosition {
            quantity: 2.0,
            average_entry_price: 100.0,
            trade_id: Some("trade-restart".into()),
            entry_timestamp_ms: 1_000,
            stop_loss_percent: Some(0.5),
            take_profit_percent: Some(1.0),
            trailing_peak_return_percent: Some(0.8),
            profit_protection_peak_return_percent: Some(0.7),
            breakeven_protection_activated: true,
            running_mfe_percent: Some(1.2),
            running_mae_percent: Some(-0.4),
            running_mfe_at_ms: Some(2_000),
            running_mae_at_ms: Some(1_500),
            excursion_continuity_complete: true,
            initial_risk_reference: Some(InitialRiskReference {
                schema_version: 1,
                quote_currency: Some("USDT".into()),
                stop_loss_percent: Some(0.5),
                quote_amount: Some(1.0),
                fill_ids: vec!["pm-fill:v1:paper:17".into()],
                status: "complete".into(),
            }),
            ..TraderPosition::default()
        };
        settings
            .strategy_positions
            .entry("BTC-USDT".into())
            .or_default()
            .insert("momentum".into(), position);
        persist_durable_settings_snapshot(&path, &settings).unwrap();

        let mut restored = read_settings_database(&path).unwrap().unwrap();
        let restored_position = &restored.strategy_positions["BTC-USDT"]["momentum"];
        assert_eq!(restored_position.quantity, 2.0);
        assert_eq!(restored_position.stop_loss_percent, Some(0.5));
        assert_eq!(restored_position.take_profit_percent, Some(1.0));
        assert_eq!(restored_position.trailing_peak_return_percent, Some(0.8));
        assert!(restored_position.breakeven_protection_activated);
        assert_eq!(restored_position.running_mfe_percent, Some(1.2));
        assert_eq!(restored_position.running_mae_percent, Some(-0.4));
        assert!(restored_position.excursion_continuity_uncertain);
        assert!(!restored_position.excursion_continuity_complete);
        let snapshot = serde_json::to_value(&restored).unwrap();
        assert!(
            snapshot["strategy_positions"]["BTC-USDT"]["momentum"]
                .get("price_path")
                .is_none()
        );

        persist_durable_settings_snapshot(&path, &restored).unwrap();
        restored = read_settings_database(&path).unwrap().unwrap();
        let restored_position = &restored.strategy_positions["BTC-USDT"]["momentum"];
        assert_eq!(restored_position.running_mfe_percent, Some(1.2));
        assert!(restored_position.excursion_continuity_uncertain);
        assert!(
            serde_json::to_string(&restored)
                .unwrap()
                .find("price_path\":[")
                .is_none()
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn restored_post_exit_schedule_survives_without_historical_path_state() {
        let path = temporary_database_path();
        let mut settings = Settings::default();
        settings.post_exit_observations.push(serde_json::json!({
            "event_id":"exit-timing:canonical-trade",
            "trade_id":"canonical-trade",
            "symbol":"ADA-USDT",
            "exit_timestamp_ms":10_000,
            "observe_at_ms":1_810_000,
            "next_sample_at_ms":10_000,
            "restart_interrupted":false,
            "elapsed_observation_ms":5000,
            "target_horizon_ms":1_800_000,
            "collection_progress_percent":0.2777,
            "collection_status":"collecting",
            "extended_excursion":{"net_mfe_percent":0.42,"net_mae_percent":-0.11,"net_status":"source_costed"},
            "price_path":[]
        }));
        persist_durable_settings_snapshot(&path, &settings).unwrap();

        let restored = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(restored.post_exit_observations.len(), 1);
        let tracker = &restored.post_exit_observations[0];
        assert_eq!(tracker["event_id"], "exit-timing:canonical-trade");
        assert_eq!(tracker["trade_id"], "canonical-trade");
        assert_eq!(tracker["observe_at_ms"], 1_810_000);
        assert!(tracker.get("next_sample_at_ms").is_none());
        assert!(tracker.get("restart_interrupted").is_none());
        assert!(tracker.get("elapsed_observation_ms").is_none());
        assert!(tracker.get("collection_progress_percent").is_none());
        assert!(tracker.get("extended_excursion").is_none());
        assert!(tracker.get("price_path").is_none());

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn durable_reservation_and_learning_event_reuse_ids_after_sqlite_restart() {
        let path = temporary_database_path();
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = path.clone();
        let first = {
            let mut settings = state.settings.lock().await;
            let first = canonical_lifecycle_identity_for_reservation(
                &mut settings,
                "durable-decision",
                Some("profile-v1".into()),
                None,
                None,
                None,
                None,
                false,
                None,
                None,
            )
            .unwrap();
            record_strategy_trade_outcome(
                &mut settings,
                "BTC-USDT",
                Some("live-momentum"),
                Some("durable-context"),
                false,
                1.25,
                Some(0.8),
                Some(&serde_json::json!({"strategy_parameters": {"minimum_momentum": 0.003}})),
                Some("durable-decision"),
                None,
            );
            first
        };
        request_settings_persist(&state).unwrap();
        persist_settings_snapshot_durable(&state).await.unwrap();

        let mut restarted = read_settings_database(&path).unwrap().unwrap();
        let retried = canonical_lifecycle_identity_for_reservation(
            &mut restarted,
            "durable-decision",
            Some("profile-v1".into()),
            None,
            None,
            None,
            None,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(retried, first);
        assert_eq!(restarted.canonical_lifecycle_sequence, 1);
        let Some(FeedbackEvent::TradeOutcome {
            schema_version,
            trade_id,
            opportunity_id,
            episode_id,
            execution_mode,
            entry_policy,
            source,
            ..
        }) = restarted.feedback_outbox.first()
        else {
            panic!("persisted canonical Learning event is missing")
        };
        assert_eq!(*schema_version, Some(1));
        assert_eq!(trade_id.as_deref(), Some(first.trade_id.as_str()));
        assert_eq!(
            opportunity_id.as_deref(),
            Some(first.opportunity_id.as_str())
        );
        assert_eq!(episode_id.as_deref(), Some(first.episode_id.as_str()));
        assert_eq!(execution_mode.as_deref(), Some("paper"));
        assert_eq!(entry_policy.as_deref(), Some("strict"));
        assert_eq!(source.as_deref(), Some("auto_trader_entry_reservation"));

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn concurrent_durable_waiters_share_the_newest_snapshot_commit() {
        let path = temporary_database_path();
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = path.clone();
        {
            let mut settings = state.settings.lock().await;
            settings.last_decision = "reservation batch is durable".to_owned();
            request_settings_persist(&state).unwrap();
            request_settings_persist(&state).unwrap();
        }

        let (first, second) = tokio::join!(
            persist_settings_snapshot_durable(&state),
            persist_settings_snapshot_durable(&state),
        );
        first.unwrap();
        second.unwrap();
        assert_eq!(
            state
                .settings_persist_durable_revision
                .load(Ordering::Acquire),
            2
        );
        let timings = state.settings_persist_timings_ms.lock().unwrap();
        assert_eq!(
            timings
                .get("durable_snapshot_write")
                .map(Vec::len)
                .unwrap_or_default(),
            1,
            "one committed snapshot should satisfy concurrent callers whose mutations it contains"
        );
        drop(timings);
        let restored = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(restored.last_decision, "reservation batch is durable");

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn failed_durable_snapshot_does_not_advance_committed_revision() {
        let blocker = temporary_database_path();
        std::fs::write(&blocker, b"parent path is a file").unwrap();
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = blocker.join("auto_trader_state.json");
        {
            let mut settings = state.settings.lock().await;
            settings.last_decision = "must remain uncommitted".to_owned();
            request_settings_persist(&state).unwrap();
        }

        assert!(persist_settings_snapshot_durable(&state).await.is_err());
        assert_eq!(
            state
                .settings_persist_durable_revision
                .load(Ordering::Acquire),
            0,
            "failed SQLite durability must not publish the target revision"
        );
        let _ = std::fs::remove_file(blocker);
    }

    #[tokio::test]
    async fn prepared_older_snapshot_cannot_overwrite_a_newer_durable_revision() {
        let path = temporary_database_path();
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = path.clone();

        let mut newer = Settings::default();
        newer.last_decision = "newer revision".to_owned();
        persist_durable_settings_snapshot(&path, &newer).unwrap();
        state
            .settings_persist_durable_revision
            .store(2, Ordering::Release);

        let mut stale = Settings::default();
        stale.last_decision = "stale revision".to_owned();
        commit_prepared_durable_snapshot(&state, 1, stale)
            .await
            .unwrap();

        let restored = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(restored.last_decision, "newer revision");
        assert_eq!(
            state
                .settings_persist_durable_revision
                .load(Ordering::Acquire),
            2,
            "a superseded prepared snapshot must not change the durable revision"
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn legacy_settings_migration_discards_paths_and_preserves_operational_state() {
        let path = temporary_database_path();
        let mut settings = Settings::default();
        settings.positions.insert(
            "BTC-USDT".into(),
            TraderPosition {
                quantity: 1.0,
                average_entry_price: 100.0,
                entry_timestamp_ms: 1_000,
                stop_loss_percent: Some(0.5),
                take_profit_percent: Some(1.0),
                ..TraderPosition::default()
            },
        );
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE auto_trader_state (id INTEGER PRIMARY KEY, payload BLOB NOT NULL);",
            )
            .unwrap();
        let mut legacy_payload = serde_json::to_value(&settings).unwrap();
        legacy_payload["positions"]["BTC-USDT"]["price_path"] = serde_json::json!([
            {"timestamp":1000,"bid":99.0,"ask":101.0},
            {"timestamp":2000,"bid":100.0,"ask":102.0}
        ]);
        connection
            .execute(
                "INSERT INTO auto_trader_state VALUES(1,?1)",
                [rmp_serde::to_vec_named(&legacy_payload).unwrap()],
            )
            .unwrap();
        drop(connection);

        let loaded = read_settings_database(&path).unwrap().unwrap();
        let restored = loaded.positions.get("BTC-USDT").unwrap();
        assert_eq!(restored.quantity, 1.0);
        assert_eq!(restored.average_entry_price, 100.0);
        assert_eq!(restored.stop_loss_percent, Some(0.5));
        assert_eq!(restored.take_profit_percent, Some(1.0));
        assert!(restored.excursion_continuity_uncertain);
        assert!(!restored.excursion_continuity_complete);
        assert!(
            serde_json::to_value(&loaded).unwrap()["positions"]["BTC-USDT"]
                .get("price_path")
                .is_none()
        );

        let connection = rusqlite::Connection::open(&path).unwrap();
        let old_table: i64 = connection.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='auto_trader_state'",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(old_table, 0);
        let normalized: String = connection
            .query_row(
                "SELECT value FROM setting_positions WHERE id=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!normalized.contains("\"price_path\":["));
        assert!(!normalized.contains("\"bid\":99.0"));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn normalized_dated_carry_rows_round_trip() {
        let path = temporary_database_path();
        let candidate = DatedCarryCandidate {
            spot_symbol: "BTCUSDT".into(),
            future_symbol: "BTCUSDT_261225".into(),
            expiry_ms: 1_800_000_000_000,
            days_to_expiry: 30.0,
            quantity: 0.01,
            spot_ask: 100_000.0,
            future_bid: 101_000.0,
            spot_bid: 99_999.0,
            future_ask: 101_001.0,
            basis_percent: 1.0,
            net_after_budget_percent: 0.5,
            eligible: true,
            reason: "positive basis".into(),
        };
        let book = DatedCarryBook {
            enabled: true,
            max_spot_notional_usdt: 2_500.0,
            candidates: vec![candidate.clone()],
            positions: vec![DatedCarryPosition {
                spot_symbol: candidate.spot_symbol.clone(),
                future_symbol: candidate.future_symbol.clone(),
                expiry_ms: candidate.expiry_ms,
                entry_ms: 1_700_000_000_000,
                quantity: 0.01,
                spot_entry_price: 100_050.0,
                future_entry_price: 100_950.0,
                entry_fees: 1.5,
                status: "open".into(),
                spot_exit_twap: None,
                settlement_price: None,
                net_pnl_usdt: None,
                settlement_source: None,
                spot_mark_bid: Some(99_999.0),
                future_mark_ask: Some(101_001.0),
                spot_leg_pnl_usdt: Some(-0.51),
                future_leg_pnl_usdt: Some(-0.51),
                estimated_exit_fees_usdt: Some(1.52),
                estimated_exit_slippage_usdt: Some(1.01),
                marked_net_pnl_usdt: Some(-4.55),
                mark_checked_at_ms: Some(1_700_000_100_000),
                closed_at_ms: None,
            }],
            checked_at_ms: 1_700_000_100_000,
            last_error: Some("recoverable scan warning".into()),
        };

        persist_dated_carry_book(&path, &book).unwrap();
        let loaded = read_dated_carry_database(&path).unwrap().unwrap();
        assert_eq!(
            serde_json::to_value(&loaded).unwrap(),
            serde_json::to_value(&book).unwrap()
        );

        let connection = rusqlite::Connection::open(&path).unwrap();
        let candidate_columns: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('dated_carry_candidates')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(candidate_columns, 13);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}

fn record_settings_persist_sample(
    timings: &std::sync::Mutex<BTreeMap<String, Vec<f64>>>,
    phase: &str,
    elapsed_ms: f64,
) {
    if let Ok(mut timings) = timings.lock() {
        let values = timings.entry(phase.to_owned()).or_default();
        values.push(elapsed_ms);
        if values.len() > 500 {
            values.remove(0);
        }
    }
}

#[derive(Clone, Copy)]
struct PreviousSettingsWriter {
    id: u64,
    phase: &'static str,
    hold_ms: Option<f64>,
}

#[derive(Clone, Copy)]
struct SettingsWriterAcquisitionTrace {
    holder_id: u64,
    predecessor: Option<PreviousSettingsWriter>,
}

fn settings_writer_predecessors()
-> &'static std::sync::Mutex<std::collections::HashMap<usize, PreviousSettingsWriter>> {
    static PREDECESSORS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, PreviousSettingsWriter>>,
    > = std::sync::OnceLock::new();
    PREDECESSORS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn next_settings_writer_id() -> &'static std::sync::atomic::AtomicU64 {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    &NEXT_ID
}

/// Record the operation that held this serialized writer lock immediately
/// before the current acquisition, along with a per-process holder ID. This
/// makes lock-wait samples attributable without changing serialization.
fn record_settings_writer_predecessor(
    lock: &Arc<tokio::sync::Mutex<()>>,
    timings: &std::sync::Mutex<BTreeMap<String, Vec<f64>>>,
    wait_phase: &str,
    wait_ms: f64,
    holder_phase: &'static str,
) -> SettingsWriterAcquisitionTrace {
    let lock_key = Arc::as_ptr(lock) as usize;
    let holder_id = next_settings_writer_id().fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let previous = {
        let mut predecessors = settings_writer_predecessors()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let previous = predecessors.insert(
            lock_key,
            PreviousSettingsWriter {
                id: holder_id,
                phase: holder_phase,
                hold_ms: None,
            },
        );
        // AutoTrader states may be created repeatedly in tests or long-lived
        // hosts; keep this diagnostic side table bounded.
        if predecessors.len() > 128 {
            if let Some(stale_key) = predecessors.keys().copied().find(|key| *key != lock_key) {
                predecessors.remove(&stale_key);
            }
        }
        previous
    };
    if let Some(previous) = previous {
        record_settings_persist_sample(
            timings,
            &format!("{wait_phase}_after_{}", previous.phase),
            wait_ms,
        );
        record_settings_persist_sample(
            timings,
            &format!("{wait_phase}_predecessor_holder_id"),
            previous.id as f64,
        );
        if let Some(hold_ms) = previous.hold_ms {
            record_settings_persist_sample(
                timings,
                &format!("{wait_phase}_predecessor_hold_ms"),
                hold_ms,
            );
        }
    }
    record_settings_persist_sample(
        timings,
        &format!("{wait_phase}_holder_id"),
        holder_id as f64,
    );
    SettingsWriterAcquisitionTrace {
        holder_id,
        predecessor: previous,
    }
}

fn record_settings_writer_holder_completion(lock_key: usize, holder_id: u64, hold_ms: f64) {
    let mut predecessors = settings_writer_predecessors()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(holder) = predecessors.get_mut(&lock_key)
        && holder.id == holder_id
    {
        holder.hold_ms = Some(hold_ms);
    }
}

struct SettingsPersistWriterLockTiming {
    timings: Arc<std::sync::Mutex<BTreeMap<String, Vec<f64>>>>,
    phase: &'static str,
    lock_key: usize,
    holder_id: u64,
    started_at: Instant,
}

impl SettingsPersistWriterLockTiming {
    fn new(
        timings: Arc<std::sync::Mutex<BTreeMap<String, Vec<f64>>>>,
        phase: &'static str,
        lock: &Arc<tokio::sync::Mutex<()>>,
        holder_id: u64,
    ) -> Self {
        Self {
            timings,
            phase,
            lock_key: Arc::as_ptr(lock) as usize,
            holder_id,
            started_at: Instant::now(),
        }
    }
}

impl Drop for SettingsPersistWriterLockTiming {
    fn drop(&mut self) {
        let hold_ms = self.started_at.elapsed().as_secs_f64() * 1_000.0;
        record_settings_persist_sample(&self.timings, self.phase, hold_ms);
        record_settings_writer_holder_completion(self.lock_key, self.holder_id, hold_ms);
    }
}

fn request_settings_persist(state: &AutoTraderState) -> Result<(), (StatusCode, String)> {
    state
        .settings_persist_revision
        .fetch_add(1, Ordering::AcqRel);
    state.settings_persist_notify.notify_one();
    let _ = state.state_updates.send(());
    Ok(())
}

#[cfg(test)]
mod entry_diagnostic_history_persistence_tests {
    use super::*;

    fn diagnostic(cycle_id: &str, timestamp_ms: u64) -> LatestEntryDiagnostic {
        serde_json::from_value(serde_json::json!({
            "cycleId": cycle_id,
            "timestampMs": timestamp_ms,
            "timestampBasis": "auto_trader_observed_at",
            "workerEventIds": [],
            "candidateDecisionIds": [],
            "gateCounts": [],
            "candidateGateCounts": [],
            "candidateCoverage": {
                "state": "complete",
                "retained": 0,
                "observed": 0,
                "truncated": false
            },
            "candidateDetails": [],
            "outcome": "no_signals",
            "rawSignalCount": 0,
            "allowedSignalCount": 0,
            "strategyCandidateCount": 0,
            "freshDirectionalCandidateCount": 0,
            "staleCandidateCount": 0,
            "nonDirectionalCandidateCount": 0,
            "positionBlockedCandidateCount": 0,
            "strategyRejectedCandidateCount": 0,
            "evidencePresentCandidateCount": 0,
            "eligibleCandidateCount": null,
            "rejectedCandidateCount": 0,
            "selectedCandidateCount": 0,
            "orderAttemptCount": 0,
            "submittedOrderCount": 0,
            "fillConfirmed": false,
            "primaryGateId": null,
            "primaryBlocker": null,
            "detail": "test"
        }))
        .unwrap()
    }

    fn candidate(decision_id: &str, padding: &str) -> EntryCandidateDiagnostic {
        serde_json::from_value(serde_json::json!({
            "decisionId": decision_id,
            "workerEventId": null,
            "workerEventTimestampMs": null,
            "profileId": "profile",
            "symbol": "BTC-USDT",
            "strategy": "live-momentum",
            "stage": "prepared_candidate",
            "selectionMode": null,
            "strictEligibility": true,
            "exploratoryEligibility": false,
            "observed": {"padding": padding},
            "required": {},
            "checks": {},
            "evidenceContract": {},
            "measurements": [],
            "reasons": []
        }))
        .unwrap()
    }

    #[test]
    fn bounded_entry_diagnostic_history_survives_settings_restart_round_trip() {
        let path = std::env::temp_dir().join(format!(
            "auto-trader-entry-diagnostics-{}.sqlite",
            std::process::id()
        ));
        let mut settings = Settings::default();
        settings.entry_diagnostic_history = vec![diagnostic("cycle-a", 10)];
        persist_settings_snapshot(&path, &settings).unwrap();
        let restored = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(restored.entry_diagnostic_history.len(), 1);
        assert_eq!(restored.entry_diagnostic_history[0].cycle_id, "cycle-a");
        let restored_summary =
            GapSummary::with_entry_diagnostic_history(restored.entry_diagnostic_history);
        assert_eq!(restored_summary.entry_diagnostic_history.len(), 1);

        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("entry_diagnostic_history");
        let legacy: Settings = serde_json::from_value(legacy).unwrap();
        assert!(legacy.entry_diagnostic_history.is_empty());
        assert_eq!(
            legacy.entry_diagnostic_history_checkpoint_requested_cycles,
            0
        );
        assert_eq!(
            legacy.entry_diagnostic_history_checkpoint_requested_bytes,
            0
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn entry_diagnostic_checkpoint_is_throttled_and_uses_existing_persist_worker() {
        let state = benchmark_snapshot_state(Settings::default());
        *state.gap_summary.lock().unwrap() =
            GapSummary::with_entry_diagnostic_history(vec![diagnostic("cycle-a", 10)]);
        request_entry_diagnostic_history_persist_if_due(&state)
            .await
            .unwrap();
        let first_revision = state.settings_persist_revision.load(Ordering::Acquire);
        assert_eq!(first_revision, 1);
        assert_eq!(
            state.settings.lock().await.entry_diagnostic_history[0].cycle_id,
            "cycle-a"
        );
        assert_eq!(
            state
                .settings
                .lock()
                .await
                .entry_diagnostic_history_checkpoint_requested_through_ms,
            Some(10)
        );

        *state.gap_summary.lock().unwrap() =
            GapSummary::with_entry_diagnostic_history(vec![diagnostic("cycle-b", 20)]);
        request_entry_diagnostic_history_persist_if_due(&state)
            .await
            .unwrap();
        assert_eq!(
            state.settings_persist_revision.load(Ordering::Acquire),
            first_revision
        );
        assert_eq!(
            state.settings.lock().await.entry_diagnostic_history[0].cycle_id,
            "cycle-a"
        );
    }

    #[test]
    fn persisted_entry_history_is_byte_bounded_and_keeps_recent_cycles() {
        let padding = "x".repeat(512);
        let history = (0..20)
            .map(|cycle| {
                let mut item = diagnostic(&format!("cycle-{cycle}"), cycle + 1);
                item.candidate_details = (0..128)
                    .map(|candidate_index| {
                        candidate(&format!("decision-{candidate_index}"), &padding)
                    })
                    .collect();
                item.candidate_coverage = CandidateDiagnosticCoverage {
                    state: CandidateDiagnosticCoverageState::Complete,
                    retained: 128,
                    observed: Some(128),
                    truncated: false,
                };
                item
            })
            .collect::<Vec<_>>();
        let persisted = bounded_persisted_entry_diagnostic_history(&history);
        let bytes = serde_json::to_vec(&persisted).unwrap().len();

        assert!(bytes <= MAX_PERSISTED_ENTRY_DIAGNOSTIC_HISTORY_BYTES);
        assert!(persisted.len() < history.len());
        assert_eq!(persisted.last().unwrap().cycle_id, "cycle-19");
        assert!(persisted.iter().any(|item| {
            item.candidate_coverage.truncated
                && item.candidate_coverage.state == CandidateDiagnosticCoverageState::Bounded
        }));
    }
}

const SETTINGS_PERSIST_DURABLE_BATCH_WINDOW: Duration = Duration::from_millis(1);

struct DurableSnapshotWaiter(Arc<AtomicU64>);

impl Drop for DurableSnapshotWaiter {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Persist a settings snapshot under the same serialized writer lock used by
/// the coalescing worker, and return only after its SQLite transaction commits.
/// Entry reservations use this before external order submission so a restart
/// can retry with the same canonical client order ID.
async fn persist_settings_snapshot_durable(
    state: &AutoTraderState,
) -> Result<(), (StatusCode, String)> {
    // Let a small cohort of concurrent reservation/fill callers join one
    // snapshot transaction. The committed Settings snapshot carries all
    // revisions visible under the Settings mutex, so each waiter whose
    // mutation is included can return after the same durable commit.
    let notified = state.settings_persist_batch_notify.notified();
    let waiter_counter = Arc::clone(&state.settings_persist_durable_waiters);
    let previous_waiters = waiter_counter.fetch_add(1, Ordering::AcqRel);
    let _waiter = DurableSnapshotWaiter(waiter_counter);
    if previous_waiters == 0 {
        let _ = tokio::time::timeout(SETTINGS_PERSIST_DURABLE_BATCH_WINDOW, notified).await;
    } else {
        state.settings_persist_batch_notify.notify_one();
    }
    let write_lock = Arc::clone(&state.settings_persist_write_lock);
    let write_lock_wait_started = Instant::now();
    let write_guard = Arc::clone(&write_lock).lock_owned().await;
    let durable_lock_wait_ms = write_lock_wait_started.elapsed().as_secs_f64() * 1_000.0;
    let writer_trace = record_settings_writer_predecessor(
        &write_lock,
        &state.settings_persist_timings_ms,
        "durable_writer_lock_wait",
        durable_lock_wait_ms,
        "durable_entry_snapshot",
    );
    let writer_lock_hold = SettingsPersistWriterLockTiming::new(
        Arc::clone(&state.settings_persist_timings_ms),
        "durable_snapshot_capture_lock_hold",
        &write_lock,
        writer_trace.holder_id,
    );
    record_settings_persist_sample(
        &state.settings_persist_timings_ms,
        "durable_writer_lock_wait",
        durable_lock_wait_ms,
    );
    let settings_lock_wait_started = Instant::now();
    let settings_guard = Arc::clone(&state.settings).lock_owned().await;
    record_settings_persist_sample(
        &state.settings_persist_timings_ms,
        "durable_settings_mutex_wait",
        settings_lock_wait_started.elapsed().as_secs_f64() * 1_000.0,
    );
    let target_revision = state.settings_persist_revision.load(Ordering::Acquire);
    if target_revision
        <= state
            .settings_persist_durable_revision
            .load(Ordering::Acquire)
    {
        return Ok(());
    }
    // Clone immediately on the acquiring runtime worker. Sending the owned
    // guard to spawn_blocking can leave the shared Settings mutex held while
    // waiting for blocking-pool scheduling, amplifying unrelated decision
    // lock waits. The clone is pure and this short critical section contains
    // no I/O or further awaits.
    let snapshot_started = Instant::now();
    let snapshot = settings_guard.clone();
    record_settings_persist_sample(
        &state.settings_persist_timings_ms,
        "durable_settings_mutex_hold",
        snapshot_started.elapsed().as_secs_f64() * 1_000.0,
    );
    drop(settings_guard);
    record_settings_persist_sample(
        &state.settings_persist_timings_ms,
        "durable_snapshot_copy",
        snapshot_started.elapsed().as_secs_f64() * 1_000.0,
    );
    drop(writer_lock_hold);
    drop(write_guard);

    commit_prepared_durable_snapshot(state, target_revision, snapshot).await
}

/// Commit a previously copied snapshot only while its revision is still newer
/// than the latest durable revision. The transaction writes changed normalized
/// fields and their format marker together, preserving atomic restart recovery.
async fn commit_prepared_durable_snapshot(
    state: &AutoTraderState,
    target_revision: u64,
    snapshot: Settings,
) -> Result<(), (StatusCode, String)> {
    let revision_attempt_started = Instant::now();
    let write_lock = Arc::clone(&state.settings_persist_write_lock);
    let write_lock_wait_started = Instant::now();
    let write_guard = Arc::clone(&write_lock).lock_owned().await;
    let durable_lock_wait_ms = write_lock_wait_started.elapsed().as_secs_f64() * 1_000.0;
    let writer_trace = record_settings_writer_predecessor(
        &write_lock,
        &state.settings_persist_timings_ms,
        "durable_writer_lock_wait",
        durable_lock_wait_ms,
        "durable_snapshot_commit",
    );
    let writer_lock_hold = SettingsPersistWriterLockTiming::new(
        Arc::clone(&state.settings_persist_timings_ms),
        "durable_writer_lock_hold",
        &write_lock,
        writer_trace.holder_id,
    );
    record_settings_persist_sample(
        &state.settings_persist_timings_ms,
        "durable_writer_lock_wait",
        durable_lock_wait_ms,
    );
    if target_revision
        <= state
            .settings_persist_durable_revision
            .load(Ordering::Acquire)
    {
        record_settings_persist_sample(
            &state.settings_persist_timings_ms,
            "durable_snapshot_preparation_superseded",
            1.0,
        );
        record_settings_persist_sample(
            &state.settings_persist_timings_ms,
            "durable_snapshot_revision_rejected_age_ms",
            revision_attempt_started.elapsed().as_secs_f64() * 1_000.0,
        );
        drop(writer_lock_hold);
        drop(write_guard);
        return Ok(());
    }
    let path = state.settings_path.clone();
    let write_started = Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        persist_normalized_durable_settings_snapshot(&path, &snapshot)
    })
    .await
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if result.is_err() {
        record_settings_persist_sample(
            &state.settings_persist_timings_ms,
            "durable_snapshot_commit_rejected",
            1.0,
        );
        record_settings_persist_sample(
            &state.settings_persist_timings_ms,
            "durable_snapshot_commit_rejected_age_ms",
            revision_attempt_started.elapsed().as_secs_f64() * 1_000.0,
        );
    } else {
        record_settings_persist_sample(
            &state.settings_persist_timings_ms,
            "durable_snapshot_commit_accepted_age_ms",
            revision_attempt_started.elapsed().as_secs_f64() * 1_000.0,
        );
    }
    record_settings_persist_sample(
        &state.settings_persist_timings_ms,
        "durable_snapshot_write",
        write_started.elapsed().as_secs_f64() * 1_000.0,
    );
    if let Ok(metrics) = &result {
        record_durable_snapshot_metrics(&state.settings_persist_timings_ms, *metrics);
        state
            .settings_persist_durable_revision
            .store(target_revision, Ordering::Release);
    }
    drop(writer_lock_hold);
    drop(write_guard);
    result.map(|_| ())
}

fn record_durable_snapshot_metrics(
    timings: &std::sync::Mutex<BTreeMap<String, Vec<f64>>>,
    metrics: DurableSnapshotPersistenceMetrics,
) {
    record_settings_persist_sample(
        timings,
        "durable_snapshot_field_serialization_bytes",
        metrics.field_serialization_bytes as f64,
    );
    record_settings_persist_sample(
        timings,
        "durable_snapshot_normalized_field_write_bytes",
        metrics.field_write_bytes as f64,
    );
    record_settings_persist_sample(
        timings,
        "durable_snapshot_pruned_intents",
        metrics.pruned_intents as f64,
    );
    record_settings_persist_sample(timings, "durable_snapshot_prune", metrics.prune_ms);
    record_settings_persist_sample(
        timings,
        "durable_snapshot_transaction",
        metrics.transaction_ms,
    );
}

// Persist scalar running MFE/MAE checkpoints through the existing Settings
// snapshot writer. No quote history is accumulated or written.
const RUNNING_EXCURSION_PERSIST_INTERVAL: Duration = Duration::from_secs(5);
const SETTINGS_PERSIST_COALESCE_WINDOW: Duration = Duration::from_millis(250);
const SETTINGS_NORMALIZED_PROJECTION_INTERVAL: Duration = Duration::from_secs(60);

const ENTRY_DIAGNOSTIC_HISTORY_PERSIST_INTERVAL: Duration = Duration::from_secs(60);
const MAX_PERSISTED_ENTRY_DIAGNOSTIC_HISTORY_BYTES: usize = 1_000_000;

fn bounded_persisted_entry_diagnostic_history(
    history: &[LatestEntryDiagnostic],
) -> Vec<LatestEntryDiagnostic> {
    let mut selected = Vec::new();
    let mut used_bytes: usize = 0;
    'history: for diagnostic in history.iter().rev() {
        let mut item = diagnostic.clone();
        loop {
            let encoded_size = serde_json::to_vec(&item).map_or(usize::MAX, |bytes| bytes.len());
            if encoded_size <= MAX_PERSISTED_ENTRY_DIAGNOSTIC_HISTORY_BYTES
                && used_bytes.saturating_add(encoded_size)
                    <= MAX_PERSISTED_ENTRY_DIAGNOSTIC_HISTORY_BYTES
            {
                used_bytes += encoded_size;
                selected.push(item);
                break;
            }
            if item.candidate_details.is_empty() {
                break 'history;
            }
            let retained = item.candidate_details.len() / 2;
            item.candidate_details.truncate(retained);
            item.candidate_coverage.retained = retained;
            item.candidate_coverage.truncated = true;
            item.candidate_coverage.state = CandidateDiagnosticCoverageState::Bounded;
        }
        if used_bytes >= MAX_PERSISTED_ENTRY_DIAGNOSTIC_HISTORY_BYTES {
            break;
        }
    }
    selected.reverse();
    selected
}

async fn request_entry_diagnostic_history_persist_if_due(
    state: &AutoTraderState,
) -> Result<(), (StatusCode, String)> {
    let now = Instant::now();
    {
        let mut last_requested = state
            .entry_diagnostic_history_last_checkpoint_requested_at
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if last_requested.is_some_and(|last| {
            now.duration_since(last) < ENTRY_DIAGNOSTIC_HISTORY_PERSIST_INTERVAL
        }) {
            return Ok(());
        }
        *last_requested = Some(now);
    }

    let history = state
        .gap_summary
        .lock()
        .map(|summary| summary.entry_diagnostic_history.clone())
        .unwrap_or_default();
    if history.is_empty() {
        return Ok(());
    }

    let checkpoint_history = bounded_persisted_entry_diagnostic_history(&history);
    let checkpoint_through_ms = checkpoint_history
        .iter()
        .map(|diagnostic| diagnostic.timestamp_ms)
        .max();
    let checkpoint_bytes = serde_json::to_vec(&checkpoint_history)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let mut settings = state.settings.lock().await;
    let unchanged = settings.entry_diagnostic_history_checkpoint_requested_through_ms
        == checkpoint_through_ms
        && serde_json::to_vec(&settings.entry_diagnostic_history)
            .is_ok_and(|saved| saved == checkpoint_bytes);
    if unchanged {
        return Ok(());
    }
    settings.entry_diagnostic_history_checkpoint_requested_through_ms = checkpoint_through_ms;
    settings.entry_diagnostic_history = checkpoint_history;
    settings.entry_diagnostic_history_checkpoint_requested_cycles =
        settings.entry_diagnostic_history.len();
    settings.entry_diagnostic_history_checkpoint_requested_bytes = checkpoint_bytes.len();
    drop(settings);
    request_settings_persist(state)
}

fn request_running_excursion_persist_if_due(
    state: &AutoTraderState,
) -> Result<(), (StatusCode, String)> {
    let now = Instant::now();
    let mut last_persisted = state
        .running_excursion_last_checkpoint_requested_at
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if last_persisted
        .is_none_or(|last| now.duration_since(last) >= RUNNING_EXCURSION_PERSIST_INTERVAL)
    {
        *last_persisted = Some(now);
        request_settings_persist(state)?;
    }
    Ok(())
}

fn start_settings_persistence_worker(state: &AutoTraderState) {
    let settings = Arc::clone(&state.settings);
    let path = state.settings_path.clone();
    let notify = Arc::clone(&state.settings_persist_notify);
    let write_lock = Arc::clone(&state.settings_persist_write_lock);
    let persist_revision = Arc::clone(&state.settings_persist_revision);
    let durable_revision = Arc::clone(&state.settings_persist_durable_revision);
    let durable_waiters = Arc::clone(&state.settings_persist_durable_waiters);
    let timings = Arc::clone(&state.settings_persist_timings_ms);
    tokio::spawn(async move {
        let mut normalized_revision = 0_u64;
        let mut last_normalized_projection = Instant::now();
        loop {
            notify.notified().await;
            tokio::time::sleep(SETTINGS_PERSIST_COALESCE_WINDOW).await;
            let revision_attempt_started = Instant::now();
            let writer_lock_wait_started = Instant::now();
            let write_guard = Arc::clone(&write_lock).lock_owned().await;
            let writer_lock_wait_ms = writer_lock_wait_started.elapsed().as_secs_f64() * 1_000.0;
            let writer_trace = record_settings_writer_predecessor(
                &write_lock,
                &timings,
                "snapshot_writer_lock_wait",
                writer_lock_wait_ms,
                "settings_snapshot",
            );
            record_settings_persist_sample(
                &timings,
                "snapshot_writer_lock_wait",
                writer_lock_wait_ms,
            );
            let writer_lock_hold = SettingsPersistWriterLockTiming::new(
                Arc::clone(&timings),
                "snapshot_writer_lock_hold",
                &write_lock,
                writer_trace.holder_id,
            );
            let lock_wait_started = Instant::now();
            let settings_guard = Arc::clone(&settings).lock_owned().await;
            let target_revision = persist_revision.load(Ordering::Acquire);
            if target_revision <= durable_revision.load(Ordering::Acquire) {
                record_settings_persist_sample(
                    &timings,
                    "settings_snapshot_revision_already_durable",
                    1.0,
                );
                record_settings_persist_sample(
                    &timings,
                    "settings_snapshot_revision_check_age_ms",
                    revision_attempt_started.elapsed().as_secs_f64() * 1_000.0,
                );
                drop(settings_guard);
                drop(writer_lock_hold);
                drop(write_guard);
                continue;
            }
            record_settings_persist_sample(
                &timings,
                "snapshot_lock_wait",
                lock_wait_started.elapsed().as_secs_f64() * 1_000.0,
            );
            let copy_started = Instant::now();
            let settings_snapshot =
                match tokio::task::spawn_blocking(move || settings_guard.clone()).await {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        drop(writer_lock_hold);
                        drop(write_guard);
                        crate::service_log!(
                            "ERROR",
                            "Auto Trader state snapshot copier failed: {error}"
                        );
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        notify.notify_one();
                        continue;
                    }
                };
            record_settings_persist_sample(
                &timings,
                "snapshot_lock_hold",
                copy_started.elapsed().as_secs_f64() * 1_000.0,
            );
            record_settings_persist_sample(
                &timings,
                "snapshot_copy",
                copy_started.elapsed().as_secs_f64() * 1_000.0,
            );
            drop(writer_lock_hold);
            drop(write_guard);
            let writer_lock_wait_started = Instant::now();
            let write_guard = Arc::clone(&write_lock).lock_owned().await;
            let writer_lock_wait_ms = writer_lock_wait_started.elapsed().as_secs_f64() * 1_000.0;
            let writer_trace = record_settings_writer_predecessor(
                &write_lock,
                &timings,
                "snapshot_writer_lock_wait",
                writer_lock_wait_ms,
                "settings_snapshot_commit",
            );
            record_settings_persist_sample(
                &timings,
                "snapshot_writer_lock_wait",
                writer_lock_wait_ms,
            );
            let writer_lock_hold = SettingsPersistWriterLockTiming::new(
                Arc::clone(&timings),
                "snapshot_writer_lock_hold",
                &write_lock,
                writer_trace.holder_id,
            );
            if target_revision <= durable_revision.load(Ordering::Acquire) {
                record_settings_persist_sample(&timings, "snapshot_preparation_superseded", 1.0);
                record_settings_persist_sample(
                    &timings,
                    "settings_snapshot_revision_rejected_age_ms",
                    revision_attempt_started.elapsed().as_secs_f64() * 1_000.0,
                );
                drop(writer_lock_hold);
                drop(write_guard);
                continue;
            }
            let snapshot_path = path.clone();
            let write_started = Instant::now();
            match tokio::task::spawn_blocking(move || {
                persist_normalized_durable_settings_snapshot(&snapshot_path, &settings_snapshot)
            })
            .await
            {
                Ok(Ok(metrics)) => {
                    record_durable_snapshot_metrics(&timings, metrics);
                    durable_revision.store(target_revision, Ordering::Release);
                    record_settings_persist_sample(
                        &timings,
                        "settings_snapshot_commit_accepted_age_ms",
                        revision_attempt_started.elapsed().as_secs_f64() * 1_000.0,
                    );
                    record_settings_persist_sample(
                        &timings,
                        "snapshot_write",
                        write_started.elapsed().as_secs_f64() * 1_000.0,
                    );
                    drop(writer_lock_hold);
                    drop(write_guard);
                    // Normalized setting_* rows remain useful to diagnostic
                    // queries, while recovery reads the atomic durable JSON
                    // snapshot above. Refresh the slower projection during
                    // idle periods so it cannot hold up new durable intents.
                    if target_revision > normalized_revision
                        && last_normalized_projection.elapsed()
                            >= SETTINGS_NORMALIZED_PROJECTION_INTERVAL
                    {
                        if let Ok(projection_guard) = Arc::clone(&write_lock).try_lock_owned() {
                            let writer_trace = record_settings_writer_predecessor(
                                &write_lock,
                                &timings,
                                "normalized_projection_writer_lock_wait",
                                0.0,
                                "normalized_projection",
                            );
                            let projection_lock_hold = SettingsPersistWriterLockTiming::new(
                                Arc::clone(&timings),
                                "normalized_projection_writer_lock_hold",
                                &write_lock,
                                writer_trace.holder_id,
                            );
                            tokio::task::yield_now().await;
                            if durable_waiters.load(Ordering::Acquire) == 0
                                && persist_revision.load(Ordering::Acquire)
                                    == durable_revision.load(Ordering::Acquire)
                            {
                                let settings_guard = Arc::clone(&settings).lock_owned().await;
                                let projection = match tokio::task::spawn_blocking(move || {
                                    settings_guard.clone()
                                })
                                .await
                                {
                                    Ok(projection) => projection,
                                    Err(error) => {
                                        drop(projection_lock_hold);
                                        drop(projection_guard);
                                        crate::service_log!(
                                            "ERROR",
                                            "Auto Trader normalized settings projection snapshot failed: {error}"
                                        );
                                        continue;
                                    }
                                };
                                let path = path.clone();
                                let projection_started = Instant::now();
                                match tokio::task::spawn_blocking(move || {
                                    persist_settings_snapshot_with_metrics(&path, &projection)
                                })
                                .await
                                {
                                    Ok(Ok(metrics)) => {
                                        record_settings_snapshot_metrics(&timings, metrics);
                                        normalized_revision = target_revision;
                                        last_normalized_projection = Instant::now();
                                        record_settings_persist_sample(
                                            &timings,
                                            "normalized_projection_write",
                                            projection_started.elapsed().as_secs_f64() * 1_000.0,
                                        );
                                    }
                                    Ok(Err((_, error))) => crate::service_log!(
                                        "ERROR",
                                        "Auto Trader normalized settings projection failed: {error}"
                                    ),
                                    Err(error) => crate::service_log!(
                                        "ERROR",
                                        "Auto Trader normalized settings projection task failed: {error}"
                                    ),
                                }
                            }
                            drop(projection_lock_hold);
                            drop(projection_guard);
                        }
                    }
                }
                Ok(Err((_, error))) => {
                    record_settings_persist_sample(
                        &timings,
                        "settings_snapshot_commit_rejected",
                        1.0,
                    );
                    record_settings_persist_sample(
                        &timings,
                        "settings_snapshot_commit_rejected_age_ms",
                        revision_attempt_started.elapsed().as_secs_f64() * 1_000.0,
                    );
                    record_settings_persist_sample(
                        &timings,
                        "settings_snapshot_retry_scheduled",
                        1.0,
                    );
                    drop(writer_lock_hold);
                    drop(write_guard);
                    crate::service_log!(
                        "ERROR",
                        "Auto Trader state snapshot write failed: {error}"
                    );
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    notify.notify_one();
                }
                Err(error) => {
                    record_settings_persist_sample(
                        &timings,
                        "settings_snapshot_commit_rejected",
                        1.0,
                    );
                    record_settings_persist_sample(
                        &timings,
                        "settings_snapshot_commit_rejected_age_ms",
                        revision_attempt_started.elapsed().as_secs_f64() * 1_000.0,
                    );
                    record_settings_persist_sample(
                        &timings,
                        "settings_snapshot_retry_scheduled",
                        1.0,
                    );
                    drop(writer_lock_hold);
                    drop(write_guard);
                    crate::service_log!(
                        "ERROR",
                        "Auto Trader state snapshot writer failed: {error}"
                    );
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    notify.notify_one();
                }
            }
        }
    });
}

fn utc_day() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / 86_400;
    days.to_string()
}
fn scheduled_stop_headroom_multiplier(order_type: &str, strategy: Option<&str>) -> f64 {
    let scheduled = order_type.starts_with("Vwap") || order_type.starts_with("Twap");
    if scheduled
        && Strategy::from_name(strategy.unwrap_or_default())
            .is_some_and(Strategy::uses_protective_stops)
    {
        2.0
    } else {
        1.0
    }
}

fn allocated_notional(settings: &impl EntryDecisionSettings) -> f64 {
    let settings = settings.entry_settings();
    allocated_notional_for_category(&settings, None) + settings.dated_carry_reserved_usd.max(0.0)
}

fn allocated_notional_for_symbol(settings: &Settings, symbol: &str) -> f64 {
    let quote_rate = quote_usd_rate(settings, symbol);
    let open_exposure = if let Some(lots) = settings.strategy_positions.get(symbol) {
        lots.values()
            .filter(|position| !position.scout_entry)
            .map(|position| {
                position.quantity.abs() * position.average_entry_price.max(0.0) * quote_rate
            })
            .sum()
    } else {
        settings
            .positions
            .get(symbol)
            .filter(|position| !position.scout_entry)
            .map_or(0.0, |position| {
                position.quantity.abs() * position.average_entry_price.max(0.0) * quote_rate
            })
    };
    let mut pending_exposure = 0.0;
    let mut pending_quantity = 0.0;
    let current_quantity = settings
        .positions
        .get(symbol)
        .filter(|position| !position.scout_entry)
        .map_or(0.0, |position| position.quantity);
    for order in settings.orders.iter().filter(|order| {
        order.symbol == symbol
            && order.purpose == "signal"
            && matches!(
                order.status.as_str(),
                "submitting" | "accepted" | "resting" | "partially_filled"
            )
            && order.quantity > order.filled_quantity + 1e-12
    }) {
        let remaining = (order.quantity - order.filled_quantity).max(0.0);
        if remaining <= 1e-12 {
            continue;
        }
        let direction = if order.side == "buy" { 1.0 } else { -1.0 };
        let net_quantity = current_quantity + pending_quantity;
        let exposure_increase = if net_quantity == 0.0 || net_quantity.signum() == direction {
            remaining
        } else {
            (remaining - net_quantity.abs()).max(0.0)
        };
        let reference_notional = if order.reserved_notional > 0.0 {
            order.reserved_notional
        } else {
            order.average_price.unwrap_or(0.0) * order.quantity * quote_rate
        };
        pending_exposure += reference_notional * exposure_increase / order.quantity;
        pending_quantity += direction * remaining;
    }
    open_exposure + pending_exposure
}

fn allocated_notional_for_category(
    settings: &impl EntryDecisionSettings,
    category: Option<StrategyCategory>,
) -> f64 {
    let settings = settings.entry_settings();
    let open_positions = if let Some(category) = category {
        let mut lots_total = 0.0;
        for (symbol, lots) in settings.strategy_positions {
            for (strategy, position) in lots {
                if strategy_category(Some(strategy)) != category || position.scout_entry {
                    continue;
                }
                let value = position.quantity.abs()
                    * position.average_entry_price.max(0.0)
                    * quote_usd_rate(&settings, symbol);
                lots_total += value
                    * scheduled_stop_headroom_multiplier(
                        &position.entry_order_type,
                        Some(strategy.as_str()),
                    );
            }
        }
        if settings.strategy_positions.is_empty() {
            settings
                .positions
                .iter()
                .filter(|(_, position)| {
                    !position.scout_entry
                        && strategy_category(position.strategy.as_deref()) == category
                })
                .map(|(symbol, position)| {
                    position.quantity.abs()
                        * position.average_entry_price.max(0.0)
                        * quote_usd_rate(&settings, symbol)
                        * scheduled_stop_headroom_multiplier(
                            &position.entry_order_type,
                            position.strategy.as_deref(),
                        )
                })
                .sum()
        } else {
            lots_total
        }
    } else if !settings.strategy_positions.is_empty() {
        settings
            .strategy_positions
            .iter()
            .flat_map(|(symbol, lots)| {
                lots.iter()
                    .filter(|(_, position)| !position.scout_entry)
                    .map(move |(strategy, position)| {
                        let value = position.quantity.abs()
                            * position.average_entry_price.max(0.0)
                            * quote_usd_rate(&settings, symbol);
                        value
                            * scheduled_stop_headroom_multiplier(
                                &position.entry_order_type,
                                Some(strategy.as_str()),
                            )
                    })
            })
            .sum()
    } else {
        settings
            .positions
            .iter()
            .filter(|(_, position)| !position.scout_entry)
            .map(|(symbol, position)| {
                let value = position.quantity.abs()
                    * position.average_entry_price.max(0.0)
                    * quote_usd_rate(&settings, symbol);
                value
                    * scheduled_stop_headroom_multiplier(
                        &position.entry_order_type,
                        position.strategy.as_deref(),
                    )
            })
            .sum()
    };
    let mut pending_exposure = 0.0;
    let mut pending_quantity = BTreeMap::<String, f64>::new();
    let mut pending_category_quantity = BTreeMap::<(String, String), f64>::new();
    for order in settings.orders {
        if matches!(order.purpose.as_str(), "stop-loss" | "scout")
            || !matches!(
                order.status.as_str(),
                "submitting" | "accepted" | "resting" | "partially_filled"
            )
            || order.quantity <= 0.0
        {
            continue;
        }
        let remaining = (order.quantity - order.filled_quantity).max(0.0);
        if remaining <= 1e-12 {
            continue;
        }
        let current_quantity = if let Some(category) = category {
            let category_key = strategy_category_key(category);
            settings
                .strategy_positions
                .get(&order.symbol)
                .map(|lots| {
                    lots.iter()
                        .filter(|(strategy, position)| {
                            !position.scout_entry
                                && strategy_category(Some(strategy.as_str())) == category
                        })
                        .map(|(_, position)| position.quantity)
                        .sum::<f64>()
                })
                .unwrap_or_else(|| {
                    settings
                        .positions
                        .get(&order.symbol)
                        .filter(|position| {
                            !position.scout_entry
                                && strategy_category(position.strategy.as_deref()) == category
                        })
                        .filter(|position| !position.scout_entry)
                        .map(|position| position.quantity)
                        .unwrap_or(0.0)
                })
                + pending_category_quantity
                    .get(&(order.symbol.clone(), category_key.to_owned()))
                    .copied()
                    .unwrap_or(0.0)
        } else {
            settings
                .positions
                .get(&order.symbol)
                .filter(|position| !position.scout_entry)
                .map(|position| position.quantity)
                .unwrap_or(0.0)
                + pending_quantity.get(&order.symbol).copied().unwrap_or(0.0)
        };
        let direction = if order.side == "buy" { 1.0 } else { -1.0 };
        let increase_quantity = if current_quantity == 0.0 || current_quantity.signum() == direction
        {
            remaining
        } else {
            (remaining - current_quantity.abs()).max(0.0)
        };
        if category.is_none_or(|category| strategy_category(order.strategy.as_deref()) == category)
        {
            let reference_notional = if order.reserved_notional > 0.0 {
                order.reserved_notional
            } else {
                order.average_price.unwrap_or(0.0)
                    * order.quantity
                    * quote_usd_rate(&settings, &order.symbol)
            };
            pending_exposure += reference_notional * increase_quantity / order.quantity
                * scheduled_stop_headroom_multiplier(&order.order_type, order.strategy.as_deref());
            if let Some(category) = category {
                *pending_category_quantity
                    .entry((
                        order.symbol.clone(),
                        strategy_category_key(category).to_owned(),
                    ))
                    .or_default() += direction * remaining;
            }
        }
        *pending_quantity.entry(order.symbol.clone()).or_default() += direction * remaining;
    }
    open_positions + pending_exposure
}

fn total_open_position_count(settings: &Settings) -> usize {
    if settings.strategy_positions.is_empty() {
        return settings
            .positions
            .values()
            .filter(|position| position.quantity.abs() > 1e-12 && !position.scout_entry)
            .count();
    }
    settings
        .strategy_positions
        .values()
        .flat_map(|lots| lots.values())
        .filter(|position| position.quantity.abs() > 1e-12 && !position.scout_entry)
        .count()
}

fn category_open_position_count(settings: &Settings, category: StrategyCategory) -> usize {
    if settings.strategy_positions.is_empty() {
        return settings
            .positions
            .values()
            .filter(|position| {
                position.quantity.abs() > 1e-12
                    && !position.scout_entry
                    && strategy_category(position.strategy.as_deref()) == category
            })
            .count();
    }
    settings
        .strategy_positions
        .values()
        .flat_map(|lots| lots.iter())
        .filter(|(strategy, position)| {
            strategy_category(Some(strategy.as_str())) == category
                && position.quantity.abs() > 1e-12
                && !position.scout_entry
        })
        .count()
}

fn category_position_limit(settings: &Settings, category: StrategyCategory) -> usize {
    match category {
        StrategyCategory::Intraday => settings.max_intraday_open_positions,
        StrategyCategory::Daily => settings.max_daily_open_positions,
    }
}

fn is_independent_daily_strategy(strategy: &str) -> bool {
    Strategy::from_name(strategy)
        .is_some_and(|kind| !kind.is_live_insight() && !kind.is_dated_carry())
}

fn enabled_daily_strategy_count(settings: &Settings) -> usize {
    settings
        .strategies
        .iter()
        .filter(|strategy| !strategy.is_live_insight() && !strategy.is_dated_carry())
        .count()
        .max(1)
}

fn allocated_notional_for_candidate(
    settings: &impl EntryDecisionSettings,
    strategy: &str,
    symbol: &str,
) -> f64 {
    let settings = settings.entry_settings();
    candidate_used_notional(&settings, strategy, symbol)
        + candidate_reserved_notional(&settings, strategy, symbol)
}

fn candidate_used_notional(
    settings: &impl EntryDecisionSettings,
    strategy: &str,
    symbol: &str,
) -> f64 {
    let settings = settings.entry_settings();
    let position = settings
        .strategy_positions
        .get(symbol)
        .and_then(|lots| lots.get(strategy))
        .or_else(|| {
            settings.positions.get(symbol).filter(|position| {
                settings.strategy_positions.is_empty()
                    && position.strategy.as_deref() == Some(strategy)
            })
        });
    let open = position
        .filter(|position| !position.scout_entry)
        .map(|position| {
            position.quantity.abs()
                * position.average_entry_price.max(0.0)
                * quote_usd_rate(&settings, symbol)
                * scheduled_stop_headroom_multiplier(&position.entry_order_type, Some(strategy))
        })
        .unwrap_or(0.0);
    open
}

fn candidate_reserved_notional(
    settings: &impl EntryDecisionSettings,
    strategy: &str,
    symbol: &str,
) -> f64 {
    let settings = settings.entry_settings();
    settings
        .orders
        .iter()
        .filter(|order| {
            order.strategy.as_deref() == Some(strategy)
                && order.symbol == symbol
                && order.purpose != "stop-loss"
                && matches!(
                    order.status.as_str(),
                    "submitting" | "accepted" | "resting" | "partially_filled"
                )
                && order.quantity > order.filled_quantity + 1e-12
        })
        .map(|order| {
            let remaining_fraction = ((order.quantity - order.filled_quantity).max(0.0)
                / order.quantity)
                .clamp(0.0, 1.0);
            let reference = if order.reserved_notional > 0.0 {
                order.reserved_notional
            } else {
                order.average_price.unwrap_or(0.0)
                    * order.quantity
                    * quote_usd_rate(&settings, symbol)
            };
            reference
                * remaining_fraction
                * scheduled_stop_headroom_multiplier(&order.order_type, Some(strategy))
        })
        .sum::<f64>()
}

fn daily_strategy_open_position_count(settings: &Settings, strategy: &str) -> usize {
    if settings.strategy_positions.is_empty() {
        return settings
            .positions
            .values()
            .filter(|position| {
                position.quantity.abs() > 1e-12
                    && !position.scout_entry
                    && position.strategy.as_deref() == Some(strategy)
            })
            .count();
    }
    settings
        .strategy_positions
        .values()
        .filter(|lots| {
            lots.get(strategy)
                .is_some_and(|position| position.quantity.abs() > 1e-12 && !position.scout_entry)
        })
        .count()
}

fn pending_entry_strategy_keys(settings: &Settings) -> BTreeSet<(String, String)> {
    let now_ms = current_time_ms();
    settings
        .orders
        .iter()
        .filter(|order| {
            order.purpose == "signal"
                && order
                    .expires_at
                    .is_none_or(|expires_at| expires_at > now_ms)
                && matches!(
                    order.status.as_str(),
                    "submitting" | "accepted" | "resting" | "partially_filled"
                )
                && order.quantity > order.filled_quantity + 1e-12
        })
        .filter_map(|order| {
            let strategy = order.strategy.as_deref()?;
            let existing = settings
                .strategy_positions
                .get(&order.symbol)
                .and_then(|lots| lots.get(strategy))
                .is_some_and(|position| position.quantity.abs() > 1e-12 && !position.scout_entry)
                || (settings.strategy_positions.is_empty()
                    && settings
                        .positions
                        .get(&order.symbol)
                        .is_some_and(|position| {
                            position.quantity.abs() > 1e-12
                                && !position.scout_entry
                                && position.strategy.as_deref() == Some(strategy)
                        }));
            (!existing).then(|| (order.symbol.clone(), strategy.to_owned()))
        })
        .collect()
}

fn pending_entry_position_count_for_category(
    settings: &Settings,
    category: StrategyCategory,
) -> usize {
    pending_entry_strategy_keys(settings)
        .iter()
        .filter(|(_, strategy)| strategy_category(Some(strategy)) == category)
        .count()
}

fn pending_entry_position_count_for_strategy(settings: &Settings, strategy: &str) -> usize {
    pending_entry_strategy_keys(settings)
        .iter()
        .filter(|(_, candidate)| candidate == &strategy)
        .count()
}

fn daily_strategy_position_limit(settings: &Settings) -> usize {
    settings
        .max_daily_open_positions
        .div_ceil(enabled_daily_strategy_count(settings))
        .max(1)
}

fn quote_usd_rate(settings: &impl EntryDecisionSettings, symbol: &str) -> f64 {
    let settings = settings.entry_settings();
    quote_usd_rate_for_map(settings.usd_rates, symbol)
}

fn quote_usd_rate_for_map(rates: &BTreeMap<String, f64>, symbol: &str) -> f64 {
    symbol
        .split_once('-')
        .and_then(|(_, quote)| rates.get(quote))
        .copied()
        .filter(|rate| rate.is_finite() && *rate > 0.0)
        // Unknown quote currencies reserve conservatively until the USD-rate feed is available.
        .unwrap_or(10.0)
}

async fn refresh_usd_rates(state: &AutoTraderState) -> Result<(), (StatusCode, String)> {
    let response = state
        .position_management_get("/positions/usd-rates")
        .await
        .map_err(|error| (StatusCode::BAD_GATEWAY, error.to_string()))?;
    let Some(rates) = response.get("rates").and_then(serde_json::Value::as_object) else {
        return Err((
            StatusCode::BAD_GATEWAY,
            "USD rate response has no rates map".into(),
        ));
    };
    let mut parsed = default_usd_rates();
    for (currency, value) in rates {
        if let Some(rate) = value
            .as_f64()
            .filter(|rate| rate.is_finite() && *rate > 0.0)
        {
            parsed.insert(currency.clone(), rate);
        }
    }
    parsed.insert("USD".into(), 1.0);
    {
        let mut settings = state.settings.lock().await;
        if settings.usd_rates != parsed {
            settings.usd_rates = parsed;
            settings.advance_entry_decision_revision();
            settings.used_notional_today = allocated_notional(&settings);
        }
    }
    request_settings_persist(state)
}

fn reset_daily_budget(settings: &mut Settings) {
    let day = utc_day();
    if settings.utc_day != day {
        settings.utc_day = day.clone();
    }
    settings.used_notional_today = allocated_notional(settings);
    if settings.pnl_utc_day != day {
        settings.pnl_utc_day = day;
        settings.daily_realized_pnl = 0.0;
        settings.daily_loss_limit_reduced = false;
    }
}

#[cfg(test)]
mod daily_strategy_allocator_tests {
    use super::*;

    #[test]
    fn daily_position_slots_remain_split_across_selected_daily_strategies() {
        let mut settings = Settings::default();
        settings.max_daily_open_positions = 10;
        settings.strategies = vec![
            Strategy::Donchian55Btc200,
            Strategy::Trend50200,
            Strategy::LiveMomentum,
            Strategy::DatedCarry,
        ];
        assert_eq!(enabled_daily_strategy_count(&settings), 2);
        assert_eq!(daily_strategy_position_limit(&settings), 5);

        settings.strategies.push(Strategy::Rsi2OversoldRebound);
        assert_eq!(enabled_daily_strategy_count(&settings), 3);
        assert_eq!(daily_strategy_position_limit(&settings), 4);
    }
}

#[cfg(test)]
mod persistence_allocation_tests {
    use super::*;

    fn position(strategy: &str, quantity: f64, price: f64) -> TraderPosition {
        serde_json::from_value(serde_json::json!({
            "strategy": strategy,
            "quantity": quantity,
            "average_entry_price": price,
            "entry_fees": 0.0,
            "realized_pnl": 0.0,
            "entry_order_type": "Limit"
        }))
        .unwrap()
    }

    fn pending_order(symbol: &str, strategy: &str, side: &str, quantity: f64) -> TraderOrder {
        serde_json::from_value(serde_json::json!({
            "timestamp": 1,
            "symbol": symbol,
            "side": side,
            "order_type": "Limit",
            "purpose": "signal",
            "strategy": strategy,
            "quantity": quantity,
            "filled_quantity": 1.0,
            "reserved_notional": 100.0,
            "average_price": 10.0,
            "status": "accepted",
            "realized_pnl": 0.0
        }))
        .unwrap()
    }

    fn settings_with_rates() -> Settings {
        let mut settings = Settings::default();
        settings.usd_rates.insert("USDT".into(), 1.0);
        settings
    }

    #[test]
    fn allocated_symbol_exposure_counts_open_lots_and_only_incremental_pending_risk() {
        let mut settings = settings_with_rates();
        settings
            .positions
            .insert("ETH-USDT".into(), position("live-momentum", 2.0, 10.0));
        settings
            .orders
            .push(pending_order("ETH-USDT", "live-momentum", "buy", 5.0));
        assert_eq!(allocated_notional_for_symbol(&settings, "ETH-USDT"), 100.0);

        settings.orders[0].side = "sell".into();
        assert_eq!(allocated_notional_for_symbol(&settings, "ETH-USDT"), 60.0);
        settings.orders[0].purpose = "stop-loss".into();
        assert_eq!(allocated_notional_for_symbol(&settings, "ETH-USDT"), 20.0);
    }

    #[test]
    fn category_allocation_and_open_counts_support_strategy_lots_and_legacy_positions() {
        let mut settings = settings_with_rates();
        settings
            .strategy_positions
            .entry("ETH-USDT".into())
            .or_default()
            .insert(
                "donchian-20-btc200".into(),
                position("donchian-20-btc200", 2.0, 10.0),
            );
        settings
            .strategy_positions
            .entry("BTC-USDT".into())
            .or_default()
            .insert(
                "live-momentum".into(),
                position("live-momentum", -1.0, 50.0),
            );
        assert_eq!(
            allocated_notional_for_category(&settings, Some(StrategyCategory::Daily)),
            20.0
        );
        assert_eq!(
            allocated_notional_for_category(&settings, Some(StrategyCategory::Intraday)),
            50.0
        );
        assert_eq!(allocated_notional(&settings), 70.0);
        assert_eq!(total_open_position_count(&settings), 2);
        assert_eq!(
            category_open_position_count(&settings, StrategyCategory::Daily),
            1
        );
        assert_eq!(
            category_open_position_count(&settings, StrategyCategory::Intraday),
            1
        );

        settings.strategy_positions.clear();
        settings
            .positions
            .insert("ETH-USDT".into(), position("donchian-20-btc200", 2.0, 10.0));
        settings
            .positions
            .insert("BTC-USDT".into(), position("live-momentum", -1.0, 50.0));
        assert_eq!(
            allocated_notional_for_category(&settings, Some(StrategyCategory::Daily)),
            20.0
        );
        assert_eq!(
            category_open_position_count(&settings, StrategyCategory::Intraday),
            1
        );
    }

    #[test]
    fn scout_positions_do_not_consume_real_open_position_caps() {
        let mut settings = settings_with_rates();
        let mut scout = position("live-momentum", 1.0, 10.0);
        scout.scout_entry = true;
        settings
            .strategy_positions
            .entry("ETH-USDT".into())
            .or_default()
            .insert("live-momentum".into(), scout.clone());
        settings
            .strategy_positions
            .entry("BTC-USDT".into())
            .or_default()
            .insert(
                "live-trade-flow".into(),
                position("live-trade-flow", 1.0, 50.0),
            );
        settings
            .strategy_positions
            .entry("SOL-USDT".into())
            .or_default()
            .insert("trend-50-200".into(), scout);

        assert_eq!(total_open_position_count(&settings), 1);
        assert_eq!(
            category_open_position_count(&settings, StrategyCategory::Intraday),
            1
        );
        assert_eq!(
            category_open_position_count(&settings, StrategyCategory::Daily),
            0
        );

        settings.strategy_positions.clear();
        let mut scout = position("live-momentum", 1.0, 10.0);
        scout.scout_entry = true;
        settings.positions.insert("ETH-USDT".into(), scout);
        assert_eq!(total_open_position_count(&settings), 0);
        assert_eq!(
            category_open_position_count(&settings, StrategyCategory::Intraday),
            0
        );
    }

    #[test]
    fn candidate_exposure_and_position_slots_are_independent_of_legacy_budgets() {
        let mut settings = settings_with_rates();
        settings.strategies = vec![
            Strategy::Donchian20Btc200,
            Strategy::Donchian55Btc200,
            Strategy::LiveMomentum,
            Strategy::LiveTradeFlow,
        ];
        settings.daily_strategy_notional_limit = 0.0;
        settings
            .daily_strategy_budgets
            .insert("donchian-20-btc200".into(), 0.0);
        settings
            .daily_strategy_budgets
            .insert("donchian-55-btc200".into(), 9_000.0);
        settings.intraday_notional_limit = 0.0;
        settings
            .intraday_strategy_budgets
            .insert("live-momentum".into(), 0.0);

        settings
            .strategy_positions
            .entry("ETH-USDT".into())
            .or_default()
            .insert("live-momentum".into(), position("live-momentum", 2.0, 10.0));
        settings
            .orders
            .push(pending_order("ETH-USDT", "live-momentum", "buy", 5.0));
        assert_eq!(
            allocated_notional_for_candidate(&settings, "live-momentum", "ETH-USDT"),
            100.0
        );
        assert_eq!(
            daily_strategy_open_position_count(&settings, "live-momentum"),
            1
        );
        assert_eq!(
            daily_strategy_open_position_count(&settings, "donchian-20-btc200"),
            0
        );
    }

    #[test]
    fn pending_entries_are_unique_and_existing_strategy_positions_are_excluded() {
        let mut settings = settings_with_rates();
        settings.orders = vec![
            pending_order("ETH-USDT", "live-momentum", "buy", 5.0),
            pending_order("ETH-USDT", "live-momentum", "buy", 3.0),
            pending_order("BTC-USDT", "donchian-20-btc200", "buy", 2.0),
        ];
        let keys = pending_entry_strategy_keys(&settings);
        assert_eq!(keys.len(), 2);
        assert_eq!(
            pending_entry_position_count_for_category(&settings, StrategyCategory::Intraday),
            1
        );
        assert_eq!(
            pending_entry_position_count_for_category(&settings, StrategyCategory::Daily),
            1
        );
        assert_eq!(
            pending_entry_position_count_for_strategy(&settings, "live-momentum"),
            1
        );
        settings
            .orders
            .push(pending_order("SOL-USDT", "live-order-book", "buy", 2.0));
        settings.orders.last_mut().unwrap().purpose = "scout".into();
        assert_eq!(
            pending_entry_position_count_for_category(&settings, StrategyCategory::Intraday),
            1
        );

        settings
            .strategy_positions
            .entry("ETH-USDT".into())
            .or_default()
            .insert("live-momentum".into(), position("live-momentum", 1.0, 10.0));
        assert_eq!(
            pending_entry_position_count_for_strategy(&settings, "live-momentum"),
            0
        );
    }

    #[test]
    fn position_slot_limits_and_quote_conversion_use_safe_fallbacks() {
        let mut settings = settings_with_rates();
        settings.max_daily_open_positions = 7;
        settings.strategies = vec![Strategy::Donchian20Btc200, Strategy::Donchian55Btc200];
        assert_eq!(
            category_position_limit(&settings, StrategyCategory::Daily),
            7
        );
        assert_eq!(daily_strategy_position_limit(&settings), 4);
        assert_eq!(quote_usd_rate(&settings, "ETH-USDT"), 1.0);
        assert_eq!(quote_usd_rate_for_map(&BTreeMap::new(), "ETH-XYZ"), 10.0);
        assert_eq!(
            quote_usd_rate_for_map(&BTreeMap::from([("XYZ".into(), f64::NAN)]), "ETH-XYZ"),
            10.0
        );
        assert_eq!(
            scheduled_stop_headroom_multiplier("Vwap", Some("live-momentum")),
            2.0
        );
        assert_eq!(
            scheduled_stop_headroom_multiplier("Limit", Some("live-momentum")),
            1.0
        );
        assert!(!is_independent_daily_strategy("live-momentum"));
        assert!(is_independent_daily_strategy("donchian-20-btc200"));
    }
}
