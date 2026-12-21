use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, StrategyConfiguration,
    TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/mr003_ada_4h_event_1194.json");
const CONFIGURATION: &str = include_str!("fixtures/qepr_v1/configurations/mr003.json");
const FOUR_HOURS_MS: u64 = 14_400_000;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned MR003 fixture is valid JSON")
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

fn source_candles(fixture: &Value, symbol: &str) -> Vec<ConfiguredCandle> {
    fixture["candles_4h"][symbol]
        .as_array()
        .expect("source-derived 4h series exists")
        .iter()
        .map(|bar| ConfiguredCandle {
            open_time_ms: integer(&bar["open_time_ms"]),
            close_time_ms: integer(&bar["open_time_ms"]) + FOUR_HOURS_MS,
            open: number(&bar["open"]),
            high: number(&bar["high"]),
            low: number(&bar["low"]),
            close: number(&bar["close"]),
            volume: number(&bar["volume"]),
        })
        .collect()
}

#[test]
fn mr003_event_1194_replays_aligned_donchian_rank_and_next_open_horizon() {
    let fixture = fixture();
    assert_eq!(fixture["candidate_id"], "MR003");
    assert_eq!(fixture["source_event_id"], "1194");
    let expected = &fixture["expected"];
    let decision_ms = integer(&expected["signal_close_time_ms"]);
    let mut market_data = CandidateMarketData::default();
    let universe = fixture["candles_4h"]
        .as_object()
        .expect("source universe is an object");
    for symbol in universe.keys() {
        market_data.insert(symbol, "4h", source_candles(&fixture, symbol));
    }

    let configuration: StrategyConfiguration =
        serde_json::from_str(CONFIGURATION).expect("canonical MR003 configuration parses");
    assert!(matches!(
        evaluate_candidate_entry(&configuration, "ADAUSDT", &market_data, decision_ms - 1),
        Err(strategy::ConfiguredEvaluationError::InsufficientWarmup {
            required: 201,
            available: 200,
        })
    ));

    let entry = evaluate_candidate_entry(&configuration, "ADAUSDT", &market_data, decision_ms)
        .expect("completed MR003 signal and synchronized universe evaluate");
    assert_eq!(entry.identity.candidate_id, "MR003");
    assert_eq!(entry.signal_close_time_ms, decision_ms);
    assert!(entry.entry_conditions_met);
    assert!(entry.regime_conditions_met);
    assert!(entry.eligible);

    let ada = source_candles(&fixture, "ADAUSDT");
    let signal_index = ada
        .iter()
        .position(|bar| bar.close_time_ms == decision_ms)
        .expect("signal bar is pinned");
    let prior_20_high = ada[signal_index - 20..signal_index]
        .iter()
        .map(|bar| bar.high)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!((prior_20_high - number(&expected["prior_20_high"])).abs() < 1e-12);
    assert!(ada[signal_index].close > prior_20_high);
    let previous_index = signal_index - 1;
    let previous_20_high = ada[previous_index - 20..previous_index]
        .iter()
        .map(|bar| bar.high)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(ada[previous_index].close <= previous_20_high);
    assert!((ada[signal_index].close - number(&expected["signal_close"])).abs() < 1e-12);

    let strengths = universe
        .keys()
        .map(|symbol| {
            let bars = source_candles(&fixture, symbol);
            let index = bars
                .iter()
                .position(|bar| bar.close_time_ms == decision_ms)
                .expect("each source asset aligns to signal close");
            bars[index].close / bars[index - 20].close - 1.0
        })
        .collect::<Vec<_>>();
    let ada_strength = {
        let index = signal_index;
        ada[index].close / ada[index - 20].close - 1.0
    };
    let strict_outperformers = strengths
        .iter()
        .filter(|strength| **strength > ada_strength)
        .count();
    assert_eq!(
        strict_outperformers as u64,
        integer(&expected["strictly_greater_strength_count"])
    );
    assert!(strict_outperformers < 2, "source ties share rank");
    assert!(integer(&expected["eligible_asset_count"]) >= 5);
    assert!(number(&expected["btc_trend"]).is_finite());

    let position = CandidatePositionSnapshot {
        identity: entry.identity,
        symbol: "ADAUSDT".into(),
        direction: TradeDirection::Long,
        entry_price: number(&expected["entry_open"]),
        entry_time_ms: integer(&expected["entry_open_time_ms"]),
        entry_atr: None,
        held_bars: 4,
    };
    let exit_time_ms = integer(&expected["exit_trigger_time_ms"]);
    let exit = evaluate_candidate_exit(&configuration, &market_data, &position, exit_time_ms)
        .expect("four completed holding bars evaluate")
        .expect("fixed-four exit triggers");
    assert_eq!(exit.timestamp_ms, exit_time_ms);
    assert_eq!(exit.reason, "holding_period");
    assert_eq!(
        integer(&expected["exit_next_open_time_ms"]),
        exit.timestamp_ms
    );
    let next_open = ada
        .iter()
        .find(|bar| bar.open_time_ms == exit_time_ms)
        .expect("next-open execution candle is pinned");
    assert!((number(&expected["exit_next_open"]) - next_open.open).abs() < 1e-12);
}
