fn is_raw_symbol_price(bytes: &[u8]) -> bool {
    bytes.len() >= 56
        && u16::from_le_bytes(bytes[0..2].try_into().unwrap_or_default()) == 48
        && u16::from_le_bytes(bytes[2..4].try_into().unwrap_or_default()) == 1
        && u16::from_le_bytes(bytes[4..6].try_into().unwrap_or_default()) == 1
        && matches!(
            u16::from_le_bytes(bytes[6..8].try_into().unwrap_or_default()),
            9 | 10
        )
}

const STRATEGY_STREAM_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

fn strategy_stream_heartbeat(timestamp_ms: u64) -> strategy::StrategyInsightUpdate {
    strategy::StrategyInsightUpdate {
        contract_version: strategy::STRATEGY_INSIGHT_UPDATE_VERSION,
        event_id: format!("strategy-stream-heartbeat:v1:{timestamp_ms}"),
        event_time_ms: timestamp_ms,
        signal: None,
        market: None,
        taker_fee_rate: None,
        daily_snapshot: None,
        dated_carry_scan: None,
        dated_carry_candidate: None,
        dated_carry_settlement: None,
    }
}

async fn publish_strategy_stream_heartbeats(events: broadcast::Sender<Bytes>, compressed: bool) {
    let mut ticker = tokio::time::interval(STRATEGY_STREAM_HEARTBEAT_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        if events.receiver_count() == 0 {
            continue;
        }
        let update = strategy_stream_heartbeat(crate::now_ms());
        let Ok(encoded) = serde_json::to_vec(&update) else {
            continue;
        };
        let payload = if compressed {
            crate::compress_live_strategy_update(&encoded)
        } else {
            Ok(encoded)
        };
        match payload {
            Ok(payload) => {
                let _ = events.send(Bytes::from(payload));
            }
            Err(error) => crate::service_log!(
                "WARN",
                "Could not encode Strategy stream heartbeat: {error}"
            ),
        }
    }
}

#[cfg(test)]
mod strategy_stream_heartbeat_tests {
    use super::{publish_strategy_stream_heartbeats, strategy_stream_heartbeat};
    use bytes::Bytes;
    use tokio::sync::broadcast;

    #[test]
    fn heartbeat_is_a_fresh_protocol_update_without_market_or_decision_evidence() {
        let heartbeat = strategy_stream_heartbeat(1_700_000_000_000);

        assert_eq!(
            heartbeat.contract_version,
            strategy::STRATEGY_INSIGHT_UPDATE_VERSION
        );
        assert_eq!(
            heartbeat.event_id,
            "strategy-stream-heartbeat:v1:1700000000000"
        );
        assert_eq!(heartbeat.event_time_ms, 1_700_000_000_000);
        assert!(heartbeat.signal.is_none());
        assert!(heartbeat.market.is_none());
        assert!(heartbeat.daily_snapshot.is_none());
        assert!(heartbeat.dated_carry_scan.is_none());
        assert!(heartbeat.dated_carry_candidate.is_none());
        assert!(heartbeat.dated_carry_settlement.is_none());
    }

    #[tokio::test]
    async fn publisher_emits_fresh_heartbeat_on_subscribed_stream() {
        let (events, mut receiver) = broadcast::channel::<Bytes>(2);
        let publisher = tokio::spawn(publish_strategy_stream_heartbeats(events, false));
        let payload = tokio::time::timeout(std::time::Duration::from_secs(1), receiver.recv())
            .await
            .expect("publisher should emit immediately on its first tick")
            .unwrap();
        publisher.abort();

        let heartbeat: strategy::StrategyInsightUpdate =
            serde_json::from_slice(payload.as_ref()).unwrap();
        assert!(
            heartbeat
                .event_id
                .starts_with("strategy-stream-heartbeat:v1:")
        );
        assert!(heartbeat.event_time_ms > 0);
        assert!(heartbeat.signal.is_none());
        assert!(heartbeat.market.is_none());
        assert!(heartbeat.daily_snapshot.is_none());
        assert!(heartbeat.dated_carry_scan.is_none());
        assert!(heartbeat.dated_carry_candidate.is_none());
        assert!(heartbeat.dated_carry_settlement.is_none());
    }
}

fn decode_signal_event(bytes: &[u8]) -> Option<SignalEventRequest> {
    let symbol_bytes = bytes.get(8..40)?;
    let symbol = std::str::from_utf8(symbol_bytes)
        .ok()?
        .trim_end_matches([' ', '\0'])
        .to_owned();
    let template = u16::from_le_bytes(bytes.get(2..4)?.try_into().ok()?);
    let event = match template {
        1 if is_raw_symbol_price(bytes) => SignalFeedEvent::Price {
            timestamp: u64::from_le_bytes(bytes.get(48..56)?.try_into().ok()?),
            price: f64::from_le_bytes(bytes.get(40..48)?.try_into().ok()?),
        },
        2 if bytes.len() >= 272 => {
            let bid_levels = std::array::from_fn(|index| {
                (
                    f64::from_le_bytes(
                        bytes[48 + index * 16..56 + index * 16]
                            .try_into()
                            .unwrap_or_default(),
                    ),
                    f64::from_le_bytes(
                        bytes[56 + index * 16..64 + index * 16]
                            .try_into()
                            .unwrap_or_default(),
                    ),
                )
            });
            let ask_levels = std::array::from_fn(|index| {
                (
                    f64::from_le_bytes(
                        bytes[160 + index * 16..168 + index * 16]
                            .try_into()
                            .unwrap_or_default(),
                    ),
                    f64::from_le_bytes(
                        bytes[168 + index * 16..176 + index * 16]
                            .try_into()
                            .unwrap_or_default(),
                    ),
                )
            });
            SignalFeedEvent::Book {
                timestamp: u64::from_le_bytes(bytes.get(40..48)?.try_into().ok()?),
                best_bid: bid_levels[0].0,
                best_ask: ask_levels[0].0,
                bid_sizes: bid_levels.map(|(_, size)| size),
                ask_sizes: ask_levels.map(|(_, size)| size),
                bid_levels,
                ask_levels,
            }
        }
        3 if bytes.len() >= 97 => {
            let trade_id = std::str::from_utf8(bytes.get(40..72)?)
                .ok()?
                .trim_end_matches([' ', '\0'])
                .to_owned();
            SignalFeedEvent::Trade {
                timestamp: u64::from_le_bytes(bytes.get(72..80)?.try_into().ok()?),
                price: f64::from_le_bytes(bytes.get(80..88)?.try_into().ok()?),
                size: f64::from_le_bytes(bytes.get(88..96)?.try_into().ok()?),
                is_buy: bytes[96] == 1,
                source_record: decode_trade_source_record(bytes, &symbol),
                trade_id: Some(trade_id),
            }
        }
        _ => return None,
    };
    Some(SignalEventRequest {
        symbol,
        raw_payload: Some(Bytes::copy_from_slice(bytes)),
        queued_at: None,
        event,
    })
}

fn decode_trade_source_record(
    bytes: &[u8],
    symbol: &str,
) -> Option<insights::signals::SourceRecordIdentity> {
    const OKX_PUBLIC_TRADES_PRODUCER_ID: u8 = 1;
    const VERSION: u16 = 10;
    const BLOCK_LENGTH: u16 = 114;
    if u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?) < VERSION
        || u16::from_le_bytes(bytes.get(0..2)?.try_into().ok()?) < BLOCK_LENGTH
        || u16::from_le_bytes(bytes.get(4..6)?.try_into().ok()?) != 1
        || bytes.len() < 122
        || bytes[97] != OKX_PUBLIC_TRADES_PRODUCER_ID
    {
        return None;
    }
    let epoch_high = u64::from_le_bytes(bytes.get(98..106)?.try_into().ok()?);
    let epoch_low = u64::from_le_bytes(bytes.get(106..114)?.try_into().ok()?);
    let record_sequence = u64::from_le_bytes(bytes.get(114..122)?.try_into().ok()?);
    if record_sequence == 0 || (epoch_high, epoch_low) == (0, 0) {
        return None;
    }
    let source_epoch = format!("{epoch_high:016x}{epoch_low:016x}");
    let identity = insights::signals::SourceRecordIdentity::new(
            format!("okx:trades:{symbol}"),
            source_epoch,
            format!("feed-record-{record_sequence:020}"),

        );
    (identity.is_valid()
        && identity.producer_namespace.as_ref() == format!("okx:trades:{symbol}")
        && valid_process_source_epoch(&identity.source_epoch)
        && identity.record_id.as_ref() == format!("feed-record-{record_sequence:020}"))
    .then_some(identity)
}

fn valid_process_source_epoch(epoch: &str) -> bool {
    epoch.len() == 32
        && epoch
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn decode_ticker_batch(bytes: &[u8]) -> Vec<SignalEventRequest> {
    bytes
        .chunks_exact(56)
        .filter_map(decode_signal_event)
        .filter(|request| matches!(request.event, SignalFeedEvent::Price { .. }))
        .collect()
}

const SIGNAL_EVENT_SHARD_COUNT: usize = 16;
const SIGNAL_EVENT_SHARD_CAPACITY: usize = 1_024;

async fn run_signal_event_workers(
    runtime: Arc<SignalRuntime>,
    mut receiver: tokio::sync::mpsc::Receiver<SignalEventRequest>,
) {
    use std::hash::{Hash, Hasher};

    let mut senders: Vec<tokio::sync::mpsc::Sender<SignalEventRequest>> =
        Vec::with_capacity(SIGNAL_EVENT_SHARD_COUNT);
    for _ in 0..SIGNAL_EVENT_SHARD_COUNT {
        let (sender, mut shard) = tokio::sync::mpsc::channel(SIGNAL_EVENT_SHARD_CAPACITY);
        senders.push(sender);
        let worker_runtime = Arc::clone(&runtime);
        tokio::spawn(async move {
            while let Some(request) = shard.recv().await {
                if let Some(queued_at) = request.queued_at {
                    crate::latency::record_event_queue_wait(queued_at.elapsed());
                }
                if !matches!(&request.event, SignalFeedEvent::Price { .. }) {
                    if let Some(raw) = request.raw_payload.as_ref() {
                        let _ = worker_runtime.enriched_market_events.send(raw.clone());
                    }
                }
                if let Err((status, error)) = ingest_signal_event(
                    axum::extract::State(Arc::clone(&worker_runtime)),
                    Json(request),
                )
                .await
                {
                    crate::service_log!("WARN", "Signal event rejected with {status}: {error}");
                }
            }
        });
    }
    if let Ok(mut tracked) = runtime.signal_event_shards.write() {
        *tracked = senders.clone();
    }

    while let Some(request) = receiver.recv().await {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        request.symbol.hash(&mut hasher);
        let shard = hasher.finish() as usize % senders.len();
        if senders[shard].send(request).await.is_err() {
            crate::service_log!("ERROR", "Signal event shard {shard} stopped");
        }
    }
}

async fn run_research_record_writer(
    store: SignalStore,
    mut receiver: tokio::sync::mpsc::Receiver<Vec<StoredSignalRecord>>,
) {
    while let Some(mut records) = receiver.recv().await {
        for _ in 1..128 {
            match receiver.try_recv() {
                Ok(mut batch) => records.append(&mut batch),
                Err(_) => break,
            }
        }
        if let Err(error) = store.append_records(records).await {
            crate::service_log!("ERROR", "Could not persist signal research batch: {error}");
        }
    }
}

async fn run_feed_signal_consumer(event_sender: tokio::sync::mpsc::Sender<SignalEventRequest>) {
    let mut retry_delay = Duration::from_secs(1);
    loop {
        let connection_started = Instant::now();
        match feed_client::signal_events().await {
            Ok(mut events) => {
                crate::latency::set_signal_feed_connected(true);
                crate::service_log!(
                    "INFO",
                    "Connected to FeedHandlers RSocket signal-event stream"
                );
                let mut heartbeat = tokio::time::interval(Duration::from_secs(60));
                heartbeat.tick().await;
                let mut trade_events = 0_u64;
                let mut book_events = 0_u64;
                let mut invalid_events = 0_u64;
                let mut last_event_at: Option<Instant> = None;
                loop {
                    tokio::select! {
                        _ = heartbeat.tick() => {
                            let idle_seconds = last_event_at
                                .map(|last_event| last_event.elapsed().as_secs())
                                .map(|seconds| seconds.to_string())
                                .unwrap_or_else(|| "never".to_owned());
                            crate::service_log!(
                                "INFO",
                                "FeedHandlers signal-event stream heartbeat: trade={trade_events} book={book_events} invalid={invalid_events} last_event_idle_seconds={idle_seconds}"
                            );
                            trade_events = 0;
                            book_events = 0;
                            invalid_events = 0;
                        }
                        event = events.next() => {
                            match event {
                                Some(Ok(bytes)) => match decode_signal_event(&bytes) {
                                    Some(mut request) => {
                                        match &request.event {
                                            SignalFeedEvent::Price { .. } => {
                                                continue;
                                            }
                                            SignalFeedEvent::Trade { .. } => {
                                                last_event_at = Some(Instant::now());
                                                crate::latency::record_signal_feed_event("trade");
                                                trade_events += 1;
                                            }
                                            SignalFeedEvent::Book { .. } => {
                                                last_event_at = Some(Instant::now());
                                                crate::latency::record_signal_feed_event("book");
                                                book_events += 1;
                                            }
                                        }
                                        request.queued_at = Some(Instant::now());
                                        if event_sender.send(request).await.is_err() {
                                            crate::service_log!("ERROR", "Signal event processing queue stopped");
                                            break;
                                        }
                                    }
                                    None => {
                                        invalid_events += 1;
                                        crate::service_log!("WARN", "Invalid FeedHandlers binary signal event");
                                    }
                                },
                                Some(Err(error)) => {
                                    invalid_events += 1;
                                    crate::service_log!("WARN", "Invalid FeedHandlers signal event: {error:#}");
                                }
                                None => break,
                            }
                        }
                    }
                }
                crate::latency::set_signal_feed_connected(false);
                if connection_started.elapsed() >= Duration::from_secs(60) {
                    retry_delay = Duration::from_secs(1);
                }
                crate::service_log!(
                    "WARN",
                    "FeedHandlers RSocket signal-event stream disconnected; reconnecting in {}s",
                    retry_delay.as_secs()
                );
            }
            Err(error) => {
                crate::latency::set_signal_feed_connected(false);
                crate::service_log!(
                    "WARN",
                    "Could not connect to FeedHandlers signal-event stream: {error:#}; retrying in {}s",
                    retry_delay.as_secs()
                );
            }
        }
        tokio::time::sleep(retry_delay).await;
        retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
    }
}

async fn run_feed_ticker_consumer(event_sender: tokio::sync::mpsc::Sender<SignalEventRequest>) {
    let mut retry_delay = Duration::from_secs(1);
    // The signal engine samples prices at 1s cadence. Keep only the newest
    // pending ticker per symbol so raw bursts cannot backlog the shared queue.
    const PRICE_FLUSH_INTERVAL: Duration = Duration::from_millis(250);
    loop {
        match feed_client::ticker_events().await {
            Ok(mut events) => {
                crate::service_log!(
                    "INFO",
                    "Connected to FeedHandlers raw ticker RSocket stream"
                );
                let mut pending = std::collections::BTreeMap::<String, SignalEventRequest>::new();
                let is_at_least_as_new =
                    |current: &SignalEventRequest, incoming: &SignalEventRequest| match (
                        &current.event,
                        &incoming.event,
                    ) {
                        (
                            SignalFeedEvent::Price { timestamp: old, .. },
                            SignalFeedEvent::Price { timestamp: new, .. },
                        ) => new >= old,
                        _ => true,
                    };
                let mut flush = tokio::time::interval(PRICE_FLUSH_INTERVAL);
                flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                flush.tick().await;
                loop {
                    tokio::select! {
                        event = events.next() => {
                            let Some(event) = event else { break };
                            match event {
                                Ok(bytes) => {
                                    for request in decode_ticker_batch(&bytes) {
                                        crate::latency::record_signal_feed_event("price");
                                        let replace = pending.get(&request.symbol)
                                            .is_none_or(|current| is_at_least_as_new(current, &request));
                                        if replace {
                                            pending.insert(request.symbol.clone(), request);
                                        }
                                    }
                                }
                                Err(error) => crate::service_log!("WARN", "Invalid FeedHandlers raw ticker batch: {error:#}"),
                            }
                        }
                        _ = flush.tick() => {
                            for (symbol, mut request) in std::mem::take(&mut pending) {
                                request.queued_at = Some(Instant::now());
                                match event_sender.try_send(request) {
                                    Ok(()) => {}
                                    Err(tokio::sync::mpsc::error::TrySendError::Full(mut request)) => {
                                        // Keep reading feed updates while the shared ingress is full.
                                        request.queued_at = None;
                                        let replace = pending.get(&symbol)
                                            .is_none_or(|current| is_at_least_as_new(current, &request));
                                        if replace { pending.insert(symbol, request); }
                                    }
                                    Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                                        crate::service_log!("ERROR", "Signal event processing queue stopped");
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
                crate::service_log!(
                    "WARN",
                    "FeedHandlers raw ticker RSocket stream disconnected; reconnecting in {}s",
                    retry_delay.as_secs()
                );
            }
            Err(error) => crate::service_log!(
                "WARN",
                "Could not connect to FeedHandlers raw ticker stream: {error:#}; retrying in {}s",
                retry_delay.as_secs()
            ),
        }
        tokio::time::sleep(retry_delay).await;
        retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
    }
}

#[cfg(test)]
mod signal_feed_worker_tests {
    use super::*;

    fn base_event(template: u16, length: usize) -> Vec<u8> {
        let mut bytes = vec![0_u8; length];
        bytes[2..4].copy_from_slice(&template.to_le_bytes());
        bytes[8..16].copy_from_slice(b"BTC-USDT");
        bytes
    }

    #[test]
    fn decoder_reads_price_and_trade_contract_fields_and_rejects_truncated_events() {
        let mut price = base_event(1, 56);
        price[0..2].copy_from_slice(&48_u16.to_le_bytes());
        price[4..6].copy_from_slice(&1_u16.to_le_bytes());
        price[6..8].copy_from_slice(&9_u16.to_le_bytes());
        price[40..48].copy_from_slice(&100.5_f64.to_le_bytes());
        price[48..56].copy_from_slice(&123_u64.to_le_bytes());
        let decoded = decode_signal_event(&price).unwrap();
        assert_eq!(decoded.symbol, "BTC-USDT");
        assert!(matches!(
            decoded.event,
            SignalFeedEvent::Price {
                timestamp: 123,
                price: 100.5
            }
        ));

        let mut trade = base_event(3, 97);
        trade[40..48].copy_from_slice(b"trade-42");
        trade[72..80].copy_from_slice(&456_u64.to_le_bytes());
        trade[80..88].copy_from_slice(&101.0_f64.to_le_bytes());
        trade[88..96].copy_from_slice(&2.0_f64.to_le_bytes());
        trade[96] = 1;
        assert!(
            matches!(decode_signal_event(&trade).unwrap().event, SignalFeedEvent::Trade { timestamp: 456, price: 101.0, size: 2.0, is_buy: true, trade_id: Some(id), source_record: None } if id == "trade-42")
        );

        let epoch_high = 0x0123_4567_89ab_cdef_u64;
        let epoch_low = 0xfedc_ba98_7654_3210_u64;
        let expected_epoch = format!("{epoch_high:016x}{epoch_low:016x}");
        let mut sourced_trade = vec![b' '; 122];
        sourced_trade[..97].copy_from_slice(&trade);
        sourced_trade[0..2].copy_from_slice(&114_u16.to_le_bytes());
        sourced_trade[4..6].copy_from_slice(&1_u16.to_le_bytes());
        sourced_trade[6..8].copy_from_slice(&10_u16.to_le_bytes());
        sourced_trade[97] = 1; // OKX_PUBLIC_TRADES_PRODUCER_ID
        sourced_trade[98..106].copy_from_slice(&epoch_high.to_le_bytes());
        sourced_trade[106..114].copy_from_slice(&epoch_low.to_le_bytes());
        sourced_trade[114..122].copy_from_slice(&7_u64.to_le_bytes());
        assert!(matches!(
            decode_signal_event(&sourced_trade).unwrap().event,
            SignalFeedEvent::Trade {
                source_record: Some(identity),
                ..
            } if identity.producer_namespace.as_ref() == "okx:trades:BTC-USDT"
                && identity.source_epoch.as_ref() == expected_epoch
                && identity.record_id.as_ref() == "feed-record-00000000000000000007"
        ));

        let decoded = decode_signal_event(&sourced_trade).unwrap();
        let SignalFeedEvent::Trade {
            timestamp,
            price: trade_price,
            size,
            is_buy,
            trade_id,
            source_record: Some(source_record),
        } = decoded.event
        else {
            panic!("versioned feed trade must retain producer lineage");
        };
        let mut engine = insights::signals::SignalEngine::default();
        engine.restore_structure_identity_checkpoint("BTC-USDT", None);
        engine.on_trade_with_source_record(
            timestamp,
            trade_price,
            size,
            is_buy,
            trade_id.as_deref(),
            Some(&source_record),
        );
        let bars = engine.live_bars();
        assert_eq!(bars.len(), 1);
        assert!(bars[0].source_lineage_complete);
        assert_eq!(bars[0].source_records, vec![source_record]);

        let mut malformed_trade = sourced_trade.clone();
        malformed_trade[98..114].fill(0);
        assert!(matches!(
            decode_signal_event(&malformed_trade).unwrap().event,
            SignalFeedEvent::Trade {
                source_record: None,
                ..
            }
        ));

        assert!(decode_signal_event(&price[..55]).is_none());
        assert!(decode_signal_event(&base_event(99, 100)).is_none());
        assert!(decode_signal_event(&[0; 20]).is_none());
    }

    #[test]
    fn ticker_batch_decoder_reads_multiple_raw_prices_and_ignores_other_templates() {
        let mut first = base_event(1, 56);
        first[0..2].copy_from_slice(&48_u16.to_le_bytes());
        first[4..6].copy_from_slice(&1_u16.to_le_bytes());
        first[6..8].copy_from_slice(&9_u16.to_le_bytes());
        first[40..48].copy_from_slice(&100.0_f64.to_le_bytes());
        first[48..56].copy_from_slice(&1_u64.to_le_bytes());
        let mut second = base_event(1, 56);
        second[0..2].copy_from_slice(&48_u16.to_le_bytes());
        second[4..6].copy_from_slice(&1_u16.to_le_bytes());
        second[6..8].copy_from_slice(&9_u16.to_le_bytes());
        second[8..16].copy_from_slice(b"ETH-USDT");
        second[40..48].copy_from_slice(&200.0_f64.to_le_bytes());
        second[48..56].copy_from_slice(&2_u64.to_le_bytes());
        let trade = base_event(3, 56);
        let mut batch = first;
        batch.extend_from_slice(&second);
        batch.extend_from_slice(&trade);

        let decoded = decode_ticker_batch(&batch);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].symbol, "BTC-USDT");
        assert_eq!(decoded[1].symbol, "ETH-USDT");
        assert!(matches!(
            decoded[0].event,
            SignalFeedEvent::Price {
                timestamp: 1,
                price: 100.0
            }
        ));
        assert!(matches!(
            decoded[1].event,
            SignalFeedEvent::Price {
                timestamp: 2,
                price: 200.0
            }
        ));
    }
}
