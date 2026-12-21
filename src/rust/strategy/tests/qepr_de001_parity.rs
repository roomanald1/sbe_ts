use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const CONFIG: &str = include_str!("fixtures/qepr_v1/configurations/de001.json");
const FIXTURE: &str = include_str!("fixtures/qepr_v1/de001_doge_daily_trailing_event_6766.json");
const DAILY_MS: u64 = 86_400_000;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DE001 event fixture is valid JSON")
}

fn number(value: &Value) -> f64 {
    value
        .as_str()
        .expect("source prices remain decimal strings")
        .parse()
        .expect("source decimal is numeric")
}

fn integer(value: &Value) -> u64 {
    value.as_u64().expect("fixture integer is unsigned")
}

fn source_candles(fixture: &Value) -> Vec<ConfiguredCandle> {
    let rows = fixture["daily_bars"].as_array().expect("daily bars");
    rows.iter()
        .map(|row| ConfiguredCandle {
            open_time_ms: integer(&row[0]),
            close_time_ms: integer(&row[0]) + DAILY_MS,
            open: number(&row[1]),
            high: number(&row[2]),
            low: number(&row[3]),
            close: number(&row[4]),
            volume: number(&row[5]),
        })
        .collect()
}

#[test]
fn de001_source_event_6766_preserves_close_signal_next_open_and_atr_trail() {
    let fixture = fixture();
    assert_eq!(
        fixture["source_provenance"]["source_sha256"],
        "e2f6a580d4ec279918391b680348aba3306f51af12f9cff20d089d000ab6dd1d"
    );
    assert_eq!(fixture["source_event"]["unified_ledger_event_id"], "6766");
    let configuration: StrategyConfiguration =
        serde_json::from_str(CONFIG).expect("canonical DE001 config parses");
    let candles = source_candles(&fixture);
    let first_index = integer(&fixture["source_provenance"]["first_aggregate_index_in_source"]);
    assert_eq!(
        candles.len(),
        integer(&fixture["source_provenance"]["aggregate_bar_count"]) as usize
    );
    for pair in candles.windows(2) {
        assert_eq!(pair[1].open_time_ms - pair[0].open_time_ms, DAILY_MS);
    }
    let signal_index =
        integer(&fixture["expected_source_values"]["signal_aggregate_index"]) - first_index;
    let event = &fixture["source_event"];
    let expected = &fixture["expected_source_values"];
    let signal_candle = &candles[signal_index as usize];
    let entry_candle = &candles[signal_index as usize + 1];
    assert_eq!(signal_candle.close_time_ms, integer(&event["entry_ms"]));
    assert_eq!(signal_candle.close, number(&expected["signal_close"]));
    assert_eq!(entry_candle.open_time_ms, integer(&event["entry_ms"]));
    assert_eq!(entry_candle.open, number(&event["entry_open"]));
    assert!(
        (signal_candle.close / candles[signal_index as usize - 20].close
            - 1.0
            - number(&expected["momentum20"]))
        .abs()
            < 1.0e-14
    );
    let one_bar_return = signal_candle.close / candles[signal_index as usize - 1].close - 1.0;
    let previous_return =
        candles[signal_index as usize - 1].close / candles[signal_index as usize - 2].close - 1.0;
    assert!((one_bar_return - number(&expected["return1"])).abs() < 1.0e-14);
    assert!(
        (one_bar_return - previous_return - number(&expected["return_acceleration1"])).abs()
            < 1.0e-14
    );

    let mut market_data = CandidateMarketData::default();
    market_data.insert("DOGEUSDT", "1d", candles);
    let entry_time = integer(&event["entry_ms"]);
    let before = evaluate_candidate_entry(&configuration, "DOGEUSDT", &market_data, entry_time - 1)
        .expect("previous completed daily bar is available");
    assert_eq!(before.signal_close_time_ms, entry_time - DAILY_MS);
    assert!(
        !before.eligible,
        "the later source signal candle is not visible yet"
    );

    let at_close = evaluate_candidate_entry(&configuration, "DOGEUSDT", &market_data, entry_time)
        .expect("completed source candle is available at the boundary");
    assert_eq!(at_close.signal_close_time_ms, entry_time);
    assert!(at_close.entry_conditions_met);
    assert!(at_close.regime_conditions_met);
    assert!(at_close.eligible);

    let position = CandidatePositionSnapshot {
        identity: at_close.identity,
        symbol: "DOGEUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: number(&event["entry_open"]),
        entry_time_ms: entry_time,
        // The evaluator derives the frozen source ATR from the last completed
        // signal candle when the execution snapshot omits it.
        entry_atr: None,
        held_bars: 2,
    };
    let exit_time = integer(&event["exit_ms"]);
    let exit = evaluate_candidate_exit(&configuration, &market_data, &position, exit_time)
        .expect("ATR trail evaluation succeeds")
        .expect("the source trail was touched");
    assert_eq!(exit.component, ExitComponent::AtrCloseTrailingStop);
    assert_eq!(exit.timestamp_ms, exit_time);
    assert_eq!(exit.trigger_price, number(&event["exit_open"]));
    assert_eq!(
        exit.trigger_price,
        number(&expected["initial_stop"]),
        "the first lower wick reaches the frozen signal-candle ATR stop"
    );
}
