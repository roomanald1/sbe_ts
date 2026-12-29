//! Cross-boundary lifecycle fixture for AutoTrader's real selected-entry and
//! exit paths. The local RSocket responder models service transport contracts;
//! the Position Management idempotency check verifies the stable key AutoTrader
//! supplies, not Position Management's own SQLite implementation.

use super::*;
use axum::http::Request;
use http_body_util::BodyExt;
use rsocket_rust::prelude::*;
use rsocket_rust_transport_websocket::WebsocketServerTransport;
use std::{
    collections::BTreeMap,
    pin::Pin,
    sync::{
        Mutex as StdMutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tower::ServiceExt;

#[derive(Clone, Default)]
struct LifecycleResponder {
    requests: Arc<StdMutex<Vec<crate::service_rpc::RpcRequest>>>,
    learning_routes: Arc<StdMutex<Vec<strategy::ScoutCoordinatorRouteCommand>>>,
    learning_router: Arc<StdMutex<axum::Router>>,
    paper_exchange_router: Arc<StdMutex<Option<axum::Router>>>,
    paper_market: Arc<StdMutex<Option<Arc<paper_exchange::market_data::MarketData>>>>,
    idempotent_orders: Arc<StdMutex<BTreeMap<String, serde_json::Value>>>,
    barriers: Arc<StdMutex<BTreeMap<String, serde_json::Value>>>,
    accepted_order_count: Arc<std::sync::atomic::AtomicUsize>,
    market_mark_cursor: Arc<AtomicU64>,
    market_mark_evidence: Arc<StdMutex<BTreeMap<String, (u64, serde_json::Value)>>>,
}

#[derive(Clone, Default)]
struct DeterministicBookFeed {
    clock: Arc<AtomicU64>,
    initial_timestamp_ms: u64,
    interval_ms: u64,
    paused: Arc<std::sync::atomic::AtomicBool>,
    crossed: Arc<std::sync::atomic::AtomicBool>,
    exit_quote: Arc<StdMutex<Option<(f64, f64)>>>,
    configured_candles:
        Arc<StdMutex<BTreeMap<strategy::MarketSeriesKey, Vec<strategy::ConfiguredCandle>>>>,
    configured_book_symbols: Arc<StdMutex<std::collections::BTreeSet<String>>>,
}

// Keep ordinary fixture streams faster than the one-second observation
// cadence. Candidate lifecycle fixtures can choose a slower source rate so
// Position Management's per-mark source verification keeps up after replay
// clock jumps.
const DETERMINISTIC_FEED_INTERVAL_MS: u64 = 100;

impl LifecycleResponder {
    fn paper_market_mark(&self, symbol: &str) -> Option<serde_json::Value> {
        if !matches!(symbol, "BTC-USDT" | "ETH-USDT" | "SOL-USDT") {
            return None;
        }
        let source_epoch = "lifecycle-test-paper-mark-v1";
        let source_cursor = self
            .market_mark_cursor
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let updated_at_ms = current_time_ms();
        let source_record_id = format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}");
        let evidence = serde_json::json!({
            "evidence":[{
                "symbol":symbol,
                "quote_timestamp_ms":updated_at_ms,
                "bid":99.99,
                "ask":100.01,
                "source_epoch":source_epoch,
                "source_cursor":source_cursor,
                "source_record_id":source_record_id
            }],
            "contract_version":1,
            "retention_ms":1_800_000,
            // Match Paper Exchange's durable source-evidence contract; PM
            // rejects evidence pages whose declared sampling cadence differs.
            "sample_interval_ms":1_000,
            "freshness_max_age_ms":5_000
        });
        let mut retained = self
            .market_mark_evidence
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        retained.retain(|_, (timestamp_ms, _)| {
            updated_at_ms.saturating_sub(*timestamp_ms) <= 1_800_000
        });
        retained.insert(source_record_id.clone(), (updated_at_ms, evidence));
        if retained.len() > 256 {
            if let Some(oldest) = retained
                .iter()
                .min_by_key(|(_, (timestamp_ms, _))| *timestamp_ms)
                .map(|(record_id, _)| record_id.clone())
            {
                retained.remove(&oldest);
            }
        }
        Some(serde_json::json!({
            "symbol":symbol,
            "bid":99.99,
            "ask":100.01,
            "mid":100.0,
            "worst_ask":100.01,
            "updated_at_ms":updated_at_ms,
            "source_system":"paper_exchange.market_data_cache",
            "source_epoch":source_epoch,
            "source_cursor":source_cursor,
            "source_record_id":source_record_id
        }))
    }

    fn paper_market_mark_evidence(&self, path: &str) -> Option<serde_json::Value> {
        let symbol = lifecycle_query_parameter(path, "symbol")?;
        let source_epoch = lifecycle_query_parameter(path, "source_epoch")?;
        let source_cursor = lifecycle_query_parameter(path, "source_cursor")?;
        let source_record_id = lifecycle_query_parameter(path, "source_record_id")?;
        let retained = self
            .market_mark_evidence
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (_, page) = retained.get(source_record_id)?;
        let evidence = page["evidence"].as_array()?.first()?;
        (evidence["symbol"] == symbol
            && evidence["source_epoch"] == source_epoch
            && evidence["source_cursor"].as_u64()?.to_string() == source_cursor
            && evidence["source_record_id"] == source_record_id)
            .then(|| page.clone())
    }
}

fn lifecycle_query_parameter<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    path.split_once('?')?.1.split('&').find_map(|part| {
        part.split_once('=')
            .filter(|(name, _)| *name == key)
            .map(|(_, value)| value)
    })
}

/// Current source-verified OKX SPOT filters used by the deterministic
/// candidate lifecycle boundary. These are execution constraints, not
/// strategy-specific sizing assumptions. Keep the instrument identity and
/// lot/minimum-size distinctions intact so the production order adapter is
/// exercised against the same filter contract as FeedHandlers.
fn qepr_test_spot_instrument(symbol: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match symbol {
        "ADA-USDT" => Some(("0.0001", "0.0001", "10")),
        "AVAX-USDT" => Some(("0.001", "0.000001", "0.1")),
        "BNB-USDT" => Some(("0.01", "0.000001", "0.001")),
        "BTC-USDT" => Some(("0.1", "0.00000001", "0.00001")),
        "DOGE-USDT" => Some(("0.00001", "0.000001", "10")),
        "ETH-USDT" => Some(("0.01", "0.000001", "0.0001")),
        "LINK-USDT" => Some(("0.001", "0.000001", "0.1")),
        "LTC-USDT" => Some(("0.01", "0.000001", "0.01")),
        "SOL-USDT" => Some(("0.01", "0.000001", "0.01")),
        "XRP-USDT" => Some(("0.0001", "0.000001", "1")),
        _ => None,
    }
}

fn qepr_lifecycle_execution_symbol(configuration: &strategy::StrategyConfiguration) -> &str {
    // The exact DAY010 ranking fixture produces eligible BTC and BNB rows; the
    // production strict selector chooses BNB. Bind the genuine PM capability
    // and matching book to that selected, source-filtered instrument instead
    // of assuming the first research-universe symbol is the admitted order.
    if configuration.candidate_id == "DAY010"
        && configuration.market.symbols.iter().any(|symbol| symbol == "BNBUSDT")
    {
        return "BNBUSDT";
    }
    configuration
        .market
        .symbols
        .first()
        .map(String::as_str)
        .expect("candidate has a frozen execution symbol")
}

fn scale_qepr_fixture_prices(
    market_data: &mut strategy::CandidateMarketData,
    symbol: &str,
    multiplier: f64,
) {
    assert!(multiplier.is_finite() && multiplier > 0.0);
    for (key, candles) in &mut market_data.series {
        if key.symbol != symbol {
            continue;
        }
        for candle in candles {
            candle.open *= multiplier;
            candle.high *= multiplier;
            candle.low *= multiplier;
            candle.close *= multiplier;
        }
    }
}

async fn configured_candidate_http_post(
    router: axum::Router,
    path: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let response = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .expect("candidate lifecycle HTTP route responds");
    let status = response.status().as_u16();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("candidate lifecycle HTTP response body reads")
        .to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
    });
    (status, body)
}

impl DeterministicBookFeed {
    fn book_message(&self, symbol: &str, _sequence: u64) -> Vec<u8> {
        let mut bytes = vec![0_u8; 272];
        let symbol_bytes = symbol.as_bytes();
        bytes[8..40].fill(b' ');
        bytes[8..8 + symbol_bytes.len()].copy_from_slice(symbol_bytes);
        let timestamp = self.clock.load(Ordering::Acquire);
        // Model a continuously available source FX mark with a deterministic
        // one-second publication lag. The mark is therefore available before
        // the corresponding fill, while remaining inside the existing five-
        // second freshness contract through the paired entry and exit.
        let timestamp = if symbol == "USDT-USD" {
            self.clock.load(Ordering::Acquire).saturating_sub(1_000)
        } else {
            timestamp
        };
        bytes[40..48].copy_from_slice(&timestamp.to_le_bytes());
        let crossed = self.crossed.load(Ordering::Acquire);
        let tick_size = qepr_test_spot_instrument(symbol)
            .and_then(|(tick, _, _)| tick.parse::<f64>().ok())
            .unwrap_or(0.0001);
        let exit_quote = *self
            .exit_quote
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for level in 0..7 {
            let bid_offset = 48 + level * 16;
            let ask_offset = 160 + level * 16;
            let (top_bid, top_ask) = if symbol == "USDT-USD" {
                (1.0, 1.0002)
            } else {
                exit_quote.unwrap_or_else(|| {
                    if crossed {
                        (99.98, 99.99)
                    } else {
                        (100.0, 100.02)
                    }
                })
            };
            let bid = top_bid - level as f64 * tick_size;
            let ask = top_ask + level as f64 * tick_size;
            bytes[bid_offset..bid_offset + 8].copy_from_slice(&bid.to_le_bytes());
            bytes[bid_offset + 8..bid_offset + 16].copy_from_slice(&10.0_f64.to_le_bytes());
            bytes[ask_offset..ask_offset + 8].copy_from_slice(&ask.to_le_bytes());
            bytes[ask_offset + 8..ask_offset + 16].copy_from_slice(&10.0_f64.to_le_bytes());
        }
        bytes
    }
}

#[rsocket_rust::async_trait]
impl RSocket for DeterministicBookFeed {
    async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
        anyhow::bail!("unsupported")
    }

    async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
        anyhow::bail!("unsupported")
    }

    async fn request_response(&self, payload: Payload) -> anyhow::Result<Option<Payload>> {
        let bytes = payload
            .data()
            .ok_or_else(|| anyhow::anyhow!("FeedHandlers request data missing"))?;
        if bytes.as_ref() == b"instruments:list:SPOT" {
            let mut symbols = ["BTC-USDT", "ETH-USDT", "BNB-USDT"]
                .into_iter()
                .map(str::to_owned)
                .collect::<std::collections::BTreeSet<_>>();
            symbols.extend(
                self.configured_book_symbols
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .iter()
                    .cloned(),
            );
            let instruments = symbols
                .iter()
                .filter_map(|symbol| {
                    let (tick, lot, minimum) = qepr_test_spot_instrument(symbol)?;
                    let base = symbol.strip_suffix("-USDT")?;
                    Some(serde_json::json!({
                        "symbol":symbol,
                        "instType":"SPOT",
                        "state":"live",
                        "tickSz":tick,
                        "lotSz":lot,
                        "minSz":minimum,
                        "baseCcy":base,
                        "quoteCcy":"USDT"
                    }))
                })
                .collect::<Vec<_>>();
            let catalog = serde_json::json!({
                "symbols":symbols,
                "instruments":instruments
            });
            return Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&catalog)?)
                    .build(),
            ));
        }
        let request: strategy::ScoutCoordinatorRequest = serde_json::from_slice(bytes.as_ref())?;
        let strategy::ScoutCoordinatorRequest::WorkerRoute(command) = request else {
            anyhow::bail!("deterministic FeedHandlers only supports WorkerRoute requests")
        };
        anyhow::ensure!(
            command.path == "/internal/market/candles"
                && command.method == strategy::ScoutWorkerHttpMethod::Post,
            "unsupported deterministic FeedHandlers route {} {}",
            format!("{:?}", command.method),
            command.path
        );
        let interval = command.payload["interval"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("candle interval missing"))?;
        let start_time_ms = command.payload["start_time_ms"]
            .as_u64()
            .unwrap_or_default();
        let end_time_ms = command.payload["end_time_ms"].as_u64().unwrap_or_default();
        // The configured-candle request identifies its latest completed source
        // interval via `end_time_ms`. Use that interval's close boundary as the
        // deterministic fetch time instead of sampling the concurrently
        // advancing virtual clock after fixture serialization. Stream tasks may
        // advance that clock while this route is being handled, which can make
        // a response appear to have been fetched after AutoTrader's evaluation
        // snapshot even though the requested candle range was already closed.
        let fetched_at_ms = end_time_ms.saturating_add(qepr_fixture_timeframe_ms(interval));
        let requested_symbols = command.payload["symbols"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("configured candle symbols missing"))?;
        let configured = self
            .configured_candles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let configured_symbols = requested_symbols
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        let fixture_for = |symbol: &str| {
            configured.iter().find(|(key, _)| {
                key.timeframe == interval
                    && (key.symbol == symbol
                        || strategy::canonical_qepr_candle_symbol(&key.symbol)
                            == strategy::canonical_qepr_candle_symbol(symbol))
            })
        };
        let configured_fixtures_available = !configured_symbols.is_empty()
            && configured_symbols
                .iter()
                .all(|symbol| fixture_for(symbol).is_some());
        if configured_fixtures_available {
            let mut candles_by_symbol = serde_json::Map::new();
            for symbol in configured_symbols {
                let (_, fixture) = fixture_for(symbol)
                    .expect("every requested canonical symbol has a candidate fixture");
                let rows = fixture
                    .iter()
                    .filter(|candle| {
                        candle.open_time_ms >= start_time_ms
                            && candle.open_time_ms <= end_time_ms
                    })
                    .map(|candle| {
                        serde_json::json!({
                            "source_record_id":format!("qepr-candidate-test:{symbol}:{interval}:{}", candle.open_time_ms),
                            "revision_of":null,
                            "open_time_ms":candle.open_time_ms,
                            "open":candle.open,
                            "high":candle.high,
                            "low":candle.low,
                            "close":candle.close,
                            "base_volume":candle.volume,
                            "quote_volume":candle.volume * candle.close,
                            "close_time_ms":candle.close_time_ms.saturating_sub(1),
                            "trade_count":1,
                            "taker_buy_base_volume":candle.volume * 0.5,
                            "taker_buy_quote_volume":candle.volume * candle.close * 0.5
                        })
                    })
                    .collect::<Vec<_>>();
                candles_by_symbol.insert(symbol.to_owned(), serde_json::Value::Array(rows));
            }
            drop(configured);
            let envelope = serde_json::json!({
                "schema_version":1,
                "source":"binance_spot_rest",
                "interval":interval,
                "fetched_at_ms":fetched_at_ms,
                "source_epoch":"qepr-configured-candle-fixture-v1",
                "candles":candles_by_symbol
            });
            let response = strategy::ScoutCoordinatorResponse::WorkerRoute(
                strategy::ScoutCoordinatorRouteResult {
                    request_id: command.request_id,
                    status: 200,
                    body: envelope,
                },
            );
            return Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ));
        }
        drop(configured);
        anyhow::ensure!(
            interval == "1d",
            "candidate fixture supports only daily candles"
        );
        const DAY_MS: u64 = 86_400_000;
        let anchor_ms = self
            .initial_timestamp_ms
            .saturating_div(DAY_MS)
            .saturating_add(1)
            .saturating_mul(DAY_MS);
        let mut rows = Vec::new();
        for index in 0..=53_u64 {
            // The frozen DAY001 rule is a rising edge above SMA(50): include
            // 51 completed candles before the entry candle so the prior close
            // is below SMA(50) and the next close crosses above it.
            let open_time_ms = anchor_ms.saturating_sub(52 * DAY_MS) + index * DAY_MS;
            if open_time_ms < start_time_ms || open_time_ms > end_time_ms {
                continue;
            }
            let open: f64 = if index == 0 {
                100.0
            } else if index == 51 {
                101.0
            } else if index == 52 {
                102.0
            } else if index == 53 {
                99.0
            } else {
                100.0
            };
            let close: f64 = match index {
                50 => 99.0,
                51 => 101.0,
                52 => 99.0,
                // The post-entry completed candle must invalidate the frozen
                // DAY001 long rule (close back below its SMA50) so the test
                // exercises the configured exit, rather than only the
                // independent protective-stop barrier.
                53 => 99.0,
                _ => 100.0,
            };
            rows.push(serde_json::json!({
                "source_record_id": format!("qepr-test:BTCUSDT:1d:{open_time_ms}"),
                "revision_of": null,
                "open_time_ms": open_time_ms,
                "open": open,
                "high": open.max(close) + 0.5,
                "low": open.min(close) - 0.5,
                "close": close,
                "base_volume": 10.0,
                "quote_volume": 1_000.0,
                "close_time_ms": open_time_ms + DAY_MS - 1,
                "trade_count": 10,
                "taker_buy_base_volume": 5.0,
                "taker_buy_quote_volume": 500.0
            }));
        }
        let envelope = serde_json::json!({
            "schema_version": 1,
            "source": "binance_spot_rest",
            "interval": interval,
            "fetched_at_ms": self.clock.load(Ordering::Acquire),
            "source_epoch": "qepr-configured-candle-fixture-v1",
            "candles": { "BTCUSDT": rows }
        });
        let response = strategy::ScoutCoordinatorResponse::WorkerRoute(
            strategy::ScoutCoordinatorRouteResult {
                request_id: command.request_id,
                status: 200,
                body: envelope,
            },
        );
        Ok(Some(
            Payload::builder()
                .set_data(serde_json::to_vec(&response)?)
                .build(),
        ))
    }

    fn request_stream(
        &self,
        payload: Payload,
    ) -> Pin<Box<dyn futures_util::Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
        let route = payload
            .data()
            .and_then(|bytes| std::str::from_utf8(bytes.as_ref()).ok())
            .unwrap_or_default()
            .to_owned();
        if route == "usd-rates:*" {
            let clock = Arc::clone(&self.clock);
            let source_timestamp_ms = self
                .initial_timestamp_ms
                .saturating_sub(DETERMINISTIC_FEED_INTERVAL_MS);
            return Box::pin(
                futures_util::stream::once(async move {
                    // This is the deterministic equivalent of a FeedHandlers
                    // OKX index-ticker snapshot. Its producer source record ID,
                    // currency timestamp, source system and non-synthetic
                    // provenance match the production payload contract.
                    // The source-backed FX snapshot is available during PM
                    // startup, before the fixture submits any fills. Anchor
                    // its market timestamp to the fixture's initial source
                    // epoch rather than the later virtual clock: otherwise a
                    // delayed subscription can label startup FX newer than
                    // the first executable fill it is intended to value.
                    let timestamp = source_timestamp_ms.min(clock.load(Ordering::Acquire));
                    let snapshot = serde_json::json!({
                        "rates":{"USD":1.0,"USDT":1.0},
                        "updated_at":timestamp,
                        "updated_at_by_currency":{"USD":0,"USDT":timestamp},
                        "source_record_id_by_currency":{"USDT":format!("USDT-USD:{timestamp}")},
                        "source_system":"OKX",
                        "synthetic":false
                    });
                    Ok(Payload::builder()
                        .set_data(serde_json::to_vec(&snapshot).expect("FX snapshot serializes"))
                        .build())
                })
                .chain(futures_util::stream::pending()),
            );
        }
        if let Some(symbol) = route.strip_prefix("trades:").map(str::to_owned) {
            if !self
                .configured_book_symbols
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(&symbol)
            {
                return Box::pin(futures_util::stream::pending());
            }
            let exit_quote = Arc::clone(&self.exit_quote);
            let interval_ms = self.interval_ms.max(DETERMINISTIC_FEED_INTERVAL_MS);
            return Box::pin(futures_util::stream::unfold(0_u64, move |sequence| {
                let symbol = symbol.clone();
                let exit_quote = Arc::clone(&exit_quote);
                async move {
                    if sequence > 0 {
                        tokio::time::sleep(Duration::from_millis(interval_ms)).await;
                    }
                    let (bid, ask) = exit_quote
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .unwrap_or((1.0, 1.01));
                    let price = (bid + ask) * 0.5;
                    let mut bytes = vec![0_u8; 97];
                    bytes[2..4].copy_from_slice(&3_u16.to_le_bytes());
                    let symbol_bytes = symbol.as_bytes();
                    if symbol_bytes.len() > 32 {
                        return Some((Err(anyhow::anyhow!("trade symbol exceeds SBE fixed field")), sequence + 1));
                    }
                    bytes[8..40].fill(b' ');
                    bytes[8..8 + symbol_bytes.len()].copy_from_slice(symbol_bytes);
                    bytes[80..88].copy_from_slice(&price.to_le_bytes());
                    // A deterministic source trade print with ample displayed
                    // market volume lets the production VWAP participation
                    // manager decide its child quantity; sizing remains in
                    // the real manager and Paper Exchange capacity checks.
                    bytes[88..96].copy_from_slice(&1_000.0_f64.to_le_bytes());
                    Some((Ok(Payload::builder().set_data(bytes).build()), sequence + 1))
                }
            }));
        }
        let Some(symbol) = route.strip_prefix("book:").map(str::to_owned) else {
            return Box::pin(futures_util::stream::pending());
        };
        if !matches!(symbol.as_str(), "BTC-USDT" | "USDT-USD")
            && !self
                .configured_book_symbols
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(&symbol)
        {
            return Box::pin(futures_util::stream::pending());
        }
        let clock = Arc::clone(&self.clock);
        let interval_ms = self.interval_ms.max(DETERMINISTIC_FEED_INTERVAL_MS);
        let paused = Arc::clone(&self.paused);
        let crossed = Arc::clone(&self.crossed);
        let exit_quote = Arc::clone(&self.exit_quote);
        Box::pin(futures_util::stream::unfold(0_u64, move |sequence| {
            let symbol = symbol.clone();
            let clock = Arc::clone(&clock);
            let interval_ms = interval_ms;
            let paused = Arc::clone(&paused);
            let crossed = Arc::clone(&crossed);
            let exit_quote = Arc::clone(&exit_quote);
            async move {
                if sequence > 0 {
                    let mut waited_ms = 0;
                    while waited_ms < interval_ms {
                        if paused.load(Ordering::Acquire) {
                            waited_ms = 0;
                        } else {
                            waited_ms = waited_ms.saturating_add(10);
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
                // Follow explicit replay-clock jumps immediately. Basing this
                // timestamp on a precomputed sequence makes the source stream
                // lag behind an entry/exit boundary jump by several seconds,
                // which Position Management correctly rejects as stale.
                let sequence_time_ms = clock
                    .load(Ordering::Acquire)
                    .saturating_add(interval_ms);
                // Slow async lifecycle steps must not let the controlled
                // exchange clock fall behind PM's five-second source-freshness
                // contract. Keep it monotonic and within one second of wall
                // time while preserving the fixture's deterministic cadence.
                let target_ms = sequence_time_ms.max(current_time_ms().saturating_sub(1_000));
                clock.fetch_max(target_ms, Ordering::AcqRel);
                let current_book = Self {
                    clock,
                    paused,
                    crossed,
                    exit_quote,
                    ..Self::default()
                };
                let payload = Payload::builder()
                    .set_data(current_book.book_message(&symbol, sequence % 10))
                    .build();
                Some((Ok(payload), sequence.saturating_add(1)))
            }
        }))
    }

    fn request_channel(&self, _: Flux<anyhow::Result<Payload>>) -> Flux<anyhow::Result<Payload>> {
        Box::pin(futures_util::stream::empty())
    }
}

#[rsocket_rust::async_trait]
impl RSocket for LifecycleResponder {
    async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
        anyhow::bail!("unsupported")
    }

    async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
        anyhow::bail!("unsupported")
    }

    async fn request_response(&self, payload: Payload) -> anyhow::Result<Option<Payload>> {
        if let Ok(command) = serde_json::from_slice::<strategy::ScoutCoordinatorRequest>(
            payload
                .data()
                .ok_or_else(|| anyhow::anyhow!("request data missing"))?
                .as_ref(),
        ) {
            let strategy::ScoutCoordinatorRequest::LearningRoute(command) = command else {
                anyhow::bail!("lifecycle fixture expected a Learning route command");
            };
            self.learning_routes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(command.clone());
            let method = match command.method {
                strategy::ScoutWorkerHttpMethod::Get => "GET",
                strategy::ScoutWorkerHttpMethod::Post => "POST",
                strategy::ScoutWorkerHttpMethod::Put => "PUT",
                strategy::ScoutWorkerHttpMethod::Delete => "DELETE",
            };
            let request = axum::http::Request::builder()
                .method(method)
                .uri(&command.path)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(
                    &command.payload,
                )?))?;
            let router = {
                self.learning_router
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
            };
            let response = router.oneshot(request).await?;
            let status = response.status().as_u16();
            let body = response.into_body().collect().await?.to_bytes();
            // Preserve non-JSON router errors as strings so lifecycle tests
            // report the actual HTTP status/reason instead of a transport
            // decode failure.
            let body = serde_json::from_slice(&body).unwrap_or_else(|_| {
                serde_json::Value::String(String::from_utf8_lossy(&body).into_owned())
            });
            let response = strategy::ScoutCoordinatorResponse::LearningRoute(
                strategy::ScoutCoordinatorRouteResult {
                    request_id: command.request_id,
                    status,
                    body,
                },
            );
            return Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ));
        }
        let request: crate::service_rpc::RpcRequest = serde_json::from_slice(
            payload
                .data()
                .ok_or_else(|| anyhow::anyhow!("request data missing"))?
                .as_ref(),
        )?;
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(request.clone());

        let paper_exchange_router = self
            .paper_exchange_router
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if request.path.starts_with("/internal/")
            && let Some(router) = paper_exchange_router
        {
            let mut builder = Request::builder()
                .method(request.method.as_str())
                .uri(request.path.as_str())
                .header("content-type", "application/json");
            let body = request
                .body
                .as_ref()
                .map(serde_json::to_vec)
                .transpose()?
                .unwrap_or_default();
            let http_request = builder
                .body(axum::body::Body::from(body))
                .map_err(anyhow::Error::from)?;
            let http_response = router.oneshot(http_request).await?;
            let status = http_response.status().as_u16();
            let bytes = http_response.into_body().collect().await?.to_bytes();
            let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
            });
            let response = crate::service_rpc::RpcResponse {
                status,
                body,
                headers: BTreeMap::new(),
            };
            return Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ));
        }

        let (status, body) = match (request.method.as_str(), request.path.as_str()) {
            // The real Position Management service owns validation, fill
            // accounting, durable idempotency and ledger writes. This local
            // Paper Exchange responder supplies only a deterministic market
            // match so the integration fixture has no feed/runtime dependency.
            ("POST", "/internal/orders/match") => {
                let body = request.body.unwrap_or_default();
                let quantity = body["quantity"].as_f64().unwrap_or_default();
                let price = body["limit_price"]
                    .as_f64()
                    .unwrap_or_else(|| if body["side"] == "buy" { 100.0 } else { 101.0 });
                (
                    200,
                    serde_json::json!({
                        "reference_price": price,
                        "best_bid": 99.0,
                        "best_ask": 102.0,
                        "worst_ask": 102.0,
                        "book_updated_at_ms": 1_700_000_000_000u64,
                        "fills": [{"quantity": quantity, "price": price}],
                        "remaining_quantity": 0.0,
                        "filled_quantity": quantity,
                        "average_execution_price": price
                    }),
                )
            }
            ("GET", path) if path.starts_with("/internal/market-mark?") => {
                let symbol = lifecycle_query_parameter(path, "symbol").unwrap_or_default();
                match self.paper_market_mark(symbol) {
                    Some(mark) => (200, mark),
                    None => (
                        404,
                        serde_json::json!({"error":"unsupported fixture symbol"}),
                    ),
                }
            }
            ("GET", path) if path.starts_with("/internal/market-mark-evidence?") => {
                match self.paper_market_mark_evidence(path) {
                    Some(page) => (200, page),
                    None => (
                        404,
                        serde_json::json!({"error":"fixture source evidence not retained"}),
                    ),
                }
            }
            ("POST", "/positions/orders") => {
                let body = request.body.unwrap_or_default();
                if body["order_type"] == "stop-market" {
                    let parent_order_id = body["client_order_id"]
                        .as_str()
                        .unwrap_or("fixture-stop")
                        .to_owned();
                    let barrier_id = format!("fixture-barrier-{parent_order_id}");
                    let created_at = current_time_ms();
                    let barrier_order = serde_json::json!({
                        "id":barrier_id,
                        "created_at":created_at,
                        "symbol":body["symbol"],
                        "side":body["side"],
                        "order_kind":"stop-market",
                        "execution_type":"market",
                        "quantity":body["quantity"],
                        "remaining_quantity":body["quantity"],
                        "filled_quantity":0.0,
                        "average_execution_price":null,
                        "fee_paid":0.0,
                        "trigger_price":body["trigger_price"],
                        "trigger_direction":body["trigger_direction"],
                        "source":"auto",
                        "status":"armed",
                        "parent_order_id":parent_order_id,
                        "client_order_id":body["client_order_id"],
                        "lifecycle":body["lifecycle"],
                        "trigger_adjustments":[]
                    });
                    self.barriers
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(barrier_id.clone(), barrier_order.clone());
                    (
                        200,
                        serde_json::json!({
                            "status": "armed",
                            "filled_quantity": 0.0,
                            "average_execution_price": null,
                            "estimated_fee": 0.0,
                            "barrier_order": barrier_order
                        }),
                    )
                } else {
                    let client_order_id = body
                        .get("client_order_id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let mut idempotent = self
                        .idempotent_orders
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let response = idempotent
                        .entry(client_order_id.clone())
                        .or_insert_with(|| {
                            let fill_sequence = self
                                .accepted_order_count
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                                + 1;
                            let execution_price = if body["side"] == "buy" { 100.0 } else { 101.0 };
                            serde_json::json!({
                                "status": "filled",
                                "filled_quantity": body["quantity"],
                                "average_execution_price": execution_price,
                                "estimated_fee": 0.01,
                                "fee_complete": true,
                                "unknown_fee_fills": 0,
                                "fill_evidence": [{
                                    "id": format!("fixture-fill-{client_order_id}"),
                                    "fill_id": format!("pm-fill:v1:fixture:{fill_sequence}"),
                                    "symbol": body["symbol"],
                                    "side": body["side"],
                                    "quantity": body["quantity"],
                                    "execution_price": execution_price,
                                    "timestamp": 1_700_000_000_000u64,
                                    "source": "auto",
                                    "parent_order_id": client_order_id,
                                    "client_order_id": client_order_id,
                                    "lifecycle": body["lifecycle"],
                                    "fee": 0.01,
                                    "fee_known": true,
                                    "fee_currency": "USDT"
                                }],
                                // A fully executed post-only request has no resting
                                // remainder. AutoTrader treats an order object as a
                                // live/resting order even when the fill is complete.
                                "order": null
                            })
                        });
                    (200, response.clone())
                }
            }
            ("GET", "/positions/barriers") => (
                200,
                serde_json::json!(
                    self.barriers
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .values()
                        .cloned()
                        .collect::<Vec<_>>()
                ),
            ),
            ("POST", path)
                if path.starts_with("/positions/orders/") && path.ends_with("/trigger") =>
            {
                let barrier_id = path
                    .strip_prefix("/positions/orders/")
                    .and_then(|path| path.strip_suffix("/trigger"))
                    .unwrap_or_default();
                let body = request.body.unwrap_or_default();
                let mut barriers = self
                    .barriers
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(barrier) = barriers.get_mut(barrier_id) {
                    barrier["trigger_price"] = body["new_trigger_price"].clone();
                    let adjusted_at_ms = current_time_ms();
                    barrier["trigger_adjustments"].as_array_mut().unwrap().push(
                        serde_json::json!({
                            "request_id":body["request_id"],
                            "barrier_id":barrier_id,
                            "symbol":body["symbol"],
                            "side":body["side"],
                            "quantity":body["quantity"],
                            "parent_order_id":body["expected_parent_order_id"],
                            "lifecycle_trade_id":body["expected_lifecycle_trade_id"],
                            "profile_id":body["profile_id"],
                            "profile_version":body["profile_version"],
                            "policy_source":body["policy_source"],
                            "reason":body["reason"],
                            "target_net_return_percent":body["target_net_return_percent"],
                            "expected_trigger_price":body["expected_trigger_price"],
                            "new_trigger_price":body["new_trigger_price"],
                            "adjusted_at_ms":adjusted_at_ms
                        }),
                    );
                    (
                        200,
                        serde_json::json!({
                            "barrier_id":barrier_id,
                            "request_id":body["request_id"],
                            "trigger_price":body["new_trigger_price"],
                            "adjusted_at_ms":adjusted_at_ms,
                            "idempotent_replay":false
                        }),
                    )
                } else {
                    (404, serde_json::json!({"error":"barrier missing"}))
                }
            }
            ("DELETE", _) => (200, serde_json::json!({})),
            _ => (
                404,
                serde_json::json!({"error": "unexpected lifecycle fixture route"}),
            ),
        };
        let response = crate::service_rpc::RpcResponse {
            status,
            body,
            headers: BTreeMap::from([("x-position-manager-handler-ms".into(), "0.01".into())]),
        };
        Ok(Some(
            Payload::builder()
                .set_data(serde_json::to_vec(&response)?)
                .build(),
        ))
    }

    fn request_stream(
        &self,
        request: Payload,
    ) -> Pin<Box<dyn futures_util::Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
        let market = self
            .paper_market
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let symbol = request
            .data()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes.as_ref()).ok())
            .and_then(|value| value.get("symbol")?.as_str().map(str::to_owned));
        let (Some(market), Some(symbol)) = (market, symbol) else {
            return Box::pin(futures_util::stream::empty());
        };
        let initial = futures_util::stream::once(async move {
            let receiver = market.subscribe_executable_marks(&symbol).await?;
            Ok::<_, anyhow::Error>(futures_util::stream::unfold(
                receiver,
                |mut receiver| async move {
                    loop {
                        match receiver.recv().await {
                            Ok(mark) => {
                                return Some((
                                    serde_json::to_vec(&mark)
                                        .map(|bytes| Payload::builder().set_data(bytes).build())
                                        .map_err(anyhow::Error::from),
                                    receiver,
                                ));
                            }
                            // Match the production Paper Exchange RSocket stream:
                            // Tokio reports lag, but the receiver remains usable.
                            // Ending the stream here disconnects PM ingestion for
                            // a second and can miss an otherwise fresh crossing.
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                        }
                    }
                },
            ))
        });
        Box::pin(futures_util::TryStreamExt::try_flatten(initial))
    }

    fn request_channel(&self, _: Flux<anyhow::Result<Payload>>) -> Flux<anyhow::Result<Payload>> {
        Box::pin(futures_util::stream::empty())
    }
}

#[derive(Clone)]
struct DropFirstPositionAckProxy {
    position_management_endpoint: String,
    drop_next_submission_response: Arc<std::sync::atomic::AtomicBool>,
    dropped_submission_responses: Arc<std::sync::atomic::AtomicUsize>,
}

#[rsocket_rust::async_trait]
impl RSocket for DropFirstPositionAckProxy {
    async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
        anyhow::bail!("unsupported")
    }

    async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
        anyhow::bail!("unsupported")
    }

    async fn request_response(&self, payload: Payload) -> anyhow::Result<Option<Payload>> {
        let request: crate::service_rpc::RpcRequest = serde_json::from_slice(
            payload
                .data()
                .ok_or_else(|| anyhow::anyhow!("position request data missing"))?
                .as_ref(),
        )?;
        let response = crate::service_rpc::position_request_at(
            &self.position_management_endpoint,
            &request.method,
            &request.path,
            request.body.clone(),
        )
        .await?;
        let is_submission = request.method == "POST"
            && matches!(
                request.path.as_str(),
                "/positions/orders" | "/positions/vwap"
            );
        if is_submission
            && self
                .drop_next_submission_response
                .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            self.dropped_submission_responses
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // PM has durably handled the request; the AutoTrader client sees
            // the same no-payload transport ambiguity as a lost acknowledgment.
            return Ok(None);
        }
        Ok(Some(
            Payload::builder()
                .set_data(serde_json::to_vec(&response)?)
                .build(),
        ))
    }

    fn request_stream(
        &self,
        _: Payload,
    ) -> Pin<Box<dyn futures_util::Stream<Item = anyhow::Result<Payload>> + Send + 'static>> {
        Box::pin(futures_util::stream::empty())
    }

    fn request_channel(&self, _: Flux<anyhow::Result<Payload>>) -> Flux<anyhow::Result<Payload>> {
        Box::pin(futures_util::stream::empty())
    }
}

fn unique_path(label: &str) -> PathBuf {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    std::env::temp_dir().join(format!(
        "auto-trader-lifecycle-{}-{}-{label}.json",
        std::process::id(),
        SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ))
}

fn qepr_fixture_timeframe_ms(timeframe: &str) -> u64 {
    let (amount, multiplier) = if let Some(value) = timeframe.strip_suffix('h') {
        (value.parse::<u64>().unwrap(), 3_600_000)
    } else if let Some(value) = timeframe.strip_suffix('d') {
        (value.parse::<u64>().unwrap(), 86_400_000)
    } else if let Some(value) = timeframe.strip_suffix('m') {
        (value.parse::<u64>().unwrap(), 60_000)
    } else {
        panic!("unsupported frozen QEPR timeframe {timeframe}")
    };
    amount * multiplier
}

fn qepr_fixture_noise(scenario: u64, symbol: &str, index: usize) -> f64 {
    let symbol_seed = symbol.bytes().fold(0_u64, |seed, byte| {
        seed.wrapping_mul(131).wrapping_add(byte as u64)
    });
    let mut value = scenario
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(symbol_seed)
        .wrapping_add((index as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^= value >> 31;
    ((value >> 11) as f64 / ((1_u64 << 53) as f64) - 0.5) * 0.008
}

fn qepr_collect_higher_timeframes(
    expression: &strategy::ConditionExpression,
    timeframes: &mut std::collections::BTreeSet<String>,
) {
    use strategy::{ComponentParameter, ConditionExpression, StrategyComponent};
    match expression {
        ConditionExpression::All(conditions) | ConditionExpression::Any(conditions) => {
            for condition in conditions {
                qepr_collect_higher_timeframes(condition, timeframes);
            }
        }
        ConditionExpression::Not(condition) | ConditionExpression::RisingEdge(condition) => {
            qepr_collect_higher_timeframes(condition, timeframes);
        }
        ConditionExpression::Component(component)
            if component.component == StrategyComponent::HigherTimeframeTrend =>
        {
            if let Some(ComponentParameter::Text(timeframe)) = component.parameters.get("timeframe")
            {
                timeframes.insert(timeframe.clone());
            }
        }
        ConditionExpression::Component(_) => {}
    }
}

fn qepr_collect_condition_history(expression: &strategy::ConditionExpression, maximum: &mut usize) {
    use strategy::{ComponentParameter, ConditionExpression};
    match expression {
        ConditionExpression::All(conditions) | ConditionExpression::Any(conditions) => {
            for condition in conditions {
                qepr_collect_condition_history(condition, maximum);
            }
        }
        ConditionExpression::Not(condition) | ConditionExpression::RisingEdge(condition) => {
            qepr_collect_condition_history(condition, maximum);
        }
        ConditionExpression::Component(component) => {
            for value in component.parameters.values() {
                if let ComponentParameter::Integer(bars) = value {
                    *maximum = (*maximum).max((*bars).max(0) as usize);
                }
            }
        }
    }
}

fn qepr_component_parameter_integer(
    expression: &strategy::ConditionExpression,
    component_name: strategy::StrategyComponent,
    parameter_name: &str,
) -> Option<usize> {
    use strategy::ConditionExpression;
    match expression {
        ConditionExpression::All(conditions) | ConditionExpression::Any(conditions) => {
            conditions.iter().find_map(|condition| {
                qepr_component_parameter_integer(condition, component_name, parameter_name)
            })
        }
        ConditionExpression::Not(condition) | ConditionExpression::RisingEdge(condition) => {
            qepr_component_parameter_integer(condition, component_name, parameter_name)
        }
        ConditionExpression::Component(component) if component.component == component_name => {
            match component.parameters.get(parameter_name) {
                Some(strategy::ComponentParameter::Integer(value)) => {
                    Some((*value).max(0) as usize)
                }
                _ => None,
            }
        }
        ConditionExpression::Component(_) => None,
    }
}

fn qepr_mt002_numeric_entry_diagnostic(
    configuration: &strategy::StrategyConfiguration,
    market_data: &strategy::CandidateMarketData,
    symbol: &str,
) -> String {
    let key = strategy::MarketSeriesKey {
        symbol: symbol.to_owned(),
        timeframe: configuration.market.signal_timeframe.clone(),
    };
    let Some(candles) = market_data.series.get(&key) else {
        return "MT002 numeric diagnostic series missing".into();
    };
    let Some(index) = candles.len().checked_sub(1) else {
        return "MT002 numeric diagnostic series empty".into();
    };
    let Some(period) = qepr_component_parameter_integer(
        &configuration.entry,
        strategy::StrategyComponent::RangeReversal,
        "lookback",
    ) else {
        return "MT002 range-reversal lookback missing".into();
    };
    let Some(volatility_period) = qepr_component_parameter_integer(
        configuration.regime.as_ref().unwrap(),
        strategy::StrategyComponent::ReturnVolatilityBand,
        "lookback",
    ) else {
        return "MT002 volatility lookback missing".into();
    };
    let Some(baseline_period) = qepr_component_parameter_integer(
        configuration.regime.as_ref().unwrap(),
        strategy::StrategyComponent::ReturnVolatilityBand,
        "baseline_lookback",
    ) else {
        return "MT002 volatility baseline missing".into();
    };
    let start = index.saturating_sub(period);
    let previous = &candles[start..index];
    let upper = previous
        .iter()
        .map(|candle| candle.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let lower = previous
        .iter()
        .map(|candle| candle.low)
        .fold(f64::INFINITY, f64::min);
    let range_position = (candles[index].close - lower) / (upper - lower);
    let rolling_volatility = |end: usize| {
        let first = end + 1 - volatility_period;
        (first..=end)
            .map(|bar| (candles[bar].close / candles[bar - 1].close - 1.0).abs())
            .sum::<f64>()
            / volatility_period as f64
    };
    let recent = rolling_volatility(index);
    let baseline_start = index + 1 - baseline_period;
    let baseline = (baseline_start..=index)
        .map(rolling_volatility)
        .sum::<f64>()
        / baseline_period as f64;
    format!(
        "MT002 numeric range_position={range_position:.6} (bearish requires >0.85), return_volatility_recent={recent:.8}, baseline={baseline:.8}, ratio={:.6} (band 0.75..=1.25), candle_open={:.8}, candle_close={:.8}",
        recent / baseline.max(1e-15),
        candles[index].open,
        candles[index].close
    )
}

fn qepr_mt006_numeric_entry_diagnostic(
    configuration: &strategy::StrategyConfiguration,
    market_data: &strategy::CandidateMarketData,
    symbol: &str,
) -> String {
    let key = strategy::MarketSeriesKey {
        symbol: symbol.to_owned(),
        timeframe: configuration.market.signal_timeframe.clone(),
    };
    let Some(candles) = market_data.series.get(&key) else {
        return "MT006 numeric diagnostic series missing".into();
    };
    let index = candles.len() - 1;
    let period = qepr_component_parameter_integer(
        &configuration.entry,
        strategy::StrategyComponent::DonchianBreakout,
        "lookback",
    )
    .unwrap();
    let volatility_period = qepr_component_parameter_integer(
        configuration.regime.as_ref().unwrap(),
        strategy::StrategyComponent::ReturnVolatilityBand,
        "lookback",
    )
    .unwrap();
    let baseline_period = qepr_component_parameter_integer(
        configuration.regime.as_ref().unwrap(),
        strategy::StrategyComponent::ReturnVolatilityBand,
        "baseline_lookback",
    )
    .unwrap();
    let upper = candles[index - period..index]
        .iter()
        .map(|candle| candle.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let rolling_volatility = |end: usize| {
        let first = end + 1 - volatility_period;
        (first..=end)
            .map(|bar| (candles[bar].close / candles[bar - 1].close - 1.0).abs())
            .sum::<f64>()
            / volatility_period as f64
    };
    let recent = rolling_volatility(index);
    let baseline_start = index + 1 - baseline_period;
    let baseline = (baseline_start..=index)
        .map(rolling_volatility)
        .sum::<f64>()
        / baseline_period as f64;
    let sma_period = qepr_component_parameter_integer(
        &configuration.entry,
        strategy::StrategyComponent::Sma,
        "lookback",
    )
    .unwrap();
    let sma = candles[index + 1 - sma_period..=index]
        .iter()
        .map(|candle| candle.close)
        .sum::<f64>()
        / sma_period as f64;
    format!(
        "MT006 numeric close={:.8}, previous_donchian_high={upper:.8}, breakout_margin={:.8}, sma={sma:.8}, return_volatility_recent={recent:.8}, baseline={baseline:.8}, ratio={:.6} (band 0.75..=1.25)",
        candles[index].close,
        candles[index].close - upper,
        recent / baseline.max(1e-15)
    )
}

fn qepr_mt007_numeric_entry_diagnostic(
    configuration: &strategy::StrategyConfiguration,
    market_data: &strategy::CandidateMarketData,
    symbol: &str,
) -> String {
    let key = strategy::MarketSeriesKey {
        symbol: symbol.to_owned(),
        timeframe: configuration.market.signal_timeframe.clone(),
    };
    let Some(candles) = market_data.series.get(&key) else {
        return "MT007 numeric diagnostic series missing".into();
    };
    let index = candles.len() - 1;
    let vwap_period = qepr_component_parameter_integer(
        &configuration.entry,
        strategy::StrategyComponent::VwapDeviation,
        "lookback",
    )
    .unwrap();
    let baseline_regime = configuration.regime.as_ref().unwrap();
    let volatility_period = qepr_component_parameter_integer(
        baseline_regime,
        strategy::StrategyComponent::ReturnVolatilityBand,
        "lookback",
    )
    .unwrap();
    let baseline_period = qepr_component_parameter_integer(
        baseline_regime,
        strategy::StrategyComponent::ReturnVolatilityBand,
        "baseline_lookback",
    )
    .unwrap();
    let window = &candles[index + 1 - vwap_period..=index];
    let volume = window.iter().map(|candle| candle.volume).sum::<f64>();
    let vwap = window
        .iter()
        .map(|candle| (candle.high + candle.low + candle.close) / 3.0 * candle.volume)
        .sum::<f64>()
        / volume;
    let deviation_bps = (candles[index].close / vwap - 1.0) * 10_000.0;
    let rolling_volatility = |end: usize| {
        let first = end + 1 - volatility_period;
        (first..=end)
            .map(|bar| (candles[bar].close / candles[bar - 1].close - 1.0).abs())
            .sum::<f64>()
            / volatility_period as f64
    };
    let recent = rolling_volatility(index);
    let baseline_start = index + 1 - baseline_period;
    let baseline = (baseline_start..=index)
        .map(rolling_volatility)
        .sum::<f64>()
        / baseline_period as f64;
    format!(
        "MT007 numeric close={:.8}, vwap={vwap:.8}, deviation_bps={deviation_bps:.3} (price_below requires <-50), return_volatility_recent={recent:.8}, baseline={baseline:.8}, ratio={:.6} (band 0.75..=1.25), candle_open={:.8}",
        candles[index].close,
        recent / baseline.max(1e-15),
        candles[index].open
    )
}

/// Build deterministic completed OHLCV data without reimplementing any
/// candidate predicate. Scenarios deliberately span flat, trending, reversing,
/// impulse and volatility-changing markets; only Strategy's configured
/// evaluator can accept a generated case as an executable entry fixture.
fn qepr_evaluator_market_data(
    configuration: &strategy::StrategyConfiguration,
    scenario: u64,
) -> strategy::CandidateMarketData {
    let timeframe_ms = qepr_fixture_timeframe_ms(&configuration.market.signal_timeframe);
    let mut configured_history = configuration.market.minimum_warmup_bars as usize;
    qepr_collect_condition_history(&configuration.entry, &mut configured_history);
    if let Some(regime) = &configuration.regime {
        qepr_collect_condition_history(regime, &mut configured_history);
    }
    if let Some(invalidation) = &configuration.exits.signal_invalidation_condition {
        qepr_collect_condition_history(invalidation, &mut configured_history);
    }
    let bar_count = configured_history + 48;
    let first_symbol = configuration.market.symbols.first().unwrap();
    let mut symbols = configuration
        .market
        .symbols
        .iter()
        .chain(configuration.market.reference_markets.iter())
        .cloned()
        .collect::<Vec<_>>();
    symbols.sort();
    symbols.dedup();
    let mut market_data = strategy::CandidateMarketData::default();
    for symbol in symbols {
        let is_primary = symbol == *first_symbol;
        let mut close = 100.0;
        let mut candles = Vec::with_capacity(bar_count);
        for index in 0..bar_count {
            let remaining = bar_count.saturating_sub(index);
            let scenario_kind = scenario % 18;
            let directional_drift = if configuration.candidate_id == "DAY009" {
                if is_primary {
                    0.0
                } else {
                    // DAY009 has an independent BTC-SMA200 gate. Give its
                    // deterministic reference stream a positive trend, while
                    // the configured evaluator remains solely responsible for
                    // the exact entry decision.
                    0.0015
                }
            } else {
                match scenario_kind {
                    0 | 4 | 8 => 0.0008,
                    1 | 5 | 9 => -0.0008,
                    _ => 0.0,
                }
            };
            let mut change = qepr_fixture_noise(scenario / 13, &symbol, index)
                + if is_primary {
                    directional_drift
                } else if configuration.candidate_id == "DAY009" {
                    directional_drift
                } else if matches!(scenario_kind, 0 | 2 | 4 | 6 | 8 | 10) {
                    0.0003
                } else {
                    -0.0003
                };
            if configuration.candidate_id == "DAY009" && is_primary {
                if remaining <= 57 {
                    // Hold a completed flat range through the prior 55-bar
                    // lookback so the last close is the first genuine
                    // breakout edge in the generated input.
                    change = 0.0;
                }
                if remaining == 1 {
                    // The final completed close exceeds that exact lookback.
                    change = 0.06;
                }
            }
            if remaining <= 6 && !(configuration.candidate_id == "DAY009" && is_primary) {
                let sign = if matches!(scenario_kind, 1 | 3 | 5 | 7 | 9 | 11) {
                    -1.0
                } else {
                    1.0
                };
                change += if is_primary && scenario_kind == 12 {
                    match remaining {
                        2 => -0.040,
                        1 => 0.002,
                        _ => 0.0,
                    }
                } else {
                    match (scenario_kind % 6, remaining) {
                        (0, 1) => sign * 0.055,
                        (1, 1) => sign * 0.075,
                        (2, 2) => -sign * 0.035,
                        (2, 1) => sign * 0.060,
                        (3, 3) => -sign * 0.030,
                        (3, 2) => -sign * 0.020,
                        (3, 1) => sign * 0.065,
                        (4, 1) => sign * 0.030,
                        (5, 1) => -sign * 0.030,
                        _ => 0.0,
                    }
                };
            }
            if is_primary && scenario_kind == 13 && remaining <= 21 {
                change = if remaining == 1 { -0.001 } else { 0.00001 };
            }
            if is_primary && scenario_kind == 14 && remaining <= 21 {
                change = if remaining == 1 {
                    0.0348
                } else if index % 2 == 0 {
                    0.02
                } else {
                    -0.02
                };
            }
            if is_primary && scenario_kind == 15 {
                change = 0.001;
            }
            if is_primary && scenario_kind == 16 {
                change = if remaining == 1 { 0.006 } else { 0.001 };
            }
            if is_primary && scenario_kind == 17 {
                change = if remaining == 1 {
                    -0.015
                } else if remaining <= 20 {
                    0.0003
                } else {
                    0.001
                };
            }
            let open = if is_primary && scenario_kind == 14 && remaining == 1 {
                close * 1.04
            } else if is_primary && scenario_kind == 15 && remaining == 1 {
                close * 1.001
            } else if is_primary && scenario_kind == 17 && remaining == 1 {
                close * 0.98
            } else {
                close
            };
            let next_close = if is_primary && scenario_kind == 14 && remaining == 1 {
                open * 0.995
            } else if is_primary && scenario_kind == 15 && remaining == 1 {
                open * 0.9995
            } else if is_primary && scenario_kind == 17 && remaining == 1 {
                close * 0.985
            } else {
                (open * (1.0 + change)).max(0.01)
            };
            let absorption_fixture = is_primary && scenario_kind == 13 && remaining == 1;
            let wick = if is_primary && scenario_kind == 14 && remaining == 1 {
                open.abs() * 0.001
            } else if is_primary && scenario_kind == 17 && remaining == 1 {
                open.abs() * 0.002
            } else if absorption_fixture {
                open.abs() * 0.01
            } else if index + 1 == bar_count && scenario % 18 >= 8 {
                open.abs() * 0.08
            } else {
                open.abs() * 0.002
            };
            let open_time_ms = (index as u64).saturating_mul(timeframe_ms);
            candles.push(strategy::ConfiguredCandle {
                open_time_ms,
                close_time_ms: open_time_ms.saturating_add(timeframe_ms),
                open,
                high: open.max(next_close)
                    + if is_primary && scenario_kind == 12 && remaining == 2 {
                        open * 0.50
                    } else {
                        wick
                    },
                low: (open.min(next_close)
                    - if is_primary && scenario_kind == 12 && remaining == 2 {
                        open * 0.002
                    } else {
                        wick
                    })
                .max(0.001),
                close: next_close,
                volume: if absorption_fixture {
                    100.0
                } else if is_primary && scenario_kind == 13 {
                    1.0
                } else {
                    1.0 + (scenario % 7) as f64
                },
            });
            close = next_close;
        }
        market_data.insert(
            symbol.clone(),
            configuration.market.signal_timeframe.clone(),
            candles.clone(),
        );
        let mut higher_timeframes = std::collections::BTreeSet::new();
        qepr_collect_higher_timeframes(&configuration.entry, &mut higher_timeframes);
        if let Some(regime) = &configuration.regime {
            qepr_collect_higher_timeframes(regime, &mut higher_timeframes);
        }
        if let Some(invalidation) = &configuration.exits.signal_invalidation_condition {
            qepr_collect_higher_timeframes(invalidation, &mut higher_timeframes);
        }
        for higher_timeframe in higher_timeframes {
            let higher_timeframe_ms = qepr_fixture_timeframe_ms(&higher_timeframe);
            let primary_close_time_ms = candles.last().unwrap().close_time_ms;
            let higher_bar_count = (primary_close_time_ms / higher_timeframe_ms)
                .max(configuration.market.minimum_warmup_bars as u64 + 1)
                as usize;
            let mut higher_candles = Vec::with_capacity(higher_bar_count);
            let mut higher_close: f64 = 160.0;
            for higher_index in 0..higher_bar_count {
                let open_time_ms = (higher_index as u64).saturating_mul(higher_timeframe_ms);
                let open = higher_close;
                // The exact higher-timeframe evaluator decides whether this
                // completed series satisfies its configured trend predicate.
                let drift = if configuration.market.direction == strategy::TradeDirection::Short {
                    -0.004
                } else {
                    0.004
                };
                let next_close = (open * (1.0 + drift)).max(0.001);
                higher_candles.push(strategy::ConfiguredCandle {
                    open_time_ms,
                    close_time_ms: open_time_ms.saturating_add(higher_timeframe_ms),
                    open,
                    high: open.max(next_close) * 1.001,
                    low: (open.min(next_close) * 0.999).max(0.001),
                    close: next_close,
                    volume: 1.0,
                });
                higher_close = next_close;
            }
            market_data.insert(symbol.clone(), higher_timeframe, higher_candles);
        }
    }
    let primary_exchange_symbol = format!(
        "{}-USDT",
        configuration.market.symbols[0].trim_end_matches("USDT")
    );
    let minimum_size = qepr_test_spot_instrument(&primary_exchange_symbol)
        .expect("candidate's frozen instrument has a fixture filter")
        .2
        .parse::<f64>()
        .expect("instrument minimum size is numeric");
    // Scale all configured and reference series by one common positive factor
    // when the instrument minimum would otherwise exceed the test order cap.
    // This preserves every price-relative frozen predicate and keeps the
    // resulting production order above the real minimum without changing the
    // configured lot step or risk budget.
    let price_scale = (0.5 / minimum_size).min(1.0);
    if price_scale < 1.0 {
        for candles in market_data.series.values_mut() {
            for candle in candles {
                candle.open *= price_scale;
                candle.high *= price_scale;
                candle.low *= price_scale;
                candle.close *= price_scale;
            }
        }
    }
    market_data
}

fn qepr_evaluator_append_candle(
    market_data: &mut strategy::CandidateMarketData,
    configuration: &strategy::StrategyConfiguration,
    primary_symbol: &str,
    adverse_factor: f64,
) {
    let timeframe_ms = qepr_fixture_timeframe_ms(&configuration.market.signal_timeframe);
    for (key, candles) in &mut market_data.series {
        if key.timeframe != configuration.market.signal_timeframe {
            continue;
        }
        let previous = candles.last().unwrap();
        let open = previous.close;
        let adverse = key.symbol == primary_symbol;
        let close = if adverse {
            match configuration.market.direction {
                strategy::TradeDirection::Long => (open * adverse_factor).max(0.001),
                strategy::TradeDirection::Short => open / adverse_factor.max(0.001),
            }
        } else {
            open
        };
        let open_time_ms = previous.close_time_ms;
        candles.push(strategy::ConfiguredCandle {
            open_time_ms,
            close_time_ms: open_time_ms.saturating_add(timeframe_ms),
            open,
            high: open.max(close) * if adverse { 1.002 } else { 1.001 },
            low: (open.min(close) * if adverse { 0.998 } else { 0.999 }).max(0.001),
            close,
            volume: 1.0,
        });
    }
}

#[test]
fn frozen_qepr_portfolio_has_candidate_derived_entry_and_ordered_exit_evidence() {
    let mut frozen = Settings::default();
    let registered = seed_qepr_observation_registry(&mut frozen, 1)
        .expect("exact frozen QEPR configurations register for evaluator fixtures");
    assert_eq!(registered, 20);
    let expected_candidates = [
        "DAY001", "DAY004", "DAY005", "DAY009", "DAY010", "DE001", "DE011", "DE017", "MR001",
        "MR003", "MR004", "MR010", "MR011", "MR012", "MR021", "MR026", "MT001", "MT002", "MT006",
        "MT007",
    ]
    .into_iter()
    .collect::<std::collections::BTreeSet<_>>();
    let actual_candidates = frozen
        .qepr_observation_registry
        .values()
        .map(|registration| {
            registration
                .candidate_configuration_identity
                .candidate_id
                .as_str()
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(actual_candidates, expected_candidates);

    for registration in frozen.qepr_observation_registry.values() {
        let configuration = &registration.configuration;
        let content_hash = configuration
            .content_hash()
            .expect("frozen candidate configuration has a canonical hash");
        assert_eq!(
            content_hash, registration.candidate_configuration_identity.content_hash,
            "{} remains bound to its exact frozen config bytes",
            configuration.candidate_id
        );

        let mut accepted_entry = None;
        let mut last_evaluation_diagnostic = String::from("no candidate symbol was evaluated");
        let mut targeted_scenario_diagnostic =
            String::from("no profile-specific scenario evaluated");
        let mut best_candidate_diagnostic = (0_usize, String::new());
        'scenarios: for scenario in 0..192_u64 {
            let market_data = qepr_evaluator_market_data(configuration, scenario);
            let evaluation_time_ms = market_data
                .series
                .values()
                .next()
                .and_then(|candles| candles.last())
                .unwrap()
                .close_time_ms;
            for symbol in &configuration.market.symbols {
                let evaluation = match strategy::evaluate_candidate_entry(
                    configuration,
                    symbol,
                    &market_data,
                    evaluation_time_ms,
                ) {
                    Ok(evaluation) => evaluation,
                    Err(error) => {
                        last_evaluation_diagnostic = format!(
                            "scenario={scenario} symbol={symbol} evaluator_error={error:?}"
                        );
                        continue;
                    }
                };
                if evaluation.eligible {
                    accepted_entry = Some((market_data, evaluation));
                    break 'scenarios;
                }
                let numeric_diagnostic = match configuration.candidate_id.as_str() {
                    "MT002" if scenario % 18 == 15 => {
                        qepr_mt002_numeric_entry_diagnostic(configuration, &market_data, symbol)
                    }
                    "MT006" if scenario % 18 == 16 => {
                        qepr_mt006_numeric_entry_diagnostic(configuration, &market_data, symbol)
                    }
                    "MT007" if scenario % 18 == 17 => {
                        qepr_mt007_numeric_entry_diagnostic(configuration, &market_data, symbol)
                    }
                    _ => String::new(),
                };
                let diagnostic = format!(
                    "scenario={scenario} symbol={symbol} entry={} regime={} predicate_evidence={:?} {numeric_diagnostic}",
                    evaluation.entry_conditions_met,
                    evaluation.regime_conditions_met,
                    evaluation.predicate_evidence
                );
                let is_targeted_scenario = matches!(
                    (configuration.candidate_id.as_str(), scenario % 18),
                    ("MT002", 15) | ("MT006", 16) | ("MT007", 17) | ("MR026", 14)
                );
                if is_targeted_scenario && targeted_scenario_diagnostic.starts_with("no profile") {
                    targeted_scenario_diagnostic.clone_from(&diagnostic);
                }
                let true_predicates = evaluation
                    .predicate_evidence
                    .iter()
                    .filter(|evidence| evidence.observed_value == Some(true))
                    .count();
                if true_predicates > best_candidate_diagnostic.0 {
                    best_candidate_diagnostic = (true_predicates, diagnostic.clone());
                }
                last_evaluation_diagnostic = diagnostic;
            }
        }
        let (entry_market_data, entry_evaluation) = accepted_entry.unwrap_or_else(|| {
            panic!(
                "{} exact configured entry/regime semantics have no deterministic fixture in the bounded scenario set; targeted_scenario={targeted_scenario_diagnostic}; best_candidate={:?}; last_evaluation={last_evaluation_diagnostic}",
                configuration.candidate_id,
                best_candidate_diagnostic,
            )
        });
        assert!(entry_evaluation.entry_conditions_met);
        assert!(entry_evaluation.regime_conditions_met);
        assert!(entry_evaluation.eligible);
        assert_eq!(
            entry_evaluation.identity, registration.candidate_configuration_identity,
            "entry evidence retains the exact candidate/version/hash"
        );
        assert_eq!(
            entry_evaluation.timeframe,
            configuration.market.signal_timeframe
        );
        assert!(
            configuration
                .market
                .symbols
                .contains(&entry_evaluation.symbol)
        );

        let first_rule = configuration
            .exits
            .ordered_rules
            .first()
            .unwrap_or_else(|| {
                panic!(
                    "{} has no ordered configured exit",
                    configuration.candidate_id
                )
            });
        let first_rule_json = serde_json::to_value(first_rule).unwrap();
        let held_bars = first_rule_json["parameters"]["bars"]["value"]
            .as_u64()
            .unwrap_or(0) as u32;
        let (exit_market_data, exit_held_bars, entry_atr) = match first_rule.component {
            strategy::ExitComponent::FixedHoldingPeriod
            | strategy::ExitComponent::MaximumHoldingPeriod => {
                assert!(
                    held_bars > 0,
                    "{} holding-period exit has exact bars",
                    configuration.candidate_id
                );
                (entry_market_data.clone(), held_bars, None)
            }
            strategy::ExitComponent::SignalInvalidation
            | strategy::ExitComponent::AtrStopLoss
            | strategy::ExitComponent::AtrTrailingStop
            | strategy::ExitComponent::AtrCloseTrailingStop
            | strategy::ExitComponent::AtrBracketStopTarget => {
                let mut exit_market_data = entry_market_data.clone();
                qepr_evaluator_append_candle(
                    &mut exit_market_data,
                    configuration,
                    &entry_evaluation.symbol,
                    0.01,
                );
                (exit_market_data, 1, Some(1.0))
            }
            other => panic!(
                "{} first ordered exit {other:?} has no deterministic lifecycle fixture",
                configuration.candidate_id
            ),
        };
        let entry_candles = entry_market_data
            .series
            .get(&strategy::MarketSeriesKey {
                symbol: entry_evaluation.symbol.clone(),
                timeframe: configuration.market.signal_timeframe.clone(),
            })
            .unwrap();
        let exit_time_ms = exit_market_data
            .series
            .get(&strategy::MarketSeriesKey {
                symbol: entry_evaluation.symbol.clone(),
                timeframe: configuration.market.signal_timeframe.clone(),
            })
            .unwrap()
            .last()
            .unwrap()
            .close_time_ms;
        let exit_position = strategy::CandidatePositionSnapshot {
            identity: entry_evaluation.identity.clone(),
            symbol: entry_evaluation.symbol.clone(),
            direction: configuration.market.direction,
            entry_price: entry_candles.last().unwrap().close,
            entry_time_ms: entry_candles.last().unwrap().close_time_ms,
            entry_atr,
            held_bars: exit_held_bars,
        };
        let exit = strategy::evaluate_candidate_exit(
            configuration,
            &exit_market_data,
            &exit_position,
            exit_time_ms,
        )
        .unwrap_or_else(|error| {
            panic!(
                "{} exact configured exit evaluator failed: {error:?}",
                configuration.candidate_id
            )
        })
        .unwrap_or_else(|| {
            panic!(
                "{} exact configured ordered exit did not trigger on its deterministic fixture",
                configuration.candidate_id
            )
        });
        assert_eq!(exit.identity, entry_evaluation.identity);
        assert_eq!(exit.component, first_rule.component);
        assert_eq!(exit.rule_index, 0);
        assert!(exit.trigger_price.is_finite() && exit.trigger_price > 0.0);
    }
}

fn versioned_lifecycle_dashboard(fixture_index: usize, source_key: &str) -> Dashboard {
    let mut dashboard = benchmark_precomputed_ingress_dashboard(fixture_index, "BTC-USDT");
    let signal = dashboard
        .best
        .first_mut()
        .expect("benchmark dashboard contains one selected signal");
    let strategy_name = signal
        .strategy
        .as_deref()
        .expect("benchmark signal has a registered strategy");
    let strategy_kind = strategy::Strategy::from_name(strategy_name)
        .expect("benchmark strategy name is registered");
    let parameters = serde_json::from_value::<BTreeMap<String, f64>>(
        signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_parameters"))
            .cloned()
            .expect("benchmark signal includes strategy parameters"),
    )
    .expect("benchmark strategy parameters are numeric");
    let profile_id = strategy::profile_id(&signal.symbol, strategy_name, &parameters);
    let decision = signal
        .strategy_decision
        .get_or_insert_with(|| serde_json::json!({}));
    decision["learning_profile_id"] = serde_json::json!(profile_id);
    // The deterministic fixture uses the built-in version-zero profile; live
    // workers send the same field from their authoritative profile snapshot.
    decision["learning_profile_version"] = serde_json::json!(0);
    let source_event_id = format!("insights-event:v1:sha256:{source_key}");
    let identity = strategy::LiveStrategyEventIdentity::for_thesis(
        &source_event_id,
        strategy_kind,
        &signal.symbol,
        &profile_id,
        &signal.direction,
        None,
    );
    decision["live_worker_event_id"] = serde_json::json!(identity.event_id);
    decision["live_worker_event_identity_version"] = serde_json::json!(identity.schema_version);
    decision["live_worker_episode_id"] = serde_json::json!(identity.episode_id);
    dashboard
}

fn paired_revsfp_assignment(
    request_id: &str,
    arm_id: &str,
    arm_role: &str,
    source_signal: Signal,
    attribution: strategy::StructureAttribution,
    decision_time_ms: u64,
    expires_at_ms: u64,
    pair_notional_budget_usd: f64,
    pair_stop_risk_budget_usd: f64,
    paired_action_sha256: String,
    action: ScoutExecutionArmAction,
) -> ScoutExecutionAssignment {
    let decision = source_signal
        .strategy_decision
        .as_ref()
        .expect("source REV-SFP signal carries its worker decision");
    let source_insight_event_id = decision
        .get("source_insight_event_id")
        .or_else(|| decision.get("live_worker_event_id"))
        .and_then(serde_json::Value::as_str)
        .expect("source REV-SFP signal carries an event ID")
        .to_owned();
    let profile_id = decision
        .get("learning_profile_id")
        .and_then(serde_json::Value::as_str)
        .expect("source REV-SFP signal carries a profile ID")
        .to_owned();
    let profile_version = decision
        .get("learning_profile_version")
        .and_then(serde_json::Value::as_u64)
        .expect("source REV-SFP signal carries a profile version");
    let cluster_id = attribution.opportunity_cluster_id.clone();
    let mut assignment = ScoutExecutionAssignment {
        schema_version: 1,
        request_id: request_id.to_owned(),
        source_insight_event_id,
        opportunity_cluster_id: cluster_id,
        family_id: "pending".into(),
        comparison_id: "pending".into(),
        paired_action_sha256,
        arm_id: arm_id.to_owned(),
        arm_role: arm_role.to_owned(),
        profile_id,
        profile_version,
        decision_time_ms,
        expires_at_ms,
        pair_notional_budget_usd,
        pair_stop_risk_budget_usd,
        arm_notional_cap_usd: pair_notional_budget_usd / 2.0,
        arm_stop_risk_cap_usd: pair_stop_risk_budget_usd / 2.0,
        symbol: source_signal.symbol.clone(),
        strategy: source_signal
            .strategy
            .clone()
            .expect("REV-SFP signal uses a registered strategy"),
        direction: source_signal.direction.clone(),
        source_signal,
        attribution,
        action,
    };
    assignment.family_id = scout_assignment_family_id(&assignment)
        .expect("paired assignment has a stable opportunity-family identity");
    assignment.comparison_id =
        scout_assignment_comparison_id(&assignment.family_id, &assignment.paired_action_sha256)
            .expect("paired action has a stable comparison identity");
    assignment
}

async fn post_scout_assignment(
    app: &axum::Router,
    assignment: &ScoutExecutionAssignment,
) -> (axum::http::StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/internal/scout-execution-assignment")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::to_vec(assignment).expect("assignment JSON encodes"),
                ))
                .expect("assignment HTTP request builds"),
        )
        .await
        .expect("local AutoTrader assignment router responds");
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .expect("assignment receipt body reads")
        .to_bytes();
    (
        status,
        serde_json::from_slice(&body).expect("assignment route returns its receipt DTO"),
    )
}

async fn wait_for_safe_pair_book(
    paper_market: &paper_exchange::market_data::MarketData,
    feed_paused: &Arc<std::sync::atomic::AtomicBool>,
) {
    let mut last_book = None;
    let wait_result = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let book = paper_market.book("BTC-USDT");
            let now_ms = current_time_ms();
            let memory_book_is_safe = book.as_ref().is_some_and(|book| {
                book.bids
                    .first()
                    .is_some_and(|level| (level.price - 99.99).abs() < 1e-9)
                    && book
                        .asks
                        .first()
                        .is_some_and(|level| (level.price - 100.01).abs() < 1e-9)
                    && book.source_cursor.is_some_and(|cursor| cursor > 0)
                    && book.updated_at_ms > 0
                    && book.updated_at_ms <= now_ms
                    && now_ms.saturating_sub(book.updated_at_ms) <= 5_000
            });
            let rpc_book = if memory_book_is_safe {
                crate::service_rpc::execution_get("/internal/market-book?symbol=BTC-USDT")
                    .await
                    .ok()
            } else {
                None
            };
            let rpc_book_is_safe = rpc_book.as_ref().is_some_and(|book| {
                let updated_at_ms = book["updated_at_ms"].as_u64().unwrap_or_default();
                book["bids"][0]["price"].as_f64() == Some(99.99)
                    && book["asks"][0]["price"].as_f64() == Some(100.01)
                    && book["source_epoch"]
                        .as_str()
                        .is_some_and(|epoch| !epoch.trim().is_empty())
                    && book["source_cursor"]
                        .as_u64()
                        .is_some_and(|cursor| cursor > 0)
                    && book["source_record_id"]
                        .as_str()
                        .is_some_and(|record_id| !record_id.trim().is_empty())
                    && updated_at_ms > 0
                    && updated_at_ms <= now_ms
                    && now_ms.saturating_sub(updated_at_ms) <= 5_000
            });
            last_book = Some(serde_json::json!({
                "memory_book":book.as_ref().map(|book| serde_json::json!({
                    "bid":book.bids.first().map(|level|level.price),
                    "ask":book.asks.first().map(|level|level.price),
                    "cursor":book.source_cursor,
                    "updated_at_ms":book.updated_at_ms,
                })),
                "rpc_book":rpc_book,
                "now_ms":now_ms,
                "memory_book_is_safe":memory_book_is_safe,
                "rpc_book_is_safe":rpc_book_is_safe,
            }));
            if memory_book_is_safe && rpc_book_is_safe {
                break;
            }
            feed_paused.store(false, Ordering::Release);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if wait_result.is_err() {
        feed_paused.store(false, Ordering::Release);
        let current_mark =
            crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
                .await
                .ok();
        let mark_evidence = crate::service_rpc::execution_get(
            "/internal/market-mark-evidence?symbol=BTC-USDT&limit=20",
        )
        .await
        .ok();
        panic!(
            "deterministic FeedHandlers source did not publish the safe non-crossing pair book; last_book={last_book:?}; current_mark={current_mark:?}; mark_evidence={mark_evidence:?}"
        );
    }
}

async fn latest_fresh_executable_quote_sample(
    state: &AutoTraderState,
    symbol: &str,
) -> Option<serde_json::Value> {
    let mark = state
        .paper_exchange_get(&format!("/internal/market-mark?symbol={symbol}"))
        .await
        .ok()?;
    let epoch = mark["source_epoch"].as_str()?;
    let cursor = mark["source_cursor"].as_u64()?;
    let source_record_id = mark["source_record_id"].as_str()?;
    let now_ms = current_time_ms();
    let timestamp_ms = mark["updated_at_ms"].as_u64()?;
    (mark["symbol"] == symbol
        && mark["source_system"] == "paper_exchange.market_data_cache"
        && mark["symbol_freshness"]["state"] == "fresh"
        && cursor > 0
        && timestamp_ms <= now_ms
        && now_ms.saturating_sub(timestamp_ms) <= 5_000
        && !epoch.trim().is_empty()
        && !source_record_id.trim().is_empty()
        && mark["bid"]
            .as_f64()
            .is_some_and(|bid| bid.is_finite() && bid > 0.0)
        && mark["ask"]
            .as_f64()
            .is_some_and(|ask| ask.is_finite() && ask >= mark["bid"].as_f64().unwrap_or_default()))
    .then_some(mark)
}

async fn wait_for_isolated_safe_pair_book(
    market: &paper_exchange::market_data::MarketData,
    clock: &AtomicU64,
    feed_paused: &Arc<std::sync::atomic::AtomicBool>,
) {
    let mut last_book = None;
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let book = market.book("BTC-USDT");
            let now_ms = clock.load(Ordering::Acquire);
            let safe = book.as_ref().is_some_and(|book| {
                book.bids
                    .first()
                    .is_some_and(|level| (level.price - 99.99).abs() < 1e-9)
                    && book
                        .asks
                        .first()
                        .is_some_and(|level| (level.price - 100.01).abs() < 1e-9)
                    && book
                        .source_epoch
                        .as_deref()
                        .is_some_and(|epoch| !epoch.is_empty())
                    && book.source_cursor.is_some_and(|cursor| cursor > 0)
                    && book
                        .source_record_id
                        .as_deref()
                        .is_some_and(|record| !record.is_empty())
                    && book.updated_at_ms <= now_ms
                    && now_ms.saturating_sub(book.updated_at_ms) <= 5_000
            });
            last_book = book.as_ref().map(|book| {
                serde_json::json!({
                    "bid":book.bids.first().map(|level|level.price),
                    "ask":book.asks.first().map(|level|level.price),
                    "source_epoch":book.source_epoch,
                    "source_cursor":book.source_cursor,
                    "source_record_id":book.source_record_id,
                    "updated_at_ms":book.updated_at_ms,
                    "now_ms":now_ms,
                })
            });
            if safe {
                // Keep the safe, non-crossing source quote flowing while the
                // arm is prepared. Pausing here creates an artificial source
                // coverage gap that the production sampler must reject.
                feed_paused.store(false, Ordering::Release);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        result.is_ok(),
        "isolated Paper MarketData did not publish the exact safe source quote; last_book={last_book:?}"
    );
}

async fn start_deterministic_book_feed(
    clock: Arc<AtomicU64>,
    initial_timestamp_ms: u64,
    paused: Arc<std::sync::atomic::AtomicBool>,
    crossed: Arc<std::sync::atomic::AtomicBool>,
    exit_quote: Arc<StdMutex<Option<(f64, f64)>>>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("isolated deterministic feed listener binds");
    let address = listener
        .local_addr()
        .expect("isolated feed listener has an address");
    drop(listener);
    let endpoint = format!("ws://{address}");
    let feed = DeterministicBookFeed {
        clock,
        initial_timestamp_ms,
        paused,
        crossed,
        exit_quote,
        ..DeterministicBookFeed::default()
    };
    let server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(feed.clone()))))
            .serve()
            .await
            .expect("isolated deterministic FeedHandlers boundary serves book events");
    });
    (endpoint, server)
}

async fn start_lifecycle_responder_service(
    service: LifecycleResponder,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("isolated lifecycle service listener binds");
    let address = listener
        .local_addr()
        .expect("isolated lifecycle service listener has an address");
    drop(listener);
    let endpoint = format!("ws://{address}");
    let server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
            .serve()
            .await
            .expect("isolated lifecycle RSocket service serves its local router");
    });
    (endpoint, server)
}

async fn execute_scout_arm_through_real_pm(
    state: &AutoTraderState,
    app: &axum::Router,
    responder: &LifecycleResponder,
    assignment: &ScoutExecutionAssignment,
    crossed_book: &Arc<std::sync::atomic::AtomicBool>,
    exit_quote: &Arc<StdMutex<Option<(f64, f64)>>>,
    feed_paused: &Arc<std::sync::atomic::AtomicBool>,
    pm_endpoint: &str,
) -> (serde_json::Value, CanonicalLifecycleIdentity, FeedbackEvent) {
    let admission_now_ms = state.now_ms();
    assert!(
        assignment.source_signal.timestamp <= admission_now_ms
            && admission_now_ms.saturating_sub(assignment.source_signal.timestamp)
                <= MAX_SIGNAL_AGE_SECONDS * 1_000,
        "paired arm enters with its immutable source event inside the production freshness bound: now={admission_now_ms}, source_timestamp={}, max_age_ms={}",
        assignment.source_signal.timestamp,
        MAX_SIGNAL_AGE_SECONDS * 1_000
    );
    let preflight_book = state
        .paper_exchange_get(&format!(
            "/internal/market-book?symbol={}",
            assignment.symbol
        ))
        .await
        .ok();
    let preflight_book_is_fresh = preflight_book.as_ref().is_some_and(|book| {
        let updated_at_ms = book["updated_at_ms"].as_u64().unwrap_or_default();
        updated_at_ms > 0
            && current_time_ms().saturating_sub(updated_at_ms) <= 5_000
            && market_book_has_source_identity(book, &assignment.symbol)
    });
    assert!(
        preflight_book_is_fresh,
        "paired arm must reach assignment with its own fresh source-identified Paper Exchange book: endpoint={:?}, book={preflight_book:?}",
        state.paper_exchange_endpoint_for_test()
    );
    let (status, receipt) = post_scout_assignment(app, assignment).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{receipt}");
    if receipt["disposition"] != "reserved" {
        let book_after_admission = state
            .paper_exchange_get(&format!(
                "/internal/market-book?symbol={}",
                assignment.symbol
            ))
            .await
            .ok();
        let now_ms = state.now_ms();
        let direct_book_summary = book_after_admission.as_ref().map(|book| {
            let updated_at_ms = book["updated_at_ms"].as_u64().unwrap_or_default();
            serde_json::json!({
                "updated_at_ms":updated_at_ms,
                "state_now_ms":now_ms,
                "wall_now_ms":current_time_ms(),
                "age_from_state_ms":now_ms.saturating_sub(updated_at_ms),
                "fresh_by_state_clock":updated_at_ms > 0 && now_ms.saturating_sub(updated_at_ms) <= 5_000,
                "source_identity_valid":market_book_has_source_identity(book, &assignment.symbol),
                "source_epoch":book["source_epoch"],
                "source_cursor":book["source_cursor"],
                "source_record_id":book["source_record_id"],
                "endpoint":state.paper_exchange_endpoint_for_test(),
            })
        });
        panic!(
            "paired arm admission did not reserve: receipt={receipt}; book_after_admission={direct_book_summary:?}"
        );
    }
    let (cooldown_snapshot, pair_allocator_diagnostics) = {
        let settings = state.settings.lock().await;
        (
            settings.post_stop_reentry_cooldowns.clone(),
            serde_json::json!({
                "aggregate_position":settings.positions.get(&assignment.symbol),
                "strategy_positions":settings.strategy_positions.get(&assignment.symbol),
                "orders":settings.orders.iter().filter(|order| order.symbol == assignment.symbol)
                    .map(|order|serde_json::json!({
                        "status":order.status,"purpose":order.purpose,"strategy":order.strategy,
                        "quantity":order.quantity,"filled_quantity":order.filled_quantity,
                        "reserved_notional":order.reserved_notional,"decision_id":order.decision_id,
                    })).collect::<Vec<_>>(),
                "assignments":settings.scout_execution_assignments.values()
                    .filter(|receipt|receipt.family_id == assignment.family_id)
                    .collect::<Vec<_>>(),
                "daily_notional_limit":settings.daily_notional_limit,
                "max_order_notional":settings.max_order_notional,
            }),
        )
    };
    assert_eq!(
        receipt["disposition"], "reserved",
        "receipt={receipt}; cooldowns={cooldown_snapshot:?}; allocator={pair_allocator_diagnostics}"
    );
    assert_eq!(receipt["family_id"], assignment.family_id);
    assert_eq!(receipt["comparison_id"], assignment.comparison_id);
    assert_eq!(receipt["arm_id"], assignment.arm_id);
    let decision_id = receipt["decision_id"]
        .as_str()
        .expect("accepted Scout assignment has an order decision ID")
        .to_owned();

    let resting = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let order = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .find(|order| order.decision_id.as_deref() == Some(decision_id.as_str()))
                .cloned();
            if order
                .as_ref()
                .is_some_and(|order| matches!(order.status.as_str(), "resting" | "filled"))
            {
                break order.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("real PM durably accepts the Scout arm order");
    if resting.status != "filled" {
        let pm_order_wait = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let pm_orders =
                    crate::service_rpc::position_get_at(pm_endpoint, "/positions/orders")
                        .await
                        .expect("real PM order ledger is readable before crossing");
                if pm_orders["orders"].as_array().is_some_and(|orders| {
                    orders.iter().any(|order| {
                        order["symbol"] == assignment.symbol
                            && order["side"] == "buy"
                            && resting.submitted_limit_price.is_some_and(|limit| {
                                order["limit_price"]
                                    .as_f64()
                                    .is_some_and(|price| (price - limit).abs() <= 1e-9)
                            })
                    })
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        if pm_order_wait.is_err() {
            let local_order = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .find(|order| order.decision_id.as_deref() == Some(decision_id.as_str()))
                .cloned()
                .and_then(|order| serde_json::to_value(order).ok());
            let pm_orders = crate::service_rpc::position_get_at(pm_endpoint, "/positions/orders")
                .await
                .ok();
            panic!(
                "real PM did not retain the assigned order before crossing; local={local_order:?}; pm={pm_orders:?}"
            );
        }
        feed_paused.store(false, Ordering::Release);
        crossed_book.store(true, Ordering::Release);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let book = state
                    .paper_exchange_get("/internal/market-book?symbol=BTC-USDT")
                    .await
                    .ok();
                if book.as_ref().is_some_and(|book| {
                    book["bids"][0]["price"].as_f64() == Some(99.97)
                        && book["asks"][0]["price"].as_f64() == Some(99.98)
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("FeedHandlers published the exact crossing quote before maker reconciliation");
        let resting_limit = resting
            .submitted_limit_price
            .expect("resting passive order has its submitted limit");
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let mark = state
                    .paper_exchange_get("/internal/market-mark?symbol=BTC-USDT")
                    .await
                    .ok();
                if mark.as_ref().is_some_and(|mark| {
                    mark["ask"].as_f64().is_some_and(|ask| ask <= resting_limit)
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Paper Exchange publishes a sourced mark crossing the exact passive limit");
    }
    feed_paused.store(false, Ordering::Release);
    let entry_result = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let _ = reconcile_maker_fills(pm_endpoint, state).await;
            let order = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .find(|order| order.decision_id.as_deref() == Some(decision_id.as_str()))
                .cloned();
            if order.as_ref().is_some_and(|order| order.status == "filled") {
                break order.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let entry = match entry_result {
        Ok(order) => order,
        Err(_) => {
            let order = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .find(|order| order.decision_id.as_deref() == Some(decision_id.as_str()))
                .cloned();
            let order_summary = serde_json::to_value(order).unwrap_or(serde_json::Value::Null);
            let pm_orders = crate::service_rpc::position_get_at(pm_endpoint, "/positions/orders")
                .await
                .ok();
            let match_requests = responder
                .requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .filter(|request| request.path == "/internal/orders/match")
                .map(|request| request.body.clone())
                .collect::<Vec<_>>();
            let paper_router = responder
                .paper_exchange_router
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let paper_ledger = if let Some(router) = paper_router {
                match router
                    .oneshot(
                        Request::builder()
                            .method("GET")
                            .uri("/internal/orders/match/ledger")
                            .body(axum::body::Body::empty())
                            .unwrap(),
                    )
                    .await
                {
                    Ok(response) => response
                        .into_body()
                        .collect()
                        .await
                        .ok()
                        .map(|body| body.to_bytes())
                        .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok()),
                    Err(_) => None,
                }
            } else {
                None
            };
            let mark = state
                .paper_exchange_get("/internal/market-mark?symbol=BTC-USDT")
                .await
                .ok();
            panic!(
                "real Paper Exchange resting-limit matcher did not fill assigned arm; local_order={order_summary}; pm_orders={pm_orders:?}; match_requests={match_requests:?}; paper_ledger={paper_ledger:?}; sourced_mark={mark:?}"
            );
        }
    };
    assert_eq!(entry.status, "filled");
    let (assigned_position, pair_position_diagnostics) = {
        let settings = state.settings.lock().await;
        let assigned_position = settings
            .strategy_positions
            .get(&assignment.symbol)
            .into_iter()
            .flat_map(|lots| lots.iter())
            .find(|(_, position)| {
                position.quantity.abs() > 1e-12
                    && position.scout_arm_position_key.is_some()
                    && position.strategy_decision.as_ref().is_some_and(|decision| {
                        decision["scout_execution_assignment"]["requestId"] == assignment.request_id
                    })
            })
            .map(|(key, position)| (key.clone(), position.clone()));
        let diagnostics = serde_json::json!({
            "positions": settings.strategy_positions.get(&assignment.symbol),
            "orders": settings.orders.iter()
                .filter(|order| order.decision_id.as_deref() == Some(decision_id.as_str()))
                .map(|order| serde_json::json!({
                    "status":order.status,
                    "execution_order_id":order.execution_order_id,
                    "decision_mark":order.decision_mark,
                    "revalidation_snapshot":order.revalidation_snapshot,
                })).collect::<Vec<_>>(),
        });
        (assigned_position, diagnostics)
    };
    let (position_key, position) = assigned_position.unwrap_or_else(|| {
        panic!(
            "actual PM fill creates one isolated Scout arm position; diagnostics={pair_position_diagnostics}"
        )
    });
    assert!(position.quantity > 0.0);
    assert_eq!(
        position.scout_arm_position_key.as_deref(),
        Some(position_key.as_str())
    );
    assert_eq!(position.entry_fill_links.len(), 1);
    assert_eq!(
        position.initial_risk_reference.as_ref().unwrap().status,
        "complete"
    );
    assert_eq!(
        position.lifecycle_identity.as_ref().unwrap().entry_policy,
        "exploratory"
    );
    assert_eq!(
        position
            .lifecycle_identity
            .as_ref()
            .unwrap()
            .structure_attribution,
        Some(assignment.attribution.clone())
    );
    assert!(
        position
            .executable_entry_context
            .as_ref()
            .is_some_and(|context| {
                context["opportunity_cluster_id"] == assignment.opportunity_cluster_id
                    && context["scout_execution_assignment"]["comparisonId"]
                        == assignment.comparison_id
            }),
        "an attributed executable arm must retain its exact source mark and paired-arm context; diagnostics={pair_position_diagnostics}"
    );
    if let ScoutExecutionArmAction::Structural {
        stop_price,
        target_price,
        ..
    } = &assignment.action
    {
        let decision_mid = entry
            .decision_mid
            .expect("the entry reservation retains its actual decision-time mid");
        let expected_stop_percent = (decision_mid - *stop_price).abs() / decision_mid * 100.0;
        let expected_target_percent = (*target_price - decision_mid).abs() / decision_mid * 100.0;
        let executable_anchor_risk_percent = (position.average_entry_price - *stop_price).abs()
            / position.average_entry_price
            * 100.0;
        assert!(position.stop_loss_percent.unwrap() + 1e-9 >= executable_anchor_risk_percent);
        assert!(position.stop_loss_percent.unwrap() + 1e-9 >= expected_stop_percent);
        assert!((position.take_profit_percent.unwrap() - expected_target_percent).abs() < 1e-8);
        assert_eq!(
            position.strategy_decision.as_ref().unwrap()["scout_execution_assignment"]["action"]["stop_price"],
            *stop_price
        );
        assert_eq!(
            position.strategy_decision.as_ref().unwrap()["scout_execution_assignment"]["action"]["target_price"],
            *target_price
        );
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let account = crate::service_rpc::position_get_at(pm_endpoint, "/positions/account")
                .await
                .ok();
            if account
                .as_ref()
                .is_some_and(|account| account["equity_available"].as_bool() == Some(true))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("PM has a fresh sourced mark and quote-to-USD conversion before stop arming");
    ensure_protective_stops(state)
        .await
        .expect("the source-defined arm stop is persisted through the real PM barrier API");
    let (barrier_id, stop_diagnostics) = {
        let settings = state.settings.lock().await;
        let position = &settings.strategy_positions[&assignment.symbol][&position_key];
        let barrier_id = position
            .protective_stops
            .last()
            .map(|stop| stop.barrier_id.clone());
        let diagnostics = serde_json::json!({
            "quantity":position.quantity,
            "stop_loss_percent":position.stop_loss_percent,
            "initial_risk_reference":position.initial_risk_reference,
            "risk_note":settings.last_risk_note,
        });
        (barrier_id, diagnostics)
    };
    let barrier_id = if let Some(barrier_id) = barrier_id {
        barrier_id
    } else {
        let account = crate::service_rpc::position_get_at(pm_endpoint, "/positions/account")
            .await
            .ok();
        let market_mark = state
            .paper_exchange_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .ok();
        panic!(
            "assigned position retains its real protective stop; diagnostics={stop_diagnostics}; account={account:?}; market_mark={market_mark:?}"
        );
    };
    let barriers = crate::service_rpc::position_get_at(pm_endpoint, "/positions/barriers")
        .await
        .expect("arm-local PM barrier ledger is available");
    let barrier_rows = barriers
        .as_array()
        .expect("PM barrier response is an array");
    let barrier = barrier_rows
        .iter()
        .find(|barrier| barrier["id"] == barrier_id && barrier["status"] == "armed")
        .unwrap_or_else(|| panic!("the exact arm stop is armed in Position Management; id={barrier_id}, barriers={barrier_rows:?}, local={stop_diagnostics}"));
    let trigger_price = barrier["trigger_price"]
        .as_f64()
        .expect("armed structural stop has an executable trigger");
    if let ScoutExecutionArmAction::Structural { stop_price, .. } = &assignment.action {
        assert!(
            (trigger_price - stop_price).abs() <= 0.05,
            "PM stop trigger {trigger_price} remains anchored to the assigned structural stop {stop_price}"
        );
    }
    let before_cursor = latest_fresh_executable_quote_sample(state, "BTC-USDT")
        .await
        .expect("Paper Exchange exposes the current source-identified executable quote")
        ["source_cursor"]
            .as_u64()
            .expect("prior executable quote has a cursor");
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((100.0, 100.02));
    // Resume the deterministic source feed and confirm PM observes a fresh
    // executable quote above the protective stop before testing the crossing.
    feed_paused.store(false, Ordering::Release);
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let quote = latest_fresh_executable_quote_sample(state, "BTC-USDT").await;
            if quote.as_ref().is_some_and(|quote| {
                quote["source_cursor"]
                    .as_u64()
                    .is_some_and(|cursor| cursor > before_cursor)
                    && quote["bid"].as_f64().is_some_and(|bid| bid > trigger_price)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a fresh source quote is observed before the structural stop crosses");
    let first_pretrigger_cursor = latest_fresh_executable_quote_sample(state, "BTC-USDT")
        .await
        .expect("Paper Exchange exposes the first fresh pre-trigger source quote")["source_cursor"]
        .as_u64()
        .expect("first pre-trigger quote has a cursor");
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let quote = latest_fresh_executable_quote_sample(state, "BTC-USDT").await;
            let next_pretrigger_quote = quote.as_ref().is_some_and(|quote| {
                quote["source_cursor"]
                    .as_u64()
                    .is_some_and(|cursor| cursor > first_pretrigger_cursor)
                    && quote["bid"].as_f64().is_some_and(|bid| bid > trigger_price)
            });
            if next_pretrigger_quote {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a second fresh source quote remains above the structural stop");
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((trigger_price - 0.03, trigger_price - 0.01));
    let (crossing_quote, filled_barriers) = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let quote = latest_fresh_executable_quote_sample(state, "BTC-USDT").await;
            let barriers = crate::service_rpc::position_get_at(pm_endpoint, "/positions/barriers")
                .await
                .ok();
            let quote_is_crossing = quote.as_ref().is_some_and(|quote| {
                quote["source_cursor"]
                    .as_u64()
                    .is_some_and(|cursor| cursor > before_cursor)
                    && quote["bid"]
                        .as_f64()
                        .is_some_and(|bid| bid <= trigger_price)
            });
            let barrier_is_filled = barriers.as_ref().is_some_and(|barriers| {
                barriers.as_array().is_some_and(|barriers| {
                    barriers
                        .iter()
                        .any(|barrier| barrier["id"] == barrier_id && barrier["status"] == "filled")
                })
            });
            if quote_is_crossing && barrier_is_filled {
                break (quote.unwrap(), barriers.unwrap());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the actual source quote triggers and Paper Exchange fills the PM stop");
    assert!(crossing_quote["bid"].as_f64().unwrap() <= trigger_price);
    let barrier_fill = filled_barriers
        .as_array()
        .unwrap()
        .iter()
        .find(|barrier| barrier["id"] == barrier_id)
        .unwrap();
    assert!(barrier_fill["average_execution_price"].as_f64().is_some());
    let _ = reconcile_maker_fills(pm_endpoint, state).await;
    let _ = maybe_exit_auto_position(state).await;
    sync_auto_positions(state).await.expect(
        "AutoTrader reconciles the closed PM/Paper position before emitting Learning feedback",
    );
    let preoutcome_identity = state
        .settings
        .lock()
        .await
        .canonical_lifecycle_links
        .get(&decision_id)
        .cloned()
        .expect("closed arm has a canonical lifecycle identity");
    let independent_reconciliation = crate::service_rpc::position_get_at(
        pm_endpoint,
        &format!(
            "/positions/closed-trade-reconciliation?trade_id={}",
            preoutcome_identity.trade_id
        ),
    )
    .await
    .ok();
    let (identity, outcome) = {
        let settings = state.settings.lock().await;
        assert!(settings.positions[&assignment.symbol].quantity.abs() < 1e-12);
        let identity = settings
            .canonical_lifecycle_links
            .get(&decision_id)
            .cloned()
            .expect("closed assignment keeps its canonical trade identity");
        let outcome = settings
            .feedback_outbox
            .iter()
            .find(|event| {
                matches!(event, FeedbackEvent::TradeOutcome { trade_id: Some(trade_id), .. }
                    if trade_id == &identity.trade_id)
            })
            .cloned();
        let outcome = outcome.unwrap_or_else(|| {
            let events = settings
                .feedback_outbox
                .iter()
                .map(|event| serde_json::to_value(event).unwrap_or(serde_json::Value::Null))
                .collect::<Vec<_>>();
            let execution_events = settings
                .execution_feedback_outbox
                .iter()
                .map(|event| serde_json::to_value(event).unwrap_or(serde_json::Value::Null))
                .collect::<Vec<_>>();
            let close_audits = settings
                .closed_trade_audit
                .iter()
                .filter(|audit| audit.trade_id.as_deref() == Some(identity.trade_id.as_str()))
                .map(|audit| {
                    serde_json::json!({
                        "status":audit.status,
                        "reason":audit.reason,
                        "symbol":audit.symbol,
                        "trade_id":audit.trade_id,
                    })
                })
                .collect::<Vec<_>>();
            let execution_event_count = settings.execution_feedback_outbox.len();
            panic!(
                "closed assigned arm queues canonical Learning feedback for {:?}; reconciliation={independent_reconciliation:?}; events={events:?}; execution_event_count={execution_event_count}; execution_events={execution_events:?}; close_audits={close_audits:?}",
                identity.trade_id,
            );
        });
        (identity, outcome)
    };
    let reconciliation = crate::service_rpc::position_get_at(
        pm_endpoint,
        &format!(
            "/positions/closed-trade-reconciliation?trade_id={}",
            identity.trade_id
        ),
    )
    .await
    .expect("PM independently reconciles the assigned closed trade");
    assert_eq!(
        reconciliation["status"], "reconciled",
        "independent PM reconciliation must resolve the exact canonical trade: {reconciliation}"
    );
    let outcome_json = serde_json::to_value(&outcome).expect("Learning outcome serializes");
    let lineage = &outcome_json["replay_context"]["lineage"];
    assert_eq!(
        lineage["structure_attribution"]["opportunity_cluster_id"],
        assignment.opportunity_cluster_id
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["comparison_id"],
        assignment.comparison_id,
        "arm={} decision={:?} strategy_decision={:?} executable_entry_context={:?}",
        assignment.arm_role,
        position.entry_decision_id,
        position.strategy_decision,
        position.executable_entry_context
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["arm_id"],
        assignment.arm_id
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["arm_role"],
        assignment.arm_role
    );
    assert_eq!(lineage["executable_arm_evidence"]["synthetic"], true);
    assert_eq!(
        lineage["executable_arm_evidence"]["disposition"], "complete",
        "arm={} evidence={}",
        assignment.arm_id, lineage["executable_arm_evidence"]
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["certification_eligible"],
        false
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["depth_evidence"]["status"],
        "available"
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["modeled_fill_eligibility"]["status"],
        "available"
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["fee_evidence"]["status"],
        "available"
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["slippage_evidence"]["status"],
        "available"
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["fx_evidence"]["status"],
        "available"
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["exit_trigger_execution"]["status"],
        "available"
    );
    assert_eq!(
        lineage["executable_arm_evidence"]["exit_cost_evidence"]["status"],
        "available"
    );
    assert!(
        lineage["executable_arm_evidence"]["blockers"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(lineage["executable_arm_evidence"]["quote_path_evidence"].is_null());
    let executable_evidence: strategy::ExecutableAlternativeEvidence =
        serde_json::from_value(lineage["executable_arm_evidence"].clone())
            .expect("path-free executable assignment evidence remains deserializable");
    assert!(executable_evidence.is_source_lineage_complete());
    assert!(!executable_evidence.is_executable_price_certifiable());
    assert!(!executable_evidence.is_certification_eligible());
    assert_eq!(
        lineage["independent_reconciliation"]["status"],
        "reconciled"
    );
    assert!(
        outcome_json["net_return_percent"]
            .as_f64()
            .is_some_and(|value| value < 0.0),
        "stop-triggered pair arm must preserve its measured after-cost negative return: {outcome_json}"
    );
    (receipt, identity, outcome)
}

fn versioned_trailing_lifecycle_dashboard(
    fixture_index: usize,
    source_key: &str,
    timestamp_ms: u64,
) -> (Dashboard, String, BTreeMap<String, f64>) {
    let mut dashboard = versioned_lifecycle_dashboard(fixture_index, source_key);
    let signal = &mut dashboard.best[0];
    signal.timestamp = timestamp_ms;
    let symbol = signal.symbol.clone();
    let direction = signal.direction.clone();
    let strategy_name = signal
        .strategy
        .as_deref()
        .expect("fixture signal has a strategy")
        .to_owned();
    let strategy_kind = Strategy::from_name(&strategy_name).unwrap();
    let decision = signal.strategy_decision.as_mut().unwrap();
    let mut parameters =
        serde_json::from_value::<BTreeMap<String, f64>>(decision["strategy_parameters"].clone())
            .unwrap();
    parameters.insert("stop_loss_percent".into(), 0.50);
    parameters.insert("take_profit_percent".into(), 0.80);
    parameters.insert("trailing_activation_percent".into(), 0.30);
    parameters.insert("trailing_distance_percent".into(), 0.10);
    parameters.insert("breakeven_activation_percent".into(), 0.25);
    let parameters = strategy::effective_parameter_values(
        strategy_kind,
        &symbol,
        &parameters,
        &BTreeMap::new(),
        None,
    );
    let profile_id = strategy::profile_id(&symbol, &strategy_name, &parameters);
    decision["strategy_parameters"] = serde_json::json!(parameters);
    decision["learning_profile_id"] = serde_json::json!(profile_id);
    decision["learning_profile_version"] = serde_json::json!(1);
    let source_event_id = format!("insights-event:v1:sha256:{source_key}");
    let event_identity = strategy::LiveStrategyEventIdentity::for_thesis(
        &source_event_id,
        strategy_kind,
        &symbol,
        &profile_id,
        &direction,
        None,
    );
    decision["live_worker_event_id"] = serde_json::json!(event_identity.event_id);
    decision["live_worker_event_identity_version"] =
        serde_json::json!(event_identity.schema_version);
    decision["live_worker_episode_id"] = serde_json::json!(event_identity.episode_id);
    (dashboard, profile_id, parameters)
}

fn prepare_strict_lifecycle_signal(signal: &mut Signal) {
    // AutoTrader's cycle clock is second-granular in this path. Keep the
    // deterministic signal timestamp at the same controlled instant.
    signal.timestamp = signal.timestamp / 1_000 * 1_000;
    // This controlled input clears the existing strict strength and score
    // bounds; production thresholds remain unchanged.
    signal.strength = 1.0;
    signal.score = 1.0;
    assert_eq!(signal.strategy.as_deref(), Some("live-momentum"));
    signal.market_regime = Some("trend".into());
    signal.entry_gate = Some(serde_json::json!({"selection_mode":"strict"}));
}

fn exit_profile_policy(
    symbol: &str,
    strategy: &str,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    as_of_ms: u64,
) -> strategy::LearnedExitProtectionPolicy {
    strategy::LearnedExitProtectionPolicy {
        symbol: symbol.to_owned(),
        strategy: strategy.to_owned(),
        profile_id: None,
        profile_version: None,
        stop_loss_percent: Some(stop_loss_percent),
        take_profit_percent: Some(take_profit_percent),
        activation_percent: 0.20,
        giveback_percent: 0.15,
        minimum_lock_percent: 0.10,
        maximum_holding_duration_ms: None,
        trailing_activation_percent: None,
        trailing_distance_percent: None,
        breakeven_activation_percent: None,
        sample_count: 40,
        training_count: 30,
        validation_count: 10,
        baseline_validation_mean_percent: 0.10,
        selected_validation_mean_percent: 0.15,
        validation_gain_percent: 0.05,
        validation_positive_rate: 0.70,
        validation_negative_difference_rate: 0.20,
        validation_tenth_percentile_difference_percent: -0.10,
        validation_worst_difference_percent: -0.25,
        as_of_ms,
    }
}

fn profile_exit_signal(symbol: &str, strategy: &str, timestamp: u64) -> Signal {
    Signal {
        range_location: None,
        symbol: symbol.to_owned(),
        direction: "bullish".into(),
        strength: 1.0,
        timestamp,
        stale: false,
        score: 1.0,
        ranging_probability: None,
        components: SignalComponents::default(),
        strategy_candidate: true,
        strategy: Some(strategy.to_owned()),
        strategy_decision: Some(serde_json::json!({})),
        market_regime: None,
        market_state: None,
        news_attribution: None,
        entry_gate: Some(serde_json::json!({"selection_mode":"exploratory"})),
        candle_reversals: Vec::new(),
        continuations: Vec::new(),
    }
}

fn restore_env(name: &str, value: Option<std::ffi::OsString>) {
    // SAFETY: this fixture serializes its own environment mutations and restores
    // each variable before returning. The test harness is single-process.
    unsafe {
        if let Some(value) = value {
            std::env::set_var(name, value);
        } else {
            std::env::remove_var(name);
        }
    }
}

fn assert_json_close(expected: &serde_json::Value, actual: &serde_json::Value, path: &str) {
    match (expected, actual) {
        (serde_json::Value::Object(expected), serde_json::Value::Object(actual)) => {
            assert_eq!(
                expected.keys().collect::<Vec<_>>(),
                actual.keys().collect::<Vec<_>>(),
                "{path} keys"
            );
            for (key, expected_value) in expected {
                assert_json_close(expected_value, &actual[key], &format!("{path}.{key}"));
            }
        }
        (serde_json::Value::Array(expected), serde_json::Value::Array(actual)) => {
            assert_eq!(expected.len(), actual.len(), "{path} array length");
            for (index, (expected_value, actual_value)) in expected.iter().zip(actual).enumerate() {
                assert_json_close(expected_value, actual_value, &format!("{path}[{index}]"));
            }
        }
        (serde_json::Value::Number(expected), serde_json::Value::Number(actual)) => {
            let expected = expected.as_f64().expect("finite JSON number");
            let actual = actual.as_f64().expect("finite JSON number");
            let tolerance = 1e-12 * expected.abs().max(1.0);
            assert!(
                (expected - actual).abs() <= tolerance,
                "{path}: expected {expected}, got {actual}"
            );
        }
        _ => assert_eq!(expected, actual, "{path}"),
    }
}

async fn learning_json_request(
    router: &axum::Router,
    method: &str,
    path: &str,
    payload: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    let mut request = axum::http::Request::builder().method(method).uri(path);
    let body = match payload {
        Some(payload) => {
            request = request.header("content-type", "application/json");
            axum::body::Body::from(serde_json::to_vec(&payload).unwrap())
        }
        None => axum::body::Body::empty(),
    };
    let response = router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
    });
    (status, value)
}

#[tokio::test]
async fn learning_snapshot_without_exit_policy_keeps_autotrader_baseline_after_restart() {
    let snapshot: strategy::LearnedProfileSnapshot = serde_json::from_value(serde_json::json!({
        "profiles": [],
        "strategy_size_multipliers": {}
    }))
    .expect("path-free Learning snapshot deserializes through the production DTO");
    assert!(snapshot.exit_protection_policies.is_empty());

    let state = benchmark_precomputed_ingress_state("learning-excursion-policy-handoff");
    let api = AutoTraderSocketApi::for_test_state(state.clone());
    api.apply_learning_snapshot(snapshot).await;
    let settings = state.settings.lock().await.clone();
    assert!(settings.learned_exit_protection_policies.is_empty());
    persist_settings_snapshot(&state.settings_path, &settings)
        .expect("Learning's unavailable candle evidence is persisted with AutoTrader settings");
    let restored = read_settings_database(&state.settings_path)
        .expect("AutoTrader policy database can be reopened")
        .expect("persisted settings exist");
    assert!(restored.learned_exit_protection_policies.is_empty());
    let _ = std::fs::remove_file(&state.settings_path);
    let _ = std::fs::remove_file(state.settings_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(state.settings_path.with_extension("sqlite-shm"));

    let mut signal = profile_exit_signal("BTC-USDT", "live-momentum", current_time_ms());
    let baseline_decision = signal.strategy_decision.clone();
    inject_learned_parameters(&restored, &mut signal);
    let decision = signal
        .strategy_decision
        .as_ref()
        .expect("decision metadata is present");
    assert_eq!(signal.strategy_decision, baseline_decision);
    assert!(decision.get("exit_policy_profile_id").is_none());
}

#[tokio::test]
async fn test_only_synthetic_learning_policy_is_rejected_by_operational_autotrader_after_restart() {
    let snapshot_json = learning::test_support::synthetic_structure_policy_snapshot().await;
    let snapshot: strategy::LearnedProfileSnapshot = serde_json::from_value(snapshot_json.clone())
        .expect("Learning emits the Strategy decision-snapshot DTO");
    assert_eq!(snapshot_json["synthetic"], true);
    assert_eq!(snapshot_json["mechanism_only"], true);
    assert_eq!(snapshot.structure_policies.len(), 1);
    assert!(snapshot.structure_policies[0].synthetic_evidence);
    assert!(!snapshot.structure_policies[0].is_publishable());
    assert!(
        snapshot
            .structure_policy_assessments
            .iter()
            .any(|assessment| {
                assessment.identity.catalogue_id == "REV-SFP"
                    && assessment
                        .action_certificate
                        .as_ref()
                        .is_some_and(|certificate| {
                            certificate["syntheticEvidencePresent"] == true
                                && certificate["testOnlyToken"] == snapshot_json["test_only_token"]
                        })
                    && assessment.publication_eligible
            }),
        "isolated test-only Learning output retains an explicit synthetic strict certificate"
    );

    let state = benchmark_precomputed_ingress_state("offline-rev-sfp-certificate-handoff");
    let api = AutoTraderSocketApi::for_test_state(state.clone());
    api.apply_learning_snapshot(snapshot).await;
    let settings = state.settings.lock().await.clone();
    assert!(
        settings.learned_structure_policies.is_empty(),
        "operational AutoTrader must reject a test-only certificate"
    );
    persist_settings_snapshot(&state.settings_path, &settings)
        .expect("the rejected policy state persists with AutoTrader settings");
    let restored = read_settings_database(&state.settings_path)
        .expect("the settings snapshot can be reopened")
        .expect("the persisted settings snapshot exists");
    assert!(
        restored.learned_structure_policies.is_empty(),
        "restart must preserve operational rejection"
    );

    let _ = std::fs::remove_file(&state.settings_path);
    let _ = std::fs::remove_file(state.settings_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(state.settings_path.with_extension("sqlite-shm"));
}

#[test]
fn test_only_synthetic_qualification_publishes_mechanism_policy_for_isolated_consumption() {
    let now_ms = current_time_ms();
    let fixture = learning::test_support::test_only_structure_policy_mechanism_fixture(
        now_ms,
        "test-only-profile-v1",
        1,
        "trend",
    );
    assert!(fixture.synthetic);
    assert!(fixture.mechanism_only);
    assert_eq!(
        fixture.qualification.envelope_kind,
        "test_only_synthetic_mechanism_envelope_not_certificate"
    );
    assert!(fixture.qualification.synthetic && fixture.qualification.mechanism_only);
    assert_eq!(
        fixture.qualification.qualification.result_kind,
        "test_only_mechanism_fixture_ready_not_empirical_qualification"
    );
    assert_eq!(
        fixture.qualification.qualification.test_only_token,
        fixture.capability_token
    );
    assert!(
        fixture
            .capability_token
            .starts_with("TEST_ONLY_SYNTHETIC_STRUCTURE_POLICY_MECHANISM_")
    );
    assert_eq!(
        fixture.policy.source_certificate_id,
        fixture.capability_token
    );
    assert_eq!(fixture.policy.policy_version, 1);
    assert!(fixture.policy.synthetic_evidence);
    assert_eq!(
        fixture.policy.test_only_token.as_deref(),
        Some(fixture.capability_token.as_str())
    );
    assert!(!fixture.policy.is_publishable());

    // Exercise AutoTrader's unchanged production eligibility filter, then
    // inject only into this isolated state. The test-only qualification and
    // publisher stages above create a mechanism DTO, not a Learning
    // certificate/snapshot, production publication, DB write, or empirical
    // qualification result.
    let strategy_envelope =
        learning::test_support::test_only_structure_policy_strategy_snapshot(&fixture);
    assert_eq!(strategy_envelope["synthetic"], true);
    assert_eq!(strategy_envelope["mechanism_only"], true);
    let strategy_scoped_policies: Vec<strategy::LearnedStructurePolicy> =
        serde_json::from_value(strategy_envelope["snapshot"]["structure_policies"].clone())
            .expect("Strategy adapter emits its production structure-policy contract");
    assert_eq!(strategy_scoped_policies, vec![fixture.policy.clone()]);

    assert!(
        super::apply_structure_policies(strategy_scoped_policies.clone(), now_ms).is_empty(),
        "operational AutoTrader intake must reject the test-only synthetic policy"
    );
    let accepted = super::apply_test_only_structure_policies(
        strategy_scoped_policies,
        now_ms,
        &fixture.capability_token,
    );
    assert_eq!(accepted.len(), 1);
    let key = format!("{}:v1", fixture.policy.policy_id);
    let mut isolated_settings = Settings::default();
    isolated_settings.strategies = vec![Strategy::LiveMomentum];
    let state = benchmark_fixture_state(
        isolated_settings,
        "test-only-structure-policy-capability",
        0,
    );
    {
        let mut settings = state.settings.blocking_lock();
        settings.test_only_structure_policy_token = Some(fixture.capability_token.clone());
        settings.learned_structure_policies = accepted;
        assert_eq!(
            settings.learned_structure_policies.get(&key),
            Some(&fixture.policy)
        );
    }
    assert!(
        !state.settings_path.exists(),
        "test capability must never create or persist an AutoTrader settings database"
    );

    // The same test-only token cannot defeat normal age validation.
    assert!(
        super::apply_test_only_structure_policies(
            vec![fixture.policy],
            now_ms.saturating_add(24 * 60 * 60 * 1_000 + 1),
            "TEST_ONLY_SYNTHETIC_STRUCTURE_POLICY_MECHANISM_V1",
        )
        .is_empty()
    );
}

struct AutoTraderEndpointRestore(Option<std::ffi::OsString>);

impl Drop for AutoTraderEndpointRestore {
    fn drop(&mut self) {
        restore_env("AUTO_TRADER_RSOCKET_URL", self.0.take());
        crate::service_rpc::clear_rpc_client_pool_for_tests();
    }
}

struct EndpointEnvironmentRestore {
    position: Option<std::ffi::OsString>,
    learning: Option<std::ffi::OsString>,
    paper_exchange: Option<std::ffi::OsString>,
}

struct IntegrationEnvironmentRestore(Vec<(&'static str, Option<std::ffi::OsString>)>);

struct LifecycleArtifactCleanup(Vec<PathBuf>);

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl LifecycleArtifactCleanup {
    fn add(&mut self, path: PathBuf) {
        self.0.push(path);
    }
}

/// Exercise an exact frozen candidate through the production AutoTrader,
/// Position Management, and Paper Exchange paths. The deterministic source
/// supplies candidate-specific market inputs, never evaluator or execution
/// results.
async fn run_real_frozen_candidate_lifecycle(
    frozen_registry: &Settings,
    candidate_id: &str,
    configured_candles: Arc<
        StdMutex<BTreeMap<strategy::MarketSeriesKey, Vec<strategy::ConfiguredCandle>>>,
    >,
    paper_clock: Arc<AtomicU64>,
    crossed_book: Arc<std::sync::atomic::AtomicBool>,
    exit_quote: Arc<StdMutex<Option<(f64, f64)>>>,
    paper_market: Arc<paper_exchange::market_data::MarketData>,
    artifact_cleanup: &mut LifecycleArtifactCleanup,
) {
    let registration = frozen_registry
        .qepr_observation_registry
        .values()
        .find(|item| item.candidate_configuration_identity.candidate_id == candidate_id)
        .unwrap_or_else(|| panic!("frozen registry contains exact {candidate_id} configuration"));
    let configuration = registration.configuration.clone();
    let identity = registration.candidate_configuration_identity.clone();
    assert_eq!(configuration.candidate_id, candidate_id);
    assert_eq!(
        configuration.content_hash().unwrap(),
        identity.content_hash,
        "{candidate_id} lifecycle remains bound to the exact frozen configuration hash"
    );
    let timeframe_ms = qepr_fixture_timeframe_ms(&configuration.market.signal_timeframe);
    let execution_symbol = qepr_lifecycle_execution_symbol(&configuration).to_owned();
    let exchange_symbol = format!("{}-USDT", execution_symbol.trim_end_matches("USDT"));
    let base_currency = execution_symbol.trim_end_matches("USDT").to_owned();
    let (tick_size, lot_step, minimum_size) = qepr_test_spot_instrument(&exchange_symbol)
        .unwrap_or_else(|| panic!("no source-verified SPOT filter fixture for {exchange_symbol}"));
    assert_eq!(
        configuration.market.direction,
        strategy::TradeDirection::Long,
        "{candidate_id} has no frozen/source-authenticated short instrument and account-capability contract; the harness must not synthesize one"
    );
    // Find an actually admitted fixture and a market outcome that triggers
    // the exact first configured exit. Strategy, not the fixture generator,
    // decides whether the frozen rule is satisfied.
    let stop_loss_percent = Settings::default().stop_loss_percent;
    let mut accepted = None;
    for scenario in 0..192_u64 {
        let mut market_data = qepr_evaluator_market_data(&configuration, scenario);
        // Strategy fixtures use normalized low-price candles. Rebase BTC's
        // deterministic price axis so the source-filter-compliant one-tick
        // book also exercises the unchanged execution-cost ceiling; this
        // positive scaling preserves the frozen percentage/ratio predicates.
        if configuration
            .market
            .symbols
            .iter()
            .any(|symbol| symbol == "BTCUSDT")
        {
            scale_qepr_fixture_prices(&mut market_data, "BTCUSDT", 2.0);
        }
        let required_symbols = configuration
            .market
            .symbols
            .iter()
            .chain(configuration.market.reference_markets.iter())
            .collect::<std::collections::BTreeSet<_>>();
        let supplied_symbols = market_data
            .series
            .keys()
            .map(|key| &key.symbol)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(
            required_symbols.is_subset(&supplied_symbols),
            "{candidate_id} lifecycle fixture carries every symbol required by the frozen portfolio configuration"
        );
        let evaluation_time_ms = market_data
            .series
            .values()
            .next()
            .and_then(|candles| candles.last())
            .unwrap()
            .close_time_ms;
        let entry = strategy::evaluate_candidate_entry(
            &configuration,
            &execution_symbol,
            &market_data,
            evaluation_time_ms,
        )
        .unwrap_or_else(|error| {
            panic!(
                "{candidate_id} exact evaluator accepts its deterministic candle schema: {error:?}"
            )
        });
        if !entry.eligible {
            continue;
        }
        let key = strategy::MarketSeriesKey {
            symbol: execution_symbol.clone(),
            timeframe: configuration.market.signal_timeframe.clone(),
        };
        let candles = &market_data.series[&key];
        let first_exit = configuration.exits.ordered_rules.first().unwrap();
        let mut exit_candidates = Vec::new();
        match first_exit.component {
            strategy::ExitComponent::SignalInvalidation
            | strategy::ExitComponent::AtrStopLoss
            | strategy::ExitComponent::AtrTrailingStop
            | strategy::ExitComponent::AtrCloseTrailingStop
            | strategy::ExitComponent::AtrBracketStopTarget
            | strategy::ExitComponent::BracketStopLossTakeProfit
            | strategy::ExitComponent::PercentageRiskReward => {
                // Search deterministic one-bar outcomes. Each candidate is
                // accepted only when the production exit evaluator reports
                // the frozen first ordered rule as the actual trigger.
                for adverse_factor in [0.999, 0.9975, 0.995, 0.99, 0.985] {
                    let mut exit_market_data = market_data.clone();
                    qepr_evaluator_append_candle(
                        &mut exit_market_data,
                        &configuration,
                        &execution_symbol,
                        adverse_factor,
                    );
                    let exit_candles = &exit_market_data.series[&key];
                    let entry_price = candles.last().unwrap().close;
                    let exit_price = exit_candles.last().unwrap().close;
                    let protective_displacement_percent =
                        (entry_price - exit_price).abs() / entry_price.max(f64::EPSILON) * 100.0;
                    if first_exit.component == strategy::ExitComponent::SignalInvalidation
                        && protective_displacement_percent >= stop_loss_percent * 0.75
                    {
                        continue;
                    }
                    let exit_decision = strategy::evaluate_candidate_exit(
                        &configuration,
                        &exit_market_data,
                        &strategy::CandidatePositionSnapshot {
                            identity: identity.clone(),
                            symbol: execution_symbol.clone(),
                            direction: configuration.market.direction,
                            entry_price,
                            entry_time_ms: candles.last().unwrap().close_time_ms,
                            entry_atr: None,
                            held_bars: 1,
                        },
                        exit_candles.last().unwrap().close_time_ms,
                    )
                    .unwrap_or_else(|error| panic!("{candidate_id} exact configured exit evaluator accepts the fixture: {error:?}"));
                    if exit_decision.as_ref().is_some_and(|decision| {
                        decision.component == first_exit.component && decision.rule_index == 0
                    }) {
                        exit_candidates.push((exit_market_data, exit_decision.unwrap()));
                    }
                }
                if first_exit.component == strategy::ExitComponent::SignalInvalidation {
                    // DAY009's invalidation includes an independent BTC
                    // SMA200 gate. Test a completed BTC reference candle while
                    // keeping the candidate price within the protective-stop
                    // envelope, then let the exact evaluator decide.
                    for reference_symbol in &configuration.market.reference_markets {
                        for reference_factor in [0.98, 0.90, 0.50] {
                            let mut exit_market_data = market_data.clone();
                            qepr_evaluator_append_candle(
                                &mut exit_market_data,
                                &configuration,
                                &execution_symbol,
                                1.0,
                            );
                            let reference_key = strategy::MarketSeriesKey {
                                symbol: reference_symbol.clone(),
                                timeframe: configuration.market.signal_timeframe.clone(),
                            };
                            if let Some(reference_candles) =
                                exit_market_data.series.get_mut(&reference_key)
                            {
                                let previous_close = reference_candles
                                    .iter()
                                    .rev()
                                    .nth(1)
                                    .map(|candle| candle.close);
                                if let (Some(previous_close), Some(current)) =
                                    (previous_close, reference_candles.last_mut())
                                {
                                    current.open = previous_close;
                                    current.close = (previous_close * reference_factor).max(0.001);
                                    current.high = current.open.max(current.close) * 1.001;
                                    current.low =
                                        (current.open.min(current.close) * 0.999).max(0.001);
                                }
                            }
                            let exit_candles = &exit_market_data.series[&key];
                            let exit_decision = strategy::evaluate_candidate_exit(
                                &configuration,
                                &exit_market_data,
                                &strategy::CandidatePositionSnapshot {
                                    identity: identity.clone(),
                                    symbol: execution_symbol.clone(),
                                    direction: configuration.market.direction,
                                    entry_price: candles.last().unwrap().close,
                                    entry_time_ms: candles.last().unwrap().close_time_ms,
                                    entry_atr: None,
                                    held_bars: 1,
                                },
                                exit_candles.last().unwrap().close_time_ms,
                            )
                            .unwrap_or_else(|error| panic!("{candidate_id} exact reference-gated exit evaluator accepts the fixture: {error:?}"));
                            if exit_decision.as_ref().is_some_and(|decision| {
                                decision.component == first_exit.component
                                    && decision.rule_index == 0
                            }) {
                                exit_candidates.push((exit_market_data, exit_decision.unwrap()));
                            }
                        }
                    }
                }
            }
            strategy::ExitComponent::FixedHoldingPeriod
            | strategy::ExitComponent::MaximumHoldingPeriod => {
                let bars = first_exit
                    .parameters
                    .get("bars")
                    .and_then(|parameter| match parameter {
                        strategy::ComponentParameter::Integer(value) => u32::try_from(*value).ok(),
                        _ => None,
                    })
                    .unwrap_or_else(|| {
                        panic!("{candidate_id} frozen holding-period rule has an integer bars parameter")
                    });
                let mut exit_market_data = market_data.clone();
                for _ in 0..bars {
                    qepr_evaluator_append_candle(
                        &mut exit_market_data,
                        &configuration,
                        &execution_symbol,
                        1.0,
                    );
                }
                let exit_candles = &exit_market_data.series[&key];
                let exit_decision = strategy::evaluate_candidate_exit(
                    &configuration,
                    &exit_market_data,
                    &strategy::CandidatePositionSnapshot {
                        identity: identity.clone(),
                        symbol: execution_symbol.clone(),
                        direction: configuration.market.direction,
                        entry_price: candles.last().unwrap().close,
                        entry_time_ms: candles.last().unwrap().close_time_ms,
                        entry_atr: None,
                        held_bars: bars,
                    },
                    exit_candles.last().unwrap().close_time_ms,
                )
                .unwrap_or_else(|error| panic!("{candidate_id} exact holding-period exit evaluator accepts its frozen bars: {error:?}"));
                if exit_decision.as_ref().is_some_and(|decision| {
                    decision.component == first_exit.component && decision.rule_index == 0
                }) {
                    exit_candidates.push((exit_market_data, exit_decision.unwrap()));
                }
            }
            unsupported => panic!(
                "{candidate_id} lifecycle harness has no exact fixture builder for ordered exit {unsupported:?}"
            ),
        }
        if let Some((exit_market_data, exit_decision)) = exit_candidates.into_iter().next() {
            accepted = Some((
                scenario,
                market_data.clone(),
                entry,
                exit_market_data,
                exit_decision,
            ));
            break;
        }
        if accepted.is_some() {
            break;
        }
    }
    let (scenario, mut market_data, entry_evaluation, exit_market_data, exit_decision) = accepted
        .unwrap_or_else(|| panic!("{candidate_id} has an exact eligible entry and evaluator-proven first ordered exit fixture"));
    assert!(entry_evaluation.eligible);
    assert_eq!(entry_evaluation.identity, identity);
    assert_eq!(
        entry_evaluation.timeframe,
        configuration.market.signal_timeframe
    );
    assert_eq!(entry_evaluation.symbol, execution_symbol);
    assert_eq!(exit_decision.identity, identity);
    assert_eq!(
        exit_decision.component,
        configuration.exits.ordered_rules[0].component
    );
    assert_eq!(exit_decision.rule_index, 0);
    let key = strategy::MarketSeriesKey {
        symbol: execution_symbol.clone(),
        timeframe: configuration.market.signal_timeframe.clone(),
    };

    // Rebase only the timestamp axis to the real test clock. Candle values
    // remain the exact deterministic profile accepted by Strategy above.
    let entry_boundary_ms = (paper_clock.load(Ordering::Acquire) / timeframe_ms + 1) * timeframe_ms;
    let last_entry_open_ms = entry_boundary_ms.saturating_sub(timeframe_ms);
    let generated_last_open = market_data.series[&key].last().unwrap().open_time_ms;
    let shift_ms = last_entry_open_ms.saturating_sub(generated_last_open);
    for candles in market_data.series.values_mut() {
        for candle in candles {
            candle.open_time_ms = candle.open_time_ms.saturating_add(shift_ms);
            candle.close_time_ms = candle.close_time_ms.saturating_add(shift_ms);
        }
    }
    let entry_series_len = market_data.series[&key].len();
    let mut exit_candles = exit_market_data.series[&key][entry_series_len..].to_vec();
    for candle in &mut exit_candles {
        candle.open_time_ms = candle.open_time_ms.saturating_add(shift_ms);
        candle.close_time_ms = candle.close_time_ms.saturating_add(shift_ms);
    }
    {
        let mut configured = configured_candles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (series_key, candles) in &market_data.series {
            configured.insert(series_key.clone(), candles.clone());
        }
    }

    let pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap_or_else(|error| panic!("{candidate_id} PM listener binds: {error}"));
    let pm_address = pm_listener.local_addr().unwrap();
    let pm_endpoint = format!("ws://{pm_address}");
    drop(pm_listener);
    let pm_db_path =
        unique_path(&format!("qepr-{candidate_id}-pm-ledger")).with_extension("sqlite");
    let state_path = unique_path(&format!("qepr-{candidate_id}-autotrader"));
    let carry_path = unique_path(&format!("qepr-{candidate_id}-carry"));
    artifact_cleanup.add(pm_db_path.clone());
    artifact_cleanup.add(state_path.clone());
    artifact_cleanup.add(carry_path.clone());

    let execution_context = position_management::positions::VerifiedCandidateExecutionContext {
        approved_instrument_type: feed_handlers::okx::connectivity::OkxInstrumentType::Spot,
        filters: feed_handlers::okx::connectivity::OkxInstrumentFilters {
            symbol: exchange_symbol.clone(),
            instrument_type: "SPOT".into(),
            status: "live".into(),
            tick_size: tick_size.into(),
            lot_size: lot_step.into(),
            minimum_size: minimum_size.into(),
            minimum_notional: None,
            contract_type: None,
            contract_value: None,
            base_currency: Some(base_currency),
            quote_currency: Some("USDT".into()),
        },
        instrument_source_id: "feed_handlers:okx-public-instruments:v1".into(),
        instrument_observed_at_ms: 0,
        instrument_valid_until_ms: u64::MAX,
        account_source_id: "test:explicit-account-capability:v1".into(),
        account_observed_at_ms: 0,
        account_valid_until_ms: u64::MAX,
        account_mode: Some(position_management::positions::OkxAccountMode::Cash),
        position_mode: None,
        position_effect: position_management::positions::CandidatePositionEffect::OpenLong,
        side: position_management::positions::TradeSide::Buy,
        can_open_long: true,
        can_open_short: false,
        can_close_long: true,
        can_close_short: false,
    };
    let instrument_filter_diagnostic = serde_json::json!({
        "symbol": execution_context.filters.symbol,
        "instrument_type": execution_context.filters.instrument_type,
        "tick_size": execution_context.filters.tick_size,
        "lot_size": execution_context.filters.lot_size,
        "minimum_size": execution_context.filters.minimum_size,
        "minimum_notional": execution_context.filters.minimum_notional,
    });
    let (pm_server, barrier_worker, market_mark_poller) =
        position_management::positions::start_test_rsocket_service_with_barrier_worker_and_market_mark_poller_and_candidate_execution_context(
            pm_db_path.clone(),
            pm_address.to_string(),
            Arc::clone(&paper_clock),
            &exchange_symbol,
            execution_context,
        )
        .await
        .unwrap_or_else(|error| panic!("{candidate_id} runs against actual Position Management with verified spot-long context: {error:?}"));
    let _pm_abort = AbortOnDrop(pm_server.abort_handle());
    let _barrier_abort = AbortOnDrop(barrier_worker.abort_handle());
    let _market_mark_abort = AbortOnDrop(market_mark_poller.abort_handle());
    unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &pm_endpoint) };

    let mut candidate =
        strategy::ConfiguredCandidate::new(configuration.clone()).unwrap_or_else(|error| {
            panic!("{candidate_id} frozen configuration validates and hashes: {error:?}")
        });
    candidate.validation_state = strategy::ConfigurationValidationState::SchemaValid;
    candidate.promotion_state = strategy::PromotionState::Approved;
    candidate.approval = Some(strategy::ConfigurationApproval {
        approver_id: "qepr-test-reviewer".into(),
        approved_content_hash: identity.content_hash.clone(),
        approved_at_ms: entry_boundary_ms,
    });
    let mut state = strategy_cleanup_integration_tests::test_state(Settings::default());
    state.settings_path = state_path;
    state.dated_carry_path = carry_path;
    let state_clock = Arc::clone(&paper_clock);
    state.benchmark_clock = Some(Arc::new(move || state_clock.load(Ordering::Acquire)));
    state.set_position_management_endpoint_for_test(pm_endpoint.clone());
    let mut source_fx_ready = false;
    for _ in 0..100 {
        if let Ok(rates) = state.position_management_get("/positions/usd-rates").await {
            let source_id = rates["source_record_id_by_currency"]["USDT"]
                .as_str()
                .unwrap_or_default();
            let source_time = rates["updated_at_by_currency"]["USDT"]
                .as_u64()
                .unwrap_or_default();
            if rates["source_system"] == "OKX"
                && rates["synthetic"] == false
                && source_id.starts_with("USDT-USD:")
                && source_time > 0
                && source_time <= paper_clock.load(Ordering::Acquire)
            {
                source_fx_ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        source_fx_ready,
        "real {candidate_id} Position Management must ingest a non-synthetic FeedHandlers USDT-USD mark before entry"
    );
    {
        let mut settings = state.settings.lock().await;
        settings.enabled = true;
        settings.entries_paused = false;
        settings.learning_enabled = false;
        settings.learning_observation_only = true;
        settings.exploratory_execution_authorized = false;
        settings.promotion_approval_mode = "manual".into();
        settings.qepr_observation_registry = frozen_registry
            .qepr_observation_registry
            .iter()
            .filter(|(_, registration)| {
                registration.candidate_configuration_identity.candidate_id == candidate_id
            })
            .map(|(identity_key, registration)| (identity_key.clone(), registration.clone()))
            .collect();
    }
    let router = configured_candidate_router_for_test(state.clone());
    let (load_status, load_receipt) = configured_candidate_http_post(
        router.clone(),
        "/internal/strategy/configured-candidates",
        serde_json::to_value(&candidate).unwrap(),
    )
    .await;
    assert_eq!(
        load_status, 200,
        "{candidate_id} exact config load: {load_receipt}"
    );
    let loaded_identity: strategy::CandidateConfigurationIdentity =
        serde_json::from_value(load_receipt["candidateConfigurationIdentity"].clone()).unwrap();
    assert_eq!(loaded_identity, identity);
    assert_eq!(load_receipt["loaded"]["contentHash"], identity.content_hash);
    let approval = test_qepr_paper_approval(
        &identity,
        paper_clock.load(Ordering::Acquire).saturating_sub(1),
        entry_boundary_ms.saturating_add(60_000),
    );
    let (gate_status, gate_receipt) = configured_candidate_http_post(
        router,
        "/internal/strategy/configured-candidates/paper-parity-gate",
        serde_json::json!({"approval": approval}),
    )
    .await;
    assert_eq!(
        gate_status, 200,
        "{candidate_id} exact hash gate opens: {gate_receipt}"
    );
    assert_eq!(gate_receipt["enabled"], true);
    {
        let mut settings = state.settings.lock().await;
        assert!(initialize_active_portfolio_revision(&mut settings, entry_boundary_ms).unwrap());
        let active = settings.active_portfolio_revision.as_ref().unwrap();
        let entry = &active.entries[candidate_id];
        assert_eq!(entry.status, strategy::PortfolioEntryStatus::Enabled);
        assert_eq!(
            entry.configuration_hash.as_deref(),
            Some(identity.content_hash.as_str())
        );
        assert_eq!(
            entry.execution_destination.as_deref(),
            Some("paper_exchange")
        );
        assert!(
            active
                .entries
                .values()
                .filter(|entry| strategy::Strategy::from_name(&entry.strategy_id).is_some())
                .all(|entry| entry.status == strategy::PortfolioEntryStatus::Disabled)
        );
        assert!(!settings.learning_enabled);
        assert!(!settings.exploratory_execution_authorized);
    }

    // The candidate gets an isolated, valid passive book. Align both sides to
    // this instrument's published tick before exercising the production order
    // adapter; candidate candle closes need not themselves be tick-aligned.
    crossed_book.store(false, Ordering::Release);
    let entry_reference_price = market_data.series[&key]
        .last()
        .expect("candidate entry fixture has a completed candle")
        .close;
    let tick_size_value = tick_size
        .parse::<f64>()
        .expect("source instrument tick size is numeric");
    let aligned_entry_reference =
        (entry_reference_price / tick_size_value).floor() * tick_size_value;
    // Keep a one-tick spread: for deterministic low-priced fixtures, a
    // two-tick spread can place the best level just outside AutoTrader's
    // existing 10-bps book-depth band even though every level is otherwise
    // valid and source-identified.
    let (passive_bid, passive_ask) = match configuration.market.direction {
        strategy::TradeDirection::Long => (
            aligned_entry_reference,
            aligned_entry_reference + tick_size_value,
        ),
        strategy::TradeDirection::Short => (
            (aligned_entry_reference - tick_size_value).max(tick_size_value),
            aligned_entry_reference,
        ),
    };
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((passive_bid, passive_ask));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if paper_market.book(exchange_symbol.as_str()).is_some_and(|book| {
                book.bids
                    .first()
                    .is_some_and(|level| (level.price - passive_bid).abs() < 1e-9)
                    && book
                        .asks
                        .first()
                        .is_some_and(|level| (level.price - passive_ask).abs() < 1e-9)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|error| panic!(
        "{candidate_id} FeedHandlers book is passive and independent of prior lifecycle state: {error}"
    ));

    paper_clock.store(entry_boundary_ms, Ordering::Release);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let empty_dashboard: Dashboard =
        serde_json::from_value(serde_json::json!({"best": [], "markets": {}})).unwrap();
    let cycle = run_cycle_inner(&state, empty_dashboard).await;
    assert!(
        cycle.is_ok(),
        "{candidate_id} exact entry cycle succeeds at its real boundary: {:?}",
        cycle.err()
    );
    let resting_order_result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(order) = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .rev()
                .find(|order| {
                    order.symbol == exchange_symbol.as_str()
                        && order.purpose == "signal"
                        && order
                            .revalidation_snapshot
                            .as_ref()
                            .and_then(|snapshot| snapshot.submission_request.as_ref())
                            .is_some_and(|request| {
                                request.body["lifecycle"]["candidate_configuration_identity"]["candidateId"]
                                    == candidate_id
                            })
                })
                .cloned()
            {
                break order;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let resting_order = match resting_order_result {
        Ok(order) => order,
        Err(error) => {
            let (observation, decision, risk_note, orders) = {
                let settings = state.settings.lock().await;
                let observation = settings
                    .configured_candidate_observations
                    .values()
                    .filter(|observation| {
                        observation.candidate_configuration_identity.candidate_id == candidate_id
                            && observation.candidate_configuration_identity.content_hash
                                == identity.content_hash
                    })
                    .max_by_key(|observation| observation.evaluated_at_ms)
                    .and_then(|observation| serde_json::to_value(observation).ok());
                let orders = settings
                    .orders
                    .iter()
                    .filter(|order| order.symbol == exchange_symbol.as_str())
                    .map(serde_json::to_value)
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap_or_default();
                (
                    observation,
                    settings.last_decision.clone(),
                    settings.last_risk_note.clone(),
                    orders,
                )
            };
            let paper_book = paper_market
                .book(exchange_symbol.as_str())
                .and_then(|book| serde_json::to_value(book).ok());
            panic!(
                "{candidate_id} exact {exchange_symbol} strict AutoTrader admission records its candidate-bound order: timeout={error:?}; cycle_result={}; paper_book={}; latest_observation={}; last_decision={decision:?}; last_risk_note={risk_note:?}; symbol_orders={}",
                cycle.as_ref().map_or_else(
                    |error| format!("error={error:?}"),
                    |result| format!(
                        "status={} reason={:?} result_diagnostic={}",
                        result.status,
                        result.reason,
                        serde_json::to_string(&result.entry_diagnostic)
                            .unwrap_or_else(|_| "null".into())
                    )
                ),
                serde_json::to_string(&paper_book).unwrap_or_else(|_| "null".into()),
                serde_json::to_string(&observation).unwrap_or_else(|_| "null".into()),
                serde_json::to_string(&orders).unwrap_or_else(|_| "[]".into()),
            );
        }
    };
    assert_eq!(resting_order.strategy.as_deref(), Some("qepr_candidate"));
    assert_eq!(
        resting_order
            .revalidation_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.submission_request.as_ref())
            .and_then(|request| {
                serde_json::from_value::<strategy::CandidateConfigurationIdentity>(
                    request.body["lifecycle"]["candidate_configuration_identity"].clone(),
                )
                .ok()
            })
            .as_ref(),
        Some(&identity),
        "{candidate_id} reservation/order persists exact candidate identity"
    );
    let lot_step_value = lot_step
        .parse::<f64>()
        .expect("fixture lot step is numeric");
    assert!(resting_order.quantity >= lot_step_value);
    assert!(
        ((resting_order.quantity / lot_step_value).round() * lot_step_value
            - resting_order.quantity)
            .abs()
            <= 1e-9,
        "{candidate_id} AutoTrader quantity respects the instrument lot step {lot_step}"
    );
    let client_order_id = resting_order
        .revalidation_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.submission_request.as_ref())
        .and_then(|request| request.body["client_order_id"].as_str())
        .unwrap_or_else(|| panic!("{candidate_id} reservation retains its durable client order ID"))
        .to_owned();
    let submission_path = resting_order
        .revalidation_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.submission_request.as_ref())
        .map(|request| request.path.as_str())
        .unwrap_or_default();
    let scheduled_vwap = submission_path == "/positions/vwap";
    let limit = if scheduled_vwap {
        None
    } else {
        Some(resting_order.submitted_limit_price.unwrap_or_else(|| {
            panic!(
                "{candidate_id} non-VWAP order is a real resting post-only limit before matching; local_order={}",
                serde_json::to_string(&resting_order).unwrap_or_else(|_| "null".into())
            )
        }))
    };
    // AutoTrader records the durable reservation before its asynchronous
    // Position Management submission finishes. Do not move the fixture book
    // into a crossing state until the genuine PM/Paper Exchange ledger proves
    // that the exact post-only order was accepted and is resting; otherwise a
    // delayed first submission is correctly rejected as post-only taking
    // liquidity and this test would measure scheduling rather than matching.
    let accepted_order_result = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if scheduled_vwap {
                let response = crate::service_rpc::position_request_at(
                    &pm_endpoint,
                    "GET",
                    "/positions/vwap",
                    None,
                )
                .await
                .unwrap_or_else(|error| panic!("{candidate_id} reads its durable PM VWAP run: {error}"));
                assert_eq!(response.status, 200);
                if let Some(run) = response.body["runs"].as_array().and_then(|runs| {
                    runs.iter().find(|run| run["id"] == client_order_id)
                }) {
                    assert_eq!(
                        run["lifecycle"]["candidate_configuration_identity"]["candidateId"],
                        candidate_id
                    );
                    assert_eq!(
                        run["lifecycle"]["candidate_configuration_identity"]["contentHash"],
                        identity.content_hash
                    );
                    break run.clone();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            let open_orders = crate::service_rpc::position_request_at(
                &pm_endpoint,
                "GET",
                "/positions/orders/open",
                None,
            )
            .await
            .unwrap_or_else(|error| {
                panic!("{candidate_id} reads authoritative PM open-order state: {error}")
            });
            assert_eq!(open_orders.status, 200);
            assert_eq!(open_orders.body["complete"], true);
            if let Some(order) = open_orders.body["restingOrders"]
                .as_array()
                .and_then(|orders| {
                    orders.iter().find(|order| {
                        order["client_order_id"] == client_order_id
                            && order["post_only"] == true
                            && order["reduce_only"] == false
                    })
                })
            {
                break order.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let accepted_order = match accepted_order_result {
        Ok(order) => order,
        Err(timeout_error) => {
            let local_order = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .rev()
                .find(|order| {
                    order.symbol == exchange_symbol.as_str()
                        && order.purpose == "signal"
                        && order
                            .revalidation_snapshot
                            .as_ref()
                            .and_then(|snapshot| snapshot.submission_request.as_ref())
                            .is_some_and(|request| {
                                request.body["lifecycle"]["candidate_configuration_identity"]["candidateId"]
                                    == candidate_id
                            })
                })
                .cloned();
            let open_orders = crate::service_rpc::position_request_at(
                &pm_endpoint,
                "GET",
                "/positions/orders/open",
                None,
            )
            .await
            .ok();
            panic!(
                "{candidate_id} exact order is accepted and resting in the genuine PM/PEx ledger: timeout={timeout_error:?}; client_order_id={client_order_id}; local_order={}; pm_open_orders={}",
                serde_json::to_value(local_order).unwrap_or(serde_json::Value::Null),
                serde_json::to_value(open_orders).unwrap_or(serde_json::Value::Null),
            );
        }
    };
    if scheduled_vwap {
        assert_eq!(accepted_order["symbol"], exchange_symbol.as_str());
        assert_eq!(accepted_order["status"], "running");
    } else {
        assert_eq!(accepted_order["symbol"], exchange_symbol.as_str());
        assert_eq!(accepted_order["limit_price"], limit.unwrap());
        let (crossing_bid, crossing_ask) = match configuration.market.direction {
            strategy::TradeDirection::Long => (limit.unwrap() - tick_size_value * 2.0, limit.unwrap() - tick_size_value),
            strategy::TradeDirection::Short => (limit.unwrap() + tick_size_value, limit.unwrap() + tick_size_value * 2.0),
        };
        *exit_quote
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((crossing_bid, crossing_ask));
        crossed_book.store(true, Ordering::Release);
        paper_clock.fetch_add(4_000, Ordering::AcqRel);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if paper_market.book(exchange_symbol.as_str()).is_some_and(|book| {
                    book.bids
                        .first()
                        .is_some_and(|level| (level.price - crossing_bid).abs() < 1e-9)
                        && book
                            .asks
                            .first()
                            .is_some_and(|level| (level.price - crossing_ask).abs() < 1e-9)
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|error| panic!(
            "{candidate_id} FeedHandlers publishes the {exchange_symbol} crossing book for genuine PEx matching: {error}"
        ));
    }
    let entry_result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if scheduled_vwap {
                let trades = crate::service_rpc::position_get_at(&pm_endpoint, "/positions/trades")
                    .await
                    .unwrap_or_else(|error| panic!("{candidate_id} reads durable VWAP PEx fills: {error}"));
                let durable_candidate_fill = trades["trades"].as_array().is_some_and(|rows| {
                    rows.iter().any(|trade| {
                        trade["client_order_id"] == client_order_id
                            && trade["symbol"] == exchange_symbol.as_str()
                            && trade["quantity"].as_f64().is_some_and(|quantity| quantity > 0.0)
                            && trade["lifecycle"]["candidate_configuration_identity"]["candidateId"] == candidate_id
                            && trade["lifecycle"]["candidate_configuration_identity"]["contentHash"] == identity.content_hash
                            && trade["paper_exchange_execution_id"].as_str().is_some_and(|id| !id.is_empty())
                    })
                });
                if durable_candidate_fill {
                    let cancelled = crate::service_rpc::position_request_at(
                        &pm_endpoint,
                        "DELETE",
                        &format!("/positions/vwap/{client_order_id}"),
                        None,
                    )
                    .await
                    .unwrap_or_else(|error| panic!("{candidate_id} stops remaining VWAP children after the accepted child fill: {error}"));
                    assert_eq!(cancelled.status, 204);
                    // VWAP's child fill is reconciled by AutoTrader's
                    // scheduled-fill worker. Run that production boundary
                    // without also running the position-exit monitor before
                    // the entry assertion; the candidate exit is exercised
                    // below from its frozen completed-candle contract.
                    let _ = reconcile_scheduled_fills(&state).await;
                    let order = state.settings.lock().await.orders.iter().rev().find(|order| {
                        order.symbol == exchange_symbol.as_str()
                            && order.purpose == "signal"
                            && order.revalidation_snapshot.as_ref()
                                .and_then(|snapshot| snapshot.submission_request.as_ref())
                                .is_some_and(|request| request.body["client_order_id"] == client_order_id)
                    }).cloned();
                    if let Some(order) = order {
                        break order;
                    }
                }
            } else {
                let _ = reconcile_maker_fills(&pm_endpoint, &state).await;
                if let Some(order) = state
                    .settings
                    .lock()
                    .await
                    .orders
                    .iter()
                    .rev()
                    .find(|order| {
                        order.symbol == exchange_symbol.as_str()
                            && order.purpose == "signal"
                            && order
                                .revalidation_snapshot
                                .as_ref()
                                .and_then(|snapshot| snapshot.submission_request.as_ref())
                                .is_some_and(|request| {
                                    request.body["lifecycle"]["candidate_configuration_identity"]["candidateId"]
                                        == candidate_id
                                })
                    })
                    .cloned()
                    .filter(|order| order.status == "filled")
                {
                    break order;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let entry_order = match entry_result {
        Ok(order) => order,
        Err(timeout_error) => {
            let persisted_order = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .rev()
                .find(|order| {
                    order.symbol == exchange_symbol.as_str()
                        && order.purpose == "signal"
                        && order
                            .revalidation_snapshot
                            .as_ref()
                            .and_then(|snapshot| snapshot.submission_request.as_ref())
                            .is_some_and(|request| {
                                request.body["lifecycle"]["candidate_configuration_identity"]["candidateId"]
                                    == candidate_id
                            })
                })
                .cloned();
            let persisted_request = persisted_order
                .as_ref()
                .and_then(|order| order.revalidation_snapshot.as_ref())
                .and_then(|snapshot| snapshot.submission_request.as_ref());
            let vwap_state = if scheduled_vwap {
                crate::service_rpc::position_get_at(&pm_endpoint, "/positions/vwap")
                    .await
                    .ok()
            } else {
                None
            };
            let ledger_trades = if scheduled_vwap {
                crate::service_rpc::position_get_at(&pm_endpoint, "/positions/trades")
                    .await
                    .ok()
            } else {
                None
            };
            panic!(
                "{candidate_id} entry durably fills through real PEx and PM: timeout={timeout_error:?}; scheduled_vwap={scheduled_vwap}; order={}; quantity={}; persisted_request={}; vwap_state={}; ledger_trades={}; verified_instrument_filters={instrument_filter_diagnostic}",
                serde_json::to_value(&persisted_order).unwrap_or(serde_json::Value::Null),
                persisted_order
                    .as_ref()
                    .map(|order| order.quantity)
                    .unwrap_or_default(),
                serde_json::to_value(persisted_request).unwrap_or(serde_json::Value::Null),
                vwap_state.unwrap_or(serde_json::Value::Null),
                ledger_trades.unwrap_or(serde_json::Value::Null),
            );
        }
    };
    if !scheduled_vwap {
        assert_eq!(entry_order.status, "filled");
    }
    assert_eq!(entry_order.symbol, exchange_symbol.as_str());
    let (open_position, position_diagnostic) = {
        let settings = state.settings.lock().await;
        let position = settings
            .strategy_positions
            .get(exchange_symbol.as_str())
            .and_then(|lots| {
                lots.values().find(|position| {
                    position.quantity.abs() > 0.0
                        && position
                            .candidate_configuration_snapshot
                            .as_ref()
                            .is_some_and(|snapshot| {
                                snapshot["identity"]["candidateId"] == candidate_id
                                    && snapshot["identity"]["contentHash"] == identity.content_hash
                            })
                })
            })
            .cloned();
        let diagnostic = serde_json::json!({
            "strategy_positions": settings.strategy_positions.get(exchange_symbol.as_str()),
            "matching_orders": settings.orders.iter().filter(|order| {
                order.symbol == exchange_symbol.as_str()
                    && order.purpose == "signal"
                    && order.revalidation_snapshot.as_ref()
                        .and_then(|snapshot| snapshot.submission_request.as_ref())
                        .is_some_and(|request| request.body["client_order_id"] == client_order_id)
            }).collect::<Vec<_>>(),
        });
        (position, diagnostic)
    };
    let open_position = open_position.unwrap_or_else(|| {
        panic!(
            "real {candidate_id} PM fill creates its AutoTrader {exchange_symbol} position; scheduled_vwap={scheduled_vwap}; state={position_diagnostic}"
        )
    });
    assert_eq!(
        open_position
            .candidate_configuration_snapshot
            .as_ref()
            .unwrap()["identity"]["candidateId"],
        candidate_id
    );
    assert_eq!(
        open_position
            .candidate_configuration_snapshot
            .as_ref()
            .unwrap()["identity"]["contentHash"],
        identity.content_hash
    );

    let exit_key = strategy::MarketSeriesKey {
        symbol: execution_symbol.as_str().into(),
        timeframe: configuration.market.signal_timeframe.as_str().into(),
    };
    let scenario_tail_by_series = exit_market_data
        .series
        .iter()
        .filter_map(|(key, candles)| candles.last().cloned().map(|candle| (key.clone(), candle)))
        .collect::<BTreeMap<_, _>>();
    {
        let mut configured = configured_candles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (series_key, candles) in configured.iter_mut() {
            for candidate_exit_candle in &exit_candles {
                let previous = candles
                    .last()
                    .cloned()
                    .expect("candidate lifecycle series has an entry snapshot");
                let open_time_ms = previous.close_time_ms;
                let series_interval_ms = qepr_fixture_timeframe_ms(&series_key.timeframe);
                let close_time_ms = open_time_ms.saturating_add(series_interval_ms);
                let scenario_tail = scenario_tail_by_series.get(series_key);
                let base_tail = market_data
                    .series
                    .get(series_key)
                    .and_then(|base| base.last());
                let scenario_changed = scenario_tail.zip(base_tail).is_some_and(|(scenario, base)| {
                    (scenario.open - base.open).abs() > f64::EPSILON
                        || (scenario.high - base.high).abs() > f64::EPSILON
                        || (scenario.low - base.low).abs() > f64::EPSILON
                        || (scenario.close - base.close).abs() > f64::EPSILON
                        || (scenario.volume - base.volume).abs() > f64::EPSILON
                });
                let next = if series_key == &exit_key {
                    candidate_exit_candle.clone()
                } else if scenario_changed {
                    let scenario = scenario_tail.expect("changed scenario tail exists");
                    strategy::ConfiguredCandle {
                        open_time_ms,
                        close_time_ms,
                        open: scenario.open,
                        high: scenario.high,
                        low: scenario.low,
                        close: scenario.close,
                        volume: scenario.volume,
                    }
                } else {
                    strategy::ConfiguredCandle {
                        open_time_ms,
                        close_time_ms,
                        open: previous.close,
                        high: previous.close * 1.001,
                        low: (previous.close * 0.999).max(0.001),
                        close: previous.close,
                        volume: previous.volume,
                    }
                };
                candles.push(next);
            }
        }
    }
    let exit_evaluation_time_ms = entry_boundary_ms
        .saturating_add((exit_candles.len() as u64 + 1).saturating_mul(timeframe_ms))
        .saturating_add(4_000);
    let mut runtime_exit_inputs = strategy::CandidateMarketData::default();
    for (series_key, candles) in configured_candles
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
    {
        runtime_exit_inputs.insert(
            series_key.symbol.clone(),
            series_key.timeframe.clone(),
            candles.clone(),
        );
    }
    let runtime_exit_decision = strategy::evaluate_candidate_exit(
        &configuration,
        &runtime_exit_inputs,
        &strategy::CandidatePositionSnapshot {
            identity: identity.clone(),
            symbol: execution_symbol.clone(),
            direction: configuration.market.direction,
            entry_price: open_position.average_entry_price,
            entry_time_ms: open_position.entry_timestamp_ms,
            entry_atr: None,
            held_bars: exit_candles.len().min(u32::MAX as usize) as u32,
        },
        exit_evaluation_time_ms,
    )
    .unwrap_or_else(|error| panic!(
        "{candidate_id} exact rebased configured exit inputs evaluate: {error:?}"
    ));
    let runtime_exit_decision = runtime_exit_decision.unwrap_or_else(|| {
        panic!("{candidate_id} exact rebased configured exit inputs trigger its first ordered rule")
    });
    assert_eq!(runtime_exit_decision.identity, identity);
    assert_eq!(runtime_exit_decision.component, configuration.exits.ordered_rules[0].component);
    assert_eq!(runtime_exit_decision.rule_index, 0);
    // Price the Paper Exchange book from the production-input exit decision,
    // not the earlier evaluator-fixture timestamp. Timestamp rebasing can
    // change which completed ATR window is causal while preserving candle
    // values, so the actual runtime trigger is authoritative for this fill.
    let exit_reference = runtime_exit_decision.trigger_price.max(f64::EPSILON);
    let exit_book_bid = match configuration.market.direction {
        strategy::TradeDirection::Long => {
            (exit_reference * 1.006 / tick_size_value).floor() * tick_size_value
        }
        strategy::TradeDirection::Short => {
            (exit_reference * 0.994 / tick_size_value).floor() * tick_size_value
        }
    };
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((exit_book_bid, exit_book_bid + tick_size_value));
    // Confirm the genuine Paper Exchange market-data path has applied the
    // post-exit candle quote before advancing the virtual clock. Otherwise
    // the already-installed protective stop can legitimately act on the old
    // entry quote during the clock jump, racing the candidate's completed-
    // candle exit and turning this lifecycle into a test of feed scheduling.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if paper_market.book(exchange_symbol.as_str()).is_some_and(|book| {
                book.bids
                    .first()
                    .is_some_and(|level| (level.price - exit_book_bid).abs() < 1e-9)
                    && book.asks.first().is_some_and(|level| {
                        (level.price - (exit_book_bid + tick_size_value)).abs() < 1e-9
                    })
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|error| panic!(
        "{candidate_id} genuine Paper Exchange receives the candidate-specific post-exit quote before virtual time advances: {error}"
    ));
    paper_clock.store(exit_evaluation_time_ms, Ordering::Release);
    let exit_market_mark_result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let paper_mark = state
                .paper_exchange_get(&format!(
                    "/internal/market-mark?symbol={exchange_symbol}"
                ))
                .await
                .unwrap_or(serde_json::Value::Null);
            let mark = crate::service_rpc::position_get(&format!(
                "/__test/position-management/source-backed-market-mark?symbol={exchange_symbol}"
            ))
            .await
            .unwrap_or(serde_json::Value::Null);
            let virtual_now_ms = paper_clock.load(Ordering::Acquire);
            let same_current_source = paper_mark["source_epoch"]
                .as_str()
                .zip(mark["source_epoch"].as_str())
                .is_some_and(|(paper_epoch, pm_epoch)| paper_epoch == pm_epoch)
                && paper_mark["source_cursor"]
                    .as_u64()
                    .zip(mark["source_cursor"].as_u64())
                    .is_some_and(|(paper_cursor, pm_cursor)| pm_cursor >= paper_cursor);
            if mark["updated_at_ms"]
                .as_u64()
                .is_some_and(|updated_at_ms| {
                    updated_at_ms <= virtual_now_ms
                        && virtual_now_ms.saturating_sub(updated_at_ms)
                            <= 5_000
                })
                && same_current_source
            {
                break mark;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let exit_market_mark = match exit_market_mark_result {
        Ok(mark) => mark,
        Err(error) => {
            let current_pm_mark = crate::service_rpc::position_get(&format!(
                "/__test/position-management/source-backed-market-mark?symbol={exchange_symbol}"
            ))
            .await
            .unwrap_or(serde_json::Value::Null);
            let current_paper_mark = state
                .paper_exchange_get(&format!(
                    "/internal/market-mark?symbol={exchange_symbol}"
                ))
                .await
                .unwrap_or(serde_json::Value::Null);
            panic!(
            "{candidate_id} PM did not ingest the current post-clock-jump Paper Exchange mark before configured exit management: {error}; virtual_now_ms={}; paper_mark={}; pm_mark={}",
            paper_clock.load(Ordering::Acquire),
                current_paper_mark,
                current_pm_mark,
            );
        }
    };
    assert_eq!(
        exit_market_mark["symbol"],
        exchange_symbol.as_str(),
        "candidate-specific PM mark must remain attributable to its execution symbol"
    );
    let exit_source_symbols = configuration
        .market
        .symbols
        .iter()
        .chain(configuration.market.reference_markets.iter())
        .filter_map(|symbol| strategy::canonical_qepr_candle_symbol(symbol))
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let exit_source_series = crate::service_rpc::configured_candidate_candle_series(
        &exit_source_symbols,
        &configuration.market.signal_timeframe,
        1_000,
        paper_clock.load(Ordering::Acquire),
    )
    .await
    .unwrap_or_else(|error| panic!("{candidate_id} obtains the production completed-candle exit inputs: {error:#}"));
    let mut observed_exit_market = strategy::CandidateMarketData::default();
    for item in &exit_source_series {
        observed_exit_market.insert(
            item.symbol.clone(),
            item.timeframe.clone(),
            item.candles.clone(),
        );
        for configured_symbol in configuration
            .market
            .symbols
            .iter()
            .chain(configuration.market.reference_markets.iter())
            .filter(|configured_symbol| {
                strategy::canonical_qepr_candle_symbol(configured_symbol)
                    == Some(item.symbol.as_str())
            })
        {
            observed_exit_market.insert(
                configured_symbol.clone(),
                item.timeframe.clone(),
                item.candles.clone(),
            );
        }
    }
    let observed_exit = strategy::evaluate_candidate_exit(
        &configuration,
        &observed_exit_market,
        &strategy::CandidatePositionSnapshot {
            identity: identity.clone(),
            symbol: execution_symbol.clone(),
            direction: configuration.market.direction,
            entry_price: open_position.average_entry_price,
            entry_time_ms: open_position.entry_timestamp_ms,
            entry_atr: None,
            held_bars: exit_candles.len().min(u32::MAX as usize) as u32,
        },
        paper_clock.load(Ordering::Acquire),
    )
    .unwrap_or_else(|error| panic!("{candidate_id} actual exit inputs satisfy the frozen evaluator contract: {error:?}"));
    assert_eq!(
        observed_exit.as_ref(),
        Some(&runtime_exit_decision),
        "{candidate_id} configured-candle service and candidate fixture agree on exact runtime exit evidence"
    );
    let exit_cycle = run_cycle_inner(
        &state,
        serde_json::from_value(serde_json::json!({"best": [], "markets": {}})).unwrap(),
    )
    .await;
    let close_side = match configuration.market.direction {
        strategy::TradeDirection::Long => "sell",
        strategy::TradeDirection::Short => "buy",
    };
    let expected_candidate_decision_prefix = format!(
        "qepr-decision:v1:{candidate_id}:v{}:{}:",
        identity.configuration_version, identity.content_hash
    );
    let exit_order_result = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let _ = run_position_maintenance(&state).await;
            let _ = reconcile_maker_fills(&pm_endpoint, &state).await;
            if let Some(order) = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .rev()
                .find(|order| {
                    order.symbol == exchange_symbol.as_str()
                        && order.side == close_side
                        && order.purpose == "research-regime-exit"
                        && order.status == "filled"
                        && order
                            .decision_id
                            .as_deref()
                            .is_some_and(|decision_id| {
                                decision_id.starts_with(&expected_candidate_decision_prefix)
                            })
                })
                .cloned()
            {
                break order;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let exit_order = match exit_order_result {
        Ok(order) => order,
        Err(error) => {
            let book = paper_market
                .book(exchange_symbol.as_str())
                .and_then(|book| serde_json::to_value(book).ok());
            let pm_positions = crate::service_rpc::position_get("/positions")
                .await
                .unwrap_or(serde_json::Value::Null);
            let pm_orders = crate::service_rpc::position_get("/positions/orders")
                .await
                .unwrap_or(serde_json::Value::Null);
            let pm_trades = crate::service_rpc::position_get("/positions/trades?source=auto")
                .await
                .unwrap_or(serde_json::Value::Null);
            let auto_orders = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .filter(|order| order.symbol == exchange_symbol.as_str())
                .filter_map(|order| serde_json::to_value(order).ok())
                .collect::<Vec<_>>();
            let (last_decision, last_risk_note, positions) = {
                let settings = state.settings.lock().await;
                (
                    settings.last_decision.clone(),
                    settings.last_risk_note.clone(),
                    serde_json::to_value(&settings.strategy_positions)
                        .unwrap_or(serde_json::Value::Null),
                )
            };
            panic!(
                "{candidate_id} frozen first ordered exit {:?} fills through real PM and PEx: {error}; virtual_now_ms={}; wall_now_ms={}; exit_cycle={:?}; observed_exit={}; exit_source_series={}; last_decision={last_decision:?}; last_risk_note={last_risk_note:?}; auto_positions={positions}; paper_book={}; pm_mark={}; pm_positions={}; pm_orders={}; pm_trades={}; auto_orders={}",
                configuration.exits.ordered_rules[0].component,
                paper_clock.load(Ordering::Acquire),
                current_time_ms(),
                exit_cycle.as_ref().map(|cycle| (cycle.status, cycle.reason.clone())),
                format!("{observed_exit:?}"),
                serde_json::to_string(&exit_source_series.iter().map(|item| serde_json::json!({"symbol":item.symbol,"timeframe":item.timeframe,"source_epoch":item.source_epoch,"count":item.candles.len(),"tail":item.candles.iter().rev().take(3).collect::<Vec<_>>()})).collect::<Vec<_>>()).unwrap_or_else(|_| "[]".into()),
                serde_json::to_string(&book).unwrap_or_else(|_| "null".into()),
                exit_market_mark,
                pm_positions,
                pm_orders,
                pm_trades,
                serde_json::to_string(&auto_orders).unwrap_or_else(|_| "[]".into()),
            );
        }
    };
    assert_eq!(exit_order.status, "filled");
    assert!(exit_order.timestamp > entry_order.timestamp);
    let closed = state.settings.lock().await.clone();
    assert!(
        closed
            .strategy_positions
            .get(exchange_symbol.as_str())
            .is_none_or(|lots| lots
                .values()
                .all(|position| position.quantity.abs() <= 1e-12)),
        "{candidate_id} configured exit closes its real position"
    );
    let trades =
        crate::service_rpc::position_request_at(&pm_endpoint, "GET", "/positions/trades", None)
            .await
            .unwrap_or_else(|error| {
                panic!("{candidate_id} real PM exposes its persisted ledger: {error}")
            });
    assert_eq!(trades.status, 200);
    let candidate_trades = trades.body["trades"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|trade| trade["symbol"] == exchange_symbol.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        candidate_trades.len(),
        2,
        "{candidate_id} has one real entry and one configured exit ledger row"
    );
    assert!(
        candidate_trades.iter().all(|trade| trade["quantity"]
            .as_f64()
            .is_some_and(|quantity| quantity > 0.0)),
        "{candidate_id} PM ledger quantities are durable and positive"
    );
    let trade_id = open_position.trade_id.as_deref().unwrap_or_else(|| {
        panic!("{candidate_id} position retains its canonical lifecycle trade ID")
    });
    let reconciliation = crate::service_rpc::position_request_at(
        &pm_endpoint,
        "GET",
        &format!("/positions/closed-trade-reconciliation?trade_id={trade_id}"),
        None,
    )
    .await
    .unwrap_or_else(|error| {
        panic!("{candidate_id} real PM reconciles its closed PEx lifecycle: {error}")
    });
    let execution_ids = candidate_trades
        .iter()
        .filter_map(|trade| trade["paper_exchange_execution_id"].as_str())
        .collect::<Vec<_>>();
    let settled_evidence = if execution_ids.is_empty() {
        serde_json::Value::Null
    } else {
        state
            .paper_exchange_get(&format!(
                "/internal/financial/settled-executions?execution_ids={}",
                execution_ids.join(",")
            ))
            .await
            .unwrap_or(serde_json::Value::Null)
    };
    assert_eq!(reconciliation.status, 200);
    assert_eq!(
        reconciliation.body["status"],
        "reconciled",
        "{candidate_id} exact lifecycle reconciliation receipt: {}; pm_trades={}; settled_evidence={}",
        reconciliation.body,
        serde_json::to_value(&candidate_trades).unwrap_or(serde_json::Value::Null),
        settled_evidence
    );
    let reconciled_fills = reconciliation.body["receipt"]["fills"]
        .as_array()
        .unwrap_or_else(|| {
            panic!("{candidate_id} reconciliation receipt carries actual entry and exit fills")
        });
    assert!(reconciled_fills.len() >= 2);
    assert!(reconciled_fills.iter().all(|fill| {
        fill["pm_fill_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("pm-fill:v1:"))
            && fill["paper_exchange_execution_id"]
                .as_str()
                .is_some_and(|id| !id.trim().is_empty())
    }));
    let paper_ledger = state
        .paper_exchange_get("/internal/orders/match/ledger?after_cursor=0&limit=500")
        .await
        .unwrap_or_else(|error| panic!("actual Paper Exchange RSocket service returns its durable {candidate_id} match ledger: {error}"));
    assert_eq!(paper_ledger["page_complete"], true);
    let paper_rows = paper_ledger["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("{candidate_id} Paper Exchange ledger rows are available"));
    assert!(reconciled_fills.iter().all(|fill| {
        let execution_id = fill["paper_exchange_execution_id"].as_str().unwrap();
        paper_rows
            .iter()
            .any(|row| row["source_execution_id"] == execution_id)
    }));
    assert!(scenario < 192);
}

#[test]
fn qepr_day005_paper_lifecycle_runs_with_learning_service_stopped() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("DAY005");
}

#[test]
fn qepr_day001_paper_lifecycle_runs_with_learning_service_stopped() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("DAY001");
}

#[test]
fn qepr_day004_paper_lifecycle_runs_with_learning_service_stopped() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("DAY004");
}

#[test]
fn qepr_day010_paper_lifecycle_runs_with_learning_service_stopped() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("DAY010");
}

#[test]
fn qepr_day009_paper_lifecycle_uses_its_frozen_multi_symbol_universe() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("DAY009");
}

#[test]
fn qepr_de001_paper_lifecycle_uses_its_atr_close_trailing_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("DE001");
}

#[test]
fn qepr_de011_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("DE011");
}

#[test]
#[ignore = "frozen short semantics have no source-authenticated paper margin/derivative account and instrument contract; do not synthesize execution capability"]
fn qepr_de017_short_paper_lifecycle_requires_verified_short_execution_context() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("DE017");
}

#[test]
fn qepr_mr001_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MR001");
}

#[test]
fn qepr_mr003_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MR003");
}

#[test]
fn qepr_mr004_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MR004");
}

#[test]
fn qepr_mr010_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MR010");
}

#[test]
fn qepr_mr011_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MR011");
}

#[test]
#[ignore = "frozen short semantics have no source-authenticated paper margin/derivative account and instrument contract; do not synthesize execution capability"]
fn qepr_mr012_short_paper_lifecycle_requires_verified_short_execution_context() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MR012");
}

#[test]
fn qepr_mr021_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MR021");
}

#[test]
#[ignore = "frozen short semantics have no source-authenticated paper margin/derivative account and instrument contract; do not synthesize execution capability"]
fn qepr_mr026_short_paper_lifecycle_requires_verified_short_execution_context() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MR026");
}

#[test]
fn qepr_mt001_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MT001");
}

#[test]
#[ignore = "frozen short semantics have no source-authenticated paper margin/derivative account and instrument contract; do not synthesize execution capability"]
fn qepr_mt002_short_paper_lifecycle_requires_verified_short_execution_context() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MT002");
}

#[test]
fn qepr_mt006_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MT006");
}

#[test]
fn qepr_mt007_paper_lifecycle_uses_its_fixed_holding_exit() {
    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped("MT007");
}

fn qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped(candidate_id: &'static str) {
    std::thread::Builder::new()
        .name(format!("qepr-{candidate_id}-learning-stopped-lifecycle"))
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("Learning-stopped lifecycle runtime builds")
                .block_on(
                    qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped_inner(
                        candidate_id,
                    ),
                )
        })
        .expect("Learning-stopped lifecycle test thread spawns")
        .join()
        .expect("Learning-stopped lifecycle test thread completes");
}

async fn qepr_candidate_paper_lifecycle_runs_with_learning_service_stopped_inner(
    candidate_id: &str,
) {
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();
    let mut frozen_registry = Settings::default();
    assert!(
        seed_qepr_observation_registry(&mut frozen_registry, current_time_ms()).unwrap() > 0,
        "the frozen QEPR portfolio seed is available to the Learning-stopped lifecycle"
    );
    let registration = frozen_registry
        .qepr_observation_registry
        .values()
        .find(|registration| {
            registration.candidate_configuration_identity.candidate_id == candidate_id
        })
        .unwrap_or_else(|| panic!("frozen QEPR portfolio contains {candidate_id}"));
    let execution_symbol = qepr_lifecycle_execution_symbol(&registration.configuration);
    let exchange_symbol = format!("{}-USDT", execution_symbol.trim_end_matches("USDT"));
    assert!(
        qepr_test_spot_instrument(&exchange_symbol).is_some(),
        "candidate {candidate_id} has a source-verified SPOT instrument fixture for {exchange_symbol}"
    );
    let paper_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paper_address = paper_listener.local_addr().unwrap();
    let paper_endpoint = format!("ws://{paper_address}");
    let feed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let feed_address = feed_listener.local_addr().unwrap();
    let feed_endpoint = format!("ws://{feed_address}");
    drop((paper_listener, feed_listener));

    let paper_ledger_path =
        unique_path("qepr-learning-stopped-paper-ledger").with_extension("sqlite");
    let mut artifact_cleanup = LifecycleArtifactCleanup(Vec::new());
    artifact_cleanup.add(paper_ledger_path.clone());
    let _restore_runtime_config = IntegrationEnvironmentRestore(
        [
            "FEED_HANDLERS_RSOCKET_URL",
            "PAPER_EXCHANGE_EXECUTION_LEDGER_FILE",
            "PAPER_EXCHANGE_PORTFOLIO_ID",
            "PAPER_ACCOUNT_INITIAL_CASH",
            "PAPER_EXCHANGE_FEE_SCHEDULE_ID",
            "PAPER_EXCHANGE_FEE_SCHEDULE_VERSION",
            "PAPER_OKX_SPOT_MAKER_FEE_RATE",
            "PAPER_OKX_SPOT_TAKER_FEE_RATE",
        ]
        .into_iter()
        .map(|name| (name, std::env::var_os(name)))
        .collect(),
    );
    let _restore_endpoints = EndpointEnvironmentRestore {
        position: std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL"),
        learning: std::env::var_os("LEARNING_RSOCKET_URL"),
        paper_exchange: std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL"),
    };
    unsafe {
        std::env::set_var("FEED_HANDLERS_RSOCKET_URL", &feed_endpoint);
        std::env::set_var("PAPER_EXCHANGE_RSOCKET_URL", &paper_endpoint);
        std::env::remove_var("LEARNING_RSOCKET_URL");
        std::env::set_var("PAPER_EXCHANGE_EXECUTION_LEDGER_FILE", &paper_ledger_path);
        std::env::set_var("PAPER_EXCHANGE_PORTFOLIO_ID", "qepr-learning-stopped");
        std::env::set_var("PAPER_ACCOUNT_INITIAL_CASH", "10000");
        std::env::set_var("PAPER_EXCHANGE_FEE_SCHEDULE_ID", "fixture-fees");
        std::env::set_var("PAPER_EXCHANGE_FEE_SCHEDULE_VERSION", "fixture-v1");
        std::env::set_var("PAPER_OKX_SPOT_MAKER_FEE_RATE", "0.001");
        std::env::set_var("PAPER_OKX_SPOT_TAKER_FEE_RATE", "0.001");
    }

    const DAY_MS: u64 = 86_400_000;
    // Keep the Paper Exchange replay clock behind real PM persistence time so
    // exact fee-schedule evidence is not future-dated relative to PM fills.
    // The fixture independently rebases its candidate candles to the next
    // completed daily boundary, so this does not alter entry/exit semantics.
    let initial_timestamp_ms = current_time_ms().saturating_sub(10_000);
    let paper_clock = Arc::new(AtomicU64::new(initial_timestamp_ms));
    let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let crossed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let exit_quote = Arc::new(StdMutex::new(None));
    let configured_candles = Arc::new(StdMutex::new(BTreeMap::new()));
    let configured_book_symbols = Arc::new(StdMutex::new(
        [
            "BNB-USDT".to_owned(),
            "ETH-USDT".to_owned(),
            exchange_symbol.clone(),
        ]
        .into_iter()
        .collect(),
    ));
    let feed = DeterministicBookFeed {
        clock: Arc::clone(&paper_clock),
        initial_timestamp_ms,
        interval_ms: DETERMINISTIC_FEED_INTERVAL_MS,
        paused,
        crossed: Arc::clone(&crossed),
        exit_quote: Arc::clone(&exit_quote),
        configured_candles: Arc::clone(&configured_candles),
        configured_book_symbols,
    };
    let feed_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(feed_address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(feed.clone()))))
            .serve()
            .await
            .expect("deterministic FeedHandlers boundary remains available with Learning stopped");
    });
    let _feed_abort = AbortOnDrop(feed_server.abort_handle());

    let paper_market = paper_exchange::market_data::MarketData::new_with_virtual_clock_for_test(
        Arc::clone(&paper_clock),
    );
    paper_market
        .ensure_book_subscription(&exchange_symbol)
        .await
        .unwrap();
    paper_market
        .ensure_book_subscription("USDT-USD")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if paper_market
                .book(exchange_symbol.as_str())
                .is_some_and(|book| book.source_epoch.is_some() && book.source_cursor.is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Paper Exchange receives a source-identified BNB book without Learning");
    let market_router = paper_exchange::market_data::router(Arc::clone(&paper_market));
    let orders_router = paper_exchange::orders_api::router(Arc::clone(&paper_market)).unwrap();
    let service_router = market_router.merge(orders_router);
    let service_market = Arc::clone(&paper_market);
    let paper_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(paper_address.to_string()))
            .acceptor(Box::new(move |_, _| {
                Ok(Box::new(
                    paper_exchange::rsocket_adapter::PaperExchangeRSocketResponder::new(
                        service_router.clone(),
                        Arc::clone(&service_market),
                    ),
                ))
            }))
            .serve()
            .await
            .expect("genuine Paper Exchange service remains available without Learning");
    });
    let _paper_abort = AbortOnDrop(paper_server.abort_handle());
    tokio::time::sleep(Duration::from_millis(20)).await;

    run_real_frozen_candidate_lifecycle(
        &frozen_registry,
        candidate_id,
        configured_candles,
        paper_clock,
        crossed,
        exit_quote,
        paper_market,
        &mut artifact_cleanup,
    )
    .await;
}

impl Drop for LifecycleArtifactCleanup {
    fn drop(&mut self) {
        for path in self.0.drain(..) {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
            let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
            let _ = std::fs::remove_file(PathBuf::from(format!("{}-wal", path.display())));
            let _ = std::fs::remove_file(PathBuf::from(format!("{}-shm", path.display())));
        }
    }
}

impl Drop for IntegrationEnvironmentRestore {
    fn drop(&mut self) {
        for (name, value) in self.0.drain(..) {
            restore_env(name, value);
        }
    }
}

impl Drop for EndpointEnvironmentRestore {
    fn drop(&mut self) {
        restore_env("POSITION_MANAGEMENT_RSOCKET_URL", self.position.take());
        restore_env("LEARNING_RSOCKET_URL", self.learning.take());
        restore_env("PAPER_EXCHANGE_RSOCKET_URL", self.paper_exchange.take());
        crate::service_rpc::clear_rpc_client_pool_for_tests();
    }
}

#[tokio::test]
async fn selected_exit_profiles_survive_global_fallback_updates_and_reach_barriers() {
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let endpoint = format!("ws://{address}");
    let responder = LifecycleResponder::default();
    let service = responder.clone();
    let server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
            .serve()
            .await
            .expect("exit profile fixture RSocket must run");
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    let _restore_endpoints = EndpointEnvironmentRestore {
        position: std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL"),
        learning: std::env::var_os("LEARNING_RSOCKET_URL"),
        paper_exchange: std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL"),
    };
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &endpoint);
    }

    let now_ms = current_time_ms();
    let mut initial_settings = Settings::default();
    initial_settings.stop_loss_percent = 0.20;
    initial_settings.take_profit_percent = 0.75;
    initial_settings.risk_appetite = 0.0;
    initial_settings.closed_trade_returns_percent = vec![1.0; EXTENDED_HOLD_MIN_SAMPLES];
    adapt_exit_policy(&mut initial_settings);
    let low_appetite_fallback = initial_settings.take_profit_percent;
    let mut high_appetite_settings = Settings::default();
    high_appetite_settings.stop_loss_percent = 0.20;
    high_appetite_settings.take_profit_percent = 0.75;
    high_appetite_settings.risk_appetite = 100.0;
    high_appetite_settings.closed_trade_returns_percent = vec![1.0; EXTENDED_HOLD_MIN_SAMPLES];
    adapt_exit_policy(&mut high_appetite_settings);
    let high_appetite_fallback = high_appetite_settings.take_profit_percent;
    assert_ne!(low_appetite_fallback, high_appetite_fallback);

    let mut base = Settings::default();
    base.stop_loss_percent = 0.20;
    base.take_profit_percent = 0.75;
    base.max_order_notional = 100.0;
    base.daily_notional_limit = 1_000.0;
    for strategy in [Strategy::LiveMomentum, Strategy::LiveOrderBook] {
        if !base.strategies.contains(&strategy) {
            base.strategies.push(strategy);
        }
    }
    base.closed_trade_returns_percent = vec![1.0; EXTENDED_HOLD_MIN_SAMPLES];
    base.paper_learning_exploration_until_ms = now_ms.saturating_add(60_000);
    let state = strategy_cleanup_integration_tests::test_state(base.clone());
    let market = serde_json::json!({
        "symbol_freshness":{"contract_version":1,"state":"fresh","max_age_ms":5000},
        "updated_at_ms":now_ms,
        "bids":[{"price":100.0,"size":100.0}],
        "asks":[{"price":100.1,"size":100.0}]
    });
    let mut actual_profiles = Vec::new();
    let mut first_momentum_plan = None;
    let mut same_profile_risk_budgets = Vec::new();
    let mut client_sequence = 1_u64;

    // Repeat BTC/live-momentum at both risk-appetite extremes to prove the
    // global fallback changes while the selected validated policy does not.
    let cases = [
        ("BTC-USDT", "live-momentum", 0.60, 0.90, 0.0, true),
        // Same symbol, strategy, confidence and global safety fallback with a
        // wider validated stop. The selected notional must fall accordingly.
        ("BTC-USDT", "live-momentum", 1.20, 1.80, 0.0, false),
        ("BTC-USDT", "live-momentum", 0.60, 0.90, 100.0, false),
        ("BTC-USDT", "live-order-book", 0.80, 1.20, 100.0, true),
        ("ETH-USDT", "live-momentum", 0.90, 1.50, 100.0, true),
        // At risk_appetite 0 these selected policy values equal the global
        // fallback; source must still come from the explicit selector.
        ("SOL-USDT", "live-momentum", 0.20, 0.75, 0.0, false),
    ];
    for (symbol, strategy_name, stop, target, risk_appetite, create_position) in cases {
        let mut settings = state.settings.lock().await.clone();
        settings.risk_appetite = risk_appetite;
        settings.stop_loss_percent = 0.20;
        settings.take_profit_percent = 0.75;
        adapt_exit_policy(&mut settings);
        let (stop, target) = if symbol == "SOL-USDT" {
            (settings.stop_loss_percent, settings.take_profit_percent)
        } else {
            (stop, target)
        };
        settings.paper_learning_exploration_until_ms = now_ms.saturating_add(60_000);
        let strategy_kind =
            Strategy::from_name(strategy_name).expect("fixture strategy is registered");
        let profile_parameters = strategy_kind
            .parameter_specs()
            .iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile_id = strategy::profile_id(symbol, strategy_name, &profile_parameters);
        let profile_version = 1;
        settings.learned_profiles.insert(
            format!("{symbol}:{strategy_name}"),
            strategy::StrategyProfile {
                profile_id: profile_id.clone(),
                version: profile_version,
                symbol: symbol.to_owned(),
                strategy: strategy_name.to_owned(),
                parameters: profile_parameters,
                learning_samples: 40,
                positive_samples: 24,
                realized_pnl: 2.0,
            },
        );
        let mut policy = exit_profile_policy(symbol, strategy_name, stop, target, now_ms);
        policy.profile_id = Some(profile_id.clone());
        policy.profile_version = Some(profile_version);
        policy.trailing_activation_percent = Some(if strategy_name == "live-momentum" {
            0.30
        } else {
            0.60
        });
        policy.trailing_distance_percent = Some(if strategy_name == "live-momentum" {
            0.10
        } else {
            0.20
        });
        policy.breakeven_activation_percent = Some(if strategy_name == "live-momentum" {
            0.25
        } else {
            0.50
        });
        assert!(valid_exit_protection_policy(&policy, now_ms));
        settings.learned_exit_protection_policies.insert(
            exit_protection_policy_key(symbol, strategy_name, &profile_id, profile_version),
            policy,
        );
        let mut signal = profile_exit_signal(symbol, strategy_name, now_ms);
        inject_learned_parameters(&settings, &mut signal);
        let dashboard = Dashboard {
            best: vec![signal.clone()],
            markets: Arc::new(BTreeMap::new()),
            queued_at: None,
            queue_wait_ms: None,
        };
        let plan = prepare_signal_execution_plan(
            &state,
            settings.clone(),
            &signal,
            &dashboard,
            &market,
            100.05,
            100.0,
            100.1,
            now_ms,
            1.0,
            true,
            false,
            settings.stop_loss_percent,
            settings.take_profit_percent,
        )
        .await
        .expect("eligible profile with bounded paper exploration gets an execution plan");
        assert!((plan.effective_stop_loss_percent - stop).abs() < 1e-12);
        assert!((plan.effective_take_profit_percent - target).abs() < 1e-12);
        assert_eq!(
            plan.exit_parameter_provenance["stop_loss"]["source"],
            "validated_exit_policy"
        );
        assert_eq!(
            plan.exit_parameter_provenance["take_profit"]["source"],
            "validated_exit_policy"
        );
        assert_eq!(
            plan.exit_parameter_provenance["trailing_protection"]["source"],
            "validated_exit_policy"
        );
        assert_eq!(
            plan.exit_parameter_provenance["trailing_protection"]["activation_percent"],
            if strategy_name == "live-momentum" {
                0.30
            } else {
                0.60
            }
        );
        assert_eq!(
            plan.exit_parameter_provenance["trailing_protection"]["distance_percent"],
            if strategy_name == "live-momentum" {
                0.10
            } else {
                0.20
            }
        );
        for parameter in [
            "activation_percent",
            "giveback_percent",
            "minimum_lock_percent",
        ] {
            assert!(
                plan.exit_parameter_provenance["profit_protection"][parameter]
                    .as_f64()
                    .is_some_and(|value| value.is_finite() && value >= 0.0)
            );
        }
        assert_eq!(
            plan.exit_parameter_provenance["profit_protection"]["source"],
            "validated_exit_policy"
        );
        assert_eq!(
            plan.exit_parameter_provenance["risk_appetite_at_selection"],
            risk_appetite
        );
        assert_eq!(
            plan.exit_parameter_provenance["volatility_stop_adjustment"]["source"],
            if plan.exit_parameter_provenance["volatility_stop_adjustment"]["applied"] == true {
                "volatility_adjusted_strategy_profile"
            } else {
                "strategy_profile_unmodified"
            }
        );
        if symbol == "BTC-USDT" && strategy_name == "live-momentum" && risk_appetite == 0.0 {
            let round_trip_cost_bps = 2.0 * configured_taker_fee_rate() * 10_000.0
                + signal
                    .components
                    .aggressor_cost_bps
                    .filter(|cost| cost.is_finite() && *cost > 0.0)
                    .unwrap_or(0.0);
            same_profile_risk_budgets.push(
                plan.notional * (plan.effective_stop_loss_percent + round_trip_cost_bps / 100.0)
                    / 100.0,
            );
        }
        if symbol == "SOL-USDT" {
            assert_eq!(stop, settings.stop_loss_percent);
            assert_eq!(target, settings.take_profit_percent);
            assert_eq!(
                plan.exit_parameter_provenance["stop_loss"]["source"],
                "validated_exit_policy"
            );
            assert_eq!(
                plan.exit_parameter_provenance["take_profit"]["source"],
                "validated_exit_policy"
            );
        }
        if strategy_name == "live-momentum" && symbol == "BTC-USDT" {
            if (stop - 0.60).abs() < 1e-12 && risk_appetite == 0.0 {
                first_momentum_plan = Some((
                    plan.effective_stop_loss_percent,
                    plan.effective_take_profit_percent,
                    plan.exit_parameter_provenance.clone(),
                ));
            } else if (stop - 0.60).abs() < 1e-12 {
                let (first_stop, first_target, _) = first_momentum_plan
                    .as_ref()
                    .expect("the baseline profile parameters are exercised first");
                assert_eq!(plan.effective_stop_loss_percent, *first_stop);
                assert_eq!(plan.effective_take_profit_percent, *first_target);
            } else if (stop - 1.20).abs() < 1e-12 {
                let (first_stop, first_target, _) = first_momentum_plan
                    .as_ref()
                    .expect("baseline policy is captured before the wider-stop profile");
                assert_ne!(plan.effective_stop_loss_percent, *first_stop);
                assert_ne!(plan.effective_take_profit_percent, *first_target);
            }
        }

        if !create_position {
            continue;
        }

        let decision_id = format!("exit-profile-decision-{client_sequence}");
        let opportunity_id = format!("exit-profile-opportunity-{client_sequence}");
        let profile_id = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("learning_profile_id"))
            .and_then(serde_json::Value::as_str)
            .expect("selected signal carries its profile ID")
            .to_owned();
        let profile_version = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("learning_profile_version"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default();
        let identity = CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: opportunity_id.clone(),
            episode_id: format!("exit-profile-episode-{client_sequence}"),
            trade_id: decision_id.clone(),
            profile_id: Some(profile_id),
            profile_hash: None,
            profile_version: Some(profile_version),
            execution_mode: "paper".into(),
            entry_policy: "exploratory".into(),
            structure_attribution: None,
            structure_policy_reference: None,
            source: "auto_trader_entry_reservation".into(),
        };
        let side = "buy";
        apply_strategy_position_fill(
            &mut settings.strategy_positions,
            &mut settings.positions,
            symbol,
            strategy_name,
            side,
            1.0,
            100.0,
            0.01,
            "Limit",
            "profile-exit-fixture",
            true,
            None,
            Some(&decision_id),
            signal.strategy_decision.as_ref(),
            Some(plan.effective_stop_loss_percent),
            Some(plan.effective_take_profit_percent),
        );
        settings
            .canonical_lifecycle_links
            .insert(decision_id.clone(), identity.clone());
        let position = settings
            .strategy_positions
            .get_mut(symbol)
            .and_then(|lots| lots.get_mut(strategy_name))
            .expect("profile plan creates one strategy position");
        position.entry_decision_id = Some(decision_id.clone());
        position.trade_id = Some(decision_id.clone());
        position.lifecycle_identity = Some(identity);
        position.exit_parameter_provenance = Some(plan.exit_parameter_provenance.clone());
        let request_body = serde_json::json!({
            "client_order_id": opportunity_id,
            "symbol": symbol,
            "side": side
        });
        let fill_response = serde_json::json!({
            "filled_quantity": 1.0,
            "estimated_fee": 0.01,
            "fee_complete": true,
            "fill_evidence":[{
                "id":format!("profile-fill-row-{client_sequence}"),
                "fill_id":format!("pm-fill:v1:exit-profile:{client_sequence}"),
                "parent_order_id":request_body["client_order_id"],
                "client_order_id":request_body["client_order_id"],
                "symbol":symbol,
                "side":side,
                "quantity":1.0,
                "execution_price":100.0,
                "fee":0.01,
                "fee_known":true,
                "fee_currency":"USDT"
            }]
        });
        update_initial_risk_reference(
            position,
            &fill_response,
            &request_body,
            plan.effective_stop_loss_percent,
        );
        append_entry_fill_evidence(position, &fill_response, &request_body);
        assert_eq!(
            position.initial_risk_reference.as_ref().unwrap().status,
            "complete"
        );
        assert_eq!(
            position.strategy_decision.as_ref().unwrap()["strategy_parameters"]["trailing_activation_percent"],
            if strategy_name == "live-momentum" {
                0.30
            } else {
                0.60
            }
        );
        assert_eq!(
            position.strategy_decision.as_ref().unwrap()["strategy_parameters"]["trailing_distance_percent"],
            if strategy_name == "live-momentum" {
                0.10
            } else {
                0.20
            }
        );
        assert_eq!(
            position.strategy_decision.as_ref().unwrap()["strategy_parameters"]["breakeven_activation_percent"],
            if strategy_name == "live-momentum" {
                0.25
            } else {
                0.50
            }
        );
        let selected_stop = position.stop_loss_percent.unwrap();
        let selected_target = position.take_profit_percent.unwrap();
        settings = settings.clone();
        *state.settings.lock().await = settings.clone();
        arm_protective_stop(
            &state,
            symbol,
            strategy_name,
            "buy",
            1.0,
            100.0,
            0.01,
            Some(selected_stop),
            None,
        )
        .await
        .expect("the actual paper protective barrier accepts selected profile stop");
        actual_profiles.push((symbol, strategy_name, selected_stop, selected_target));
        tokio::time::sleep(Duration::from_millis(2)).await;
        client_sequence = client_sequence.saturating_add(1);
    }

    assert_eq!(same_profile_risk_budgets.len(), 2);
    assert!(
        (same_profile_risk_budgets[0] - same_profile_risk_budgets[1]).abs() < 1e-9,
        "widening the selected stop must preserve the capped monetary risk including execution costs: {same_profile_risk_budgets:?}"
    );

    assert!(
        (high_appetite_fallback - low_appetite_fallback).abs() > 1e-6,
        "global fallback actually varies with risk appetite"
    );
    assert_eq!(actual_profiles.len(), 3);
    assert!(actual_profiles.contains(&("BTC-USDT", "live-momentum", 0.60, 0.90)));
    assert!(actual_profiles.contains(&("BTC-USDT", "live-order-book", 0.80, 1.20)));
    assert!(actual_profiles.contains(&("ETH-USDT", "live-momentum", 0.90, 1.50)));

    let barrier_requests = responder
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/positions/orders")
        .filter_map(|request| request.body.clone())
        .filter(|body| body["order_type"] == "stop-market")
        .collect::<Vec<_>>();
    assert_eq!(barrier_requests.len(), 3);
    let persisted_positions = state.settings.lock().await.clone();
    for (symbol, strategy_name, stop, _) in &actual_profiles {
        let profile_id = persisted_positions
            .strategy_positions
            .get(*symbol)
            .unwrap()
            .get(*strategy_name)
            .unwrap()
            .lifecycle_identity
            .as_ref()
            .and_then(|identity| identity.profile_id.as_deref())
            .expect("position retains selected profile identity");
        let request = barrier_requests
            .iter()
            .find(|request| {
                request["symbol"] == *symbol && request["lifecycle"]["profile_id"] == profile_id
            })
            .expect("protective barrier retains the selected profile identity");
        let fee_rate = configured_taker_fee_rate();
        let expected_trigger = (100.0 * (1.0 - stop / 100.0) + 0.01) / (1.0 - fee_rate);
        assert!((request["trigger_price"].as_f64().unwrap() - expected_trigger).abs() < 1e-10);
        assert_eq!(request["trigger_direction"], "below");
    }

    let btc_momentum = &actual_profiles[0];
    assert_eq!(
        position_exit_reason(
            false,
            false,
            false,
            false,
            false,
            0.0,
            btc_momentum.2,
            false,
            false,
            false,
            false,
            0.01,
            btc_momentum.3
        ),
        Some("take-profit")
    );
    let btc_order_book = &actual_profiles[1];
    assert_eq!(
        position_exit_reason(
            false,
            false,
            false,
            false,
            false,
            0.0,
            btc_order_book.2,
            false,
            false,
            false,
            false,
            0.01,
            btc_order_book.3
        ),
        None
    );
    assert_eq!(
        position_exit_reason(
            false,
            false,
            false,
            false,
            false,
            -0.007,
            btc_momentum.2,
            false,
            false,
            false,
            false,
            0.0,
            btc_momentum.3
        ),
        Some("stop-loss")
    );
    assert_eq!(
        position_exit_reason(
            false,
            false,
            false,
            false,
            false,
            -0.007,
            btc_order_book.2,
            false,
            false,
            false,
            false,
            0.0,
            btc_order_book.3
        ),
        None
    );

    let settings = state.settings.lock().await.clone();
    let durable_path = unique_path("exit-profile-restart").with_extension("sqlite");
    persist_durable_settings_snapshot(&durable_path, &settings).unwrap();
    let restored = read_settings_database(&durable_path).unwrap().unwrap();
    for (symbol, strategy_name, selected_stop, selected_target) in &actual_profiles {
        let restored_position = restored
            .strategy_positions
            .get(*symbol)
            .unwrap()
            .get(*strategy_name)
            .unwrap();
        assert_eq!(restored_position.stop_loss_percent, Some(*selected_stop));
        assert_eq!(
            restored_position.take_profit_percent,
            Some(*selected_target)
        );
        let provenance = restored_position
            .exit_parameter_provenance
            .as_ref()
            .unwrap();
        assert_eq!(provenance["stop_loss"]["selected_percent"], *selected_stop);
        assert_eq!(
            provenance["take_profit"]["selected_percent"],
            *selected_target
        );
        assert_eq!(
            provenance["risk_appetite_at_selection"].as_f64().is_some(),
            true
        );
        let risk = restored_position.initial_risk_reference.as_ref().unwrap();
        assert_eq!(risk.status, "complete");
        assert!((risk.quote_amount.unwrap() - selected_stop).abs() < 1e-12);
    }

    let _ = std::fs::remove_file(&state.settings_path);
    let _ = std::fs::remove_file(&durable_path);
    let _ = std::fs::remove_file(durable_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(durable_path.with_extension("sqlite-shm"));
    server.abort();
}

fn rev_sfp_terminal_report(
    now_ms: u64,
    cluster_id: &str,
    reason: &str,
    availability: &str,
    include_terminal: bool,
) -> strategy::LiveStrategyDecisionReport {
    let terminal = include_terminal.then(|| {
        serde_json::json!({
            "detectorId":"REV-SFP",
            "reason":reason,
            "opportunityClusterId":cluster_id,
            "sourceTimeMs":now_ms - 2_000,
            "eventEpoch":7,
            "cursor":41
        })
    });
    serde_json::from_value(serde_json::json!({
        "contract_version":1,
        "event_id":format!("worker-event-{cluster_id}"),
        "event_identity_version":1,
        "episode_id":"worker-episode-1",
        "strategy":"live-momentum",
        "symbol":"BTC-USDT",
        "profile_id":"profile-a",
        "profile_version":3,
        "parameter_hash":"profile-a",
        "event_time_ms":now_ms - 1_000,
        "decision":"enter",
        "reason":null,
        "walk_forward_evidence":null,
        "signal":{
            "symbol":"BTC-USDT",
            "direction":"bullish",
            "strength":0.7,
            "timestamp":now_ms - 1_000,
            "stale":false,
            "score":0.7,
            "strategy_candidate":true,
            "strategy":"live-momentum",
            "realized_pnl":0.0,
            "candle_reversals":[{
                "detector_id":"REV-SFP",
                "result":if include_terminal { format!("terminal_{reason}") } else { "matched".to_owned() },
                "availability":availability,
                "market_stream_status":"no_trade_data",
                "gap_count":0,
                "rejected_out_of_order":0,
                "level":100.0,
                "sweep_extreme":99.0,
                "terminal_disposition":terminal
            }]
        }
    })).expect("typed live decision report fixture")
}

fn policy_bound_rev_sfp_report(
    now_ms: u64,
    cluster_id: &str,
    reference: &strategy::StructurePolicyReference,
) -> (
    strategy::LiveStrategyDecisionReport,
    strategy::StructureAttribution,
) {
    let parameters = BTreeMap::from([
        ("lookback_bars".to_owned(), 20.0),
        ("penetration_atr_max".to_owned(), 0.25),
    ]);
    let parameters_sha256 = strategy::StructureAttribution::parameters_sha256_for(&parameters)
        .strip_prefix("sha256:")
        .expect("canonical source parameter digest")
        .to_owned();
    let projection: strategy::StructureReversalProjection =
        serde_json::from_value(serde_json::json!({
            "detector_id":"REV-SFP:v1", "result":"match", "direction":"bullish",
            "timeframe_ms":60_000, "availability":"available",
            "market_stream_status":"continuous", "volume_status":"available",
            "gap_count":0, "rejected_out_of_order":0, "restart_generation":0,
            "observed_at_ms":now_ms - 1_200, "level":100.0, "sweep_extreme":99.0,
            "target_level":102.0, "atr_at_sweep":2.0, "penetration_atr":0.2,
            "occurred_at_ms":now_ms - 2_000, "detected_at_ms":now_ms - 1_500,
            "confirmed_at_ms":now_ms - 1_200, "expiry_at_ms":now_ms + 60_000,
            "confirmation_bars":1,
            "opportunity_cluster_id":cluster_id,
            "catalogue_id":"REV-SFP", "opportunity_identity_version":1,
            "detector_version":"REV-SFP:v1", "variant_id":"default",
            "parameters_sha256":parameters_sha256, "parameters":parameters
        }))
        .expect("typed source projection for policy-bound revalidation");
    let opportunity = projection
        .source_attribution(Some("trend"), None)
        .expect("complete source projection produces exact typed attribution");
    assert!(opportunity.is_valid() && opportunity.has_verified_parameters());

    let mut report = serde_json::to_value(rev_sfp_terminal_report(
        now_ms,
        cluster_id,
        "invalidated",
        "available",
        false,
    ))
    .expect("serialize worker report fixture");
    report["signal"]["timestamp"] = serde_json::json!(now_ms - 1_000);
    report["signal"]["market_regime"] = serde_json::json!("trend");
    report["signal"]["candle_reversals"] = serde_json::json!([projection]);
    report["signal"]["strategy_decision"] = serde_json::json!({
        "live_worker_structure_policy_binding": {
            "schema_version": 1,
            "status": "bound",
            "policy_reference": reference,
            "opportunity": opportunity
        }
    });
    (
        serde_json::from_value(report).expect("typed policy-bound worker report"),
        opportunity,
    )
}

fn reprofile_live_strategy_report(
    report: strategy::LiveStrategyDecisionReport,
    profile_id: &str,
) -> strategy::LiveStrategyDecisionReport {
    let mut value = serde_json::to_value(report).expect("serialize typed worker report");
    value["profile_id"] = serde_json::json!(profile_id);
    value["parameter_hash"] = serde_json::json!(profile_id);
    if let Some(reference) = value.pointer_mut(
        "/signal/strategy_decision/live_worker_structure_policy_binding/policy_reference",
    ) {
        reference["profile_id"] = serde_json::json!(profile_id);
    }
    serde_json::from_value(value).expect("reprofiled worker report retains its typed contract")
}

fn policy_bound_passive_order(
    execution_id: &str,
    cluster_id: &str,
    now_ms: u64,
    profile_id: &str,
    reference: &strategy::StructurePolicyReference,
    opportunity: &strategy::StructureAttribution,
) -> TraderOrder {
    let mut order =
        serde_json::to_value(passive_revalidation_order(execution_id, cluster_id, now_ms))
            .expect("serialize persisted passive-order fixture");
    let snapshot = &mut order["revalidation_snapshot"];
    snapshot["profile_id"] = serde_json::json!(profile_id);
    snapshot["parameter_hash"] = serde_json::json!(profile_id);
    let lifecycle = &mut snapshot["submission_request"]["body"]["lifecycle"];
    lifecycle["structure_policy_reference"] = serde_json::to_value(reference).unwrap();
    lifecycle["structure_attribution"] = serde_json::to_value(opportunity).unwrap();
    snapshot["submission_request"]["body"]["action_arm_lineage"]["assignment_id"] =
        serde_json::json!(format!("request-{execution_id}"));
    snapshot["submission_request"]["body"]["scout_passive_entry_revalidation"]["request_id"] =
        serde_json::json!(format!("request-{execution_id}"));
    serde_json::from_value(order).expect("persisted exact policy order fixture")
}

fn passive_revalidation_order(execution_id: &str, cluster_id: &str, now_ms: u64) -> TraderOrder {
    let digest = format!("sha256:{}", "a".repeat(64));
    let lifecycle = serde_json::json!({
        "opportunity_id":format!("opportunity-{cluster_id}")
    });
    let action_arm_lineage = serde_json::json!({
        "arm_role":"candidate",
        "action_sha256":digest,
        "assignment_id":format!("request-{cluster_id}"),
        "source_insight_event_id":"insights-event-1",
        "opportunity_cluster_id":cluster_id,
        "comparison_id":"comparison-1",
        "arm_id":"candidate-1",
        "symbol":"BTC-USDT"
    });
    let decision_mark = serde_json::json!({
        "symbol":"BTC-USDT",
        "quote_timestamp_ms":now_ms - 6_000,
        "source_system":"paper_exchange.market_data_cache",
        "source_epoch":"book-epoch-1",
        "source_cursor":12,
        "source_record_id":"paper-book:v1:book-epoch-1:BTC-USDT:12"
    });
    let scout_passive_entry_revalidation = serde_json::json!({
        "schema_version":1,
        "entry_timing":"first_reclaim_retest",
        "market_touch_is_not_a_fill":true,
        "realized_outcomes_require_authoritative_pm_fill":true,
        "request_id":format!("request-{cluster_id}"),
        "source_insight_event_id":"insights-event-1",
        "opportunity_cluster_id":cluster_id,
        "comparison_id":"comparison-1",
        "arm_id":"candidate-1",
        "action_sha256":digest,
        "source_level":100.0,
        "sweep_extreme":99.0,
        "atr_at_sweep":1.0,
        "limit_price":100.0,
        "expires_at_ms":now_ms + 60_000,
        "decision_mark":decision_mark
    });
    let body = serde_json::json!({
        "order_type":"post-only-limit",
        "limit_price":100.0,
        "expires_at":now_ms + 60_000,
        "lifecycle":lifecycle,
        "action_arm_lineage":action_arm_lineage,
        "scout_passive_entry_revalidation":scout_passive_entry_revalidation
    });
    let submission_request = serde_json::json!({
        "schema_version":1,
        "method":"POST",
        "path":"/positions/orders",
        "body":body
    });
    let revalidation_snapshot = serde_json::json!({
        "symbol":"BTC-USDT",
        "strategy":"live-momentum",
        "direction":"bullish",
        "signal_timestamp_ms":now_ms - 6_000,
        "opportunity_id":format!("opportunity-{cluster_id}"),
        "profile_id":"profile-a",
        "profile_version":3,
        "parameter_hash":"profile-a",
        "event_identity_version":1,
        "event_id":format!("submission-event-{cluster_id}"),
        "episode_id":"worker-episode-1",
        "submission_request":submission_request
    });
    let order = serde_json::json!({
        "timestamp":now_ms - 5_000,
        "symbol":"BTC-USDT",
        "side":"buy",
        "order_type":"PostOnlyLimit · P0",
        "purpose":"signal",
        "strategy":"live-momentum",
        "quantity":1.0,
        "filled_quantity":0.0,
        "average_price":null,
        "status":"partially_filled",
        "realized_pnl":0.0,
        "execution_order_id":execution_id,
        "expires_at":now_ms + 60_000,
        "submitted_limit_price":100.0,
        "revalidation_snapshot":revalidation_snapshot
    });
    serde_json::from_value(order).expect("persisted passive order fixture")
}

fn seed_real_pm_ledger(path: &std::path::Path, active_order_ids: &[&str]) {
    let db = rusqlite::Connection::open(path).expect("isolated PM fixture database");
    db.execute_batch(
        "CREATE TABLE ledger_meta(id INTEGER PRIMARY KEY CHECK(id=1), payload TEXT NOT NULL);
         CREATE TABLE trades(id TEXT PRIMARY KEY, symbol TEXT NOT NULL, timestamp INTEGER NOT NULL, side TEXT NOT NULL, quantity REAL NOT NULL, execution_price REAL NOT NULL, payload TEXT NOT NULL);
         CREATE TABLE dated_carry_positions(id TEXT PRIMARY KEY, payload TEXT NOT NULL);
         CREATE TABLE topups(id INTEGER PRIMARY KEY, payload TEXT NOT NULL);
         CREATE TABLE resting_orders(id TEXT PRIMARY KEY, payload TEXT NOT NULL);
         CREATE TABLE barrier_orders(id TEXT PRIMARY KEY, payload TEXT NOT NULL);
         CREATE TABLE scheduled_runs(id TEXT PRIMARY KEY, payload TEXT NOT NULL);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO ledger_meta(id,payload) VALUES(1,?1)",
        [r#"{"initial_cash":10000.0,"max_leverage":null,"fill_id_epoch":"test-fill-epoch","fill_id_sequence":2}"#],
    )
    .unwrap();
    for id in active_order_ids {
        let residual = if *id == "pm-order-cancel" { 0.75 } else { 1.0 };
        let payload = serde_json::json!({
            "id":id,
            "symbol":"BTC-USDT",
            "side":"buy",
            "quantity":1.0,
            "remaining_quantity":residual,
            "limit_price":100.0,
            "timestamp":1_000,
            "maker_fee_rate":0.001,
            "estimated_fee":-residual * 100.0 * 0.001,
            "expires_at":4_000_000_000_000_u64,
            "time_in_force":"GTD",
            "post_only":true,
            "source":"auto",
            "parent_order_id":id,
            "client_order_id":id,
            "reduce_only":false,
            "market_path":[],
            "market_path_completeness":"unavailable",
            "market_path_dropped_samples":0
        });
        db.execute(
            "INSERT INTO resting_orders(id,payload) VALUES(?1,?2)",
            rusqlite::params![id, payload.to_string()],
        )
        .unwrap();
    }
    for (id, order_id, quantity, sequence) in [
        ("pm-fill-cancel", "pm-order-cancel", 0.25, 1_u64),
        ("pm-fill-race", "pm-order-race", 0.40, 2_u64),
    ] {
        let payload = serde_json::json!({
            "id":id,
            "fill_id":format!("pm-fill:v1:test-fill-epoch:{sequence}"),
            "symbol":"BTC-USDT",
            "side":"buy",
            "quantity":quantity,
            "execution_price":100.0,
            "timestamp":2_000 + sequence,
            "source":"auto",
            "parent_order_id":order_id,
            "client_order_id":order_id,
            "fee":0.025,
            "fee_known":true,
            "fee_currency":"USDT",
            "fee_rate":0.001,
            "fee_liquidity":"maker",
            "resting_order_id":order_id
        });
        db.execute(
            "INSERT INTO trades(id,symbol,timestamp,side,quantity,execution_price,payload) VALUES(?1,'BTC-USDT',?2,'buy',?3,100.0,?4)",
            rusqlite::params![id, 2_000_i64 + sequence as i64, quantity, payload.to_string()],
        )
        .unwrap();
    }
}

async fn wait_for_real_pm_service(endpoint: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if crate::service_rpc::position_get_at(endpoint, "/positions/orders")
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("real PM service should accept requests within the bounded startup window");
}

async fn wait_for_pm_ledger_order_count(path: &std::path::Path, expected: i64) {
    let path = path.to_path_buf();
    tokio::time::timeout(Duration::from_secs(5), async move {
        loop {
            let snapshot_path = path.clone();
            let count = tokio::task::spawn_blocking(move || {
                let db = rusqlite::Connection::open(snapshot_path)?;
                db.query_row("SELECT COUNT(*) FROM resting_orders", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(anyhow::Error::from)
            })
            .await
            .expect("PM persistence observation task should complete");
            if count.as_ref().is_ok_and(|count| *count == expected) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the production PM writer should durably persist terminal cancellations");
}

#[tokio::test]
async fn rev_sfp_terminal_cancellation_uses_real_pm_ledger_and_reconciles_restart_races() {
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();
    let first_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first_address = first_listener.local_addr().unwrap();
    drop(first_listener);
    let second_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_address = second_listener.local_addr().unwrap();
    drop(second_listener);
    let first_endpoint = format!("ws://{first_address}");
    let second_endpoint = format!("ws://{second_address}");
    let pm_db_path = unique_path("rev-sfp-terminal-real-pm").with_extension("sqlite");
    let settings_path = unique_path("rev-sfp-terminal-auto-trader").with_extension("json");
    let mut cleanup = LifecycleArtifactCleanup(Vec::new());
    cleanup.add(pm_db_path.clone());
    cleanup.add(settings_path.clone());
    cleanup.add(settings_database_path(&settings_path));
    seed_real_pm_ledger(
        &pm_db_path,
        &[
            "pm-order-cancel",
            "pm-order-stale",
            "pm-order-unavailable",
            "pm-order-no-terminal",
            "pm-order-stale-terminal",
            "pm-order-expired",
            "pm-order-policy-bound",
            "pm-order-policy-missing",
            "pm-order-policy-expired",
            "pm-order-policy-baseline",
        ],
    );
    let pm_server = position_management::positions::start_test_rsocket_service_with_writer(
        pm_db_path.clone(),
        first_address.to_string(),
    )
    .await
    .expect("real test PM service starts on the isolated ledger");
    wait_for_real_pm_service(&first_endpoint).await;
    let _restore_endpoints = EndpointEnvironmentRestore {
        position: std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL"),
        learning: std::env::var_os("LEARNING_RSOCKET_URL"),
        paper_exchange: std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL"),
    };
    unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &first_endpoint) };
    let now_ms = current_time_ms();
    let mut state = strategy_cleanup_integration_tests::test_state(Settings::default());
    state.settings_path = settings_path.clone();
    state.benchmark_clock = Some(Arc::new(move || now_ms));
    {
        let mut settings = state.settings.lock().await;
        for (id, cluster) in [
            ("pm-order-cancel", "cluster-cancel"),
            ("pm-order-race", "cluster-race"),
            ("pm-order-stale", "cluster-stale"),
            ("pm-order-unavailable", "cluster-unavailable"),
            ("pm-order-no-terminal", "cluster-no-terminal"),
            ("pm-order-stale-terminal", "cluster-stale-terminal"),
            ("pm-order-expired", "cluster-expired"),
        ] {
            let mut order = passive_revalidation_order(id, cluster, now_ms);
            if id == "pm-order-stale-terminal" {
                order.timestamp = now_ms.saturating_sub(30_000);
            }
            settings.orders.push(order);
        }
    }
    let decision_key = (
        "BTC-USDT".to_owned(),
        "live-momentum".to_owned(),
        "profile-a".to_owned(),
    );
    let mut stale = rev_sfp_terminal_report(
        now_ms - 30_000,
        "cluster-stale",
        "invalidated",
        "available",
        true,
    );
    stale.signal.stale = true;
    state
        .latest_worker_decisions
        .lock()
        .await
        .insert(decision_key.clone(), stale);
    revalidate_resting_signal_orders(&state)
        .await
        .expect("stale terminal evidence cannot cancel");
    let mut stale_terminal = rev_sfp_terminal_report(
        now_ms,
        "cluster-stale-terminal",
        "invalidated",
        "available",
        true,
    );
    stale_terminal.signal.candle_reversals[0]
        .terminal_disposition
        .as_mut()
        .expect("typed terminal event")
        .source_time_ms = now_ms.saturating_sub(20_000);
    state
        .latest_worker_decisions
        .lock()
        .await
        .insert(decision_key.clone(), stale_terminal);
    revalidate_resting_signal_orders(&state)
        .await
        .expect("a fresh report cannot revive stale terminal evidence");
    state.latest_worker_decisions.lock().await.insert(
        decision_key.clone(),
        rev_sfp_terminal_report(
            now_ms,
            "cluster-unavailable",
            "invalidated",
            "unavailable",
            false,
        ),
    );
    revalidate_resting_signal_orders(&state)
        .await
        .expect("unavailable evidence cannot cancel");
    state.latest_worker_decisions.lock().await.insert(
        decision_key.clone(),
        rev_sfp_terminal_report(
            now_ms,
            "cluster-no-terminal",
            "invalidated",
            "available",
            false,
        ),
    );
    revalidate_resting_signal_orders(&state)
        .await
        .expect("quote/geometry observation without a terminal event cannot cancel");

    let policy_reference = strategy::StructurePolicyReference {
        policy_id: "policy-rev-sfp-lifecycle".into(),
        policy_version: 2,
        policy_hash: format!("sha256:{}", "c".repeat(64)),
        profile_id: "profile-a".into(),
        profile_version: 3,
    };
    let (bound_policy_report, opportunity) = policy_bound_rev_sfp_report(
        now_ms,
        "op1-0123456789abcdef0123456789abcdef",
        &policy_reference,
    );
    let mut policy_order = serde_json::to_value(passive_revalidation_order(
        "pm-order-policy-bound",
        "op1-0123456789abcdef0123456789abcdef",
        now_ms,
    ))
    .expect("serialize persisted policy order fixture");
    policy_order["revalidation_snapshot"]["submission_request"]["body"]["lifecycle"]["structure_policy_reference"] =
        serde_json::to_value(&policy_reference).unwrap();
    policy_order["revalidation_snapshot"]["submission_request"]["body"]["lifecycle"]["structure_attribution"] =
        serde_json::to_value(&opportunity).unwrap();
    state
        .settings
        .lock()
        .await
        .orders
        .push(serde_json::from_value(policy_order).expect("persisted exact policy order fixture"));
    state
        .latest_worker_decisions
        .lock()
        .await
        .insert(decision_key.clone(), bound_policy_report);

    let missing_profile = "profile-missing-binding";
    let missing_cluster = "op1-1123456789abcdef0123456789abcdef";
    let missing_reference = strategy::StructurePolicyReference {
        profile_id: missing_profile.into(),
        ..policy_reference.clone()
    };
    let (_, missing_opportunity) =
        policy_bound_rev_sfp_report(now_ms, missing_cluster, &missing_reference);
    let missing_order = policy_bound_passive_order(
        "pm-order-policy-missing",
        missing_cluster,
        now_ms,
        missing_profile,
        &missing_reference,
        &missing_opportunity,
    );

    let expired_profile = "profile-expired-binding";
    let expired_cluster = "op1-2123456789abcdef0123456789abcdef";
    let expired_reference = strategy::StructurePolicyReference {
        profile_id: expired_profile.into(),
        ..policy_reference.clone()
    };
    let (expired_report, mut expired_opportunity) =
        policy_bound_rev_sfp_report(now_ms, expired_cluster, &expired_reference);
    expired_opportunity
        .context
        .as_mut()
        .expect("exact source opportunity has typed lifecycle context")
        .expiry_at_ms = Some(now_ms.saturating_sub(1));
    let expired_order = policy_bound_passive_order(
        "pm-order-policy-expired",
        expired_cluster,
        now_ms,
        expired_profile,
        &expired_reference,
        &expired_opportunity,
    );

    let baseline_profile = "profile-baseline-no-policy";
    let baseline_cluster = "op1-3123456789abcdef0123456789abcdef";
    let mut baseline_order = serde_json::to_value(passive_revalidation_order(
        "pm-order-policy-baseline",
        baseline_cluster,
        now_ms,
    ))
    .expect("serialize passive baseline order");
    baseline_order["revalidation_snapshot"]["profile_id"] = serde_json::json!(baseline_profile);
    baseline_order["revalidation_snapshot"]["parameter_hash"] = serde_json::json!(baseline_profile);
    let baseline_order: TraderOrder =
        serde_json::from_value(baseline_order).expect("baseline order has no policy reference");
    {
        let mut settings = state.settings.lock().await;
        settings
            .orders
            .extend([missing_order, expired_order, baseline_order]);
    }
    {
        let mut decisions = state.latest_worker_decisions.lock().await;
        decisions.insert(
            (
                "BTC-USDT".into(),
                "live-momentum".into(),
                missing_profile.into(),
            ),
            reprofile_live_strategy_report(
                rev_sfp_terminal_report(now_ms, missing_cluster, "invalidated", "available", false),
                missing_profile,
            ),
        );
        decisions.insert(
            (
                "BTC-USDT".into(),
                "live-momentum".into(),
                expired_profile.into(),
            ),
            reprofile_live_strategy_report(expired_report, expired_profile),
        );
        decisions.insert(
            (
                "BTC-USDT".into(),
                "live-momentum".into(),
                baseline_profile.into(),
            ),
            reprofile_live_strategy_report(
                rev_sfp_terminal_report(
                    now_ms,
                    baseline_cluster,
                    "invalidated",
                    "available",
                    false,
                ),
                baseline_profile,
            ),
        );
    }
    revalidate_resting_signal_orders(&state)
        .await
        .expect("an exact current policy/source binding keeps the real PM order active");
    let active_after_exact_binding =
        crate::service_rpc::position_get_at(&first_endpoint, "/positions/orders")
            .await
            .expect("read real PM active orders after exact policy binding");
    let active_after_exact_binding = active_after_exact_binding["orders"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|order| order["id"].as_str())
        .collect::<std::collections::HashSet<_>>();
    assert!(active_after_exact_binding.contains("pm-order-policy-bound"));
    assert!(active_after_exact_binding.contains("pm-order-policy-baseline"));
    assert!(!active_after_exact_binding.contains("pm-order-policy-expired"));
    assert!(!active_after_exact_binding.contains("pm-order-policy-missing"));
    let mut revoked_reference = policy_reference.clone();
    revoked_reference.policy_version += 1;
    let (revoked_policy_report, _) = policy_bound_rev_sfp_report(
        now_ms,
        "op1-0123456789abcdef0123456789abcdef",
        &revoked_reference,
    );
    state
        .latest_worker_decisions
        .lock()
        .await
        .insert(decision_key.clone(), revoked_policy_report);
    revalidate_resting_signal_orders(&state)
        .await
        .expect("a changed exact policy revision cancels through real PM DELETE");

    let fresh_invalidation =
        rev_sfp_terminal_report(now_ms, "cluster-cancel", "invalidated", "available", true);
    let terminal = fresh_invalidation.signal.candle_reversals[0]
        .terminal_disposition
        .as_ref()
        .expect("typed terminal event is carried in the live strategy report");
    assert_eq!(terminal.detector_id, "REV-SFP");
    assert_eq!(
        terminal.reason,
        strategy::TerminalStructureReason::Invalidated
    );
    assert_eq!(terminal.opportunity_cluster_id, "cluster-cancel");
    assert_eq!(terminal.source_time_ms, now_ms - 2_000);
    assert_eq!(terminal.event_epoch, 7);
    assert_eq!(terminal.cursor, 41);
    state
        .latest_worker_decisions
        .lock()
        .await
        .insert(decision_key.clone(), fresh_invalidation.clone());
    revalidate_resting_signal_orders(&state)
        .await
        .expect("fresh exact-cluster event cancels through real PM DELETE");
    state.latest_worker_decisions.lock().await.insert(
        decision_key.clone(),
        rev_sfp_terminal_report(now_ms, "cluster-race", "invalidated", "available", true),
    );
    revalidate_resting_signal_orders(&state)
        .await
        .expect("real PM not-found after already committed fill is idempotent");
    state.latest_worker_decisions.lock().await.insert(
        decision_key,
        rev_sfp_terminal_report(now_ms, "cluster-expired", "expired", "available", true),
    );
    revalidate_resting_signal_orders(&state)
        .await
        .expect("fresh source-expired event cancels the exact passive order");

    let orders = crate::service_rpc::position_get_at(&first_endpoint, "/positions/orders")
        .await
        .expect("read production PM active-order ledger");
    let active_ids = orders["orders"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|order| order["id"].as_str())
        .collect::<std::collections::HashSet<_>>();
    assert!(!active_ids.contains("pm-order-cancel"));
    assert!(!active_ids.contains("pm-order-expired"));
    assert!(active_ids.contains("pm-order-stale"));
    assert!(active_ids.contains("pm-order-unavailable"));
    assert!(active_ids.contains("pm-order-no-terminal"));
    assert!(!active_ids.contains("pm-order-race"));
    assert!(!active_ids.contains("pm-order-policy-bound"));
    assert!(!active_ids.contains("pm-order-policy-missing"));
    assert!(!active_ids.contains("pm-order-policy-expired"));
    assert!(
        active_ids.contains("pm-order-policy-baseline"),
        "a passive baseline order without policy binding retains the existing no-policy behavior"
    );
    let history =
        crate::service_rpc::position_get_at(&first_endpoint, "/positions/orders/history?limit=20")
            .await
            .expect("read production PM cancellation history");
    let execution_paths = history["execution_paths"].as_array().unwrap();
    for id in [
        "pm-order-cancel",
        "pm-order-expired",
        "pm-order-policy-bound",
        "pm-order-policy-missing",
        "pm-order-policy-expired",
    ] {
        let terminal = execution_paths
            .iter()
            .find(|path| path["order"]["id"] == id && path["terminal_reason"] == "cancelled")
            .unwrap_or_else(|| panic!("real PM ledger must retain cancelled residual for {id}"));
        if id == "pm-order-cancel" {
            assert_eq!(terminal["order"]["remaining_quantity"], 0.75);
            assert!(
                terminal["order"]["market_path"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(
            terminal["order"]["market_path"]
                .as_array()
                .unwrap()
                .is_empty(),
            "structural invalidation must not synthesize a quote touch"
        );
    }
    {
        let settings = state.settings.lock().await;
        for id in ["pm-order-cancel", "pm-order-race", "pm-order-expired"] {
            let order = settings
                .orders
                .iter()
                .find(|order| order.execution_order_id.as_deref() == Some(id))
                .unwrap();
            assert!(order.failure_reason.as_deref().is_some_and(|reason| {
                reason.starts_with("revalidation_cancel_requested: REV-SFP source cluster")
            }));
        }
        let policy_order = settings
            .orders
            .iter()
            .find(|order| order.execution_order_id.as_deref() == Some("pm-order-policy-bound"))
            .unwrap();
        assert!(
            policy_order
                .failure_reason
                .as_deref()
                .is_some_and(|reason| {
                    reason.starts_with(
                        "revalidation_cancel_requested: fresh worker report changed the bound structure policy reference"
                    )
                })
        );
        for (id, expected_reason) in [
            (
                "pm-order-policy-missing",
                "revalidation_cancel_requested: fresh worker report omitted structure policy binding",
            ),
            (
                "pm-order-policy-expired",
                "revalidation_cancel_requested: persisted structure policy opportunity is expired",
            ),
        ] {
            let order = settings
                .orders
                .iter()
                .find(|order| order.execution_order_id.as_deref() == Some(id))
                .unwrap();
            assert!(
                order
                    .failure_reason
                    .as_deref()
                    .is_some_and(|reason| reason.starts_with(expected_reason))
            );
        }
        let baseline_order = settings
            .orders
            .iter()
            .find(|order| order.execution_order_id.as_deref() == Some("pm-order-policy-baseline"))
            .unwrap();
        assert!(baseline_order.failure_reason.is_none());
    }

    wait_for_pm_ledger_order_count(&pm_db_path, 5).await;
    pm_server.abort();
    tokio::time::sleep(Duration::from_millis(20)).await;
    unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &second_endpoint) };
    crate::service_rpc::clear_rpc_client_pool_for_tests();
    let restarted_pm = position_management::positions::start_test_rsocket_service(
        pm_db_path,
        second_address.to_string(),
    )
    .await
    .expect("PM restart restores the same isolated durable ledger");
    wait_for_real_pm_service(&second_endpoint).await;
    let restarted_orders =
        crate::service_rpc::position_get_at(&second_endpoint, "/positions/orders")
            .await
            .expect("read restarted PM active-order ledger");
    assert!(
        restarted_orders["orders"]
            .as_array()
            .unwrap()
            .iter()
            .all(|order| order["id"] != "pm-order-cancel"
                && order["id"] != "pm-order-race"
                && order["id"] != "pm-order-policy-bound"
                && order["id"] != "pm-order-policy-missing"
                && order["id"] != "pm-order-policy-expired")
    );
    assert!(
        restarted_orders["orders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|order| { order["id"] == "pm-order-policy-baseline" })
    );
    let restarted_history =
        crate::service_rpc::position_get_at(&second_endpoint, "/positions/orders/history?limit=30")
            .await
            .expect("read durable cancellation history after PM restart");
    let restarted_execution_paths = restarted_history["execution_paths"]
        .as_array()
        .expect("restarted PM exposes durable execution history");
    for id in [
        "pm-order-policy-bound",
        "pm-order-policy-missing",
        "pm-order-policy-expired",
    ] {
        assert!(
            restarted_execution_paths.iter().any(|path| {
                path["order"]["id"] == id && path["terminal_reason"] == "cancelled"
            })
        );
    }

    let mut restarted_state = strategy_cleanup_integration_tests::test_state(Settings::default());
    restarted_state.settings_path = settings_path.clone();
    restarted_state.benchmark_clock = Some(Arc::new(move || now_ms));
    let durable_settings = read_settings_database(&settings_path)
        .expect("AutoTrader restart settings read succeeds")
        .expect("AutoTrader cancellation intent persisted before restart");
    *restarted_state.settings.lock().await = durable_settings;
    reconcile_maker_fills(&second_endpoint, &restarted_state)
        .await
        .expect("restart reconciliation consumes authoritative PM fill rows");
    {
        let settings = restarted_state.settings.lock().await;
        for (id, expected_quantity) in [("pm-order-cancel", 0.25), ("pm-order-race", 0.40)] {
            let order = settings
                .orders
                .iter()
                .find(|order| order.execution_order_id.as_deref() == Some(id))
                .unwrap();
            assert!((order.filled_quantity - expected_quantity).abs() < 1e-12);
            assert_eq!(order.status, "partially_filled_closed");
            assert_eq!(order.processed_fill_trade_ids.len(), 1);
        }
        for id in [
            "pm-order-stale",
            "pm-order-unavailable",
            "pm-order-no-terminal",
            "pm-order-stale-terminal",
        ] {
            let order = settings
                .orders
                .iter()
                .find(|order| order.execution_order_id.as_deref() == Some(id))
                .unwrap();
            assert!(order.failure_reason.is_none());
            assert_eq!(order.filled_quantity, 0.0);
        }
        for id in [
            "pm-order-policy-bound",
            "pm-order-policy-missing",
            "pm-order-policy-expired",
        ] {
            let order = settings
                .orders
                .iter()
                .find(|order| order.execution_order_id.as_deref() == Some(id))
                .unwrap();
            assert!(
                order
                    .failure_reason
                    .as_deref()
                    .is_some_and(|reason| { reason.starts_with("revalidation_cancel_requested:") })
            );
        }
        let baseline_order = settings
            .orders
            .iter()
            .find(|order| order.execution_order_id.as_deref() == Some("pm-order-policy-baseline"))
            .unwrap();
        assert!(baseline_order.failure_reason.is_none());
    }
    restarted_pm.abort();
    crate::service_rpc::clear_rpc_client_pool_for_tests();
}
#[tokio::test]
async fn scout_assignment_route_persists_fail_closed_revsfp_dispositions() {
    // This bounded route test exercises source identity, stale/mismatched
    // rejection, explicit abstention feedback and durable retry behavior. It
    // intentionally makes no claim about paired fills or policy qualification.
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();
    let mut state = benchmark_precomputed_ingress_state("scout-assignment-route");
    state.settings_path = unique_path("scout-assignment-route");
    state.dated_carry_path = unique_path("scout-assignment-route-carry");
    state.settings.lock().await.learning_enabled = true;
    let state_path = state.settings_path.clone();
    let app = scout_assignment_router_for_test(state.clone());

    let now_ms = current_time_ms();
    let mut dashboard = versioned_lifecycle_dashboard(701_001, "scout-assignment-route");
    let mut signal = dashboard.best.remove(0);
    signal.timestamp = now_ms.saturating_sub(1_000);
    let parameters = BTreeMap::from([
        ("lookback_bars".to_owned(), 20.0),
        ("penetration_atr_max".to_owned(), 0.25),
    ]);
    let parameters_sha256 = strategy::StructureAttribution::parameters_sha256_for(&parameters)
        .strip_prefix("sha256:")
        .expect("projection stores the digest without the schema prefix")
        .to_owned();
    signal.candle_reversals = serde_json::from_value(serde_json::json!([{
        "detector_id":"REV-SFP:v1",
        "result":"match",
        "direction":signal.direction,
        "timeframe_ms":60000,
        "availability":"available",
        "market_stream_status":"continuous",
        "volume_status":"complete",
        "gap_count":0,
        "rejected_out_of_order":0,
        "restart_generation":0,
        "observed_at_ms":now_ms.saturating_sub(1_000),
        "level":100.0,
        "sweep_extreme":99.0,
        "target_level":105.0,
        "atr_at_sweep":2.0,
        "penetration_atr":0.2,
        "occurred_at_ms":now_ms.saturating_sub(2000),
        "detected_at_ms":now_ms.saturating_sub(1500),
        "confirmed_at_ms":now_ms.saturating_sub(1000),
        "expiry_at_ms":now_ms.saturating_add(30_000),
        "confirmation_bars":1,
        "opportunity_cluster_id":"op1-0123456789abcdef0123456789abcdef",
        "catalogue_id":"REV-SFP",
        "opportunity_identity_version":1,
        "detector_version":"REV-SFP:v1",
        "variant_id":"default",
        "parameters_sha256":parameters_sha256,
        "parameters":parameters
    }]))
    .expect("deterministic source projection deserializes to the production signal contract");
    let attribution = signal.candle_reversals[0]
        .source_attribution(signal.market_regime.as_deref(), None)
        .expect("complete source projection yields typed REV-SFP attribution");
    assert!(attribution.is_valid());
    assert!(attribution.has_verified_parameters());
    let decision = signal
        .strategy_decision
        .as_mut()
        .expect("versioned fixture carries a source-issued decision");
    decision["learning_profile_version"] = serde_json::json!(1);
    let profile_id = decision["learning_profile_id"]
        .as_str()
        .expect("fixture profile identity")
        .to_owned();
    let source_event_id = decision["live_worker_event_id"]
        .as_str()
        .expect("fixture source event identity")
        .to_owned();
    let paired_policy = strategy::StructurePolicyAction {
        schema_version: 1,
        entry_timing: "confirmation_close".into(),
        entry_buffer_atr: None,
        stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
        stop_buffer_atr: 0.1,
        target_anchor: "confirmed_opposing_swing".into(),
        trailing_activation_percent: None,
        trailing_distance_percent: None,
        pattern_boundary: None,
    };
    let paired_action_sha256 = paired_policy.sha256();
    let assignment = |request_id: &str, arm_id: &str, arm_role: &str| {
        let (action, paired_action_sha256, arm_notional_cap_usd, arm_stop_risk_cap_usd) =
            if arm_role == "baseline" {
                (
                    serde_json::json!({"kind":"baseline"}),
                    paired_action_sha256.clone(),
                    50.0,
                    1.0,
                )
            } else {
                (
                    serde_json::json!({
                        "kind":"abstention",
                        "reason":"bounded deterministic no-order fixture"
                    }),
                    paired_action_sha256.clone(),
                    0.0,
                    0.0,
                )
            };
        let mut value = serde_json::json!({
            "schemaVersion":1,
            "requestId":request_id,
            "sourceInsightEventId":source_event_id,
            "opportunityClusterId":"op1-0123456789abcdef0123456789abcdef",
            "familyId":"pending",
            "comparisonId":"pending",
            "pairedActionSha256":paired_action_sha256,
            "armId":arm_id,
            "armRole":arm_role,
            "profileId":profile_id,
            "profileVersion":1,
            "decisionTimeMs":now_ms.saturating_sub(500),
            "expiresAtMs":now_ms.saturating_add(10_000),
            "pairNotionalBudgetUsd":100.0,
            "pairStopRiskBudgetUsd":2.0,
            "armNotionalCapUsd":arm_notional_cap_usd,
            "armStopRiskCapUsd":arm_stop_risk_cap_usd,
            "symbol":signal.symbol,
            "strategy":signal.strategy,
            "direction":signal.direction,
            "sourceSignal":signal,
            "attribution":attribution,
            "action":action
        });
        let typed = serde_json::from_value::<ScoutExecutionAssignment>(value.clone())
            .expect("assignment fixture matches the production contract");
        let family_id = scout_assignment_family_id(&typed)
            .expect("source opportunity has a canonical family identity");
        let comparison_id =
            scout_assignment_comparison_id(&family_id, typed.paired_action_sha256.as_str())
                .expect("paired action digest has a canonical comparison identity");
        value["familyId"] = serde_json::json!(family_id);
        value["comparisonId"] = serde_json::json!(comparison_id);
        value
    };
    let mut stale = assignment("stale-request", "stale-arm", "baseline");
    stale["expiresAtMs"] = serde_json::json!(now_ms.saturating_sub(1));
    let mismatched = assignment("mismatch-request", "mismatch-arm", "baseline");
    let mut mismatched = mismatched;
    mismatched["sourceInsightEventId"] =
        serde_json::json!("insights-event:v1:sha256:source-event-mismatch");
    let mismatched_typed = serde_json::from_value::<ScoutExecutionAssignment>(mismatched.clone())
        .expect("source mismatch remains a structurally valid assignment");
    let mismatched_family = scout_assignment_family_id(&mismatched_typed).unwrap();
    let mismatched_comparison =
        scout_assignment_comparison_id(&mismatched_family, &mismatched_typed.paired_action_sha256)
            .unwrap();
    mismatched["familyId"] = serde_json::json!(mismatched_family);
    mismatched["comparisonId"] = serde_json::json!(mismatched_comparison);
    let abstention = assignment("abstention-request", "abstention-arm", "abstention");

    async fn post_assignment(
        app: &axum::Router,
        assignment: &serde_json::Value,
    ) -> (axum::http::StatusCode, serde_json::Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/internal/scout-execution-assignment")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::to_vec(assignment).expect("assignment JSON encodes"),
                    ))
                    .expect("assignment HTTP request builds"),
            )
            .await
            .expect("local AutoTrader assignment router responds");
        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("assignment receipt body reads")
            .to_bytes();
        (
            status,
            serde_json::from_slice(&body).expect("assignment route returns its receipt DTO"),
        )
    }

    let (stale_status, stale_receipt) = post_assignment(&app, &stale).await;
    assert_eq!(stale_status, axum::http::StatusCode::OK);
    assert_eq!(stale_receipt["disposition"], "no_order");
    assert!(stale_receipt["reason"].as_str().is_some());

    let (mismatch_status, mismatch_receipt) = post_assignment(&app, &mismatched).await;
    assert_eq!(mismatch_status, axum::http::StatusCode::OK);
    assert_eq!(mismatch_receipt["disposition"], "no_order");
    assert!(mismatch_receipt["reason"].as_str().is_some());

    let (abstention_status, abstention_receipt) = post_assignment(&app, &abstention).await;
    assert_eq!(abstention_status, axum::http::StatusCode::OK);
    assert_eq!(abstention_receipt["disposition"], "no_order");
    assert_eq!(
        abstention_receipt["reason"],
        "bounded deterministic no-order fixture"
    );
    let (retry_status, retry_receipt) = post_assignment(&app, &abstention).await;
    assert_eq!(retry_status, axum::http::StatusCode::OK);
    assert_eq!(
        retry_receipt["assignment_hash"],
        abstention_receipt["assignment_hash"]
    );

    let persisted = read_settings_database(&state_path)
        .expect("AutoTrader assignment state remains readable")
        .expect("durable assignment receipt is persisted");
    assert!(
        persisted.orders.is_empty(),
        "rejected and abstaining assignments submit no orders"
    );
    assert_eq!(persisted.scout_execution_assignments.len(), 3);
    assert!(
        persisted
            .scout_execution_assignments
            .values()
            .all(|receipt| receipt.disposition == "no_order")
    );
    assert_eq!(
        persisted
            .execution_feedback_outbox
            .iter()
            .filter(|event| event.event_id == "scout-arm-no-order:v1:abstention-request")
            .count(),
        1,
        "abstention retry persists one exact Learning no-order feedback event"
    );
    assert!(persisted.learned_structure_policies.is_empty());

    let _ = std::fs::remove_file(&state_path);
    let database_path = settings_database_path(&state_path);
    let _ = std::fs::remove_file(&database_path);
    let _ = std::fs::remove_file(database_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(database_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&state.dated_carry_path);
}

#[tokio::test]
async fn profile_trailing_barrier_update_survives_lost_ack_and_keeps_initial_risk() {
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let endpoint = format!("ws://{address}");
    let responder = LifecycleResponder::default();
    let trade_id = "profile-trailing-trade-v1";
    let profile_id = "profile-trailing-live-momentum-v1";
    let barrier_id = "profile-trailing-barrier-v1";
    responder.barriers.lock().unwrap().insert(
        barrier_id.into(),
        serde_json::json!({
            "id":barrier_id,
            "created_at":100u64,
            "symbol":"BTC-USDT",
            "side":"sell",
            "order_kind":"stop-market",
            "execution_type":"market",
            "quantity":1.0,
            "remaining_quantity":1.0,
            "filled_quantity":0.0,
            "average_execution_price":null,
            "fee_paid":0.0,
            "trigger_price":99.60960960960962,
            "trigger_direction":"below",
            "source":"auto",
            "status":"armed",
            "parent_order_id":"auto-stop-BTC-USDT-100",
            "client_order_id":"auto-stop-BTC-USDT-100",
            "lifecycle": {
                "schema_version":1,
                "opportunity_id":"profile-trailing-opportunity-v1",
                "episode_id":"profile-trailing-episode-v1",
                "trade_id":trade_id,
                "profile_id":profile_id,
                "profile_hash":"profile-hash-v1",
                "profile_version":1,
                "execution_mode":"paper",
                "entry_policy":"strict",
                "source":"auto_trader_entry_reservation"
            },
            "trigger_adjustments":[]
        }),
    );
    let service = responder.clone();
    let server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
            .serve()
            .await
            .expect("profile barrier fixture RSocket must run");
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let _restore_endpoints = EndpointEnvironmentRestore {
        position: std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL"),
        learning: std::env::var_os("LEARNING_RSOCKET_URL"),
        paper_exchange: std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL"),
    };
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &endpoint);
    }

    let lifecycle = CanonicalLifecycleIdentity {
        schema_version: 1,
        opportunity_id: "profile-trailing-opportunity-v1".into(),
        episode_id: "profile-trailing-episode-v1".into(),
        trade_id: trade_id.into(),
        profile_id: Some(profile_id.into()),
        profile_hash: Some("profile-hash-v1".into()),
        profile_version: Some(1),
        execution_mode: "paper".into(),
        entry_policy: "strict".into(),
        structure_attribution: None,
        structure_policy_reference: None,
        source: "auto_trader_entry_reservation".into(),
    };
    let decision_mark_timestamp_ms = current_time_ms();
    let mut position = TraderPosition {
        quantity: 1.0,
        average_entry_price: 100.0,
        entry_fees: 0.01,
        initial_entry_notional: 100.0,
        entries: 1,
        entry_order_type: "Limit".into(),
        entry_decision_id: Some("profile-trailing-decision-v1".into()),
        trade_id: Some(trade_id.into()),
        lifecycle_identity: Some(lifecycle.clone()),
        strategy: Some("live-momentum".into()),
        strategy_decision: Some(serde_json::json!({
            "learning_profile_id":profile_id,
            "learning_profile_version":1,
            "strategy_parameters": {
                "stop_loss_percent":0.5,
                "take_profit_percent":0.8,
                "trailing_activation_percent":0.30,
                "trailing_distance_percent":0.10,
                "breakeven_activation_percent":0.25
            }
        })),
        stop_loss_percent: Some(0.5),
        take_profit_percent: Some(0.8),
        exit_parameter_provenance: Some(serde_json::json!({
            "profile_id":profile_id,
            "profile_version":1,
            "exit_policy_profile_id":profile_id,
            "exit_policy_profile_version":1,
            "trailing_protection": {"source":"validated_exit_policy", "activation_percent":0.30, "distance_percent":0.10},
            "breakeven_protection": {"source":"validated_exit_policy", "activation_percent":0.25}
        })),
        initial_risk_reference: Some(InitialRiskReference {
            schema_version: 1,
            quote_currency: Some("USDT".into()),
            stop_loss_percent: Some(0.5),
            quote_amount: Some(0.5),
            fill_ids: vec!["pm-fill:v1:entry:1".into()],
            status: "complete".into(),
        }),
        trailing_peak_return_percent: Some(0.40),
        entry_timestamp_ms: 100,
        last_mark_timestamp_ms: Some(decision_mark_timestamp_ms),
        last_mark_source_system: Some("paper_exchange.market_data_cache".into()),
        last_mark_source_epoch: Some("paper-epoch-1".into()),
        last_mark_source_cursor: Some(7),
        last_mark_source_record_id: Some("paper-book:v1:paper-epoch-1:BTC-USDT:7".into()),
        ..TraderPosition::default()
    };
    position.protective_stops.push(ProtectiveStop {
        barrier_id: barrier_id.into(),
        strategy: "live-momentum".into(),
        order_timestamp: 100,
        quantity: 1.0,
        processed_quantity: 0.0,
        processed_notional: 0.0,
        processed_fee: 0.0,
    });
    let mut settings = Settings::default();
    settings.strategies.push(Strategy::LiveMomentum);
    settings
        .positions
        .insert("BTC-USDT".into(), position.clone());
    settings.strategy_positions.insert(
        "BTC-USDT".into(),
        BTreeMap::from([("live-momentum".into(), position)]),
    );
    settings
        .canonical_lifecycle_links
        .insert("profile-trailing-decision-v1".into(), lifecycle);
    settings.orders.push(new_protective_stop_order(
        100,
        "BTC-USDT",
        "sell",
        "live-momentum".into(),
        Some("profile-trailing-decision-v1".into()),
        1.0,
        99.60960960960962,
        barrier_id.into(),
    ));
    let state = strategy_cleanup_integration_tests::test_state(settings);

    ensure_protective_stops(&state)
        .await
        .expect("entry-captured trailing policy tightens the protected barrier");
    let first_update = responder
        .requests
        .lock()
        .unwrap()
        .iter()
        .find(|request| request.method == "POST" && request.path.ends_with("/trigger"))
        .and_then(|request| request.body.clone())
        .expect("profile threshold reaches the Position Management trigger route");
    assert_eq!(first_update["profile_id"], profile_id);
    assert_eq!(first_update["profile_version"], 1);
    assert_eq!(first_update["policy_source"], "validated_exit_policy");
    assert_eq!(first_update["reason"], "trailing-stop");
    assert!((first_update["target_net_return_percent"].as_f64().unwrap() - 0.30).abs() < 1e-12);
    assert!(first_update["new_trigger_price"].as_f64().unwrap() > 99.60960960960962);

    {
        let mut settings = state.settings.lock().await;
        settings
            .strategy_positions
            .get_mut("BTC-USDT")
            .unwrap()
            .get_mut("live-momentum")
            .unwrap()
            .exit_parameter_provenance
            .as_mut()
            .unwrap()["protection_adjustments"] = serde_json::json!([]);
    }
    persist_settings_snapshot_durable(&state)
        .await
        .expect("lost acknowledgment fixture state is durable before recovery");
    ensure_protective_stops(&state)
        .await
        .expect("durable PM adjustment history recovers the local audit record");
    let request_count = responder
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/trigger"))
        .count();
    assert_eq!(
        request_count, 1,
        "recovery must not repeat the barrier update"
    );
    let recovered = state.settings.lock().await;
    let position = &recovered.strategy_positions["BTC-USDT"]["live-momentum"];
    let adjustments =
        position.exit_parameter_provenance.as_ref().unwrap()["protection_adjustments"]
            .as_array()
            .unwrap();
    assert_eq!(adjustments.len(), 1);
    assert_eq!(adjustments[0]["request_id"], first_update["request_id"]);
    assert_eq!(adjustments[0]["recovered_from_durable_pm_barrier"], true);
    assert_eq!(
        position
            .initial_risk_reference
            .as_ref()
            .unwrap()
            .quote_amount,
        Some(0.5)
    );
    drop(recovered);
    server.abort();
    crate::service_rpc::clear_rpc_client_pool_for_tests();
}

#[tokio::test]
async fn selected_entry_exit_outbox_and_sqlite_restart_keep_one_lifecycle() {
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let endpoint = format!("ws://{address}");
    let learning_db_path = unique_path("learning").with_extension("sqlite");
    let learning_router = learning::router(learning_db_path.clone()).unwrap();
    super::enable_learning_app_for_test(&learning_router, false, "automatic").await;
    let responder = LifecycleResponder {
        learning_router: Arc::new(StdMutex::new(learning_router)),
        ..LifecycleResponder::default()
    };
    let service = responder.clone();
    let server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
            .serve()
            .await
            .expect("local lifecycle RSocket service must run");
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    let previous_position_endpoint = std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL");
    let previous_learning_endpoint = std::env::var_os("LEARNING_RSOCKET_URL");
    let _restore_endpoints = EndpointEnvironmentRestore {
        position: previous_position_endpoint,
        learning: previous_learning_endpoint,
        paper_exchange: std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL"),
    };
    // SAFETY: see restore_env; no live service endpoint is contacted.
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &endpoint);
        std::env::set_var("LEARNING_RSOCKET_URL", &endpoint);
    }

    let fixture_index = 700_001;
    let replay_identity = versioned_lifecycle_dashboard(fixture_index, "source-700001")
        .best
        .into_iter()
        .next()
        .unwrap()
        .strategy_decision
        .unwrap();
    let exact_retry_identity = versioned_lifecycle_dashboard(fixture_index, "source-700001")
        .best
        .into_iter()
        .next()
        .unwrap()
        .strategy_decision
        .unwrap();
    let next_event_same_thesis = versioned_lifecycle_dashboard(fixture_index, "source-700002")
        .best
        .into_iter()
        .next()
        .unwrap()
        .strategy_decision
        .unwrap();
    assert_eq!(replay_identity, exact_retry_identity);
    assert_ne!(
        replay_identity["live_worker_event_id"],
        next_event_same_thesis["live_worker_event_id"]
    );
    assert_eq!(
        replay_identity["live_worker_episode_id"],
        next_event_same_thesis["live_worker_episode_id"]
    );

    let mut state = benchmark_precomputed_ingress_state("lifecycle");
    let mut dashboard = versioned_lifecycle_dashboard(fixture_index, "source-700001");
    // Bind fixture freshness to this state clock rather than the independent
    // wall-clock read in the dashboard builder.
    let fixture_now_ms = state.now_ms();
    dashboard.best[0].timestamp = fixture_now_ms;
    if let Some(market) = Arc::make_mut(&mut dashboard.markets).get_mut("BTC-USDT") {
        market["updated_at_ms"] = serde_json::json!(fixture_now_ms);
    }
    state.settings_path = unique_path("state");
    state.dated_carry_path = unique_path("dated-carry");
    // This lifecycle installs a local Learning responder and uses its
    // explicitly authorised exploratory path. Learning availability is not
    // itself an execution authorisation.
    state.settings.lock().await.learning_enabled = true;
    state.settings.lock().await.exploratory_execution_authorized = true;
    let epoch = paper_account_epoch::PaperAccountEpoch {
        epoch_id: "lifecycle-reset-epoch".into(),
        started_at_ms: 1,
        initial_balance_usd: 10_000.0,
        previous_epoch_id: Some("legacy".into()),
    };
    state
        .settings
        .lock()
        .await
        .start_new_paper_account_epoch(&epoch);
    // Reset leaves the new epoch paused; explicitly model the operator's
    // post-verification resume before exercising the new trade lifecycle.
    state.settings.lock().await.entries_paused = false;
    // persist_settings_snapshot writes SQLite directly at settings_path; the
    // .sqlite sibling is only used by the settings JSON-path resolver.
    let sqlite_path = state.settings_path.clone();
    let result = run_cycle_inner(&state, dashboard).await.unwrap();
    assert_eq!(
        result.status, "order_submitting",
        "selected signal should reserve and queue the production entry; actual status={} reason={:?}",
        result.status, result.reason,
    );

    let mut entry_order = None;
    for _ in 0..500 {
        entry_order = state
            .settings
            .lock()
            .await
            .orders
            .iter()
            .find(|order| order.purpose == "signal")
            .cloned();
        if entry_order
            .as_ref()
            .is_some_and(|order| order.status == "filled")
        {
            break;
        }
        if entry_order.as_ref().is_some_and(|order| {
            !matches!(
                order.status.as_str(),
                "submitting" | "resting" | "partially_filled"
            )
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let entry_order = entry_order.expect("production entry order should be recorded");
    assert_eq!(entry_order.status, "filled");
    let decision_id = entry_order
        .decision_id
        .clone()
        .expect("entry decision correlation key");
    let strategy_key = entry_order
        .strategy
        .clone()
        .unwrap_or_else(|| "unattributed".into());
    let (identity, position) = {
        let settings = state.settings.lock().await;
        (
            settings
                .canonical_lifecycle_links
                .get(&decision_id)
                .cloned()
                .expect("durable canonical reservation identity"),
            settings
                .strategy_positions
                .get(&entry_order.symbol)
                .and_then(|lots| lots.get(&strategy_key))
                .cloned()
                .expect("entry fill creates strategy position"),
        )
    };
    assert_eq!(
        identity.entry_policy, "exploratory",
        "fixture has no validated walk-forward evidence, so entry remains exploratory"
    );
    assert_eq!(
        position.trade_id.as_deref(),
        Some(decision_id.as_str()),
        "position retains the reservation lookup key used to recover canonical trade identity"
    );
    assert_eq!(position.lifecycle_identity.as_ref(), Some(&identity));
    assert_eq!(position.entry_fill_links.len(), 1);
    assert_eq!(position.entry_fill_links[0].symbol, entry_order.symbol);
    assert_eq!(
        position.entry_fill_links[0].client_order_id,
        identity.opportunity_id
    );
    assert_eq!(
        position.initial_risk_reference.as_ref().unwrap().status,
        "complete"
    );

    // Replaying a fresh production cycle for the same stable worker event must
    // stop at the durable exploratory reservation check, before the existing
    // position could mask a missing dedup check.
    let first_signal = versioned_lifecycle_dashboard(fixture_index, "source-700001")
        .best
        .into_iter()
        .next()
        .expect("benchmark dashboard contains the selected signal");
    let event_key = exploratory_event_key_for_signal(&first_signal)
        .expect("fixture signal has a stable exploratory event key");
    let order_count_before_replay = state.settings.lock().await.orders.len();
    // Keep the fixture focused on the source-event reservation check rather
    // than the unrelated hard position cap, then restore live state before
    // continuing through the real exit lifecycle below.
    let (saved_positions, saved_strategy_positions) = {
        let mut settings = state.settings.lock().await;
        (
            std::mem::take(&mut settings.positions),
            std::mem::take(&mut settings.strategy_positions),
        )
    };
    let duplicate = run_cycle_inner(
        &state,
        versioned_lifecycle_dashboard(fixture_index, "source-700001"),
    )
    .await
    .unwrap();
    assert_eq!(duplicate.status, "skipped");
    assert_eq!(
        duplicate.reason.as_deref(),
        Some("Exploratory source event already reserved for this profile")
    );
    let next_event_same_thesis = run_cycle_inner(
        &state,
        versioned_lifecycle_dashboard(fixture_index, "source-700002"),
    )
    .await
    .unwrap();
    assert_eq!(next_event_same_thesis.status, "skipped");
    assert_eq!(
        next_event_same_thesis.reason.as_deref(),
        Some("Exploratory source event already reserved for this profile")
    );
    {
        let settings = state.settings.lock().await;
        assert_eq!(settings.orders.len(), order_count_before_replay);
        assert_eq!(settings.exploratory_event_reservations.len(), 1);
        assert!(
            settings
                .exploratory_event_reservations
                .contains_key(&event_key)
        );
    }
    {
        let mut settings = state.settings.lock().await;
        settings.positions = saved_positions;
        settings.strategy_positions = saved_strategy_positions;
    }

    // Restore the durable snapshot into a fresh state object and repeat the
    // exact event cycle. This verifies restart recovery through the production
    // cycle boundary, not only serde round-tripping of the reservation map.
    persist_settings_snapshot_durable(&state).await.unwrap();
    let mut restored_settings = read_settings_database(&sqlite_path)
        .unwrap()
        .expect("durable settings snapshot after reservation");
    assert_eq!(restored_settings.paper_account_epoch_id, epoch.epoch_id);
    assert_eq!(
        restored_settings.paper_account_epoch_started_at_ms,
        epoch.started_at_ms
    );
    // Clear position gates in this isolated restored fixture so its result
    // demonstrates the persisted event key, not the existing-position gate.
    restored_settings.positions.clear();
    restored_settings.strategy_positions.clear();
    let mut restored_state = benchmark_fixture_state(restored_settings, "lifecycle-replay", 1);
    restored_state.settings_path = sqlite_path.clone();
    restored_state.dated_carry_path = unique_path("lifecycle-replay-carry");
    let restored_order_count = restored_state.settings.lock().await.orders.len();
    let duplicate_after_restart = run_cycle_inner(
        &restored_state,
        versioned_lifecycle_dashboard(fixture_index, "source-700002"),
    )
    .await
    .unwrap();
    assert_eq!(duplicate_after_restart.status, "skipped");
    assert_eq!(
        duplicate_after_restart.reason.as_deref(),
        Some("Exploratory source event already reserved for this profile")
    );
    let settings_after_restart_replay = restored_state.settings.lock().await;
    assert_eq!(
        settings_after_restart_replay.orders.len(),
        restored_order_count
    );
    assert_eq!(
        settings_after_restart_replay
            .exploratory_event_reservations
            .len(),
        1
    );
    drop(settings_after_restart_replay);

    // Retry the exact production order-submission helper with the stable
    // client-order key. The local PM double accepts once and returns the first
    // response for duplicates, mirroring the external idempotency contract.
    let accepted_before_retry = responder
        .accepted_order_count
        .load(std::sync::atomic::Ordering::Relaxed);
    let retry = submit_configured_order(
        &entry_order.symbol,
        &entry_order.side,
        entry_order.quantity,
        entry_order.reserved_notional,
        entry_order.decision_bid.unwrap_or(100.0),
        entry_order.decision_ask.unwrap_or(100.02),
        AutoOrderType::PostOnlyLimit,
        ExecutionParameters::default(),
        identity.opportunity_id.clone(),
        false,
        Some(&identity),
        None,
        None,
    )
    .await
    .expect("stable duplicate submission should be acknowledged");
    assert_eq!(
        retry["filled_quantity"].as_f64(),
        Some(entry_order.quantity)
    );
    assert_eq!(
        responder
            .accepted_order_count
            .load(std::sync::atomic::Ordering::Relaxed),
        accepted_before_retry,
        "replaying the entry client-order ID must not create another accepted order"
    );

    let exit_timestamp = entry_order.timestamp.saturating_add(1);
    let exit_result = submit_position_exit_order(
        &state,
        entry_order.symbol.clone(),
        strategy_key.clone(),
        position.clone(),
        100.99,
        101.01,
        "fixture-close",
        0.01,
        1.0,
        2.0,
        exit_timestamp,
        serde_json::json!({"fixture": "deterministic"}),
    )
    .await
    .unwrap();
    assert!(exit_result.is_some());
    let position_requests = responder.requests.lock().unwrap().clone();
    let submitted_orders = position_requests
        .iter()
        .filter(|request| {
            request.method == "POST"
                && request.path == "/positions/orders"
                && request
                    .body
                    .as_ref()
                    .is_some_and(|body| body["order_type"] != "stop-market")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        submitted_orders.len(),
        3,
        "entry, retry, and exit reach the production submission API"
    );
    for request in &submitted_orders {
        let lifecycle = &request.body.as_ref().unwrap()["lifecycle"];
        assert_eq!(lifecycle["opportunity_id"], identity.opportunity_id);
        assert_eq!(lifecycle["episode_id"], identity.episode_id);
        assert_eq!(lifecycle["trade_id"], identity.trade_id);
        assert_eq!(lifecycle["entry_policy"], identity.entry_policy);
    }
    assert_eq!(
        submitted_orders[0].body.as_ref().unwrap()["client_order_id"],
        submitted_orders[1].body.as_ref().unwrap()["client_order_id"],
        "entry retries retain the same client-order key",
    );
    assert_eq!(
        submitted_orders[2].body.as_ref().unwrap()["reduce_only"],
        true
    );

    let trade_outcome = {
        let settings = state.settings.lock().await;
        assert!(settings.positions[&entry_order.symbol].quantity.abs() < 1e-12);
        let outcome = settings.feedback_outbox.iter().find(|event| matches!(
            event,
            FeedbackEvent::TradeOutcome { trade_id: Some(trade_id), .. } if trade_id == &identity.trade_id
        )).cloned().expect("closed trade should queue canonical Learning outcome");
        if let FeedbackEvent::TradeOutcome {
            schema_version,
            opportunity_id,
            episode_id,
            execution_mode,
            entry_policy,
            source,
            ..
        } = &outcome
        {
            assert_eq!(schema_version.as_ref(), Some(&identity.schema_version));
            assert_eq!(
                opportunity_id.as_deref(),
                Some(identity.opportunity_id.as_str())
            );
            assert_eq!(episode_id.as_deref(), Some(identity.episode_id.as_str()));
            assert_eq!(execution_mode.as_deref(), Some("paper"));
            assert_eq!(
                entry_policy.as_deref(),
                Some(identity.entry_policy.as_str())
            );
            assert_eq!(source.as_deref(), Some("auto_trader_entry_reservation"));
        }
        outcome
    };
    // The persisted restart boundary is covered on both services. This fixture
    // cannot inject a process crash after PM acknowledges a fill but before
    // AutoTrader applies/persists that response: the production helper owns the
    // await and mutation as one private call and has no fault-injection seam.
    persist_settings_snapshot_durable(&state).await.unwrap();

    // AutoTrader forwards the canonical event through the existing Learning
    // RSocket route API into Learning's real Axum router and temporary SQLite.
    let learning_payload = serde_json::to_value(&trade_outcome).unwrap();
    let learning_result = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Post,
        "/feedback",
        Some(learning_payload.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        learning_result.status, 200,
        "Learning rejected outcome: {}; payload={learning_payload}",
        learning_result.body,
    );
    let forwarded = responder
        .learning_routes
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap();
    assert_eq!(forwarded.path, "/feedback");
    assert_eq!(forwarded.payload["schema_version"], identity.schema_version);
    assert_eq!(forwarded.payload["trade_id"], identity.trade_id);
    assert_eq!(forwarded.payload["opportunity_id"], identity.opportunity_id);
    assert_eq!(forwarded.payload["episode_id"], identity.episode_id);
    assert_eq!(forwarded.payload["execution_mode"], identity.execution_mode);
    assert_eq!(forwarded.payload["entry_policy"], identity.entry_policy);
    assert_eq!(forwarded.payload["source"], identity.source);
    assert_json_close(
        &learning_payload,
        &forwarded.payload,
        "Learning feedback payload",
    );
    let event_id = match &trade_outcome {
        FeedbackEvent::TradeOutcome { event_id, .. } => event_id.clone(),
        _ => unreachable!("fixture outcome must be a TradeOutcome"),
    };
    let replay_path = format!("/strategy-replays/{event_id}");
    // Re-delivery of the same outbox event must be safe across the boundary:
    // Learning's durable replay job is keyed by the canonical event ID, so a
    // retry cannot create a second job or alter its provenance.
    let duplicate_learning_result = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Post,
        "/feedback",
        Some(learning_payload.clone()),
    )
    .await
    .unwrap();
    assert_eq!(duplicate_learning_result.status, 200);
    assert_eq!(
        responder.learning_routes.lock().unwrap().len(),
        2,
        "original feedback and idempotent outbox retry both reach Learning"
    );
    let learning_routes = responder.learning_routes.lock().unwrap();
    assert_eq!(
        learning_routes[0].payload, learning_routes[1].payload,
        "outbox retry must preserve the exact canonical Learning payload"
    );
    drop(learning_routes);
    let replay = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        &replay_path,
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay.status, 200);
    assert_eq!(replay.body["event_id"], event_id);
    assert_eq!(replay.body["trade_id"], identity.trade_id);
    assert_eq!(replay.body["opportunity_id"], identity.opportunity_id);
    assert_eq!(replay.body["episode_id"], identity.episode_id);

    let restarted = read_settings_database(&sqlite_path)
        .unwrap()
        .expect("SQLite snapshot after restart");
    assert_eq!(
        restarted.canonical_lifecycle_links.get(&decision_id),
        Some(&identity)
    );
    assert!(
        restarted.canonical_lifecycle_sequence > 0,
        "reservation sequence survives AutoTrader's durable restart boundary"
    );
    assert!(restarted.feedback_outbox.iter().any(|event| matches!(
        event,
        FeedbackEvent::TradeOutcome { trade_id: Some(trade_id), .. } if trade_id == &identity.trade_id
    )));

    // Reopen Learning from its temporary SQLite database and verify the
    // durable replay job retains the same canonical provenance.
    *responder
        .learning_router
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        learning::router(learning_db_path.clone()).unwrap();
    let replay_after_restart = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        &replay_path,
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay_after_restart.status, 200);
    assert_eq!(replay_after_restart.body["trade_id"], identity.trade_id);
    assert_eq!(
        replay_after_restart.body["opportunity_id"],
        identity.opportunity_id
    );
    assert_eq!(replay_after_restart.body["episode_id"], identity.episode_id);

    let mut legacy_value = serde_json::to_value(&restarted).unwrap();
    let legacy_object = legacy_value.as_object_mut().unwrap();
    legacy_object.remove("canonical_lifecycle_links");
    legacy_object.remove("canonical_lifecycle_sequence");
    legacy_object.remove("canonical_lifecycle_epoch");
    let legacy: Settings = serde_json::from_value(legacy_value).unwrap();
    assert!(
        legacy.canonical_lifecycle_links.is_empty(),
        "legacy records stay unattributed"
    );
    assert_eq!(legacy.canonical_lifecycle_sequence, 0);

    // Start each eligibility case from the same durable reservation ledger but
    // without open exposure. This keeps unrelated position/risk gates from
    // obscuring whether the event-level identity is scoped correctly.
    for (case_index, case) in ["new_event", "new_profile", "new_direction", "no_stable_id"]
        .into_iter()
        .enumerate()
    {
        let mut isolated_settings = restarted.clone();
        isolated_settings.orders.clear();
        isolated_settings.positions.clear();
        isolated_settings.strategy_positions.clear();
        isolated_settings.used_notional_today = 0.0;
        isolated_settings.daily_strategy_budgets.clear();
        isolated_settings.intraday_strategy_budgets.clear();
        isolated_settings.last_signal_at.clear();
        isolated_settings.last_signal_direction.clear();
        isolated_settings.last_signal_strength.clear();
        // This fixture measures event-reservation identity. Do not inherit an
        // unrelated temporary post-loss floor from the preceding lifecycle.
        isolated_settings.entry_floor_lift_until_ms.clear();
        let isolated_state = benchmark_fixture_state(
            isolated_settings,
            "exploratory-event-eligibility",
            case_index,
        );
        let mut dashboard = versioned_lifecycle_dashboard(fixture_index, "source-700001");
        let signal = &mut dashboard.best[0];
        let decision = signal.strategy_decision.as_mut().unwrap();
        match case {
            "new_event" => {
                decision["live_worker_event_id"] = serde_json::json!(
                    "strategy-insight:v1:insights-event:v1:sha256:different-worker-event"
                );
                decision["live_worker_episode_id"] = serde_json::json!(
                    "strategy-episode:v1:insights-event:v1:sha256:different-worker-event"
                );
            }
            "new_profile" => {
                decision["learning_profile_id"] = serde_json::json!("different-profile");
            }
            "new_direction" => {
                signal.direction = if signal.direction == "bullish" {
                    "bearish".to_owned()
                } else {
                    "bullish".to_owned()
                };
                signal.score = if signal.direction == "bearish" {
                    -signal.score.abs()
                } else {
                    signal.score.abs()
                };
                decision["live_worker_event_id"] = serde_json::json!(
                    "strategy-insight:v1:insights-event:v1:sha256:direction-reset"
                );
                decision["live_worker_episode_id"] = serde_json::json!(
                    "strategy-episode:v1:insights-event:v1:sha256:direction-reset"
                );
            }
            "no_stable_id" => {
                decision
                    .as_object_mut()
                    .unwrap()
                    .remove("live_worker_event_id");
                decision
                    .as_object_mut()
                    .unwrap()
                    .remove("live_worker_event_identity_version");
                decision
                    .as_object_mut()
                    .unwrap()
                    .remove("live_worker_episode_id");
            }
            _ => unreachable!("case list is exhaustive"),
        }
        let outcome = run_cycle_inner(&isolated_state, dashboard).await.unwrap();
        assert_eq!(
            outcome.status, "order_submitting",
            "{case} must remain eligible despite the prior event reservation: {:?}",
            outcome.reason
        );
        let mut submitted_order = None;
        for _ in 0..500 {
            submitted_order = isolated_state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .find(|order| order.purpose == "signal")
                .cloned();
            if submitted_order
                .as_ref()
                .is_some_and(|order| order.status != "submitting")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            submitted_order.as_ref().map(|order| order.status.as_str()),
            Some("filled"),
            "{case} production submission should complete"
        );
        let settings = isolated_state.settings.lock().await;
        assert_eq!(
            settings
                .orders
                .iter()
                .filter(|order| order.purpose == "signal")
                .count(),
            1,
            "{case} should reserve one entry order"
        );
        if case == "no_stable_id" {
            assert_eq!(
                settings.exploratory_event_reservations.len(),
                1,
                "signals without a stable source ID remain unkeyed/unknown"
            );
        } else {
            assert_eq!(
                settings.exploratory_event_reservations.len(),
                2,
                "{case} adds one distinct durable reservation"
            );
        }
        drop(settings);
        let _ = std::fs::remove_file(&isolated_state.settings_path);
        let _ = std::fs::remove_file(isolated_state.settings_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(isolated_state.settings_path.with_extension("sqlite-shm"));
        let _ = std::fs::remove_file(&isolated_state.dated_carry_path);
    }

    let _ = std::fs::remove_file(&state.settings_path);
    let _ = std::fs::remove_file(&sqlite_path);
    let _ = std::fs::remove_file(sqlite_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(sqlite_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&state.dated_carry_path);
    let _ = std::fs::remove_file(&learning_db_path);
    let _ = std::fs::remove_file(learning_db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(learning_db_path.with_extension("sqlite-shm"));
    server.abort();
}

fn triangle_entry_lifecycle_case(now_ms: u64, direction: &str) -> (Signal, Settings) {
    classical_entry_lifecycle_case(
        now_ms,
        direction,
        "CLASS-ASCENDING-TRIANGLE",
        "BTC-USDT",
        "profile-btc-v4",
    )
}

fn classical_entry_lifecycle_case(
    now_ms: u64,
    direction: &str,
    catalogue_id: &str,
    symbol: &str,
    profile_id: &str,
) -> (Signal, Settings) {
    let detector_id = format!("{catalogue_id}:v1");
    let parameters = if catalogue_id.ends_with("WEDGE") {
        BTreeMap::from([
            ("confirmed_pivots".to_owned(), 4.0),
            ("wedge_shape".to_owned(), 1.0),
            ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
            ("minimum_initial_width_atr".to_owned(), 0.5),
            ("maximum_initial_width_atr".to_owned(), 8.0),
            ("minimum_width_reduction_fraction".to_owned(), 0.10),
            ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
            ("expiry_bars_after_breakout".to_owned(), 10.0),
            ("pivot_left".to_owned(), 2.0),
            ("pivot_right".to_owned(), 2.0),
        ])
    } else {
        BTreeMap::from([
            ("confirmed_shared_high_low_trendlines".to_owned(), 1.0),
            ("confirmed_pivots".to_owned(), 4.0),
            ("triangle_shape".to_owned(), 1.0),
            ("maximum_flat_boundary_slope_atr".to_owned(), 0.25),
            ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
            ("minimum_initial_width_atr".to_owned(), 0.5),
            ("maximum_initial_width_atr".to_owned(), 8.0),
            ("minimum_width_reduction_fraction".to_owned(), 0.10),
            ("strict_closed_bar_breakout".to_owned(), 1.0),
            ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
            ("expiry_bars_after_breakout".to_owned(), 10.0),
            ("pivot_left".to_owned(), 2.0),
            ("pivot_right".to_owned(), 2.0),
        ])
    };
    let parameters_sha256 = strategy::StructureAttribution::parameters_sha256_for(&parameters)
        .strip_prefix("sha256:")
        .expect("canonical SHA-256 prefix")
        .to_owned();
    let base = now_ms - 500;
    let bullish = direction == "bullish";
    let geometry = strategy::StructurePatternGeometry {
        detector_id: detector_id.clone(),
        harmonic_geometry: None,
        observed_at_ms: Some(now_ms),
        pivots: Some(if !bullish && catalogue_id.ends_with("WEDGE") {
            vec![
                (base + 100, 100.5),
                (base + 200, 98.0),
                (base + 300, 101.4),
                (base + 400, 99.5),
            ]
        } else if !bullish {
            vec![
                (base + 100, 101.4),
                (base + 200, 98.0),
                (base + 300, 101.4),
                (base + 400, 99.0),
            ]
        } else if catalogue_id.ends_with("WEDGE") {
            vec![
                (base + 100, 110.0),
                (base + 200, 95.0),
                (base + 300, 112.0),
                (base + 400, 99.0),
            ]
        } else {
            vec![
                (base + 100, 110.0),
                (base + 200, 90.0),
                (base + 300, 112.0),
                (base + 400, 95.0),
            ]
        }),
        pivot_detection_at_ms: Some(vec![base + 110, base + 210, base + 310, base + 410]),
        pivot_confirmation_at_ms: Some(vec![base + 150, base + 250, base + 350, base + 450]),
        invalidation_anchor_index: Some(if bullish { 3 } else { 2 }),
        invalidation_level: Some(if bullish { 99.0 } else { 101.4 }),
        target_level: Some(if bullish { 102.0 } else { 98.0 }),
        occurred_at_ms: Some(base + 100),
        detected_at_ms: Some(base + 410),
        confirmed_at_ms: Some(base + 460),
        invalidated_at_ms: None,
        expired_at_ms: None,
        expiry_at_ms: Some(base + 1_000),
    };
    let projection = strategy::StructureReversalProjection {
        detector_id: detector_id.clone(),
        result: "match".into(),
        direction: Some(direction.into()),
        timeframe_ms: 60_000,
        availability: "available".into(),
        market_stream_status: "continuous".into(),
        level: geometry.invalidation_level,
        target_level: geometry.target_level,
        occurred_at_ms: geometry.occurred_at_ms,
        detected_at_ms: geometry.detected_at_ms,
        confirmed_at_ms: geometry.confirmed_at_ms,
        expiry_at_ms: geometry.expiry_at_ms,
        pattern_geometry: Some(geometry),
        opportunity_cluster_id: Some(
            if catalogue_id.ends_with("WEDGE") {
                "op1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            } else if bullish {
                "op1-0123456789abcdef0123456789abcdef"
            } else {
                "op1-fedcba9876543210fedcba9876543210"
            }
            .into(),
        ),
        catalogue_id: Some(catalogue_id.into()),
        opportunity_identity_version: Some(1),
        detector_version: Some(detector_id.clone()),
        variant_id: Some("default".into()),
        parameters_sha256: Some(parameters_sha256),
        parameters: Some(parameters),
        ..Default::default()
    };
    let source = projection
        .source_attribution(Some("trend"), Some(60))
        .expect("source projection produces exact classical-pattern attribution");
    assert!(source.is_valid());
    let mut signal = Signal {
        symbol: symbol.into(),
        strategy: Some("live-momentum".into()),
        direction: direction.into(),
        market_regime: Some("trend".into()),
        timestamp: base + 460,
        strength: 0.8,
        score: if bullish { 0.8 } else { -0.8 },
        strategy_candidate: true,
        candle_reversals: vec![projection],
        ..Signal::default()
    };
    let mut envelope = learning::test_support::test_only_structure_policy_mechanism_fixture(
        now_ms, profile_id, 4, "trend",
    )
    .qualification;
    envelope.qualification.direction = direction.into();
    envelope.qualification.symbol = symbol.into();
    envelope.qualification.action = strategy::StructurePolicyAction {
        schema_version: 1,
        entry_timing: "confirmation_close".into(),
        entry_buffer_atr: None,
        stop_anchor: "pattern_invalidation".into(),
        stop_buffer_atr: 0.0,
        target_anchor: "pattern_target".into(),
        trailing_activation_percent: None,
        trailing_distance_percent: None,
        pattern_boundary: Some(strategy::core::feedback::StructurePatternBoundarySelector {
            pattern_id: catalogue_id.into(),
            stop_anchor: "pattern_invalidation".into(),
            target_anchor: "pattern_target".into(),
        }),
    };
    envelope.qualification.identity = strategy::StructurePolicyIdentity {
        schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
        catalogue_id: source.catalogue_id.clone(),
        detector_id: source.detector_id.clone(),
        detector_version: source.detector_version.clone(),
        variant_id: source.variant_id.clone(),
        parameters_sha256: source.parameters_sha256.clone(),
        parameters: source.parameters.clone(),
        context: source
            .context
            .as_ref()
            .map(|context| context.policy_scope()),
    };
    envelope.qualification.attribution = source.clone();
    envelope.qualification.timeframe = "60000ms".into();
    envelope.qualification.horizon_seconds = 60;
    let fixture = learning::test_support::test_only_publish_structure_policy_mechanism(envelope)
        .expect("isolated lifecycle policy mechanism is internally consistent");
    let reference = strategy::StructurePolicyReference {
        policy_id: fixture.policy.policy_id.clone(),
        policy_version: fixture.policy.policy_version,
        policy_hash: fixture.policy.policy_hash.clone(),
        profile_id: fixture.policy.profile_id.clone(),
        profile_version: fixture.policy.profile_version,
    };
    signal.strategy_decision = Some(serde_json::json!({
        "learning_profile_id":profile_id,
        "learning_profile_version":4,
        "source_insight_event_id":format!("insights-event:{catalogue_id}-{direction}"),
        "structure_attribution":source,
        "structure_policy_reference":reference,
        "strategy_parameters":{
            "scout_minimum_walk_forward_samples":3.0,
            "scout_maximum_evidence_age_seconds":604800.0
        }
    }));
    assert_eq!(
        signal.strategy_decision.as_ref().unwrap()["strategy_parameters"]["scout_minimum_walk_forward_samples"],
        3.0,
        "every classical triangle/wedge lifecycle fixture carries the bounded Scout sample floor"
    );
    assert_eq!(
        signal.strategy_decision.as_ref().unwrap()["strategy_parameters"]["scout_maximum_evidence_age_seconds"],
        604800.0,
        "every classical triangle/wedge lifecycle fixture carries the bounded Scout evidence-age limit"
    );
    assert_eq!(
        super::signal_strategy_parameters(&signal),
        BTreeMap::from([
            ("scout_maximum_evidence_age_seconds".to_owned(), 604_800.0),
            ("scout_minimum_walk_forward_samples".to_owned(), 3.0),
        ]),
        "production AutoTrader parameter extraction must retain bounded Scout limits"
    );
    let mut settings = Settings::default();
    settings.strategies = vec![Strategy::LiveMomentum];
    settings.test_only_structure_policy_token = Some(fixture.capability_token.clone());
    settings.learned_structure_policies = super::apply_test_only_structure_policies(
        vec![fixture.policy],
        now_ms,
        &fixture.capability_token,
    );
    // The exact source stop is within 1.4%; keep the fixture's ordinary
    // baseline at the valid 1.5% ceiling so this exercises non-widening policy
    // application while the wider-stop reserve path remains fail-closed.
    settings.stop_loss_percent = 1.5;
    (signal, settings)
}

#[test]
fn triangle_and_wedge_entry_plan_stop_target_reach_real_pm_ledger_and_survive_restart() {
    std::thread::Builder::new()
        .name("triangle-wedge-real-pm-entry-lifecycle".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("triangle lifecycle Tokio runtime builds")
                .block_on(
                    triangle_and_wedge_entry_plan_stop_target_reach_real_pm_ledger_and_survive_restart_inner(
                    ),
                )
        })
        .expect("triangle lifecycle test thread spawns")
        .join()
        .expect("triangle lifecycle test thread completes");
}

async fn triangle_and_wedge_entry_plan_stop_target_reach_real_pm_ledger_and_survive_restart_inner()
{
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();

    let exchange_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let exchange_address = exchange_listener.local_addr().unwrap();
    let exchange_endpoint = format!("ws://{exchange_address}");
    let first_pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first_pm_address = first_pm_listener.local_addr().unwrap();
    let first_pm_endpoint = format!("ws://{first_pm_address}");
    let second_pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_pm_address = second_pm_listener.local_addr().unwrap();
    let second_pm_endpoint = format!("ws://{second_pm_address}");
    drop((exchange_listener, first_pm_listener, second_pm_listener));

    let pm_db_path = unique_path("triangle-real-pm-ledger").with_extension("sqlite");
    let mut cleanup = LifecycleArtifactCleanup(Vec::new());
    cleanup.add(pm_db_path.clone());
    let _restore_endpoints = EndpointEnvironmentRestore {
        position: std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL"),
        learning: std::env::var_os("LEARNING_RSOCKET_URL"),
        paper_exchange: std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL"),
    };
    let exchange_responder = LifecycleResponder::default();
    let responder = exchange_responder.clone();
    let exchange_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(exchange_address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(responder.clone()))))
            .serve()
            .await
            .expect("isolated deterministic fill responder serves RSocket requests");
    });
    let _exchange_abort = AbortOnDrop(exchange_server.abort_handle());
    // SAFETY: the endpoint lock is held and every environment value is restored.
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &first_pm_endpoint);
        std::env::set_var("PAPER_EXCHANGE_RSOCKET_URL", &exchange_endpoint);
    }
    position_management::positions::set_test_usd_rates(BTreeMap::from([
        ("USD".to_owned(), 1.0),
        ("USDT".to_owned(), 1.0),
    ]));
    let (first_pm, first_barrier_worker, first_market_mark_pollers) =
        position_management::positions::start_test_rsocket_service_with_writer_barrier_worker_and_market_mark_pollers(
        pm_db_path.clone(),
        first_pm_address.to_string(),
        &["BTC-USDT", "ETH-USDT", "SOL-USDT"],
    )
    .await
    .expect("real PM opens a durable SQLite ledger and verifies every fixture-symbol market mark");
    let _first_pm_abort = AbortOnDrop(first_pm.abort_handle());
    let _first_barrier_abort = AbortOnDrop(first_barrier_worker.abort_handle());
    let _first_market_mark_aborts = first_market_mark_pollers
        .into_iter()
        .map(|worker| AbortOnDrop(worker.abort_handle()))
        .collect::<Vec<_>>();
    tokio::time::sleep(Duration::from_millis(20)).await;

    let now_ms = current_time_ms();
    let (signal, settings) = triangle_entry_lifecycle_case(now_ms, "bullish");
    let state = benchmark_fixture_state(settings.clone(), "triangle-real-pm-lifecycle", 0);
    let market = benchmark_local_market(now_ms);
    let dashboard = Dashboard {
        best: vec![signal.clone()],
        markets: Arc::new(BTreeMap::new()),
        queued_at: None,
        queue_wait_ms: None,
    };
    let plan = prepare_signal_execution_plan(
        &state,
        settings.clone(),
        &signal,
        &dashboard,
        &market,
        100.0,
        99.99,
        100.01,
        now_ms,
        1.0,
        true,
        true,
        settings.stop_loss_percent,
        settings.take_profit_percent,
    )
    .await
    .expect("production planner creates a source-backed triangle entry plan");
    let application = &plan.exit_parameter_provenance["structure_policy_application"];
    assert_eq!(application["status"], "applied");
    assert_eq!(application["catalogue_id"], "CLASS-ASCENDING-TRIANGLE");
    assert_eq!(application["detector_id"], "CLASS-ASCENDING-TRIANGLE:v1");
    assert_eq!(application["decision_timestamp_ms"], signal.timestamp);
    assert_eq!(application["confirmed_at_ms"], signal.timestamp);
    let stop_price = application["selected_stop_price"]
        .as_f64()
        .expect("planner emits exact source invalidation price");
    let target_price = application["selected_target_price"]
        .as_f64()
        .expect("planner emits exact source target price");
    assert_eq!(stop_price, 99.0);
    assert_eq!(target_price, 102.0);
    let (bearish_signal, bearish_settings) = triangle_entry_lifecycle_case(now_ms, "bearish");
    let bearish_state =
        benchmark_fixture_state(bearish_settings.clone(), "triangle-real-pm-lifecycle", 1);
    let bearish_dashboard = Dashboard {
        best: vec![bearish_signal.clone()],
        markets: Arc::new(BTreeMap::new()),
        queued_at: None,
        queue_wait_ms: None,
    };
    let bearish_plan = prepare_signal_execution_plan(
        &bearish_state,
        bearish_settings.clone(),
        &bearish_signal,
        &bearish_dashboard,
        &market,
        100.0,
        99.99,
        100.01,
        now_ms,
        1.0,
        true,
        true,
        bearish_settings.stop_loss_percent,
        bearish_settings.take_profit_percent,
    )
    .await
    .expect("production planner creates the mirrored bearish triangle plan");
    assert_eq!(
        bearish_plan.exit_parameter_provenance["structure_policy_application"]["status"], "applied",
        "bearish triangle application: {:?}",
        bearish_plan.exit_parameter_provenance["structure_policy_application"]
    );
    assert_eq!(
        bearish_plan.exit_parameter_provenance["structure_policy_application"]["selected_stop_price"],
        101.4
    );
    assert_eq!(
        bearish_plan.exit_parameter_provenance["structure_policy_application"]["selected_target_price"],
        98.0
    );
    let source: strategy::StructureAttribution = serde_json::from_value(
        signal.strategy_decision.as_ref().unwrap()["structure_attribution"].clone(),
    )
    .expect("exact source attribution in signal");
    let reference: strategy::StructurePolicyReference = serde_json::from_value(
        signal.strategy_decision.as_ref().unwrap()["structure_policy_reference"].clone(),
    )
    .expect("exact policy reference in signal");
    assert_eq!(
        source.opportunity_cluster_id,
        "op1-0123456789abcdef0123456789abcdef"
    );
    assert_eq!(
        source.context.as_ref().unwrap().confirmed_at_ms,
        Some(signal.timestamp)
    );

    // The only fill in this lifecycle comes from the isolated deterministic
    // Paper Exchange responder; PM owns the real order/fill/barrier SQLite rows.
    let mut lifecycle_settings = Settings::default();
    let lifecycle = super::canonical_lifecycle_identity_for_reservation(
        &mut lifecycle_settings,
        "triangle-entry-decision",
        Some(reference.profile_id.clone()),
        None,
        Some(reference.profile_version),
        Some(source.clone()),
        Some(reference.clone()),
        false,
        None,
        None,
    )
    .expect("source-backed profile and opportunity receive a canonical lifecycle identity");
    let quantity = (plan.notional / 100.0).min(0.1);
    let entry = submit_configured_order(
        "BTC-USDT",
        "buy",
        quantity,
        quantity * 100.0,
        99.99,
        100.01,
        AutoOrderType::Market,
        ExecutionParameters::default(),
        "triangle-entry-pm-order".into(),
        false,
        Some(&lifecycle),
        None,
        None,
    )
    .await
    .expect("production PM order endpoint accepts the isolated market fill");
    assert_eq!(entry["filled_quantity"].as_f64(), Some(quantity));
    let entry_price = entry["average_execution_price"]
        .as_f64()
        .expect("PM returns its actual fixture execution price");
    assert!(entry_price.is_finite() && entry_price > stop_price && entry_price < target_price);

    for (client_order_id, trigger_price, trigger_direction) in [
        ("triangle-source-stop", stop_price, "below"),
        ("triangle-source-target", target_price, "above"),
    ] {
        let response = crate::service_rpc::position_request(
            "POST",
            "/positions/orders",
            Some(serde_json::json!({
                "symbol":"BTC-USDT",
                "side":"sell",
                "quantity":quantity,
                "order_type":"stop-market",
                "trigger_price":trigger_price,
                "trigger_direction":trigger_direction,
                "source":"auto",
                "client_order_id":client_order_id,
                "lifecycle":{
                    "schema_version":lifecycle.schema_version,
                    "opportunity_id":lifecycle.opportunity_id,
                    "episode_id":lifecycle.episode_id,
                    "trade_id":lifecycle.trade_id,
                    "profile_id":lifecycle.profile_id,
                    "profile_hash":lifecycle.profile_hash,
                    "profile_version":lifecycle.profile_version,
                    "execution_mode":lifecycle.execution_mode,
                    "entry_policy":lifecycle.entry_policy,
                    "source":lifecycle.source
                }
            })),
        )
        .await
        .expect("real PM service durably accepts the selected structural barrier");
        assert_eq!(
            response.status, 200,
            "PM barrier response: {:?}",
            response.body
        );
        assert_eq!(
            response.body["barrier_order"]["trigger_price"],
            trigger_price
        );
        assert_eq!(
            response.body["barrier_order"]["lifecycle"]["opportunity_id"],
            lifecycle.opportunity_id
        );
    }

    // Exercise the validated REV-123 point geometry through the same real PM
    // ledger/restart boundary. Its source stop (1.49% from the fixture entry)
    // is within the supported 1.5% ordinary baseline, so no unavailable gap
    // reserve is inferred or bypassed.
    let (mut rev123_signal, mut rev123_settings, _) =
        super::rev_sfp_entry_policy_consumer_tests::rev123_case(now_ms);
    rev123_signal.strategy_candidate = true;
    rev123_signal.strength = 0.8;
    rev123_signal.score = 0.8;
    let rev123_scout_limits = Strategy::LiveMomentum
        .parameter_specs()
        .into_iter()
        .filter(|spec| {
            matches!(
                spec.key,
                StrategyParameterKey::ScoutMinimumWalkForwardSamples
                    | StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds
            )
        })
        .map(|spec| (spec.key.as_str().to_owned(), spec.default))
        .collect::<BTreeMap<_, _>>();
    rev123_signal
        .strategy_decision
        .as_mut()
        .expect("test-only REV-123 policy carries strategy decision context")["strategy_parameters"] =
        serde_json::json!(rev123_scout_limits);
    rev123_settings.strategies = vec![Strategy::LiveMomentum];
    rev123_settings.stop_loss_percent = 1.5;
    let rev123_state =
        benchmark_fixture_state(rev123_settings.clone(), "rev123-real-pm-lifecycle", 3);
    let rev123_dashboard = Dashboard {
        best: vec![rev123_signal.clone()],
        markets: Arc::new(BTreeMap::new()),
        queued_at: None,
        queue_wait_ms: None,
    };
    let rev123_plan = prepare_signal_execution_plan(
        &rev123_state,
        rev123_settings.clone(),
        &rev123_signal,
        &rev123_dashboard,
        &market,
        100.49,
        100.47,
        100.49,
        now_ms,
        1.0,
        true,
        true,
        rev123_settings.stop_loss_percent,
        rev123_settings.take_profit_percent,
    )
    .await
    .expect("production planner applies exact confirmed REV-123 policy");
    let rev123_application = &rev123_plan.exit_parameter_provenance["structure_policy_application"];
    assert_eq!(
        rev123_application["status"], "applied",
        "REV-123 production-plan audit: {rev123_application}"
    );
    assert_eq!(rev123_application["catalogue_id"], "REV-123");
    assert_eq!(rev123_application["selected_stop_price"], 99.0);
    assert_eq!(rev123_application["selected_target_price"], 103.0);
    assert_eq!(
        rev123_application["decision_timestamp_ms"],
        rev123_signal.timestamp
    );
    let rev123_source: strategy::StructureAttribution = serde_json::from_value(
        rev123_signal.strategy_decision.as_ref().unwrap()["structure_attribution"].clone(),
    )
    .expect("exact source-issued REV-123 attribution");
    let rev123_reference: strategy::StructurePolicyReference = serde_json::from_value(
        rev123_signal.strategy_decision.as_ref().unwrap()["structure_policy_reference"].clone(),
    )
    .expect("exact validated REV-123 policy reference");
    let mut rev123_lifecycle_settings = Settings::default();
    let rev123_lifecycle = super::canonical_lifecycle_identity_for_reservation(
        &mut rev123_lifecycle_settings,
        "rev123-entry-decision",
        Some(rev123_reference.profile_id.clone()),
        None,
        Some(rev123_reference.profile_version),
        Some(rev123_source),
        Some(rev123_reference.clone()),
        false,
        None,
        None,
    )
    .expect("REV-123 source/profile receive canonical lifecycle identity");
    let rev123_quantity = (rev123_plan.notional / 100.49).min(0.1);
    let rev123_entry = submit_configured_order(
        "BTC-USDT",
        "buy",
        rev123_quantity,
        rev123_quantity * 100.49,
        100.47,
        100.49,
        AutoOrderType::Market,
        ExecutionParameters::default(),
        "rev123-entry-pm-order".into(),
        false,
        Some(&rev123_lifecycle),
        None,
        None,
    )
    .await
    .expect("real PM accepts the isolated REV-123 market fill");
    assert_eq!(
        rev123_entry["filled_quantity"].as_f64(),
        Some(rev123_quantity)
    );
    for (client_order_id, trigger_price, trigger_direction) in [
        ("rev123-source-stop", 99.0, "below"),
        ("rev123-source-target", 103.0, "above"),
    ] {
        let response = crate::service_rpc::position_request(
            "POST",
            "/positions/orders",
            Some(serde_json::json!({
                "symbol":"BTC-USDT",
                "side":"sell",
                "quantity":rev123_quantity,
                "order_type":"stop-market",
                "trigger_price":trigger_price,
                "trigger_direction":trigger_direction,
                "source":"auto",
                "client_order_id":client_order_id,
                "lifecycle":{
                    "schema_version":rev123_lifecycle.schema_version,
                    "opportunity_id":rev123_lifecycle.opportunity_id,
                    "episode_id":rev123_lifecycle.episode_id,
                    "trade_id":rev123_lifecycle.trade_id,
                    "profile_id":rev123_lifecycle.profile_id,
                    "profile_hash":rev123_lifecycle.profile_hash,
                    "profile_version":rev123_lifecycle.profile_version,
                    "execution_mode":rev123_lifecycle.execution_mode,
                    "entry_policy":rev123_lifecycle.entry_policy,
                    "source":rev123_lifecycle.source
                }
            })),
        )
        .await
        .expect("real PM accepts exact REV-123 source barriers");
        assert_eq!(response.status, 200, "REV-123 barrier: {:?}", response.body);
        assert_eq!(
            response.body["barrier_order"]["trigger_price"],
            trigger_price
        );
        assert_eq!(
            response.body["barrier_order"]["lifecycle"]["opportunity_id"],
            rev123_lifecycle.opportunity_id
        );
    }
    // Mirror the same exact source-backed policy through the short execution
    // side and real PM ledger. Separate opportunity and order identities keep
    // the two deterministic lifecycle fixtures independent.
    let (short_signal, short_settings) = classical_entry_lifecycle_case(
        now_ms,
        "bearish",
        "CLASS-ASCENDING-TRIANGLE",
        "ETH-USDT",
        "profile-eth-v4",
    );
    let short_state = benchmark_fixture_state(
        short_settings.clone(),
        "triangle-real-pm-short-lifecycle",
        1,
    );
    let short_dashboard = Dashboard {
        best: vec![short_signal.clone()],
        markets: Arc::new(BTreeMap::new()),
        queued_at: None,
        queue_wait_ms: None,
    };
    let mut mismatched_symbol_signal = short_signal.clone();
    mismatched_symbol_signal.symbol = "BTC-USDT".into();
    let mismatched_symbol_dashboard = Dashboard {
        best: vec![mismatched_symbol_signal.clone()],
        markets: Arc::new(BTreeMap::new()),
        queued_at: None,
        queue_wait_ms: None,
    };
    let mismatched_symbol_plan = prepare_signal_execution_plan(
        &short_state,
        short_settings.clone(),
        &mismatched_symbol_signal,
        &mismatched_symbol_dashboard,
        &market,
        100.0,
        99.99,
        100.01,
        now_ms,
        1.0,
        true,
        true,
        short_settings.stop_loss_percent,
        short_settings.take_profit_percent,
    )
    .await
    .expect("a symbol-mismatched source policy preserves the baseline entry plan");
    assert_eq!(
        mismatched_symbol_plan.exit_parameter_provenance["structure_policy_application"]["status"],
        "baseline_rejected_policy",
        "validated policy scope must remain bound to its qualified source symbol"
    );
    assert_eq!(
        mismatched_symbol_plan.exit_parameter_provenance["structure_policy_application"]["reason"],
        "policy_certificate_action_or_source_scope_failed_validation"
    );
    let short_plan = prepare_signal_execution_plan(
        &short_state,
        short_settings.clone(),
        &short_signal,
        &short_dashboard,
        &market,
        100.0,
        99.99,
        100.01,
        now_ms,
        1.0,
        true,
        true,
        short_settings.stop_loss_percent,
        short_settings.take_profit_percent,
    )
    .await
    .expect("production planner creates an exact bearish triangle entry plan");
    let short_application = &short_plan.exit_parameter_provenance["structure_policy_application"];
    assert_eq!(short_application["status"], "applied");
    assert_eq!(short_application["selected_stop_price"], 101.4);
    assert_eq!(short_application["selected_target_price"], 98.0);
    let short_source: strategy::StructureAttribution = serde_json::from_value(
        short_signal.strategy_decision.as_ref().unwrap()["structure_attribution"].clone(),
    )
    .expect("exact bearish source attribution in signal");
    assert_eq!(
        short_source.opportunity_cluster_id,
        "op1-fedcba9876543210fedcba9876543210"
    );
    assert_eq!(
        short_source.context.as_ref().unwrap().confirmed_at_ms,
        Some(short_signal.timestamp)
    );
    let short_reference: strategy::StructurePolicyReference = serde_json::from_value(
        short_signal.strategy_decision.as_ref().unwrap()["structure_policy_reference"].clone(),
    )
    .expect("exact bearish policy reference in signal");
    let short_lifecycle = super::canonical_lifecycle_identity_for_reservation(
        &mut Settings::default(),
        "triangle-short-entry-decision",
        Some(short_reference.profile_id.clone()),
        None,
        Some(short_reference.profile_version),
        Some(short_source.clone()),
        Some(short_reference.clone()),
        false,
        None,
        None,
    )
    .expect("exact bearish source receives a distinct canonical lifecycle identity");
    let short_quantity = (short_plan.notional / 100.0).min(0.1);
    let short_entry = submit_configured_order(
        "ETH-USDT",
        "sell",
        short_quantity,
        short_quantity * 100.0,
        99.99,
        100.01,
        AutoOrderType::Market,
        ExecutionParameters::default(),
        "triangle-short-entry-pm-order".into(),
        false,
        Some(&short_lifecycle),
        None,
        None,
    )
    .await
    .expect("real PM accepts the isolated deterministic short fill");
    assert_eq!(
        short_entry["filled_quantity"].as_f64(),
        Some(short_quantity)
    );
    let short_entry_price = short_entry["average_execution_price"]
        .as_f64()
        .expect("PM returns the short fixture's execution price");
    assert!(short_entry_price < 101.4 && short_entry_price > 98.0);
    for (client_order_id, trigger_price, trigger_direction) in [
        ("triangle-short-source-stop", 101.4, "above"),
        ("triangle-short-source-target", 98.0, "below"),
    ] {
        let response = crate::service_rpc::position_request(
            "POST",
            "/positions/orders",
            Some(serde_json::json!({
                "symbol":"ETH-USDT",
                "side":"buy",
                "quantity":short_quantity,
                "order_type":"stop-market",
                "trigger_price":trigger_price,
                "trigger_direction":trigger_direction,
                "source":"auto",
                "client_order_id":client_order_id,
                "lifecycle": {
                    "schema_version":short_lifecycle.schema_version,
                    "opportunity_id":short_lifecycle.opportunity_id,
                    "episode_id":short_lifecycle.episode_id,
                    "trade_id":short_lifecycle.trade_id,
                    "profile_id":short_lifecycle.profile_id,
                    "profile_hash":short_lifecycle.profile_hash,
                    "profile_version":short_lifecycle.profile_version,
                    "execution_mode":short_lifecycle.execution_mode,
                    "entry_policy":short_lifecycle.entry_policy,
                    "source":short_lifecycle.source
                }
            })),
        )
        .await
        .expect("real PM durably accepts the mirrored short barrier");
        assert_eq!(response.status, 200);
        assert_eq!(
            response.body["barrier_order"]["trigger_price"],
            trigger_price
        );
    }
    // Add the second policy family through the same production planner and
    // durable PM ledger. This bearish rising-wedge case complements the
    // mirrored triangle cases above without changing any qualification gates.
    let (wedge_signal, wedge_settings) = classical_entry_lifecycle_case(
        now_ms,
        "bearish",
        "CLASS-RISING-WEDGE",
        "SOL-USDT",
        "profile-sol-v4",
    );
    let wedge_state = benchmark_fixture_state(
        wedge_settings.clone(),
        "triangle-real-pm-wedge-lifecycle",
        2,
    );
    let wedge_dashboard = Dashboard {
        best: vec![wedge_signal.clone()],
        markets: Arc::new(BTreeMap::new()),
        queued_at: None,
        queue_wait_ms: None,
    };
    let wedge_plan = prepare_signal_execution_plan(
        &wedge_state,
        wedge_settings.clone(),
        &wedge_signal,
        &wedge_dashboard,
        &market,
        100.0,
        99.99,
        100.01,
        now_ms,
        1.0,
        true,
        true,
        wedge_settings.stop_loss_percent,
        wedge_settings.take_profit_percent,
    )
    .await
    .expect("production planner creates an exact bearish rising-wedge plan");
    let wedge_application = &wedge_plan.exit_parameter_provenance["structure_policy_application"];
    assert_eq!(wedge_application["status"], "applied");
    assert_eq!(wedge_application["catalogue_id"], "CLASS-RISING-WEDGE");
    assert_eq!(wedge_application["detector_id"], "CLASS-RISING-WEDGE:v1");
    assert_eq!(
        wedge_application["decision_timestamp_ms"],
        wedge_signal.timestamp
    );
    assert_eq!(wedge_application["confirmed_at_ms"], wedge_signal.timestamp);
    assert_eq!(wedge_application["selected_stop_price"], 101.4);
    assert_eq!(wedge_application["selected_target_price"], 98.0);
    let wedge_source: strategy::StructureAttribution = serde_json::from_value(
        wedge_signal.strategy_decision.as_ref().unwrap()["structure_attribution"].clone(),
    )
    .expect("exact rising-wedge source attribution in signal");
    assert_eq!(wedge_source.catalogue_id, "CLASS-RISING-WEDGE");
    assert_eq!(
        wedge_source.opportunity_cluster_id,
        "op1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    assert_eq!(
        wedge_source.context.as_ref().unwrap().confirmed_at_ms,
        Some(wedge_signal.timestamp)
    );
    let wedge_reference: strategy::StructurePolicyReference = serde_json::from_value(
        wedge_signal.strategy_decision.as_ref().unwrap()["structure_policy_reference"].clone(),
    )
    .expect("exact rising-wedge policy reference in signal");
    let wedge_lifecycle = super::canonical_lifecycle_identity_for_reservation(
        &mut Settings::default(),
        "rising-wedge-entry-decision",
        Some(wedge_reference.profile_id.clone()),
        None,
        Some(wedge_reference.profile_version),
        Some(wedge_source.clone()),
        Some(wedge_reference.clone()),
        false,
        None,
        None,
    )
    .expect("exact rising-wedge source receives canonical lifecycle identity");
    let wedge_quantity = (wedge_plan.notional / 100.0).min(0.1);
    let wedge_entry = submit_configured_order(
        "SOL-USDT",
        "sell",
        wedge_quantity,
        wedge_quantity * 100.0,
        99.99,
        100.01,
        AutoOrderType::Market,
        ExecutionParameters::default(),
        "rising-wedge-entry-pm-order".into(),
        false,
        Some(&wedge_lifecycle),
        None,
        None,
    )
    .await
    .expect("real PM accepts the isolated rising-wedge short fill");
    assert_eq!(
        wedge_entry["filled_quantity"].as_f64(),
        Some(wedge_quantity)
    );
    let wedge_entry_price = wedge_entry["average_execution_price"]
        .as_f64()
        .expect("PM returns the rising-wedge fixture execution price");
    assert!(wedge_entry_price > 98.0 && wedge_entry_price < 101.4);
    for (client_order_id, trigger_price, trigger_direction) in [
        ("wedge-source-stop", 101.4, "above"),
        ("wedge-source-target", 98.0, "below"),
    ] {
        let response = crate::service_rpc::position_request(
            "POST",
            "/positions/orders",
            Some(serde_json::json!({
                "symbol":"SOL-USDT",
                "side":"buy",
                "quantity":wedge_quantity,
                "order_type":"stop-market",
                "trigger_price":trigger_price,
                "trigger_direction":trigger_direction,
                "source":"auto",
                "client_order_id":client_order_id,
                "lifecycle": {
                    "schema_version":wedge_lifecycle.schema_version,
                    "opportunity_id":wedge_lifecycle.opportunity_id,
                    "episode_id":wedge_lifecycle.episode_id,
                    "trade_id":wedge_lifecycle.trade_id,
                    "profile_id":wedge_lifecycle.profile_id,
                    "profile_hash":wedge_lifecycle.profile_hash,
                    "profile_version":wedge_lifecycle.profile_version,
                    "execution_mode":wedge_lifecycle.execution_mode,
                    "entry_policy":wedge_lifecycle.entry_policy,
                    "source":wedge_lifecycle.source
                }
            })),
        )
        .await
        .expect("real PM durably accepts the exact rising-wedge barrier");
        assert_eq!(response.status, 200);
        assert_eq!(
            response.body["barrier_order"]["trigger_price"],
            trigger_price
        );
    }
    let before_restart = crate::service_rpc::position_get("/positions/trades")
        .await
        .expect("read source-linked trade from real PM ledger");
    assert!(
        before_restart["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["lifecycle"]["trade_id"] == lifecycle.trade_id
                    && trade["lifecycle"]["profile_id"] == reference.profile_id
                    && trade["lifecycle"]["profile_version"] == reference.profile_version
            })
    );
    assert!(
        before_restart["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["lifecycle"]["trade_id"] == wedge_lifecycle.trade_id
                    && trade["lifecycle"]["profile_id"] == wedge_reference.profile_id
            })
    );
    assert!(
        before_restart["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["lifecycle"]["trade_id"] == rev123_lifecycle.trade_id
                    && trade["lifecycle"]["profile_id"] == rev123_reference.profile_id
                    && trade["lifecycle"]["profile_version"] == rev123_reference.profile_version
            })
    );
    assert!(
        before_restart["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["lifecycle"]["trade_id"] == short_lifecycle.trade_id
                    && trade["lifecycle"]["profile_id"] == short_reference.profile_id
            })
    );
    let before_barriers = crate::service_rpc::position_get("/positions/barriers")
        .await
        .expect("read exact stop/target barriers from real PM ledger");
    assert!(before_barriers.as_array().unwrap().iter().any(|barrier| {
        barrier["client_order_id"] == "triangle-source-stop"
            && barrier["trigger_price"] == stop_price
            && barrier["trigger_direction"] == "below"
    }));
    assert!(before_barriers.as_array().unwrap().iter().any(|barrier| {
        barrier["client_order_id"] == "triangle-source-target"
            && barrier["trigger_price"] == target_price
            && barrier["trigger_direction"] == "above"
    }));
    for (client_order_id, trigger_price, trigger_direction) in [
        ("wedge-source-stop", 101.4, "above"),
        ("wedge-source-target", 98.0, "below"),
    ] {
        assert!(before_barriers.as_array().unwrap().iter().any(|barrier| {
            barrier["client_order_id"] == client_order_id
                && barrier["trigger_price"] == trigger_price
                && barrier["trigger_direction"] == trigger_direction
                && barrier["lifecycle"]["trade_id"] == wedge_lifecycle.trade_id
        }));
    }
    for (client_order_id, trigger_price, trigger_direction) in [
        ("rev123-source-stop", 99.0, "below"),
        ("rev123-source-target", 103.0, "above"),
    ] {
        assert!(before_barriers.as_array().unwrap().iter().any(|barrier| {
            barrier["client_order_id"] == client_order_id
                && barrier["trigger_price"] == trigger_price
                && barrier["trigger_direction"] == trigger_direction
                && barrier["lifecycle"]["trade_id"] == rev123_lifecycle.trade_id
        }));
    }

    first_pm.abort();
    let _ = first_pm.await;
    drop(_first_market_mark_aborts);
    drop(_first_barrier_abort);
    crate::service_rpc::clear_rpc_client_pool_for_tests();
    // SAFETY: endpoint lock remains held; EnvironmentRestore restores it after the test.
    unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &second_pm_endpoint) };
    let (second_pm, second_barrier_worker, second_market_mark_pollers) =
        position_management::positions::start_test_rsocket_service_with_writer_barrier_worker_and_market_mark_pollers(
            pm_db_path,
            second_pm_address.to_string(),
            &["BTC-USDT", "ETH-USDT", "SOL-USDT"],
        )
        .await
        .expect("restarted PM reopens the durable ledger and verifies each fixture-symbol mark");
    let _second_pm_abort = AbortOnDrop(second_pm.abort_handle());
    let _second_barrier_abort = AbortOnDrop(second_barrier_worker.abort_handle());
    let _second_market_mark_aborts = second_market_mark_pollers
        .into_iter()
        .map(|worker| AbortOnDrop(worker.abort_handle()))
        .collect::<Vec<_>>();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let after_restart = crate::service_rpc::position_get("/positions/trades")
        .await
        .expect("restarted PM ledger serves its source-linked trade");
    assert!(
        after_restart["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["lifecycle"]["trade_id"] == lifecycle.trade_id
                    && trade["lifecycle"]["profile_id"] == reference.profile_id
                    && trade["lifecycle"]["profile_version"] == reference.profile_version
            })
    );
    assert!(
        after_restart["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["lifecycle"]["trade_id"] == wedge_lifecycle.trade_id
                    && trade["lifecycle"]["profile_id"] == wedge_reference.profile_id
            })
    );
    assert!(
        after_restart["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["lifecycle"]["trade_id"] == rev123_lifecycle.trade_id
                    && trade["lifecycle"]["profile_id"] == rev123_reference.profile_id
                    && trade["lifecycle"]["profile_version"] == rev123_reference.profile_version
            })
    );
    assert!(
        after_restart["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["lifecycle"]["trade_id"] == short_lifecycle.trade_id
                    && trade["lifecycle"]["profile_id"] == short_reference.profile_id
            })
    );
    let after_barriers = crate::service_rpc::position_get("/positions/barriers")
        .await
        .expect("restarted PM ledger serves durable stop/target rows");
    for (client_order_id, trigger_price) in [
        ("triangle-source-stop", stop_price),
        ("triangle-source-target", target_price),
        ("triangle-short-source-stop", 101.4),
        ("triangle-short-source-target", 98.0),
    ] {
        assert!(after_barriers.as_array().unwrap().iter().any(|barrier| {
            barrier["client_order_id"] == client_order_id
                && barrier["trigger_price"] == trigger_price
                && barrier["lifecycle"]["opportunity_id"]
                    == if client_order_id.starts_with("triangle-short-") {
                        short_lifecycle.opportunity_id.as_str()
                    } else {
                        lifecycle.opportunity_id.as_str()
                    }
        }));
    }
    for (client_order_id, trigger_price) in
        [("wedge-source-stop", 101.4), ("wedge-source-target", 98.0)]
    {
        assert!(after_barriers.as_array().unwrap().iter().any(|barrier| {
            barrier["client_order_id"] == client_order_id
                && barrier["trigger_price"] == trigger_price
                && barrier["lifecycle"]["trade_id"] == wedge_lifecycle.trade_id
        }));
    }
    for (client_order_id, trigger_price, trigger_direction) in [
        ("rev123-source-stop", 99.0, "below"),
        ("rev123-source-target", 103.0, "above"),
    ] {
        assert!(after_barriers.as_array().unwrap().iter().any(|barrier| {
            barrier["client_order_id"] == client_order_id
                && barrier["trigger_price"] == trigger_price
                && barrier["trigger_direction"] == trigger_direction
                && barrier["lifecycle"]["trade_id"] == rev123_lifecycle.trade_id
                && barrier["lifecycle"]["opportunity_id"] == rev123_lifecycle.opportunity_id
        }));
    }

    // An altered source opportunity must not reapply the planner policy.
    let mut mismatched = signal.clone();
    mismatched.candle_reversals[0].opportunity_cluster_id =
        Some("op1-ffffffffffffffffffffffffffffffff".into());
    let fallback = prepare_signal_execution_plan(
        &state,
        settings.clone(),
        &mismatched,
        &Dashboard {
            best: vec![mismatched.clone()],
            markets: Arc::new(BTreeMap::new()),
            queued_at: None,
            queue_wait_ms: None,
        },
        &market,
        100.0,
        99.99,
        100.01,
        now_ms,
        1.0,
        true,
        true,
        settings.stop_loss_percent,
        settings.take_profit_percent,
    )
    .await
    .expect("mismatched identity retains the ordinary production plan");
    assert_ne!(
        fallback.exit_parameter_provenance["structure_policy_application"]["status"],
        "applied"
    );
    cleanup_benchmark_fixture_files("triangle-real-pm-lifecycle", 2);
    cleanup_benchmark_fixture_files("triangle-real-pm-short-lifecycle", 2);
    cleanup_benchmark_fixture_files("triangle-real-pm-wedge-lifecycle", 3);
}

#[test]
fn production_entry_exit_persist_in_real_position_management_ledger_across_restart() {
    // This composed lifecycle retains enough service, ledger, and restart
    // state in its async future to exceed Cargo's small default test-thread
    // stack. Keep the full assertions on a bounded dedicated test thread.
    std::thread::Builder::new()
        .name("production-real-pm-lifecycle".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("production lifecycle Tokio runtime builds")
                .block_on(
                    production_entry_exit_persist_in_real_position_management_ledger_across_restart_inner(),
                )
        })
        .expect("production lifecycle test thread spawns")
        .join()
        .expect("production lifecycle test thread completes");
}

async fn production_entry_exit_persist_in_real_position_management_ledger_across_restart_inner() {
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();

    let exchange_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let exchange_address = exchange_listener.local_addr().unwrap();
    let exchange_endpoint = format!("ws://{exchange_address}");
    let paper_exchange_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let paper_exchange_address = paper_exchange_listener.local_addr().unwrap();
    let paper_exchange_endpoint = format!("ws://{paper_exchange_address}");

    let first_pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first_pm_address = first_pm_listener.local_addr().unwrap();
    let first_pm_endpoint = format!("ws://{first_pm_address}");
    let second_pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_pm_address = second_pm_listener.local_addr().unwrap();
    let second_pm_endpoint = format!("ws://{second_pm_address}");

    let pm_db_path = unique_path("real-pm-ledger").with_extension("sqlite");
    let learning_db_path = unique_path("real-pm-learning").with_extension("sqlite");
    let paper_ledger_path = unique_path("real-paper-exchange-ledger").with_extension("sqlite");
    let mut artifact_cleanup = LifecycleArtifactCleanup(Vec::new());
    artifact_cleanup.add(pm_db_path.clone());
    artifact_cleanup.add(learning_db_path.clone());
    artifact_cleanup.add(paper_ledger_path.clone());
    let _restore_paper_environment = IntegrationEnvironmentRestore(
        [
            "FEED_HANDLERS_RSOCKET_URL",
            "PAPER_EXCHANGE_EXECUTION_LEDGER_FILE",
            "PAPER_EXCHANGE_PORTFOLIO_ID",
            "PAPER_ACCOUNT_INITIAL_CASH",
            "PAPER_EXCHANGE_FEE_SCHEDULE_ID",
            "PAPER_EXCHANGE_FEE_SCHEDULE_VERSION",
            "PAPER_OKX_SPOT_MAKER_FEE_RATE",
            "PAPER_OKX_SPOT_TAKER_FEE_RATE",
        ]
        .into_iter()
        .map(|name| (name, std::env::var_os(name)))
        .collect(),
    );
    let feed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let feed_address = feed_listener.local_addr().unwrap();
    let feed_endpoint = format!("ws://{feed_address}");
    // Reserve all ephemeral ports simultaneously so successive fixtures
    // cannot select the same just-released address.
    drop((
        exchange_listener,
        paper_exchange_listener,
        first_pm_listener,
        second_pm_listener,
        feed_listener,
    ));
    // SAFETY: this test holds the service endpoint environment lock and uses
    // RAII restoration for every Paper Exchange and deterministic feed value.
    unsafe {
        std::env::set_var("FEED_HANDLERS_RSOCKET_URL", &feed_endpoint);
        std::env::set_var("PAPER_EXCHANGE_EXECUTION_LEDGER_FILE", &paper_ledger_path);
        std::env::set_var("PAPER_EXCHANGE_PORTFOLIO_ID", "real-pm-lifecycle-portfolio");
        std::env::set_var("PAPER_ACCOUNT_INITIAL_CASH", "10000");
        std::env::set_var("PAPER_EXCHANGE_FEE_SCHEDULE_ID", "fixture-fees");
        std::env::set_var("PAPER_EXCHANGE_FEE_SCHEDULE_VERSION", "fixture-v1");
        std::env::set_var("PAPER_OKX_SPOT_MAKER_FEE_RATE", "0.001");
        std::env::set_var("PAPER_OKX_SPOT_TAKER_FEE_RATE", "0.001");
    }
    // All services use the same deterministic virtual clock. Its one-time
    // base is one second behind wall time, and the feed advances by its 10ms
    // emission cadence so PM and Learning retain their production freshness checks.
    let initial_paper_timestamp_ms = current_time_ms().saturating_sub(1_000);
    let paper_clock = Arc::new(AtomicU64::new(initial_paper_timestamp_ms));
    let feed_paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let crossed_book = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let exit_quote = Arc::new(StdMutex::new(None));
    let configured_candles = Arc::new(StdMutex::new(BTreeMap::new()));
    let configured_book_symbols =
        Arc::new(StdMutex::new(["BNB-USDT".to_owned()].into_iter().collect()));
    let feed = DeterministicBookFeed {
        clock: Arc::clone(&paper_clock),
        initial_timestamp_ms: initial_paper_timestamp_ms,
        interval_ms: 2_000,
        paused: Arc::clone(&feed_paused),
        crossed: Arc::clone(&crossed_book),
        exit_quote: Arc::clone(&exit_quote),
        configured_candles: Arc::clone(&configured_candles),
        configured_book_symbols: Arc::clone(&configured_book_symbols),
    };
    let _feed_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(feed_address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(feed.clone()))))
            .serve()
            .await
            .expect("deterministic FeedHandlers boundary should serve book events");
    });
    let _feed_abort = AbortOnDrop(_feed_server.abort_handle());
    let paper_market = paper_exchange::market_data::MarketData::new_with_virtual_clock_for_test(
        Arc::clone(&paper_clock),
    );
    paper_market
        .ensure_book_subscription("BTC-USDT")
        .await
        .unwrap();
    paper_market
        .ensure_book_subscription("BNB-USDT")
        .await
        .unwrap();
    paper_market
        .ensure_book_subscription("USDT-USD")
        .await
        .unwrap();
    // The test source starts asynchronously; allow multiple 10ms book
    // emissions under serial-suite load without changing production gates.
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let sourced = |symbol: &str| {
                paper_market.book(symbol).is_some_and(|book| {
                    book.source_epoch
                        .as_deref()
                        .is_some_and(|value| !value.is_empty())
                        && book.source_cursor.is_some_and(|cursor| cursor > 0)
                        && book
                            .source_record_id
                            .as_deref()
                            .is_some_and(|value| !value.is_empty())
                })
            };
            if sourced("BTC-USDT") && sourced("BNB-USDT") && sourced("USDT-USD") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("deterministic FeedHandlers book reaches real Paper Exchange MarketData");
    let paper_market_router = paper_exchange::market_data::router(Arc::clone(&paper_market));
    let paper_orders_router =
        paper_exchange::orders_api::router(Arc::clone(&paper_market)).unwrap();
    let paper_router = paper_market_router.merge(paper_orders_router);
    let book_response = paper_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/internal/market-book?symbol=BTC-USDT")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .expect("composed Paper Exchange router should serve market-book");
    assert_eq!(book_response.status(), axum::http::StatusCode::OK);
    let book_bytes = book_response
        .into_body()
        .collect()
        .await
        .expect("market-book response body should be readable")
        .to_bytes();
    let sourced_book: serde_json::Value = serde_json::from_slice(&book_bytes)
        .expect("market-book response should contain its JSON snapshot");
    assert!(
        sourced_book["source_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert!(
        sourced_book["source_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
    );
    assert!(
        sourced_book["updated_at_ms"]
            .as_u64()
            .is_some_and(|timestamp| {
                timestamp > 0 && timestamp <= paper_clock.load(Ordering::Acquire)
            })
    );
    assert_eq!(sourced_book["bids"][0]["price"], 100.0);
    assert_eq!(sourced_book["bids"][0]["size"], 10.0);
    assert_eq!(sourced_book["asks"][0]["price"], 100.02);
    assert_eq!(sourced_book["asks"][0]["size"], 10.0);
    let paper_service_router = paper_router.clone();
    let paper_service_market = Arc::clone(&paper_market);
    let paper_exchange_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(
                paper_exchange_address.to_string(),
            ))
            .acceptor(Box::new(move |_, _| {
                Ok(Box::new(
                    paper_exchange::rsocket_adapter::PaperExchangeRSocketResponder::new(
                        paper_service_router.clone(),
                        Arc::clone(&paper_service_market),
                    ),
                ))
            }))
            .serve()
            .await
            .expect("production Paper Exchange RSocket adapter serves the real router");
    });
    let _paper_exchange_abort = AbortOnDrop(paper_exchange_server.abort_handle());
    let (learning_router, learning_coordinator) =
        learning::router_with_scout_coordinator(learning_db_path.clone(), "")
            .expect("test uses the real Learning coordinator and HTTP routes");
    super::enable_learning_app_for_test(&learning_router, false, "automatic").await;
    let responder = LifecycleResponder {
        learning_router: Arc::new(StdMutex::new(learning_router)),
        paper_exchange_router: Arc::new(StdMutex::new(Some(paper_router))),
        paper_market: Arc::new(StdMutex::new(Some(Arc::clone(&paper_market)))),
        ..LifecycleResponder::default()
    };
    let service = responder.clone();
    let exchange_and_learning_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(exchange_address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
            .serve()
            .await
            .expect("local Learning test service must run");
    });
    let _exchange_learning_abort = AbortOnDrop(exchange_and_learning_server.abort_handle());
    tokio::time::sleep(Duration::from_millis(20)).await;

    let previous_position_endpoint = std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL");
    let previous_learning_endpoint = std::env::var_os("LEARNING_RSOCKET_URL");
    let previous_paper_exchange_endpoint = std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL");
    let _restore_endpoints = EndpointEnvironmentRestore {
        position: previous_position_endpoint,
        learning: previous_learning_endpoint,
        paper_exchange: previous_paper_exchange_endpoint,
    };
    // SAFETY: this fixture serializes endpoint mutations, uses local services,
    // and restores each variable before returning.
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &first_pm_endpoint);
        std::env::set_var("LEARNING_RSOCKET_URL", &exchange_endpoint);
        std::env::set_var("PAPER_EXCHANGE_RSOCKET_URL", &exchange_endpoint);
    }

    let (first_pm_server, first_barrier_worker, first_market_mark_poller) =
        position_management::positions::start_test_rsocket_service_with_barrier_worker_market_mark_poller_and_fx_stream(
            pm_db_path.clone(),
            first_pm_address.to_string(),
            Arc::clone(&paper_clock),
            "BTC-USDT",
        )
        .await
        .expect("real PM service, barrier worker and sourced mark poller should start");
    let mut pm_server = Some(first_pm_server);
    let mut barrier_worker = Some(first_barrier_worker);
    let mut market_mark_poller = Some(first_market_mark_poller);
    let _first_pm_abort = AbortOnDrop(pm_server.as_ref().unwrap().abort_handle());
    let _first_barrier_abort = AbortOnDrop(barrier_worker.as_ref().unwrap().abort_handle());
    let _first_mark_poller_abort = AbortOnDrop(market_mark_poller.as_ref().unwrap().abort_handle());
    tokio::time::sleep(Duration::from_millis(20)).await;

    let fixture_index = 700_101;
    let mut state = benchmark_precomputed_ingress_state("real-pm-lifecycle");
    state.settings.lock().await.learning_enabled = true;
    artifact_cleanup.add(state.settings_path.clone());
    let autotrader_clock = Arc::clone(&paper_clock);
    state.benchmark_clock = Some(Arc::new(move || autotrader_clock.load(Ordering::Acquire)));
    state.settings_path = unique_path("real-pm-auto-trader");
    state.dated_carry_path = unique_path("real-pm-carry");
    let mut source_fx_ready = false;
    for _ in 0..100 {
        if let Ok(rates) = state.position_management_get("/positions/usd-rates").await {
            let source_id = rates["source_record_id_by_currency"]["USDT"]
                .as_str()
                .unwrap_or_default();
            let source_time = rates["updated_at_by_currency"]["USDT"]
                .as_u64()
                .unwrap_or_default();
            if rates["source_system"] == "OKX"
                && rates["synthetic"] == false
                && source_id.starts_with("USDT-USD:")
                && source_time > 0
                && source_time <= paper_clock.load(Ordering::Acquire)
            {
                source_fx_ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        source_fx_ready,
        "real PM service must ingest a non-synthetic FeedHandlers USDT-USD mark before entry"
    );
    let sqlite_path = state.settings_path.clone();
    artifact_cleanup.add(sqlite_path.clone());
    artifact_cleanup.add(state.dated_carry_path.clone());
    let (mut dashboard, _, trailing_profile_parameters) = versioned_trailing_lifecycle_dashboard(
        fixture_index,
        "real-pm-source-700101",
        paper_clock.load(Ordering::Acquire),
    );
    let mut policy =
        exit_profile_policy("BTC-USDT", "live-momentum", 0.50, 0.80, current_time_ms());
    // Match the production profile adapter: stored learned parameters and
    // profile-bound exit policy values are overlaid on Strategy's bounded
    // parameter set before its identity is calculated and consumed.
    let mut learned_parameters = trailing_profile_parameters;
    learned_parameters.extend(super::exit_protection_policy_parameters(&policy));
    let trailing_profile_parameters = strategy::effective_parameter_values(
        Strategy::LiveMomentum,
        "BTC-USDT",
        &learned_parameters,
        &BTreeMap::new(),
        None,
    );
    let trailing_profile_id =
        strategy::profile_id("BTC-USDT", "live-momentum", &trailing_profile_parameters);
    let active_learning_profile = strategy::StrategyProfile {
        profile_id: trailing_profile_id.clone(),
        version: 1,
        symbol: "BTC-USDT".into(),
        strategy: "live-momentum".into(),
        parameters: trailing_profile_parameters.clone(),
        learning_samples: 40,
        positive_samples: 24,
        realized_pnl: 2.0,
    };
    let handoff = learning::test_support::persisted_certificate_handoff(
        active_learning_profile,
        dashboard.best[0].timestamp,
    )
    .await;
    assert_eq!(handoff.certificate["status"], "validated");
    assert_eq!(handoff.certificate["profileId"], trailing_profile_id);
    assert_eq!(handoff.certificate["profileVersion"], 1);
    let certificate_id = handoff.certificate["certificateId"]
        .as_str()
        .expect("resolver returned exact persisted certificate")
        .to_owned();
    let structure_learning_snapshot =
        learning::test_support::synthetic_structure_policy_snapshot_for_profile(
            &trailing_profile_id,
            1,
        )
        .await;
    assert_eq!(structure_learning_snapshot["synthetic"], true);
    let test_only_token = learning::test_support::TEST_ONLY_SYNTHETIC_ACTION_TOKEN;
    assert_eq!(
        structure_learning_snapshot["test_only_token"],
        test_only_token
    );
    let strict_test_certificate =
        &structure_learning_snapshot["structure_policy_assessments"][0]["action_certificate"];
    assert_eq!(strict_test_certificate["status"], "validated");
    assert_eq!(strict_test_certificate["syntheticEvidencePresent"], true);
    assert_eq!(strict_test_certificate["testOnlyToken"], test_only_token);
    let structure_strategy_envelope =
        learning::test_support::test_only_scope_structure_policy_snapshot(
            &structure_learning_snapshot,
            strategy::Strategy::LiveMomentum,
        );
    assert_eq!(structure_strategy_envelope["synthetic"], true);
    assert_eq!(structure_strategy_envelope["mechanism_only"], true);
    let strategy_scoped_structure_policies: Vec<strategy::LearnedStructurePolicy> =
        serde_json::from_value(
            structure_strategy_envelope["snapshot"]["structure_policies"].clone(),
        )
        .expect("Learning Strategy adapter projects the strict test-only policy");
    assert_eq!(strategy_scoped_structure_policies.len(), 1);
    let structure_policy = strategy_scoped_structure_policies[0].clone();
    assert!(structure_policy.synthetic_evidence);
    assert_eq!(
        structure_policy.test_only_token.as_deref(),
        Some(test_only_token)
    );
    assert!(structure_policy.has_valid_contract());
    assert!(!structure_policy.is_publishable());
    let cluster_id = strict_test_certificate["opportunityClusterIds"][0]
        .as_str()
        .expect("strict certificate source cluster")
        .to_owned();
    let source_event_id = strict_test_certificate["sourceEventIds"][0]
        .as_str()
        .expect("strict certificate source event")
        .to_owned();
    let confirmed_at_ms = dashboard.best[0].timestamp / 1_000 * 1_000;
    let mut structure_context = structure_policy.identity.context.clone().unwrap();
    structure_context.level = Some(100.0);
    structure_context.sweep_extreme = Some(99.0);
    structure_context.target_level = Some(102.0);
    structure_context.atr_at_sweep = Some(2.0);
    structure_context.penetration_atr = Some(0.2);
    structure_context.occurred_at_ms = Some(confirmed_at_ms.saturating_sub(2_000));
    structure_context.detected_at_ms = Some(confirmed_at_ms.saturating_sub(1_000));
    structure_context.confirmed_at_ms = Some(confirmed_at_ms);
    structure_context.expiry_at_ms = Some(confirmed_at_ms.saturating_add(60_000));
    structure_context.confirmation_bars = Some(1);
    let structure_attribution = strategy::StructureAttribution {
        schema_version: strategy::StructureAttribution::SCHEMA_VERSION.into(),
        catalogue_id: structure_policy.identity.catalogue_id.clone(),
        detector_id: structure_policy.identity.detector_id.clone(),
        detector_version: structure_policy.identity.detector_version.clone(),
        variant_id: structure_policy.identity.variant_id.clone(),
        parameters_sha256: structure_policy.identity.parameters_sha256.clone(),
        parameters: structure_policy.identity.parameters.clone(),
        opportunity_cluster_id: cluster_id,
        arm_role: "context".into(),
        context: Some(structure_context),
    };
    assert!(structure_attribution.is_valid());
    let mut adapted_snapshot: strategy::LearnedProfileSnapshot =
        serde_json::from_value(handoff.strategy_snapshot.clone())
            .expect("Learning Strategy adapter produces a typed profile snapshot");
    adapted_snapshot.structure_policies = strategy_scoped_structure_policies;
    assert!(
        adapted_snapshot
            .walk_forward_evidence
            .values()
            .any(|evidence| {
                evidence
                    .validation_lineage
                    .as_ref()
                    .and_then(|lineage| lineage.source_certificate_id.as_deref())
                    .is_some_and(|id| {
                        id.starts_with(
                learning::test_support::TEST_ONLY_SYNTHETIC_WALK_FORWARD_CERTIFICATE_PREFIX
            )
                    })
            }),
        "the synthetic handoff must mark its otherwise production-shaped evidence"
    );
    {
        let mut settings = state.settings.lock().await;
        // The Learning handoff below is only test-fixture construction. Run
        // the production lifecycle itself with the runtime gate disabled.
        settings.learning_enabled = true;
        settings.learning_observation_only = false;
        settings.promotion_approval_mode = "automatic".into();
    }
    AutoTraderSocketApi::for_test_state(state.clone())
        .apply_learning_snapshot(adapted_snapshot.clone())
        .await;
    assert!(
        state
            .settings
            .lock()
            .await
            .learned_walk_forward_evidence
            .is_empty(),
        "operational Learning ingestion must reject synthetic walk-forward evidence"
    );
    assert!(
        !super::apply_test_only_synthetic_walk_forward_snapshot(
            &state,
            adapted_snapshot.clone(),
            "wrong-capability"
        )
        .await
    );
    assert!(
        super::apply_test_only_synthetic_walk_forward_snapshot(
            &state,
            adapted_snapshot,
            learning::test_support::TEST_ONLY_SYNTHETIC_WALK_FORWARD_TOKEN
        )
        .await
    );
    let test_policy_key = format!(
        "{}:v{}",
        structure_policy.policy_id, structure_policy.policy_version
    );
    assert!(
        state
            .settings
            .lock()
            .await
            .learned_structure_policies
            .is_empty(),
        "operational Learning snapshot ingestion must reject a test-only certificate"
    );
    let isolated_structure_policies = super::apply_test_only_structure_policies(
        vec![structure_policy.clone()],
        current_time_ms(),
        test_only_token,
    );
    assert_eq!(isolated_structure_policies.len(), 1);
    {
        let mut settings = state.settings.lock().await;
        settings.stop_loss_percent = 1.5;
        settings.test_only_structure_policy_token = Some(test_only_token.to_owned());
        settings.learned_structure_policies = isolated_structure_policies;
    }
    assert_eq!(
        state
            .settings
            .lock()
            .await
            .learned_structure_policies
            .get(&test_policy_key),
        Some(&structure_policy),
        "only the isolated test capability can consume the strict test policy"
    );
    let auto_trader_evidence = state
        .settings
        .lock()
        .await
        .learned_walk_forward_evidence
        .clone();
    let exact_evidence = auto_trader_evidence
        .values()
        .find(|evidence| {
            evidence
                .validation_lineage
                .as_ref()
                .and_then(|lineage| lineage.source_certificate_id.as_deref())
                .and_then(|id| {
                    id.strip_prefix(
                        learning::test_support::TEST_ONLY_SYNTHETIC_WALK_FORWARD_CERTIFICATE_PREFIX,
                    )
                })
                == Some(certificate_id.as_str())
        })
        .expect("AutoTrader snapshot resolution stores the Learning-generated certificate");
    assert!(
        exact_evidence.last_sample_timestamp_ms
            > dashboard.best[0].timestamp.saturating_sub(86_400_000),
        "producer latest sample {} must be inside the unchanged 24h evidence-age bound around signal {}",
        exact_evidence.last_sample_timestamp_ms,
        dashboard.best[0].timestamp
    );
    assert_eq!(
        exact_evidence
            .validation_lineage
            .as_ref()
            .and_then(|lineage| lineage.profile_id.as_deref()),
        Some(trailing_profile_id.as_str())
    );
    policy.profile_id = Some(trailing_profile_id.clone());
    let decision = dashboard.best[0].strategy_decision.as_mut().unwrap();
    decision["strategy_parameters"] = serde_json::json!(trailing_profile_parameters);
    decision["learning_profile_id"] = serde_json::json!(trailing_profile_id);
    decision["learning_profile_version"] = serde_json::json!(1);
    decision["source_insight_event_id"] = serde_json::json!(source_event_id);
    decision["structure_attribution"] = serde_json::to_value(&structure_attribution).unwrap();
    decision["structure_policy_reference"] =
        serde_json::to_value(strategy::StructurePolicyReference {
            policy_id: structure_policy.policy_id.clone(),
            policy_version: structure_policy.policy_version,
            policy_hash: structure_policy.policy_hash.clone(),
            profile_id: structure_policy.profile_id.clone(),
            profile_version: structure_policy.profile_version,
        })
        .unwrap();
    prepare_strict_lifecycle_signal(&mut dashboard.best[0]);
    dashboard.best[0]
        .strategy_decision
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("live_worker_decision");
    dashboard.best[0]
        .strategy_decision
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "source_insight_event_id".into(),
            serde_json::json!(source_event_id),
        );
    assert!(!super::live_worker_pre_evaluated(&dashboard.best[0]));
    assert!(super::signal_is_fresh(
        &dashboard.best[0],
        paper_clock.load(Ordering::Acquire) / 1_000,
    ));
    assert_eq!(strategy::market_regime(&dashboard.best[0]), Some("trend"));
    let handoff_evidence = auto_trader_evidence
        .get(&format!(
            "{trailing_profile_id}|regime:trend|direction:long|horizon:strategy_exit_unconditioned"
        ))
        .expect("Learning exact context key is stored");
    let lineage = handoff_evidence.validation_lineage.as_ref().unwrap();
    assert_eq!(
        lineage.profile_id.as_deref(),
        Some(trailing_profile_id.as_str())
    );
    assert_eq!(lineage.profile_version, Some(1));
    assert_eq!(lineage.market_regime.as_deref(), Some("trend"));
    assert_eq!(lineage.direction.as_deref(), Some("long"));
    assert_eq!(
        lineage.horizon_scope.as_deref(),
        Some("strategy_exit_unconditioned")
    );
    assert_eq!(lineage.horizon_seconds, None);
    super::attach_strategy_walk_forward_evidence(
        &state,
        &mut dashboard.best,
        paper_clock.load(Ordering::Acquire) / 1_000,
    )
    .await;
    dashboard.best[0]
        .strategy_decision
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("live_worker_decision".into(), serde_json::json!("enter"));
    assert_eq!(
        dashboard.best[0].strategy_decision.as_ref().unwrap()["strategy_walk_forward"]["validationLineage"]
            ["sourceCertificateId"],
        certificate_id
    );
    let strict_rejection = super::strict_strategy_entry_rejection(
        &dashboard.best[0],
        paper_clock.load(Ordering::Acquire) / 1_000,
    );
    assert!(
        strict_rejection.is_none(),
        "controlled producer-contract certificate must clear strict validation: {strict_rejection:?}; evidence={}",
        serde_json::to_string(&exact_evidence).unwrap_or_else(|_| "<serialization failed>".into())
    );
    let exit_policy_key =
        exit_protection_policy_key("BTC-USDT", "live-momentum", &trailing_profile_id, 1);
    {
        let mut settings = state.settings.lock().await;
        // Keep the urgent confirmation-close execution route required by the
        // learned structural action. The controlled crossing below improves
        // the long entry through the real PM/Paper matcher, leaving the
        // absolute anchor inside the unchanged initial-risk authorization.
        settings.risk_appetite = 100.0;
        settings.learned_profiles.insert(
            "BTC-USDT:live-momentum".to_owned(),
            strategy::StrategyProfile {
                profile_id: trailing_profile_id.clone(),
                version: 1,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters: trailing_profile_parameters.clone(),
                learning_samples: 40,
                positive_samples: 24,
                realized_pnl: 2.0,
            },
        );
        policy.profile_version = Some(1);
        policy.trailing_activation_percent = Some(0.30);
        policy.trailing_distance_percent = Some(0.10);
        policy.breakeven_activation_percent = Some(0.25);
        settings.learned_exit_protection_policies.insert(
            exit_protection_policy_key("BTC-USDT", "live-momentum", &trailing_profile_id, 1),
            policy.clone(),
        );
    }
    {
        let mut settings = state.settings.lock().await;
        // The structural policy is selected at entry; the profile's captured
        // trailing parameters still govern later maintenance. Remove the
        // competing profile exit policy during selection because production
        // precedence correctly keeps it ahead of a structural policy.
        settings
            .learned_exit_protection_policies
            .remove(&exit_policy_key);
    }
    if let Some(signal) = dashboard.best.first_mut() {
        signal.components.momentum_10s_percent = Some(0.31);
        signal.components.trend_5m_volatility_units = Some(0.0);
        signal.components.pressure_without_price_move = Some(0.0);
    }
    let worker_decision = dashboard.best[0]
        .strategy_decision
        .clone()
        .expect("fixture dashboard has worker identity");
    let signal_direction = dashboard.best[0].direction.clone();
    // Hold the durable writer so the reservation pauses at its commit point.
    // The portfolio cycle lock must already be released, while PM must still
    // have no order: durable-before-submit and cross-symbol progress are both
    // required by the lock-scope optimization.
    let durable_writer_gate = state.settings_persist_write_lock.clone().lock_owned().await;
    {
        let mut settings = state.settings.lock().await;
        settings.learning_enabled = false;
        settings.learning_observation_only = true;
        settings.promotion_approval_mode = "manual".into();
    }
    // Keep the real Paper Exchange and Position Management endpoints alive,
    // but make Learning genuinely unavailable throughout strict entry, fill,
    // position maintenance, and protective exit.
    unsafe {
        std::env::remove_var("LEARNING_RSOCKET_URL");
    }
    let entry_state = state.clone();
    let entry_task = tokio::spawn(async move { run_cycle_inner(&entry_state, dashboard).await });
    let _entry_task_abort = AbortOnDrop(entry_task.abort_handle());
    let reservation_wait = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let reserved = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .any(|order| order.purpose == "signal" && order.status == "submitting");
            if reserved {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    if reservation_wait.is_err() {
        let task_result = if entry_task.is_finished() {
            match entry_task.await {
                Ok(Ok(result)) => serde_json::to_value(result).unwrap_or_else(
                    |error| serde_json::json!({"serialization_error": error.to_string()}),
                ),
                Ok(Err((status, reason))) => {
                    serde_json::json!({"status": status.as_u16(), "reason": reason})
                }
                Err(error) => serde_json::json!({
                    "join_error": error.to_string(),
                    "panicked": error.is_panic(),
                }),
            }
        } else {
            entry_task.abort();
            let join_result = entry_task.await;
            let join_diagnostic = match join_result {
                Ok(Ok(result)) => serde_json::json!({
                    "status": result.status,
                    "reason": result.reason,
                }),
                Ok(Err((status, reason))) => serde_json::json!({
                    "status": status.as_u16(),
                    "reason": reason,
                }),
                Err(error) => serde_json::json!({
                    "join_error": error.to_string(),
                    "panicked": error.is_panic(),
                    "cancelled": error.is_cancelled(),
                }),
            };
            serde_json::json!({
            "state": "still_pending_after_reservation_timeout",
            "join_result": join_diagnostic,
            })
        };
        let settings_diagnostics = state
            .settings
            .try_lock()
            .map(|settings| {
                serde_json::json!({
                            "last_decision": settings.last_decision,
                            "last_decision_at": settings.last_decision_at,
                    "last_risk_note": settings.last_risk_note,
                            "signal_orders": settings.orders.iter()
                                .filter(|order| order.purpose == "signal")
                        .map(|order| serde_json::json!({
                                    "symbol": order.symbol,
                            "status": order.status,
                                    "failure_reason": order.failure_reason,
                                    "decision_id": order.decision_id,
                        }))
                        .collect::<Vec<_>>(),
                })
            })
            .unwrap_or_else(|_| serde_json::json!({"state": "settings_locked"}));
        let event_id = worker_decision
            .get("live_worker_event_id")
            .and_then(serde_json::Value::as_str);
        let worker_report_diagnostics = event_id.map(|event_id| {
            let report = state
                .latest_worker_decisions
                .try_lock()
                .ok()
                .and_then(|reports| {
                    reports
                        .values()
                        .find(|report| report.event_id == event_id)
                        .map(|report| {
                            serde_json::json!({
                                "event_id": report.event_id,
                                "decision": report.decision,
                                "reason": report.reason,
                                "event_time_ms": report.event_time_ms,
                            })
                        })
                });
            let diagnostic =
                state
                    .latest_worker_diagnostics
                    .try_lock()
                    .ok()
                    .and_then(|diagnostics| {
                        diagnostics
                            .values()
                            .find(|diagnostic| diagnostic.event_id == event_id)
                            .map(|diagnostic| {
                                serde_json::json!({
                                    "event_id": diagnostic.event_id,
                                    "reason": diagnostic.reason,
                                    "event_time_ms": diagnostic.event_time_ms,
                                })
                            })
                    });
            serde_json::json!({"report": report, "diagnostic": diagnostic})
        });
        panic!(
            "in-memory reservation did not reach its durability wait; virtual_now_ms={}, task_result={}, settings={}, worker_report_diagnostics={}",
            state.now_ms(),
            task_result,
            settings_diagnostics,
            worker_report_diagnostics.unwrap_or(serde_json::Value::Null),
        );
    }
    let cycle_progress = state
        .cycle_lock
        .try_lock()
        .expect("durable storage wait must not serialize other portfolio cycles");
    drop(cycle_progress);
    let before_commit = crate::service_rpc::position_get("/positions/trades?source=auto")
        .await
        .expect("PM ledger read should be available before entry submission");
    assert_eq!(
        before_commit["trades"].as_array().map(Vec::len),
        Some(0),
        "no PM order may be dispatched before the durable reservation commits"
    );
    drop(durable_writer_gate);
    let entry_result = entry_task.await.unwrap().unwrap();
    assert_eq!(
        entry_result.status, "order_submitting",
        "the production entry should pass through the real PM service"
    );
    state
        .settings
        .lock()
        .await
        .learned_exit_protection_policies
        .insert(exit_policy_key.clone(), policy.clone());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let resting = state.settings.lock().await.orders.iter().any(|order| {
                order.purpose == "signal" && matches!(order.status.as_str(), "resting" | "filled")
            });
            if resting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("real PM should durably accept the immediate production entry");
    // The remaining exit phase uses the same deterministic source feed, while
    // passive matcher cases remain covered by their focused production tests.
    crossed_book.store(true, Ordering::Release);

    let mut entry_order = None;
    // The PM matcher accepts only a PEx source mark whose exact 4s sampled
    // bid/ask row is durable; allow two sampling windows plus async retries.
    for attempt in 0..1_500 {
        if attempt % 10 == 0 {
            // Consume production maker-fill reconciliation after the explicit
            // deterministic crossing book reaches PM's resting matcher.
            let _ = reconcile_maker_fills(&first_pm_endpoint, &state).await;
        }
        entry_order = state
            .settings
            .lock()
            .await
            .orders
            .iter()
            .find(|order| order.purpose == "signal")
            .cloned();
        if entry_order
            .as_ref()
            .is_some_and(|order| order.status == "filled")
        {
            break;
        }
        if entry_order.as_ref().is_some_and(|order| {
            !matches!(
                order.status.as_str(),
                "submitting" | "resting" | "partially_filled"
            )
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let entry_order = entry_order.expect("production entry should be recorded");
    let active_pm_orders = crate::service_rpc::position_get("/positions/orders")
        .await
        .unwrap_or(serde_json::Value::Null);
    let active_pm_mark = crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
        .await
        .unwrap_or(serde_json::Value::Null);
    assert_eq!(
        entry_order.status,
        "filled",
        "production entry should fill in the source-backed fixture: order={}; pm_orders={active_pm_orders}; source_mark={active_pm_mark}",
        serde_json::to_value(&entry_order).unwrap_or(serde_json::Value::Null),
    );
    let revalidation_identity = entry_order
        .revalidation_snapshot
        .as_ref()
        .expect("production entry captures worker identity for fresh revalidation");
    assert_eq!(
        revalidation_identity.event_identity_version,
        worker_decision["live_worker_event_identity_version"]
            .as_u64()
            .and_then(|version| u16::try_from(version).ok())
    );
    assert_eq!(
        revalidation_identity.event_id.as_deref(),
        worker_decision["live_worker_event_id"].as_str()
    );
    assert_eq!(
        revalidation_identity.episode_id.as_deref(),
        worker_decision["live_worker_episode_id"].as_str()
    );
    let expected_exit_provenance = revalidation_identity
        .submission_recovery_context
        .as_ref()
        .and_then(|context| context.get("exit_parameter_provenance"))
        .cloned()
        .expect("accepted order durably captures its exit provenance");
    assert_eq!(
        expected_exit_provenance["profile_id"].as_str(),
        revalidation_identity.profile_id.as_deref(),
        "saved exit provenance profile is bound to the accepted revalidation profile"
    );
    assert_eq!(
        expected_exit_provenance["profile_version"].as_u64(),
        revalidation_identity.profile_version,
        "saved exit provenance version is bound to the accepted revalidation profile version"
    );
    let decision_id = entry_order
        .decision_id
        .clone()
        .expect("entry decision correlation key");
    let strategy_key = entry_order
        .strategy
        .clone()
        .unwrap_or_else(|| "unattributed".into());
    let (identity, position) = {
        let settings = state.settings.lock().await;
        (
            settings
                .canonical_lifecycle_links
                .get(&decision_id)
                .cloned()
                .expect("durable canonical reservation identity"),
            settings
                .strategy_positions
                .get(&entry_order.symbol)
                .and_then(|lots| lots.get(&strategy_key))
                .cloned()
                .expect("real PM fill should create the AutoTrader position"),
        )
    };
    assert_eq!(
        identity.entry_policy, "strict",
        "the producer-contract certificate must survive strict eligibility and reservation"
    );
    assert_eq!(
        identity.profile_id.as_deref(),
        Some(trailing_profile_id.as_str())
    );
    assert_eq!(identity.profile_version, Some(1));
    assert_eq!(
        identity.structure_attribution,
        Some(structure_attribution.clone())
    );
    let expected_structure_reference = strategy::StructurePolicyReference {
        policy_id: structure_policy.policy_id.clone(),
        policy_version: structure_policy.policy_version,
        policy_hash: structure_policy.policy_hash.clone(),
        profile_id: trailing_profile_id.clone(),
        profile_version: 1,
    };
    assert_eq!(
        identity.structure_policy_reference,
        Some(expected_structure_reference.clone())
    );
    let mut restored_exit_provenance = position
        .exit_parameter_provenance
        .clone()
        .expect("asynchronous maker reconciliation restores exit provenance");
    let protection_adjustments = restored_exit_provenance
        .as_object_mut()
        .and_then(|provenance| provenance.remove("protection_adjustments"))
        .unwrap_or_else(|| serde_json::json!([]));
    assert_eq!(
        Some(&restored_exit_provenance),
        Some(&expected_exit_provenance),
        "maker reconciliation must preserve captured exit provenance while PM trigger adjustments remain append-only"
    );
    assert!(protection_adjustments.is_array());
    let structure_application = &expected_exit_provenance["structure_policy_application"];
    assert_eq!(
        structure_application["status"],
        "applied",
        "test-only SFP policy should apply to its exact geometry: direction={}, context={}, audit={}",
        signal_direction,
        serde_json::to_value(&structure_attribution.context).unwrap(),
        structure_application
    );
    assert_eq!(
        structure_application["policy_reference"],
        serde_json::to_value(&expected_structure_reference).unwrap()
    );
    assert_eq!(
        structure_application["source_certificate_id"], structure_policy.source_certificate_id,
        "the certificate identifier comes from the strict test-only Learning path"
    );
    assert_eq!(structure_policy.synthetic_evidence, true);
    assert_eq!(
        structure_policy.test_only_token.as_deref(),
        Some(test_only_token)
    );
    assert_eq!(
        expected_exit_provenance["stop_loss"]["source"],
        "validated_rev_sfp_structure_policy"
    );
    assert_eq!(
        expected_exit_provenance["take_profit"]["source"],
        "validated_rev_sfp_structure_policy"
    );
    assert!(
        (expected_exit_provenance["stop_loss"]["absolute_anchor_price"]
            .as_f64()
            .unwrap()
            - 98.8)
            .abs()
            < 1e-8
    );
    assert_eq!(
        expected_exit_provenance["take_profit"]["absolute_anchor_price"],
        102.0
    );
    let expected_effective_stop = revalidation_identity
        .submission_recovery_context
        .as_ref()
        .and_then(|context| context["effective_stop_loss_percent"].as_f64())
        .expect("accepted order captures its effective stop");
    let expected_effective_take_profit = revalidation_identity
        .submission_recovery_context
        .as_ref()
        .and_then(|context| context["effective_take_profit_percent"].as_f64())
        .expect("accepted order captures its effective take profit");
    assert_eq!(position.stop_loss_percent, Some(expected_effective_stop));
    assert_eq!(
        position.take_profit_percent,
        Some(expected_effective_take_profit)
    );
    let policy_entry_reference_price =
        expected_exit_provenance["structure_policy_application"]["entry_reference_price"]
            .as_f64()
            .expect("structure policy sizing records the executable entry-side reference");
    assert!(policy_entry_reference_price.is_finite() && policy_entry_reference_price > 0.0);
    let exact_structural_stop_percent =
        (policy_entry_reference_price - 98.8).abs() / policy_entry_reference_price * 100.0;
    let stop_spec = Strategy::LiveMomentum
        .parameter_specs()
        .into_iter()
        .find(|spec| spec.key.as_str() == "stop_loss_percent")
        .unwrap();
    let stop_budget_steps =
        ((exact_structural_stop_percent - stop_spec.min) / stop_spec.step).ceil();
    let structural_stop_budget_percent = stop_spec.min + stop_budget_steps * stop_spec.step;
    assert!(structural_stop_budget_percent >= exact_structural_stop_percent);
    assert!((expected_effective_stop - structural_stop_budget_percent).abs() < 1e-8);
    let initial_risk = position
        .initial_risk_reference
        .as_ref()
        .expect("real PM fill establishes the selected structural stop risk reference");
    assert_eq!(initial_risk.status, "complete");
    assert!(
        (initial_risk.stop_loss_percent.unwrap() - structural_stop_budget_percent).abs() < 1e-8
    );
    let recorded_filled_risk = initial_risk
        .quote_amount
        .expect("filled quote notional has an initial monetary-risk reference");
    let actual_filled_notional = position
        .entry_fill_links
        .iter()
        .map(|fill| fill.quantity * fill.execution_price)
        .sum::<f64>();
    assert!(actual_filled_notional.is_finite() && actual_filled_notional > 0.0);
    assert!(
        (recorded_filled_risk - actual_filled_notional * structural_stop_budget_percent / 100.0)
            .abs()
            <= 1e-6 * actual_filled_notional.max(1.0),
        "immutable initial risk must equal actual filled quote notional times the rounded-up policy stop budget: recorded={recorded_filled_risk}, notional={actual_filled_notional}, exact_anchor_percent={exact_structural_stop_percent}, budget_percent={structural_stop_budget_percent}"
    );
    let absolute_anchor_gross_risk =
        position.quantity.abs() * (position.average_entry_price - 98.8).abs();
    assert!(
        absolute_anchor_gross_risk <= recorded_filled_risk + 1e-8,
        "authorized initial risk must cover the actual absolute stop after fill/slippage"
    );
    assert_eq!(
        position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|value| value["profile_id"].as_str()),
        revalidation_identity.profile_id.as_deref(),
        "maker-fill provenance keeps the accepted revalidation profile identity"
    );
    assert_eq!(
        position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|value| value["profile_version"].as_u64()),
        revalidation_identity.profile_version,
        "maker-fill provenance keeps the accepted revalidation profile version"
    );
    assert_eq!(
        identity.episode_id,
        worker_decision["live_worker_episode_id"]
            .as_str()
            .expect("versioned worker report has a stable thesis episode ID"),
        "canonical lifecycle identity preserves the worker episode across the real PM path"
    );

    let accepted_matches_before_retry = responder
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    assert!(accepted_matches_before_retry >= 1);

    let account_wait_diagnostic = Arc::new(StdMutex::new((None, None)));
    let diagnostic_for_poll = Arc::clone(&account_wait_diagnostic);
    // Allow the asynchronous PM market-mark poller multiple source cycles to
    // refresh after the maker fill. The valuation itself remains gated by the
    // production 5s executable-mark freshness check in Position Management.
    let account_before_exit = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match crate::service_rpc::position_get("/positions/account").await {
                Ok(account) => {
                    *diagnostic_for_poll
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        (Some(account.clone()), None);
                    if account["equity_available"] == true {
                        break account;
                    }
                }
                Err(error) => {
                    *diagnostic_for_poll
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        (None, Some(error.to_string()));
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let account_before_exit = match account_before_exit {
        Ok(account) => account,
        Err(_) => {
            let (last_account, last_error) = account_wait_diagnostic
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let source_mark =
                crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
                    .await
                    .ok();
            let operational_positions =
                crate::service_rpc::position_get("/positions/operational?source=auto")
                    .await
                    .ok();
            let source_mark_age_ms = source_mark
                .as_ref()
                .and_then(|mark| mark["updated_at_ms"].as_u64())
                .map(|updated_at| state.now_ms().saturating_sub(updated_at));
            panic!(
                "PM account equity did not become available after maker fill; last_account={last_account:#?}, last_error={last_error:?}, operational_positions={operational_positions:#?}, source_mark={source_mark:#?}, source_mark_age_ms={source_mark_age_ms:?}"
            );
        }
    };
    assert_eq!(account_before_exit["equity_available"], true);

    let protected_hold = maybe_exit_auto_position(&state).await.unwrap();
    assert!(
        protected_hold.is_none(),
        "a quote above the protective trigger should arm protection without closing the entry"
    );
    let barriers = crate::service_rpc::position_get("/positions/barriers")
        .await
        .expect("real PM should return the armed protective barrier");
    let account_snapshot = crate::service_rpc::position_get("/positions/account")
        .await
        .ok();
    let market_mark_at_arming =
        crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .ok();
    let market_mark_age_ms = market_mark_at_arming
        .as_ref()
        .and_then(|mark| mark["updated_at_ms"].as_u64())
        .map(|updated_at| state.now_ms().saturating_sub(updated_at));
    let arming_state = {
        let settings = state.settings.lock().await;
        let position = &settings.strategy_positions["BTC-USDT"]["live-momentum"];
        let trigger_override = profile_protective_barrier_target_return_percent(position)
            .and_then(|target| profile_trigger_override(position, target))
            .map(|override_| {
                serde_json::json!({
                    "trigger_price":override_.trigger_price,
                    "reason":override_.reason,
                    "policy_source":override_.policy_source,
                })
            });
        serde_json::json!({
            "last_risk_note": settings.last_risk_note,
            "enabled": state.enabled.load(std::sync::atomic::Ordering::Relaxed),
            "position_quantity": position.quantity,
            "position_average_entry_price": position.average_entry_price,
            "position_initial_risk_reference": position.initial_risk_reference,
            "position_entry_fill_links": position.entry_fill_links,
            "position_stop_loss_percent": position.stop_loss_percent,
            "position_take_profit_percent": position.take_profit_percent,
            "position_lifecycle_identity": position.lifecycle_identity,
            "position_exit_parameter_provenance": position.exit_parameter_provenance,
            "structure_policy_trigger_override": trigger_override,
            "position_protective_stops": position.protective_stops,
            "stop_orders": settings.orders.iter()
                .filter(|order| order.purpose == "stop-loss")
                .map(|order| serde_json::json!({
                    "status": order.status,
                    "reason": order.failure_reason,
                    "execution_order_id": order.execution_order_id,
                }))
                .collect::<Vec<_>>(),
            "account_snapshot": account_snapshot.clone(),
            "market_mark_age_ms": market_mark_age_ms,
        })
    };
    let protective_barrier = barriers
        .as_array()
        .unwrap()
        .iter()
        .find(|barrier| {
            barrier["source"] == "auto"
                && barrier["parent_order_id"]
                .as_str()
                    .is_some_and(|value| value.starts_with("auto-stop-"))
                && barrier["status"] == "armed"
        })
        .unwrap_or_else(|| {
            panic!(
                "production exit maintenance did not leave an armed PM stop: barriers={barriers:#}, position={arming_state}, account_snapshot={account_snapshot:#?}, market_mark={market_mark_at_arming:#?}, market_mark_age_ms={market_mark_age_ms:?}"
            )
        });
    assert_eq!(protective_barrier["trigger_direction"], "below");
    let barrier_id = protective_barrier["id"]
        .as_str()
        .expect("PM barrier has a stable ID")
        .to_owned();
    let trigger_price = protective_barrier["trigger_price"]
        .as_f64()
        .expect("PM barrier has a finite trigger price");
    assert!(trigger_price.is_finite() && trigger_price > 0.0);
    assert!(
        (trigger_price - 98.8).abs() < 1e-5,
        "PM must arm the selected absolute structural stop only after its initial-risk authorization: trigger={trigger_price}, state={arming_state}"
    );
    let mark_before_rally =
        crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .expect("Paper Exchange exposes the current persisted source mark");
    let source_cursor_before_rally = mark_before_rally["source_cursor"]
        .as_u64()
        .expect("pre-rally market mark has a source cursor");
    let favorable_bid = position.average_entry_price + 0.75;
    let favorable_ask = favorable_bid + 0.02;
    assert!(favorable_bid > trigger_price);
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((favorable_bid, favorable_ask));
    let mut last_favorable_mark_error = None;
    // Sampled durable marks arrive on a 10-second cadence; keep the 5-second
    // freshness gate intact and allow one full sample interval for the next
    // source-backed quote after a controlled price change.
    let favorable_mark = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let mark = match crate::service_rpc::execution_get(
                "/internal/market-mark?symbol=BTC-USDT",
            )
            .await
            {
                Ok(mark) => mark,
                Err(error)
                    if error.to_string().contains("status 503")
                        && error
                            .to_string()
                            .contains("No fresh market mark for BTC-USDT") =>
                {
                    last_favorable_mark_error = Some(error.to_string());
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                Err(error) => panic!("Paper Exchange mark request failed: {error}"),
            };
            let mark_time = mark["updated_at_ms"].as_u64();
            let controlled_now = paper_clock.load(Ordering::Acquire);
            let freshness_bound = mark["symbol_freshness"]["max_age_ms"].as_u64();
            let source_is_fresh = mark["symbol"] == "BTC-USDT"
                && mark["source_system"] == "paper_exchange.market_data_cache"
                && mark["source_epoch"]
                .as_str()
                    .is_some_and(|epoch| !epoch.trim().is_empty())
                && mark["source_record_id"]
                .as_str()
                    .is_some_and(|record_id| !record_id.trim().is_empty())
                && mark["symbol_freshness"]["contract_version"] == 1
                && mark["symbol_freshness"]["state"] == "fresh"
                && mark_time.zip(freshness_bound).is_some_and(|(timestamp, max_age)| {
                    timestamp <= controlled_now
                        && controlled_now.saturating_sub(timestamp) <= max_age
                });
            if source_is_fresh
                && mark["source_cursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > source_cursor_before_rally)
                && mark["bid"].as_f64() == Some(favorable_bid)
                && mark["ask"].as_f64() == Some(favorable_ask)
            {
                break mark;
    }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "favorable quote should advance a fresh persisted source cursor; last_mark_error={last_favorable_mark_error:?}"
        )
    });
    assert_eq!(favorable_mark["bid"], favorable_bid);
    assert_eq!(favorable_mark["ask"], favorable_ask);

    // The first cycle records the favorable executable mark and activates the
    // entry-captured trailing policy. A second cycle runs existing protection
    // maintenance, which must amend the real PM barrier before any crossing.
    let favorable_observation = maybe_exit_auto_position(&state).await.unwrap();
    assert!(
        favorable_observation.is_none(),
        "a favorable mark activates trailing protection without closing the position"
    );
    let trailing_maintenance = maybe_exit_auto_position(&state).await.unwrap();
    assert!(
        trailing_maintenance.is_none(),
        "trailing maintenance must retain the open position"
    );
    let adjusted_barriers = crate::service_rpc::position_get("/positions/barriers")
        .await
        .expect("real PM should return the adjusted trailing barrier");
    let adjustment_state = {
        let settings = state.settings.lock().await;
        let position = &settings.strategy_positions["BTC-USDT"]["live-momentum"];
        serde_json::json!({
            "last_risk_note": settings.last_risk_note,
            "position_quantity": position.quantity,
            "position_lifecycle_identity": position.lifecycle_identity,
            "position_protective_stops": position.protective_stops,
            "position_exit_parameter_provenance": position.exit_parameter_provenance,
            "position_trailing_peak": position.trailing_peak_return_percent,
            "position_breakeven_activated": position.breakeven_protection_activated,
            "position_stop_loss_percent": position.stop_loss_percent,
        })
    };
    let mark_at_adjustment =
        crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .expect("Paper Exchange exposes the current sourced mark during stop adjustment");
    let adjusted_barrier = adjusted_barriers
        .as_array()
        .unwrap()
        .iter()
        .find(|barrier| barrier["id"] == barrier_id && barrier["status"] == "armed")
        .unwrap_or_else(|| {
            panic!(
                "trailing protection barrier missing or no longer armed: expected_id={barrier_id}, barriers={adjusted_barriers:#}, position={adjustment_state}, market_mark={mark_at_adjustment}"
            )
        });
    let trailing_trigger = adjusted_barrier["trigger_price"]
        .as_f64()
        .expect("adjusted trailing barrier has a finite trigger");
    let trailing_position_diagnostics = {
        let settings = state.settings.lock().await;
        let position = &settings.strategy_positions["BTC-USDT"]["live-momentum"];
        let protection_target = profile_protective_barrier_target_return_percent(position);
        let trigger_override = protection_target
            .and_then(|target| profile_trigger_override(position, target))
            .map(|override_| {
                serde_json::json!({
                    "trigger_price": override_.trigger_price,
                    "reason": override_.reason,
                    "profile_id": override_.profile_id,
                    "profile_version": override_.profile_version,
                    "policy_source": override_.policy_source,
                })
            });
        serde_json::json!({
            "trailing_peak_return_percent": position.trailing_peak_return_percent,
            "breakeven_protection_activated": position.breakeven_protection_activated,
            "strategy_parameters": position.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters")),
            "exit_parameter_provenance": position.exit_parameter_provenance,
            "lifecycle_profile_id": position.lifecycle_identity.as_ref().and_then(|identity| identity.profile_id.as_deref()),
            "lifecycle_profile_version": position.lifecycle_identity.as_ref().and_then(|identity| identity.profile_version),
            "protective_stops": position.protective_stops.iter().map(|stop| &stop.barrier_id).collect::<Vec<_>>(),
            "last_risk_note": settings.last_risk_note,
            "protection_target": protection_target.map(|target| serde_json::json!({
                "net_return_percent": target.net_return_percent,
                "reason": target.reason,
            })),
            "trigger_override": trigger_override,
            "last_mark_timestamp_ms": position.last_mark_timestamp_ms,
        })
    };
    assert_eq!(
        trailing_position_diagnostics["breakeven_protection_activated"], true,
        "the same executable favorable path must activate the captured breakeven threshold"
    );
    assert!(
        trailing_position_diagnostics["trailing_peak_return_percent"]
            .as_f64()
            .is_some_and(|peak| peak >= 0.30),
        "captured trailing activation is reached by the source-backed path"
    );
    assert!(
        trailing_trigger > trigger_price,
        "trailing trigger was not amended: old={trigger_price}, new={trailing_trigger}, virtual_now_ms={}, favorable_mark={}, pm_barrier={}, position={trailing_position_diagnostics}",
        state.now_ms(),
        favorable_mark,
        adjusted_barrier,
    );
    assert!(trailing_trigger < favorable_bid);
    let trailing_adjustment = adjusted_barrier["trigger_adjustments"]
        .as_array()
        .and_then(|adjustments| adjustments.last())
        .expect("PM retains the real trailing trigger adjustment");
    assert_eq!(trailing_adjustment["reason"], "trailing-stop");
    assert_eq!(
        trailing_adjustment["profile_id"],
        revalidation_identity.profile_id.as_deref().unwrap()
    );
    assert_eq!(
        trailing_adjustment["profile_version"],
        revalidation_identity.profile_version.unwrap()
    );

    let mark_before_cross =
        crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .expect("Paper Exchange exposes the current persisted favorable mark");
    let source_cursor_before_cross = mark_before_cross["source_cursor"]
        .as_u64()
        .expect("pre-cross market mark has a source cursor");
    let exit_bid = trailing_trigger - 0.10;
    let exit_ask = exit_bid + 0.02;
    assert!(exit_bid > trigger_price && exit_ask >= exit_bid);
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((exit_bid, exit_ask));
    let mut last_crossed_mark_error = None;
    let crossed_mark = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let mark = match crate::service_rpc::execution_get(
                "/internal/market-mark?symbol=BTC-USDT",
                )
            .await
            {
                Ok(mark) => mark,
                Err(error)
                    if error.to_string().contains("status 503")
                        && error
                            .to_string()
                            .contains("No fresh market mark for BTC-USDT") =>
                {
                    last_crossed_mark_error = Some(error.to_string());
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                Err(error) => panic!("Paper Exchange mark request failed: {error}"),
    };
            let mark_time = mark["updated_at_ms"].as_u64();
            let controlled_now = paper_clock.load(Ordering::Acquire);
            let freshness_bound = mark["symbol_freshness"]["max_age_ms"].as_u64();
            let source_is_fresh = mark["symbol"] == "BTC-USDT"
                && mark["source_system"] == "paper_exchange.market_data_cache"
                && mark["source_epoch"]
                    .as_str()
                    .is_some_and(|epoch| !epoch.trim().is_empty())
                && mark["source_record_id"]
                    .as_str()
                    .is_some_and(|record_id| !record_id.trim().is_empty())
                && mark["symbol_freshness"]["contract_version"] == 1
                && mark["symbol_freshness"]["state"] == "fresh"
                && mark_time.zip(freshness_bound).is_some_and(|(timestamp, max_age)| {
                    timestamp <= controlled_now
                        && controlled_now.saturating_sub(timestamp) <= max_age
                });
            if source_is_fresh
                && mark["source_cursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > source_cursor_before_cross)
                && mark["bid"]
                    .as_f64()
                    .is_some_and(|bid| bid <= trailing_trigger)
                && mark["ask"].as_f64().is_some_and(|ask| ask >= exit_bid)
            {
                break mark;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "trailing crossing should advance a fresh persisted source cursor; last_mark_error={last_crossed_mark_error:?}"
    )
    });
    assert_eq!(crossed_mark["bid"], exit_bid);
    assert_eq!(crossed_mark["ask"], exit_ask);

    let filled_barrier_result = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let barriers = crate::service_rpc::position_get("/positions/barriers")
                .await
                .expect("real PM should keep the barrier ledger readable");
            let status = barriers
                .as_array()
                .unwrap()
                .iter()
                .find(|barrier| barrier["id"] == barrier_id)
                .and_then(|barrier| barrier["status"].as_str());
            if status == Some("filled") {
                break barriers;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let filled_barrier = match filled_barrier_result {
        Ok(barriers) => barriers,
        Err(_) => {
            let current = crate::service_rpc::position_get("/positions/barriers")
                .await
                .unwrap_or_else(|error| serde_json::json!({"read_error":error.to_string()}));
            panic!(
                "PM's production barrier worker should execute the trailing-protection crossing; current={current}"
            );
        }
    };
    let barrier_fill = filled_barrier
        .as_array()
        .unwrap()
        .iter()
        .find(|barrier| barrier["id"] == barrier_id)
        .unwrap();
    assert_eq!(
        barrier_fill["trigger_adjustments"]
            .as_array()
            .and_then(|adjustments| adjustments.last())
            .and_then(|adjustment| adjustment["reason"].as_str()),
        Some("trailing-stop")
    );
    assert_eq!(barrier_fill["filled_quantity"], position.quantity.abs());
    assert!(barrier_fill["average_execution_price"].as_f64().is_some());
    let reconciled_exit = maybe_exit_auto_position(&state).await.unwrap();
    assert!(reconciled_exit.is_none());
    let main_lifecycle_matches_after_exit = responder
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    assert_eq!(
        main_lifecycle_matches_after_exit,
        accepted_matches_before_retry + 1,
        "the main lifecycle's stop adds exactly one match before paired REV-SFP runs"
    );
    {
        let settings = state.settings.lock().await;
        let reset = settings
            .strategy_episode_reset_generations
            .values()
            .find(|reset| {
                reset.symbol == entry_order.symbol
                    && reset.strategy == strategy_key
                    && reset.profile_id == identity.profile_id.as_deref().unwrap_or_default()
            })
            .expect("fully filled closing stop advances the durable thesis reset");
        assert_eq!(reset.generation, 1);
        assert_eq!(
            reset.last_reset_episode_id.as_deref(),
            Some(identity.episode_id.as_str())
        );
    }

    let post_exit_tracker = {
        let settings = state.settings.lock().await;
        settings
            .post_exit_observations
            .iter()
            .find(|observation| observation["decision_id"] == decision_id)
            .cloned()
            .unwrap_or_else(|| {
                panic!(
                    "the real protective close persists a post-exit observation tracker; expected_trade_id={}, current={:?}",
                    identity.trade_id,
                    settings.post_exit_observations.iter().map(|item| (item["event_id"].clone(), item["decision_id"].clone(), item["canonical_lifecycle_identity"].clone())).collect::<Vec<_>>()
                )
            })
    };
    assert_eq!(post_exit_tracker["reason"], "trailing-stop");
    assert_eq!(
        post_exit_tracker["canonical_lifecycle_identity"]["trade_id"],
        identity.trade_id
    );
    assert_ne!(
        post_exit_tracker["canonical_identity_status"], "complete",
        "fixture's mismatched position/canonical lineage must remain uncertified"
    );
    let post_exit_event_id = post_exit_tracker["event_id"]
        .as_str()
        .expect("source event has a durable event identity")
        .to_owned();
    let tracker_exit_at_ms = post_exit_tracker["exit_timestamp_ms"]
        .as_u64()
        .expect("real close initializes the post-exit clock");
    let tracker_observe_at_ms = post_exit_tracker["observe_at_ms"]
        .as_u64()
        .expect("real close retains the observation deadline");
    assert_eq!(
        tracker_observe_at_ms,
        tracker_exit_at_ms + 60 * 60 * 1_000,
        "real protective exits retain the configured 60-minute Learning horizon"
    );
    assert!(post_exit_tracker.get("price_path").is_none());
    assert!(post_exit_tracker.get("quote_path_evidence").is_none());
    assert!(post_exit_tracker.get("next_sample_at_ms").is_none());

    let before_horizon =
        collect_due_post_exit_observations_with_clock(&state, || tracker_exit_at_ms).await;
    before_horizon.expect("schedule-only post-exit worker should be healthy");
    {
        let settings = state.settings.lock().await;
        assert!(
            settings
                .post_exit_observations
                .iter()
                .any(|item| item["event_id"] == post_exit_event_id),
            "Learning Off retains the durable post-exit observation for later delivery"
        );
        assert!(
            !settings
                .exit_timing_feedback_outbox
                .iter()
                .any(|item| { item["event_id"] == post_exit_event_id })
        );
    }

    // Resume Learning in observation-only/manual mode after the financial
    // lifecycle is committed. The retained tracker can now advance to the
    // durable feedback outbox without approving or activating policy.
    unsafe {
        std::env::set_var("LEARNING_RSOCKET_URL", &exchange_endpoint);
    }
    let enabled_control = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Put,
        "/runtime-control",
        Some(serde_json::json!({
            "learning_enabled": true,
            "observation_only": true,
            "promotion_approval_mode": "manual"
        })),
    )
    .await
    .expect("Learning control resumes through its durable API");
    assert_eq!(enabled_control.status, 200);
    {
        let mut settings = state.settings.lock().await;
        settings.learning_enabled = true;
        settings.learning_observation_only = true;
        settings.promotion_approval_mode = "manual".into();
    }

    collect_due_post_exit_observations_with_clock(&state, || tracker_observe_at_ms)
        .await
        .expect("due post-exit lifecycle queues path-free candle-learning feedback");
    let durable_settings = state.settings.lock().await.clone();
    assert!(durable_settings.post_exit_observations.iter().all(|item| {
        item.get("price_path").is_none() && item.get("quote_path_evidence").is_none()
    }));
    let feedback = durable_settings
        .exit_timing_feedback_outbox
        .iter()
        .find(|item| item["event_id"] == post_exit_event_id)
        .unwrap_or_else(|| panic!("the closed trade's learning event is durable; expected={post_exit_event_id}; tracker_event={}; observe_at={tracker_observe_at_ms}; histories={:?}; outbox={:?}", post_exit_tracker["event_id"], durable_settings.post_exit_adaptation_history.iter().map(|item| item["event_id"].clone()).collect::<Vec<_>>(), durable_settings.exit_timing_feedback_outbox.iter().map(|item| item["event_id"].clone()).collect::<Vec<_>>()));
    let learning_event = durable_settings
        .post_exit_adaptation_history
        .iter()
        .find(|item| item["event_id"] == post_exit_event_id)
        .expect("full path-free learning event accompanies the delivery receipt");
    assert_eq!(learning_event["trade_id"], post_exit_tracker["trade_id"]);
    assert_eq!(
        learning_event["canonical_lifecycle_identity"]["trade_id"], identity.trade_id,
        "source identity remains separate from the incomplete trade attribution"
    );
    assert_ne!(learning_event["lineage_status"], "complete");
    assert_eq!(
        learning_event["exit_return_percent"],
        post_exit_tracker["exit_return_percent"]
    );
    assert_eq!(learning_event["horizon_ms"], 60 * 60 * 1_000);
    assert!(learning_event.get("post_exit_return_percent").is_none());
    assert!(learning_event.get("price_path").is_none());

    persist_durable_settings_snapshot(&sqlite_path, &durable_settings)
        .expect("path-free exit-learning outbox persists to isolated AutoTrader database");
    let restarted_auto_trader = read_settings_database(&sqlite_path)
        .unwrap()
        .expect("durable AutoTrader snapshot supports restart recovery");
    assert!(
        restarted_auto_trader
            .exit_timing_feedback_outbox
            .iter()
            .any(|item| item["event_id"] == post_exit_event_id)
    );
    assert!(
        restarted_auto_trader
            .post_exit_observations
            .iter()
            .all(|item| {
                item.get("price_path").is_none() && item.get("quote_path_evidence").is_none()
            })
    );
    assert_eq!(
        restarted_auto_trader
            .canonical_lifecycle_links
            .get(&decision_id)
            .expect("source identity survives AutoTrader restart")
            .trade_id,
        identity.trade_id
    );

    let closed_excursion_summary = {
        let database_path = settings_database_path(&sqlite_path);
        persist_durable_settings_snapshot(&database_path, &durable_settings)
            .expect("the production settings database path persists the closed excursion summary");
        read_closed_trade_excursion_summaries(&database_path, &[identity.trade_id.clone()])
            .expect("closed trade excursion summaries read from the exact AutoTrader SQLite store")
    };
    let mut closed_activity_row = vec![serde_json::json!({
        "status":"Closed",
        "provenance":{"tradeId":identity.trade_id}
    })];
    attach_closed_excursion_summaries(
        &mut closed_activity_row,
        &closed_excursion_summary,
        &BTreeMap::new(),
    );
    assert!(closed_activity_row[0]["lifetimeExcursionEvidence"].is_object());
    assert!(closed_activity_row[0]["grossMfePercent"].is_null());
    assert!(closed_activity_row[0]["grossMaePercent"].is_null());
    assert_eq!(
        closed_activity_row[0]["lifetimeExcursionEvidence"]["complete"], false,
        "missing live extrema stay explicitly incomplete instead of being reconstructed from retired paths"
    );
    assert_eq!(
        closed_activity_row[0]["extendedObservation"]["status"],
        "unavailable"
    );
    assert_eq!(
        closed_activity_row[0]["extendedObservation"]["sampleCount"], 0,
        "retired post-exit quote paths are not reconstructed"
    );

    let trades_response = crate::service_rpc::position_request("GET", "/positions/trades", None)
        .await
        .unwrap();
    assert_eq!(trades_response.status, 200);
    let trades = trades_response.body["trades"]
        .as_array()
        .expect("real PM trade ledger response");
    assert!(
        trades.len() >= 2,
        "entry and exit fills must be in PM SQLite ledger"
    );
    let lifecycle_trades = trades
        .iter()
        .filter(|trade| trade["lifecycle"]["trade_id"] == identity.trade_id)
        .collect::<Vec<_>>();
    assert!(
        lifecycle_trades.len() >= 2,
        "both fills retain canonical linkage"
    );
    let fill_ids = lifecycle_trades
        .iter()
        .map(|trade| {
            trade["fill_id"]
                .as_str()
                .filter(|fill_id| fill_id.starts_with("pm-fill:v1:"))
                .expect("PM linked fills have a versioned allocator ID")
                .to_owned()
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        fill_ids.len(),
        lifecycle_trades.len(),
        "each persisted lifecycle fill has its own stable ID"
    );
    let ingress_clock_at_reconciliation = current_time_ms();
    let paper_clock_at_reconciliation = paper_clock.load(Ordering::Acquire);
    assert!(
        paper_clock_at_reconciliation.saturating_sub(initial_paper_timestamp_ms) < 60_000,
        "controlled feed advanced beyond its bounded lifecycle window: initial={initial_paper_timestamp_ms}, paper_now={paper_clock_at_reconciliation}, ingress_now={ingress_clock_at_reconciliation}"
    );
    assert!(
        paper_clock_at_reconciliation <= ingress_clock_at_reconciliation,
        "controlled settlement source timestamps must not be future-dated to Learning: paper_now={paper_clock_at_reconciliation}, ingress_now={ingress_clock_at_reconciliation}"
    );
    assert!(
        ingress_clock_at_reconciliation.saturating_sub(paper_clock_at_reconciliation) <= 5_000,
        "controlled source clock drift must remain within PM's five-second mark freshness bound: paper_now={paper_clock_at_reconciliation}, ingress_now={ingress_clock_at_reconciliation}"
    );
    let reconciliation = crate::service_rpc::position_get(&format!(
        "/positions/closed-trade-reconciliation?trade_id={}",
        identity.trade_id
    ))
    .await
    .expect("PM can query exact Paper Exchange settlement rows for the closed trade");
    assert_eq!(
        reconciliation["status"], "reconciled",
        "independent PM/Paper reconciliation failed: {reconciliation:#}"
    );
    let receipt = &reconciliation["receipt"];
    assert!(serde_json::to_vec(receipt).unwrap().len() <= 8 * 1024);
    assert_eq!(receipt["status"], "reconciled");
    assert_eq!(receipt["canonical_trade_id"], identity.trade_id);
    assert_eq!(receipt["episode_id"], identity.episode_id);
    assert_eq!(receipt["opportunity_id"], identity.opportunity_id);
    assert!(
        receipt["match_ledger_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert!(
        receipt["financial_evidence_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert!(
        receipt["observed_max_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
    );
    assert_eq!(
        receipt["entry_fill_ids"].as_array().unwrap().len()
            + receipt["exit_fill_ids"].as_array().unwrap().len(),
        lifecycle_trades.len(),
        "receipt binds every PM lifecycle fill to one settled PEx execution"
    );
    assert_eq!(
        receipt["fills"].as_array().unwrap().len(),
        lifecycle_trades.len()
    );
    for fill in receipt["fills"].as_array().unwrap() {
        assert!(fill["pm_fee_amount"].as_f64().is_some_and(f64::is_finite));
        assert_eq!(fill["pm_fee_amount"], fill["paper_exchange_fee_amount"]);
        assert_eq!(fill["pm_fee_currency"], fill["paper_exchange_fee_currency"]);
        assert_eq!(fill["settlement_event"]["event_type"], "settled_execution");
        assert_eq!(
            fill["settlement_event"]["execution_id"],
            fill["paper_exchange_execution_id"]
        );
        assert_eq!(
            fill["settlement_event"]["event_id"],
            fill["settlement_source_event_id"]
        );
        assert_eq!(
            fill["settlement_event"]["fee_schedule_id"],
            fill["fee_schedule_id"]
        );
        assert_eq!(fill["fee_schedule_event"]["event_type"], "fee_schedule");
        assert_eq!(
            fill["fee_schedule_event"]["fee_schedule_version"],
            fill["fee_schedule_version"]
        );
        assert_eq!(
            fill["fee_schedule_event"]["event_id"],
            fill["fee_schedule_source_event_id"]
        );
        assert!(
            fill["settlement_source_record_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
        assert!(
            fill["fee_schedule_source_record_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
    }
    let receipt_fills = receipt["fills"].as_array().unwrap();
    let entry_fill = receipt_fills
        .iter()
        .find(|fill| fill["role"] == "entry")
        .expect("closed-trade receipt identifies the entry settlement");
    let exit_fill = receipt_fills
        .iter()
        .find(|fill| fill["role"] == "exit")
        .expect("closed-trade receipt identifies the protective exit settlement");
    assert_eq!(
        entry_fill["settlement_event"]["execution_origin"], "market_match",
        "bounded IOC entry must settle through Paper Exchange's sourced market match"
    );
    assert_eq!(
        exit_fill["settlement_event"]["execution_origin"], "protective_barrier",
        "the PM barrier worker must settle its triggered protective market order"
    );
    let absent_reconciliation = crate::service_rpc::position_get(
        "/positions/closed-trade-reconciliation?trade_id=fixture-no-such-trade",
    )
    .await
    .unwrap();
    assert_eq!(absent_reconciliation["status"], "unavailable");
    assert!(absent_reconciliation["receipt"].is_null());
    for trade in lifecycle_trades {
        assert_eq!(
            trade["lifecycle"]["opportunity_id"],
            identity.opportunity_id
        );
        assert_eq!(trade["lifecycle"]["episode_id"], identity.episode_id);
        assert_eq!(trade["lifecycle"]["trade_id"], identity.trade_id);
        assert_eq!(
            trade["lifecycle"]["profile_id"].as_str(),
            identity.profile_id.as_deref()
        );
        assert_eq!(
            trade["lifecycle"]["profile_hash"].as_str(),
            identity.profile_hash.as_deref()
        );
        assert_eq!(
            trade["lifecycle"]["profile_version"].as_u64(),
            identity.profile_version
        );
        assert_eq!(
            trade["lifecycle"]["execution_mode"],
            identity.execution_mode
        );
        assert_eq!(trade["lifecycle"]["source"], identity.source);
    }

    let trade_outcome = {
        let settings = state.settings.lock().await;
        settings
            .feedback_outbox
            .iter()
            .find(|event| {
                matches!(
                    event,
                    FeedbackEvent::TradeOutcome { trade_id: Some(trade_id), .. }
                        if trade_id == &identity.trade_id
                )
            })
            .cloned()
            .expect("closed trade should queue canonical Learning outcome")
    };
    let learning_payload = serde_json::to_value(&trade_outcome).unwrap();
    assert!(serde_json::to_vec(&learning_payload).unwrap().len() <= 16 * 1024);
    assert_eq!(
        learning_payload["replay_context"]["lineage"]["structure_policy_reference"],
        serde_json::to_value(&expected_structure_reference).unwrap(),
        "outcome feedback carries the exact test-only selected policy reference"
    );
    assert_eq!(
        learning_payload["replay_context"]["lineage"]["structure_attribution"],
        serde_json::to_value(&structure_attribution).unwrap()
    );
    assert_eq!(
        learning_payload["replay_context"]["lineage"]["independent_reconciliation"]["status"],
        "reconciled",
        "the exact PM/PEx receipt reaches the durable Learning handoff"
    );
    let learning_result = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Post,
        "/feedback",
        Some(learning_payload.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        learning_result.status, 200,
        "Learning rejected outcome: {}; payload={learning_payload}",
        learning_result.body
    );
    assert_eq!(learning_result.body["accepted"], true);
    let snapshot_after_feedback = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/decision-snapshot",
        None,
    )
    .await
    .unwrap();
    assert!(
        snapshot_after_feedback.body["structure_policies"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "synthetic mechanism feedback must not create a Learning policy or certificate"
    );
    assert_eq!(learning_result.body["duplicate"], false);
    let event_id = match &trade_outcome {
        FeedbackEvent::TradeOutcome { event_id, .. } => event_id.clone(),
        _ => unreachable!("fixture outcome must be a TradeOutcome"),
    };
    let replay_path = format!("/strategy-replays/{event_id}");
    let replay = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        &replay_path,
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay.status, 200);
    assert_eq!(replay.body["trade_id"], identity.trade_id);
    assert_eq!(replay.body["opportunity_id"], identity.opportunity_id);
    assert_eq!(replay.body["episode_id"], identity.episode_id);
    assert_eq!(
        replay.body["context"]["lineage"]["independent_reconciliation"]["status"], "reconciled",
        "Learning persists the independently validated PM/Paper receipt with the replay"
    );
    assert_eq!(
        replay.body["context"]["lineage"]["independent_reconciliation"]["canonical_trade_id"],
        identity.trade_id
    );
    assert_eq!(
        replay.body["context"]["lineage"]["independent_reconciliation"]["entry_fill_ids"],
        learning_payload["replay_context"]["lineage"]["independent_reconciliation"]["entry_fill_ids"]
    );

    let learning_evidence_requests = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/evidence-requests",
        None,
    )
    .await
    .unwrap();
    assert_eq!(learning_evidence_requests.status, 200);
    assert_eq!(
        learning_evidence_requests.body["total_count"], 0,
        "the precomputed lifecycle fixture does not invent a targeted Scout request"
    );
    let learning_evidence_gains = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/evidence-gains",
        None,
    )
    .await
    .unwrap();
    assert_eq!(learning_evidence_gains.status, 200);
    assert!(
        learning_evidence_gains.body["records"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|record| record["outcome_event_id"] != learning_payload["event_id"]),
        "strict trades without a targeted Scout request update trade Learning but must not fabricate Scout evidence-gain records"
    );
    let replay_context = &learning_payload["replay_context"];
    let lineage = &replay_context["lineage"];
    let receipt = &lineage["independent_reconciliation"];
    assert_eq!(receipt["status"], "reconciled");

    let learning_snapshot = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/decision-snapshot",
        None,
    )
    .await
    .unwrap();
    assert_eq!(learning_snapshot.status, 200);
    let profile_id = learning_payload["profile_id"]
        .as_str()
        .expect("closed trade retains its exact profile key");
    let return_percent = learning_payload["net_return_percent"]
        .as_f64()
        .expect("closed trade has its measured return");
    let context_returns = learning_snapshot.body["recent_profile_context_returns"]
        .as_object()
        .expect("Learning decision snapshot includes persisted profile context returns");
    assert!(
        context_returns
            .iter()
            .filter(|(key, _)| key.starts_with(&format!("{profile_id}|")))
            .flat_map(|(_, values)| values.as_array().into_iter().flatten())
            .any(|sample| sample[1]
                .as_f64()
                .is_some_and(|value| (value - return_percent).abs() <= 1e-12)),
        "the reconciled trade is visible to a subsequent profile-context decision snapshot"
    );

    // Run both experimental arms through the real assignment handler while
    // reusing this test's actual FeedHandlers, Paper Exchange, PM and Learning
    // services. They share one source opportunity/action pair and execute
    // sequentially so their position exposure never overlaps.
    // Isolate this opportunity family from the unrelated preceding lifecycle's
    // completed strategy budget and cooldown while using the same production
    // assignment handler and shared PM/Paper account.
    let mut pair_state = benchmark_precomputed_ingress_state("real-pm-revsfp-pair");
    artifact_cleanup.add(pair_state.settings_path.clone());
    let pair_clock = Arc::clone(&paper_clock);
    pair_state.benchmark_clock = Some(Arc::new(move || pair_clock.load(Ordering::Acquire)));
    pair_state.settings_path = unique_path("real-pm-revsfp-pair");
    pair_state.dated_carry_path = unique_path("real-pm-revsfp-pair-carry");
    artifact_cleanup.add(pair_state.settings_path.clone());
    artifact_cleanup.add(pair_state.dated_carry_path.clone());
    {
        let prior_settings = state.settings.lock().await.clone();
        let mut pair_settings = pair_state.settings.lock().await;
        // The composed test resumes Learning explicitly after the strict
        // lifecycle check so its independent paired-Scout phase continues to
        // exercise the existing On behavior.
        pair_settings.learning_enabled = true;
        pair_settings.learning_observation_only = true;
        pair_settings.promotion_approval_mode = "manual".into();
        pair_settings.learned_profiles = prior_settings.learned_profiles;
        pair_settings.learned_walk_forward_evidence = prior_settings.learned_walk_forward_evidence;
        pair_settings.learned_exit_protection_policies =
            prior_settings.learned_exit_protection_policies;
    }
    let mut pair_dashboard = versioned_lifecycle_dashboard(700_201, "revsfp-paired-700201");
    let mut pair_signal = pair_dashboard.best.remove(0);
    // Preserve the source event's exact timestamp. The paired arm clocks are
    // seeded from this common decision instant and then advance independently.
    let pair_now_ms = current_time_ms();
    assert!(pair_signal.timestamp <= pair_now_ms);
    prepare_strict_lifecycle_signal(&mut pair_signal);
    // This fixture exercises the long SFP branch; source levels, action
    // geometry, execution side, and deterministic crossing quotes must agree.
    pair_signal.direction = "bullish".into();
    pair_signal.score = pair_signal.score.abs();
    let mut pair_parameters = trailing_profile_parameters.clone();
    pair_parameters = strategy::effective_parameter_values(
        Strategy::LiveMomentum,
        "BTC-USDT",
        &pair_parameters,
        &BTreeMap::new(),
        None,
    );
    pair_parameters.insert("scout_minimum_walk_forward_samples".into(), 3.0);
    pair_parameters.insert("scout_maximum_evidence_age_seconds".into(), 604_800.0);
    let pair_profile_id = strategy::profile_id("BTC-USDT", "live-momentum", &pair_parameters);
    let source_event_id = "insights-event:v1:sha256:revsfp-paired-700201";
    let source_identity = strategy::LiveStrategyEventIdentity::for_thesis(
        source_event_id,
        Strategy::LiveMomentum,
        "BTC-USDT",
        &pair_profile_id,
        &pair_signal.direction,
        None,
    );
    {
        let decision = pair_signal
            .strategy_decision
            .get_or_insert_with(|| serde_json::json!({}));
        decision["strategy_parameters"] = serde_json::json!(pair_parameters);
        decision["learning_profile_id"] = serde_json::json!(pair_profile_id);
        decision["learning_profile_version"] = serde_json::json!(1);
        decision["source_insight_event_id"] = serde_json::json!(source_event_id);
        decision["live_worker_event_id"] = serde_json::json!(source_identity.event_id);
        decision["live_worker_event_identity_version"] =
            serde_json::json!(source_identity.schema_version);
        decision["live_worker_episode_id"] = serde_json::json!(source_identity.episode_id);
    }
    let detector_parameters = BTreeMap::from([
        ("lookback_bars".to_owned(), 20.0),
        ("penetration_atr_max".to_owned(), 0.25),
    ]);
    let detector_parameters_sha256 =
        strategy::StructureAttribution::parameters_sha256_for(&detector_parameters)
            .strip_prefix("sha256:")
            .expect("projection stores the digest without the schema prefix")
            .to_owned();
    let projection_timestamp_ms = pair_signal.timestamp;
    pair_signal.candle_reversals = serde_json::from_value(serde_json::json!([{
        "detector_id":"REV-SFP:v1",
        "result":"match",
        "direction":pair_signal.direction,
        "timeframe_ms":60000,
        "availability":"available",
        "market_stream_status":"continuous",
        "volume_status":"complete",
        "gap_count":0,
        "rejected_out_of_order":0,
        "restart_generation":0,
        "observed_at_ms":projection_timestamp_ms.saturating_add(100),
        "level":100.0,
        "sweep_extreme":99.8,
        "target_level":102.0,
        "atr_at_sweep":2.0,
        "penetration_atr":0.1,
        "occurred_at_ms":projection_timestamp_ms.saturating_sub(2000),
        "detected_at_ms":projection_timestamp_ms.saturating_sub(1500),
        "confirmed_at_ms":projection_timestamp_ms,
        "expiry_at_ms":pair_now_ms.saturating_add(120_000),
        "confirmation_bars":1,
        "opportunity_cluster_id":"op1-11223344556677889900aabbccddeeff",
        "catalogue_id":"REV-SFP",
        "opportunity_identity_version":1,
        "detector_version":"REV-SFP:v1",
        "variant_id":"default",
        "parameters_sha256":detector_parameters_sha256,
        "parameters":detector_parameters
    }]))
    .expect("causal REV-SFP projection matches the production signal contract");
    let pair_attribution = pair_signal.candle_reversals[0]
        .source_attribution(pair_signal.market_regime.as_deref(), None)
        .expect("source occurrence yields complete REV-SFP attribution");
    assert!(pair_attribution.is_valid());
    let pair_decision_time_ms = pair_now_ms;
    let pair_expires_at_ms = pair_now_ms.saturating_add(60_000);
    let pair_notional_budget_usd = 1_000.0;
    let pair_stop_risk_budget_usd = 20.0;
    let structure_action = strategy::StructurePolicyAction {
        schema_version: 1,
        entry_timing: "confirmation_close".into(),
        entry_buffer_atr: None,
        stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
        stop_buffer_atr: 0.1,
        target_anchor: "confirmed_opposing_swing".into(),
        trailing_activation_percent: None,
        trailing_distance_percent: None,
        pattern_boundary: None,
    };
    let paired_action_sha256 = structure_action.sha256();
    let baseline_assignment = paired_revsfp_assignment(
        "revsfp-paired-700201-baseline",
        "revsfp-paired-700201-baseline-arm",
        "baseline",
        pair_signal.clone(),
        pair_attribution.clone(),
        pair_decision_time_ms,
        pair_expires_at_ms,
        pair_notional_budget_usd,
        pair_stop_risk_budget_usd,
        paired_action_sha256.clone(),
        ScoutExecutionArmAction::Baseline,
    );
    let candidate_assignment = paired_revsfp_assignment(
        "revsfp-paired-700201-candidate",
        "revsfp-paired-700201-candidate-arm",
        "candidate",
        pair_signal,
        pair_attribution,
        pair_decision_time_ms,
        pair_expires_at_ms,
        pair_notional_budget_usd,
        pair_stop_risk_budget_usd,
        paired_action_sha256.clone(),
        ScoutExecutionArmAction::Structural {
            policy: structure_action,
            stop_anchor: "sweep_extreme".into(),
            stop_price: 99.6,
            stop_buffer_atr: 0.1,
            target_anchor: "confirmed_opposing_swing".into(),
            target_price: 102.0,
            action_sha256: paired_action_sha256,
        },
    );
    assert_eq!(
        baseline_assignment.family_id,
        candidate_assignment.family_id
    );
    assert_eq!(
        baseline_assignment.comparison_id,
        candidate_assignment.comparison_id
    );
    assert_eq!(
        baseline_assignment.source_insight_event_id,
        candidate_assignment.source_insight_event_id
    );
    assert_eq!(
        baseline_assignment.source_signal.timestamp, candidate_assignment.source_signal.timestamp,
        "both isolated arms retain the exact same immutable source event time"
    );
    assert_eq!(
        serde_json::to_value(&baseline_assignment.source_signal).unwrap(),
        serde_json::to_value(&candidate_assignment.source_signal).unwrap(),
        "both isolated arms consume the exact same source Insight event"
    );
    assert_eq!(
        baseline_assignment.decision_time_ms, candidate_assignment.decision_time_ms,
        "both isolated arm clocks are seeded at the same paired decision instant"
    );
    assert_eq!(
        baseline_assignment.profile_id,
        candidate_assignment.profile_id
    );
    assert_eq!(
        baseline_assignment.profile_version,
        candidate_assignment.profile_version
    );

    // Keep the prior lifecycle's stopped-trade barrier from consuming the
    // paired experiment's deliberately crossed source quote. The paired arms
    // still use the real Position Management service and Paper Exchange, on an
    // isolated temporary PM ledger for the exact opportunity family.
    if let Some(worker) = barrier_worker.take() {
        worker.abort();
        let _ = worker.await;
    }
    if let Some(poller) = market_mark_poller.take() {
        poller.abort();
        let _ = poller.await;
    }
    let mut baseline_state = benchmark_precomputed_ingress_state("real-pm-revsfp-baseline");
    baseline_state.settings_path = unique_path("real-pm-revsfp-baseline");
    baseline_state.dated_carry_path = unique_path("real-pm-revsfp-baseline-carry");
    artifact_cleanup.add(baseline_state.settings_path.clone());
    artifact_cleanup.add(baseline_state.dated_carry_path.clone());
    let candidate_settings = pair_state.settings.lock().await.clone();
    let mut baseline_settings = candidate_settings.clone();
    // Each isolated AutoTrader process has its own canonical lifecycle epoch.
    // Copying the epoch as well as the shared paired inputs would alias its
    // first trade ID and overwrite the other arm's Learning replay.
    let mut baseline_settings_json = serde_json::to_value(&baseline_settings).unwrap();
    baseline_settings_json["canonical_lifecycle_epoch"] = serde_json::json!(format!(
        "{}-baseline",
        baseline_settings_json["canonical_lifecycle_epoch"]
            .as_str()
            .unwrap_or("test")
    ));
    baseline_settings = serde_json::from_value(baseline_settings_json)
        .expect("baseline settings retain the paired snapshot with an isolated lifecycle epoch");
    *baseline_state.settings.lock().await = baseline_settings.clone();
    let mut candidate_inputs = serde_json::to_value(candidate_settings).unwrap();
    let mut baseline_inputs = serde_json::to_value(baseline_settings).unwrap();
    candidate_inputs
        .as_object_mut()
        .unwrap()
        .remove("canonical_lifecycle_epoch");
    baseline_inputs
        .as_object_mut()
        .unwrap()
        .remove("canonical_lifecycle_epoch");
    assert_eq!(
        candidate_inputs, baseline_inputs,
        "paired arms begin with identical inputs except for their process-local lifecycle namespace"
    );

    let candidate_clock = Arc::new(AtomicU64::new(pair_decision_time_ms));
    let candidate_state_clock = Arc::clone(&candidate_clock);
    pair_state.benchmark_clock = Some(Arc::new(move || {
        candidate_state_clock.load(Ordering::Acquire)
    }));
    let baseline_state_clock = Arc::clone(&candidate_clock);
    baseline_state.benchmark_clock = Some(Arc::new(move || {
        baseline_state_clock.load(Ordering::Acquire)
    }));

    let candidate_feed_paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let candidate_crossed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let candidate_exit_quote = Arc::new(StdMutex::new(Some((99.99, 100.01))));
    let (candidate_feed_endpoint, candidate_feed_server) = start_deterministic_book_feed(
        Arc::clone(&candidate_clock),
        pair_decision_time_ms,
        Arc::clone(&candidate_feed_paused),
        Arc::clone(&candidate_crossed),
        Arc::clone(&candidate_exit_quote),
    )
    .await;
    let _candidate_feed_abort = AbortOnDrop(candidate_feed_server.abort_handle());
    let candidate_paper_ledger_path =
        unique_path("real-paper-revsfp-candidate-ledger").with_extension("sqlite");
    let candidate_mark_evidence_path =
        unique_path("real-paper-revsfp-candidate-marks").with_extension("sqlite");
    artifact_cleanup.add(candidate_paper_ledger_path.clone());
    artifact_cleanup.add(candidate_mark_evidence_path.clone());
    let candidate_paper =
        paper_exchange::orders_api::isolated_test_instance_with_mark_evidence_path_for_test(
            Arc::clone(&candidate_clock),
            candidate_feed_endpoint,
            candidate_paper_ledger_path,
            candidate_mark_evidence_path,
        );
    for symbol in ["BTC-USDT", "USDT-USD"] {
        candidate_paper
            .market
            .ensure_book_subscription(symbol)
            .await
            .expect("shared paired-arm Paper MarketData subscribes to required symbol");
    }
    // `ensure_book_subscription` is asynchronous. Require the candidate's
    // authoritative USDT-USD source mark to be present before either paired
    // arm can fill, so later quote-path valuation can link a mark no later
    // than the exact fill rather than relying on a post-fill observation.
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let sourced_fx = candidate_paper.market.book("USDT-USD").is_some_and(|book| {
                book.source_epoch
                    .as_deref()
                    .is_some_and(|value| !value.is_empty())
                    && book.source_cursor.is_some_and(|cursor| cursor > 0)
                    && book.source_record_id.as_deref().is_some_and(|value| {
                        value.starts_with("paper-book:v1:") && value.contains(":USDT-USD:")
                    })
                    && book.updated_at_ms > 0
                    && book.updated_at_ms <= candidate_clock.load(Ordering::Acquire)
            });
            if sourced_fx {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("candidate Paper Exchange must ingest source-backed USDT-USD mark before fills");

    let mut candidate_paper_responder = LifecycleResponder::default();
    candidate_paper_responder.learning_router = Arc::clone(&responder.learning_router);
    candidate_paper_responder.paper_exchange_router = Arc::new(StdMutex::new(Some(
        paper_exchange::market_data::router(Arc::clone(&candidate_paper.market))
            .merge(candidate_paper.router.clone()),
    )));
    candidate_paper_responder.paper_market =
        Arc::new(StdMutex::new(Some(Arc::clone(&candidate_paper.market))));
    let (candidate_paper_endpoint, candidate_paper_server) =
        start_lifecycle_responder_service(candidate_paper_responder.clone()).await;
    let _candidate_paper_abort = AbortOnDrop(candidate_paper_server.abort_handle());

    let candidate_pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let candidate_pm_address = candidate_pm_listener.local_addr().unwrap();
    let candidate_pm_endpoint = format!("ws://{candidate_pm_address}");
    drop(candidate_pm_listener);
    // Both paired arms write to one real PM ledger, matching the production
    // Learning coordinator's single configured Position Management endpoint.
    let baseline_pm_endpoint = candidate_pm_endpoint.clone();
    let candidate_pm_db_path =
        unique_path("real-pm-revsfp-candidate-ledger").with_extension("sqlite");
    artifact_cleanup.add(candidate_pm_db_path.clone());
    let (candidate_pm_server, candidate_barrier_worker, candidate_market_mark_poller) =
        position_management::positions::start_test_rsocket_service_with_barrier_worker_and_market_mark_poller_at(
            candidate_pm_db_path.clone(),
            candidate_pm_address.to_string(),
            Arc::clone(&candidate_clock),
            "BTC-USDT",
            candidate_paper_endpoint.clone(),
        )
        .await
        .expect("candidate uses isolated real PM/Paper ledgers and sourced mark worker");
    let _candidate_pm_abort = AbortOnDrop(candidate_pm_server.abort_handle());
    let _candidate_barrier_abort = AbortOnDrop(candidate_barrier_worker.abort_handle());
    let _candidate_mark_poller_abort = AbortOnDrop(candidate_market_mark_poller.abort_handle());
    pair_state.set_position_management_endpoint_for_test(candidate_pm_endpoint.clone());
    pair_state.set_paper_exchange_endpoint_for_test(candidate_paper_endpoint.clone());
    baseline_state.set_position_management_endpoint_for_test(baseline_pm_endpoint.clone());
    baseline_state.set_paper_exchange_endpoint_for_test(candidate_paper_endpoint.clone());
    let mut paired_source_fx_ready = false;
    for _ in 0..100 {
        if let Ok(rates) = baseline_state
            .position_management_get("/positions/usd-rates")
            .await
        {
            let source_id = rates["source_record_id_by_currency"]["USDT"]
                .as_str()
                .unwrap_or_default();
            let source_time = rates["updated_at_by_currency"]["USDT"]
                .as_u64()
                .unwrap_or_default();
            if rates["source_system"] == "OKX"
                && rates["synthetic"] == false
                && source_id.starts_with("USDT-USD:")
                && source_time > 0
                && source_time <= pair_decision_time_ms
            {
                paired_source_fx_ready = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        paired_source_fx_ready,
        "paired-arm PM service must ingest its own non-synthetic FeedHandlers USDT-USD mark before entry"
    );
    let pair_router = scout_assignment_router_for_test(pair_state.clone());
    let baseline_router = scout_assignment_router_for_test(baseline_state.clone());
    // Keep source quotes flowing at 10ms so the production one-second path
    // cadence is not invalidated by test-host scheduling jitter; durable
    // market-mark evidence remains independently sampled by its own cadence.
    // SAFETY: this is an isolated deterministic feed used by this test only.
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((99.99, 100.01));
    crossed_book.store(false, Ordering::Release);
    wait_for_safe_pair_book(&paper_market, &feed_paused).await;
    wait_for_isolated_safe_pair_book(
        &candidate_paper.market,
        &candidate_clock,
        &candidate_feed_paused,
    )
    .await;
    // The two counterfactual arms share the production PM/Paper ledger but
    // never overlap positions. Their controlled quote path is unchanged
    // between arms, and each sees the same immutable Insight opportunity.
    let (baseline_receipt, baseline_identity, baseline_outcome) =
        execute_scout_arm_through_real_pm(
            &baseline_state,
            &baseline_router,
            &candidate_paper_responder,
            &baseline_assignment,
            &candidate_crossed,
            &candidate_exit_quote,
            &candidate_feed_paused,
            &baseline_pm_endpoint,
        )
        .await;
    assert!(
        baseline_receipt["reserved_notional_usd"].as_f64().unwrap() <= pair_notional_budget_usd
    );
    assert!(
        baseline_receipt["reserved_stop_risk_usd"].as_f64().unwrap() <= pair_stop_risk_budget_usd
    );
    assert_eq!(
        baseline_identity
            .structure_attribution
            .as_ref()
            .unwrap()
            .opportunity_cluster_id,
        baseline_assignment.opportunity_cluster_id
    );
    candidate_crossed.store(false, Ordering::Release);
    *candidate_exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((99.99, 100.01));
    candidate_feed_paused.store(false, Ordering::Release);
    wait_for_isolated_safe_pair_book(
        &candidate_paper.market,
        &candidate_clock,
        &candidate_feed_paused,
    )
    .await;
    let (candidate_receipt, candidate_identity, candidate_outcome) =
        execute_scout_arm_through_real_pm(
            &pair_state,
            &pair_router,
            &candidate_paper_responder,
            &candidate_assignment,
            &candidate_crossed,
            &candidate_exit_quote,
            &candidate_feed_paused,
            &candidate_pm_endpoint,
        )
        .await;
    let action_fill_rows = crate::service_rpc::position_request_at(
        &candidate_pm_endpoint,
        "GET",
        "/positions/trades",
        None,
    )
    .await
    .expect("shared real PM exposes durable action-attributed fills for both arms");
    assert_eq!(action_fill_rows.status, 200);
    let fills = action_fill_rows.body["trades"]
        .as_array()
        .expect("shared PM returns durable fill rows");
    for assignment in [&candidate_assignment, &baseline_assignment] {
        let arm_fills = fills
            .iter()
            .filter(|fill| fill["action_arm_lineage"]["assignment_id"] == assignment.request_id)
            .collect::<Vec<_>>();
        assert!(
            !arm_fills.is_empty(),
            "shared PM must persist fills for exact Scout arm {} / assignment {}; ledger rows={fills:?}",
            assignment.arm_id,
            assignment.request_id
        );
        assert!(
            arm_fills.iter().all(|fill| {
                fill["action_arm_lineage"]["comparison_id"] == assignment.comparison_id
                    && fill["action_arm_lineage"]["opportunity_cluster_id"]
                        == assignment.opportunity_cluster_id
                    && fill["action_arm_lineage"]["arm_id"] == assignment.arm_id
                    && fill["action_arm_lineage"]["profile_id"] == assignment.profile_id
                    && fill["action_arm_lineage"]["source_insight_event_id"]
                        == assignment.source_insight_event_id
                    && fill["action_arm_lineage"]["source_epoch"]
                        .as_str()
                        .is_some_and(|value| !value.is_empty())
                    && fill["action_arm_lineage"]["source_cursor"]
                        .as_u64()
                        .is_some_and(|value| value > 0)
                    && fill["paper_exchange_source_complete"] == true
                    && fill["fee_known"] == true
            }),
            "PM action attribution must preserve exact assignment and source-backed settled cost evidence"
        );
        assert!(
            arm_fills
                .iter()
                .all(|fill| fill["action_arm_lineage"]["synthetic"] == true),
            "offline fixture fills remain ineligible for empirical certification"
        );
    }
    let baseline_learning_payload = serde_json::to_value(&baseline_outcome).unwrap();
    let encoded_len = |value: &serde_json::Value| serde_json::to_vec(value).unwrap().len();
    let learning_lineage = &baseline_learning_payload["replay_context"]["lineage"];
    let baseline_learning_result = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Post,
        "/feedback",
        Some(baseline_learning_payload.clone()),
    )
    .await
    .expect("baseline arm reaches the real temporary Learning router");
    assert_eq!(
        baseline_learning_result.status,
        200,
        "synthetic paired feedback must fit Learning's bounded feedback contract: bytes={}, lineage={}, reconciliation={}, executable_arm={}, path={}, actual={}, depth={}, modeled={}, fees={}, slip={}, fx={}, trigger={}, exit_cost={}, assignment={}, response={}",
        serde_json::to_vec(&baseline_learning_payload)
            .unwrap()
            .len(),
        encoded_len(learning_lineage),
        encoded_len(&learning_lineage["independent_reconciliation"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["quote_path_evidence"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["actual_fill_disposition"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["depth_evidence"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["modeled_fill_eligibility"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["fee_evidence"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["slippage_evidence"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["fx_evidence"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["exit_trigger_execution"]),
        encoded_len(&learning_lineage["executable_arm_evidence"]["exit_cost_evidence"]),
        encoded_len(
            &learning_lineage["executable_arm_evidence"]["actual_fill_disposition"]["evidence"]["scout_execution_assignment"]
        ),
        baseline_learning_result.body
    );
    let baseline_event_id = match &baseline_outcome {
        FeedbackEvent::TradeOutcome { event_id, .. } => event_id,
        _ => unreachable!("closed baseline assignment creates TradeOutcome feedback"),
    };
    let baseline_learning_replay = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        &format!("/strategy-replays/{baseline_event_id}"),
        None,
    )
    .await
    .expect("Learning persists the baseline arm TradeOutcome replay");
    assert_eq!(baseline_learning_replay.status, 200);
    let baseline_replay_evidence =
        &baseline_learning_replay.body["context"]["lineage"]["executable_arm_evidence"];
    assert_eq!(
        baseline_replay_evidence["comparison_id"],
        baseline_assignment.comparison_id
    );
    assert_eq!(
        baseline_replay_evidence["arm_id"],
        baseline_assignment.arm_id
    );
    assert_eq!(baseline_replay_evidence["synthetic"], true);
    assert_eq!(baseline_replay_evidence["certification_eligible"], false);

    assert_eq!(
        pair_state.settings.lock().await.positions["BTC-USDT"].quantity,
        0.0
    );
    assert_eq!(
        baseline_state.settings.lock().await.positions["BTC-USDT"].quantity,
        0.0
    );
    assert!(
        candidate_receipt["reserved_notional_usd"].as_f64().unwrap() <= pair_notional_budget_usd
    );
    assert!(
        candidate_receipt["reserved_stop_risk_usd"]
            .as_f64()
            .unwrap()
            <= pair_stop_risk_budget_usd
    );
    assert_eq!(
        candidate_identity
            .structure_attribution
            .as_ref()
            .unwrap()
            .opportunity_cluster_id,
        candidate_assignment.opportunity_cluster_id
    );
    let candidate_learning_payload = serde_json::to_value(&candidate_outcome).unwrap();
    let candidate_learning_result = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Post,
        "/feedback",
        Some(candidate_learning_payload.clone()),
    )
    .await
    .expect("candidate arm reaches the real temporary Learning router");
    assert_eq!(candidate_learning_result.status, 200);
    let candidate_event_id = match &candidate_outcome {
        FeedbackEvent::TradeOutcome { event_id, .. } => event_id,
        _ => unreachable!("closed candidate assignment creates TradeOutcome feedback"),
    };
    assert_ne!(
        candidate_event_id, baseline_event_id,
        "paired arms need globally distinct Learning replay event IDs: candidate_trade={}, baseline_trade={}",
        candidate_identity.trade_id, baseline_identity.trade_id
    );
    let candidate_learning_replay = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        &format!("/strategy-replays/{candidate_event_id}"),
        None,
    )
    .await
    .expect("Learning persists the candidate arm TradeOutcome replay");
    assert_eq!(candidate_learning_replay.status, 200);
    let candidate_replay_evidence =
        &candidate_learning_replay.body["context"]["lineage"]["executable_arm_evidence"];
    assert_eq!(
        candidate_replay_evidence["comparison_id"],
        candidate_assignment.comparison_id
    );
    assert_eq!(
        candidate_replay_evidence["arm_id"],
        candidate_assignment.arm_id
    );
    assert_eq!(candidate_replay_evidence["synthetic"], true);
    assert_eq!(candidate_replay_evidence["certification_eligible"], false);
    assert_eq!(
        candidate_learning_payload["replay_context"]["lineage"]["executable_arm_evidence"]["comparison_id"],
        baseline_learning_payload["replay_context"]["lineage"]["executable_arm_evidence"]["comparison_id"]
    );
    assert_ne!(
        candidate_learning_payload["replay_context"]["lineage"]["executable_arm_evidence"]["arm_id"],
        baseline_learning_payload["replay_context"]["lineage"]["executable_arm_evidence"]["arm_id"]
    );
    assert_eq!(
        baseline_learning_payload["replay_context"]["lineage"]["executable_arm_evidence"]["certification_eligible"],
        false,
        "deterministic offline Paper evidence cannot qualify a production policy"
    );
    assert_eq!(
        candidate_learning_payload["replay_context"]["lineage"]["executable_arm_evidence"]["certification_eligible"],
        false,
        "deterministic offline Paper evidence cannot qualify a production policy"
    );
    let candidate_settings = pair_state.settings.lock().await.clone();
    let baseline_settings = baseline_state.settings.lock().await.clone();
    assert!(candidate_settings.positions["BTC-USDT"].quantity.abs() < 1e-12);
    assert!(baseline_settings.positions["BTC-USDT"].quantity.abs() < 1e-12);
    {
        let candidate_receipts = candidate_settings
            .scout_execution_assignments
            .values()
            .filter(|receipt| receipt.family_id == candidate_assignment.family_id)
            .collect::<Vec<_>>();
        let baseline_receipts = baseline_settings
            .scout_execution_assignments
            .values()
            .filter(|receipt| receipt.family_id == baseline_assignment.family_id)
            .collect::<Vec<_>>();
        assert_eq!(candidate_receipts.len(), 1);
        assert_eq!(baseline_receipts.len(), 1);
        assert!(
            candidate_receipts
                .iter()
                .all(|receipt| receipt.disposition == "reserved")
        );
        assert!(
            baseline_receipts
                .iter()
                .all(|receipt| receipt.disposition == "reserved")
        );
        assert!(
            candidate_receipts[0].reserved_notional_usd
                + baseline_receipts[0].reserved_notional_usd
                <= pair_notional_budget_usd + 1e-9
        );
        assert!(
            candidate_receipts[0].reserved_stop_risk_usd
                + baseline_receipts[0].reserved_stop_risk_usd
                <= pair_stop_risk_budget_usd + 1e-9
        );
        assert!(candidate_settings.learned_structure_policies.is_empty());
        assert!(baseline_settings.learned_structure_policies.is_empty());
    }
    persist_settings_snapshot_durable(&pair_state)
        .await
        .expect("candidate arm and outcome persist before AutoTrader restart recovery");
    persist_settings_snapshot_durable(&baseline_state)
        .await
        .expect("baseline arm and outcome persist before AutoTrader restart recovery");
    let candidate_database_path = pair_state.settings_path.clone();
    let baseline_database_path = baseline_state.settings_path.clone();
    let recovered_candidate_settings = read_settings_database(&candidate_database_path)
        .expect("candidate AutoTrader state can be reloaded")
        .expect("candidate assignment was persisted to SQLite");
    let recovered_baseline_settings = read_settings_database(&baseline_database_path)
        .expect("baseline AutoTrader state can be reloaded")
        .expect("baseline assignment was persisted to SQLite");
    let mut recovered_pair_state = benchmark_precomputed_ingress_state("revsfp-pair-restart");
    artifact_cleanup.add(recovered_pair_state.settings_path.clone());
    let recovered_pair_clock = Arc::clone(&candidate_clock);
    recovered_pair_state.benchmark_clock = Some(Arc::new(move || {
        recovered_pair_clock.load(Ordering::Acquire)
    }));
    recovered_pair_state.settings_path = baseline_database_path.clone();
    recovered_pair_state.dated_carry_path = baseline_state.dated_carry_path.clone();
    recovered_pair_state.set_position_management_endpoint_for_test(baseline_pm_endpoint.clone());
    *recovered_pair_state.settings.lock().await = recovered_baseline_settings;
    let recovered_pair_router = scout_assignment_router_for_test(recovered_pair_state.clone());
    let previous_pair_matches = candidate_paper_responder
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    let (retry_status, retry_receipt) =
        post_scout_assignment(&recovered_pair_router, &baseline_assignment).await;
    assert_eq!(retry_status, axum::http::StatusCode::OK);
    assert_eq!(retry_receipt["disposition"], "reserved");
    assert_eq!(
        retry_receipt["assignment_hash"],
        baseline_receipt["assignment_hash"]
    );
    assert_eq!(
        candidate_paper_responder
            .requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|request| request.path == "/internal/orders/match")
            .count(),
        previous_pair_matches,
        "recovered assignment retry does not submit or match a duplicate order"
    );
    let mut recovered_candidate_state =
        benchmark_precomputed_ingress_state("revsfp-candidate-restart");
    artifact_cleanup.add(recovered_candidate_state.settings_path.clone());
    let recovered_candidate_clock = Arc::clone(&candidate_clock);
    recovered_candidate_state.benchmark_clock = Some(Arc::new(move || {
        recovered_candidate_clock.load(Ordering::Acquire)
    }));
    recovered_candidate_state.settings_path = candidate_database_path.clone();
    recovered_candidate_state.dated_carry_path = pair_state.dated_carry_path.clone();
    recovered_candidate_state
        .set_position_management_endpoint_for_test(candidate_pm_endpoint.clone());
    *recovered_candidate_state.settings.lock().await = recovered_candidate_settings;
    let persisted_learning_arms = learning_coordinator
        .persisted_actual_trades_for_test()
        .await;
    assert!(
        [
            baseline_assignment.arm_id.as_str(),
            candidate_assignment.arm_id.as_str()
        ]
        .into_iter()
        .all(|arm_id| persisted_learning_arms.iter().any(|row| {
            row["executable_arm_evidence"]["arm_id"] == arm_id
                && row["reconciliation_status"] == "reconciled"
                && row["realized_pnl_usd"].is_number()
                && row["profile_version"] == 1
                && row["lineage_profile_version"] == 1
                && row["source_insight_event_id"] == baseline_assignment.source_insight_event_id
        })),
        "Learning must durably retain both actual reconciled outcomes before coordinator replay: {persisted_learning_arms:?}"
    );
    // Invoke Position Management's production checkpoint route so the action
    // projection is captured at an explicit durable interval boundary. This
    // fixture remains synthetic and the PM projection must remain partial.
    let portfolio_checkpoint = crate::service_rpc::position_request_at(
        &candidate_pm_endpoint,
        "POST",
        "/positions/portfolio-evidence/intervals",
        None,
    )
    .await
    .expect("the paired PM portfolio checkpoint route is available to Learning replay");
    assert_eq!(portfolio_checkpoint.status, 200);
    // Learning reads one configured PM endpoint. Both concurrent arms now
    // share that actual PM ledger, so replay consumes the same durable fills
    // whose reconciliation and restart behavior were just asserted.
    // SAFETY: the enclosing serialized lifecycle fixture restores env state.
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &candidate_pm_endpoint);
    }
    let paired_learning_replay = learning_coordinator
        .run_learning_route_for_test(strategy::ScoutCoordinatorRouteCommand {
            request_id: format!("revsfp-paired-replay:{}", baseline_assignment.comparison_id),
            strategy: None,
            method: strategy::ScoutWorkerHttpMethod::Get,
            path: "/scout-replay/paired-returns".into(),
            payload: serde_json::Value::Null,
        })
        .await
        .expect("the production Learning coordinator replays persisted actual arm outcomes");
    assert_eq!(paired_learning_replay.status, 200);
    let pm_action_portfolio = &paired_learning_replay.body["actionScopedPortfolioEvidence"];
    assert_eq!(pm_action_portfolio["status"], "partial");
    assert!(
        pm_action_portfolio["comparisons"]
            .as_array()
            .is_some_and(|comparisons| {
                comparisons.iter().any(|comparison| {
                    comparison["comparison_id"] == baseline_assignment.comparison_id
                        && comparison["baseline_arms"].as_array().is_some_and(|arms| {
                            arms.iter().any(|arm| {
                                arm["arm_id"] == baseline_assignment.arm_id
                                    && arm["fill_evidence"]
                                        .as_array()
                                        .is_some_and(|fills| !fills.is_empty())
                            })
                        })
                        && comparison["candidate_arms"].as_array().is_some_and(|arms| {
                            arms.iter().any(|arm| {
                                arm["arm_id"] == candidate_assignment.arm_id
                                    && arm["fill_evidence"]
                                        .as_array()
                                        .is_some_and(|fills| !fills.is_empty())
                            })
                        })
                        && comparison["baseline_arms"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .all(|arm| arm["synthetic"] == true && arm["complete"] == false)
                        && comparison["candidate_arms"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .all(|arm| arm["synthetic"] == true && arm["complete"] == false)
                })
            }),
        "Learning receives exact PM arm fills/periods but cannot qualify synthetic or incomplete arms: {}",
        pm_action_portfolio
    );
    assert!(
        paired_learning_replay.body["pairedObservations"]
            .as_array()
            .is_some_and(|pairs| pairs.iter().any(|pair| {
                pair["comparison_id"] == baseline_assignment.comparison_id
                    && pair["paired_action_sha256"] == candidate_assignment.paired_action_sha256
                    && pair["candidate_action"]["kind"] == "structural"
                    && pair["candidate_action"]["action_sha256"] == candidate_assignment.paired_action_sha256
                    && pair["evidence_group_id"] == baseline_assignment.opportunity_cluster_id
                    && pair["baseline"]["cost_breakdown"]["actualIndependentReconciliation"]["status"] == "reconciled"
                    && pair["candidate"]["cost_breakdown"]["actualIndependentReconciliation"]["status"] == "reconciled"
                    && pair["baseline"]["strategy_source_event_id"] == source_identity.event_id
                    && pair["candidate"]["strategy_source_event_id"] == source_identity.event_id
                    && pair["baseline"]["source_insight_event_id"] == baseline_assignment.source_insight_event_id
                    && pair["candidate"]["source_insight_event_id"] == candidate_assignment.source_insight_event_id
                    && pair["baseline"]["actual_net_return_percent"].is_null()
                    && pair["candidate"]["actual_net_return_percent"].is_null()
            })),
        "Learning joins both actual, independently reconciled arm outcomes into one exact structural comparison: replay={}; persisted={persisted_learning_arms:?}",
        paired_learning_replay.body
    );
    let action_assignment_census = &paired_learning_replay.body["structureActionAssignmentCensus"];
    assert!(
        [
            baseline_assignment.arm_id.as_str(),
            candidate_assignment.arm_id.as_str()
        ]
        .into_iter()
        .all(
            |arm_id| action_assignment_census["records"]
                .as_array()
                .is_some_and(|records| {
                    records.iter().any(|record| {
                        record["event_kind"] == "closed_trade_outcome"
                            && record["arm_id"] == arm_id
                            && record["paired_action_sha256"]
                                == candidate_assignment.paired_action_sha256
                            && record["source_insight_event_id"]
                                == baseline_assignment.source_insight_event_id
                            && record["identity_status"] == "exact"
                            && record["synthetic"] == true
                            && record["certification_eligible"] == false
                            && record["net_return_percent"].is_null()
                    })
                })
        ),
        "durable action census must include exact closed-arm assignments but no synthetic return: {action_assignment_census}"
    );
    assert!(
        paired_learning_replay.body["structurePolicyAssessments"]
            .as_array()
            .is_some_and(|assessments| assessments.iter().any(|assessment| {
                assessment["policy_status"] == "rejected_not_selected"
                    && assessment["baseline_preserved"] == true
                    && assessment["publication_eligible"] == false
                    && assessment["qualified_policy_reference"].is_null()
                    && assessment["blockers"].as_array().is_some_and(|blockers| {
                        blockers.iter().any(|blocker| {
                            blocker == "action_scoped_portfolio_cash_period_lineage_missing"
                        })
                    })
                    && assessment["actual_execution_evidence"].as_array().is_some_and(|arms| {
                        arms.iter().any(|arm| {
                            arm["identity"]["comparison_id"] == baseline_assignment.comparison_id
                                && arm["evidence_disposition"] == "ineligible"
                                && arm["blockers"].as_array().is_some_and(|blockers| {
                                    blockers.iter().any(|blocker| blocker == "actual_arm_contract_incomplete_synthetic_or_stale")
                                })
                        })
                    })
            })),
        "synthetic replay reaches existing strict assessment but cannot publish policy: {}",
        paired_learning_replay.body
    );
    assert!(
        paired_learning_replay.body["structurePolicyAssessments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|assessment| {
                serde_json::from_value::<strategy::LearnedStructurePolicyAssessment>(
                    assessment.clone(),
                )
                .is_ok()
            }),
        "the coordinator's named assessment must satisfy the same persisted decision-snapshot contract: {}",
        paired_learning_replay.body["structurePolicyAssessments"]
    );
    let post_pair_snapshot = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/decision-snapshot",
        None,
    )
    .await
    .expect("Learning's post-trade decision snapshot remains available");
    assert_eq!(post_pair_snapshot.status, 200);
    assert!(
        post_pair_snapshot.body["structure_policies"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        post_pair_snapshot.body["structure_policy_assessments"]
            .as_array()
            .is_some_and(|assessments| assessments.iter().any(|assessment| {
                assessment["policy_status"] == "rejected_not_selected"
                    && assessment["baseline_preserved"] == true
                    && assessment["publication_eligible"] == false
            })),
        "the persisted Learning decision snapshot exposes the rejected assessment while retaining the baseline: {}",
        post_pair_snapshot.body
    );

    candidate_pm_server.abort();
    let _ = candidate_pm_server.await;
    candidate_barrier_worker.abort();
    let _ = candidate_barrier_worker.await;
    candidate_market_mark_poller.abort();
    let _ = candidate_market_mark_poller.await;
    let (restarted_pair_pm_server, restarted_pair_barrier_worker, restarted_pair_market_poller) =
        position_management::positions::start_test_rsocket_service_with_barrier_worker_and_market_mark_poller_at(
            candidate_pm_db_path.clone(),
            candidate_pm_address.to_string(),
            Arc::clone(&candidate_clock),
            "BTC-USDT",
            candidate_paper_endpoint.clone(),
        )
        .await
        .expect("candidate PM service reopens its own isolated persisted execution ledger");
    let _restarted_pair_pm_abort = AbortOnDrop(restarted_pair_pm_server.abort_handle());
    let _restarted_pair_barrier_abort = AbortOnDrop(restarted_pair_barrier_worker.abort_handle());
    let _restarted_pair_poller_abort = AbortOnDrop(restarted_pair_market_poller.abort_handle());
    tokio::time::sleep(Duration::from_millis(20)).await;
    let candidate_decision_id = candidate_receipt["decision_id"]
        .as_str()
        .expect("candidate assignment receipt retains its order decision ID");
    let candidate_entry_order = recovered_candidate_state
        .settings
        .lock()
        .await
        .orders
        .iter()
        .find(|order| order.decision_id.as_deref() == Some(candidate_decision_id))
        .cloned()
        .expect("closed candidate order survives AutoTrader restart");
    assert_eq!(candidate_entry_order.status, "filled");
    let candidate_persisted_request = candidate_entry_order
        .revalidation_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.submission_request.as_ref())
        .expect("candidate entry retains its exact durable PM request");
    let pair_pm_trades_before_retry = crate::service_rpc::position_request_at(
        &candidate_pm_endpoint,
        "GET",
        "/positions/trades",
        None,
    )
    .await
    .expect("restarted pair PM exposes its persisted fill ledger");
    let pair_pm_trade_count_before_retry = pair_pm_trades_before_retry.body["trades"]
        .as_array()
        .unwrap()
        .len();
    let candidate_client_order_id = candidate_persisted_request.body["client_order_id"]
        .as_str()
        .expect("exact persisted candidate request has a PM client order id");
    assert!(
        pair_pm_trades_before_retry.body["trades"]
            .as_array()
            .unwrap()
            .iter()
            .any(|trade| {
                trade["client_order_id"].as_str() == Some(candidate_client_order_id)
                    || trade["parent_order_id"].as_str() == Some(candidate_client_order_id)
            }),
        "restarted pair PM retains candidate idempotency lineage for {candidate_client_order_id}: {}",
        pair_pm_trades_before_retry.body["trades"]
    );
    let pair_match_count_before_retry = candidate_paper_responder
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    let candidate_retry = crate::service_rpc::position_request_at(
        &candidate_pm_endpoint,
        &candidate_persisted_request.method,
        &candidate_persisted_request.path,
        Some(candidate_persisted_request.body.clone()),
    )
    .await
    .expect("exact candidate PM request is acknowledged after its PM restart");
    assert_eq!(
        candidate_retry.status, 200,
        "exact candidate retry preserves the PM idempotency receipt: response={:?}",
        candidate_retry.body
    );
    assert_eq!(
        candidate_retry.body["filled_quantity"].as_f64(),
        Some(candidate_entry_order.quantity)
    );
    let pair_pm_trades_after_retry = crate::service_rpc::position_request_at(
        &candidate_pm_endpoint,
        "GET",
        "/positions/trades",
        None,
    )
    .await
    .expect("restarted pair PM still exposes its persisted fill ledger");
    assert_eq!(
        pair_pm_trades_after_retry.body["trades"]
            .as_array()
            .unwrap()
            .len(),
        pair_pm_trade_count_before_retry,
        "replayed candidate request adds no PM fill rows"
    );
    assert_eq!(
        candidate_paper_responder
            .requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|request| request.path == "/internal/orders/match")
            .count(),
        pair_match_count_before_retry,
        "replayed candidate request does not invoke Paper Exchange matching"
    );
    restarted_pair_pm_server.abort();
    let _ = restarted_pair_pm_server.await;
    restarted_pair_barrier_worker.abort();
    let _ = restarted_pair_barrier_worker.await;
    restarted_pair_market_poller.abort();
    let _ = restarted_pair_market_poller.await;
    crate::service_rpc::clear_rpc_client_pool_for_tests();

    // Insert one genuine legacy-format ledger payload while the service is
    // stopped. Deserialization must retain its unknown provenance as None.
    let stopped_server = pm_server.take().unwrap();
    stopped_server.abort();
    let _ = stopped_server.await;
    if let Some(stopped_barrier_worker) = barrier_worker.take() {
        stopped_barrier_worker.abort();
        let _ = stopped_barrier_worker.await;
    }
    if let Some(stopped_market_mark_poller) = market_mark_poller.take() {
        stopped_market_mark_poller.abort();
        let _ = stopped_market_mark_poller.await;
    }
    let legacy_payload = serde_json::json!({
        "id": "legacy-no-provenance",
        "symbol": "BTC-USDT",
        "side": "buy",
        "quantity": 0.5,
        "execution_price": 99.0,
        "timestamp": 1,
        "source": "auto"
    });
    {
        let connection = rusqlite::Connection::open(&pm_db_path).unwrap();
        connection
            .execute(
                "INSERT INTO trades(id,symbol,timestamp,side,quantity,execution_price,payload) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                rusqlite::params![
                    "legacy-no-provenance",
                    "BTC-USDT",
                    1i64,
                    "buy",
                    0.5f64,
                    99.0f64,
                    legacy_payload.to_string(),
                ],
            )
            .unwrap();
    }

    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &second_pm_endpoint);
    }
    let (restarted_pm_server, restarted_barrier_worker, restarted_market_mark_poller) =
        position_management::positions::start_test_rsocket_service_with_barrier_worker_market_mark_poller_and_fx_stream(
            pm_db_path.clone(),
            second_pm_address.to_string(),
            Arc::clone(&paper_clock),
            "BTC-USDT",
        )
        .await
        .expect("restarted PM service, barrier worker and sourced mark poller should reopen");
    let _restarted_pm_abort = AbortOnDrop(restarted_pm_server.abort_handle());
    let _restarted_barrier_abort = AbortOnDrop(restarted_barrier_worker.abort_handle());
    let _restarted_mark_poller_abort = AbortOnDrop(restarted_market_mark_poller.abort_handle());
    pm_server = Some(restarted_pm_server);
    barrier_worker = Some(restarted_barrier_worker);
    market_mark_poller = Some(restarted_market_mark_poller);
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (mut duplicate_dashboard, _, mut duplicate_parameters) =
        versioned_trailing_lifecycle_dashboard(
            fixture_index,
            "real-pm-source-700101",
            paper_clock.load(Ordering::Acquire),
        );
    duplicate_parameters.extend(super::exit_protection_policy_parameters(&policy));
    duplicate_parameters = strategy::effective_parameter_values(
        Strategy::LiveMomentum,
        "BTC-USDT",
        &duplicate_parameters,
        &BTreeMap::new(),
        None,
    );
    let duplicate_profile_id =
        strategy::profile_id("BTC-USDT", "live-momentum", &duplicate_parameters);
    let duplicate_decision = duplicate_dashboard.best[0]
        .strategy_decision
        .as_mut()
        .unwrap();
    duplicate_decision["strategy_parameters"] = serde_json::json!(duplicate_parameters);
    duplicate_decision["learning_profile_id"] = serde_json::json!(duplicate_profile_id);
    duplicate_decision["learning_profile_version"] = serde_json::json!(1);
    duplicate_decision["strategy_walk_forward"] = worker_decision
        .get("strategy_walk_forward")
        .cloned()
        .expect("duplicate strict decision retains the original validated certificate");
    assert_eq!(duplicate_profile_id, trailing_profile_id);
    prepare_strict_lifecycle_signal(&mut duplicate_dashboard.best[0]);
    let duplicate_worker_event = run_cycle_inner(&state, duplicate_dashboard).await.unwrap();
    assert_eq!(duplicate_worker_event.status, "skipped");
    assert_eq!(
        duplicate_worker_event.reason.as_deref(),
        Some("Post-stop re-entry cooldown active for BTC-USDT / live-momentum / 31ebbc91a253c182")
    );
    let before_duplicate = crate::service_rpc::position_request("GET", "/positions/trades", None)
        .await
        .unwrap();
    assert_eq!(before_duplicate.status, 200);
    let before_duplicate_trades = before_duplicate.body["trades"].as_array().unwrap().len();
    let legacy = before_duplicate.body["trades"]
        .as_array()
        .unwrap()
        .iter()
        .find(|trade| trade["id"] == "legacy-no-provenance")
        .expect("legacy SQLite row should survive restart");
    assert!(legacy.get("lifecycle").is_none() || legacy["lifecycle"].is_null());

    // Replaying AutoTrader's exact entry request after PM restart must be
    // acknowledged from SQLite and must not invoke Paper Exchange again.
    let main_match_count_before_retry = responder
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    let retry = submit_configured_order(
        &entry_order.symbol,
        &entry_order.side,
        entry_order.quantity,
        entry_order.reserved_notional,
        entry_order.decision_bid.unwrap_or(100.0),
        entry_order.decision_ask.unwrap_or(100.02),
        AutoOrderType::PostOnlyLimit,
        ExecutionParameters::default(),
        identity.opportunity_id.clone(),
        false,
        Some(&identity),
        None,
        None,
    )
    .await
    .expect("duplicate entry should be acknowledged from restarted PM ledger");
    assert_eq!(
        retry["filled_quantity"].as_f64(),
        Some(entry_order.quantity)
    );
    let matches_after_retry = responder
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    assert_eq!(
        matches_after_retry, main_match_count_before_retry,
        "duplicate main entry after PM restart must not create another Paper Exchange ledger fill"
    );

    let after_duplicate = crate::service_rpc::position_request("GET", "/positions/trades", None)
        .await
        .unwrap();
    assert_eq!(after_duplicate.status, 200);
    assert_eq!(
        after_duplicate.body["trades"].as_array().unwrap().len(),
        before_duplicate_trades,
        "duplicate request must not append a second ledger fill"
    );
    *responder
        .learning_router
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        learning::router(learning_db_path.clone()).unwrap();
    let replay_after_restart = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        &replay_path,
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay_after_restart.status, 200);
    assert_eq!(replay_after_restart.body["trade_id"], identity.trade_id);
    assert_eq!(
        replay_after_restart.body["opportunity_id"],
        identity.opportunity_id
    );
    assert_eq!(replay_after_restart.body["episode_id"], identity.episode_id);
    assert_eq!(
        replay_after_restart.body["context"]["lineage"]["independent_reconciliation"]["status"],
        "reconciled",
        "Learning restart retains the exact independent receipt"
    );
    let gains_after_restart = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/evidence-gains",
        None,
    )
    .await
    .unwrap();
    assert_eq!(gains_after_restart.status, 200);
    assert!(
        gains_after_restart.body["records"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|record| record["outcome_event_id"] != learning_payload["event_id"]),
        "Learning restart must not turn a strict trade without a targeted Scout request into Scout evidence"
    );
    let learning_snapshot_after_restart = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/decision-snapshot",
        None,
    )
    .await
    .unwrap();
    assert_eq!(learning_snapshot_after_restart.status, 200);
    assert!(
        learning_snapshot_after_restart.body["structure_policies"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "the isolated synthetic policy is not a Learning policy after service restart"
    );
    let context_returns_after_restart =
        learning_snapshot_after_restart.body["recent_profile_context_returns"]
            .as_object()
            .expect("restarted Learning snapshot retains profile context outcomes");
    assert!(
        context_returns_after_restart
            .iter()
            .filter(|(key, _)| key.starts_with(&format!("{profile_id}|")))
            .flat_map(|(_, values)| values.as_array().into_iter().flatten())
            .any(|sample| sample[1]
                .as_f64()
                .is_some_and(|value| (value - return_percent).abs() <= 1e-12)),
        "restarted Learning profile snapshot still exposes the reconciled trade outcome"
    );

    // Stop the optional Learning endpoint before the strict QEPR lifecycle.
    // Paper Exchange and Position Management use their independent production
    // adapters below; no Learning service is reachable for evaluation, entry,
    // fill, exit, reconciliation, or the durable active portfolio.
    exchange_and_learning_server.abort();
    unsafe { std::env::remove_var("LEARNING_RSOCKET_URL") };
    assert!(std::env::var_os("LEARNING_RSOCKET_URL").is_none());

    // Exercise the first configuration-driven QEPR lifecycle against this
    // test's real Paper Exchange and Position Management services. The only
    // synthetic input is a deterministic RSocket test candle source; production
    // evaluation uses the existing FeedHandlers completed-candle route.
    const QEPR_DAY_MS: u64 = 86_400_000;
    let qepr_entry_boundary_ms = initial_paper_timestamp_ms
        .saturating_div(QEPR_DAY_MS)
        .saturating_add(1)
        .saturating_mul(QEPR_DAY_MS);
    paper_clock.store(qepr_entry_boundary_ms.saturating_sub(1), Ordering::Release);
    tokio::time::sleep(Duration::from_millis(30)).await;

    let mut frozen_registry = Settings::default();
    assert_eq!(
        seed_qepr_observation_registry(&mut frozen_registry, qepr_entry_boundary_ms).unwrap(),
        20,
        "lifecycle authorization uses the actual frozen QEPR observation portfolio"
    );
    let selected_day001 = frozen_registry
        .qepr_observation_registry
        .values()
        .find(|registration| registration.candidate_configuration_identity.candidate_id == "DAY001")
        .expect("the frozen portfolio contains DAY001");
    let qepr_configuration = selected_day001.configuration.clone();
    let selected_day001_identity = selected_day001.candidate_configuration_identity.clone();
    let mut qepr_candidate = strategy::ConfiguredCandidate::new(qepr_configuration.clone())
        .expect("frozen DAY001 configuration hashes canonically");
    let qepr_hash = qepr_configuration.content_hash().unwrap();
    assert_eq!(qepr_hash, selected_day001_identity.content_hash);
    qepr_candidate.validation_state = strategy::ConfigurationValidationState::SchemaValid;
    qepr_candidate.promotion_state = strategy::PromotionState::Approved;
    qepr_candidate.approval = Some(strategy::ConfigurationApproval {
        approver_id: "qepr-test-reviewer".into(),
        approved_content_hash: qepr_hash.clone(),
        approved_at_ms: qepr_entry_boundary_ms,
    });
    let qepr_settings_path = unique_path("qepr-day001-paper-lifecycle");
    artifact_cleanup.add(qepr_settings_path.clone());
    // Route the QEPR segment through the exact production Paper Exchange
    // responder used by main.rs; the earlier legacy lifecycle assertions keep
    // their existing responder fixture above.
    unsafe {
        std::env::set_var("PAPER_EXCHANGE_RSOCKET_URL", &paper_exchange_endpoint);
    }
    let mut qepr_state = strategy_cleanup_integration_tests::test_state(Settings::default());
    qepr_state.settings_path = qepr_settings_path.clone();
    qepr_state.dated_carry_path = unique_path("qepr-day001-paper-lifecycle-carry");
    artifact_cleanup.add(qepr_state.dated_carry_path.clone());
    let qepr_clock = Arc::clone(&paper_clock);
    qepr_state.benchmark_clock = Some(Arc::new(move || qepr_clock.load(Ordering::Acquire)));
    {
        let mut settings = qepr_state.settings.lock().await;
        settings.enabled = true;
        settings.entries_paused = false;
        // Strict QEPR execution is independent of research services and never
        // borrows exploratory authorization.
        settings.learning_enabled = false;
        settings.learning_observation_only = true;
        settings.exploratory_execution_authorized = false;
        settings.promotion_approval_mode = "manual".into();
        settings.qepr_observation_registry = frozen_registry.qepr_observation_registry.clone();
    }
    let qepr_router = configured_candidate_router_for_test(qepr_state.clone());
    let (load_status, load_receipt) = configured_candidate_http_post(
        qepr_router.clone(),
        "/internal/strategy/configured-candidates",
        serde_json::to_value(&qepr_candidate).unwrap(),
    )
    .await;
    assert_eq!(
        load_status, 200,
        "DAY001 remains load-only and disabled: {load_receipt}"
    );
    let candidate_identity: strategy::CandidateConfigurationIdentity =
        serde_json::from_value(load_receipt["candidateConfigurationIdentity"].clone())
            .expect("configured candidate receipt contains typed identity");
    assert_eq!(load_receipt["loaded"]["contentHash"], qepr_hash);
    assert_eq!(
        candidate_identity, selected_day001_identity,
        "executable configuration remains bound to the exact selected QEPR identity"
    );
    let empty_dashboard: Dashboard =
        serde_json::from_value(serde_json::json!({"best": [], "markets": {}})).unwrap();
    let _closed_gate_cycle = run_cycle_inner(&qepr_state, empty_dashboard.clone()).await;
    assert!(qepr_state.settings.lock().await.orders.is_empty());
    assert!(
        qepr_state
            .settings
            .lock()
            .await
            .configured_candidate_observations
            .values()
            .any(|observation| {
                observation.candidate_configuration_identity.candidate_id == "DAY001"
                    && !observation.paper_parity_gate_enabled
            }),
        "loaded DAY001 is observed while its default-closed paper/parity gate prevents orders"
    );
    let approval = test_qepr_paper_approval(
        &candidate_identity,
        current_time_ms().saturating_sub(1),
        qepr_state.now_ms().saturating_add(60_000),
    );
    let (gate_status, gate_receipt) = configured_candidate_http_post(
        qepr_router,
        "/internal/strategy/configured-candidates/paper-parity-gate",
        serde_json::json!({
            "approval": approval
        }),
    )
    .await;
    assert_eq!(
        gate_status, 200,
        "test-only evidence gate opens only this exact hash: {gate_receipt}"
    );
    assert_eq!(gate_receipt["enabled"], true);
    assert!(
        !qepr_state
            .settings
            .lock()
            .await
            .approved_candidate_configurations
            .values()
            .next()
            .unwrap()
            .enabled,
        "the per-candidate test gate does not mutate the loaded configuration's disabled state"
    );
    let portfolio_migration_time = qepr_state.now_ms();
    {
        let mut settings = qepr_state.settings.lock().await;
        assert!(
            initialize_active_portfolio_revision(&mut settings, portfolio_migration_time).unwrap()
        );
    }
    {
        let settings = qepr_state.settings.lock().await;
        let active = settings.active_portfolio_revision.as_ref().unwrap();
        let day001 = &active.entries["DAY001"];
        assert_eq!(day001.status, strategy::PortfolioEntryStatus::Enabled);
        assert_eq!(
            day001.configuration_hash.as_deref(),
            Some(qepr_hash.as_str())
        );
        assert_eq!(
            day001.execution_destination.as_deref(),
            Some("paper_exchange")
        );
        assert_eq!(settings.learning_enabled, false);
        assert_eq!(settings.exploratory_execution_authorized, false);
    }

    // Use a clean real PM ledger for DAY001 so unrelated positions/barriers
    // from the surrounding lifecycle fixture cannot affect its paper fills.
    let qepr_pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let qepr_pm_address = qepr_pm_listener.local_addr().unwrap();
    let qepr_pm_endpoint = format!("ws://{qepr_pm_address}");
    drop(qepr_pm_listener);
    let qepr_pm_db_path = unique_path("qepr-day001-pm-ledger").with_extension("sqlite");
    artifact_cleanup.add(qepr_pm_db_path.clone());
    let qepr_execution_context =
        position_management::positions::VerifiedCandidateExecutionContext {
            approved_instrument_type: feed_handlers::okx::connectivity::OkxInstrumentType::Spot,
            filters: feed_handlers::okx::connectivity::OkxInstrumentFilters {
                symbol: "BTC-USDT".into(),
                instrument_type: "SPOT".into(),
                status: "live".into(),
                tick_size: "0.01".into(),
                lot_size: "0.00001".into(),
                minimum_size: "0.00001".into(),
                minimum_notional: None,
                contract_type: None,
                contract_value: None,
                base_currency: Some("BTC".into()),
                quote_currency: Some("USDT".into()),
            },
            instrument_source_id: "feed_handlers:okx-public-instruments:v1".into(),
            instrument_observed_at_ms: 0,
            instrument_valid_until_ms: u64::MAX,
            account_source_id: "test:explicit-account-capability:v1".into(),
            account_observed_at_ms: 0,
            account_valid_until_ms: u64::MAX,
            account_mode: Some(position_management::positions::OkxAccountMode::Cash),
            position_mode: None,
            position_effect: position_management::positions::CandidatePositionEffect::OpenLong,
            side: position_management::positions::TradeSide::Buy,
            can_open_long: true,
            can_open_short: false,
            can_close_long: true,
            can_close_short: false,
        };
    let (qepr_pm_server, qepr_barrier_worker, qepr_market_mark_poller) =
        position_management::positions::start_test_rsocket_service_with_barrier_worker_and_market_mark_poller_and_candidate_execution_context(
            qepr_pm_db_path.clone(),
            qepr_pm_address.to_string(),
            Arc::clone(&paper_clock),
            "BTC-USDT",
            qepr_execution_context,
        )
        .await
        .expect("isolated real PM service uses the same replay clock and verified fixture execution context for DAY001");
    let _qepr_pm_abort = AbortOnDrop(qepr_pm_server.abort_handle());
    let _qepr_barrier_abort = AbortOnDrop(qepr_barrier_worker.abort_handle());
    let _qepr_mark_poller_abort = AbortOnDrop(qepr_market_mark_poller.abort_handle());
    qepr_state.set_position_management_endpoint_for_test(qepr_pm_endpoint.clone());
    // SAFETY: test endpoint environment is serialized and restored by the
    // enclosing lifecycle fixture's EndpointEnvironmentRestore guard.
    unsafe { std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &qepr_pm_endpoint) };

    let _before_open_cycle = run_cycle_inner(&qepr_state, empty_dashboard.clone()).await;
    assert!(
        qepr_state.settings.lock().await.orders.is_empty(),
        "the historical DAY001 next-open decision is not executable one millisecond before open"
    );
    paper_clock.store(qepr_entry_boundary_ms, Ordering::Release);
    tokio::time::sleep(Duration::from_millis(30)).await;
    let entry_cycle = match run_cycle_inner(&qepr_state, empty_dashboard.clone()).await {
        Ok(result) => result,
        Err((status, message)) => panic!("DAY001 entry cycle returned {status}: {message}"),
    };
    let qepr_order_result = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if qepr_state.settings.lock().await.orders.iter().any(|order| {
                order.strategy.as_deref() == Some("qepr_candidate")
                    && order.status == "resting"
                    && order.execution_order_id.is_some()
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if qepr_order_result.is_err() {
        let settings = qepr_state.settings.lock().await;
        let diagnostic = entry_cycle
            .entry_diagnostic
            .as_ref()
            .map(serde_json::to_value)
            .transpose()
            .unwrap();
        let observations = settings
            .configured_candidate_observations
            .values()
            .filter(|observation| {
                observation.candidate_configuration_identity.candidate_id == "DAY001"
            })
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        panic!(
            "real PM did not accept DAY001; cycle status={} reason={:?} entry diagnostic: {diagnostic:?}; observations: {observations:?}",
            entry_cycle.status, entry_cycle.reason,
        );
    }
    let qepr_resting_limit = qepr_state
        .settings
        .lock()
        .await
        .orders
        .iter()
        .rev()
        .find(|order| {
            order.strategy.as_deref() == Some("qepr_candidate") && order.status == "resting"
        })
        .and_then(|order| order.submitted_limit_price)
        .expect("resting DAY001 order exposes its production-submitted limit");
    // The deterministic source starts with a non-crossing book so earlier
    // lifecycle checks exercise passive resting behaviour. Advance it to the
    // valid executable quote only after the DAY001 order has been admitted.
    // Keep the quote just through the admitted limit so the unchanged Paper
    // Exchange matching path, rather than an injected fill, executes it.
    crossed_book.store(true, Ordering::Release);
    let qepr_crossing_bid = qepr_resting_limit - 0.02;
    let qepr_crossing_ask = qepr_resting_limit - 0.01;
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((qepr_crossing_bid, qepr_crossing_ask));
    // Advance the shared replay clock from the exact next-open instant after
    // admission. This gives the existing source-mark sampler a new executable
    // timestamp without sleeping for market time or changing freshness rules.
    paper_clock.fetch_add(4_000, Ordering::AcqRel);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if paper_market.book("BTC-USDT").is_some_and(|book| {
                book.bids
                    .first()
                    .is_some_and(|level| (level.price - qepr_crossing_bid).abs() < 1e-9)
                    && book
                        .asks
                        .first()
                        .is_some_and(|level| (level.price - qepr_crossing_ask).abs() < 1e-9)
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("FeedHandlers publishes the post-admission executable open quote");
    let mut qepr_entry_order = None;
    for attempt in 0..1_500 {
        if attempt % 10 == 0 {
            let _ = reconcile_maker_fills(&qepr_pm_endpoint, &qepr_state).await;
        }
        qepr_entry_order = qepr_state
            .settings
            .lock()
            .await
            .orders
            .iter()
            .rev()
            .find(|order| {
                order
                    .strategy
                    .as_deref()
                    .is_some_and(|strategy| strategy == "qepr_candidate")
            })
            .cloned();
        if qepr_entry_order
            .as_ref()
            .is_some_and(|order| order.status == "filled")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let qepr_entry_order = qepr_entry_order.expect("configured DAY001 order is durably recorded");
    let qepr_exchange_mark = qepr_state
        .paper_exchange_get("/internal/market-mark?symbol=BTC-USDT")
        .await
        .ok();
    let qepr_pm_orders =
        crate::service_rpc::position_get_at(&qepr_pm_endpoint, "/positions/orders")
            .await
            .ok();
    assert_eq!(
        qepr_entry_order.status,
        "filled",
        "configured DAY001 order fills through existing maker reconciliation: order={}, clock_ms={}, exchange_mark={}, pm_orders={}",
        serde_json::to_value(&qepr_entry_order).unwrap_or(serde_json::Value::Null),
        paper_clock.load(Ordering::Acquire),
        qepr_exchange_mark.unwrap_or(serde_json::Value::Null),
        qepr_pm_orders.unwrap_or(serde_json::Value::Null),
    );
    assert_eq!(qepr_entry_order.symbol, "BTC-USDT");
    assert!(qepr_entry_order.timestamp >= qepr_entry_boundary_ms);
    let qepr_open_position = qepr_state
        .settings
        .lock()
        .await
        .strategy_positions
        .get("BTC-USDT")
        .and_then(|lots| {
            lots.iter().find(|(strategy, position)| {
                let snapshot_matches = position
                    .candidate_configuration_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot["identity"]["candidateId"].as_str())
                    == Some("DAY001");
                (strategy.starts_with("qepr_candidate") || snapshot_matches)
                    && position.quantity > 0.0
                    && snapshot_matches
            })
        })
        .map(|(_, position)| position.clone())
        .expect("paper fill creates a candidate-attributed position with its immutable configuration snapshot");
    assert_eq!(
        qepr_open_position
            .candidate_configuration_snapshot
            .as_ref()
            .unwrap()["identity"]["candidateId"],
        "DAY001"
    );

    // Persist/restore AutoTrader state while the real PM position is still
    // open, then let the configured invalidation rule close it through the
    // existing exit order → PM → Paper Exchange path.
    let before_restart_settings = qepr_state.settings.lock().await.clone();
    persist_durable_settings_snapshot(&qepr_settings_path, &before_restart_settings)
        .expect("open DAY001 position and loaded config persist before restart");
    let recovered_settings = read_settings_database(&qepr_settings_path)
        .expect("DAY001 settings DB reads")
        .expect("open DAY001 state survives AutoTrader restart");
    let mut recovered_qepr_state =
        strategy_cleanup_integration_tests::test_state(Settings::default());
    recovered_qepr_state.settings_path = qepr_settings_path;
    recovered_qepr_state.set_position_management_endpoint_for_test(qepr_pm_endpoint.clone());
    let recovered_clock = Arc::clone(&paper_clock);
    recovered_qepr_state.benchmark_clock =
        Some(Arc::new(move || recovered_clock.load(Ordering::Acquire)));
    *recovered_qepr_state.settings.lock().await = recovered_settings;
    let recovered_open_position = recovered_qepr_state
        .settings
        .lock()
        .await
        .strategy_positions
        .get("BTC-USDT")
        .and_then(|lots| lots.values().find(|position| position.quantity > 0.0))
        .cloned()
        .expect("AutoTrader restart retains the open DAY001 position");
    let recovered_snapshot = recovered_open_position
        .candidate_configuration_snapshot
        .as_ref()
        .expect("restart retains the entry-time configuration snapshot");
    assert_eq!(
        recovered_snapshot["identity"]["candidateId"], "DAY001",
        "recovery preserves candidate attribution"
    );
    assert_eq!(
        recovered_snapshot["identity"]["configurationVersion"],
        candidate_identity.configuration_version
    );
    assert_eq!(
        recovered_snapshot["identity"]["contentHash"],
        candidate_identity.content_hash
    );
    assert_eq!(
        recovered_snapshot["configuration"]["exits"]["orderedRules"][0]["component"],
        "signal_invalidation",
        "the immutable snapshot retains the DAY001 exit policy"
    );

    // Revoke the active candidate while the position is open. New admissions
    // must stop, while PM continues to evaluate the entry-time snapshot.
    let recovered_qepr_router = configured_candidate_router_for_test(recovered_qepr_state.clone());
    let (rollback_status, rollback_receipt) = configured_candidate_http_post(
        recovered_qepr_router,
        "/internal/strategy/configured-candidates/rollback",
        serde_json::json!({
            "candidateConfigurationIdentity": candidate_identity,
            "reason": "test verifies revocation blocks entries but preserves open-position exits"
        }),
    )
    .await;
    assert_eq!(
        rollback_status, 200,
        "exact DAY001 hash revokes: {rollback_receipt}"
    );
    assert!(
        rollback_receipt["rollback"]["rolledBackAtMs"]
            .as_u64()
            .is_some()
    );
    let qepr_entry_order_count = recovered_qepr_state
        .settings
        .lock()
        .await
        .orders
        .iter()
        .filter(|order| {
            order.strategy.as_deref() == Some("qepr_candidate")
                && order.side == "buy"
                && order.purpose == "signal"
        })
        .count();

    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((100.70, 100.72));
    paper_clock.store(
        qepr_entry_boundary_ms
            .saturating_add(2 * QEPR_DAY_MS)
            .saturating_add(4_000),
        Ordering::Release,
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    let _revoked_cycle = run_cycle_inner(&recovered_qepr_state, empty_dashboard.clone()).await;
    assert_eq!(
        recovered_qepr_state
            .settings
            .lock()
            .await
            .orders
            .iter()
            .filter(|order| {
                order.strategy.as_deref() == Some("qepr_candidate")
                    && order.side == "buy"
                    && order.purpose == "signal"
            })
            .count(),
        qepr_entry_order_count,
        "revoked DAY001 does not produce another entry while its old position remains open"
    );
    let _exit_cycle = run_cycle_inner(&recovered_qepr_state, empty_dashboard.clone()).await;
    run_position_maintenance(&recovered_qepr_state)
        .await
        .expect("production position-maintenance path evaluates the completed DAY001 invalidation");
    let qepr_exit_order = tokio::time::timeout(Duration::from_secs(15), async {
        let mut reconcile_attempts = 0_u32;
        loop {
            reconcile_attempts = reconcile_attempts.saturating_add(1);
            if reconcile_attempts % 10 == 0 {
                let _ = run_position_maintenance(&recovered_qepr_state).await;
            }
            if let Some(order) = recovered_qepr_state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .rev()
                .find(|order| {
                    order.symbol == "BTC-USDT"
                        && order.side == "sell"
                        && order.purpose == "research-regime-exit"
                        && order.status == "filled"
                        && order.timestamp >= qepr_entry_boundary_ms
                })
                .cloned()
            {
                break Some(order);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .ok()
    .flatten();
    let qepr_exit_state_orders = recovered_qepr_state
        .settings
        .lock()
        .await
        .orders
        .iter()
        .filter(|order| order.symbol == "BTC-USDT")
        .map(|order| {
            (
                order.timestamp,
                order.side.clone(),
                order.purpose.clone(),
                order.status.clone(),
                order.failure_reason.clone(),
                order.execution_order_id.clone(),
                order.filled_quantity,
            )
        })
        .collect::<Vec<_>>();
    let qepr_exit_pm_orders =
        crate::service_rpc::position_get_at(&qepr_pm_endpoint, "/positions/orders")
            .await
            .ok();
    assert!(
        qepr_exit_order
            .as_ref()
            .is_some_and(|order| order.status == "filled"),
        "persisted DAY001 invalidation reaches Position Management and Paper Exchange; state_orders={:?}; pm_open_order_count={}",
        qepr_exit_state_orders,
        qepr_exit_pm_orders
            .as_ref()
            .and_then(|orders| orders["orders"].as_array())
            .map_or(0, Vec::len),
    );
    let qepr_exit_order = qepr_exit_order.expect("filled DAY001 signal-invalidation order exists");
    assert!(
        qepr_exit_order.timestamp > qepr_entry_order.timestamp,
        "the real exit order timestamp advances monotonically after the filled entry"
    );
    assert_ne!(
        qepr_exit_order.timestamp, qepr_entry_order.timestamp,
        "entry and exit order identities cannot collide on a replay timestamp"
    );
    assert!(
        qepr_exit_order.fees_paid > 0.0,
        "exit fill fees are recorded"
    );
    let qepr_closed_state = recovered_qepr_state.settings.lock().await.clone();
    assert!(
        qepr_closed_state
            .strategy_positions
            .get("BTC-USDT")
            .is_none_or(|lots| lots
                .values()
                .all(|position| position.quantity.abs() <= 1e-12))
    );
    let qepr_trade_id = qepr_open_position
        .trade_id
        .as_deref()
        .expect("candidate exit retains the persisted canonical trade identity");
    let qepr_reconciliation = crate::service_rpc::position_request(
        "GET",
        &format!("/positions/closed-trade-reconciliation?trade_id={qepr_trade_id}"),
        None,
    )
    .await
    .expect("real PM reconciles DAY001 Paper Exchange settlement and fees");
    assert_eq!(qepr_reconciliation.status, 200);
    assert_eq!(qepr_reconciliation.body["status"], "reconciled");
    let qepr_fills = qepr_reconciliation.body["receipt"]["fills"]
        .as_array()
        .expect("reconciled DAY001 entry and exit fills are listed");
    assert!(qepr_fills.len() >= 2);
    assert!(qepr_fills.iter().all(|fill| {
        fill["pm_fill_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("pm-fill:v1:"))
            && fill["paper_exchange_execution_id"]
                .as_str()
                .is_some_and(|id| !id.trim().is_empty())
    }));
    assert!(qepr_fills.iter().all(|fill| {
        fill["pm_fee_amount"]
            .as_f64()
            .is_some_and(|fee| fee.is_finite() && fee < 0.0)
            && fill["pm_fee_amount"] == fill["paper_exchange_fee_amount"]
    }));
    let qepr_paper_ledger = qepr_state
        .paper_exchange_get("/internal/orders/match/ledger?after_cursor=0&limit=500")
        .await
        .expect("actual Paper Exchange RSocket service returns its durable match ledger");
    assert_eq!(qepr_paper_ledger["reconciliation_eligible"], false);
    assert_eq!(qepr_paper_ledger["page_complete"], true);
    let qepr_paper_rows = qepr_paper_ledger["rows"]
        .as_array()
        .expect("Paper Exchange ledger rows are present");
    let paper_execution_ids = qepr_fills
        .iter()
        .filter_map(|fill| fill["paper_exchange_execution_id"].as_str())
        .collect::<BTreeSet<_>>();
    assert!(
        paper_execution_ids
            .iter()
            .all(|execution_id| qepr_paper_rows
                .iter()
                .any(|row| row["source_execution_id"] == *execution_id)),
        "Position Management fills must join the actual Paper Exchange ledger by execution ID"
    );
    let paper_exchange_order_ids = qepr_fills
        .iter()
        .map(|fill| {
            let execution_id = fill["paper_exchange_execution_id"]
                .as_str()
                .expect("reconciled fill names its Paper Exchange execution");
            qepr_paper_rows
                .iter()
                .find(|row| row["source_execution_id"] == execution_id)
                .and_then(|row| row["order_id"].as_str())
                .expect("durable Paper Exchange ledger row carries the order ID")
                .to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(paper_exchange_order_ids.len(), 2);
    eprintln!(
        "QEPR_REAL_PAPER_LIFECYCLE_EVIDENCE {}",
        serde_json::json!({
            "candidate_id": candidate_identity.candidate_id,
            "configuration_version": candidate_identity.configuration_version,
            "configuration_hash": candidate_identity.content_hash,
            "trade_id": qepr_trade_id,
            "entry_autotrader_decision_id": qepr_entry_order.decision_id,
            "entry_autotrader_order_timestamp": qepr_entry_order.timestamp,
            "entry_position_management_order_id": qepr_entry_order.execution_order_id,
            "exit_autotrader_decision_id": qepr_exit_order.decision_id,
            "exit_autotrader_order_timestamp": qepr_exit_order.timestamp,
            "paper_exchange_order_ids": paper_exchange_order_ids,
            "position_management_fills": qepr_fills,
            "paper_exchange_ledger_rows": qepr_paper_rows,
            "paper_exchange_ledger_epoch": qepr_paper_ledger["source_epoch"],
            "paper_exchange_ledger_max_cursor": qepr_paper_ledger["max_cursor"],
            "reconciliation_status": qepr_reconciliation.body["status"]
        })
    );
    let entry_notional = qepr_fills
        .iter()
        .filter(|fill| fill["role"] == "entry")
        .map(|fill| {
            fill["pm_quantity"].as_f64().unwrap_or_default()
                * fill["pm_execution_price"].as_f64().unwrap_or_default()
        })
        .sum::<f64>();
    let gross_cashflow = qepr_fills
        .iter()
        .map(|fill| {
            let notional = fill["pm_quantity"].as_f64().unwrap_or_default()
                * fill["pm_execution_price"].as_f64().unwrap_or_default();
            if fill["role"] == "entry" {
                -notional
            } else {
                notional
            }
        })
        .sum::<f64>();
    let total_fees = qepr_fills
        .iter()
        .map(|fill| fill["pm_fee_amount"].as_f64().unwrap_or_default().abs())
        .sum::<f64>();
    let realized_net_usd = gross_cashflow - total_fees;
    let realized_net_percent = realized_net_usd / entry_notional * 100.0;
    assert!(realized_net_percent.is_finite());
    assert!(qepr_closed_state.realized_pnl.is_finite());
    let auto_trader_realized_delta =
        qepr_closed_state.realized_pnl - before_restart_settings.realized_pnl;
    assert!(
        (auto_trader_realized_delta - realized_net_usd).abs() <= 0.01,
        "AutoTrader realized P&L must equal matched PM cashflow less both settled fees: auto_delta={auto_trader_realized_delta}, pm_net={realized_net_usd}, net_percent={realized_net_percent}"
    );
    run_real_frozen_candidate_lifecycle(
        &frozen_registry,
        "DAY005",
        Arc::clone(&configured_candles),
        Arc::clone(&paper_clock),
        Arc::clone(&crossed_book),
        Arc::clone(&exit_quote),
        Arc::clone(&paper_market),
        &mut artifact_cleanup,
    )
    .await;
    if let Some(server) = pm_server.take() {
        server.abort();
        let _ = server.await;
    }
    if let Some(worker) = barrier_worker.take() {
        worker.abort();
        let _ = worker.await;
    }
    if let Some(poller) = market_mark_poller.take() {
        poller.abort();
        let _ = poller.await;
    }
    exchange_and_learning_server.abort();
    let _ = std::fs::remove_file(&state.settings_path);
    let _ = std::fs::remove_file(&sqlite_path);
    let _ = std::fs::remove_file(sqlite_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(sqlite_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&state.dated_carry_path);
    let _ = std::fs::remove_file(&pm_db_path);
    let _ = std::fs::remove_file(pm_db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(pm_db_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&learning_db_path);
    let _ = std::fs::remove_file(learning_db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(learning_db_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&paper_ledger_path);
    let _ = std::fs::remove_file(paper_ledger_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(paper_ledger_path.with_extension("sqlite-shm"));
}

#[test]
fn rectangle_entry_exit_persists_in_real_position_management_ledger_across_restart() {
    // This composed lifecycle intentionally retains a large amount of service,
    // ledger, and restart state in one future. Give the deterministic test a
    // bounded dedicated stack rather than relying on Cargo's small test-thread
    // default or requiring a process-wide RUST_MIN_STACK override.
    std::thread::Builder::new()
        .name("rectangle-real-pm-lifecycle".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("rectangle lifecycle Tokio runtime builds")
                .block_on(rectangle_entry_exit_persists_in_real_position_management_ledger_across_restart_inner())
    })
        .expect("rectangle lifecycle test thread spawns")
        .join()
        .expect("rectangle lifecycle test thread completes");
}

async fn rectangle_entry_exit_persists_in_real_position_management_ledger_across_restart_inner() {
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();

    let exchange_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let exchange_address = exchange_listener.local_addr().unwrap();
    let exchange_endpoint = format!("ws://{exchange_address}");

    let first_pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first_pm_address = first_pm_listener.local_addr().unwrap();
    let first_pm_endpoint = format!("ws://{first_pm_address}");
    let second_pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_pm_address = second_pm_listener.local_addr().unwrap();
    let second_pm_endpoint = format!("ws://{second_pm_address}");

    let pm_db_path = unique_path("real-pm-ledger").with_extension("sqlite");
    let learning_db_path = unique_path("real-pm-learning").with_extension("sqlite");
    let paper_ledger_path = unique_path("real-paper-exchange-ledger").with_extension("sqlite");
    let mut artifact_cleanup = LifecycleArtifactCleanup(Vec::new());
    artifact_cleanup.add(pm_db_path.clone());
    artifact_cleanup.add(learning_db_path.clone());
    artifact_cleanup.add(paper_ledger_path.clone());
    let _restore_paper_environment = IntegrationEnvironmentRestore(
        [
            "FEED_HANDLERS_RSOCKET_URL",
            "PAPER_EXCHANGE_EXECUTION_LEDGER_FILE",
            "PAPER_EXCHANGE_PORTFOLIO_ID",
            "PAPER_ACCOUNT_INITIAL_CASH",
            "PAPER_EXCHANGE_FEE_SCHEDULE_ID",
            "PAPER_EXCHANGE_FEE_SCHEDULE_VERSION",
            "PAPER_OKX_SPOT_MAKER_FEE_RATE",
            "PAPER_OKX_SPOT_TAKER_FEE_RATE",
        ]
        .into_iter()
        .map(|name| (name, std::env::var_os(name)))
        .collect(),
    );
    let feed_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let feed_address = feed_listener.local_addr().unwrap();
    let feed_endpoint = format!("ws://{feed_address}");
    // Reserve all ephemeral ports simultaneously so successive fixtures
    // cannot select the same just-released address.
    drop((
        exchange_listener,
        first_pm_listener,
        second_pm_listener,
        feed_listener,
    ));
    // SAFETY: this test holds the service endpoint environment lock and uses
    // RAII restoration for every Paper Exchange and deterministic feed value.
    unsafe {
        std::env::set_var("FEED_HANDLERS_RSOCKET_URL", &feed_endpoint);
        std::env::set_var("PAPER_EXCHANGE_EXECUTION_LEDGER_FILE", &paper_ledger_path);
        std::env::set_var("PAPER_EXCHANGE_PORTFOLIO_ID", "real-pm-lifecycle-portfolio");
        std::env::set_var("PAPER_ACCOUNT_INITIAL_CASH", "10000");
        std::env::set_var("PAPER_EXCHANGE_FEE_SCHEDULE_ID", "fixture-fees");
        std::env::set_var("PAPER_EXCHANGE_FEE_SCHEDULE_VERSION", "fixture-v1");
        std::env::set_var("PAPER_OKX_SPOT_MAKER_FEE_RATE", "0.001");
        std::env::set_var("PAPER_OKX_SPOT_TAKER_FEE_RATE", "0.001");
    }
    // All services use the same deterministic virtual clock. Its one-time
    // base is one second behind wall time, and the feed advances by its 10ms
    // emission cadence so PM and Learning retain their production freshness checks.
    let initial_paper_timestamp_ms = current_time_ms().saturating_sub(1_000);
    let paper_clock = Arc::new(AtomicU64::new(initial_paper_timestamp_ms));
    let feed_paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let crossed_book = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let exit_quote = Arc::new(StdMutex::new(None));
    let feed = DeterministicBookFeed {
        clock: Arc::clone(&paper_clock),
        initial_timestamp_ms: initial_paper_timestamp_ms,
        interval_ms: 2_000,
        paused: Arc::clone(&feed_paused),
        crossed: Arc::clone(&crossed_book),
        exit_quote: Arc::clone(&exit_quote),
        ..DeterministicBookFeed::default()
    };
    let _feed_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(feed_address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(feed.clone()))))
            .serve()
            .await
            .expect("deterministic FeedHandlers boundary should serve book events");
    });
    let _feed_abort = AbortOnDrop(_feed_server.abort_handle());
    let paper_market = paper_exchange::market_data::MarketData::new_with_virtual_clock_for_test(
        Arc::clone(&paper_clock),
    );
    paper_market
        .ensure_book_subscription("BTC-USDT")
        .await
        .unwrap();
    paper_market
        .ensure_book_subscription("USDT-USD")
        .await
        .unwrap();
    // The feed server is an asynchronous boundary; allow multiple 10ms book
    // emissions under serial-suite load without changing production gates.
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let sourced = |symbol: &str| {
                paper_market.book(symbol).is_some_and(|book| {
                    book.source_epoch
                        .as_deref()
                        .is_some_and(|value| !value.is_empty())
                        && book.source_cursor.is_some_and(|cursor| cursor > 0)
                        && book
                            .source_record_id
                            .as_deref()
                            .is_some_and(|value| !value.is_empty())
                })
            };
            if sourced("BTC-USDT") && sourced("USDT-USD") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("deterministic FeedHandlers book reaches real Paper Exchange MarketData");
    let paper_market_router = paper_exchange::market_data::router(Arc::clone(&paper_market));
    let paper_orders_router =
        paper_exchange::orders_api::router(Arc::clone(&paper_market)).unwrap();
    let paper_router = paper_market_router.merge(paper_orders_router);
    let book_response = paper_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/internal/market-book?symbol=BTC-USDT")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .expect("composed Paper Exchange router should serve market-book");
    assert_eq!(book_response.status(), axum::http::StatusCode::OK);
    let book_bytes = book_response
        .into_body()
        .collect()
        .await
        .expect("market-book response body should be readable")
        .to_bytes();
    let sourced_book: serde_json::Value = serde_json::from_slice(&book_bytes)
        .expect("market-book response should contain its JSON snapshot");
    assert!(
        sourced_book["source_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert!(
        sourced_book["source_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
    );
    assert!(
        sourced_book["updated_at_ms"]
            .as_u64()
            .is_some_and(|timestamp| {
                timestamp > 0 && timestamp <= paper_clock.load(Ordering::Acquire)
            })
    );
    assert_eq!(sourced_book["bids"][0]["price"], 100.0);
    assert_eq!(sourced_book["bids"][0]["size"], 10.0);
    assert_eq!(sourced_book["asks"][0]["price"], 100.02);
    assert_eq!(sourced_book["asks"][0]["size"], 10.0);
    let (learning_router, learning_coordinator) =
        learning::router_with_scout_coordinator(learning_db_path.clone(), "")
            .expect("test uses the real Learning coordinator and HTTP routes");
    super::enable_learning_app_for_test(&learning_router, false, "automatic").await;
    let responder = LifecycleResponder {
        learning_router: Arc::new(StdMutex::new(learning_router)),
        paper_exchange_router: Arc::new(StdMutex::new(Some(paper_router))),
        paper_market: Arc::new(StdMutex::new(Some(Arc::clone(&paper_market)))),
        ..LifecycleResponder::default()
    };
    let service = responder.clone();
    let exchange_and_learning_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(exchange_address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
            .serve()
            .await
            .expect("local Paper Exchange and Learning test services must run");
    });
    let _exchange_learning_abort = AbortOnDrop(exchange_and_learning_server.abort_handle());
    tokio::time::sleep(Duration::from_millis(20)).await;

    let previous_position_endpoint = std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL");
    let previous_learning_endpoint = std::env::var_os("LEARNING_RSOCKET_URL");
    let previous_paper_exchange_endpoint = std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL");
    let _restore_endpoints = EndpointEnvironmentRestore {
        position: previous_position_endpoint,
        learning: previous_learning_endpoint,
        paper_exchange: previous_paper_exchange_endpoint,
    };
    // SAFETY: this fixture serializes endpoint mutations, uses local services,
    // and restores each variable before returning.
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &first_pm_endpoint);
        std::env::set_var("LEARNING_RSOCKET_URL", &exchange_endpoint);
        std::env::set_var("PAPER_EXCHANGE_RSOCKET_URL", &exchange_endpoint);
    }

    position_management::positions::set_test_usd_rates(std::collections::BTreeMap::from([
        ("USD".to_owned(), 1.0),
        ("USDT".to_owned(), 1.0),
    ]));
    let (first_pm_server, first_barrier_worker, first_market_mark_poller) =
        position_management::positions::start_test_rsocket_service_with_barrier_worker_and_market_mark_poller(
            pm_db_path.clone(),
            first_pm_address.to_string(),
            Arc::clone(&paper_clock),
            "BTC-USDT",
        )
        .await
        .expect("real PM service, barrier worker and sourced mark poller should start");
    let mut pm_server = Some(first_pm_server);
    let mut barrier_worker = Some(first_barrier_worker);
    let mut market_mark_poller = Some(first_market_mark_poller);
    let _first_pm_abort = AbortOnDrop(pm_server.as_ref().unwrap().abort_handle());
    let _first_barrier_abort = AbortOnDrop(barrier_worker.as_ref().unwrap().abort_handle());
    let _first_mark_poller_abort = AbortOnDrop(market_mark_poller.as_ref().unwrap().abort_handle());
    tokio::time::sleep(Duration::from_millis(20)).await;

    let fixture_index = 700_101;
    let mut state = benchmark_precomputed_ingress_state("real-pm-lifecycle");
    {
        let mut settings = state.settings.lock().await;
        settings.learning_enabled = true;
        settings.learning_observation_only = false;
        settings.promotion_approval_mode = "automatic".into();
    }
    artifact_cleanup.add(state.settings_path.clone());
    let autotrader_clock = Arc::clone(&paper_clock);
    state.benchmark_clock = Some(Arc::new(move || autotrader_clock.load(Ordering::Acquire)));
    state.settings_path = unique_path("real-pm-auto-trader");
    state.dated_carry_path = unique_path("real-pm-carry");
    let sqlite_path = state.settings_path.clone();
    artifact_cleanup.add(sqlite_path.clone());
    artifact_cleanup.add(state.dated_carry_path.clone());
    let (mut dashboard, _, trailing_profile_parameters) = versioned_trailing_lifecycle_dashboard(
        fixture_index,
        "real-pm-source-700101",
        paper_clock.load(Ordering::Acquire),
    );
    let mut policy =
        exit_profile_policy("BTC-USDT", "live-momentum", 0.50, 0.80, current_time_ms());
    // Match the production profile adapter: stored learned parameters and
    // profile-bound exit policy values are overlaid on Strategy's bounded
    // parameter set before its identity is calculated and consumed.
    let mut learned_parameters = trailing_profile_parameters;
    learned_parameters.extend(super::exit_protection_policy_parameters(&policy));
    let trailing_profile_parameters = strategy::effective_parameter_values(
        Strategy::LiveMomentum,
        "BTC-USDT",
        &learned_parameters,
        &BTreeMap::new(),
        None,
    );
    let trailing_profile_id =
        strategy::profile_id("BTC-USDT", "live-momentum", &trailing_profile_parameters);
    let active_learning_profile = strategy::StrategyProfile {
        profile_id: trailing_profile_id.clone(),
        version: 1,
        symbol: "BTC-USDT".into(),
        strategy: "live-momentum".into(),
        parameters: trailing_profile_parameters.clone(),
        learning_samples: 40,
        positive_samples: 24,
        realized_pnl: 2.0,
    };
    let handoff = learning::test_support::persisted_certificate_handoff(
        active_learning_profile,
        dashboard.best[0].timestamp,
    )
    .await;
    assert_eq!(handoff.certificate["status"], "validated");
    assert_eq!(handoff.certificate["profileId"], trailing_profile_id);
    assert_eq!(handoff.certificate["profileVersion"], 1);
    let certificate_id = handoff.certificate["certificateId"]
        .as_str()
        .expect("resolver returned exact persisted certificate")
        .to_owned();
    let structure_learning_snapshot =
        learning::test_support::synthetic_structure_policy_snapshot_for_profile(
            &trailing_profile_id,
            1,
        )
        .await;
    assert_eq!(structure_learning_snapshot["synthetic"], true);
    let test_only_token = learning::test_support::TEST_ONLY_SYNTHETIC_ACTION_TOKEN;
    assert_eq!(
        structure_learning_snapshot["test_only_token"],
        test_only_token
    );
    let strict_test_certificate =
        &structure_learning_snapshot["structure_policy_assessments"][0]["action_certificate"];
    assert_eq!(strict_test_certificate["status"], "validated");
    assert_eq!(strict_test_certificate["syntheticEvidencePresent"], true);
    assert_eq!(strict_test_certificate["testOnlyToken"], test_only_token);
    let structure_strategy_envelope =
        learning::test_support::test_only_scope_structure_policy_snapshot(
            &structure_learning_snapshot,
            strategy::Strategy::LiveMomentum,
        );
    assert_eq!(structure_strategy_envelope["synthetic"], true);
    assert_eq!(structure_strategy_envelope["mechanism_only"], true);
    let strategy_scoped_structure_policies: Vec<strategy::LearnedStructurePolicy> =
        serde_json::from_value(
            structure_strategy_envelope["snapshot"]["structure_policies"].clone(),
        )
        .expect("Learning Strategy adapter projects the strict test-only policy");
    assert_eq!(strategy_scoped_structure_policies.len(), 1);
    let learning_structure_policy = strategy_scoped_structure_policies[0].clone();
    assert!(learning_structure_policy.synthetic_evidence);
    assert_eq!(
        learning_structure_policy.test_only_token.as_deref(),
        Some(test_only_token)
    );
    assert!(learning_structure_policy.has_valid_contract());
    assert!(!learning_structure_policy.is_publishable());
    let source_event_id = strict_test_certificate["sourceEventIds"][0]
        .as_str()
        .expect("strict certificate source event")
        .to_owned();
    let confirmed_at_ms = dashboard.best[0].timestamp / 1_000 * 1_000;
    assert_eq!(dashboard.best[0].direction, "bullish");
    let rectangle_parameters = BTreeMap::from([
        ("shared_confirmed_channel_lines".to_owned(), 1.0),
        (
            "confirmed_alternating_boundary_interactions".to_owned(),
            4.0,
        ),
        ("minimum_formation_bars".to_owned(), 10.0),
        ("maximum_formation_bars".to_owned(), 100.0),
        ("maximum_boundary_drift_atr".to_owned(), 0.25),
        ("minimum_width_atr".to_owned(), 0.5),
        ("maximum_width_atr".to_owned(), 8.0),
        ("strict_closed_bar_breakout".to_owned(), 1.0),
        ("invalidation_close_reclaims_rectangle".to_owned(), 1.0),
        ("expiry_bars_after_line_confirmation".to_owned(), 20.0),
    ]);
    let rectangle_parameters_sha256 =
        strategy::StructureAttribution::parameters_sha256_for(&rectangle_parameters)
            .strip_prefix("sha256:")
            .expect("canonical SHA-256 prefix")
            .to_owned();
    let rectangle_expiry_at_ms = confirmed_at_ms.saturating_add(600_000);
    let rectangle_geometry = strategy::StructurePatternGeometry {
        detector_id: "CLASS-RECTANGLE:v1".into(),
        harmonic_geometry: None,
        observed_at_ms: Some(confirmed_at_ms),
        pivots: Some(vec![
            (confirmed_at_ms - 400, 99.6),
            (confirmed_at_ms - 300, 98.7),
            (confirmed_at_ms - 200, 99.7),
            (confirmed_at_ms - 100, 98.8),
        ]),
        pivot_detection_at_ms: Some(vec![
            confirmed_at_ms - 390,
            confirmed_at_ms - 290,
            confirmed_at_ms - 190,
            confirmed_at_ms - 90,
        ]),
        pivot_confirmation_at_ms: Some(vec![
            confirmed_at_ms - 380,
            confirmed_at_ms - 280,
            confirmed_at_ms - 180,
            confirmed_at_ms - 80,
        ]),
        invalidation_anchor_index: Some(3),
        invalidation_level: Some(98.8),
        target_level: Some(100.75),
        occurred_at_ms: Some(confirmed_at_ms - 400),
        detected_at_ms: Some(confirmed_at_ms - 90),
        confirmed_at_ms: Some(confirmed_at_ms),
        invalidated_at_ms: None,
        expired_at_ms: None,
        expiry_at_ms: Some(rectangle_expiry_at_ms),
    };
    let rectangle_projection = strategy::StructureReversalProjection {
        detector_id: "CLASS-RECTANGLE:v1".into(),
        result: "match".into(),
        direction: Some("bullish".into()),
        timeframe_ms: 60_000,
        availability: "available".into(),
        market_stream_status: "continuous".into(),
        level: Some(98.8),
        target_level: Some(100.75),
        occurred_at_ms: Some(confirmed_at_ms - 400),
        detected_at_ms: Some(confirmed_at_ms - 90),
        confirmed_at_ms: Some(confirmed_at_ms),
        expiry_at_ms: Some(rectangle_expiry_at_ms),
        pattern_geometry: Some(rectangle_geometry),
        opportunity_cluster_id: Some("op1-00000000000000000000000000000001".into()),
        catalogue_id: Some("CLASS-RECTANGLE".into()),
        opportunity_identity_version: Some(1),
        detector_version: Some("CLASS-RECTANGLE:v1".into()),
        variant_id: Some("default".into()),
        parameters_sha256: Some(rectangle_parameters_sha256),
        parameters: Some(rectangle_parameters),
        ..Default::default()
    };
    let structure_attribution = rectangle_projection
        .source_attribution(Some("trend"), None)
        .expect("exact source rectangle projection produces attribution");
    dashboard.best[0].candle_reversals = vec![rectangle_projection];
    assert!(structure_attribution.is_valid());
    let mut rectangle_envelope =
        learning::test_support::test_only_structure_policy_mechanism_fixture(
            current_time_ms(),
            &trailing_profile_id,
            1,
            "trend",
        )
        .qualification;
    rectangle_envelope.qualification.action = strategy::StructurePolicyAction {
        schema_version: 1,
        entry_timing: "confirmation_close".into(),
        entry_buffer_atr: None,
        stop_anchor: "pattern_invalidation".into(),
        stop_buffer_atr: 0.0,
        target_anchor: "pattern_target".into(),
        trailing_activation_percent: None,
        trailing_distance_percent: None,
        pattern_boundary: Some(strategy::core::feedback::StructurePatternBoundarySelector {
            pattern_id: "CLASS-RECTANGLE".into(),
            stop_anchor: "pattern_invalidation".into(),
            target_anchor: "pattern_target".into(),
        }),
    };
    rectangle_envelope.qualification.identity = strategy::StructurePolicyIdentity {
        schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
        catalogue_id: structure_attribution.catalogue_id.clone(),
        detector_id: structure_attribution.detector_id.clone(),
        detector_version: structure_attribution.detector_version.clone(),
        variant_id: structure_attribution.variant_id.clone(),
        parameters_sha256: structure_attribution.parameters_sha256.clone(),
        parameters: structure_attribution.parameters.clone(),
        context: structure_attribution
            .context
            .as_ref()
            .map(|context| context.policy_scope()),
    };
    rectangle_envelope.qualification.attribution = structure_attribution.clone();
    rectangle_envelope.qualification.direction = "bullish".into();
    rectangle_envelope.qualification.timeframe = "60000ms".into();
    rectangle_envelope.qualification.horizon_seconds = 60;
    let rectangle_fixture =
        learning::test_support::test_only_publish_structure_policy_mechanism(rectangle_envelope)
            .expect("exact test-only rectangle action is publishable for isolated consumption");
    let mut structure_policy = rectangle_fixture.policy;
    // The actual reversal source attribution has no horizon scope; the
    // mechanism-envelope builder requires a concrete horizon for its generic
    // qualification shape, so align the consumer DTO with the exact source.
    structure_policy.horizon_seconds = None;
    let structure_policy_test_only_token = rectangle_fixture.capability_token;
    assert!(structure_policy.has_valid_contract());
    assert!(!structure_policy.is_publishable());
    assert!(structure_policy.synthetic_evidence);
    assert_eq!(
        structure_policy.test_only_token.as_deref(),
        Some(structure_policy_test_only_token.as_str())
    );
    assert_eq!(structure_policy.identity.catalogue_id, "CLASS-RECTANGLE");
    assert_eq!(structure_policy.identity.detector_id, "CLASS-RECTANGLE:v1");
    assert_eq!(
        structure_policy.identity.detector_version,
        "CLASS-RECTANGLE:v1"
    );
    assert_eq!(structure_policy.identity.variant_id, "default");
    let mut adapted_snapshot: strategy::LearnedProfileSnapshot =
        serde_json::from_value(handoff.strategy_snapshot.clone())
            .expect("Learning Strategy adapter produces a typed profile snapshot");
    adapted_snapshot.structure_policies = strategy_scoped_structure_policies;
    assert!(
        adapted_snapshot
            .walk_forward_evidence
            .values()
            .any(|evidence| {
                evidence
                    .validation_lineage
                    .as_ref()
                    .and_then(|lineage| lineage.source_certificate_id.as_deref())
                    .is_some_and(|id| {
                        id.starts_with(
                learning::test_support::TEST_ONLY_SYNTHETIC_WALK_FORWARD_CERTIFICATE_PREFIX
        )
                    })
            }),
        "the synthetic handoff must mark its otherwise production-shaped evidence"
    );
    AutoTraderSocketApi::for_test_state(state.clone())
        .apply_learning_snapshot(adapted_snapshot.clone())
        .await;
    assert!(
        state
            .settings
            .lock()
            .await
            .learned_walk_forward_evidence
            .is_empty(),
        "operational Learning ingestion must reject synthetic walk-forward evidence"
    );
    assert!(
        !super::apply_test_only_synthetic_walk_forward_snapshot(
            &state,
            adapted_snapshot.clone(),
            "wrong-capability"
        )
        .await
    );
    assert!(
        super::apply_test_only_synthetic_walk_forward_snapshot(
            &state,
            adapted_snapshot,
            learning::test_support::TEST_ONLY_SYNTHETIC_WALK_FORWARD_TOKEN
        )
        .await
    );
    let test_policy_key = format!(
        "{}:v{}",
        structure_policy.policy_id, structure_policy.policy_version
    );
    assert!(
        state
            .settings
            .lock()
            .await
            .learned_structure_policies
            .is_empty(),
        "operational Learning snapshot ingestion must reject a test-only certificate"
    );
    let isolated_structure_policies = super::apply_test_only_structure_policies(
        vec![structure_policy.clone()],
        current_time_ms(),
        &structure_policy_test_only_token,
    );
    assert_eq!(isolated_structure_policies.len(), 1);
    {
        let mut settings = state.settings.lock().await;
        settings.stop_loss_percent = 1.5;
        settings.test_only_structure_policy_token = Some(structure_policy_test_only_token.clone());
        settings.learned_structure_policies = isolated_structure_policies;
    }
    assert_eq!(
        state
            .settings
            .lock()
            .await
            .learned_structure_policies
            .get(&test_policy_key),
        Some(&structure_policy),
        "only the isolated test capability can consume the strict test policy"
    );
    let auto_trader_evidence = state
        .settings
        .lock()
        .await
        .learned_walk_forward_evidence
        .clone();
    let exact_evidence = auto_trader_evidence
        .values()
        .find(|evidence| {
            evidence
                .validation_lineage
                .as_ref()
                .and_then(|lineage| lineage.source_certificate_id.as_deref())
                .and_then(|id| {
                    id.strip_prefix(
                        learning::test_support::TEST_ONLY_SYNTHETIC_WALK_FORWARD_CERTIFICATE_PREFIX,
                    )
                })
                == Some(certificate_id.as_str())
        })
        .expect("AutoTrader snapshot resolution stores the Learning-generated certificate");
    assert!(
        exact_evidence.last_sample_timestamp_ms
            > dashboard.best[0].timestamp.saturating_sub(86_400_000),
        "producer latest sample {} must be inside the unchanged 24h evidence-age bound around signal {}",
        exact_evidence.last_sample_timestamp_ms,
        dashboard.best[0].timestamp
    );
    assert_eq!(
        exact_evidence
            .validation_lineage
            .as_ref()
            .and_then(|lineage| lineage.profile_id.as_deref()),
        Some(trailing_profile_id.as_str())
    );
    policy.profile_id = Some(trailing_profile_id.clone());
    let decision = dashboard.best[0].strategy_decision.as_mut().unwrap();
    decision["strategy_parameters"] = serde_json::json!(trailing_profile_parameters);
    decision["learning_profile_id"] = serde_json::json!(trailing_profile_id);
    decision["learning_profile_version"] = serde_json::json!(1);
    decision["source_insight_event_id"] = serde_json::json!(source_event_id);
    decision["structure_attribution"] = serde_json::to_value(&structure_attribution).unwrap();
    decision["structure_policy_reference"] =
        serde_json::to_value(strategy::StructurePolicyReference {
            policy_id: structure_policy.policy_id.clone(),
            policy_version: structure_policy.policy_version,
            policy_hash: structure_policy.policy_hash.clone(),
            profile_id: structure_policy.profile_id.clone(),
            profile_version: structure_policy.profile_version,
        })
        .unwrap();
    prepare_strict_lifecycle_signal(&mut dashboard.best[0]);
    dashboard.best[0]
        .strategy_decision
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("live_worker_decision");
    dashboard.best[0]
        .strategy_decision
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert(
            "source_insight_event_id".into(),
            serde_json::json!(source_event_id),
        );
    assert!(!super::live_worker_pre_evaluated(&dashboard.best[0]));
    assert!(super::signal_is_fresh(
        &dashboard.best[0],
        paper_clock.load(Ordering::Acquire) / 1_000,
    ));
    assert_eq!(strategy::market_regime(&dashboard.best[0]), Some("trend"));
    let handoff_evidence = auto_trader_evidence
        .get(&format!(
            "{trailing_profile_id}|regime:trend|direction:long|horizon:strategy_exit_unconditioned"
        ))
        .expect("Learning exact context key is stored");
    let lineage = handoff_evidence.validation_lineage.as_ref().unwrap();
    assert_eq!(
        lineage.profile_id.as_deref(),
        Some(trailing_profile_id.as_str())
    );
    assert_eq!(lineage.profile_version, Some(1));
    assert_eq!(lineage.market_regime.as_deref(), Some("trend"));
    assert_eq!(lineage.direction.as_deref(), Some("long"));
    assert_eq!(
        lineage.horizon_scope.as_deref(),
        Some("strategy_exit_unconditioned")
    );
    assert_eq!(lineage.horizon_seconds, None);
    super::attach_strategy_walk_forward_evidence(
        &state,
        &mut dashboard.best,
        paper_clock.load(Ordering::Acquire) / 1_000,
    )
    .await;
    dashboard.best[0]
        .strategy_decision
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("live_worker_decision".into(), serde_json::json!("enter"));
    assert_eq!(
        dashboard.best[0].strategy_decision.as_ref().unwrap()["strategy_walk_forward"]["validationLineage"]
            ["sourceCertificateId"],
        certificate_id
    );
    let strict_rejection = super::strict_strategy_entry_rejection(
        &dashboard.best[0],
        paper_clock.load(Ordering::Acquire) / 1_000,
    );
    assert!(
        strict_rejection.is_none(),
        "controlled producer-contract certificate must clear strict validation: {strict_rejection:?}; evidence={}",
        serde_json::to_string(&exact_evidence).unwrap_or_else(|_| "<serialization failed>".into())
    );
    let exit_policy_key =
        exit_protection_policy_key("BTC-USDT", "live-momentum", &trailing_profile_id, 1);
    {
        let mut settings = state.settings.lock().await;
        // Keep the urgent confirmation-close execution route required by the
        // learned structural action. The controlled crossing below improves
        // the long entry through the real PM/Paper matcher, leaving the
        // absolute anchor inside the unchanged initial-risk authorization.
        settings.risk_appetite = 100.0;
        settings.learned_profiles.insert(
            "BTC-USDT:live-momentum".to_owned(),
            strategy::StrategyProfile {
                profile_id: trailing_profile_id.clone(),
                version: 1,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters: trailing_profile_parameters.clone(),
                learning_samples: 40,
                positive_samples: 24,
                realized_pnl: 2.0,
            },
        );
        policy.profile_version = Some(1);
        policy.trailing_activation_percent = Some(0.30);
        policy.trailing_distance_percent = Some(0.10);
        policy.breakeven_activation_percent = Some(0.25);
        settings.learned_exit_protection_policies.insert(
            exit_protection_policy_key("BTC-USDT", "live-momentum", &trailing_profile_id, 1),
            policy.clone(),
        );
    }
    {
        let mut settings = state.settings.lock().await;
        // The structural policy is selected at entry; the profile's captured
        // trailing parameters still govern later maintenance. Remove the
        // competing profile exit policy during selection because production
        // precedence correctly keeps it ahead of a structural policy.
        settings
            .learned_exit_protection_policies
            .remove(&exit_policy_key);
    }
    if let Some(signal) = dashboard.best.first_mut() {
        signal.components.momentum_10s_percent = Some(0.31);
        signal.components.trend_5m_volatility_units = Some(0.0);
        signal.components.pressure_without_price_move = Some(0.0);
    }
    let worker_decision = dashboard.best[0]
        .strategy_decision
        .clone()
        .expect("fixture dashboard has worker identity");
    let signal_direction = dashboard.best[0].direction.clone();
    // Hold the durable writer so the reservation pauses at its commit point.
    // The portfolio cycle lock must already be released, while PM must still
    // have no order: durable-before-submit and cross-symbol progress are both
    // required by the lock-scope optimization.
    let durable_writer_gate = state.settings_persist_write_lock.clone().lock_owned().await;
    let entry_state = state.clone();
    let entry_task = tokio::spawn(async move { run_cycle_inner(&entry_state, dashboard).await });
    let _entry_task_abort = AbortOnDrop(entry_task.abort_handle());
    let reservation_wait = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let reserved = state
                .settings
                .lock()
                .await
                .orders
                .iter()
                .any(|order| order.purpose == "signal" && order.status == "submitting");
            if reserved {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    if reservation_wait.is_err() {
        let task_result = if entry_task.is_finished() {
            match entry_task.await {
                Ok(Ok(result)) => serde_json::to_value(result).unwrap_or_else(
                    |error| serde_json::json!({"serialization_error": error.to_string()}),
                ),
                Ok(Err((status, reason))) => {
                    serde_json::json!({"status": status.as_u16(), "reason": reason})
                }
                Err(error) => serde_json::json!({
                    "join_error": error.to_string(),
                    "panicked": error.is_panic(),
                }),
            }
        } else {
            entry_task.abort();
            let join_result = entry_task.await;
            let join_diagnostic = match join_result {
                Ok(Ok(result)) => serde_json::json!({
                    "status": result.status,
                    "reason": result.reason,
                }),
                Ok(Err((status, reason))) => serde_json::json!({
                    "status": status.as_u16(),
                    "reason": reason,
                }),
                Err(error) => serde_json::json!({
                    "join_error": error.to_string(),
                    "panicked": error.is_panic(),
                    "cancelled": error.is_cancelled(),
                }),
            };
            serde_json::json!({
            "state": "still_pending_after_reservation_timeout",
            "join_result": join_diagnostic,
            })
        };
        let settings_diagnostics = state
            .settings
            .try_lock()
            .map(|settings| {
                serde_json::json!({
                            "last_decision": settings.last_decision,
                            "last_decision_at": settings.last_decision_at,
                    "last_risk_note": settings.last_risk_note,
                            "signal_orders": settings.orders.iter()
                                .filter(|order| order.purpose == "signal")
                        .map(|order| serde_json::json!({
                                    "symbol": order.symbol,
                            "status": order.status,
                                    "failure_reason": order.failure_reason,
                                    "decision_id": order.decision_id,
                        }))
                        .collect::<Vec<_>>(),
                })
            })
            .unwrap_or_else(|_| serde_json::json!({"state": "settings_locked"}));
        let event_id = worker_decision
            .get("live_worker_event_id")
            .and_then(serde_json::Value::as_str);
        let worker_report_diagnostics = event_id.map(|event_id| {
            let report = state
                .latest_worker_decisions
                .try_lock()
                .ok()
                .and_then(|reports| {
                    reports
                        .values()
                        .find(|report| report.event_id == event_id)
                        .map(|report| {
                            serde_json::json!({
                                "event_id": report.event_id,
                                "decision": report.decision,
                                "reason": report.reason,
                                "event_time_ms": report.event_time_ms,
                            })
                        })
                });
            let diagnostic =
                state
                    .latest_worker_diagnostics
                    .try_lock()
                    .ok()
                    .and_then(|diagnostics| {
                        diagnostics
                            .values()
                            .find(|diagnostic| diagnostic.event_id == event_id)
                            .map(|diagnostic| {
                                serde_json::json!({
                                    "event_id": diagnostic.event_id,
                                    "reason": diagnostic.reason,
                                    "event_time_ms": diagnostic.event_time_ms,
                                })
                            })
                    });
            serde_json::json!({"report": report, "diagnostic": diagnostic})
        });
        panic!(
            "in-memory reservation did not reach its durability wait; virtual_now_ms={}, task_result={}, settings={}, worker_report_diagnostics={}",
            state.now_ms(),
            task_result,
            settings_diagnostics,
            worker_report_diagnostics.unwrap_or(serde_json::Value::Null),
        );
    }
    let cycle_progress = state
        .cycle_lock
        .try_lock()
        .expect("durable storage wait must not serialize other portfolio cycles");
    drop(cycle_progress);
    let before_commit = crate::service_rpc::position_get("/positions/trades?source=auto")
        .await
        .expect("PM ledger read should be available before entry submission");
    assert_eq!(
        before_commit["trades"].as_array().map(Vec::len),
        Some(0),
        "no PM order may be dispatched before the durable reservation commits"
    );
    drop(durable_writer_gate);
    let entry_result = entry_task.await.unwrap().unwrap();
    assert_eq!(
        entry_result.status, "order_submitting",
        "the production entry should pass through the real PM service"
    );
    state
        .settings
        .lock()
        .await
        .learned_exit_protection_policies
        .insert(exit_policy_key.clone(), policy.clone());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let resting = state.settings.lock().await.orders.iter().any(|order| {
                order.purpose == "signal" && matches!(order.status.as_str(), "resting" | "filled")
            });
            if resting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("real PM should durably accept the immediate production entry");
    // The remaining exit phase uses the same deterministic source feed, while
    // passive matcher cases remain covered by their focused production tests.
    crossed_book.store(true, Ordering::Release);

    let mut entry_order = None;
    // The PM matcher accepts only a PEx source mark whose exact 4s sampled
    // bid/ask row is durable; allow two sampling windows plus async retries.
    for attempt in 0..1_500 {
        if attempt % 10 == 0 {
            // Consume production maker-fill reconciliation after the explicit
            // deterministic crossing book reaches PM's resting matcher.
            let _ = reconcile_maker_fills(&first_pm_endpoint, &state).await;
        }
        entry_order = state
            .settings
            .lock()
            .await
            .orders
            .iter()
            .find(|order| order.purpose == "signal")
            .cloned();
        if entry_order
            .as_ref()
            .is_some_and(|order| order.status == "filled")
        {
            break;
        }
        if entry_order.as_ref().is_some_and(|order| {
            !matches!(
                order.status.as_str(),
                "submitting" | "resting" | "partially_filled"
            )
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let entry_order = entry_order.expect("production entry should be recorded");
    let active_pm_orders = crate::service_rpc::position_get("/positions/orders")
        .await
        .unwrap_or(serde_json::Value::Null);
    let active_pm_mark = crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
        .await
        .unwrap_or(serde_json::Value::Null);
    assert_eq!(
        entry_order.status,
        "filled",
        "production entry should fill in the source-backed fixture: order={}; pm_orders={active_pm_orders}; source_mark={active_pm_mark}",
        serde_json::to_value(&entry_order).unwrap_or(serde_json::Value::Null),
    );
    let revalidation_identity = entry_order
        .revalidation_snapshot
        .as_ref()
        .expect("production entry captures worker identity for fresh revalidation");
    assert_eq!(
        revalidation_identity.event_identity_version,
        worker_decision["live_worker_event_identity_version"]
            .as_u64()
            .and_then(|version| u16::try_from(version).ok())
    );
    assert_eq!(
        revalidation_identity.event_id.as_deref(),
        worker_decision["live_worker_event_id"].as_str()
    );
    assert_eq!(
        revalidation_identity.episode_id.as_deref(),
        worker_decision["live_worker_episode_id"].as_str()
    );
    let expected_exit_provenance = revalidation_identity
        .submission_recovery_context
        .as_ref()
        .and_then(|context| context.get("exit_parameter_provenance"))
        .cloned()
        .expect("accepted order durably captures its exit provenance");
    assert_eq!(
        expected_exit_provenance["profile_id"].as_str(),
        revalidation_identity.profile_id.as_deref(),
        "saved exit provenance profile is bound to the accepted revalidation profile"
    );
    assert_eq!(
        expected_exit_provenance["profile_version"].as_u64(),
        revalidation_identity.profile_version,
        "saved exit provenance version is bound to the accepted revalidation profile version"
    );
    let decision_id = entry_order
        .decision_id
        .clone()
        .expect("entry decision correlation key");
    let strategy_key = entry_order
        .strategy
        .clone()
        .unwrap_or_else(|| "unattributed".into());
    let (identity, position) = {
        let settings = state.settings.lock().await;
        (
            settings
                .canonical_lifecycle_links
                .get(&decision_id)
                .cloned()
                .expect("durable canonical reservation identity"),
            settings
                .strategy_positions
                .get(&entry_order.symbol)
                .and_then(|lots| lots.get(&strategy_key))
                .cloned()
                .expect("real PM fill should create the AutoTrader position"),
        )
    };
    assert_eq!(
        identity.entry_policy, "strict",
        "the producer-contract certificate must survive strict eligibility and reservation"
    );
    assert_eq!(
        identity.profile_id.as_deref(),
        Some(trailing_profile_id.as_str())
    );
    assert_eq!(identity.profile_version, Some(1));
    assert_eq!(
        identity.structure_attribution,
        Some(structure_attribution.clone())
    );
    let expected_structure_reference = strategy::StructurePolicyReference {
        policy_id: structure_policy.policy_id.clone(),
        policy_version: structure_policy.policy_version,
        policy_hash: structure_policy.policy_hash.clone(),
        profile_id: trailing_profile_id.clone(),
        profile_version: 1,
    };
    assert_eq!(
        identity.structure_policy_reference,
        Some(expected_structure_reference.clone())
    );
    let mut restored_exit_provenance = position
        .exit_parameter_provenance
        .clone()
        .expect("asynchronous maker reconciliation restores exit provenance");
    let protection_adjustments = restored_exit_provenance
        .as_object_mut()
        .and_then(|provenance| provenance.remove("protection_adjustments"))
        .unwrap_or_else(|| serde_json::json!([]));
    assert_eq!(
        Some(&restored_exit_provenance),
        Some(&expected_exit_provenance),
        "maker reconciliation must preserve captured exit provenance while PM trigger adjustments remain append-only"
    );
    assert!(protection_adjustments.is_array());
    let structure_application = &expected_exit_provenance["structure_policy_application"];
    assert_eq!(
        structure_application["status"],
        "applied",
        "test-only rectangle policy should apply to its exact geometry: direction={}, context={}, audit={}",
        signal_direction,
        serde_json::to_value(&structure_attribution.context).unwrap(),
        structure_application
    );
    assert_eq!(
        structure_application["policy_reference"],
        serde_json::to_value(&expected_structure_reference).unwrap()
    );
    assert_eq!(
        structure_application["source_certificate_id"], structure_policy.source_certificate_id,
        "the mechanism-only test fixture cannot be confused with a Learning certificate"
    );
    assert_eq!(structure_policy.synthetic_evidence, true);
    assert_eq!(
        structure_policy.test_only_token.as_deref(),
        Some(structure_policy_test_only_token.as_str())
    );
    assert_eq!(structure_application["catalogue_id"], "CLASS-RECTANGLE");
    assert_eq!(structure_application["detector_id"], "CLASS-RECTANGLE:v1");
    assert_eq!(
        structure_application["detector_version"],
        "CLASS-RECTANGLE:v1"
    );
    assert_eq!(structure_application["variant_id"], "default");
    assert_eq!(
        structure_application["parameters_sha256"],
        structure_attribution.parameters_sha256
    );
    assert_eq!(structure_application["profile_id"], trailing_profile_id);
    assert_eq!(structure_application["profile_version"], 1);
    assert_eq!(
        structure_application["opportunity_cluster_id"],
        structure_attribution.opportunity_cluster_id
    );
    assert_eq!(structure_application["stop_anchor"], "pattern_invalidation");
    assert_eq!(structure_application["target_anchor"], "pattern_target");
    assert_eq!(
        structure_application["action_sha256"].as_str(),
        structure_policy.action_sha256.as_deref()
    );
    assert_eq!(
        structure_application["selected_policy_action"]["pattern_boundary"]["pattern_id"],
        "CLASS-RECTANGLE"
    );
    assert_eq!(
        structure_application["source_pattern_geometry"],
        serde_json::to_value(
            structure_attribution
                .context
                .as_ref()
                .unwrap()
                .structure_pattern_geometry
                .as_ref()
                .unwrap()
        )
        .unwrap()
    );
    assert_eq!(
        expected_exit_provenance["stop_loss"]["source"],
        "validated_class_rectangle_structure_policy"
    );
    assert_eq!(
        expected_exit_provenance["take_profit"]["source"],
        "validated_class_rectangle_structure_policy"
    );
    assert!(
        (expected_exit_provenance["stop_loss"]["absolute_anchor_price"]
            .as_f64()
            .unwrap()
            - 98.8)
            .abs()
            < 1e-8
    );
    assert_eq!(
        expected_exit_provenance["take_profit"]["absolute_anchor_price"],
        100.75
    );
    let expected_effective_stop = revalidation_identity
        .submission_recovery_context
        .as_ref()
        .and_then(|context| context["effective_stop_loss_percent"].as_f64())
        .expect("accepted order captures its effective stop");
    let expected_effective_take_profit = revalidation_identity
        .submission_recovery_context
        .as_ref()
        .and_then(|context| context["effective_take_profit_percent"].as_f64())
        .expect("accepted order captures its effective take profit");
    assert_eq!(position.stop_loss_percent, Some(expected_effective_stop));
    assert_eq!(
        position.take_profit_percent,
        Some(expected_effective_take_profit)
    );
    let policy_entry_reference_price =
        expected_exit_provenance["structure_policy_application"]["entry_reference_price"]
            .as_f64()
            .expect("structure policy sizing records the executable entry-side reference");
    assert!(policy_entry_reference_price.is_finite() && policy_entry_reference_price > 0.0);
    let exact_structural_stop_percent =
        (policy_entry_reference_price - 98.8).abs() / policy_entry_reference_price * 100.0;
    let stop_spec = Strategy::LiveMomentum
        .parameter_specs()
        .into_iter()
        .find(|spec| spec.key.as_str() == "stop_loss_percent")
        .unwrap();
    let stop_budget_steps =
        ((exact_structural_stop_percent - stop_spec.min) / stop_spec.step).ceil();
    let structural_stop_budget_percent = stop_spec.min + stop_budget_steps * stop_spec.step;
    assert!(structural_stop_budget_percent >= exact_structural_stop_percent);
    assert!((expected_effective_stop - structural_stop_budget_percent).abs() < 1e-8);
    let initial_risk = position
        .initial_risk_reference
        .as_ref()
        .expect("real PM fill establishes the selected structural stop risk reference");
    assert_eq!(initial_risk.status, "complete");
    assert!(
        (initial_risk.stop_loss_percent.unwrap() - structural_stop_budget_percent).abs() < 1e-8
    );
    let recorded_filled_risk = initial_risk
        .quote_amount
        .expect("filled quote notional has an initial monetary-risk reference");
    let actual_filled_notional = position
        .entry_fill_links
        .iter()
        .map(|fill| fill.quantity * fill.execution_price)
        .sum::<f64>();
    assert!(actual_filled_notional.is_finite() && actual_filled_notional > 0.0);
    assert!(
        (recorded_filled_risk - actual_filled_notional * structural_stop_budget_percent / 100.0)
            .abs()
            <= 1e-6 * actual_filled_notional.max(1.0),
        "immutable initial risk must equal actual filled quote notional times the rounded-up policy stop budget: recorded={recorded_filled_risk}, notional={actual_filled_notional}, exact_anchor_percent={exact_structural_stop_percent}, budget_percent={structural_stop_budget_percent}"
    );
    let absolute_anchor_gross_risk =
        position.quantity.abs() * (position.average_entry_price - 98.8).abs();
    assert!(
        absolute_anchor_gross_risk <= recorded_filled_risk + 1e-8,
        "authorized initial risk must cover the actual absolute stop after fill/slippage"
    );
    let protection_target = profile_protective_barrier_target_return_percent(&position)
        .expect("selected profile yields its ordinary PM fallback threshold");
    assert!(
        profile_trigger_override(&position, protection_target).is_some(),
        "fresh exact rectangle policy and complete fill risk may override PM's baseline trigger"
    );
    let mut stale_rectangle = position.clone();
    stale_rectangle.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["expiry_at_ms"] =
        serde_json::json!(state.now_ms().saturating_sub(1));
    assert!(
        profile_trigger_override(&stale_rectangle, protection_target).is_none(),
        "stale source lifecycle must fall back to the ordinary profile stop"
    );
    let mut incomplete_fill_risk = position.clone();
    incomplete_fill_risk
        .initial_risk_reference
        .as_mut()
        .unwrap()
        .status = "incomplete".into();
    assert!(
        profile_trigger_override(&incomplete_fill_risk, protection_target).is_none(),
        "incomplete fill-risk evidence must fall back to the ordinary profile stop"
    );
    assert_eq!(
        position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|value| value["profile_id"].as_str()),
        revalidation_identity.profile_id.as_deref(),
        "maker-fill provenance keeps the accepted revalidation profile identity"
    );
    assert_eq!(
        position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|value| value["profile_version"].as_u64()),
        revalidation_identity.profile_version,
        "maker-fill provenance keeps the accepted revalidation profile version"
    );
    assert_eq!(
        identity.episode_id,
        worker_decision["live_worker_episode_id"]
            .as_str()
            .expect("versioned worker report has a stable thesis episode ID"),
        "canonical lifecycle identity preserves the worker episode across the real PM path"
    );

    let accepted_matches_before_retry = responder
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    assert!(accepted_matches_before_retry >= 1);

    let account_wait_diagnostic = Arc::new(StdMutex::new((None, None)));
    let diagnostic_for_poll = Arc::clone(&account_wait_diagnostic);
    // Allow the asynchronous PM market-mark poller multiple source cycles to
    // refresh after the maker fill. The valuation itself remains gated by the
    // production 5s executable-mark freshness check in Position Management.
    let account_before_exit = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match crate::service_rpc::position_get("/positions/account").await {
                Ok(account) => {
                    *diagnostic_for_poll
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        (Some(account.clone()), None);
                    if account["equity_available"] == true {
                        break account;
                    }
                }
                Err(error) => {
                    *diagnostic_for_poll
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        (None, Some(error.to_string()));
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let account_before_exit = match account_before_exit {
        Ok(account) => account,
        Err(_) => {
            let (last_account, last_error) = account_wait_diagnostic
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let source_mark =
                crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
                    .await
                    .ok();
            let operational_positions =
                crate::service_rpc::position_get("/positions/operational?source=auto")
                    .await
                    .ok();
            let source_mark_age_ms = source_mark
                .as_ref()
                .and_then(|mark| mark["updated_at_ms"].as_u64())
                .map(|updated_at| state.now_ms().saturating_sub(updated_at));
            panic!(
                "PM account equity did not become available after maker fill; last_account={last_account:#?}, last_error={last_error:?}, operational_positions={operational_positions:#?}, source_mark={source_mark:#?}, source_mark_age_ms={source_mark_age_ms:?}"
            );
        }
    };
    assert_eq!(account_before_exit["equity_available"], true);

    let protected_hold = maybe_exit_auto_position(&state).await.unwrap();
    assert!(
        protected_hold.is_none(),
        "a quote above the protective trigger should arm protection without closing the entry"
    );
    let barriers = crate::service_rpc::position_get("/positions/barriers")
        .await
        .expect("real PM should return the armed protective barrier");
    let account_snapshot = crate::service_rpc::position_get("/positions/account")
        .await
        .ok();
    let market_mark_at_arming =
        crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .ok();
    let market_mark_age_ms = market_mark_at_arming
        .as_ref()
        .and_then(|mark| mark["updated_at_ms"].as_u64())
        .map(|updated_at| state.now_ms().saturating_sub(updated_at));
    let arming_state = {
        let settings = state.settings.lock().await;
        let position = &settings.strategy_positions["BTC-USDT"]["live-momentum"];
        let trigger_override = profile_protective_barrier_target_return_percent(position)
            .and_then(|target| profile_trigger_override(position, target))
            .map(|override_| {
                serde_json::json!({
                    "trigger_price":override_.trigger_price,
                    "reason":override_.reason,
                    "policy_source":override_.policy_source,
                })
            });
        serde_json::json!({
        "last_risk_note": settings.last_risk_note,
        "enabled": state.enabled.load(std::sync::atomic::Ordering::Relaxed),
        "position_quantity": position.quantity,
        "position_average_entry_price": position.average_entry_price,
        "position_initial_risk_reference": position.initial_risk_reference,
        "position_entry_fill_links": position.entry_fill_links,
        "position_stop_loss_percent": position.stop_loss_percent,
        "position_take_profit_percent": position.take_profit_percent,
        "position_lifecycle_identity": position.lifecycle_identity,
        "position_exit_parameter_provenance": position.exit_parameter_provenance,
        "structure_policy_trigger_override": trigger_override,
        "position_protective_stops": position.protective_stops,
        "stop_orders": settings.orders.iter()
            .filter(|order| order.purpose == "stop-loss")
            .map(|order| serde_json::json!({
                "status": order.status,
                "reason": order.failure_reason,
                "execution_order_id": order.execution_order_id,
            }))
            .collect::<Vec<_>>(),
        "account_snapshot": account_snapshot.clone(),
        "market_mark_age_ms": market_mark_age_ms,
        })
    };
    let protective_barrier = barriers
        .as_array()
        .unwrap()
        .iter()
        .find(|barrier| {
            barrier["source"] == "auto"
                && barrier["parent_order_id"]
                    .as_str()
                    .is_some_and(|value| value.starts_with("auto-stop-"))
                && barrier["status"] == "armed"
        })
        .unwrap_or_else(|| {
            panic!(
                "production exit maintenance did not leave an armed PM stop: barriers={barriers:#}, position={arming_state}, account_snapshot={account_snapshot:#?}, market_mark={market_mark_at_arming:#?}, market_mark_age_ms={market_mark_age_ms:?}"
            )
        });
    assert_eq!(protective_barrier["trigger_direction"], "below");
    let barrier_id = protective_barrier["id"]
        .as_str()
        .expect("PM barrier has a stable ID")
        .to_owned();
    let trigger_price = protective_barrier["trigger_price"]
        .as_f64()
        .expect("PM barrier has a finite trigger price");
    assert!(trigger_price.is_finite() && trigger_price > 0.0);
    assert!(
        (trigger_price - 98.8).abs() < 1e-5,
        "PM must arm the selected absolute structural stop only after its initial-risk authorization: trigger={trigger_price}, state={arming_state}"
    );
    let mark_before_rally =
        crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .expect("Paper Exchange exposes the current persisted source mark");
    let source_cursor_before_rally = mark_before_rally["source_cursor"]
        .as_u64()
        .expect("pre-rally market mark has a source cursor");
    // Keep the favorable excursion above the profile's trailing activation
    // while remaining below the source-authored rectangle target (100.75).
    let favorable_bid = position.average_entry_price + 0.60;
    let favorable_ask = favorable_bid + 0.02;
    assert!(favorable_bid > trigger_price);
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((favorable_bid, favorable_ask));
    let mut last_favorable_mark_error = None;
    // The durable-source cadence is 10 seconds while quote freshness remains
    // capped at 5 seconds. A stale window must fail closed until the next
    // sample; this bounded wait gives the deterministic feed one cadence to
    // publish that next source-backed quote.
    let favorable_mark = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let mark = match crate::service_rpc::execution_get(
                "/internal/market-mark?symbol=BTC-USDT",
            )
            .await
            {
                Ok(mark) => mark,
                Err(error)
                    if error.to_string().contains("status 503")
                        && error
                            .to_string()
                            .contains("No fresh market mark for BTC-USDT") =>
                {
                    last_favorable_mark_error = Some(error.to_string());
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                Err(error) => panic!("Paper Exchange mark request failed: {error}"),
            };
            let mark_time = mark["updated_at_ms"].as_u64();
            let controlled_now = paper_clock.load(Ordering::Acquire);
            let freshness_bound = mark["symbol_freshness"]["max_age_ms"].as_u64();
            let source_is_fresh = mark["symbol"] == "BTC-USDT"
                && mark["source_system"] == "paper_exchange.market_data_cache"
                && mark["source_epoch"]
                    .as_str()
                    .is_some_and(|epoch| !epoch.trim().is_empty())
                && mark["source_record_id"]
                    .as_str()
                    .is_some_and(|record_id| !record_id.trim().is_empty())
                && mark["symbol_freshness"]["contract_version"] == 1
                && mark["symbol_freshness"]["state"] == "fresh"
                && mark_time.zip(freshness_bound).is_some_and(|(timestamp, max_age)| {
                    timestamp <= controlled_now
                        && controlled_now.saturating_sub(timestamp) <= max_age
                });
            if source_is_fresh
                && mark["source_cursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > source_cursor_before_rally)
                && mark["bid"].as_f64() == Some(favorable_bid)
                && mark["ask"].as_f64() == Some(favorable_ask)
            {
                break mark;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "favorable quote should advance a fresh persisted source cursor; last_mark_error={last_favorable_mark_error:?}"
        )
    });
    assert_eq!(favorable_mark["bid"], favorable_bid);
    assert_eq!(favorable_mark["ask"], favorable_ask);

    // The first cycle records the favorable executable mark and activates the
    // entry-captured trailing policy. A second cycle runs existing protection
    // maintenance, which must amend the real PM barrier before any crossing.
    let favorable_observation = maybe_exit_auto_position(&state).await.unwrap();
    assert!(
        favorable_observation.is_none(),
        "a favorable mark activates trailing protection without closing the position; result={}, average_entry={}, quote_bid={favorable_bid}, source_target=100.75",
        serde_json::to_value(favorable_observation.as_ref()).unwrap(),
        position.average_entry_price,
    );
    let trailing_maintenance = maybe_exit_auto_position(&state).await.unwrap();
    assert!(
        trailing_maintenance.is_none(),
        "trailing maintenance must retain the open position"
    );
    let adjusted_barriers = crate::service_rpc::position_get("/positions/barriers")
        .await
        .expect("real PM should return the adjusted trailing barrier");
    let adjustment_state = {
        let settings = state.settings.lock().await;
        let position = &settings.strategy_positions["BTC-USDT"]["live-momentum"];
        serde_json::json!({
            "last_risk_note": settings.last_risk_note,
            "position_quantity": position.quantity,
            "position_lifecycle_identity": position.lifecycle_identity,
            "position_protective_stops": position.protective_stops,
            "position_exit_parameter_provenance": position.exit_parameter_provenance,
            "position_trailing_peak": position.trailing_peak_return_percent,
            "position_breakeven_activated": position.breakeven_protection_activated,
            "position_stop_loss_percent": position.stop_loss_percent,
        })
    };
    let mark_at_adjustment =
        crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .expect("Paper Exchange exposes the current sourced mark during stop adjustment");
    let adjusted_barrier = adjusted_barriers
        .as_array()
        .unwrap()
        .iter()
        .find(|barrier| barrier["id"] == barrier_id && barrier["status"] == "armed")
        .unwrap_or_else(|| {
            panic!(
                "trailing protection barrier missing or no longer armed: expected_id={barrier_id}, barriers={adjusted_barriers:#}, position={adjustment_state}, market_mark={mark_at_adjustment}"
            )
        });
    let trailing_trigger = adjusted_barrier["trigger_price"]
        .as_f64()
        .expect("adjusted trailing barrier has a finite trigger");
    let trailing_position_diagnostics = {
        let settings = state.settings.lock().await;
        let position = &settings.strategy_positions["BTC-USDT"]["live-momentum"];
        let protection_target = profile_protective_barrier_target_return_percent(position);
        let trigger_override = protection_target
            .and_then(|target| profile_trigger_override(position, target))
            .map(|override_| {
                serde_json::json!({
                    "trigger_price": override_.trigger_price,
                    "reason": override_.reason,
                    "profile_id": override_.profile_id,
                    "profile_version": override_.profile_version,
                    "policy_source": override_.policy_source,
                })
            });
        serde_json::json!({
            "trailing_peak_return_percent": position.trailing_peak_return_percent,
            "breakeven_protection_activated": position.breakeven_protection_activated,
            "strategy_parameters": position.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters")),
            "exit_parameter_provenance": position.exit_parameter_provenance,
            "lifecycle_profile_id": position.lifecycle_identity.as_ref().and_then(|identity| identity.profile_id.as_deref()),
            "lifecycle_profile_version": position.lifecycle_identity.as_ref().and_then(|identity| identity.profile_version),
            "protective_stops": position.protective_stops.iter().map(|stop| &stop.barrier_id).collect::<Vec<_>>(),
            "last_risk_note": settings.last_risk_note,
            "protection_target": protection_target.map(|target| serde_json::json!({
                "net_return_percent": target.net_return_percent,
                "reason": target.reason,
            })),
            "trigger_override": trigger_override,
            "last_mark_timestamp_ms": position.last_mark_timestamp_ms,
        })
    };
    assert_eq!(
        trailing_position_diagnostics["breakeven_protection_activated"], true,
        "the same executable favorable path must activate the captured breakeven threshold"
    );
    assert!(
        trailing_position_diagnostics["trailing_peak_return_percent"]
            .as_f64()
            .is_some_and(|peak| peak >= 0.30),
        "captured trailing activation is reached by the source-backed path"
    );
    assert!(
        trailing_trigger > trigger_price,
        "trailing trigger was not amended: old={trigger_price}, new={trailing_trigger}, virtual_now_ms={}, favorable_mark={}, pm_barrier={}, position={trailing_position_diagnostics}",
        state.now_ms(),
        favorable_mark,
        adjusted_barrier,
    );
    assert!(trailing_trigger < favorable_bid);
    let trailing_adjustment = adjusted_barrier["trigger_adjustments"]
        .as_array()
        .and_then(|adjustments| adjustments.last())
        .expect("PM retains the real trailing trigger adjustment");
    assert_eq!(trailing_adjustment["reason"], "trailing-stop");
    assert_eq!(
        trailing_adjustment["profile_id"],
        revalidation_identity.profile_id.as_deref().unwrap()
    );
    assert_eq!(
        trailing_adjustment["profile_version"],
        revalidation_identity.profile_version.unwrap()
    );

    let mark_before_cross =
        crate::service_rpc::execution_get("/internal/market-mark?symbol=BTC-USDT")
            .await
            .expect("Paper Exchange exposes the current persisted favorable mark");
    let source_cursor_before_cross = mark_before_cross["source_cursor"]
        .as_u64()
        .expect("pre-cross market mark has a source cursor");
    let exit_bid = trailing_trigger - 0.10;
    let exit_ask = exit_bid + 0.02;
    assert!(exit_bid > trigger_price && exit_ask >= exit_bid);
    *exit_quote
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((exit_bid, exit_ask));
    let mut last_crossed_mark_error = None;
    let crossed_mark = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let mark = match crate::service_rpc::execution_get(
                "/internal/market-mark?symbol=BTC-USDT",
            )
            .await
            {
                Ok(mark) => mark,
                Err(error)
                    if error.to_string().contains("status 503")
                        && error
                            .to_string()
                            .contains("No fresh market mark for BTC-USDT") =>
                {
                    last_crossed_mark_error = Some(error.to_string());
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                Err(error) => panic!("Paper Exchange mark request failed: {error}"),
            };
            let mark_time = mark["updated_at_ms"].as_u64();
            let controlled_now = paper_clock.load(Ordering::Acquire);
            let freshness_bound = mark["symbol_freshness"]["max_age_ms"].as_u64();
            let source_is_fresh = mark["symbol"] == "BTC-USDT"
                && mark["source_system"] == "paper_exchange.market_data_cache"
                && mark["source_epoch"]
                .as_str()
                    .is_some_and(|epoch| !epoch.trim().is_empty())
                && mark["source_record_id"]
                .as_str()
                    .is_some_and(|record_id| !record_id.trim().is_empty())
                && mark["symbol_freshness"]["contract_version"] == 1
                && mark["symbol_freshness"]["state"] == "fresh"
                && mark_time.zip(freshness_bound).is_some_and(|(timestamp, max_age)| {
                    timestamp <= controlled_now
                        && controlled_now.saturating_sub(timestamp) <= max_age
                });
            if source_is_fresh
                && mark["source_cursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > source_cursor_before_cross)
                && mark["bid"]
                    .as_f64()
                    .is_some_and(|bid| bid <= trailing_trigger)
                && mark["ask"].as_f64().is_some_and(|ask| ask >= exit_bid)
            {
                break mark;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "trailing crossing should advance a fresh persisted source cursor; last_mark_error={last_crossed_mark_error:?}"
        )
    });
    assert_eq!(crossed_mark["bid"], exit_bid);
    assert_eq!(crossed_mark["ask"], exit_ask);

    let filled_barrier_result = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let barriers = crate::service_rpc::position_get("/positions/barriers")
                .await
                .expect("real PM should keep the barrier ledger readable");
            let status = barriers
                .as_array()
                .unwrap()
                .iter()
                .find(|barrier| barrier["id"] == barrier_id)
                .and_then(|barrier| barrier["status"].as_str());
            if status == Some("filled") {
                break barriers;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let filled_barrier = match filled_barrier_result {
        Ok(barriers) => barriers,
        Err(_) => {
            let current = crate::service_rpc::position_get("/positions/barriers")
                .await
                .unwrap_or_else(|error| serde_json::json!({"read_error":error.to_string()}));
            panic!(
                "PM's production barrier worker should execute the trailing-protection crossing; current={current}"
            );
        }
    };
    let barrier_fill = filled_barrier
        .as_array()
        .unwrap()
        .iter()
        .find(|barrier| barrier["id"] == barrier_id)
        .unwrap();
    assert_eq!(
        barrier_fill["trigger_adjustments"]
            .as_array()
            .and_then(|adjustments| adjustments.last())
            .and_then(|adjustment| adjustment["reason"].as_str()),
        Some("trailing-stop")
    );
    assert_eq!(barrier_fill["filled_quantity"], position.quantity.abs());
    assert!(barrier_fill["average_execution_price"].as_f64().is_some());
    let reconciled_exit = maybe_exit_auto_position(&state).await.unwrap();
    assert!(reconciled_exit.is_none());
    let main_lifecycle_matches_after_exit = responder
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    assert_eq!(
        main_lifecycle_matches_after_exit,
        accepted_matches_before_retry + 1,
        "the main lifecycle's stop adds exactly one match before paired REV-SFP runs"
    );
    {
        let settings = state.settings.lock().await;
        let reset = settings
            .strategy_episode_reset_generations
            .values()
            .find(|reset| {
                reset.symbol == entry_order.symbol
                    && reset.strategy == strategy_key
                    && reset.profile_id == identity.profile_id.as_deref().unwrap_or_default()
            })
            .expect("fully filled closing stop advances the durable thesis reset");
        assert_eq!(reset.generation, 1);
        assert_eq!(
            reset.last_reset_episode_id.as_deref(),
            Some(identity.episode_id.as_str())
        );
    }

    let post_exit_tracker = {
        let settings = state.settings.lock().await;
        settings
            .post_exit_observations
            .iter()
            .find(|observation| observation["decision_id"] == decision_id)
            .cloned()
            .expect("the real protective close persists a post-exit observation tracker")
    };
    assert_eq!(post_exit_tracker["reason"], "trailing-stop");
    assert_eq!(
        post_exit_tracker["canonical_lifecycle_identity"]["trade_id"],
        identity.trade_id
    );
    assert_ne!(post_exit_tracker["canonical_identity_status"], "complete");
    let post_exit_event_id = post_exit_tracker["event_id"]
        .as_str()
        .expect("source event has a durable event identity")
        .to_owned();
    let tracker_exit_at_ms = post_exit_tracker["exit_timestamp_ms"]
        .as_u64()
        .expect("real close initializes the post-exit clock");
    let tracker_observe_at_ms = post_exit_tracker["observe_at_ms"]
        .as_u64()
        .expect("real close retains the observation deadline");
    assert_eq!(
        tracker_observe_at_ms,
        tracker_exit_at_ms + 60 * 60 * 1_000,
        "real protective exits retain the configured 60-minute Learning horizon"
    );
    assert!(post_exit_tracker.get("price_path").is_none());
    assert!(post_exit_tracker.get("quote_path_evidence").is_none());
    assert!(post_exit_tracker.get("next_sample_at_ms").is_none());

    collect_due_post_exit_observations_with_clock(&state, || tracker_exit_at_ms)
        .await
        .expect("schedule-only post-exit worker should be healthy");
    {
        let settings = state.settings.lock().await;
        assert!(
            !settings
                .exit_timing_feedback_outbox
                .iter()
                .any(|item| { item["event_id"] == post_exit_event_id })
        );
    }
    collect_due_post_exit_observations_with_clock(&state, || tracker_observe_at_ms)
        .await
        .expect("due post-exit lifecycle queues path-free candle-learning feedback");
    let durable_settings = state.settings.lock().await.clone();
    assert!(durable_settings.post_exit_observations.iter().all(|item| {
        item.get("price_path").is_none() && item.get("quote_path_evidence").is_none()
    }));
    let feedback = durable_settings
        .exit_timing_feedback_outbox
        .iter()
        .find(|item| item["event_id"] == post_exit_event_id)
        .expect("the closed trade's learning event is durable");
    let learning_event = durable_settings
        .post_exit_adaptation_history
        .iter()
        .find(|item| item["event_id"] == post_exit_event_id)
        .expect("full path-free learning event accompanies the delivery receipt");
    assert_eq!(learning_event["trade_id"], post_exit_tracker["trade_id"]);
    assert_eq!(
        learning_event["canonical_lifecycle_identity"]["trade_id"],
        identity.trade_id
    );
    assert_ne!(learning_event["lineage_status"], "complete");
    assert_eq!(
        learning_event["exit_return_percent"],
        post_exit_tracker["exit_return_percent"]
    );
    assert_eq!(learning_event["horizon_ms"], 60 * 60 * 1_000);
    assert!(learning_event.get("post_exit_return_percent").is_none());
    assert!(learning_event.get("price_path").is_none());

    persist_durable_settings_snapshot(&sqlite_path, &durable_settings)
        .expect("path-free exit-learning outbox persists to isolated AutoTrader database");
    let restarted_auto_trader = read_settings_database(&sqlite_path)
        .unwrap()
        .expect("durable AutoTrader snapshot supports restart recovery");
    assert!(
        restarted_auto_trader
            .exit_timing_feedback_outbox
            .iter()
            .any(|item| item["event_id"] == post_exit_event_id)
    );
    assert!(
        restarted_auto_trader
            .post_exit_observations
            .iter()
            .all(|item| {
                item.get("price_path").is_none() && item.get("quote_path_evidence").is_none()
            })
    );
    assert_eq!(
        restarted_auto_trader
            .canonical_lifecycle_links
            .get(&decision_id)
            .expect("source identity survives AutoTrader restart")
            .trade_id,
        identity.trade_id
    );

    let closed_excursion_summary = {
        let database_path = settings_database_path(&sqlite_path);
        persist_durable_settings_snapshot(&database_path, &durable_settings)
            .expect("the production settings database path persists the closed excursion summary");
        read_closed_trade_excursion_summaries(&database_path, &[identity.trade_id.clone()])
            .expect("closed trade excursion summaries read from the exact AutoTrader SQLite store")
    };
    let mut closed_activity_row = vec![serde_json::json!({
        "status":"Closed",
        "provenance":{"tradeId":identity.trade_id}
    })];
    attach_closed_excursion_summaries(
        &mut closed_activity_row,
        &closed_excursion_summary,
        &BTreeMap::new(),
    );
    assert!(closed_activity_row[0]["lifetimeExcursionEvidence"].is_object());
    assert!(closed_activity_row[0]["grossMfePercent"].is_null());
    assert!(closed_activity_row[0]["grossMaePercent"].is_null());
    assert_eq!(
        closed_activity_row[0]["lifetimeExcursionEvidence"]["complete"],
        false
    );
    assert_eq!(
        closed_activity_row[0]["extendedObservation"]["status"],
        "unavailable"
    );
    assert_eq!(
        closed_activity_row[0]["extendedObservation"]["sampleCount"], 0,
        "retired post-exit quote paths are not reconstructed"
    );

    let trades_response = crate::service_rpc::position_request("GET", "/positions/trades", None)
        .await
        .unwrap();
    assert_eq!(trades_response.status, 200);
    let trades = trades_response.body["trades"]
        .as_array()
        .expect("real PM trade ledger response");
    assert!(
        trades.len() >= 2,
        "entry and exit fills must be in PM SQLite ledger"
    );
    let lifecycle_trades = trades
        .iter()
        .filter(|trade| trade["lifecycle"]["trade_id"] == identity.trade_id)
        .collect::<Vec<_>>();
    assert!(
        lifecycle_trades.len() >= 2,
        "both fills retain canonical linkage"
    );
    let fill_ids = lifecycle_trades
        .iter()
        .map(|trade| {
            trade["fill_id"]
                .as_str()
                .filter(|fill_id| fill_id.starts_with("pm-fill:v1:"))
                .expect("PM linked fills have a versioned allocator ID")
                .to_owned()
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        fill_ids.len(),
        lifecycle_trades.len(),
        "each persisted lifecycle fill has its own stable ID"
    );
    let ingress_clock_at_reconciliation = current_time_ms();
    let paper_clock_at_reconciliation = paper_clock.load(Ordering::Acquire);
    assert!(
        paper_clock_at_reconciliation.saturating_sub(initial_paper_timestamp_ms) < 60_000,
        "controlled feed advanced beyond its bounded lifecycle window: initial={initial_paper_timestamp_ms}, paper_now={paper_clock_at_reconciliation}, ingress_now={ingress_clock_at_reconciliation}"
    );
    assert!(
        paper_clock_at_reconciliation <= ingress_clock_at_reconciliation,
        "controlled settlement source timestamps must not be future-dated to Learning: paper_now={paper_clock_at_reconciliation}, ingress_now={ingress_clock_at_reconciliation}"
    );
    assert!(
        ingress_clock_at_reconciliation.saturating_sub(paper_clock_at_reconciliation) <= 5_000,
        "controlled source clock drift must remain within PM's five-second mark freshness bound: paper_now={paper_clock_at_reconciliation}, ingress_now={ingress_clock_at_reconciliation}"
    );
    let reconciliation = crate::service_rpc::position_get(&format!(
        "/positions/closed-trade-reconciliation?trade_id={}",
        identity.trade_id
    ))
    .await
    .expect("PM can query exact Paper Exchange settlement rows for the closed trade");
    assert_eq!(
        reconciliation["status"], "reconciled",
        "independent PM/Paper reconciliation failed: {reconciliation:#}"
    );
    let receipt = &reconciliation["receipt"];
    assert!(serde_json::to_vec(receipt).unwrap().len() <= 8 * 1024);
    assert_eq!(receipt["status"], "reconciled");
    assert_eq!(receipt["canonical_trade_id"], identity.trade_id);
    assert_eq!(receipt["episode_id"], identity.episode_id);
    assert_eq!(receipt["opportunity_id"], identity.opportunity_id);
    assert!(
        receipt["match_ledger_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert!(
        receipt["financial_evidence_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert!(
        receipt["observed_max_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
    );
    assert_eq!(
        receipt["entry_fill_ids"].as_array().unwrap().len()
            + receipt["exit_fill_ids"].as_array().unwrap().len(),
        lifecycle_trades.len(),
        "receipt binds every PM lifecycle fill to one settled PEx execution"
    );
    assert_eq!(
        receipt["fills"].as_array().unwrap().len(),
        lifecycle_trades.len()
    );
    for fill in receipt["fills"].as_array().unwrap() {
        assert!(fill["pm_fee_amount"].as_f64().is_some_and(f64::is_finite));
        assert_eq!(fill["pm_fee_amount"], fill["paper_exchange_fee_amount"]);
        assert_eq!(fill["pm_fee_currency"], fill["paper_exchange_fee_currency"]);
        assert_eq!(fill["settlement_event"]["event_type"], "settled_execution");
        assert_eq!(
            fill["settlement_event"]["execution_id"],
            fill["paper_exchange_execution_id"]
        );
        assert_eq!(
            fill["settlement_event"]["event_id"],
            fill["settlement_source_event_id"]
        );
        assert_eq!(
            fill["settlement_event"]["fee_schedule_id"],
            fill["fee_schedule_id"]
        );
        assert_eq!(fill["fee_schedule_event"]["event_type"], "fee_schedule");
        assert_eq!(
            fill["fee_schedule_event"]["fee_schedule_version"],
            fill["fee_schedule_version"]
        );
        assert_eq!(
            fill["fee_schedule_event"]["event_id"],
            fill["fee_schedule_source_event_id"]
        );
        assert!(
            fill["settlement_source_record_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
        assert!(
            fill["fee_schedule_source_record_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
    }
    let receipt_fills = receipt["fills"].as_array().unwrap();
    let entry_fill = receipt_fills
        .iter()
        .find(|fill| fill["role"] == "entry")
        .expect("closed-trade receipt identifies the entry settlement");
    let exit_fill = receipt_fills
        .iter()
        .find(|fill| fill["role"] == "exit")
        .expect("closed-trade receipt identifies the protective exit settlement");
    assert_eq!(
        entry_fill["settlement_event"]["execution_origin"], "market_match",
        "bounded IOC entry must settle through Paper Exchange's sourced market match"
    );
    assert_eq!(
        exit_fill["settlement_event"]["execution_origin"], "protective_barrier",
        "the PM barrier worker must settle its triggered protective market order"
    );
    let absent_reconciliation = crate::service_rpc::position_get(
        "/positions/closed-trade-reconciliation?trade_id=fixture-no-such-trade",
    )
    .await
    .unwrap();
    assert_eq!(absent_reconciliation["status"], "unavailable");
    assert!(absent_reconciliation["receipt"].is_null());
    for trade in lifecycle_trades {
        assert_eq!(
            trade["lifecycle"]["opportunity_id"],
            identity.opportunity_id
        );
        assert_eq!(trade["lifecycle"]["episode_id"], identity.episode_id);
        assert_eq!(trade["lifecycle"]["trade_id"], identity.trade_id);
        assert_eq!(
            trade["lifecycle"]["profile_id"].as_str(),
            identity.profile_id.as_deref()
        );
        assert_eq!(
            trade["lifecycle"]["profile_hash"].as_str(),
            identity.profile_hash.as_deref()
        );
        assert_eq!(
            trade["lifecycle"]["profile_version"].as_u64(),
            identity.profile_version
        );
        assert_eq!(
            trade["lifecycle"]["execution_mode"],
            identity.execution_mode
        );
        assert_eq!(trade["lifecycle"]["source"], identity.source);
    }

    let trade_outcome = {
        let settings = state.settings.lock().await;
        settings
            .feedback_outbox
            .iter()
            .find(|event| {
                matches!(
                    event,
                    FeedbackEvent::TradeOutcome { trade_id: Some(trade_id), .. }
                        if trade_id == &identity.trade_id
                )
            })
            .cloned()
            .expect("closed trade should queue canonical Learning outcome")
    };
    let learning_payload = serde_json::to_value(&trade_outcome).unwrap();
    assert!(serde_json::to_vec(&learning_payload).unwrap().len() <= 16 * 1024);
    assert_eq!(
        learning_payload["replay_context"]["lineage"]["structure_policy_reference"],
        serde_json::to_value(&expected_structure_reference).unwrap(),
        "outcome feedback carries the exact test-only selected policy reference"
    );
    assert_eq!(
        learning_payload["replay_context"]["lineage"]["structure_attribution"],
        serde_json::to_value(&structure_attribution).unwrap()
    );
    assert_eq!(
        learning_payload["replay_context"]["lineage"]["independent_reconciliation"]["status"],
        "reconciled",
        "the exact PM/PEx receipt reaches the durable Learning handoff"
    );
    let learning_result = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Post,
        "/feedback",
        Some(learning_payload.clone()),
    )
    .await
    .unwrap();
    assert_eq!(
        learning_result.status, 200,
        "Learning rejected outcome: {}; payload={learning_payload}",
        learning_result.body
    );
    assert_eq!(learning_result.body["accepted"], true);
    let snapshot_after_feedback = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/decision-snapshot",
        None,
    )
    .await
    .unwrap();
    assert!(
        snapshot_after_feedback.body["structure_policies"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "synthetic mechanism feedback must not create a Learning policy or certificate"
    );
    assert_eq!(learning_result.body["duplicate"], false);
    let event_id = match &trade_outcome {
        FeedbackEvent::TradeOutcome { event_id, .. } => event_id.clone(),
        _ => unreachable!("fixture outcome must be a TradeOutcome"),
    };
    let replay_path = format!("/strategy-replays/{event_id}");
    let replay = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        &replay_path,
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay.status, 200);
    assert_eq!(replay.body["trade_id"], identity.trade_id);
    assert_eq!(replay.body["opportunity_id"], identity.opportunity_id);
    assert_eq!(replay.body["episode_id"], identity.episode_id);
    assert_eq!(
        replay.body["structure_policy_reference"],
        serde_json::to_value(&expected_structure_reference).unwrap(),
        "the durable replay job retains the exact selected policy reference separately from its parameter profile"
    );
    assert_eq!(
        replay.body["entry_profile_id"].as_str(),
        identity.profile_id.as_deref(),
        "the durable replay job retains the immutable entry profile identity"
    );
    assert_eq!(
        replay.body["profile_hash"].as_str(),
        identity.profile_hash.as_deref(),
        "the durable replay job retains the parameter profile hash independently"
    );
    assert_eq!(
        replay.body["profile_version"].as_u64(),
        identity.profile_version
    );
    assert_eq!(
        replay.body["context"]["lineage"]["structure_policy_reference"],
        serde_json::to_value(&expected_structure_reference).unwrap(),
        "replay context feedback lineage preserves the same exact policy reference"
    );
    assert_eq!(
        replay.body["context"]["lineage"]["independent_reconciliation"]["status"], "reconciled",
        "Learning persists the independently validated PM/Paper receipt with the replay"
    );
    assert_eq!(
        replay.body["context"]["lineage"]["independent_reconciliation"]["canonical_trade_id"],
        identity.trade_id
    );
    assert_eq!(
        replay.body["context"]["lineage"]["independent_reconciliation"]["entry_fill_ids"],
        learning_payload["replay_context"]["lineage"]["independent_reconciliation"]["entry_fill_ids"]
    );

    let learning_evidence_requests = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/evidence-requests",
        None,
    )
    .await
    .unwrap();
    assert_eq!(learning_evidence_requests.status, 200);
    assert_eq!(
        learning_evidence_requests.body["total_count"], 0,
        "the precomputed lifecycle fixture does not invent a targeted Scout request"
    );
    let learning_evidence_gains = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/evidence-gains",
        None,
    )
    .await
    .unwrap();
    assert_eq!(learning_evidence_gains.status, 200);
    assert!(
        learning_evidence_gains.body["records"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|record| record["outcome_event_id"] != learning_payload["event_id"]),
        "strict trades without a targeted Scout request update trade Learning but must not fabricate Scout evidence-gain records"
    );
    let replay_context = &learning_payload["replay_context"];
    let lineage = &replay_context["lineage"];
    let receipt = &lineage["independent_reconciliation"];
    assert_eq!(receipt["status"], "reconciled");

    let learning_snapshot = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/decision-snapshot",
        None,
    )
    .await
    .unwrap();
    assert_eq!(learning_snapshot.status, 200);
    let profile_id = learning_payload["profile_id"]
        .as_str()
        .expect("closed trade retains its exact profile key");
    let return_percent = learning_payload["net_return_percent"]
        .as_f64()
        .expect("closed trade has its measured return");
    let context_returns = learning_snapshot.body["recent_profile_context_returns"]
        .as_object()
        .expect("Learning decision snapshot includes persisted profile context returns");
    assert!(
        context_returns
            .iter()
            .filter(|(key, _)| key.starts_with(&format!("{profile_id}|")))
            .flat_map(|(_, values)| values.as_array().into_iter().flatten())
            .any(|sample| sample[1]
                .as_f64()
                .is_some_and(|value| (value - return_percent).abs() <= 1e-12)),
        "the reconciled trade is visible to a subsequent profile-context decision snapshot"
    );

    // Insert one genuine legacy-format ledger payload while the service is
    // stopped. Deserialization must retain its unknown provenance as None.
    let stopped_server = pm_server.take().unwrap();
    stopped_server.abort();
    let _ = stopped_server.await;
    if let Some(stopped_barrier_worker) = barrier_worker.take() {
        stopped_barrier_worker.abort();
        let _ = stopped_barrier_worker.await;
    }
    if let Some(stopped_market_mark_poller) = market_mark_poller.take() {
        stopped_market_mark_poller.abort();
        let _ = stopped_market_mark_poller.await;
    }
    let legacy_payload = serde_json::json!({
        "id": "legacy-no-provenance",
        "symbol": "BTC-USDT",
        "side": "buy",
        "quantity": 0.5,
        "execution_price": 99.0,
        "timestamp": 1,
        "source": "auto"
    });
    {
        let connection = rusqlite::Connection::open(&pm_db_path).unwrap();
        connection
            .execute(
                "INSERT INTO trades(id,symbol,timestamp,side,quantity,execution_price,payload) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                rusqlite::params![
                    "legacy-no-provenance",
                    "BTC-USDT",
                    1i64,
                    "buy",
                    0.5f64,
                    99.0f64,
                    legacy_payload.to_string(),
                ],
            )
            .unwrap();
    }

    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &second_pm_endpoint);
    }
    position_management::positions::set_test_usd_rates(BTreeMap::from([
        ("USD".to_owned(), 1.0),
        ("USDT".to_owned(), 1.0),
    ]));
    let (restarted_pm_server, restarted_barrier_worker, restarted_market_mark_poller) =
        position_management::positions::start_test_rsocket_service_with_barrier_worker_and_market_mark_poller(
            pm_db_path.clone(),
            second_pm_address.to_string(),
            Arc::clone(&paper_clock),
            "BTC-USDT",
        )
        .await
        .expect("restarted PM service, barrier worker and sourced mark poller should reopen");
    let _restarted_pm_abort = AbortOnDrop(restarted_pm_server.abort_handle());
    let _restarted_barrier_abort = AbortOnDrop(restarted_barrier_worker.abort_handle());
    let _restarted_mark_poller_abort = AbortOnDrop(restarted_market_mark_poller.abort_handle());
    pm_server = Some(restarted_pm_server);
    barrier_worker = Some(restarted_barrier_worker);
    market_mark_poller = Some(restarted_market_mark_poller);
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (mut duplicate_dashboard, _, mut duplicate_parameters) =
        versioned_trailing_lifecycle_dashboard(
            fixture_index,
            "real-pm-source-700101",
            paper_clock.load(Ordering::Acquire),
        );
    duplicate_parameters.extend(super::exit_protection_policy_parameters(&policy));
    duplicate_parameters = strategy::effective_parameter_values(
        Strategy::LiveMomentum,
        "BTC-USDT",
        &duplicate_parameters,
        &BTreeMap::new(),
        None,
    );
    let duplicate_profile_id =
        strategy::profile_id("BTC-USDT", "live-momentum", &duplicate_parameters);
    let duplicate_decision = duplicate_dashboard.best[0]
        .strategy_decision
        .as_mut()
        .unwrap();
    duplicate_decision["strategy_parameters"] = serde_json::json!(duplicate_parameters);
    duplicate_decision["learning_profile_id"] = serde_json::json!(duplicate_profile_id);
    duplicate_decision["learning_profile_version"] = serde_json::json!(1);
    duplicate_decision["strategy_walk_forward"] = worker_decision
        .get("strategy_walk_forward")
        .cloned()
        .expect("duplicate strict decision retains the original validated certificate");
    assert_eq!(duplicate_profile_id, trailing_profile_id);
    prepare_strict_lifecycle_signal(&mut duplicate_dashboard.best[0]);
    let duplicate_worker_event = run_cycle_inner(&state, duplicate_dashboard).await.unwrap();
    assert_eq!(duplicate_worker_event.status, "skipped");
    assert_eq!(
        duplicate_worker_event.reason.as_deref(),
        Some("Post-stop re-entry cooldown active for BTC-USDT / live-momentum / 31ebbc91a253c182")
    );
    let before_duplicate = crate::service_rpc::position_request("GET", "/positions/trades", None)
        .await
        .unwrap();
    assert_eq!(before_duplicate.status, 200);
    let before_duplicate_trades = before_duplicate.body["trades"].as_array().unwrap().len();
    let legacy = before_duplicate.body["trades"]
        .as_array()
        .unwrap()
        .iter()
        .find(|trade| trade["id"] == "legacy-no-provenance")
        .expect("legacy SQLite row should survive restart");
    assert!(legacy.get("lifecycle").is_none() || legacy["lifecycle"].is_null());

    // Replaying AutoTrader's exact entry request after PM restart must be
    // acknowledged from SQLite and must not invoke Paper Exchange again.
    let retry = submit_configured_order(
        &entry_order.symbol,
        &entry_order.side,
        entry_order.quantity,
        entry_order.reserved_notional,
        entry_order.decision_bid.unwrap_or(100.0),
        entry_order.decision_ask.unwrap_or(100.02),
        AutoOrderType::PostOnlyLimit,
        ExecutionParameters::default(),
        identity.opportunity_id.clone(),
        false,
        Some(&identity),
        None,
        None,
    )
    .await
    .expect("duplicate entry should be acknowledged from restarted PM ledger");
    assert_eq!(
        retry["filled_quantity"].as_f64(),
        Some(entry_order.quantity)
    );
    let matches_after_retry = responder
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    assert_eq!(
        matches_after_retry, main_lifecycle_matches_after_exit,
        "duplicate main entry after PM restart must not rematch"
    );

    let after_duplicate = crate::service_rpc::position_request("GET", "/positions/trades", None)
        .await
        .unwrap();
    assert_eq!(after_duplicate.status, 200);
    assert_eq!(
        after_duplicate.body["trades"].as_array().unwrap().len(),
        before_duplicate_trades,
        "duplicate request must not append a second ledger fill"
    );
    *responder
        .learning_router
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        learning::router(learning_db_path.clone()).unwrap();
    let replay_after_restart = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        &replay_path,
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay_after_restart.status, 200);
    assert_eq!(replay_after_restart.body["trade_id"], identity.trade_id);
    assert_eq!(
        replay_after_restart.body["opportunity_id"],
        identity.opportunity_id
    );
    assert_eq!(replay_after_restart.body["episode_id"], identity.episode_id);
    assert_eq!(
        replay_after_restart.body["context"]["lineage"]["independent_reconciliation"]["status"],
        "reconciled",
        "Learning restart retains the exact independent receipt"
    );
    let gains_after_restart = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/evidence-gains",
        None,
    )
    .await
    .unwrap();
    assert_eq!(gains_after_restart.status, 200);
    assert!(
        gains_after_restart.body["records"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|record| record["outcome_event_id"] != learning_payload["event_id"]),
        "Learning restart must not turn a strict trade without a targeted Scout request into Scout evidence"
    );
    let learning_snapshot_after_restart = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/decision-snapshot",
        None,
    )
    .await
    .unwrap();
    assert_eq!(learning_snapshot_after_restart.status, 200);
    assert!(
        learning_snapshot_after_restart.body["structure_policies"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "the isolated synthetic policy is not a Learning policy after service restart"
    );
    let context_returns_after_restart =
        learning_snapshot_after_restart.body["recent_profile_context_returns"]
            .as_object()
            .expect("restarted Learning snapshot retains profile context outcomes");
    assert!(
        context_returns_after_restart
            .iter()
            .filter(|(key, _)| key.starts_with(&format!("{profile_id}|")))
            .flat_map(|(_, values)| values.as_array().into_iter().flatten())
            .any(|sample| sample[1]
                .as_f64()
                .is_some_and(|value| (value - return_percent).abs() <= 1e-12)),
        "restarted Learning profile snapshot still exposes the reconciled trade outcome"
    );

    if let Some(server) = pm_server.take() {
        server.abort();
        let _ = server.await;
    }
    if let Some(worker) = barrier_worker.take() {
        worker.abort();
        let _ = worker.await;
    }
    if let Some(poller) = market_mark_poller.take() {
        poller.abort();
        let _ = poller.await;
    }
    exchange_and_learning_server.abort();
    let _ = std::fs::remove_file(&state.settings_path);
    let _ = std::fs::remove_file(&sqlite_path);
    let _ = std::fs::remove_file(sqlite_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(sqlite_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&state.dated_carry_path);
    let _ = std::fs::remove_file(&pm_db_path);
    let _ = std::fs::remove_file(pm_db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(pm_db_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&learning_db_path);
    let _ = std::fs::remove_file(learning_db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(learning_db_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&paper_ledger_path);
    let _ = std::fs::remove_file(paper_ledger_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(paper_ledger_path.with_extension("sqlite-shm"));
}

#[tokio::test]
async fn lost_pm_ack_replays_durable_entry_once_after_autotrader_settings_restart() {
    let _environment = super::service_endpoint_environment_lock();
    crate::service_rpc::clear_rpc_client_pool_for_tests();

    let exchange_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let exchange_address = exchange_listener.local_addr().unwrap();
    let exchange_endpoint = format!("ws://{exchange_address}");
    let pm_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pm_address = pm_listener.local_addr().unwrap();
    let pm_endpoint = format!("ws://{pm_address}");
    let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_address = proxy_listener.local_addr().unwrap();
    let proxy_endpoint = format!("ws://{proxy_address}");
    drop((exchange_listener, pm_listener, proxy_listener));

    let pm_db_path = unique_path("lost-ack-pm-ledger").with_extension("sqlite");
    let learning_db_path = unique_path("lost-ack-learning").with_extension("sqlite");
    let settings_path = unique_path("lost-ack-auto-trader").with_extension("sqlite");
    let carry_path = unique_path("lost-ack-carry").with_extension("sqlite");
    let learning_router = learning::router(learning_db_path.clone()).unwrap();
    let responder = LifecycleResponder {
        learning_router: Arc::new(StdMutex::new(learning_router)),
        ..LifecycleResponder::default()
    };
    let service = responder.clone();
    let exchange_and_learning_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(exchange_address.to_string()))
            .acceptor(Box::new(move |_, _| Ok(Box::new(service.clone()))))
            .serve()
            .await
            .expect("test Paper Exchange and Learning services remain available");
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    let previous_position_endpoint = std::env::var_os("POSITION_MANAGEMENT_RSOCKET_URL");
    let previous_learning_endpoint = std::env::var_os("LEARNING_RSOCKET_URL");
    let previous_paper_exchange_endpoint = std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL");
    let _restore_endpoints = EndpointEnvironmentRestore {
        position: previous_position_endpoint,
        learning: previous_learning_endpoint,
        paper_exchange: previous_paper_exchange_endpoint,
    };
    // SAFETY: endpoint changes are serialized by the fixture lock and target
    // only local temporary services.
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &proxy_endpoint);
        std::env::set_var("LEARNING_RSOCKET_URL", &exchange_endpoint);
        std::env::set_var("PAPER_EXCHANGE_RSOCKET_URL", &exchange_endpoint);
    }
    position_management::positions::set_test_usd_rates(BTreeMap::from([
        ("USD".to_owned(), 1.0),
        ("USDT".to_owned(), 1.0),
    ]));
    let pm_server = position_management::positions::start_test_rsocket_service(
        pm_db_path.clone(),
        pm_address.to_string(),
    )
    .await
    .expect("real PM test service opens its temporary SQLite ledger");
    let proxy = DropFirstPositionAckProxy {
        position_management_endpoint: pm_endpoint.clone(),
        drop_next_submission_response: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        dropped_submission_responses: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let proxy_for_acceptor = proxy.clone();
    let proxy_server = tokio::spawn(async move {
        RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(proxy_address.to_string()))
            .acceptor(Box::new(move |_, _| {
                Ok(Box::new(proxy_for_acceptor.clone()))
            }))
            .serve()
            .await
            .expect("ack-loss proxy RSocket service remains available");
    });
    tokio::time::sleep(Duration::from_millis(20)).await;

    let fixture_index = 700_201;
    let mut state = benchmark_precomputed_ingress_state("lost-pm-ack");
    state.settings_path = settings_path.clone();
    state.dated_carry_path = carry_path.clone();
    // This scenario starts a local Learning service and uses an explicitly
    // exploratory benchmark signal; authorize that path independently of
    // Learning so the lost-ack lifecycle remains about persistence/recovery.
    state.settings.lock().await.learning_enabled = true;
    state.settings.lock().await.exploratory_execution_authorized = true;
    let run_result = run_cycle_inner(
        &state,
        versioned_lifecycle_dashboard(fixture_index, "lost-ack-source-700201"),
    )
    .await
    .unwrap();
    assert_eq!(run_result.status, "order_submitting");

    let mut pending_order = None;
    for _ in 0..500 {
        pending_order = state
            .settings
            .lock()
            .await
            .orders
            .iter()
            .find(|order| order.purpose == "signal")
            .cloned();
        if pending_order.as_ref().is_some_and(|order| {
            order
                .failure_reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with("submission_pending_recovery:"))
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pending_order = pending_order.expect("durable entry reservation remains present");
    assert_eq!(pending_order.status, "submitting");
    assert!(
        pending_order
            .failure_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("submission_pending_recovery:"))
    );
    assert_eq!(
        proxy
            .dropped_submission_responses
            .load(std::sync::atomic::Ordering::Relaxed),
        1,
        "PM committed one request before the proxy discarded its acknowledgment"
    );
    let initial_pm_history =
        crate::service_rpc::position_request_at(&pm_endpoint, "GET", "/positions/trades", None)
            .await
            .unwrap();
    assert_eq!(initial_pm_history.status, 200);
    assert_eq!(
        initial_pm_history.body["trades"].as_array().unwrap().len(),
        1
    );

    // Simulate process death by recovering the committed Settings snapshot in
    // a new AutoTraderState after PM committed but before AutoTrader applied
    // the response. No runtime database is used by this fixture.
    let mut restored = read_settings_database(&settings_path)
        .unwrap()
        .expect("ambiguous submitting reservation was durably persisted");
    let restored_order = restored
        .orders
        .iter()
        .find(|order| order.timestamp == pending_order.timestamp)
        .expect("restored Settings contains the same pending reservation");
    assert_eq!(restored_order.status, "submitting");
    assert!(
        restored_order
            .revalidation_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.submission_request.as_ref())
            .is_some()
    );
    drop(state);

    let mut restarted_state = benchmark_precomputed_ingress_state("lost-pm-ack-restarted");
    restarted_state.settings_path = settings_path.clone();
    restarted_state.dated_carry_path = carry_path.clone();
    *restarted_state.settings.lock().await = std::mem::take(&mut restored);
    unsafe {
        std::env::set_var("POSITION_MANAGEMENT_RSOCKET_URL", &pm_endpoint);
    }
    recover_submitting_entry_orders(&restarted_state).await;
    // A repeated maintenance pass sees no pending reservation and performs no
    // second request or local fill application.
    recover_submitting_entry_orders(&restarted_state).await;

    let (recovered_order, identity, position) = {
        let settings = restarted_state.settings.lock().await;
        let order = settings
            .orders
            .iter()
            .find(|order| order.timestamp == pending_order.timestamp)
            .cloned()
            .expect("recovered order remains in AutoTrader history");
        let decision_id = order.decision_id.as_deref().unwrap();
        let identity = settings.canonical_lifecycle_links[decision_id].clone();
        let strategy_key = order.strategy.as_deref().unwrap();
        let position = settings.strategy_positions[&order.symbol][strategy_key].clone();
        (order, identity, position)
    };
    assert_eq!(recovered_order.status, "filled");
    assert!((position.quantity - recovered_order.filled_quantity).abs() <= 1e-12);
    assert_eq!(
        position.trade_id.as_deref(),
        recovered_order.decision_id.as_deref(),
        "AutoTrader position retains the durable reservation lookup key"
    );
    assert_eq!(position.entry_fill_links.len(), 1);
    assert_eq!(
        position.initial_risk_reference.as_ref().unwrap().status,
        "complete"
    );
    let recovered_pm_history =
        crate::service_rpc::position_request_at(&pm_endpoint, "GET", "/positions/trades", None)
            .await
            .unwrap();
    let pm_trades = recovered_pm_history.body["trades"].as_array().unwrap();
    assert_eq!(
        pm_trades.len(),
        1,
        "idempotent replay must not create a second fill"
    );
    assert_eq!(
        pm_trades[0]["lifecycle"]["trade_id"], identity.trade_id,
        "the recovered fill retains its canonical lifecycle lineage"
    );
    let match_calls = responder
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.path == "/internal/orders/match")
        .count();
    assert_eq!(
        match_calls, 1,
        "retry is served by PM idempotency before rematching"
    );

    let exit_result = submit_position_exit_order(
        &restarted_state,
        recovered_order.symbol.clone(),
        recovered_order.strategy.clone().unwrap(),
        position,
        100.99,
        101.01,
        "fixture-close",
        0.01,
        1.0,
        2.0,
        recovered_order.timestamp.saturating_add(1),
        serde_json::json!({"fixture": "ack-loss-recovery"}),
    )
    .await
    .unwrap();
    assert!(exit_result.is_some());
    {
        let settings = restarted_state.settings.lock().await;
        let outcomes = settings
            .feedback_outbox
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    strategy::FeedbackEvent::TradeOutcome {
                        trade_id: Some(trade_id),
                        ..
                    } if trade_id == &identity.trade_id
                )
            })
            .count();
        assert_eq!(outcomes, 1, "the recovered trade queues one outcome");
    }
    let completed_pm_history =
        crate::service_rpc::position_request_at(&pm_endpoint, "GET", "/positions/trades", None)
            .await
            .unwrap();
    let completed_trades = completed_pm_history.body["trades"].as_array().unwrap();
    assert_eq!(completed_trades.len(), 2);
    assert!(
        completed_trades
            .iter()
            .all(|trade| trade["lifecycle"]["trade_id"] == identity.trade_id)
    );
    let fill_ids = completed_trades
        .iter()
        .filter_map(|trade| trade["fill_id"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        fill_ids.len(),
        2,
        "replayed entry and real exit have unique PM fills"
    );

    proxy_server.abort();
    pm_server.abort();
    exchange_and_learning_server.abort();
    let _ = std::fs::remove_file(&settings_path);
    let _ = std::fs::remove_file(settings_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(settings_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&carry_path);
    let _ = std::fs::remove_file(&pm_db_path);
    let _ = std::fs::remove_file(pm_db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(pm_db_path.with_extension("sqlite-shm"));
    let _ = std::fs::remove_file(&learning_db_path);
    let _ = std::fs::remove_file(learning_db_path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(learning_db_path.with_extension("sqlite-shm"));
}
