// Source-aware, two-leg mark samples for dated-carry lifetime excursions.
// The path stores executable spot bid and dated-future ask independently.
// Missing or interrupted source coverage is persisted as an explicit gap and
// remains non-replayable for the rest of that position's lifetime.

use feed_handlers::dated_future_book::DatedFutureExecutableQuote;
use futures_util::StreamExt;
use rsocket_rust::{prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::WebsocketClientTransport;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

const DATED_CARRY_FAST_CADENCE_MS: u64 = 1_000;
const DATED_CARRY_SLOW_CADENCE_MS: u64 = 60_000;
const DATED_CARRY_FAST_PHASE_MS: u64 = 30 * 60 * 1_000;
const DATED_CARRY_FUTURE_MAX_AGE_MS: u64 = 1_000;
const DATED_CARRY_MAX_CROSS_LEG_SKEW_MS: u64 = 1_000;
const DATED_CARRY_ENTRY_CAPTURE_GRACE_MS: u64 = 15_000;
const MAX_DATED_CARRY_PREWARM_CONTRACTS: usize = 8;
const DATED_CARRY_PREWARM_MAX_AGE_MS: u64 = 10 * 60 * 1_000;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct DatedCarryPathSource {
    source_system: String,
    symbol: String,
    epoch: String,
    cursor: u64,
    record_id: String,
    source_timestamp_ms: u64,
    freshness_contract_version: u16,
    freshness_max_age_ms: u64,
    source_fresh: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct DatedCarryPathSample {
    future_symbol: String,
    spot_symbol: String,
    expiry_ms: u64,
    entry_ms: u64,
    sampled_at_ms: u64,
    source_capture_completed_at_ms: Option<u64>,
    recorder_epoch: String,
    cadence_ms: u64,
    spot_bid: Option<f64>,
    future_ask: Option<f64>,
    spot_source: Option<DatedCarryPathSource>,
    future_source: Option<DatedCarryPathSource>,
    spot_return_percent: Option<f64>,
    future_return_percent: Option<f64>,
    complete: bool,
    missing_reasons: Vec<String>,
}

struct DatedCarryEntryPathCapture {
    captured_at_ms: u64,
    spot: Option<(f64, DatedCarryPathSource)>,
    future: Option<(f64, DatedCarryPathSource)>,
}

type DatedFutureQuoteStream = std::pin::Pin<
    Box<dyn futures_util::Stream<Item = anyhow::Result<Option<DatedFutureExecutableQuote>>> + Send>,
>;

struct DatedFutureBookSession {
    initial_quote: DatedFutureExecutableQuote,
    stream: DatedFutureQuoteStream,
}

struct DatedFutureSourceEntry {
    expiry_ms: u64,
    receiver: tokio::sync::watch::Receiver<Option<DatedFutureExecutableQuote>>,
    task: Option<JoinHandle<()>>,
}

fn dated_future_source_registry()
-> &'static std::sync::Mutex<BTreeMap<String, DatedFutureSourceEntry>> {
    static REGISTRY: std::sync::OnceLock<
        std::sync::Mutex<BTreeMap<String, DatedFutureSourceEntry>>,
    > = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()))
}

impl DatedCarryEntryPathCapture {
    fn unavailable(captured_at_ms: u64) -> Self {
        Self {
            captured_at_ms,
            spot: None,
            future: None,
        }
    }
}

fn dated_carry_path_recorder_epoch() -> &'static str {
    static RECORDER_EPOCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    RECORDER_EPOCH
        .get_or_init(|| {
            format!(
                "auto-trader-dated-carry-path:{}:{}",
                std::process::id(),
                current_time_ms()
            )
        })
        .as_str()
}

fn ensure_dated_future_source(future_symbol: &str, expiry_ms: u64) {
    let mut registry = dated_future_source_registry()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(existing) = registry.get(future_symbol) {
        if existing.expiry_ms == expiry_ms
            && existing
                .task
                .as_ref()
                .is_none_or(|task| !task.is_finished())
        {
            return;
        }
    }
    if let Some(mut old) = registry.remove(future_symbol) {
        if let Some(task) = old.task.take() {
            task.abort();
        }
    }
    let (sender, receiver) = tokio::sync::watch::channel(None);
    registry.insert(
        future_symbol.to_owned(),
        DatedFutureSourceEntry {
            expiry_ms,
            receiver,
            task: None,
        },
    );
    drop(registry);

    let source_symbol = future_symbol.to_owned();
    let task = tokio::spawn(async move {
        run_dated_future_source_actor(source_symbol, expiry_ms, sender).await;
    });
    let mut registry = dated_future_source_registry()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(entry) = registry.get_mut(future_symbol)
        && entry.expiry_ms == expiry_ms
        && entry.task.is_none()
    {
        entry.task = Some(task);
    } else {
        task.abort();
    }
}

fn reconcile_dated_future_sources(book: &DatedCarryBook) {
    let now_ms = current_time_ms();
    let mut desired = BTreeMap::<String, u64>::new();
    for position in book
        .positions
        .iter()
        .filter(|position| position.status == "open" && position.expiry_ms > now_ms)
    {
        desired.insert(position.future_symbol.clone(), position.expiry_ms);
    }
    let mut candidates = if book.last_error.is_none()
        && now_ms.saturating_sub(book.checked_at_ms) <= DATED_CARRY_PREWARM_MAX_AGE_MS
    {
        book.candidates
            .iter()
            .filter(|candidate| {
                candidate.eligible
                    && candidate.expiry_ms > now_ms
                    && is_dated_carry_contract_symbol(&candidate.future_symbol)
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    candidates.sort_by_key(|candidate| candidate.expiry_ms);
    for candidate in candidates
        .into_iter()
        .take(MAX_DATED_CARRY_PREWARM_CONTRACTS)
    {
        desired
            .entry(candidate.future_symbol.clone())
            .or_insert(candidate.expiry_ms);
    }

    {
        let mut registry = dated_future_source_registry()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let unused = registry
            .iter()
            .filter(|(symbol, source)| desired.get(*symbol) != Some(&source.expiry_ms))
            .map(|(symbol, _)| symbol.clone())
            .collect::<Vec<_>>();
        for symbol in unused {
            if let Some(mut source) = registry.remove(&symbol)
                && let Some(task) = source.task.take()
            {
                task.abort();
            }
        }
    }
    for (future_symbol, expiry_ms) in desired {
        ensure_dated_future_source(&future_symbol, expiry_ms);
    }
}

fn latest_dated_future_source(
    future_symbol: &str,
    expiry_ms: u64,
    as_of_ms: u64,
) -> Option<(f64, DatedCarryPathSource)> {
    let quote = dated_future_source_registry()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(future_symbol)
        .filter(|source| source.expiry_ms == expiry_ms)
        .and_then(|source| source.receiver.borrow().clone())?;
    future_source(&quote, future_symbol, expiry_ms, as_of_ms)
}

fn dated_future_source_receiver(
    future_symbol: &str,
    expiry_ms: u64,
) -> Option<tokio::sync::watch::Receiver<Option<DatedFutureExecutableQuote>>> {
    dated_future_source_registry()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(future_symbol)
        .filter(|source| source.expiry_ms == expiry_ms)
        .map(|source| source.receiver.clone())
}

async fn connect_dated_future_book_session(
    future_symbol: String,
    expiry_ms: u64,
) -> Option<DatedFutureBookSession> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async move {
        let endpoint = std::env::var("FEED_HANDLERS_RSOCKET_URL")
            .unwrap_or_else(|_| "ws://127.0.0.1:10001".to_owned());
        let client = RSocketFactory::connect()
            .transport(WebsocketClientTransport::from(endpoint.as_str()))
            .acceptor(Box::new(|| Box::new(EchoRSocket)))
            .start()
            .await
            .ok()?;
        let request = format!("dated-book:{future_symbol}:{expiry_ms}");
        let source = client.request_stream(Payload::builder().set_data_utf8(&request).build());
        let mut stream: DatedFutureQuoteStream = Box::pin(source.map(move |item| {
            let _client = &client;
            let payload = item.map_err(anyhow::Error::from)?;
            let data = payload
                .data()
                .ok_or_else(|| anyhow::anyhow!("FeedHandlers dated book payload was empty"))?;
            decode_dated_future_route_event(data.as_ref(), &future_symbol, expiry_ms)
        }));
        while let Some(item) = stream.next().await {
            if let Some(initial_quote) = item.ok()? {
                return Some(DatedFutureBookSession {
                    initial_quote,
                    stream,
                });
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

fn decode_dated_future_route_event(
    bytes: &[u8],
    expected_contract: &str,
    expected_expiry_ms: u64,
) -> anyhow::Result<Option<DatedFutureExecutableQuote>> {
    let event: serde_json::Value = serde_json::from_slice(bytes)?;
    match event["status"].as_str() {
        Some("quote") => {
            let quote: DatedFutureExecutableQuote = serde_json::from_value(event["quote"].clone())?;
            anyhow::ensure!(
                quote.contract_symbol == expected_contract && quote.expiry_ms == expected_expiry_ms,
                "FeedHandlers dated book quote identity mismatch"
            );
            Ok(Some(quote))
        }
        Some("unknown") => {
            anyhow::ensure!(
                event["contract_symbol"].as_str() == Some(expected_contract)
                    && event["expiry_ms"].as_u64() == Some(expected_expiry_ms),
                "FeedHandlers dated book unknown identity mismatch"
            );
            Ok(None)
        }
        _ => anyhow::bail!("FeedHandlers returned an unknown dated book event status"),
    }
}

async fn run_dated_future_source_actor(
    future_symbol: String,
    expiry_ms: u64,
    sender: tokio::sync::watch::Sender<Option<DatedFutureExecutableQuote>>,
) {
    loop {
        let Some(mut session) =
            connect_dated_future_book_session(future_symbol.clone(), expiry_ms).await
        else {
            sender.send_replace(None);
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        };
        sender.send_replace(Some(session.initial_quote));
        let mut interrupted = false;
        while let Some(event) = session.stream.next().await {
            match event {
                Ok(Some(quote)) => {
                    sender.send_replace(Some(quote));
                }
                Ok(None) | Err(_) => {
                    interrupted = true;
                    break;
                }
            }
        }
        sender.send_replace(None);
        if !interrupted {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct DatedCarryPathRecord {
    cursor: i64,
    sample: DatedCarryPathSample,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct DatedCarryPathPage {
    future_symbol: String,
    entry_ms: u64,
    samples: Vec<DatedCarryPathRecord>,
    total_sample_count: u64,
    complete_sample_count: u64,
    coverage_complete: bool,
    observation_end_ms: u64,
    fast_phase_expected_samples: u64,
    fast_phase_observed_samples: u64,
    fast_phase_gap_count: u64,
    fast_phase_incomplete_samples: u64,
    slow_phase_expected_samples: u64,
    slow_phase_observed_samples: u64,
    slow_phase_gap_count: u64,
    slow_phase_incomplete_samples: u64,
    replay_resolution: String,
    spot_mfe_percent: Option<f64>,
    spot_mae_percent: Option<f64>,
    future_mfe_percent: Option<f64>,
    future_mae_percent: Option<f64>,
    next_cursor: Option<i64>,
}

fn dated_carry_path_cadence_ms(entry_ms: u64, sample_ms: u64) -> u64 {
    if sample_ms.saturating_sub(entry_ms) < DATED_CARRY_FAST_PHASE_MS {
        DATED_CARRY_FAST_CADENCE_MS
    } else {
        DATED_CARRY_SLOW_CADENCE_MS
    }
}

fn dated_carry_path_sample_due(entry_ms: u64, now_ms: u64, last_sample_ms: Option<u64>) -> bool {
    if now_ms < entry_ms {
        return false;
    }
    last_sample_ms.is_none_or(|last| {
        now_ms.saturating_sub(last) >= dated_carry_path_cadence_ms(entry_ms, last)
    })
}

fn dated_carry_next_sample_delay(entry_ms: u64, now_ms: u64, last_sample_ms: Option<u64>) -> u64 {
    if now_ms < entry_ms {
        return entry_ms - now_ms;
    }
    let cadence_ms = dated_carry_path_cadence_ms(entry_ms, now_ms);
    last_sample_ms.map_or(0, |last| {
        cadence_ms.saturating_sub(now_ms.saturating_sub(last))
    })
}

fn dated_carry_paper_symbol(spot_symbol: &str) -> Option<String> {
    let base = spot_symbol.strip_suffix("USDT")?;
    (!base.is_empty() && base.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then(|| format!("{base}-USDT"))
}

fn paper_spot_source(
    mark: &Value,
    expected_symbol: &str,
    now_ms: u64,
) -> Option<(f64, DatedCarryPathSource)> {
    let source_time = mark["updated_at_ms"].as_u64()?;
    let max_age = mark["symbol_freshness"]["max_age_ms"].as_u64()?;
    let source_system = mark["source_system"].as_str()?;
    let epoch = mark["source_epoch"].as_str()?;
    let cursor = mark["source_cursor"].as_u64()?;
    let record_id = mark["source_record_id"].as_str()?;
    let bid = mark["bid"].as_f64()?;
    if mark["symbol"].as_str() != Some(expected_symbol)
        || mark["symbol_freshness"]["contract_version"].as_u64() != Some(1)
        || mark["symbol_freshness"]["scope"].as_str() != Some("symbol")
        || mark["symbol_freshness"]["state"].as_str() != Some("fresh")
        || mark["symbol_freshness"]["timestamp_field"].as_str() != Some("updated_at_ms")
        || source_time == 0
        || source_time > now_ms
        || now_ms.saturating_sub(source_time) > max_age
        || source_system != "paper_exchange.market_data_cache"
        || epoch.trim().is_empty()
        || cursor == 0
        || record_id.trim().is_empty()
        || !bid.is_finite()
        || bid <= 0.0
    {
        return None;
    }
    Some((
        bid,
        DatedCarryPathSource {
            source_system: source_system.to_owned(),
            symbol: expected_symbol.to_owned(),
            epoch: epoch.to_owned(),
            cursor,
            record_id: record_id.to_owned(),
            source_timestamp_ms: source_time,
            freshness_contract_version: 1,
            freshness_max_age_ms: max_age,
            source_fresh: true,
        },
    ))
}

fn future_source(
    quote: &DatedFutureExecutableQuote,
    expected_contract: &str,
    expected_expiry_ms: u64,
    now_ms: u64,
) -> Option<(f64, DatedCarryPathSource)> {
    let ask = quote.ask_price.parse::<f64>().ok()?;
    let ask_quantity = quote.ask_quantity.parse::<f64>().ok()?;
    if quote.venue != "BINANCE_USDM"
        || quote.contract_symbol != expected_contract
        || quote.expiry_ms != expected_expiry_ms
        || !quote.is_fresh_at(now_ms, DATED_CARRY_FUTURE_MAX_AGE_MS)
        || !ask.is_finite()
        || ask <= 0.0
        || !ask_quantity.is_finite()
        || ask_quantity <= 0.0
        || quote.connection_epoch.trim().is_empty()
        || quote.update_id == 0
        || quote.record_id.trim().is_empty()
    {
        return None;
    }
    Some((
        ask,
        DatedCarryPathSource {
            source_system: quote.venue.clone(),
            symbol: quote.contract_symbol.clone(),
            epoch: quote.connection_epoch.clone(),
            cursor: quote.update_id,
            record_id: quote.record_id.clone(),
            source_timestamp_ms: quote.source_event_time_ms,
            freshness_contract_version: 1,
            freshness_max_age_ms: DATED_CARRY_FUTURE_MAX_AGE_MS,
            source_fresh: true,
        },
    ))
}

fn dated_carry_sources_time_aligned(
    spot: &DatedCarryPathSource,
    future: &DatedCarryPathSource,
) -> bool {
    spot.source_timestamp_ms
        .abs_diff(future.source_timestamp_ms)
        <= DATED_CARRY_MAX_CROSS_LEG_SKEW_MS
}

fn carry_path_sample(
    position: &DatedCarryPosition,
    sampled_at_ms: u64,
    last_sample: Option<&DatedCarryPathSample>,
    spot: Option<(f64, DatedCarryPathSource)>,
    future: Option<(f64, DatedCarryPathSource)>,
    acquisition_reason: Option<&str>,
) -> DatedCarryPathSample {
    let cadence_ms = dated_carry_path_cadence_ms(position.entry_ms, sampled_at_ms);
    let mut missing_reasons = Vec::new();
    if let Some(reason) = acquisition_reason {
        missing_reasons.push(reason.to_owned());
    }
    if last_sample.is_none() {
        missing_reasons.push("path_started_without_entry_source_quote".to_owned());
    } else if let Some(previous) = last_sample {
        if sampled_at_ms.saturating_sub(previous.sampled_at_ms)
            >= dated_carry_path_cadence_ms(position.entry_ms, previous.sampled_at_ms) * 2
        {
            missing_reasons.push("lifetime_sampling_gap".to_owned());
        }
        if !previous.complete {
            missing_reasons.push("prior_lifetime_coverage_incomplete".to_owned());
        }
    }
    let (spot_bid, spot_source) =
        spot.map_or((None, None), |(bid, source)| (Some(bid), Some(source)));
    let (future_ask, future_source) =
        future.map_or((None, None), |(ask, source)| (Some(ask), Some(source)));
    if spot_source.is_none() {
        missing_reasons.push("spot_source_unavailable_or_invalid".to_owned());
    }
    if future_source.is_none() {
        missing_reasons.push("future_source_unavailable_or_invalid".to_owned());
    }
    if let (Some(spot), Some(future)) = (spot_source.as_ref(), future_source.as_ref())
        && !dated_carry_sources_time_aligned(spot, future)
    {
        missing_reasons.push("cross_leg_source_timestamp_skew_exceeded".to_owned());
    }
    if let (Some(previous), Some(current)) = (last_sample, future_source.as_ref()) {
        if previous
            .future_source
            .as_ref()
            .is_some_and(|source| source.epoch != current.epoch)
        {
            missing_reasons.push("future_source_epoch_changed".to_owned());
        }
        if previous
            .future_source
            .as_ref()
            .is_some_and(|source| current.source_timestamp_ms < source.source_timestamp_ms)
        {
            missing_reasons.push("future_source_timestamp_regressed".to_owned());
        }
        if previous.future_source.as_ref().is_some_and(|source| {
            source.source_system == current.source_system
                && source.epoch == current.epoch
                && current.cursor <= source.cursor
        }) {
            missing_reasons.push("future_source_cursor_not_increasing".to_owned());
        }
    }
    if let (Some(previous), Some(current)) = (last_sample, spot_source.as_ref()) {
        if previous
            .spot_source
            .as_ref()
            .is_some_and(|source| source.epoch != current.epoch)
        {
            missing_reasons.push("spot_source_epoch_changed".to_owned());
        }
        if previous
            .spot_source
            .as_ref()
            .is_some_and(|source| current.source_timestamp_ms < source.source_timestamp_ms)
        {
            missing_reasons.push("spot_source_timestamp_regressed".to_owned());
        }
        if previous.spot_source.as_ref().is_some_and(|source| {
            source.source_system == current.source_system
                && source.epoch == current.epoch
                && current.cursor <= source.cursor
        }) {
            missing_reasons.push("spot_source_cursor_not_increasing".to_owned());
        }
    }
    let spot_return_percent = spot_bid
        .map(|bid| (bid / position.spot_entry_price - 1.0) * 100.0)
        .filter(|value| value.is_finite());
    let future_return_percent = future_ask
        .map(|ask| (position.future_entry_price / ask - 1.0) * 100.0)
        .filter(|value| value.is_finite());
    if spot_return_percent.is_none() {
        missing_reasons.push("spot_leg_return_unavailable".to_owned());
    }
    if future_return_percent.is_none() {
        missing_reasons.push("future_leg_return_unavailable".to_owned());
    }
    missing_reasons.sort();
    missing_reasons.dedup();
    DatedCarryPathSample {
        future_symbol: position.future_symbol.clone(),
        spot_symbol: position.spot_symbol.clone(),
        expiry_ms: position.expiry_ms,
        entry_ms: position.entry_ms,
        sampled_at_ms,
        source_capture_completed_at_ms: None,
        recorder_epoch: dated_carry_path_recorder_epoch().to_owned(),
        cadence_ms,
        spot_bid,
        future_ask,
        spot_source,
        future_source,
        spot_return_percent,
        future_return_percent,
        complete: missing_reasons.is_empty(),
        missing_reasons,
    }
}

fn dated_carry_entry_path_sample(
    position: &DatedCarryPosition,
    entry_ms: u64,
    capture: DatedCarryEntryPathCapture,
) -> DatedCarryPathSample {
    let captured_at_ms = capture.captured_at_ms;
    let mut sample =
        carry_path_sample(position, entry_ms, None, capture.spot, capture.future, None);
    sample.source_capture_completed_at_ms = Some(captured_at_ms);
    for (source, max_age_reason, after_entry_reason) in [
        (
            sample.spot_source.as_ref(),
            "entry_spot_source_stale_at_entry",
            "entry_spot_source_after_entry",
        ),
        (
            sample.future_source.as_ref(),
            "entry_future_source_stale_at_entry",
            "entry_future_source_after_entry",
        ),
    ] {
        if let Some(source) = source {
            if source.source_timestamp_ms > entry_ms {
                sample.missing_reasons.push(after_entry_reason.to_owned());
            } else if entry_ms.saturating_sub(source.source_timestamp_ms)
                > source.freshness_max_age_ms
            {
                sample.missing_reasons.push(max_age_reason.to_owned());
            }
        }
    }
    if sample.spot_source.is_some()
        && sample.future_source.is_some()
        && sample
            .missing_reasons
            .iter()
            .all(|reason| reason == "path_started_without_entry_source_quote")
    {
        sample
            .missing_reasons
            .retain(|reason| reason != "path_started_without_entry_source_quote");
    }
    sample.missing_reasons.sort();
    sample.missing_reasons.dedup();
    sample.complete = sample.missing_reasons.is_empty();
    sample
}

fn dated_carry_close_path_sample(
    position: &DatedCarryPosition,
    closed_at_ms: u64,
    previous: Option<&DatedCarryPathSample>,
    capture: DatedCarryEntryPathCapture,
) -> DatedCarryPathSample {
    let captured_at_ms = capture.captured_at_ms;
    let mut sample = carry_path_sample(
        position,
        closed_at_ms,
        previous,
        capture.spot,
        capture.future,
        None,
    );
    sample.source_capture_completed_at_ms = Some(captured_at_ms);
    for (source, stale_reason, after_close_reason) in [
        (
            sample.spot_source.as_ref(),
            "close_spot_source_stale_at_close",
            "close_spot_source_after_close",
        ),
        (
            sample.future_source.as_ref(),
            "close_future_source_stale_at_close",
            "close_future_source_after_close",
        ),
    ] {
        if let Some(source) = source {
            if source.source_timestamp_ms > closed_at_ms {
                sample.missing_reasons.push(after_close_reason.to_owned());
            } else if closed_at_ms.saturating_sub(source.source_timestamp_ms)
                > source.freshness_max_age_ms
            {
                sample.missing_reasons.push(stale_reason.to_owned());
            }
        }
    }
    if sample.spot_source.is_none() {
        sample
            .missing_reasons
            .push("close_boundary_spot_source_unavailable".to_owned());
    }
    if sample.future_source.is_none() {
        sample
            .missing_reasons
            .push("close_boundary_future_source_unavailable".to_owned());
    }
    sample.missing_reasons.sort();
    sample.missing_reasons.dedup();
    sample.complete = sample.missing_reasons.is_empty();
    sample
}

async fn capture_dated_carry_spot_source(
    spot_symbol: String,
    as_of_ms: u64,
) -> Option<(f64, DatedCarryPathSource)> {
    let market_symbol = dated_carry_paper_symbol(&spot_symbol)?;
    let mark =
        crate::service_rpc::execution_get(&format!("/internal/market-mark?symbol={market_symbol}"))
            .await
            .ok()?;
    paper_spot_source(&mark, &market_symbol, as_of_ms)
}

fn start_dated_carry_close_path_capture(
    position: &DatedCarryPosition,
    closed_at_ms: u64,
) -> JoinHandle<DatedCarryEntryPathCapture> {
    let position = position.clone();
    let future =
        latest_dated_future_source(&position.future_symbol, position.expiry_ms, closed_at_ms);
    tokio::spawn(async move {
        let spot = capture_dated_carry_spot_source(position.spot_symbol, closed_at_ms).await;
        DatedCarryEntryPathCapture {
            captured_at_ms: current_time_ms(),
            spot,
            future,
        }
    })
}

fn persist_dated_carry_close_path_capture(
    state: &AutoTraderState,
    position: DatedCarryPosition,
    closed_at_ms: u64,
    capture_task: JoinHandle<DatedCarryEntryPathCapture>,
) {
    let path = state.dated_carry_path.clone();
    tokio::spawn(async move {
        let capture = capture_task
            .await
            .unwrap_or_else(|_| DatedCarryEntryPathCapture::unavailable(current_time_ms()));
        let previous = read_latest_dated_carry_path_sample_before(
            &path,
            &position.future_symbol,
            position.entry_ms,
            closed_at_ms,
        )
        .ok()
        .flatten();
        let sample =
            dated_carry_close_path_sample(&position, closed_at_ms, previous.as_ref(), capture);
        if let Err(error) = append_dated_carry_path_sample(&path, &sample) {
            crate::service_log!(
                "WARN",
                "Dated-carry close path persistence failed for {}: {error}",
                sample.future_symbol
            );
        }
    });
}

async fn capture_dated_carry_entry_path_sources(
    candidate: DatedCarryCandidate,
    entry_ms: u64,
    future: Option<(f64, DatedCarryPathSource)>,
) -> DatedCarryEntryPathCapture {
    let spot_symbol = dated_carry_paper_symbol(&candidate.spot_symbol);
    let spot_mark = if let Some(symbol) = spot_symbol.as_deref() {
        crate::service_rpc::execution_get(&format!("/internal/market-mark?symbol={symbol}"))
            .await
            .ok()
    } else {
        None
    };
    let captured_at_ms = current_time_ms();
    let spot = spot_symbol
        .as_deref()
        .zip(spot_mark.as_ref())
        .and_then(|(symbol, mark)| paper_spot_source(mark, symbol, entry_ms));
    DatedCarryEntryPathCapture {
        captured_at_ms,
        spot,
        future,
    }
}

fn start_dated_carry_path_worker(state: &AutoTraderState) {
    let worker_state = state.clone();
    tokio::spawn(async move {
        let mut active = BTreeMap::<(String, u64), JoinHandle<()>>::new();
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            active.retain(|_, handle| !handle.is_finished());
            let carry_book = worker_state.dated_carry.lock().await.clone();
            reconcile_dated_future_sources(&carry_book);
            let positions = carry_book
                .positions
                .iter()
                .filter(|position| position.status == "open")
                .cloned()
                .collect::<Vec<_>>();
            let live_keys = positions
                .iter()
                .map(|position| (position.future_symbol.clone(), position.entry_ms))
                .collect::<std::collections::BTreeSet<_>>();
            let stale_keys = active
                .keys()
                .filter(|key| !live_keys.contains(*key))
                .cloned()
                .collect::<Vec<_>>();
            for key in stale_keys {
                if let Some(handle) = active.remove(&key) {
                    handle.abort();
                }
            }
            for position in positions {
                let key = (position.future_symbol.clone(), position.entry_ms);
                if active.contains_key(&key) {
                    continue;
                }
                let latest = read_latest_dated_carry_path_sample(
                    &worker_state.dated_carry_path,
                    &position.future_symbol,
                    position.entry_ms,
                )
                .ok()
                .flatten();
                if latest.is_none() {
                    if current_time_ms().saturating_sub(position.entry_ms)
                        < DATED_CARRY_ENTRY_CAPTURE_GRACE_MS
                    {
                        // A just-created position may still be completing its
                        // non-blocking entry-boundary source capture.
                        continue;
                    }
                    record_dated_carry_path_gap(
                        &worker_state,
                        &position,
                        "entry_boundary_source_capture_unavailable",
                    )
                    .await;
                    if read_latest_dated_carry_path_sample(
                        &worker_state.dated_carry_path,
                        &position.future_symbol,
                        position.entry_ms,
                    )
                    .ok()
                    .flatten()
                    .is_none()
                    {
                        continue;
                    }
                }
                active.entry(key).or_insert_with(|| {
                    let state = worker_state.clone();
                    tokio::spawn(async move {
                        run_dated_carry_position_path(&state, position).await;
                    })
                });
            }
        }
    });
}

async fn run_dated_carry_position_path(state: &AutoTraderState, position: DatedCarryPosition) {
    let Some(spot_market_symbol) = dated_carry_paper_symbol(&position.spot_symbol) else {
        record_dated_carry_path_gap(state, &position, "spot_symbol_identity_invalid").await;
        return;
    };
    if position.expiry_ms <= current_time_ms() {
        record_dated_carry_path_gap(state, &position, "future_contract_expired").await;
        return;
    }
    ensure_dated_future_source(&position.future_symbol, position.expiry_ms);
    let Some(mut future_quotes) =
        dated_future_source_receiver(&position.future_symbol, position.expiry_ms)
    else {
        record_dated_carry_path_gap(state, &position, "future_source_actor_unavailable").await;
        return;
    };
    let mut previous = read_latest_dated_carry_path_sample(
        &state.dated_carry_path,
        &position.future_symbol,
        position.entry_ms,
    )
    .ok()
    .flatten();
    if previous
        .as_ref()
        .is_some_and(|sample| sample.recorder_epoch != dated_carry_path_recorder_epoch())
    {
        record_dated_carry_path_gap(state, &position, "worker_restart_boundary").await;
        previous = read_latest_dated_carry_path_sample(
            &state.dated_carry_path,
            &position.future_symbol,
            position.entry_ms,
        )
        .ok()
        .flatten();
    }
    let mut next_sample = tokio::time::Instant::now();
    let mut close_check = tokio::time::interval(std::time::Duration::from_secs(1));
    close_check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            changed = future_quotes.changed() => {
                if changed.is_err() {
                    record_dated_carry_path_gap(state, &position, "future_source_actor_stopped").await;
                    return;
                }
            }
            _ = close_check.tick() => {
                if !dated_carry_position_is_open(state, &position).await {
                    return;
                }
            }
            _ = tokio::time::sleep_until(next_sample) => {
                let sampled_at_ms = current_time_ms();
                let last_sample_ms = previous.as_ref().map(|sample| sample.sampled_at_ms);
                if !dated_carry_path_sample_due(position.entry_ms, sampled_at_ms, last_sample_ms) {
                    next_sample = tokio::time::Instant::now()
                        + std::time::Duration::from_millis(dated_carry_next_sample_delay(
                            position.entry_ms,
                            sampled_at_ms,
                            last_sample_ms,
                        ));
                    continue;
                }
                let query_symbol = spot_market_symbol.clone();
                let mut spot_request = tokio::spawn(async move {
                    crate::service_rpc::execution_get(&format!(
                        "/internal/market-mark?symbol={query_symbol}"
                    ))
                    .await
                });
                let spot_mark = loop {
                    tokio::select! {
                        changed = future_quotes.changed() => {
                            if changed.is_err() {
                                spot_request.abort();
                                record_dated_carry_path_gap(
                                    state,
                                    &position,
                                    "future_source_actor_stopped",
                                ).await;
                                return;
                            }
                        }
                        response = &mut spot_request => {
                            break response.ok().and_then(|result| result.ok());
                        }
                    }
                };
                let sampled_at_ms = current_time_ms();
                let spot = spot_mark.and_then(|mark| {
                    paper_spot_source(&mark, &spot_market_symbol, sampled_at_ms)
                });
                let future = future_quotes
                    .borrow()
                    .clone()
                    .and_then(|quote| {
                        future_source(
                            &quote,
                            &position.future_symbol,
                            position.expiry_ms,
                            sampled_at_ms,
                        )
                    });
                let sample = carry_path_sample(
                    &position,
                    sampled_at_ms,
                    previous.as_ref(),
                    spot,
                    future,
                    None,
                );
                if let Err(error) = append_dated_carry_path_sample(&state.dated_carry_path, &sample) {
                    crate::service_log!("WARN", "Dated-carry path persistence failed for {}: {error}", position.future_symbol);
                } else {
                    previous = Some(sample);
                }
                next_sample = tokio::time::Instant::now()
                    + std::time::Duration::from_millis(dated_carry_path_cadence_ms(
                        position.entry_ms,
                        current_time_ms(),
                    ));
            }
        }
    }
}

async fn dated_carry_position_is_open(
    state: &AutoTraderState,
    position: &DatedCarryPosition,
) -> bool {
    state
        .dated_carry
        .lock()
        .await
        .positions
        .iter()
        .any(|current| {
            current.future_symbol == position.future_symbol
                && current.entry_ms == position.entry_ms
                && current.status == "open"
        })
}

async fn record_dated_carry_path_gap(
    state: &AutoTraderState,
    position: &DatedCarryPosition,
    reason: &str,
) {
    let now_ms = current_time_ms();
    let last = read_latest_dated_carry_path_sample(
        &state.dated_carry_path,
        &position.future_symbol,
        position.entry_ms,
    )
    .ok()
    .flatten();
    let mut sample = carry_path_sample(position, now_ms, last.as_ref(), None, None, Some(reason));
    sample.complete = false;
    if let Err(error) = append_dated_carry_path_sample(&state.dated_carry_path, &sample) {
        crate::service_log!(
            "WARN",
            "Dated-carry path gap persistence failed for {}: {error}",
            position.future_symbol
        );
    }
}

async fn get_dated_carry_path(
    State(state): State<AutoTraderState>,
    axum::extract::Query(query): axum::extract::Query<DatedCarryPathQuery>,
) -> Result<Json<DatedCarryPathPage>, (StatusCode, String)> {
    if query.future_symbol.trim().is_empty() || query.future_symbol.len() > 32 {
        return Err((
            StatusCode::BAD_REQUEST,
            "A valid dated-future contract is required".into(),
        ));
    }
    if !is_dated_carry_contract_symbol(&query.future_symbol) {
        return Err((
            StatusCode::BAD_REQUEST,
            "A dated-future contract symbol is required".into(),
        ));
    }
    let limit = query.limit.unwrap_or(250);
    if !(1..=500).contains(&limit) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Path page limit must be between 1 and 500".into(),
        ));
    }
    let entry_ms = query.entry_ms.ok_or((
        StatusCode::BAD_REQUEST,
        "entry_ms is required to identify a dated-carry lifetime".into(),
    ))?;
    if query.after.is_some_and(|cursor| cursor < 0) {
        return Err((
            StatusCode::BAD_REQUEST,
            "after cursor must be non-negative".into(),
        ));
    }
    read_dated_carry_path_page(
        &state.dated_carry_path,
        &query.future_symbol,
        entry_ms,
        query.after,
        limit,
        current_time_ms(),
    )
    .map(Json)
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))
}

fn is_dated_carry_contract_symbol(symbol: &str) -> bool {
    let Some((pair, expiry)) = symbol.split_once('_') else {
        return false;
    };
    !pair.is_empty()
        && pair
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && expiry.len() == 6
        && expiry.bytes().all(|byte| byte.is_ascii_digit())
}

#[derive(Deserialize)]
struct DatedCarryPathQuery {
    future_symbol: String,
    entry_ms: Option<u64>,
    after: Option<i64>,
    limit: Option<usize>,
}

#[cfg(test)]
mod dated_carry_path_tests {
    use super::*;

    #[test]
    fn cadence_switches_after_first_thirty_minutes_and_sample_due_is_bounded() {
        let entry = 10_000;
        assert_eq!(dated_carry_path_cadence_ms(entry, entry + 1), 1_000);
        assert_eq!(
            dated_carry_path_cadence_ms(entry, entry + DATED_CARRY_FAST_PHASE_MS),
            60_000
        );
        assert!(!dated_carry_path_sample_due(entry, entry - 1, None));
        assert!(dated_carry_path_sample_due(entry, entry, None));
        assert!(!dated_carry_path_sample_due(
            entry,
            entry + 999,
            Some(entry)
        ));
        assert!(dated_carry_path_sample_due(
            entry,
            entry + 1_000,
            Some(entry)
        ));
        let phase = entry + DATED_CARRY_FAST_PHASE_MS;
        assert!(!dated_carry_path_sample_due(
            entry,
            phase + 59_999,
            Some(phase)
        ));
        assert!(dated_carry_path_sample_due(
            entry,
            phase + 60_000,
            Some(phase)
        ));
        let after_two_days = entry + 2 * 86_400_000;
        assert_eq!(
            dated_carry_path_cadence_ms(entry, after_two_days),
            DATED_CARRY_SLOW_CADENCE_MS
        );
    }

    #[test]
    fn source_symbol_conversion_does_not_alias_future_contracts() {
        assert_eq!(
            dated_carry_paper_symbol("BTCUSDT").as_deref(),
            Some("BTC-USDT")
        );
        assert!(dated_carry_paper_symbol("BTCUSDT_261225").is_none());
        assert!(dated_carry_paper_symbol("BTC-USD").is_none());
    }

    #[test]
    fn dated_book_route_parser_keeps_exact_contract_identity_and_fails_closed() {
        let quote = serde_json::json!({
            "status":"quote",
            "quote": {
                "venue":"BINANCE_USDM",
                "contract_symbol":"BTCUSDT_261225",
                "expiry_ms":1_797_580_800_000_u64,
                "connection_epoch":"connection-7",
                "source_event_time_ms":1_700_000_000_000_u64,
                "update_id":42,
                "record_id":"connection-7:42",
                "bid_price":"99999.0",
                "bid_quantity":"1.0",
                "ask_price":"100001.0",
                "ask_quantity":"2.0"
            }
        });
        let decoded = decode_dated_future_route_event(
            &serde_json::to_vec(&quote).unwrap(),
            "BTCUSDT_261225",
            1_797_580_800_000,
        )
        .unwrap()
        .unwrap();
        assert_eq!(decoded.contract_symbol, "BTCUSDT_261225");
        assert_eq!(decoded.update_id, 42);

        let unknown = serde_json::json!({
            "status":"unknown",
            "contract_symbol":"BTCUSDT_261225",
            "expiry_ms":1_797_580_800_000_u64,
            "reason":"stream_epoch_ended"
        });
        assert!(
            decode_dated_future_route_event(
                &serde_json::to_vec(&unknown).unwrap(),
                "BTCUSDT_261225",
                1_797_580_800_000,
            )
            .unwrap()
            .is_none()
        );
        assert!(
            decode_dated_future_route_event(
                &serde_json::to_vec(&quote).unwrap(),
                "BTCUSDT_270626",
                1_797_580_800_000,
            )
            .is_err()
        );
        assert!(
            decode_dated_future_route_event(
                &serde_json::to_vec(&unknown).unwrap(),
                "BTCUSDT_270626",
                1_797_580_800_000,
            )
            .is_err()
        );
    }

    fn test_position() -> DatedCarryPosition {
        DatedCarryPosition {
            spot_symbol: "BTCUSDT".into(),
            future_symbol: "BTCUSDT_261225".into(),
            expiry_ms: 1_797_580_800_000,
            entry_ms: 10_000,
            quantity: 2.0,
            spot_entry_price: 100.0,
            future_entry_price: 102.0,
            entry_fees: 0.0,
            status: "open".into(),
            spot_exit_twap: None,
            settlement_price: None,
            net_pnl_usdt: None,
            settlement_source: None,
            spot_mark_bid: None,
            future_mark_ask: None,
            spot_leg_pnl_usdt: None,
            future_leg_pnl_usdt: None,
            estimated_exit_fees_usdt: None,
            estimated_exit_slippage_usdt: None,
            marked_net_pnl_usdt: None,
            mark_checked_at_ms: None,
            closed_at_ms: None,
        }
    }

    fn test_source(system: &str, symbol: &str, timestamp_ms: u64) -> DatedCarryPathSource {
        DatedCarryPathSource {
            source_system: system.into(),
            symbol: symbol.into(),
            epoch: format!("epoch:{system}"),
            cursor: timestamp_ms.max(1),
            record_id: format!("record:{system}:{timestamp_ms}"),
            source_timestamp_ms: timestamp_ms,
            freshness_contract_version: 1,
            freshness_max_age_ms: 5_000,
            source_fresh: true,
        }
    }

    fn test_sample(
        position: &DatedCarryPosition,
        sampled_at_ms: u64,
        complete: bool,
        reason: Option<&str>,
    ) -> DatedCarryPathSample {
        let spot_bid = 101.0;
        let future_ask = 103.0;
        DatedCarryPathSample {
            future_symbol: position.future_symbol.clone(),
            spot_symbol: position.spot_symbol.clone(),
            expiry_ms: position.expiry_ms,
            entry_ms: position.entry_ms,
            sampled_at_ms,
            source_capture_completed_at_ms: None,
            recorder_epoch: dated_carry_path_recorder_epoch().to_owned(),
            cadence_ms: dated_carry_path_cadence_ms(position.entry_ms, sampled_at_ms),
            spot_bid: Some(spot_bid),
            future_ask: Some(future_ask),
            spot_source: Some(test_source("spot", "BTC-USDT", sampled_at_ms)),
            future_source: Some(test_source(
                "BINANCE_USDM",
                &position.future_symbol,
                sampled_at_ms,
            )),
            spot_return_percent: Some((spot_bid / position.spot_entry_price - 1.0) * 100.0),
            future_return_percent: Some((position.future_entry_price / future_ask - 1.0) * 100.0),
            complete,
            missing_reasons: reason.into_iter().map(str::to_owned).collect(),
        }
    }

    fn test_path_db(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "dated-carry-path-{label}-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ))
    }

    fn remove_test_path_db(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn paged_path_reports_fast_and_slow_phase_gaps_after_two_days() {
        let db_path = test_path_db("two-days");
        let position = test_position();
        let boundary = position.entry_ms + DATED_CARRY_FAST_PHASE_MS;
        let end = position.entry_ms + 2 * 86_400_000;
        for timestamp in [
            position.entry_ms,
            position.entry_ms + DATED_CARRY_FAST_CADENCE_MS,
            boundary,
            boundary + DATED_CARRY_SLOW_CADENCE_MS,
            end,
        ] {
            let sample = test_sample(
                &position,
                timestamp,
                timestamp != position.entry_ms,
                (timestamp == position.entry_ms).then_some("entry_gap"),
            );
            append_dated_carry_path_sample(&db_path, &sample).unwrap();
        }
        let page = read_dated_carry_path_page(
            &db_path,
            &position.future_symbol,
            position.entry_ms,
            None,
            3,
            end,
        )
        .unwrap();
        assert_eq!(page.total_sample_count, 5);
        assert_eq!(page.fast_phase_expected_samples, 1_800);
        assert_eq!(page.fast_phase_observed_samples, 2);
        assert_eq!(page.fast_phase_gap_count, 1_798);
        assert_eq!(page.fast_phase_incomplete_samples, 1);
        assert_eq!(page.slow_phase_expected_samples, 2_851);
        assert_eq!(page.slow_phase_observed_samples, 3);
        assert_eq!(page.slow_phase_gap_count, 2_848);
        assert!(!page.coverage_complete);
        assert_eq!(page.replay_resolution, "ineligible_path_coverage_gaps");
        remove_test_path_db(&db_path);
    }

    #[test]
    fn closed_path_page_excludes_samples_appended_after_close_boundary() {
        let db_path = test_path_db("closed-boundary-race");
        let position = test_position();
        let closed_at_ms = position.entry_ms + DATED_CARRY_FAST_CADENCE_MS;

        let mut entry = test_sample(&position, position.entry_ms, true, None);
        entry.spot_return_percent = Some(1.0);
        entry.future_return_percent = Some(-1.0);
        let mut close = test_sample(&position, closed_at_ms, true, None);
        close.spot_return_percent = Some(2.0);
        close.future_return_percent = Some(-2.0);
        let mut raced_post_close = test_sample(
            &position,
            closed_at_ms + DATED_CARRY_FAST_CADENCE_MS,
            true,
            None,
        );
        raced_post_close.spot_return_percent = Some(99.0);
        raced_post_close.future_return_percent = Some(-99.0);
        append_dated_carry_path_sample(&db_path, &entry).unwrap();
        append_dated_carry_path_sample(&db_path, &close).unwrap();
        append_dated_carry_path_sample(&db_path, &raced_post_close).unwrap();

        let connection = rusqlite::Connection::open(&db_path).unwrap();
        ensure_dated_carry_schema(&connection).unwrap();
        connection
            .execute(
                "INSERT INTO dated_carry_positions(
                    future_symbol,spot_symbol,expiry_ms,entry_ms,quantity,
                    spot_entry_price,future_entry_price,entry_fees,status,closed_at_ms
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                rusqlite::params![
                    position.future_symbol,
                    position.spot_symbol,
                    position.expiry_ms as i64,
                    position.entry_ms as i64,
                    position.quantity,
                    position.spot_entry_price,
                    position.future_entry_price,
                    position.entry_fees,
                    "closed",
                    closed_at_ms as i64
                ],
            )
            .unwrap();
        drop(connection);

        let page = read_dated_carry_path_page(
            &db_path,
            &position.future_symbol,
            position.entry_ms,
            None,
            10,
            closed_at_ms + DATED_CARRY_FAST_CADENCE_MS,
        )
        .unwrap();
        assert_eq!(page.observation_end_ms, closed_at_ms);
        assert_eq!(page.total_sample_count, 2);
        assert_eq!(page.complete_sample_count, 2);
        assert_eq!(page.samples.len(), 2);
        assert_eq!(page.spot_mfe_percent, Some(2.0));
        assert_eq!(page.spot_mae_percent, Some(1.0));
        assert_eq!(page.future_mfe_percent, Some(-1.0));
        assert_eq!(page.future_mae_percent, Some(-2.0));
        assert!(page.coverage_complete);
        remove_test_path_db(&db_path);
    }

    #[test]
    fn restart_gap_is_durable_and_keeps_lifetime_ineligible() {
        let db_path = test_path_db("restart");
        let position = test_position();
        let mut first = test_sample(&position, position.entry_ms, true, None);
        first.recorder_epoch = "previous-process-epoch".into();
        append_dated_carry_path_sample(&db_path, &first).unwrap();
        let restart_gap = carry_path_sample(
            &position,
            position.entry_ms + DATED_CARRY_FAST_CADENCE_MS,
            Some(&first),
            Some((101.0, test_source("spot", "BTC-USDT", 11_000))),
            Some((
                103.0,
                test_source("BINANCE_USDM", &position.future_symbol, 11_000),
            )),
            Some("worker_restart_boundary"),
        );
        assert!(!restart_gap.complete);
        append_dated_carry_path_sample(&db_path, &restart_gap).unwrap();
        let latest = read_latest_dated_carry_path_sample(
            &db_path,
            &position.future_symbol,
            position.entry_ms,
        )
        .unwrap()
        .unwrap();
        assert!(
            latest
                .missing_reasons
                .contains(&"worker_restart_boundary".into())
        );
        let page = read_dated_carry_path_page(
            &db_path,
            &position.future_symbol,
            position.entry_ms,
            None,
            10,
            position.entry_ms + DATED_CARRY_FAST_CADENCE_MS,
        )
        .unwrap();
        assert_eq!(page.complete_sample_count, 1);
        assert!(!page.coverage_complete);
        remove_test_path_db(&db_path);
    }

    #[test]
    fn missing_future_quote_is_persisted_as_non_replayable_pair() {
        let position = test_position();
        let sample = carry_path_sample(
            &position,
            position.entry_ms + DATED_CARRY_FAST_CADENCE_MS,
            None,
            Some((101.0, test_source("spot", "BTC-USDT", 11_000))),
            None,
            None,
        );
        assert!(!sample.complete);
        assert!(sample.future_ask.is_none());
        assert!(sample.future_source.is_none());
        assert!(
            sample
                .missing_reasons
                .contains(&"future_source_unavailable_or_invalid".into())
        );
    }

    #[test]
    fn source_checks_reject_stale_or_mismatched_spot_and_future_quotes() {
        let spot = serde_json::json!({
            "symbol":"BTC-USDT", "bid":100.0, "updated_at_ms":1_000,
            "source_system":"paper_exchange.market_data_cache",
            "source_epoch":"spot-e1", "source_cursor":4,
            "source_record_id":"spot:4",
            "symbol_freshness":{"contract_version":1,"scope":"symbol","state":"fresh","max_age_ms":5000,"timestamp_field":"updated_at_ms"}
        });
        assert!(paper_spot_source(&spot, "BTC-USDT", 2_000).is_some());
        assert!(paper_spot_source(&spot, "ETH-USDT", 2_000).is_none());
        assert!(paper_spot_source(&spot, "BTC-USDT", 7_000).is_none());

        let future = DatedFutureExecutableQuote {
            venue: "BINANCE_USDM".into(),
            contract_symbol: "BTCUSDT_261225".into(),
            expiry_ms: 2_000_000,
            connection_epoch: "future-e1".into(),
            source_event_time_ms: 1_000,
            update_id: 9,
            record_id: "future-e1:9".into(),
            bid_price: "99".into(),
            bid_quantity: "1".into(),
            ask_price: "101".into(),
            ask_quantity: "2".into(),
        };
        assert!(future_source(&future, "BTCUSDT_261225", 2_000_000, 1_500).is_some());
        assert!(future_source(&future, "BTCUSDT_270625", 2_000_000, 1_500).is_none());
        assert!(future_source(&future, "BTCUSDT_261225", 2_000_000, 2_001).is_none());
        assert!(future_source(&future, "BTCUSDT_261225", 2_000_000, 2_000_000).is_none());
    }

    #[test]
    fn cross_leg_source_timestamps_must_be_within_one_second() {
        let source = |timestamp| DatedCarryPathSource {
            source_system: "test".into(),
            symbol: "test-symbol".into(),
            epoch: "epoch".into(),
            cursor: timestamp,
            record_id: format!("record:{timestamp}"),
            source_timestamp_ms: timestamp,
            freshness_contract_version: 1,
            freshness_max_age_ms: DATED_CARRY_MAX_CROSS_LEG_SKEW_MS,
            source_fresh: true,
        };
        assert!(dated_carry_sources_time_aligned(
            &source(1_000),
            &source(2_000)
        ));
        assert!(!dated_carry_sources_time_aligned(
            &source(1_000),
            &source(2_001)
        ));
    }

    #[test]
    fn same_epoch_leg_cursors_must_strictly_advance_between_path_samples() {
        let position = test_position();
        let mut previous = test_sample(&position, position.entry_ms, true, None);
        let mut prior_spot = test_source("PAPER", "BTC-USDT", position.entry_ms);
        prior_spot.cursor = 5;
        prior_spot.record_id = "spot-record-5".into();
        let mut prior_future =
            test_source("BINANCE_USDM", &position.future_symbol, position.entry_ms);
        prior_future.cursor = 9;
        prior_future.record_id = "future-record-9".into();
        previous.spot_source = Some(prior_spot.clone());
        previous.future_source = Some(prior_future.clone());

        let mut repeated_spot = prior_spot;
        repeated_spot.source_timestamp_ms += DATED_CARRY_FAST_CADENCE_MS;
        let mut repeated_future = prior_future;
        repeated_future.source_timestamp_ms += DATED_CARRY_FAST_CADENCE_MS;
        let repeated = carry_path_sample(
            &position,
            position.entry_ms + DATED_CARRY_FAST_CADENCE_MS,
            Some(&previous),
            Some((101.0, repeated_spot)),
            Some((103.0, repeated_future)),
            None,
        );
        assert!(!repeated.complete);
        assert!(
            repeated
                .missing_reasons
                .contains(&"spot_source_cursor_not_increasing".into())
        );
        assert!(
            repeated
                .missing_reasons
                .contains(&"future_source_cursor_not_increasing".into())
        );
    }

    #[test]
    fn entry_seed_accepts_near_aligned_pre_entry_sources_and_rejects_lookahead() {
        let position = test_position();
        let entry_ms = position.entry_ms;
        let mut future = test_source("BINANCE_USDM", &position.future_symbol, entry_ms);
        future.freshness_max_age_ms = DATED_CARRY_FUTURE_MAX_AGE_MS;
        let valid = dated_carry_entry_path_sample(
            &position,
            entry_ms,
            DatedCarryEntryPathCapture {
                captured_at_ms: entry_ms + 100,
                spot: Some((101.0, test_source("spot", "BTC-USDT", entry_ms - 500))),
                future: Some((103.0, future.clone())),
            },
        );
        assert!(valid.complete, "{:#?}", valid.missing_reasons);
        assert_eq!(valid.sampled_at_ms, position.entry_ms);
        assert!(
            valid
                .missing_reasons
                .iter()
                .all(|reason| reason != "path_started_without_entry_source_quote")
        );

        future.source_timestamp_ms = entry_ms + 1;
        let lookahead = dated_carry_entry_path_sample(
            &position,
            entry_ms,
            DatedCarryEntryPathCapture {
                captured_at_ms: entry_ms + 1,
                spot: Some((101.0, test_source("spot", "BTC-USDT", entry_ms - 500))),
                future: Some((103.0, future)),
            },
        );
        assert!(!lookahead.complete);
        assert!(
            lookahead
                .missing_reasons
                .contains(&"entry_future_source_after_entry".into())
        );
        assert_eq!(lookahead.source_capture_completed_at_ms, Some(entry_ms + 1));
    }

    #[test]
    fn close_boundary_sample_is_source_bounded_and_missing_quotes_fail_closed() {
        let position = test_position();
        let close_ms = position.entry_ms + DATED_CARRY_FAST_CADENCE_MS;
        let previous = test_sample(&position, position.entry_ms, true, None);
        let mut future = test_source("BINANCE_USDM", &position.future_symbol, close_ms);
        future.freshness_max_age_ms = DATED_CARRY_FUTURE_MAX_AGE_MS;
        let valid_close = dated_carry_close_path_sample(
            &position,
            close_ms,
            Some(&previous),
            DatedCarryEntryPathCapture {
                captured_at_ms: close_ms + 100,
                spot: Some((101.0, test_source("spot", "BTC-USDT", close_ms - 500))),
                future: Some((103.0, future.clone())),
            },
        );
        assert!(valid_close.complete, "{:#?}", valid_close.missing_reasons);
        assert_eq!(valid_close.sampled_at_ms, close_ms);
        assert_eq!(
            valid_close.source_capture_completed_at_ms,
            Some(close_ms + 100)
        );
        let db_path = test_path_db("close-lifecycle");
        append_dated_carry_path_sample(&db_path, &previous).unwrap();
        append_dated_carry_path_sample(&db_path, &valid_close).unwrap();
        let page = read_dated_carry_path_page(
            &db_path,
            &position.future_symbol,
            position.entry_ms,
            None,
            10,
            close_ms,
        )
        .unwrap();
        assert_eq!(page.total_sample_count, 2);
        assert_eq!(page.complete_sample_count, 2);
        assert!(page.coverage_complete);
        remove_test_path_db(&db_path);

        future.source_timestamp_ms = close_ms + 1;
        let late_close = dated_carry_close_path_sample(
            &position,
            close_ms,
            Some(&previous),
            DatedCarryEntryPathCapture {
                captured_at_ms: close_ms + 100,
                spot: Some((101.0, test_source("spot", "BTC-USDT", close_ms - 500))),
                future: Some((103.0, future)),
            },
        );
        assert!(!late_close.complete);
        assert!(
            late_close
                .missing_reasons
                .contains(&"close_future_source_after_close".into())
        );

        let missing_close = dated_carry_close_path_sample(
            &position,
            close_ms,
            Some(&previous),
            DatedCarryEntryPathCapture {
                captured_at_ms: close_ms + 100,
                spot: Some((101.0, test_source("spot", "BTC-USDT", close_ms - 500))),
                future: None,
            },
        );
        assert!(!missing_close.complete);
        assert!(
            missing_close
                .missing_reasons
                .contains(&"close_boundary_future_source_unavailable".into())
        );
    }

    #[test]
    fn bounded_path_page_preserves_two_leg_identity_and_separate_excursions() {
        let temp_path = std::env::temp_dir().join(format!(
            "dated-carry-path-test-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        let position = DatedCarryPosition {
            spot_symbol: "BTCUSDT".into(),
            future_symbol: "BTCUSDT_261225".into(),
            expiry_ms: 1_797_580_800_000,
            entry_ms: 10_000,
            quantity: 2.0,
            spot_entry_price: 100.0,
            future_entry_price: 102.0,
            entry_fees: 0.0,
            status: "open".into(),
            spot_exit_twap: None,
            settlement_price: None,
            net_pnl_usdt: None,
            settlement_source: None,
            spot_mark_bid: None,
            future_mark_ask: None,
            spot_leg_pnl_usdt: None,
            future_leg_pnl_usdt: None,
            estimated_exit_fees_usdt: None,
            estimated_exit_slippage_usdt: None,
            marked_net_pnl_usdt: None,
            mark_checked_at_ms: None,
            closed_at_ms: None,
        };
        for (sampled_at_ms, spot_bid, future_ask, complete) in
            [(10_000, 100.0, 102.0, false), (11_000, 101.0, 103.0, true)]
        {
            let sample = DatedCarryPathSample {
                future_symbol: position.future_symbol.clone(),
                spot_symbol: position.spot_symbol.clone(),
                expiry_ms: position.expiry_ms,
                entry_ms: position.entry_ms,
                sampled_at_ms,
                source_capture_completed_at_ms: None,
                recorder_epoch: dated_carry_path_recorder_epoch().to_owned(),
                cadence_ms: DATED_CARRY_FAST_CADENCE_MS,
                spot_bid: Some(spot_bid),
                future_ask: Some(future_ask),
                spot_source: Some(DatedCarryPathSource {
                    source_system: "paper_exchange.market_data_cache".into(),
                    symbol: "BTC-USDT".into(),
                    epoch: "spot-epoch".into(),
                    cursor: sampled_at_ms,
                    record_id: format!("spot:{sampled_at_ms}"),
                    source_timestamp_ms: sampled_at_ms,
                    freshness_contract_version: 1,
                    freshness_max_age_ms: 5_000,
                    source_fresh: true,
                }),
                future_source: Some(DatedCarryPathSource {
                    source_system: "BINANCE_USDM".into(),
                    symbol: "BTCUSDT_261225".into(),
                    epoch: "future-epoch".into(),
                    cursor: sampled_at_ms,
                    record_id: format!("future:{sampled_at_ms}"),
                    source_timestamp_ms: sampled_at_ms,
                    freshness_contract_version: 1,
                    freshness_max_age_ms: DATED_CARRY_FUTURE_MAX_AGE_MS,
                    source_fresh: true,
                }),
                spot_return_percent: Some((spot_bid / position.spot_entry_price - 1.0) * 100.0),
                future_return_percent: Some(
                    (position.future_entry_price / future_ask - 1.0) * 100.0,
                ),
                complete,
                missing_reasons: if complete {
                    vec![]
                } else {
                    vec!["entry_gap".into()]
                },
            };
            append_dated_carry_path_sample(&temp_path, &sample).unwrap();
        }
        let first =
            read_dated_carry_path_page(&temp_path, "BTCUSDT_261225", 10_000, None, 1, 11_000)
                .unwrap();
        assert_eq!(first.samples.len(), 1);
        assert_eq!(first.samples[0].sample.spot_symbol, "BTCUSDT");
        assert_eq!(
            first.samples[0].sample.spot_source.as_ref().unwrap().symbol,
            "BTC-USDT"
        );
        assert_eq!(
            first.samples[0]
                .sample
                .future_source
                .as_ref()
                .unwrap()
                .symbol,
            "BTCUSDT_261225"
        );
        assert_eq!(first.next_cursor, Some(first.samples[0].cursor));
        assert_eq!(first.total_sample_count, 2);
        assert_eq!(first.complete_sample_count, 1);
        assert!(!first.coverage_complete);
        assert_eq!(first.observation_end_ms, 11_000);
        assert_eq!(first.fast_phase_expected_samples, 2);
        assert_eq!(first.fast_phase_observed_samples, 2);
        assert_eq!(first.fast_phase_gap_count, 0);
        assert_eq!(first.fast_phase_incomplete_samples, 1);
        assert_eq!(first.slow_phase_expected_samples, 0);
        assert_eq!(first.replay_resolution, "ineligible_path_coverage_gaps");
        assert!(first.spot_mfe_percent.unwrap() > 0.0);
        assert!(first.future_mae_percent.unwrap() < 0.0);

        let second = read_dated_carry_path_page(
            &temp_path,
            "BTCUSDT_261225",
            10_000,
            first.next_cursor,
            1,
            11_000,
        )
        .unwrap();
        assert_eq!(second.samples.len(), 1);
        assert_eq!(second.samples[0].sample.sampled_at_ms, 11_000);
        let _ = std::fs::remove_file(&temp_path);
        let _ = std::fs::remove_file(temp_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(temp_path.with_extension("sqlite-shm"));
    }
}
