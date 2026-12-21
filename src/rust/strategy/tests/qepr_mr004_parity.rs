use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/mr004_avax_2h_event_1084.json");
const CONFIGURATION: &str = include_str!("fixtures/qepr_v1/configurations/mr004.json");
const FIFTEEN_MINUTES_MS: u64 = 900_000;
const TWO_HOURS_MS: u64 = 7_200_000;
const AGGREGATE_WIDTH: usize = 8;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned MR004 source event fixture is valid JSON")
}

fn integer(value: &Value) -> u64 {
    value.as_u64().expect("fixture integer is unsigned")
}

fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        .expect("fixture numeric value is valid")
}

fn aggregate_source_rows(fixture: &Value) -> Vec<ConfiguredCandle> {
    let window = &fixture["raw_source_window"];
    let first_raw = integer(&window["first_raw_row_index"]);
    let rows = window["bars"].as_array().expect("pinned source rows");
    assert_eq!(rows.len(), integer(&window["row_count"]) as usize);
    assert_eq!(rows.len() % AGGREGATE_WIDTH, 0);

    for (offset, row) in rows.iter().enumerate() {
        assert_eq!(integer(&row["raw_row_index"]), first_raw + offset as u64);
        if offset > 0 {
            assert_eq!(
                integer(&row["open_time_ms"]) - integer(&rows[offset - 1]["open_time_ms"]),
                FIFTEEN_MINUTES_MS,
                "source window is contiguous"
            );
        }
    }

    rows.chunks_exact(AGGREGATE_WIDTH)
        .map(|group| {
            let open_time_ms = integer(&group[0]["open_time_ms"]);
            assert_eq!(open_time_ms % TWO_HOURS_MS, 0);
            for (index, row) in group.iter().enumerate() {
                assert_eq!(
                    integer(&row["open_time_ms"]),
                    open_time_ms + index as u64 * FIFTEEN_MINUTES_MS
                );
            }
            ConfiguredCandle {
                open_time_ms,
                close_time_ms: open_time_ms + TWO_HOURS_MS,
                open: number(&group[0]["open"]),
                high: group
                    .iter()
                    .map(|row| number(&row["high"]))
                    .fold(f64::NEG_INFINITY, f64::max),
                low: group
                    .iter()
                    .map(|row| number(&row["low"]))
                    .fold(f64::INFINITY, f64::min),
                close: number(&group[AGGREGATE_WIDTH - 1]["close"]),
                volume: group.iter().map(|row| number(&row["volume"])).sum(),
            }
        })
        .collect()
}

fn source_range_position(candles: &[ConfiguredCandle], index: usize) -> f64 {
    let prior = &candles[index - 20..index];
    let upper = prior
        .iter()
        .map(|candle| candle.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let lower = prior
        .iter()
        .map(|candle| candle.low)
        .fold(f64::INFINITY, f64::min);
    (candles[index].close - lower) / (upper - lower)
}

fn source_return_volatility_ratio(candles: &[ConfiguredCandle], index: usize) -> f64 {
    let absolute_returns = (1..candles.len())
        .map(|bar| (candles[bar].close / candles[bar - 1].close - 1.0).abs())
        .collect::<Vec<_>>();
    let vol_at = |bar: usize| {
        let start = bar - 20;
        absolute_returns[start..bar].iter().sum::<f64>() / 20.0
    };
    let recent = vol_at(index);
    let baseline = (index + 1 - 100..=index).map(vol_at).sum::<f64>() / 100.0;
    recent / baseline.max(1e-15)
}

#[test]
fn mr004_event_1084_replays_local_conditions_and_fails_closed_without_synchronized_universe() {
    let fixture = fixture();
    assert_eq!(fixture["candidate_id"], "MR004");
    assert_eq!(fixture["source_event_id"], "1084");
    let candles = aggregate_source_rows(&fixture);
    let expected = &fixture["expected"];
    let first_global_index = integer(&fixture["source_provenance"]["first_aggregate_index"]);
    let signal_index = (integer(&expected["signal_aggregate_index"]) - first_global_index) as usize;
    let entry_index = (integer(&expected["entry_aggregate_index"]) - first_global_index) as usize;
    let last_held_index =
        (integer(&expected["last_held_aggregate_index"]) - first_global_index) as usize;
    let next_open_index =
        (integer(&expected["exit_next_open_aggregate_index"]) - first_global_index) as usize;

    assert_eq!(
        candles[signal_index].close_time_ms,
        integer(&expected["signal_close_time_ms"])
    );
    assert_eq!(
        candles[entry_index].open_time_ms,
        integer(&expected["entry_open_time_ms"])
    );
    assert_eq!(
        candles[next_open_index].open_time_ms,
        integer(&expected["exit_next_open_time_ms"])
    );
    assert_eq!(candles[entry_index].open, number(&expected["entry_open"]));
    assert_eq!(
        candles[next_open_index].open,
        number(&expected["exit_next_open"])
    );

    let range_position = source_range_position(&candles, signal_index);
    let volatility_ratio = source_return_volatility_ratio(&candles, signal_index);
    assert!((range_position - number(&expected["range_position"])).abs() < 1e-12);
    assert!((volatility_ratio - number(&expected["return_volatility_ratio"])).abs() < 1e-12);
    assert!(range_position < 0.15);
    assert!(candles[signal_index].close > candles[signal_index].open);
    assert!(volatility_ratio > 1.25);

    let configuration: StrategyConfiguration =
        serde_json::from_str(CONFIGURATION).expect("canonical MR004 config parses");
    let mut market_data = CandidateMarketData::default();
    market_data.insert("AVAXUSDT", "2h", candles.clone());
    let decision_time = integer(&expected["entry_open_time_ms"]);
    let before_boundary =
        evaluate_candidate_entry(&configuration, "AVAXUSDT", &market_data, decision_time - 1)
            .expect("completed bars before boundary have sufficient local warmup");
    assert_eq!(
        before_boundary.signal_close_time_ms,
        decision_time - TWO_HOURS_MS
    );

    let at_boundary =
        evaluate_candidate_entry(&configuration, "AVAXUSDT", &market_data, decision_time)
            .expect("signal candle is completed at the next-open boundary");
    assert_eq!(at_boundary.signal_close_time_ms, decision_time);
    assert!(at_boundary.entry_conditions_met);
    assert!(!at_boundary.regime_conditions_met);
    assert!(!at_boundary.eligible);
    // The pinned fixture contains the AVAX local signal series, not the
    // source's ten-asset synchronized universe. The canonical evaluator must
    // not silently treat missing BTC/peer histories as eligible.

    let position = CandidatePositionSnapshot {
        identity: at_boundary.identity,
        symbol: "AVAXUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: candles[entry_index].open,
        entry_time_ms: candles[entry_index].open_time_ms,
        entry_atr: None,
        held_bars: 16,
    };
    let exit = evaluate_candidate_exit(
        &configuration,
        &market_data,
        &position,
        candles[last_held_index].close_time_ms,
    )
    .expect("fixed-horizon exit evaluates at completed holding candle")
    .expect("16 completed holding bars trigger a research exit");
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(
        exit.timestamp_ms,
        integer(&expected["exit_trigger_close_time_ms"])
    );
    assert_eq!(exit.timestamp_ms, candles[next_open_index].open_time_ms);
    assert_eq!(
        candles[next_open_index].open,
        number(&fixture["source_event"]["exit_open"])
    );
}
