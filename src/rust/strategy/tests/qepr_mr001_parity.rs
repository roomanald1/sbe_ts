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

const FIXTURE: &str = include_str!("fixtures/qepr_v1/mr001_ada_efficient_trend_event_108.json");
const TWO_HOURS_MS: u64 = 7_200_000;
const EPSILON: f64 = 1.0e-10;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned MR001 fixture is valid JSON")
}

fn decimal<'a>(row: &'a Value, field: &str) -> &'a str {
    row[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} must preserve the research decimal"))
}

fn configuration() -> StrategyConfiguration {
    let efficient_trend = ComponentConfiguration {
        component: StrategyComponent::EfficientTrend,
        version: 1,
        predicate: ComponentPredicate::Efficient,
        parameters: BTreeMap::from([
            ("lookback".into(), ComponentParameter::Integer(20)),
            ("minimum_efficiency".into(), ComponentParameter::Number(0.5)),
        ]),
        direction: None,
    };
    let positive_momentum = ComponentConfiguration {
        component: StrategyComponent::Momentum,
        version: 1,
        predicate: ComponentPredicate::Positive,
        parameters: BTreeMap::from([("lookback".into(), ComponentParameter::Integer(20))]),
        direction: Some(TradeDirection::Long),
    };

    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "MR001".into(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["ADAUSDT".into()],
            universe: None,
            signal_timeframe: "2h".into(),
            direction: TradeDirection::Long,
            reference_markets: vec!["BTCUSDT".into()],
            // The source's local indicator warmup is stricter than the
            // 20-bar efficient-trend gate because its research-level
            // `eligible` gate requires a 200-bar market trend warmup.
            minimum_warmup_bars: 201,
        },
        // MR001 is a regime-only entry. Empty All is the schema's true
        // condition; the source-defined local gate is evaluated separately.
        entry: ConditionExpression::All(vec![]),
        regime: Some(ConditionExpression::All(vec![
            ConditionExpression::Component(efficient_trend),
            ConditionExpression::Component(positive_momentum),
        ])),
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::FixedHoldingPeriod,
                parameters: BTreeMap::from([("bars".into(), ComponentParameter::Integer(16))]),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // These are test-only sentinels. MR001 has no authoritative paper
        // sizing/risk contract; they are not execution-ready values.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "MR001 source 2h aggregate event 108; local predicate only".into(),
            artifact_hashes: BTreeMap::from([
                (
                    "market_regime_research.py".into(),
                    fixture()["source_provenance"]["research_source_sha256"]
                        .as_str()
                        .expect("research source hash")
                        .into(),
                ),
                (
                    "ADAUSDT-candles_15m.csv".into(),
                    fixture()["source_provenance"]["raw_source_sha256"]
                        .as_str()
                        .expect("raw source hash")
                        .into(),
                ),
            ]),
        }),
    }
}

fn market_data(fixture: &Value) -> CandidateMarketData {
    let mut data = CandidateMarketData::default();
    let candles = fixture["aggregate_bars"]
        .as_array()
        .expect("pinned aggregated source bars")
        .iter()
        .map(|row| {
            let open_time_ms = decimal(row, "open_time_ms").parse().expect("open time");
            ConfiguredCandle {
                open_time_ms,
                close_time_ms: open_time_ms + TWO_HOURS_MS,
                open: decimal(row, "open").parse().expect("open"),
                high: decimal(row, "high").parse().expect("high"),
                low: decimal(row, "low").parse().expect("low"),
                close: decimal(row, "close").parse().expect("close"),
                volume: decimal(row, "volume").parse().expect("volume"),
            }
        })
        .collect();
    data.insert("ADAUSDT", "2h", candles);
    data
}

#[test]
fn mr001_efficient_trend_local_gate_and_fixed_exit_boundary_match_source_event() {
    let fixture = fixture();
    let config = configuration();
    let data = market_data(&fixture);
    let source = &fixture["source_reference_event"];
    let expected = &fixture["expected_local_gate"];
    let entry_ms: u64 = decimal(source, "entry_ms").parse().expect("entry boundary");
    let exit_ms: u64 = decimal(source, "exit_ms").parse().expect("exit boundary");

    // Before the completed 2h signal candle closes there are only 200 bars;
    // the configured 201-bar warmup fails closed rather than looking ahead.
    assert!(matches!(
        evaluate_candidate_entry(&config, "ADAUSDT", &data, entry_ms - 1),
        Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: 201,
            available: 200
        })
    ));

    let entry = evaluate_candidate_entry(&config, "ADAUSDT", &data, entry_ms)
        .expect("completed MR001 source candle evaluates");
    assert_eq!(entry.signal_close_time_ms, entry_ms);
    assert!(entry.entry_conditions_met);
    assert!(entry.regime_conditions_met);
    assert!(entry.eligible);
    assert_eq!(expected["local_gate_passes"], true);
    assert_eq!(expected["next_open_entry_ms"], source["entry_ms"]);
    assert_eq!(
        decimal(source, "entry_open").parse::<f64>().unwrap(),
        decimal(expected, "next_open_entry").parse::<f64>().unwrap()
    );

    let local_close: f64 = decimal(expected, "signal_close").parse().unwrap();
    let prior_close: f64 = fixture["aggregate_bars"].as_array().unwrap()[200 - 20]["close"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let momentum = local_close / prior_close - 1.0;
    assert!((momentum - decimal(expected, "momentum20").parse::<f64>().unwrap()).abs() < EPSILON);
    assert!(momentum > 0.0);
    let signal_local_index = 200;
    let path: f64 = fixture["aggregate_bars"].as_array().unwrap()
        [signal_local_index - 20..=signal_local_index]
        .windows(2)
        .map(|pair| {
            let prior: f64 = pair[0]["close"].as_str().unwrap().parse().unwrap();
            let current: f64 = pair[1]["close"].as_str().unwrap().parse().unwrap();
            (current - prior).abs()
        })
        .sum();
    let efficiency = (local_close - prior_close).abs() / path;
    assert!(
        (efficiency - decimal(expected, "efficiency20").parse::<f64>().unwrap()).abs() < EPSILON
    );
    assert!(efficiency > 0.5);

    // At the fixed 16-bar boundary, the completed-candle exit trigger lands
    // at the source's next-open timestamp. The source next-open price is
    // pinned independently; Strategy emits the trigger, not a fill.
    let position = CandidatePositionSnapshot {
        identity: entry.identity,
        symbol: "ADAUSDT".into(),
        direction: TradeDirection::Long,
        entry_price: decimal(source, "entry_open").parse().unwrap(),
        entry_time_ms: entry_ms,
        entry_atr: None,
        held_bars: 16,
    };
    let exit = evaluate_candidate_exit(&config, &data, &position, exit_ms)
        .expect("fixed holding exit evaluates")
        .expect("fixed holding boundary triggers");
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(exit.timestamp_ms, exit_ms);
    assert_eq!(exit.reason, "holding_period");
    assert_eq!(expected["exit_distance_bars"], "16");
    assert_eq!(expected["next_open_exit"], source["exit_open"]);
}
