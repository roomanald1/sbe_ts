use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, CandidateRiskSettings, CandidateSource,
    ComponentConfiguration, ComponentParameter, ComponentPredicate, ConditionExpression,
    ConfiguredCandle, ExitComponent, ExitPolicy, ExitRule, MarketDefinition, ResearchProvenance,
    STRATEGY_CONFIGURATION_SCHEMA_VERSION, SignalTiming, SimultaneousExitResolution,
    StrategyComponent, StrategyConfiguration, TradeDirection, evaluate_candidate_entry,
    evaluate_candidate_exit,
};

const RAW_BTC_DAILY: &str = include_str!(
    "../../../../research/autotrader/data/binance_spot_candidates_16_daily/BTCUSDT-1d.json"
);
const EXPECTED_EVENTS: &str =
    include_str!("fixtures/qepr_v1/day001_btc_sma50_full_history_events.json");
const DAILY_MS: u64 = 86_400_000;
const EPSILON: f64 = 1.0e-9;

fn configuration() -> StrategyConfiguration {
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
        entry: ConditionExpression::Component(ComponentConfiguration {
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
        }),
        regime: None,
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::SignalInvalidation,
                parameters: BTreeMap::new(),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // Sentinel fields only; this parity test does not size or activate orders.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DAY001 full-history source loop parity".to_owned(),
            artifact_hashes: BTreeMap::from([
                (
                    "BTCUSDT-1d.json".to_owned(),
                    "22a6ed249eabb3e0f337709a30be9b35296d2b5140d3ce18645c369596c6f36b".to_owned(),
                ),
                (
                    "portfolio_daily.py".to_owned(),
                    "c61469c8aab017b6d12d469eafd4a872f368d9f326eb010ebbc22ddcca444050".to_owned(),
                ),
            ]),
        }),
    }
}

fn source_decimal(row: &Value, index: usize) -> f64 {
    row[index]
        .as_str()
        .unwrap_or_else(|| panic!("source OHLCV field {index} must be a decimal string"))
        .parse()
        .expect("source decimal parses")
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= EPSILON, "{a} != {b}");
}

#[test]
fn day001_full_source_history_matches_configured_evaluator_and_51_source_events() {
    let expected: Value = serde_json::from_str(EXPECTED_EVENTS).expect("event fixture JSON");
    let raw_hash = format!("{:x}", Sha256::digest(RAW_BTC_DAILY.as_bytes()));
    assert_eq!(raw_hash, expected["source_input_sha256"].as_str().unwrap());

    let raw: Value = serde_json::from_str(RAW_BTC_DAILY).expect("pinned source candles");
    let mut candles = Vec::new();
    for row in raw.as_array().expect("daily candles array") {
        let open_time_ms = row[0].as_u64().expect("source open time");
        if open_time_ms < expected["source_common_start_ms"].as_u64().unwrap()
            || open_time_ms > expected["source_common_end_ms"].as_u64().unwrap()
        {
            continue;
        }
        candles.push(ConfiguredCandle {
            open_time_ms,
            close_time_ms: open_time_ms + DAILY_MS,
            open: source_decimal(row, 1),
            high: source_decimal(row, 2),
            low: source_decimal(row, 3),
            close: source_decimal(row, 4),
            volume: source_decimal(row, 5),
        });
    }
    assert!(candles.len() > 2_000, "expected the full source interval");
    assert!(
        candles
            .windows(2)
            .all(|pair| { pair[1].open_time_ms == pair[0].open_time_ms + DAILY_MS })
    );

    let mut market = CandidateMarketData::default();
    market.insert("BTCUSDT", "1d", candles.clone());
    let config = configuration();

    // Signal bits were regenerated with the exact frozen source script's
    // NumPy cumulative-sum SMA operation over this complete input interval.
    // Compare every available completed signal state, not only event windows.
    let active: Vec<bool> = expected["source_active_signal_bits"]
        .as_str()
        .expect("full-history source signal bits")
        .bytes()
        .map(|bit| match bit {
            b'0' => false,
            b'1' => true,
            _ => panic!("signal bits must be binary"),
        })
        .collect();
    assert_eq!(active.len(), candles.len());

    let mut actual_events = Vec::new();
    let mut position: Option<(CandidatePositionSnapshot, usize)> = None;
    for boundary_index in 1..candles.len() {
        let decision_ms = candles[boundary_index].open_time_ms;
        let source_signal_active = active[boundary_index - 1];
        if boundary_index < 50 {
            continue;
        }
        let evaluation = evaluate_candidate_entry(&config, "BTCUSDT", &market, decision_ms)
            .expect("full-history completed-candle evaluation");
        assert_eq!(evaluation.evaluated_at_ms, decision_ms);
        assert_eq!(evaluation.signal_close_time_ms, decision_ms);
        assert_eq!(evaluation.entry_conditions_met, source_signal_active);
        assert_eq!(evaluation.eligible, source_signal_active);

        if let Some((mut open_position, entry_index)) = position.take() {
            open_position.held_bars = (boundary_index - entry_index) as u32;
            let exit = evaluate_candidate_exit(&config, &market, &open_position, decision_ms)
                .expect("full-history exit evaluation");
            if let Some(exit) = exit {
                assert_eq!(exit.component, ExitComponent::SignalInvalidation);
                assert_eq!(exit.timestamp_ms, decision_ms);
                let entry_candle = &candles[entry_index];
                let exit_candle = &candles[boundary_index];
                let net =
                    exit_candle.open * (1.0 - 0.0015) / (entry_candle.open * (1.0 + 0.0015)) - 1.0;
                actual_events.push((
                    decision_ms,
                    entry_candle.open_time_ms,
                    exit_candle.open_time_ms,
                    entry_candle.open,
                    exit_candle.open,
                    open_position.held_bars,
                    net,
                ));
            } else {
                position = Some((open_position, entry_index));
            }
        }

        if position.is_none() && evaluation.eligible && decision_ms >= 1_640_995_200_000 {
            let entry_price = candles[boundary_index].open;
            position = Some((
                CandidatePositionSnapshot {
                    identity: evaluation.identity,
                    symbol: "BTCUSDT".to_owned(),
                    direction: TradeDirection::Long,
                    entry_price,
                    entry_time_ms: decision_ms,
                    entry_atr: None,
                    held_bars: 0,
                },
                boundary_index,
            ));
        }
    }

    assert!(
        position.is_none(),
        "source interval ends with no completed event"
    );
    let expected_events = expected["expected_completed_events"]
        .as_array()
        .expect("expected events array");
    assert_eq!(actual_events.len(), expected_events.len());
    for (actual, source) in actual_events.iter().zip(expected_events) {
        let source_signal_decision_ms = source["decision_ms"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        let source_entry_ms = source["entry_ms"].as_str().unwrap().parse::<u64>().unwrap();
        let source_exit_ms = source["exit_ms"].as_str().unwrap().parse::<u64>().unwrap();
        // The research CSV's decision_ms is the entry-signal boundary; the
        // evaluator event loop's decision boundary below is the exit decision.
        assert_eq!(source_signal_decision_ms, source_entry_ms);
        assert_eq!(actual.0, source_exit_ms, "evaluator exit decision boundary");
        assert_eq!(actual.1, source_entry_ms, "source entry boundary");
        assert_eq!(actual.2, source_exit_ms, "source exit boundary");
        close(
            actual.3,
            source["entry_open"].as_str().unwrap().parse().unwrap(),
        );
        close(
            actual.4,
            source["exit_open"].as_str().unwrap().parse().unwrap(),
        );
        assert_eq!(
            actual.5,
            source["hold_bars"]
                .as_str()
                .unwrap()
                .parse::<u32>()
                .unwrap()
        );
        close(
            actual.6,
            source["base_net_return"].as_str().unwrap().parse().unwrap(),
        );
    }
}
