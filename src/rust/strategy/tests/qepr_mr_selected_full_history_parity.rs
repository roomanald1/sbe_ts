use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
};

use serde_json::Value;
use sha2::{Digest, Sha256};
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ComponentParameter, ConfiguredCandle,
    ExitComponent, StrategyConfiguration, TradeDirection, evaluate_candidate_entry,
    evaluate_candidate_exit,
};

const BAR_MS: u64 = 900_000;
const MAX_EVALUATION_CONTEXT_BARS: usize = 202;
const SOURCE: &str = include_str!("fixtures/qepr_v1/mr_selected_full_history.json");
const CANDIDATES: &[(&str, &str)] = &[
    (
        "MR001",
        include_str!("fixtures/qepr_v1/configurations/mr001.json"),
    ),
    (
        "MR003",
        include_str!("fixtures/qepr_v1/configurations/mr003.json"),
    ),
    (
        "MR004",
        include_str!("fixtures/qepr_v1/configurations/mr004.json"),
    ),
    (
        "MR010",
        include_str!("fixtures/qepr_v1/configurations/mr010.json"),
    ),
    (
        "MR011",
        include_str!("fixtures/qepr_v1/configurations/mr011.json"),
    ),
    (
        "MR012",
        include_str!("fixtures/qepr_v1/configurations/mr012.json"),
    ),
    (
        "MR021",
        include_str!("fixtures/qepr_v1/configurations/mr021.json"),
    ),
    (
        "MR026",
        include_str!("fixtures/qepr_v1/configurations/mr026.json"),
    ),
];

#[derive(Clone, Copy)]
struct RawBar {
    time_ms: u64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

fn source_root() -> String {
    env::var("QEPR_MARKET_DATA").unwrap_or_else(|_| "/home/ronnie/qepr/market_data".to_owned())
}

fn read_raw(symbol: &str, root: &Path, expected_hash: &str) -> Vec<RawBar> {
    let path = root.join(symbol).join("candles_15m.csv");
    let bytes = fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "cannot read authoritative QEPR input {} (set QEPR_MARKET_DATA): {error}",
            path.display()
        )
    });
    let actual_hash = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(
        actual_hash,
        expected_hash,
        "{} source identity",
        path.display()
    );
    let text = std::str::from_utf8(&bytes).expect("source CSV is UTF-8");
    let mut lines = text.lines();
    assert!(
        lines
            .next()
            .is_some_and(|header| header.starts_with("open_time_ms,"))
    );
    let mut rows = Vec::new();
    for (row_index, line) in lines.enumerate() {
        let fields = line.split(',').take(6).collect::<Vec<_>>();
        assert_eq!(
            fields.len(),
            6,
            "{symbol} source row {} fields",
            row_index + 2
        );
        let parse = |index: usize| {
            fields[index].parse::<f64>().unwrap_or_else(|error| {
                panic!("{symbol} row {} field {index}: {error}", row_index + 2)
            })
        };
        let time = parse(0);
        assert!(time.is_finite() && time >= 0.0 && time.fract() == 0.0);
        rows.push(RawBar {
            time_ms: time as u64,
            open: parse(1),
            high: parse(2),
            low: parse(3),
            close: parse(4),
            volume: parse(5),
        });
    }
    assert!(
        rows.windows(2)
            .all(|pair| pair[0].time_ms < pair[1].time_ms)
    );
    rows
}

/// Reproduce multitimeframe_research.aggregate: group by UTC bucket, keep
/// complete aligned buckets only, and aggregate OHLCV without interpolation.
fn aggregate(raw: &[RawBar], bars_per_candle: u64) -> Vec<ConfiguredCandle> {
    let span = BAR_MS * bars_per_candle;
    let mut output = Vec::new();
    let mut start = 0;
    while start < raw.len() {
        let bucket = raw[start].time_ms / span;
        let mut end = start + 1;
        while end < raw.len() && raw[end].time_ms / span == bucket {
            end += 1;
        }
        let count = end - start;
        let first = raw[start];
        let last = raw[end - 1];
        if count as u64 == bars_per_candle
            && first.time_ms % span == 0
            && last.time_ms - first.time_ms == (bars_per_candle - 1) * BAR_MS
        {
            output.push(ConfiguredCandle {
                open_time_ms: first.time_ms,
                close_time_ms: first.time_ms + span,
                open: first.open,
                high: raw[start..end]
                    .iter()
                    .map(|bar| bar.high)
                    .fold(f64::NEG_INFINITY, f64::max),
                low: raw[start..end]
                    .iter()
                    .map(|bar| bar.low)
                    .fold(f64::INFINITY, f64::min),
                close: last.close,
                volume: raw[start..end].iter().map(|bar| bar.volume).sum(),
            });
        }
        start = end;
    }
    output
}

fn bounded_market(full: &CandidateMarketData, as_of_ms: u64) -> CandidateMarketData {
    let mut bounded = CandidateMarketData::default();
    for (key, candles) in &full.series {
        let end = candles.partition_point(|candle| candle.close_time_ms <= as_of_ms);
        let start = end.saturating_sub(MAX_EVALUATION_CONTEXT_BARS);
        bounded.insert(
            key.symbol.clone(),
            key.timeframe.clone(),
            candles[start..end].to_vec(),
        );
    }
    bounded
}

fn bit(bits: &str, index: usize) -> bool {
    match bits.as_bytes()[index] {
        b'0' => false,
        b'1' => true,
        other => panic!("unexpected source bit byte {other}"),
    }
}

fn year(time_ms: u64) -> i32 {
    let days = (time_ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut y = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        y += 1;
    }
    y as i32
}

fn timeframe_minutes(timeframe: &str) -> u64 {
    match timeframe {
        "1h" => 60,
        "2h" => 120,
        "4h" => 240,
        "12h" => 720,
        "1d" => 1_440,
        other => panic!("unexpected MR source timeframe {other}"),
    }
}

fn fixed_horizon(config: &StrategyConfiguration) -> u32 {
    match config.exits.ordered_rules[0].parameters.get("bars") {
        Some(ComponentParameter::Integer(bars)) => *bars as u32,
        other => panic!("fixed-horizon config parameter is not integer bars: {other:?}"),
    }
}

fn close(actual: f64, expected: f64, context: &str) {
    assert!(
        (actual - expected).abs() <= 1.0e-10 * expected.abs().max(1.0),
        "{context}: actual={actual:.16} expected={expected:.16}"
    );
}

#[test]
fn selected_mr_candidates_match_full_source_states_and_fixed_horizon_events() {
    let fixture: Value = serde_json::from_str(SOURCE).expect("MR parity fixture JSON");
    let input_hashes = fixture["source_15m_input_sha256"].as_object().unwrap();
    let root = Path::new(&source_root()).to_path_buf();
    let mut raw = BTreeMap::<String, Vec<RawBar>>::new();
    for (symbol, hash) in input_hashes {
        raw.insert(
            symbol.clone(),
            read_raw(symbol, &root, hash.as_str().unwrap()),
        );
    }

    let configs = CANDIDATES
        .iter()
        .map(|(id, json)| {
            let config: StrategyConfiguration =
                serde_json::from_str(json).expect("canonical MR config parses");
            assert_eq!(config.candidate_id, *id);
            (*id, config)
        })
        .collect::<BTreeMap<_, _>>();
    let mut markets = BTreeMap::<String, CandidateMarketData>::new();
    let mut series = BTreeMap::<(String, String), Vec<ConfiguredCandle>>::new();
    let mut timeframe_bars = BTreeMap::<String, u64>::new();
    for config in configs.values() {
        let timeframe = config.market.signal_timeframe.clone();
        let bars_per_candle = match timeframe.as_str() {
            "1h" => 4,
            "2h" => 8,
            "4h" => 16,
            "12h" => 48,
            "1d" => 96,
            other => panic!("unexpected MR source timeframe {other}"),
        };
        timeframe_bars.insert(timeframe, bars_per_candle);
    }
    for (timeframe, bars_per_candle) in &timeframe_bars {
        let mut market = CandidateMarketData::default();
        for (symbol, bars) in &raw {
            let candles = aggregate(bars, *bars_per_candle);
            assert!(!candles.is_empty(), "{symbol}/{timeframe} aggregate exists");
            market.insert(symbol.clone(), timeframe.clone(), candles.clone());
            series.insert((symbol.clone(), timeframe.clone()), candles);
        }
        markets.insert(timeframe.clone(), market);
    }

    for (candidate_id, config) in &configs {
        let expected = &fixture["candidates"][candidate_id];
        let source_events = fixture["expected_events"][candidate_id].as_array().unwrap();
        let timeframe = &config.market.signal_timeframe;
        let symbol = &config.market.symbols[0];
        let candles = &series[&(symbol.clone(), timeframe.clone())];
        assert_eq!(candles.len(), expected["bars"].as_u64().unwrap() as usize);
        assert_eq!(
            candles.first().unwrap().open_time_ms,
            expected["source_first_open_ms"].as_u64().unwrap()
        );
        assert_eq!(
            candles.last().unwrap().open_time_ms,
            expected["source_last_open_ms"].as_u64().unwrap()
        );
        assert_eq!(expected["symbol"].as_str().unwrap(), symbol);
        assert_eq!(
            expected["timeframe_minutes"].as_u64().unwrap(),
            timeframe_minutes(timeframe)
        );
        let market = &markets[timeframe];
        let gate_bits = expected["gate_bits"].as_str().unwrap();
        let entry_bits = expected["entry_eval_bits"].as_str().unwrap();
        let eligible_bits = expected["eligible_bits"].as_str().unwrap();
        let rank_coverage_bits = expected.get("rank_coverage_bits").and_then(Value::as_str);
        if let Some(rank_coverage_bits) = rank_coverage_bits {
            assert_eq!(rank_coverage_bits.len(), candles.len());
            assert_eq!(
                rank_coverage_bits
                    .bytes()
                    .filter(|bit| *bit == b'1')
                    .count(),
                13_599
            );
        }
        assert_eq!(gate_bits.len(), candles.len());
        assert_eq!(entry_bits.len(), candles.len());
        assert_eq!(eligible_bits.len(), candles.len());

        let mut evaluations = Vec::with_capacity(candles.len());
        for index in config.market.minimum_warmup_bars as usize - 1..candles.len() {
            let candle = &candles[index];
            let bounded = bounded_market(market, candle.close_time_ms);
            let evaluation =
                evaluate_candidate_entry(config, symbol, &bounded, candle.close_time_ms)
                    .unwrap_or_else(|error| {
                        panic!(
                            "{candidate_id}/{symbol} at {}: {error:?}",
                            candle.close_time_ms
                        )
                    });
            assert_eq!(
                evaluation.evaluated_at_ms, candle.close_time_ms,
                "{candidate_id}/{symbol} evaluation boundary"
            );
            assert_eq!(
                evaluation.signal_close_time_ms, candle.close_time_ms,
                "{candidate_id}/{symbol} completed-candle boundary"
            );
            assert_eq!(
                evaluation.entry_conditions_met,
                bit(entry_bits, index),
                "{candidate_id}/{symbol} entry state at {}",
                candle.close_time_ms
            );
            assert_eq!(
                evaluation.eligible,
                bit(eligible_bits, index),
                "{candidate_id}/{symbol} source admission at {}",
                candle.close_time_ms
            );
            if config.regime.is_some() {
                assert_eq!(
                    evaluation.regime_conditions_met,
                    bit(gate_bits, index),
                    "{candidate_id}/{symbol} source regime at {}",
                    candle.close_time_ms
                );
            }
            evaluations.push((index, evaluation));
        }

        let horizon = fixed_horizon(config) as usize;
        let mut segment = 0_u32;
        let mut segments = Vec::with_capacity(candles.len());
        for index in 0..candles.len() {
            if index > 0 && candles[index - 1].close_time_ms != candles[index].open_time_ms {
                segment += 1;
            }
            segments.push(segment);
        }
        let mut computed_valid_events = BTreeSet::new();
        for signal_index in 0..candles.len().saturating_sub(horizon + 1) {
            if !bit(eligible_bits, signal_index) {
                continue;
            }
            let entry_index = signal_index + 1;
            let exit_index = entry_index + horizon;
            if segments[signal_index] == segments[exit_index]
                && year(candles[entry_index].open_time_ms) == year(candles[exit_index].open_time_ms)
            {
                computed_valid_events.insert((entry_index, exit_index));
            }
        }
        assert_eq!(
            source_events.len(),
            fixture["source_counts"][candidate_id]["events_valid"]
                .as_u64()
                .unwrap() as usize,
            "{candidate_id} frozen source event count"
        );
        let mut event_lookup = BTreeMap::<u64, usize>::new();
        for (index, candle) in candles.iter().enumerate() {
            event_lookup.insert(candle.open_time_ms, index);
        }
        let fixture_event_indices = source_events
            .iter()
            .map(|event| {
                (
                    event_lookup[&event["entry_ms"].as_u64().unwrap()],
                    event_lookup[&event["exit_ms"].as_u64().unwrap()],
                )
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            fixture_event_indices, computed_valid_events,
            "{candidate_id} source bits to valid fixed-horizon opportunities"
        );
        for event in source_events {
            let entry_ms = event["entry_ms"].as_u64().unwrap();
            let exit_ms = event["exit_ms"].as_u64().unwrap();
            assert_eq!(event["decision_ms"].as_u64().unwrap(), entry_ms);
            let entry_index = event_lookup[&entry_ms];
            let exit_index = event_lookup[&exit_ms];
            assert!(
                entry_index > 0,
                "{candidate_id} source event has prior decision candle"
            );
            assert_eq!(exit_index - entry_index, fixed_horizon(config) as usize);
            assert!(
                bit(eligible_bits, entry_index - 1),
                "{candidate_id} source admission at entry"
            );
            let identity = evaluations
                .iter()
                .find(|(index, _)| *index == entry_index - 1)
                .map(|(_, evaluation)| evaluation.identity.clone())
                .unwrap_or_else(|| {
                    panic!("{candidate_id} source event has no same-boundary evaluator result")
                });
            let position = CandidatePositionSnapshot {
                identity,
                symbol: symbol.clone(),
                direction: config.market.direction,
                entry_price: candles[entry_index].open,
                entry_time_ms: entry_ms,
                entry_atr: None,
                held_bars: fixed_horizon(config),
            };
            let exit_market = bounded_market(market, candles[exit_index].open_time_ms);
            let exit = evaluate_candidate_exit(
                config,
                &exit_market,
                &position,
                candles[exit_index].open_time_ms,
            )
            .unwrap_or_else(|error| panic!("{candidate_id} exit at {exit_ms}: {error:?}"))
            .unwrap_or_else(|| panic!("{candidate_id} missing fixed-horizon exit at {exit_ms}"));
            assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
            assert_eq!(exit.timestamp_ms, exit_ms);

            close(
                candles[entry_index].open,
                event["entry_open"].as_f64().unwrap(),
                "source next-open entry",
            );
            close(
                candles[exit_index].open,
                event["exit_open"].as_f64().unwrap(),
                "source next-open exit",
            );
            let side = config.market.direction;
            let signed_move = match side {
                TradeDirection::Long => candles[exit_index].open / candles[entry_index].open - 1.0,
                TradeDirection::Short => 1.0 - candles[exit_index].open / candles[entry_index].open,
            };
            let timeframe_minutes = event["tf_minutes"].as_u64().unwrap();
            let hold = event["hold_bars"].as_u64().unwrap() as f64;
            let funding = if side == TradeDirection::Short {
                0.0005 * hold * (timeframe_minutes as f64 / 15.0) / 96.0
            } else {
                0.0
            };
            let net = signed_move - 0.0022 - funding;
            close(
                net,
                event["base_net_return"].as_f64().unwrap(),
                "source fixed-horizon net-return convention",
            );
        }

        let counts = &fixture["source_counts"][candidate_id];
        assert_eq!(counts["events_valid"], source_events.len());
        assert_eq!(counts["ledger_exact_rows"], counts["ledger_rows"]);
        assert_eq!(counts["ledger_only_rows"], 0);
    }
}
