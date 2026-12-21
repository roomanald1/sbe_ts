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

const FIXTURE: &str = include_str!("fixtures/qepr_v1/day009_ltc_event_10806.json");
const CANONICAL: &str = include_str!("fixtures/qepr_v1/configurations/day009.json");
const DAILY_MS: u64 = 86_400_000;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DAY009 fixture is valid JSON")
}

fn decimal<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("{field} must preserve its source decimal string"))
}

fn component(
    component: StrategyComponent,
    predicate: ComponentPredicate,
    lookback: i64,
) -> ConditionExpression {
    ConditionExpression::Component(ComponentConfiguration {
        component,
        version: 1,
        predicate,
        parameters: [("lookback".to_owned(), ComponentParameter::Integer(lookback))]
            .into_iter()
            .collect(),
        direction: None,
    })
}

fn config(symbol: &str, signal: ConditionExpression, warmup: u32) -> StrategyConfiguration {
    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "DAY009".to_owned(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec![symbol.to_owned()],
            universe: None,
            signal_timeframe: "1d".to_owned(),
            direction: TradeDirection::Long,
            reference_markets: vec![],
            minimum_warmup_bars: warmup,
        },
        entry: signal,
        regime: None,
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::SignalInvalidation,
                parameters: BTreeMap::new(),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // Evaluation-only sentinels; DAY009 has no executable risk contract.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DAY009 pinned source-candle fixture".to_owned(),
            artifact_hashes: BTreeMap::from([
                (
                    "LTCUSDT-1d.json".to_owned(),
                    "b60fecfe0216719135d69d19193fb11509743085465c9b35c52273dbd29573d7".to_owned(),
                ),
                (
                    "BTCUSDT-1d.json".to_owned(),
                    "22a6ed249eabb3e0f337709a30be9b35296d2b5140d3ce18645c369596c6f36b".to_owned(),
                ),
            ]),
        }),
    }
}

fn market_data(fixture: &Value, symbol: &str) -> (CandidateMarketData, Vec<ConfiguredCandle>) {
    let bars = fixture["raw_bars"][symbol]
        .as_array()
        .expect("source candle rows");
    let candles = bars
        .iter()
        .map(|row| {
            let open_time_ms = row["open_time_ms"].as_u64().expect("open time");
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
    let mut data = CandidateMarketData::default();
    data.insert(symbol, "1d", candles.clone());
    (data, candles)
}

#[test]
fn day009_source_gate_breakout_and_invalidation_event_stages_match_pinned_candles() {
    let fixture = fixture();
    let expected = &fixture["expected_assertions"];
    let source_event = &fixture["source_provenance"]["source_event"];
    let (btc_data, btc) = market_data(&fixture, "BTCUSDT");
    let (ltc_data, ltc) = market_data(&fixture, "LTCUSDT");

    let signal_index = expected["entry_signal_index"].as_u64().unwrap() as usize;
    let entry_index = expected["entry_active_index"].as_u64().unwrap() as usize;
    let exit_invalidation_index = expected["exit_invalidation_index"].as_u64().unwrap() as usize;
    let exit_next_open_index = expected["exit_next_open_index"].as_u64().unwrap() as usize;

    // The source computes BTC close > SMA200 as a separate gate.
    let btc_eval = evaluate_candidate_entry(
        &config(
            "BTCUSDT",
            component(StrategyComponent::Sma, ComponentPredicate::PriceAbove, 200),
            200,
        ),
        "BTCUSDT",
        &btc_data,
        btc[signal_index].close_time_ms,
    )
    .expect("BTC gate evaluation succeeds");
    let btc_sma = btc[signal_index - 199..=signal_index]
        .iter()
        .map(|candle| candle.close)
        .sum::<f64>()
        / 200.0;
    assert!((btc_sma - 28_430.2752).abs() < 0.0001);
    assert!(btc_eval.eligible, "source BTC SMA200 gate is active");

    // DAY009 activates on a 55-bar LTC breakout in this event. The source
    // continuation clause is stateful, so it is checked separately below.
    let breakout_eval = evaluate_candidate_entry(
        &config(
            "LTCUSDT",
            component(
                StrategyComponent::DonchianBreakout,
                ComponentPredicate::BreakoutUp,
                55,
            ),
            56,
        ),
        "LTCUSDT",
        &ltc_data,
        ltc[signal_index].close_time_ms,
    )
    .expect("LTC Donchian evaluation succeeds");
    assert!(breakout_eval.entry_conditions_met);
    assert!(expected["entry_breakout"].as_bool().unwrap());
    assert_eq!(
        breakout_eval.signal_close_time_ms,
        ltc[signal_index].close_time_ms
    );

    // The frozen event's decision/entry boundary is the following daily open.
    let decision_ms = source_event["decision_ms"]
        .as_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert_eq!(decision_ms, ltc[signal_index].close_time_ms);
    assert_eq!(decision_ms, ltc[entry_index].open_time_ms);
    assert_eq!(
        ltc[entry_index].open,
        decimal(source_event, "entry_open").parse::<f64>().unwrap()
    );

    // At the first false source mask bar, the 55-bar breakout is false and the
    // continuation test is also false; the exit is the following daily open.
    let no_breakout_eval = evaluate_candidate_entry(
        &config(
            "LTCUSDT",
            component(
                StrategyComponent::DonchianBreakout,
                ComponentPredicate::BreakoutUp,
                55,
            ),
            56,
        ),
        "LTCUSDT",
        &ltc_data,
        ltc[exit_invalidation_index].close_time_ms,
    )
    .expect("LTC invalidation breakout evaluation succeeds");
    assert!(!no_breakout_eval.entry_conditions_met);
    let invalidation_eval = evaluate_candidate_entry(
        &config(
            "LTCUSDT",
            component(StrategyComponent::Sma, ComponentPredicate::PriceAbove, 50),
            50,
        ),
        "LTCUSDT",
        &ltc_data,
        ltc[exit_invalidation_index].close_time_ms,
    )
    .expect("LTC continuation evaluation succeeds");
    assert!(!invalidation_eval.entry_conditions_met);
    let btc_exit_gate = evaluate_candidate_entry(
        &config(
            "BTCUSDT",
            component(StrategyComponent::Sma, ComponentPredicate::PriceAbove, 200),
            200,
        ),
        "BTCUSDT",
        &btc_data,
        btc[exit_invalidation_index].close_time_ms,
    )
    .expect("BTC gate remains evaluable at invalidation");
    assert!(
        btc_exit_gate.eligible,
        "BTC gate is not the invalidation cause"
    );
    assert!(!expected["exit_signal_active"].as_bool().unwrap());
    assert_eq!(
        ltc[exit_next_open_index].open_time_ms,
        source_event["exit_ms"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
    );
    assert_eq!(
        ltc[exit_next_open_index].open,
        decimal(source_event, "exit_open").parse::<f64>().unwrap()
    );
    assert_eq!(
        exit_next_open_index - entry_index,
        source_event["hold_bars"]
            .as_str()
            .unwrap()
            .parse::<usize>()
            .unwrap()
    );
}

#[test]
fn day009_full_position_invalidation_uses_sma50_and_btc_gate_not_breakout_entry() {
    let fixture = fixture();
    let expected = &fixture["expected_assertions"];
    let (_, btc) = market_data(&fixture, "BTCUSDT");
    let (_, ltc) = market_data(&fixture, "LTCUSDT");
    let mut market = CandidateMarketData::default();
    market.insert("BTCUSDT", "1d", btc.clone());
    market.insert("LTCUSDT", "1d", ltc.clone());
    let config: StrategyConfiguration =
        serde_json::from_str(CANONICAL).expect("canonical DAY009 config parses");

    let signal_index = expected["entry_signal_index"].as_u64().unwrap() as usize;
    let entry_index = expected["entry_active_index"].as_u64().unwrap() as usize;
    let exit_index = expected["exit_invalidation_index"].as_u64().unwrap() as usize;
    let entry_decision_ms = ltc[signal_index].close_time_ms;
    let entry = evaluate_candidate_entry(&config, "LTCUSDT", &market, entry_decision_ms)
        .expect("source breakout evaluates");
    assert!(entry.eligible, "source breakout is eligible");
    assert_eq!(ltc[entry_index].open_time_ms, entry_decision_ms);

    let position = CandidatePositionSnapshot {
        identity: entry.identity,
        symbol: "LTCUSDT".to_owned(),
        direction: TradeDirection::Long,
        entry_price: ltc[entry_index].open,
        entry_time_ms: ltc[entry_index].open_time_ms,
        entry_atr: None,
        held_bars: 1,
    };
    let continuation_ms = ltc[signal_index + 1].close_time_ms;
    assert!(
        evaluate_candidate_exit(&config, &market, &position, continuation_ms)
            .expect("continuation condition evaluates")
            .is_none(),
        "loss of the one-bar Donchian breakout must not invalidate a live position"
    );

    let exit_ms = ltc[exit_index].close_time_ms;
    let position = CandidatePositionSnapshot {
        held_bars: (exit_index - entry_index) as u32,
        ..position
    };
    let exit = evaluate_candidate_exit(&config, &market, &position, exit_ms)
        .expect("source SMA50 invalidation evaluates")
        .expect("source SMA50 invalidation triggers exit");
    assert_eq!(exit.timestamp_ms, exit_ms);
    assert_eq!(exit.component, ExitComponent::SignalInvalidation);
}
