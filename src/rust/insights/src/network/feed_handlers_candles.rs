use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct FeedDailyCandle {
    source_record_id: Option<String>,
    revision_of: Option<String>,
    open_time_ms: u64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    base_volume: f64,
    close_time_ms: u64,
    quote_volume: f64,
    trade_count: u64,
    taker_buy_base_volume: f64,
    taker_buy_quote_volume: f64,
}

#[derive(Deserialize)]
struct FeedDailyCandleResponse {
    schema_version: u16,
    source: String,
    interval: String,
    fetched_at_ms: u64,
    source_epoch: Option<String>,
    candles: BTreeMap<String, Vec<FeedDailyCandle>>,
}

pub async fn daily_candles(symbols: &str) -> Result<BTreeMap<String, Vec<crate::InsightDailyBar>>> {
    let symbols = symbols
        .split(',')
        .filter(|symbol| !symbol.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    ensure!(
        !symbols.is_empty(),
        "at least one daily candle symbol is required"
    );
    let url = std::env::var("FEED_HANDLERS_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://127.0.0.1:10001".to_owned());
    let request = strategy::ScoutCoordinatorRouteCommand {
        request_id: format!("insights-daily-candles:{}", now_ms()),
        strategy: None,
        method: strategy::ScoutWorkerHttpMethod::Post,
        path: "/internal/market/candles".into(),
        payload: serde_json::json!({
            "symbols": symbols,
            "interval": "1d",
            "limit": 260
        }),
    };
    let response = strategy::request_scout_service_route_with_timeouts(
        &url,
        &request,
        std::time::Duration::from_secs(3),
        std::time::Duration::from_secs(30),
    )
    .await
    .context("FeedHandlers daily candle request failed")?;
    ensure!(
        response.status == 200,
        "FeedHandlers daily candle route returned status {}",
        response.status
    );
    let envelope: FeedDailyCandleResponse = serde_json::from_value(response.body)
        .context("invalid FeedHandlers daily candle response")?;
    let captured_at = now_ms();
    ensure!(
        envelope.schema_version == 1,
        "unsupported daily candle schema"
    );
    ensure!(
        envelope.source == "binance_spot_rest",
        "unexpected daily candle source"
    );
    ensure!(
        envelope.interval == "1d",
        "unexpected daily candle interval"
    );
    ensure!(
        envelope.fetched_at_ms <= captured_at
            && captured_at.saturating_sub(envelope.fetched_at_ms) <= 301_000,
        "FeedHandlers daily candle response is stale or future-dated"
    );

    let mut output = BTreeMap::new();
    for symbol in symbols {
        let bars = envelope.candles.get(&symbol).with_context(|| {
            format!("FeedHandlers omitted requested daily candles for {symbol}")
        })?;
        let mut previous_close_time = None;
        let mut daily_bars = Vec::with_capacity(bars.len());
        for bar in bars {
            ensure!(
                bar.close_time_ms < envelope.fetched_at_ms
                    && bar.close_time_ms >= bar.open_time_ms
                    && [bar.open, bar.high, bar.low, bar.close]
                        .iter()
                        .all(|price| price.is_finite() && *price > 0.0)
                    && bar.high >= bar.open.max(bar.close)
                    && bar.low <= bar.open.min(bar.close)
                    && bar.high >= bar.low
                    && [
                        bar.base_volume,
                        bar.quote_volume,
                        bar.taker_buy_base_volume,
                        bar.taker_buy_quote_volume,
                    ]
                    .iter()
                    .all(|volume| volume.is_finite() && *volume >= 0.0)
                    && previous_close_time.is_none_or(|previous| previous < bar.close_time_ms),
                "malformed, incomplete or out-of-order daily candle for {symbol}"
            );
            previous_close_time = Some(bar.close_time_ms);
            let _trade_count = bar.trade_count;
            let source_record_identity = envelope
                .source_epoch
                .as_deref()
                .zip(bar.source_record_id.as_deref())
                .filter(|(epoch, record_id)| {
                    valid_identity_component(epoch) && valid_identity_component(record_id)
                })
                .map(|(epoch, record_id)| {
                    crate::SourceRecordIdentity::new(
                        "feed.binance_spot.daily_candle",
                        epoch,
                        record_id,
                    )
                });
            let revision_of = envelope
                .source_epoch
                .as_deref()
                .zip(bar.revision_of.as_deref())
                .filter(|(epoch, record_id)| {
                    valid_identity_component(epoch) && valid_identity_component(record_id)
                })
                .map(|(epoch, record_id)| {
                    crate::SourceRecordIdentity::new(
                        "feed.binance_spot.daily_candle",
                        epoch,
                        record_id,
                    )
                });
            daily_bars.push(crate::InsightDailyBar {
                close_time_ms: bar.close_time_ms,
                high: bar.high,
                close: bar.close,
                source_record_identity,
                revision_of,
                available_at_ms: Some(envelope.fetched_at_ms),
            });
        }
        output.insert(symbol, daily_bars);
    }
    Ok(output)
}

fn valid_identity_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.is_ascii()
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
