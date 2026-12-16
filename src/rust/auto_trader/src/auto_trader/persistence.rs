use rusqlite::OptionalExtension;
const NORMALIZED_SETTINGS_FORMAT_VERSION: i64 = 1;

type CompactTradePriceSampleV1 = (
    u8,
    u64,
    u64,
    u64,
    u64,
    Option<String>,
    Option<u64>,
    Option<u16>,
    Option<u64>,
    Option<bool>,
    Option<String>,
    Option<String>,
    Option<u64>,
    Option<String>,
);

#[cfg(test)]
fn encode_trade_price_sample_v1(sample: &TradePriceSample) -> serde_json::Result<Vec<u8>> {
    let compact: CompactTradePriceSampleV1 = (
        1,
        sample.timestamp,
        sample.bid.to_bits(),
        sample.ask.to_bits(),
        sample.sequence,
        sample.epoch.clone(),
        sample.source_updated_at_ms,
        sample.freshness_contract_version,
        sample.freshness_max_age_ms,
        sample.source_fresh,
        sample.quote_source_system.clone(),
        sample.quote_source_epoch.clone(),
        sample.quote_source_cursor,
        sample.quote_source_record_id.clone(),
    );
    serde_json::to_vec(&compact)
}

fn encode_trade_price_sample(
    sample: &TradePriceSample,
) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    rmp_serde::to_vec(&(2_u8, sample))
}

fn decode_trade_price_sample(
    payload: &[u8],
) -> Result<TradePriceSample, Box<dyn std::error::Error + Send + Sync>> {
    if payload.first() == Some(&b'{') {
        return serde_json::from_slice(payload).map_err(|error| Box::new(error) as _);
    }
    if payload.first() == Some(&b'[') {
        let (
            version,
            timestamp,
            bid_bits,
            ask_bits,
            sequence,
            epoch,
            source_updated_at_ms,
            freshness_contract_version,
            freshness_max_age_ms,
            source_fresh,
            quote_source_system,
            quote_source_epoch,
            quote_source_cursor,
            quote_source_record_id,
        ): CompactTradePriceSampleV1 = serde_json::from_slice(payload)?;
        if version != 1 {
            return Err(Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unsupported compact JSON trade price sample version",
            )));
        }
        return Ok(TradePriceSample {
            timestamp,
            bid: f64::from_bits(bid_bits),
            ask: f64::from_bits(ask_bits),
            sequence,
            epoch,
            source_updated_at_ms,
            freshness_contract_version,
            freshness_max_age_ms,
            source_fresh,
            quote_source_system,
            quote_source_epoch,
            quote_source_cursor,
            quote_source_record_id,
            fee_schedule_reference: None,
            quote_currency_fx: None,
            signed_quantity: None,
            average_entry_price: None,
            remaining_entry_fees: None,
            realized_pnl_before_close: None,
            initial_entry_notional: None,
        });
    }
    let (version, sample): (u8, TradePriceSample) = rmp_serde::from_slice(payload)?;
    if version != 2 {
        return Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unsupported MessagePack trade price sample version",
        )));
    }
    Ok(sample)
}

fn decode_trade_price_sample_column(
    row: &rusqlite::Row<'_>,
    column: usize,
) -> rusqlite::Result<TradePriceSample> {
    let value = row.get_ref(column)?;
    let value_type = value.data_type();
    let payload = value.as_bytes()?;
    decode_trade_price_sample(payload)
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(column, value_type, error))
}

fn settings_path() -> PathBuf {
    if let Some(path) = std::env::var_os("AUTO_TRADER_STATE_FILE") {
        return PathBuf::from(path);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("auto_trader_state.json")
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
         CREATE TABLE IF NOT EXISTS dated_carry_price_path_samples (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            future_symbol TEXT NOT NULL,
            entry_ms INTEGER NOT NULL,
            sampled_at_ms INTEGER NOT NULL,
            complete INTEGER NOT NULL,
            spot_return_percent REAL,
            future_return_percent REAL,
            sample_json TEXT NOT NULL,
            UNIQUE(future_symbol, entry_ms, sampled_at_ms)
         );
         CREATE INDEX IF NOT EXISTS dated_carry_path_samples_chronological
            ON dated_carry_price_path_samples(future_symbol, entry_ms, id);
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

fn append_dated_carry_path_sample(
    path: &PathBuf,
    sample: &DatedCarryPathSample,
) -> Result<i64, String> {
    let _sqlite_write_guard = sqlite_write_guard();
    let connection = rusqlite::Connection::open(path).map_err(|error| error.to_string())?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(|error| error.to_string())?;
    ensure_dated_carry_schema(&connection).map_err(|error| error.to_string())?;
    let serialized = serde_json::to_string(sample).map_err(|error| error.to_string())?;
    connection
        .execute(
            "INSERT INTO dated_carry_price_path_samples(
                future_symbol,entry_ms,sampled_at_ms,complete,spot_return_percent,
                future_return_percent,sample_json
             ) VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(future_symbol,entry_ms,sampled_at_ms) DO UPDATE SET
                complete=excluded.complete,
                spot_return_percent=excluded.spot_return_percent,
                future_return_percent=excluded.future_return_percent,
                sample_json=excluded.sample_json",
            rusqlite::params![
                sample.future_symbol,
                sample.entry_ms as i64,
                sample.sampled_at_ms as i64,
                sample.complete as i64,
                sample.spot_return_percent,
                sample.future_return_percent,
                serialized,
            ],
        )
        .map_err(|error| error.to_string())?;
    connection
        .query_row(
            "SELECT id FROM dated_carry_price_path_samples
             WHERE future_symbol=?1 AND entry_ms=?2 AND sampled_at_ms=?3",
            rusqlite::params![
                sample.future_symbol,
                sample.entry_ms as i64,
                sample.sampled_at_ms as i64
            ],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())
}

fn read_latest_dated_carry_path_sample(
    path: &PathBuf,
    future_symbol: &str,
    entry_ms: u64,
) -> Result<Option<DatedCarryPathSample>, String> {
    let connection = rusqlite::Connection::open(path).map_err(|error| error.to_string())?;
    ensure_dated_carry_schema(&connection).map_err(|error| error.to_string())?;
    let serialized: Option<String> = connection
        .query_row(
            "SELECT sample_json FROM dated_carry_price_path_samples
             WHERE future_symbol=?1 AND entry_ms=?2 ORDER BY id DESC LIMIT 1",
            rusqlite::params![future_symbol, entry_ms as i64],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    serialized
        .map(|sample| serde_json::from_str(&sample).map_err(|error| error.to_string()))
        .transpose()
}

fn read_latest_dated_carry_path_sample_before(
    path: &PathBuf,
    future_symbol: &str,
    entry_ms: u64,
    as_of_ms: u64,
) -> Result<Option<DatedCarryPathSample>, String> {
    let connection = rusqlite::Connection::open(path).map_err(|error| error.to_string())?;
    ensure_dated_carry_schema(&connection).map_err(|error| error.to_string())?;
    let serialized: Option<String> = connection
        .query_row(
            "SELECT sample_json FROM dated_carry_price_path_samples
             WHERE future_symbol=?1 AND entry_ms=?2 AND sampled_at_ms<=?3
             ORDER BY sampled_at_ms DESC,id DESC LIMIT 1",
            rusqlite::params![future_symbol, entry_ms as i64, as_of_ms as i64],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    serialized
        .map(|sample| serde_json::from_str(&sample).map_err(|error| error.to_string()))
        .transpose()
}

fn read_dated_carry_path_page(
    path: &PathBuf,
    future_symbol: &str,
    entry_ms: u64,
    after: Option<i64>,
    limit: usize,
    as_of_ms: u64,
) -> Result<DatedCarryPathPage, String> {
    let connection = rusqlite::Connection::open(path).map_err(|error| error.to_string())?;
    ensure_dated_carry_schema(&connection).map_err(|error| error.to_string())?;
    let closed_at_ms: Option<i64> = connection
        .query_row(
            "SELECT MAX(closed_at_ms) FROM dated_carry_positions
             WHERE future_symbol=?1 AND entry_ms=?2",
            rusqlite::params![future_symbol, entry_ms as i64],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    let observation_end_ms = closed_at_ms
        .and_then(|timestamp| u64::try_from(timestamp).ok())
        .unwrap_or(as_of_ms);
    let (total, complete, spot_mfe, spot_mae, future_mfe, future_mae): (
        i64,
        i64,
        Option<f64>,
        Option<f64>,
        Option<f64>,
        Option<f64>,
    ) = connection
        .query_row(
            "SELECT COUNT(*),COALESCE(SUM(complete),0),MAX(spot_return_percent),
                    MIN(spot_return_percent),MAX(future_return_percent),
                    MIN(future_return_percent)
             FROM dated_carry_price_path_samples
             WHERE future_symbol=?1 AND entry_ms=?2 AND sampled_at_ms<=?3",
            rusqlite::params![future_symbol, entry_ms as i64, observation_end_ms as i64],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .map_err(|error| error.to_string())?;
    let (fast_observed, fast_incomplete, slow_observed, slow_incomplete): (i64, i64, i64, i64) =
        connection
            .query_row(
                "SELECT
                    COALESCE(SUM(CASE WHEN sampled_at_ms < ?3 THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN sampled_at_ms < ?3 AND complete=0 THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN sampled_at_ms >= ?3 THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN sampled_at_ms >= ?3 AND complete=0 THEN 1 ELSE 0 END),0)
                 FROM dated_carry_price_path_samples
                 WHERE future_symbol=?1 AND entry_ms=?2 AND sampled_at_ms<=?4",
                rusqlite::params![
                    future_symbol,
                    entry_ms as i64,
                    entry_ms.saturating_add(30 * 60 * 1_000) as i64,
                    observation_end_ms as i64
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .map_err(|error| error.to_string())?;
    let fast_phase_end_ms = entry_ms.saturating_add(30 * 60 * 1_000);
    let fast_duration_ms = observation_end_ms
        .min(fast_phase_end_ms)
        .saturating_sub(entry_ms);
    let fast_expected = if observation_end_ms < entry_ms {
        0
    } else if observation_end_ms >= fast_phase_end_ms {
        fast_duration_ms / 1_000
    } else {
        fast_duration_ms / 1_000 + 1
    };
    let slow_expected = if observation_end_ms < fast_phase_end_ms {
        0
    } else {
        observation_end_ms.saturating_sub(fast_phase_end_ms) / 60_000 + 1
    };
    let fast_gaps = fast_expected.saturating_sub(fast_observed.max(0) as u64);
    let slow_gaps = slow_expected.saturating_sub(slow_observed.max(0) as u64);
    let fetch_limit = limit.saturating_add(1);
    let mut statement = connection
        .prepare(
            "SELECT id,sample_json FROM dated_carry_price_path_samples
             WHERE future_symbol=?1 AND entry_ms=?2 AND sampled_at_ms<=?3 AND id>?4
             ORDER BY id LIMIT ?5",
        )
        .map_err(|error| error.to_string())?;
    let records = statement
        .query_map(
            rusqlite::params![
                future_symbol,
                entry_ms as i64,
                observation_end_ms as i64,
                after.unwrap_or_default(),
                fetch_limit as i64
            ],
            |row| {
                let cursor = row.get(0)?;
                let serialized: String = row.get(1)?;
                Ok((cursor, serialized))
            },
        )
        .map_err(|error| error.to_string())?
        .map(|record| {
            let (cursor, serialized) = record.map_err(|error| error.to_string())?;
            let sample = serde_json::from_str(&serialized).map_err(|error| error.to_string())?;
            Ok(DatedCarryPathRecord { cursor, sample })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let has_more = records.len() > limit;
    let mut records = records;
    if has_more {
        records.truncate(limit);
    }
    let next_cursor = has_more
        .then(|| records.last().map(|record| record.cursor))
        .flatten();
    Ok(DatedCarryPathPage {
        future_symbol: future_symbol.to_owned(),
        entry_ms,
        samples: records,
        total_sample_count: total.max(0) as u64,
        complete_sample_count: complete.max(0) as u64,
        coverage_complete: total > 0 && complete == total && fast_gaps == 0 && slow_gaps == 0,
        observation_end_ms,
        fast_phase_expected_samples: fast_expected,
        fast_phase_observed_samples: fast_observed.max(0) as u64,
        fast_phase_gap_count: fast_gaps,
        fast_phase_incomplete_samples: fast_incomplete.max(0) as u64,
        slow_phase_expected_samples: slow_expected,
        slow_phase_observed_samples: slow_observed.max(0) as u64,
        slow_phase_gap_count: slow_gaps,
        slow_phase_incomplete_samples: slow_incomplete.max(0) as u64,
        replay_resolution: if total == 0 {
            "unavailable_no_path_samples".to_owned()
        } else if complete > 0 && complete == total && fast_gaps == 0 && slow_gaps == 0 {
            "path_complete_learning_integration_pending".to_owned()
        } else {
            "ineligible_path_coverage_gaps".to_owned()
        },
        spot_mfe_percent: spot_mfe,
        spot_mae_percent: spot_mae,
        future_mfe_percent: future_mfe,
        future_mae_percent: future_mae,
        next_cursor,
    })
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

fn mark_restored_price_paths_interrupted(settings: &mut Settings) {
    let restore_epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let next_epoch = |position: &TraderPosition| {
        format!(
            "auto-trader-position-path:v1:restart:{restore_epoch_ms}:{}",
            position.trade_id.as_deref().unwrap_or("unlinked")
        )
    };
    for position in settings.positions.values_mut() {
        if position.quantity.abs() > 1e-12 {
            position.price_path_restart_interrupted = true;
            position.price_path_event_metrics_complete = false;
            let epoch = next_epoch(position);
            position.price_path_epoch = Some(epoch);
        }
    }
    for lots in settings.strategy_positions.values_mut() {
        for position in lots.values_mut() {
            if position.quantity.abs() > 1e-12 {
                position.price_path_restart_interrupted = true;
                position.price_path_event_metrics_complete = false;
                let epoch = next_epoch(position);
                position.price_path_epoch = Some(epoch);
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
        hydrate_persisted_trade_paths(&connection, &mut settings)?;
        mark_restored_price_paths_interrupted(&mut settings);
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
            hydrate_persisted_trade_paths(&connection, &mut settings)?;
            mark_restored_price_paths_interrupted(&mut settings);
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
        hydrate_persisted_trade_paths(&connection, &mut settings)?;
        mark_restored_price_paths_interrupted(&mut settings);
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
        hydrate_persisted_trade_paths(&connection, &mut settings)?;
        mark_restored_price_paths_interrupted(&mut settings);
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
    serde_json::from_value(serde_json::Value::Object(fields))
        .map(Some)
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })
}

fn hydrate_persisted_trade_paths(
    connection: &rusqlite::Connection,
    settings: &mut Settings,
) -> rusqlite::Result<()> {
    const MEMORY_WINDOW: usize = 4_096;
    let table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_samples')",
        [], |row| row.get(0),
    )?;
    if !table_exists {
        return Ok(());
    }
    let segment_table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_segments')",
        [],
        |row| row.get(0),
    )?;
    fn hydrate_one(
        connection: &rusqlite::Connection,
        position: &mut TraderPosition,
        memory_window: usize,
        segment_table_exists: bool,
    ) -> rusqlite::Result<()> {
        let Some(trade_id) = position
            .trade_id
            .as_deref()
            .filter(|trade_id| !trade_id.trim().is_empty())
        else {
            return Ok(());
        };
        let total_rows: i64 = connection.query_row(
            "SELECT COUNT(*) FROM trade_price_path_samples WHERE trade_id=?1",
            [trade_id],
            |row| row.get(0),
        )?;
        if total_rows == 0 {
            return Ok(());
        }
        if position.quantity.abs() <= 1e-12
            && segment_table_exists
            && position.price_path_total_samples > 0
            && u64::try_from(total_rows).ok() == Some(position.price_path_total_samples)
        {
            let (segment_count, complete_segment_samples): (i64, i64) = connection.query_row(
                "SELECT COUNT(*),COALESCE(SUM(CASE WHEN complete=1 THEN sample_count ELSE 0 END),0)
                 FROM trade_price_path_segments WHERE trade_id=?1",
                [trade_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if segment_count > 0
                && u64::try_from(complete_segment_samples).ok()
                    == Some(position.price_path_total_samples)
            {
                position.price_path.clear();
                return Ok(());
            }
        }
        let mut statement = connection.prepare(
            "SELECT sample_json FROM trade_price_path_samples WHERE trade_id=?1 ORDER BY sample_cursor DESC LIMIT ?2",
        )?;
        let newest = statement
            .query_map(
                rusqlite::params![trade_id, i64::try_from(memory_window).unwrap_or(i64::MAX)],
                |row| decode_trade_price_sample_column(row, 0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(statement);
        let mut samples = position
            .price_path
            .drain(..)
            .map(|sample| ((sample.epoch.clone(), sample.sequence), sample))
            .collect::<std::collections::BTreeMap<_, _>>();
        for sample in newest.into_iter().rev() {
            samples
                .entry((sample.epoch.clone(), sample.sequence))
                .or_insert(sample);
        }
        let mut samples = samples.into_values().collect::<Vec<_>>();
        samples.sort_by(|left, right| {
            left.timestamp
                .cmp(&right.timestamp)
                .then(left.sequence.cmp(&right.sequence))
        });
        if samples.len() > memory_window {
            samples.drain(..samples.len() - memory_window);
        }
        position.price_path_total_samples = position
            .price_path_total_samples
            .max(u64::try_from(total_rows).unwrap_or(u64::MAX));
        position.price_path_memory_window_truncated =
            i64::try_from(total_rows).unwrap_or(i64::MAX) > samples.len() as i64;
        position.price_path = samples;
        Ok(())
    }
    for position in settings.positions.values_mut() {
        hydrate_one(connection, position, MEMORY_WINDOW, segment_table_exists)?;
    }
    for positions in settings.strategy_positions.values_mut() {
        for position in positions.values_mut() {
            hydrate_one(connection, position, MEMORY_WINDOW, segment_table_exists)?;
        }
    }
    for observation in &mut settings.post_exit_observations {
        // Pending post-exit observations are the durable owner after an exit.
        // A process restart breaks the 1s continuity contract even when the
        // next quote arrives quickly, so never bridge it as a complete path.
        observation["path_restart_interrupted"] = serde_json::Value::Bool(true);
    }
    Ok(())
}

fn trade_price_path_capture_policy() -> serde_json::Value {
    serde_json::json!({
        "schema_version":1,
        "fine_interval_ms":TRADE_PRICE_PATH_SAMPLE_INTERVAL_MS,
        "fine_window_ms":TRADE_PRICE_PATH_FINE_WINDOW_MS,
        "coarse_interval_ms":TRADE_PRICE_PATH_COARSE_INTERVAL_MS,
        "coarse_after_ms":TRADE_PRICE_PATH_FINE_WINDOW_MS,
        "post_exit_interval_ms":POST_EXIT_SAMPLE_INTERVAL_MS,
        "post_exit_maximum_gap_ms":POST_EXIT_PATH_MAX_GAP_MS,
        "event_driven_extrema":true,
        "event_driven_threshold_crossings":true
    })
}

fn trade_price_path_entry_timestamp_from_epoch(epoch: &str) -> Option<u64> {
    let remainder = epoch.strip_prefix("auto-trader-position-path:v1:")?;
    let (timestamp, trade_id) = remainder.split_once(':')?;
    (!trade_id.is_empty())
        .then(|| timestamp.parse::<u64>().ok())
        .flatten()
        .filter(|timestamp| *timestamp > 0)
}

fn trade_price_path_entry_timestamp(
    connection: &rusqlite::Connection,
    trade_id: &str,
    epoch: &str,
) -> Result<Option<u64>, (StatusCode, String)> {
    let summary_table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_event_summary')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if summary_table_exists {
        let entry_timestamp = connection
            .query_row(
                "SELECT entry_timestamp_ms FROM trade_price_path_event_summary WHERE trade_id=?1",
                [trade_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(settings_persistence_error)?
            .map(|timestamp| timestamp.max(0) as u64)
            .filter(|timestamp| *timestamp > 0);
        if entry_timestamp.is_some() {
            return Ok(entry_timestamp);
        }
    }
    // Older uninterrupted epochs encoded the entry time in their name. New
    // restart epochs intentionally identify the restart boundary instead, so
    // only use this parser as a compatibility fallback.
    Ok(trade_price_path_entry_timestamp_from_epoch(epoch))
}

fn read_trade_price_path_event_summary(
    connection: &rusqlite::Connection,
    trade_id: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_event_summary')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if !table_exists {
        return Ok(serde_json::json!({
            "gross_mfe_percent":null,"gross_mae_percent":null,
            "event_sample_count":0,"event_maximum_gap_ms":null,
            "complete":false,"threshold_crossings":[],
            "missing_reasons":["lifetime_event_summary_unavailable"]
        }));
    }
    let has_mfe_timestamp: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('trade_price_path_event_summary') WHERE name='gross_mfe_at_ms')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    let has_mae_timestamp: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('trade_price_path_event_summary') WHERE name='gross_mae_at_ms')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    let has_lifetime_json: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('trade_price_path_event_summary') WHERE name='lifetime_excursion_evidence_json')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    let mfe_timestamp_column = if has_mfe_timestamp {
        "gross_mfe_at_ms"
    } else {
        "NULL"
    };
    let mae_timestamp_column = if has_mae_timestamp {
        "gross_mae_at_ms"
    } else {
        "NULL"
    };
    let lifetime_json_column = if has_lifetime_json {
        "lifetime_excursion_evidence_json"
    } else {
        "NULL"
    };
    let summary = connection
        .query_row(
            &format!(
                "SELECT gross_mfe_percent,gross_mae_percent,event_sample_count,
                    event_maximum_gap_ms,event_metrics_complete,restart_interrupted,
                    threshold_crossings_json,{mfe_timestamp_column},{mae_timestamp_column},
                    {lifetime_json_column}
             FROM trade_price_path_event_summary WHERE trade_id=?1"
            ),
            [trade_id],
            |row| {
                let crossings_json: String = row.get(6)?;
                let crossings = serde_json::from_str::<Vec<serde_json::Value>>(&crossings_json)
                    .unwrap_or_default();
                let event_metrics_complete = row.get::<_, i64>(4)? != 0;
                let restart_interrupted = row.get::<_, i64>(5)? != 0;
                let missing_reasons = if restart_interrupted {
                    vec!["process_restart_interrupted"]
                } else if !event_metrics_complete {
                    vec!["event_driven_excursion_incomplete"]
                } else {
                    Vec::<&str>::new()
                };
                let mut evidence = row
                    .get::<_, Option<String>>(9)?
                    .and_then(|payload| serde_json::from_str::<serde_json::Value>(&payload).ok())
                    .filter(serde_json::Value::is_object)
                    .unwrap_or_else(|| serde_json::json!({}));
                let gross_mfe_percent = row
                    .get::<_, Option<f64>>(0)?
                    .or_else(|| evidence["gross_executable_mfe_percent"].as_f64());
                let gross_mae_percent = row
                    .get::<_, Option<f64>>(1)?
                    .or_else(|| evidence["gross_executable_mae_percent"].as_f64());
                let gross_mfe_at_ms = row
                    .get::<_, Option<i64>>(7)?
                    .map(|value| value.max(0) as u64)
                    .or_else(|| evidence["gross_mfe_at_ms"].as_u64());
                let gross_mae_at_ms = row
                    .get::<_, Option<i64>>(8)?
                    .map(|value| value.max(0) as u64)
                    .or_else(|| evidence["gross_mae_at_ms"].as_u64());
                if let Some(object) = evidence.as_object_mut() {
                    object.insert(
                        "gross_mfe_percent".into(),
                        serde_json::json!(gross_mfe_percent),
                    );
                    object.insert(
                        "gross_mae_percent".into(),
                        serde_json::json!(gross_mae_percent),
                    );
                    object.insert(
                        "event_sample_count".into(),
                        serde_json::json!(row.get::<_, i64>(2)?.max(0)),
                    );
                    object.insert(
                        "event_maximum_gap_ms".into(),
                        serde_json::json!(row.get::<_, i64>(3)?.max(0)),
                    );
                    object.insert(
                        "complete".into(),
                        serde_json::json!(event_metrics_complete && !restart_interrupted),
                    );
                    object.insert("missing_reasons".into(), serde_json::json!(missing_reasons));
                    object.insert("threshold_crossings".into(), serde_json::json!(crossings));
                    object.insert("gross_mfe_at_ms".into(), serde_json::json!(gross_mfe_at_ms));
                    object.insert("gross_mae_at_ms".into(), serde_json::json!(gross_mae_at_ms));
                }
                Ok(evidence)
            },
        )
        .optional()
        .map_err(settings_persistence_error)?;
    if let Some(summary) = summary {
        return Ok(summary);
    }
    let backfill_table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_historical_backfill_status')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    let backfill_status = if backfill_table_exists {
        connection
            .query_row(
                "SELECT status,reason,provenance_json FROM trade_price_path_historical_backfill_status WHERE trade_id=?1",
                [trade_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(settings_persistence_error)?
    } else {
        None
    };
    let mut missing_reasons = vec!["lifetime_event_summary_not_persisted"];
    if let Some((status, Some(reason), _)) = backfill_status.as_ref() {
        if status == "unavailable" {
            missing_reasons.extend(reason.split(',').filter(|reason| !reason.is_empty()));
        }
    }
    Ok(serde_json::json!({
        "gross_mfe_percent":null,"gross_mae_percent":null,
        "event_sample_count":0,"event_maximum_gap_ms":null,
        "complete":false,"threshold_crossings":[],
        "historical_backfill":backfill_status.clone().map(|(status,reason,provenance)| {
            serde_json::json!({
                "status":status,
                "reason":reason,
                "provenance":serde_json::from_str::<serde_json::Value>(&provenance).unwrap_or(serde_json::Value::Null)
            })
        }),
        "missing_reasons":missing_reasons
    }))
}

fn read_closed_trade_excursion_summary(
    connection: &rusqlite::Connection,
    trade_id: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let lifetime_excursion_evidence = read_trade_price_path_event_summary(connection, trade_id)?;
    let table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_post_exit_segments')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if !table_exists {
        return Ok(serde_json::json!({
            "lifetime_excursion_evidence": lifetime_excursion_evidence,
            "extended_observation": {
                "status":"unavailable",
                "sample_count":0,
                "complete":false,
                "missing_reasons":["post_exit_path_storage_unavailable"]
            }
        }));
    }
    let mut statement = connection
        .prepare(
            "SELECT sample_count,complete,missing_reasons_json
             FROM trade_price_path_post_exit_segments WHERE trade_id=?1",
        )
        .map_err(settings_persistence_error)?;
    let mut sample_count = 0_u64;
    let mut segment_count = 0_u64;
    let mut all_segments_complete = true;
    let mut missing_reasons = std::collections::BTreeSet::new();
    let segments = statement
        .query_map([trade_id], |row| {
            Ok((
                row.get::<_, i64>(0)?.max(0) as u64,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(settings_persistence_error)?;
    for segment in segments {
        let (count, complete, reasons_json) = segment.map_err(settings_persistence_error)?;
        segment_count = segment_count.saturating_add(1);
        sample_count = sample_count.saturating_add(count);
        all_segments_complete &= complete;
        for reason in serde_json::from_str::<Vec<String>>(&reasons_json).unwrap_or_default() {
            missing_reasons.insert(reason);
        }
    }
    let stored_sample_count = connection
        .query_row(
            "SELECT COUNT(*) FROM trade_price_path_post_exit_samples WHERE trade_id=?1",
            [trade_id],
            |row| row.get::<_, i64>(0).map(|count| count.max(0) as u64),
        )
        .map_err(settings_persistence_error)?;
    let complete =
        segment_count > 0 && all_segments_complete && sample_count == stored_sample_count;
    let interrupted = lifetime_excursion_evidence["missing_reasons"]
        .as_array()
        .is_some_and(|reasons| {
            reasons.iter().any(|reason| {
                matches!(
                    reason.as_str(),
                    Some("process_restart_interrupted" | "path_restart_interrupted")
                )
            })
        });
    let status = if complete {
        "complete"
    } else if interrupted {
        "interrupted"
    } else if segment_count > 0 {
        "collecting"
    } else {
        "not_recorded"
    };
    if !complete && segment_count == 0 {
        missing_reasons.insert("post_exit_observations_not_persisted".to_owned());
    }
    if sample_count != stored_sample_count {
        missing_reasons.insert("post_exit_segment_sample_count_mismatch".to_owned());
    }
    Ok(serde_json::json!({
        "lifetime_excursion_evidence": lifetime_excursion_evidence,
        "extended_observation": {
            "status":status,
            "sample_count":stored_sample_count,
            "complete":complete,
            "missing_reasons":missing_reasons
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

fn read_trade_price_path_horizon_coverage(
    connection: &rusqlite::Connection,
    trade_id: &str,
    epoch: &str,
    entry_timestamp_ms: u64,
    last_timestamp_ms: u64,
) -> Result<Vec<serde_json::Value>, (StatusCode, String)> {
    let fine_end = entry_timestamp_ms.saturating_add(TRADE_PRICE_PATH_FINE_WINDOW_MS);
    let mut output = Vec::with_capacity(2);
    for (label, start_ms, end_ms, target_ms, include_start, horizon_end) in [
        (
            "fine_0_30m",
            entry_timestamp_ms,
            fine_end,
            TRADE_PRICE_PATH_SAMPLE_INTERVAL_MS,
            true,
            fine_end,
        ),
        (
            "coarse_after_30m",
            fine_end,
            last_timestamp_ms,
            TRADE_PRICE_PATH_COARSE_INTERVAL_MS,
            false,
            last_timestamp_ms,
        ),
    ] {
        let observed_end_ms = last_timestamp_ms.min(horizon_end);
        let query = if include_start {
            "WITH ordered AS (
                SELECT timestamp_ms,LAG(timestamp_ms) OVER (ORDER BY timestamp_ms,sample_cursor) AS previous_ms
                FROM trade_price_path_samples WHERE trade_id=?1 AND path_epoch=?2
             ) SELECT COUNT(*),COALESCE(MAX(timestamp_ms-previous_ms),0),MIN(timestamp_ms),MAX(timestamp_ms)
               FROM ordered WHERE timestamp_ms>=?3 AND timestamp_ms<=?4"
        } else {
            "WITH ordered AS (
                SELECT timestamp_ms,LAG(timestamp_ms) OVER (ORDER BY timestamp_ms,sample_cursor) AS previous_ms
                FROM trade_price_path_samples WHERE trade_id=?1 AND path_epoch=?2
             ) SELECT COUNT(*),COALESCE(MAX(timestamp_ms-previous_ms),0),MIN(timestamp_ms),MAX(timestamp_ms)
               FROM ordered WHERE timestamp_ms>?3 AND timestamp_ms<=?4"
        };
        let (sample_count, maximum_gap_ms, first_sample_ms, last_sample_ms): (
            i64,
            i64,
            Option<i64>,
            Option<i64>,
        ) = connection
            .query_row(
                query,
                rusqlite::params![
                    trade_id,
                    epoch,
                    i64::try_from(start_ms).map_err(settings_persistence_error)?,
                    i64::try_from(end_ms).map_err(settings_persistence_error)?
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .map_err(settings_persistence_error)?;
        let sample_count = sample_count.max(0) as u64;
        let maximum_gap_ms = maximum_gap_ms.max(0) as u64;
        let observed_end_ms = last_sample_ms
            .map(|value| value.max(0) as u64)
            .unwrap_or(start_ms)
            .min(observed_end_ms);
        let mut missing_reasons = Vec::new();
        if sample_count == 0 {
            if label == "fine_0_30m" || last_timestamp_ms > fine_end {
                missing_reasons.push("horizon_samples_missing");
            }
        } else {
            if maximum_gap_ms > target_ms {
                missing_reasons.push("sample_gap_exceeds_target_cadence");
            }
            if label == "fine_0_30m"
                && first_sample_ms.is_some_and(|timestamp| {
                    (timestamp.max(0) as u64).saturating_sub(entry_timestamp_ms) > target_ms
                })
            {
                missing_reasons.push("entry_to_first_fine_sample_gap_exceeds_target");
            }
            if label == "coarse_after_30m"
                && first_sample_ms.is_some_and(|timestamp| {
                    (timestamp.max(0) as u64).saturating_sub(fine_end) > target_ms
                })
            {
                missing_reasons.push("fine_to_coarse_transition_gap_exceeds_target");
            }
        }
        let horizon_reached = last_timestamp_ms >= horizon_end
            && (label == "fine_0_30m" || last_timestamp_ms > fine_end);
        output.push(serde_json::json!({
            "horizon":label,
            "offset_start_ms":start_ms.saturating_sub(entry_timestamp_ms),
            "offset_end_ms":observed_end_ms.saturating_sub(entry_timestamp_ms),
            "target_interval_ms":target_ms,
            "sample_count":sample_count,
            "maximum_observed_gap_ms":maximum_gap_ms,
            "complete":missing_reasons.is_empty(),
            "horizon_reached":horizon_reached,
            "missing_reasons":missing_reasons,
            "first_sample_at_ms":first_sample_ms,
            "last_sample_at_ms":last_sample_ms
        }));
    }
    Ok(output)
}

fn read_trade_price_path_post_exit_coverage(
    connection: &rusqlite::Connection,
    trade_id: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_post_exit_segments')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if !table_exists {
        return Ok(serde_json::json!({
            "complete":false,"status":"unavailable",
            "sampling_interval_ms":POST_EXIT_SAMPLE_INTERVAL_MS,
            "maximum_allowed_gap_ms":POST_EXIT_PATH_MAX_GAP_MS,
            "segments":[],"samples":[],"missing_reasons":["post_exit_path_storage_unavailable"]
        }));
    }

    let mut segments = Vec::new();
    {
        let mut statement = connection
            .prepare(
                "SELECT event_id,path_epoch,sample_count,first_sequence,last_sequence,
                        first_timestamp_ms,last_timestamp_ms,maximum_gap_ms,sample_interval_ms,
                        complete,missing_reasons_json
                 FROM trade_price_path_post_exit_segments WHERE trade_id=?1
                 ORDER BY first_timestamp_ms,event_id,path_epoch",
            )
            .map_err(settings_persistence_error)?;
        let rows = statement
            .query_map([trade_id], |row| {
                let reasons: String = row.get(10)?;
                Ok(serde_json::json!({
                    "event_id":row.get::<_,String>(0)?,
                    "path_epoch":row.get::<_,String>(1)?,
                    "sample_count":row.get::<_,i64>(2)?.max(0),
                    "first_sequence":row.get::<_,i64>(3)?.max(0),
                    "last_sequence":row.get::<_,i64>(4)?.max(0),
                    "first_timestamp_ms":row.get::<_,i64>(5)?.max(0),
                    "last_timestamp_ms":row.get::<_,i64>(6)?.max(0),
                    "maximum_observed_gap_ms":row.get::<_,i64>(7)?.max(0),
                    "sampling_interval_ms":row.get::<_,i64>(8)?.max(0),
                    "complete":row.get::<_,i64>(9)? != 0,
                    "missing_reasons":serde_json::from_str::<Vec<String>>(&reasons).unwrap_or_default()
                }))
            })
            .map_err(settings_persistence_error)?;
        for row in rows {
            segments.push(row.map_err(settings_persistence_error)?);
        }
    }
    let sample_count: u64 = connection
        .query_row(
            "SELECT COUNT(*) FROM trade_price_path_post_exit_samples WHERE trade_id=?1",
            [trade_id],
            |row| row.get::<_, i64>(0).map(|count| count.max(0) as u64),
        )
        .map_err(settings_persistence_error)?;
    let returned_limit = MAX_POST_EXIT_PATH_RESPONSE_SAMPLES.saturating_add(1);
    let mut statement = connection
        .prepare(
            "SELECT event_id,path_epoch,sequence,timestamp_ms,sample_json
             FROM trade_price_path_post_exit_samples WHERE trade_id=?1
             ORDER BY timestamp_ms,sample_cursor LIMIT ?2",
        )
        .map_err(settings_persistence_error)?;
    let rows = statement
        .query_map(
            rusqlite::params![trade_id, i64::try_from(returned_limit).unwrap_or(i64::MAX)],
            |row| {
                let sample: String = row.get(4)?;
                Ok(serde_json::json!({
                    "event_id":row.get::<_,String>(0)?,
                    "path_epoch":row.get::<_,String>(1)?,
                    "sequence":row.get::<_,i64>(2)?,
                    "timestamp_ms":row.get::<_,i64>(3)?,
                    "sample":serde_json::from_str::<serde_json::Value>(&sample).unwrap_or(serde_json::Value::Null)
                }))
            },
        )
        .map_err(settings_persistence_error)?;
    let mut samples = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(settings_persistence_error)?;
    let truncated = samples.len() > MAX_POST_EXIT_PATH_RESPONSE_SAMPLES;
    samples.truncate(MAX_POST_EXIT_PATH_RESPONSE_SAMPLES);
    let complete = !segments.is_empty()
        && segments
            .iter()
            .all(|segment| segment["complete"].as_bool() == Some(true))
        && segments
            .iter()
            .map(|segment| segment["sample_count"].as_u64().unwrap_or_default())
            .sum::<u64>()
            == sample_count;
    let missing_reasons = segments
        .iter()
        .flat_map(|segment| {
            segment["missing_reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect::<std::collections::BTreeSet<_>>();
    Ok(serde_json::json!({
        "complete":complete,
        "status":if complete { "complete" } else if segments.is_empty() { "not_recorded" } else { "incomplete" },
        "sampling_interval_ms":POST_EXIT_SAMPLE_INTERVAL_MS,
        "maximum_allowed_gap_ms":POST_EXIT_PATH_MAX_GAP_MS,
        "sample_count":sample_count,
        "segments":segments,
        "samples":samples,
        "samples_truncated":truncated,
        "missing_reasons":missing_reasons
    }))
}

fn read_trade_price_path_progress(
    path: &PathBuf,
    trade_id: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    if !path.exists() {
        return Ok(serde_json::json!({
            "schema_version": 1,
            "trade_id": trade_id,
            "coverage_status": "no_durable_path",
            "history_complete": false,
            "total_sample_count": 0,
            "segments": [],
            "missing_reasons": ["settings_database_unavailable"],
            "capture_policy": trade_price_path_capture_policy(),
            "lifetime_excursion_evidence": {
                "complete": false,
                "missing_reasons": ["settings_database_unavailable"]
            },
            "replay_eligibility": {
                "status": "unavailable",
                "required_maximum_gap_ms": TRADE_PRICE_PATH_MAX_GAP_MS,
                "maximum_observed_gap_ms": null,
                "reason": "settings_database_unavailable"
            }
        }));
    }
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(settings_persistence_error)?;
    let samples_table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_samples')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if !samples_table_exists {
        return Ok(serde_json::json!({
            "schema_version": 1,
            "trade_id": trade_id,
            "coverage_status": "no_durable_path",
            "history_complete": false,
            "total_sample_count": 0,
            "segments": [],
            "missing_reasons": ["no_durable_path"],
            "capture_policy": trade_price_path_capture_policy(),
            "lifetime_excursion_evidence": read_trade_price_path_event_summary(&connection, trade_id)?,
            "replay_eligibility": {
                "status": "unavailable",
                "required_maximum_gap_ms": TRADE_PRICE_PATH_MAX_GAP_MS,
                "maximum_observed_gap_ms": null,
                "reason": "no_durable_path"
            }
        }));
    }
    let total_sample_count = connection
        .query_row(
            "SELECT COUNT(*) FROM trade_price_path_samples WHERE trade_id=?1",
            [trade_id],
            |row| row.get::<_, i64>(0).map(|count| count.max(0) as u64),
        )
        .map_err(settings_persistence_error)?;
    let mut segments = Vec::new();
    let mut segment_sample_count = 0_u64;
    {
        let mut statement = connection
            .prepare(
                "SELECT path_epoch,first_sequence,last_sequence,sample_count,first_timestamp_ms,
                        last_timestamp_ms,maximum_gap_ms,complete,missing_reasons_json
                 FROM trade_price_path_segments WHERE trade_id=?1 ORDER BY first_timestamp_ms,path_epoch",
            )
            .map_err(settings_persistence_error)?;
        let rows = statement
            .query_map([trade_id], |row| {
                let reasons_json: String = row.get(8)?;
                let reasons =
                    serde_json::from_str::<Vec<String>>(&reasons_json).unwrap_or_default();
                Ok(serde_json::json!({
                    "path_epoch": row.get::<_, String>(0)?,
                    "first_sequence": row.get::<_, i64>(1)?,
                    "last_sequence": row.get::<_, i64>(2)?,
                    "sample_count": row.get::<_, i64>(3)?,
                    "first_timestamp_ms": row.get::<_, i64>(4)?,
                    "last_timestamp_ms": row.get::<_, i64>(5)?,
                    "maximum_gap_ms": row.get::<_, i64>(6)?,
                    "complete": row.get::<_, i64>(7)? != 0,
                    "missing_reasons": reasons
                }))
            })
            .map_err(settings_persistence_error)?;
        for row in rows {
            let segment = row.map_err(settings_persistence_error)?;
            segment_sample_count = segment_sample_count
                .saturating_add(segment["sample_count"].as_u64().unwrap_or_default());
            segments.push(segment);
        }
    }
    let history_complete = segments.len() == 1
        && segment_sample_count == total_sample_count
        && segments
            .first()
            .is_some_and(|segment| segment["complete"].as_bool() == Some(true));
    let mut missing_reasons = segments
        .iter()
        .flat_map(|segment| {
            segment["missing_reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect::<std::collections::BTreeSet<_>>();
    if segments.len() > 1 {
        missing_reasons.insert("path_spans_process_or_position_epochs".into());
    }
    if segment_sample_count != total_sample_count {
        missing_reasons.insert("segment_sample_count_mismatch".into());
    }
    let maximum_observed_gap_ms = segments
        .iter()
        .filter_map(|segment| segment["maximum_gap_ms"].as_u64())
        .max()
        .unwrap_or_default();
    let replay_eligibility = if total_sample_count == 0 {
        serde_json::json!({
            "status": "unavailable",
            "required_maximum_gap_ms": TRADE_PRICE_PATH_MAX_GAP_MS,
            "maximum_observed_gap_ms": null,
            "reason": "no_durable_path"
        })
    } else if maximum_observed_gap_ms > TRADE_PRICE_PATH_MAX_GAP_MS {
        serde_json::json!({
            "status": "ineligible_coarse_sampling",
            "required_maximum_gap_ms": TRADE_PRICE_PATH_MAX_GAP_MS,
            "maximum_observed_gap_ms": maximum_observed_gap_ms,
            "reason": "coarse_samples_exceed_one_second_replay_resolution"
        })
    } else if history_complete {
        serde_json::json!({
            "status": "eligible",
            "required_maximum_gap_ms": TRADE_PRICE_PATH_MAX_GAP_MS,
            "maximum_observed_gap_ms": maximum_observed_gap_ms,
            "reason": null
        })
    } else {
        serde_json::json!({
            "status": "incomplete",
            "required_maximum_gap_ms": TRADE_PRICE_PATH_MAX_GAP_MS,
            "maximum_observed_gap_ms": maximum_observed_gap_ms,
            "reason": "durable_path_incomplete"
        })
    };
    Ok(serde_json::json!({
        "schema_version": 1,
        "trade_id": trade_id,
        "coverage_status": if history_complete { "complete" } else if total_sample_count == 0 { "no_durable_path" } else { "incomplete" },
        "history_complete": history_complete,
        "total_sample_count": total_sample_count,
        "segments": segments,
        "missing_reasons": missing_reasons,
        "capture_policy": trade_price_path_capture_policy(),
        "lifetime_excursion_evidence": read_trade_price_path_event_summary(&connection, trade_id)?,
        "replay_eligibility": replay_eligibility
    }))
}

/// Reads a path under its canonical trade ID, falling back to the exact
/// decision ID only when that canonical key has no durable samples. The
/// decision-to-trade relationship is supplied by the caller from the persisted
/// canonical lifecycle link table; this function never merges or rewrites
/// evidence across keys.
fn read_trade_price_path_progress_for_lifecycle(
    path: &PathBuf,
    canonical_trade_id: &str,
    decision_id: Option<&str>,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    let canonical = read_trade_price_path_progress(path, canonical_trade_id)?;
    let Some(decision_id) = decision_id
        .filter(|decision_id| !decision_id.trim().is_empty() && *decision_id != canonical_trade_id)
    else {
        return Ok((canonical, canonical_trade_id.to_owned()));
    };
    if canonical["total_sample_count"].as_u64().unwrap_or_default() > 0 {
        return Ok((canonical, canonical_trade_id.to_owned()));
    }

    let decision_keyed = read_trade_price_path_progress(path, decision_id)?;
    if decision_keyed["total_sample_count"]
        .as_u64()
        .unwrap_or_default()
        > 0
    {
        Ok((decision_keyed, decision_id.to_owned()))
    } else {
        Ok((canonical, canonical_trade_id.to_owned()))
    }
}

fn read_trade_price_path_page(
    path: &PathBuf,
    trade_id: &str,
    after_timestamp_ms: Option<u64>,
    after_cursor: Option<i64>,
    limit: usize,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let connection = rusqlite::Connection::open(path).map_err(settings_persistence_error)?;
    let table_exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_samples')",
        [], |row| row.get(0),
    ).map_err(settings_persistence_error)?;
    if !table_exists {
        return Ok(serde_json::json!({
            "schema_version": 1, "trade_id": trade_id, "coverage_status": "no_durable_path",
            "history_complete": false, "total_sample_count": 0, "segments": [], "samples": [],
            "next_timestamp_ms": null, "next_cursor": null, "has_more": false,
            "capture_policy":trade_price_path_capture_policy(),"horizon_coverage":[],
            "lifetime_excursion_evidence":read_trade_price_path_event_summary(&connection,trade_id)?,
            "replay_eligibility":{"status":"unavailable","required_maximum_gap_ms":TRADE_PRICE_PATH_MAX_GAP_MS,"maximum_observed_gap_ms":null,"reason":"no_durable_path"}
        }));
    }
    let total_count: u64 = connection
        .query_row(
            "SELECT COUNT(*) FROM trade_price_path_samples WHERE trade_id=?1",
            [trade_id],
            |row| row.get::<_, i64>(0).map(|value| value.max(0) as u64),
        )
        .map_err(settings_persistence_error)?;
    let mut segments = Vec::new();
    let mut segment_count_total = 0_u64;
    {
        let mut statement = connection.prepare(
            "SELECT path_epoch,first_sequence,last_sequence,sample_count,first_timestamp_ms,last_timestamp_ms,
                    maximum_gap_ms,complete,missing_reasons_json
             FROM trade_price_path_segments WHERE trade_id=?1 ORDER BY first_timestamp_ms,path_epoch",
        ).map_err(settings_persistence_error)?;
        let rows = statement
            .query_map([trade_id], |row| {
                let reasons_json: String = row.get(8)?;
                let reasons =
                    serde_json::from_str::<Vec<String>>(&reasons_json).unwrap_or_default();
                Ok(serde_json::json!({
                    "path_epoch":row.get::<_,String>(0)?,
                    "first_sequence":row.get::<_,i64>(1)?,
                    "last_sequence":row.get::<_,i64>(2)?,
                    "sample_count":row.get::<_,i64>(3)?,
                    "first_timestamp_ms":row.get::<_,i64>(4)?,
                    "last_timestamp_ms":row.get::<_,i64>(5)?,
                    "maximum_gap_ms":row.get::<_,i64>(6)?,
                    "complete":row.get::<_,i64>(7)? != 0,
                    "missing_reasons":reasons
                }))
            })
            .map_err(settings_persistence_error)?;
        for row in rows {
            let segment = row.map_err(settings_persistence_error)?;
            segment_count_total = segment_count_total
                .saturating_add(segment["sample_count"].as_u64().unwrap_or_default());
            segments.push(segment);
        }
    }
    let query_limit = limit.saturating_add(1);
    let mut statement = if after_timestamp_ms.is_some() && after_cursor.is_some() {
        connection.prepare(
            "SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json FROM trade_price_path_samples
             WHERE trade_id=?1 AND (timestamp_ms>?2 OR (timestamp_ms=?2 AND sample_cursor>?3))
             ORDER BY timestamp_ms,sample_cursor LIMIT ?4",
        )
    } else if after_timestamp_ms.is_none() && after_cursor.is_none() {
        connection.prepare(
            "SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json FROM trade_price_path_samples
             WHERE trade_id=?1 ORDER BY timestamp_ms,sample_cursor LIMIT ?2",
        )
    } else {
        return Err((StatusCode::BAD_REQUEST, "after_timestamp_ms and after_cursor must be supplied together".into()));
    }.map_err(settings_persistence_error)?;
    let rows = if let (Some(timestamp), Some(cursor)) = (after_timestamp_ms, after_cursor) {
        statement
            .query_map(
                rusqlite::params![
                    trade_id,
                    i64::try_from(timestamp).map_err(settings_persistence_error)?,
                    cursor,
                    i64::try_from(query_limit).map_err(settings_persistence_error)?
                ],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        decode_trade_price_sample_column(row, 4)?,
                    ))
                },
            )
            .map_err(settings_persistence_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(settings_persistence_error)?
    } else {
        statement
            .query_map(
                rusqlite::params![
                    trade_id,
                    i64::try_from(query_limit).map_err(settings_persistence_error)?
                ],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        decode_trade_price_sample_column(row, 4)?,
                    ))
                },
            )
            .map_err(settings_persistence_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(settings_persistence_error)?
    };
    let has_more = rows.len() > limit;
    let rows = rows.into_iter().take(limit).collect::<Vec<_>>();
    let mut samples = Vec::with_capacity(rows.len());
    let mut fee_schedule_events = BTreeMap::<String, serde_json::Value>::new();
    for (cursor, epoch, sequence, timestamp, sample) in rows {
        let mut sample = serde_json::to_value(sample).map_err(settings_persistence_error)?;
        if let Some((event_id, event)) = compact_path_fee_schedule_reference(&mut sample) {
            if fee_schedule_events
                .get(&event_id)
                .is_some_and(|existing| existing != &event)
            {
                sample["fee_schedule_reference"]["status"] = serde_json::json!("mismatched");
            } else {
                fee_schedule_events.insert(event_id, event);
            }
        }
        samples.push(serde_json::json!({
            "cursor":cursor,"path_epoch":epoch,"sequence":sequence,"timestamp_ms":timestamp,"sample":sample
        }));
    }
    let tail = samples.last();
    let next_timestamp_ms = tail.and_then(|row| row["timestamp_ms"].as_u64());
    let next_cursor = tail.and_then(|row| row["cursor"].as_i64());
    let history_complete = segments.len() == 1
        && segment_count_total == total_count
        && segments
            .first()
            .is_some_and(|segment| segment["complete"].as_bool() == Some(true));
    let mut missing_reasons = segments
        .iter()
        .flat_map(|segment| {
            segment["missing_reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect::<std::collections::BTreeSet<_>>();
    if segments.len() > 1 {
        missing_reasons.insert("path_spans_process_or_position_epochs".into());
    }
    if segment_count_total != total_count {
        missing_reasons.insert("segment_sample_count_mismatch".into());
    }
    let maximum_observed_gap_ms = segments
        .iter()
        .filter_map(|segment| segment["maximum_gap_ms"].as_u64())
        .max()
        .unwrap_or_default();
    let mut horizon_coverage = Vec::new();
    for segment in &segments {
        let Some(epoch) = segment["path_epoch"].as_str() else {
            continue;
        };
        let Some(entry_timestamp_ms) =
            trade_price_path_entry_timestamp(&connection, trade_id, epoch)?
        else {
            for (horizon, offset_start_ms, target_interval_ms) in [
                ("fine_0_30m", 0_u64, TRADE_PRICE_PATH_SAMPLE_INTERVAL_MS),
                (
                    "coarse_after_30m",
                    TRADE_PRICE_PATH_FINE_WINDOW_MS,
                    TRADE_PRICE_PATH_COARSE_INTERVAL_MS,
                ),
            ] {
                horizon_coverage.push(serde_json::json!({
                    "horizon":horizon,"offset_start_ms":offset_start_ms,
                    "offset_end_ms":offset_start_ms,"target_interval_ms":target_interval_ms,
                    "sample_count":0,"maximum_observed_gap_ms":null,"complete":false,
                    "horizon_reached":false,"missing_reasons":["entry_timestamp_unavailable"]
                }));
            }
            continue;
        };
        horizon_coverage.extend(read_trade_price_path_horizon_coverage(
            &connection,
            trade_id,
            epoch,
            entry_timestamp_ms,
            segment["last_timestamp_ms"].as_u64().unwrap_or_default(),
        )?);
    }
    let lifetime_excursion_evidence = read_trade_price_path_event_summary(&connection, trade_id)?;
    let post_exit_coverage = read_trade_price_path_post_exit_coverage(&connection, trade_id)?;
    let replay_eligibility = if total_count == 0 {
        serde_json::json!({
            "status":"unavailable","required_maximum_gap_ms":TRADE_PRICE_PATH_MAX_GAP_MS,
            "maximum_observed_gap_ms":null,"reason":"no_durable_path"
        })
    } else if maximum_observed_gap_ms > TRADE_PRICE_PATH_MAX_GAP_MS {
        serde_json::json!({
            "status":"ineligible_coarse_sampling",
            "required_maximum_gap_ms":TRADE_PRICE_PATH_MAX_GAP_MS,
            "maximum_observed_gap_ms":maximum_observed_gap_ms,
            "reason":"coarse_samples_exceed_one_second_replay_resolution"
        })
    } else if history_complete
        && post_exit_coverage["complete"].as_bool() == Some(true)
        && post_exit_coverage["segments"]
            .as_array()
            .is_some_and(|segments| segments.len() == 1)
    {
        serde_json::json!({
            "status":"eligible",
            "pre_exit_required_maximum_gap_ms":TRADE_PRICE_PATH_MAX_GAP_MS,
            "pre_exit_maximum_observed_gap_ms":maximum_observed_gap_ms,
            "post_exit_sampling_interval_ms":post_exit_coverage["segments"][0]["sampling_interval_ms"],
            "post_exit_maximum_allowed_gap_ms":POST_EXIT_PATH_MAX_GAP_MS,
            "post_exit_maximum_observed_gap_ms":post_exit_coverage["segments"][0]["maximum_observed_gap_ms"],
            "reason":null
        })
    } else if history_complete {
        serde_json::json!({
            "status":"incomplete_post_exit",
            "pre_exit_required_maximum_gap_ms":TRADE_PRICE_PATH_MAX_GAP_MS,
            "pre_exit_maximum_observed_gap_ms":maximum_observed_gap_ms,
            "post_exit_sampling_interval_ms":post_exit_coverage["segments"][0]["sampling_interval_ms"],
            "post_exit_maximum_allowed_gap_ms":POST_EXIT_PATH_MAX_GAP_MS,
            "post_exit_missing_reasons":post_exit_coverage["missing_reasons"],
            "reason":"post_exit_path_incomplete_or_not_recorded"
        })
    } else {
        serde_json::json!({
            "status":"incomplete","required_maximum_gap_ms":TRADE_PRICE_PATH_MAX_GAP_MS,
            "maximum_observed_gap_ms":maximum_observed_gap_ms,"reason":"durable_path_incomplete"
        })
    };
    Ok(serde_json::json!({
        "schema_version":1,"trade_id":trade_id,
        "coverage_status":if history_complete {"complete"} else if total_count==0 {"no_durable_path"} else {"incomplete"},
        "history_complete":history_complete,"total_sample_count":total_count,
        "segments":segments,"missing_reasons":missing_reasons,
        "capture_policy":trade_price_path_capture_policy(),
        "horizon_coverage":horizon_coverage,
        "post_exit_coverage":post_exit_coverage,
        "lifetime_excursion_evidence":lifetime_excursion_evidence,
        "replay_eligibility":replay_eligibility,
        "samples":samples,
        "fee_schedule_events":fee_schedule_events.values().collect::<Vec<_>>(),
        "next_timestamp_ms":if has_more {next_timestamp_ms} else {None},
        "next_cursor":if has_more {next_cursor} else {None},"has_more":has_more
    }))
}

const MAX_POST_EXIT_PATH_PAGE_SIZE: usize = 500;
const MAX_TRADE_PRICE_PATH_PAGE_BYTES: usize = 512 * 1024;

fn read_trade_price_path_post_exit_page(
    path: &PathBuf,
    trade_id: &str,
    event_id: &str,
    after_timestamp_ms: Option<u64>,
    after_cursor: Option<i64>,
    horizon_end_ms: Option<u64>,
    exit_timestamp_ms: Option<u64>,
    horizon_evidence_complete: bool,
    limit: usize,
) -> Result<serde_json::Value, (StatusCode, String)> {
    if after_timestamp_ms.is_some() != after_cursor.is_some() {
        return Err((
            StatusCode::BAD_REQUEST,
            "after_timestamp_ms and after_cursor must be supplied together".into(),
        ));
    }
    if !path.exists() {
        return Ok(serde_json::json!({
            "schema_version":1,"scope":"post_exit","trade_id":trade_id,"event_id":event_id,
            "coverage":{"status":"unavailable","complete":false,"sample_count":0,"segments":[],"missing_reasons":["settings_database_unavailable"]},
            "samples":[],"total_sample_count":0,"next_timestamp_ms":null,"next_cursor":null,"has_more":false
        }));
    }
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(settings_persistence_error)?;
    let table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_post_exit_samples')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if !table_exists {
        return Ok(serde_json::json!({
            "schema_version":1,"scope":"post_exit","trade_id":trade_id,"event_id":event_id,
            "coverage":{"status":"unavailable","complete":false,"sample_count":0,"segments":[],"missing_reasons":["post_exit_path_storage_unavailable"]},
            "samples":[],"total_sample_count":0,"next_timestamp_ms":null,"next_cursor":null,"has_more":false
        }));
    }

    let total_sample_count: u64 = if let Some(horizon_end_ms) = horizon_end_ms {
        connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_post_exit_samples WHERE trade_id=?1 AND event_id=?2 AND timestamp_ms<=?3",
                rusqlite::params![trade_id, event_id, i64::try_from(horizon_end_ms).map_err(settings_persistence_error)?],
                |row| row.get::<_, i64>(0).map(|count| count.max(0) as u64),
            )
            .map_err(settings_persistence_error)?
    } else {
        connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_post_exit_samples WHERE trade_id=?1 AND event_id=?2",
                rusqlite::params![trade_id, event_id],
                |row| row.get::<_, i64>(0).map(|count| count.max(0) as u64),
            )
            .map_err(settings_persistence_error)?
    };
    let segments_table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_post_exit_segments')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    let mut segments = Vec::new();
    if segments_table_exists {
        let mut statement = connection
            .prepare(
                "SELECT path_epoch,sample_count,first_sequence,last_sequence,first_timestamp_ms,
                        last_timestamp_ms,maximum_gap_ms,sample_interval_ms,complete,missing_reasons_json
                 FROM trade_price_path_post_exit_segments WHERE trade_id=?1 AND event_id=?2
                 ORDER BY first_timestamp_ms,path_epoch",
            )
            .map_err(settings_persistence_error)?;
        let rows = statement
            .query_map(rusqlite::params![trade_id, event_id], |row| {
                let reasons: String = row.get(9)?;
                Ok(serde_json::json!({
                    "path_epoch":row.get::<_,String>(0)?,
                    "sample_count":row.get::<_,i64>(1)?.max(0),
                    "first_sequence":row.get::<_,i64>(2)?.max(0),
                    "last_sequence":row.get::<_,i64>(3)?.max(0),
                    "first_timestamp_ms":row.get::<_,i64>(4)?.max(0),
                    "last_timestamp_ms":row.get::<_,i64>(5)?.max(0),
                    "maximum_observed_gap_ms":row.get::<_,i64>(6)?.max(0),
                    "sampling_interval_ms":row.get::<_,i64>(7)?.max(0),
                    "complete":row.get::<_,i64>(8)? != 0,
                    "missing_reasons":serde_json::from_str::<Vec<String>>(&reasons).unwrap_or_default()
                }))
            })
            .map_err(settings_persistence_error)?;
        for row in rows {
            segments.push(row.map_err(settings_persistence_error)?);
        }
    }
    let segment_sample_count = segments
        .iter()
        .map(|segment| segment["sample_count"].as_u64().unwrap_or_default())
        .sum::<u64>();
    let complete = !segments.is_empty()
        && segments
            .iter()
            .all(|segment| segment["complete"].as_bool() == Some(true))
        && segment_sample_count == total_sample_count;
    let mut missing_reasons = segments
        .iter()
        .flat_map(|segment| {
            segment["missing_reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect::<std::collections::BTreeSet<_>>();
    if total_sample_count == 0 {
        missing_reasons.insert("post_exit_samples_missing".to_owned());
    }
    if !segments_table_exists {
        missing_reasons.insert("post_exit_segment_coverage_unavailable".to_owned());
    }
    if segment_sample_count != total_sample_count {
        missing_reasons.insert("post_exit_segment_sample_count_mismatch".to_owned());
    }
    let mut coverage = serde_json::json!({
        "status":if complete {"complete"} else if segments.is_empty() {"not_recorded"} else {"incomplete"},
        "complete":complete,
        "sample_count":total_sample_count,
        "segments":segments,
        "missing_reasons":missing_reasons
    });
    if let (Some(horizon_end_ms), Some(exit_timestamp_ms)) = (horizon_end_ms, exit_timestamp_ms) {
        let window_rows = connection
            .prepare(
                "SELECT path_epoch,sequence,timestamp_ms,sample_json
                 FROM trade_price_path_post_exit_samples
                 WHERE trade_id=?1 AND event_id=?2 AND timestamp_ms<=?3
                 ORDER BY timestamp_ms,sample_cursor",
            )
            .map_err(settings_persistence_error)?
            .query_map(
                rusqlite::params![
                    trade_id,
                    event_id,
                    i64::try_from(horizon_end_ms).map_err(settings_persistence_error)?
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(settings_persistence_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(settings_persistence_error)?;
        let mut timestamps = Vec::with_capacity(window_rows.len());
        let mut valid_identity = !window_rows.is_empty() && segments.len() == 1;
        let mut previous_source: Option<(String, String, u64, u64)> = None;
        for (path_epoch, sequence, timestamp, serialized) in &window_rows {
            let sample: serde_json::Value =
                serde_json::from_str(serialized).map_err(settings_persistence_error)?;
            let (Some(timestamp), Some(sequence)) = (
                u64::try_from(*timestamp).ok(),
                u64::try_from(*sequence).ok(),
            ) else {
                valid_identity = false;
                continue;
            };
            if sample["epoch"].as_str() != Some(path_epoch.as_str())
                || !post_exit_sample_has_valid_freshness(&sample)
                || sample["sequence"].as_u64() != Some(sequence)
            {
                valid_identity = false;
            }
            if let Some((source_system, source_epoch, cursor, previous_sequence)) = &previous_source
                && (sample["quote_source_system"].as_str() != Some(source_system.as_str())
                    || sample["quote_source_epoch"].as_str() != Some(source_epoch.as_str())
                    || sample["quote_source_cursor"]
                        .as_u64()
                        .is_none_or(|current| current <= *cursor)
                    || sequence != previous_sequence.saturating_add(1))
            {
                valid_identity = false;
            }
            previous_source = Some((
                sample["quote_source_system"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                sample["quote_source_epoch"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                sample["quote_source_cursor"].as_u64().unwrap_or_default(),
                sequence,
            ));
            timestamps.push((timestamp, sequence));
        }
        let maximum_gap_ms = timestamps
            .windows(2)
            .map(|pair| pair[1].0.saturating_sub(pair[0].0))
            .max()
            .unwrap_or_default();
        let first_at = timestamps.first().map(|value| value.0).unwrap_or_default();
        let last_at = timestamps.last().map(|value| value.0).unwrap_or_default();
        let window_complete = horizon_evidence_complete
            && valid_identity
            && first_at >= exit_timestamp_ms
            && first_at.saturating_sub(exit_timestamp_ms) <= POST_EXIT_PATH_MAX_GAP_MS
            && last_at >= horizon_end_ms.saturating_sub(POST_EXIT_PATH_MAX_GAP_MS)
            && maximum_gap_ms <= POST_EXIT_PATH_MAX_GAP_MS;
        let window_reasons = if window_complete {
            Vec::<String>::new()
        } else {
            vec!["requested_post_exit_horizon_window_incomplete".to_owned()]
        };
        let segment_seed = coverage["segments"]
            .as_array()
            .and_then(|segments| segments.first())
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let sampling_interval = segment_seed["sampling_interval_ms"].clone();
        let segment = serde_json::json!({
            "path_epoch":segment_seed["path_epoch"],
            "sample_count":timestamps.len(),
            "first_sequence":timestamps.first().map(|value|value.1),
            "last_sequence":timestamps.last().map(|value|value.1),
            "first_timestamp_ms":first_at,
            "last_timestamp_ms":last_at,
            "maximum_observed_gap_ms":maximum_gap_ms,
            "sampling_interval_ms":sampling_interval,
            "complete":window_complete,
            "missing_reasons":window_reasons
        });
        coverage["status"] = serde_json::json!(if timestamps.is_empty() {
            "not_recorded"
        } else if window_complete {
            "complete"
        } else {
            "incomplete"
        });
        coverage["complete"] = serde_json::json!(window_complete);
        coverage["sample_count"] = serde_json::json!(timestamps.len());
        coverage["segments"] = serde_json::json!([segment]);
        coverage["missing_reasons"] = serde_json::json!(if window_complete {
            Vec::<String>::new()
        } else {
            window_reasons
        });
    }

    let limit = limit.clamp(1, MAX_POST_EXIT_PATH_PAGE_SIZE);
    let query_limit = i64::try_from(limit.saturating_add(1)).unwrap_or(i64::MAX);
    let mut statement = connection
        .prepare(
            "SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json
             FROM trade_price_path_post_exit_samples WHERE trade_id=?1 AND event_id=?2
               AND (?3 IS NULL OR timestamp_ms<=?3)
               AND (?4 IS NULL OR timestamp_ms>?4 OR (timestamp_ms=?4 AND sample_cursor>?5))
             ORDER BY timestamp_ms,sample_cursor LIMIT ?6",
        )
        .map_err(settings_persistence_error)?;
    let rows = statement
        .query_map(
            rusqlite::params![
                trade_id,
                event_id,
                horizon_end_ms
                    .map(i64::try_from)
                    .transpose()
                    .map_err(settings_persistence_error)?,
                after_timestamp_ms
                    .map(i64::try_from)
                    .transpose()
                    .map_err(settings_persistence_error)?,
                after_cursor,
                query_limit
            ],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .map_err(settings_persistence_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(settings_persistence_error)?;

    let row_limit_more = rows.len() > limit;
    let mut samples = Vec::with_capacity(rows.len().min(limit));
    let mut fee_schedule_events = BTreeMap::<String, serde_json::Value>::new();
    let mut byte_limit_more = false;
    for (cursor, path_epoch, sequence, timestamp_ms, sample_json) in rows.into_iter().take(limit) {
        let mut sample: serde_json::Value =
            serde_json::from_str(&sample_json).map_err(settings_persistence_error)?;
        if sample["epoch"].as_str() != Some(path_epoch.as_str())
            || sample["sequence"].as_i64() != Some(sequence)
            || sample["timestamp"].as_i64() != Some(timestamp_ms)
        {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                "Persisted post-exit sample provenance does not match its trade/event/epoch row"
                    .into(),
            ));
        }
        let mut candidate_fee_schedule_events = fee_schedule_events.clone();
        if let Some((event_id, event)) = compact_path_fee_schedule_reference(&mut sample) {
            if candidate_fee_schedule_events
                .get(&event_id)
                .is_some_and(|existing| existing != &event)
            {
                sample["fee_schedule_reference"]["status"] = serde_json::json!("mismatched");
            } else {
                candidate_fee_schedule_events.insert(event_id, event);
            }
        }
        let row = serde_json::json!({
            "cursor":cursor,
            "path_epoch":path_epoch,
            "sequence":sequence,
            "timestamp_ms":timestamp_ms,
            "sample":sample
        });
        let mut candidate_samples = samples.clone();
        candidate_samples.push(row.clone());
        let candidate = serde_json::json!({
            "schema_version":1,"scope":"post_exit","trade_id":trade_id,"event_id":event_id,
            "coverage":coverage,"samples":candidate_samples,"total_sample_count":total_sample_count,
            "fee_schedule_events":candidate_fee_schedule_events.values().collect::<Vec<_>>(),
            "next_timestamp_ms":timestamp_ms,"next_cursor":cursor,"has_more":true,
            "maximum_page_rows":MAX_POST_EXIT_PATH_PAGE_SIZE,
            "maximum_page_bytes":MAX_TRADE_PRICE_PATH_PAGE_BYTES
        });
        let candidate_bytes = serde_json::to_vec(&candidate).map_err(settings_persistence_error)?;
        if candidate_bytes.len() > MAX_TRADE_PRICE_PATH_PAGE_BYTES {
            if samples.is_empty() {
                return Err((
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "A single stored post-exit sample exceeds the response byte limit".into(),
                ));
            }
            byte_limit_more = true;
            break;
        }
        samples.push(row);
        fee_schedule_events = candidate_fee_schedule_events;
    }
    let has_more = row_limit_more || byte_limit_more;
    let tail = samples.last();
    let next_timestamp_ms = has_more
        .then(|| tail.and_then(|row| row["timestamp_ms"].as_i64()))
        .flatten();
    let next_cursor = has_more
        .then(|| tail.and_then(|row| row["cursor"].as_i64()))
        .flatten();
    let page = serde_json::json!({
        "schema_version":1,"scope":"post_exit","trade_id":trade_id,"event_id":event_id,
        "coverage":coverage,"samples":samples,"total_sample_count":total_sample_count,
        "fee_schedule_events":fee_schedule_events.values().collect::<Vec<_>>(),
        "next_timestamp_ms":next_timestamp_ms,"next_cursor":next_cursor,"has_more":has_more,
        "maximum_page_rows":MAX_POST_EXIT_PATH_PAGE_SIZE,
        "maximum_page_bytes":MAX_TRADE_PRICE_PATH_PAGE_BYTES
    });
    if serde_json::to_vec(&page)
        .map_err(settings_persistence_error)?
        .len()
        > MAX_TRADE_PRICE_PATH_PAGE_BYTES
    {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "Post-exit page envelope exceeds the response byte limit".into(),
        ));
    }
    Ok(page)
}

#[derive(serde::Deserialize)]
struct TradePricePathQuery {
    trade_id: String,
    scope: Option<String>,
    event_id: Option<String>,
    after_timestamp_ms: Option<u64>,
    after_cursor: Option<i64>,
    limit: Option<usize>,
    graph_limit: Option<usize>,
    horizon_ms: Option<u64>,
}

const MAX_TRADE_PRICE_PATH_GRAPH_POINTS: usize = 500;

fn unique_open_path_decision_alias(
    settings: &Settings,
    canonical_trade_id: &str,
) -> Option<String> {
    let mut matches = Vec::new();
    for positions in settings.strategy_positions.values() {
        for position in positions.values() {
            if position.quantity.abs() <= 1e-12 {
                continue;
            }
            let Some(decision_id) = position.entry_decision_id.as_deref() else {
                continue;
            };
            if settings
                .canonical_lifecycle_links
                .get(decision_id)
                .is_some_and(|identity| identity.trade_id == canonical_trade_id)
            {
                matches.push(decision_id.to_owned());
            }
        }
    }
    (matches.len() == 1).then(|| matches.remove(0))
}

fn unique_closed_path_decision_alias(
    settings: &Settings,
    canonical_trade_id: &str,
) -> Option<String> {
    let mut matches = settings
        .canonical_lifecycle_links
        .iter()
        .filter(|(_, identity)| identity.trade_id == canonical_trade_id)
        .map(|(decision_id, _)| decision_id.clone())
        .collect::<Vec<_>>();
    (matches.len() == 1).then(|| matches.remove(0))
}

fn read_trade_price_path_page_for_lifecycle(
    path: &PathBuf,
    canonical_trade_id: &str,
    decision_alias: Option<&str>,
    after_timestamp_ms: Option<u64>,
    after_cursor: Option<i64>,
    limit: usize,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    let canonical = read_trade_price_path_page(
        path,
        canonical_trade_id,
        after_timestamp_ms,
        after_cursor,
        limit,
    )?;
    let Some(decision_alias) =
        decision_alias.filter(|alias| !alias.trim().is_empty() && *alias != canonical_trade_id)
    else {
        return Ok((canonical, canonical_trade_id.to_owned()));
    };
    if canonical["total_sample_count"].as_u64().unwrap_or_default() > 0 {
        return Ok((canonical, canonical_trade_id.to_owned()));
    }

    let aliased = read_trade_price_path_page(
        path,
        decision_alias,
        after_timestamp_ms,
        after_cursor,
        limit,
    )?;
    if aliased["total_sample_count"].as_u64().unwrap_or_default() > 0 {
        Ok((aliased, decision_alias.to_owned()))
    } else {
        Ok((canonical, canonical_trade_id.to_owned()))
    }
}

fn read_trade_price_path_graph_for_lifecycle(
    path: &PathBuf,
    canonical_trade_id: &str,
    decision_alias: Option<&str>,
    graph_limit: usize,
) -> Result<(serde_json::Value, String), (StatusCode, String)> {
    let (mut page, storage_trade_id) =
        read_trade_price_path_progress_for_lifecycle(path, canonical_trade_id, decision_alias)?;
    let total_count = page["total_sample_count"].as_u64().unwrap_or_default();
    let event_evidence = &page["lifetime_excursion_evidence"];
    let mfe_timestamp = event_evidence["gross_mfe_at_ms"]
        .as_u64()
        .and_then(|value| i64::try_from(value).ok());
    let mae_timestamp = event_evidence["gross_mae_at_ms"]
        .as_u64()
        .and_then(|value| i64::try_from(value).ok());

    let mut samples = Vec::new();
    if total_count > 0 {
        let connection = rusqlite::Connection::open(path).map_err(settings_persistence_error)?;
        let mut statement = connection
            .prepare(
                "WITH ordered AS (
                    SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json,
                           ROW_NUMBER() OVER (ORDER BY timestamp_ms,sample_cursor)-1 AS ordinal,
                           COUNT(*) OVER () AS total
                    FROM trade_price_path_samples WHERE trade_id=?1
                 )
                 SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json
                 FROM ordered
                 WHERE ?2 >= total OR ordinal=0 OR ordinal=total-1
                    OR CAST(ordinal * (?2 - 1) / MAX(total - 1, 1) AS INTEGER)
                       > CAST((ordinal - 1) * (?2 - 1) / MAX(total - 1, 1) AS INTEGER)
                    OR timestamp_ms=?3 OR timestamp_ms=?4
                 ORDER BY timestamp_ms,sample_cursor",
            )
            .map_err(settings_persistence_error)?;
        let rows = statement
            .query_map(
                rusqlite::params![
                    storage_trade_id,
                    i64::try_from(graph_limit).map_err(settings_persistence_error)?,
                    mfe_timestamp,
                    mae_timestamp
                ],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        decode_trade_price_sample_column(row, 4)?,
                    ))
                },
            )
            .map_err(settings_persistence_error)?;
        for row in rows {
            let (cursor, epoch, sequence, timestamp_ms, sample) =
                row.map_err(settings_persistence_error)?;
            samples.push(serde_json::json!({
                "cursor":cursor,
                "path_epoch":epoch,
                "sequence":sequence,
                "timestamp_ms":timestamp_ms,
                "sample":serde_json::to_value(sample).map_err(settings_persistence_error)?
            }));
        }
    }

    page["trade_id"] = serde_json::json!(canonical_trade_id);
    page["storage_trade_id"] = serde_json::json!(storage_trade_id);
    page["storage_identity_status"] =
        serde_json::json!(if page["storage_trade_id"] == page["trade_id"] {
            "canonical"
        } else {
            "exact_entry_decision_alias"
        });
    page["samples"] = serde_json::json!(samples);
    page["graph_sampled"] = serde_json::json!(true);
    page["graph_sample_limit"] = serde_json::json!(graph_limit);
    page["graph_sample_count"] = serde_json::json!(page["samples"].as_array().map_or(0, Vec::len));
    page["graph_downsampled"] =
        serde_json::json!(page["graph_sample_count"].as_u64().unwrap_or_default() < total_count);
    page["has_more"] = serde_json::json!(false);
    page["next_timestamp_ms"] = serde_json::Value::Null;
    page["next_cursor"] = serde_json::Value::Null;
    Ok((page, storage_trade_id))
}

fn trade_path_acquisition_classification(
    position_open: bool,
    post_exit_pending: bool,
    durable_history_complete: bool,
) -> &'static str {
    if position_open {
        "ongoing_live_acquisition"
    } else if post_exit_pending {
        "ongoing_post_exit_continuation"
    } else if durable_history_complete {
        "complete"
    } else {
        "permanently_unrecoverable_historical_gap"
    }
}

fn label_trade_path_storage_identity(
    mut page: serde_json::Value,
    canonical_trade_id: &str,
    storage_trade_id: &str,
) -> serde_json::Value {
    page["trade_id"] = serde_json::json!(canonical_trade_id);
    page["storage_trade_id"] = serde_json::json!(storage_trade_id);
    page["storage_identity_status"] =
        serde_json::json!(if canonical_trade_id == storage_trade_id {
            "canonical"
        } else {
            "exact_entry_decision_alias"
        });
    page
}

async fn get_trade_price_path(
    State(state): State<AutoTraderState>,
    axum::extract::Query(query): axum::extract::Query<TradePricePathQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let requested_horizon_ms = query.horizon_ms;
    if query.trade_id.trim().is_empty()
        || query.trade_id.len() > 256
        || query.trade_id.chars().any(char::is_control)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "A stable trade_id is required".into(),
        ));
    }
    let scope = query.scope.unwrap_or_else(|| "pre_exit".to_owned());
    if !matches!(scope.as_str(), "pre_exit" | "post_exit") {
        return Err((
            StatusCode::BAD_REQUEST,
            "scope must be pre_exit or post_exit".into(),
        ));
    }
    let is_post_exit = scope == "post_exit";
    if query.graph_limit.is_some_and(|limit| {
        !(2..=MAX_TRADE_PRICE_PATH_GRAPH_POINTS).contains(&limit)
            || is_post_exit
            || query.after_timestamp_ms.is_some()
            || query.after_cursor.is_some()
    }) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "graph_limit must be between 2 and {MAX_TRADE_PRICE_PATH_GRAPH_POINTS} for pre-exit paths"
            ),
        ));
    }
    let graph_limit = query.graph_limit;
    if requested_horizon_ms
        .is_some_and(|horizon| !is_post_exit || horizon == 0 || horizon > 30 * 24 * 60 * 60 * 1_000)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "horizon_ms is only valid for post_exit and must be at most 30 days".into(),
        ));
    }
    let event_id = match (scope.as_str(), query.event_id.as_deref()) {
        ("post_exit", Some(event_id))
            if !event_id.trim().is_empty()
                && event_id.len() <= 512
                && !event_id.chars().any(char::is_control) =>
        {
            Some(event_id.to_owned())
        }
        ("post_exit", _) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "post_exit scope requires a stable event_id".into(),
            ));
        }
        ("pre_exit", Some(_)) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "event_id is only valid for post_exit scope".into(),
            ));
        }
        _ => None,
    };
    let requested_limit = query.limit.unwrap_or(250).clamp(1, 1_000);
    let trade_id = query.trade_id;
    let after_timestamp = query.after_timestamp_ms;
    let after_cursor = query.after_cursor;
    let settings = state.settings.lock().await;
    let directly_open = settings
        .strategy_positions
        .values()
        .flat_map(|positions| positions.values())
        .any(|position| {
            position.quantity.abs() > 1e-12
                && position.trade_id.as_deref() == Some(trade_id.as_str())
        });
    let open_decision_alias = unique_open_path_decision_alias(&settings, &trade_id);
    let position_open = directly_open || open_decision_alias.is_some();
    let decision_alias =
        open_decision_alias.or_else(|| unique_closed_path_decision_alias(&settings, &trade_id));
    let post_exit_pending = settings
        .post_exit_observations
        .iter()
        .any(|observation| observation["trade_id"].as_str() == Some(trade_id.as_str()));
    let post_exit_exit_timestamp_ms = event_id.as_ref().and_then(|event_id| {
        settings
            .post_exit_observations
            .iter()
            .chain(settings.post_exit_adaptation_history.iter())
            .find(|observation| observation["event_id"].as_str() == Some(event_id.as_str()))
            .and_then(|observation| observation["exit_timestamp_ms"].as_u64())
    });
    let horizon_evidence_complete =
        requested_horizon_ms
            .zip(event_id.as_deref())
            .is_some_and(|(horizon, event_id)| {
                settings
                    .post_exit_adaptation_history
                    .iter()
                    .find(|observation| observation["event_id"].as_str() == Some(event_id))
                    .is_some_and(|observation| {
                        observation["horizon_ms"].as_u64().unwrap_or_default() >= horizon
                            && observation["price_path_evidence"]["complete"].as_bool()
                                == Some(true)
                    })
            });
    let horizon_end_ms = requested_horizon_ms
        .zip(post_exit_exit_timestamp_ms)
        .map(|(horizon, exit_at)| exit_at.saturating_add(horizon));
    if requested_horizon_ms.is_some() && horizon_end_ms.is_none() {
        return Err((
            StatusCode::NOT_FOUND,
            "post-exit horizon has no retained canonical observation".into(),
        ));
    }
    drop(settings);
    let path = settings_database_path(&state.settings_path);
    if let Some(graph_limit) = graph_limit {
        let lookup_trade_id = trade_id.clone();
        let lookup_decision_alias = decision_alias.clone();
        let path_for_read = path.clone();
        let (mut page, storage_trade_id) = tokio::task::spawn_blocking(move || {
            read_trade_price_path_graph_for_lifecycle(
                &path_for_read,
                &lookup_trade_id,
                lookup_decision_alias.as_deref(),
                graph_limit,
            )
        })
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
        page["scope"] = serde_json::json!("pre_exit");
        page["acquisition_classification"] =
            serde_json::json!(trade_path_acquisition_classification(
                position_open,
                post_exit_pending,
                page["history_complete"].as_bool() == Some(true),
            ));
        page["acquisition_classification_basis"] =
            serde_json::json!("current_open_position_or_post_exit_queue_and_durable_path_segments");
        page = label_trade_path_storage_identity(page, &trade_id, &storage_trade_id);
        let encoded_len = serde_json::to_vec(&page)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .len();
        if encoded_len > MAX_TRADE_PRICE_PATH_PAGE_BYTES {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "The downsampled durable path exceeds the 512 KiB page bound".into(),
            ));
        }
        return Ok(Json(page));
    }
    let mut page_limit = requested_limit.min(MAX_POST_EXIT_PATH_PAGE_SIZE);
    loop {
        let lookup_trade_id = trade_id.clone();
        let lookup_decision_alias = decision_alias.clone();
        let event_id_for_read = event_id.clone();
        let path_for_read = path.clone();
        let result = tokio::task::spawn_blocking(move || {
            if is_post_exit {
                let page = read_trade_price_path_post_exit_page(
                    &path_for_read,
                    &lookup_trade_id,
                    event_id_for_read.as_deref().unwrap_or_default(),
                    after_timestamp,
                    after_cursor,
                    horizon_end_ms,
                    post_exit_exit_timestamp_ms,
                    horizon_evidence_complete,
                    page_limit,
                )?;
                Ok((page, lookup_trade_id))
            } else {
                read_trade_price_path_page_for_lifecycle(
                    &path_for_read,
                    &lookup_trade_id,
                    lookup_decision_alias.as_deref(),
                    after_timestamp,
                    after_cursor,
                    page_limit,
                )
            }
        })
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
        let (mut page, storage_trade_id) = result;
        page["scope"] = serde_json::json!(scope.as_str());
        if is_post_exit {
            page["storage_trade_id"] = serde_json::json!(storage_trade_id);
            page["storage_identity_status"] = serde_json::json!("canonical");
            page["acquisition_classification"] = serde_json::json!(if post_exit_pending {
                "ongoing_post_exit_continuation"
            } else if page["coverage"]["complete"].as_bool() == Some(true) {
                "complete_post_exit_evidence"
            } else {
                "permanently_unrecoverable_historical_gap"
            });
            page["acquisition_classification_basis"] =
                serde_json::json!("exact_trade_event_post_exit_segments_and_pending_queue");
        } else {
            page = label_trade_path_storage_identity(page, &trade_id, &storage_trade_id);
            let classification = trade_path_acquisition_classification(
                position_open,
                post_exit_pending,
                page["history_complete"].as_bool() == Some(true),
            );
            page["acquisition_classification"] = serde_json::json!(classification);
            page["acquisition_classification_basis"] = serde_json::json!(
                "current_open_position_or_post_exit_queue_and_durable_path_segments"
            );
        }
        let encoded_len = serde_json::to_vec(&page)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .len();
        if encoded_len <= MAX_TRADE_PRICE_PATH_PAGE_BYTES {
            return Ok(Json(page));
        }
        if page_limit == 1 {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "A single durable market-path observation exceeds the 512 KiB page bound".into(),
            ));
        }
        page_limit = (page_limit / 2).max(1);
    }
}

#[derive(serde::Deserialize)]
struct TradePathWhatIfRequest {
    trade_id: String,
    candidate_policy_id: String,
    candidate_policy_version: String,
    candidate_parameters: learning::ProfitProtectionParameters,
    candidate_maximum_holding_duration_days: Option<f64>,
}

const WHAT_IF_REPLAY_PAGE_SIZE: usize = 500;
const WHAT_IF_REPLAY_TIME_BUDGET: Duration = Duration::from_secs(5);
const POST_EXIT_PATH_MAX_GAP_MS: u64 = POST_EXIT_SAMPLE_INTERVAL_MS * 2;
const MAX_POST_EXIT_PATH_RESPONSE_SAMPLES: usize = 2_000;

async fn post_trade_price_path_what_if(
    State(state): State<AutoTraderState>,
    axum::Json(request): axum::Json<TradePathWhatIfRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if request.trade_id.trim().is_empty()
        || request.trade_id.len() > 256
        || request.trade_id.chars().any(char::is_control)
        || request.candidate_policy_id.trim().is_empty()
        || request.candidate_policy_version.trim().is_empty()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Stable trade and candidate policy identities are required".into(),
        ));
    }
    let path = settings_database_path(&state.settings_path);
    let trade_id = request.trade_id;
    let policy_id = request.candidate_policy_id;
    let policy_version = request.candidate_policy_version;
    let parameters = request.candidate_parameters;
    let candidate_maximum_holding_duration_days = request.candidate_maximum_holding_duration_days;
    let read = tokio::task::spawn_blocking(move || {
        replay_trade_price_path_what_if(
            &path,
            &trade_id,
            &policy_id,
            &policy_version,
            parameters,
            candidate_maximum_holding_duration_days,
        )
    })
    .await
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
    Ok(Json(read))
}

type DurablePathSampleRow = (i64, String, i64, i64, Vec<u8>);

fn compact_path_fee_schedule_reference(
    sample: &mut serde_json::Value,
) -> Option<(String, serde_json::Value)> {
    let reference = sample["fee_schedule_reference"].as_object_mut()?;
    let event = reference.remove("schedule_event")?;
    let event_id = event["event_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())?
        .to_owned();
    reference.insert("schedule_event_id".to_owned(), serde_json::json!(event_id));
    Some((event_id, event))
}

fn read_durable_path_sample_page(
    connection: &rusqlite::Connection,
    trade_id: &str,
    event_id: &str,
    post_exit: bool,
    after_timestamp_ms: Option<i64>,
    after_cursor: Option<i64>,
) -> Result<Vec<DurablePathSampleRow>, (StatusCode, String)> {
    if after_timestamp_ms.is_some() != after_cursor.is_some() {
        return Err((
            StatusCode::BAD_REQUEST,
            "Path page cursor is incomplete".into(),
        ));
    }
    let query = match (post_exit, after_timestamp_ms.is_some()) {
        (false, false) => {
            "SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json FROM trade_price_path_samples WHERE trade_id=?1 ORDER BY timestamp_ms,sample_cursor LIMIT ?2"
        }
        (false, true) => {
            "SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json FROM trade_price_path_samples WHERE trade_id=?1 AND (timestamp_ms>?2 OR (timestamp_ms=?2 AND sample_cursor>?3)) ORDER BY timestamp_ms,sample_cursor LIMIT ?4"
        }
        (true, false) => {
            "SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json FROM trade_price_path_post_exit_samples WHERE trade_id=?1 AND event_id=?2 ORDER BY timestamp_ms,sample_cursor LIMIT ?3"
        }
        (true, true) => {
            "SELECT sample_cursor,path_epoch,sequence,timestamp_ms,sample_json FROM trade_price_path_post_exit_samples WHERE trade_id=?1 AND event_id=?2 AND (timestamp_ms>?3 OR (timestamp_ms=?3 AND sample_cursor>?4)) ORDER BY timestamp_ms,sample_cursor LIMIT ?5"
        }
    };
    let mut statement = connection
        .prepare(query)
        .map_err(settings_persistence_error)?;
    let decode = |row: &rusqlite::Row<'_>| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, i64>(3)?,
            row.get_ref(4)?.as_bytes()?.to_vec(),
        ))
    };
    let rows = match (post_exit, after_timestamp_ms, after_cursor) {
        (false, None, None) => statement
            .query_map(
                rusqlite::params![trade_id, WHAT_IF_REPLAY_PAGE_SIZE as i64],
                decode,
            )
            .map_err(settings_persistence_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(settings_persistence_error)?,
        (false, Some(timestamp), Some(cursor)) => statement
            .query_map(
                rusqlite::params![trade_id, timestamp, cursor, WHAT_IF_REPLAY_PAGE_SIZE as i64],
                decode,
            )
            .map_err(settings_persistence_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(settings_persistence_error)?,
        (true, None, None) => statement
            .query_map(
                rusqlite::params![trade_id, event_id, WHAT_IF_REPLAY_PAGE_SIZE as i64],
                decode,
            )
            .map_err(settings_persistence_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(settings_persistence_error)?,
        (true, Some(timestamp), Some(cursor)) => statement
            .query_map(
                rusqlite::params![
                    trade_id,
                    event_id,
                    timestamp,
                    cursor,
                    WHAT_IF_REPLAY_PAGE_SIZE as i64
                ],
                decode,
            )
            .map_err(settings_persistence_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(settings_persistence_error)?,
        _ => unreachable!("cursor presence was validated"),
    };
    Ok(rows)
}

fn replay_trade_price_path_what_if(
    path: &PathBuf,
    trade_id: &str,
    candidate_policy_id: &str,
    candidate_policy_version: &str,
    candidate: learning::ProfitProtectionParameters,
    candidate_maximum_holding_duration_days: Option<f64>,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let connection = rusqlite::Connection::open(path).map_err(settings_persistence_error)?;
    let context_table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_replay_context')",
            [], |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if !context_table_exists {
        return Ok(
            serde_json::json!({"schema_version":1,"status":"unavailable","trade_id":trade_id,"reason":"completed_replay_context_missing"}),
        );
    }
    let context: Option<String> = connection
        .query_row(
            "SELECT payload FROM trade_price_path_replay_context WHERE trade_id=?1",
            [trade_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(settings_persistence_error)?;
    let Some(context) = context else {
        return Ok(
            serde_json::json!({"schema_version":1,"status":"unavailable","trade_id":trade_id,"reason":"completed_replay_context_missing"}),
        );
    };
    let context: serde_json::Value =
        serde_json::from_str(&context).map_err(settings_persistence_error)?;
    let segment = connection.query_row(
        "SELECT path_epoch,sample_count,complete,missing_reasons_json,maximum_gap_ms FROM trade_price_path_segments WHERE trade_id=?1 ORDER BY first_timestamp_ms,path_epoch",
        [trade_id],
        |row| Ok((row.get::<_,String>(0)?,row.get::<_,i64>(1)?,row.get::<_,i64>(2)?,row.get::<_,String>(3)?,row.get::<_,i64>(4)?)),
    ).optional().map_err(settings_persistence_error)?;
    let Some((path_epoch, segment_count, complete, missing_json, maximum_gap_ms)) = segment else {
        return Ok(
            serde_json::json!({"schema_version":1,"status":"unavailable","trade_id":trade_id,"reason":"durable_path_segment_missing"}),
        );
    };
    let segment_count_total: u64 = connection
        .query_row(
            "SELECT COUNT(*) FROM trade_price_path_segments WHERE trade_id=?1",
            [trade_id],
            |row| row.get::<_, i64>(0).map(|value| value.max(0) as u64),
        )
        .map_err(settings_persistence_error)?;
    let sample_count: u64 = connection
        .query_row(
            "SELECT COUNT(*) FROM trade_price_path_samples WHERE trade_id=?1",
            [trade_id],
            |row| row.get::<_, i64>(0).map(|value| value.max(0) as u64),
        )
        .map_err(settings_persistence_error)?;
    let event_id = context["event_id"].as_str().unwrap_or_default();
    let post_exit_table_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='trade_price_path_post_exit_segments')",
            [],
            |row| row.get(0),
        )
        .map_err(settings_persistence_error)?;
    if !post_exit_table_exists {
        return Ok(serde_json::json!({
            "schema_version":1,"status":"unavailable","learning_eligible":false,
            "trade_id":trade_id,"reason":"post_exit_path_incomplete",
            "post_exit_missing_reasons":["post_exit_path_storage_unavailable"]
        }));
    }
    let post_exit_segment = connection
        .query_row(
            "SELECT path_epoch,sample_count,complete,missing_reasons_json,maximum_gap_ms,sample_interval_ms
             FROM trade_price_path_post_exit_segments WHERE trade_id=?1 AND event_id=?2
             ORDER BY first_timestamp_ms,path_epoch",
            rusqlite::params![trade_id, event_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()
        .map_err(settings_persistence_error)?;
    let post_exit_segments_count: u64 = connection
        .query_row(
            "SELECT COUNT(*) FROM trade_price_path_post_exit_segments WHERE trade_id=?1 AND event_id=?2",
            rusqlite::params![trade_id, event_id],
            |row| row.get::<_, i64>(0).map(|count| count.max(0) as u64),
        )
        .map_err(settings_persistence_error)?;
    let post_exit_sample_count: u64 = connection
        .query_row(
            "SELECT COUNT(*) FROM trade_price_path_post_exit_samples WHERE trade_id=?1 AND event_id=?2",
            rusqlite::params![trade_id, event_id],
            |row| row.get::<_, i64>(0).map(|count| count.max(0) as u64),
        )
        .map_err(settings_persistence_error)?;
    let Some((
        _post_exit_epoch,
        post_exit_segment_sample_count,
        post_exit_complete,
        post_exit_missing_json,
        post_exit_maximum_gap_ms,
        post_exit_sample_interval_ms,
    )) = post_exit_segment
    else {
        return Ok(serde_json::json!({
            "schema_version":1,"status":"unavailable","learning_eligible":false,
            "trade_id":trade_id,"reason":"post_exit_path_incomplete",
            "post_exit_missing_reasons":["post_exit_path_not_recorded"]
        }));
    };
    let post_exit_missing_reasons =
        serde_json::from_str::<Vec<String>>(&post_exit_missing_json).unwrap_or_default();
    if post_exit_segments_count != 1
        || post_exit_complete != 1
        || !post_exit_missing_reasons.is_empty()
        || post_exit_sample_count
            != u64::try_from(post_exit_segment_sample_count).unwrap_or_default()
    {
        return Ok(serde_json::json!({
            "schema_version":1,"status":"unavailable","learning_eligible":false,
            "trade_id":trade_id,"reason":"post_exit_path_incomplete",
            "post_exit_missing_reasons":post_exit_missing_reasons
        }));
    }
    if post_exit_maximum_gap_ms > POST_EXIT_PATH_MAX_GAP_MS as i64 {
        return Ok(serde_json::json!({
            "schema_version":1,"status":"unavailable","learning_eligible":false,
            "trade_id":trade_id,"reason":"post_exit_resolution_exceeds_declared_120s_policy",
            "post_exit_maximum_observed_gap_ms":post_exit_maximum_gap_ms,
            "post_exit_sampling_interval_ms":post_exit_sample_interval_ms,
            "post_exit_maximum_allowed_gap_ms":POST_EXIT_PATH_MAX_GAP_MS
        }));
    }
    let missing_reasons = serde_json::from_str::<Vec<String>>(&missing_json).unwrap_or_default();
    if maximum_gap_ms > TRADE_PRICE_PATH_MAX_GAP_MS as i64 {
        return Ok(serde_json::json!({
            "schema_version":1,"status":"unavailable","learning_eligible":false,
            "trade_id":trade_id,"reason":"replay_resolution_exceeds_one_second",
            "maximum_observed_gap_ms":maximum_gap_ms,
            "required_maximum_gap_ms":TRADE_PRICE_PATH_MAX_GAP_MS
        }));
    }
    if segment_count_total != 1
        || complete != 1
        || !missing_reasons.is_empty()
        || sample_count != u64::try_from(segment_count).unwrap_or_default()
    {
        return Ok(
            serde_json::json!({"schema_version":1,"status":"unavailable","trade_id":trade_id,"reason":"durable_path_incomplete","missing_reasons":missing_reasons}),
        );
    }
    let metadata = serde_json::json!({
        "trade_id":trade_id,"history_complete":true,"complete":true,"segment_count":1,
        "path_epoch":path_epoch,
        "sample_count":sample_count.saturating_add(post_exit_sample_count),
        "pre_exit_sample_count":sample_count,
        "post_exit_sample_count":post_exit_sample_count,
        "post_exit_sampling_interval_ms":post_exit_sample_interval_ms,
        "post_exit_maximum_observed_gap_ms":post_exit_maximum_gap_ms
    });
    let Some(mut replay) = learning::DurableTradeWhatIfReplay::new_with_maximum_holding_duration(
        &context,
        &metadata,
        candidate_policy_id,
        candidate_policy_version,
        candidate,
        candidate_maximum_holding_duration_days,
    ) else {
        let reason = if candidate_maximum_holding_duration_days.is_some() {
            "candidate_maximum_holding_duration_spec_missing_or_invalid"
        } else {
            "replay_input_lineage_incomplete_or_invalid"
        };
        return Ok(
            serde_json::json!({"schema_version":1,"status":"unavailable","trade_id":trade_id,"reason":reason}),
        );
    };
    let started = Instant::now();
    let mut after_timestamp_ms = None;
    let mut after_cursor = None;
    for post_exit in [false, true] {
        after_timestamp_ms = None;
        after_cursor = None;
        loop {
            if started.elapsed() >= WHAT_IF_REPLAY_TIME_BUDGET {
                return Ok(serde_json::json!({
                    "schema_version":1,"status":"not_computed","learning_eligible":false,
                    "trade_id":trade_id,"reason":"replay_time_budget_exceeded",
                    "processed_sample_count":replay.processed_sample_count(),
                    "total_sample_count":sample_count.saturating_add(post_exit_sample_count),
                    "replay_scope":if post_exit {"post_exit"} else {"pre_exit"},
                    "after_timestamp_ms":after_timestamp_ms,"after_cursor":after_cursor,
                    "time_budget_ms":WHAT_IF_REPLAY_TIME_BUDGET.as_millis()
                }));
            }
            let rows = read_durable_path_sample_page(
                &connection,
                trade_id,
                event_id,
                post_exit,
                after_timestamp_ms.map(|timestamp| timestamp as i64),
                after_cursor,
            )?;
            if rows.is_empty() {
                break;
            }
            for (cursor, path_epoch, sequence, timestamp, payload) in rows {
                let sample =
                    decode_trade_price_sample(&payload).map_err(settings_persistence_error)?;
                let sample = serde_json::to_value(sample).map_err(settings_persistence_error)?;
                if sample["epoch"].as_str() != Some(path_epoch.as_str())
                    || sample["sequence"].as_u64() != u64::try_from(sequence).ok()
                    || sample["timestamp"].as_u64() != u64::try_from(timestamp).ok()
                    || !replay.push_sample(&sample)
                {
                    return Ok(serde_json::json!({
                        "schema_version":1,"status":"unavailable","trade_id":trade_id,
                        "reason":"durable_sample_provenance_or_order_invalid",
                        "replay_scope":if post_exit {"post_exit"} else {"pre_exit"},
                        "processed_sample_count":replay.processed_sample_count(),
                        "total_sample_count":sample_count.saturating_add(post_exit_sample_count),
                        "after_timestamp_ms":timestamp,"after_cursor":cursor
                    }));
                }
                after_timestamp_ms = Some(timestamp as u64);
                after_cursor = Some(cursor);
            }
        }
    }
    let Some(mut result) = replay.finish() else {
        return Ok(
            serde_json::json!({"schema_version":1,"status":"unavailable","trade_id":trade_id,"reason":"replay_horizon_or_threshold_evidence_incomplete","total_sample_count":sample_count.saturating_add(post_exit_sample_count),"after_timestamp_ms":after_timestamp_ms,"after_cursor":after_cursor}),
        );
    };
    result["path_resolution"] = serde_json::json!({
        "pre_exit_maximum_gap_ms":TRADE_PRICE_PATH_MAX_GAP_MS,
        "post_exit_sampling_interval_ms":post_exit_sample_interval_ms,
        "post_exit_maximum_observed_gap_ms":post_exit_maximum_gap_ms,
        "post_exit_maximum_allowed_gap_ms":POST_EXIT_PATH_MAX_GAP_MS,
        "post_exit_policy":"declared_coarse_continuation"
    });
    result["pre_exit_sample_count"] = serde_json::json!(sample_count);
    result["post_exit_sample_count"] = serde_json::json!(post_exit_sample_count);
    Ok(result)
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
    let value = serde_json::to_value(settings).map_err(settings_persistence_error)?;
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
    persist_trade_price_path_samples(&transaction, settings)?;
    backfill_historical_excursion_summaries(&transaction)?;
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

#[derive(Default)]
struct PersistedPathSegmentProgress {
    first_sequence: u64,
    last_sequence: u64,
    sample_count: u64,
    first_timestamp_ms: u64,
    last_timestamp_ms: u64,
    maximum_gap_ms: u64,
    complete: bool,
    missing_reasons: std::collections::BTreeSet<String>,
}

fn persist_trade_price_path_samples(
    transaction: &rusqlite::Transaction<'_>,
    settings: &Settings,
) -> Result<(), (StatusCode, String)> {
    const MAX_PATH_GAP_MS: u64 = 1_000;
    transaction
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS trade_price_path_samples (
             sample_cursor INTEGER PRIMARY KEY AUTOINCREMENT,
             trade_id TEXT NOT NULL,
             path_epoch TEXT NOT NULL,
             sequence INTEGER NOT NULL,
             timestamp_ms INTEGER NOT NULL,
             sample_json TEXT NOT NULL,
             UNIQUE(trade_id,path_epoch,sequence)
         );
         DROP INDEX IF EXISTS trade_price_path_samples_page;
         CREATE INDEX IF NOT EXISTS trade_price_path_samples_chronological_page
             ON trade_price_path_samples(trade_id,timestamp_ms,sample_cursor);
         CREATE TABLE IF NOT EXISTS trade_price_path_segments (
             trade_id TEXT NOT NULL,
             path_epoch TEXT NOT NULL,
             first_sequence INTEGER NOT NULL,
             last_sequence INTEGER NOT NULL,
             sample_count INTEGER NOT NULL,
             first_timestamp_ms INTEGER NOT NULL,
             last_timestamp_ms INTEGER NOT NULL,
             maximum_gap_ms INTEGER NOT NULL,
             complete INTEGER NOT NULL,
             missing_reasons_json TEXT NOT NULL,
             PRIMARY KEY(trade_id,path_epoch)
         );
         CREATE TABLE IF NOT EXISTS trade_price_path_replay_context (
             trade_id TEXT PRIMARY KEY,
             event_id TEXT NOT NULL UNIQUE,
             payload TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS trade_price_path_event_summary (
             trade_id TEXT PRIMARY KEY,
             entry_timestamp_ms INTEGER NOT NULL,
             gross_mfe_percent REAL,
             gross_mae_percent REAL,
             event_sample_count INTEGER NOT NULL,
             event_maximum_gap_ms INTEGER NOT NULL,
             event_metrics_complete INTEGER NOT NULL,
             restart_interrupted INTEGER NOT NULL,
             threshold_crossings_json TEXT NOT NULL,
             gross_mfe_at_ms INTEGER,
             gross_mae_at_ms INTEGER,
             lifetime_excursion_evidence_json TEXT NOT NULL DEFAULT '{}',
             finalized INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS trade_price_path_historical_backfill_status (
             trade_id TEXT PRIMARY KEY,
             event_id TEXT NOT NULL,
             status TEXT NOT NULL,
             reason TEXT,
             source_path_epoch TEXT,
             source_sample_count INTEGER NOT NULL DEFAULT 0,
             provenance_json TEXT NOT NULL,
             evidence_exit_at_ms INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS trade_price_path_post_exit_samples (
             sample_cursor INTEGER PRIMARY KEY AUTOINCREMENT,
             trade_id TEXT NOT NULL,
             event_id TEXT NOT NULL,
             path_epoch TEXT NOT NULL,
             sequence INTEGER NOT NULL,
             timestamp_ms INTEGER NOT NULL,
             sample_json TEXT NOT NULL,
             UNIQUE(trade_id,event_id,path_epoch,sequence)
         );
         CREATE INDEX IF NOT EXISTS trade_price_path_post_exit_chronological_page
             ON trade_price_path_post_exit_samples(trade_id,event_id,timestamp_ms,sample_cursor);
         CREATE TABLE IF NOT EXISTS trade_price_path_post_exit_segments (
             trade_id TEXT NOT NULL,
             event_id TEXT NOT NULL,
             path_epoch TEXT NOT NULL,
             sample_count INTEGER NOT NULL,
             first_sequence INTEGER NOT NULL,
             last_sequence INTEGER NOT NULL,
             first_timestamp_ms INTEGER NOT NULL,
             last_timestamp_ms INTEGER NOT NULL,
             maximum_gap_ms INTEGER NOT NULL,
             sample_interval_ms INTEGER NOT NULL,
             complete INTEGER NOT NULL,
             missing_reasons_json TEXT NOT NULL,
             PRIMARY KEY(trade_id,event_id,path_epoch)
         );",
        )
        .map_err(settings_persistence_error)?;

    for (column, declaration) in [
        ("gross_mfe_at_ms", "INTEGER"),
        ("gross_mae_at_ms", "INTEGER"),
        (
            "lifetime_excursion_evidence_json",
            "TEXT NOT NULL DEFAULT '{}'",
        ),
    ] {
        let exists: bool = transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('trade_price_path_event_summary') WHERE name=?1)",
                [column],
                |row| row.get(0),
            )
            .map_err(settings_persistence_error)?;
        if !exists {
            transaction
                .execute_batch(&format!(
                    "ALTER TABLE trade_price_path_event_summary ADD COLUMN {column} {declaration}"
                ))
                .map_err(settings_persistence_error)?;
        }
    }

    for position in settings
        .strategy_positions
        .values()
        .flat_map(|lots| lots.values())
    {
        let (Some(trade_id), Some(active_epoch)) = (
            position
                .trade_id
                .as_deref()
                .filter(|value| !value.trim().is_empty()),
            position
                .price_path_epoch
                .as_deref()
                .filter(|value| !value.trim().is_empty()),
        ) else {
            continue;
        };
        let epochs = position
            .price_path
            .iter()
            .filter_map(|sample| sample.epoch.as_deref())
            .collect::<std::collections::BTreeSet<_>>();
        for epoch in epochs {
            let mut progress = transaction.query_row(
                "SELECT first_sequence,last_sequence,sample_count,first_timestamp_ms,last_timestamp_ms,
                        maximum_gap_ms,complete,missing_reasons_json
                 FROM trade_price_path_segments WHERE trade_id=?1 AND path_epoch=?2",
                rusqlite::params![trade_id, epoch],
                |row| {
                    let reasons_json: String = row.get(7)?;
                    let reasons = serde_json::from_str::<Vec<String>>(&reasons_json)
                        .unwrap_or_default().into_iter().collect::<std::collections::BTreeSet<_>>();
                    Ok(PersistedPathSegmentProgress {
                        first_sequence: row.get::<_, i64>(0)? as u64,
                        last_sequence: row.get::<_, i64>(1)? as u64,
                        sample_count: row.get::<_, i64>(2)? as u64,
                        first_timestamp_ms: row.get::<_, i64>(3)? as u64,
                        last_timestamp_ms: row.get::<_, i64>(4)? as u64,
                        maximum_gap_ms: row.get::<_, i64>(5)? as u64,
                        complete: row.get::<_, i64>(6)? != 0,
                        missing_reasons: reasons,
                    })
                },
            ).optional().map_err(settings_persistence_error)?.unwrap_or_default();
            if progress.sample_count == 0 {
                progress.complete = true;
            }
            let mut samples = position
                .price_path
                .iter()
                .filter(|sample| sample.epoch.as_deref() == Some(epoch))
                .collect::<Vec<_>>();
            samples.sort_by_key(|sample| sample.sequence);
            let persisted_last_sequence = progress.last_sequence;
            let mut previous_quote_source = if progress.sample_count > 0 {
                transaction
                    .query_row(
                        "SELECT sample_json FROM trade_price_path_samples
                         WHERE trade_id=?1 AND path_epoch=?2 AND sequence=?3",
                        rusqlite::params![
                            trade_id,
                            epoch,
                            i64::try_from(progress.last_sequence)
                                .map_err(settings_persistence_error)?
                        ],
                        |row| decode_trade_price_sample_column(row, 0),
                    )
                    .optional()
                    .map_err(settings_persistence_error)?
                    .map(|sample: TradePriceSample| {
                        (
                            sample.quote_source_system,
                            sample.quote_source_epoch,
                            sample.quote_source_cursor,
                        )
                    })
            } else {
                None
            };
            for sample in samples
                .into_iter()
                .filter(|sample| sample.sequence > persisted_last_sequence)
            {
                let quote_identity_complete = sample
                    .quote_source_system
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                    && sample
                        .quote_source_epoch
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty())
                    && sample.quote_source_cursor.is_some_and(|cursor| cursor > 0)
                    && sample
                        .quote_source_record_id
                        .as_deref()
                        .is_some_and(|value| !value.trim().is_empty());
                let source_fresh = sample.source_fresh == Some(true)
                    && sample.freshness_contract_version == Some(1)
                    && sample.freshness_max_age_ms.is_some()
                    && sample.source_updated_at_ms.is_some_and(|source_timestamp| {
                        source_timestamp <= sample.timestamp
                            && sample.timestamp.saturating_sub(source_timestamp)
                                <= sample.freshness_max_age_ms.unwrap_or_default()
                    });
                if progress.sample_count == 0 {
                    progress.first_sequence = sample.sequence;
                    progress.first_timestamp_ms = sample.timestamp;
                    if sample.sequence != 1
                        && epoch == active_epoch
                        && !position.price_path_restart_interrupted
                    {
                        progress
                            .missing_reasons
                            .insert("initial_sequence_missing".to_owned());
                    }
                    if !position.price_path_restart_interrupted
                        && position.entry_timestamp_ms > 0
                        && (sample.timestamp < position.entry_timestamp_ms
                            || sample.timestamp.saturating_sub(position.entry_timestamp_ms)
                                > MAX_PATH_GAP_MS)
                    {
                        progress
                            .missing_reasons
                            .insert("entry_to_first_sample_gap_exceeds_bound".to_owned());
                    }
                } else {
                    let gap = sample.timestamp.saturating_sub(progress.last_timestamp_ms);
                    progress.maximum_gap_ms = progress.maximum_gap_ms.max(gap);
                    let expected_gap_ms = trade_price_path_interval_ms(
                        position.entry_timestamp_ms,
                        progress.last_timestamp_ms,
                    );
                    if sample.sequence != progress.last_sequence.saturating_add(1) {
                        progress
                            .missing_reasons
                            .insert("path_sequence_gap".to_owned());
                    }
                    if sample.timestamp <= progress.last_timestamp_ms || gap > expected_gap_ms {
                        progress
                            .missing_reasons
                            .insert("path_time_gap_exceeds_scheduled_cadence".to_owned());
                    }
                }
                if !source_fresh {
                    progress
                        .missing_reasons
                        .insert("source_freshness_incomplete".to_owned());
                }
                if !quote_identity_complete {
                    progress
                        .missing_reasons
                        .insert("quote_source_identity_missing".to_owned());
                }
                let current_quote_source = (
                    sample.quote_source_system.clone(),
                    sample.quote_source_epoch.clone(),
                    sample.quote_source_cursor,
                );
                if previous_quote_source.as_ref().is_some_and(|previous| {
                    previous.0 != current_quote_source.0 || previous.1 != current_quote_source.1
                }) {
                    progress
                        .missing_reasons
                        .insert("quote_source_epoch_changed".to_owned());
                }
                if previous_quote_source.as_ref().is_some_and(|previous| {
                    previous.0 == current_quote_source.0
                        && previous.1 == current_quote_source.1
                        && previous.2.zip(current_quote_source.2).is_none_or(
                            |(previous_cursor, current_cursor)| current_cursor <= previous_cursor,
                        )
                }) {
                    progress
                        .missing_reasons
                        .insert("quote_source_cursor_not_increasing".to_owned());
                }
                if position.price_path_restart_interrupted {
                    progress
                        .missing_reasons
                        .insert("process_restart_interrupted".to_owned());
                }
                if position.price_path_truncated {
                    progress
                        .missing_reasons
                        .insert("legacy_raw_path_truncated".to_owned());
                }
                transaction.execute(
                    "INSERT OR IGNORE INTO trade_price_path_samples(trade_id,path_epoch,sequence,timestamp_ms,sample_json)
                     VALUES(?1,?2,?3,?4,?5)",
                    rusqlite::params![trade_id, epoch, i64::try_from(sample.sequence).map_err(settings_persistence_error)?,
                        i64::try_from(sample.timestamp).map_err(settings_persistence_error)?,
                        encode_trade_price_sample(sample).map_err(settings_persistence_error)?],
                ).map_err(settings_persistence_error)?;
                progress.last_sequence = sample.sequence;
                progress.last_timestamp_ms = sample.timestamp;
                progress.sample_count = progress.sample_count.saturating_add(1);
                previous_quote_source = Some(current_quote_source);
            }
            if position.price_path_restart_interrupted {
                progress
                    .missing_reasons
                    .insert("process_restart_interrupted".to_owned());
            }
            if position.price_path_truncated {
                progress
                    .missing_reasons
                    .insert("legacy_raw_path_truncated".to_owned());
            }
            if position.price_path_finalized {
                progress
                    .missing_reasons
                    .remove("post_exit_observation_pending");
            } else {
                progress
                    .missing_reasons
                    .insert("post_exit_observation_pending".to_owned());
            }
            progress.complete =
                progress.missing_reasons.is_empty() && position.price_path_finalized;
            transaction.execute(
                "INSERT INTO trade_price_path_segments(trade_id,path_epoch,first_sequence,last_sequence,
                     sample_count,first_timestamp_ms,last_timestamp_ms,maximum_gap_ms,complete,missing_reasons_json)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                 ON CONFLICT(trade_id,path_epoch) DO UPDATE SET
                     last_sequence=excluded.last_sequence,sample_count=excluded.sample_count,
                     last_timestamp_ms=excluded.last_timestamp_ms,maximum_gap_ms=excluded.maximum_gap_ms,
                     complete=excluded.complete,missing_reasons_json=excluded.missing_reasons_json",
                rusqlite::params![trade_id, epoch, i64::try_from(progress.first_sequence).map_err(settings_persistence_error)?,
                    i64::try_from(progress.last_sequence).map_err(settings_persistence_error)?,
                    i64::try_from(progress.sample_count).map_err(settings_persistence_error)?,
                    i64::try_from(progress.first_timestamp_ms).map_err(settings_persistence_error)?,
                    i64::try_from(progress.last_timestamp_ms).map_err(settings_persistence_error)?,
                    i64::try_from(progress.maximum_gap_ms).map_err(settings_persistence_error)?,
                    if progress.complete { 1_i64 } else { 0_i64 },
                    serde_json::to_string(&progress.missing_reasons.into_iter().collect::<Vec<_>>()).map_err(settings_persistence_error)?],
            ).map_err(settings_persistence_error)?;
        }
        persist_trade_price_path_event_summary(transaction, trade_id, position)?;
    }
    // A closed position is removed from strategy_positions during fill
    // accounting. Preserve pre-exit replay samples in the one-second segment;
    // post-exit continuation is stored under its own declared cadence.
    for observation in &settings.post_exit_observations {
        let Some(trade_id) = observation["trade_id"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
        else {
            continue;
        };
        let mut samples = Vec::new();
        for value in observation["pre_exit_price_path"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Ok(sample) = serde_json::from_value::<TradePriceSample>(value.clone()) {
                samples.push(sample);
            }
        }
        persist_trade_price_path_post_exit_samples(transaction, settings, observation)?;
        let path_epoch = observation["pre_exit_price_path_evidence"]["active_path_epoch"]
            .as_str()
            .filter(|epoch| !epoch.trim().is_empty())
            .or_else(|| samples.iter().find_map(|sample| sample.epoch.as_deref()));
        let Some(path_epoch) = path_epoch.filter(|_| !samples.is_empty()) else {
            let mut incomplete = TraderPosition::default();
            incomplete.trade_id = Some(trade_id.to_owned());
            incomplete.entry_timestamp_ms = observation["entry_context"]["timestamp_ms"]
                .as_u64()
                .unwrap_or_default();
            incomplete.price_path_lifetime_evidence =
                Some(observation["pre_exit_price_path_evidence"].clone());
            incomplete.price_path_gross_mfe_percent =
                observation["pre_exit_price_path_evidence"]["event_driven_gross_mfe_percent"]
                    .as_f64();
            incomplete.price_path_gross_mae_percent =
                observation["pre_exit_price_path_evidence"]["event_driven_gross_mae_percent"]
                    .as_f64();
            incomplete.price_path_gross_mfe_at_ms =
                observation["pre_exit_price_path_evidence"]["gross_mfe_at_ms"].as_u64();
            incomplete.price_path_gross_mae_at_ms =
                observation["pre_exit_price_path_evidence"]["gross_mae_at_ms"].as_u64();
            incomplete.price_path_restart_interrupted =
                observation["path_restart_interrupted"].as_bool() == Some(true);
            incomplete.price_path_event_metrics_complete =
                observation["pre_exit_price_path_evidence"]["event_driven_metrics_complete"]
                    .as_bool()
                    == Some(true);
            incomplete.price_path_event_sample_count = observation["pre_exit_price_path_evidence"]
                ["event_driven_sample_count"]
                .as_u64()
                .unwrap_or_default();
            incomplete.price_path_event_maximum_gap_ms =
                observation["pre_exit_price_path_evidence"]["event_driven_maximum_gap_ms"]
                    .as_u64()
                    .unwrap_or_default();
            persist_trade_price_path_event_summary(transaction, trade_id, &incomplete)?;
            continue;
        };
        let mut pending = Settings::default();
        let mut position = TraderPosition::default();
        position.trade_id = Some(trade_id.to_owned());
        position.price_path_epoch = Some(path_epoch.to_owned());
        position.entry_timestamp_ms = observation["entry_context"]["timestamp_ms"]
            .as_u64()
            .unwrap_or_default();
        position.price_path_total_samples =
            observation["pre_exit_price_path_evidence"]["total_sample_count"]
                .as_u64()
                .unwrap_or(samples.len() as u64);
        position.price_path_truncated =
            observation["pre_exit_price_path_evidence"]["missing_coverage"]
                .as_array()
                .is_some_and(|reasons| {
                    reasons
                        .iter()
                        .any(|reason| reason == "price_path_retention_truncated")
                });
        position.price_path_restart_interrupted =
            observation["path_restart_interrupted"].as_bool() == Some(true);
        position.price_path_finalized =
            observation["completion_pending_durable"].as_bool() == Some(true);
        position.price_path_gross_mfe_percent =
            observation["pre_exit_price_path_evidence"]["event_driven_gross_mfe_percent"].as_f64();
        position.price_path_gross_mae_percent =
            observation["pre_exit_price_path_evidence"]["event_driven_gross_mae_percent"].as_f64();
        position.price_path_gross_mfe_at_ms =
            observation["pre_exit_price_path_evidence"]["gross_mfe_at_ms"].as_u64();
        position.price_path_gross_mae_at_ms =
            observation["pre_exit_price_path_evidence"]["gross_mae_at_ms"].as_u64();
        position.price_path_lifetime_evidence =
            Some(observation["pre_exit_price_path_evidence"].clone());
        position.price_path_event_sample_count =
            observation["pre_exit_price_path_evidence"]["event_driven_sample_count"]
                .as_u64()
                .unwrap_or_default();
        position.price_path_event_maximum_gap_ms =
            observation["pre_exit_price_path_evidence"]["event_driven_maximum_gap_ms"]
                .as_u64()
                .unwrap_or_default();
        position.price_path_event_metrics_complete =
            observation["pre_exit_price_path_evidence"]["event_driven_metrics_complete"].as_bool()
                == Some(true);
        position.price_path_threshold_crossings =
            observation["pre_exit_price_path_evidence"]["threshold_crossings"]
                .as_array()
                .cloned()
                .unwrap_or_default();
        position.price_path = samples;
        pending
            .strategy_positions
            .entry(
                observation["symbol"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_owned(),
            )
            .or_default()
            .insert(
                observation["strategy"]
                    .as_str()
                    .unwrap_or("post-exit")
                    .to_owned(),
                position,
            );
        persist_trade_price_path_samples(transaction, &pending)?;
        if observation["completion_pending_durable"].as_bool() == Some(true) {
            let segment_complete: bool = transaction
                .query_row(
                    "SELECT COUNT(*)=1 AND COALESCE(MIN(complete),0)=1 FROM trade_price_path_segments WHERE trade_id=?1",
                    [trade_id],
                    |row| row.get(0),
                )
                .map_err(settings_persistence_error)?;
            let post_exit_complete: bool = transaction
                .query_row(
                    "SELECT COUNT(*)=1 AND COALESCE(MIN(complete),0)=1 FROM trade_price_path_post_exit_segments WHERE trade_id=?1 AND event_id=?2",
                    rusqlite::params![trade_id, observation["event_id"].as_str().unwrap_or_default()],
                    |row| row.get(0),
                )
                .map_err(settings_persistence_error)?;
            if segment_complete && post_exit_complete {
                // Keep only replay inputs and source references here. Raw path
                // samples and per-quote fee observations are rebuilt from the
                // authoritative sample table and fee schedule intervals.
                let mut context = observation.clone();
                if let Some(object) = context.as_object_mut() {
                    object.remove("pre_exit_price_path");
                    object.remove("price_path");
                }
                let exit_timestamp = observation["exit_timestamp_ms"]
                    .as_u64()
                    .unwrap_or_default();
                context["horizon_ms"] = serde_json::json!(
                    observation["observe_at_ms"]
                        .as_u64()
                        .unwrap_or(exit_timestamp)
                        .saturating_sub(exit_timestamp)
                );
                if let Some(history) = settings
                    .post_exit_adaptation_history
                    .iter()
                    .find(|item| item["event_id"].as_str() == observation["event_id"].as_str())
                {
                    context["observed_at_ms"] = history["observed_at_ms"].clone();
                    context["post_exit_path_evidence"] = history["price_path_evidence"].clone();
                    if history.get("independent_reconciliation").is_some() {
                        context["independent_reconciliation"] =
                            history["independent_reconciliation"].clone();
                    }
                }
                context["durable_context_schema_version"] = serde_json::Value::from(1);
                if context["counterfactual_exit_fee_attribution"].is_object() {
                    if let Some(object) =
                        context["counterfactual_exit_fee_attribution"].as_object_mut()
                    {
                        object.remove("quote_observations");
                    }
                }
                let payload =
                    serde_json::to_string(&context).map_err(settings_persistence_error)?;
                let existing = transaction
                    .query_row(
                        "SELECT event_id,payload FROM trade_price_path_replay_context WHERE trade_id=?1",
                        [trade_id],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .optional()
                    .map_err(settings_persistence_error)?;
                if let Some((existing_event_id, existing_payload)) = existing {
                    if existing_event_id != observation["event_id"].as_str().unwrap_or_default()
                        || existing_payload != payload
                    {
                        return Err((
                            StatusCode::CONFLICT,
                            "Conflicting immutable replay context for trade".into(),
                        ));
                    }
                } else {
                    transaction
                        .execute(
                            "INSERT INTO trade_price_path_replay_context(trade_id,event_id,payload) VALUES(?1,?2,?3)",
                            rusqlite::params![trade_id, observation["event_id"].as_str().unwrap_or_default(), payload],
                        )
                        .map_err(settings_persistence_error)?;
                }
            }
        }
    }
    Ok(())
}

fn persist_trade_price_path_post_exit_samples(
    transaction: &rusqlite::Transaction<'_>,
    settings: &Settings,
    observation: &serde_json::Value,
) -> Result<(), (StatusCode, String)> {
    let (Some(trade_id), Some(event_id), Some(path_epoch)) = (
        observation["trade_id"]
            .as_str()
            .filter(|value| !value.trim().is_empty()),
        observation["event_id"]
            .as_str()
            .filter(|value| !value.trim().is_empty()),
        observation["pre_exit_price_path_evidence"]["active_path_epoch"]
            .as_str()
            .filter(|value| !value.trim().is_empty()),
    ) else {
        return Ok(());
    };
    let mut samples = observation["price_path"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| {
            let timestamp = value["timestamp"].as_u64()?;
            let sequence = value["sequence"].as_u64()?;
            (value["epoch"].as_str() == Some(path_epoch)).then_some((sequence, timestamp, value))
        })
        .collect::<Vec<_>>();
    samples.sort_by_key(|(sequence, _, _)| *sequence);
    for (sequence, timestamp, sample) in &samples {
        let payload = serde_json::to_string(sample).map_err(settings_persistence_error)?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO trade_price_path_post_exit_samples(
                    trade_id,event_id,path_epoch,sequence,timestamp_ms,sample_json
                 ) VALUES(?1,?2,?3,?4,?5,?6)",
                rusqlite::params![
                    trade_id,
                    event_id,
                    path_epoch,
                    i64::try_from(*sequence).map_err(settings_persistence_error)?,
                    i64::try_from(*timestamp).map_err(settings_persistence_error)?,
                    payload
                ],
            )
            .map_err(settings_persistence_error)?;
    }

    let mut reasons = std::collections::BTreeSet::new();
    let completed = observation["completion_pending_durable"].as_bool() == Some(true);
    let restarted = observation["path_restart_interrupted"].as_bool() == Some(true);
    let declared_sample_count = settings
        .post_exit_adaptation_history
        .iter()
        .find(|item| item["event_id"].as_str() == Some(event_id))
        .and_then(|item| item["price_path_evidence"]["sample_count"].as_u64());
    if !completed {
        reasons.insert("post_exit_observation_pending".to_owned());
    }
    if restarted {
        reasons.insert("post_exit_process_restart_interrupted".to_owned());
    }
    if samples.is_empty() {
        reasons.insert("post_exit_samples_missing".to_owned());
    }
    let mut first_sequence = 0_u64;
    let mut last_sequence = 0_u64;
    let mut first_timestamp = 0_u64;
    let mut last_timestamp = 0_u64;
    let mut maximum_gap = 0_u64;
    let mut previous_timestamp = None;
    let mut previous_sequence: Option<u64> = None;
    let mut quote_source_epochs = std::collections::BTreeSet::new();
    for (sequence, timestamp, sample) in &samples {
        if first_sequence == 0 {
            first_sequence = *sequence;
            first_timestamp = *timestamp;
        }
        if previous_sequence.is_some_and(|previous| *sequence != previous.saturating_add(1)) {
            reasons.insert("post_exit_sequence_discontinuity".to_owned());
        }
        if let Some(previous) = previous_timestamp {
            if *timestamp <= previous {
                reasons.insert("post_exit_timestamp_not_monotonic".to_owned());
            } else {
                let gap = timestamp.saturating_sub(previous);
                maximum_gap = maximum_gap.max(gap);
                if gap > POST_EXIT_PATH_MAX_GAP_MS {
                    reasons.insert("post_exit_gap_exceeds_declared_120s_policy".to_owned());
                }
            }
        }
        let source_timestamp = sample["source_updated_at_ms"].as_u64();
        let contract_version = sample["freshness_contract_version"]
            .as_u64()
            .or_else(|| sample["symbol_freshness"]["contract_version"].as_u64());
        let max_age = sample["freshness_max_age_ms"]
            .as_u64()
            .or_else(|| sample["symbol_freshness"]["max_age_ms"].as_u64());
        let nested_freshness_valid = !sample["symbol_freshness"].is_object()
            || (sample["symbol_freshness"]["contract_version"] == serde_json::json!(1)
                && sample["symbol_freshness"]["scope"] == serde_json::json!("symbol")
                && sample["symbol_freshness"]["state"] == serde_json::json!("fresh"));
        let quote_identity_complete = sample["quote_source_system"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
            && sample["quote_source_epoch"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && sample["quote_source_cursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > 0)
            && sample["quote_source_record_id"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty());
        if let (Some(system), Some(epoch)) = (
            sample["quote_source_system"].as_str(),
            sample["quote_source_epoch"].as_str(),
        ) {
            quote_source_epochs.insert(format!("{system}:{epoch}"));
        }
        if sample["source_fresh"] != serde_json::Value::Bool(true)
            || contract_version != Some(1)
            || !nested_freshness_valid
            || source_timestamp != Some(*timestamp)
            || max_age.is_none()
            || !quote_identity_complete
        {
            reasons.insert("post_exit_source_freshness_or_identity_incomplete".to_owned());
        }
        previous_sequence = Some(*sequence);
        previous_timestamp = Some(*timestamp);
        last_sequence = *sequence;
        last_timestamp = *timestamp;
    }
    if quote_source_epochs.len() > 1 {
        reasons.insert("post_exit_quote_source_epoch_changed".to_owned());
    }
    let exit_timestamp = observation["exit_timestamp_ms"]
        .as_u64()
        .unwrap_or_default();
    let observe_at = observation["observe_at_ms"].as_u64().unwrap_or_default();
    if !samples.is_empty()
        && (first_timestamp < exit_timestamp
            || first_timestamp.saturating_sub(exit_timestamp) > POST_EXIT_PATH_MAX_GAP_MS
            || last_timestamp > observe_at
            || observe_at.saturating_sub(last_timestamp) > POST_EXIT_PATH_MAX_GAP_MS
            || last_timestamp.saturating_add(POST_EXIT_PATH_MAX_GAP_MS) < observe_at)
    {
        reasons.insert("post_exit_horizon_coverage_incomplete".to_owned());
    }
    let history_complete = settings
        .post_exit_adaptation_history
        .iter()
        .find(|item| item["event_id"].as_str() == Some(event_id))
        .is_some_and(|item| item["price_path_evidence"]["complete"].as_bool() == Some(true));
    if !history_complete {
        reasons.insert("post_exit_worker_coverage_incomplete".to_owned());
    }
    if declared_sample_count.is_some_and(|count| count != samples.len() as u64) {
        reasons.insert("post_exit_sample_count_mismatch".to_owned());
    }
    let pre_exit_total_samples = observation["pre_exit_price_path_evidence"]["total_sample_count"]
        .as_u64()
        .unwrap_or_default();
    if samples
        .first()
        .is_some_and(|(sequence, _, _)| *sequence != pre_exit_total_samples.saturating_add(1))
    {
        reasons.insert("post_exit_sequence_does_not_follow_pre_exit_path".to_owned());
    }
    let complete = completed && !restarted && reasons.is_empty();
    transaction
        .execute(
            "INSERT INTO trade_price_path_post_exit_segments(
                trade_id,event_id,path_epoch,sample_count,first_sequence,last_sequence,
                first_timestamp_ms,last_timestamp_ms,maximum_gap_ms,sample_interval_ms,
                complete,missing_reasons_json
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
             ON CONFLICT(trade_id,event_id,path_epoch) DO UPDATE SET
                sample_count=excluded.sample_count,first_sequence=excluded.first_sequence,
                last_sequence=excluded.last_sequence,first_timestamp_ms=excluded.first_timestamp_ms,
                last_timestamp_ms=excluded.last_timestamp_ms,maximum_gap_ms=excluded.maximum_gap_ms,
                sample_interval_ms=excluded.sample_interval_ms,complete=excluded.complete,
                missing_reasons_json=excluded.missing_reasons_json",
            rusqlite::params![
                trade_id,
                event_id,
                path_epoch,
                i64::try_from(samples.len()).map_err(settings_persistence_error)?,
                i64::try_from(first_sequence).map_err(settings_persistence_error)?,
                i64::try_from(last_sequence).map_err(settings_persistence_error)?,
                i64::try_from(first_timestamp).map_err(settings_persistence_error)?,
                i64::try_from(last_timestamp).map_err(settings_persistence_error)?,
                i64::try_from(maximum_gap).map_err(settings_persistence_error)?,
                i64::try_from(
                    if observe_at.saturating_sub(exit_timestamp) > POST_EXIT_OBSERVATION_HORIZON_MS
                    {
                        POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS
                    } else {
                        POST_EXIT_SAMPLE_INTERVAL_MS
                    }
                )
                .map_err(settings_persistence_error)?,
                if complete { 1_i64 } else { 0_i64 },
                serde_json::to_string(&reasons.into_iter().collect::<Vec<_>>())
                    .map_err(settings_persistence_error)?
            ],
        )
        .map_err(settings_persistence_error)?;
    Ok(())
}

fn persist_trade_price_path_event_summary(
    transaction: &rusqlite::Transaction<'_>,
    trade_id: &str,
    position: &TraderPosition,
) -> Result<(), (StatusCode, String)> {
    let threshold_crossings = serde_json::to_string(&position.price_path_threshold_crossings)
        .map_err(settings_persistence_error)?;
    let lifetime_excursion_evidence = position
        .price_path_lifetime_evidence
        .clone()
        .unwrap_or_else(|| {
            price_path_excursion_evidence(
                position,
                position
                    .price_path
                    .last()
                    .map(|sample| sample.timestamp)
                    .unwrap_or(position.entry_timestamp_ms),
            )
        });
    let lifetime_excursion_evidence_json =
        serde_json::to_string(&lifetime_excursion_evidence).map_err(settings_persistence_error)?;
    let gross_mfe_at_ms = position
        .price_path_gross_mfe_at_ms
        .map(i64::try_from)
        .transpose()
        .map_err(settings_persistence_error)?;
    let gross_mae_at_ms = position
        .price_path_gross_mae_at_ms
        .map(i64::try_from)
        .transpose()
        .map_err(settings_persistence_error)?;
    transaction
        .execute(
            "INSERT INTO trade_price_path_event_summary(
                trade_id,entry_timestamp_ms,gross_mfe_percent,gross_mae_percent,
                event_sample_count,event_maximum_gap_ms,event_metrics_complete,
                restart_interrupted,threshold_crossings_json,gross_mfe_at_ms,
                gross_mae_at_ms,lifetime_excursion_evidence_json,finalized
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(trade_id) DO UPDATE SET
                entry_timestamp_ms=excluded.entry_timestamp_ms,
                gross_mfe_percent=excluded.gross_mfe_percent,
                gross_mae_percent=excluded.gross_mae_percent,
                event_sample_count=excluded.event_sample_count,
                event_maximum_gap_ms=excluded.event_maximum_gap_ms,
                event_metrics_complete=excluded.event_metrics_complete,
                restart_interrupted=excluded.restart_interrupted,
                threshold_crossings_json=excluded.threshold_crossings_json,
                gross_mfe_at_ms=excluded.gross_mfe_at_ms,
                gross_mae_at_ms=excluded.gross_mae_at_ms,
                lifetime_excursion_evidence_json=excluded.lifetime_excursion_evidence_json,
                finalized=excluded.finalized",
            rusqlite::params![
                trade_id,
                i64::try_from(position.entry_timestamp_ms).map_err(settings_persistence_error)?,
                position.price_path_gross_mfe_percent,
                position.price_path_gross_mae_percent,
                i64::try_from(position.price_path_event_sample_count)
                    .map_err(settings_persistence_error)?,
                i64::try_from(position.price_path_event_maximum_gap_ms)
                    .map_err(settings_persistence_error)?,
                if position.price_path_event_metrics_complete {
                    1_i64
                } else {
                    0_i64
                },
                if position.price_path_restart_interrupted {
                    1_i64
                } else {
                    0_i64
                },
                threshold_crossings,
                gross_mfe_at_ms,
                gross_mae_at_ms,
                lifetime_excursion_evidence_json,
                if position.price_path_finalized {
                    1_i64
                } else {
                    0_i64
                }
            ],
        )
        .map_err(settings_persistence_error)?;
    Ok(())
}

/// Reconstruct only the missing event-summary projection for already-complete
/// historical records. The immutable replay context carries the original
/// point-in-time fee/FX and identity evaluation; raw samples are checked again
/// against the exact recorded epoch and closed-position interval. No quotes,
/// gaps, costs, or identity fields are inferred here.
fn backfill_historical_excursion_summaries(
    transaction: &rusqlite::Transaction<'_>,
) -> Result<(), (StatusCode, String)> {
    const BATCH_LIMIT: i64 = 32;
    const MAX_SAMPLES_PER_TRADE: i64 = 32_768;
    let mut statement = transaction
        .prepare(
            "SELECT c.trade_id,c.event_id,c.payload
             FROM trade_price_path_replay_context c
             LEFT JOIN trade_price_path_event_summary s ON s.trade_id=c.trade_id
             LEFT JOIN trade_price_path_historical_backfill_status b ON b.trade_id=c.trade_id
             WHERE s.trade_id IS NULL AND b.trade_id IS NULL
             ORDER BY c.rowid LIMIT ?1",
        )
        .map_err(settings_persistence_error)?;
    let candidates = statement
        .query_map([BATCH_LIMIT], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(settings_persistence_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(settings_persistence_error)?;
    drop(statement);

    for (trade_id, event_id, serialized_context) in candidates {
        let context = serde_json::from_str::<serde_json::Value>(&serialized_context)
            .unwrap_or(serde_json::Value::Null);
        let evidence = &context["pre_exit_price_path_evidence"];
        let path_epoch = evidence["active_path_epoch"]
            .as_str()
            .filter(|value| !value.trim().is_empty());
        let entry_ms = context["entry_context"]["timestamp_ms"].as_u64();
        let exit_ms = context["exit_timestamp_ms"].as_u64();
        let identity_matches = context["entry_context"]["trade_id"].as_str()
            == Some(trade_id.as_str())
            && context["entry_context"]["lifecycle_identity"]["trade_id"].as_str()
                == Some(trade_id.as_str())
            && context["canonical_lifecycle_identity"]["trade_id"].as_str()
                == Some(trade_id.as_str())
            && context["canonical_identity_status"].as_str() == Some("complete")
            && context["lineage_status"].as_str() == Some("complete")
            && context["entry_context"]["entry_fill_ids"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty())
            && context["entry_context"]["entry_fill_links"]
                .as_array()
                .is_some_and(|links| {
                    links.len()
                        == context["entry_context"]["entry_fill_ids"]
                            .as_array()
                            .map_or(0, Vec::len)
                })
            && context["exit_fill_evidence"]["complete"].as_bool() == Some(true)
            && context["exit_fill_evidence"]["fees_complete"].as_bool() == Some(true)
            && context["exit_fill_evidence"]["exit_fill_ids"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty())
            && evidence["trade_id"].as_str() == Some(trade_id.as_str())
            && context["durable_context_schema_version"].as_u64() == Some(1)
            && context["event_id"].as_str() == Some(event_id.as_str());
        let fee_complete = context["entry_context"]["entry_fill_costs_complete"].as_bool()
            == Some(true)
            && evidence["net_excursion_complete"].as_bool() == Some(true)
            && evidence["net_excursion_status"].as_str()
                == Some("complete_for_source_costed_samples")
            && evidence["net_executable_mfe_percent"].as_f64().is_some()
            && evidence["net_executable_mae_percent"].as_f64().is_some();
        let metrics_complete = evidence["complete"].as_bool() == Some(true)
            && evidence["continuity_complete"].as_bool() == Some(true)
            && evidence["identity_complete"].as_bool() == Some(true)
            && evidence["event_driven_metrics_complete"].as_bool() == Some(true)
            && evidence["event_driven_sample_count"].as_u64().is_some();

        let mut reasons = Vec::new();
        if path_epoch.is_none() {
            reasons.push("active_path_epoch_missing");
        }
        if entry_ms.is_none() || exit_ms.is_none() || entry_ms >= exit_ms {
            reasons.push("entry_or_exit_timestamp_missing_or_invalid");
        }
        if !identity_matches {
            reasons.push("durable_trade_or_event_identity_missing_or_mismatched");
        }
        if !metrics_complete {
            reasons.push("authoritative_complete_price_path_evidence_unavailable");
        }
        if !fee_complete {
            reasons.push("source_cost_complete_excursion_evidence_unavailable");
        }

        let (sample_count, segment_valid) =
            if let (Some(epoch), Some(entry), Some(exit)) = (path_epoch, entry_ms, exit_ms) {
                transaction
                    .query_row(
                        "SELECT COUNT(*),EXISTS(
                        SELECT 1 FROM trade_price_path_segments p
                        WHERE p.trade_id=?1 AND p.path_epoch=?2 AND p.complete=1
                          AND p.first_timestamp_ms>=?3 AND p.last_timestamp_ms<=?4
                          AND p.sample_count=(SELECT COUNT(*) FROM trade_price_path_samples q
                              WHERE q.trade_id=?1 AND q.path_epoch=?2
                                AND q.timestamp_ms>=?3 AND q.timestamp_ms<=?4)
                    ) FROM trade_price_path_samples
                    WHERE trade_id=?1 AND path_epoch=?2 AND timestamp_ms>=?3 AND timestamp_ms<=?4",
                        rusqlite::params![trade_id, epoch, entry as i64, exit as i64],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)? != 0)),
                    )
                    .map_err(settings_persistence_error)?
            } else {
                (0, false)
            };
        if sample_count <= 0 || !segment_valid {
            reasons.push("authoritative_persisted_path_segment_missing_or_incomplete");
        }
        if sample_count > MAX_SAMPLES_PER_TRADE {
            reasons.push("authoritative_path_exceeds_backfill_sample_bound");
        }
        if sample_count > 0 && sample_count <= MAX_SAMPLES_PER_TRADE {
            let symbol = context["symbol"].as_str().unwrap_or_default();
            let mut path_statement = transaction
                .prepare(
                    "SELECT sample_json FROM trade_price_path_samples
                     WHERE trade_id=?1 AND path_epoch=?2 AND timestamp_ms>=?3 AND timestamp_ms<=?4
                     ORDER BY timestamp_ms,sample_cursor LIMIT ?5",
                )
                .map_err(settings_persistence_error)?;
            let mut path_rows = path_statement
                .query(rusqlite::params![
                    trade_id,
                    path_epoch.unwrap_or_default(),
                    entry_ms.unwrap_or_default() as i64,
                    exit_ms.unwrap_or_default() as i64,
                    MAX_SAMPLES_PER_TRADE + 1
                ])
                .map_err(settings_persistence_error)?;
            let mut valid_quote_costs = true;
            let mut validated_count = 0_i64;
            while let Some(row) = path_rows.next().map_err(settings_persistence_error)? {
                let sample =
                    decode_trade_price_sample_column(row, 0).map_err(settings_persistence_error)?;
                validated_count += 1;
                valid_quote_costs &= historical_sample_cost_lineage_complete(&sample, symbol);
            }
            drop(path_rows);
            drop(path_statement);
            if validated_count != sample_count {
                reasons.push("authoritative_path_sample_count_changed_during_validation");
            }
            if !valid_quote_costs {
                reasons.push("per_quote_fee_or_fx_source_lineage_missing_or_invalid");
            }
            if evidence["total_sample_count"]
                .as_i64()
                .is_some_and(|expected| expected != sample_count)
                || evidence["total_sample_count"]
                    .as_u64()
                    .is_some_and(|expected| expected != sample_count as u64)
            {
                reasons.push("immutable_evidence_sample_count_mismatch");
            }
        }

        let provenance = serde_json::json!({
            "schema_version":1,
            "source":"trade_price_path_replay_context_and_trade_price_path_samples",
            "event_id":event_id,
            "path_epoch":path_epoch,
            "sample_count":sample_count.max(0),
            "entry_timestamp_ms":entry_ms,
            "exit_timestamp_ms":exit_ms,
            "metrics_source":"immutable_pre_exit_price_path_evidence",
            "fee_and_fx_source":"persisted_point_in_time_counterfactual_exit_fee_attribution",
            "identity_source":"entry_context.lifecycle_identity",
            "recovered":reasons.is_empty()
        });
        if reasons.is_empty() {
            let crossings = context["pre_exit_price_path_evidence"]["threshold_crossings"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut recovered_evidence = evidence.clone();
            recovered_evidence["historical_backfill_provenance"] = provenance.clone();
            recovered_evidence["historical_backfill_status"] = serde_json::json!("recovered");
            transaction
                .execute(
                    "INSERT OR IGNORE INTO trade_price_path_event_summary(
                        trade_id,entry_timestamp_ms,gross_mfe_percent,gross_mae_percent,
                        event_sample_count,event_maximum_gap_ms,event_metrics_complete,
                        restart_interrupted,threshold_crossings_json,gross_mfe_at_ms,
                        gross_mae_at_ms,lifetime_excursion_evidence_json,finalized
                     ) VALUES(?1,?2,?3,?4,?5,?6,1,0,?7,?8,?9,?10,1)",
                    rusqlite::params![
                        trade_id,
                        entry_ms.unwrap() as i64,
                        evidence["gross_executable_mfe_percent"].as_f64(),
                        evidence["gross_executable_mae_percent"].as_f64(),
                        evidence["event_driven_sample_count"]
                            .as_u64()
                            .unwrap_or_default() as i64,
                        evidence["event_driven_maximum_gap_ms"]
                            .as_u64()
                            .unwrap_or_default() as i64,
                        serde_json::to_string(&crossings).map_err(settings_persistence_error)?,
                        evidence["gross_mfe_at_ms"]
                            .as_u64()
                            .map(|value| value as i64),
                        evidence["gross_mae_at_ms"]
                            .as_u64()
                            .map(|value| value as i64),
                        serde_json::to_string(&recovered_evidence)
                            .map_err(settings_persistence_error)?
                    ],
                )
                .map_err(settings_persistence_error)?;
        }
        transaction
            .execute(
                "INSERT OR IGNORE INTO trade_price_path_historical_backfill_status(
                    trade_id,event_id,status,reason,source_path_epoch,source_sample_count,
                    provenance_json,evidence_exit_at_ms
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                rusqlite::params![
                    trade_id,
                    event_id,
                    if reasons.is_empty() {
                        "recovered"
                    } else {
                        "unavailable"
                    },
                    (!reasons.is_empty()).then(|| reasons.join(",")),
                    path_epoch,
                    sample_count.max(0),
                    serde_json::to_string(&provenance).map_err(settings_persistence_error)?,
                    exit_ms.unwrap_or_default() as i64
                ],
            )
            .map_err(settings_persistence_error)?;
    }
    Ok(())
}

fn historical_sample_cost_lineage_complete(sample: &TradePriceSample, symbol: &str) -> bool {
    let Some((_, quote_currency)) = symbol.rsplit_once('-') else {
        return false;
    };
    let timestamp = sample.timestamp;
    let fresh_quote = sample.source_fresh == Some(true)
        && sample.freshness_contract_version == Some(1)
        && sample
            .source_updated_at_ms
            .is_some_and(|updated| updated <= timestamp)
        && sample
            .freshness_max_age_ms
            .zip(sample.source_updated_at_ms)
            .is_some_and(|(maximum_age, updated)| timestamp.saturating_sub(updated) <= maximum_age)
        && sample
            .quote_source_system
            .as_deref()
            .is_some_and(|source| !source.trim().is_empty())
        && sample
            .quote_source_epoch
            .as_deref()
            .is_some_and(|epoch| !epoch.trim().is_empty())
        && sample.quote_source_cursor.is_some_and(|cursor| cursor > 0)
        && sample
            .quote_source_record_id
            .as_deref()
            .is_some_and(|record| !record.trim().is_empty());
    let fee = sample.fee_schedule_reference.as_ref();
    let fee_complete = fee.is_some_and(|fee| {
        fee["status"].as_str() == Some("matched")
            && fee["quote_timestamp_ms"].as_u64() == Some(timestamp)
            && fee["symbol"].as_str() == Some(symbol)
            && fee["exit_order_class"].as_str() == Some("taker")
            && fee["applied_rate"]
                .as_f64()
                .is_some_and(|rate| rate.is_finite() && rate >= 0.0)
            && fee["fee_currency"].as_str() == Some(quote_currency)
            && fee["schedule_event"]["schema_version"].as_str()
                == Some("paper_exchange_financial_evidence:v1")
            && fee["schedule_event"]["source_epoch"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && fee["schedule_event"]["source_cursor"]
                .as_u64()
                .is_some_and(|value| value > 0)
            && fee["schedule_event"]["source_record_id"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
    });
    let fx_complete = sample.quote_currency_fx.as_ref().is_some_and(|fx| {
        fx["currency"].as_str() == Some(quote_currency)
            && fx["timestamp_ms"].as_u64().is_some_and(|fx_timestamp| {
                fx_timestamp <= timestamp
                    && (quote_currency == "USD"
                        || fx["freshness_max_age_ms"].as_u64().is_some_and(|max_age| {
                            timestamp.saturating_sub(fx_timestamp) <= max_age
                        }))
            })
            && fx["bid"]
                .as_f64()
                .is_some_and(|bid| bid.is_finite() && bid > 0.0)
            && fx["ask"]
                .as_f64()
                .is_some_and(|ask| ask.is_finite() && ask > 0.0)
            && fx["source_system"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && fx["source_epoch"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && fx["source_cursor"].as_u64().is_some_and(|value| value > 0)
            && fx["source_record_id"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && (quote_currency == "USD"
                || (fx["status"].as_str() == Some("source_backed")
                    && fx["symbol"].as_str() == Some(format!("{quote_currency}-USD").as_str())
                    && fx["source_fresh"].as_bool() == Some(true)))
    });
    fresh_quote && fee_complete && fx_complete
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
    let value = serde_json::to_value(settings).map_err(settings_persistence_error)?;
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
    persist_trade_price_path_samples(&transaction, settings)?;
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
            .execute("INSERT INTO setting_enabled(id,value) VALUES(1,'false')", [])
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
    fn restored_open_price_path_keeps_samples_and_is_marked_interrupted_across_checkpoints() {
        let path = temporary_database_path();
        let mut settings = Settings::default();
        let position = TraderPosition {
            quantity: 2.0,
            average_entry_price: 100.0,
            trade_id: Some("trade-path-restart".into()),
            entry_timestamp_ms: 1_000,
            price_path_epoch: Some("epoch-before-restart".into()),
            price_path: vec![TradePriceSample {
                timestamp: 1_000,
                bid: 99.5,
                ask: 100.5,
                sequence: 17,
                epoch: Some("epoch-before-restart".into()),
                source_updated_at_ms: Some(990),
                freshness_contract_version: Some(1),
                freshness_max_age_ms: Some(5_000),
                source_fresh: Some(true),
                ..TradePriceSample::default()
            }],
            price_path_total_samples: 1,
            price_path_truncated: false,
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
            .insert("momentum".into(), position.clone());
        persist_durable_settings_snapshot(&path, &settings).unwrap();

        let mut restored = read_settings_database(&path).unwrap().unwrap();
        let restored_position = &restored.strategy_positions["BTC-USDT"]["momentum"];
        assert_eq!(
            serde_json::to_value(&restored_position.price_path).unwrap(),
            serde_json::to_value(&position.price_path).unwrap()
        );
        assert_eq!(restored_position.price_path_total_samples, 1);
        assert!(!restored_position.price_path_truncated);
        assert!(restored_position.price_path_restart_interrupted);
        assert_ne!(
            restored_position.price_path_epoch,
            position.price_path_epoch
        );
        assert_eq!(
            restored_position
                .initial_risk_reference
                .as_ref()
                .unwrap()
                .quote_amount,
            Some(1.0)
        );
        let evidence = price_path_excursion_evidence(restored_position, 2_000);
        assert_eq!(evidence["complete"], false);
        assert!(
            evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "price_path_restart_interrupted")
        );

        persist_durable_settings_snapshot(&path, &restored).unwrap();
        restored = read_settings_database(&path).unwrap().unwrap();
        let restored_position = &restored.strategy_positions["BTC-USDT"]["momentum"];
        assert_eq!(
            serde_json::to_value(&restored_position.price_path).unwrap(),
            serde_json::to_value(&position.price_path).unwrap()
        );
        assert!(restored_position.price_path_restart_interrupted);
        assert_eq!(restored_position.price_path[0].sequence, 17);
        assert_eq!(
            restored_position.price_path[0].epoch.as_deref(),
            Some("epoch-before-restart")
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn restored_post_exit_tracker_survives_and_is_restart_incomplete() {
        let path = temporary_database_path();
        let mut settings = Settings::default();
        settings.post_exit_observations.push(serde_json::json!({
            "event_id":"exit-timing:canonical-trade",
            "trade_id":"canonical-trade",
            "symbol":"ADA-USDT",
            "exit_timestamp_ms":10_000,
            "observe_at_ms":1_810_000,
            "next_sample_at_ms":10_000,
            "path_restart_interrupted":false,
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
        assert_eq!(tracker["next_sample_at_ms"], 10_000);
        assert_eq!(tracker["observe_at_ms"], 1_810_000);
        assert_eq!(tracker["path_restart_interrupted"], true);
        assert_eq!(tracker["elapsed_observation_ms"], 5000);
        assert_eq!(tracker["collection_progress_percent"], 0.2777);
        assert_eq!(tracker["extended_excursion"]["net_mfe_percent"], 0.42);
        assert!(tracker["price_path"].as_array().unwrap().is_empty());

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
    fn migrates_legacy_settings_blob_on_read() {
        let path = temporary_database_path();
        let mut settings = Settings::default();
        settings.positions.insert(
            "BTC-USDT".into(),
            TraderPosition {
                quantity: 1.0,
                price_path: vec![TradePriceSample {
                    timestamp: 1_000,
                    bid: 99.0,
                    ask: 101.0,
                    ..TradePriceSample::default()
                }],
                price_path_total_samples: 1,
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
        legacy_payload["positions"]["BTC-USDT"]["price_path"] =
            serde_json::to_value(&settings.positions["BTC-USDT"].price_path).unwrap();
        connection
            .execute(
                "INSERT INTO auto_trader_state VALUES(1,?1)",
                [rmp_serde::to_vec_named(&legacy_payload).unwrap()],
            )
            .unwrap();
        drop(connection);

        let loaded = read_settings_database(&path).unwrap().unwrap();
        let restored = loaded.positions.get("BTC-USDT").unwrap();
        let original = settings.positions.get("BTC-USDT").unwrap();
        assert!(restored.price_path_restart_interrupted);
        assert_eq!(
            serde_json::to_value(&restored.price_path).unwrap(),
            serde_json::to_value(&original.price_path).unwrap()
        );
        assert_eq!(
            restored.price_path_total_samples,
            original.price_path_total_samples
        );
        assert!(
            restored
                .price_path_epoch
                .as_deref()
                .is_some_and(|epoch| epoch.starts_with("auto-trader-position-path:v1:restart:"))
        );
        assert_ne!(restored.price_path_epoch, original.price_path_epoch);
        assert_eq!(loaded.stop_loss_percent, settings.stop_loss_percent);
        assert_eq!(loaded.take_profit_percent, settings.take_profit_percent);
        let connection = rusqlite::Connection::open(&path).unwrap();
        let old_table: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='auto_trader_state'", [], |row| row.get(0)).unwrap();
        assert_eq!(old_table, 0);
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

// Coalesce 1-second path samples into the existing 5-second Settings snapshot
// writer. Restart continuity remains fail-closed because a crash can leave a
// gap between the last in-memory sample and this checkpoint.
const PRICE_PATH_PERSIST_INTERVAL: Duration = Duration::from_secs(5);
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

fn request_price_path_persist_if_due(state: &AutoTraderState) -> Result<(), (StatusCode, String)> {
    let now = Instant::now();
    let mut last_persisted = state
        .price_path_last_checkpoint_requested_at
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if last_persisted.is_none_or(|last| now.duration_since(last) >= PRICE_PATH_PERSIST_INTERVAL) {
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

#[cfg(test)]
mod trade_price_path_persistence_tests {
    use super::*;

    #[test]
    fn decision_alias_requires_one_open_exact_canonical_lifecycle_link() {
        let mut settings = Settings::default();
        let mut position = TraderPosition {
            quantity: 1.0,
            trade_id: Some("decision-1".into()),
            entry_decision_id: Some("decision-1".into()),
            ..TraderPosition::default()
        };
        let identity = CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-1".into(),
            episode_id: "episode-1".into(),
            trade_id: "canonical-trade-1".into(),
            profile_id: None,
            profile_hash: None,
            profile_version: None,
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            structure_attribution: None,
            structure_policy_reference: None,
            source: "auto_trader_entry_reservation".into(),
        };
        settings
            .canonical_lifecycle_links
            .insert("decision-1".into(), identity.clone());
        settings
            .strategy_positions
            .entry("BTC-USDT".into())
            .or_default()
            .insert("live-momentum".into(), position.clone());
        assert_eq!(
            unique_open_path_decision_alias(&settings, "canonical-trade-1"),
            Some("decision-1".into())
        );

        position.quantity = 0.0;
        settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .insert("flat-lot".into(), position);
        assert_eq!(
            unique_open_path_decision_alias(&settings, "canonical-trade-1"),
            Some("decision-1".into())
        );

        settings
            .canonical_lifecycle_links
            .insert("decision-2".into(), identity);
        settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .insert(
                "second-active-lot".into(),
                TraderPosition {
                    quantity: -1.0,
                    trade_id: Some("decision-2".into()),
                    entry_decision_id: Some("decision-2".into()),
                    ..TraderPosition::default()
                },
            );
        assert_eq!(
            unique_open_path_decision_alias(&settings, "canonical-trade-1"),
            None,
            "ambiguous live lifecycle aliases must fail closed"
        );
    }

    #[test]
    fn closed_canonical_path_pages_one_exact_alias_and_rejects_ambiguity() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let decision_id = "decision-closed-path";
        let canonical_trade_id = "canonical-closed-trade";
        let mut settings = position_with_samples(
            vec![
                sample(1, 1_000, "closed-path-epoch"),
                sample(2, 2_000, "closed-path-epoch"),
                sample(3, 3_000, "closed-path-epoch"),
            ],
            false,
        );
        let position = settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap();
        position.trade_id = Some(decision_id.to_owned());
        position.entry_decision_id = Some(decision_id.to_owned());
        position.price_path_gross_mfe_percent = Some(1.25);
        position.price_path_gross_mae_percent = Some(-0.75);
        position.price_path_gross_mfe_at_ms = Some(2_000);
        position.price_path_gross_mae_at_ms = Some(3_000);
        position.price_path_lifetime_evidence = Some(serde_json::json!({
            "net_executable_mfe_percent":1.0,
            "net_executable_mae_percent":-0.5,
            "net_excursion_status":"complete_for_source_costed_samples",
            "time_to_net_mfe_ms":1_000
        }));
        settings.canonical_lifecycle_links.insert(
            decision_id.to_owned(),
            CanonicalLifecycleIdentity {
                schema_version: 1,
                opportunity_id: "opportunity-closed".into(),
                episode_id: "episode-closed".into(),
                trade_id: canonical_trade_id.into(),
                profile_id: None,
                profile_hash: None,
                profile_version: None,
                execution_mode: "paper".into(),
                entry_policy: "strict".into(),
                structure_attribution: None,
                structure_policy_reference: None,
                source: "auto_trader_entry_reservation".into(),
            },
        );
        append_snapshot(&connection, &settings);

        let closed_summary = read_closed_trade_excursion_summary(&connection, decision_id).unwrap();
        assert_eq!(
            closed_summary["lifetime_excursion_evidence"]["gross_mfe_percent"],
            1.25
        );
        assert_eq!(
            closed_summary["lifetime_excursion_evidence"]["gross_mae_percent"],
            -0.75
        );
        assert_eq!(
            closed_summary["lifetime_excursion_evidence"]["gross_mfe_at_ms"],
            2_000
        );
        assert_eq!(
            closed_summary["lifetime_excursion_evidence"]["gross_mae_at_ms"],
            3_000
        );
        assert_eq!(
            closed_summary["lifetime_excursion_evidence"]["net_executable_mfe_percent"],
            1.0
        );
        assert_eq!(
            closed_summary["lifetime_excursion_evidence"]["net_excursion_status"],
            "complete_for_source_costed_samples"
        );
        assert_eq!(
            closed_summary["extended_observation"]["status"],
            "not_recorded"
        );

        assert_eq!(
            unique_open_path_decision_alias(&settings, canonical_trade_id),
            None
        );
        let alias = unique_closed_path_decision_alias(&settings, canonical_trade_id).unwrap();
        let (first, storage_id) = read_trade_price_path_page_for_lifecycle(
            &path,
            canonical_trade_id,
            Some(&alias),
            None,
            None,
            2,
        )
        .unwrap();
        assert_eq!(storage_id, decision_id);
        assert_eq!(first["total_sample_count"], 3);
        assert_eq!(first["samples"].as_array().unwrap().len(), 2);
        assert_eq!(first["has_more"], true);
        let first = label_trade_path_storage_identity(first, canonical_trade_id, &storage_id);
        assert_eq!(first["trade_id"], canonical_trade_id);
        assert_eq!(first["storage_trade_id"], decision_id);
        assert_eq!(
            first["storage_identity_status"],
            "exact_entry_decision_alias"
        );
        let (last, storage_id) = read_trade_price_path_page_for_lifecycle(
            &path,
            canonical_trade_id,
            Some(&alias),
            first["next_timestamp_ms"].as_u64(),
            first["next_cursor"].as_i64(),
            2,
        )
        .unwrap();
        assert_eq!(storage_id, decision_id);
        assert_eq!(last["samples"].as_array().unwrap().len(), 1);
        assert_eq!(last["samples"][0]["timestamp_ms"], 3_000);

        settings.canonical_lifecycle_links.insert(
            "second-decision-alias".into(),
            settings.canonical_lifecycle_links[decision_id].clone(),
        );
        assert_eq!(
            unique_closed_path_decision_alias(&settings, canonical_trade_id),
            None,
            "ambiguous closed aliases must fail closed"
        );
        let (canonical_empty, storage_id) = read_trade_price_path_page_for_lifecycle(
            &path,
            canonical_trade_id,
            None,
            None,
            None,
            10,
        )
        .unwrap();
        assert_eq!(storage_id, canonical_trade_id);
        assert_eq!(canonical_empty["total_sample_count"], 0);

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn path_lifecycle_classification_separates_active_post_exit_and_historical_records() {
        assert_eq!(
            trade_path_acquisition_classification(true, false, false),
            "ongoing_live_acquisition"
        );
        assert_eq!(
            trade_path_acquisition_classification(false, true, false),
            "ongoing_post_exit_continuation"
        );
        assert_eq!(
            trade_path_acquisition_classification(false, false, true),
            "complete"
        );
        assert_eq!(
            trade_path_acquisition_classification(false, false, false),
            "permanently_unrecoverable_historical_gap"
        );
    }

    fn temporary_database_path() -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("auto-trader-price-path-{nonce}.sqlite"))
    }

    fn sample(sequence: u64, timestamp: u64, epoch: &str) -> TradePriceSample {
        TradePriceSample {
            timestamp,
            bid: 99.0 + sequence as f64 / 10_000.0,
            ask: 100.0 + sequence as f64 / 10_000.0,
            sequence,
            epoch: Some(epoch.to_owned()),
            source_updated_at_ms: Some(timestamp),
            freshness_contract_version: Some(1),
            freshness_max_age_ms: Some(1_000),
            source_fresh: Some(true),
            quote_source_system: Some("paper_exchange".into()),
            quote_source_epoch: Some("pex-epoch".into()),
            quote_source_cursor: Some(sequence),
            quote_source_record_id: Some(format!("quote-{sequence}")),
            fee_schedule_reference: None,
            quote_currency_fx: None,
            signed_quantity: None,
            average_entry_price: None,
            remaining_entry_fees: None,
            realized_pnl_before_close: None,
            initial_entry_notional: None,
        }
    }

    fn position_with_samples(samples: Vec<TradePriceSample>, finalized: bool) -> Settings {
        let mut settings = Settings::default();
        let mut position = TraderPosition::default();
        position.trade_id = Some("trade-path-test".into());
        position.price_path_epoch = Some("path-epoch-1".into());
        position.entry_timestamp_ms = 1_000;
        position.price_path_total_samples = samples.last().map_or(0, |sample| sample.sequence);
        position.price_path_finalized = finalized;
        position.price_path = samples;
        settings
            .strategy_positions
            .entry("BTC-USDT".into())
            .or_default()
            .insert("live-momentum".into(), position);
        settings
    }

    #[test]
    fn closed_path_stays_in_canonical_ledger_without_startup_hydration() {
        let path = temporary_database_path();
        let samples = vec![
            sample(1, 1_000, "path-epoch-1"),
            sample(2, 2_000, "path-epoch-1"),
        ];
        let mut settings = position_with_samples(samples.clone(), true);
        let aggregate_position = settings.strategy_positions["BTC-USDT"]["live-momentum"].clone();
        settings
            .positions
            .insert("BTC-USDT".into(), aggregate_position);

        persist_settings_snapshot(&path, &settings).unwrap();
        let restored = read_settings_database(&path).unwrap().unwrap();
        assert!(restored.positions["BTC-USDT"].price_path.is_empty());
        assert!(
            restored.strategy_positions["BTC-USDT"]["live-momentum"]
                .price_path
                .is_empty()
        );

        let connection = rusqlite::Connection::open(&path).unwrap();
        let mut legacy_in_memory = settings.clone();
        hydrate_persisted_trade_paths(&connection, &mut legacy_in_memory).unwrap();
        assert!(legacy_in_memory.positions["BTC-USDT"].price_path.is_empty());
        assert!(
            legacy_in_memory.strategy_positions["BTC-USDT"]["live-momentum"]
                .price_path
                .is_empty()
        );
        let mut statement = connection
            .prepare(
                "SELECT sample_json FROM trade_price_path_samples
                 WHERE trade_id='trade-path-test' ORDER BY timestamp_ms,sample_cursor",
            )
            .unwrap();
        let persisted = statement
            .query_map([], |row| decode_trade_price_sample_column(row, 0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            serde_json::to_value(persisted).unwrap(),
            serde_json::to_value(samples).unwrap(),
            "closed path observations and their source identity remain exactly page-readable"
        );
        let page = read_trade_price_path_page(&path, "trade-path-test", None, None, 10).unwrap();
        assert_eq!(page["total_sample_count"], 2);
        assert_eq!(page["samples"].as_array().unwrap().len(), 2);
        assert_eq!(
            page["samples"][0]["sample"]["quote_source_record_id"],
            "quote-1"
        );
        assert_eq!(
            page["samples"][1]["sample"]["quote_source_record_id"],
            "quote-2"
        );

        drop(statement);
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn closed_legacy_path_is_retained_when_side_table_rows_are_missing_or_partial() {
        let samples = vec![
            sample(1, 1_000, "path-epoch-1"),
            sample(2, 2_000, "path-epoch-1"),
        ];

        let missing_path = temporary_database_path();
        let connection = rusqlite::Connection::open(&missing_path).unwrap();
        let mut unrelated = position_with_samples(vec![sample(1, 1_000, "other-epoch")], false);
        unrelated
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap()
            .trade_id = Some("other-trade".into());
        append_snapshot(&connection, &unrelated);
        let mut legacy = position_with_samples(samples.clone(), true);
        hydrate_persisted_trade_paths(&connection, &mut legacy).unwrap();
        assert_eq!(
            legacy.strategy_positions["BTC-USDT"]["live-momentum"]
                .price_path
                .len(),
            2,
            "a missing trade ledger cannot discard its legacy inline path"
        );
        drop(connection);
        let _ = std::fs::remove_file(&missing_path);
        let _ = std::fs::remove_file(missing_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(missing_path.with_extension("sqlite-shm"));

        let partial_path = temporary_database_path();
        let connection = rusqlite::Connection::open(&partial_path).unwrap();
        let partial = position_with_samples(vec![samples[0].clone()], false);
        append_snapshot(&connection, &partial);
        let mut legacy = position_with_samples(samples.clone(), true);
        hydrate_persisted_trade_paths(&connection, &mut legacy).unwrap();
        assert_eq!(
            serde_json::to_value(
                &legacy.strategy_positions["BTC-USDT"]["live-momentum"].price_path
            )
            .unwrap(),
            serde_json::to_value(samples).unwrap(),
            "partial canonical coverage must retain and merge exact legacy observations"
        );
        drop(connection);
        let _ = std::fs::remove_file(&partial_path);
        let _ = std::fs::remove_file(partial_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(partial_path.with_extension("sqlite-shm"));
    }

    fn append_snapshot(connection: &rusqlite::Connection, settings: &Settings) {
        let transaction = connection.unchecked_transaction().unwrap();
        persist_trade_price_path_samples(&transaction, settings).unwrap();
        transaction.commit().unwrap();
    }

    fn historical_backfill_context(
        trade_id: &str,
        event_id: &str,
        epoch: &str,
        entry_ms: u64,
        exit_ms: u64,
        fee_complete: bool,
    ) -> serde_json::Value {
        serde_json::json!({
            "durable_context_schema_version":1,
            "event_id":event_id,
            "symbol":"BTC-USDT",
            "exit_timestamp_ms":exit_ms,
            "entry_context":{
                "trade_id":trade_id,
                "timestamp_ms":entry_ms,
                "entry_fill_costs_complete":true,
                "entry_fill_ids":["entry-fill-id"],
                "entry_fill_links":[{"fill_id":"entry-fill-id"}],
                "lifecycle_identity":{"trade_id":trade_id}
            },
            "canonical_lifecycle_identity":{"trade_id":trade_id},
            "canonical_identity_status":"complete",
            "lineage_status":"complete",
            "exit_fill_evidence":{
                "complete":true,"fees_complete":true,"exit_fill_ids":["exit-fill-id"]
            },
            "pre_exit_price_path_evidence":{
                "active_path_epoch":epoch,
                "trade_id":trade_id,
                "complete":true,
                "continuity_complete":true,
                "identity_complete":true,
                "event_driven_metrics_complete":true,
                "event_driven_sample_count":2,
                "event_driven_maximum_gap_ms":1000,
                "total_sample_count":2,
                "gross_executable_mfe_percent":0.2,
                "gross_executable_mae_percent":-0.1,
                "gross_mfe_at_ms":2000,
                "gross_mae_at_ms":1000,
                "net_excursion_complete":fee_complete,
                "net_excursion_status":if fee_complete { "complete_for_source_costed_samples" } else { "unavailable" },
                "net_executable_mfe_percent":if fee_complete { serde_json::json!(0.15) } else { serde_json::Value::Null },
                "net_executable_mae_percent":if fee_complete { serde_json::json!(-0.15) } else { serde_json::Value::Null },
                "threshold_crossings":[]
            }
        })
    }

    #[test]
    fn historical_excursion_backfill_is_bounded_idempotent_and_provenance_preserving() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let trade_id = "trade-history-recoverable";
        let event_id = "event-history-recoverable";
        let epoch = "history-epoch";
        let mut first = sample(1, 1_000, epoch);
        let mut second = sample(2, 2_000, epoch);
        for path_sample in [&mut first, &mut second] {
            path_sample.fee_schedule_reference = Some(serde_json::json!({
                "status":"matched","quote_timestamp_ms":path_sample.timestamp,
                "symbol":"BTC-USDT","exit_order_class":"taker","applied_rate":0.001,
                "fee_currency":"USDT","schedule_event":{
                    "schema_version":"paper_exchange_financial_evidence:v1",
                    "source_epoch":"fee-epoch","source_cursor":1,"source_record_id":"fee-record"
                }
            }));
            path_sample.quote_currency_fx = Some(serde_json::json!({
                "status":"source_backed","currency":"USDT","symbol":"USDT-USD",
                "timestamp_ms":path_sample.timestamp,"freshness_max_age_ms":5000,
                "bid":0.999,"ask":1.001,"source_fresh":true,
                "source_system":"paper_exchange","source_epoch":"fx-epoch",
                "source_cursor":path_sample.sequence,"source_record_id":"fx-record"
            }));
        }
        let mut settings = position_with_samples(vec![first, second], true);
        let position = settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap();
        position.trade_id = Some(trade_id.into());
        position.price_path_epoch = Some(epoch.into());
        position.entry_timestamp_ms = 1_000;
        append_snapshot(&connection, &settings);
        connection
            .execute(
                "DELETE FROM trade_price_path_event_summary WHERE trade_id=?1",
                [trade_id],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO trade_price_path_replay_context(trade_id,event_id,payload) VALUES(?1,?2,?3)",
                rusqlite::params![
                    trade_id,
                    event_id,
                    historical_backfill_context(trade_id, event_id, epoch, 1_000, 2_000, true).to_string()
                ],
            )
            .unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        backfill_historical_excursion_summaries(&transaction).unwrap();
        transaction.commit().unwrap();

        let summary = read_trade_price_path_event_summary(&connection, trade_id).unwrap();
        assert_eq!(summary["gross_mfe_percent"], 0.2);
        assert_eq!(summary["gross_mae_percent"], -0.1);
        assert_eq!(summary["complete"], true);
        assert_eq!(summary["net_executable_mfe_percent"], 0.15);
        assert_eq!(
            summary["historical_backfill_provenance"]["source"],
            "trade_price_path_replay_context_and_trade_price_path_samples"
        );
        assert_eq!(summary["historical_backfill_provenance"]["sample_count"], 2);

        let transaction = connection.unchecked_transaction().unwrap();
        backfill_historical_excursion_summaries(&transaction).unwrap();
        transaction.commit().unwrap();
        let row_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_event_summary WHERE trade_id=?1",
                [trade_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            row_count, 1,
            "re-running backfill must not duplicate summaries"
        );

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn historical_excursion_backfill_classifies_missing_costs_without_inventing_net_values() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let trade_id = "trade-history-no-costs";
        let event_id = "event-history-no-costs";
        let epoch = "history-no-costs-epoch";
        let mut settings =
            position_with_samples(vec![sample(1, 1_000, epoch), sample(2, 2_000, epoch)], true);
        let position = settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap();
        position.trade_id = Some(trade_id.into());
        position.price_path_epoch = Some(epoch.into());
        position.entry_timestamp_ms = 1_000;
        append_snapshot(&connection, &settings);
        connection
            .execute(
                "DELETE FROM trade_price_path_event_summary WHERE trade_id=?1",
                [trade_id],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO trade_price_path_replay_context(trade_id,event_id,payload) VALUES(?1,?2,?3)",
                rusqlite::params![
                    trade_id,
                    event_id,
                    historical_backfill_context(trade_id, event_id, epoch, 1_000, 2_000, false).to_string()
                ],
            )
            .unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        backfill_historical_excursion_summaries(&transaction).unwrap();
        transaction.commit().unwrap();

        let summary = read_trade_price_path_event_summary(&connection, trade_id).unwrap();
        assert_eq!(
            summary["net_executable_mfe_percent"],
            serde_json::Value::Null
        );
        assert_eq!(
            summary["net_executable_mae_percent"],
            serde_json::Value::Null
        );
        assert_eq!(summary["complete"], false);
        assert!(
            summary["missing_reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "source_cost_complete_excursion_evidence_unavailable")
        );

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn activity_progress_reads_bounded_metadata_from_the_durable_path_tables() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let mut settings = position_with_samples(
            vec![
                sample(1, 1_000, "path-epoch-1"),
                sample(2, 2_000, "path-epoch-1"),
            ],
            true,
        );
        let position = settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap();
        position.price_path_event_metrics_complete = true;
        position.price_path_event_sample_count = 2;
        position.price_path_gross_mfe_percent = Some(0.2);
        position.price_path_gross_mae_percent = Some(-0.1);
        append_snapshot(&connection, &settings);

        let progress = read_trade_price_path_progress(&path, "trade-path-test").unwrap();
        assert_eq!(progress["history_complete"], true);
        assert_eq!(progress["total_sample_count"], 2);
        assert_eq!(
            progress["lifetime_excursion_evidence"]["gross_mfe_percent"],
            0.2
        );
        assert_eq!(
            progress["lifetime_excursion_evidence"]["gross_mae_percent"],
            -0.1
        );
        assert!(progress.get("samples").is_none());

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn durable_segment_fails_closed_when_quote_cursor_regresses_in_same_epoch() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let mut first = sample(1, 1_000, "source-path-epoch");
        first.quote_source_cursor = Some(12);
        first.quote_source_record_id = Some("quote-12".into());
        let mut regressed = sample(2, 2_000, "source-path-epoch");
        regressed.quote_source_cursor = Some(11);
        regressed.quote_source_record_id = Some("quote-11".into());
        let mut settings = position_with_samples(vec![first, regressed], true);
        settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap()
            .price_path_epoch = Some("source-path-epoch".into());
        append_snapshot(&connection, &settings);

        let page = read_trade_price_path_page(&path, "trade-path-test", None, None, 10).unwrap();
        assert_eq!(page["total_sample_count"], 2);
        assert_eq!(page["history_complete"], false);
        assert_eq!(page["segments"][0]["complete"], false);
        assert!(
            page["segments"][0]["missing_reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "quote_source_cursor_not_increasing")
        );
        assert_eq!(page["samples"][0]["sample"]["quote_source_cursor"], 12);
        assert_eq!(page["samples"][1]["sample"]["quote_source_cursor"], 11);

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn lifecycle_progress_reads_only_the_exact_decision_alias_without_rekeying() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let mut settings = position_with_samples(
            vec![
                sample(1, 1_000, "path-epoch-1"),
                sample(2, 2_000, "path-epoch-1"),
            ],
            false,
        );
        settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap()
            .trade_id = Some("decision-1".into());
        append_snapshot(&connection, &settings);

        let (progress, storage_key) = read_trade_price_path_progress_for_lifecycle(
            &path,
            "canonical-trade-1",
            Some("decision-1"),
        )
        .unwrap();
        assert_eq!(storage_key, "decision-1");
        assert_eq!(progress["trade_id"], "decision-1");
        assert_eq!(progress["total_sample_count"], 2);
        let (unmatched, unmatched_key) = read_trade_price_path_progress_for_lifecycle(
            &path,
            "canonical-trade-1",
            Some("different-decision"),
        )
        .unwrap();
        assert_eq!(unmatched_key, "canonical-trade-1");
        assert_eq!(unmatched["total_sample_count"], 0);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn lifecycle_progress_prefers_canonical_samples_over_decision_alias() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let canonical = position_with_samples(vec![sample(1, 1_000, "canonical-epoch")], false);
        append_snapshot(&connection, &canonical);
        let mut legacy = position_with_samples(vec![sample(1, 2_000, "legacy-epoch")], false);
        legacy
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap()
            .trade_id = Some("decision-1".into());
        append_snapshot(&connection, &legacy);

        let (progress, storage_key) = read_trade_price_path_progress_for_lifecycle(
            &path,
            "trade-path-test",
            Some("decision-1"),
        )
        .unwrap();
        assert_eq!(storage_key, "trade-path-test");
        assert_eq!(progress["total_sample_count"], 1);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn lifecycle_graph_sampling_is_even_bounded_and_preserves_extrema() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let epoch = "path-epoch-graph";
        let samples = (1..=1_000)
            .map(|sequence| {
                let mut sample = sample(sequence, 1_000 + sequence * 1_000, epoch);
                sample.bid = if sequence == 1 {
                    99.0
                } else {
                    100.0 + sequence as f64
                };
                sample.ask = sample.bid + 1.0;
                sample.signed_quantity = Some(1.0);
                sample.average_entry_price = Some(100.0);
                sample
            })
            .collect();
        let mut settings = position_with_samples(samples, true);
        let position = settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap();
        position.quantity = 1.0;
        position.average_entry_price = 100.0;
        append_snapshot(&connection, &settings);
        let transaction = connection.unchecked_transaction().unwrap();
        let position = &settings.strategy_positions["BTC-USDT"]["live-momentum"];
        persist_trade_price_path_event_summary(&transaction, "trade-path-test", position).unwrap();
        transaction.commit().unwrap();

        let (graph, storage_key) =
            read_trade_price_path_graph_for_lifecycle(&path, "trade-path-test", None, 10).unwrap();
        assert_eq!(storage_key, "trade-path-test");
        assert_eq!(graph["total_sample_count"], 1_000);
        assert_eq!(graph["graph_sample_limit"], 10);
        assert_eq!(graph["graph_downsampled"], true);
        let points = graph["samples"].as_array().unwrap();
        assert!(points.len() <= 12, "extrema may add at most two points");
        assert_eq!(points.first().unwrap()["timestamp_ms"], 2_000);
        assert_eq!(points.last().unwrap()["timestamp_ms"], 1_001_000);
        let extrema = &graph["lifetime_excursion_evidence"];
        for key in ["gross_mfe_at_ms", "gross_mae_at_ms"] {
            let timestamp = extrema[key].as_u64().unwrap();
            assert!(
                points
                    .iter()
                    .any(|point| point["timestamp_ms"] == timestamp)
            );
        }

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn source_feed_epoch_change_keeps_durable_path_incomplete() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let mut second = sample(2, 2_000, "path-epoch-1");
        second.quote_source_epoch = Some("pex-epoch-restarted".into());
        let settings = position_with_samples(vec![sample(1, 1_000, "path-epoch-1"), second], true);
        append_snapshot(&connection, &settings);

        let progress = read_trade_price_path_progress(&path, "trade-path-test").unwrap();
        assert_eq!(progress["history_complete"], false);
        assert!(
            progress["missing_reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "quote_source_epoch_changed")
        );
        assert_eq!(progress["replay_eligibility"]["status"], "incomplete");

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn compact_sample_encoding_round_trips_every_source_field_and_reads_legacy_objects() {
        let mut full = sample(17, 42_000, "path-epoch-bits");
        full.bid = f64::from_bits(0x4059_1eb8_51eb_851f);
        full.ask = f64::from_bits(0x4059_1eb8_51eb_8520);
        full.fee_schedule_reference = Some(serde_json::json!({
            "status":"matched",
            "quote_timestamp_ms":full.timestamp,
            "fee_schedule_id":"v35-paper-sim-spot",
            "fee_schedule_version":"v1",
            "exit_order_class":"taker",
            "applied_rate":0.001,
            "fee_currency":"USDT",
            "schedule_event":{"source_cursor":1214}
        }));
        let compact = encode_trade_price_sample(&full).unwrap();
        let legacy = serde_json::to_vec(&full).unwrap();
        let compact_v1 = encode_trade_price_sample_v1(&full).unwrap();
        assert_eq!(&compact[..2], &[0x92, 2]);
        assert!(compact.len() < legacy.len());
        let decoded = decode_trade_price_sample(&compact).unwrap();
        assert_eq!(decoded.timestamp, full.timestamp);
        assert_eq!(decoded.sequence, full.sequence);
        assert_eq!(decoded.epoch, full.epoch);
        assert_eq!(decoded.bid.to_bits(), full.bid.to_bits());
        assert_eq!(decoded.ask.to_bits(), full.ask.to_bits());
        assert_eq!(decoded.source_updated_at_ms, full.source_updated_at_ms);
        assert_eq!(
            decoded.freshness_contract_version,
            full.freshness_contract_version
        );
        assert_eq!(decoded.freshness_max_age_ms, full.freshness_max_age_ms);
        assert_eq!(decoded.source_fresh, full.source_fresh);
        assert_eq!(decoded.quote_source_system, full.quote_source_system);
        assert_eq!(decoded.quote_source_epoch, full.quote_source_epoch);
        assert_eq!(decoded.quote_source_cursor, full.quote_source_cursor);
        assert_eq!(decoded.quote_source_record_id, full.quote_source_record_id);
        assert_eq!(decoded.fee_schedule_reference, full.fee_schedule_reference);
        let v1_decoded = decode_trade_price_sample(&compact_v1).unwrap();
        assert_eq!(v1_decoded.bid.to_bits(), full.bid.to_bits());
        assert_eq!(v1_decoded.ask.to_bits(), full.ask.to_bits());
        assert_eq!(v1_decoded.fee_schedule_reference, None);
        let legacy_decoded = decode_trade_price_sample(&legacy).unwrap();
        assert_eq!(legacy_decoded.bid.to_bits(), full.bid.to_bits());
        assert_eq!(legacy_decoded.ask.to_bits(), full.ask.to_bits());
        assert_eq!(
            legacy_decoded.quote_source_record_id,
            full.quote_source_record_id
        );
    }

    #[test]
    fn sqlite_payload_decoder_accepts_legacy_text_and_messagepack_blob() {
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        connection
            .execute("CREATE TABLE payloads(sample_json TEXT NOT NULL)", [])
            .unwrap();
        let expected = sample(7, 8_000, "codec-epoch");
        let legacy = serde_json::to_string(&expected).unwrap();
        connection
            .execute("INSERT INTO payloads(sample_json) VALUES(?1)", [&legacy])
            .unwrap();
        let compact = encode_trade_price_sample(&expected).unwrap();
        connection
            .execute("INSERT INTO payloads(sample_json) VALUES(?1)", [compact])
            .unwrap();

        let legacy_type: rusqlite::types::Type = connection
            .query_row("SELECT sample_json FROM payloads LIMIT 1", [], |row| {
                Ok(row.get_ref(0)?.data_type())
            })
            .unwrap();
        let blob_type: rusqlite::types::Type = connection
            .query_row(
                "SELECT sample_json FROM payloads ORDER BY rowid DESC LIMIT 1",
                [],
                |row| Ok(row.get_ref(0)?.data_type()),
            )
            .unwrap();
        assert_eq!(legacy_type, rusqlite::types::Type::Text);
        assert_eq!(blob_type, rusqlite::types::Type::Blob);
        for rowid in [1_i64, 2_i64] {
            let decoded = connection
                .query_row(
                    "SELECT sample_json FROM payloads WHERE rowid=?1",
                    [rowid],
                    |row| decode_trade_price_sample_column(row, 0),
                )
                .unwrap();
            assert_eq!(decoded.timestamp, expected.timestamp);
            assert_eq!(decoded.sequence, expected.sequence);
            assert_eq!(decoded.bid.to_bits(), expected.bid.to_bits());
            assert_eq!(decoded.ask.to_bits(), expected.ask.to_bits());
            assert_eq!(
                decoded.quote_source_record_id,
                expected.quote_source_record_id
            );
        }
    }

    #[test]
    fn path_appends_are_idempotent_and_paged_chronologically() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let settings = position_with_samples(
            (1..=3)
                .map(|sequence| sample(sequence, 1_000 + sequence * 1_000, "path-epoch-1"))
                .collect(),
            true,
        );
        append_snapshot(&connection, &settings);
        append_snapshot(&connection, &settings);
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_samples WHERE trade_id='trade-path-test'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            count, 3,
            "repeated Settings snapshots must not duplicate samples"
        );
        let compact_payload: Vec<u8> = connection
            .query_row(
                "SELECT sample_json FROM trade_price_path_samples WHERE trade_id='trade-path-test' ORDER BY sequence LIMIT 1",
                [],
                |row| Ok(row.get_ref(0)?.as_bytes()?.to_vec()),
            )
            .unwrap();
        assert_eq!(&compact_payload[..2], &[0x92, 2]);
        drop(connection);

        let first = read_trade_price_path_page(&path, "trade-path-test", None, None, 2).unwrap();
        assert_eq!(first["coverage_status"], "complete");
        assert_eq!(first["has_more"], true);
        assert_eq!(first["samples"][0]["timestamp_ms"], 2_000);
        assert_eq!(first["samples"][1]["timestamp_ms"], 3_000);
        assert!(first["samples"][0]["sample"].is_object());
        assert!(first["samples"][0]["sample"]["bid"].is_number());
        assert!(first["samples"][0]["sample"]["quote_source_record_id"].is_string());
        let second = read_trade_price_path_page(
            &path,
            "trade-path-test",
            first["next_timestamp_ms"].as_u64(),
            first["next_cursor"].as_i64(),
            2,
        )
        .unwrap();
        assert_eq!(second["samples"].as_array().unwrap().len(), 1);
        assert_eq!(second["samples"][0]["timestamp_ms"], 4_000);
        assert_eq!(second["has_more"], false);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn open_trade_path_page_uses_exact_decision_storage_alias_without_changing_samples() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let decision_key = "decision-path-1";
        let canonical_trade_id = "canonical-trade-1";
        let mut settings = position_with_samples(
            vec![
                sample(1, 1_000, "path-epoch-1"),
                sample(2, 2_000, "path-epoch-1"),
            ],
            false,
        );
        let position = settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap();
        position.trade_id = Some(decision_key.into());
        position.entry_decision_id = Some(decision_key.into());
        append_snapshot(&connection, &settings);

        let (first, storage_key) = read_trade_price_path_page_for_lifecycle(
            &path,
            canonical_trade_id,
            Some(decision_key),
            None,
            None,
            1,
        )
        .unwrap();
        assert_eq!(storage_key, decision_key);
        assert_eq!(first["trade_id"], decision_key);
        assert_eq!(first["total_sample_count"], 2);
        assert_eq!(first["samples"].as_array().unwrap().len(), 1);
        assert_eq!(first["samples"][0]["timestamp_ms"], 1_000);
        assert_eq!(
            first["samples"][0]["sample"]["quote_source_record_id"],
            "quote-1"
        );
        assert_eq!(first["samples"][0]["sample"]["sequence"], 1);
        assert_eq!(first["has_more"], true);
        let labeled =
            label_trade_path_storage_identity(first.clone(), canonical_trade_id, &storage_key);
        assert_eq!(labeled["trade_id"], canonical_trade_id);
        assert_eq!(labeled["storage_trade_id"], decision_key);
        assert_eq!(
            labeled["storage_identity_status"],
            "exact_entry_decision_alias"
        );
        assert_eq!(labeled["samples"], first["samples"]);

        let second = read_trade_price_path_page_for_lifecycle(
            &path,
            canonical_trade_id,
            Some(decision_key),
            first["next_timestamp_ms"].as_u64(),
            first["next_cursor"].as_i64(),
            1,
        )
        .unwrap();
        assert_eq!(second.0["samples"][0]["timestamp_ms"], 2_000);
        assert_eq!(
            second.0["samples"][0]["sample"]["quote_source_epoch"],
            "pex-epoch"
        );
        assert_eq!(second.0["has_more"], false);

        let canonical_settings =
            position_with_samples(vec![sample(1, 3_000, "canonical-epoch")], false);
        append_snapshot(&connection, &canonical_settings);
        let (canonical, canonical_storage_key) = read_trade_price_path_page_for_lifecycle(
            &path,
            "trade-path-test",
            Some("decision-path-1"),
            None,
            None,
            10,
        )
        .unwrap();
        assert_eq!(canonical_storage_key, "trade-path-test");
        assert_eq!(canonical["total_sample_count"], 1);
        assert_eq!(
            canonical["samples"][0]["sample"]["quote_source_epoch"],
            "pex-epoch"
        );

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn multi_day_path_keeps_tiered_coverage_extrema_and_rejects_fine_replay() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let trade_id = "trade-path-multi-day";
        let entry_timestamp_ms = 1_000_000_u64;
        let epoch = format!("auto-trader-position-path:v1:{entry_timestamp_ms}:{trade_id}");
        let fine_end = entry_timestamp_ms + TRADE_PRICE_PATH_FINE_WINDOW_MS;
        let multi_day_end = entry_timestamp_ms + 2 * 86_400_000;
        let mut samples = Vec::new();
        let mut sequence = 0_u64;
        for timestamp in ((entry_timestamp_ms + 1_000)..=fine_end).step_by(1_000) {
            sequence += 1;
            samples.push(sample(sequence, timestamp, &epoch));
        }
        for timestamp in ((fine_end + TRADE_PRICE_PATH_COARSE_INTERVAL_MS)..=multi_day_end)
            .step_by(TRADE_PRICE_PATH_COARSE_INTERVAL_MS as usize)
        {
            sequence += 1;
            samples.push(sample(sequence, timestamp, &epoch));
        }

        let mut settings = Settings::default();
        let mut position = TraderPosition::default();
        position.trade_id = Some(trade_id.into());
        position.price_path_epoch = Some(epoch.clone());
        position.entry_timestamp_ms = entry_timestamp_ms;
        position.price_path_total_samples = sequence;
        position.price_path_finalized = true;
        position.price_path = samples;
        position.price_path_gross_mfe_percent = Some(4.25);
        position.price_path_gross_mae_percent = Some(-2.75);
        position.price_path_event_sample_count = 20_000;
        position.price_path_event_maximum_gap_ms = 1_000;
        position.price_path_event_metrics_complete = true;
        position.price_path_threshold_crossings = vec![serde_json::json!({
            "threshold_type":"stop_loss","timestamp_ms":multi_day_end,
            "quote_source_system":"paper_exchange","quote_source_epoch":"pex-epoch",
            "quote_source_cursor":sequence,"quote_source_record_id":"multi-day-crossing"
        })];
        settings
            .strategy_positions
            .entry("BTC-USDT".into())
            .or_default()
            .insert("live-momentum".into(), position);
        let transaction = connection.unchecked_transaction().unwrap();
        persist_trade_price_path_samples(&transaction, &settings).unwrap();
        transaction.commit().unwrap();

        connection
            .execute(
                "INSERT INTO trade_price_path_replay_context(trade_id,event_id,payload) VALUES(?1,?2,?3)",
                rusqlite::params![trade_id, "multi-day-event", r#"{"event_id":"multi-day-event"}"#],
            )
            .unwrap();
        // Give replay an independently complete, identified post-exit fixture
        // so this test reaches the pre-exit one-second-resolution gate.
        let post_exit_start = multi_day_end + 1_000;
        let post_exit_samples = (0..=30)
            .map(|minute| {
                let timestamp = post_exit_start + minute * POST_EXIT_SAMPLE_INTERVAL_MS;
                let post_exit_sequence = sequence + minute + 1;
                let sample = sample(post_exit_sequence, timestamp, &epoch);
                (
                    post_exit_sequence,
                    timestamp,
                    serde_json::to_string(&sample).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        for (post_exit_sequence, timestamp, payload) in &post_exit_samples {
            connection
                .execute(
                    "INSERT INTO trade_price_path_post_exit_samples
                        (trade_id,event_id,path_epoch,sequence,timestamp_ms,sample_json)
                     VALUES(?1,?2,?3,?4,?5,?6)",
                    rusqlite::params![
                        trade_id,
                        "multi-day-event",
                        epoch,
                        *post_exit_sequence as i64,
                        *timestamp as i64,
                        payload
                    ],
                )
                .unwrap();
        }
        connection
            .execute(
                "INSERT INTO trade_price_path_post_exit_segments(
                    trade_id,event_id,path_epoch,sample_count,first_sequence,last_sequence,
                    first_timestamp_ms,last_timestamp_ms,maximum_gap_ms,sample_interval_ms,
                    complete,missing_reasons_json
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,1,'[]')",
                rusqlite::params![
                    trade_id,
                    "multi-day-event",
                    epoch,
                    post_exit_samples.len() as i64,
                    post_exit_samples.first().unwrap().0 as i64,
                    post_exit_samples.last().unwrap().0 as i64,
                    post_exit_samples.first().unwrap().1 as i64,
                    post_exit_samples.last().unwrap().1 as i64,
                    POST_EXIT_SAMPLE_INTERVAL_MS as i64,
                    POST_EXIT_SAMPLE_INTERVAL_MS as i64
                ],
            )
            .unwrap();
        let page = read_trade_price_path_page(&path, trade_id, None, None, 1).unwrap();
        assert_eq!(page["history_complete"], true);
        assert_eq!(page["capture_policy"]["fine_interval_ms"], 1_000);
        assert_eq!(page["capture_policy"]["coarse_interval_ms"], 60_000);
        assert_eq!(
            page["replay_eligibility"]["status"],
            "ineligible_coarse_sampling"
        );
        assert_eq!(
            page["replay_eligibility"]["maximum_observed_gap_ms"],
            60_000
        );
        let horizons = page["horizon_coverage"].as_array().unwrap();
        assert_eq!(horizons.len(), 2);
        let fine = horizons
            .iter()
            .find(|horizon| horizon["horizon"] == "fine_0_30m")
            .unwrap();
        assert_eq!(fine["sample_count"], 1_800);
        assert_eq!(fine["maximum_observed_gap_ms"], 1_000);
        assert_eq!(fine["complete"], true);
        let coarse = horizons
            .iter()
            .find(|horizon| horizon["horizon"] == "coarse_after_30m")
            .unwrap();
        assert_eq!(coarse["sample_count"], 2_850);
        assert_eq!(coarse["maximum_observed_gap_ms"], 60_000);
        assert_eq!(coarse["complete"], true);
        assert_eq!(coarse["horizon_reached"], true);
        assert_eq!(
            page["lifetime_excursion_evidence"]["gross_mfe_percent"],
            4.25
        );
        assert_eq!(
            page["lifetime_excursion_evidence"]["gross_mae_percent"],
            -2.75
        );
        assert_eq!(
            page["lifetime_excursion_evidence"]["event_sample_count"],
            20_000
        );
        assert_eq!(
            page["lifetime_excursion_evidence"]["threshold_crossings"][0]["timestamp_ms"],
            multi_day_end
        );

        let candidate = learning::ProfitProtectionParameters {
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            activation_percent: 0.15,
            giveback_percent: 0.1,
            minimum_lock_percent: 0.05,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            breakeven_activation_percent: None,
        };
        let replay =
            replay_trade_price_path_what_if(&path, trade_id, "candidate", "v1", candidate, None)
                .unwrap();
        assert_eq!(replay["status"], "unavailable");
        assert_eq!(replay["reason"], "replay_resolution_exceeds_one_second");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn restart_epoch_horizon_uses_persisted_entry_event_time() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let entry_timestamp_ms = 1_000_u64;
        let restart_epoch = "auto-trader-position-path:v1:restart:50_000:trade-path-restarted";
        let mut settings = position_with_samples(
            vec![sample(1, entry_timestamp_ms + 1_000, restart_epoch)],
            false,
        );
        let position = settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap();
        position.trade_id = Some("trade-path-restarted".into());
        position.entry_timestamp_ms = entry_timestamp_ms;
        position.price_path_epoch = Some(restart_epoch.into());
        append_snapshot(&connection, &settings);

        let page =
            read_trade_price_path_page(&path, "trade-path-restarted", None, None, 10).unwrap();
        let horizons = page["horizon_coverage"].as_array().unwrap();
        assert_eq!(horizons.len(), 2);
        assert!(horizons.iter().all(|horizon| {
            !horizon["missing_reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "entry_timestamp_unavailable")
        }));
        let fine = horizons
            .iter()
            .find(|horizon| horizon["horizon"] == "fine_0_30m")
            .unwrap();
        assert_eq!(fine["sample_count"], 1);
        assert_eq!(fine["first_sample_at_ms"], entry_timestamp_ms + 1_000);
        assert_eq!(fine["offset_start_ms"], 0);

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn open_close_post_exit_lifecycle_keeps_identified_path_through_configured_horizon() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let trade_id = "trade-path-short";
        let event_id = "exit-timing:trade-path-short";
        let entry_timestamp_ms = 1_000_u64;
        let exit_timestamp_ms = entry_timestamp_ms + 1_000;
        let observe_at_ms = exit_timestamp_ms + 30 * 60_000;
        let epoch = format!("auto-trader-position-path:v1:{entry_timestamp_ms}:{trade_id}");
        let pre_exit_samples = vec![
            sample(1, entry_timestamp_ms, &epoch),
            sample(2, exit_timestamp_ms, &epoch),
        ];
        // This includes the agreed ten-minute minimum and exercises the full
        // current thirty-minute post-exit continuation contract.
        let schedule_event = serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "event_type":"fee_schedule",
            "event_id":"paper-fee-schedule:v35-paper-sim-spot:v1:BTC-USDT",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"pex-fee-epoch-1",
            "source_cursor":77,
            "source_record_id":"configured-fee-schedule:v35-paper-sim-spot:v1:BTC-USDT",
            "source_timestamp_utc_ms":entry_timestamp_ms,
            "fee_schedule_id":"v35-paper-sim-spot",
            "fee_schedule_version":"v1",
            "symbol":"BTC-USDT",
            "effective_from_utc_ms":entry_timestamp_ms,
            "effective_to_utc_ms":null,
            "maker_rate":0.0008,
            "taker_rate":0.001
        });
        let mut post_exit_samples = (1..=30)
            .map(|minute| sample(2 + minute, exit_timestamp_ms + minute * 60_000, &epoch))
            .collect::<Vec<_>>();
        post_exit_samples[0].fee_schedule_reference = Some(serde_json::json!({
            "status":"matched",
            "quote_timestamp_ms":exit_timestamp_ms + 60_000,
            "symbol":"BTC-USDT",
            "fee_schedule_id":"v35-paper-sim-spot",
            "fee_schedule_version":"v1",
            "exit_order_class":"taker",
            "applied_rate":0.001,
            "fee_currency":"USDT",
            "fee_currency_conversion":null,
            "schedule_event":schedule_event
        }));
        let mut settings = Settings::default();
        settings.post_exit_observations.push(serde_json::json!({
            "event_id":event_id,
            "trade_id":trade_id,
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "exit_timestamp_ms":exit_timestamp_ms,
            "observe_at_ms":observe_at_ms,
            "path_restart_interrupted":false,
            "completion_pending_durable":true,
            "entry_context":{"timestamp_ms":entry_timestamp_ms},
            "pre_exit_price_path":pre_exit_samples,
            "pre_exit_price_path_evidence":{
                "active_path_epoch":epoch,
                "path_epochs":[epoch],
                "total_sample_count":2,
                "missing_coverage":[],
                "event_driven_metrics_complete":true
            },
            "price_path":post_exit_samples,
            "price_path_evidence":{
                "complete":true,
                "sample_count":30,
                "fresh_sample_count":30,
                "maximum_observed_gap_ms":60_000,
                "maximum_allowed_gap_ms":120_000
            }
        }));
        settings
            .post_exit_adaptation_history
            .push(serde_json::json!({
                "event_id":event_id,
                "price_path_evidence":{"complete":true}
            }));
        append_snapshot(&connection, &settings);

        let pre_exit_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_samples WHERE trade_id=?1",
                [trade_id],
                |row| row.get(0),
            )
            .unwrap();
        let post_exit_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_post_exit_samples WHERE trade_id=?1",
                [trade_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pre_exit_count, 2);
        assert_eq!(post_exit_count, 30);
        let first_page = read_trade_price_path_post_exit_page(
            &path, trade_id, event_id, None, None, None, None, false, 10,
        )
        .unwrap();
        assert_eq!(first_page["scope"], "post_exit");
        assert_eq!(first_page["trade_id"], trade_id);
        assert_eq!(first_page["event_id"], event_id);
        assert_eq!(first_page["coverage"]["complete"], true);
        assert_eq!(first_page["coverage"]["segments"][0]["path_epoch"], epoch);
        assert_eq!(first_page["total_sample_count"], 30);
        assert_eq!(first_page["samples"].as_array().unwrap().len(), 10);
        assert_eq!(first_page["samples"][0]["sequence"], 3);
        assert_eq!(first_page["samples"][0]["path_epoch"], epoch);
        assert_eq!(
            first_page["samples"][0]["sample"]["timestamp"],
            exit_timestamp_ms + 60_000
        );
        assert_eq!(first_page["samples"][0]["sample"]["epoch"], epoch);
        assert_eq!(
            first_page["samples"][0]["sample"]["quote_source_system"],
            "paper_exchange"
        );
        assert_eq!(
            first_page["samples"][0]["sample"]["quote_source_epoch"],
            "pex-epoch"
        );
        assert_eq!(first_page["samples"][0]["sample"]["quote_source_cursor"], 3);
        assert_eq!(
            first_page["samples"][0]["sample"]["quote_source_record_id"],
            "quote-3"
        );
        assert_eq!(
            first_page["samples"][0]["sample"]["fee_schedule_reference"]["schedule_event_id"],
            "paper-fee-schedule:v35-paper-sim-spot:v1:BTC-USDT"
        );
        assert_eq!(
            first_page["fee_schedule_events"].as_array().unwrap().len(),
            1
        );
        assert_eq!(first_page["fee_schedule_events"][0]["source_cursor"], 77);
        assert_eq!(first_page["has_more"], true);
        let second_page = read_trade_price_path_post_exit_page(
            &path,
            trade_id,
            event_id,
            first_page["next_timestamp_ms"].as_u64(),
            first_page["next_cursor"].as_i64(),
            None,
            None,
            false,
            10,
        )
        .unwrap();
        assert_eq!(second_page["samples"].as_array().unwrap().len(), 10);
        assert_eq!(second_page["samples"][0]["sequence"], 13);
        assert_eq!(second_page["has_more"], true);
        let last_page = read_trade_price_path_post_exit_page(
            &path,
            trade_id,
            event_id,
            second_page["next_timestamp_ms"].as_u64(),
            second_page["next_cursor"].as_i64(),
            None,
            None,
            false,
            10,
        )
        .unwrap();
        assert_eq!(last_page["samples"].as_array().unwrap().len(), 10);
        assert_eq!(last_page["samples"][0]["sequence"], 23);
        assert_eq!(last_page["has_more"], false);
        assert_eq!(last_page["samples"][9]["sequence"], 32);
        assert_eq!(
            last_page["samples"][9]["sample"]["timestamp"],
            observe_at_ms
        );
        assert_eq!(
            last_page["samples"][9]["sample"]["quote_source_epoch"],
            "pex-epoch"
        );
        assert_eq!(
            last_page["samples"][9]["sample"]["quote_source_record_id"],
            "quote-32"
        );
        let wrong_event_page = read_trade_price_path_post_exit_page(
            &path,
            trade_id,
            "exit-timing:another-trade",
            None,
            None,
            None,
            None,
            false,
            10,
        )
        .unwrap();
        assert_eq!(wrong_event_page["samples"].as_array().unwrap().len(), 0);
        assert_eq!(wrong_event_page["total_sample_count"], 0);
        assert_eq!(
            read_trade_price_path_post_exit_page(
                &path,
                trade_id,
                event_id,
                Some(exit_timestamp_ms),
                None,
                None,
                None,
                false,
                10,
            )
            .unwrap_err()
            .0,
            StatusCode::BAD_REQUEST
        );
        let wrong_trade_page = read_trade_price_path_post_exit_page(
            &path,
            "another-trade",
            event_id,
            None,
            None,
            None,
            None,
            false,
            10,
        )
        .unwrap();
        assert_eq!(wrong_trade_page["samples"].as_array().unwrap().len(), 0);
        assert_eq!(wrong_trade_page["total_sample_count"], 0);
        let pre_exit_replay_rows =
            read_durable_path_sample_page(&connection, trade_id, event_id, false, None, None)
                .unwrap();
        let post_exit_replay_rows =
            read_durable_path_sample_page(&connection, trade_id, event_id, true, None, None)
                .unwrap();
        assert_eq!(pre_exit_replay_rows.len(), 2);
        assert_eq!(post_exit_replay_rows.len(), 30);
        assert_eq!(pre_exit_replay_rows.last().unwrap().2, 2);
        assert_eq!(post_exit_replay_rows.first().unwrap().2, 3);

        let page = read_trade_price_path_page(&path, trade_id, None, None, 20).unwrap();
        assert_eq!(page["history_complete"], true);
        assert_eq!(page["capture_policy"]["fine_interval_ms"], 1_000);
        assert_eq!(page["capture_policy"]["post_exit_interval_ms"], 60_000);
        assert_eq!(page["samples"][0]["sample"]["source_fresh"], true);
        assert_eq!(page["samples"][0]["sample"]["epoch"], epoch);
        assert_eq!(
            page["samples"][0]["sample"]["quote_source_system"],
            "paper_exchange"
        );
        assert_eq!(
            page["samples"][0]["sample"]["quote_source_epoch"],
            "pex-epoch"
        );
        assert_eq!(page["samples"][0]["sample"]["quote_source_cursor"], 1);
        assert_eq!(
            page["samples"][0]["sample"]["quote_source_record_id"],
            "quote-1"
        );
        assert_eq!(page["replay_eligibility"]["status"], "eligible");
        assert_eq!(
            page["replay_eligibility"]["pre_exit_maximum_observed_gap_ms"],
            1_000
        );
        assert_eq!(
            page["replay_eligibility"]["post_exit_maximum_observed_gap_ms"],
            60_000
        );
        assert_eq!(page["post_exit_coverage"]["complete"], true);
        assert_eq!(page["post_exit_coverage"]["sampling_interval_ms"], 60_000);
        assert_eq!(page["post_exit_coverage"]["sample_count"], 30);
        assert_eq!(observe_at_ms - exit_timestamp_ms, 30 * 60_000);

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn post_exit_path_page_rejects_single_sample_over_byte_budget() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let trade_id = "trade-path-large-sample";
        let event_id = "exit-timing:trade-path-large-sample";
        let epoch = "path-epoch-large-sample";
        let path_sample = sample(1, 2_000, epoch);
        let mut settings = Settings::default();
        settings.post_exit_observations.push(serde_json::json!({
            "event_id":event_id,
            "trade_id":trade_id,
            "symbol":"BTC-USDT",
            "exit_timestamp_ms":2_000,
            "observe_at_ms":1_802_000,
            "path_restart_interrupted":false,
            "entry_context":{"timestamp_ms":1_000},
            "pre_exit_price_path":[sample(1,1_000,epoch)],
            "pre_exit_price_path_evidence":{"active_path_epoch":epoch},
            "price_path":[path_sample]
        }));
        append_snapshot(&connection, &settings);
        let mut oversized = serde_json::to_value(sample(1, 2_000, epoch)).unwrap();
        oversized["padding"] = serde_json::json!("x".repeat(MAX_TRADE_PRICE_PATH_PAGE_BYTES));
        connection
            .execute(
                "UPDATE trade_price_path_post_exit_samples SET sample_json=?1 WHERE trade_id=?2 AND event_id=?3",
                rusqlite::params![serde_json::to_string(&oversized).unwrap(), trade_id, event_id],
            )
            .unwrap();

        let error = read_trade_price_path_post_exit_page(
            &path,
            trade_id,
            event_id,
            None,
            None,
            None,
            None,
            false,
            MAX_POST_EXIT_PATH_PAGE_SIZE,
        )
        .unwrap_err();
        assert_eq!(error.0, StatusCode::PAYLOAD_TOO_LARGE);

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn close_before_checkpoint_is_recovered_from_pending_post_exit_path_and_restart_fails_closed() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let path_samples = vec![
            sample(1, 2_000, "path-epoch-1"),
            sample(2, 3_000, "path-epoch-1"),
        ];
        let post_exit_samples = (1..=10)
            .map(|minute| sample(2 + minute, 3_000 + minute * 60_000, "path-epoch-1"))
            .collect::<Vec<_>>();
        let mut settings = Settings::default();
        settings.post_exit_observations.push(serde_json::json!({
            "event_id":"exit-timing:trade-path-test",
            "trade_id":"trade-path-test",
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "exit_timestamp_ms":3_000,
            "observe_at_ms":603_000,
            "path_restart_interrupted":false,
            "entry_context":{"timestamp_ms":1_000},
            "pre_exit_price_path":path_samples,
            "price_path":[],
            "pre_exit_price_path_evidence":{
                "active_path_epoch":"path-epoch-1",
                "path_epochs":["path-epoch-1"],"total_sample_count":2,"missing_coverage":[]
            },
            "completion_pending_durable":false
        }));
        settings.post_exit_observations[0]["price_path"] = serde_json::json!(post_exit_samples);
        settings
            .post_exit_adaptation_history
            .push(serde_json::json!({
                "event_id":"exit-timing:trade-path-test",
                "price_path_evidence":{"complete":true}
            }));
        append_snapshot(&connection, &settings);
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_samples WHERE trade_id='trade-path-test'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            count, 2,
            "closed path survives removal from active positions"
        );
        let incomplete =
            read_trade_price_path_page(&path, "trade-path-test", None, None, 10).unwrap();
        assert_eq!(
            incomplete["history_complete"], false,
            "pending post-exit observation is not finalized"
        );

        settings.post_exit_observations[0]["completion_pending_durable"] =
            serde_json::Value::Bool(true);
        append_snapshot(&connection, &settings);
        let context_payload: String = connection
            .query_row(
                "SELECT payload FROM trade_price_path_replay_context WHERE trade_id='trade-path-test'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let context: serde_json::Value = serde_json::from_str(&context_payload).unwrap();
        assert!(context.get("pre_exit_price_path").is_none());
        assert!(context.get("price_path").is_none());
        assert_eq!(context["durable_context_schema_version"], 1);
        let complete =
            read_trade_price_path_page(&path, "trade-path-test", None, None, 10).unwrap();
        assert_eq!(
            complete["history_complete"], true,
            "completion follows the durable final batch"
        );
        assert_eq!(complete["post_exit_coverage"]["complete"], true);
        assert_eq!(complete["post_exit_coverage"]["sample_count"], 10);
        settings.post_exit_observations[0]["path_restart_interrupted"] =
            serde_json::Value::Bool(true);
        append_snapshot(&connection, &settings);
        let restarted =
            read_trade_price_path_page(&path, "trade-path-test", None, None, 10).unwrap();
        assert_eq!(
            restarted["history_complete"], false,
            "restart gaps cannot remain complete"
        );
        assert!(
            restarted["missing_reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "process_restart_interrupted")
        );
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn durable_rows_exceed_memory_window_without_pruning() {
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let settings = position_with_samples(
            (1..=4_100)
                .map(|sequence| sample(sequence, 1_000 + sequence * 1_000, "path-epoch-1"))
                .collect(),
            false,
        );
        append_snapshot(&connection, &settings);
        let mut restored = Settings::default();
        restored.strategy_positions = settings.strategy_positions.clone();
        hydrate_persisted_trade_paths(&connection, &mut restored).unwrap();
        let position = &restored.strategy_positions["BTC-USDT"]["live-momentum"];
        assert_eq!(position.price_path.len(), 4_096);
        assert!(position.price_path_memory_window_truncated);
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_samples WHERE trade_id='trade-path-test'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            count, 4_100,
            "memory hydration must not cap durable history"
        );
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn durable_what_if_replays_complete_pre_and_post_exit_samples_chronologically() {
        // This fixture exercises persisted AutoTrader path rows and the real
        // streaming replay. Its paper provenance is deterministic test data,
        // not empirical trading evidence.
        let path = temporary_database_path();
        let connection = rusqlite::Connection::open(&path).unwrap();
        let trade_id = "trade-path-what-if";
        let event_id = "exit-timing:trade-path-what-if";
        let symbol = "BTC-USDT";
        let epoch = "auto-trader-position-path:v1:1000:trade-path-what-if";
        let entry_timestamp_ms = 1_000_u64;
        let exit_timestamp_ms = 4_000_u64;
        let horizon_ms = 30 * 60_000_u64;
        let observed_at_ms = exit_timestamp_ms + horizon_ms;
        let schedule_event = serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "event_type":"fee_schedule",
            "event_id":"paper-fee-schedule:fixture:v1:BTC-USDT",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"fixture-paper-fee-epoch",
            "source_cursor":77,
            "source_record_id":"configured-fee-schedule:fixture:v1:BTC-USDT",
            "source_timestamp_utc_ms":entry_timestamp_ms,
            "fee_schedule_id":"fixture-fees",
            "fee_schedule_version":"v1",
            "symbol":symbol,
            "effective_from_utc_ms":entry_timestamp_ms,
            "effective_to_utc_ms":null,
            "maker_rate":0.0008,
            "taker_rate":0.001
        });
        let normalized_schedule = serde_json::json!({
            "source_schema_version":schedule_event["schema_version"],
            "source_event_id":schedule_event["event_id"],
            "source_system":schedule_event["source_system"],
            "source_epoch":schedule_event["source_epoch"],
            "source_cursor":schedule_event["source_cursor"],
            "source_record_id":schedule_event["source_record_id"],
            "source_timestamp_utc_ms":schedule_event["source_timestamp_utc_ms"],
            "fee_schedule_id":schedule_event["fee_schedule_id"],
            "fee_schedule_version":schedule_event["fee_schedule_version"],
            "symbol":schedule_event["symbol"],
            "effective_from_utc_ms":schedule_event["effective_from_utc_ms"],
            "effective_to_utc_ms":schedule_event["effective_to_utc_ms"],
            "maker_rate":schedule_event["maker_rate"],
            "taker_rate":schedule_event["taker_rate"]
        });
        let make_sample = |sequence: u64, timestamp: u64, bid: f64| {
            let mut sample = sample(sequence, timestamp, epoch);
            sample.bid = bid;
            sample.ask = bid + 0.02;
            sample.fee_schedule_reference = Some(serde_json::json!({
                "status":"matched",
                "quote_timestamp_ms":timestamp,
                "symbol":symbol,
                "fee_schedule_id":"fixture-fees",
                "fee_schedule_version":"v1",
                "exit_order_class":"taker",
                "applied_rate":0.001,
                "fee_currency":"USDT",
                "fee_currency_conversion":null,
                "schedule_event":schedule_event
            }));
            sample
        };
        let pre_exit_samples = vec![
            make_sample(1, entry_timestamp_ms, 100.0),
            make_sample(2, entry_timestamp_ms + 1_000, 100.3),
            make_sample(3, entry_timestamp_ms + 2_000, 100.5),
            make_sample(4, exit_timestamp_ms, 100.2),
        ];
        let post_exit_samples = (1..=30)
            .map(|minute| make_sample(4 + minute, exit_timestamp_ms + minute * 60_000, 100.15))
            .collect::<Vec<_>>();
        let initial_risk = serde_json::json!({
            "schema_version":1,
            "status":"complete",
            "quote_amount":0.50,
            "quote_currency":"USDT",
            "fill_ids":["entry-fill-1"]
        });
        let strategy_parameters = serde_json::json!({
            "profit_protection_activation_percent":0.30,
            "profit_protection_giveback_percent":0.15,
            "profit_protection_minimum_lock_percent":0.05
        });
        let context = serde_json::json!({
            "event_id":event_id,
            "trade_id":trade_id,
            "symbol":symbol,
            "strategy":"live-momentum",
            "reason":"profit-protection",
            "side":"sell",
            "exit_timestamp_ms":exit_timestamp_ms,
            "observed_at_ms":observed_at_ms,
            "horizon_ms":horizon_ms,
            "exit_return_percent":0.0898,
            "effective_stop_loss_percent":0.50,
            "effective_take_profit_percent":0.80,
            "exit_parameter_provenance":{
                "schema_version":1,
                "profile_id":"fixture-profile-v1",
                "profile_version":1,
                "exit_policy_profile_id":"fixture-exit-policy-v1",
                "exit_policy_profile_version":1,
                "exit_policy_as_of_ms":entry_timestamp_ms
            },
            "entry_context":{
                "average_price":100.0,
                "quantity":1.0,
                "fees":0.01,
                "timestamp_ms":entry_timestamp_ms,
                "entry_fill_costs_complete":true,
                "entry_fill_ids":["entry-fill-1"],
                "entry_fee_currencies":["USDT"],
                "entry_fill_links":[{
                    "fill_id":"entry-fill-1",
                    "fee_known":true,
                    "fee_amount":0.01,
                    "fee_currency":"USDT",
                    "timestamp_ms":entry_timestamp_ms,
                    "quantity":1.0,
                    "execution_price":100.0,
                    "paper_exchange_fee_amount":-0.01,
                    "paper_exchange_fee_currency":"USDT",
                    "paper_exchange_fee_schedule_id":"fixture-fees",
                    "paper_exchange_fee_schedule_version":"v1",
                    "paper_exchange_fee_order_class":"taker",
                    "paper_exchange_fee_schedule_evidence":schedule_event
                }],
                "initial_entry_notional":100.0,
                "initial_risk_reference":initial_risk,
                "strategy_decision":{
                    "learning_profile_id":"fixture-profile-v1",
                    "learning_profile_version":1,
                    "strategy_parameters":strategy_parameters
                }
            },
            "exit_fill_evidence":{
                "fees_complete":true,
                "fills":[{
                    "fee_known":true,
                    "fee_amount":0.1002,
                    "timestamp_ms":exit_timestamp_ms,
                    "fee_currency":"USDT",
                    "paper_exchange_fee_amount":-0.1002,
                    "paper_exchange_fee_currency":"USDT",
                    "paper_exchange_fee_schedule_id":"fixture-fees",
                    "paper_exchange_fee_schedule_version":"v1",
                    "paper_exchange_fee_order_class":"taker",
                    "paper_exchange_fee_schedule_evidence":schedule_event
                }]
            },
            "independent_reconciliation":{
                "status":"reconciled",
                "source":"paper_exchange_execution_ledger",
                "evidence_epoch_id":"fixture-paper-ledger-epoch"
            },
            "pre_exit_price_path_evidence":{
                "active_path_epoch":epoch,
                "threshold_crossings":[]
            },
            "price_path_evidence":{
                "complete":true,
                "sample_count":post_exit_samples.len(),
                "maximum_observed_gap_ms":60_000,
                "sampling_interval_ms":60_000
            },
            "counterfactual_exit_fee_attribution":{
                "schema_version":1,
                "fee_schedules":[normalized_schedule],
                "exit_fee_schedule_ref":{
                    "timestamp_ms":exit_timestamp_ms,
                    "fee_schedule_id":"fixture-fees",
                    "fee_schedule_version":"v1",
                    "exit_order_class":"taker",
                    "applied_rate":0.001,
                    "fee_currency":"USDT",
                    "fee_currency_conversion":null
                },
                "quote_observations":[]
            }
        });

        let mut settings = position_with_samples(pre_exit_samples.clone(), true);
        let position = settings
            .strategy_positions
            .get_mut(symbol)
            .unwrap()
            .get_mut("live-momentum")
            .unwrap();
        position.trade_id = Some(trade_id.into());
        position.price_path_epoch = Some(epoch.into());
        position.entry_timestamp_ms = entry_timestamp_ms;
        position.average_entry_price = 100.0;
        position.quantity = 1.0;
        position.price_path_event_metrics_complete = true;
        position.price_path_event_sample_count = pre_exit_samples.len() as u64;
        let mut observation = context.clone();
        observation["pre_exit_price_path"] = serde_json::json!(pre_exit_samples);
        observation["pre_exit_price_path_evidence"]["complete"] = serde_json::json!(true);
        observation["pre_exit_price_path_evidence"]["total_sample_count"] =
            serde_json::json!(pre_exit_samples.len());
        observation["price_path"] = serde_json::json!(post_exit_samples);
        observation["completion_pending_durable"] = serde_json::json!(true);
        observation["path_restart_interrupted"] = serde_json::json!(false);
        observation["observe_at_ms"] = serde_json::json!(observed_at_ms);
        settings.post_exit_observations.push(observation);
        settings
            .post_exit_adaptation_history
            .push(serde_json::json!({
                "event_id":event_id,
                "observed_at_ms":observed_at_ms,
                "price_path_evidence":{
                    "complete":true,
                    "sample_count":post_exit_samples.len(),
                    "maximum_observed_gap_ms":60_000,
                    "sampling_interval_ms":60_000
                },
                "independent_reconciliation":context["independent_reconciliation"]
            }));
        append_snapshot(&connection, &settings);

        let pre_exit = read_trade_price_path_page(&path, trade_id, None, None, 10).unwrap();
        assert_eq!(pre_exit["history_complete"], true);
        assert_eq!(pre_exit["total_sample_count"], pre_exit_samples.len());
        assert_eq!(pre_exit["replay_eligibility"]["status"], "eligible");
        let post_exit = read_trade_price_path_post_exit_page(
            &path, trade_id, event_id, None, None, None, None, false, 100,
        )
        .unwrap();
        assert_eq!(post_exit["coverage"]["complete"], true);
        assert_eq!(post_exit["total_sample_count"], post_exit_samples.len());

        let candidate = learning::ProfitProtectionParameters {
            stop_loss_percent: 0.50,
            take_profit_percent: 0.80,
            activation_percent: 0.15,
            giveback_percent: 0.10,
            minimum_lock_percent: 0.05,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            breakeven_activation_percent: None,
        };
        let replay = replay_trade_price_path_what_if(
            &path,
            trade_id,
            "fixture-policy-candidate",
            "v1",
            candidate,
            None,
        )
        .unwrap();
        assert_eq!(
            replay["status"], "complete",
            "durable What-if replay must expose its fail-closed reason: {replay:#}"
        );
        assert_eq!(replay["learning_eligible"], false);
        assert_eq!(
            replay["durable_path_sample_count"],
            pre_exit_samples.len() + post_exit_samples.len()
        );
        assert_eq!(replay["pre_exit_sample_count"], pre_exit_samples.len());
        assert_eq!(replay["post_exit_sample_count"], post_exit_samples.len());
        assert_eq!(replay["candidate_exit"]["timestamp_ms"], exit_timestamp_ms);
        assert_eq!(replay["candidate_exit"]["reason"], "profit_protection");
        assert_eq!(
            replay["candidate_exit"]["quote_source_record_id"],
            "quote-4"
        );
        assert_eq!(
            replay["path_resolution"]["post_exit_maximum_observed_gap_ms"],
            60_000
        );

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
