impl SignalStore {
    pub fn from_environment() -> Result<Self> {
        let path = std::env::var_os("SIGNALS_DB_FILE")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("SIGNALS_FILE")
                    .map(|path| PathBuf::from(path).with_extension("sqlite"))
            })
            .unwrap_or(std::env::current_dir()?.join("signals.sqlite"));
        let connection = Self::open_database_at(&path)?;
        tokio::spawn(crate::signal_archive::run_daily_materialization(path.clone()));
        let (writer, receiver) = mpsc::channel(4096);
        tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));
        let audit_path = audit_database_path(&path);
        let audit_connection = Self::open_audit_database_at(&audit_path)?;
        migrate_legacy_audit_tables(&path, &audit_path)?;
        let (audit_writer, audit_receiver) = mpsc::channel(4096);
        tokio::task::spawn_blocking(move || run_database_writer(audit_connection, audit_receiver));
        let audit_writer = Arc::new(audit_writer);
        let daily_retention_writer = Arc::downgrade(&audit_writer);
        tokio::spawn(async move {
            loop {
                let Some(writer) = daily_retention_writer.upgrade() else {
                    break;
                };
                let (ack, result) = oneshot::channel();
                if writer
                    .send(WriteRequest {
                        operation: WriteOperation::AuditDailyRetention,
                        ack,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
                if let Err(error) = result.await.unwrap_or_else(|_| {
                    Err("audit retention writer dropped acknowledgement".to_owned())
                }) {
                    eprintln!("Insights audit retention failed: {error}");
                }
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .min(i64::MAX as u128) as i64;
                let day_ms = 86_400_000_i64;
                let next_midnight = (now.div_euclid(day_ms) + 1) * day_ms;
                tokio::time::sleep(Duration::from_millis(
                    next_midnight.saturating_sub(now).max(1) as u64,
                ))
                .await;
            }
        });
        let audit_maintenance_writer = Arc::downgrade(&audit_writer);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            let mut maintenance_ticks = 0_u64;
            loop {
                interval.tick().await;
                let Some(audit_maintenance_writer) = audit_maintenance_writer.upgrade() else {
                    break;
                };
                let mut operations = vec![WriteOperation::StrategyRejectionRetention];
                if maintenance_ticks % 2 == 1 {
                    operations.push(WriteOperation::AuditMaintenance);
                }
                maintenance_ticks = maintenance_ticks.wrapping_add(1);
                for operation in operations {
                    let (ack, result) = oneshot::channel();
                    if audit_maintenance_writer
                        .send(WriteRequest { operation, ack })
                        .await
                        .is_err()
                    {
                        return;
                    }
                    match result.await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => eprintln!("Insights audit maintenance failed: {error}"),
                        Err(_) => return,
                    }
                }
            }
        });
        Ok(Self {
            path,
            audit_path,
            writer,
            audit_writer,
            best_cache: Arc::new(Mutex::new(None)),
            execution_quality_cache: Arc::new(Mutex::new(None)),
            decision_quality_cache: Arc::new(Mutex::new(None)),
            calibration_records_cache: Arc::new(Mutex::new(None)),
            historical_audit_reads: Arc::new(HistoricalAuditReadControl::default()),
            ui_snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
        })
    }

    fn open_database_at(path: &PathBuf) -> Result<Connection> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA wal_autocheckpoint=1000; CREATE TABLE IF NOT EXISTS signal_records (id INTEGER PRIMARY KEY, timestamp INTEGER NOT NULL, kind INTEGER NOT NULL, payload BLOB NOT NULL); CREATE INDEX IF NOT EXISTS signal_records_timestamp ON signal_records(timestamp); CREATE INDEX IF NOT EXISTS signal_records_kind_timestamp ON signal_records(kind, timestamp); CREATE TABLE IF NOT EXISTS structure_identity_checkpoint (symbol TEXT PRIMARY KEY, version INTEGER NOT NULL, payload BLOB NOT NULL, updated_at_ms INTEGER NOT NULL);")?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS structure_model_checkpoint (
               symbol TEXT PRIMARY KEY,
               version INTEGER NOT NULL,
               closed_bar_epoch INTEGER NOT NULL,
               closed_bar_cursor INTEGER NOT NULL,
               close_time_ms INTEGER NOT NULL,
               sha256 TEXT NOT NULL,
               model_bytes BLOB NOT NULL,
               updated_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS structure_closed_candle_tail (
               symbol TEXT NOT NULL,
               closed_bar_epoch INTEGER NOT NULL,
               closed_bar_cursor INTEGER NOT NULL,
               candle_bytes BLOB NOT NULL,
               PRIMARY KEY(symbol, closed_bar_epoch, closed_bar_cursor)
             );
             CREATE INDEX IF NOT EXISTS structure_closed_candle_tail_order
               ON structure_closed_candle_tail(symbol, closed_bar_epoch, closed_bar_cursor);",
        )?;
        crate::signal_archive::initialize_schema(&connection)?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS scout_compact_checkpoints (decision_id TEXT PRIMARY KEY, saved_at INTEGER NOT NULL, payload TEXT NOT NULL);")?;
        Ok(connection)
    }

    fn open_audit_database_at(path: &PathBuf) -> Result<Connection> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(30))?;
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=1000; CREATE TABLE IF NOT EXISTS auto_trader_audit (decision_id TEXT NOT NULL, stage TEXT NOT NULL, timestamp INTEGER NOT NULL, symbol TEXT, payload BLOB NOT NULL, PRIMARY KEY(decision_id, stage)); CREATE INDEX IF NOT EXISTS auto_trader_audit_timestamp ON auto_trader_audit(timestamp); CREATE INDEX IF NOT EXISTS auto_trader_audit_stage_timestamp ON auto_trader_audit(stage, timestamp DESC); CREATE TABLE IF NOT EXISTS auto_trader_audit_daily_summary (day_start_ms INTEGER NOT NULL, stage TEXT NOT NULL, symbol TEXT NOT NULL, record_count INTEGER NOT NULL, PRIMARY KEY(day_start_ms, stage, symbol)); CREATE TABLE IF NOT EXISTS insights_migrations (migration TEXT PRIMARY KEY, completed_at_ms INTEGER NOT NULL);")?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS auto_trader_funnel_minute_summary (
               minute_start_ms INTEGER NOT NULL,
               stage_family TEXT NOT NULL,
               symbol TEXT NOT NULL,
               symbol_available INTEGER NOT NULL,
               strategy TEXT NOT NULL,
               strategy_available INTEGER NOT NULL,
               reason_code TEXT NOT NULL,
               record_count INTEGER NOT NULL,
               detail_available_count INTEGER NOT NULL,
               detail_unavailable_count INTEGER NOT NULL,
               detail_truncated_count INTEGER NOT NULL,
               opportunity_identity_available_count INTEGER NOT NULL DEFAULT 0,
               PRIMARY KEY(minute_start_ms, stage_family, symbol_available, symbol,
                           strategy_available, strategy, reason_code)
             );
             CREATE INDEX IF NOT EXISTS auto_trader_funnel_summary_minute
               ON auto_trader_funnel_minute_summary(minute_start_ms, stage_family);
             CREATE TABLE IF NOT EXISTS auto_trader_funnel_event_detail (
               decision_id TEXT NOT NULL,
               source_stage TEXT NOT NULL,
               timestamp_ms INTEGER NOT NULL,
               minute_start_ms INTEGER NOT NULL,
               stage_family TEXT NOT NULL,
               symbol TEXT NOT NULL,
               symbol_available INTEGER NOT NULL,
               strategy TEXT NOT NULL,
               strategy_available INTEGER NOT NULL,
               reason_code TEXT NOT NULL,
               detail_json TEXT NOT NULL,
               detail_truncated INTEGER NOT NULL,
               opportunity_id TEXT,
               opportunity_identity_version INTEGER,
               PRIMARY KEY(decision_id, source_stage)
             );
             CREATE INDEX IF NOT EXISTS auto_trader_funnel_detail_time
               ON auto_trader_funnel_event_detail(timestamp_ms DESC, decision_id DESC, source_stage DESC);
             CREATE INDEX IF NOT EXISTS auto_trader_funnel_detail_group
               ON auto_trader_funnel_event_detail(stage_family, timestamp_ms DESC,
                                                  symbol_available, symbol,
                                                  strategy_available, strategy, reason_code);
             CREATE TABLE IF NOT EXISTS auto_trader_funnel_opportunity_minute (
               minute_start_ms INTEGER NOT NULL,
               stage_family TEXT NOT NULL,
               symbol TEXT NOT NULL,
               symbol_available INTEGER NOT NULL,
               strategy TEXT NOT NULL,
               strategy_available INTEGER NOT NULL,
               reason_code TEXT NOT NULL,
               opportunity_id TEXT NOT NULL,
               opportunity_identity_version INTEGER NOT NULL,
               source_event_count INTEGER NOT NULL,
               PRIMARY KEY(minute_start_ms, stage_family, symbol_available, symbol,
                           strategy_available, strategy, reason_code,
                           opportunity_id, opportunity_identity_version)
             );
             CREATE INDEX IF NOT EXISTS auto_trader_funnel_opportunity_minute_group
               ON auto_trader_funnel_opportunity_minute(
                 minute_start_ms, stage_family, symbol_available, symbol,
                 strategy_available, strategy, reason_code, opportunity_id
               );
             CREATE TABLE IF NOT EXISTS auto_trader_funnel_metadata (
               id INTEGER PRIMARY KEY CHECK(id = 1),
               complete_from_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS auto_trader_funnel_opportunity_metadata (
               id INTEGER PRIMARY KEY CHECK(id = 1),
               complete_from_ms INTEGER NOT NULL
             );",
        )?;
        ensure_audit_database_column(
            &connection,
            "auto_trader_funnel_minute_summary",
            "opportunity_identity_available_count",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        ensure_audit_database_column(
            &connection,
            "auto_trader_funnel_event_detail",
            "opportunity_id",
            "TEXT",
        )?;
        ensure_audit_database_column(
            &connection,
            "auto_trader_funnel_event_detail",
            "opportunity_identity_version",
            "INTEGER",
        )?;
        let initialized_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        let latest_existing_audit_ms: Option<i64> =
            connection.query_row("SELECT MAX(timestamp) FROM auto_trader_audit", [], |row| {
                row.get(0)
            })?;
        let complete_from_ms = latest_existing_audit_ms
            .map(|timestamp| autotrader_funnel_ceiling_minute(timestamp.saturating_add(1)))
            .unwrap_or_default()
            .max(autotrader_funnel_ceiling_minute(initialized_at_ms));
        connection.execute(
            "INSERT OR IGNORE INTO auto_trader_funnel_metadata(id, complete_from_ms) VALUES (1, ?1)",
            [complete_from_ms],
        )?;
        connection.execute(
            "INSERT OR IGNORE INTO auto_trader_funnel_opportunity_metadata(id, complete_from_ms) VALUES (1, ?1)",
            [complete_from_ms],
        )?;
        let transaction = connection.unchecked_transaction()?;
        let rejection_cutoff_ms = initialized_at_ms.saturating_sub(
            i64::try_from(STRATEGY_REJECTION_AUDIT_RETENTION_MS).unwrap_or(i64::MAX),
        );
        transaction.execute(
            "DELETE FROM auto_trader_audit WHERE stage = 'strategy_rejection' AND timestamp < ?1",
            [rejection_cutoff_ms],
        )?;
        prune_auto_trader_funnel_storage(&transaction, initialized_at_ms)?;
        transaction.commit()?;
        Ok(connection)
    }

    async fn send_audit_write(&self, operation: WriteOperation) -> Result<()> {
        let event_count = match &operation {
            WriteOperation::AuditBatch(records) => Some(records.len()),
            WriteOperation::Audit { .. } => Some(1),
            _ => None,
        };
        let started = Instant::now();
        let (ack, result) = oneshot::channel();
        self.audit_writer
            .send(WriteRequest { operation, ack })
            .await
            .map_err(|_| anyhow::anyhow!("audit database writer stopped"))?;
        if let Some(events) = event_count {
            self.historical_audit_reads.audit_batch_enqueued(events);
        }
        let result = result
            .await
            .map_err(|_| anyhow::anyhow!("audit database writer dropped acknowledgement"))?
            .map_err(|error| anyhow::anyhow!(error));
        if let Some(events) = event_count {
            self.historical_audit_reads.audit_batch_acknowledged(
                events,
                started.elapsed(),
                result.is_ok(),
            );
        }
        result
    }

    fn open_database_path(path: &PathBuf) -> Result<Connection> {
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch("PRAGMA synchronous=NORMAL;")?;
        Ok(connection)
    }

    async fn read_records(
        &self,
        kind: i64,
        since: Option<u64>,
        limit: Option<usize>,
    ) -> Result<Vec<StoredSignalRecord>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            Self::read_records_sync(&path, kind, since, limit, false)
        })
        .await
        .map_err(|error| anyhow::anyhow!("signal read task failed: {error}"))?
    }

    async fn read_records_with_corrupt_rows(
        &self,
        kind: i64,
        since: Option<u64>,
        limit: Option<usize>,
        skip_corrupt_rows: bool,
    ) -> Result<Vec<StoredSignalRecord>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            Self::read_records_sync(&path, kind, since, limit, skip_corrupt_rows)
        })
        .await
        .map_err(|error| anyhow::anyhow!("signal read task failed: {error}"))?
    }

    fn read_records_sync(
        path: &PathBuf,
        kind: i64,
        since: Option<u64>,
        limit: Option<usize>,
        skip_corrupt_rows: bool,
    ) -> Result<Vec<StoredSignalRecord>> {
        let connection = Self::open_database_path(path)?;
        let mut sql = String::from("SELECT payload FROM signal_records WHERE kind = ?");
        let mut values = vec![rusqlite::types::Value::Integer(kind)];
        if let Some(timestamp) = since {
            sql.push_str(" AND timestamp >= ?");
            values.push(rusqlite::types::Value::Integer(
                timestamp.min(i64::MAX as u64) as i64,
            ));
        }
        sql.push_str(" ORDER BY timestamp DESC, id DESC");
        if let Some(limit) = limit {
            sql.push_str(" LIMIT ?");
            values.push(rusqlite::types::Value::Integer(
                limit.min(i64::MAX as usize) as i64,
            ));
        }
        let compressed_records = {
            let mut statement = connection.prepare(&sql)?;
            let rows = statement.query_map(rusqlite::params_from_iter(values.iter()), |row| {
                row.get::<_, Vec<u8>>(0)
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut records = Vec::new();
        for compressed in compressed_records {
            let mut decoder = MultiGzDecoder::new(compressed.as_slice());
            let mut payload = Vec::new();
            let decoded = decoder
                .read_to_end(&mut payload)
                .map_err(anyhow::Error::from)
                .and_then(|_| deserialize_record(kind, &payload));
            match decoded {
                Ok(record) => records.push(record),
                Err(_) if skip_corrupt_rows => continue,
                Err(error) => return Err(error),
            }
        }
        if (0..=5).contains(&kind) && limit.is_none_or(|limit| records.len() < limit) {
            let since_day = since.map(|timestamp| (timestamp / 86_400_000) as i64 * 86_400_000);
            let archive_ids = {
                let mut statement = connection.prepare(
                    "SELECT rowid FROM signal_daily_summary WHERE kind = ?1 AND training_payload IS NOT NULL AND (?2 IS NULL OR day_start_ms >= ?2) ORDER BY day_start_ms DESC",
                )?;
                let rows =
                    statement.query_map(params![kind, since_day], |row| row.get::<_, i64>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for archive_id in archive_ids {
                if limit.is_some_and(|limit| records.len() >= limit) {
                    break;
                }
                let compressed: Vec<u8> = connection.query_row(
                    "SELECT training_payload FROM signal_daily_summary WHERE rowid = ?1 AND kind = ?2 AND training_payload IS NOT NULL",
                    params![archive_id, kind],
                    |row| row.get(0),
                )?;
                let remaining = limit.map_or(usize::MAX, |limit| limit - records.len());
                let mut archived = match read_archive_tail(&compressed, remaining) {
                    Ok(archived) => archived,
                    Err(_) if skip_corrupt_rows => continue,
                    Err(error) => return Err(error),
                };
                if let Some(timestamp) = since {
                    archived.retain(|record| record_timestamp(record) >= timestamp);
                }
                records.append(&mut archived);
            }
        }
        drop(connection);
        records.sort_by_key(record_timestamp);
        if let Some(limit) = limit {
            let start = records.len().saturating_sub(limit);
            records.drain(..start);
        }
        Ok(records)
    }

    async fn read_recent_records(
        &self,
        kind: i64,
        limit: usize,
    ) -> Result<Vec<StoredSignalRecord>> {
        self.read_recent_records_with_corrupt_rows(kind, limit, false)
            .await
    }

    async fn read_recent_records_with_corrupt_rows(
        &self,
        kind: i64,
        limit: usize,
        skip_corrupt_rows: bool,
    ) -> Result<Vec<StoredSignalRecord>> {
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            Self::read_recent_records_sync(&path, kind, limit, skip_corrupt_rows)
        })
        .await
        .map_err(|error| anyhow::anyhow!("recent signal read task failed: {error}"))?
    }

    fn read_recent_records_sync(
        path: &PathBuf,
        kind: i64,
        limit: usize,
        skip_corrupt_rows: bool,
    ) -> Result<Vec<StoredSignalRecord>> {
        let connection = Self::open_database_path(path)?;
        let mut records = Vec::new();
        let compressed_records = {
            let mut statement = connection.prepare(
                "SELECT payload FROM signal_records WHERE kind = ?1 ORDER BY timestamp DESC, id DESC LIMIT ?2",
            )?;
            let rows = statement
                .query_map(params![kind, limit.min(i64::MAX as usize) as i64], |row| {
                    row.get::<_, Vec<u8>>(0)
                })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        // End the SQLite read transaction before decompressing/deserializing.
        // Large requests (up to 100k research records) otherwise pin a WAL
        // snapshot for the full CPU-bound decode loop and can stall checkpoints.
        for compressed in compressed_records {
            let mut payload = Vec::new();
            let decoded = MultiGzDecoder::new(compressed.as_slice())
                .read_to_end(&mut payload)
                .map_err(anyhow::Error::from)
                .and_then(|_| deserialize_record(kind, &payload));
            match decoded {
                Ok(record) => records.push(record),
                Err(_) if skip_corrupt_rows => continue,
                Err(error) => return Err(error),
            }
        }
        if records.len() < limit && (0..=5).contains(&kind) {
            let archive_ids = {
                let mut statement = connection.prepare(
                    "SELECT rowid FROM signal_daily_summary WHERE kind = ?1 AND training_payload IS NOT NULL ORDER BY day_start_ms DESC",
                )?;
                let rows = statement.query_map([kind], |row| row.get::<_, i64>(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for archive_id in archive_ids {
                if records.len() >= limit {
                    break;
                }
                let compressed = connection.query_row(
                    "SELECT training_payload FROM signal_daily_summary WHERE rowid = ?1 AND kind = ?2 AND training_payload IS NOT NULL",
                    params![archive_id, kind],
                    |row| row.get::<_, Vec<u8>>(0),
                )?;
                let remaining = limit - records.len();
                let decoded = read_archive_tail(&compressed, remaining);
                match decoded {
                    Ok(mut archived) => records.append(&mut archived),
                    Err(_) if skip_corrupt_rows => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        drop(connection);
        records.sort_by_key(record_timestamp);
        let start = records.len().saturating_sub(limit);
        records.drain(..start);
        Ok(records)
    }

    async fn read_calibration_records(&self) -> Result<Arc<Vec<StoredSignalRecord>>> {
        // Best, recent, and performance views use overlapping records. Share
        // one bounded dashboard-only window across their independently
        // refreshed caches; live signal generation never reads this cache.
        let mut cache = self.calibration_records_cache.lock().await;
        if let Some((created, records)) = cache.as_ref() {
            if created.elapsed() < Duration::from_secs(15) {
                return Ok(Arc::clone(records));
            }
        }
        let mut records = self
            .read_recent_records(0, CALIBRATION_SNAPSHOT_LIMIT)
            .await?;
        records.extend(
            self.read_recent_records(1, CALIBRATION_OUTCOME_LIMIT)
                .await?,
        );
        records.sort_by_key(record_timestamp);
        let records = Arc::new(records);
        *cache = Some((Instant::now(), Arc::clone(&records)));
        Ok(records)
    }
}

/// One-time, explicitly invoked offline cleanup for retired historical
/// quote-path storage. Store startup never executes this migration; callers
/// and tests must provide an isolated, reviewed database connection.
#[allow(dead_code)] // Kept as an offline migration; production startup must not invoke it.
#[cfg(test)]
fn retire_historical_quote_path_storage(connection: &mut Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS insights_schema_migrations (
           migration TEXT PRIMARY KEY,
           completed_at_ms INTEGER NOT NULL
         );",
    )?;
    let transaction = connection.transaction()?;
    let applied: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM insights_schema_migrations WHERE migration='retire_historical_quote_paths_v1')",
        [],
        |row| row.get(0),
    )?;
    if !applied {
        // Kind 6 was exclusively the retired counterfactual quote-path record.
        // Keep all signal snapshots, outcomes, evaluations, book snapshots,
        // research features and external-market records (kinds 0 through 5).
        transaction.execute("DELETE FROM signal_records WHERE kind=6", [])?;
        transaction.execute_batch(
            "DROP INDEX IF EXISTS scout_path_registrations_symbol;
             DROP INDEX IF EXISTS scout_path_samples_order;
             DROP TABLE IF EXISTS scout_path_samples;
             DROP TABLE IF EXISTS scout_path_registrations;",
        )?;
        transaction.execute(
            "INSERT INTO insights_schema_migrations(migration,completed_at_ms) VALUES ('retire_historical_quote_paths_v1', 0)",
            [],
        )?;
    }
    transaction.commit()?;
    Ok(())
}

fn audit_database_path(signal_path: &PathBuf) -> PathBuf {
    signal_path.with_file_name("auto_trader_audit.sqlite")
}

fn migrate_legacy_audit_tables(signal_path: &PathBuf, audit_path: &PathBuf) -> Result<()> {
    let legacy = Connection::open(signal_path)?;
    legacy.busy_timeout(Duration::from_secs(30))?;
    let has_audit: bool = legacy.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit')",
        [],
        |row| row.get(0),
    )?;
    if !has_audit {
        return Ok(());
    }
    let has_summary: bool = legacy.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='auto_trader_audit_daily_summary')",
        [],
        |row| row.get(0),
    )?;
    let audit = Connection::open(audit_path)?;
    audit.busy_timeout(Duration::from_secs(30))?;
    audit.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS auto_trader_audit (decision_id TEXT NOT NULL, stage TEXT NOT NULL, timestamp INTEGER NOT NULL, symbol TEXT, payload BLOB NOT NULL, PRIMARY KEY(decision_id, stage)); CREATE INDEX IF NOT EXISTS auto_trader_audit_timestamp ON auto_trader_audit(timestamp); CREATE INDEX IF NOT EXISTS auto_trader_audit_stage_timestamp ON auto_trader_audit(stage, timestamp DESC); CREATE TABLE IF NOT EXISTS auto_trader_audit_daily_summary (day_start_ms INTEGER NOT NULL, stage TEXT NOT NULL, symbol TEXT NOT NULL, record_count INTEGER NOT NULL, PRIMARY KEY(day_start_ms, stage, symbol)); CREATE TABLE IF NOT EXISTS insights_migrations (migration TEXT PRIMARY KEY, completed_at_ms INTEGER NOT NULL);")?;
    let migration_complete: bool = audit.query_row(
        "SELECT EXISTS(SELECT 1 FROM insights_migrations WHERE migration = 'split_auto_trader_audit_v1')",
        [],
        |row| row.get(0),
    )?;
    if migration_complete {
        return Ok(());
    }
    let already_populated: bool = audit.query_row(
        "SELECT EXISTS(SELECT 1 FROM auto_trader_audit LIMIT 1) OR EXISTS(SELECT 1 FROM auto_trader_audit_daily_summary LIMIT 1)",
        [],
        |row| row.get(0),
    )?;
    if already_populated {
        audit.execute(
            "INSERT OR IGNORE INTO insights_migrations(migration, completed_at_ms) VALUES ('split_auto_trader_audit_v1', ?1)",
            [std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis().min(i64::MAX as u128) as i64],
        )?;
        return Ok(());
    }
    audit.execute(
        "ATTACH DATABASE ?1 AS legacy",
        [signal_path.to_string_lossy().as_ref()],
    )?;
    let transaction = audit.unchecked_transaction()?;
    transaction.execute_batch("INSERT OR IGNORE INTO main.auto_trader_audit(rowid, decision_id, stage, timestamp, symbol, payload) SELECT rowid, decision_id, stage, timestamp, symbol, payload FROM legacy.auto_trader_audit;")?;
    if has_summary {
        transaction.execute_batch("INSERT OR IGNORE INTO main.auto_trader_audit_daily_summary SELECT * FROM legacy.auto_trader_audit_daily_summary;")?;
    }
    transaction.execute(
        "INSERT OR IGNORE INTO insights_migrations(migration, completed_at_ms) VALUES ('split_auto_trader_audit_v1', ?1)",
        [std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis().min(i64::MAX as u128) as i64],
    )?;
    transaction.commit()?;
    audit.execute("DETACH DATABASE legacy", [])?;
    advance_auto_trader_funnel_complete_from(&audit)?;
    advance_auto_trader_funnel_opportunity_complete_from(&audit)?;
    Ok(())
}

fn advance_auto_trader_funnel_complete_from(connection: &Connection) -> Result<()> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    let latest_audit_ms: Option<i64> =
        connection.query_row("SELECT MAX(timestamp) FROM auto_trader_audit", [], |row| {
            row.get(0)
        })?;
    let latest_complete_ms = latest_audit_ms
        .map(|timestamp| autotrader_funnel_ceiling_minute(timestamp.saturating_add(1)))
        .unwrap_or_default();
    connection.execute(
        "UPDATE auto_trader_funnel_metadata SET complete_from_ms = MAX(complete_from_ms, ?1) WHERE id = 1",
        [latest_complete_ms.max(autotrader_funnel_ceiling_minute(now_ms))],
    )?;
    Ok(())
}

fn advance_auto_trader_funnel_opportunity_complete_from(connection: &Connection) -> Result<()> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    let latest_audit_ms: Option<i64> =
        connection.query_row("SELECT MAX(timestamp) FROM auto_trader_audit", [], |row| {
            row.get(0)
        })?;
    let latest_complete_ms = latest_audit_ms
        .map(|timestamp| autotrader_funnel_ceiling_minute(timestamp.saturating_add(1)))
        .unwrap_or_default();
    connection.execute(
        "UPDATE auto_trader_funnel_opportunity_metadata SET complete_from_ms = MAX(complete_from_ms, ?1) WHERE id = 1",
        [latest_complete_ms.max(autotrader_funnel_ceiling_minute(now_ms))],
    )?;
    Ok(())
}

fn ensure_audit_database_column(
    connection: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<()> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !columns.iter().any(|existing| existing == column) {
        connection.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))?;
    }
    Ok(())
}

/// Read only the newest `limit` records from a daily archive. Archives are
/// serialized as a bincode Vec in timestamp order; decoding one record at a
/// time avoids materializing both the full decompressed archive and its full
/// decoded Vec when a caller only needs a recent window.
fn read_archive_tail(compressed: &[u8], limit: usize) -> Result<Vec<StoredSignalRecord>> {
    use std::collections::VecDeque;

    use bincode::Options;

    let decoder = MultiGzDecoder::new(compressed);
    let mut records = bincode::Deserializer::with_reader(
        decoder,
        bincode::DefaultOptions::new().with_fixint_encoding(),
    );
    let count: u64 = serde::Deserialize::deserialize(&mut records)?;
    let mut tail = VecDeque::with_capacity(limit.min(count as usize));
    for _ in 0..count {
        let mut record = StoredSignalRecord::deserialize(&mut records)?;
        if matches!(&record, StoredSignalRecord::Evaluation(_)) {
            strip_legacy_evaluation_extrema(&mut record);
        }
        if limit == 0 {
            continue;
        }
        if tail.len() == limit {
            tail.pop_front();
        }
        tail.push_back(record);
    }
    Ok(tail.into_iter().collect())
}

#[cfg(test)]
mod archive_reader_tests {
    use super::*;

    #[test]
    fn historical_path_migration_drops_only_path_storage_and_kind_six_records() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-retired-paths-{unique}.sqlite"));
        let legacy = Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE signal_records (id INTEGER PRIMARY KEY, timestamp INTEGER NOT NULL, kind INTEGER NOT NULL, payload BLOB NOT NULL);
                 CREATE TABLE scout_path_registrations (decision_id TEXT PRIMARY KEY);
                 CREATE TABLE scout_path_samples (decision_id TEXT NOT NULL, payload BLOB NOT NULL);",
            )
            .unwrap();
        for kind in 0..=6 {
            legacy
                .execute(
                    "INSERT INTO signal_records(timestamp,kind,payload) VALUES (?1,?2,?3)",
                    params![kind as i64, kind, vec![kind as u8]],
                )
                .unwrap();
        }
        drop(legacy);

        let mut connection = SignalStore::open_database_at(&path).unwrap();
        retire_historical_quote_path_storage(&mut connection).unwrap();
        let remaining_kinds = connection
            .prepare("SELECT kind FROM signal_records ORDER BY kind")
            .unwrap()
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(remaining_kinds, (0..=5).collect::<Vec<_>>());
        for table in ["scout_path_registrations", "scout_path_samples"] {
            let exists: bool = connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!exists, "obsolete path table {table} remains");
        }
        let migration_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM insights_schema_migrations WHERE migration='retire_historical_quote_paths_v1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(migration_count, 1);
        retire_historical_quote_path_storage(&mut connection).unwrap();
        let kinds_after_retry: i64 = connection
            .query_row("SELECT COUNT(*) FROM signal_records", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kinds_after_retry, 6);
        drop(connection);
        let _reopened = SignalStore::open_database_at(&path).unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dashboard_calibration_cache_has_a_small_retention_bound() {
        assert_eq!(super::CALIBRATION_SNAPSHOT_LIMIT, 1_000);
        assert_eq!(super::CALIBRATION_OUTCOME_LIMIT, 5_000);
    }

    #[test]
    fn archive_reader_keeps_only_the_newest_records() {
        let records = (0..20)
            .map(|timestamp| {
                StoredSignalRecord::ExternalMarket(ExternalMarketFeatures {
                    underlying: "BTC".to_owned(),
                    timestamp,
                    swap_instrument: "BTC-USDT-SWAP".to_owned(),
                    funding_rate: None,
                    next_funding_rate: None,
                    open_interest_contracts: None,
                    open_interest_currency: None,
                    open_interest_change_percent: None,
                    mark_price: None,
                    index_price: None,
                    perp_basis_bps: None,
                    options_atm_iv: None,
                    options_25d_skew: None,
                    options_expiry_timestamp: None,
                })
            })
            .collect::<Vec<_>>();
        let serialized = bincode::serialize(&records).unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&serialized).unwrap();
        let compressed = encoder.finish().unwrap();

        let tail = read_archive_tail(&compressed, 4).unwrap();
        let timestamps = tail
            .iter()
            .map(|record| match record {
                StoredSignalRecord::ExternalMarket(features) => features.timestamp,
                _ => unreachable!(),
            })
            .collect::<Vec<_>>();
        assert_eq!(timestamps, [16, 17, 18, 19]);
    }
}
