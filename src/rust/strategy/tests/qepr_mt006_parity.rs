use std::collections::BTreeMap;

use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, CandidateRiskSettings, CandidateSource,
    ComponentConfiguration, ComponentParameter, ComponentPredicate, ConditionExpression,
    ConfiguredCandle, ExitComponent, ExitPolicy, ExitRule, MarketDefinition, ResearchProvenance,
    STRATEGY_CONFIGURATION_SCHEMA_VERSION, SignalTiming, SimultaneousExitResolution,
    StrategyComponent, StrategyConfiguration, TradeDirection, evaluate_candidate_entry,
    evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/mt006_xrpusdt_1h_event_8007.json");
const FIFTEEN_MINUTES_MS: u64 = 900_000;
const HOUR_MS: u64 = 3_600_000;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned MT006 source fixture is valid JSON")
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .expect("source prices remain decimal strings")
}

fn number(value: &Value) -> f64 {
    text(value).parse().expect("source decimal is numeric")
}

fn integer(value: &Value) -> u64 {
    value.as_u64().expect("fixture integer is unsigned")
}

fn component(
    component: StrategyComponent,
    predicate: ComponentPredicate,
    parameters: impl IntoIterator<Item = (&'static str, ComponentParameter)>,
) -> ConditionExpression {
    ConditionExpression::Component(ComponentConfiguration {
        component,
        version: 1,
        predicate,
        parameters: parameters
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
        direction: None,
    })
}

fn configuration() -> StrategyConfiguration {
    let donchian = component(
        StrategyComponent::DonchianBreakout,
        ComponentPredicate::BreakoutUp,
        [("lookback", ComponentParameter::Integer(20))],
    );
    let sma = component(
        StrategyComponent::Sma,
        ComponentPredicate::PriceAbove,
        [
            ("lookback", ComponentParameter::Integer(200)),
            ("price_field", ComponentParameter::Text("close".to_owned())),
        ],
    );
    let normal_volatility = component(
        StrategyComponent::ReturnVolatilityBand,
        ComponentPredicate::WithinBand,
        [
            ("lookback", ComponentParameter::Integer(20)),
            ("baseline_lookback", ComponentParameter::Integer(100)),
            ("minimum_ratio", ComponentParameter::Number(0.75)),
            ("maximum_ratio", ComponentParameter::Number(1.25)),
        ],
    );

    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "MT006".to_owned(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["XRPUSDT".to_owned()],
            universe: None,
            signal_timeframe: "1h".to_owned(),
            direction: TradeDirection::Long,
            reference_markets: vec![],
            minimum_warmup_bars: 200,
        },
        // The source loop emits only false-to-true signal transitions.
        entry: ConditionExpression::RisingEdge(Box::new(ConditionExpression::All(vec![
            donchian, sma,
        ]))),
        regime: Some(normal_volatility),
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::FixedHoldingPeriod,
                parameters: BTreeMap::from([("bars".to_owned(), ComponentParameter::Integer(16))]),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // The evaluator does not read risk settings. These are test-harness
        // sentinels, not inferred historical allocation or activation values.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "MT006 pinned XRPUSDT source-candle opportunity 8007".to_owned(),
            artifact_hashes: BTreeMap::from([
                (
                    "XRPUSDT-candles_15m.csv".to_owned(),
                    "cf7d45a674fb060ccb732c4241af5e87dabbeca937e79b6484af4cd36a4534a5".to_owned(),
                ),
                (
                    "multitimeframe_research.py".to_owned(),
                    "0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4".to_owned(),
                ),
            ]),
        }),
    }
}

fn aggregated_candles(fixture: &Value) -> Vec<ConfiguredCandle> {
    let window = &fixture["raw_source_window"];
    let first_raw = integer(&window["first_raw_row_index"]) as usize;
    let raw_bars = window["bars"].as_array().expect("pinned raw rows");
    assert_eq!(raw_bars.len(), integer(&window["row_count"]) as usize);

    for (offset, row) in raw_bars.iter().enumerate() {
        assert_eq!(integer(&row["raw_row_index"]) as usize, first_raw + offset);
        if let Some(previous) = offset.checked_sub(1) {
            assert_eq!(
                integer(&row["open_time_ms"]) - integer(&raw_bars[previous]["open_time_ms"]),
                FIFTEEN_MINUTES_MS,
                "the pinned source window must be gap-free"
            );
        }
    }

    let mut hourly = Vec::new();
    for group in raw_bars.chunks_exact(4) {
        let open_time_ms = integer(&group[0]["open_time_ms"]);
        assert_eq!(open_time_ms % HOUR_MS, 0, "source bucket starts on hour");
        for (offset, row) in group.iter().enumerate() {
            assert_eq!(
                integer(&row["open_time_ms"]),
                open_time_ms + offset as u64 * FIFTEEN_MINUTES_MS
            );
        }
        hourly.push(ConfiguredCandle {
            open_time_ms,
            close_time_ms: open_time_ms + HOUR_MS,
            open: number(&group[0]["open"]),
            high: group
                .iter()
                .map(|row| number(&row["high"]))
                .fold(f64::NEG_INFINITY, f64::max),
            low: group
                .iter()
                .map(|row| number(&row["low"]))
                .fold(f64::INFINITY, f64::min),
            close: number(&group[3]["close"]),
            volume: group.iter().map(|row| number(&row["volume"])).sum(),
        });
    }
    assert_eq!(
        hourly.len(),
        integer(&window["aggregate_bar_count"]) as usize
    );
    hourly
}

fn assert_derived_bar(actual: &ConfiguredCandle, expected: &Value) {
    assert_eq!(actual.open_time_ms, integer(&expected["open_time_ms"]));
    assert_eq!(actual.close_time_ms, integer(&expected["close_time_ms"]));
    assert_eq!(actual.open, number(&expected["open"]));
    assert_eq!(actual.high, number(&expected["high"]));
    assert_eq!(actual.low, number(&expected["low"]));
    assert_eq!(actual.close, number(&expected["close"]));
    assert!((actual.volume - number(&expected["volume"])).abs() < 1.0e-6);
}

#[test]
fn mt006_source_event_aggregates_without_lookahead_and_separates_exit_trigger_from_fill() {
    let fixture = fixture();
    let candles = aggregated_candles(&fixture);
    let first_global_index =
        integer(&fixture["raw_source_window"]["first_aggregate_index_in_source"]);
    let expected_bars = &fixture["expected_derived_bars"];
    for key in ["signal", "entry", "last_held", "exit_next_open"] {
        let global_index = integer(&expected_bars[key]["aggregate_index"]);
        let local_index = (global_index - first_global_index) as usize;
        assert_derived_bar(&candles[local_index], &expected_bars[key]);
    }

    let config = configuration();
    let mut data = CandidateMarketData::default();
    data.insert("XRPUSDT", "1h", candles.clone());
    let expected = &fixture["expected_timing"];
    let entry_time = integer(&expected["entry_open_time_ms"]);

    // Immediately before the hourly boundary, the signal candle is partial;
    // it cannot produce the selected completed-candle transition.
    let before_entry = evaluate_candidate_entry(&config, "XRPUSDT", &data, entry_time - 1)
        .expect("previous completed 1h bar has enough warmup");
    assert_eq!(before_entry.signal_close_time_ms, entry_time - HOUR_MS);
    assert!(!before_entry.entry_conditions_met);

    // At the boundary, the signal candle has completed and the research entry
    // is the open of the next 1h bar at that same timestamp.
    let at_entry = evaluate_candidate_entry(&config, "XRPUSDT", &data, entry_time)
        .expect("source signal is available at its close boundary");
    assert_eq!(at_entry.signal_close_time_ms, entry_time);
    assert!(at_entry.entry_conditions_met);
    assert!(at_entry.regime_conditions_met);
    assert!(at_entry.eligible);
    assert_eq!(
        candles
            [(integer(&expected_bars["signal"]["aggregate_index"]) - first_global_index) as usize]
            .close,
        number(&fixture["expected_signal"]["signal_close"])
    );
    assert!(
        (number(&fixture["expected_signal"]["recent_over_baseline"]) - 0.7652946126341874).abs()
            < 1.0e-12
    );

    // The research fill at the exit boundary is the following candle's open,
    // while the evaluator separately reports a fixed-horizon close trigger.
    let exit_time = integer(&expected["exit_next_open_time_ms"]);
    let not_yet_due = CandidatePositionSnapshot {
        identity: at_entry.identity.clone(),
        symbol: "XRPUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: number(&expected["entry_open"]),
        entry_time_ms: entry_time,
        entry_atr: None,
        held_bars: 15,
    };
    assert!(
        evaluate_candidate_exit(&config, &data, &not_yet_due, exit_time - 1)
            .expect("15 completed holding bars do not exit")
            .is_none()
    );
    let due = CandidatePositionSnapshot {
        held_bars: 16,
        ..not_yet_due
    };
    let exit = evaluate_candidate_exit(&config, &data, &due, exit_time)
        .expect("fixed-horizon exit evaluation succeeds")
        .expect("16 completed holding bars trigger exit");
    let last_held = &expected_bars["last_held"];
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(exit.timestamp_ms, exit_time);
    assert_eq!(exit.trigger_price, number(&last_held["close"]));
    assert_eq!(number(&expected["exit_next_open"]), 0.793);
    // Trigger and next-open fill are distinct events/prices by contract, but
    // this particular source opportunity has equal decimal prices at the
    // boundary. Assert both source values independently rather than assuming
    // market movement between the trigger close and following open.
    assert_eq!(
        exit.timestamp_ms,
        integer(&expected["exit_next_open_time_ms"])
    );
    assert_eq!(exit.trigger_price, number(&expected["exit_next_open"]));
}
