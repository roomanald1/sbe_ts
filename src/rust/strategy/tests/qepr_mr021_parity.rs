use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/mr021_xrp_4h_event_4128.json");
const CONFIGURATION: &str = include_str!("fixtures/qepr_v1/configurations/mr021.json");
const FOUR_HOURS_MS: u64 = 14_400_000;

fn integer(value: &Value) -> u64 {
    value.as_u64().expect("fixture integer is unsigned")
}

fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        .expect("fixture number is valid")
}

#[test]
fn mr021_event_4128_replays_synchronized_breadth_entry_and_next_open_exit_boundary() {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture parses");
    assert_eq!(fixture["candidate_id"], "MR021");
    assert_eq!(fixture["source_event_id"], "4128");
    let expected = &fixture["expected"];
    let configuration: StrategyConfiguration =
        serde_json::from_str(CONFIGURATION).expect("canonical MR021 config parses");

    let mut market_data = CandidateMarketData::default();
    let candle_sets = fixture["candles_4h"]
        .as_object()
        .expect("ten aligned source symbol series are pinned");
    assert_eq!(candle_sets.len(), 10);
    for (symbol, rows) in candle_sets {
        let candles = rows
            .as_array()
            .expect("symbol candles are an array")
            .iter()
            .map(|row| ConfiguredCandle {
                open_time_ms: integer(&row["open_time_ms"]),
                close_time_ms: integer(&row["open_time_ms"]) + FOUR_HOURS_MS,
                open: number(&row["open"]),
                high: number(&row["high"]),
                low: number(&row["low"]),
                close: number(&row["close"]),
                volume: number(&row["volume"]),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            candles.len(),
            218,
            "all symbols share exact warmup and exit coverage"
        );
        assert!(
            candles
                .windows(2)
                .all(|pair| { pair[0].close_time_ms == pair[1].open_time_ms })
        );
        market_data.insert(symbol, "4h", candles);
    }

    let decision_time = integer(&expected["signal_close_time_ms"]);
    let decision = evaluate_candidate_entry(&configuration, "XRPUSDT", &market_data, decision_time)
        .expect("completed aligned source event evaluates");
    assert_eq!(decision.signal_close_time_ms, decision_time);
    assert!(decision.entry_conditions_met);
    assert!(decision.regime_conditions_met);
    assert!(decision.eligible);

    assert_eq!(integer(&expected["entry_open_time_ms"]), decision_time);
    let xrp = candle_sets["XRPUSDT"].as_array().unwrap();
    assert!((number(&xrp[200]["close"]) - number(&expected["signal_close"])).abs() < 1e-12);
    let prior_bar_upper = xrp[179..199]
        .iter()
        .map(|row| number(&row["high"]))
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(number(&xrp[199]["close"]) <= prior_bar_upper);
    assert_eq!(expected["prior_signal_breakout"], false);
    assert!(number(&xrp[200]["close"]) > number(&expected["prior_20_high"]));
    assert_eq!(number(&xrp[201]["open"]), number(&expected["entry_open"]));
    assert_eq!(
        integer(&expected["breadth_bullish_count"]),
        (0..10)
            .filter(|index| {
                let rows = candle_sets
                    .values()
                    .nth(*index)
                    .unwrap()
                    .as_array()
                    .unwrap();
                let mean = (1..=200)
                    .map(|bar| number(&rows[bar]["close"]))
                    .sum::<f64>()
                    / 200.0;
                number(&rows[200]["close"]) > mean
            })
            .count() as u64
    );
    assert!(number(&expected["breadth_ratio"]) > 0.7);

    let position = CandidatePositionSnapshot {
        identity: decision.identity,
        symbol: "XRPUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: number(&expected["entry_open"]),
        entry_time_ms: integer(&expected["entry_open_time_ms"]),
        entry_atr: None,
        held_bars: 16,
    };
    let exit_time = integer(&expected["exit_trigger_time_ms"]);
    let exit = evaluate_candidate_exit(&configuration, &market_data, &position, exit_time)
        .expect("fixed-horizon exit evaluates at the completed sixteenth hold bar")
        .expect("source horizon triggers an exit");
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(exit.timestamp_ms, exit_time);
    let last_held = xrp[216].as_object().unwrap();
    assert_eq!(
        integer(&expected["exit_next_open_time_ms"]),
        integer(&last_held["open_time_ms"]) + FOUR_HOURS_MS
    );
    assert_eq!(
        number(&xrp[217]["open"]),
        number(&expected["exit_next_open"])
    );
}
