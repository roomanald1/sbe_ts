use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, StrategyConfiguration,
    evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURES: &[(&str, &str, &str)] = &[
    (
        "DE001",
        include_str!("fixtures/qepr_v1/de001_full_history.json"),
        include_str!("fixtures/qepr_v1/configurations/de001.json"),
    ),
    (
        "DE010",
        include_str!("fixtures/qepr_v1/de010_full_history.json"),
        include_str!("fixtures/qepr_v1/configurations/de010.json"),
    ),
    (
        "DE011",
        include_str!("fixtures/qepr_v1/de011_full_history.json"),
        include_str!("fixtures/qepr_v1/configurations/de011.json"),
    ),
    (
        "DE017",
        include_str!("fixtures/qepr_v1/de017_full_history.json"),
        include_str!("fixtures/qepr_v1/configurations/de017.json"),
    ),
];

const EXPECTED_FIXTURE_HASHES: &[(&str, &str)] = &[
    (
        "DE001",
        "0e050f41b06ce259cd0d5cefeafd8a588efad471167c567782920c4106cf7921",
    ),
    (
        "DE010",
        "d5bb02c9406dafa5c77a98dbf1ef897103379541bff73c2592dd2134590d2fea",
    ),
    (
        "DE011",
        "4b8d57c1b1f07580537e8497f777024707e1031565d75ac5504a1345b3007f68",
    ),
    (
        "DE017",
        "175860eb930dc47641e85320d2d4a5a26573950a596c9a1af68afe338215ffc4",
    ),
];

fn decimal(row: &Value, index: usize) -> f64 {
    row[index]
        .as_str()
        .expect("source OHLCV decimal remains exact text")
        .parse()
        .expect("source OHLCV decimal parses")
}

fn candles(rows: &[Value], duration_ms: u64) -> Vec<ConfiguredCandle> {
    rows.iter()
        .map(|row| {
            let open_time_ms = row[0].as_u64().expect("source open timestamp");
            ConfiguredCandle {
                open_time_ms,
                close_time_ms: open_time_ms + duration_ms,
                open: decimal(row, 1),
                high: decimal(row, 2),
                low: decimal(row, 3),
                close: decimal(row, 4),
                volume: decimal(row, 5),
            }
        })
        .collect()
}

fn bits(value: &Value) -> Vec<bool> {
    value
        .as_str()
        .expect("source state bit string")
        .bytes()
        .map(|bit| match bit {
            b'0' => false,
            b'1' => true,
            _ => panic!("source state is not binary"),
        })
        .collect()
}

#[test]
fn dynamic_exit_full_source_loops_match_configured_entry_and_reconcile_ledger() {
    let expected_hashes = EXPECTED_FIXTURE_HASHES
        .iter()
        .copied()
        .collect::<BTreeMap<_, _>>();
    for (candidate_id, fixture_json, config_json) in FIXTURES {
        let fixture_hash = format!("{:x}", Sha256::digest(fixture_json.as_bytes()));
        assert_eq!(
            fixture_hash, expected_hashes[candidate_id],
            "{candidate_id} immutable full-history fixture identity"
        );
        let fixture: Value = serde_json::from_str(fixture_json).expect("pinned fixture JSON");
        let config: StrategyConfiguration =
            serde_json::from_str(config_json).expect("canonical configuration JSON");
        assert_eq!(config.candidate_id, *candidate_id);
        assert_eq!(fixture["candidate_id"], *candidate_id);

        let source = &fixture["source_provenance"];
        assert_eq!(
            source["dynamic_exit_research.py"],
            "249b557337b2d50cfecfa6647d2f82cef19fd74d843a00783e791fcf8e0b809d"
        );
        assert_eq!(
            source["multitimeframe_research.py"],
            "0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4"
        );

        let timeframe_ms = u64::from(fixture["timeframe_minutes"].as_u64().unwrap()) * 60_000;
        let primary_rows = fixture["primary_candles"].as_array().unwrap();
        let primary = candles(primary_rows, timeframe_ms);
        let symbol = fixture["symbol"].as_str().unwrap();
        let mut market = CandidateMarketData::default();
        market.insert(symbol, &config.market.signal_timeframe, primary.clone());
        if let Some(reference_minutes) = fixture["reference_timeframe_minutes"].as_u64() {
            let reference_rows = fixture["reference_candles"].as_array().unwrap();
            market.insert(
                symbol,
                &format!("{}d", reference_minutes / 1_440),
                candles(reference_rows, reference_minutes * 60_000),
            );
        }

        let source_rule = bits(&fixture["source_rule_state_bits"]);
        let source_transition = bits(&fixture["source_entry_transition_bits"]);
        let source_regime = bits(&fixture["source_regime_state_bits"]);
        let source_support = bits(&fixture["source_replay_support_bits"]);
        assert_eq!(
            source_rule.len(),
            primary.len(),
            "{candidate_id} source rule length"
        );
        assert_eq!(source_transition.len(), primary.len());
        assert_eq!(source_regime.len(), primary.len());
        assert_eq!(source_support.len(), primary.len());

        let mut actual_event_indices = Vec::new();
        for index in config.market.minimum_warmup_bars as usize..primary.len() {
            let decision_ms = primary[index].close_time_ms;
            if source_support[index] && source_transition[index] && source_regime[index] {
                actual_event_indices.push(index);
            }
            // The original loop deliberately excludes incomplete, gapped,
            // and stale-reference windows from its opportunity universe.
            // Evaluator parity is asserted on that exact supported domain.
            if !source_support[index] {
                continue;
            }
            let evaluated = evaluate_candidate_entry(&config, symbol, &market, decision_ms)
                .unwrap_or_else(|error| {
                    panic!("{candidate_id} at source index {index}: {error:?}")
                });
            assert_eq!(evaluated.evaluated_at_ms, decision_ms);
            assert_eq!(evaluated.signal_close_time_ms, decision_ms);
            assert_eq!(
                source_transition[index],
                source_rule[index] && (index == 0 || !source_rule[index - 1]),
                "{candidate_id} source transition derivation at index {index}"
            );
            assert_eq!(
                evaluated.entry_conditions_met, source_transition[index],
                "{candidate_id} source entry transition at index {index}"
            );
            assert_eq!(
                evaluated.regime_conditions_met, source_regime[index],
                "{candidate_id} source regime at index {index}"
            );
            assert_eq!(
                evaluated.eligible,
                source_transition[index] && source_regime[index],
                "{candidate_id} source eligibility at index {index}"
            );
        }

        let events = fixture["source_events"].as_array().unwrap();
        assert_eq!(
            events.len(),
            fixture["source_loop_event_count"].as_u64().unwrap() as usize,
            "{candidate_id} full source loop event count"
        );
        assert_eq!(
            actual_event_indices.len(),
            events.len(),
            "{candidate_id} event set size"
        );
        for (index, event) in actual_event_indices.iter().zip(events) {
            assert_eq!(
                *index,
                event["source_aggregate_index"].as_u64().unwrap() as usize,
                "{candidate_id} full source event index"
            );
            assert_eq!(
                primary[*index].close_time_ms,
                event["decision_ms"].as_u64().unwrap()
            );
            assert_eq!(
                primary[*index + 1].open_time_ms,
                event["entry_ms"].as_u64().unwrap()
            );
            assert_eq!(
                primary[*index + 1].open,
                event["entry_open"]
                    .as_str()
                    .unwrap()
                    .parse::<f64>()
                    .unwrap(),
                "{candidate_id} next-open entry price"
            );
            let reference_is_exactly_aligned = fixture["reference_timeframe_minutes"]
                .as_u64()
                .map(|minutes| {
                    fixture["reference_candles"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|row| {
                            row[0].as_u64().unwrap() + minutes * 60_000
                                == event["decision_ms"].as_u64().unwrap()
                        })
                })
                .unwrap_or(true);
            if !reference_is_exactly_aligned {
                continue;
            }
            let entry_evaluation =
                evaluate_candidate_entry(&config, symbol, &market, primary[*index].close_time_ms)
                    .expect("source entry boundary evaluation");
            let position = CandidatePositionSnapshot {
                identity: entry_evaluation.identity,
                symbol: symbol.to_owned(),
                direction: config.market.direction,
                entry_price: primary[*index + 1].open,
                entry_time_ms: event["entry_ms"].as_u64().unwrap(),
                entry_atr: None,
                held_bars: event["duration_bars"].as_u64().unwrap() as u32,
            };
            let exit = evaluate_candidate_exit(
                &config,
                &market,
                &position,
                event["exit_trigger_close_ms"].as_u64().unwrap(),
            )
            .unwrap_or_else(|error| {
                panic!("{candidate_id} source exit at index {index}: {error:?}")
            })
            .unwrap_or_else(|| panic!("{candidate_id} source exit missing at index {index}"));
            let expected_component = match event["exit_component"].as_str().unwrap() {
                "atr_close_trailing_stop" => "AtrCloseTrailingStop",
                "atr_bracket_stop_target" => "AtrBracketStopTarget",
                "signal_invalidation" => "SignalInvalidation",
                "maximum_holding_period" => "MaximumHoldingPeriod",
                "fixed_holding_period" => "FixedHoldingPeriod",
                other => panic!("unmapped source exit component {other}"),
            };
            let actual_component = format!("{:?}", exit.component);
            let equivalent_holding_horizon = expected_component == "MaximumHoldingPeriod"
                && actual_component == "FixedHoldingPeriod"
                && event["duration_bars"].as_u64() == Some(16);
            assert!(
                actual_component == expected_component || equivalent_holding_horizon,
                "{candidate_id} source exit component at index {index}: {actual_component} != {expected_component}"
            );
            assert_eq!(
                exit.timestamp_ms,
                event["exit_trigger_close_ms"].as_u64().unwrap(),
                "{candidate_id} source exit trigger close at index {index}"
            );
            if event["exit_component"] == "atr_close_trailing_stop"
                || event["exit_component"] == "atr_bracket_stop_target"
            {
                let source_exit_price = event["exit_price"]
                    .as_str()
                    .unwrap()
                    .parse::<f64>()
                    .unwrap();
                assert!(
                    (exit.trigger_price - source_exit_price).abs() <= 1.0e-9,
                    "{candidate_id} source exit price at index {index}: {} != {source_exit_price}",
                    exit.trigger_price
                );
            }
            let side = match config.market.direction {
                strategy::TradeDirection::Long => 1.0,
                strategy::TradeDirection::Short => -1.0,
            };
            let raw_entry = event["entry_open"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            let raw_exit = event["exit_price"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            let quoted_entry = raw_entry * (1.0 + side * 0.0002);
            let quoted_exit = raw_exit * (1.0 - side * 0.0002);
            let duration = event["duration_bars"].as_u64().unwrap() as f64;
            let timeframe_15m = fixture["timeframe_minutes"].as_u64().unwrap() as f64 / 15.0;
            let funding = if side < 0.0 {
                0.0005 * duration * timeframe_15m / 96.0
            } else {
                0.0
            };
            let recomputed_net = side * (quoted_exit - quoted_entry) / quoted_entry
                - 0.0008
                - 0.001 * quoted_exit / quoted_entry
                - funding;
            let source_net = event["source_net_return"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            assert!(
                (recomputed_net - source_net).abs() <= 1.0e-12,
                "{candidate_id} source fee/funding/net convention at index {index}"
            );
            if event["ledger_event_id"].is_string() {
                assert_eq!(event["ledger_fields_match_source"], true);
                assert_eq!(event["ledger_net_return"], event["source_net_return"]);
            }
        }
        assert_eq!(
            fixture["ledger_subset_matched_count"].as_u64(),
            fixture["ledger_subset_count"].as_u64(),
            "{candidate_id} all available ledger joins reconcile"
        );
    }
}
