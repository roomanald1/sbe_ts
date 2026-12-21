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

const FIXTURE: &str = include_str!("fixtures/qepr_v1/de008_xrp_atr_bracket_event_9856.json");
const TWELVE_HOURS_MS: u64 = 12 * 60 * 60 * 1_000;
const EPSILON: f64 = 1.0e-10;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DE008 research fixture is valid JSON")
}

fn decimal<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} must preserve its source decimal string"))
}

fn configuration(fixture: &Value) -> StrategyConfiguration {
    let entry = ConditionExpression::Component(ComponentConfiguration {
        component: StrategyComponent::Sma,
        version: 1,
        predicate: ComponentPredicate::PriceBelow,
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
    let artifact_hashes = [
        (
            "XRPUSDT-15m.csv".to_owned(),
            fixture["source_provenance"]["research_input_sha256"]
                .as_str()
                .expect("raw input hash")
                .to_owned(),
        ),
        (
            "dynamic_exit_research.py".to_owned(),
            fixture["source_provenance"]["dynamic_exit_script_sha256"]
                .as_str()
                .expect("dynamic exit source hash")
                .to_owned(),
        ),
        (
            "multitimeframe_research.py".to_owned(),
            fixture["source_provenance"]["multitimeframe_script_sha256"]
                .as_str()
                .expect("shared source hash")
                .to_owned(),
        ),
    ]
    .into_iter()
    .collect();

    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "DE008".to_owned(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["XRPUSDT".to_owned()],
            universe: None,
            signal_timeframe: "12h".to_owned(),
            direction: TradeDirection::Short,
            reference_markets: vec![],
            minimum_warmup_bars: 50,
        },
        entry,
        // DE008 uses the source's original signal gate (no added regime).
        regime: None,
        // The research source defines an ATR14 1x stop and a 2x target. This
        // configured evaluator currently exposes ATR stop only, so the test
        // asserts stop-component parity, not complete bracket parity.
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::AtrStopLoss,
                parameters: BTreeMap::from([
                    ("atr_period".to_owned(), ComponentParameter::Integer(14)),
                    ("multiplier".to_owned(), ComponentParameter::Number(1.0)),
                ]),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // Evaluation-only sentinel values. They are not research sizing/risk
        // parameters and do not make the candidate execution-ready.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DE008 event 9856; dynamic-exit exploratory component fixture".to_owned(),
            artifact_hashes,
        }),
    }
}

fn market_data(fixture: &Value) -> (CandidateMarketData, Vec<ConfiguredCandle>) {
    let candles = fixture["source_aggregated_bars"]
        .as_array()
        .expect("source aggregated bars")
        .iter()
        .map(|row| {
            let open_time_ms = row["open_time_ms"].as_u64().expect("open time");
            ConfiguredCandle {
                open_time_ms,
                close_time_ms: open_time_ms + TWELVE_HOURS_MS,
                open: decimal(row, "open").parse().expect("source open"),
                high: decimal(row, "high").parse().expect("source high"),
                low: decimal(row, "low").parse().expect("source low"),
                close: decimal(row, "close").parse().expect("source close"),
                volume: decimal(row, "volume").parse().expect("source volume"),
            }
        })
        .collect::<Vec<_>>();
    let mut data = CandidateMarketData::default();
    data.insert("XRPUSDT", "12h", candles.clone());
    (data, candles)
}

#[test]
fn de008_sma50_entry_and_first_atr_stop_match_exploratory_source_event() {
    let fixture = fixture();
    let config = configuration(&fixture);
    let (data, candles) = market_data(&fixture);
    let expected = &fixture["expected"];
    let event = &fixture["source_provenance"]["unified_ledger_event"];
    let entry_ms = expected["entry_ms"].as_u64().expect("entry time");
    let decision_ms = expected["decision_ms"].as_u64().expect("decision time");
    let first_source_index =
        fixture["source_provenance"]["fixture_window"]["first_aggregated_row_index"]
            .as_u64()
            .expect("first source index") as usize;
    let signal_source_index =
        fixture["source_provenance"]["fixture_window"]["entry_signal_row_index"]
            .as_u64()
            .expect("signal index") as usize;
    let signal_index = signal_source_index - first_source_index;
    let entry_index = signal_index + 1;
    let exit_source_index = fixture["source_provenance"]["fixture_window"]["exit_bar_row_index"]
        .as_u64()
        .expect("exit index") as usize;
    let exit_index = exit_source_index - first_source_index;

    // Pin this as a research opportunity, not a selected/admitted portfolio
    // trade or production-trading proof.
    assert_eq!(event["candidate_id"], "DE008");
    assert_eq!(event["id"], "9856");
    assert_eq!(event["family"], "all");
    assert_eq!(event["cost_bps"], "20");
    assert_eq!(event["entry"], "SMA50");
    assert_eq!(event["gate"], "original");
    assert_eq!(event["exit_policy"], "bracket");
    assert_eq!(event["exit_timestamp_convention"], "bar_end_conservative");
    assert_eq!(
        event["decision_ms"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap(),
        decision_ms
    );
    assert_eq!(
        event["entry_ms"].as_str().unwrap().parse::<u64>().unwrap(),
        entry_ms
    );
    assert_eq!(event["entry_open"], expected["entry_open"]);
    assert_eq!(
        event["exit_ms"].as_str().unwrap().parse::<u64>().unwrap(),
        expected["exit_bar_close_ms"].as_u64().unwrap()
    );
    assert_eq!(event["exit_open"], expected["exit_trigger_price"]);
    assert_eq!(event["hold_bars"], "16");
    assert_eq!(expected["atr_target_multiple"], 2);
    assert_eq!(expected["source_stop_first_when_ambiguous"], true);
    assert_eq!(expected["source_gap_stop_fills_at_open"], true);
    assert_eq!(
        fixture["source_provenance"]["research_input_sha256"],
        "cf7d45a674fb060ccb732c4241af5e87dabbeca937e79b6484af4cd36a4534a5"
    );

    assert_eq!(candles[signal_index].close_time_ms, decision_ms);
    assert_eq!(candles[entry_index].open_time_ms, entry_ms);
    assert_eq!(
        candles[entry_index].open,
        decimal(expected, "entry_open").parse::<f64>().unwrap()
    );

    // Independently reproduce the source's SMA50 predicate and transition.
    let sma_at = |index: usize| {
        candles[index + 1 - 50..=index]
            .iter()
            .map(|bar| bar.close)
            .sum::<f64>()
            / 50.0
    };
    assert!(candles[signal_index].close < sma_at(signal_index));
    assert!(candles[signal_index - 1].close >= sma_at(signal_index - 1));

    let too_early = evaluate_candidate_entry(&config, "XRPUSDT", &data, entry_ms - 1)
        .expect("prior completed bar remains evaluable");
    assert!(too_early.signal_close_time_ms < decision_ms);
    assert!(
        !too_early.eligible,
        "the new short transition is not visible before its close"
    );
    let entry = evaluate_candidate_entry(&config, "XRPUSDT", &data, entry_ms)
        .expect("completed source signal evaluates at the next-open boundary");
    assert_eq!(entry.signal_close_time_ms, decision_ms);
    assert!(entry.entry_conditions_met);
    assert!(entry.regime_conditions_met);
    assert!(entry.eligible);
    assert_eq!(entry.direction, TradeDirection::Short);

    // Source replay freezes ATR14 at signal index i and sets short stop to
    // entry + ATR; the 2x target is entry - 2*ATR. The first stop-touch candle
    // has no opening gap through stop, touches the stop, and does not touch the
    // target, so source fill is exactly the stop at that candle's bar end.
    let signal_atr = {
        let start = signal_index + 1 - 14;
        let sum = (start..=signal_index)
            .map(|index| {
                let current = &candles[index];
                let previous_close = candles[index - 1].close;
                (current.high - current.low)
                    .max((current.high - previous_close).abs())
                    .max((current.low - previous_close).abs())
            })
            .sum::<f64>();
        sum / 14.0
    };
    let entry_price = decimal(expected, "entry_open").parse::<f64>().unwrap();
    let stop = entry_price + signal_atr;
    let target = entry_price - 2.0 * signal_atr;
    assert!((signal_atr - 0.049235714285714306).abs() <= EPSILON);
    assert!(
        (stop
            - decimal(expected, "exit_trigger_price")
                .parse::<f64>()
                .unwrap())
        .abs()
            <= EPSILON
    );
    assert!(
        candles[exit_index].open < stop,
        "short stop was not gapped through at open"
    );
    assert!(
        candles[exit_index].high >= stop,
        "source stop must be touched"
    );
    assert!(
        candles[exit_index].low > target,
        "source 2x target must not be touched"
    );
    assert_eq!(
        (candles[exit_index].open_time_ms - entry_ms) / TWELVE_HOURS_MS + 1,
        expected["first_stop_offset_bars"].as_u64().unwrap()
    );

    let position = CandidatePositionSnapshot {
        identity: entry.identity,
        symbol: "XRPUSDT".to_owned(),
        direction: TradeDirection::Short,
        entry_price,
        entry_time_ms: entry_ms,
        entry_atr: Some(signal_atr),
        held_bars: 0,
    };
    for index in entry_index..exit_index {
        assert!(
            evaluate_candidate_exit(&config, &data, &position, candles[index].close_time_ms)
                .expect("pre-stop completed candle evaluates")
                .is_none(),
            "no earlier completed bar may trigger the source stop"
        );
    }
    let exit =
        evaluate_candidate_exit(&config, &data, &position, candles[exit_index].close_time_ms)
            .expect("source stop candle evaluates")
            .expect("first source stop touch exits");
    assert_eq!(exit.component, ExitComponent::AtrStopLoss);
    assert_eq!(exit.reason, "atr_stop");
    assert_eq!(
        exit.timestamp_ms,
        expected["exit_bar_close_ms"].as_u64().unwrap()
    );
    assert!((exit.trigger_price - stop).abs() <= EPSILON);
}
