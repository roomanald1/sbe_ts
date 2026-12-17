//! Bounded, asynchronous materialization of historical signal records used by
//! Learning's existing archive readers. This is part of the Insights store,
//! not a standalone maintenance process; it never runs on the ingestion path.

use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use rusqlite::{Connection, MAIN_DB, params};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

const DAY_MS: i64 = 86_400_000;
const RAW_RETENTION_DAYS: i64 = 1;
const MAX_ARCHIVE_DAYS_PER_RUN: i64 = 7;

/// Initializes only the persistent schema needed by existing archive readers.
/// It deliberately does not start or configure a maintenance service.
pub(crate) fn initialize_schema(connection: &Connection) -> anyhow::Result<()> {
    connection.execute_batch(
        r#"CREATE TABLE IF NOT EXISTS signal_daily_summary (
           day_start_ms INTEGER NOT NULL,
           kind INTEGER NOT NULL,
           record_count INTEGER NOT NULL,
           compressed_payload_bytes INTEGER NOT NULL,
           first_timestamp INTEGER NOT NULL,
           last_timestamp INTEGER NOT NULL,
           training_payload BLOB,
           PRIMARY KEY(day_start_ms, kind)
         );
         CREATE TABLE IF NOT EXISTS signal_daily_summary_runs (
           day_start_ms INTEGER PRIMARY KEY,
           summarized_at_ms INTEGER NOT NULL
         );"#,
    )?;
    let columns = {
        let mut statement = connection.prepare("PRAGMA table_info(signal_daily_summary)")?;
        statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    if !columns.iter().any(|column| column == "training_payload") {
        connection.execute(
            "ALTER TABLE signal_daily_summary ADD COLUMN training_payload BLOB",
            [],
        )?;
    }
    Ok(())
}

/// Processes a bounded range of historical UTC days. The caller runs this on
/// a blocking worker, independently of signal ingestion. Raw rows older than
/// the one-day detail window are deleted only in the same transaction that
/// commits their archive payload.
pub(crate) fn materialize_missing_days_sync(path: &Path) -> anyhow::Result<usize> {
    let connection = open_database(path)?;
    initialize_schema(&connection)?;
    let today_start = now_ms().div_euclid(DAY_MS) * DAY_MS;
    let retention_start = today_start - RAW_RETENTION_DAYS * DAY_MS;
    let first_and_last_record = connection.query_row(
        "SELECT (SELECT timestamp FROM signal_records INDEXED BY signal_records_timestamp WHERE kind BETWEEN 0 AND 5 ORDER BY timestamp ASC LIMIT 1), (SELECT timestamp FROM signal_records INDEXED BY signal_records_timestamp WHERE kind BETWEEN 0 AND 5 ORDER BY timestamp DESC LIMIT 1)",
        [],
        |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
    )?;
    let (Some(first_record), Some(last_record)) = first_and_last_record else {
        return Ok(0);
    };
    let first_day = first_record.div_euclid(DAY_MS) * DAY_MS;
    let last_day = (last_record.div_euclid(DAY_MS) * DAY_MS).min(today_start - DAY_MS);
    if first_day > last_day {
        return Ok(0);
    }
    let scan_end_exclusive = first_day
        .saturating_add(MAX_ARCHIVE_DAYS_PER_RUN.saturating_mul(DAY_MS))
        .min(last_day.saturating_add(DAY_MS));
    let day_starts = {
        let mut statement = connection.prepare(
            "SELECT DISTINCT timestamp / ?1 * ?1 FROM signal_records WHERE kind BETWEEN 0 AND 5 AND timestamp >= ?2 AND timestamp < ?3 ORDER BY 1",
        )?;
        statement
            .query_map(params![DAY_MS, first_day, scan_end_exclusive], |row| {
                row.get::<_, i64>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut archived_records = 0_usize;
    for day_start in day_starts {
        let Some(max_record_id) = connection.query_row(
            "SELECT MAX(id) FROM signal_records WHERE kind BETWEEN 0 AND 5 AND timestamp >= ?1 AND timestamp < ?2",
            params![day_start, day_start + DAY_MS],
            |row| row.get::<_, Option<i64>>(0),
        )? else {
            continue;
        };
        let aggregates = {
            let mut statement = connection.prepare(
                r#"SELECT kind, COUNT(*), COALESCE(SUM(length(payload)), 0), MIN(timestamp), MAX(timestamp)
                   FROM signal_records
                   WHERE kind BETWEEN 0 AND 5 AND timestamp >= ?1 AND timestamp < ?2 AND id <= ?3
                   GROUP BY kind"#,
            )?;
            statement
                .query_map(
                    params![day_start, day_start + DAY_MS, max_record_id],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, i64>(3)?,
                            row.get::<_, i64>(4)?,
                        ))
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let existing_archive_kinds = {
            let mut statement = connection.prepare(
                "SELECT kind, training_payload IS NOT NULL FROM signal_daily_summary WHERE day_start_ms = ?1",
            )?;
            statement
                .query_map([day_start], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?))
                })?
                .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?
        };
        let archives = if day_start < retention_start {
            aggregates
                .iter()
                .filter(|(kind, ..)| !existing_archive_kinds.get(kind).copied().unwrap_or(false))
                .map(|(kind, count, ..)| {
                    write_training_archive(&connection, day_start, *kind, *count, max_record_id)
                })
                .collect::<anyhow::Result<Vec<_>>>()?
        } else {
            Vec::new()
        };

        // Complete compression before opening the SQLite write transaction.
        // The transactional section below is bounded to metadata/blob copy and
        // row deletion, minimizing contention with the live signal writer.
        let transaction = connection.unchecked_transaction()?;
        for (kind, count, bytes, first, last) in &aggregates {
            transaction.execute(
                r#"INSERT OR IGNORE INTO signal_daily_summary
                   (day_start_ms, kind, record_count, compressed_payload_bytes, first_timestamp, last_timestamp, training_payload)
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)"#,
                params![day_start, kind, count, bytes, first, last],
            )?;
        }
        for archive in &archives {
            transaction.execute(
                "UPDATE signal_daily_summary SET training_payload = zeroblob(?3) WHERE day_start_ms = ?1 AND kind = ?2",
                params![day_start, archive.kind, archive.size as i64],
            )?;
            let row_id = transaction.query_row(
                "SELECT rowid FROM signal_daily_summary WHERE day_start_ms = ?1 AND kind = ?2",
                params![day_start, archive.kind],
                |row| row.get::<_, i64>(0),
            )?;
            let mut source = File::open(&archive.path)?;
            let mut destination = transaction.blob_open(
                MAIN_DB,
                "signal_daily_summary",
                "training_payload",
                row_id,
                false,
            )?;
            std::io::copy(&mut source, &mut destination)?;
            archived_records = archived_records.saturating_add(archive.record_count as usize);
        }
        if day_start < retention_start {
            for archive in &archives {
                transaction.execute(
                    "DELETE FROM signal_records WHERE kind = ?1 AND timestamp >= ?2 AND timestamp < ?3 AND id <= ?4",
                    params![archive.kind, day_start, day_start + DAY_MS, max_record_id],
                )?;
            }
        }
        transaction.execute(
            "INSERT OR REPLACE INTO signal_daily_summary_runs(day_start_ms, summarized_at_ms) VALUES (?1, ?2)",
            params![day_start, now_ms()],
        )?;
        transaction.commit()?;
    }
    Ok(archived_records)
}

pub(crate) async fn run_daily_materialization(path: PathBuf) {
    loop {
        let run_path = path.clone();
        match tokio::task::spawn_blocking(move || materialize_missing_days_sync(&run_path)).await {
            Ok(Ok(archived)) => {
                if archived > 0 {
                    eprintln!("Insights archived {archived} historical signal records");
                }
            }
            Ok(Err(error)) => {
                eprintln!("Insights signal archive materialization failed: {error:#}")
            }
            Err(error) => eprintln!("Insights signal archive worker failed: {error}"),
        }
        let now = now_ms();
        let next_midnight = (now.div_euclid(DAY_MS) + 1) * DAY_MS;
        tokio::time::sleep(Duration::from_millis(
            next_midnight.saturating_sub(now).max(1) as u64,
        ))
        .await;
    }
}

struct TrainingArchiveFile {
    kind: i64,
    record_count: i64,
    path: PathBuf,
    size: u64,
}

impl Drop for TrainingArchiveFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn write_training_archive(
    connection: &Connection,
    day_start: i64,
    kind: i64,
    record_count: i64,
    max_record_id: i64,
) -> anyhow::Result<TrainingArchiveFile> {
    let path = std::env::temp_dir().join(format!(
        "insights-training-{}-{day_start}-{kind}-{}.gz",
        std::process::id(),
        now_ms()
    ));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let result = (|| {
        let mut encoder = GzEncoder::new(file, Compression::fast());
        bincode::serialize_into(&mut encoder, &(record_count as u64))?;
        let mut statement = connection.prepare(
            "SELECT timestamp, payload FROM signal_records WHERE kind = ?1 AND timestamp >= ?2 AND timestamp < ?3 AND id <= ?4 ORDER BY timestamp, id",
        )?;
        let rows = statement.query_map(
            params![kind, day_start, day_start + DAY_MS, max_record_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )?;
        for row in rows {
            let (timestamp, compressed) = row?;
            let mut payload = Vec::new();
            MultiGzDecoder::new(compressed.as_slice()).read_to_end(&mut payload)?;
            let record = crate::signals::deserialize_record(kind, &payload).map_err(|error| {
                anyhow::anyhow!(
                    "failed to decode signal record kind {kind} at timestamp {timestamp}: {error:#}"
                )
            })?;
            bincode::serialize_into(&mut encoder, &record)?;
        }
        let file = encoder.finish()?;
        file.sync_all()?;
        let size = file.metadata()?.len();
        Ok(TrainingArchiveFile {
            kind,
            record_count,
            path: path.clone(),
            size,
        })
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    result
}

fn open_database(path: &Path) -> anyhow::Result<Connection> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.execute_batch("PRAGMA synchronous=NORMAL;")?;
    Ok(connection)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signals::{ExternalMarketFeatures, StoredSignalRecord};
    use std::io::Write;

    fn external_market(timestamp: u64) -> StoredSignalRecord {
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
    }

    fn insert_signal(connection: &Connection, timestamp: i64) {
        let record = external_market(timestamp as u64);
        let payload = bincode::serialize(&record).unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&payload).unwrap();
        connection
            .execute(
                "INSERT INTO signal_records (timestamp, kind, payload) VALUES (?1, 5, ?2)",
                params![timestamp, encoder.finish().unwrap()],
            )
            .unwrap();
    }

    #[test]
    fn materialization_is_bounded_recoverable_and_keeps_reader_payloads() {
        let path = std::env::temp_dir().join(format!(
            "insights-signal-archive-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE signal_records (id INTEGER PRIMARY KEY, timestamp INTEGER NOT NULL, kind INTEGER NOT NULL, payload BLOB NOT NULL); CREATE INDEX signal_records_timestamp ON signal_records(timestamp);",
            )
            .unwrap();
        initialize_schema(&connection).unwrap();
        let first_day = (now_ms().div_euclid(DAY_MS) - 20) * DAY_MS;
        for day in 0..10_i64 {
            insert_signal(&connection, first_day + day * DAY_MS + 1_000);
        }
        drop(connection);

        // Each invocation processes no more than seven days and restart/retry
        // resumes at the remaining raw rows without double-counting.
        assert_eq!(materialize_missing_days_sync(&path).unwrap(), 7);
        let connection = Connection::open(&path).unwrap();
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM signal_records", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            3
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT COUNT(*) FROM signal_daily_summary WHERE training_payload IS NOT NULL",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            7
        );
        drop(connection);

        assert_eq!(materialize_missing_days_sync(&path).unwrap(), 3);
        assert_eq!(materialize_missing_days_sync(&path).unwrap(), 0);
        let connection = Connection::open(&path).unwrap();
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM signal_records", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT SUM(record_count) FROM signal_daily_summary",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            10
        );
        let archive: Vec<u8> = connection
            .query_row(
                "SELECT training_payload FROM signal_daily_summary WHERE training_payload IS NOT NULL ORDER BY day_start_ms LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut payload = Vec::new();
        MultiGzDecoder::new(archive.as_slice())
            .read_to_end(&mut payload)
            .unwrap();
        let records: Vec<StoredSignalRecord> = bincode::deserialize(&payload).unwrap();
        assert_eq!(records.len(), 1);
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
