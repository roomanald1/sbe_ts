use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    process,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex as AsyncMutex, Semaphore},
    time::Instant,
};

const DAILY_INTERVAL: &str = "1d";
const DAILY_LIMIT_MAX: usize = 260;
const HISTORICAL_LIMIT_MAX: usize = 1000;
const MAX_RANGE_MS: u64 = 366 * 24 * 60 * 60 * 1000;
const SYMBOL_LIMIT: usize = 16;
const CACHE_ENTRY_LIMIT: usize = 16;
const RECORD_IDENTITY_LIMIT: usize = CACHE_ENTRY_LIMIT * HISTORICAL_LIMIT_MAX;
static NEXT_DAILY_RECORD_ID: AtomicU64 = AtomicU64::new(1);
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const QUERY_CONCURRENCY: usize = 16;
const HTTP_CONCURRENCY: usize = 8;
const DAY_MS: u64 = 86_400_000;
const WEEK_MS: u64 = 7 * DAY_MS;

fn interval_millis(interval: &str) -> Option<u64> {
    Some(match interval {
        "1m" => 60_000,
        "3m" => 180_000,
        "5m" => 300_000,
        "15m" => 900_000,
        "30m" => 1_800_000,
        "1h" => 3_600_000,
        "2h" => 7_200_000,
        "4h" => 14_400_000,
        "6h" => 21_600_000,
        "8h" => 28_800_000,
        "12h" => 43_200_000,
        "1d" => 86_400_000,
        "3d" => 259_200_000,
        "1w" => WEEK_MS,
        _ => return None,
    })
}

// Binance calendar intervals are UTC Monday weeks and UTC calendar months. A month
// must not be represented as a fixed number of milliseconds (especially in leap years).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    (year, month as u32, day as u32)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = month as i64;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn interval_aligned(interval: &str, timestamp_ms: u64) -> bool {
    match interval {
        "1w" => timestamp_ms % WEEK_MS == 4 * DAY_MS,
        "1M" => {
            let days = (timestamp_ms / DAY_MS) as i64;
            timestamp_ms % DAY_MS == 0 && civil_from_days(days).2 == 1
        }
        _ => interval_millis(interval).is_some_and(|width| timestamp_ms % width == 0),
    }
}

fn calendar_interval_close(interval: &str, open_time_ms: u64) -> Option<u64> {
    if interval == "1w" {
        return Some(open_time_ms.checked_add(WEEK_MS)?.checked_sub(1)?);
    }
    if interval != "1M" {
        return None;
    }
    let (year, month, _) = civil_from_days((open_time_ms / DAY_MS) as i64);
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next_open = (days_from_civil(next_year, next_month, 1) as u64).checked_mul(DAY_MS)?;
    next_open.checked_sub(1)
}

#[derive(Clone, Debug, Deserialize)]
pub struct DailyCandleRequest {
    pub symbols: Vec<String>,
    pub interval: String,
    pub limit: usize,
    #[serde(default)]
    pub start_time_ms: Option<u64>,
    #[serde(default)]
    pub end_time_ms: Option<u64>,
    /// Exclusive upper bound on open time; use the response cursor to fetch older bars.
    #[serde(default)]
    pub older_than_open_time_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct DailyCandle {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_record_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_of: Option<String>,
    pub open_time_ms: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub base_volume: f64,
    pub close_time_ms: u64,
    pub quote_volume: f64,
    pub trade_count: u64,
    pub taker_buy_base_volume: f64,
    pub taker_buy_quote_volume: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct DailyCandleResponse {
    pub schema_version: u16,
    pub source: String,
    pub interval: String,
    pub start_time_ms: Option<u64>,
    pub end_time_ms: Option<u64>,
    pub older_cursor_open_time_ms: Option<u64>,
    pub fetched_at_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_epoch: String,
    pub candles: std::collections::BTreeMap<String, Vec<DailyCandle>>,
}

struct CachedResponse {
    cached_at: Instant,
    last_used: Instant,
    response: DailyCandleResponse,
}

#[derive(Clone)]
struct RecordIdentityState {
    candle: DailyCandle,
    record_id: String,
}

pub struct DailyCandleService {
    base_url: String,
    client: reqwest::Client,
    cache: Mutex<HashMap<String, Arc<AsyncMutex<Option<CachedResponse>>>>>,
    query_limiter: Semaphore,
    http_limiter: Semaphore,
    source_epoch: String,
    record_identities: Mutex<HashMap<(String, String, u64), RecordIdentityState>>,
}

impl DailyCandleService {
    pub fn new(base_url: impl Into<String>) -> Result<Self> {
        Self::new_with_epoch(base_url, process_source_epoch()?)
    }

    fn new_with_epoch(base_url: impl Into<String>, source_epoch: String) -> Result<Self> {
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(8))
                .build()?,
            cache: Mutex::new(HashMap::new()),
            query_limiter: Semaphore::new(QUERY_CONCURRENCY),
            http_limiter: Semaphore::new(HTTP_CONCURRENCY),
            source_epoch,
            record_identities: Mutex::new(HashMap::new()),
        })
    }

    pub async fn daily_candles(&self, request: DailyCandleRequest) -> Result<DailyCandleResponse> {
        let _query_permit = self.query_limiter.acquire().await?;
        let symbols = validate_request(&request)?;
        let key = format!(
            "{}:{}:{:?}:{:?}:{:?}:{}",
            request.interval,
            request.limit,
            request.start_time_ms,
            request.end_time_ms,
            request.older_than_open_time_ms,
            symbols
                .iter()
                .map(|(symbol, _)| symbol.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
        let slot = self.cache_slot(&key);
        let mut cached = slot.lock().await;
        if let Some(entry) = cached.as_mut() {
            if entry.cached_at.elapsed() < CACHE_TTL {
                entry.last_used = Instant::now();
                return Ok(entry.response.clone());
            }
        }
        let mut response = match self.fetch_daily_candles(&request, symbols).await {
            Ok(response) => response,
            Err(error) => {
                drop(cached);
                let mut entries = self
                    .cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if entries
                    .get(&key)
                    .is_some_and(|existing| Arc::ptr_eq(existing, &slot))
                {
                    entries.remove(&key);
                }
                return Err(error);
            }
        };
        self.assign_source_identities(&mut response)?;
        *cached = Some(CachedResponse {
            cached_at: Instant::now(),
            last_used: Instant::now(),
            response: response.clone(),
        });
        Ok(response)
    }

    fn assign_source_identities(&self, response: &mut DailyCandleResponse) -> Result<()> {
        let mut identities = self
            .record_identities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (symbol, candles) in &mut response.candles {
            for candle in candles {
                let key = (
                    response.interval.clone(),
                    symbol.clone(),
                    candle.open_time_ms,
                );
                let previous = identities.get(&key);
                if let Some(previous) = previous.filter(|previous| previous.candle == *candle) {
                    candle.source_record_id = previous.record_id.clone();
                    candle.revision_of = None;
                    continue;
                }
                let revision_of = previous.map(|previous| previous.record_id.clone());
                let record_id = NEXT_DAILY_RECORD_ID
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                        current.checked_add(1)
                    })
                    .map_err(|_| anyhow::anyhow!("daily candle source record sequence exhausted"))?
                    .to_string();
                candle.source_record_id = record_id.clone();
                candle.revision_of = revision_of;
                let mut source_candle = candle.clone();
                source_candle.source_record_id.clear();
                source_candle.revision_of = None;
                identities.insert(
                    key,
                    RecordIdentityState {
                        candle: source_candle,
                        record_id,
                    },
                );
            }
        }
        while identities.len() > RECORD_IDENTITY_LIMIT {
            if let Some(key) = identities.keys().next().cloned() {
                identities.remove(&key);
            } else {
                break;
            }
        }
        response.source_epoch = self.source_epoch.clone();
        Ok(())
    }

    fn cache_slot(&self, key: &str) -> Arc<AsyncMutex<Option<CachedResponse>>> {
        let mut entries = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(slot) = entries.get(key) {
            return Arc::clone(slot);
        }
        if entries.len() >= CACHE_ENTRY_LIMIT {
            let now = Instant::now();
            let victim = entries
                .iter()
                .filter_map(|(entry_key, slot)| {
                    let cached = slot.try_lock().ok()?;
                    Some(match cached.as_ref() {
                        Some(cached) => (
                            entry_key.clone(),
                            cached.last_used,
                            now.duration_since(cached.cached_at) >= CACHE_TTL,
                        ),
                        None => (entry_key.clone(), Instant::now(), true),
                    })
                })
                .min_by_key(|(_, last_used, expired)| (!expired, *last_used))
                .map(|(entry_key, _, _)| entry_key);
            if let Some(victim) = victim {
                entries.remove(&victim);
            }
        }
        let slot = Arc::new(AsyncMutex::new(None));
        entries.insert(key.to_owned(), Arc::clone(&slot));
        slot
    }

    async fn fetch_daily_candles(
        &self,
        request: &DailyCandleRequest,
        symbols: Vec<(String, String)>,
    ) -> Result<DailyCandleResponse> {
        let responses =
            futures_util::future::join_all(symbols.into_iter().map(|(symbol, pair)| {
                let client = self.client.clone();
                let base_url = self.base_url.clone();
                let interval = request.interval.clone();
                let limit = request.limit;
                let start = request.start_time_ms;
                let end = request.end_time_ms;
                let cursor = request.older_than_open_time_ms;
                let limiter = &self.http_limiter;
                async move {
                    let _http_permit =
                        limiter.acquire().await.map_err(|error| error.to_string())?;
                    let mut url =
                        format!("{base_url}?symbol={pair}&interval={interval}&limit={limit}");
                    if let Some(start) = start {
                        url.push_str(&format!("&startTime={start}"));
                    }
                    let effective_end = cursor.map(|value| value.saturating_sub(1)).or(end);
                    if let Some(end) = effective_end {
                        url.push_str(&format!("&endTime={end}"));
                    }
                    let rows = client
                        .get(url)
                        .send()
                        .await
                        .map_err(|error| error.to_string())?
                        .error_for_status()
                        .map_err(|error| error.to_string())?
                        .json::<Vec<Vec<Value>>>()
                        .await
                        .map_err(|error| error.to_string())?;
                    Ok::<_, String>((symbol, rows))
                }
            }))
            .await;
        parse_candle_responses(responses, request)
    }
}

static SERVICE: OnceLock<Arc<DailyCandleService>> = OnceLock::new();

fn process_source_epoch() -> Result<String> {
    static PROCESS_SOURCE_EPOCH: OnceLock<Result<String, String>> = OnceLock::new();
    PROCESS_SOURCE_EPOCH
        .get_or_init(|| {
            static SERVICE_INSTANCE_SEQUENCE: AtomicU64 = AtomicU64::new(1);
            let instance = SERVICE_INSTANCE_SEQUENCE
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                    current.checked_add(1)
                })
                .map_err(|_| "daily candle source epoch sequence exhausted".to_owned())?;
            let started_at_ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|error| format!("system clock precedes Unix epoch: {error}"))?
                .as_nanos();
            Ok(format!("{}-{started_at_ns}-{instance}", process::id()))
        })
        .as_ref()
        .map(String::clone)
        .map_err(|error| anyhow::Error::msg(error.clone()))
}

fn symbol_map() -> [(&'static str, &'static str); SYMBOL_LIMIT] {
    [
        ("BTC-USDT", "BTCUSDT"),
        ("ETH-USDT", "ETHUSDT"),
        ("BNB-USDT", "BNBUSDT"),
        ("XRP-USDT", "XRPUSDT"),
        ("SOL-USDT", "SOLUSDT"),
        ("ADA-USDT", "ADAUSDT"),
        ("DOGE-USDT", "DOGEUSDT"),
        ("LTC-USDT", "LTCUSDT"),
        ("TRX-USDT", "TRXUSDT"),
        ("LINK-USDT", "LINKUSDT"),
        ("BCH-USDT", "BCHUSDT"),
        ("XLM-USDT", "XLMUSDT"),
        ("ETC-USDT", "ETCUSDT"),
        ("FIL-USDT", "FILUSDT"),
        ("AVAX-USDT", "AVAXUSDT"),
        ("DOT-USDT", "DOTUSDT"),
    ]
}

fn validate_request(request: &DailyCandleRequest) -> Result<Vec<(String, String)>> {
    ensure!(
        interval_millis(&request.interval).is_some() || request.interval == "1M",
        "unsupported candle interval"
    );
    let legacy_daily = request.interval == DAILY_INTERVAL
        && request.start_time_ms.is_none()
        && request.end_time_ms.is_none()
        && request.older_than_open_time_ms.is_none();
    ensure!(
        request.limit > 0
            && request.limit
                <= if legacy_daily {
                    DAILY_LIMIT_MAX
                } else {
                    HISTORICAL_LIMIT_MAX
                },
        "candle page limit is out of bounds"
    );
    ensure!(
        request.start_time_ms.is_some() == request.end_time_ms.is_some(),
        "candle range requires both UTC bounds"
    );
    ensure!(
        legacy_daily || request.start_time_ms.is_some(),
        "historical candle requests require explicit UTC range bounds"
    );
    if let (Some(start), Some(end)) = (request.start_time_ms, request.end_time_ms) {
        ensure!(
            start <= end && end - start <= MAX_RANGE_MS,
            "candle UTC range is invalid or exceeds one year"
        );
        ensure!(
            interval_aligned(&request.interval, start) && interval_aligned(&request.interval, end),
            "candle UTC range is not aligned to UTC interval boundaries"
        );
    }
    if let Some(cursor) = request.older_than_open_time_ms {
        ensure!(
            request.end_time_ms.is_some() && interval_aligned(&request.interval, cursor),
            "older-page cursor requires an aligned bounded range"
        );
        if let Some(start) = request.start_time_ms {
            ensure!(cursor > start, "older-page cursor has no range progress");
        }
        if let Some(end) = request.end_time_ms {
            ensure!(cursor <= end, "older-page cursor exceeds range");
        }
    }
    ensure!(
        !request.symbols.is_empty() && request.symbols.len() <= SYMBOL_LIMIT,
        "daily candle symbol count must be between 1 and {SYMBOL_LIMIT}"
    );
    let supported = symbol_map();
    let mut output = Vec::with_capacity(request.symbols.len());
    let mut seen = std::collections::HashSet::new();
    for symbol in &request.symbols {
        ensure!(
            symbol.is_ascii() && seen.insert(symbol.clone()),
            "daily candle symbols must be unique ASCII values"
        );
        let pair = supported
            .iter()
            .find(|(instrument, pair)| symbol == instrument || symbol == pair)
            .map(|(_, pair)| *pair)
            .ok_or_else(|| anyhow::anyhow!("unsupported daily candle symbol: {symbol}"))?;
        output.push((symbol.clone(), pair.to_owned()));
    }
    output.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(output)
}

pub fn shared_daily_candle_service() -> Arc<DailyCandleService> {
    Arc::clone(SERVICE.get_or_init(|| {
        Arc::new(
            DailyCandleService::new("https://data-api.binance.vision/api/v3/klines")
                .expect("static Binance candle HTTP client configuration"),
        )
    }))
}

fn parse_candle_responses(
    responses: Vec<std::result::Result<(String, Vec<Vec<Value>>), String>>,
    request: &DailyCandleRequest,
) -> Result<DailyCandleResponse> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    let mut candles_by_symbol = std::collections::BTreeMap::new();
    for response in responses {
        let (symbol, rows) = response.map_err(|error| anyhow::anyhow!(error))?;
        ensure!(
            rows.len() <= request.limit,
            "Binance returned more candles than requested"
        );
        let mut candles = Vec::with_capacity(rows.len());
        let mut previous_open = None;
        for row in rows {
            ensure!(row.len() >= 11, "malformed Binance daily kline row");
            let candle = DailyCandle {
                source_record_id: String::new(),
                revision_of: None,
                open_time_ms: json_u64(&row, 0)?,
                open: json_f64_string(&row, 1)?,
                high: json_f64_string(&row, 2)?,
                low: json_f64_string(&row, 3)?,
                close: json_f64_string(&row, 4)?,
                base_volume: json_f64_string(&row, 5)?,
                close_time_ms: json_u64(&row, 6)?,
                quote_volume: json_f64_string(&row, 7)?,
                trade_count: json_u64(&row, 8)?,
                taker_buy_base_volume: json_f64_string(&row, 9)?,
                taker_buy_quote_volume: json_f64_string(&row, 10)?,
            };
            ensure!(
                interval_aligned(&request.interval, candle.open_time_ms),
                "Binance candle identity is not UTC interval aligned"
            );
            if let Some(expected_close) =
                calendar_interval_close(&request.interval, candle.open_time_ms)
            {
                ensure!(
                    candle.close_time_ms == expected_close,
                    "Binance calendar candle has an invalid close boundary"
                );
            }
            ensure!(
                previous_open.is_none_or(|previous| previous < candle.open_time_ms),
                "duplicate or out-of-order Binance candles"
            );
            previous_open = Some(candle.open_time_ms);
            if let Some(start) = request.start_time_ms {
                ensure!(
                    candle.open_time_ms >= start,
                    "Binance candle precedes requested UTC range"
                );
            }
            if let Some(end) = request.end_time_ms {
                ensure!(
                    candle.open_time_ms <= end,
                    "Binance candle exceeds requested UTC range"
                );
            }
            if let Some(cursor) = request.older_than_open_time_ms {
                ensure!(
                    candle.open_time_ms < cursor,
                    "Binance candle violates older-page cursor"
                );
            }
            ensure!(
                candle.close_time_ms >= candle.open_time_ms
                    && candle.high >= candle.open.max(candle.close)
                    && candle.low <= candle.open.min(candle.close)
                    && candle.high >= candle.low
                    && candle.open > 0.0
                    && candle.high > 0.0
                    && candle.low > 0.0
                    && candle.close > 0.0
                    && candle.base_volume >= 0.0
                    && candle.quote_volume >= 0.0
                    && candle.taker_buy_base_volume >= 0.0
                    && candle.taker_buy_quote_volume >= 0.0,
                "invalid Binance daily kline values"
            );
            let _reported_trade_count = candle.trade_count;
            if candle.close_time_ms < now_ms {
                candles.push(candle);
            }
        }
        ensure!(
            candles
                .windows(2)
                .all(|pair| pair[0].close_time_ms < pair[1].close_time_ms),
            "duplicate or out-of-order Binance candle close times"
        );
        candles_by_symbol.insert(symbol, candles);
    }
    Ok(DailyCandleResponse {
        schema_version: 1,
        source: "binance_spot_rest".to_owned(),
        interval: request.interval.clone(),
        start_time_ms: request.start_time_ms,
        end_time_ms: request.end_time_ms,
        older_cursor_open_time_ms: candles_by_symbol
            .values()
            .filter_map(|candles| candles.first().map(|candle| candle.open_time_ms))
            .min()
            .filter(|cursor| request.start_time_ms.is_none_or(|start| *cursor > start)),
        fetched_at_ms: now_ms,
        source_epoch: String::new(),
        candles: candles_by_symbol,
    })
}

fn json_u64(row: &[Value], index: usize) -> Result<u64> {
    row.get(index)
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow::anyhow!("malformed Binance daily kline integer"))
}

fn json_f64_string(row: &[Value], index: usize) -> Result<f64> {
    let value = row
        .get(index)
        .and_then(Value::as_str)
        .context("malformed Binance daily kline decimal")?
        .parse::<f64>()?;
    ensure!(
        value.is_finite() && value >= 0.0,
        "invalid Binance daily kline decimal"
    );
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::{Query, State},
        routing::get,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn request(symbols: &[&str], limit: usize) -> DailyCandleRequest {
        DailyCandleRequest {
            symbols: symbols.iter().map(|symbol| (*symbol).to_owned()).collect(),
            interval: DAILY_INTERVAL.to_owned(),
            limit,
            start_time_ms: None,
            end_time_ms: None,
            older_than_open_time_ms: None,
        }
    }

    fn kline(close_time_ms: u64) -> Vec<Value> {
        kline_at(0, close_time_ms)
    }

    fn kline_at(open_time_ms: u64, close_time_ms: u64) -> Vec<Value> {
        serde_json::json!([
            open_time_ms,
            "1",
            "3",
            "0.5",
            "2",
            "10",
            close_time_ms,
            "20",
            5,
            "4",
            "8",
            "0"
        ])
        .as_array()
        .unwrap()
        .clone()
    }

    fn identity_response(close: f64) -> DailyCandleResponse {
        DailyCandleResponse {
            schema_version: 1,
            source: "binance_spot_rest".into(),
            interval: "1d".into(),
            start_time_ms: None,
            end_time_ms: None,
            older_cursor_open_time_ms: None,
            fetched_at_ms: 10,
            source_epoch: String::new(),
            candles: [(
                "BTCUSDT".to_owned(),
                vec![DailyCandle {
                    source_record_id: String::new(),
                    revision_of: None,
                    open_time_ms: 0,
                    open: 1.0,
                    high: 3.0,
                    low: 0.5,
                    close,
                    base_volume: 10.0,
                    close_time_ms: 86_399_999,
                    quote_volume: 20.0,
                    trade_count: 5,
                    taker_buy_base_volume: 4.0,
                    taker_buy_quote_volume: 8.0,
                }],
            )]
            .into_iter()
            .collect(),
        }
    }

    #[test]
    fn additive_metadata_deserializes_legacy_responses_and_serializes_when_present() {
        let legacy = serde_json::json!({
            "schema_version": 1,
            "source": "binance_spot_rest",
            "interval": "1d",
            "start_time_ms": null,
            "end_time_ms": null,
            "older_cursor_open_time_ms": null,
            "fetched_at_ms": 10,
            "candles": {
                "BTCUSDT": [{
                    "open_time_ms": 0,
                    "open": 1.0,
                    "high": 3.0,
                    "low": 0.5,
                    "close": 2.0,
                    "base_volume": 10.0,
                    "close_time_ms": 86_399_999,
                    "quote_volume": 20.0,
                    "trade_count": 5,
                    "taker_buy_base_volume": 4.0,
                    "taker_buy_quote_volume": 8.0
                }]
            }
        });
        let mut response: DailyCandleResponse = serde_json::from_value(legacy).unwrap();
        assert!(response.source_epoch.is_empty());
        assert!(response.candles["BTCUSDT"][0].source_record_id.is_empty());
        assert!(response.candles["BTCUSDT"][0].revision_of.is_none());

        response.source_epoch = "epoch-1".into();
        response.candles.get_mut("BTCUSDT").unwrap()[0].source_record_id = "7".into();
        let wire = serde_json::to_value(response).unwrap();
        assert_eq!(wire["source_epoch"], "epoch-1");
        assert_eq!(wire["candles"]["BTCUSDT"][0]["source_record_id"], "7");
        assert!(wire["candles"]["BTCUSDT"][0].get("revision_of").is_none());
    }

    #[test]
    fn validates_supported_daily_symbols_interval_and_limit() {
        let valid = validate_request(&request(&["BTCUSDT", "ETH-USDT"], 260)).unwrap();
        assert_eq!(
            valid,
            vec![
                ("BTCUSDT".to_owned(), "BTCUSDT".to_owned()),
                ("ETH-USDT".to_owned(), "ETHUSDT".to_owned()),
            ]
        );
        assert!(validate_request(&request(&["UNKNOWN"], 260)).is_err());
        assert!(validate_request(&request(&["BTCUSDT", "BTCUSDT"], 260)).is_err());
        assert!(validate_request(&request(&["BTCUSDT"], 261)).is_err());
        let mut wrong_interval = request(&["BTCUSDT"], 260);
        wrong_interval.interval = "1m".to_owned();
        assert!(validate_request(&wrong_interval).is_err());
    }

    #[test]
    fn validates_bounded_historical_ranges_page_size_and_cursor_progress() {
        let mut historical = request(&["BTCUSDT"], 1000);
        historical.interval = "1h".into();
        historical.start_time_ms = Some(0);
        historical.end_time_ms = Some(7_200_000);
        assert!(validate_request(&historical).is_ok());
        historical.older_than_open_time_ms = Some(3_600_000);
        assert!(validate_request(&historical).is_ok());
        historical.older_than_open_time_ms = Some(0);
        assert!(validate_request(&historical).is_err());
        historical.older_than_open_time_ms = None;
        historical.limit = 1001;
        assert!(validate_request(&historical).is_err());
        historical.limit = 10;
        historical.end_time_ms = Some(MAX_RANGE_MS + 3_600_000);
        assert!(validate_request(&historical).is_err());
        historical.end_time_ms = Some(7_200_000);
        historical.start_time_ms = Some(1);
        assert!(validate_request(&historical).is_err());
        historical.start_time_ms = None;
        assert!(validate_request(&historical).is_err());
        historical.start_time_ms = None;
        historical.end_time_ms = None;
        historical.interval = "5m".into();
        assert!(validate_request(&historical).is_err());
    }

    #[test]
    fn calendar_intervals_align_to_utc_weeks_and_real_month_boundaries() {
        let feb_2020 = days_from_civil(2020, 2, 1) as u64 * DAY_MS;
        let mar_2020 = days_from_civil(2020, 3, 1) as u64 * DAY_MS;
        let apr_2020 = days_from_civil(2020, 4, 1) as u64 * DAY_MS;
        assert_eq!(civil_from_days((feb_2020 / DAY_MS) as i64), (2020, 2, 1));
        assert!(interval_aligned("1M", feb_2020));
        assert!(!interval_aligned("1M", feb_2020 + DAY_MS));
        assert_eq!(calendar_interval_close("1M", feb_2020), Some(mar_2020 - 1));

        let monday = days_from_civil(2021, 3, 1) as u64 * DAY_MS;
        assert!(interval_aligned("1w", monday));
        assert!(!interval_aligned("1w", monday + DAY_MS));
        assert_eq!(
            calendar_interval_close("1w", monday),
            Some(monday + WEEK_MS - 1)
        );

        let mut monthly = request(&["BTCUSDT"], 10);
        monthly.interval = "1M".into();
        monthly.start_time_ms = Some(feb_2020);
        monthly.end_time_ms = Some(apr_2020);
        assert!(validate_request(&monthly).is_ok());
        monthly.older_than_open_time_ms = Some(mar_2020);
        assert!(validate_request(&monthly).is_ok());
        monthly.older_than_open_time_ms = Some(feb_2020 + DAY_MS);
        assert!(validate_request(&monthly).is_err());
    }

    #[test]
    fn monthly_cursor_pages_cross_leap_month_using_calendar_close_times() {
        let feb_2020 = days_from_civil(2020, 2, 1) as u64 * DAY_MS;
        let mar_2020 = days_from_civil(2020, 3, 1) as u64 * DAY_MS;
        let apr_2020 = days_from_civil(2020, 4, 1) as u64 * DAY_MS;
        let mut monthly = request(&["BTCUSDT"], 2);
        monthly.interval = "1M".into();
        monthly.start_time_ms = Some(feb_2020);
        monthly.end_time_ms = Some(apr_2020);
        let first = parse_candle_responses(
            vec![Ok((
                "BTCUSDT".into(),
                vec![kline_at(mar_2020, apr_2020 - 1)],
            ))],
            &monthly,
        )
        .unwrap();
        assert_eq!(first.older_cursor_open_time_ms, Some(mar_2020));

        monthly.older_than_open_time_ms = Some(mar_2020);
        let previous = parse_candle_responses(
            vec![Ok((
                "BTCUSDT".into(),
                vec![kline_at(feb_2020, mar_2020 - 1)],
            ))],
            &monthly,
        )
        .unwrap();
        assert_eq!(previous.older_cursor_open_time_ms, None);
        assert!(
            parse_candle_responses(
                vec![Ok((
                    "BTCUSDT".into(),
                    vec![kline_at(feb_2020, mar_2020 - 2)]
                ))],
                &monthly,
            )
            .is_err(),
            "calendar source close times must match exact UTC month end"
        );
    }

    #[test]
    fn historical_pages_keep_exchange_order_identity_and_reject_bad_rows() {
        let mut request = request(&["BTCUSDT"], 2);
        request.interval = "1h".into();
        request.start_time_ms = Some(0);
        request.end_time_ms = Some(7_200_000);
        let parsed = parse_candle_responses(
            vec![Ok((
                "BTCUSDT".into(),
                vec![kline_at(3_600_000, 7_199_999), kline_at(0, 3_599_999)],
            ))],
            &request,
        );
        assert!(
            parsed.is_err(),
            "out-of-order exchange rows must fail closed"
        );
        let first_page = parse_candle_responses(
            vec![Ok(("BTCUSDT".into(), vec![kline_at(3_600_000, 7_199_999)]))],
            &request,
        )
        .unwrap();
        assert_eq!(first_page.older_cursor_open_time_ms, Some(3_600_000));

        request.older_than_open_time_ms = Some(3_600_000);
        let page = parse_candle_responses(
            vec![Ok(("BTCUSDT".into(), vec![kline_at(0, 3_599_999)]))],
            &request,
        )
        .unwrap();
        assert_eq!(page.interval, "1h");
        assert_eq!(
            page.older_cursor_open_time_ms, None,
            "range start is the terminal page boundary"
        );
        assert_eq!(page.candles["BTCUSDT"][0].open_time_ms, 0);
        assert!(
            parse_candle_responses(
                vec![Ok((
                    "BTCUSDT".into(),
                    vec![kline_at(0, 3_599_999), kline_at(0, 3_599_999)]
                ))],
                &request
            )
            .is_err()
        );
        assert!(
            parse_candle_responses(
                vec![Ok(("BTCUSDT".into(), vec![kline_at(3_600_000, 7_199_999)]))],
                &request
            )
            .is_err()
        );
        assert!(
            parse_candle_responses(
                vec![Ok((
                    "BTCUSDT".into(),
                    vec![
                        kline_at(0, 3_599_999),
                        kline_at(3_600_000, 7_199_999),
                        kline_at(7_200_000, 10_799_999)
                    ]
                ))],
                &request
            )
            .is_err()
        );
    }

    #[test]
    fn daily_parser_keeps_only_completed_full_ohlcv_candles_and_fails_closed() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let future_open = (now / 86_400_000 + 1) * 86_400_000;
        let response = parse_candle_responses(
            vec![Ok((
                "BTCUSDT".to_owned(),
                vec![
                    kline_at(0, 1),
                    kline_at(future_open, future_open + 86_399_999),
                ],
            ))],
            &request(&["BTCUSDT"], 260),
        )
        .unwrap();
        assert_eq!(response.candles["BTCUSDT"].len(), 1);
        let candle = &response.candles["BTCUSDT"][0];
        assert_eq!(
            (candle.open, candle.high, candle.low, candle.close),
            (1.0, 3.0, 0.5, 2.0)
        );
        assert_eq!(candle.base_volume, 10.0);
        assert_eq!(candle.quote_volume, 20.0);
        assert_eq!(candle.trade_count, 5);
        assert_eq!(candle.taker_buy_base_volume, 4.0);
        assert_eq!(candle.taker_buy_quote_volume, 8.0);
        assert!(
            parse_candle_responses(
                vec![Ok(("BTCUSDT".to_owned(), vec![vec![]]))],
                &request(&["BTCUSDT"], 260)
            )
            .is_err()
        );
        assert!(
            parse_candle_responses(
                vec![Err("upstream failed".to_owned())],
                &request(&["BTCUSDT"], 260)
            )
            .is_err()
        );
    }

    async fn mock_klines(
        State(hits): State<Arc<AtomicUsize>>,
        Query(_query): Query<HashMap<String, String>>,
    ) -> Json<Vec<Vec<Value>>> {
        hits.fetch_add(1, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(20)).await;
        Json(vec![kline(1)])
    }

    async fn mock_historical_klines(
        State(queries): State<Arc<Mutex<Vec<HashMap<String, String>>>>>,
        Query(query): Query<HashMap<String, String>>,
    ) -> Json<Vec<Vec<Value>>> {
        queries.lock().unwrap().push(query);
        Json(vec![kline_at(0, 3_599_999)])
    }

    async fn mock_exchange_error() -> axum::http::StatusCode {
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    }

    #[tokio::test]
    async fn historical_service_sends_older_cursor_and_propagates_exchange_errors() {
        let queries = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/klines", get(mock_historical_klines))
            .with_state(Arc::clone(&queries));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let service = DailyCandleService::new(format!("http://{address}/klines")).unwrap();
        let mut historical = request(&["BTCUSDT"], 10);
        historical.interval = "1h".into();
        historical.start_time_ms = Some(0);
        historical.end_time_ms = Some(7_200_000);
        historical.older_than_open_time_ms = Some(3_600_000);
        let page = service.daily_candles(historical).await.unwrap();
        assert_eq!(page.older_cursor_open_time_ms, None);
        let query = queries.lock().unwrap()[0].clone();
        assert_eq!(query.get("interval").map(String::as_str), Some("1h"));
        assert_eq!(query.get("startTime").map(String::as_str), Some("0"));
        assert_eq!(query.get("endTime").map(String::as_str), Some("3599999"));
        server.abort();

        let app = Router::new().route("/klines", get(mock_exchange_error));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let service = DailyCandleService::new(format!("http://{address}/klines")).unwrap();
        assert!(
            service
                .daily_candles(request(&["BTCUSDT"], 10))
                .await
                .is_err()
        );
        server.abort();
    }

    #[tokio::test]
    async fn candle_cache_coalesces_requests_refreshes_and_evicts_with_a_fixed_cap() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/api/v3/klines", get(mock_klines))
            .with_state(Arc::clone(&hits));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let service = DailyCandleService::new(format!("http://{address}/api/v3/klines")).unwrap();
        let same = request(&["BTCUSDT"], 260);
        let (left, right) = tokio::join!(
            service.daily_candles(same.clone()),
            service.daily_candles(same.clone())
        );
        assert!(left.is_ok() && right.is_ok());
        let initial_id = left.as_ref().unwrap().candles["BTCUSDT"][0]
            .source_record_id
            .clone();
        assert!(!initial_id.is_empty());
        assert_eq!(
            right.as_ref().unwrap().candles["BTCUSDT"][0].source_record_id,
            initial_id
        );
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        let ttl_hit = service.daily_candles(same.clone()).await.unwrap();
        assert_eq!(ttl_hit.candles["BTCUSDT"][0].source_record_id, initial_id);
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        let slot = service.cache_slot("1d:260:None:None:None:BTCUSDT");
        slot.lock().await.as_mut().unwrap().cached_at = Instant::now() - CACHE_TTL;
        let refreshed = service
            .daily_candles(request(&["BTCUSDT"], 260))
            .await
            .unwrap();
        assert_eq!(
            refreshed.candles["BTCUSDT"][0].source_record_id, initial_id,
            "identical refresh must retain source identity"
        );
        assert_eq!(hits.load(Ordering::Relaxed), 2);

        for limit in 1..=CACHE_ENTRY_LIMIT + 2 {
            service
                .daily_candles(request(&["BTCUSDT"], limit))
                .await
                .unwrap();
        }
        assert!(service.cache.lock().unwrap().len() <= CACHE_ENTRY_LIMIT);
        server.abort();
    }

    #[test]
    fn candle_identity_reuses_unchanged_records_and_revises_changed_records() {
        let service =
            DailyCandleService::new_with_epoch("http://localhost", "epoch-a".into()).unwrap();
        let mut first = identity_response(2.0);
        service.assign_source_identities(&mut first).unwrap();
        let first_id = first.candles["BTCUSDT"][0].source_record_id.clone();
        assert_eq!(first.source_epoch, "epoch-a");
        assert!(first.candles["BTCUSDT"][0].revision_of.is_none());

        let mut identical = identity_response(2.0);
        service.assign_source_identities(&mut identical).unwrap();
        assert_eq!(identical.candles["BTCUSDT"][0].source_record_id, first_id);
        assert!(identical.candles["BTCUSDT"][0].revision_of.is_none());

        let mut changed = identity_response(2.5);
        service.assign_source_identities(&mut changed).unwrap();
        let revised = &changed.candles["BTCUSDT"][0];
        assert_ne!(revised.source_record_id, first_id);
        assert!(
            revised.source_record_id.parse::<u64>().unwrap() > first_id.parse::<u64>().unwrap()
        );
        assert_eq!(revised.revision_of.as_deref(), Some(first_id.as_str()));
    }

    #[test]
    fn restarted_service_gets_new_epoch_without_cross_epoch_revision_parent() {
        let mut before_restart = identity_response(2.0);
        DailyCandleService::new_with_epoch("http://localhost", "epoch-before".into())
            .unwrap()
            .assign_source_identities(&mut before_restart)
            .unwrap();

        let mut after_restart = identity_response(2.0);
        DailyCandleService::new_with_epoch("http://localhost", "epoch-after".into())
            .unwrap()
            .assign_source_identities(&mut after_restart)
            .unwrap();

        assert_ne!(before_restart.source_epoch, after_restart.source_epoch);
        assert!(after_restart.candles["BTCUSDT"][0].revision_of.is_none());
        assert_ne!(
            before_restart.candles["BTCUSDT"][0].source_record_id,
            after_restart.candles["BTCUSDT"][0].source_record_id
        );
    }

    #[test]
    fn retained_identity_state_has_a_fixed_capacity() {
        let service =
            DailyCandleService::new_with_epoch("http://localhost", "epoch-bounded".into()).unwrap();
        let mut response = identity_response(2.0);
        let candle = response.candles["BTCUSDT"][0].clone();
        response
            .candles
            .get_mut("BTCUSDT")
            .unwrap()
            .extend((1..=RECORD_IDENTITY_LIMIT).map(|open_time_ms| DailyCandle {
                open_time_ms: open_time_ms as u64,
                close_time_ms: open_time_ms as u64 + 1,
                ..candle.clone()
            }));
        service.assign_source_identities(&mut response).unwrap();
        assert_eq!(
            service.record_identities.lock().unwrap().len(),
            RECORD_IDENTITY_LIMIT
        );
    }
}
