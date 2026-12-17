use anyhow::{Context, Result};
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, mpsc, oneshot};

const PRICE_WINDOW_MS: u64 = 3_610_000;
const TRADE_WINDOW_MS: u64 = 300_000;
const ABSORPTION_WINDOW_MS: u64 = 60_000;
const STRATEGY_REJECTION_AUDIT_RETENTION_MS: u64 = 60 * 60 * 1_000;
const AUDIT_DETAIL_RETENTION_DAYS: i64 = 90;
const UTC_DAY_MS: i64 = 86_400_000;
const MAX_BOOK_AGE_MS: u64 = 5_000;
const MAX_PRICE_LOOKBACK_GAP_MS: u64 = 5_000;
/// Heavy research capture is sampled independently from live signal generation.
// Persist one research/signal sample every ten seconds. Live signal snapshots
// are still computed on every feed event, while this cadence limits the
// historical database growth from snapshots, book data, and their outcomes.
pub const RESEARCH_SAMPLE_INTERVAL_MS: u64 = 10_000;
/// Recompute and publish live signals at most once per symbol every two seconds.
pub const LIVE_SIGNAL_SNAPSHOT_INTERVAL_MS: u64 = 2_000;
const CALIBRATION_SNAPSHOT_LIMIT: usize = 1_000;
const CALIBRATION_OUTCOME_LIMIT: usize = 5_000;
const MAX_STRUCTURE_IDENTITY_CHECKPOINT_BYTES: usize = 256 * 1024;
const MAX_STRUCTURE_IDENTITY_CHECKPOINT_SYMBOLS: i64 = 512;

include!("engine/signal_contracts.rs");
include!("engine/signal_engine_types.rs");
include!("engine/signal_checkpoint.rs");

impl Default for SignalEngine {
    fn default() -> Self {
        Self {
            prices: VecDeque::with_capacity(512),
            live_bars: HashMap::new(),
            current_bar_trade_ids: HashMap::new(),
            snapshot_price_change_square_prefix: Vec::new(),
            pending: VecDeque::with_capacity(256),
            pending_scratch: VecDeque::with_capacity(256),
            trades: VecDeque::with_capacity(2_048),
            snapshot_trade_buy_prefix: Vec::new(),
            snapshot_trade_sell_prefix: Vec::new(),
            snapshot_trade_notional_prefix: Vec::new(),
            snapshot_trade_quantity_prefix: Vec::new(),
            snapshot_absorption_events: Vec::new(),
            absorption_trades: VecDeque::with_capacity(512),
            book_imbalance: None,
            best_quote: None,
            book_input_provenance: BookInputProvenance::default(),
            book_bid_levels: Vec::with_capacity(16),
            book_ask_levels: Vec::with_capacity(16),
            book_history: VecDeque::with_capacity(64),
            volatility_1m: None,
            last_research_sample_at: None,
            last_live_snapshot_at: None,
            structure_model: crate::market_structure::MarketStructureModel::new(
                crate::market_structure::Config::default(),
            ),
            structure_identity_checkpoint_ready: false,
            structure_identity_watermark: 0,
            structure_closed_bar_epoch: None,
            structure_closed_bar_cursor: None,
            structure_last_terminal_sfp: None,
            structure_occurrence_identities: BTreeMap::new(),
            structure_occurrence_armed: BTreeSet::new(),
            structure_current_bar: None,
            structure_checkpoint_candle: None,
            structure_checkpoint_source_records: Vec::new(),
            structure_checkpoint_lineage_complete: false,
            structure_last_trade_at: None,
            structure_last_completed_at: None,
            structure_last_closed_close: None,
            structure_last_volume_complete: None,
            structure_suppressed_bucket: None,
            structure_clean_bars_since_reset: 0,
            structure_reset_generation: 0,
            structure_trade_ids: HashSet::new(),
            structure_input_availability: None,
            completed_scout_ids: BTreeSet::new(),
            completed_scout_order: VecDeque::new(),
        }
    }
}

fn breakout_watch(
    components: &SignalComponents,
    range_bounds: Option<(f64, f64)>,
    range_probability: Option<f64>,
) -> Option<(&'static str, f64)> {
    if range_probability? < 0.65 {
        return None;
    }
    let (lower, upper) = range_bounds?;
    let factors = [
        (
            components
                .trend_1m_percent
                .map(|value| (value / 0.25).clamp(-1.0, 1.0)),
            0.15,
        ),
        (
            components
                .momentum_10s_percent
                .map(|value| (value / 0.12).clamp(-1.0, 1.0)),
            0.20,
        ),
        (components.trade_flow_imbalance, 0.25),
        (components.book_imbalance, 0.25),
        (
            components.pressure_without_price_move.map(|value| -value),
            0.15,
        ),
    ];
    let (weighted_bias, available_weight) = factors
        .iter()
        .filter_map(|(value, weight)| value.map(|value| (value * weight, *weight)))
        .fold((0.0, 0.0), |(bias, weight_sum), (value, weight)| {
            (bias + value, weight_sum + weight)
        });
    if available_weight == 0.0 {
        return None;
    }
    let bias = weighted_bias / available_weight;
    if bias.abs() < 0.3 {
        return None;
    }

    let midpoint = lower + (upper - lower) * 0.5;
    let width_percent = if midpoint > 0.0 {
        (upper - lower) / midpoint * 100.0
    } else {
        f64::INFINITY
    };
    let expected_move = components.volatility_1m_percent.unwrap_or_default().abs() * 5.0_f64.sqrt();
    let compression = if expected_move > 0.0 {
        (1.0 - width_percent / (expected_move * 3.0)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let pressure = (bias.abs() * (0.7 + 0.3 * compression)).clamp(0.0, 1.0);
    (pressure >= 0.35).then_some((if bias > 0.0 { "UP" } else { "DOWN" }, pressure))
}

include!("engine/signal_outcome_models.rs");

include!("engine/signal_engine_outcomes.rs");
include!("engine/signal_engine_research.rs");
include!("engine/signal_engine_market_inputs.rs");
include!("engine/signal_engine_snapshot.rs");
include!("engine/signal_snapshot_diagnostics.rs");
include!("engine/signal_engine_state.rs");

include!("store/signal_store_types.rs");

include!("store/signal_record_codec.rs");

include!("store/signal_store_database.rs");
include!("store/signal_store_auto_trader_funnel.rs");
include!("store/signal_store_audit.rs");
include!("store/signal_store_execution_quality.rs");
const DECISION_QUALITY_MIN_COHORT_SAMPLES: usize = 10;
include!("store/signal_store_decision_quality.rs");
include!("store/signal_store_routes.rs");
include!("store/signal_store_market_data.rs");
include!("store/signal_store_research_history.rs");
include!("store/signal_store_snapshot_history.rs");
include!("store/signal_store_dashboard.rs");
include!("store/signal_store_record_writes.rs");

#[path = "store/browser_rsocket.rs"]
mod browser_rsocket;
pub use browser_rsocket::serve_insights_browser_rsocket;

fn run_database_writer(mut connection: Connection, mut receiver: mpsc::Receiver<WriteRequest>) {
    const MAX_BATCH_REQUESTS: usize = 128;
    while let Some(first) = receiver.blocking_recv() {
        let mut batch = vec![first];
        while batch.len() < MAX_BATCH_REQUESTS {
            match receiver.try_recv() {
                Ok(request) => batch.push(request),
                Err(_) => break,
            }
        }
        let result = (|| -> Result<()> {
            // Do serialization and compression before taking SQLite's write lock.
            let mut signal_rows = Vec::new();
            let mut audit_rows = Vec::new();
            let mut scout_checkpoints = Vec::new();
            let mut retired_scout_checkpoints = Vec::new();
            let mut structure_identity_checkpoints = Vec::new();
            let mut structure_checkpoints = Vec::new();
            let audit_maintenance_requested = batch
                .iter()
                .any(|request| matches!(&request.operation, WriteOperation::AuditMaintenance));
            let strategy_rejection_retention_requested = batch.iter().any(|request| {
                matches!(
                    &request.operation,
                    WriteOperation::StrategyRejectionRetention
                )
            });
            let audit_daily_retention_requested = batch
                .iter()
                .any(|request| matches!(&request.operation, WriteOperation::AuditDailyRetention));
            for request in &batch {
                match &request.operation {
                    WriteOperation::Records(records) => {
                        for record in records {
                            signal_rows.push((
                                record_timestamp(record) as i64,
                                record_kind(record),
                                compress_record(record)?,
                            ));
                        }
                    }
                    WriteOperation::StructureIdentityCheckpoint(checkpoint) => {
                        let payload = serde_json::to_vec(checkpoint)?;
                        if payload.len() > MAX_STRUCTURE_IDENTITY_CHECKPOINT_BYTES
                            || !valid_structure_identity_checkpoint(checkpoint)
                        {
                            anyhow::bail!("invalid or oversized structure identity checkpoint");
                        }
                        structure_identity_checkpoints.push((
                            checkpoint.symbol.clone(),
                            checkpoint.version,
                            payload,
                        ));
                    }
                    WriteOperation::StructureCheckpoint {
                        identity,
                        candle,
                        model,
                    } => {
                        if !valid_structure_identity_checkpoint(identity) {
                            anyhow::bail!("invalid structure identity checkpoint");
                        }
                        if candle.as_ref().is_some_and(|candle| {
                            !candle.is_valid()
                                || candle.symbol != identity.symbol
                                || Some(candle.closed_bar_epoch) != identity.closed_bar_epoch
                                || Some(candle.closed_bar_cursor) != identity.closed_bar_cursor
                        }) {
                            anyhow::bail!("misaligned structure closed-candle checkpoint");
                        }
                        if model.as_ref().is_some_and(|model| !model.is_valid()) {
                            anyhow::bail!("invalid or oversized structure model checkpoint");
                        }
                        if candle.is_some()
                            && identity.closed_bar_cursor.is_some_and(|cursor| {
                                cursor >= STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS
                                    && cursor % STRUCTURE_MODEL_CHECKPOINT_EVERY_CLOSED_BARS == 0
                            })
                            && model.is_none()
                        {
                            anyhow::bail!("bounded structure model checkpoint unavailable at boundary");
                        }
                        structure_checkpoints.push((
                            identity.symbol.clone(),
                            identity.version,
                            serde_json::to_vec(identity)?,
                            candle.clone(),
                            model.clone(),
                        ));
                    }
                    WriteOperation::Audit { decision_id, stage, timestamp, symbol, payload } => {
                        let parsed_payload: serde_json::Value = serde_json::from_slice(payload)?;
                        let funnel_event = autotrader_funnel_event(
                            decision_id,
                            stage,
                            *timestamp,
                            Some(symbol.as_str()),
                            &parsed_payload,
                        );
                        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
                        encoder.write_all(payload)?;
                        audit_rows.push((
                            decision_id,
                            stage,
                            timestamp,
                            symbol,
                            encoder.finish()?,
                            funnel_event,
                        ));
                    }
                    WriteOperation::AuditBatch(records) => {
                        for record in records {
                            let parsed_payload: serde_json::Value =
                                serde_json::from_slice(&record.payload)?;
                            let funnel_event = autotrader_funnel_event(
                                &record.decision_id,
                                &record.stage,
                                record.timestamp,
                                Some(&record.symbol),
                                &parsed_payload,
                            );
                            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
                            encoder.write_all(&record.payload)?;
                            audit_rows.push((
                                &record.decision_id,
                                &record.stage,
                                &record.timestamp,
                                &record.symbol,
                                encoder.finish()?,
                                funnel_event,
                            ));
                        }
                    }
                    WriteOperation::AuditMaintenance
                    | WriteOperation::AuditDailyRetention
                    | WriteOperation::StrategyRejectionRetention => {}
                    WriteOperation::ScoutCheckpoints(rows) => scout_checkpoints.extend(rows.iter()),
                    WriteOperation::ScoutCheckpointDelete(id) => retired_scout_checkpoints.push(id),
                }
            }
            let transaction = connection.transaction()?;
            if !signal_rows.is_empty() {
                let mut insert = transaction.prepare(
                    "INSERT INTO signal_records(timestamp, kind, payload) VALUES (?1, ?2, ?3)",
                )?;
                for (timestamp, kind, payload) in signal_rows {
                    insert.execute(params![timestamp, kind, payload])?;
                }
            }
            if !structure_identity_checkpoints.is_empty() {
                for (symbol, version, payload) in structure_identity_checkpoints {
                    let updated_at_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                        .min(i64::MAX as u128) as i64;
                    transaction.execute(
                        "INSERT INTO structure_identity_checkpoint(symbol, version, payload, updated_at_ms) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(symbol) DO UPDATE SET version=excluded.version, payload=excluded.payload, updated_at_ms=excluded.updated_at_ms",
                        params![symbol, version, payload, updated_at_ms],
                    )?;
                }
                transaction.execute(
                    "DELETE FROM structure_identity_checkpoint WHERE symbol NOT IN (SELECT symbol FROM structure_identity_checkpoint ORDER BY updated_at_ms DESC LIMIT ?1)",
                    [MAX_STRUCTURE_IDENTITY_CHECKPOINT_SYMBOLS],
                )?;
            }
            if !structure_checkpoints.is_empty() {
                for (symbol, version, identity_payload, candle, model) in structure_checkpoints {
                    let updated_at_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                        .min(i64::MAX as u128) as i64;
                    let identity = serde_json::from_slice::<StructureIdentityCheckpoint>(
                        &identity_payload,
                    )?;
                    if is_structure_checkpoint_invalidation_sentinel(&identity) {
                        if candle.is_some() || model.is_some() {
                            anyhow::bail!(
                                "structure checkpoint invalidation sentinel cannot include model or candle"
                            );
                        }
                        transaction.execute(
                            "DELETE FROM structure_model_checkpoint WHERE symbol=?1",
                            [&symbol],
                        )?;
                        transaction.execute(
                            "DELETE FROM structure_closed_candle_tail WHERE symbol=?1",
                            [&symbol],
                        )?;
                    } else if candle.as_ref().is_some_and(|candle| candle.closed_bar_cursor == 1) {
                        transaction.execute(
                            "DELETE FROM structure_model_checkpoint WHERE symbol=?1",
                            [&symbol],
                        )?;
                        transaction.execute(
                            "DELETE FROM structure_closed_candle_tail WHERE symbol=?1",
                            [&symbol],
                        )?;
                    }
                    if let Some(candle) = candle.as_ref().filter(|candle| {
                        candle.closed_bar_epoch > 1 || candle.closed_bar_cursor > 1
                    }) {
                        let prior_tail: Option<(i64, i64)> = transaction
                            .query_row(
                                "SELECT closed_bar_epoch, closed_bar_cursor
                                 FROM structure_closed_candle_tail WHERE symbol=?1
                                 ORDER BY closed_bar_cursor DESC LIMIT 1",
                                [&symbol],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            )
                            .optional()?;
                        let prior_model: Option<(i64, i64)> = transaction
                            .query_row(
                                "SELECT closed_bar_epoch, closed_bar_cursor
                                 FROM structure_model_checkpoint WHERE symbol=?1",
                                [&symbol],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            )
                            .optional()?;
                        let prior = prior_tail.or(prior_model);
                        let expected_prior = match (
                            candle.closed_bar_epoch.checked_sub(1),
                            candle.closed_bar_cursor.checked_sub(1),
                        ) {
                            (Some(epoch), Some(cursor)) if epoch > 0 && cursor > 0 => {
                                Some((i64::try_from(epoch)?, i64::try_from(cursor)?))
                            }
                            _ => anyhow::bail!("structure candle epoch/cursor predecessor underflow"),
                        };
                        if prior != expected_prior {
                            anyhow::bail!("structure candle tail is not contiguous with its checkpoint");
                        }
                    }
                    if let Some(candle) = candle {
                        transaction.execute(
                            "INSERT INTO structure_closed_candle_tail(
                               symbol, closed_bar_epoch, closed_bar_cursor, candle_bytes
                             ) VALUES (?1, ?2, ?3, ?4)
                             ON CONFLICT(symbol, closed_bar_epoch, closed_bar_cursor)
                             DO UPDATE SET candle_bytes=excluded.candle_bytes",
                            params![
                                symbol,
                                candle.closed_bar_epoch as i64,
                                candle.closed_bar_cursor as i64,
                                {
                                    let mut payload = b"SCv2".to_vec();
                                    payload.extend(bincode::serialize(&candle)?);
                                    payload
                                }
                            ],
                        )?;
                    }
                    if let Some(model) = model {
                        transaction.execute(
                            "INSERT INTO structure_model_checkpoint(
                               symbol, version, closed_bar_epoch, closed_bar_cursor,
                               close_time_ms, sha256, model_bytes, updated_at_ms
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                             ON CONFLICT(symbol) DO UPDATE SET
                               version=excluded.version,
                               closed_bar_epoch=excluded.closed_bar_epoch,
                               closed_bar_cursor=excluded.closed_bar_cursor,
                               close_time_ms=excluded.close_time_ms,
                               sha256=excluded.sha256,
                               model_bytes=excluded.model_bytes,
                               updated_at_ms=excluded.updated_at_ms",
                            params![
                                symbol,
                                model.version as i64,
                                model.closed_bar_epoch as i64,
                                model.closed_bar_cursor as i64,
                                model.close_time_ms as i64,
                                model.sha256,
                                model.model_bytes,
                                updated_at_ms
                            ],
                        )?;
                        transaction.execute(
                            "DELETE FROM structure_closed_candle_tail
                             WHERE symbol=?1 AND
                               (closed_bar_epoch != ?2 OR closed_bar_cursor <= ?3)",
                            params![
                                symbol,
                                model.closed_bar_epoch as i64,
                                model.closed_bar_cursor as i64
                            ],
                        )?;
                    }
                    transaction.execute(
                        "INSERT INTO structure_identity_checkpoint(
                           symbol, version, payload, updated_at_ms
                         ) VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT(symbol) DO UPDATE SET version=excluded.version,
                           payload=excluded.payload, updated_at_ms=excluded.updated_at_ms",
                        params![symbol, version as i64, identity_payload, updated_at_ms],
                    )?;
                }
                transaction.execute(
                    "DELETE FROM structure_identity_checkpoint
                     WHERE symbol NOT IN (SELECT symbol FROM structure_identity_checkpoint
                       ORDER BY updated_at_ms DESC LIMIT ?1)",
                    [MAX_STRUCTURE_IDENTITY_CHECKPOINT_SYMBOLS],
                )?;
                transaction.execute(
                    "DELETE FROM structure_model_checkpoint
                     WHERE symbol NOT IN (SELECT symbol FROM structure_identity_checkpoint)",
                    [],
                )?;
                transaction.execute(
                    "DELETE FROM structure_closed_candle_tail
                     WHERE symbol NOT IN (SELECT symbol FROM structure_identity_checkpoint)",
                    [],
                )?;
            }
            if !audit_rows.is_empty() {
                let rejection_audit_cutoff = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .saturating_sub(STRATEGY_REJECTION_AUDIT_RETENTION_MS as u128) as i64;
                let mut insert = transaction.prepare(
                    "INSERT INTO auto_trader_audit(decision_id, stage, timestamp, symbol, payload) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(decision_id, stage) DO UPDATE SET timestamp=excluded.timestamp, symbol=excluded.symbol, payload=excluded.payload",
                )?;
                for (decision_id, stage, timestamp, symbol, payload, funnel_event) in audit_rows {
                    if stage == "strategy_rejection" && *timestamp < rejection_audit_cutoff {
                        continue;
                    }
                    persist_auto_trader_funnel_event(&transaction, &funnel_event)?;
                    insert.execute(params![decision_id, stage, timestamp, symbol, payload])?;
                }
            }
            if audit_maintenance_requested {
                let as_of_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .min(i64::MAX as u128) as i64;
                prune_auto_trader_funnel_storage(&transaction, as_of_ms)?;
            }
            if strategy_rejection_retention_requested {
                let as_of_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .min(i64::MAX as u128) as i64;
                transaction.execute(
                    "DELETE FROM auto_trader_audit
                     WHERE stage = 'strategy_rejection' AND timestamp < ?1",
                    [as_of_ms.saturating_sub(STRATEGY_REJECTION_AUDIT_RETENTION_MS as i64)],
                )?;
            }
            if audit_daily_retention_requested {
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .min(i64::MAX as u128) as i64;
                let today_start = now_ms.div_euclid(UTC_DAY_MS) * UTC_DAY_MS;
                let detail_cutoff = today_start - AUDIT_DETAIL_RETENTION_DAYS * UTC_DAY_MS;
                transaction.execute(
                    r#"INSERT INTO auto_trader_audit_daily_summary (day_start_ms, stage, symbol, record_count)
                       SELECT (timestamp / ?1) * ?1, stage, COALESCE(symbol, ''), COUNT(*)
                       FROM auto_trader_audit
                       WHERE timestamp < ?2
                       GROUP BY (timestamp / ?1) * ?1, stage, COALESCE(symbol, '')
                       ON CONFLICT(day_start_ms, stage, symbol) DO UPDATE
                       SET record_count = record_count + excluded.record_count"#,
                    params![UTC_DAY_MS, detail_cutoff],
                )?;
                transaction.execute(
                    "DELETE FROM auto_trader_audit WHERE timestamp < ?1",
                    [detail_cutoff],
                )?;
            }
            // Scout checkpoints belong to the signal database only. The same
            // writer handles audit-database batches, where this operational
            // table intentionally does not exist.
            let has_scout_checkpoints: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='scout_compact_checkpoints')",
                [],
                |row| row.get(0),
            )?;
            if has_scout_checkpoints {
                for (id, saved_at, payload) in scout_checkpoints {
                    transaction.execute("INSERT INTO scout_compact_checkpoints(decision_id,saved_at,payload) VALUES (?1,?2,?3) ON CONFLICT(decision_id) DO UPDATE SET saved_at=excluded.saved_at,payload=excluded.payload WHERE excluded.saved_at >= scout_compact_checkpoints.saved_at", params![id, *saved_at as i64, payload])?;
                }
                for id in retired_scout_checkpoints {
                    transaction.execute(
                        "DELETE FROM scout_compact_checkpoints WHERE decision_id=?1",
                        [id],
                    )?;
                }
                // A seven-day observation is the longest supported Scout
                // lifetime. These are operational restart checkpoints.
                let checkpoint_cutoff = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .saturating_sub(7 * 86_400_000_u128) as i64;
                transaction.execute(
                    "DELETE FROM scout_compact_checkpoints WHERE saved_at < ?1",
                    [checkpoint_cutoff],
                )?;
            }
            transaction.commit()?;
            Ok(())
        })()
        .map_err(|error| error.to_string());
        for request in batch {
            let _ = request.ack.send(result.clone());
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn breakout_watch_requires_confidence_range_and_directional_pressure() {
        let bullish = SignalComponents {
            trend_1m_percent: Some(0.25),
            momentum_10s_percent: Some(0.12),
            trade_flow_imbalance: Some(1.0),
            book_imbalance: Some(1.0),
            volatility_1m_percent: Some(0.2),
            trend_5m_percent: None,
            trend_5m_volatility_units: None,
            mispricing_vs_vwap_bps: None,
            pressure_without_price_move: None,
            aggressor_cost_bps: None,
            ..SignalComponents::default()
        };
        assert_eq!(
            breakout_watch(&bullish, Some((99.0, 101.0)), Some(0.64)),
            None
        );
        assert_eq!(breakout_watch(&bullish, None, Some(0.9)), None);
        let (direction, pressure) =
            breakout_watch(&bullish, Some((99.0, 101.0)), Some(0.9)).unwrap();
        assert_eq!(direction, "UP");
        assert!(pressure >= 0.35);

        let bearish = SignalComponents {
            trend_1m_percent: None,
            momentum_10s_percent: None,
            trade_flow_imbalance: Some(-1.0),
            book_imbalance: Some(-1.0),
            volatility_1m_percent: None,
            trend_5m_percent: None,
            trend_5m_volatility_units: None,
            mispricing_vs_vwap_bps: None,
            pressure_without_price_move: None,
            aggressor_cost_bps: None,
            ..SignalComponents::default()
        };
        assert_eq!(
            breakout_watch(&bearish, Some((99.0, 101.0)), Some(0.9))
                .unwrap()
                .0,
            "DOWN"
        );
        assert_eq!(
            breakout_watch(
                &SignalComponents {
                    trend_1m_percent: None,
                    momentum_10s_percent: None,
                    trade_flow_imbalance: None,
                    book_imbalance: None,
                    volatility_1m_percent: None,
                    trend_5m_percent: None,
                    trend_5m_volatility_units: None,
                    mispricing_vs_vwap_bps: None,
                    pressure_without_price_move: None,
                    aggressor_cost_bps: None,
                    ..SignalComponents::default()
                },
                Some((99.0, 101.0)),
                Some(0.9)
            ),
            None
        );
    }
}

#[cfg(test)]
mod granular_live_feature_tests {
    use super::*;

    #[test]
    fn snapshots_publish_window_and_depth_variants_for_live_scouts() {
        let mut engine = SignalEngine::default();
        for index in 0..=120_u64 {
            let timestamp = 1_000 + index * 1_000;
            let price = 100.0 + index as f64 * 0.01;
            engine.on_price(timestamp, price, 0.0);
            if index % 5 == 0 {
                engine.on_book(
                    timestamp,
                    price - 0.01,
                    price + 0.01,
                    &[1.0, 2.0, 3.0, 4.0, 5.0],
                    &[5.0, 4.0, 3.0, 2.0, 1.0],
                    &[
                        (price - 0.01, 1.0),
                        (price - 0.02, 2.0),
                        (price - 0.03, 3.0),
                        (price - 0.04, 4.0),
                        (price - 0.05, 5.0),
                    ],
                    &[
                        (price + 0.01, 5.0),
                        (price + 0.02, 4.0),
                        (price + 0.03, 3.0),
                        (price + 0.04, 2.0),
                        (price + 0.05, 1.0),
                    ],
                );
                engine.on_trade(
                    timestamp,
                    price + 0.01,
                    1.0,
                    true,
                    Some(&format!("trade-{timestamp}")),
                );
            }
        }

        let snapshot = engine.snapshot("ETH-USDT", 121_000).unwrap();
        let components = snapshot.components;
        assert!(
            components
                .momentum_by_window
                .iter()
                .any(|feature| { feature.window_seconds == 10 && feature.value.is_some() })
        );
        assert!(components.trade_flow_by_window.iter().any(|feature| {
            feature.window_seconds == 60 && feature.value.is_some() && feature.sample_count > 0
        }));
        assert!(
            components
                .book_imbalance_by_depth
                .iter()
                .any(|feature| { feature.depth_levels == 5 && feature.value.is_some() })
        );
        assert!(components.vwap_dislocation_by_window.iter().any(|feature| {
            feature.window_seconds == 60 && feature.value.is_some() && feature.sample_count >= 5
        }));
        assert!(
            components
                .absorption_pressure_by_window
                .iter()
                .any(|feature| {
                    feature.window_seconds == 30
                        && feature.replenishment_window_ms == 2_000
                        && feature.touch_tolerance_bps == 2.0
                })
        );
    }
}
