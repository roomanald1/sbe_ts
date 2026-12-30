//! Request-response clients for application services. These calls use RSocket
//! so domain traffic does not depend on the HTTP listener used by browsers and
//! operational tooling.

use anyhow::Context;
use rsocket_rust::{Client, prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::WebsocketClientTransport;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex as StdMutex, OnceLock},
    time::Duration,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcRequest {
    pub method: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcResponse {
    pub status: u16,
    pub body: Value,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
struct FeedCandleEnvelope {
    schema_version: u16,
    source: String,
    interval: String,
    fetched_at_ms: u64,
    source_epoch: String,
    candles: BTreeMap<String, Vec<FeedCandle>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct FeedCandle {
    source_record_id: String,
    #[serde(default)]
    revision_of: Option<String>,
    open_time_ms: u64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    base_volume: f64,
    quote_volume: f64,
    close_time_ms: u64,
    trade_count: u64,
    taker_buy_base_volume: f64,
    taker_buy_quote_volume: f64,
}

#[derive(Clone, Debug)]
pub struct ConfiguredCandleSeries {
    pub symbol: String,
    pub timeframe: String,
    pub candles: Vec<strategy::ConfiguredCandle>,
    pub source_record_ids: Vec<String>,
    pub revision_of: Vec<Option<String>>,
    pub source_epoch: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConfiguredCandidateInstrumentFilter {
    pub symbol: String,
    pub instrument_type: String,
    pub status: String,
    pub tick_size: String,
    pub lot_size: String,
    pub minimum_size: String,
}

const INSIGHTS_ROUTE_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const INSIGHTS_ROUTE_DEFAULT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);
// Insights can wait up to 30 seconds for FeedHandlers; reserve bounded
// transport and serialization headroom beyond that downstream deadline.
const QEPR_CANDLE_ROUTE_RESPONSE_TIMEOUT: Duration = Duration::from_secs(35);

fn insights_route_response_timeout(path: &str) -> Duration {
    match path.split('?').next().unwrap_or(path) {
        "/internal/strategy/configured-candidate-candles" => QEPR_CANDLE_ROUTE_RESPONSE_TIMEOUT,
        _ => INSIGHTS_ROUTE_DEFAULT_RESPONSE_TIMEOUT,
    }
}

const CANDIDATE_CANDLE_MAX_STALENESS_MS: u64 = 301_000;
const CANDIDATE_CANDLE_MAX_LIMIT: usize = 1_000;
const CANDIDATE_CANDLE_MAX_RANGE_MS: u64 = 365 * 24 * 60 * 60 * 1_000;

pub async fn configured_candidate_candle_series(
    symbols: &[String],
    timeframe: &str,
    limit: usize,
    now_ms: u64,
) -> anyhow::Result<Vec<ConfiguredCandleSeries>> {
    anyhow::ensure!(
        !symbols.is_empty(),
        "at least one candidate symbol is required"
    );
    anyhow::ensure!(
        (1..=CANDIDATE_CANDLE_MAX_LIMIT).contains(&limit),
        "candidate candle limit is outside the FeedHandlers contract"
    );
    let interval_ms = configured_interval_ms(timeframe)?;
    let anchor_ms = configured_interval_open_at_or_before(now_ms, timeframe, interval_ms);
    let latest_closed_open_ms = anchor_ms.saturating_sub(interval_ms);
    let range_limit = (CANDIDATE_CANDLE_MAX_RANGE_MS / interval_ms).max(1) as usize;
    let limit = limit.min(range_limit);
    let start_time_ms = latest_closed_open_ms
        .saturating_sub((limit.saturating_sub(1) as u64).saturating_mul(interval_ms));
    let canonical_to_feed = symbols
        .iter()
        .map(|symbol| configured_candidate_feed_symbol(symbol))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let feed_symbols = canonical_to_feed
        .iter()
        .map(|(_, symbol)| symbol.clone())
        .collect::<Vec<_>>();
    anyhow::ensure!(
        feed_symbols.iter().collect::<BTreeSet<_>>().len() == feed_symbols.len(),
        "candidate symbols collide after FeedHandlers symbol normalization"
    );
    let endpoint = std::env::var("FEED_HANDLERS_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://127.0.0.1:10001".to_owned());
    static REQUEST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let request = strategy::ScoutCoordinatorRouteCommand {
        request_id: format!(
            "autotrader-candidate-candles-{}",
            REQUEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ),
        strategy: None,
        method: strategy::ScoutWorkerHttpMethod::Post,
        path: "/internal/market/candles".into(),
        payload: serde_json::json!({
            "symbols": feed_symbols,
            "interval": timeframe,
            "limit": limit,
            "start_time_ms": start_time_ms,
            "end_time_ms": latest_closed_open_ms
        }),
    };
    let response = strategy::request_scout_service_route_with_timeouts(
        &endpoint,
        &request,
        std::time::Duration::from_secs(3),
        std::time::Duration::from_secs(30),
    )
    .await?;
    anyhow::ensure!(
        response.status == 200,
        "FeedHandlers candle route returned status {}",
        response.status
    );
    let envelope: FeedCandleEnvelope = serde_json::from_value(response.body)?;
    // `now_ms` anchors the requested completed-candle window before the
    // network call. FeedHandlers stamps `fetched_at_ms` when it builds the
    // response, so compare that timestamp with receive-time rather than the
    // earlier request anchor (which would reject every ordinary network delay
    // as a future-dated response).
    // Production validates against the wall-clock receive time. Unit and
    // lifecycle tests use a deterministic virtual execution clock; in those
    // builds the FeedHandlers fixture stamps its response at that same virtual
    // time, so validate freshness against the simulated receive-time anchor.
    #[cfg(test)]
    let response_received_at_ms = now_ms;
    #[cfg(not(test))]
    let response_received_at_ms = unix_now_ms();
    validate_configured_candle_envelope(
        envelope,
        &canonical_to_feed,
        timeframe,
        interval_ms,
        response_received_at_ms,
    )
}

/// Fetches the exact exchange-published instrument filters from FeedHandlers'
/// catalog route. Strict QEPR sizing uses this source before creating a durable
/// reservation; unavailable or non-live filters are not guessed locally.
pub async fn configured_candidate_instrument_filter(
    symbol: &str,
    instrument_type: &str,
) -> anyhow::Result<ConfiguredCandidateInstrumentFilter> {
    anyhow::ensure!(
        symbol.contains('-') && !symbol.trim().is_empty(),
        "candidate instrument symbol is not canonical"
    );
    anyhow::ensure!(
        matches!(
            instrument_type,
            "SPOT" | "MARGIN" | "SWAP" | "FUTURES" | "OPTION"
        ),
        "unsupported candidate instrument type"
    );
    let endpoint = std::env::var("FEED_HANDLERS_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://127.0.0.1:10001".to_owned());
    let client = tokio::time::timeout(Duration::from_secs(2), pooled_client(&endpoint))
        .await
        .context("FeedHandlers instrument catalog connection timed out")??;
    let response = tokio::time::timeout(
        Duration::from_secs(3),
        client.request_response(
            Payload::builder()
                .set_data(format!("instruments:list:{instrument_type}").into_bytes())
                .build(),
        ),
    )
    .await;
    let payload = match response {
        Ok(Ok(Some(payload))) => payload,
        Ok(Ok(None)) => {
            invalidate_client(&endpoint, &client);
            anyhow::bail!("FeedHandlers instrument catalog returned an empty response");
        }
        Ok(Err(error)) => {
            invalidate_client(&endpoint, &client);
            return Err(error).context("FeedHandlers instrument catalog request failed");
        }
        Err(_) => {
            invalidate_client(&endpoint, &client);
            anyhow::bail!("FeedHandlers instrument catalog timed out");
        }
    };
    let bytes = payload
        .data()
        .context("FeedHandlers instrument catalog response had no data")?;
    let body: Value = serde_json::from_slice(bytes.as_ref())
        .context("FeedHandlers instrument catalog response was invalid JSON")?;
    let instruments = body["instruments"]
        .as_array()
        .context("FeedHandlers instrument catalog omitted instrument rows")?;
    let instrument = instruments
        .iter()
        .find(|item| {
            item["symbol"].as_str() == Some(symbol)
                && item["instType"].as_str() == Some(instrument_type)
        })
        .with_context(|| {
            format!("FeedHandlers has no {instrument_type} instrument filter for {symbol}")
        })?;
    let filter = ConfiguredCandidateInstrumentFilter {
        symbol: symbol.to_owned(),
        instrument_type: instrument["instType"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        status: instrument["state"].as_str().unwrap_or_default().to_owned(),
        tick_size: instrument["tickSz"].as_str().unwrap_or_default().to_owned(),
        lot_size: instrument["lotSz"].as_str().unwrap_or_default().to_owned(),
        minimum_size: instrument["minSz"].as_str().unwrap_or_default().to_owned(),
    };
    anyhow::ensure!(
        filter.status == "live",
        "candidate instrument {symbol} is not live in FeedHandlers filters"
    );
    anyhow::ensure!(
        !filter.tick_size.is_empty()
            && !filter.lot_size.is_empty()
            && !filter.minimum_size.is_empty(),
        "candidate instrument {symbol} has incomplete FeedHandlers filters"
    );
    Ok(filter)
}

/// Retrieves the same bounded, identity-bearing completed-candle contract via
/// Insights. QEPR observation uses this read-only route instead of calling
/// FeedHandlers directly; order and position paths keep their existing client.
pub async fn insights_configured_candidate_candle_series(
    symbols: &[String],
    timeframe: &str,
    limit: usize,
    now_ms: u64,
) -> anyhow::Result<Vec<ConfiguredCandleSeries>> {
    anyhow::ensure!(
        !symbols.is_empty(),
        "at least one candidate symbol is required"
    );
    anyhow::ensure!(
        (1..=CANDIDATE_CANDLE_MAX_LIMIT).contains(&limit),
        "candidate candle limit is outside the Insights contract"
    );
    let interval_ms = configured_interval_ms(timeframe)?;
    let anchor_ms = configured_interval_open_at_or_before(now_ms, timeframe, interval_ms);
    let latest_closed_open_ms = anchor_ms.saturating_sub(interval_ms);
    let range_limit = (CANDIDATE_CANDLE_MAX_RANGE_MS / interval_ms).max(1) as usize;
    let limit = limit.min(range_limit);
    let start_time_ms = latest_closed_open_ms
        .saturating_sub((limit.saturating_sub(1) as u64).saturating_mul(interval_ms));
    let canonical_to_feed = symbols
        .iter()
        .map(|symbol| configured_candidate_feed_symbol(symbol))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let feed_symbols = canonical_to_feed
        .iter()
        .map(|(_, symbol)| symbol.clone())
        .collect::<Vec<_>>();
    anyhow::ensure!(
        feed_symbols.iter().collect::<BTreeSet<_>>().len() == feed_symbols.len(),
        "candidate symbols collide after FeedHandlers symbol normalization"
    );
    let response = insights_request(
        "POST",
        "/internal/strategy/configured-candidate-candles",
        Some(serde_json::json!({
            "symbols": feed_symbols,
            "interval": timeframe,
            "limit": limit,
            "start_time_ms": start_time_ms,
            "end_time_ms": latest_closed_open_ms
        })),
    )
    .await
    .context("QEPR completed-candle Insights route failed")?;
    anyhow::ensure!(
        response.status == 200,
        "Insights configured-candidate candle route returned status {}: {}",
        response.status,
        bounded_route_response_body(&response.body)
    );
    let envelope: FeedCandleEnvelope = serde_json::from_value(response.body).context(
        "Insights configured-candidate candle response did not match the candle contract",
    )?;
    validate_configured_candle_envelope(
        envelope,
        &canonical_to_feed,
        timeframe,
        interval_ms,
        unix_now_ms(),
    )
}

fn bounded_route_response_body(body: &Value) -> String {
    let detail = match body {
        Value::String(value) => value.clone(),
        value => value.to_string(),
    };
    detail.chars().take(1_024).collect()
}

fn configured_candidate_feed_symbol(symbol: &str) -> anyhow::Result<(String, String)> {
    let canonical = strategy::canonical_qepr_candle_symbol(symbol)
        .ok_or_else(|| anyhow::anyhow!("candidate candle symbol is not allowed: {symbol}"))?;
    Ok((symbol.to_owned(), canonical.replace('-', "")))
}

fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn validate_configured_candle_envelope(
    envelope: FeedCandleEnvelope,
    canonical_to_feed: &[(String, String)],
    timeframe: &str,
    interval_ms: u64,
    now_ms: u64,
) -> anyhow::Result<Vec<ConfiguredCandleSeries>> {
    anyhow::ensure!(
        envelope.schema_version == 1,
        "unsupported FeedHandlers candle schema"
    );
    anyhow::ensure!(
        envelope.source == "binance_spot_rest",
        "unexpected FeedHandlers candle source"
    );
    anyhow::ensure!(
        envelope.interval == timeframe,
        "FeedHandlers returned a different interval"
    );
    anyhow::ensure!(
        !envelope.source_epoch.trim().is_empty(),
        "FeedHandlers source epoch is missing"
    );
    let response_age_ms = now_ms.saturating_sub(envelope.fetched_at_ms);
    let response_future_by_ms = envelope.fetched_at_ms.saturating_sub(now_ms);
    anyhow::ensure!(
        response_future_by_ms == 0 && response_age_ms <= CANDIDATE_CANDLE_MAX_STALENESS_MS,
        "FeedHandlers candle response is stale or future-dated: fetched_at_ms={} now_ms={} age_ms={} future_by_ms={} max_staleness_ms={}",
        envelope.fetched_at_ms,
        now_ms,
        response_age_ms,
        response_future_by_ms,
        CANDIDATE_CANDLE_MAX_STALENESS_MS
    );

    let mut result = Vec::with_capacity(canonical_to_feed.len());
    let mut response_identities = BTreeMap::<String, (String, FeedCandle)>::new();
    for (canonical_symbol, feed_symbol) in canonical_to_feed {
        let rows = envelope.candles.get(feed_symbol).ok_or_else(|| {
            anyhow::anyhow!("FeedHandlers omitted requested candle series for {feed_symbol}")
        })?;
        let mut source_record_ids = Vec::with_capacity(rows.len());
        let mut revisions = Vec::with_capacity(rows.len());
        let mut candles = Vec::with_capacity(rows.len());
        let mut previous_open_time_ms = None;
        for row in rows {
            let _reported_trade_count = row.trade_count;
            anyhow::ensure!(
                !row.source_record_id.trim().is_empty(),
                "FeedHandlers candle identity is missing"
            );
            let source_identity = format!("{}:{}", envelope.source_epoch, row.source_record_id);
            if let Some((previous_symbol, previous_row)) = response_identities.get(&source_identity)
            {
                anyhow::ensure!(
                    previous_symbol == canonical_symbol && previous_row == row,
                    "source candle identity was reused for different data"
                );
                continue;
            }
            anyhow::ensure!(
                row.close_time_ms < envelope.fetched_at_ms,
                "FeedHandlers included an incomplete candle"
            );
            anyhow::ensure!(
                row.close_time_ms
                    == row
                        .open_time_ms
                        .saturating_add(interval_ms)
                        .saturating_sub(1),
                "FeedHandlers candle close does not match requested interval"
            );
            anyhow::ensure!(
                [row.open, row.high, row.low, row.close]
                    .iter()
                    .all(|price| price.is_finite() && *price > 0.0)
                    && row.high >= row.open.max(row.close)
                    && row.low <= row.open.min(row.close)
                    && row.high >= row.low
                    && [
                        row.base_volume,
                        row.quote_volume,
                        row.taker_buy_base_volume,
                        row.taker_buy_quote_volume,
                    ]
                    .iter()
                    .all(|volume| volume.is_finite() && *volume >= 0.0),
                "FeedHandlers returned malformed OHLCV"
            );
            if let Some(previous) = previous_open_time_ms {
                anyhow::ensure!(
                    row.open_time_ms > previous,
                    "FeedHandlers candles are duplicate or out of order"
                );
                anyhow::ensure!(
                    row.open_time_ms == previous.saturating_add(interval_ms),
                    "FeedHandlers candle series has a continuity gap"
                );
            }
            previous_open_time_ms = Some(row.open_time_ms);
            response_identities.insert(source_identity, (canonical_symbol.clone(), row.clone()));
            source_record_ids.push(row.source_record_id.clone());
            revisions.push(row.revision_of.clone());
            candles.push(strategy::ConfiguredCandle {
                open_time_ms: row.open_time_ms,
                // FeedHandlers follows Binance's inclusive close timestamp;
                // Strategy's causal series contract uses the exclusive boundary.
                close_time_ms: row.close_time_ms.saturating_add(1),
                open: row.open,
                high: row.high,
                low: row.low,
                close: row.close,
                volume: row.base_volume,
            });
        }
        anyhow::ensure!(
            !candles.is_empty(),
            "FeedHandlers returned no completed candles for {feed_symbol}"
        );
        result.push(ConfiguredCandleSeries {
            symbol: canonical_symbol.clone(),
            timeframe: timeframe.to_owned(),
            candles,
            source_record_ids,
            revision_of: revisions,
            source_epoch: envelope.source_epoch.clone(),
        });
    }
    // A single multi-symbol response is one synchronized evaluation snapshot.
    // Do not allow a reference symbol to silently lag/lead the primary series;
    // downstream strategy evaluation relies on exact completed-candle identity.
    if let Some(first) = result.first() {
        let expected_closes = first
            .candles
            .iter()
            .map(|candle| candle.close_time_ms)
            .collect::<Vec<_>>();
        for series in result.iter().skip(1) {
            let actual_closes = series
                .candles
                .iter()
                .map(|candle| candle.close_time_ms)
                .collect::<Vec<_>>();
            anyhow::ensure!(
                actual_closes == expected_closes,
                "FeedHandlers returned misaligned completed candles for {}",
                series.symbol
            );
        }
    }
    Ok(result)
}

fn configured_interval_ms(timeframe: &str) -> anyhow::Result<u64> {
    let (amount, unit) = if let Some(value) = timeframe.strip_suffix('m') {
        (value, 60_000_u64)
    } else if let Some(value) = timeframe.strip_suffix('h') {
        (value, 3_600_000_u64)
    } else if let Some(value) = timeframe.strip_suffix('d') {
        (value, 86_400_000_u64)
    } else if let Some(value) = timeframe.strip_suffix('w') {
        (value, 604_800_000_u64)
    } else {
        anyhow::bail!("unsupported configured candidate timeframe {timeframe}")
    };
    let amount = amount.parse::<u64>()?;
    anyhow::ensure!(amount > 0, "candidate candle timeframe must be positive");
    amount
        .checked_mul(unit)
        .ok_or_else(|| anyhow::anyhow!("candidate candle timeframe overflow"))
}

fn configured_interval_open_at_or_before(now_ms: u64, timeframe: &str, interval_ms: u64) -> u64 {
    let remainder = now_ms % interval_ms;
    if timeframe == "1w" {
        const BINANCE_WEEK_ANCHOR_MS: u64 = 4 * 24 * 60 * 60 * 1_000;
        if remainder >= BINANCE_WEEK_ANCHOR_MS {
            now_ms.saturating_sub(remainder - BINANCE_WEEK_ANCHOR_MS)
        } else {
            now_ms.saturating_sub(remainder + interval_ms - BINANCE_WEEK_ANCHOR_MS)
        }
    } else {
        now_ms.saturating_sub(remainder)
    }
}

pub async fn request(endpoint: &str, request: &RpcRequest) -> anyhow::Result<RpcResponse> {
    if request.method.eq_ignore_ascii_case("GET")
        && request.path.split('?').next() == Some("/internal/monitoring-metrics")
    {
        return request_with_recovery(
            endpoint,
            request,
            Duration::from_secs(2),
            Duration::from_secs(3),
            2,
        )
        .await
        .context("AutoTrader monitoring metrics RSocket request failed");
    }
    request_with_timeouts(
        endpoint,
        request,
        Duration::from_secs(5),
        Duration::from_secs(10),
    )
    .await
}

async fn request_with_recovery(
    endpoint: &str,
    request: &RpcRequest,
    connect_timeout: Duration,
    response_timeout: Duration,
    attempts: usize,
) -> anyhow::Result<RpcResponse> {
    anyhow::ensure!(
        attempts > 0,
        "RSocket request must allow at least one attempt"
    );
    let mut last_error = None;
    for attempt in 1..=attempts {
        match request_with_timeouts(endpoint, request, connect_timeout, response_timeout).await {
            Ok(response) => return Ok(response),
            Err(error) => {
                if attempt == attempts {
                    crate::service_log!(
                        "ERROR",
                        "AutoTrader RSocket request failed after {attempt} attempts: {error:#}"
                    );
                    return Err(error).with_context(|| {
                        format!("RSocket request failed after {attempt} attempts")
                    });
                }
                crate::service_log!(
                    "WARN",
                    "AutoTrader RSocket attempt {attempt}/{attempts} failed; retrying with a fresh pooled connection: {error:#}"
                );
                last_error = Some(error);
            }
        }
    }
    Err(last_error.expect("attempts is nonzero"))
}

async fn request_with_timeouts(
    endpoint: &str,
    request: &RpcRequest,
    connect_timeout: Duration,
    response_timeout: Duration,
) -> anyhow::Result<RpcResponse> {
    anyhow::ensure!(
        endpoint.starts_with("ws://") || endpoint.starts_with("wss://"),
        "RSocket endpoint must use ws or wss"
    );
    let client = tokio::time::timeout(connect_timeout, pooled_client(endpoint))
        .await
        .with_context(|| {
            format!("application service connection timed out after {connect_timeout:?}")
        })??;
    let response = tokio::time::timeout(
        response_timeout,
        client.request_response(
            Payload::builder()
                .set_data(serde_json::to_vec(request)?)
                .build(),
        ),
    )
    .await;
    let payload = match response {
        Ok(Ok(Some(payload))) => payload,
        Ok(Ok(None)) => {
            invalidate_client(endpoint, &client);
            anyhow::bail!("application service returned an empty RSocket response");
        }
        Ok(Err(error)) => {
            invalidate_client(endpoint, &client);
            return Err(error).context("application service RSocket request failed");
        }
        Err(_) => {
            invalidate_client(endpoint, &client);
            anyhow::bail!(
                "application service RSocket request timed out after {response_timeout:?}"
            );
        }
    };
    let bytes = payload
        .data()
        .context("application service RSocket response had no data")?;
    let response: RpcResponse = serde_json::from_slice(bytes.as_ref())
        .context("application service RSocket response was invalid")?;
    Ok(response)
}

pub async fn push_live_profile_set(
    endpoint: &str,
    profile_set: &strategy::LiveStrategyProfileSet,
) -> anyhow::Result<()> {
    let client = tokio::time::timeout(Duration::from_secs(2), pooled_client(endpoint))
        .await
        .context("live worker RSocket connection timed out")??;
    let payload = Payload::builder()
        .set_data(serde_json::to_vec(
            &strategy::LiveStrategySocketRequest::UpdateProfiles(profile_set.clone()),
        )?)
        .build();
    let response = match tokio::time::timeout(
        Duration::from_secs(2),
        client.request_response(payload),
    )
    .await
    {
        Ok(Ok(Some(response))) => response,
        Ok(Ok(None)) => {
            invalidate_client(endpoint, &client);
            anyhow::bail!("live worker returned an empty profile acknowledgement");
        }
        Ok(Err(error)) => {
            invalidate_client(endpoint, &client);
            return Err(error).context("live worker RSocket profile push failed");
        }
        Err(_) => {
            invalidate_client(endpoint, &client);
            anyhow::bail!("live worker RSocket profile push timed out");
        }
    };
    let result: strategy::LiveStrategySocketResponse = serde_json::from_slice(
        response
            .data()
            .context("live worker profile acknowledgement had no data")?
            .as_ref(),
    )
    .context("live worker profile acknowledgement was invalid")?;
    match result {
        strategy::LiveStrategySocketResponse::ProfilesApplied {
            strategy,
            set_version,
        } if strategy == profile_set.strategy && set_version == profile_set.set_version => Ok(()),
        strategy::LiveStrategySocketResponse::Rejected { status, detail } => {
            anyhow::bail!("live worker rejected profile set with status {status}: {detail}")
        }
        _ => anyhow::bail!("live worker acknowledged the wrong profile set"),
    }
}

type RpcClientPool = HashMap<String, Arc<Client>>;
type RpcConnectionLockPool = HashMap<String, Arc<tokio::sync::Mutex<()>>>;

fn rpc_client_pool() -> &'static StdMutex<RpcClientPool> {
    static CLIENTS: OnceLock<StdMutex<RpcClientPool>> = OnceLock::new();
    CLIENTS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn rpc_connection_lock_pool() -> &'static StdMutex<RpcConnectionLockPool> {
    static CONNECTION_LOCKS: OnceLock<StdMutex<RpcConnectionLockPool>> = OnceLock::new();
    CONNECTION_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn rpc_connection_lock(endpoint: &str) -> Arc<tokio::sync::Mutex<()>> {
    rpc_connection_lock_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(endpoint.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

#[cfg(test)]
pub fn clear_rpc_client_pool_for_tests() {
    let _pool_lock = rpc_client_pool_test_lock();
    rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    rpc_connection_lock_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

#[cfg(test)]
fn rpc_client_pool_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<StdMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| StdMutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn pooled_client(endpoint: &str) -> anyhow::Result<Arc<Client>> {
    if let Some(client) = rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(endpoint)
        .cloned()
    {
        return Ok(client);
    }
    // Serialize only cold connection establishment per endpoint. Without
    // this second check under the async lock, a burst of first requests can
    // each open a socket before one winner is installed in the shared pool.
    let connection_lock = rpc_connection_lock(endpoint);
    let _connecting = connection_lock.lock().await;
    if let Some(client) = rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(endpoint)
        .cloned()
    {
        return Ok(client);
    }
    let connected = Arc::new(
        RSocketFactory::connect()
            .transport(WebsocketClientTransport::from(endpoint))
            .acceptor(Box::new(|| Box::new(EchoRSocket)))
            .start()
            .await
            .with_context(|| format!("could not connect to application service at {endpoint}"))?,
    );
    rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(endpoint.to_owned(), Arc::clone(&connected));
    Ok(connected)
}

fn invalidate_client(endpoint: &str, failed_client: &Arc<Client>) {
    let mut clients = rpc_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if clients
        .get(endpoint)
        .is_some_and(|client| Arc::ptr_eq(client, failed_client))
    {
        clients.remove(endpoint);
    }
}

pub async fn position_request(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<RpcResponse> {
    let endpoint = std::env::var("POSITION_MANAGEMENT_RSOCKET_URL")
        .context("POSITION_MANAGEMENT_RSOCKET_URL is required")?;
    position_request_at(&endpoint, method, path, body).await
}

pub async fn position_request_at(
    endpoint: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<RpcResponse> {
    request(
        &endpoint,
        &RpcRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body,
        },
    )
    .await
}

pub async fn position_get(path: &str) -> anyhow::Result<Value> {
    let endpoint = std::env::var("POSITION_MANAGEMENT_RSOCKET_URL")
        .context("POSITION_MANAGEMENT_RSOCKET_URL is required")?;
    position_get_at(&endpoint, path).await
}

pub async fn execution_get(path: &str) -> anyhow::Result<Value> {
    let endpoint = std::env::var("PAPER_EXCHANGE_RSOCKET_URL")
        .context("PAPER_EXCHANGE_RSOCKET_URL is required")?;
    execution_get_at(
        &endpoint,
        path,
        Duration::from_secs(5),
        Duration::from_secs(10),
        2,
    )
    .await
}

pub(crate) async fn execution_get_at(
    endpoint: &str,
    path: &str,
    connect_timeout: Duration,
    response_timeout: Duration,
    attempts: usize,
) -> anyhow::Result<Value> {
    let response = request_with_recovery(
        endpoint,
        &RpcRequest {
            method: "GET".into(),
            path: path.into(),
            body: None,
        },
        connect_timeout,
        response_timeout,
        attempts,
    )
    .await
    .context("Paper Exchange market-data RSocket request failed")?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Paper Exchange returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

pub async fn position_get_at(endpoint: &str, path: &str) -> anyhow::Result<Value> {
    let response = request(
        endpoint,
        &RpcRequest {
            method: "GET".into(),
            path: path.into(),
            body: None,
        },
    )
    .await?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Position Management returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

/// Submit a Position Management mutation to an explicit service endpoint.
/// This is additive to the environment-routed helpers and is intended for
/// isolated service instances in deterministic test harnesses.
pub async fn position_send_at(
    endpoint: &str,
    method: &str,
    path: &str,
    body: Value,
) -> anyhow::Result<Value> {
    let response = position_request_at(endpoint, method, path, Some(body)).await?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Position Management returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

pub async fn position_send(method: &str, path: &str, body: Value) -> anyhow::Result<Value> {
    let response = position_request(method, path, Some(body)).await?;
    anyhow::ensure!(
        (200..300).contains(&response.status),
        "Position Management returned status {}: {}",
        response.status,
        response.body
    );
    Ok(response.body)
}

pub async fn insights_request(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<RpcResponse> {
    static REQUEST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let endpoint = std::env::var("INSIGHTS_RPC_RSOCKET_URL")
        .context("INSIGHTS_RPC_RSOCKET_URL is required")?;
    let request_id = format!(
        "autotrader-insights-rpc-{}",
        REQUEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let response = strategy::request_scout_service_route_with_timeouts(
        &endpoint,
        &strategy::ScoutCoordinatorRouteCommand {
            request_id: request_id.clone(),
            strategy: None,
            method: scout_worker_method(method)?,
            path: path.to_owned(),
            payload: body.unwrap_or(Value::Null),
        },
        INSIGHTS_ROUTE_CONNECT_TIMEOUT,
        insights_route_response_timeout(path),
    )
    .await
    .with_context(|| format!("Insights RSocket request {request_id} to {path} failed"))?;
    Ok(RpcResponse {
        status: response.status,
        body: response.body,
        headers: std::collections::BTreeMap::new(),
    })
}

pub async fn insights_browser_request(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<RpcResponse> {
    let endpoint = std::env::var("INSIGHTS_BROWSER_RSOCKET_URL")
        .context("INSIGHTS_BROWSER_RSOCKET_URL is required")?;
    request(
        &endpoint,
        &RpcRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body,
        },
    )
    .await
}

fn scout_worker_method(method: &str) -> anyhow::Result<strategy::ScoutWorkerHttpMethod> {
    match method {
        "GET" => Ok(strategy::ScoutWorkerHttpMethod::Get),
        "POST" => Ok(strategy::ScoutWorkerHttpMethod::Post),
        "PUT" => Ok(strategy::ScoutWorkerHttpMethod::Put),
        "DELETE" => Ok(strategy::ScoutWorkerHttpMethod::Delete),
        _ => anyhow::bail!("unsupported Insights service method {method}"),
    }
}

pub async fn learning_request(
    method: strategy::ScoutWorkerHttpMethod,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<strategy::ScoutCoordinatorRouteResult> {
    static REQUEST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let endpoint =
        std::env::var("LEARNING_RSOCKET_URL").context("LEARNING_RSOCKET_URL is required")?;
    strategy::request_learning_route(
        &endpoint,
        &strategy::ScoutCoordinatorRouteCommand {
            request_id: format!(
                "autotrader-rpc-{}",
                REQUEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
            strategy: None,
            method,
            path: path.to_owned(),
            payload: body.unwrap_or(Value::Null),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_candidate_candle_route_waits_longer_than_feed_handlers_bound() {
        assert_eq!(
            insights_route_response_timeout("/internal/strategy/configured-candidate-candles"),
            Duration::from_secs(35)
        );
        assert_eq!(
            insights_route_response_timeout(
                "/internal/strategy/configured-candidate-candles?candidate=DAY001"
            ),
            Duration::from_secs(35)
        );
        assert_eq!(
            insights_route_response_timeout("/internal/process-epoch"),
            Duration::from_secs(2)
        );
    }

    #[test]
    fn route_response_diagnostic_is_bounded_and_keeps_backend_text() {
        assert_eq!(
            bounded_route_response_body(&Value::String(
                "configured candidate market data unavailable: candle cache miss".into()
            )),
            "configured candidate market data unavailable: candle cache miss"
        );
        assert_eq!(
            bounded_route_response_body(&Value::String("x".repeat(2_000))).len(),
            1_024
        );
    }

    fn candle(open_time_ms: u64, id: &str) -> FeedCandle {
        FeedCandle {
            source_record_id: id.to_owned(),
            revision_of: None,
            open_time_ms,
            open: 10.0,
            high: 12.0,
            low: 9.0,
            close: 11.0,
            base_volume: 5.0,
            quote_volume: 55.0,
            close_time_ms: open_time_ms + 899_999,
            trade_count: 2,
            taker_buy_base_volume: 2.0,
            taker_buy_quote_volume: 22.0,
        }
    }

    #[test]
    fn configured_candidate_feed_mapping_preserves_research_identity() {
        assert_eq!(
            configured_candidate_feed_symbol("BTCUSDT").unwrap(),
            ("BTCUSDT".to_owned(), "BTCUSDT".to_owned())
        );
        assert_eq!(
            configured_candidate_feed_symbol("BTC-USDT").unwrap(),
            ("BTC-USDT".to_owned(), "BTCUSDT".to_owned())
        );
        assert!(configured_candidate_feed_symbol("BTC-USDC").is_err());
        assert_eq!(
            configured_candidate_feed_symbol("DOTUSDT").unwrap(),
            ("DOTUSDT".to_owned(), "DOTUSDT".to_owned())
        );
        assert_eq!(
            configured_candidate_feed_symbol("BCHUSDT").unwrap(),
            ("BCHUSDT".to_owned(), "BCHUSDT".to_owned())
        );
    }

    fn candle_envelope(candles: Vec<FeedCandle>, fetched_at_ms: u64) -> FeedCandleEnvelope {
        FeedCandleEnvelope {
            schema_version: 1,
            source: "binance_spot_rest".to_owned(),
            interval: "15m".to_owned(),
            fetched_at_ms,
            source_epoch: "epoch-1".to_owned(),
            candles: BTreeMap::from([("BTCUSDT".to_owned(), candles)]),
        }
    }

    #[test]
    fn configured_candle_validation_deduplicates_source_identity_and_uses_exclusive_close() {
        let result = validate_configured_candle_envelope(
            candle_envelope(vec![candle(0, "record-0"), candle(0, "record-0")], 900_100),
            &[("BTC-USDT".to_owned(), "BTCUSDT".to_owned())],
            "15m",
            900_000,
            900_100,
        )
        .unwrap();

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].candles.len(), 1);
        assert_eq!(result[0].candles[0].close_time_ms, 900_000);
        assert_eq!(result[0].source_record_ids, vec!["record-0"]);
    }

    #[test]
    fn configured_candle_validation_accepts_fresh_response_after_request_anchor() {
        // The request window was anchored at 900_000ms, while the server
        // stamped its response at 900_100ms. By receive time it is fresh, not
        // future-dated; a truly future response is still rejected.
        let envelope = candle_envelope(vec![candle(0, "record-0")], 900_100);
        let canonical = [("BTC-USDT".to_owned(), "BTCUSDT".to_owned())];
        assert!(
            validate_configured_candle_envelope(
                envelope.clone(),
                &canonical,
                "15m",
                900_000,
                901_200,
            )
            .is_ok()
        );
        assert!(
            validate_configured_candle_envelope(envelope, &canonical, "15m", 900_000, 900_000,)
                .is_err()
        );
    }

    #[test]
    fn configured_candle_validation_rejects_stale_incomplete_and_gapped_series() {
        let canonical = [("BTC-USDT".to_owned(), "BTCUSDT".to_owned())];
        assert!(
            validate_configured_candle_envelope(
                candle_envelope(vec![candle(0, "old")], 900_100),
                &canonical,
                "15m",
                900_000,
                400_000,
            )
            .is_err()
        );
        assert!(
            validate_configured_candle_envelope(
                candle_envelope(vec![candle(0, "incomplete")], 899_999),
                &canonical,
                "15m",
                900_000,
                900_100,
            )
            .is_err()
        );
        assert!(
            validate_configured_candle_envelope(
                candle_envelope(
                    vec![candle(0, "first"), candle(1_800_000, "gap")],
                    2_000_000
                ),
                &canonical,
                "15m",
                900_000,
                2_000_000,
            )
            .is_err()
        );
    }

    #[test]
    fn configured_candle_validation_requires_exact_multi_symbol_alignment() {
        let canonical = [
            ("BTC-USDT".to_owned(), "BTCUSDT".to_owned()),
            ("ETH-USDT".to_owned(), "ETHUSDT".to_owned()),
        ];
        let mut aligned = candle_envelope(
            vec![candle(0, "btc-0"), candle(900_000, "btc-1")],
            1_800_100,
        );
        aligned.candles.insert(
            "ETHUSDT".to_owned(),
            vec![candle(0, "eth-0"), candle(900_000, "eth-1")],
        );
        let result = validate_configured_candle_envelope(
            aligned.clone(),
            &canonical,
            "15m",
            900_000,
            1_800_100,
        )
        .unwrap();
        assert_eq!(
            result[0]
                .candles
                .iter()
                .map(|c| c.close_time_ms)
                .collect::<Vec<_>>(),
            result[1]
                .candles
                .iter()
                .map(|c| c.close_time_ms)
                .collect::<Vec<_>>()
        );
        assert_eq!(result[0].source_record_ids, vec!["btc-0", "btc-1"]);
        assert_eq!(result[1].source_record_ids, vec!["eth-0", "eth-1"]);

        aligned
            .candles
            .insert("ETHUSDT".to_owned(), vec![candle(900_000, "eth-1")]);
        assert!(
            validate_configured_candle_envelope(aligned, &canonical, "15m", 900_000, 1_800_100,)
                .is_err()
        );
    }

    #[test]
    fn configured_weekly_interval_alignment_uses_binance_thursday_anchor() {
        let interval_ms = configured_interval_ms("1w").unwrap();
        // Use the second Thursday after the Unix epoch so the preceding
        // Thursday is representable as an unsigned timestamp.
        let thursday = 4 * 24 * 60 * 60 * 1_000 + interval_ms;
        assert_eq!(
            configured_interval_open_at_or_before(thursday + 123, "1w", interval_ms),
            thursday
        );
        assert_eq!(
            configured_interval_open_at_or_before(thursday - 1, "1w", interval_ms),
            thursday - interval_ms
        );
    }

    #[test]
    fn rpc_contract_round_trips_request_and_response_json() {
        let request = RpcRequest {
            method: "POST".into(),
            path: "/positions/auto-trader/settings".into(),
            body: Some(serde_json::json!({ "symbol": "BTC-USDT" })),
        };
        let encoded = serde_json::to_vec(&request).unwrap();
        assert_eq!(
            serde_json::from_slice::<RpcRequest>(&encoded).unwrap(),
            request
        );
        let response = RpcResponse {
            status: 202,
            body: Value::Null,
            headers: std::collections::BTreeMap::new(),
        };
        assert_eq!(
            serde_json::from_slice::<RpcResponse>(&serde_json::to_vec(&response).unwrap()).unwrap(),
            response
        );
    }

    #[test]
    fn insights_rpc_method_maps_to_scout_coordinator_route_method() {
        assert_eq!(
            scout_worker_method("POST").unwrap(),
            strategy::ScoutWorkerHttpMethod::Post
        );
        assert!(scout_worker_method("PATCH").is_err());
    }

    #[tokio::test]
    async fn rpc_rejects_http_endpoints_before_connecting() {
        let req = RpcRequest {
            method: "GET".into(),
            path: "/positions".into(),
            body: None,
        };
        assert!(request("http://localhost:3002", &req).await.is_err());
    }

    #[tokio::test]
    async fn rpc_reuses_a_pooled_rsocket_connection() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        clear_rpc_client_pool_for_tests();
        let _pool_test_lock = rpc_client_pool_test_lock();

        struct Responder;

        #[rsocket_rust::async_trait]
        impl RSocket for Responder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                request: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: RpcRequest = serde_json::from_slice(request.data().unwrap())?;
                let response = RpcResponse {
                    status: 202,
                    body: serde_json::json!({"path": request.path}),
                    headers: std::collections::BTreeMap::new(),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&connections);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| {
                accepted.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(Responder))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        for path in ["/first", "/second"] {
            let response = request(
                &endpoint,
                &RpcRequest {
                    method: "GET".into(),
                    path: path.into(),
                    body: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(response.status, 202);
            assert_eq!(response.body["path"], path);
        }
        assert_eq!(connections.load(Ordering::Relaxed), 1);
        server_task.abort();
    }

    #[tokio::test]
    async fn explicit_position_endpoints_route_request_and_get_to_isolated_clients() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;

        clear_rpc_client_pool_for_tests();
        let _pool_test_lock = rpc_client_pool_test_lock();

        struct EndpointResponder(&'static str);

        #[rsocket_rust::async_trait]
        impl RSocket for EndpointResponder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                payload: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: RpcRequest = serde_json::from_slice(payload.data().unwrap())?;
                let response = RpcResponse {
                    status: 200,
                    body: serde_json::json!({
                        "endpoint": self.0,
                        "method": request.method,
                        "path": request.path,
                    }),
                    headers: Default::default(),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        async fn start_endpoint(label: &'static str) -> (String, tokio::task::JoinHandle<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            drop(listener);
            let server = RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(address.to_string()))
                .acceptor(Box::new(move |_, _| Ok(Box::new(EndpointResponder(label)))));
            (
                format!("ws://{address}"),
                tokio::spawn(async move {
                    server
                        .serve()
                        .await
                        .expect("isolated endpoint server remains available");
                }),
            )
        }

        let (first_endpoint, first_server) = start_endpoint("first").await;
        let (second_endpoint, second_server) = start_endpoint("second").await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        let first = position_request_at(
            &first_endpoint,
            "POST",
            "/positions/isolated",
            Some(serde_json::json!({"arm":"candidate"})),
        )
        .await
        .unwrap();
        assert_eq!(first.body["endpoint"], "first");
        assert_eq!(first.body["method"], "POST");
        assert_eq!(first.body["path"], "/positions/isolated");

        let second = position_get_at(&second_endpoint, "/positions/isolated")
            .await
            .unwrap();
        assert_eq!(second["endpoint"], "second");
        assert_eq!(second["method"], "GET");
        assert_eq!(second["path"], "/positions/isolated");

        let first_read = position_get_at(&first_endpoint, "/positions/isolated")
            .await
            .unwrap();
        assert_eq!(first_read["endpoint"], "first");
        first_server.abort();
        second_server.abort();
    }

    #[tokio::test]
    async fn rpc_coalesces_concurrent_cold_starts_into_one_pooled_connection() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        clear_rpc_client_pool_for_tests();
        let _pool_test_lock = rpc_client_pool_test_lock();

        struct Responder;

        #[rsocket_rust::async_trait]
        impl RSocket for Responder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                payload: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: RpcRequest = serde_json::from_slice(payload.data().unwrap())?;
                let response = RpcResponse {
                    status: 202,
                    body: serde_json::json!({ "path": request.path }),
                    headers: std::collections::BTreeMap::new(),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&connections);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| {
                accepted.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(Responder))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        tokio::time::sleep(Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        let requests = (0..32).map(|index| {
            let endpoint = endpoint.clone();
            async move {
                request(
                    &endpoint,
                    &RpcRequest {
                        method: "GET".into(),
                        path: format!("/parallel/{index}"),
                        body: None,
                    },
                )
                .await
            }
        });
        let responses = futures_util::future::join_all(requests).await;
        for (index, response) in responses.into_iter().enumerate() {
            let response = response.expect("concurrent pooled request should succeed");
            assert_eq!(response.status, 202);
            assert_eq!(response.body["path"], format!("/parallel/{index}"));
        }
        assert_eq!(connections.load(Ordering::Relaxed), 1);
        server_task.abort();
    }

    #[tokio::test]
    async fn rsocket_timeout_discards_stalled_connection_and_reconnects() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        clear_rpc_client_pool_for_tests();
        let _pool_test_lock = rpc_client_pool_test_lock();

        struct Responder {
            connection: usize,
        }

        #[rsocket_rust::async_trait]
        impl RSocket for Responder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                _request: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                if self.connection <= 2 {
                    return std::future::pending().await;
                }
                let response = RpcResponse {
                    status: 204,
                    body: Value::Null,
                    headers: std::collections::BTreeMap::new(),
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        let connections = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&connections);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| {
                let connection = accepted.fetch_add(1, Ordering::Relaxed) + 1;
                Ok(Box::new(Responder { connection }))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        tokio::time::sleep(Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        let failed = execution_get_at(
            &endpoint,
            "/internal/market-mark?symbol=TRX-USDT",
            Duration::from_secs(1),
            Duration::from_millis(50),
            2,
        )
        .await
        .unwrap_err();
        assert!(format!("{failed:#}").contains("failed after 2 attempts"));
        assert!(format!("{failed:#}").contains("timed out"));
        assert_eq!(connections.load(Ordering::Relaxed), 2);

        let recovered = execution_get_at(
            &endpoint,
            "/internal/market-mark?symbol=TRX-USDT",
            Duration::from_secs(1),
            Duration::from_secs(1),
            2,
        )
        .await
        .unwrap();
        assert_eq!(recovered, Value::Null);
        assert_eq!(connections.load(Ordering::Relaxed), 3);
        server_task.abort();
    }
}
