use serde_json::Value;
use sha2::{Digest, Sha256};
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const CANDIDATES: &[(&str, &str, &str, &str)] = &[
    (
        "MT002",
        include_str!("fixtures/qepr_v1/mt002_full_history.json"),
        "f9757dd09b659df8ad5ea0b911a2df28cfd82f060ebf7107c87d6b0cf8962da0",
        include_str!("fixtures/qepr_v1/configurations/mt002.json"),
    ),
    (
        "MT007",
        include_str!("fixtures/qepr_v1/mt007_full_history.json"),
        "7658643d9a258865e92f23063d169dbdd3bf50edbf40f5d50e5a38b07d3f8806",
        include_str!("fixtures/qepr_v1/configurations/mt007.json"),
    ),
];

const EPSILON: f64 = 1.0e-10;

fn decimal(row: &Value, index: usize) -> f64 {
    row[index]
        .as_str()
        .expect("source OHLCV decimal text")
        .parse()
        .expect("source decimal parses")
}

fn bits(value: &Value) -> Vec<bool> {
    value
        .as_str()
        .expect("source bit string")
        .bytes()
        .map(|bit| match bit {
            b'0' => false,
            b'1' => true,
            _ => panic!("invalid source state bit"),
        })
        .collect()
}

fn close(actual: f64, expected: f64, message: &str) {
    assert!(
        (actual - expected).abs() <= EPSILON,
        "{message}: {actual} != {expected}"
    );
}

#[test]
fn mt002_and_mt007_match_full_multitimeframe_source_loop_and_ledger() {
    for (candidate_id, fixture_json, expected_fixture_hash, config_json) in CANDIDATES {
        assert_eq!(
            format!("{:x}", Sha256::digest(fixture_json.as_bytes())),
            *expected_fixture_hash,
            "{candidate_id} pinned full-history fixture hash"
        );
        let fixture: Value = serde_json::from_str(fixture_json).expect("pinned source fixture");
        let config: StrategyConfiguration =
            serde_json::from_str(config_json).expect("canonical selected configuration");
        assert_eq!(config.candidate_id, *candidate_id);
        assert_eq!(fixture["candidate_id"], *candidate_id);
        let hold_bars = fixture["hold_bars"].as_u64().unwrap() as usize;
        let provenance = &fixture["source_provenance"];
        assert_eq!(
            provenance["multitimeframe_research.py"],
            "0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4"
        );

        let timeframe_ms = fixture["timeframe_minutes"].as_u64().unwrap() * 60_000;
        let rows = fixture["primary_candles"].as_array().unwrap();
        let candles = rows
            .iter()
            .map(|row| {
                let open_time_ms = row[0].as_u64().unwrap();
                ConfiguredCandle {
                    open_time_ms,
                    close_time_ms: open_time_ms + timeframe_ms,
                    open: decimal(row, 1),
                    high: decimal(row, 2),
                    low: decimal(row, 3),
                    close: decimal(row, 4),
                    volume: decimal(row, 5),
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(
            candles.len(),
            fixture["primary_aggregate_count"].as_u64().unwrap() as usize
        );
        let symbol = fixture["symbol"].as_str().unwrap();
        let mut market = CandidateMarketData::default();
        market.insert(symbol, &config.market.signal_timeframe, candles.clone());

        let source_rule = bits(&fixture["source_rule_state_bits"]);
        let source_transition = bits(&fixture["source_entry_transition_bits"]);
        let source_regime = bits(&fixture["source_regime_state_bits"]);
        let source_support = bits(&fixture["source_replay_support_bits"]);
        assert_eq!(source_rule.len(), candles.len());
        assert_eq!(source_transition.len(), candles.len());
        assert_eq!(source_regime.len(), candles.len());
        assert!(source_support.len() <= candles.len());

        let mut expected_event_indices = Vec::new();
        for index in config.market.minimum_warmup_bars as usize..candles.len() {
            let supported = source_support.get(index).copied().unwrap_or(false);
            if supported && source_transition[index] && source_regime[index] {
                expected_event_indices.push(index);
            }
            if !supported {
                continue;
            }
            assert_eq!(
                source_transition[index],
                source_rule[index] && !source_rule[index - 1],
                "{candidate_id} source transition at {index}"
            );
            let evaluation =
                evaluate_candidate_entry(&config, symbol, &market, candles[index].close_time_ms)
                    .unwrap_or_else(|error| {
                        panic!("{candidate_id} source index {index}: {error:?}")
                    });
            assert_eq!(
                evaluation.entry_conditions_met, source_transition[index],
                "{candidate_id} source entry state at {index}"
            );
            assert_eq!(
                evaluation.regime_conditions_met, source_regime[index],
                "{candidate_id} source normal-volatility regime at {index}"
            );
            assert_eq!(
                evaluation.eligible,
                source_transition[index] && source_regime[index],
                "{candidate_id} source eligibility at {index}"
            );
        }

        let events = fixture["source_events"].as_array().unwrap();
        assert_eq!(
            events.len(),
            fixture["source_loop_event_count"].as_u64().unwrap() as usize
        );
        assert_eq!(expected_event_indices.len(), events.len());
        for (index, event) in expected_event_indices.iter().zip(events) {
            assert_eq!(
                *index,
                event["source_aggregate_index"].as_u64().unwrap() as usize,
                "{candidate_id} complete source event index"
            );
            let entry_index = *index + 1;
            let exit_index = entry_index + hold_bars;
            assert_eq!(
                candles[*index].close_time_ms,
                event["decision_ms"].as_u64().unwrap()
            );
            assert_eq!(
                candles[entry_index].open_time_ms,
                event["entry_ms"].as_u64().unwrap()
            );
            assert_eq!(
                candles[exit_index].open_time_ms,
                event["exit_ms"].as_u64().unwrap()
            );
            close(
                candles[entry_index].open,
                event["entry_open"].as_str().unwrap().parse().unwrap(),
                "source next-open entry price",
            );
            close(
                candles[exit_index].open,
                event["exit_open"].as_str().unwrap().parse().unwrap(),
                "source next-open exit price",
            );

            let entry =
                evaluate_candidate_entry(&config, symbol, &market, candles[*index].close_time_ms)
                    .expect("source event completed-candle entry");
            let position = CandidatePositionSnapshot {
                identity: entry.identity,
                symbol: symbol.to_owned(),
                direction: config.market.direction,
                entry_price: candles[entry_index].open,
                entry_time_ms: candles[entry_index].open_time_ms,
                entry_atr: None,
                held_bars: hold_bars as u32 - 1,
            };
            assert!(
                evaluate_candidate_exit(
                    &config,
                    &market,
                    &position,
                    event["exit_ms"].as_u64().unwrap() - 1,
                )
                .expect("fixed exit before next-open boundary")
                .is_none()
            );
            let due_position = CandidatePositionSnapshot {
                held_bars: position.held_bars + 1,
                ..position
            };
            let exit = evaluate_candidate_exit(
                &config,
                &market,
                &due_position,
                event["exit_ms"].as_u64().unwrap(),
            )
            .expect("fixed next-open exit evaluation")
            .expect("fixed-horizon exit is due");
            assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
            assert_eq!(exit.timestamp_ms, event["exit_ms"].as_u64().unwrap());
            close(
                exit.trigger_price,
                candles[exit_index - 1].close,
                "last completed candle exit trigger",
            );

            let side = match config.market.direction {
                TradeDirection::Long => 1.0,
                TradeDirection::Short => -1.0,
            };
            let gross = side * (candles[exit_index].open / candles[entry_index].open - 1.0);
            let hold = exit_index.saturating_sub(entry_index) as f64;
            let timeframe_15m = fixture["timeframe_minutes"].as_u64().unwrap() as f64 / 15.0;
            let funding = if side < 0.0 {
                0.0005 * hold * timeframe_15m / 96.0
            } else {
                0.0
            };
            let net = gross - 0.0022 - funding;
            close(
                net,
                event["source_net_return"]
                    .as_str()
                    .unwrap()
                    .parse()
                    .unwrap(),
                "source cost/funding/net convention",
            );
            if event["ledger_event_id"].is_string() {
                assert_eq!(event["ledger_fields_match_source"], true);
                assert_eq!(event["ledger_net_return"], event["source_net_return"]);
            }
        }
        assert_eq!(
            fixture["ledger_subset_matched_count"], fixture["ledger_subset_count"],
            "{candidate_id} all available ledger joins reconcile"
        );
    }
}
