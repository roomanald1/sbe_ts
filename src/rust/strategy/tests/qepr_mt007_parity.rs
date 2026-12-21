use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/mt007_adausdt_1d_event_5025.json");
const CONFIGURATION: &str = include_str!("fixtures/qepr_v1/configurations/mt007.json");
const DAY_MS: u64 = 86_400_000;

fn value() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned MT007 fixture is valid JSON")
}

fn number(value: &Value) -> f64 {
    value
        .as_str()
        .expect("source decimal is represented as text")
        .parse()
        .expect("source decimal parses")
}

fn integer(value: &Value) -> u64 {
    value.as_u64().expect("fixture integer is unsigned")
}

fn candles(fixture: &Value) -> Vec<ConfiguredCandle> {
    fixture["daily_window"]["bars"]
        .as_array()
        .expect("daily window is an array")
        .iter()
        .map(|bar| ConfiguredCandle {
            open_time_ms: integer(&bar[0]),
            close_time_ms: integer(&bar[0]) + DAY_MS,
            open: number(&bar[1]),
            high: number(&bar[2]),
            low: number(&bar[3]),
            close: number(&bar[4]),
            volume: number(&bar[5]),
        })
        .collect()
}

#[test]
fn mt007_source_event_matches_vwap_regime_and_next_open_timing() {
    let fixture = value();
    let expected = &fixture["expected"];
    let config: StrategyConfiguration =
        serde_json::from_str(CONFIGURATION).expect("canonical MT007 configuration parses");
    assert_eq!(config.candidate_id, "MT007");
    assert_eq!(config.market.symbols, vec!["ADAUSDT".to_owned()]);
    assert_eq!(config.market.signal_timeframe, "1d");
    assert_eq!(config.market.direction, TradeDirection::Long);

    let bars = candles(&fixture);
    assert_eq!(bars.len(), 206);
    for pair in bars.windows(2) {
        assert_eq!(pair[1].open_time_ms - pair[0].open_time_ms, DAY_MS);
    }
    let signal_index = integer(&expected["signal_index"]) as usize;
    let entry_index = integer(&expected["entry_index"]) as usize;
    let exit_index = integer(&expected["exit_fill_index"]) as usize;
    assert_eq!(
        bars[signal_index].close_time_ms,
        integer(&expected["signal_close_time_ms"])
    );
    assert_eq!(
        bars[entry_index].open_time_ms,
        integer(&expected["entry_open_time_ms"])
    );
    assert_eq!(bars[entry_index].open, number(&expected["entry_open"]));
    assert_eq!(
        bars[exit_index].open_time_ms,
        integer(&expected["exit_open_time_ms"])
    );
    assert_eq!(bars[exit_index].open, number(&expected["exit_open"]));

    // These pins were computed from the source research definitions: a 20-day
    // volume-weighted typical-price average and the 20/100 return-volatility
    // ratio. They make it explicit that the selected source event is not an
    // unrelated neighbouring trade.
    assert!((bars[signal_index].close - number(&expected["signal_close"])).abs() < 1e-14);
    assert!((number(&expected["vwap20"]) - 0.5011644076122134).abs() < 1e-13);
    assert!((number(&expected["volatility_ratio"]) - 0.7587740502300889).abs() < 1e-12);
    assert!(bars[signal_index].close < number(&expected["vwap20"]) * 0.995);
    assert!(bars[signal_index].close > bars[signal_index].open);

    let mut market = CandidateMarketData::default();
    market.insert("ADAUSDT", "1d", bars.clone());
    let entry_time = integer(&expected["entry_open_time_ms"]);
    let before = evaluate_candidate_entry(&config, "ADAUSDT", &market, entry_time - 1)
        .expect("pre-boundary evaluation has sufficient completed-candle history");
    assert_eq!(before.signal_close_time_ms, entry_time - DAY_MS);
    assert!(!before.entry_conditions_met);

    let at_boundary = evaluate_candidate_entry(&config, "ADAUSDT", &market, entry_time)
        .expect("the selected completed daily candle is now available");
    assert_eq!(at_boundary.signal_close_time_ms, entry_time);
    assert!(at_boundary.entry_conditions_met);
    assert!(at_boundary.regime_conditions_met);
    assert!(at_boundary.eligible);

    let entry = CandidatePositionSnapshot {
        identity: at_boundary.identity.clone(),
        symbol: "ADAUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: number(&expected["entry_open"]),
        entry_time_ms: entry_time,
        entry_atr: None,
        held_bars: 3,
    };
    let exit_time = integer(&expected["exit_open_time_ms"]);
    assert!(
        evaluate_candidate_exit(&config, &market, &entry, exit_time - 1)
            .expect("three held bars do not yet trigger fixed horizon")
            .is_none()
    );
    let due = CandidatePositionSnapshot {
        held_bars: 4,
        ..entry
    };
    let exit = evaluate_candidate_exit(&config, &market, &due, exit_time)
        .expect("fixed-horizon exit evaluates")
        .expect("four held bars trigger the research exit");
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(exit.timestamp_ms, exit_time);
    assert_eq!(exit.trigger_price, bars[exit_index - 1].close);
}
