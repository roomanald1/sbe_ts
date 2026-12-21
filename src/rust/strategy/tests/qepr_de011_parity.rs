use serde_json::Value;
use std::collections::BTreeMap;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, CandidateRiskSettings, CandidateSource,
    ComponentConfiguration, ComponentParameter, ComponentPredicate, ConditionExpression,
    ConfiguredCandle, ExitComponent, ExitPolicy, ExitRule, MarketDefinition, ResearchProvenance,
    STRATEGY_CONFIGURATION_SCHEMA_VERSION, SignalTiming, SimultaneousExitResolution,
    StrategyComponent, StrategyConfiguration, TradeDirection, evaluate_candidate_entry,
    evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/de011_xrp_donchian_sma_event_9032.json");
const FOUR_HOURS_MS: u64 = 4 * 60 * 60 * 1_000;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DE011 source fixture is valid JSON")
}

fn text<'a>(row: &'a Value, field: &str) -> &'a str {
    row[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} must preserve its source representation"))
}

fn number(row: &Value, field: &str) -> f64 {
    text(row, field).parse().expect("valid source decimal")
}

fn configuration(fixture: &Value) -> StrategyConfiguration {
    let artifact_hashes = fixture["source_provenance"]["script_sha256"]
        .as_object()
        .expect("source script hashes")
        .iter()
        .map(|(name, hash)| (name.clone(), hash.as_str().expect("script hash").to_owned()))
        .chain(std::iter::once((
            "XRPUSDT-15m.csv".to_owned(),
            text(&fixture["source_provenance"], "raw_15m_sha256").to_owned(),
        )))
        .collect();
    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "DE011".into(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["XRPUSDT".into()],
            universe: None,
            signal_timeframe: "4h".into(),
            direction: TradeDirection::Long,
            reference_markets: vec![],
            minimum_warmup_bars: 200,
        },
        entry: ConditionExpression::All(vec![
            ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::DonchianBreakout,
                version: 1,
                predicate: ComponentPredicate::BreakoutUp,
                parameters: BTreeMap::from([("lookback".into(), ComponentParameter::Integer(20))]),
                direction: Some(TradeDirection::Long),
            }),
            ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::Sma,
                version: 1,
                predicate: ComponentPredicate::PriceAbove,
                parameters: BTreeMap::from([
                    ("lookback".into(), ComponentParameter::Integer(200)),
                    (
                        "price_field".into(),
                        ComponentParameter::Text("close".into()),
                    ),
                ]),
                direction: Some(TradeDirection::Long),
            }),
        ]),
        regime: None,
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::FixedHoldingPeriod,
                parameters: BTreeMap::from([("bars".into(), ComponentParameter::Integer(16))]),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // Evaluation-only values; these do not imply candidate admission or readiness.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DE011 source opportunity and simulated ledger event 9032".into(),
            artifact_hashes,
        }),
    }
}

fn market_data(fixture: &Value) -> CandidateMarketData {
    let candles = fixture["source_aggregated_bars"]
        .as_array()
        .expect("source aggregated bars")
        .iter()
        .map(|row| {
            let open_time_ms = text(row, "open_time_ms").parse().expect("source timestamp");
            ConfiguredCandle {
                open_time_ms,
                close_time_ms: open_time_ms + FOUR_HOURS_MS,
                open: number(row, "open"),
                high: number(row, "high"),
                low: number(row, "low"),
                close: number(row, "close"),
                volume: number(row, "volume"),
            }
        })
        .collect();
    let mut data = CandidateMarketData::default();
    data.insert("XRPUSDT", "4h", candles);
    data
}

#[test]
fn de011_completed_signal_and_next_open_fixed_exit_match_pinned_source_event() {
    let fixture = fixture();
    let config = configuration(&fixture);
    let data = market_data(&fixture);
    let decision_ms: u64 = text(&fixture["source_opportunity"], "decision_ms")
        .parse()
        .expect("source decision timestamp");
    let entry_ms: u64 = text(&fixture["source_opportunity"], "entry_ms")
        .parse()
        .expect("source entry timestamp");
    let exit_ms: u64 = text(&fixture["source_opportunity"], "exit_ms")
        .parse()
        .expect("source exit timestamp");

    let before_close = evaluate_candidate_entry(&config, "XRPUSDT", &data, decision_ms - 1)
        .expect("evaluation before the source signal close");
    assert!(
        !before_close.eligible,
        "the signal candle is not yet complete"
    );
    let at_close = evaluate_candidate_entry(&config, "XRPUSDT", &data, decision_ms)
        .expect("evaluation at the source signal close");
    assert!(at_close.eligible);
    assert_eq!(at_close.signal_close_time_ms, decision_ms);
    assert_eq!(entry_ms, decision_ms, "source entry is the next open");

    let position = CandidatePositionSnapshot {
        identity: at_close.identity,
        symbol: "XRPUSDT".into(),
        direction: TradeDirection::Long,
        entry_price: text(&fixture["unified_ledger_event"], "entry_open")
            .parse()
            .expect("source entry open"),
        entry_time_ms: entry_ms,
        entry_atr: None,
        held_bars: 16,
    };
    let exit = evaluate_candidate_exit(&config, &data, &position, exit_ms)
        .expect("evaluate fixed-horizon exit")
        .expect("fixed-horizon exit triggers");
    assert_eq!(exit.timestamp_ms, exit_ms);
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(exit.reason, "holding_period");

    let source_opportunity = &fixture["source_opportunity"];
    let admitted_ledger_event = &fixture["unified_ledger_event"];
    assert_eq!(text(source_opportunity, "candidate_id"), "DE011");
    assert_eq!(text(admitted_ledger_event, "candidate_id"), "DE011");
    assert_eq!(text(admitted_ledger_event, "id"), "9032");
    assert_eq!(
        text(source_opportunity, "decision_ms"),
        text(admitted_ledger_event, "decision_ms")
    );
    assert!(fixture["interpretation"]["source_opportunity_is_portfolio_trade"] == false);
    assert!(fixture["interpretation"]["unified_ledger_event_is_simulated_admission"] == true);
    assert!(fixture["interpretation"]["live_or_paper_fill_evidence"] == false);
    let first_index = fixture["source_provenance"]["first_aggregated_index"]
        .as_u64()
        .expect("first aggregate index") as usize;
    let entry_index = fixture["source_provenance"]["entry_bar_index"]
        .as_u64()
        .expect("entry aggregate index") as usize
        - first_index;
    let exit_index = fixture["source_provenance"]["exit_bar_index"]
        .as_u64()
        .expect("exit aggregate index") as usize
        - first_index;
    let bars = fixture["source_aggregated_bars"]
        .as_array()
        .expect("source bars");
    assert_eq!(
        number(&bars[entry_index], "open"),
        text(admitted_ledger_event, "entry_open")
            .parse::<f64>()
            .expect("ledger entry open")
    );
    assert_eq!(
        number(&bars[exit_index], "open"),
        text(admitted_ledger_event, "exit_open")
            .parse::<f64>()
            .expect("ledger exit open")
    );
    // The evaluator reports the completed-bar trigger. The research event pins
    // the following next-open fill price as a separate simulation-stage fact.
    assert_eq!(text(admitted_ledger_event, "exit_open"), "0.8646");
}
