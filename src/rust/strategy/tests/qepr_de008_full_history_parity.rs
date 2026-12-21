use serde_json::Value;
use sha2::{Digest, Sha256};
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/de008_full_history.json");
const CONFIGURATION: &str = include_str!("fixtures/qepr_v1/configurations/de008.json");
const FIXTURE_SHA256: &str = "2f2e52997cf91f547ef9194b413dc6c43f9b40f2f1eedefe09cd82d613f1cc41";
const EPSILON: f64 = 1.0e-10;

fn decimal(row: &Value, index: usize) -> f64 {
    row[index]
        .as_str()
        .expect("fixture OHLCV values remain exact text")
        .parse()
        .expect("fixture decimal parses")
}

fn bits(value: &Value) -> Vec<bool> {
    value
        .as_str()
        .expect("source state is encoded as bit string")
        .bytes()
        .map(|bit| match bit {
            b'0' => false,
            b'1' => true,
            _ => panic!("non-binary source state"),
        })
        .collect()
}

fn close(actual: f64, expected: f64, context: &str) {
    assert!(
        (actual - expected).abs() <= EPSILON,
        "{context}: actual {actual} != expected {expected}"
    );
}

#[test]
fn de008_full_source_loop_matches_canonical_config_exits_costs_and_ledger() {
    assert_eq!(
        format!("{:x}", Sha256::digest(FIXTURE.as_bytes())),
        FIXTURE_SHA256,
        "immutable full-history source fixture hash"
    );
    let fixture: Value = serde_json::from_str(FIXTURE).expect("pinned DE008 source fixture");
    let configuration: StrategyConfiguration =
        serde_json::from_str(CONFIGURATION).expect("canonical DE008 configuration");
    assert_eq!(configuration.candidate_id, "DE008");
    assert!(
        configuration.regime.is_none(),
        "the authoritative original gate is the unfiltered SMA50 transition"
    );
    let provenance = &fixture["source_provenance"];
    assert_eq!(
        provenance["raw_15m_sha256"],
        "cf7d45a674fb060ccb732c4241af5e87dabbeca937e79b6484af4cd36a4534a5"
    );
    assert_eq!(
        provenance["dynamic_exit_research.py"],
        "249b557337b2d50cfecfa6647d2f82cef19fd74d843a00783e791fcf8e0b809d"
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
    let mut market = CandidateMarketData::default();
    market.insert("XRPUSDT", "12h", candles.clone());

    let rule_state = bits(&fixture["source_rule_state_bits"]);
    let transition_state = bits(&fixture["source_entry_transition_bits"]);
    let regime_state = bits(&fixture["source_regime_state_bits"]);
    let support_state = bits(&fixture["source_replay_support_bits"]);
    assert_eq!(rule_state.len(), candles.len());
    assert_eq!(transition_state.len(), candles.len());
    assert_eq!(regime_state.len(), candles.len());
    assert_eq!(support_state.len(), candles.len());

    let mut supported_events = Vec::new();
    for index in configuration.market.minimum_warmup_bars as usize..candles.len() {
        if support_state[index] && transition_state[index] {
            supported_events.push(index);
        }
        if !support_state[index] {
            continue;
        }
        assert_eq!(
            transition_state[index],
            rule_state[index] && !rule_state[index - 1],
            "source rising edge at aggregate index {index}"
        );
        assert!(regime_state[index], "original gate is unfiltered");
        let evaluated = evaluate_candidate_entry(
            &configuration,
            "XRPUSDT",
            &market,
            candles[index].close_time_ms,
        )
        .unwrap_or_else(|error| panic!("DE008 entry at aggregate index {index}: {error:?}"));
        assert_eq!(
            evaluated.entry_conditions_met, transition_state[index],
            "DE008 source SMA50 rising edge at aggregate index {index}"
        );
        assert!(
            evaluated.regime_conditions_met,
            "original gate has no regime filter"
        );
        assert_eq!(evaluated.eligible, transition_state[index]);
    }

    let events = fixture["source_events"].as_array().unwrap();
    assert_eq!(events.len(), 124, "complete source loop event count");
    assert_eq!(
        events.len(),
        fixture["source_loop_event_count"].as_u64().unwrap() as usize
    );
    assert_eq!(supported_events.len(), events.len());
    for (index, event) in supported_events.iter().zip(events) {
        assert_eq!(
            *index,
            event["source_aggregate_index"].as_u64().unwrap() as usize
        );
        let entry_row = *index + 1;
        assert_eq!(
            candles[*index].close_time_ms,
            event["decision_ms"].as_u64().unwrap()
        );
        assert_eq!(
            candles[entry_row].open_time_ms,
            event["entry_ms"].as_u64().unwrap()
        );
        close(
            candles[entry_row].open,
            event["entry_open"].as_str().unwrap().parse().unwrap(),
            "DE008 next-open entry",
        );

        let entry = evaluate_candidate_entry(
            &configuration,
            "XRPUSDT",
            &market,
            candles[*index].close_time_ms,
        )
        .expect("completed source entry boundary");
        let position = CandidatePositionSnapshot {
            identity: entry.identity,
            symbol: "XRPUSDT".to_owned(),
            direction: configuration.market.direction,
            entry_price: candles[entry_row].open,
            entry_time_ms: event["entry_ms"].as_u64().unwrap(),
            entry_atr: None,
            held_bars: event["duration_bars"].as_u64().unwrap() as u32,
        };
        let exit = evaluate_candidate_exit(
            &configuration,
            &market,
            &position,
            event["exit_trigger_close_ms"].as_u64().unwrap(),
        )
        .unwrap_or_else(|error| panic!("DE008 exit at source index {index}: {error:?}"))
        .unwrap_or_else(|| panic!("DE008 exit missing at source index {index}"));
        let source_component = event["exit_component"].as_str().unwrap();
        let expected_component = match source_component {
            "atr_bracket_stop_target" => ExitComponent::AtrBracketStopTarget,
            "maximum_holding_period" => ExitComponent::MaximumHoldingPeriod,
            other => panic!("unexpected DE008 source exit {other}"),
        };
        assert_eq!(exit.component, expected_component, "source exit component");
        assert_eq!(
            exit.timestamp_ms,
            event["exit_trigger_close_ms"].as_u64().unwrap(),
            "source exit trigger close"
        );
        if source_component == "atr_bracket_stop_target" {
            close(
                exit.trigger_price,
                event["exit_price"].as_str().unwrap().parse().unwrap(),
                "DE008 conservative bracket fill",
            );
        }

        let side = -1.0;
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
        let recomputed_net = side * (quoted_exit - quoted_entry) / quoted_entry
            - 0.0008
            - 0.001 * quoted_exit / quoted_entry
            - 0.0005 * duration * timeframe_15m / 96.0;
        close(
            recomputed_net,
            event["source_net_return"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap(),
            "DE008 source fees/funding/net",
        );
        if event["ledger_event_id"].is_string() {
            assert_eq!(event["ledger_fields_match_source"], true);
            assert_eq!(event["ledger_net_return"], event["source_net_return"]);
        }
    }
    assert_eq!(fixture["ledger_subset_count"], 38);
    assert_eq!(fixture["ledger_subset_matched_count"], 38);
}
