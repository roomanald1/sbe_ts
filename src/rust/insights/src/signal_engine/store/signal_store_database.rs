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
        let (writer, receiver) = mpsc::channel(4096);
        let writer_memory = Arc::new(SignalWriterMemoryStats::default());
        tokio::task::spawn_blocking({
            let writer_memory = Arc::clone(&writer_memory);
            move || run_database_writer_with_stats(connection, receiver, writer_memory)
        });
        Ok(Self {
            path,
            writer,
            writer_memory,
            best_cache: Arc::new(Mutex::new(None)),
            calibration_records_cache: Arc::new(Mutex::new(None)),
            ui_snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
        })
    }

    fn open_database_at(path: &PathBuf) -> Result<Connection> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        // Remove the legacy trigger before any startup schema migration or
        // write. It references the compact checkpoint table that this startup
        // retires, and used to make later writes fail with `no such table`.
        connection.execute_batch("DROP TRIGGER IF EXISTS scout_compact_cleanup;")?;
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
        // Older releases also left the checkpoint table itself behind.
        connection.execute_batch("DROP TABLE IF EXISTS scout_compact_checkpoints;")?;
        retire_historical_quote_path_storage(&mut connection)?;
        Ok(connection)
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

    const READ_PAGE_ROWS: usize = 256;
    const READ_PAGE_BYTES: usize = 8 * 1024 * 1024;

    fn read_records_sync(
        path: &PathBuf,
        kind: i64,
        since: Option<u64>,
        limit: Option<usize>,
        skip_corrupt_rows: bool,
    ) -> Result<Vec<StoredSignalRecord>> {
        let connection = Self::open_database_path(path)?;
        let mut records = Vec::new();
        let mut cursor = None;
        let mut scanned = 0usize;
        loop {
            let page_limit = limit
                .map(|total| total.saturating_sub(scanned).min(Self::READ_PAGE_ROWS))
                .unwrap_or(Self::READ_PAGE_ROWS);
            if page_limit == 0 {
                break;
            }
            let page = Self::read_compressed_page(&connection, kind, since, cursor, page_limit)?;
            if page.is_empty() {
                break;
            }
            scanned += page.len();
            cursor = page.last().map(|(timestamp, id, _)| (*timestamp, *id));
            for (_, _, compressed) in page {
                match Self::decode_signal_record(kind, &compressed) {
                    Ok(record) => records.push(record),
                    Err(_) if skip_corrupt_rows => continue,
                    Err(error) => return Err(error),
                }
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
        let mut cursor = None;
        let mut scanned = 0usize;
        while scanned < limit {
            let page_limit = (limit - scanned).min(Self::READ_PAGE_ROWS);
            let page = Self::read_compressed_page(&connection, kind, None, cursor, page_limit)?;
            if page.is_empty() {
                break;
            }
            scanned += page.len();
            cursor = page.last().map(|(timestamp, id, _)| (*timestamp, *id));
            // Drop each page's SQLite statement before CPU-bound decoding. This
            // bounds compressed payload retention and avoids a long WAL snapshot.
            for (_, _, compressed) in page {
                match Self::decode_signal_record(kind, &compressed) {
                    Ok(record) => records.push(record),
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

    fn read_compressed_page(
        connection: &Connection,
        kind: i64,
        since: Option<u64>,
        cursor: Option<(i64, i64)>,
        row_limit: usize,
    ) -> Result<Vec<(i64, i64, Vec<u8>)>> {
        let mut sql = String::from(
            "SELECT timestamp, id, payload FROM signal_records WHERE kind = ?",
        );
        let mut values = vec![rusqlite::types::Value::Integer(kind)];
        if let Some(timestamp) = since {
            sql.push_str(" AND timestamp >= ?");
            values.push(rusqlite::types::Value::Integer(
                timestamp.min(i64::MAX as u64) as i64,
            ));
        }
        if let Some((timestamp, id)) = cursor {
            sql.push_str(" AND (timestamp < ? OR (timestamp = ? AND id < ?))");
            values.extend([
                rusqlite::types::Value::Integer(timestamp),
                rusqlite::types::Value::Integer(timestamp),
                rusqlite::types::Value::Integer(id),
            ]);
        }
        sql.push_str(" ORDER BY timestamp DESC, id DESC LIMIT ?");
        values.push(rusqlite::types::Value::Integer(row_limit as i64));
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))?;
        let mut page = Vec::with_capacity(row_limit.min(Self::READ_PAGE_ROWS));
        let mut bytes = 0usize;
        while let Some(row) = rows.next()? {
            let timestamp = row.get(0)?;
            let id = row.get(1)?;
            let payload: Vec<u8> = row.get(2)?;
            bytes = bytes.saturating_add(payload.len());
            page.push((timestamp, id, payload));
            if page.len() >= Self::READ_PAGE_ROWS || bytes >= Self::READ_PAGE_BYTES {
                break;
            }
        }
        Ok(page)
    }

    fn decode_signal_record(kind: i64, compressed: &[u8]) -> Result<StoredSignalRecord> {
        let mut decoder = MultiGzDecoder::new(compressed);
        let mut payload = Vec::new();
        decoder
            .read_to_end(&mut payload)
            .map_err(anyhow::Error::from)
            .and_then(|_| deserialize_record(kind, &payload))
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
        self.writer_memory.record_calibration_cache(&records);
        *cache = Some((Instant::now(), Arc::clone(&records)));
        Ok(records)
    }
}

/// One-time startup migration for the retired Scout counterfactual path store.
/// Only kind 6 was path-specific; signal snapshots, outcomes, evaluations,
/// book snapshots, research features and external-market records are retained.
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

#[cfg(test)]
mod archive_reader_tests {
    use super::*;

    #[test]
    fn historical_record_reads_page_compressed_rows_and_preserve_corruption_policy() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-record-pages-{unique}.sqlite"));
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE signal_records (id INTEGER PRIMARY KEY, timestamp INTEGER NOT NULL, kind INTEGER NOT NULL, payload BLOB NOT NULL);",
            )
            .unwrap();
        for timestamp in 0..600i64 {
            connection
                .execute(
                    "INSERT INTO signal_records(timestamp, kind, payload) VALUES (?1, 4, X'01020304')",
                    [timestamp],
                )
                .unwrap();
        }
        drop(connection);

        assert!(SignalStore::read_recent_records_sync(&path, 4, 600, true)
            .unwrap()
            .is_empty());
        assert!(SignalStore::read_records_sync(&path, 4, Some(100), Some(300), true)
            .unwrap()
            .is_empty());
        assert!(SignalStore::read_recent_records_sync(&path, 4, 600, false).is_err());
        assert!(SignalStore::read_records_sync(&path, 4, None, Some(300), false).is_err());
        let _ = std::fs::remove_file(&path);
    }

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
    fn startup_removes_legacy_scout_cleanup_trigger_before_dropping_checkpoint_table() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-scout-cleanup-{unique}.sqlite"));
        let legacy = Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE signal_records (id INTEGER PRIMARY KEY, timestamp INTEGER NOT NULL, kind INTEGER NOT NULL, payload BLOB NOT NULL);
                 CREATE TABLE scout_path_registrations (decision_id TEXT PRIMARY KEY);
                 CREATE TABLE scout_compact_checkpoints (decision_id TEXT PRIMARY KEY);
                 CREATE TRIGGER scout_compact_cleanup AFTER DELETE ON scout_path_registrations
                   BEGIN DELETE FROM scout_compact_checkpoints WHERE decision_id=OLD.decision_id; END;
                 INSERT INTO scout_path_registrations VALUES ('legacy');
                 INSERT INTO scout_compact_checkpoints VALUES ('legacy');
                 INSERT INTO signal_records(timestamp,kind,payload) VALUES (1,0,x'01');",
            )
            .unwrap();
        drop(legacy);

        let connection = SignalStore::open_database_at(&path).unwrap();
        let trigger_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='scout_compact_cleanup')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let checkpoint_table_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='scout_compact_checkpoints')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!trigger_exists);
        assert!(!checkpoint_table_exists);
        // The actual legacy trigger was attached to the table retired by the
        // path migration, so prove normal post-migration writes still succeed.
        connection
            .execute(
                "INSERT INTO signal_records(timestamp,kind,payload) VALUES (2,0,x'02')",
                [],
            )
            .unwrap();
        drop(connection);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dashboard_calibration_cache_has_a_small_retention_bound() {
        assert_eq!(super::CALIBRATION_SNAPSHOT_LIMIT, 1_000);
        assert_eq!(super::CALIBRATION_OUTCOME_LIMIT, 5_000);
    }

}
