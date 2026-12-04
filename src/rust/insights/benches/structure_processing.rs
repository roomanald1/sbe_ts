#[path = "common/mod.rs"]
mod support;

use std::hint::black_box;

use insights::market_structure::{Candle, Config, MarketStructureModel};
use insights::signals::{RestorableStructureCheckpoint, SignalEngine};

const MODEL_COUNT: usize = 64;
const STRUCTURE_HISTORY_CAP: u64 = 512;
const SNAPSHOT_EVERY_UPDATES: u64 = 14;
const STRUCTURE_MODEL_CHECKPOINT_INTERVAL: u64 = 64;
const MAX_STRUCTURE_CHECKPOINT_TAIL: u64 = STRUCTURE_MODEL_CHECKPOINT_INTERVAL - 1;

struct StructureState {
    models: Vec<MarketStructureModel>,
    next_indices: Vec<u64>,
}

fn setup() -> StructureState {
    StructureState {
        models: (0..MODEL_COUNT)
            .map(|_| {
                MarketStructureModel::new(Config {
                    interval_ms: 60_000,
                    source_timeframe_ms: 60_000,
                    max_bars: 512,
                    max_structures: 256,
                    ..Config::default()
                })
            })
            .collect(),
        next_indices: vec![0; MODEL_COUNT],
    }
}

/// Warm each production structure state to its configured candle-history cap.
/// The resulting workload measures update/snapshot cost after retention starts
/// evicting old structures, rather than only measuring cold growth.
fn setup_saturated() -> StructureState {
    let mut state = setup();
    for (model, next_index) in state.models.iter_mut().zip(&mut state.next_indices) {
        for index in 0..STRUCTURE_HISTORY_CAP {
            model.update(candle_for(index));
        }
        *next_index = STRUCTURE_HISTORY_CAP;
    }
    state
}

fn candle_for(index: u64) -> Candle {
    let phase = (index % 40) as i32 - 20;
    let open = 100.0 + phase as f64 * 0.025;
    let close = open + if index % 2 == 0 { 0.025 } else { -0.025 };
    let high = open.max(close) + 0.025;
    let low = open.min(close) - 0.025;
    let open_time_ms = index.saturating_mul(60_000);
    Candle {
        open_time_ms,
        close_time_ms: open_time_ms.saturating_add(59_999),
        open,
        high,
        low,
        close,
        volume: 100.0 + (index % 7) as f64,
        signed_flow: Some(if index % 2 == 0 { 0.1 } else { -0.1 }),
        closed: true,
    }
}

fn candle_validation_only(_: &mut StructureState, iterations: usize) {
    for index in 0..iterations as u64 {
        black_box(candle_for(index));
    }
}

fn update_shared_structure_models(state: &mut StructureState, iterations: usize) {
    for update in 0..iterations {
        let model_index = update % MODEL_COUNT;
        let candle_index = state.next_indices[model_index];
        let candle = candle_for(candle_index);
        state.models[model_index].update(candle);
        state.next_indices[model_index] = candle_index.saturating_add(1);
        if candle_index % SNAPSHOT_EVERY_UPDATES == 0 {
            let snapshot = state.models[model_index].snapshot_at(candle.close_time_ms);
            black_box((&snapshot.candle_reversals, &snapshot.continuations));
        }
    }
}

fn setup_production_engine() -> SignalEngine {
    SignalEngine::default()
}

struct SaturatedProductionEngine {
    engine: SignalEngine,
    next_index: u64,
}

fn setup_saturated_production_engine() -> SaturatedProductionEngine {
    let mut engine = SignalEngine::default();
    // One extra event closes the 512th one-minute candle in the production
    // assembler before the measured interval starts.
    for index in 0..=STRUCTURE_HISTORY_CAP {
        let timestamp = 1_000_u64.saturating_add(index.saturating_mul(60_000));
        let phase = (index % 40) as i32 - 20;
        let price = 100.0 + phase as f64 * 0.025;
        engine.on_trade(
            timestamp,
            price,
            1.0,
            index % 2 == 0,
            Some(&format!("bench-warmup-{index}")),
        );
    }
    SaturatedProductionEngine {
        engine,
        next_index: STRUCTURE_HISTORY_CAP + 1,
    }
}

fn setup_checkpointed_production_engine() -> SaturatedProductionEngine {
    let mut engine = SignalEngine::default();
    engine.restore_structure_identity_checkpoint("BENCH-USDT", None);
    for index in 0..=STRUCTURE_HISTORY_CAP {
        let timestamp = 1_000_u64.saturating_add(index.saturating_mul(60_000));
        let phase = (index % 40) as i32 - 20;
        let price = 100.0 + phase as f64 * 0.025;
        engine.on_trade(
            timestamp,
            price,
            1.0,
            index % 2 == 0,
            Some(&format!("checkpoint-warmup-{index}")),
        );
        if engine
            .take_structure_closed_candle_checkpoint("BENCH-USDT")
            .is_some()
        {
            black_box(engine.structure_model_checkpoint("BENCH-USDT"));
        }
    }
    SaturatedProductionEngine {
        engine,
        next_index: STRUCTURE_HISTORY_CAP + 1,
    }
}

/// Build the exact public restore payload at the maximum allowed model-checkpoint
/// tail: the last full model checkpoint plus 63 contiguous closed candles.
/// This remains setup work, outside the timed operation; only production restore
/// validation, model decode and causal candle replay are measured.
fn setup_maximum_tail_restore() -> RestorableStructureCheckpoint {
    const SYMBOL: &str = "BENCH-USDT";
    let mut engine = SignalEngine::default();
    engine.restore_structure_identity_checkpoint(SYMBOL, None);
    let target_cursor = 10 * STRUCTURE_MODEL_CHECKPOINT_INTERVAL + MAX_STRUCTURE_CHECKPOINT_TAIL;
    let mut model_checkpoint = None;
    let mut candles_after_checkpoint = Vec::new();

    // The first trade opens the initial bar, so trade index N results in N
    // completed one-minute bars by the end of the loop.
    for index in 0..=target_cursor {
        let timestamp = 1_000_u64.saturating_add(index.saturating_mul(60_000));
        let phase = (index % 40) as i32 - 20;
        let price = 100.0 + phase as f64 * 0.025;
        engine.on_trade(
            timestamp,
            price,
            1.0,
            index % 2 == 0,
            Some(&format!("restore-warmup-{index}")),
        );
        if let Some(candle) = engine.take_structure_closed_candle_checkpoint(SYMBOL) {
            if let Some(checkpoint) = engine.structure_model_checkpoint(SYMBOL) {
                model_checkpoint = Some(checkpoint);
                candles_after_checkpoint.clear();
            } else {
                candles_after_checkpoint.push(candle);
            }
        }
    }

    let checkpoint = RestorableStructureCheckpoint {
        identity: Some(engine.structure_identity_checkpoint(SYMBOL)),
        model: model_checkpoint,
        candles: candles_after_checkpoint,
    };
    assert_eq!(
        checkpoint.candles.len(),
        MAX_STRUCTURE_CHECKPOINT_TAIL as usize,
        "benchmark setup must retain the maximum bounded contiguous replay tail"
    );
    let mut verifier = SignalEngine::default();
    assert!(
        verifier.restore_structure_checkpoint(SYMBOL, checkpoint.clone()),
        "benchmark setup must produce a valid production checkpoint and replay tail"
    );
    checkpoint
}

fn restore_full_model_with_maximum_tail(
    checkpoint: &mut RestorableStructureCheckpoint,
    iterations: usize,
) {
    for _ in 0..iterations {
        let mut engine = SignalEngine::default();
        let restored = engine.restore_structure_checkpoint("BENCH-USDT", checkpoint.clone());
        black_box(restored);
    }
}

fn saturated_production_trade_ingress(state: &mut SaturatedProductionEngine, iterations: usize) {
    for _ in 0..iterations {
        let index = state.next_index;
        state.next_index = index.saturating_add(1);
        let timestamp = 1_000_u64.saturating_add(index.saturating_mul(60_000));
        let phase = (index % 40) as i32 - 20;
        let price = 100.0 + phase as f64 * 0.025;
        state.engine.on_trade(
            timestamp,
            price,
            1.0,
            index % 2 == 0,
            Some(&format!("bench-{index}")),
        );
        if index % SNAPSHOT_EVERY_UPDATES == 0 {
            if let Some(snapshot) = state.engine.snapshot("BENCH-USDT", timestamp) {
                black_box((&snapshot.candle_reversals, &snapshot.continuations));
            }
        }
    }
}

fn production_trade_ingress_with_periodic_checkpoints(
    state: &mut SaturatedProductionEngine,
    iterations: usize,
) {
    for _ in 0..iterations {
        let index = state.next_index;
        state.next_index = index.saturating_add(1);
        let timestamp = 1_000_u64.saturating_add(index.saturating_mul(60_000));
        let phase = (index % 40) as i32 - 20;
        let price = 100.0 + phase as f64 * 0.025;
        state.engine.on_trade(
            timestamp,
            price,
            1.0,
            index % 2 == 0,
            Some(&format!("checkpoint-bench-{index}")),
        );
        if state
            .engine
            .take_structure_closed_candle_checkpoint("BENCH-USDT")
            .is_some()
        {
            if let Some(checkpoint) = state.engine.structure_model_checkpoint("BENCH-USDT") {
                black_box((checkpoint.model_bytes.len(), checkpoint.sha256));
            }
        }
    }
}

/// Measure the actual per-symbol signal-engine trade ingress, which performs
/// bounded event validation, candle assembly, closed-candle model updates and
/// periodic live snapshots. This is intentionally reported separately from the
/// isolated model benchmark above.
fn production_trade_ingress(engine: &mut SignalEngine, iterations: usize) {
    for index in 0..iterations as u64 {
        let timestamp = 1_000_u64.saturating_add(index.saturating_mul(60_000));
        let phase = (index % 40) as i32 - 20;
        let price = 100.0 + phase as f64 * 0.025;
        engine.on_trade(
            timestamp,
            price,
            1.0,
            index % 2 == 0,
            Some(&format!("bench-{index}")),
        );
        if index % SNAPSHOT_EVERY_UPDATES == 0 {
            if let Some(snapshot) = engine.snapshot("BENCH-USDT", timestamp) {
                black_box((&snapshot.candle_reversals, &snapshot.continuations));
            }
        }
    }
}

fn main() {
    const ITERATIONS: usize = 14_000;
    const RESTORE_ITERATIONS: usize = 128;
    let checkpoint_sample = setup_checkpointed_production_engine()
        .engine
        .structure_model_checkpoint("BENCH-USDT")
        .map(|checkpoint| checkpoint.model_bytes.len())
        .unwrap_or_default();
    println!("full-model-checkpoint compressed_bytes={checkpoint_sample}");
    support::measure(
        "closed-candle fixture generation without shared structure processing",
        ITERATIONS,
        setup,
        candle_validation_only,
    );
    support::measure(
        "incremental shared structure updates across 64 models with 14-update snapshots",
        ITERATIONS,
        setup,
        update_shared_structure_models,
    );
    support::measure(
        "retention-saturated shared structure updates across 64 models with 14-update snapshots",
        ITERATIONS,
        setup_saturated,
        update_shared_structure_models,
    );
    support::measure(
        "production SignalEngine per-symbol trade ingress with candle assembly and 14-update snapshots",
        ITERATIONS,
        setup_production_engine,
        production_trade_ingress,
    );
    support::measure(
        "production SignalEngine trade ingress after 512-minute structure history saturation",
        ITERATIONS,
        setup_saturated_production_engine,
        saturated_production_trade_ingress,
    );
    support::measure(
        "production SignalEngine trade ingress with full model checkpoint every 64 closed bars",
        ITERATIONS,
        setup_checkpointed_production_engine,
        production_trade_ingress_with_periodic_checkpoints,
    );
    support::measure(
        "production full-model checkpoint restore with maximum 63-candle replay tail",
        RESTORE_ITERATIONS,
        setup_maximum_tail_restore,
        restore_full_model_with_maximum_tail,
    );
}
