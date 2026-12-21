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

const FIXTURE: &str = include_str!("fixtures/qepr_v1/de005_avax_4h_daily_trend_event_5401.json");
const FOUR_HOURS_MS: u64 = 4 * 60 * 60 * 1_000;
const ONE_DAY_MS: u64 = 24 * 60 * 60 * 1_000;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("pinned DE005 fixture is valid JSON")
}

fn decimal(value: &Value, key: &str) -> f64 {
    value[key]
        .as_str()
        .expect("fixture decimal string")
        .parse::<f64>()
        .expect("finite source decimal")
}

fn candle(row: &Value, duration_ms: u64) -> ConfiguredCandle {
    let open_time_ms = row["open_time_ms"].as_u64().expect("source open time");
    ConfiguredCandle {
        open_time_ms,
        close_time_ms: open_time_ms + duration_ms,
        open: decimal(row, "open"),
        high: decimal(row, "high"),
        low: decimal(row, "low"),
        close: decimal(row, "close"),
        volume: decimal(row, "volume"),
    }
}

fn configuration(fixture: &Value) -> StrategyConfiguration {
    let source_hashes = fixture["source_provenance"]["hashes"]
        .as_object()
        .expect("pinned source hashes")
        .iter()
        .map(|(name, hash)| {
            (
                name.clone(),
                hash.as_str().expect("sha256 string").to_owned(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    StrategyConfiguration {
        schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
        candidate_id: "DE005".to_owned(),
        configuration_version: 1,
        parent: None,
        source: CandidateSource::QeprFrozen,
        signal_timing: SignalTiming::CompletedCandle,
        market: MarketDefinition {
            symbols: vec!["AVAXUSDT".to_owned()],
            universe: None,
            signal_timeframe: "4h".to_owned(),
            direction: TradeDirection::Short,
            reference_markets: Vec::new(),
            minimum_warmup_bars: 50,
        },
        entry: ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::Sma,
            version: 1,
            predicate: ComponentPredicate::PriceBelow,
            parameters: BTreeMap::from([
                ("lookback".to_owned(), ComponentParameter::Integer(50)),
                (
                    "price_field".to_owned(),
                    ComponentParameter::Text("close".to_owned()),
                ),
            ]),
            direction: Some(TradeDirection::Short),
        }),
        regime: Some(ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::HigherTimeframeTrend,
            version: 1,
            predicate: ComponentPredicate::BearTrend,
            parameters: BTreeMap::from([
                ("lookback".to_owned(), ComponentParameter::Integer(50)),
                (
                    "timeframe".to_owned(),
                    ComponentParameter::Text("1d".to_owned()),
                ),
            ]),
            direction: Some(TradeDirection::Short),
        })),
        exits: ExitPolicy {
            ordered_rules: vec![ExitRule {
                component: ExitComponent::FixedHoldingPeriod,
                parameters: BTreeMap::from([("bars".to_owned(), ComponentParameter::Integer(16))]),
            }],
            signal_invalidation_condition: None,
            simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
        },
        // Evaluation-only sentinels, not candidate sizing or execution limits.
        risk: CandidateRiskSettings {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
        provenance: Some(ResearchProvenance {
            reference: "DE005 event 5401; dynamic-exit exploratory research opportunity".to_owned(),
            artifact_hashes: source_hashes,
        }),
    }
}

fn market_data(fixture: &Value) -> (CandidateMarketData, Vec<ConfiguredCandle>) {
    let four_hour = fixture["source_aggregated_4h_bars"]
        .as_array()
        .expect("source 4h bars")
        .iter()
        .map(|row| candle(row, FOUR_HOURS_MS))
        .collect::<Vec<_>>();
    let daily = fixture["source_aggregated_1d_bars"]
        .as_array()
        .expect("source daily bars")
        .iter()
        .map(|row| candle(row, ONE_DAY_MS))
        .collect::<Vec<_>>();
    let mut data = CandidateMarketData::default();
    data.insert("AVAXUSDT", "4h", four_hour.clone());
    data.insert("AVAXUSDT", "1d", daily);
    (data, four_hour)
}

fn simple_sma(candles: &[ConfiguredCandle], index: usize, period: usize) -> f64 {
    candles[index + 1 - period..=index]
        .iter()
        .map(|candle| candle.close)
        .sum::<f64>()
        / period as f64
}

#[test]
fn de005_sma50_daily_trend_and_fixed_exit_match_source_event_boundaries() {
    let fixture = fixture();
    let config = configuration(&fixture);
    let (mut data, four_hour) = market_data(&fixture);
    let event = &fixture["source_provenance"]["unified_ledger_event"];
    let expected = &fixture["expected"];

    assert_eq!(event["family"], "all");
    assert_eq!(event["cost_bps"], "20");
    assert_eq!(event["candidate_id"], "DE005");
    assert_eq!(event["id"], "5401");
    assert_eq!(event["entry"], "SMA50");
    assert_eq!(event["gate"], "trend1d");
    assert_eq!(event["exit_policy"], "fixed16");
    assert_eq!(event["exit_timestamp_convention"], "next_open");

    let decision_ms = expected["decision_ms"].as_u64().expect("decision time");
    let entry_ms = expected["entry_ms"].as_u64().expect("entry time");
    assert_eq!(decision_ms, entry_ms);
    let source_indices = &fixture["source_provenance"]["source_indices"];
    let first_four_hour = source_indices["four_hour_first"].as_u64().unwrap() as usize;
    let signal_source_index = source_indices["four_hour_signal"].as_u64().unwrap() as usize;
    let entry_source_index = source_indices["four_hour_entry_open"].as_u64().unwrap() as usize;
    let signal_index = signal_source_index - first_four_hour;
    let entry_index = entry_source_index - first_four_hour;

    let signal_sma = simple_sma(&four_hour, signal_index, 50);
    let previous_sma = simple_sma(&four_hour, signal_index - 1, 50);
    assert!((signal_sma - decimal(expected, "signal_sma50")).abs() < 1e-9);
    assert!((previous_sma - decimal(expected, "previous_sma50")).abs() < 1e-9);
    assert!(four_hour[signal_index].close < signal_sma);
    assert!(four_hour[signal_index - 1].close >= previous_sma);
    assert_eq!(four_hour[signal_index].close_time_ms, decision_ms);
    assert_eq!(four_hour[entry_index].open_time_ms, entry_ms);
    assert!((four_hour[entry_index].open - decimal(expected, "entry_open")).abs() < 1e-12);

    // The signal candle is not eligible until its close. At the exact close,
    // both the 4h SMA50 entry and source-aligned 1d SMA50 short regime apply.
    let before_close = evaluate_candidate_entry(&config, "AVAXUSDT", &data, decision_ms - 1)
        .expect("prior completed 4h candle remains evaluable");
    assert!(before_close.signal_close_time_ms < decision_ms);
    assert!(!before_close.entry_conditions_met);

    let entry = evaluate_candidate_entry(&config, "AVAXUSDT", &data, decision_ms)
        .expect("completed 4h and daily histories evaluate");
    assert!(entry.entry_conditions_met);
    assert!(entry.regime_conditions_met);
    assert!(entry.eligible);
    assert_eq!(entry.signal_close_time_ms, decision_ms);
    let daily_source = source_indices["daily_aligned"].as_u64().unwrap() as usize;
    let daily_first = source_indices["daily_first"].as_u64().unwrap() as usize;
    let daily_index = daily_source - daily_first;
    let daily_bars = data
        .series
        .get(&strategy::MarketSeriesKey {
            symbol: "AVAXUSDT".to_owned(),
            timeframe: "1d".to_owned(),
        })
        .expect("source daily series");
    let daily_sma = simple_sma(daily_bars, daily_index, 50);
    assert!((daily_sma - decimal(expected, "daily_sma50")).abs() < 1e-9);
    assert!(daily_bars[daily_index].close < daily_sma);
    assert_eq!(
        daily_bars[daily_index].close_time_ms,
        expected["daily_aligned_close_time_ms"].as_u64().unwrap()
    );
    let daily_aligned_close_ms = daily_bars[daily_index].close_time_ms;
    assert!(daily_aligned_close_ms <= decision_ms);
    if let Some(future) = daily_bars.get(daily_index + 1) {
        assert!(future.close_time_ms > decision_ms);
        let series = data
            .series
            .get_mut(&strategy::MarketSeriesKey {
                symbol: "AVAXUSDT".to_owned(),
                timeframe: "1d".to_owned(),
            })
            .expect("mutable daily series");
        let poisoned_future = &mut series[daily_index + 1];
        poisoned_future.open = 1_000_000.0;
        poisoned_future.high = 1_000_001.0;
        poisoned_future.low = 999_999.0;
        poisoned_future.close = 1_000_000.0;
        let no_lookahead = evaluate_candidate_entry(&config, "AVAXUSDT", &data, decision_ms)
            .expect("future daily reversal is excluded from this completed signal");
        assert!(no_lookahead.regime_conditions_met);
    }

    let freshness_boundary_ms = daily_aligned_close_ms + ONE_DAY_MS;
    assert_eq!(freshness_boundary_ms - daily_aligned_close_ms, ONE_DAY_MS);
    let mut missing_next_daily = data.clone();
    let series = missing_next_daily
        .series
        .get_mut(&strategy::MarketSeriesKey {
            symbol: "AVAXUSDT".to_owned(),
            timeframe: "1d".to_owned(),
        })
        .expect("daily series for freshness boundary");
    series.truncate(daily_index + 1);
    assert!(matches!(
        evaluate_candidate_entry(&config, "AVAXUSDT", &missing_next_daily, freshness_boundary_ms),
        Err(strategy::ConfiguredEvaluationError::HigherTimeframeNotFresh {
            timeframe,
            target_close_time_ms,
            actual_close_time_ms: Some(actual_close_time_ms),
        }) if timeframe == "1d"
            && target_close_time_ms == freshness_boundary_ms
            && actual_close_time_ms == daily_aligned_close_ms
    ));

    let position = CandidatePositionSnapshot {
        identity: entry.identity,
        symbol: "AVAXUSDT".to_owned(),
        direction: TradeDirection::Short,
        entry_price: decimal(expected, "entry_open"),
        entry_time_ms: entry_ms,
        entry_atr: None,
        held_bars: expected["hold_bars"].as_u64().unwrap() as u32,
    };
    let exit_ms = expected["exit_ms"].as_u64().expect("fixed exit boundary");
    let exit = evaluate_candidate_exit(&config, &data, &position, exit_ms)
        .expect("fixed 16-bar exit evaluates at completed-candle time")
        .expect("fixed 16-bar exit triggers");
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(exit.timestamp_ms, exit_ms);
    assert_eq!(exit.reason, "holding_period");
    let next_open_row = source_indices["four_hour_exit_open"].as_u64().unwrap() as usize;
    let next_open_index = next_open_row - first_four_hour;
    assert_eq!(four_hour[next_open_index].open_time_ms, exit_ms);
    assert!((four_hour[next_open_index].open - decimal(expected, "exit_open")).abs() < 1e-12);
}

#[test]
fn de005_full_source_loop_events_reconcile_to_admitted_ledger_subset() {
    let fixture = fixture();
    let config = configuration(&fixture);
    let (data, four_hour) = market_data(&fixture);
    let reconciliation = &fixture["source_loop_reconciliation"];
    let events = reconciliation["events"]
        .as_array()
        .expect("source-loop event list");
    assert_eq!(events.len(), 205);
    assert_eq!(reconciliation["source_event_count"].as_u64(), Some(205));

    let mut admitted = 0;
    let mut ledger_ids = std::collections::BTreeSet::new();
    for event in events {
        let decision_ms = event["decision_ms"].as_u64().expect("source decision");
        let entry_ms = event["entry_ms"].as_u64().expect("next-open entry");
        let exit_ms = event["exit_ms"].as_u64().expect("next-open exit");
        assert_eq!(decision_ms, entry_ms);

        let entry = evaluate_candidate_entry(&config, "AVAXUSDT", &data, decision_ms)
            .expect("every source-loop event has completed canonical inputs");
        assert!(
            entry.entry_conditions_met,
            "source SMA50 event at {decision_ms}"
        );
        assert!(
            entry.regime_conditions_met,
            "source 1d gate at {decision_ms}"
        );
        assert!(
            entry.eligible,
            "source event is executable at {decision_ms}"
        );
        assert_eq!(entry.signal_close_time_ms, decision_ms);

        let source_entry = four_hour
            .iter()
            .find(|bar| bar.open_time_ms == entry_ms)
            .expect("next-open entry source candle");
        assert!((source_entry.open - decimal(event, "entry_open")).abs() < 1e-12);
        let source_exit = four_hour
            .iter()
            .find(|bar| bar.open_time_ms == exit_ms)
            .expect("fixed16 next-open exit source candle");
        assert!((source_exit.open - decimal(event, "exit_open")).abs() < 1e-12);

        let position = CandidatePositionSnapshot {
            identity: entry.identity,
            symbol: "AVAXUSDT".to_owned(),
            direction: TradeDirection::Short,
            entry_price: source_entry.open,
            entry_time_ms: entry_ms,
            entry_atr: None,
            held_bars: 16,
        };
        let exit = evaluate_candidate_exit(&config, &data, &position, exit_ms)
            .expect("fixed16 source exit evaluates")
            .expect("fixed16 source exit triggers");
        assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
        assert_eq!(exit.timestamp_ms, exit_ms);

        if event["portfolio_admitted"].as_bool() == Some(true) {
            admitted += 1;
            assert_eq!(reconciliation["unified_ledger_family"], "all");
            assert_eq!(reconciliation["unified_ledger_cost_bps"], "20");
            assert!(
                ledger_ids.insert(
                    event["unified_ledger_event_id"]
                        .as_u64()
                        .expect("admitted ledger event ID")
                )
            );
        } else {
            assert!(event["unified_ledger_event_id"].is_null());
        }
    }
    assert_eq!(admitted, 65);
    assert_eq!(
        reconciliation["unified_ledger_admitted_count"].as_u64(),
        Some(65)
    );
    assert_eq!(
        reconciliation["unified_ledger_nonadmitted_source_event_count"].as_u64(),
        Some(140)
    );
}
