const SNAPSHOT_HISTORY_MAX_PAGE: usize = 512;
const SNAPSHOT_HISTORY_MAX_SCAN: usize = 4_096;
const SNAPSHOT_HISTORY_MAX_COMPRESSED_BYTES: usize = 8 * 1024 * 1024;
const SNAPSHOT_HISTORY_MAX_RECORD_BYTES: usize = 128 * 1024;
const SNAPSHOT_HISTORY_MAX_RESPONSE_BYTES: usize = 512 * 1024;
const SNAPSHOT_HISTORY_MAX_BOOK_SCAN: usize = 4_096;
const SNAPSHOT_HISTORY_MAX_BOOK_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategySnapshotHistoryQuery {
    pub symbol: String,
    pub from_ms: u64,
    pub through_ms: u64,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub newest_first: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategySnapshotHistoryRecord {
    pub snapshot: SignalSnapshot,
    pub top_bid: Option<f64>,
    pub top_ask: Option<f64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategySnapshotHistoryPage {
    pub symbol: String,
    pub requested_from_ms: u64,
    pub requested_through_ms: u64,
    pub records: Vec<StrategySnapshotHistoryRecord>,
    pub next_cursor: Option<String>,
    pub scanned_records: usize,
    pub coverage_start_ms: Option<u64>,
    pub coverage_through_ms: Option<u64>,
    pub more_available: bool,
    pub archived_days_unscanned: usize,
    pub archived_days_unavailable: usize,
    pub history_complete: bool,
    pub range_exhausted: bool,
    pub corrupt_records: usize,
    pub corrupt_record_diagnostics: SnapshotHistoryDecodeDiagnostics,
    pub book_mark_records: usize,
    pub book_mark_coverage_complete: bool,
}

/// Bounded decode-failure counters. These distinguish storage/schema problems
/// from records rejected by the decompressed-size safety limit without
/// exposing payload contents or unbounded per-record error strings. For an
/// oversized row, decoded bytes are capped at limit + 1 as a lower bound.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotHistoryDecodeDiagnostics {
    pub gzip_errors: usize,
    pub decoded_size_limit: usize,
    pub schema_errors: usize,
    pub max_compressed_record_bytes: usize,
    pub max_decoded_bytes_observed: usize,
    pub schema_attempts: [SnapshotSchemaAttemptDiagnostics; 13],
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotSchemaAttemptDiagnostics {
    pub attempt: &'static str,
    pub decode_errors: usize,
    pub unexpected_eof: usize,
    pub invalid_tag: usize,
    pub invalid_value: usize,
    pub other_decode_errors: usize,
    pub wrong_record_kind: usize,
}

impl Default for SnapshotHistoryDecodeDiagnostics {
    fn default() -> Self {
        Self {
            gzip_errors: 0,
            decoded_size_limit: 0,
            schema_errors: 0,
            max_compressed_record_bytes: 0,
            max_decoded_bytes_observed: 0,
            schema_attempts: [
                "current",
                "extendedComponents",
                "scalarOnly",
                "optionalRanges",
                "withoutUpperRange",
                "withoutNews",
                "shiftedEnum",
                "flatCurrent",
                "flatExtendedComponents",
                "flatScalarOnly",
                "flatOptionalRanges",
                "flatWithoutUpperRange",
                "flatWithoutNews",
            ]
            .map(|attempt| SnapshotSchemaAttemptDiagnostics {
                attempt,
                decode_errors: 0,
                unexpected_eof: 0,
                invalid_tag: 0,
                invalid_value: 0,
                other_decode_errors: 0,
                wrong_record_kind: 0,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotHistoryDecodeFailureKind {
    Gzip,
    DecodedSizeLimit,
    Schema,
}

#[derive(Debug)]
struct SnapshotHistoryDecodeFailure {
    kind: SnapshotHistoryDecodeFailureKind,
    decompressed_bytes: usize,
    schema_attempts: Vec<(SnapshotSchemaAttempt, SnapshotSchemaFailureKind)>,
}

impl SignalStore {
    pub async fn strategy_snapshot_history(
        &self,
        query: StrategySnapshotHistoryQuery,
    ) -> Result<StrategySnapshotHistoryPage> {
        anyhow::ensure!(!query.symbol.is_empty() && query.symbol.len() <= 32, "symbol must contain 1 to 32 bytes");
        anyhow::ensure!(query.from_ms <= query.through_ms, "fromMs must not exceed throughMs");
        anyhow::ensure!(query.from_ms <= i64::MAX as u64 && query.through_ms <= i64::MAX as u64, "time bounds exceed storage range");
        let cursor = query.cursor.as_deref().map(parse_research_history_cursor).transpose()?;
        let limit = query.limit.unwrap_or(256);
        anyhow::ensure!((1..=SNAPSHOT_HISTORY_MAX_PAGE).contains(&limit), "limit must be between 1 and {SNAPSHOT_HISTORY_MAX_PAGE}");
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            Self::strategy_snapshot_history_sync(&path, query, cursor, limit)
        }).await.map_err(|error| anyhow::anyhow!("strategy snapshot history task failed: {error}"))?
    }

    fn strategy_snapshot_history_sync(
        path: &PathBuf,
        query: StrategySnapshotHistoryQuery,
        cursor: Option<(u64, i64)>,
        limit: usize,
    ) -> Result<StrategySnapshotHistoryPage> {
        let connection = Self::open_database_path(&path.to_path_buf())?;
        let scan_rows = {
            let sql = if query.newest_first {
                "SELECT id, timestamp, payload FROM signal_records WHERE kind = 0 AND timestamp >= ?1 AND timestamp <= ?2 AND (?3 IS NULL OR timestamp < ?3 OR (timestamp = ?3 AND id < ?4)) ORDER BY timestamp DESC, id DESC LIMIT ?5"
            } else {
                "SELECT id, timestamp, payload FROM signal_records WHERE kind = 0 AND timestamp >= ?1 AND timestamp <= ?2 AND (?3 IS NULL OR timestamp > ?3 OR (timestamp = ?3 AND id > ?4)) ORDER BY timestamp ASC, id ASC LIMIT ?5"
            };
            let mut statement = connection.prepare(sql)?;
            let rows = statement.query_map(
                params![query.from_ms as i64, query.through_ms as i64, cursor.map(|value| value.0 as i64), cursor.map(|value| value.1).unwrap_or(0), (SNAPSHOT_HISTORY_MAX_SCAN + 1) as i64],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, Vec<u8>>(2)?)),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let (archived_days_unscanned, archived_days_unavailable) = Self::snapshot_archive_coverage(
            &connection, query.from_ms, query.through_ms,
        )?;
        let mut page = StrategySnapshotHistoryPage {
            symbol: query.symbol.clone(), requested_from_ms: query.from_ms,
            requested_through_ms: query.through_ms, records: Vec::with_capacity(limit.min(64)),
            next_cursor: cursor.map(|(timestamp, id)| format!("{timestamp}:{id}")),
            scanned_records: 0, coverage_start_ms: None, coverage_through_ms: None,
            more_available: false, archived_days_unscanned, archived_days_unavailable,
            history_complete: false, book_mark_records: 0, book_mark_coverage_complete: false,
            range_exhausted: false, corrupt_records: 0,
            corrupt_record_diagnostics: SnapshotHistoryDecodeDiagnostics::default(),
        };
        let mut compressed_bytes = 0usize;
        let mut corrupt_records = 0usize;
        let mut bounded = false;
        for (id, timestamp, compressed) in scan_rows {
            if page.scanned_records >= SNAPSHOT_HISTORY_MAX_SCAN {
                page.more_available = true;
                bounded = true;
                break;
            }
            let compressed_len = compressed.len();
            page.corrupt_record_diagnostics.max_compressed_record_bytes = page
                .corrupt_record_diagnostics
                .max_compressed_record_bytes
                .max(compressed_len);
            if compressed_len > SNAPSHOT_HISTORY_MAX_COMPRESSED_BYTES.saturating_sub(compressed_bytes) {
                page.more_available = true;
                bounded = true;
                break;
            }
            compressed_bytes += compressed_len;
            page.scanned_records += 1;
            let timestamp = timestamp.max(0) as u64;
            let previous_cursor = page.next_cursor.clone();
            page.next_cursor = Some(format!("{timestamp}:{id}"));
            page.coverage_start_ms = Some(
                page.coverage_start_ms
                    .map_or(timestamp, |start| start.min(timestamp)),
            );
            page.coverage_through_ms = Some(
                page.coverage_through_ms
                    .map_or(timestamp, |through| through.max(timestamp)),
            );
            let (snapshot, decoded_bytes) = match decode_strategy_snapshot_history_record(&compressed) {
                Ok(decoded) => decoded,
                Err(failure) => {
                    corrupt_records += 1;
                    page.corrupt_record_diagnostics.max_decoded_bytes_observed = page
                        .corrupt_record_diagnostics
                        .max_decoded_bytes_observed
                        .max(failure.decompressed_bytes);
                    match failure.kind {
                        SnapshotHistoryDecodeFailureKind::Gzip => {
                            page.corrupt_record_diagnostics.gzip_errors += 1;
                        }
                        SnapshotHistoryDecodeFailureKind::DecodedSizeLimit => {
                            page.corrupt_record_diagnostics.decoded_size_limit += 1;
                        }
                        SnapshotHistoryDecodeFailureKind::Schema => {
                            page.corrupt_record_diagnostics.schema_errors += 1;
                        }
                    }
                    for (attempt, outcome) in failure.schema_attempts {
                        let diagnostic = &mut page.corrupt_record_diagnostics.schema_attempts
                            [snapshot_schema_attempt_index(attempt)];
                        match outcome {
                            SnapshotSchemaFailureKind::DecodeUnexpectedEof => {
                                diagnostic.decode_errors += 1;
                                diagnostic.unexpected_eof += 1;
                            }
                            SnapshotSchemaFailureKind::DecodeInvalidTag => {
                                diagnostic.decode_errors += 1;
                                diagnostic.invalid_tag += 1;
                            }
                            SnapshotSchemaFailureKind::DecodeInvalidValue => {
                                diagnostic.decode_errors += 1;
                                diagnostic.invalid_value += 1;
                            }
                            SnapshotSchemaFailureKind::DecodeOther => {
                                diagnostic.decode_errors += 1;
                                diagnostic.other_decode_errors += 1;
                            }
                            SnapshotSchemaFailureKind::WrongRecordKind => {
                                diagnostic.wrong_record_kind += 1;
                            }
                        }
                    }
                    continue;
                }
            };
            page.corrupt_record_diagnostics.max_decoded_bytes_observed = page
                .corrupt_record_diagnostics
                .max_decoded_bytes_observed
                .max(decoded_bytes);
            if snapshot.timestamp < query.from_ms || snapshot.timestamp > query.through_ms || snapshot.symbol != query.symbol {
                continue;
            }
            if page.records.len() >= limit {
                page.next_cursor = previous_cursor;
                page.more_available = true;
                break;
            }
            page.records.push(StrategySnapshotHistoryRecord { snapshot, top_bid: None, top_ask: None });
            if serde_json::to_vec(&page)?.len() > SNAPSHOT_HISTORY_MAX_RESPONSE_BYTES {
                page.records.pop();
                page.next_cursor = previous_cursor;
                page.more_available = true;
                bounded = true;
                break;
            }
        }
        let exhausted = !page.more_available && !bounded;
        page.range_exhausted = exhausted;
        page.corrupt_records = corrupt_records;
        page.history_complete = cursor.is_none() && exhausted && corrupt_records == 0
            && page.archived_days_unscanned == 0 && page.archived_days_unavailable == 0;
        Self::attach_snapshot_history_book_marks(&connection, &mut page)?;
        anyhow::ensure!(serde_json::to_vec(&page)?.len() <= SNAPSHOT_HISTORY_MAX_RESPONSE_BYTES, "snapshot history response exceeds payload limit");
        Ok(page)
    }

    fn snapshot_archive_coverage(connection: &Connection, from_ms: u64, through_ms: u64) -> Result<(usize, usize)> {
        // Summary metadata cannot prove that surviving raw rows recreate the
        // exact archived set, so an overlapping summary is unavailable.
        let unavailable = connection.query_row(
            "SELECT COUNT(*) FROM signal_daily_summary WHERE kind = 0 AND first_timestamp <= ?1 AND last_timestamp >= ?2",
            params![through_ms as i64, from_ms as i64], |row| row.get::<_, i64>(0),
        )?;
        Ok((0, unavailable.max(0) as usize))
    }

    fn attach_snapshot_history_book_marks(connection: &Connection, page: &mut StrategySnapshotHistoryPage) -> Result<()> {
        let Some(first) = page.records.first().map(|record| record.snapshot.timestamp) else { return Ok(()); };
        let Some(last) = page.records.last().map(|record| record.snapshot.timestamp) else { return Ok(()); };
        let range_start = first.min(last);
        let range_end = first.max(last);
        let scan_rows = {
            let mut statement = connection.prepare(
                "SELECT id, timestamp, payload FROM signal_records WHERE kind = 3 AND timestamp >= ?1 AND timestamp <= ?2 ORDER BY timestamp DESC, id DESC LIMIT ?3",
            )?;
            let rows = statement.query_map(
                params![range_start.saturating_sub(10_000) as i64, range_end as i64, (SNAPSHOT_HISTORY_MAX_BOOK_SCAN + 1) as i64],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, Vec<u8>>(2)?)),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut books = Vec::new();
        let mut compressed_bytes = 0usize;
        let mut scanned_records = 0usize;
        let mut book_scan_complete = true;
        for (_id, timestamp, compressed) in scan_rows {
            if scanned_records >= SNAPSHOT_HISTORY_MAX_BOOK_SCAN { book_scan_complete = false; break; }
            scanned_records += 1;
            let timestamp = timestamp.max(0) as u64;
            let compressed_len = compressed.len();
            if compressed_len > SNAPSHOT_HISTORY_MAX_BOOK_BYTES.saturating_sub(compressed_bytes) {
                book_scan_complete = false;
                break;
            }
            compressed_bytes += compressed_len;
            let decoder = MultiGzDecoder::new(compressed.as_slice());
            let mut payload = Vec::new();
            if decoder.take((SNAPSHOT_HISTORY_MAX_RECORD_BYTES + 1) as u64).read_to_end(&mut payload).is_err()
                || payload.len() > SNAPSHOT_HISTORY_MAX_RECORD_BYTES
            {
                book_scan_complete = false;
                continue;
            }
            let Ok(StoredSignalRecord::BookSnapshot(book)) = deserialize_record(3, &payload) else {
                book_scan_complete = false;
                continue;
            };
            if book.timestamp == timestamp { books.push(book); }
        }
        let mut books = books;
        books.sort_by(|left, right| left.timestamp.cmp(&right.timestamp).then(left.symbol.cmp(&right.symbol)));
        let mut available = 0usize;
        for record in &mut page.records {
            let time = record.snapshot.timestamp;
            let book = books.iter().rev().find(|book| book.symbol == record.snapshot.symbol && book.timestamp <= time && time.saturating_sub(book.timestamp) <= 10_000);
            if let Some(book) = book {
                record.top_bid = book.bid_levels.first().map(|level| level.0).filter(|price| price.is_finite() && *price > 0.0);
                record.top_ask = book.ask_levels.first().map(|level| level.0).filter(|price| price.is_finite() && *price > 0.0);
                if record.top_bid.zip(record.top_ask).is_some_and(|(bid, ask)| ask >= bid) { available += 1; }
            }
        }
        page.book_mark_records = available;
        page.book_mark_coverage_complete = book_scan_complete && !page.records.is_empty() && available == page.records.len();
        Ok(())
    }
}

fn snapshot_schema_attempt_index(attempt: SnapshotSchemaAttempt) -> usize {
    match attempt {
        SnapshotSchemaAttempt::Current => 0,
        SnapshotSchemaAttempt::ExtendedComponents => 1,
        SnapshotSchemaAttempt::ScalarOnly => 2,
        SnapshotSchemaAttempt::OptionalRanges => 3,
        SnapshotSchemaAttempt::WithoutUpperRange => 4,
        SnapshotSchemaAttempt::WithoutNews => 5,
        SnapshotSchemaAttempt::ShiftedEnum => 6,
        SnapshotSchemaAttempt::FlatCurrent => 7,
        SnapshotSchemaAttempt::FlatExtendedComponents => 8,
        SnapshotSchemaAttempt::FlatScalarOnly => 9,
        SnapshotSchemaAttempt::FlatOptionalRanges => 10,
        SnapshotSchemaAttempt::FlatWithoutUpperRange => 11,
        SnapshotSchemaAttempt::FlatWithoutNews => 12,
        SnapshotSchemaAttempt::FlatVarintCurrent => 13,
        SnapshotSchemaAttempt::VarintCurrent => 14,
    }
}

fn decode_strategy_snapshot_history_record(
    compressed: &[u8],
) -> std::result::Result<(SignalSnapshot, usize), SnapshotHistoryDecodeFailure> {
    let decoder = MultiGzDecoder::new(compressed);
    let mut payload = Vec::new();
    if decoder
        .take((SNAPSHOT_HISTORY_MAX_RECORD_BYTES + 1) as u64)
        .read_to_end(&mut payload)
        .is_err()
    {
        return Err(SnapshotHistoryDecodeFailure {
            kind: SnapshotHistoryDecodeFailureKind::Gzip,
            decompressed_bytes: payload.len(),
            schema_attempts: Vec::new(),
        });
    }
    if payload.len() > SNAPSHOT_HISTORY_MAX_RECORD_BYTES {
        return Err(SnapshotHistoryDecodeFailure {
            kind: SnapshotHistoryDecodeFailureKind::DecodedSizeLimit,
            decompressed_bytes: payload.len(),
            schema_attempts: Vec::new(),
        });
    }
    match deserialize_record(0, &payload) {
        Ok(StoredSignalRecord::Snapshot(snapshot)) => Ok((snapshot, payload.len())),
        Err(error) => {
            let schema_attempts = error
                .downcast::<SnapshotSchemaDecodeFailure>()
                .map(|failure| failure.attempts)
                .unwrap_or_default();
            Err(SnapshotHistoryDecodeFailure {
                kind: SnapshotHistoryDecodeFailureKind::Schema,
                decompressed_bytes: payload.len(),
                schema_attempts,
            })
        }
        Ok(_) => Err(SnapshotHistoryDecodeFailure {
            kind: SnapshotHistoryDecodeFailureKind::Schema,
            decompressed_bytes: payload.len(),
            schema_attempts: Vec::new(),
        }),
    }
}

#[cfg(test)]
mod snapshot_history_tests {
    use super::*;
    use rusqlite::params;

    struct TempDatabase { directory: PathBuf, path: PathBuf }
    impl Drop for TempDatabase {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.directory); }
    }

    fn snapshot(symbol: &str, timestamp: u64) -> SignalSnapshot {
        SignalSnapshot {
            symbol: symbol.into(), timestamp, direction: "bullish".into(), score: 1.0,
            strength: 0.5, components: SignalComponents::default(), reasons: vec![],
            news_attribution: None, stale: false, ranging_probability: None,
            range_lower_bound: None, range_upper_bound: None, range_location: None, candle_reversals: Vec::new(), continuations: Vec::new(), evidence_coverage: Some(1.0),
            estimated_accuracy: None,
        }
    }

    fn database(records: &[(&str, u64)]) -> TempDatabase {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!("insights-snapshot-history-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("signals.sqlite");
        let connection = SignalStore::open_database_at(&path).unwrap();
        for (symbol, timestamp) in records {
            let compressed = compress_record(&StoredSignalRecord::Snapshot(snapshot(symbol, *timestamp))).unwrap();
            connection.execute("INSERT INTO signal_records(timestamp, kind, payload) VALUES (?1, 0, ?2)", params![*timestamp as i64, compressed]).unwrap();
        }
        drop(connection);
        TempDatabase { directory, path }
    }

    fn gzip_payload(payload: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(payload).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn snapshot_history_filters_symbol_and_paginates_in_order() {
        let database = database(&[("BTC-USDT", 100), ("ETH-USDT", 110), ("BTC-USDT", 120)]);
        let query = |cursor| StrategySnapshotHistoryQuery { symbol: "BTC-USDT".into(), from_ms: 0, through_ms: 200, cursor, limit: Some(1), newest_first: false };
        let first = SignalStore::strategy_snapshot_history_sync(&database.path, query(None), None, 1).unwrap();
        assert_eq!(first.records[0].snapshot.timestamp, 100);
        assert_eq!(first.next_cursor.as_deref(), Some("110:2"));
        let cursor = first.next_cursor.as_deref().map(parse_research_history_cursor).transpose().unwrap();
        let second = SignalStore::strategy_snapshot_history_sync(&database.path, query(first.next_cursor), cursor, 1).unwrap();
        assert_eq!(second.records[0].snapshot.timestamp, 120);
        assert!(second.range_exhausted);
    }

    #[test]
    fn summary_only_retention_reports_unavailable_learning_history() {
        let database = database(&[]);
        let connection = Connection::open(&database.path).unwrap();
        connection.execute(
            "INSERT INTO signal_daily_summary(day_start_ms, kind, record_count, compressed_payload_bytes, first_timestamp, last_timestamp) VALUES (0, 0, 1, 16, 100, 100)",
            [],
        ).unwrap();
        drop(connection);

        let page = SignalStore::strategy_snapshot_history_sync(&database.path, StrategySnapshotHistoryQuery {
            symbol: "BTC-USDT".into(), from_ms: 0, through_ms: 200, cursor: None, limit: Some(10), newest_first: false,
        }, None, 10).unwrap();

        assert!(page.records.is_empty());
        assert_eq!(page.archived_days_unscanned, 0);
        assert_eq!(page.archived_days_unavailable, 1);
        assert!(page.range_exhausted);
        assert!(!page.history_complete);
    }

    #[test]
    fn overlapping_summary_stays_incomplete_even_when_some_raw_rows_survive() {
        let database = database(&[("BTC-USDT", 100)]);
        let connection = Connection::open(&database.path).unwrap();
        connection.execute(
            "INSERT INTO signal_daily_summary(day_start_ms, kind, record_count, compressed_payload_bytes, first_timestamp, last_timestamp) VALUES (0, 0, 2, 32, 50, 150)",
            [],
        ).unwrap();
        drop(connection);

        let page = SignalStore::strategy_snapshot_history_sync(&database.path, StrategySnapshotHistoryQuery {
            symbol: "BTC-USDT".into(), from_ms: 75, through_ms: 125, cursor: None, limit: Some(10), newest_first: false,
        }, None, 10).unwrap();

        assert_eq!(page.records.len(), 1);
        assert_eq!(page.archived_days_unavailable, 1);
        assert!(!page.history_complete);
    }

    #[test]
    fn snapshot_history_reports_truncation_instead_of_claiming_complete_coverage() {
        let rows = (0..SNAPSHOT_HISTORY_MAX_SCAN + 1).map(|index| ("ETH-USDT", index as u64 + 1)).collect::<Vec<_>>();
        let database = database(&rows);
        let page = SignalStore::strategy_snapshot_history_sync(&database.path, StrategySnapshotHistoryQuery {
            symbol: "BTC-USDT".into(), from_ms: 0, through_ms: i64::MAX as u64, cursor: None, limit: Some(1), newest_first: false,
        }, None, 1).unwrap();
        assert_eq!(page.scanned_records, SNAPSHOT_HISTORY_MAX_SCAN);
        assert!(page.more_available);
        assert!(!page.history_complete);
    }

    #[test]
    fn snapshot_history_reports_bounded_decode_failure_categories() {
        let database = database(&[]);
        let connection = Connection::open(&database.path).unwrap();
        let oversized = {
            let mut snapshot = snapshot("BTC-USDT", 1);
            snapshot.reasons.push("x".repeat(SNAPSHOT_HISTORY_MAX_RECORD_BYTES));
            compress_record(&StoredSignalRecord::Snapshot(snapshot)).unwrap()
        };
        let malformed_schema = gzip_payload(b"not a bincode snapshot");
        connection.execute(
            "INSERT INTO signal_records(timestamp, kind, payload) VALUES (1, 0, ?1)",
            params![oversized],
        ).unwrap();
        connection.execute(
            "INSERT INTO signal_records(timestamp, kind, payload) VALUES (2, 0, ?1)",
            params![malformed_schema],
        ).unwrap();
        connection.execute(
            "INSERT INTO signal_records(timestamp, kind, payload) VALUES (3, 0, X'01020304')",
            [],
        ).unwrap();
        drop(connection);

        let page = SignalStore::strategy_snapshot_history_sync(
            &database.path,
            StrategySnapshotHistoryQuery {
                symbol: "BTC-USDT".into(), from_ms: 0, through_ms: 10,
                cursor: None, limit: Some(10), newest_first: false,
            },
            None,
            10,
        ).unwrap();
        assert_eq!(page.records.len(), 0);
        assert_eq!(page.corrupt_records, 3);
        assert_eq!(page.corrupt_record_diagnostics.decoded_size_limit, 1);
        assert_eq!(page.corrupt_record_diagnostics.schema_errors, 1);
        assert_eq!(page.corrupt_record_diagnostics.gzip_errors, 1);
        assert_eq!(
            page.corrupt_record_diagnostics.max_decoded_bytes_observed,
            SNAPSHOT_HISTORY_MAX_RECORD_BYTES + 1,
        );
        assert!(page.corrupt_record_diagnostics.max_compressed_record_bytes > 0);
    }

    #[test]
    fn snapshot_history_reports_kind_zero_wrong_record_kind_attempts() {
        let database = database(&[]);
        let connection = Connection::open(&database.path).unwrap();
        let payload = bincode::serialize(&StoredSignalRecord::Outcome(SignalOutcome {
            record_type: "outcome".into(),
            symbol: "BTC-USDT".into(),
            signal_timestamp: 1,
            evaluated_timestamp: 2,
            horizon_seconds: 1,
            return_percent: 0.0,
            direction_match: false,
            direction: "neutral".into(),
            strength: 0.0,
            net_return_percent: None,
            execution_cost_percent: None,
            trend_5m_volatility_units: None,
            trend_5m_direction_match: None,
            trend_5m_net_return_percent: None,
            features: None,
        }))
        .unwrap();
        connection.execute(
            "INSERT INTO signal_records(timestamp, kind, payload) VALUES (1, 0, ?1)",
            params![gzip_payload(&payload)],
        ).unwrap();
        drop(connection);

        let page = SignalStore::strategy_snapshot_history_sync(
            &database.path,
            StrategySnapshotHistoryQuery {
                symbol: "BTC-USDT".into(), from_ms: 0, through_ms: 10,
                cursor: None, limit: Some(10), newest_first: false,
            },
            None,
            10,
        ).unwrap();
        assert_eq!(page.corrupt_record_diagnostics.schema_errors, 1);
        assert_eq!(page.corrupt_record_diagnostics.schema_attempts[0].attempt, "current");
        assert_eq!(page.corrupt_record_diagnostics.schema_attempts[0].decode_errors, 0);
        assert_eq!(page.corrupt_record_diagnostics.schema_attempts[0].wrong_record_kind, 1);
    }
}
