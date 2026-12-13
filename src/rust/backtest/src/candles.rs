use anyhow::{ensure, Context, Result};
use insights::market_structure::Candle;
use std::path::Path;

pub const BASE_MS: u64 = 900_000;

pub const TIMEFRAMES: [(&str, u64); 7] = [
    ("15m", 900_000),
    ("30m", 1_800_000),
    ("1h", 3_600_000),
    ("2h", 7_200_000),
    ("4h", 14_400_000),
    ("12h", 43_200_000),
    ("1d", 86_400_000),
];

pub fn load(path: &Path) -> Result<Vec<Candle>> {
    let mut reader = csv::Reader::from_path(path)?;
    let headers = reader.headers()?.clone();

    let legacy = [
        "open_time_ms", "open", "high",
        "low", "close", "volume"
    ];

    let enriched = [
        "open_time_ms", "open", "high",
        "low", "close", "volume",
        "taker_buy_volume", "signed_flow"
    ];

    let has_flow = headers.iter().eq(enriched);

    ensure!(
        has_flow || headers.iter().eq(legacy),
        "Unsupported CSV schema"
    );

    let expected_columns = if has_flow { 8 } else { 6 };

    let mut candles: Vec<Candle> = Vec::new();

    for (index, record) in reader.records().enumerate() {
        let row = record?;
        let line = index + 2;

        ensure!(
            row.len() == expected_columns,
            "Invalid CSV row {line}"
        );

        let timestamp: u64 = row[0].parse()
            .with_context(|| format!("Timestamp at row {line}"))?;

        let mut values = [0.0_f64; 5];

        for i in 0..5 {
            values[i] = row[i + 1].parse()
                .with_context(|| format!("Value at row {line}"))?;
        }

        let [open, high, low, close, volume] = values;

        ensure!(
            values.iter().all(|v| v.is_finite()),
            "Non-finite value at row {line}"
        );

        ensure!(
            low > 0.0
                && high >= open.max(close)
                && low <= open.min(close)
                && high >= low
                && volume >= 0.0,
            "Invalid OHLCV at row {line}"
        );

        ensure!(
            timestamp % BASE_MS == 0,
            "Misaligned timestamp at row {line}"
        );

        if let Some(previous) = candles.last() {
            ensure!(
                timestamp > previous.open_time_ms,
                "Duplicate or out-of-order candle at row {line}"
            );
        }

        let signed_flow = if has_flow {
            let buy: f64 = row[6].parse()
                .with_context(|| format!("Taker volume at row {line}"))?;

            ensure!(
                buy.is_finite() && buy >= 0.0 && buy <= volume,
                "Invalid taker volume at row {line}"
            );

            if volume == 0.0 {
                ensure!(
                    row[7].is_empty(),
                    "Unexpected flow on zero-volume row {line}"
                );
                None
            } else {
                let flow: f64 = row[7].parse()
                    .with_context(|| format!("Signed flow at row {line}"))?;

                let calculated = (2.0 * buy - volume) / volume;

                ensure!(
                    flow.is_finite()
                        && (-1.0..=1.0).contains(&flow)
                        && (flow - calculated).abs() <= 1e-10,
                    "Invalid signed flow at row {line}"
                );

                Some(flow)
            }
        } else {
            None
        };

        candles.push(Candle {
            open_time_ms: timestamp,
            close_time_ms: timestamp + BASE_MS - 1,
            open,
            high,
            low,
            close,
            volume,
            signed_flow,
            closed: true,
        });
    }

    ensure!(!candles.is_empty(), "Empty candle dataset");

    Ok(candles)
}

pub fn aggregate(
    source: &[Candle],
    interval: u64,
) -> Result<Vec<Candle>> {
    ensure!(
        interval >= BASE_MS && interval % BASE_MS == 0,
        "Unsupported interval"
    );

    let expected = (interval / BASE_MS) as usize;
    let mut output = Vec::new();

    for group in source.chunk_by(|a, b| {
        a.open_time_ms / interval == b.open_time_ms / interval
    }) {
        let first = group.first().unwrap();
        let last = group.last().unwrap();
        let start = first.open_time_ms / interval * interval;

        // Reject incomplete or misaligned buckets.
        if group.len() != expected
            || first.open_time_ms != start
            || last.close_time_ms != start + interval - 1
        {
            continue;
        }

        // Never aggregate across a missing candle.
        if !group.windows(2).all(|pair| {
            pair[1].open_time_ms - pair[0].open_time_ms == BASE_MS
        }) {
            continue;
        }

        let volume: f64 = group.iter().map(|c| c.volume).sum();

        let signed_volume = group.iter().try_fold(
            0.0_f64,
            |sum, candle| {
                if candle.volume == 0.0 {
                    Some(sum)
                } else {
                    candle.signed_flow
                        .map(|flow| sum + flow * candle.volume)
                }
            },
        );

        let signed_flow = if volume > 0.0 {
            signed_volume.map(|v| (v / volume).clamp(-1.0, 1.0))
        } else {
            None
        };

        output.push(Candle {
            open_time_ms: start,
            close_time_ms: start + interval - 1,
            open: first.open,
            high: group.iter()
                .map(|c| c.high)
                .fold(f64::NEG_INFINITY, f64::max),
            low: group.iter()
                .map(|c| c.low)
                .fold(f64::INFINITY, f64::min),
            close: last.close,
            volume,
            signed_flow,
            closed: true,
        });
    }

    Ok(output)
}

pub fn gap_stats(
    candles: &[Candle],
    interval: u64,
) -> (usize, u64) {
    let mut gaps = 0;
    let mut missing = 0;

    for pair in candles.windows(2) {
        let difference =
            pair[1].open_time_ms - pair[0].open_time_ms;

        if difference > interval {
            gaps += 1;
            missing += difference / interval - 1;
        }
    }

    (gaps, missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candle(index: u64) -> Candle {
        Candle {
            open_time_ms: index * BASE_MS,
            close_time_ms: (index + 1) * BASE_MS - 1,
            open: 100.0 + index as f64,
            high: 102.0 + index as f64,
            low: 99.0 + index as f64,
            close: 101.0 + index as f64,
            volume: 10.0,
            signed_flow: None,
            closed: true,
        }
    }

    #[test]
    fn aggregates_complete_hour() {
        let source: Vec<_> = (0..4).map(candle).collect();
        let result = aggregate(&source, 3_600_000).unwrap();

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].open, 100.0);
        assert_eq!(result[0].high, 105.0);
        assert_eq!(result[0].low, 99.0);
        assert_eq!(result[0].close, 104.0);
        assert_eq!(result[0].volume, 40.0);
        assert_eq!(result[0].close_time_ms, 3_599_999);
    }

    #[test]
    fn rejects_incomplete_hour() {
        let source = vec![candle(0), candle(1), candle(3)];
        let result = aggregate(&source, 3_600_000).unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn rejects_partial_boundary() {
        let source: Vec<_> = (1..8).map(candle).collect();
        let result = aggregate(&source, 3_600_000).unwrap();

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].open_time_ms, 3_600_000);
    }

    #[test]
    fn detects_missing_candles() {
        let source = vec![candle(0), candle(3), candle(4)];
        assert_eq!(gap_stats(&source, BASE_MS), (1, 2));
    }

    #[test]
    fn aggregates_volume_weighted_flow() {
        let mut a = candle(0);
        let mut b = candle(1);

        a.volume = 10.0;
        a.signed_flow = Some(0.8);

        b.volume = 30.0;
        b.signed_flow = Some(-0.4);

        let result = aggregate(&[a, b], 2 * BASE_MS).unwrap();

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].volume, 40.0);
        assert!((result[0].signed_flow.unwrap() + 0.1).abs() < 1e-12);
    }

    #[test]
    fn missing_positive_volume_flow_is_unavailable() {
        let mut a = candle(0);
        let b = candle(1);

        a.signed_flow = Some(0.5);

        let result = aggregate(&[a, b], 2 * BASE_MS).unwrap();

        assert_eq!(result[0].signed_flow, None);
    }

    #[test]
    fn zero_volume_does_not_poison_flow() {
        let mut a = candle(0);
        let mut b = candle(1);

        a.signed_flow = Some(0.5);
        b.volume = 0.0;
        b.signed_flow = None;

        let result = aggregate(&[a, b], 2 * BASE_MS).unwrap();

        assert_eq!(result[0].signed_flow, Some(0.5));
    }

    #[test]
    fn zero_total_volume_has_no_flow() {
        let mut a = candle(0);
        let mut b = candle(1);

        a.volume = 0.0;
        b.volume = 0.0;

        let result = aggregate(&[a, b], 2 * BASE_MS).unwrap();

        assert_eq!(result[0].signed_flow, None);
    }

    #[test]
    fn base_timeframe_preserves_flow() {
        let mut a = candle(0);
        a.signed_flow = Some(-0.35);

        let result = aggregate(&[a], BASE_MS).unwrap();

        assert_eq!(result.len(), 1);
        assert!((result[0].signed_flow.unwrap() + 0.35).abs() < 1e-12);
    }
}
