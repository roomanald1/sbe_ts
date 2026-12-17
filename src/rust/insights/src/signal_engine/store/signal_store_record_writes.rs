impl SignalStore {
    /// Load the startup occurrence checkpoint. Missing, malformed, unsupported, or
    /// over-bound payloads deliberately become `None` (unknown continuity).
    pub async fn load_structure_identity_checkpoint(
        &self,
        symbol: &str,
    ) -> Result<Option<StructureIdentityCheckpoint>> {
        let path = self.path.clone();
        let symbol = symbol.to_owned();
        if symbol.trim().is_empty() || symbol.len() > 32 {
            return Ok(None);
        }
        tokio::task::spawn_blocking(move || -> Result<Option<StructureIdentityCheckpoint>> {
            let connection = Connection::open(path)?;
            connection.busy_timeout(Duration::from_secs(5))?;
            let row: Option<(i64, Vec<u8>)> = connection
                .query_row(
                    "SELECT version, payload FROM structure_identity_checkpoint WHERE symbol=?1",
                    [&symbol],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((version, payload)) = row else {
                return Ok(None);
            };
            if payload.len() > MAX_STRUCTURE_IDENTITY_CHECKPOINT_BYTES {
                return Ok(None);
            }
            let Ok(checkpoint) = serde_json::from_slice::<StructureIdentityCheckpoint>(&payload)
            else {
                return Ok(None);
            };
            Ok((version == checkpoint.version as i64
                && checkpoint.symbol == symbol
                && valid_structure_identity_checkpoint(&checkpoint)
                && !is_structure_checkpoint_invalidation_sentinel(&checkpoint))
            .then_some(checkpoint))
        })
        .await
        .map_err(|error| {
            anyhow::anyhow!("structure identity checkpoint read task failed: {error}")
        })?
    }

    /// Read the identity checkpoint, latest full model snapshot, and bounded candle tail from
    /// one SQLite snapshot so model and source cursors cannot be mixed across writes.
    pub async fn load_structure_checkpoint(
        &self,
        symbol: &str,
    ) -> Result<RestorableStructureCheckpoint> {
        let path = self.path.clone();
        let symbol = symbol.to_owned();
        if symbol.trim().is_empty() || symbol.len() > 32 || !symbol.is_ascii() {
            return Ok(RestorableStructureCheckpoint::default());
        }
        tokio::task::spawn_blocking(move || -> Result<RestorableStructureCheckpoint> {
            let mut connection = Connection::open(path)?;
            connection.busy_timeout(Duration::from_secs(5))?;
            let transaction = connection.unchecked_transaction()?;
            let identity_row: Option<(i64, Vec<u8>)> = transaction
                .query_row(
                    "SELECT version, payload FROM structure_identity_checkpoint WHERE symbol=?1",
                    [&symbol],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((identity_version, identity_payload)) = identity_row else {
                return Ok(RestorableStructureCheckpoint::default());
            };
            let Ok(identity) =
                serde_json::from_slice::<StructureIdentityCheckpoint>(&identity_payload)
            else {
                return Ok(RestorableStructureCheckpoint::default());
            };
            if identity_version != identity.version as i64
                || identity.symbol != symbol
                || !valid_structure_identity_checkpoint(&identity)
            {
                return Ok(RestorableStructureCheckpoint::default());
            }
            if is_structure_checkpoint_invalidation_sentinel(&identity) {
                return Ok(RestorableStructureCheckpoint {
                    identity: Some(identity),
                    model: None,
                    candles: Vec::new(),
                });
            }
            let model_row: Option<(i64, i64, i64, i64, String, Vec<u8>)> = transaction
                .query_row(
                    "SELECT version, closed_bar_epoch, closed_bar_cursor, close_time_ms,
                            sha256,
                            CASE WHEN length(model_bytes) <= ?2
                              THEN model_bytes ELSE X'' END
                     FROM structure_model_checkpoint WHERE symbol=?1",
                    params![symbol, MAX_STRUCTURE_MODEL_CHECKPOINT_BYTES as i64],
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
                .optional()?;
            let model = model_row.and_then(
                |(version, epoch, cursor, close_time, sha256, model_bytes)| {
                    let checkpoint = StructureModelCheckpoint {
                        version: u16::try_from(version).ok()?,
                        symbol: symbol.clone(),
                        closed_bar_epoch: u64::try_from(epoch).ok()?,
                        closed_bar_cursor: u64::try_from(cursor).ok()?,
                        close_time_ms: u64::try_from(close_time).ok()?,
                        sha256,
                        model_bytes,
                    };
                    checkpoint.is_valid().then_some(checkpoint)
                },
            );
            let mut statement = transaction.prepare(
                "SELECT closed_bar_epoch, closed_bar_cursor,
                        CASE WHEN length(candle_bytes) <= 32 * 1024
                          THEN candle_bytes ELSE X'' END
                 FROM structure_closed_candle_tail WHERE symbol=?1
                 ORDER BY closed_bar_epoch, closed_bar_cursor",
            )?;
            let rows = statement.query_map([&symbol], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            })?;
            let mut candles = Vec::new();
            for row in rows {
                let (epoch, cursor, payload) = row?;
                if payload.is_empty() || payload.len() > 32 * 1024 || candles.len() >= 63 {
                    return Ok(RestorableStructureCheckpoint::default());
                }
                // The legacy Candle bincode representation is fixed at 66
                // bytes. Classify that exact shape before checking the v2
                // magic: an old millisecond timestamp can legally begin with
                // the same bytes as the new prefix.
                const LEGACY_CANDLE_PAYLOAD_BYTES: usize = 66;
                let mut checkpoint = if payload.len() == LEGACY_CANDLE_PAYLOAD_BYTES {
                    match bincode::deserialize::<crate::market_structure::Candle>(&payload) {
                        Ok(candle) => StructureClosedCandleCheckpoint {
                            symbol: symbol.clone(),
                            closed_bar_epoch: u64::try_from(epoch).unwrap_or_default(),
                            closed_bar_cursor: u64::try_from(cursor).unwrap_or_default(),
                            candle,
                            source_lineage_complete: false,
                            source_records: Vec::new(),
                        },
                        Err(_) => return Ok(RestorableStructureCheckpoint::default()),
                    }
                } else if let Some(payload) = payload.strip_prefix(b"SCv2") {
                    match bincode::deserialize::<StructureClosedCandleCheckpoint>(payload) {
                        Ok(checkpoint) => checkpoint,
                        Err(_) => return Ok(RestorableStructureCheckpoint::default()),
                    }
                } else {
                    return Ok(RestorableStructureCheckpoint::default());
                };
                checkpoint.symbol = symbol.clone();
                checkpoint.closed_bar_epoch = u64::try_from(epoch).unwrap_or_default();
                checkpoint.closed_bar_cursor = u64::try_from(cursor).unwrap_or_default();
                if !checkpoint.is_valid() {
                    return Ok(RestorableStructureCheckpoint::default());
                }
                candles.push(checkpoint);
            }
            Ok(RestorableStructureCheckpoint {
                identity: Some(identity),
                model,
                candles,
            })
        })
        .await
        .map_err(|error| anyhow::anyhow!("structure checkpoint read task failed: {error}"))?
    }

    /// Persist candle, optional periodic full model snapshot and source identity atomically.
    /// This ACK is the publication boundary for identity continuity after a restart.
    pub async fn persist_structure_checkpoint(
        &self,
        identity: &StructureIdentityCheckpoint,
        candle: Option<&StructureClosedCandleCheckpoint>,
        model: Option<&StructureModelCheckpoint>,
    ) -> Result<()> {
        if !valid_structure_identity_checkpoint(identity) {
            anyhow::bail!("invalid structure identity checkpoint");
        }
        if candle.is_some_and(|candle| {
            !candle.is_valid()
                || candle.symbol != identity.symbol
                || Some(candle.closed_bar_epoch) != identity.closed_bar_epoch
                || Some(candle.closed_bar_cursor) != identity.closed_bar_cursor
        }) {
            anyhow::bail!("misaligned structure candle/identity checkpoint");
        }
        if model.is_some_and(|model| {
            !model.is_valid()
                || model.symbol != identity.symbol
                || Some(model.closed_bar_epoch) != identity.closed_bar_epoch
                || Some(model.closed_bar_cursor) != identity.closed_bar_cursor
                || candle.is_none()
        }) {
            anyhow::bail!("misaligned structure model/identity checkpoint");
        }
        if candle.is_some()
            && identity.closed_bar_cursor.is_some_and(|cursor| {
                cursor >= STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS
                    && cursor % STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS == 0
            })
            && model.is_none()
        {
            anyhow::bail!(
                "structure model checkpoint rejected: reason=missing_required_periodic_model symbol={} epoch={:?} cursor={:?}",
                identity.symbol,
                identity.closed_bar_epoch,
                identity.closed_bar_cursor
            );
        }
        self.send_write(WriteOperation::StructureCheckpoint {
            identity: identity.clone(),
            candle: candle.cloned(),
            model: model.cloned(),
        })
        .await
    }

    /// Persist and await the existing single-writer transaction ACK before publishing IDs.
    pub async fn persist_structure_identity_checkpoint(
        &self,
        checkpoint: &StructureIdentityCheckpoint,
    ) -> Result<()> {
        let payload = serde_json::to_vec(checkpoint)?;
        if payload.len() > MAX_STRUCTURE_IDENTITY_CHECKPOINT_BYTES
            || checkpoint.symbol.trim().is_empty()
            || checkpoint.symbol.len() > 32
            || !valid_structure_identity_checkpoint(checkpoint)
        {
            anyhow::bail!("invalid or oversized structure identity checkpoint");
        }
        self.send_write(WriteOperation::StructureIdentityCheckpoint(
            checkpoint.clone(),
        ))
        .await
    }

    pub async fn persist_scout_checkpoints(&self, rows: Vec<(String, u64, String)>) -> Result<()> {
        for chunk in rows.chunks(128) {
            self.send_write(WriteOperation::ScoutCheckpoints(chunk.to_vec()))
                .await?;
        }
        Ok(())
    }

    pub async fn delete_scout_checkpoint(&self, decision_id: String) -> Result<()> {
        self.send_write(WriteOperation::ScoutCheckpointDelete(decision_id))
            .await
    }

    pub async fn load_scout_checkpoint(&self, id: &str) -> Result<Option<String>> {
        let path = self.path.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let connection = Self::open_database_path(&path)?;
            let mut statement = connection
                .prepare("SELECT payload FROM scout_compact_checkpoints WHERE decision_id=?1")?;
            let mut rows = statement.query([id])?;
            Ok(match rows.next()? {
                Some(row) => Some(row.get(0)?),
                None => None,
            })
        })
        .await?
    }
}

impl SignalStore {
    pub async fn append(&self, snapshot: &SignalSnapshot) -> Result<()> {
        self.append_record(StoredSignalRecord::Snapshot(snapshot.clone()))
            .await
    }

    pub async fn append_outcome(&self, outcome: &SignalOutcome) -> Result<()> {
        self.append_record(StoredSignalRecord::Outcome(outcome.clone()))
            .await
    }

    pub async fn append_evaluation(&self, evaluation: &SignalEvaluation) -> Result<()> {
        self.append_records(evaluation_records(evaluation)).await
    }

    async fn append_record(&self, record: StoredSignalRecord) -> Result<()> {
        self.append_records(vec![record]).await
    }

    pub async fn append_records(&self, records: Vec<StoredSignalRecord>) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        self.send_write(WriteOperation::Records(records)).await
    }

    async fn send_write(&self, operation: WriteOperation) -> Result<()> {
        let (ack, result) = oneshot::channel();
        self.writer
            .send(WriteRequest { operation, ack })
            .await
            .map_err(|_| anyhow::anyhow!("signal database writer stopped"))?;
        result
            .await
            .map_err(|_| anyhow::anyhow!("signal database writer dropped acknowledgement"))?
            .map_err(|error| anyhow::anyhow!(error))
    }
}

fn evaluation_records(evaluation: &SignalEvaluation) -> Vec<StoredSignalRecord> {
    vec![StoredSignalRecord::Evaluation(evaluation.clone())]
}

#[cfg(test)]
mod evaluation_write_tests {
    use super::*;

    #[test]
    fn new_evaluation_records_omit_historical_extrema_and_legacy_bincode_decodes() {
        let evaluation = SignalEvaluation {
            symbol: "BTC-USDT".into(),
            signal_timestamp: 10_000,
            evaluated_timestamp: 11_000,
            horizon_seconds: 1,
            signal_direction: "bullish".into(),
            signal_score: 0.5,
            ranging_probability: None,
            reference_entry_price: 100.0,
            reference_exit_price: 101.0,
            entry_bid: Some(99.9),
            entry_ask: Some(100.1),
            entry_quote_timestamp: Some(10_000),
            exit_bid: Some(100.9),
            exit_ask: Some(101.1),
            exit_quote_timestamp: Some(11_000),
            taker_fee_rate: 0.001,
            long_gross_percent: 1.0,
            short_gross_percent: -1.0,
            long_net_percent: Some(0.8),
            short_net_percent: Some(-1.2),
            path_high: 101.0,
            path_high_timestamp: 11_000,
            path_low: 100.0,
            path_low_timestamp: 10_000,
            long_time_to_positive_net_seconds: None,
            short_time_to_positive_net_seconds: None,
            scout_path_evidence: None,
        };

        let records = evaluation_records(&evaluation);
        assert_eq!(records.len(), 1);
        assert!(matches!(
            records.as_slice(),
            [StoredSignalRecord::Evaluation(_)]
        ));

        let compressed = compress_record(&records[0]).unwrap();
        let mut payload = Vec::new();
        MultiGzDecoder::new(compressed.as_slice())
            .read_to_end(&mut payload)
            .unwrap();
        assert!(payload.starts_with(b"SEv2"));
        let persisted: serde_json::Value = serde_json::from_slice(&payload[4..]).unwrap();
        for field in [
            "path_high",
            "path_high_timestamp",
            "path_low",
            "path_low_timestamp",
        ] {
            assert!(persisted.get(field).is_none(), "persisted {field}");
        }

        let StoredSignalRecord::Evaluation(decoded_new) = deserialize_record(2, &payload).unwrap()
        else {
            panic!("new evaluation envelope decoded as another record kind");
        };
        assert_eq!(decoded_new.path_high, 0.0);
        assert_eq!(decoded_new.path_low, 0.0);

        let legacy_payload = bincode::serialize(&records[0]).unwrap();
        let StoredSignalRecord::Evaluation(decoded_legacy) =
            deserialize_record(2, &legacy_payload).unwrap()
        else {
            panic!("legacy evaluation decoded as another record kind");
        };
        assert_eq!(decoded_legacy.path_high, 0.0);
        assert_eq!(decoded_legacy.path_high_timestamp, 0);
        assert_eq!(decoded_legacy.path_low, 0.0);
        assert_eq!(decoded_legacy.path_low_timestamp, 0);
    }
}

#[cfg(test)]
mod structure_identity_checkpoint_tests {
    use super::*;

    fn test_audit_database_path(signal_path: &PathBuf) -> PathBuf {
        let stem = signal_path
            .file_stem()
            .expect("test signal database has a file stem")
            .to_string_lossy();
        signal_path.with_file_name(format!("{stem}-audit.sqlite"))
    }

    fn test_store(path: PathBuf) -> SignalStore {
        let connection = SignalStore::open_database_at(&path).unwrap();
        let (writer, receiver) = mpsc::channel(16);
        tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));
        let audit_path = test_audit_database_path(&path);
        let audit_connection = SignalStore::open_audit_database_at(&audit_path).unwrap();
        let (audit_writer, audit_receiver) = mpsc::channel(2);
        tokio::task::spawn_blocking(move || run_database_writer(audit_connection, audit_receiver));
        SignalStore {
            path,
            audit_path,
            writer,
            audit_writer: audit_writer.into(),
            best_cache: Arc::new(Mutex::new(None)),
            execution_quality_cache: Arc::new(Mutex::new(None)),
            decision_quality_cache: Arc::new(Mutex::new(None)),
            calibration_records_cache: Arc::new(Mutex::new(None)),
            historical_audit_reads: Arc::new(HistoricalAuditReadControl::default()),
            ui_snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    fn checkpoint() -> StructureIdentityCheckpoint {
        StructureIdentityCheckpoint {
            version: 1,
            symbol: "BTC-USDT".into(),
            watermark: 1,
            closed_bar_epoch: Some(1),
            closed_bar_cursor: Some(1),
            occurrences: vec![mint_structure_occurrence_identity("REV-2BAR:v1").unwrap()],
        }
    }

    #[tokio::test]
    async fn checkpoint_ack_precedes_readable_restart_state_and_bad_payload_fails_closed() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-structure-id-{unique}.sqlite"));
        let store = test_store(path.clone());
        assert_eq!(
            store
                .load_structure_identity_checkpoint("BTC-USDT")
                .await
                .unwrap(),
            None
        );
        let expected = checkpoint();
        store
            .persist_structure_identity_checkpoint(&expected)
            .await
            .unwrap();
        assert_eq!(
            store
                .load_structure_identity_checkpoint("BTC-USDT")
                .await
                .unwrap(),
            Some(expected)
        );
        assert_eq!(
            store
                .load_structure_identity_checkpoint("ETH-USDT")
                .await
                .unwrap(),
            None
        );

        let connection = Connection::open(&path).unwrap();
        connection
            .execute(
                "UPDATE structure_identity_checkpoint SET payload=?1 WHERE symbol='BTC-USDT'",
                [vec![0xff, 0x00]],
            )
            .unwrap();
        assert_eq!(
            store
                .load_structure_identity_checkpoint("BTC-USDT")
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn scout_operational_checkpoint_recovers_after_restart_and_can_be_retired() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-scout-checkpoint-{unique}.sqlite"));
        let saved_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let payload = format!(
            r#"[{{"sample_id":"scout-1","symbol":"BTC-USDT","timestamp":1000,"direction":"bullish","base_price":100.0,"horizon_seconds":60,"scout_observation_only":true,"scout_excursion":{{"maximum_favorable_excursion_percent":0.4,"maximum_adverse_excursion_percent":-0.2,"continuity_uncertain":false,"checkpoint_at_ms":{saved_at}}}}}]"#
        );
        assert!(!payload.contains("sample_count"));
        assert!(!payload.contains("source_timestamp"));
        assert!(!payload.contains("maximum_gap_ms"));
        let store = test_store(path.clone());
        store
            .persist_scout_checkpoints(vec![("scout-1".to_owned(), saved_at, payload.clone())])
            .await
            .unwrap();
        assert_eq!(
            store.load_scout_checkpoint("scout-1").await.unwrap(),
            Some(payload.clone())
        );
        drop(store);

        let reopened = test_store(path.clone());
        assert_eq!(
            reopened.load_scout_checkpoint("scout-1").await.unwrap(),
            Some(payload)
        );
        reopened
            .delete_scout_checkpoint("scout-1".to_owned())
            .await
            .unwrap();
        assert_eq!(
            reopened.load_scout_checkpoint("scout-1").await.unwrap(),
            None
        );
        drop(reopened);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn failed_writer_ack_rejects_checkpoint_persistence() {
        let (writer, receiver) = mpsc::channel(1);
        drop(receiver);
        let store = SignalStore {
            path: PathBuf::from("unused.sqlite"),
            audit_path: PathBuf::from("unused-audit.sqlite"),
            writer,
            audit_writer: mpsc::channel(1).0.into(),
            best_cache: Arc::new(Mutex::new(None)),
            execution_quality_cache: Arc::new(Mutex::new(None)),
            decision_quality_cache: Arc::new(Mutex::new(None)),
            calibration_records_cache: Arc::new(Mutex::new(None)),
            historical_audit_reads: Arc::new(HistoricalAuditReadControl::default()),
            ui_snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
        };
        assert!(
            store
                .persist_structure_identity_checkpoint(&checkpoint())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn missing_periodic_model_is_rejected_before_shared_writer_with_identity_context() {
        use crate::market_structure::Candle;

        let identity = StructureIdentityCheckpoint {
            version: 1,
            symbol: "BTC-USDT".into(),
            watermark: 0,
            closed_bar_epoch: Some(64),
            closed_bar_cursor: Some(64),
            occurrences: Vec::new(),
        };
        let candle = StructureClosedCandleCheckpoint {
            symbol: identity.symbol.clone(),
            closed_bar_epoch: 64,
            closed_bar_cursor: 64,
            candle: Candle {
                open_time_ms: 0,
                close_time_ms: 59_999,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0,
                volume: 1.0,
                signed_flow: None,
                closed: true,
            },
            source_lineage_complete: false,
            source_records: Vec::new(),
        };
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-missing-model-{unique}.sqlite"));
        let store = test_store(path.clone());

        let error = store
            .persist_structure_checkpoint(&identity, Some(&candle), None)
            .await
            .expect_err("64-bar boundary cannot be acknowledged without its model");
        let message = format!("{error:#}");
        assert!(message.contains("reason=missing_required_periodic_model"));
        assert!(message.contains("symbol=BTC-USDT"));
        assert!(message.contains("epoch=Some(64)"));
        assert!(message.contains("cursor=Some(64)"));

        // The deterministic rejection is a preflight result, not a shared-writer ACK.
        let connection = Connection::open(&path).unwrap();
        let identity_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM structure_identity_checkpoint WHERE symbol='BTC-USDT'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(identity_count, 0);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
        let _ = std::fs::remove_file(audit_database_path(&path));
    }

    #[tokio::test]
    async fn durable_invalidation_sentinel_clears_only_derived_checkpoint_state() {
        use crate::market_structure::Candle;

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-structure-reset-{unique}.sqlite"));
        let audit_path = test_audit_database_path(&path);
        let audit_connection = SignalStore::open_audit_database_at(&audit_path).unwrap();
        audit_connection
            .execute(
                "INSERT INTO auto_trader_audit(decision_id, stage, timestamp, symbol, payload)
                 VALUES ('preserved', 'test', 1, 'BTC-USDT', X'01')",
                [],
            )
            .unwrap();
        drop(audit_connection);
        let store = test_store(path.clone());
        let candle = StructureClosedCandleCheckpoint {
            symbol: "BTC-USDT".into(),
            closed_bar_epoch: 1,
            closed_bar_cursor: 1,
            candle: Candle {
                open_time_ms: 0,
                close_time_ms: 59_999,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0,
                volume: 1.0,
                signed_flow: None,
                closed: true,
            },
            source_lineage_complete: false,
            source_records: Vec::new(),
        };
        let identity = StructureIdentityCheckpoint {
            version: 1,
            symbol: "BTC-USDT".into(),
            watermark: 12,
            closed_bar_epoch: Some(1),
            closed_bar_cursor: Some(1),
            occurrences: Vec::new(),
        };
        store
            .persist_structure_checkpoint(&identity, Some(&candle), None)
            .await
            .unwrap();

        let signal_connection = Connection::open(&path).unwrap();
        signal_connection
            .execute(
                "INSERT INTO signal_records(timestamp, kind, payload) VALUES (1, 1, X'01')",
                [],
            )
            .unwrap();
        signal_connection
            .execute(
                "INSERT INTO structure_model_checkpoint(
                    symbol, version, closed_bar_epoch, closed_bar_cursor,
                    close_time_ms, sha256, model_bytes, updated_at_ms
                 ) VALUES ('BTC-USDT', 2, 1, 1, 59999, 'invalid-test-only', X'01', 1)",
                [],
            )
            .unwrap();
        drop(signal_connection);
        let sentinel = StructureIdentityCheckpoint {
            version: 1,
            symbol: "BTC-USDT".into(),
            watermark: 12,
            closed_bar_epoch: Some(0),
            closed_bar_cursor: Some(0),
            occurrences: Vec::new(),
        };
        store
            .persist_structure_checkpoint(&sentinel, None, None)
            .await
            .unwrap();

        assert_eq!(
            store
                .load_structure_identity_checkpoint("BTC-USDT")
                .await
                .unwrap(),
            None,
            "the sentinel represents unknown identity, not a source-issued cursor"
        );
        let restored = store.load_structure_checkpoint("BTC-USDT").await.unwrap();
        assert_eq!(restored.identity, Some(sentinel));
        assert!(restored.model.is_none());
        assert!(restored.candles.is_empty());
        let mut restarted = SignalEngine::default();
        assert!(restarted.restore_structure_checkpoint("BTC-USDT", restored));
        assert_eq!(restarted.structure_closed_bar_cursor, None);
        assert_eq!(restarted.structure_identity_watermark, 12);
        assert_eq!(
            restarted.structure_input_availability,
            Some(crate::market_structure::Availability::OutOfOrder)
        );
        assert_eq!(restarted.structure_clean_bars_since_reset, 0);

        let signal_connection = Connection::open(&path).unwrap();
        let signal_count: i64 = signal_connection
            .query_row("SELECT COUNT(*) FROM signal_records", [], |row| row.get(0))
            .unwrap();
        let tail_count: i64 = signal_connection
            .query_row(
                "SELECT COUNT(*) FROM structure_closed_candle_tail WHERE symbol='BTC-USDT'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let model_count: i64 = signal_connection
            .query_row(
                "SELECT COUNT(*) FROM structure_model_checkpoint WHERE symbol='BTC-USDT'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(signal_count, 1);
        assert_eq!(tail_count, 0);
        assert_eq!(model_count, 0);
        let audit_connection = Connection::open(&store.audit_path).unwrap();
        let audit_count: i64 = audit_connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='preserved'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(audit_count, 1);

        store
            .persist_structure_checkpoint(&identity, Some(&candle), None)
            .await
            .unwrap();
        let reseeded = store.load_structure_checkpoint("BTC-USDT").await.unwrap();
        assert_eq!(reseeded.identity, Some(identity));
        assert_eq!(reseeded.candles, vec![candle]);
        assert!(reseeded.model.is_none());
        let signal_connection = Connection::open(&path).unwrap();
        let signal_count: i64 = signal_connection
            .query_row("SELECT COUNT(*) FROM signal_records", [], |row| row.get(0))
            .unwrap();
        assert_eq!(signal_count, 1);
        let audit_connection = Connection::open(&store.audit_path).unwrap();
        let audit_count: i64 = audit_connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='preserved'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(audit_count, 1);

        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
        let _ = std::fs::remove_file(audit_database_path(&path));
    }

    #[tokio::test]
    async fn legacy_candle_payload_restores_with_unknown_source_lineage() {
        use crate::market_structure::Candle;

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-legacy-candle-{unique}.sqlite"));
        let store = test_store(path.clone());
        let identity = StructureIdentityCheckpoint {
            version: 1,
            symbol: "BTC-USDT".into(),
            watermark: 0,
            closed_bar_epoch: Some(1),
            closed_bar_cursor: Some(1),
            occurrences: Vec::new(),
        };
        store
            .persist_structure_checkpoint(&identity, None, None)
            .await
            .unwrap();
        let legacy_magic_timestamp = u64::from_le_bytes(*b"SCv2\0\0\0\0");
        let candle = Candle {
            open_time_ms: legacy_magic_timestamp,
            close_time_ms: legacy_magic_timestamp + 59_999,
            open: 100.0,
            high: 101.0,
            low: 99.0,
            close: 100.5,
            volume: 1.0,
            signed_flow: Some(0.5),
            closed: true,
        };
        let legacy_payload = bincode::serialize(&candle).unwrap();
        assert_eq!(legacy_payload.len(), 66);
        assert_eq!(&legacy_payload[..4], b"SCv2");
        Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO structure_closed_candle_tail
                    (symbol, closed_bar_epoch, closed_bar_cursor, candle_bytes)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params!["BTC-USDT", 1_i64, 1_i64, legacy_payload],
            )
            .unwrap();

        let restored = store.load_structure_checkpoint("BTC-USDT").await.unwrap();
        assert_eq!(restored.candles.len(), 1);
        assert_eq!(restored.candles[0].candle, candle);
        assert!(!restored.candles[0].source_lineage_complete);
        assert!(restored.candles[0].source_records.is_empty());
    }

    #[tokio::test]
    async fn full_model_checkpoint_and_contiguous_tail_restore_after_sqlite_restart() {
        use crate::market_structure::{Candle, Config, MarketStructureModel};

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("insights-structure-model-{unique}.sqlite"));
        let store = test_store(path.clone());
        let mut model = MarketStructureModel::new(Config::default());
        let mut latest_candle = None;
        let mut expected_inside_bar_episode = None;
        for cursor in 1..=65_u64 {
            let phase = (cursor % 19) as f64;
            let open = 100.0 + phase * 0.1;
            let candle = match cursor {
                62 => Candle {
                    open_time_ms: (cursor - 1) * 60_000,
                    close_time_ms: cursor * 60_000 - 1,
                    open: 95.0,
                    high: 100.0,
                    low: 90.0,
                    close: 95.0,
                    volume: 10.0,
                    signed_flow: None,
                    closed: true,
                },
                63 => Candle {
                    open_time_ms: (cursor - 1) * 60_000,
                    close_time_ms: cursor * 60_000 - 1,
                    open: 95.0,
                    high: 98.0,
                    low: 92.0,
                    close: 96.0,
                    volume: 10.0,
                    signed_flow: None,
                    closed: true,
                },
                64 => Candle {
                    open_time_ms: (cursor - 1) * 60_000,
                    close_time_ms: cursor * 60_000 - 1,
                    open: 97.0,
                    high: 102.0,
                    low: 94.0,
                    close: 101.0,
                    volume: 10.0,
                    signed_flow: None,
                    closed: true,
                },
                _ => Candle {
                    open_time_ms: (cursor - 1) * 60_000,
                    close_time_ms: cursor * 60_000 - 1,
                    open,
                    high: open + 1.0,
                    low: open - 1.0,
                    close: open + if cursor % 2 == 0 { 0.2 } else { -0.2 },
                    volume: 10.0 + phase,
                    signed_flow: Some(if cursor % 2 == 0 { 0.3 } else { -0.3 }),
                    closed: true,
                },
            };
            if (62..=64).contains(&cursor) {
                model.update_with_source_lineage(
                    candle,
                    vec![SourceRecordIdentity {
                        producer_namespace: "feed.okx.trade".into(),
                        source_epoch: "storage-restart-1".into(),
                        record_id: format!("trade-episode-{cursor}"),
                    }],
                    true,
                );
            } else {
                model.update(candle);
            }
            if cursor == 64 {
                expected_inside_bar_episode = model
                    .snapshot_at(candle.close_time_ms)
                    .continuations
                    .into_iter()
                    .find(|assessment| assessment.detector_id == "CONT-IB:v1")
                    .and_then(|assessment| assessment.producer_episode);
                assert!(expected_inside_bar_episode.is_some());
            }
            latest_candle = Some(candle);
            let identity = StructureIdentityCheckpoint {
                version: 1,
                symbol: "BTC-USDT".into(),
                watermark: 0,
                closed_bar_epoch: Some(cursor),
                closed_bar_cursor: Some(cursor),
                occurrences: Vec::new(),
            };
            let source_records = if cursor == 65 {
                (0..64)
                    .map(|index| SourceRecordIdentity {
                        producer_namespace: "n".repeat(128),
                        source_epoch: "e".repeat(128),
                        record_id: format!("{index:04}{}", "r".repeat(124)),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let candle_checkpoint = StructureClosedCandleCheckpoint {
                symbol: "BTC-USDT".into(),
                closed_bar_epoch: cursor,
                closed_bar_cursor: cursor,
                candle,
                source_lineage_complete: cursor == 65,
                source_records,
            };
            if cursor == 65 {
                let payload_bytes = bincode::serialize(&candle_checkpoint).unwrap().len();
                assert!(payload_bytes > 256);
                assert!(payload_bytes <= 32 * 1024);
            }
            let model_checkpoint = if cursor % STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS == 0 {
                let raw_model = model.checkpoint_bytes().unwrap();
                let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
                encoder.write_all(&raw_model).unwrap();
                let model_bytes = encoder.finish().unwrap();
                let close_time_ms = candle.close_time_ms;
                Some(StructureModelCheckpoint {
                    version: STRUCTURE_MODEL_CHECKPOINT_VERSION,
                    symbol: "BTC-USDT".into(),
                    closed_bar_epoch: cursor,
                    closed_bar_cursor: cursor,
                    close_time_ms,
                    sha256: structure_model_checkpoint_digest(
                        STRUCTURE_MODEL_CHECKPOINT_VERSION,
                        "BTC-USDT",
                        cursor,
                        cursor,
                        close_time_ms,
                        &model_bytes,
                    ),
                    model_bytes,
                })
            } else {
                None
            };
            store
                .persist_structure_checkpoint(
                    &identity,
                    Some(&candle_checkpoint),
                    model_checkpoint.as_ref(),
                )
                .await
                .unwrap();
        }

        // The store reads through a fresh SQLite connection; the SignalEngine is also new.
        let restored = store.load_structure_checkpoint("BTC-USDT").await.unwrap();
        assert_eq!(
            restored.identity.as_ref().unwrap().closed_bar_cursor,
            Some(65)
        );
        assert_eq!(
            restored.identity.as_ref().unwrap().closed_bar_epoch,
            Some(65)
        );
        assert_eq!(restored.model.as_ref().unwrap().closed_bar_cursor, 64);
        assert_eq!(restored.model.as_ref().unwrap().closed_bar_epoch, 64);
        assert_eq!(restored.candles.len(), 1);
        assert_eq!(restored.candles[0].closed_bar_cursor, 65);
        assert_eq!(restored.candles[0].closed_bar_epoch, 65);
        assert_eq!(restored.candles[0].symbol, "BTC-USDT");
        assert!(restored.candles[0].source_lineage_complete);
        assert_eq!(restored.candles[0].source_records.len(), 64);
        assert!(
            restored.candles[0]
                .source_records
                .iter()
                .all(SourceRecordIdentity::is_valid)
        );
        assert_eq!(
            restored.model.as_ref().unwrap().close_time_ms,
            64 * 60_000 - 1
        );
        assert_eq!(restored.candles[0].candle.close_time_ms, 65 * 60_000 - 1);
        let mut restarted = SignalEngine::default();
        assert!(restarted.restore_structure_checkpoint("BTC-USDT", restored));
        let close_time_ms = latest_candle.unwrap().close_time_ms;
        assert_eq!(
            restarted.structure_model.snapshot_at(close_time_ms),
            model.snapshot_at(close_time_ms)
        );
        let restored_episode = restarted
            .structure_model
            .snapshot_at(64 * 60_000 - 1)
            .continuations
            .into_iter()
            .find(|assessment| assessment.detector_id == "CONT-IB:v1")
            .and_then(|assessment| assessment.producer_episode);
        assert_eq!(restored_episode, expected_inside_bar_episode);
    }
}
