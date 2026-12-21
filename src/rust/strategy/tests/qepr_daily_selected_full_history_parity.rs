use std::collections::BTreeMap;

use serde_json::Value;
use sha2::{Digest, Sha256};
use strategy::{
    evaluate_candidate_entry, evaluate_candidate_exit, CandidateMarketData,
    CandidatePositionSnapshot, ConfiguredCandle, ExitComponent, StrategyConfiguration,
    TradeDirection,
};

const DAILY_MS: u64 = 86_400_000;
const PAPER_START_MS: u64 = 1_640_995_200_000;
const EPSILON: f64 = 1.0e-9;
const SOURCE: &str = include_str!("fixtures/qepr_v1/daily_selected_full_history.json");

const RAW: &[(&str, &str)] = &[
    (
        "BTCUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/BTCUSDT-1d.json"
        ),
    ),
    (
        "ETHUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/ETHUSDT-1d.json"
        ),
    ),
    (
        "BNBUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/BNBUSDT-1d.json"
        ),
    ),
    (
        "XRPUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/XRPUSDT-1d.json"
        ),
    ),
    (
        "ADAUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/ADAUSDT-1d.json"
        ),
    ),
    (
        "SOLUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/SOLUSDT-1d.json"
        ),
    ),
    (
        "DOGEUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/DOGEUSDT-1d.json"
        ),
    ),
    (
        "LTCUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/LTCUSDT-1d.json"
        ),
    ),
    (
        "TRXUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/TRXUSDT-1d.json"
        ),
    ),
    (
        "LINKUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/LINKUSDT-1d.json"
        ),
    ),
    (
        "BCHUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/BCHUSDT-1d.json"
        ),
    ),
    (
        "XLMUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/XLMUSDT-1d.json"
        ),
    ),
    (
        "ETCUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/ETCUSDT-1d.json"
        ),
    ),
    (
        "FILUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/FILUSDT-1d.json"
        ),
    ),
    (
        "AVAXUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/AVAXUSDT-1d.json"
        ),
    ),
    (
        "DOTUSDT",
        include_str!(
            "../../../../research/autotrader/data/binance_spot_candidates_16_daily/DOTUSDT-1d.json"
        ),
    ),
];

const CONFIGS: &[(&str, &str)] = &[
    (
        "DAY004",
        include_str!("fixtures/qepr_v1/configurations/day004.json"),
    ),
    (
        "DAY005",
        include_str!("fixtures/qepr_v1/configurations/day005.json"),
    ),
    (
        "DAY009",
        include_str!("fixtures/qepr_v1/configurations/day009.json"),
    ),
    (
        "DAY010",
        include_str!("fixtures/qepr_v1/configurations/day010.json"),
    ),
];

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
fn selected_daily_candidates_match_full_source_signal_and_event_loops() {
    let fixture: Value = serde_json::from_str(SOURCE).expect("daily source fixture JSON");
    let common_start = fixture["source_common_start_ms"].as_u64().unwrap();
    let common_end = fixture["source_common_end_ms"].as_u64().unwrap();
    let expected_hashes = fixture["source_input_sha256"].as_object().unwrap();
    let mut market = CandidateMarketData::default();
    let mut candles_by_symbol = BTreeMap::<String, Vec<ConfiguredCandle>>::new();

    for (symbol, raw_json) in RAW {
        let raw_hash = format!("{:x}", Sha256::digest(raw_json.as_bytes()));
        let filename = format!("{symbol}-1d.json");
        assert_eq!(
            raw_hash,
            expected_hashes[&filename].as_str().unwrap(),
            "{symbol} source input identity"
        );
        let rows: Value = serde_json::from_str(raw_json).expect("pinned daily source candles");
        let candles = rows
            .as_array()
            .expect("daily candle array")
            .iter()
            .filter_map(|row| {
                let open_time_ms = row[0].as_u64().expect("source open time");
                (common_start..=common_end)
                    .contains(&open_time_ms)
                    .then(|| ConfiguredCandle {
                        open_time_ms,
                        close_time_ms: open_time_ms + DAILY_MS,
                        open: source_decimal(row, 1),
                        high: source_decimal(row, 2),
                        low: source_decimal(row, 3),
                        close: source_decimal(row, 4),
                        volume: source_decimal(row, 5),
                    })
            })
            .collect::<Vec<_>>();
        assert_eq!(candles.len(), 2_207, "{symbol} source interval length");
        assert!(candles
            .windows(2)
            .all(|pair| { pair[1].open_time_ms == pair[0].open_time_ms + DAILY_MS }));
        market.insert(*symbol, "1d", candles.clone());
        candles_by_symbol.insert((*symbol).to_owned(), candles);
    }

    let configs = CONFIGS
        .iter()
        .map(|(id, json)| {
            let config: StrategyConfiguration =
                serde_json::from_str(json).expect("canonical config parses");
            assert_eq!(config.candidate_id, *id);
            (*id, config)
        })
        .collect::<BTreeMap<_, _>>();

    // Source state bits use the exact frozen NumPy operations. At each
    // next-open boundary, Strategy sees only the prior completed daily candle.
    let mut actual_events =
        BTreeMap::<(String, String), Vec<(u64, u64, u64, f64, f64, u32, f64)>>::new();
    let mut open_positions =
        BTreeMap::<(String, String), (CandidatePositionSnapshot, usize)>::new();
    for (candidate_id, config) in &configs {
        let warmup = config.market.minimum_warmup_bars as usize;
        for symbol in &config.market.symbols {
            let short_symbol = symbol.strip_suffix("USDT").unwrap();
            let bits = fixture["candidate_signal_bits"][candidate_id][short_symbol]
                .as_str()
                .unwrap()
                .bytes()
                .map(|bit| match bit {
                    b'0' => false,
                    b'1' => true,
                    _ => panic!("source signal bits must be binary"),
                })
                .collect::<Vec<_>>();
            let candles = &candles_by_symbol[symbol];
            assert_eq!(bits.len(), candles.len());
            let position_key = ((*candidate_id).to_owned(), symbol.clone());
            let mut events = Vec::new();

            // RisingEdge evaluates both current and prior component state, so
            // one extra close beyond the nominal component warmup is required.
            for boundary_index in warmup + 1..candles.len() {
                let decision_ms = candles[boundary_index].open_time_ms;
                let active = bits[boundary_index - 1];
                let prior_active = boundary_index >= 2 && bits[boundary_index - 2];
                let source_state_edge = active && !prior_active;
                let evaluator_edge = if *candidate_id == "DAY009" {
                    let trigger_bits = fixture["candidate_trigger_bits"][candidate_id]
                        [short_symbol]
                        .as_str()
                        .unwrap()
                        .bytes()
                        .map(|bit| match bit {
                            b'0' => false,
                            b'1' => true,
                            _ => panic!("source trigger bits must be binary"),
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(trigger_bits.len(), candles.len());
                    trigger_bits[boundary_index - 1]
                        && !(boundary_index >= 2 && trigger_bits[boundary_index - 2])
                } else {
                    source_state_edge
                };
                let evaluation = evaluate_candidate_entry(config, symbol, &market, decision_ms)
                    .unwrap_or_else(|error| {
                        panic!("{candidate_id}/{symbol} at {decision_ms}: {error:?}")
                    });
                assert_eq!(evaluation.evaluated_at_ms, decision_ms);
                assert_eq!(evaluation.signal_close_time_ms, decision_ms);
                assert_eq!(
                    evaluation.entry_conditions_met, evaluator_edge,
                    "{candidate_id}/{symbol} evaluator trigger edge at {decision_ms}"
                );
                assert_eq!(
                    evaluation.eligible, evaluator_edge,
                    "{candidate_id}/{symbol} evaluator eligibility at {decision_ms}"
                );

                if let Some((mut position, entry_index)) = open_positions.remove(&position_key) {
                    position.held_bars = (boundary_index - entry_index) as u32;
                    let exit = evaluate_candidate_exit(config, &market, &position, decision_ms)
                        .unwrap_or_else(|error| {
                            panic!("{candidate_id}/{symbol} exit at {decision_ms}: {error:?}")
                        });
                    if let Some(exit) = exit {
                        assert_eq!(exit.component, ExitComponent::SignalInvalidation);
                        assert_eq!(exit.timestamp_ms, decision_ms);
                        assert!(
                            !active,
                            "{candidate_id}/{symbol} evaluator invalidated while pinned source remained active at {decision_ms}"
                        );
                        let entry = &candles[entry_index];
                        let exit_candle = &candles[boundary_index];
                        let net =
                            exit_candle.open * (1.0 - 0.0015) / (entry.open * (1.0 + 0.0015)) - 1.0;
                        events.push((
                            decision_ms,
                            entry.open_time_ms,
                            exit_candle.open_time_ms,
                            entry.open,
                            exit_candle.open,
                            position.held_bars,
                            net,
                        ));
                    } else {
                        assert!(
                            active,
                            "{candidate_id}/{symbol} remains open only while source signal is active"
                        );
                        open_positions.insert(position_key.clone(), (position, entry_index));
                    }
                }

                if !open_positions.contains_key(&position_key)
                    && active
                    && decision_ms >= PAPER_START_MS
                {
                    assert!(
                        evaluation.eligible,
                        "{candidate_id}/{symbol} source entry must be evaluator-eligible"
                    );
                    assert!(
                        evaluation.eligible,
                        "{candidate_id}/{symbol} source activation while flat must have an evaluator trigger at {decision_ms}"
                    );
                    open_positions.insert(
                        position_key.clone(),
                        (
                            CandidatePositionSnapshot {
                                identity: evaluation.identity,
                                symbol: symbol.clone(),
                                direction: TradeDirection::Long,
                                entry_price: candles[boundary_index].open,
                                entry_time_ms: decision_ms,
                                entry_atr: None,
                                held_bars: 0,
                            },
                            boundary_index,
                        ),
                    );
                }
            }
            actual_events.insert(position_key, events);
        }
    }

    let source_events = fixture["expected_completed_events"].as_array().unwrap();
    for (candidate_id, config) in &configs {
        for symbol in &config.market.symbols {
            let expected = source_events
                .iter()
                .filter(|event| {
                    event["candidate_id"] == *candidate_id && event["symbol"] == *symbol
                })
                .collect::<Vec<_>>();
            let actual = &actual_events[&((*candidate_id).to_owned(), symbol.clone())];
            assert_eq!(
                actual.len(),
                expected.len(),
                "{candidate_id}/{symbol} event count"
            );
            for (actual, source) in actual.iter().zip(expected) {
                let source_entry_ms = source["entry_ms"].as_str().unwrap().parse::<u64>().unwrap();
                let source_exit_ms = source["exit_ms"].as_str().unwrap().parse::<u64>().unwrap();
                assert_eq!(
                    source["decision_ms"]
                        .as_str()
                        .unwrap()
                        .parse::<u64>()
                        .unwrap(),
                    source_entry_ms
                );
                assert_eq!(actual.0, source_exit_ms, "evaluator exit-decision boundary");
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
    }

    let expected_unresolved = fixture["expected_unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            configs
                .get(row["candidate_id"].as_str().unwrap())
                .is_some_and(|config| {
                    config
                        .market
                        .symbols
                        .iter()
                        .any(|symbol| symbol == row["symbol"].as_str().unwrap())
                })
        })
        .collect::<Vec<_>>();
    assert_eq!(open_positions.len(), expected_unresolved.len());
    for ((candidate_id, symbol), (_, entry_index)) in &open_positions {
        assert!(expected_unresolved.iter().any(|unresolved| {
            unresolved["candidate_id"] == *candidate_id
                && unresolved["symbol"] == *symbol
                && unresolved["entry_ms"].as_u64()
                    == Some(candles_by_symbol[symbol][*entry_index].open_time_ms)
        }));
    }
}
