use std::collections::BTreeMap;

use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, CandidateRiskSettings, CandidateSource,
    ComponentConfiguration, ComponentParameter, ComponentPredicate, ConditionExpression,
    ConfiguredCandle, ConfiguredEvaluationError, ExitComponent, ExitPolicy, ExitRule,
    MarketDefinition, ResearchProvenance, STRATEGY_CONFIGURATION_SCHEMA_VERSION, SignalTiming,
    SimultaneousExitResolution, StrategyComponent, StrategyConfiguration, TradeDirection,
    evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/day004_eth_btc_sma_parity_event_10224.json");
const DAILY_MS: u64 = 86_400_000;
const SMA_EPSILON: f64 = 1e-8;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DAY004 fixture is valid JSON")
}

fn decimal<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} must preserve its source decimal string"))
}

fn sma(symbol: &str, bars: &[ConfiguredCandle], index: usize, period: usize) -> f64 {
    let start = index + 1 - period;
    let values = &bars[start..=index];
    let result = values.iter().map(|bar| bar.close).sum::<f64>() / period as f64;
    let _ = symbol;
    result
}

fn sma_condition(lookback: i64, reference_symbol: Option<&str>) -> ConditionExpression {
    let mut parameters = BTreeMap::from([
        ("lookback".to_owned(), ComponentParameter::Integer(lookback)),
        (
            "price_field".to_owned(),
            ComponentParameter::Text("close".to_owned()),
        ),
    ]);
    if let Some(symbol) = reference_symbol {
        parameters.insert(
            "reference_symbol".to_owned(),
            ComponentParameter::Text(symbol.to_owned()),
        );
    }
    ConditionExpression::Component(ComponentConfiguration {
        component: StrategyComponent::Sma,
        version: 1,
        predicate: ComponentPredicate::PriceAbove,
        parameters,
        direction: None,
    })
}

fn configuration(fixture: &Value) -> StrategyConfiguration {
    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "DAY004".to_owned(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["ETHUSDT".to_owned()],
            universe: None,
            signal_timeframe: "1d".to_owned(),
            direction: TradeDirection::Long,
            reference_markets: vec!["BTCUSDT".to_owned()],
            minimum_warmup_bars: 50,
        },
        entry: sma_condition(50, None),
        regime: Some(sma_condition(200, Some("BTCUSDT"))),
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::SignalInvalidation,
                parameters: BTreeMap::new(),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // Evaluator-only sentinels; DAY004 has no source-authoritative
        // candidate budget/sizing or exchange instrument contract.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DAY004 pinned daily source candle fixture".to_owned(),
            artifact_hashes: BTreeMap::from([
                (
                    "ETHUSDT-1d.json".to_owned(),
                    fixture["source_provenance"]["candle_sha256"]["ETHUSDT"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                ),
                (
                    "BTCUSDT-1d.json".to_owned(),
                    fixture["source_provenance"]["candle_sha256"]["BTCUSDT"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                ),
            ]),
        }),
    }
}

fn market_data(fixture: &Value) -> (CandidateMarketData, BTreeMap<String, Vec<ConfiguredCandle>>) {
    let mut data = CandidateMarketData::default();
    let mut indexed = BTreeMap::new();
    for symbol in ["ETHUSDT", "BTCUSDT"] {
        let bars = fixture["raw_bars"][symbol]
            .as_array()
            .expect("exact source OHLCV rows");
        let candles = bars
            .iter()
            .map(|row| {
                let open_time_ms = row["open_time_ms"].as_u64().expect("source open time");
                ConfiguredCandle {
                    open_time_ms,
                    close_time_ms: open_time_ms + DAILY_MS,
                    open: decimal(row, "open_price").parse().expect("source open"),
                    high: decimal(row, "high_price").parse().expect("source high"),
                    low: decimal(row, "low_price").parse().expect("source low"),
                    close: decimal(row, "close_price").parse().expect("source close"),
                    volume: decimal(row, "volume").parse().expect("source volume"),
                }
            })
            .collect::<Vec<_>>();
        data.insert(symbol, "1d", candles.clone());
        indexed.insert(symbol.to_owned(), candles);
    }
    (data, indexed)
}

fn source_index(fixture: &Value, symbol: &str, raw_index: usize) -> usize {
    fixture["raw_bars"][symbol]
        .as_array()
        .unwrap()
        .iter()
        .position(|row| row["source_row_index"].as_u64() == Some(raw_index as u64))
        .unwrap_or_else(|| panic!("source row {raw_index} missing for {symbol}"))
}

#[test]
fn day004_eth_sma50_btc_sma200_reference_gate_and_invalidation_match_pinned_candles() {
    let fixture = fixture();
    let config = configuration(&fixture);
    let (market_data, indexed) = market_data(&fixture);
    let eth = &indexed["ETHUSDT"];
    let btc = &indexed["BTCUSDT"];
    let expected = &fixture["expected_assertions"];
    let entry = &expected["entry_signal"];
    let entry_eth_index = source_index(
        &fixture,
        "ETHUSDT",
        entry["eth_signal_source_row_index"].as_u64().unwrap() as usize,
    );
    let entry_btc_index = source_index(
        &fixture,
        "BTCUSDT",
        entry["btc_signal_source_row_index"].as_u64().unwrap() as usize,
    );

    let eth_sma = sma("ETHUSDT", eth, entry_eth_index, 50);
    let btc_sma = sma("BTCUSDT", btc, entry_btc_index, 200);
    assert!((eth_sma - entry["eth_sma50"].as_f64().unwrap()).abs() <= SMA_EPSILON);
    assert!((btc_sma - entry["btc_sma200"].as_f64().unwrap()).abs() <= SMA_EPSILON);
    assert_eq!(eth[entry_eth_index].close > eth_sma, true);
    assert_eq!(btc[entry_btc_index].close > btc_sma, true);
    assert_eq!(
        eth[entry_eth_index].close_time_ms,
        btc[entry_btc_index].close_time_ms
    );

    // The exact open boundary belongs to the following candle. One millisecond
    // before it, the prior ETH close is incomplete and cannot be consumed.
    let decision_ms = entry["signal_close_time_ms"].as_u64().unwrap();
    assert!(matches!(
        evaluate_candidate_entry(&config, "ETHUSDT", &market_data, decision_ms - 1),
        Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: 50,
            available: 49
        })
    ));
    let evaluated = evaluate_candidate_entry(&config, "ETHUSDT", &market_data, decision_ms)
        .expect("completed ETH and aligned BTC source candles evaluate");
    assert!(evaluated.entry_conditions_met);
    assert!(evaluated.regime_conditions_met);
    assert!(evaluated.eligible);
    assert_eq!(evaluated.signal_close_time_ms, decision_ms);

    let event = &fixture["source_provenance"]["source_event"];
    let entry_open = &expected["entry_open"];
    assert_eq!(
        event["decision_ms"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap(),
        decision_ms
    );
    assert_eq!(entry_open["open_time_ms"].as_u64().unwrap(), decision_ms);
    let entry_open_index = source_index(
        &fixture,
        "ETHUSDT",
        entry_open["source_row_index"].as_u64().unwrap() as usize,
    );
    assert_eq!(
        eth[entry_open_index].open,
        decimal(entry_open, "open_price").parse::<f64>().unwrap()
    );

    let invalidation = &expected["first_invalidation"];
    let invalidation_eth_index = source_index(
        &fixture,
        "ETHUSDT",
        invalidation["signal_candle_source_row_index"]
            .as_u64()
            .unwrap() as usize,
    );
    let invalidation_btc_index = source_index(
        &fixture,
        "BTCUSDT",
        invalidation["signal_candle_source_row_index"]
            .as_u64()
            .unwrap() as usize,
    );
    let eth_exit_sma = sma("ETHUSDT", eth, invalidation_eth_index, 50);
    let btc_exit_sma = sma("BTCUSDT", btc, invalidation_btc_index, 200);
    assert!((eth_exit_sma - invalidation["eth_sma50"].as_f64().unwrap()).abs() <= SMA_EPSILON);
    assert!((btc_exit_sma - invalidation["btc_sma200"].as_f64().unwrap()).abs() <= SMA_EPSILON);
    assert!(eth[invalidation_eth_index].close < eth_exit_sma);
    assert!(
        btc[invalidation_btc_index].close > btc_exit_sma,
        "BTC gate remains active; ETH SMA50 is the invalidation cause"
    );

    let held_bars = event["hold_bars"].as_str().unwrap().parse::<u32>().unwrap();
    let position = CandidatePositionSnapshot {
        identity: evaluated.identity,
        symbol: "ETHUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: decimal(entry_open, "open_price").parse().unwrap(),
        entry_time_ms: decision_ms,
        entry_atr: None,
        held_bars,
    };
    let exit_time_ms = expected["exit_next_open"]["open_time_ms"].as_u64().unwrap();
    let exit = evaluate_candidate_exit(&config, &market_data, &position, exit_time_ms)
        .expect("DAY004 exit evaluator runs with the synchronized BTC series")
        .expect("first false completed ETH SMA50 invalidates the position");
    assert_eq!(exit.component, ExitComponent::SignalInvalidation);
    assert_eq!(
        exit.timestamp_ms,
        invalidation["signal_close_time_ms"].as_u64().unwrap()
    );
    assert_eq!(exit.reason, "signal_invalidated");

    let exit_open = &expected["exit_next_open"];
    let exit_open_index = source_index(
        &fixture,
        "ETHUSDT",
        exit_open["source_row_index"].as_u64().unwrap() as usize,
    );
    assert_eq!(
        exit_time_ms,
        invalidation["signal_close_time_ms"].as_u64().unwrap()
    );
    assert_eq!(eth[exit_open_index].open_time_ms, exit_time_ms);
    assert_eq!(
        eth[exit_open_index].open,
        decimal(exit_open, "open_price").parse::<f64>().unwrap()
    );
    assert_eq!(
        exit_open["source_row_index"].as_u64().unwrap()
            - entry_open["source_row_index"].as_u64().unwrap(),
        exit_open["hold_bars"].as_u64().unwrap()
    );

    let ledger = &fixture["source_provenance"]["unified_ledger_event"];
    assert_eq!(ledger["id"].as_str(), Some("10224"));
    for field in [
        "candidate_id",
        "symbol",
        "entry_ms",
        "exit_ms",
        "hold_bars",
        "entry_open",
        "exit_open",
    ] {
        assert_eq!(
            event[field], ledger[field],
            "event-stage mapping differs for {field}"
        );
    }
    assert_eq!(ledger["family"], "all");
    assert_eq!(ledger["cost_bps"], "20");
    assert_eq!(expected["ledger_row_id"].as_u64(), Some(10_224));
}
