use crate::{
    binance_dated_futures::subscribe_dated_future_depth,
    dated_future_book::{DatedFutureBook, DatedFutureExecutableQuote},
};
use rsocket_rust::prelude::Payload;
use serde::Serialize;
use std::{collections::HashMap, sync::Mutex};

const MAX_DATED_CONTRACTS: usize = 16;
const DATED_BOOK_CAPACITY: usize = 128;
const DATED_QUOTE_MAX_AGE_MS: u64 = 2_000;
static DATED_BOOKS: OnceLock<Arc<DatedBookRegistry>> = OnceLock::new();

#[derive(Clone)]
struct DatedBookRegistry(Arc<Mutex<HashMap<String, Entry>>>);
struct Entry {
    expiry_ms: u64,
    tx: broadcast::Sender<Bytes>,
    refs: usize,
    cancel: watch::Sender<bool>,
}
struct DatedBookSubscription {
    symbol: String,
    expiry_ms: u64,
    rx: broadcast::Receiver<Bytes>,
    registry: DatedBookRegistry,
}

impl Drop for DatedBookSubscription {
    fn drop(&mut self) {
        let mut entries = self.registry.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.get_mut(&self.symbol) else {
            return;
        };
        if entry.refs > 1 {
            entry.refs -= 1;
            return;
        }
        let cancel = entry.cancel.clone();
        entries.remove(&self.symbol);
        let _ = cancel.send(true);
    }
}
impl DatedBookSubscription {
    async fn recv(&mut self) -> std::result::Result<Bytes, broadcast::error::RecvError> {
        self.rx.recv().await
    }
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum DatedBookEvent<'a> {
    Quote {
        quote: &'a DatedFutureExecutableQuote,
    },
    Unknown {
        contract_symbol: &'a str,
        expiry_ms: u64,
        reason: &'a str,
        connection_epoch: Option<&'a str>,
        source_event_time_ms: Option<u64>,
        update_cursor: Option<u64>,
        record_id: Option<&'a str>,
    },
}

fn encode_quote(quote: &DatedFutureExecutableQuote) -> Bytes {
    Bytes::from(
        serde_json::to_vec(&DatedBookEvent::Quote { quote })
            .expect("serializing quote cannot fail"),
    )
}
fn encode_unknown(
    symbol: &str,
    expiry_ms: u64,
    reason: &str,
    epoch: Option<&str>,
    source_time_ms: Option<u64>,
    cursor: Option<u64>,
    record_id: Option<&str>,
) -> Bytes {
    Bytes::from(
        serde_json::to_vec(&DatedBookEvent::Unknown {
            contract_symbol: symbol,
            expiry_ms,
            reason,
            connection_epoch: epoch,
            source_event_time_ms: source_time_ms,
            update_cursor: cursor,
            record_id,
        })
        .expect("serializing invalidation cannot fail"),
    )
}

fn exact_contract_expiry(symbol: &str, expiry_ms: u64) -> bool {
    let Some((base, suffix)) = symbol.split_once('_') else {
        return false;
    };
    if base.is_empty()
        || !base
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        || suffix.len() != 6
        || !suffix.bytes().all(|b| b.is_ascii_digit())
        || expiry_ms == 0
    {
        return false;
    }
    let days = (expiry_ms / 86_400_000) as i64;
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    suffix == format!("{:02}{:02}{:02}", year.rem_euclid(100), month, day)
}

fn requested_dated_contract(payload: &Payload) -> Option<(&str, u64)> {
    let data = payload.data()?;
    let request = std::str::from_utf8(data.as_ref())
        .ok()?
        .strip_prefix("dated-book:")?;
    let (symbol, expiry) = request.split_once(':')?;
    if expiry.contains(':') || !expiry.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let expiry = expiry.parse::<u64>().ok()?;
    exact_contract_expiry(symbol, expiry).then_some((symbol, expiry))
}

impl DatedBookRegistry {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(HashMap::new())))
    }
    fn subscribe(&self, symbol: &str, expiry_ms: u64) -> Result<DatedBookSubscription> {
        self.subscribe_with(symbol, expiry_ms, |tx, cancel| {
            tokio::spawn(run_dated_contract(symbol.to_owned(), expiry_ms, tx, cancel));
        })
    }
    fn subscribe_with(
        &self,
        symbol: &str,
        expiry_ms: u64,
        start: impl FnOnce(broadcast::Sender<Bytes>, watch::Receiver<bool>),
    ) -> Result<DatedBookSubscription> {
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let rx = if let Some(entry) = entries.get_mut(symbol) {
            if entry.expiry_ms != expiry_ms {
                return Err(anyhow::anyhow!("contract expiry identity changed"));
            }
            entry.refs += 1;
            entry.tx.subscribe()
        } else {
            if entries.len() >= MAX_DATED_CONTRACTS {
                return Err(anyhow::anyhow!("dated-contract subscription limit reached"));
            }
            let (tx, _) = broadcast::channel(DATED_BOOK_CAPACITY);
            let rx = tx.subscribe();
            let (cancel, cancel_rx) = watch::channel(false);
            entries.insert(
                symbol.to_owned(),
                Entry {
                    expiry_ms,
                    tx: tx.clone(),
                    refs: 1,
                    cancel,
                },
            );
            start(tx, cancel_rx);
            rx
        };
        Ok(DatedBookSubscription {
            symbol: symbol.to_owned(),
            expiry_ms,
            rx,
            registry: self.clone(),
        })
    }
}

async fn run_dated_contract(
    symbol: String,
    expiry_ms: u64,
    tx: broadcast::Sender<Bytes>,
    mut cancel: watch::Receiver<bool>,
) {
    let mut book = DatedFutureBook::new(symbol.clone(), expiry_ms).expect("request was validated");
    loop {
        let stream = tokio::select! { _ = cancel.changed() => return, result = subscribe_dated_future_depth(&symbol) => match result { Ok(stream) => stream, Err(_error) => { let _ = tx.send(encode_unknown(&symbol, expiry_ms, "connect_failed", None, None, None, None)); tokio::select! { _ = cancel.changed() => return, _ = tokio::time::sleep(Duration::from_secs(1)) => continue } } } };
        tokio::pin!(stream);
        let mut freshness = tokio::time::interval(Duration::from_millis(250));
        freshness.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = cancel.changed() => return,
                _ = freshness.tick() => {
                    if let Some(previous) = book.latest_quote().cloned() {
                        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
                        if !previous.is_fresh_at(now_ms, DATED_QUOTE_MAX_AGE_MS) {
                            let _ = tx.send(encode_unknown(&symbol, expiry_ms, "quote_stale_or_expired", Some(&previous.connection_epoch), Some(previous.source_event_time_ms), Some(previous.update_id), Some(&previous.record_id)));
                            break;
                        }
                    }
                }
                item = stream.next() => match item {
                    Some(Ok(event)) => { let previous = book.latest_quote().cloned(); match book.apply(&event) { Ok(quote) => { let _ = tx.send(encode_quote(&quote)); }, Err(_) => { let _ = tx.send(encode_unknown(&symbol, expiry_ms, "invalid_or_gap", previous.as_ref().map(|q| q.connection_epoch.as_str()), previous.as_ref().map(|q| q.source_event_time_ms), previous.as_ref().map(|q| q.update_id), previous.as_ref().map(|q| q.record_id.as_str()))); break; } } },
                    Some(Err(_)) | None => { let previous = book.latest_quote().cloned(); let _ = tx.send(encode_unknown(&symbol, expiry_ms, "stream_epoch_ended", previous.as_ref().map(|q| q.connection_epoch.as_str()), previous.as_ref().map(|q| q.source_event_time_ms), previous.as_ref().map(|q| q.update_id), previous.as_ref().map(|q| q.record_id.as_str()))); break; }
                }
            }
        }
        book = DatedFutureBook::new(symbol.clone(), expiry_ms).expect("request was validated");
        tokio::select! { _ = cancel.changed() => return, _ = tokio::time::sleep(Duration::from_secs(1)) => {} }
    }
}

fn dated_book_request_stream(
    symbol: &str,
    expiry_ms: u64,
) -> Result<Pin<Box<dyn Stream<Item = Result<Payload>> + Send + 'static>>> {
    let registry = DATED_BOOKS
        .get_or_init(|| Arc::new(DatedBookRegistry::new()))
        .clone();
    let subscription = registry.subscribe(symbol, expiry_ms)?;
    Ok(Box::pin(futures_util::stream::unfold(
        subscription,
        |mut sub| async move {
            loop {
                match sub.recv().await {
                    Ok(bytes) => return Some((Ok(Payload::new(Some(bytes), None)), sub)),
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let unknown = encode_unknown(
                            &sub.symbol,
                            sub.expiry_ms,
                            "subscriber_lagged",
                            None,
                            None,
                            None,
                            None,
                        );
                        return Some((Ok(Payload::new(Some(unknown), None)), sub));
                    }
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        },
    )))
}

#[cfg(test)]
mod dated_book_route_tests {
    use super::*;
    #[test]
    fn request_requires_exact_contract_and_matching_expiry_day() {
        assert!(exact_contract_expiry("BTCUSDT_261225", 1_798_156_800_000));
        assert!(!exact_contract_expiry("BTCUSDT_261225", 1_798_243_200_000));
        assert!(!exact_contract_expiry("BTCUSDT", 1_798_156_800_000));
        let good = Payload::builder()
            .set_data(b"dated-book:BTCUSDT_261225:1798156800000".to_vec())
            .build();
        let spot = Payload::builder()
            .set_data(b"book:BTC-USDT".to_vec())
            .build();
        assert!(requested_dated_contract(&good).is_some());
        assert!(requested_dated_contract(&spot).is_none());
    }
    #[test]
    fn invalidation_wire_shape_retains_identity_and_explicit_unknown() {
        let value: serde_json::Value = serde_json::from_slice(&encode_unknown(
            "BTCUSDT_261225",
            1_798_156_800_000,
            "gap",
            Some("epoch-a"),
            Some(1234),
            Some(19),
            Some("rec-19"),
        ))
        .unwrap();
        assert_eq!(value["status"], "unknown");
        assert_eq!(value["contract_symbol"], "BTCUSDT_261225");
        assert_eq!(value["connection_epoch"], "epoch-a");
        assert_eq!(value["update_cursor"], 19);
    }

    #[test]
    fn quote_wire_shape_keeps_exact_contract_and_source_cursor() {
        let quote = DatedFutureExecutableQuote {
            venue: "BINANCE_USDM".into(),
            contract_symbol: "BTCUSDT_261225".into(),
            expiry_ms: 1_798_156_800_000,
            connection_epoch: "epoch-a".into(),
            source_event_time_ms: 1_798_000_000_123,
            update_id: 987,
            record_id: "BINANCE_USDM:BTCUSDT_261225:epoch-a:987".into(),
            bid_price: "90000.1".into(),
            bid_quantity: "2.5".into(),
            ask_price: "90000.2".into(),
            ask_quantity: "1.5".into(),
        };
        let value: serde_json::Value = serde_json::from_slice(&encode_quote(&quote)).unwrap();
        assert_eq!(value["status"], "quote");
        assert_eq!(value["quote"]["contract_symbol"], quote.contract_symbol);
        assert_eq!(value["quote"]["expiry_ms"], quote.expiry_ms);
        assert_eq!(
            value["quote"]["source_event_time_ms"],
            quote.source_event_time_ms
        );
        assert_eq!(value["quote"]["update_id"], quote.update_id);
        assert_eq!(value["quote"]["record_id"], quote.record_id);
    }
    #[tokio::test]
    async fn same_contract_shares_feed_and_last_drop_releases_it() {
        let registry = DatedBookRegistry::new();
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = starts.clone();
        let first = registry
            .subscribe_with("BTCUSDT_261225", 1_798_156_800_000, move |_, _| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
            .unwrap();
        let second = registry
            .subscribe_with("BTCUSDT_261225", 1_798_156_800_000, |_, _| {
                panic!("shared feed restarted")
            })
            .unwrap();
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            registry
                .subscribe_with("BTCUSDT_261225", 1_798_243_200_000, |_, _| {})
                .is_err()
        );
        drop(first);
        assert_eq!(
            registry
                .0
                .lock()
                .unwrap()
                .get("BTCUSDT_261225")
                .unwrap()
                .refs,
            1
        );
        drop(second);
        assert!(registry.0.lock().unwrap().is_empty());
    }

    #[test]
    fn distinct_subscription_count_is_bounded() {
        let registry = DatedBookRegistry::new();
        let mut subscriptions = Vec::new();
        for index in 0..MAX_DATED_CONTRACTS {
            let symbol = format!("BTC{index}_261225");
            subscriptions.push(registry
                .subscribe_with(&symbol, 1_798_156_800_000, |_, _| {})
                .unwrap());
        }
        assert_eq!(registry.0.lock().unwrap().len(), MAX_DATED_CONTRACTS);
        assert!(
            registry
                .subscribe_with("ETHUSDT_261225", 1_798_156_800_000, |_, _| {})
                .is_err()
        );
    }
}
