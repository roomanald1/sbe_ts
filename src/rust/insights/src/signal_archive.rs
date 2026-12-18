//! Compatibility metadata for historical Learning/Research coverage.
//!
//! Insights no longer materializes training archives or runs a daily signal
//! retention worker. Existing summary ranges are retained so history APIs can
//! report gaps honestly; obsolete training payload bytes are discarded.

use rusqlite::Connection;

pub(crate) fn initialize_schema(connection: &Connection) -> anyhow::Result<()> {
    connection.execute_batch(
        r#"CREATE TABLE IF NOT EXISTS signal_daily_summary (
               day_start_ms INTEGER NOT NULL,
               kind INTEGER NOT NULL,
               record_count INTEGER NOT NULL,
               compressed_payload_bytes INTEGER NOT NULL,
               first_timestamp INTEGER NOT NULL,
               last_timestamp INTEGER NOT NULL,
               PRIMARY KEY(day_start_ms, kind)
           );"#,
    )?;

    let columns = {
        let mut statement = connection.prepare("PRAGMA table_info(signal_daily_summary)")?;
        statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    if columns.iter().any(|column| column == "training_payload") {
        connection.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE signal_daily_summary_path_free (
               day_start_ms INTEGER NOT NULL,
               kind INTEGER NOT NULL,
               record_count INTEGER NOT NULL,
               compressed_payload_bytes INTEGER NOT NULL,
               first_timestamp INTEGER NOT NULL,
               last_timestamp INTEGER NOT NULL,
               PRIMARY KEY(day_start_ms, kind)
             );
             INSERT INTO signal_daily_summary_path_free
               (day_start_ms, kind, record_count, compressed_payload_bytes, first_timestamp, last_timestamp)
             SELECT day_start_ms, kind, record_count, compressed_payload_bytes, first_timestamp, last_timestamp
               FROM signal_daily_summary;
             DROP TABLE signal_daily_summary;
             ALTER TABLE signal_daily_summary_path_free RENAME TO signal_daily_summary;
             DROP TABLE IF EXISTS signal_daily_summary_runs;
             COMMIT;",
        )?;
    } else {
        connection.execute("DROP TABLE IF EXISTS signal_daily_summary_runs", [])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_upgrade_discards_training_archives_and_run_bookkeeping_only() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE signal_daily_summary (
                   day_start_ms INTEGER NOT NULL, kind INTEGER NOT NULL,
                   record_count INTEGER NOT NULL, compressed_payload_bytes INTEGER NOT NULL,
                   first_timestamp INTEGER NOT NULL, last_timestamp INTEGER NOT NULL,
                   training_payload BLOB, PRIMARY KEY(day_start_ms,kind));
                 CREATE TABLE signal_daily_summary_runs(day_start_ms INTEGER PRIMARY KEY, summarized_at_ms INTEGER NOT NULL);
                 INSERT INTO signal_daily_summary VALUES(0,0,7,128,100,200,X'010203');
                 INSERT INTO signal_daily_summary_runs VALUES(0,300);",
            )
            .unwrap();

        initialize_schema(&connection).unwrap();

        let columns = {
            let mut statement = connection
                .prepare("PRAGMA table_info(signal_daily_summary)")
                .unwrap();
            statement
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert!(!columns.iter().any(|column| column == "training_payload"));
        assert_eq!(
            connection
                .query_row(
                    "SELECT day_start_ms, kind, record_count, compressed_payload_bytes, first_timestamp, last_timestamp FROM signal_daily_summary",
                    [],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?, row.get::<_, i64>(4)?, row.get::<_, i64>(5)?)),
                )
                .unwrap(),
            (0, 0, 7, 128, 100, 200)
        );
        let table_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='signal_daily_summary_runs'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(table_count, 0);
    }
}
