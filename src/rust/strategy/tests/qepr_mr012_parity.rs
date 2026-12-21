use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/mr012_sol_1h_event_0.json");
const CONFIGURATION: &str = include_str!("fixtures/qepr_v1/configurations/mr012.json");
const HOUR_MS: u64 = 3_600_000;
const SIGNAL_INDEX: usize = 200;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned MR012 event fixture is valid JSON")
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

fn candles(value: &Value) -> Vec<ConfiguredCandle> {
    value
        .as_array()
        .expect("fixture market series is an array")
        .iter()
        .map(|bar| ConfiguredCandle {
            open_time_ms: integer(&bar["open_time_ms"]),
            close_time_ms: integer(&bar["close_time_ms"]),
            open: number(&bar["open"]),
            high: number(&bar["high"]),
            low: number(&bar["low"]),
            close: number(&bar["close"]),
            volume: number(&bar["volume"]),
        })
        .collect()
}

fn market_data(fixture: &Value) -> CandidateMarketData {
    let mut market = CandidateMarketData::default();
    let series = fixture["market_data"]
        .as_object()
        .expect("fixture has synchronized per-symbol market data");
    for (symbol, bars) in series {
        let bars = candles(bars);
        assert_eq!(bars.len(), 218, "each symbol pins the same event window");
        assert!(bars.windows(2).all(|pair| {
            pair[0].close_time_ms == pair[1].open_time_ms
                && pair[1].open_time_ms - pair[0].open_time_ms == HOUR_MS
        }));
        market.insert(symbol, "1h", bars);
    }
    market
}

fn absorption_state(bars: &[ConfiguredCandle], index: usize) -> bool {
    let mean_volume = bars[index + 1 - 20..=index]
        .iter()
        .map(|bar| bar.volume)
        .sum::<f64>()
        / 20.0;
    let bar = &bars[index];
    bar.volume > 2.0 * mean_volume
        && (bar.close - bar.open).abs() < 0.3 * (bar.high - bar.low)
        && bar.close < bar.open
}

fn return_volatility_ratio(bars: &[ConfiguredCandle], index: usize) -> f64 {
    let volatility_at = |end: usize| {
        (end + 1 - 20..=end)
            .map(|bar| (bars[bar].close / bars[bar - 1].close - 1.0).abs())
            .sum::<f64>()
            / 20.0
    };
    let recent = volatility_at(index);
    let baseline = (index + 1 - 100..=index).map(volatility_at).sum::<f64>() / 100.0;
    recent / baseline.max(1e-15)
}

#[test]
fn mr012_event_0_replays_synchronized_signal_gate_and_fixed16_next_open_exit() {
    let fixture = fixture();
    assert_eq!(fixture["candidate_id"], "MR012");
    assert_eq!(fixture["source_event_id"], "0");
    assert_eq!(
        fixture["event_stage"],
        "unified research reference event; focused source-event only, not an admitted live or paper trade"
    );
    assert_eq!(
        integer(&fixture["source_provenance"]["decision_time_ms"]),
        integer(&fixture["expected"]["signal_close_time_ms"])
    );
    assert_eq!(
        fixture["source_provenance"]["warmed_synchronized_symbols_at_signal"],
        fixture["expected"]["eligible_symbol_count"]
    );

    let data = market_data(&fixture);
    let sol = data
        .series
        .get(&strategy::MarketSeriesKey {
            symbol: "SOLUSDT".into(),
            timeframe: "1h".into(),
        })
        .expect("SOL event series exists");
    let signal = &sol[SIGNAL_INDEX];
    let decision_time = integer(&fixture["expected"]["signal_close_time_ms"]);
    assert_eq!(
        signal.open_time_ms,
        integer(&fixture["expected"]["signal_open_time_ms"])
    );
    assert_eq!(signal.close_time_ms, decision_time);
    assert!(absorption_state(sol, SIGNAL_INDEX));
    assert!(!absorption_state(sol, SIGNAL_INDEX - 1));
    assert!(return_volatility_ratio(sol, SIGNAL_INDEX) < 0.75);

    let configuration: StrategyConfiguration =
        serde_json::from_str(CONFIGURATION).expect("canonical MR012 config parses");
    assert!(matches!(
        evaluate_candidate_entry(&configuration, "SOLUSDT", &data, decision_time - 1),
        Err(strategy::ConfiguredEvaluationError::InsufficientWarmup {
            required: 201,
            available: 200,
        })
    ));

    let at_boundary = evaluate_candidate_entry(&configuration, "SOLUSDT", &data, decision_time)
        .expect("signal candle is completed at the next-open boundary");
    assert_eq!(at_boundary.signal_close_time_ms, decision_time);
    assert!(at_boundary.entry_conditions_met);
    assert!(at_boundary.regime_conditions_met);
    assert!(at_boundary.eligible);

    let entry = &sol[SIGNAL_INDEX + 1];
    let next_exit = &sol[SIGNAL_INDEX + 17];
    assert_eq!(entry.open_time_ms, decision_time);
    assert_eq!(entry.open, number(&fixture["expected"]["entry_open"]));
    assert_eq!(
        next_exit.open_time_ms,
        integer(&fixture["expected"]["exit_next_open_time_ms"])
    );
    assert_eq!(
        next_exit.open,
        number(&fixture["expected"]["exit_next_open"])
    );
    let position = CandidatePositionSnapshot {
        identity: at_boundary.identity,
        symbol: "SOLUSDT".into(),
        direction: TradeDirection::Short,
        entry_price: entry.open,
        entry_time_ms: entry.open_time_ms,
        entry_atr: None,
        held_bars: 16,
    };
    let exit = evaluate_candidate_exit(
        &configuration,
        &data,
        &position,
        integer(&fixture["expected"]["exit_trigger_close_time_ms"]),
    )
    .expect("sixteen held completed candles evaluate")
    .expect("source fixed horizon exits after sixteen bars");
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(exit.timestamp_ms, next_exit.open_time_ms);
}
