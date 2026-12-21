use serde_json::Value;
use sha2::{Digest, Sha256};
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const CASES: &[(&str, &str, &str, &str)] = &[
    (
        "DE005",
        include_str!("fixtures/qepr_v1/de005_full_history.json"),
        "87deeb872348647374c0c98cce9963f2eb1d60e87978af49567c97fa41ed8816",
        include_str!("fixtures/qepr_v1/configurations/de005.json"),
    ),
    (
        "MT001",
        include_str!("fixtures/qepr_v1/mt001_full_history.json"),
        "1b485a6b0b2282ef2e53943ce8782b0c30154e62cf52f4fb30f5b02d6e8dc9eb",
        include_str!("fixtures/qepr_v1/configurations/mt001.json"),
    ),
    (
        "MT006",
        include_str!("fixtures/qepr_v1/mt006_full_history.json"),
        "716feef58ab4ff0f30f2b745e1ac2211b7967230668b730633297463bfc3b440",
        include_str!("fixtures/qepr_v1/configurations/mt006.json"),
    ),
];

const EPSILON: f64 = 1.0e-10;

fn decimal(row: &Value, index: usize) -> f64 {
    row[index]
        .as_str()
        .expect("pinned source decimal text")
        .parse()
        .expect("source decimal parses")
}

fn bits(value: &Value) -> Vec<bool> {
    value
        .as_str()
        .expect("source state bit string")
        .bytes()
        .map(|bit| match bit {
            b'0' => false,
            b'1' => true,
            _ => panic!("invalid source state bit"),
        })
        .collect()
}

fn candles(rows: &[Value], timeframe_ms: u64) -> Vec<ConfiguredCandle> {
    rows.iter()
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
        .collect()
}

fn close(actual: f64, expected: f64, context: &str) {
    assert!(
        (actual - expected).abs() <= EPSILON,
        "{context}: {actual} != {expected}"
    );
}

#[test]
fn de005_mt001_mt006_match_source_history_and_reconcile_selected_ledger_rows() {
    for (candidate_id, fixture_json, expected_hash, config_json) in CASES {
        assert_eq!(
            format!("{:x}", Sha256::digest(fixture_json.as_bytes())),
            *expected_hash,
            "{candidate_id} immutable full-history fixture hash"
        );
        let fixture: Value = serde_json::from_str(fixture_json).expect("pinned source fixture");
        let config: StrategyConfiguration =
            serde_json::from_str(config_json).expect("canonical selected configuration");
        assert_eq!(config.candidate_id, *candidate_id);
        assert_eq!(fixture["candidate_id"], *candidate_id);
        assert_eq!(
            fixture["source_provenance"]["multitimeframe_research.py"],
            "0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4"
        );

        let timeframe_ms = fixture["timeframe_minutes"].as_u64().unwrap() * 60_000;
        let primary_rows = fixture["primary_candles"].as_array().unwrap();
        let primary = candles(primary_rows, timeframe_ms);
        let symbol = fixture["symbol"].as_str().unwrap();
        let mut market = CandidateMarketData::default();
        market.insert(symbol, &config.market.signal_timeframe, primary.clone());
        let reference_close_times = if fixture["reference_timeframe_minutes"].is_null() {
            Vec::new()
        } else {
            let reference_minutes = fixture["reference_timeframe_minutes"].as_u64().unwrap();
            let reference_ms = reference_minutes * 60_000;
            let rows = fixture["reference_candles"].as_array().unwrap();
            let reference = candles(rows, reference_ms);
            let close_times = reference
                .iter()
                .map(|candle| candle.close_time_ms)
                .collect::<Vec<_>>();
            let reference_timeframe = if reference_minutes == 1_440 {
                "1d".to_owned()
            } else {
                format!("{}m", reference_minutes)
            };
            market.insert(symbol, reference_timeframe, reference);
            close_times
        };

        let source_rule = bits(&fixture["source_rule_state_bits"]);
        let source_transition = bits(&fixture["source_entry_transition_bits"]);
        let source_regime = bits(&fixture["source_regime_state_bits"]);
        let source_support = bits(&fixture["source_replay_support_bits"]);
        assert_eq!(source_rule.len(), primary.len());
        assert_eq!(source_transition.len(), primary.len());
        assert_eq!(source_regime.len(), primary.len());
        assert_eq!(source_support.len(), primary.len());

        let mut event_indices = Vec::new();
        let mut first_canonical_identity = None;
        let mut direct_full_config_rows = 0usize;
        for index in config.market.minimum_warmup_bars as usize..primary.len() {
            let source_supported = source_support.get(index).copied().unwrap_or(false);
            if source_supported && source_transition[index] && source_regime[index] {
                event_indices.push(index);
            }
            assert_eq!(
                source_transition[index],
                source_rule[index] && !source_rule[index - 1],
                "{candidate_id} source transition derivation at {index}"
            );

            // DE005's source trend1d gate reuses the latest fresh completed
            // daily bar at every 4h boundary. The current Rust HTF adapter is
            // exact-close aligned, so its canonical config is directly
            // comparable only where the 4h close equals a daily close.
            let canonical_gate_is_aligned = reference_close_times.is_empty()
                || reference_close_times
                    .binary_search(&primary[index].close_time_ms)
                    .is_ok();
            if *candidate_id == "DE005" {
                let mut signal_only = config.clone();
                signal_only.regime = None;
                let signal = evaluate_candidate_entry(
                    &signal_only,
                    symbol,
                    &market,
                    primary[index].close_time_ms,
                )
                .unwrap_or_else(|error| {
                    panic!("{candidate_id} signal-only source index {index}: {error:?}")
                });
                assert_eq!(signal.entry_conditions_met, source_transition[index]);
                if canonical_gate_is_aligned {
                    match evaluate_candidate_entry(
                        &config,
                        symbol,
                        &market,
                        primary[index].close_time_ms,
                    ) {
                        Ok(evaluation) => {
                            direct_full_config_rows += 1;
                            assert_eq!(evaluation.regime_conditions_met, source_regime[index]);
                            assert_eq!(
                                evaluation.eligible,
                                source_transition[index] && source_regime[index]
                            );
                            if first_canonical_identity.is_none() {
                                first_canonical_identity = Some(evaluation.identity);
                            }
                        }
                        Err(strategy::ConfiguredEvaluationError::HigherTimeframeNotFresh {
                            ..
                        }) => {
                            assert!(!source_regime[index]);
                        }
                        Err(error) => {
                            panic!("{candidate_id} gate at source index {index}: {error:?}")
                        }
                    }
                }
            } else {
                let evaluation = evaluate_candidate_entry(
                    &config,
                    symbol,
                    &market,
                    primary[index].close_time_ms,
                )
                .unwrap_or_else(|error| panic!("{candidate_id} source index {index}: {error:?}"));
                direct_full_config_rows += 1;
                assert_eq!(
                    evaluation.entry_conditions_met, source_transition[index],
                    "{candidate_id} source entry transition at {index}"
                );
                assert_eq!(
                    evaluation.regime_conditions_met, source_regime[index],
                    "{candidate_id} source regime gate at {index}"
                );
                assert_eq!(
                    evaluation.eligible,
                    source_transition[index] && source_regime[index],
                    "{candidate_id} source eligibility at {index}"
                );
                if first_canonical_identity.is_none() {
                    first_canonical_identity = Some(evaluation.identity);
                }
            }
        }

        let events = fixture["source_events"].as_array().unwrap();
        assert_eq!(
            events.len(),
            fixture["source_loop_event_count"].as_u64().unwrap() as usize
        );
        assert_eq!(
            event_indices.len(),
            events.len(),
            "{candidate_id} full source events"
        );
        if *candidate_id == "MT001" {
            assert_eq!(events.len(), 119);
            assert_eq!(fixture["source_events_2022_2026"], 103);
        } else if *candidate_id == "MT006" {
            assert_eq!(events.len(), 695);
            assert_eq!(fixture["source_events_2022_2026"], 442);
        }
        if *candidate_id == "DE005" {
            assert!(direct_full_config_rows > 0);
            let exact_event_count = events
                .iter()
                .filter(|event| {
                    reference_close_times
                        .binary_search(&event["decision_ms"].as_u64().unwrap())
                        .is_ok()
                })
                .count();
            assert_eq!(exact_event_count, 34);
        }
        for (index, event) in event_indices.iter().zip(events) {
            assert_eq!(
                *index,
                event["source_aggregate_index"].as_u64().unwrap() as usize,
                "{candidate_id} complete source event index"
            );
            let entry_index = *index + 1;
            let exit_index = event["exit_aggregate_index"]
                .as_u64()
                .map(|index| index as usize)
                .unwrap_or_else(|| entry_index + event["duration_bars"].as_u64().unwrap() as usize);
            assert_eq!(
                primary[*index].close_time_ms,
                event["decision_ms"].as_u64().unwrap()
            );
            assert_eq!(
                primary[entry_index].open_time_ms,
                event["entry_ms"].as_u64().unwrap()
            );
            assert_eq!(
                primary[exit_index].open_time_ms,
                event["exit_ms"].as_u64().unwrap()
            );
            close(
                primary[entry_index].open,
                event["entry_open"].as_str().unwrap().parse().unwrap(),
                "source next-open entry",
            );
            let exit_price_key = if *candidate_id == "DE005" {
                "exit_price"
            } else {
                "exit_open"
            };
            close(
                primary[exit_index].open,
                event[exit_price_key].as_str().unwrap().parse().unwrap(),
                "source next-open exit",
            );

            let identity = if *candidate_id == "DE005" {
                first_canonical_identity
                    .as_ref()
                    .expect("some daily-close-aligned canonical evaluation exists")
                    .clone()
            } else {
                evaluate_candidate_entry(&config, symbol, &market, primary[*index].close_time_ms)
                    .expect("source event entry evaluation")
                    .identity
            };
            let held_bars = event["duration_bars"].as_u64().unwrap() as u32;
            let position = CandidatePositionSnapshot {
                identity,
                symbol: symbol.to_owned(),
                direction: config.market.direction,
                entry_price: primary[entry_index].open,
                entry_time_ms: primary[entry_index].open_time_ms,
                entry_atr: None,
                held_bars: held_bars - 1,
            };
            assert!(
                evaluate_candidate_exit(
                    &config,
                    &market,
                    &position,
                    event["exit_ms"].as_u64().unwrap() - 1,
                )
                .expect("exit not yet due")
                .is_none()
            );
            let due_position = CandidatePositionSnapshot {
                held_bars,
                ..position
            };
            let exit = evaluate_candidate_exit(
                &config,
                &market,
                &due_position,
                event["exit_ms"].as_u64().unwrap(),
            )
            .expect("fixed-horizon exit evaluation")
            .expect("fixed-horizon exit due");
            assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
            assert_eq!(exit.timestamp_ms, event["exit_ms"].as_u64().unwrap());
            close(
                exit.trigger_price,
                primary[exit_index - 1].close,
                "last completed candle exit trigger",
            );

            let side = match config.market.direction {
                TradeDirection::Long => 1.0,
                TradeDirection::Short => -1.0,
            };
            let entry_price = primary[entry_index].open;
            let exit_price = primary[exit_index].open;
            let hold = event["duration_bars"].as_u64().unwrap() as f64;
            let timeframe_15m = fixture["timeframe_minutes"].as_u64().unwrap() as f64 / 15.0;
            let net = if *candidate_id == "DE005" {
                let quoted_entry = entry_price * (1.0 + side * 0.0002);
                let quoted_exit = exit_price * (1.0 - side * 0.0002);
                side * (quoted_exit - quoted_entry) / quoted_entry
                    - 0.0008
                    - 0.001 * quoted_exit / quoted_entry
                    - 0.0005 * hold * timeframe_15m / 96.0
            } else {
                side * (exit_price / entry_price - 1.0)
                    - 0.0022
                    - if side < 0.0 {
                        0.0005 * hold * timeframe_15m / 96.0
                    } else {
                        0.0
                    }
            };
            close(
                net,
                event["source_net_return"]
                    .as_str()
                    .unwrap()
                    .parse()
                    .unwrap(),
                "source fees/funding/net convention",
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
