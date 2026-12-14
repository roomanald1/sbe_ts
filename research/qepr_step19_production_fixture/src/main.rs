use insights::market_structure::{Candle, Config, ContinuationResult, MarketStructureModel, ReversalResult};
use insights::signals::SignalEngine;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

// Deterministic raw-trade input. This intentionally omits producer-issued source
// identities: a synthetic fixture can test ingestion semantics, not native lineage.
#[derive(Clone, Copy, Debug)]
struct Bar {
    open_time_ms: u64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
    signed_volume: f64,
}

fn fixture_bars(count: usize, start_ms: u64) -> Vec<Bar> {
    let mut previous_close = 100_000_i64;
    (0..count)
        .map(|i| {
            // A fixed, repeated swing path exercises reversals without RNG state.
            let swing = [0_i64, 8, 16, 24, 16, 8, 0, -8, -16, -24, -16, -8][i % 12];
            let center = 100_000_i64 + (i as i64 * 3) + swing * 100;
            let close = center + ((i % 3) as i64 - 1) * 20;
            let open = previous_close;
            let high = open.max(close) + 60 + (i % 5) as i64 * 10;
            let low = open.min(close) - 50 - (i % 7) as i64 * 10;
            previous_close = close;
            let quantities = [1.0, 2.0, 1.5, 2.5];
            let sides = [true, i % 2 == 0, i % 2 != 0, close >= open];
            let signed_volume = quantities
                .iter()
                .zip(sides)
                .map(|(q, buy)| if buy { *q } else { -*q })
                .sum();
            Bar {
                open_time_ms: start_ms + i as u64 * 60_000,
                open: open as f64,
                high: high as f64,
                low: low as f64,
                close: close as f64,
                volume: quantities.iter().sum(),
                signed_volume,
            }
        })
        .collect()
}

fn trade_rows(bars: &[Bar]) -> Vec<(u64, f64, f64, bool, String)> {
    let mut rows = Vec::with_capacity(bars.len() * 4);
    for (i, bar) in bars.iter().enumerate() {
        let high_first = i % 2 == 0;
        let (middle_a, middle_b) = if high_first {
            (bar.high, bar.low)
        } else {
            (bar.low, bar.high)
        };
        let prices = [bar.open, middle_a, middle_b, bar.close];
        let quantities = [1.0, 2.0, 1.5, 2.5];
        let sides = [true, i % 2 == 0, i % 2 != 0, bar.close >= bar.open];
        for j in 0..4 {
            rows.push((
                bar.open_time_ms + [1_000, 15_000, 30_000, 45_000][j],
                prices[j],
                quantities[j],
                sides[j],
                format!("qepr-fixture-{i:04}-{j}"),
            ));
        }
    }
    rows
}

fn reversal_name(result: ReversalResult) -> &'static str {
    match result {
        ReversalResult::Unavailable(_) => "unavailable",
        ReversalResult::NoMatch => "no_match",
        ReversalResult::Match => "match",
    }
}

fn continuation_name(result: ContinuationResult) -> &'static str {
    match result {
        ContinuationResult::Unavailable(_) => "unavailable",
        ContinuationResult::NoMatch => "no_match",
        ContinuationResult::Match => "match",
    }
}

fn main() {
    // Aligned to the UTC minute boundary used by the production bar builder.
    let bars = fixture_bars(360, 1_699_999_980_000);
    let ticks = trade_rows(&bars);
    let fixture_bytes = serde_json::to_vec(&ticks).expect("canonical fixture serialization");
    let fixture_sha = format!("{:x}", Sha256::digest(&fixture_bytes));

    let mut production = SignalEngine::default();
    let mut ohlcv_adapter = MarketStructureModel::new(Config::default());
    let mut comparisons = 0_usize;
    let mut reversal_matches = 0_usize;
    let mut continuation_matches = 0_usize;
    let mut max_observed = 0_u64;
    let mut bar_index = 0_usize;

    for (timestamp, price, size, is_buy, trade_id) in ticks {
        let current_bucket = timestamp / 60_000 * 60_000;
        production.on_trade(timestamp, price, size, is_buy, Some(&trade_id));

        // The first tick of bar N closes bar N-1 in SignalEngine. Feed the
        // corresponding deterministic OHLCV aggregate to the reference adapter.
        if current_bucket > bars[bar_index].open_time_ms {
            let completed = bars[bar_index];
            let candle = Candle {
                open_time_ms: completed.open_time_ms,
                close_time_ms: completed.open_time_ms + 59_999,
                open: completed.open,
                high: completed.high,
                low: completed.low,
                close: completed.close,
                volume: completed.volume,
                signed_flow: Some(completed.signed_volume / completed.volume),
                closed: true,
            };
            ohlcv_adapter.update(candle);
            let expected = ohlcv_adapter.snapshot_at(timestamp);
            let actual = production
                .snapshot("BTC-USDT", timestamp)
                .expect("production snapshot after first input trade");

            let adapter_detector_ids = expected
                .candle_reversals
                .iter()
                .map(|assessment| assessment.detector_id)
                .collect::<BTreeSet<_>>();
            let shared_projections = actual
                .candle_reversals
                .iter()
                .filter(|assessment| adapter_detector_ids.contains(assessment.detector_id.as_str()))
                .collect::<Vec<_>>();
            assert_eq!(shared_projections.len(), expected.candle_reversals.len());
            for (projected, raw) in shared_projections.iter().zip(&expected.candle_reversals) {
                assert_eq!(projected.detector_id, raw.detector_id);
                assert_eq!(projected.result, reversal_name(raw.result));
                assert_eq!(projected.direction.as_deref(), raw.direction.map(|v| match v {
                    insights::market_structure::ReversalDirection::Bullish => "bullish",
                    insights::market_structure::ReversalDirection::Bearish => "bearish",
                }));
                assert_eq!(projected.observed_at_ms, expected.status.last_closed_at_ms);
                assert!(projected.observed_at_ms.is_none_or(|t| t <= timestamp));
                reversal_matches += usize::from(projected.result == "match");
            }
            let adapter_continuation_ids = expected
                .continuations
                .iter()
                .map(|assessment| assessment.detector_id)
                .collect::<BTreeSet<_>>();
            let shared_continuations = actual
                .continuations
                .iter()
                .filter(|assessment| adapter_continuation_ids.contains(assessment.detector_id.as_str()))
                .collect::<Vec<_>>();
            assert_eq!(shared_continuations.len(), expected.continuations.len());
            for (projected, raw) in shared_continuations.iter().zip(&expected.continuations) {
                assert_eq!(projected.detector_id, raw.detector_id);
                assert_eq!(projected.result, continuation_name(raw.result));
                assert_eq!(projected.direction.as_deref(), raw.direction.map(|v| match v {
                    insights::market_structure::ContinuationDirection::Bullish => "bullish",
                    insights::market_structure::ContinuationDirection::Bearish => "bearish",
                }));
                assert_eq!(projected.observed_at_ms, expected.status.last_closed_at_ms);
                assert!(projected.observed_at_ms.is_none_or(|t| t <= timestamp));
                continuation_matches += usize::from(projected.result == "match");
            }
            comparisons += 1;
            max_observed = max_observed.max(timestamp);
            bar_index += 1;
        }
    }

    assert_eq!(comparisons, bars.len() - 1);
    let report = json!({
        "schema": "qepr.step19.production-fixture.v1",
        "evidence_class": "E0_deterministic_production-input_fixture",
        "fixture_sha256": fixture_sha,
        "source_boundary": "insights::signals::SignalEngine::on_trade",
        "reference_boundary": "MarketStructureModel::update with fixture-derived closed OHLCV candles",
        "production_equivalence_scope": "trade-to-closed-candle ingestion and projected detector result/direction/availability on identical synthetic inputs",
        "historical_replay_equivalence": "not tested; aggregate historical OHLCV cannot establish producer lineage or historical production-input identity",
        "producer_identity": "unassociated; fixture trade IDs are synthetic",
        "closed_bar_comparisons": comparisons,
        "reversal_matches_observed": reversal_matches,
        "continuation_matches_observed": continuation_matches,
        "availability_never_after_decision": true,
        "last_decision_timestamp_ms": max_observed
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
