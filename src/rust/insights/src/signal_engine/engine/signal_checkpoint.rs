const STRUCTURE_MODEL_CHECKPOINT_VERSION: u16 = 2;
const STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS: u64 = 64;
const MAX_STRUCTURE_MODEL_RAW_BYTES: usize = 32 * 1024 * 1024;
// DEFLATE's conservative compressBound expansion plus gzip framing (12 bytes beyond
// zlib framing), matching the raw-model bound in MarketStructureModel::checkpoint_bytes.
const MAX_STRUCTURE_MODEL_CHECKPOINT_BYTES: usize = MAX_STRUCTURE_MODEL_RAW_BYTES
    + (MAX_STRUCTURE_MODEL_RAW_BYTES >> 12)
    + (MAX_STRUCTURE_MODEL_RAW_BYTES >> 14)
    + (MAX_STRUCTURE_MODEL_RAW_BYTES >> 25)
    + 25;

#[derive(Clone, Debug, PartialEq, Eq)]
enum StructureModelCheckpointUnavailable {
    MissingEpoch,
    MissingCursor,
    ZeroCursor,
    NotPeriodicBoundary,
    MissingClosedBarTimestamp,
    InvalidOrUnserializableModelState,
    CompressionFailed,
    InvalidEnvelope {
        reason: &'static str,
        compressed_bytes: usize,
    },
}

impl StructureModelCheckpointUnavailable {
    fn reason(&self) -> &'static str {
        match self {
            Self::MissingEpoch => "missing_epoch",
            Self::MissingCursor => "missing_cursor",
            Self::ZeroCursor => "zero_cursor",
            Self::NotPeriodicBoundary => "not_periodic_boundary",
            Self::MissingClosedBarTimestamp => "missing_closed_bar_timestamp",
            Self::InvalidOrUnserializableModelState => "invalid_or_unserializable_model_state",
            Self::CompressionFailed => "compression_failed",
            Self::InvalidEnvelope { reason, .. } => reason,
        }
    }

    fn compressed_bytes(&self) -> Option<usize> {
        match self {
            Self::InvalidEnvelope {
                compressed_bytes, ..
            } => Some(*compressed_bytes),
            _ => None,
        }
    }
}

fn report_structure_model_checkpoint_unavailable(
    symbol: &str,
    epoch: Option<u64>,
    cursor: Option<u64>,
    reason: &'static str,
    compressed_bytes: Option<usize>,
) {
    use std::sync::atomic::{AtomicU64, Ordering};

    static REJECTIONS: AtomicU64 = AtomicU64::new(0);
    let count = REJECTIONS.fetch_add(1, Ordering::Relaxed) + 1;
    // Checkpoint failures are fail-closed, but diagnostics remain bounded if many symbols
    // reach the same invalid model boundary concurrently.
    if count <= 32 || count % 10_000 == 0 {
        crate::service_log!(
            "ERROR",
            "Structure model checkpoint unavailable: reason={} symbol={} epoch={:?} cursor={:?} compressed_bytes={:?} bounded_rejection_count={}",
            reason,
            symbol,
            epoch,
            cursor,
            compressed_bytes,
            count
        );
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StructureModelCheckpoint {
    pub version: u16,
    pub symbol: String,
    pub closed_bar_epoch: u64,
    pub closed_bar_cursor: u64,
    pub close_time_ms: u64,
    pub sha256: String,
    pub model_bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StructureClosedCandleCheckpoint {
    pub symbol: String,
    pub closed_bar_epoch: u64,
    pub closed_bar_cursor: u64,
    pub candle: crate::market_structure::Candle,
    /// Exact producer-owned source records for this candle; absent lineage is
    /// explicit and legacy checkpoints deserialize as incomplete.
    #[serde(default)]
    pub source_lineage_complete: bool,
    #[serde(default)]
    pub source_records: Vec<SourceRecordIdentity>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RestorableStructureCheckpoint {
    pub identity: Option<StructureIdentityCheckpoint>,
    pub model: Option<StructureModelCheckpoint>,
    pub candles: Vec<StructureClosedCandleCheckpoint>,
}

fn structure_model_checkpoint_digest(
    version: u16,
    symbol: &str,
    epoch: u64,
    cursor: u64,
    close_time_ms: u64,
    model_bytes: &[u8],
) -> String {
    let mut digest = Sha256::new();
    digest.update(version.to_be_bytes());
    digest.update((symbol.len() as u64).to_be_bytes());
    digest.update(symbol.as_bytes());
    digest.update(epoch.to_be_bytes());
    digest.update(cursor.to_be_bytes());
    digest.update(close_time_ms.to_be_bytes());
    digest.update((model_bytes.len() as u64).to_be_bytes());
    digest.update(model_bytes);
    format!("{:x}", digest.finalize())
}

impl StructureModelCheckpoint {
    fn is_valid(&self) -> bool {
        self.invalid_reason().is_none()
    }

    fn invalid_reason(&self) -> Option<&'static str> {
        if self.version != STRUCTURE_MODEL_CHECKPOINT_VERSION {
            return Some("invalid_checkpoint_version");
        }
        if self.symbol.trim().is_empty() || self.symbol.len() > 32 || !self.symbol.is_ascii() {
            return Some("invalid_checkpoint_symbol");
        }
        if self.closed_bar_epoch == 0 || self.closed_bar_epoch > i64::MAX as u64 {
            return Some("invalid_checkpoint_epoch");
        }
        if self.closed_bar_cursor == 0 || self.closed_bar_cursor > i64::MAX as u64 {
            return Some("invalid_checkpoint_cursor");
        }
        if self.close_time_ms == 0 || self.close_time_ms > i64::MAX as u64 {
            return Some("invalid_checkpoint_close_time");
        }
        if self.model_bytes.is_empty() {
            return Some("empty_compressed_model");
        }
        if self.model_bytes.len() > MAX_STRUCTURE_MODEL_CHECKPOINT_BYTES {
            return Some("compressed_model_exceeds_derived_gzip_bound");
        }
        if self.sha256
            != structure_model_checkpoint_digest(
                self.version,
                &self.symbol,
                self.closed_bar_epoch,
                self.closed_bar_cursor,
                self.close_time_ms,
                &self.model_bytes,
            )
        {
            return Some("checkpoint_digest_mismatch");
        }
        None
    }

    fn model(&self) -> Option<crate::market_structure::MarketStructureModel> {
        if !self.is_valid() {
            return None;
        }
        let decoder = MultiGzDecoder::new(self.model_bytes.as_slice());
        let mut raw = Vec::new();
        decoder
            .take(MAX_STRUCTURE_MODEL_RAW_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .ok()?;
        (raw.len() <= MAX_STRUCTURE_MODEL_RAW_BYTES)
            .then(|| crate::market_structure::MarketStructureModel::from_checkpoint_bytes(&raw))
            .flatten()
    }
}

impl StructureClosedCandleCheckpoint {
    fn is_valid(&self) -> bool {
        !self.symbol.trim().is_empty()
            && self.symbol.len() <= 32
            && self.symbol.is_ascii()
            && self.closed_bar_epoch > 0
            && self.closed_bar_cursor > 0
            && self.closed_bar_epoch <= i64::MAX as u64
            && self.closed_bar_cursor <= i64::MAX as u64
            && self.candle.closed
            && self.candle.open > 0.0
            && self.candle.high >= self.candle.open.max(self.candle.close)
            && self.candle.low > 0.0
            && self.candle.low <= self.candle.open.min(self.candle.close)
            && self.candle.volume >= 0.0
            && self.candle.close_time_ms > 0
            && self
                .candle
                .close_time_ms
                .saturating_sub(self.candle.open_time_ms)
                == 59_999
            && self.candle.open.is_finite()
            && self.candle.high.is_finite()
            && self.candle.low.is_finite()
            && self.candle.close.is_finite()
            && self.candle.volume.is_finite()
            && self.candle.signed_flow.is_none_or(f64::is_finite)
            && self.source_records.len() <= LIVE_BAR_SOURCE_RECORD_LIMIT
            && self
                .source_records
                .iter()
                .all(SourceRecordIdentity::is_valid)
            && (!self.source_lineage_complete || !self.source_records.is_empty())
    }
}

impl SignalEngine {
    pub fn take_structure_closed_candle_checkpoint(
        &mut self,
        symbol: &str,
    ) -> Option<StructureClosedCandleCheckpoint> {
        let candle = self.structure_checkpoint_candle.take()?;
        let checkpoint = StructureClosedCandleCheckpoint {
            symbol: symbol.to_owned(),
            closed_bar_epoch: self.structure_closed_bar_epoch?,
            closed_bar_cursor: self.structure_closed_bar_cursor?,
            candle,
            source_lineage_complete: self.structure_checkpoint_lineage_complete,
            source_records: std::mem::take(&mut self.structure_checkpoint_source_records),
        };
        checkpoint.is_valid().then_some(checkpoint)
    }

    pub fn structure_model_checkpoint(&self, symbol: &str) -> Option<StructureModelCheckpoint> {
        match self.structure_model_checkpoint_with_reason(symbol) {
            Ok(checkpoint) => Some(checkpoint),
            Err(reason) => {
                let cursor = self.structure_closed_bar_cursor;
                let periodic_boundary = cursor.is_some_and(|cursor| {
                    cursor > 0 && cursor % STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS == 0
                });
                if periodic_boundary {
                    report_structure_model_checkpoint_unavailable(
                        symbol,
                        self.structure_closed_bar_epoch,
                        cursor,
                        reason.reason(),
                        reason.compressed_bytes(),
                    );
                }
                None
            }
        }
    }

    fn structure_model_checkpoint_with_reason(
        &self,
        symbol: &str,
    ) -> std::result::Result<StructureModelCheckpoint, StructureModelCheckpointUnavailable> {
        let epoch = self
            .structure_closed_bar_epoch
            .ok_or(StructureModelCheckpointUnavailable::MissingEpoch)?;
        let cursor = self
            .structure_closed_bar_cursor
            .ok_or(StructureModelCheckpointUnavailable::MissingCursor)?;
        if cursor == 0 {
            return Err(StructureModelCheckpointUnavailable::ZeroCursor);
        }
        if cursor % STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS != 0 {
            return Err(StructureModelCheckpointUnavailable::NotPeriodicBoundary);
        }
        let close_time_ms = self
            .structure_model
            .status()
            .last_closed_at_ms
            .ok_or(StructureModelCheckpointUnavailable::MissingClosedBarTimestamp)?;
        let raw_model = self
            .structure_model
            .checkpoint_bytes()
            .ok_or(StructureModelCheckpointUnavailable::InvalidOrUnserializableModelState)?;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder
            .write_all(&raw_model)
            .map_err(|_| StructureModelCheckpointUnavailable::CompressionFailed)?;
        let model_bytes = encoder
            .finish()
            .map_err(|_| StructureModelCheckpointUnavailable::CompressionFailed)?;
        let checkpoint = StructureModelCheckpoint {
            version: STRUCTURE_MODEL_CHECKPOINT_VERSION,
            symbol: symbol.to_owned(),
            closed_bar_epoch: epoch,
            closed_bar_cursor: cursor,
            close_time_ms,
            sha256: structure_model_checkpoint_digest(
                STRUCTURE_MODEL_CHECKPOINT_VERSION,
                symbol,
                epoch,
                cursor,
                close_time_ms,
                &model_bytes,
            ),
            model_bytes,
        };
        if let Some(reason) = checkpoint.invalid_reason() {
            return Err(StructureModelCheckpointUnavailable::InvalidEnvelope {
                reason,
                compressed_bytes: checkpoint.model_bytes.len(),
            });
        }
        Ok(checkpoint)
    }

    /// Restore exact model state, replaying at most 63 durable closed bars before restoring
    /// detector identities. Any missing, stale, gapped, malformed or misaligned source state
    /// deliberately starts a new unknown-identity generation.
    pub fn restore_structure_checkpoint(
        &mut self,
        symbol: &str,
        checkpoint: RestorableStructureCheckpoint,
    ) -> bool {
        let Some(identity) = checkpoint.identity.filter(|identity| {
            identity.symbol == symbol && valid_structure_identity_checkpoint(identity)
        }) else {
            self.structure_model = crate::market_structure::MarketStructureModel::new(
                crate::market_structure::Config::default(),
            );
            self.restore_structure_identity_checkpoint(symbol, None);
            return checkpoint.candles.is_empty() && checkpoint.model.is_none();
        };
        let (target_epoch, target_cursor) =
            match (identity.closed_bar_epoch, identity.closed_bar_cursor) {
                (Some(0), Some(0)) if is_structure_checkpoint_invalidation_sentinel(&identity) => {
                    self.structure_model = crate::market_structure::MarketStructureModel::new(
                        crate::market_structure::Config::default(),
                    );
                    self.restore_structure_identity_checkpoint(symbol, None);
                    self.structure_identity_watermark = identity.watermark;
                    self.structure_input_availability =
                        Some(crate::market_structure::Availability::OutOfOrder);
                    self.structure_clean_bars_since_reset = 0;
                    self.structure_reset_generation =
                        self.structure_reset_generation.saturating_add(1);
                    return checkpoint.candles.is_empty() && checkpoint.model.is_none();
                }
                (Some(epoch), Some(cursor)) if epoch > 0 && cursor > 0 => (epoch, cursor),
                (None, None) => {
                    self.structure_model = crate::market_structure::MarketStructureModel::new(
                        crate::market_structure::Config::default(),
                    );
                    self.restore_structure_identity_checkpoint(symbol, None);
                    return checkpoint.candles.is_empty() && checkpoint.model.is_none();
                }
                _ => {
                    self.restore_structure_identity_checkpoint(symbol, None);
                    return false;
                }
            };

        let (mut model, mut epoch, mut cursor) = if let Some(saved) = checkpoint.model {
            if saved.symbol != symbol
                || saved.closed_bar_epoch > target_epoch
                || saved.closed_bar_cursor > target_cursor
                || saved.closed_bar_cursor == 0
                || target_epoch.saturating_sub(saved.closed_bar_epoch)
                    != target_cursor.saturating_sub(saved.closed_bar_cursor)
            {
                self.restore_structure_identity_checkpoint(symbol, None);
                return false;
            }
            let Some(model) = saved
                .model()
                .filter(|model| model.status().last_closed_at_ms == Some(saved.close_time_ms))
            else {
                self.restore_structure_identity_checkpoint(symbol, None);
                return false;
            };
            (model, saved.closed_bar_epoch, saved.closed_bar_cursor)
        } else {
            if target_cursor > STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS - 1 {
                self.restore_structure_identity_checkpoint(symbol, None);
                return false;
            }
            (
                crate::market_structure::MarketStructureModel::new(
                    crate::market_structure::Config::default(),
                ),
                0,
                0,
            )
        };

        for candle in checkpoint.candles {
            if !candle.is_valid()
                || candle.symbol != symbol
                || candle.closed_bar_epoch != epoch.saturating_add(1)
                || candle.closed_bar_cursor != cursor.saturating_add(1)
            {
                self.restore_structure_identity_checkpoint(symbol, None);
                return false;
            }
            let availability = model.update_with_source_lineage(
                candle.candle,
                candle.source_records.clone(),
                candle.source_lineage_complete,
            );
            if matches!(
                availability,
                crate::market_structure::Availability::InvalidInput
                    | crate::market_structure::Availability::OutOfOrder
            ) {
                self.restore_structure_identity_checkpoint(symbol, None);
                return false;
            }
            epoch = candle.closed_bar_epoch;
            cursor = candle.closed_bar_cursor;
        }
        if epoch != target_epoch
            || cursor != target_cursor
            || model.status().last_closed_at_ms.is_none()
        {
            self.restore_structure_identity_checkpoint(symbol, None);
            return false;
        }
        self.structure_model = model;
        self.restore_structure_identity_checkpoint(symbol, Some(identity));
        true
    }
}

#[cfg(test)]
mod signal_checkpoint_tests {
    use super::*;
    use crate::market_structure::StructureSnapshot;

    fn source_bar(index: u64) -> [(u64, f64); 4] {
        let start = 1_000 + index * 60_000;
        let wave = ((index as f64) * 0.31).sin();
        let open = 100.0 + wave * 4.0;
        let close = open + ((index as f64) * 0.53).sin() * 0.8;
        let high = open.max(close) + 0.75 + (index % 3) as f64 * 0.1;
        let low = open.min(close) - 0.9 - (index % 5) as f64 * 0.05;
        [
            (start + 1, open),
            (start + 10_000, high),
            (start + 30_000, low),
            (start + 55_000, close),
        ]
    }

    fn capture_closed_bar(
        engine: &mut SignalEngine,
        symbol: &str,
        candle_tail: &mut Vec<StructureClosedCandleCheckpoint>,
        model_checkpoint: &mut Option<StructureModelCheckpoint>,
    ) {
        if let Some(candle) = engine.take_structure_closed_candle_checkpoint(symbol) {
            candle_tail.push(candle);
            if let Some(checkpoint) = engine.structure_model_checkpoint(symbol) {
                *model_checkpoint = Some(checkpoint);
                candle_tail.clear();
            }
        }
    }

    fn send_bar(
        engine: &mut SignalEngine,
        symbol: &str,
        index: u64,
        candle_tail: &mut Vec<StructureClosedCandleCheckpoint>,
        model_checkpoint: &mut Option<StructureModelCheckpoint>,
    ) {
        for (timestamp, price) in source_bar(index) {
            engine.on_trade(
                timestamp,
                price,
                1.0 + (index % 7) as f64,
                price >= 100.0,
                Some(&format!("checkpoint-test-{index}-{timestamp}")),
            );
            capture_closed_bar(engine, symbol, candle_tail, model_checkpoint);
        }
    }

    #[test]
    fn full_model_checkpoint_plus_bounded_tail_restores_exact_event_time_state() {
        let symbol = "BTC-USDT";
        let mut uninterrupted = SignalEngine::default();
        uninterrupted.restore_structure_identity_checkpoint(symbol, None);
        let mut candle_tail = Vec::new();
        let mut model_checkpoint = None;
        for index in 0..=130 {
            send_bar(
                &mut uninterrupted,
                symbol,
                index,
                &mut candle_tail,
                &mut model_checkpoint,
            );
        }

        let identity = uninterrupted.structure_identity_checkpoint(symbol);
        let model_checkpoint = model_checkpoint.expect("cursor 128 has full model snapshot");
        assert_eq!(model_checkpoint.closed_bar_cursor, 128);
        assert_eq!(model_checkpoint.closed_bar_epoch, 128);
        assert_eq!(candle_tail.len(), 2);
        assert_eq!(candle_tail[0].closed_bar_cursor, 129);
        assert_eq!(candle_tail[1].closed_bar_cursor, 130);
        assert_eq!(candle_tail[0].closed_bar_epoch, 129);
        assert_eq!(candle_tail[1].closed_bar_epoch, 130);
        assert_eq!(identity.closed_bar_cursor, Some(130));
        assert_eq!(identity.closed_bar_epoch, Some(130));
        assert!(valid_structure_identity_checkpoint(&identity));
        assert!(model_checkpoint.is_valid());
        assert_eq!(
            identity.closed_bar_epoch.unwrap() - model_checkpoint.closed_bar_epoch,
            identity.closed_bar_cursor.unwrap() - model_checkpoint.closed_bar_cursor,
            "event epoch and cursor advance together across the candle tail"
        );
        let mut replay_probe = model_checkpoint
            .model()
            .expect("full model payload decodes");
        assert_eq!(
            replay_probe.status().last_closed_at_ms,
            Some(model_checkpoint.close_time_ms),
            "snapshot marker close time matches decoded model state"
        );
        let mut probe_epoch = model_checkpoint.closed_bar_epoch;
        let mut probe_cursor = model_checkpoint.closed_bar_cursor;
        for candle in &candle_tail {
            assert!(candle.is_valid(), "tail candle is valid: {candle:?}");
            assert_eq!(candle.symbol, symbol);
            assert_eq!(candle.closed_bar_epoch, probe_epoch + 1);
            assert_eq!(candle.closed_bar_cursor, probe_cursor + 1);
            let availability = replay_probe.update(candle.candle);
            assert!(!matches!(
                availability,
                crate::market_structure::Availability::InvalidInput
                    | crate::market_structure::Availability::OutOfOrder
            ));
            probe_epoch = candle.closed_bar_epoch;
            probe_cursor = candle.closed_bar_cursor;
        }
        assert_eq!(probe_epoch, identity.closed_bar_epoch.unwrap());
        assert_eq!(probe_cursor, identity.closed_bar_cursor.unwrap());
        let as_of = uninterrupted
            .structure_model
            .status()
            .last_closed_at_ms
            .unwrap();
        let expected: StructureSnapshot = uninterrupted.structure_model.snapshot_at(as_of);

        let mut restarted = SignalEngine::default();
        assert!(restarted.restore_structure_checkpoint(
            symbol,
            RestorableStructureCheckpoint {
                identity: Some(identity.clone()),
                model: Some(model_checkpoint.clone()),
                candles: candle_tail.clone(),
            },
        ));
        assert_eq!(restarted.structure_model.snapshot_at(as_of), expected);
        assert_eq!(
            restarted.structure_identity_checkpoint(symbol),
            identity,
            "identity/cursor is restored only after the exact model state aligns"
        );

        let mut corrupt = model_checkpoint.clone();
        corrupt.sha256 = "0".repeat(64);
        let mut rejected = SignalEngine::default();
        assert!(!rejected.restore_structure_checkpoint(
            symbol,
            RestorableStructureCheckpoint {
                identity: Some(identity.clone()),
                model: Some(corrupt),
                candles: candle_tail.clone(),
            },
        ));
        assert_eq!(
            rejected
                .structure_identity_checkpoint(symbol)
                .closed_bar_cursor,
            None,
            "malformed model bytes must not retain source identities"
        );

        let mut wrong_symbol = SignalEngine::default();
        assert!(!wrong_symbol.restore_structure_checkpoint(
            "ETH-USDT",
            RestorableStructureCheckpoint {
                identity: Some(identity.clone()),
                model: Some(model_checkpoint.clone()),
                candles: candle_tail.clone(),
            },
        ));

        let mut legacy = SignalEngine::default();
        assert!(!legacy.restore_structure_checkpoint(
            symbol,
            RestorableStructureCheckpoint {
                identity: Some(identity.clone()),
                model: None,
                candles: candle_tail.clone(),
            },
        ));
        assert_eq!(
            legacy
                .structure_identity_checkpoint(symbol)
                .closed_bar_cursor,
            None,
            "identity-only legacy checkpoints cannot claim model continuity"
        );

        let mut missing_tail = candle_tail;
        missing_tail.remove(0);
        let mut gapped = SignalEngine::default();
        assert!(!gapped.restore_structure_checkpoint(
            symbol,
            RestorableStructureCheckpoint {
                identity: Some(identity),
                model: Some(model_checkpoint),
                candles: missing_tail,
            },
        ));
        assert_eq!(
            gapped
                .structure_identity_checkpoint(symbol)
                .closed_bar_cursor,
            None,
            "a missing replay event must leave the identity cursor unknown"
        );
    }

    #[test]
    fn production_model_checkpoint_remains_available_through_cursor_320() {
        let symbol = "BTC-USDT";
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(symbol, None);
        let mut candle_tail = Vec::new();
        let mut model_checkpoint = None;
        for index in 0..=320 {
            send_bar(
                &mut engine,
                symbol,
                index,
                &mut candle_tail,
                &mut model_checkpoint,
            );
            if engine
                .structure_closed_bar_cursor
                .is_some_and(|cursor| cursor > 0 && cursor % 64 == 0)
            {
                assert_eq!(
                    model_checkpoint
                        .as_ref()
                        .map(|checkpoint| checkpoint.closed_bar_cursor),
                    engine.structure_closed_bar_cursor,
                    "every 64-bar production boundary needs a durable restart snapshot"
                );
            }
        }
        let checkpoint = model_checkpoint.expect("cursor 320 full model snapshot");
        assert_eq!(checkpoint.closed_bar_cursor, 320);
        assert!(checkpoint.model_bytes.len() <= MAX_STRUCTURE_MODEL_CHECKPOINT_BYTES);
    }

    #[test]
    fn missing_model_boundary_reports_the_specific_unavailable_reason() {
        let mut engine = SignalEngine::default();
        engine.structure_closed_bar_epoch = Some(64);
        engine.structure_closed_bar_cursor = Some(64);

        assert_eq!(
            engine.structure_model_checkpoint_with_reason("BTC-USDT"),
            Err(StructureModelCheckpointUnavailable::MissingClosedBarTimestamp),
            "the required 64-bar snapshot must not be represented as an absent optional model"
        );
    }

    #[test]
    fn compressed_model_cap_accepts_exact_bound_and_rejects_over_cap() {
        let mut model_bytes = vec![0; MAX_STRUCTURE_MODEL_CHECKPOINT_BYTES];
        let mut checkpoint = StructureModelCheckpoint {
            version: STRUCTURE_MODEL_CHECKPOINT_VERSION,
            symbol: "BTC-USDT".into(),
            closed_bar_epoch: 64,
            closed_bar_cursor: 64,
            close_time_ms: 59_999,
            sha256: structure_model_checkpoint_digest(
                STRUCTURE_MODEL_CHECKPOINT_VERSION,
                "BTC-USDT",
                64,
                64,
                59_999,
                &model_bytes,
            ),
            model_bytes,
        };

        assert_eq!(
            checkpoint.invalid_reason(),
            None,
            "the full derived gzip bound must remain an accepted durable payload"
        );
        assert!(checkpoint.is_valid());

        checkpoint.model_bytes.push(0);
        checkpoint.sha256 = structure_model_checkpoint_digest(
            checkpoint.version,
            &checkpoint.symbol,
            checkpoint.closed_bar_epoch,
            checkpoint.closed_bar_cursor,
            checkpoint.close_time_ms,
            &checkpoint.model_bytes,
        );
        assert_eq!(
            checkpoint.invalid_reason(),
            Some("compressed_model_exceeds_derived_gzip_bound")
        );
        let unavailable = StructureModelCheckpointUnavailable::InvalidEnvelope {
            reason: checkpoint.invalid_reason().unwrap(),
            compressed_bytes: checkpoint.model_bytes.len(),
        };
        assert_eq!(
            unavailable.compressed_bytes(),
            Some(MAX_STRUCTURE_MODEL_CHECKPOINT_BYTES + 1)
        );
        assert!(!checkpoint.is_valid());
    }
}
