use serde_json::Value;
use std::collections::BTreeMap;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, CandidateRiskSettings, CandidateSource,
    ComponentConfiguration, ComponentParameter, ComponentPredicate, ConditionExpression,
    ConfiguredCandle, ConfiguredEvaluationError, ExitComponent, ExitPolicy, ExitRule,
    MarketDefinition, ResearchProvenance, STRATEGY_CONFIGURATION_SCHEMA_VERSION, SignalTiming,
    SimultaneousExitResolution, StrategyComponent, StrategyConfiguration, TradeDirection,
    evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/de010_doge_dual_sma_event_6296.json");
const BAR_MS: u64 = 14_400_000;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DE010 source fixture is valid JSON")
}

fn number(row: &Value, key: &str) -> f64 {
    row[key]
        .as_str()
        .expect("exact decimal string")
        .parse::<f64>()
        .expect("valid source decimal")
}

fn bars(fixture: &Value) -> &[Value] {
    fixture["source_aggregated_bars"]
        .as_array()
        .expect("source-aggregated bars")
}

fn sma(rows: &[Value], index: usize, lookback: usize) -> f64 {
    assert!(index + 1 >= lookback);
    rows[index + 1 - lookback..=index]
        .iter()
        .map(|row| number(row, "close"))
        .sum::<f64>()
        / lookback as f64
}

fn dual_sma_state(rows: &[Value], index: usize) -> i8 {
    let fast = sma(rows, index, 20);
    let slow = sma(rows, index, 50);
    match fast.total_cmp(&slow) {
        std::cmp::Ordering::Greater => 1,
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
    }
}

fn source_index(fixture: &Value, original_index: usize) -> usize {
    let first = fixture["source_provenance"]["fixture_window"]["first_aggregated_index"]
        .as_u64()
        .expect("first aggregate index") as usize;
    original_index - first
}

fn configured_data(fixture: &Value) -> CandidateMarketData {
    configured_data_from_rows(bars(fixture))
}

fn configured_data_from_rows(rows: &[Value]) -> CandidateMarketData {
    let candles = rows
        .iter()
        .map(|row| {
            let open_time_ms = row["open_time_ms"].as_u64().expect("source bar timestamp");
            ConfiguredCandle {
                open_time_ms,
                close_time_ms: open_time_ms + BAR_MS,
                open: number(row, "open"),
                high: number(row, "high"),
                low: number(row, "low"),
                close: number(row, "close"),
                volume: number(row, "volume"),
            }
        })
        .collect();
    let mut data = CandidateMarketData::default();
    data.insert("DOGEUSDT", "4h", candles);
    data
}

fn configuration(fixture: &Value) -> StrategyConfiguration {
    let hashes = &fixture["source_provenance"]["sha256"];
    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "DE010".into(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["DOGEUSDT".into()],
            universe: None,
            signal_timeframe: "4h".into(),
            direction: TradeDirection::Long,
            reference_markets: vec![],
            minimum_warmup_bars: 50,
        },
        entry: ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::SmaCrossover,
            version: 1,
            predicate: ComponentPredicate::CrossAbove,
            parameters: BTreeMap::from([
                ("fast_lookback".into(), ComponentParameter::Integer(20)),
                ("slow_lookback".into(), ComponentParameter::Integer(50)),
            ]),
            direction: Some(TradeDirection::Long),
        }),
        regime: None,
        exits: ExitPolicy {
            ordered_rules: vec![
                ExitRule {
                    component: ExitComponent::SignalInvalidation,
                    parameters: BTreeMap::new(),
                },
                ExitRule {
                    component: ExitComponent::FixedHoldingPeriod,
                    parameters: BTreeMap::from([("bars".into(), ComponentParameter::Integer(16))]),
                },
            ],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // Evaluator-only sentinel values; the candidate is not execution-ready.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DE010 unified ledger event 6296; exploratory dynamic-exit sample".into(),
            artifact_hashes: BTreeMap::from([
                (
                    "DOGEUSDT-15m.csv".into(),
                    hashes["DOGEUSDT-15m.csv"].as_str().unwrap().to_owned(),
                ),
                (
                    "dynamic_exit_research.py".into(),
                    hashes["dynamic_exit_research.py"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                ),
                (
                    "multitimeframe_research.py".into(),
                    hashes["multitimeframe_research.py"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                ),
            ]),
        }),
    }
}

#[test]
fn de010_source_fixture_reconstructs_dual_sma_transition_and_next_open_event() {
    let fixture = fixture();
    assert_eq!(fixture["candidate_id"], "DE010");
    assert_eq!(fixture["symbol"], "DOGEUSDT");
    assert_eq!(fixture["signal_timeframe"], "4h");
    assert_eq!(
        fixture["source_provenance"]["unified_ledger_event"]["id"],
        "6296"
    );
    assert_eq!(
        fixture["source_provenance"]["unified_ledger_event"]["cost_bps"],
        "20"
    );
    assert_eq!(
        fixture["source_provenance"]["frozen_selected_descriptor"]["parameters"]["entry"],
        "dual_SMA20_50"
    );
    assert_eq!(
        fixture["source_provenance"]["frozen_selected_descriptor"]["parameters"]["gate"],
        "original"
    );
    assert_eq!(
        fixture["source_provenance"]["frozen_selected_descriptor"]["parameters"]["exit_policy"],
        "signal"
    );

    let rows = bars(&fixture);
    let provenance = &fixture["source_provenance"]["fixture_window"];
    let previous_index = source_index(
        &fixture,
        provenance["source_signal_index"].as_u64().unwrap() as usize,
    ) - 1;
    let signal_index = source_index(
        &fixture,
        provenance["source_signal_index"].as_u64().unwrap() as usize,
    );
    let entry_index = source_index(
        &fixture,
        provenance["next_open_entry_index"].as_u64().unwrap() as usize,
    );
    let reversal_index = source_index(
        &fixture,
        provenance["reversal_signal_index"].as_u64().unwrap() as usize,
    );
    let exit_open_index = source_index(
        &fixture,
        provenance["next_open_exit_index"].as_u64().unwrap() as usize,
    );

    let expected = &fixture["expected"];
    let previous_fast = sma(rows, previous_index, 20);
    let previous_slow = sma(rows, previous_index, 50);
    let signal_fast = sma(rows, signal_index, 20);
    let signal_slow = sma(rows, signal_index, 50);
    let reversal_fast = sma(rows, reversal_index, 20);
    let reversal_slow = sma(rows, reversal_index, 50);
    assert!((previous_fast - number(expected, "previous_signal_sma20")).abs() < 1e-12);
    assert!((previous_slow - number(expected, "previous_signal_sma50")).abs() < 1e-12);
    assert!((signal_fast - number(expected, "signal_sma20")).abs() < 1e-12);
    assert!((signal_slow - number(expected, "signal_sma50")).abs() < 1e-12);
    assert!((reversal_fast - number(expected, "reversal_sma20")).abs() < 1e-12);
    assert!((reversal_slow - number(expected, "reversal_sma50")).abs() < 1e-12);
    assert_eq!(dual_sma_state(rows, previous_index), -1);
    assert_eq!(dual_sma_state(rows, signal_index), 1);
    assert_eq!(dual_sma_state(rows, reversal_index), -1);

    // Signal inputs end at the completed signal bar. Appended entry/exit bars
    // cannot alter the 20/50-bar source predicate at that boundary.
    let signal_prefix = &rows[..=signal_index];
    assert_eq!(dual_sma_state(signal_prefix, signal_index), 1);
    let signal_close_ms = rows[signal_index]["open_time_ms"].as_u64().unwrap() + BAR_MS;
    assert_eq!(
        signal_close_ms,
        expected["signal_close_ms"].as_u64().unwrap()
    );
    assert_eq!(
        rows[entry_index]["open_time_ms"].as_u64().unwrap(),
        signal_close_ms
    );
    assert_eq!(
        rows[entry_index]["open_time_ms"].as_u64().unwrap(),
        expected["entry_open_ms"].as_u64().unwrap()
    );
    assert_eq!(
        number(&rows[entry_index], "open"),
        number(expected, "entry_open")
    );

    let ledger_event = &fixture["source_provenance"]["unified_ledger_event"];
    assert_eq!(
        ledger_event["decision_ms"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap(),
        signal_close_ms
    );
    assert_eq!(
        ledger_event["entry_ms"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap(),
        signal_close_ms
    );
    let reversal_close_ms = rows[reversal_index]["open_time_ms"].as_u64().unwrap() + BAR_MS;
    let exit_next_open_ms = rows[exit_open_index]["open_time_ms"].as_u64().unwrap();
    assert_eq!(reversal_close_ms, exit_next_open_ms);
    assert_eq!(
        exit_next_open_ms,
        expected["exit_next_open_ms"].as_u64().unwrap()
    );
    assert_eq!(
        exit_next_open_ms,
        ledger_event["exit_ms"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
    );
    assert_eq!(
        number(&rows[exit_open_index], "open"),
        number(expected, "exit_next_open")
    );
    assert_eq!(
        number(&rows[exit_open_index], "open"),
        ledger_event["exit_open"]
            .as_str()
            .unwrap()
            .parse::<f64>()
            .unwrap()
    );
    assert_eq!(
        exit_open_index - entry_index,
        1,
        "signal reverses after one completed holding bar"
    );
    assert_eq!(provenance["configured_research_horizon_bars"], 16);
    assert_eq!(
        ledger_event["hold_bars"], "16",
        "ledger field is configured horizon, not realized bars held"
    );

    let configuration = configuration(&fixture);
    let market_data = configured_data(&fixture);
    assert!(matches!(
        evaluate_candidate_entry(
            &configuration,
            "DOGEUSDT",
            &market_data,
            signal_close_ms - 1,
        ),
        Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: 51,
            available: 50,
        })
    ));
    let evaluated =
        evaluate_candidate_entry(&configuration, "DOGEUSDT", &market_data, signal_close_ms)
            .expect("completed source crossover evaluates");
    assert!(evaluated.entry_conditions_met);
    assert!(evaluated.regime_conditions_met);
    assert!(evaluated.eligible);
    assert_eq!(evaluated.signal_close_time_ms, signal_close_ms);
    assert_eq!(evaluated.identity.candidate_id, "DE010");

    let position = CandidatePositionSnapshot {
        identity: evaluated.identity,
        symbol: "DOGEUSDT".into(),
        direction: TradeDirection::Long,
        entry_price: number(expected, "entry_open"),
        entry_time_ms: signal_close_ms,
        entry_atr: None,
        held_bars: 1,
    };
    let exit = evaluate_candidate_exit(
        &configuration,
        &market_data,
        &position,
        expected["exit_signal_close_ms"].as_u64().unwrap(),
    )
    .expect("completed reversal evaluates")
    .expect("signal invalidation exits");
    assert_eq!(exit.component, ExitComponent::SignalInvalidation);
    assert_eq!(exit.reason, "signal_invalidated");
    assert_eq!(
        exit.timestamp_ms,
        expected["exit_signal_close_ms"].as_u64().unwrap()
    );
    assert_eq!(exit.trigger_price, number(&rows[reversal_index], "close"));
    // Strategy returns the completed-candle trigger; the exact adjacent
    // source bar above supplies the distinct next-open execution price.
    assert_eq!(
        exit_next_open_ms,
        expected["exit_next_open_ms"].as_u64().unwrap()
    );

    // Source hashes are pinned so the historical window is traceable without
    // making this deterministic test depend on external mounted paths.
    assert_eq!(
        fixture["source_provenance"]["sha256"]["DOGEUSDT-15m.csv"],
        "e2f6a580d4ec279918391b680348aba3306f51af12f9cff20d089d000ab6dd1d"
    );
}

#[test]
fn de010_all_cost20_ledger_events_reconcile_to_source_signal_and_next_open_rules() {
    let fixture: Value = serde_json::from_str(include_str!(
        "fixtures/qepr_v1/de010_doge_all_ledger_events_cost20.json"
    ))
    .expect("six-event DE010 reconciliation fixture is valid JSON");
    assert_eq!(fixture["candidate_id"], "DE010");
    assert_eq!(fixture["source_provenance"]["event_count"], 6);
    let hashes = &fixture["source_provenance"]["sha256"];
    assert_eq!(
        hashes["DOGEUSDT-15m.csv"],
        "e2f6a580d4ec279918391b680348aba3306f51af12f9cff20d089d000ab6dd1d"
    );
    assert_eq!(
        hashes["dynamic_exit_research.py"],
        "249b557337b2d50cfecfa6647d2f82cef19fd74d843a00783e791fcf8e0b809d"
    );
    assert_eq!(
        hashes["multitimeframe_research.py"],
        "0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4"
    );
    assert_eq!(
        hashes["dynamic-exit-v1/manifest.json"],
        "b5966f40a1e0de6b5502e2c80f40fb24dface0dc88214d55eacd2e9d9bc52d52"
    );
    assert_eq!(
        hashes["selected_portfolio.csv"],
        "76e5ccfbdb18bb607caa371c16473d31b4435703752c889480ad29c4f63c3f33"
    );
    assert_eq!(
        hashes["reference_trades.csv"],
        "d44b363e4c1583d88100fbecc992eaaf17b15de4ae5127e9d33d734e3a79fdc6"
    );
    let config = configuration(&fixture);

    let events = fixture["events"].as_array().expect("event array");
    let event_ids = events
        .iter()
        .map(|event| event["ledger_event"]["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(event_ids, ["6296", "6298", "6367", "6386", "6401", "6411"]);
    for event in events {
        let ledger = &event["ledger_event"];
        assert_eq!(ledger["candidate_id"], "DE010");
        assert_eq!(ledger["symbol"], "DOGEUSDT");
        assert_eq!(ledger["family"], "all");
        assert_eq!(ledger["cost_bps"], "20");
        assert_eq!(ledger["entry"], "dual_SMA20_50");
        assert_eq!(ledger["gate"], "original");
        assert_eq!(ledger["exit_policy"], "signal");
        assert_eq!(ledger["exit_timestamp_convention"], "next_open");

        let rows = event["source_aggregated_bars"]
            .as_array()
            .expect("exact event source bars");
        let indices = &event["source_indices"];
        let first = indices["first_aggregated_index"].as_u64().unwrap() as usize;
        let local = |key: &str| indices[key].as_u64().unwrap() as usize - first;
        let signal_index = local("signal_index");
        let entry_index = local("entry_index");
        let exit_index = local("exit_open_index");
        let expected = &event["expected"];
        let signal_close_ms = expected["signal_close_ms"].as_u64().unwrap();
        let exit_open_ms = expected["exit_open_ms"].as_u64().unwrap();

        assert_eq!(dual_sma_state(rows, signal_index - 1), -1);
        assert_eq!(dual_sma_state(rows, signal_index), 1);
        assert!(
            (sma(rows, signal_index, 20) - number(expected, "signal_fast_sma20")).abs() < 1e-12
        );
        assert!(
            (sma(rows, signal_index, 50) - number(expected, "signal_slow_sma50")).abs() < 1e-12
        );
        assert!(
            (sma(rows, signal_index - 1, 20) - number(expected, "previous_fast_sma20")).abs()
                < 1e-12
        );
        assert!(
            (sma(rows, signal_index - 1, 50) - number(expected, "previous_slow_sma50")).abs()
                < 1e-12
        );
        assert_eq!(
            rows[signal_index]["open_time_ms"].as_u64().unwrap() + BAR_MS,
            signal_close_ms
        );
        assert_eq!(
            rows[entry_index]["open_time_ms"].as_u64().unwrap(),
            signal_close_ms
        );
        assert_eq!(
            rows[entry_index]["open_time_ms"].as_u64().unwrap(),
            ledger["entry_ms"].as_str().unwrap().parse::<u64>().unwrap()
        );
        assert_eq!(
            number(&rows[entry_index], "open"),
            number(expected, "entry_open")
        );

        let data = configured_data_from_rows(rows);
        assert!(
            matches!(
                evaluate_candidate_entry(&config, "DOGEUSDT", &data, signal_close_ms - 1),
                Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: 51,
                    available: 50
                })
            ),
            "event {} must not use the not-yet-completed signal candle",
            ledger["id"]
        );
        let entry = evaluate_candidate_entry(&config, "DOGEUSDT", &data, signal_close_ms)
            .expect("source transition evaluates at its completed close");
        assert!(
            entry.eligible,
            "event {} should enter on the source transition",
            ledger["id"]
        );
        assert_eq!(entry.signal_close_time_ms, signal_close_ms);

        let held_bars = expected["realized_holding_bars"].as_u64().unwrap() as u32;
        let position = CandidatePositionSnapshot {
            identity: entry.identity,
            symbol: "DOGEUSDT".into(),
            direction: TradeDirection::Long,
            entry_price: number(expected, "entry_open"),
            entry_time_ms: signal_close_ms,
            entry_atr: None,
            held_bars,
        };
        let exit = evaluate_candidate_exit(&config, &data, &position, exit_open_ms)
            .expect("source exit decision evaluates at the next-open boundary")
            .expect("signal reversal or configured horizon must exit");
        let expected_component = match expected["exit_kind"].as_str().unwrap() {
            "signal_reversal" => ExitComponent::SignalInvalidation,
            "maximum_16_bar_horizon" => ExitComponent::FixedHoldingPeriod,
            other => panic!("unknown exit kind {other}"),
        };
        assert_eq!(exit.component, expected_component, "event {}", ledger["id"]);
        assert_eq!(exit.timestamp_ms, exit_open_ms, "event {}", ledger["id"]);
        assert_eq!(
            rows[exit_index]["open_time_ms"].as_u64().unwrap(),
            exit_open_ms
        );
        assert_eq!(
            rows[exit_index]["open_time_ms"].as_u64().unwrap(),
            ledger["exit_ms"].as_str().unwrap().parse::<u64>().unwrap()
        );
        assert_eq!(
            number(&rows[exit_index], "open"),
            number(expected, "exit_open")
        );
        assert_eq!(
            number(&rows[exit_index], "open"),
            ledger["exit_open"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap()
        );
        assert_eq!(
            held_bars,
            (exit_index - entry_index) as u32,
            "event {}",
            ledger["id"]
        );
        assert_eq!(expected["configured_horizon_bars"], 16);
        assert_eq!(
            ledger["hold_bars"], "16",
            "research horizon must not be confused with early realized hold"
        );
    }
}
