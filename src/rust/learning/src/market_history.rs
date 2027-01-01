//! Bounded, process-local retrieval of OKX historical candles for Learning.
//!
//! Candles are market-price observations, not executable quotes. In particular,
//! a candle whose high and low cross two policy thresholds has ambiguous
//! intrabar ordering and must not be used to claim which threshold executed first.

use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Mutex, OnceLock},
    time::Duration,
};

const CACHE_MAX_CANDLES: usize = 100_000;
const MAX_REQUEST_CANDLES: usize = 100_000;
const PAGE_LIMIT: usize = 300;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

static CACHE: OnceLock<Mutex<CandleCache>> = OnceLock::new();
static REQUEST_SLOTS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Candle {
    pub timestamp_ms: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CandleSeries {
    pub instrument: String,
    pub bar: &'static str,
    pub interval_ms: u64,
    pub requested_start_ms: u64,
    pub requested_end_ms: u64,
    pub candles: Vec<Candle>,
    pub coverage_complete: bool,
    pub missing_intervals: usize,
}

/// Produces a small analytical summary only. The candle rows remain transient;
/// this deliberately does not make OHLC into an executable quote path.
pub(crate) fn summarize(
    series: &CandleSeries,
    entry_price: f64,
    direction: f64,
) -> serde_json::Value {
    let valid_entry = entry_price.is_finite() && entry_price > 0.0;
    let valid_direction = direction.is_finite() && direction != 0.0;
    let analyzed = series
        .candles
        .iter()
        .filter(|candle| {
            candle.timestamp_ms >= series.requested_start_ms
                && candle
                    .timestamp_ms
                    .checked_add(series.interval_ms)
                    .is_some_and(|bar_end| bar_end <= series.requested_end_ms)
        })
        .collect::<Vec<_>>();
    let (mfe, mae) = if valid_entry && valid_direction && !analyzed.is_empty() {
        let favorable = if direction > 0.0 {
            analyzed
                .iter()
                .map(|candle| candle.high)
                .fold(f64::NEG_INFINITY, f64::max)
        } else {
            analyzed
                .iter()
                .map(|candle| candle.low)
                .fold(f64::INFINITY, f64::min)
        };
        let adverse = if direction > 0.0 {
            analyzed
                .iter()
                .map(|candle| candle.low)
                .fold(f64::INFINITY, f64::min)
        } else {
            analyzed
                .iter()
                .map(|candle| candle.high)
                .fold(f64::NEG_INFINITY, f64::max)
        };
        (
            Some((favorable / entry_price - 1.0) * direction.signum() * 100.0),
            Some((adverse / entry_price - 1.0) * direction.signum() * 100.0),
        )
    } else {
        (None, None)
    };
    let favorable_at_ms = if valid_entry && valid_direction {
        analyzed
            .iter()
            .max_by(|left, right| {
                let left_price = if direction > 0.0 {
                    left.high
                } else {
                    -left.low
                };
                let right_price = if direction > 0.0 {
                    right.high
                } else {
                    -right.low
                };
                left_price.total_cmp(&right_price)
            })
            .map(|candle| candle.timestamp_ms)
    } else {
        None
    };
    let adverse_at_ms = if valid_entry && valid_direction {
        analyzed
            .iter()
            .min_by(|left, right| {
                let left_price = if direction > 0.0 {
                    left.low
                } else {
                    -left.high
                };
                let right_price = if direction > 0.0 {
                    right.low
                } else {
                    -right.high
                };
                left_price.total_cmp(&right_price)
            })
            .map(|candle| candle.timestamp_ms)
    } else {
        None
    };
    let first_timestamp_ms = analyzed.first().map(|candle| candle.timestamp_ms);
    let last_timestamp_ms = analyzed.last().map(|candle| candle.timestamp_ms);
    let boundaries_aligned = series.requested_start_ms % series.interval_ms == 0
        && series.requested_end_ms % series.interval_ms == 0;
    json!({
        "schema_version": 1,
        "source": "okx_historical_candles",
        "instrument": series.instrument,
        "bar": series.bar,
        "interval_ms": series.interval_ms,
        "requested_start_ms": series.requested_start_ms,
        "requested_end_ms": series.requested_end_ms,
        "first_timestamp_ms": first_timestamp_ms,
        "last_timestamp_ms": last_timestamp_ms,
        "candle_count": analyzed.len(),
        "coverage_complete": series.coverage_complete,
        "missing_intervals": series.missing_intervals,
        "boundaries_aligned_to_candles": boundaries_aligned,
        "partial_boundary_candles_excluded": !boundaries_aligned,
        "analysis_start_ms": first_timestamp_ms,
        "analysis_end_ms": last_timestamp_ms.and_then(|timestamp| timestamp.checked_add(series.interval_ms)),
        "gross_mfe_percent": mfe,
        "gross_mae_percent": mae,
        "gross_mfe_at_ms": favorable_at_ms,
        "gross_mae_at_ms": adverse_at_ms,
        "uncertainty": {
            "executable_quote_evidence": false,
            "intrabar_ordering_known": false,
            "fee_adjusted_returns_available": false,
            "partial_boundary_candles_may_include_out_of_range_prices": !boundaries_aligned,
            "gross_excursions_are_exact_for_analyzed_interval": !analyzed.is_empty(),
            "requested_interval_boundary_uncertainty": !boundaries_aligned
        }
    })
}

/// Summarizes only complete candles that end at or before the position exit.
/// This is market OHLC evidence and must remain distinct from executable
/// quote-path evidence maintained by AutoTrader.
pub(crate) fn summarize_pre_exit(
    series: &CandleSeries,
    entry_price: f64,
    direction: f64,
    exit_timestamp_ms: u64,
) -> serde_json::Value {
    let mut pre_exit = series.clone();
    pre_exit.requested_end_ms = exit_timestamp_ms.min(series.requested_end_ms);
    summarize(&pre_exit, entry_price, direction)
}

/// Summarizes the post-exit portion of the same complete-candle interval.
/// Values use entry price as denominator so they remain comparable with the
/// lifetime excursion columns; they are market OHLC evidence, not executable returns.
pub(crate) fn summarize_post_exit(
    series: &CandleSeries,
    entry_price: f64,
    direction: f64,
    exit_timestamp_ms: u64,
) -> (Option<f64>, Option<f64>, usize) {
    if !entry_price.is_finite() || entry_price <= 0.0 || !direction.is_finite() || direction == 0.0
    {
        return (None, None, 0);
    }
    let analyzed = series
        .candles
        .iter()
        .filter(|candle| {
            candle.timestamp_ms >= exit_timestamp_ms
                && candle.timestamp_ms >= series.requested_start_ms
                && candle
                    .timestamp_ms
                    .checked_add(series.interval_ms)
                    .is_some_and(|bar_end| bar_end <= series.requested_end_ms)
        })
        .collect::<Vec<_>>();
    if analyzed.is_empty() {
        return (None, None, 0);
    }
    let (favorable, adverse) = if direction > 0.0 {
        (
            analyzed
                .iter()
                .map(|candle| candle.high)
                .fold(f64::NEG_INFINITY, f64::max),
            analyzed
                .iter()
                .map(|candle| candle.low)
                .fold(f64::INFINITY, f64::min),
        )
    } else {
        (
            analyzed
                .iter()
                .map(|candle| candle.low)
                .fold(f64::INFINITY, f64::min),
            analyzed
                .iter()
                .map(|candle| candle.high)
                .fold(f64::NEG_INFINITY, f64::max),
        )
    };
    (
        Some((favorable / entry_price - 1.0) * direction.signum() * 100.0),
        Some((adverse / entry_price - 1.0) * direction.signum() * 100.0),
        analyzed.len(),
    )
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct CacheKey {
    instrument: String,
    bar: &'static str,
}

#[derive(Default)]
struct CandleCache {
    by_key: HashMap<CacheKey, BTreeMap<u64, Candle>>,
    total: usize,
}

#[derive(Deserialize)]
struct OkxResponse {
    code: String,
    data: Vec<Vec<String>>,
}

pub(crate) fn bar_for_duration(duration_ms: u64) -> (&'static str, u64) {
    const MINUTE: u64 = 60_000;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    if duration_ms <= 6 * HOUR {
        ("1m", MINUTE)
    } else if duration_ms <= 7 * DAY {
        ("15m", 15 * MINUTE)
    } else if duration_ms <= 90 * DAY {
        ("1H", HOUR)
    } else {
        ("1Dutc", DAY)
    }
}

/// Fetches or reuses a bounded range of candles. Cache entries are shared by
/// all Learning workloads; returned ranges are clipped to the requested times.
pub(crate) async fn candles(
    instrument: &str,
    start_ms: u64,
    end_ms: u64,
) -> Result<CandleSeries, String> {
    let base = std::env::var("LEARNING_OKX_REST_BASE_URL")
        .unwrap_or_else(|_| "https://www.okx.com/api/v5".to_owned());
    candles_from_base(instrument, start_ms, end_ms, &base).await
}

async fn candles_from_base(
    instrument: &str,
    start_ms: u64,
    end_ms: u64,
    base: &str,
) -> Result<CandleSeries, String> {
    if instrument.trim().is_empty()
        || !instrument
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        || start_ms == 0
        || end_ms < start_ms
    {
        return Err("invalid OKX candle range".into());
    }
    let duration = end_ms.saturating_sub(start_ms);
    let (bar, interval_ms) = bar_for_duration(duration);
    let count = duration / interval_ms + 1;
    if count > MAX_REQUEST_CANDLES as u64 {
        return Err("requested candle range exceeds the bounded Learning limit".into());
    }

    let key = CacheKey {
        instrument: instrument.to_owned(),
        bar,
    };
    let cached = CACHE
        .get_or_init(|| Mutex::new(CandleCache::default()))
        .lock()
        .map_err(|_| "Learning candle cache is unavailable".to_owned())?
        .by_key
        .get(&key)
        .cloned()
        .unwrap_or_default();
    let first = start_ms / interval_ms * interval_ms;
    let last = end_ms / interval_ms * interval_ms;
    let expected = (last.saturating_sub(first) / interval_ms).saturating_add(1);

    let mut missing_ranges = Vec::new();
    let mut missing_start = None;
    let mut timestamp = first;
    while timestamp <= last {
        if !cached.contains_key(&timestamp) {
            missing_start.get_or_insert(timestamp);
        } else if let Some(start) = missing_start.take() {
            missing_ranges.push((start, timestamp.saturating_sub(interval_ms)));
        }
        timestamp = timestamp.saturating_add(interval_ms);
    }
    if let Some(start) = missing_start {
        missing_ranges.push((start, last));
    }

    if !missing_ranges.is_empty() {
        let semaphore = REQUEST_SLOTS.get_or_init(|| tokio::sync::Semaphore::const_new(2));
        let _permit = semaphore
            .acquire()
            .await
            .map_err(|_| "Learning candle retrieval is shutting down".to_owned())?;
        let mut fetched = BTreeMap::new();
        for (range_start, range_end) in missing_ranges {
            fetched.extend(fetch_range(instrument, bar, range_start, range_end, base).await?);
        }
        let mut cache = CACHE
            .get_or_init(|| Mutex::new(CandleCache::default()))
            .lock()
            .map_err(|_| "Learning candle cache is unavailable".to_owned())?;
        let mut inserted = 0usize;
        if !fetched.is_empty() {
            let rows = cache.by_key.entry(key.clone()).or_default();
            for (timestamp, candle) in fetched {
                if rows.insert(timestamp, candle).is_none() {
                    inserted = inserted.saturating_add(1);
                }
            }
        }
        cache.total = cache.total.saturating_add(inserted);
        while cache.total > CACHE_MAX_CANDLES {
            let Some(oldest_key) = cache
                .by_key
                .iter()
                .filter_map(|(key, rows)| rows.first_key_value().map(|(ts, _)| (key.clone(), *ts)))
                .min_by_key(|(_, ts)| *ts)
            else {
                break;
            };
            let (removed, empty) = cache
                .by_key
                .get_mut(&oldest_key.0)
                .map(|rows| {
                    let removed = rows.remove(&oldest_key.1).is_some();
                    (removed, rows.is_empty())
                })
                .unwrap_or_default();
            if removed {
                cache.total = cache.total.saturating_sub(1);
            }
            if empty {
                cache.by_key.remove(&oldest_key.0);
            }
        }
    }

    let cache = CACHE
        .get_or_init(|| Mutex::new(CandleCache::default()))
        .lock()
        .map_err(|_| "Learning candle cache is unavailable".to_owned())?;
    let candles: Vec<Candle> = cache
        .by_key
        .get(&key)
        .map(|rows| {
            rows.range(first..=last)
                .map(|(_, candle)| *candle)
                .collect()
        })
        .unwrap_or_default();
    let missing_intervals = expected.saturating_sub(candles.len() as u64) as usize;
    Ok(CandleSeries {
        instrument: instrument.to_owned(),
        bar,
        interval_ms,
        requested_start_ms: start_ms,
        requested_end_ms: end_ms,
        coverage_complete: missing_intervals == 0,
        missing_intervals,
        candles,
    })
}

async fn fetch_range(
    instrument: &str,
    bar: &'static str,
    start_ms: u64,
    end_ms: u64,
    base: &str,
) -> Result<BTreeMap<u64, Candle>, String> {
    let base = base.trim_end_matches('/');
    let client = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| format!("could not create OKX candle client: {error}"))?;
    let mut result = BTreeMap::new();
    let mut cursor = end_ms.saturating_add(1);
    let mut page_count = 0usize;
    while cursor >= start_ms && result.len() < MAX_REQUEST_CANDLES {
        page_count = page_count.saturating_add(1);
        if page_count > MAX_REQUEST_CANDLES / PAGE_LIMIT + 2 {
            return Err("OKX candle pagination exceeded its bounded page count".into());
        }
        let endpoint = if end_ms.saturating_sub(start_ms) > 86_400_000 {
            "history-candles"
        } else {
            "candles"
        };
        let response = tokio::time::timeout(
            REQUEST_TIMEOUT,
            client
                .get(format!(
                    "{base}/market/{endpoint}?instId={instrument}&bar={bar}&limit={PAGE_LIMIT}&after={cursor}"
                ))
                .send(),
        )
        .await
        .map_err(|_| "OKX candle request timed out".to_owned())?
        .map_err(|error| format!("OKX candle request failed: {error}"))?
        .error_for_status()
        .map_err(|error| format!("OKX candle HTTP error: {error}"))?
        .json::<OkxResponse>()
        .await
        .map_err(|error| format!("invalid OKX candle response: {error}"))?;
        if response.code != "0" {
            return Err(format!("OKX candle API returned code {}", response.code));
        }
        if response.data.is_empty() {
            break;
        }
        let mut oldest = None;
        for row in response.data {
            let Some(candle) = parse_candle(&row) else {
                continue;
            };
            oldest = Some(oldest.map_or(candle.timestamp_ms, |value: u64| {
                value.min(candle.timestamp_ms)
            }));
            if (start_ms..=end_ms).contains(&candle.timestamp_ms) {
                result.insert(candle.timestamp_ms, candle);
            }
        }
        let Some(oldest) = oldest else { break };
        if oldest <= start_ms || oldest >= cursor {
            break;
        }
        cursor = oldest;
    }
    Ok(result)
}

fn parse_candle(row: &[String]) -> Option<Candle> {
    if row.len() < 9 || row[8] != "1" {
        return None;
    }
    let candle = Candle {
        timestamp_ms: row[0].parse().ok()?,
        open: row[1].parse().ok()?,
        high: row[2].parse().ok()?,
        low: row[3].parse().ok()?,
        close: row[4].parse().ok()?,
    };
    (candle.timestamp_ms > 0
        && candle.open.is_finite()
        && candle.high.is_finite()
        && candle.low.is_finite()
        && candle.close.is_finite()
        && candle.low > 0.0
        && candle.high >= candle.low
        && candle.high >= candle.open.max(candle.close)
        && candle.low <= candle.open.min(candle.close))
    .then_some(candle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::State, routing::get};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn adapts_resolution_for_short_and_multi_month_trades() {
        assert_eq!(bar_for_duration(60_000), ("1m", 60_000));
        assert_eq!(bar_for_duration(24 * 60 * 60_000), ("15m", 900_000));
        assert_eq!(bar_for_duration(30 * 24 * 60 * 60_000), ("1H", 3_600_000));
        assert_eq!(
            bar_for_duration(180 * 24 * 60 * 60_000),
            ("1Dutc", 86_400_000)
        );
    }

    #[test]
    fn rejects_malformed_or_non_ohlc_candles() {
        assert!(parse_candle(&["1".into(), "1".into()]).is_none());
        assert!(
            parse_candle(&[
                "1".into(),
                "10".into(),
                "9".into(),
                "8".into(),
                "9".into(),
                "0".into(),
                "0".into(),
                "0".into(),
                "1".into()
            ])
            .is_none()
        );
        let unconfirmed = vec![
            "1".into(),
            "10".into(),
            "11".into(),
            "9".into(),
            "10".into(),
            "0".into(),
            "0".into(),
            "0".into(),
            "0".into(),
        ];
        assert!(parse_candle(&unconfirmed).is_none());
    }

    #[test]
    fn summary_reports_market_excursions_without_quote_or_intrabar_claims() {
        let series = CandleSeries {
            instrument: "BTC-USDT".into(),
            bar: "1m",
            interval_ms: 60_000,
            requested_start_ms: 60_000,
            requested_end_ms: 120_000,
            candles: vec![
                Candle {
                    timestamp_ms: 60_000,
                    open: 100.0,
                    high: 103.0,
                    low: 99.0,
                    close: 101.0,
                },
                Candle {
                    timestamp_ms: 120_000,
                    open: 101.0,
                    high: 104.0,
                    low: 98.0,
                    close: 100.0,
                },
            ],
            coverage_complete: true,
            missing_intervals: 0,
        };
        let summary = summarize(&series, 100.0, 1.0);
        assert!((summary["gross_mfe_percent"].as_f64().unwrap() - 3.0).abs() < 1e-9);
        assert!((summary["gross_mae_percent"].as_f64().unwrap() + 1.0).abs() < 1e-9);
        assert_eq!(summary["candle_count"], 1);
        assert_eq!(summary["partial_boundary_candles_excluded"], false);
        assert_eq!(summary["uncertainty"]["executable_quote_evidence"], false);
        assert_eq!(summary["uncertainty"]["intrabar_ordering_known"], false);
        assert_eq!(
            summary["uncertainty"]["fee_adjusted_returns_available"],
            false
        );
    }

    #[test]
    fn post_exit_summary_uses_only_complete_candles_at_or_after_exit() {
        let series = CandleSeries {
            instrument: "BTC-USDT".into(),
            bar: "1m",
            interval_ms: 60_000,
            requested_start_ms: 60_000,
            requested_end_ms: 180_000,
            candles: vec![
                Candle {
                    timestamp_ms: 60_000,
                    open: 100.0,
                    high: 110.0,
                    low: 90.0,
                    close: 100.0,
                },
                Candle {
                    timestamp_ms: 120_000,
                    open: 100.0,
                    high: 104.0,
                    low: 98.0,
                    close: 101.0,
                },
            ],
            coverage_complete: true,
            missing_intervals: 0,
        };
        let (mfe, mae, count) = summarize_post_exit(&series, 100.0, -1.0, 120_000);
        assert!((mfe.unwrap() - 2.0).abs() < 1e-9);
        assert!((mae.unwrap() + 4.0).abs() < 1e-9);
        assert_eq!(count, 1);
    }

    #[test]
    fn pre_exit_summary_excludes_post_exit_candles_and_partial_bars() {
        let series = CandleSeries {
            instrument: "BTC-USDT".into(),
            bar: "1m",
            interval_ms: 60_000,
            requested_start_ms: 60_000,
            requested_end_ms: 240_000,
            candles: vec![
                Candle {
                    timestamp_ms: 60_000,
                    open: 100.0,
                    high: 102.0,
                    low: 99.0,
                    close: 101.0,
                },
                Candle {
                    timestamp_ms: 120_000,
                    open: 101.0,
                    high: 110.0,
                    low: 90.0,
                    close: 100.0,
                },
                Candle {
                    timestamp_ms: 180_000,
                    open: 100.0,
                    high: 120.0,
                    low: 80.0,
                    close: 100.0,
                },
            ],
            coverage_complete: true,
            missing_intervals: 0,
        };

        let summary = summarize_pre_exit(&series, 100.0, 1.0, 120_000);

        assert!((summary["gross_mfe_percent"].as_f64().unwrap() - 2.0).abs() < 1e-9);
        assert!((summary["gross_mae_percent"].as_f64().unwrap() + 1.0).abs() < 1e-9);
        assert_eq!(summary["gross_mfe_at_ms"], 60_000);
        assert_eq!(summary["gross_mae_at_ms"], 60_000);
        assert_eq!(summary["candle_count"], 1);
        assert_eq!(summary["partial_boundary_candles_excluded"], false);
    }

    #[tokio::test]
    async fn overlapping_ranges_reuse_cached_candles_and_fetch_only_the_gap() {
        let requests = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/api/v5/market/candles", get(candle_fixture))
            .with_state(Arc::clone(&requests));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = format!("http://{address}/api/v5");

        let first = candles_from_base("TEST-CANDLE-1", 60_000, 120_000, &base)
            .await
            .unwrap();
        assert_eq!(first.candles.len(), 2);
        assert!(first.coverage_complete);
        let extended = candles_from_base("TEST-CANDLE-1", 60_000, 180_000, &base)
            .await
            .unwrap();
        assert_eq!(extended.candles.len(), 3);
        assert!(extended.coverage_complete);
        assert_eq!(requests.load(Ordering::Acquire), 2);

        server.abort();
    }

    async fn candle_fixture(State(requests): State<Arc<AtomicUsize>>) -> Json<serde_json::Value> {
        requests.fetch_add(1, Ordering::AcqRel);
        Json(json!({
            "code":"0",
            "data":[
                ["60000","100","101","99","100.5","1","1","1","1"],
                ["120000","100.5","102","100","101","1","1","1","1"],
                ["180000","101","103","100.5","102","1","1","1","1"]
            ]
        }))
    }
}
