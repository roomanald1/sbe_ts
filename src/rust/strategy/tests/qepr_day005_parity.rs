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

const FIXTURE: &str = include_str!("fixtures/qepr_v1/day005_bnb_sma100_event_10253.json");
const DAILY_MS: u64 = 86_400_000;
const SMA_EPSILON: f64 = 1.0e-8;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DAY005 fixture is valid JSON")
}

fn decimal<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} must preserve its source decimal string"))
}

fn configuration() -> StrategyConfiguration {
    let sma100 = ConditionExpression::Component(ComponentConfiguration {
        component: StrategyComponent::Sma,
        version: 1,
        predicate: ComponentPredicate::PriceAbove,
        parameters: [
            ("lookback".to_owned(), ComponentParameter::Integer(100)),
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
        candidate_id: "DAY005".to_owned(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["BNBUSDT".to_owned()],
            universe: None,
            signal_timeframe: "1d".to_owned(),
            direction: TradeDirection::Long,
            reference_markets: vec![],
            minimum_warmup_bars: 100,
        },
        entry: sma100.clone(),
        regime: Some(sma100),
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::SignalInvalidation,
                parameters: BTreeMap::new(),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // These zeros are evaluator-test sentinels, not sourced DAY005 risk
        // parameters and not sufficient for execution readiness.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DAY005 pinned source-candle fixture; explicit daily research variant"
                .into(),
            artifact_hashes: BTreeMap::from([
                (
                    "BNBUSDT-1d.json".into(),
                    "628f13a91102f480f82900bbe877ba6e0ffa7d4eac0dd7325a372b8d1bb80f0b".into(),
                ),
                (
                    "portfolio_daily.py".into(),
                    "c61469c8aab017b6d12d469eafd4a872f368d9f326eb010ebbc22ddcca444050".into(),
                ),
            ]),
        }),
    }
}

fn market_data(fixture: &Value) -> (CandidateMarketData, Vec<(usize, ConfiguredCandle)>) {
    let mut indexed = Vec::new();
    for row in fixture["raw_bars"].as_array().expect("raw bars") {
        let open_time_ms = row["open_time_ms"].as_u64().expect("open time");
        let candle = ConfiguredCandle {
            open_time_ms,
            close_time_ms: open_time_ms + DAILY_MS,
            open: decimal(row, "open_price").parse().expect("source open"),
            high: decimal(row, "high_price").parse().expect("source high"),
            low: decimal(row, "low_price").parse().expect("source low"),
            close: decimal(row, "close_price").parse().expect("source close"),
            volume: decimal(row, "volume").parse().expect("source volume"),
        };
        indexed.push((
            row["source_row_index"].as_u64().expect("source row index") as usize,
            candle,
        ));
    }
    let mut data = CandidateMarketData::default();
    data.insert(
        "BNBUSDT",
        "1d",
        indexed.iter().map(|(_, candle)| candle.clone()).collect(),
    );
    (data, indexed)
}

#[test]
fn day005_bnb_sma100_completed_signal_next_open_and_first_invalidation_match_pinned_source() {
    let fixture = fixture();
    let config = configuration();
    let (market_data, indexed) = market_data(&fixture);
    let by_source_index: BTreeMap<usize, &ConfiguredCandle> = indexed
        .iter()
        .map(|(index, candle)| (*index, candle))
        .collect();
    let source_event = &fixture["source_provenance"]["source_event"];
    let ledger_event = &fixture["source_provenance"]["unified_ledger_event"];
    let expected = &fixture["expected_assertions"];

    // This pins one same-input candidate event across the research source and
    // unified ledger. It does not assert that the event was portfolio-admitted.
    assert_eq!(source_event["candidate_id"], "DAY005");
    assert_eq!(source_event["entry"], "BNB_SMA100");
    assert_eq!(source_event["gate"], "BNB_SMA100");
    assert_eq!(ledger_event["candidate_id"], source_event["candidate_id"]);
    assert_eq!(ledger_event["symbol"], source_event["symbol"]);
    assert_eq!(ledger_event["entry_ms"], source_event["entry_ms"]);
    assert_eq!(ledger_event["exit_ms"], source_event["exit_ms"]);
    assert_eq!(ledger_event["family"], "all");
    assert_eq!(ledger_event["cost_bps"], "20");
    assert_eq!(ledger_event["id"], "10253");

    for (key, source_field) in [
        ("entry_signal", "signal_candle_source_row_index"),
        ("first_invalidation", "signal_candle_source_row_index"),
    ] {
        let check = &expected[key];
        let row_index = check[source_field].as_u64().expect("source row index") as usize;
        let candle = by_source_index[&row_index];
        let first_sma_row = row_index - 99;
        let source_sma = (first_sma_row..=row_index)
            .map(|source_index| by_source_index[&source_index].close)
            .sum::<f64>()
            / 100.0;
        let expected_sma = check["sma100"].as_f64().expect("expected SMA100");
        let close = check["close_price"]
            .as_str()
            .expect("expected close")
            .parse::<f64>()
            .expect("close is numeric");
        assert!((source_sma - expected_sma).abs() <= SMA_EPSILON);
        assert_eq!(candle.close, close);
        assert_eq!(
            candle.close > source_sma,
            check["active"].as_bool().unwrap()
        );
    }

    let entry_time = expected["entry_open"]["open_time_ms"]
        .as_u64()
        .expect("entry open time");
    let entry_signal_row = expected["entry_signal"]["signal_candle_source_row_index"]
        .as_u64()
        .expect("signal row") as usize;
    assert_eq!(
        by_source_index[&entry_signal_row].close_time_ms, entry_time,
        "the decision is sourced from the prior completed daily candle"
    );
    assert!(matches!(
        evaluate_candidate_entry(&config, "BNBUSDT", &market_data, entry_time - 1),
        Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: 100,
            available: 99
        })
    ));
    let entry = evaluate_candidate_entry(&config, "BNBUSDT", &market_data, entry_time)
        .expect("completed DAY005 signal evaluates at the next-open boundary");
    assert_eq!(entry.signal_close_time_ms, entry_time);
    assert!(entry.entry_conditions_met);
    assert!(entry.regime_conditions_met);
    assert!(entry.eligible);

    let entry_open_row = expected["entry_open"]["source_row_index"]
        .as_u64()
        .expect("entry source row") as usize;
    let entry_open = decimal(&expected["entry_open"], "open_price")
        .parse::<f64>()
        .expect("entry open");
    assert_eq!(by_source_index[&entry_open_row].open, entry_open);
    assert_eq!(
        entry_open_row,
        entry_signal_row + 1,
        "entry is the open immediately after the completed signal candle"
    );

    let exit_time = expected["exit_next_open"]["open_time_ms"]
        .as_u64()
        .expect("exit next-open time");
    let position = CandidatePositionSnapshot {
        identity: entry.identity,
        symbol: "BNBUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: entry_open,
        entry_time_ms: entry_time,
        entry_atr: None,
        held_bars: expected["exit_next_open"]["hold_bars"]
            .as_u64()
            .expect("hold bars") as u32,
    };
    let exit = evaluate_candidate_exit(&config, &market_data, &position, exit_time)
        .expect("configured DAY005 exit evaluates")
        .expect("first completed signal invalidation exits the position");
    assert_eq!(exit.component, ExitComponent::SignalInvalidation);
    assert_eq!(exit.timestamp_ms, exit_time);
    assert_eq!(exit.reason, "signal_invalidated");

    let invalidation_row = expected["first_invalidation"]["signal_candle_source_row_index"]
        .as_u64()
        .expect("invalidation source row") as usize;
    let invalidation_candle = by_source_index[&invalidation_row];
    assert_eq!(invalidation_candle.close_time_ms, exit_time);
    assert_eq!(exit.trigger_price, invalidation_candle.close);
    let exit_open_row = expected["exit_next_open"]["source_row_index"]
        .as_u64()
        .expect("exit source row") as usize;
    let exit_open = decimal(&expected["exit_next_open"], "open_price")
        .parse::<f64>()
        .expect("exit open");
    assert_eq!(by_source_index[&exit_open_row].open, exit_open);
    assert_eq!(exit_open_row, invalidation_row + 1);
    assert_eq!(
        exit_open_row - entry_open_row,
        expected["exit_next_open"]["hold_bars"].as_u64().unwrap() as usize
    );
}
