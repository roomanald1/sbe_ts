use std::collections::BTreeMap;

use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, CandidateRiskSettings, CandidateSource,
    ComponentConfiguration, ComponentParameter, ComponentPredicate, ConfiguredCandle,
    ConditionExpression, ExitComponent, ExitPolicy, ExitRule, MarketDefinition, ResearchProvenance,
    SignalTiming, SimultaneousExitResolution, StrategyComponent, StrategyConfiguration,
    TradeDirection, STRATEGY_CONFIGURATION_SCHEMA_VERSION, ConfiguredEvaluationError,
    evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/day001_btc_sma50_event_10104.json");
const DAILY_MS: u64 = 86_400_000;
const SMA_EPSILON: f64 = 1.0e-8;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DAY001 fixture is valid JSON")
}

fn decimal<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} must preserve its source decimal string"))
}

fn configuration() -> StrategyConfiguration {
    let entry = ConditionExpression::Component(ComponentConfiguration {
        component: StrategyComponent::Sma,
        version: 1,
        predicate: ComponentPredicate::PriceAbove,
        parameters: [
            ("lookback".to_owned(), ComponentParameter::Integer(50)),
            (
                "price_field".to_owned(),
                ComponentParameter::Text("close".to_owned()),
            ),
        ]
        .into_iter()
        .collect(),
        direction: None,
    });

    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "DAY001".to_owned(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["BTCUSDT".to_owned()],
            universe: None,
            signal_timeframe: "1d".to_owned(),
            direction: TradeDirection::Long,
            reference_markets: vec![],
            minimum_warmup_bars: 50,
        },
        entry: entry.clone(),
        regime: None,
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::SignalInvalidation,
                parameters: BTreeMap::new(),
            }],
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // The evaluator does not read risk settings. These zeros are test-harness
        // sentinels only and are not historical candidate parameters or activation data.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DAY001 pinned source-candle fixture".to_owned(),
            artifact_hashes: BTreeMap::from([
                (
                    "BTCUSDT-1d.json".to_owned(),
                    "22a6ed249eabb3e0f337709a30be9b35296d2b5140d3ce18645c369596c6f36b"
                        .to_owned(),
                ),
                (
                    "portfolio_daily.py".to_owned(),
                    "c61469c8aab017b6d12d469eafd4a872f368d9f326eb010ebbc22ddcca444050"
                        .to_owned(),
                ),
            ]),
        }),
    }
}

fn market_data(fixture: &Value) -> (CandidateMarketData, Vec<(usize, ConfiguredCandle)>) {
    let mut indexed = Vec::new();
    for row in fixture["raw_bars"].as_array().expect("raw bars") {
        let candle = ConfiguredCandle {
            open_time_ms: row["open_time_ms"].as_u64().expect("open time"),
            close_time_ms: row["open_time_ms"].as_u64().expect("open time") + DAILY_MS,
            open: decimal(row, "open_price").parse().expect("source open"),
            high: decimal(row, "high_price").parse().expect("source high"),
            low: decimal(row, "low_price").parse().expect("source low"),
            close: decimal(row, "close_price").parse().expect("source close"),
            volume: decimal(row, "volume").parse().expect("source volume"),
        };
        indexed.push((
            row["raw_row_index"].as_u64().expect("raw index") as usize,
            candle,
        ));
    }
    let mut data = CandidateMarketData::default();
    data.insert(
        "BTCUSDT",
        "1d",
        indexed.iter().map(|(_, candle)| candle.clone()).collect(),
    );
    (data, indexed)
}

#[test]
fn day001_sma50_completed_signal_next_open_and_first_invalidation_match_pinned_source() {
    let fixture = fixture();
    let config = configuration();
    let (market_data, indexed) = market_data(&fixture);
    let by_raw_index: BTreeMap<usize, &ConfiguredCandle> = indexed
        .iter()
        .map(|(index, candle)| (*index, candle))
        .collect();

    // Check the source's 50-close rolling value and exact boolean at each
    // completed signal bar; evaluation_time_ms excludes a bar until its close.
    for expected in fixture["expected_signal_checks"]
        .as_array()
        .expect("signal checks")
    {
        let raw_index = expected["signal_candle_raw_row_index"]
            .as_u64()
            .expect("signal raw index") as usize;
        let start = raw_index - 49;
        let sma = (start..=raw_index)
            .map(|index| by_raw_index[&index].close)
            .sum::<f64>()
            / 50.0;
        let expected_sma = expected["sma50"].as_f64().expect("expected SMA");
        assert!(
            (sma - expected_sma).abs() <= SMA_EPSILON,
            "raw row {raw_index}: SMA50 {sma} != source {expected_sma}"
        );

        let available_at = expected["signal_available_at_ms"]
            .as_u64()
            .expect("signal availability timestamp");
        let evaluation = evaluate_candidate_entry(&config, "BTCUSDT", &market_data, available_at)
            .expect("source signal bar is complete at its close boundary");
        let active = expected["active"].as_bool().expect("expected active state");
        assert_eq!(evaluation.evaluated_at_ms, available_at);
        assert_eq!(evaluation.signal_close_time_ms, available_at);
        assert_eq!(evaluation.entry_conditions_met, active);
        assert!(evaluation.regime_conditions_met);
        assert_eq!(evaluation.eligible, active);
        assert_eq!(by_raw_index[&raw_index].close > sma, active);
    }

    let event = &fixture["source_provenance"]["source_event"];
    let assertions = &fixture["expected_assertions"];
    let entry_time = assertions["entry_open"]["open_time_ms"]
        .as_u64()
        .expect("entry timestamp");
    let entry_open = decimal(&assertions["entry_open"], "open_price")
        .parse::<f64>()
        .expect("expected entry open");
    let decision_time = event["decision_ms"]
        .as_str()
        .expect("decision ms")
        .parse::<u64>()
        .expect("decision ms integer");
    assert_eq!(decision_time, entry_time);
    let entry_signal_raw_index = assertions["entry_signal_candle"]["raw_row_index"]
        .as_u64()
        .expect("entry signal row") as usize;
    assert_eq!(
        by_raw_index[&entry_signal_raw_index].close_time_ms,
        decision_time
    );
    let entry_open_raw_index = assertions["entry_open"]["raw_row_index"]
        .as_u64()
        .expect("entry open row") as usize;
    assert_eq!(by_raw_index[&entry_open_raw_index].open, entry_open);

    // One millisecond before the decision boundary the signal candle is not
    // complete, so the evaluator must not consume it as the entry decision.
    assert!(matches!(
        evaluate_candidate_entry(&config, "BTCUSDT", &market_data, entry_time - 1),
        Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: 50,
            available: 49
        })
    ));

    let exit_time = assertions["exit_next_open"]["open_time_ms"]
        .as_u64()
        .expect("exit timestamp");
    let position = CandidatePositionSnapshot {
        identity: evaluate_candidate_entry(&config, "BTCUSDT", &market_data, entry_time)
            .expect("entry is eligible")
            .identity,
        symbol: "BTCUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: entry_open,
        entry_time_ms: entry_time,
        entry_atr: None,
        held_bars: assertions["exit_next_open"]["hold_bars"]
            .as_u64()
            .expect("hold bars") as u32,
    };
    let exit = evaluate_candidate_exit(&config, &market_data, &position, exit_time)
        .expect("exit evaluation succeeds")
        .expect("first false completed signal invalidates the position");
    assert_eq!(exit.component, ExitComponent::SignalInvalidation);
    assert_eq!(exit.timestamp_ms, exit_time);
    assert_eq!(exit.reason, "signal_invalidated");

    let invalidation_row = assertions["first_invalidation"]["raw_row_index"]
        .as_u64()
        .expect("invalidation row") as usize;
    let invalidation_candle = by_raw_index[&invalidation_row];
    let next_open_row = assertions["exit_next_open"]["raw_row_index"]
        .as_u64()
        .expect("next-open exit row") as usize;
    let source_exit_open = decimal(&assertions["exit_next_open"], "open_price")
        .parse::<f64>()
        .expect("source next-open exit");
    assert_eq!(invalidation_candle.close_time_ms, exit_time);
    assert_eq!(exit.trigger_price, invalidation_candle.close);
    assert_eq!(by_raw_index[&next_open_row].open, source_exit_open);
    // For this pinned event, the invalidation close and following daily open
    // are equal. The evaluator reports the trigger; execution owns the fill.
    assert_eq!(exit.trigger_price, source_exit_open);
    assert_eq!(
        next_open_row
            - assertions["entry_open"]["raw_row_index"]
                .as_u64()
                .expect("entry row") as usize,
        assertions["exit_next_open"]["hold_bars"]
            .as_u64()
            .expect("hold bars") as usize
    );
}
