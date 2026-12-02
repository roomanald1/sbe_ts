use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    sync::{Mutex as AsyncMutex, Semaphore},
    time::Instant,
};

const DAILY_INTERVAL: &str = "1d";
const DAILY_LIMIT_MAX: usize = 260;
const SYMBOL_LIMIT: usize = 16;
const CACHE_ENTRY_LIMIT: usize = 16;
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const QUERY_CONCURRENCY: usize = 16;
const HTTP_CONCURRENCY: usize = 8;

#[derive(Clone, Debug, Deserialize)]
pub struct DailyCandleRequest {
    pub symbols: Vec<String>,
    pub interval: String,
    pub limit: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct DailyCandle {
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
    pub fetched_at_ms: u64,
    pub candles: std::collections::BTreeMap<String, Vec<DailyCandle>>,
}

struct CachedResponse {
    cached_at: Instant,
    last_used: Instant,
    response: DailyCandleResponse,
}

pub struct DailyCandleService {
    base_url: String,
    client: reqwest::Client,
    cache: Mutex<HashMap<String, Arc<AsyncMutex<Option<CachedResponse>>>>>,
    query_limiter: Semaphore,
    http_limiter: Semaphore,
}

impl DailyCandleService {
    pub fn new(base_url: impl Into<String>) -> Result<Self> {
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(8))
                .build()?,
            cache: Mutex::new(HashMap::new()),
            query_limiter: Semaphore::new(QUERY_CONCURRENCY),
            http_limiter: Semaphore::new(HTTP_CONCURRENCY),
        })
    }

    pub async fn daily_candles(&self, request: DailyCandleRequest) -> Result<DailyCandleResponse> {
        let _query_permit = self.query_limiter.acquire().await?;
        let symbols = validate_request(&request)?;
        let key = format!(
            "{}:{}:{}",
            request.interval,
            request.limit,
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
        let response = match self.fetch_daily_candles(symbols, request.limit).await {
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
        *cached = Some(CachedResponse {
            cached_at: Instant::now(),
            last_used: Instant::now(),
            response: response.clone(),
        });
        Ok(response)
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
        symbols: Vec<(String, String)>,
        limit: usize,
    ) -> Result<DailyCandleResponse> {
        let responses =
            futures_util::future::join_all(symbols.into_iter().map(|(symbol, pair)| {
                let client = self.client.clone();
                let base_url = self.base_url.clone();
                let limiter = &self.http_limiter;
                async move {
                    let _http_permit =
                        limiter.acquire().await.map_err(|error| error.to_string())?;
                    let url =
                        format!("{base_url}?symbol={pair}&interval={DAILY_INTERVAL}&limit={limit}");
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
        parse_daily_candle_responses(responses)
    }
}

static SERVICE: OnceLock<Arc<DailyCandleService>> = OnceLock::new();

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
        request.interval == DAILY_INTERVAL,
        "unsupported candle interval"
    );
    ensure!(
        (1..=DAILY_LIMIT_MAX).contains(&request.limit),
        "daily candle limit must be between 1 and {DAILY_LIMIT_MAX}"
    );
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

fn parse_daily_candle_responses(
    responses: Vec<std::result::Result<(String, Vec<Vec<Value>>), String>>,
) -> Result<DailyCandleResponse> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64;
    let mut candles_by_symbol = std::collections::BTreeMap::new();
    for response in responses {
        let (symbol, rows) = response.map_err(|error| anyhow::anyhow!(error))?;
        let mut candles = Vec::with_capacity(rows.len());
        for row in rows {
            ensure!(row.len() >= 11, "malformed Binance daily kline row");
            let candle = DailyCandle {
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
        candles.sort_by_key(|candle| candle.close_time_ms);
        ensure!(
            candles
                .windows(2)
                .all(|pair| pair[0].close_time_ms < pair[1].close_time_ms),
            "duplicate or out-of-order Binance daily candles"
        );
        candles_by_symbol.insert(symbol, candles);
    }
    Ok(DailyCandleResponse {
        schema_version: 1,
        source: "binance_spot_rest".to_owned(),
        interval: DAILY_INTERVAL.to_owned(),
        fetched_at_ms: now_ms,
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
        }
    }

    fn kline(close_time_ms: u64) -> Vec<Value> {
        serde_json::json!([
            0,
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
    fn daily_parser_keeps_only_completed_full_ohlcv_candles_and_fails_closed() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let response = parse_daily_candle_responses(vec![Ok((
            "BTCUSDT".to_owned(),
            vec![kline(1), kline(now + 60_000)],
        ))])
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
            parse_daily_candle_responses(vec![Ok(("BTCUSDT".to_owned(), vec![vec![]]))]).is_err()
        );
        assert!(parse_daily_candle_responses(vec![Err("upstream failed".to_owned())]).is_err());
    }

    async fn mock_klines(
        State(hits): State<Arc<AtomicUsize>>,
        Query(_query): Query<HashMap<String, String>>,
    ) -> Json<Vec<Vec<Value>>> {
        hits.fetch_add(1, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(20)).await;
        Json(vec![kline(1)])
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
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        service.daily_candles(same).await.unwrap();
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        let slot = service.cache_slot("1d:260:BTCUSDT");
        slot.lock().await.as_mut().unwrap().cached_at = Instant::now() - CACHE_TTL;
        service
            .daily_candles(request(&["BTCUSDT"], 260))
            .await
            .unwrap();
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
}
