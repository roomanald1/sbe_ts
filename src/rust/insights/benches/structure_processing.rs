#[path = "common/mod.rs"]
mod support;

use std::hint::black_box;

use insights::market_structure::{Candle, Config, MarketStructureModel};

const MODEL_COUNT: usize = 64;
const SNAPSHOT_EVERY_UPDATES: u64 = 14;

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

fn main() {
    const ITERATIONS: usize = 14_000;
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
}
