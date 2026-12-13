const MAX_MARKET_MARKS: usize = 256;
const MARKET_MARK_EVIDENCE_RETENTION_MS: u64 = 30 * 60 * 1_000;
// Keep aligned with Paper Exchange's durable executable-mark sampler returned
// by /internal/market-mark-evidence (one second).
const MARKET_MARK_EVIDENCE_SAMPLE_INTERVAL_MS: u64 = 1_000;
const MARKET_MARK_EVIDENCE_FRESHNESS_MS: u64 = 5_000;
const MAX_MARK_EVIDENCE_QUERY_BYTES: usize = 2_048;

fn market_mark_has_complete_source_identity(symbol: &str, mark: &MarketMark) -> bool {
    let (Some(source_epoch), Some(source_cursor), Some(source_record_id)) = (
        mark.source_epoch.as_deref(),
        mark.source_cursor,
        mark.source_record_id.as_deref(),
    ) else {
        return false;
    };
    if mark.symbol.as_deref() != Some(symbol)
        || mark.source_system.as_deref() != Some("paper_exchange.market_data_cache")
        || source_epoch.is_empty()
        || source_epoch.len() > 256
        || !source_epoch
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
        || source_cursor == 0
        || source_cursor > i64::MAX as u64
        || source_record_id != format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}")
    {
        return false;
    }
    let expected_record_id = format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}");
    if source_record_id != expected_record_id.as_str() {
        return false;
    }
    market_mark_evidence_query_path(symbol, mark).is_some()
}

fn market_mark_evidence_query_path(symbol: &str, mark: &MarketMark) -> Option<String> {
    if symbol.len() > 32
        || !symbol.is_ascii()
        || !symbol.split_once('-').is_some_and(|(base, quote)| {
            !base.is_empty()
                && !quote.is_empty()
                && base.bytes().all(|byte| byte.is_ascii_alphanumeric())
                && quote.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    {
        return None;
    }
    let path = format!(
        "/internal/market-mark-evidence?symbol={symbol}&source_epoch={}&source_cursor={}&source_record_id={}",
        mark.source_epoch.as_deref()?,
        mark.source_cursor?,
        mark.source_record_id.as_deref()?,
    );
    (path.len() <= MAX_MARK_EVIDENCE_QUERY_BYTES).then_some(path)
}

fn same_market_mark_source_identity(left: &MarketMark, right: &MarketMark) -> bool {
    left.symbol == right.symbol
        && left.source_system == right.source_system
        && left.source_epoch == right.source_epoch
        && left.source_cursor == right.source_cursor
        && left.source_record_id == right.source_record_id
}

fn same_market_mark_quote(left: &MarketMark, right: &MarketMark) -> bool {
    left.updated_at_ms == right.updated_at_ms && left.bid == right.bid && left.ask == right.ask
}

fn same_market_mark_observation(left: &MarketMark, right: &MarketMark) -> bool {
    same_market_mark_source_identity(left, right) && same_market_mark_quote(left, right)
}

fn reuse_market_mark_source_verification(previous: &MarketMark, mark: &mut MarketMark) {
    if same_market_mark_source_identity(previous, mark) {
        mark.source_evidence_checked = previous.source_evidence_checked;
        mark.source_evidence_verified =
            previous.source_evidence_verified && same_market_mark_quote(previous, mark);
    }
}

fn market_mark_source_evidence_matches(
    symbol: &str,
    mark: &MarketMark,
    page: &MarketMarkEvidencePage,
) -> bool {
    if page.contract_version != 1
        || page.retention_ms != MARKET_MARK_EVIDENCE_RETENTION_MS
        || page.sample_interval_ms != MARKET_MARK_EVIDENCE_SAMPLE_INTERVAL_MS
        || page.freshness_max_age_ms != MARKET_MARK_EVIDENCE_FRESHNESS_MS
    {
        return false;
    }
    let [evidence] = page.evidence.as_slice() else {
        return false;
    };
    let (Some(source_epoch), Some(source_cursor), Some(source_record_id), Some(bid), Some(ask)) = (
        mark.source_epoch.as_deref(),
        mark.source_cursor,
        mark.source_record_id.as_deref(),
        mark.bid,
        mark.ask,
    ) else {
        return false;
    };
    evidence.symbol == symbol
        && evidence.source_epoch == source_epoch
        && evidence.source_cursor == source_cursor
        && evidence.source_record_id == source_record_id
        && evidence.quote_timestamp_ms == mark.updated_at_ms
        && evidence.bid == bid
        && evidence.ask == ask
        && evidence.bid.is_finite()
        && evidence.bid > 0.0
        && evidence.ask.is_finite()
        && evidence.ask >= evidence.bid
}

async fn verify_market_mark_source_evidence(
    endpoint: &str,
    symbol: &str,
    mark: &MarketMark,
) -> bool {
    let Some(path) = market_mark_evidence_query_path(symbol, mark) else {
        return false;
    };
    let Ok(value) = paper_exchange_client::paper_exchange_get_at(endpoint, &path).await else {
        return false;
    };
    let Ok(page) = serde_json::from_value::<MarketMarkEvidencePage>(value) else {
        return false;
    };
    market_mark_source_evidence_matches(symbol, mark, &page)
}

async fn refresh_market_mark_from_paper_exchange(
    store: &Arc<PositionStore>,
    symbol: &str,
) -> anyhow::Result<()> {
    let symbol = symbol.to_ascii_uppercase();
    let endpoint = store.paper_exchange_endpoint();
    let path = format!("/internal/market-mark?symbol={symbol}");
    let value = paper_exchange_client::paper_exchange_get_at(&endpoint, &path).await?;
    let mut mark = serde_json::from_value::<MarketMark>(value)?;
    let now_ms = store.now_ms()?;
    anyhow::ensure!(
        mark.updated_at_ms > 0
            && mark.updated_at_ms <= now_ms
            && now_ms.saturating_sub(mark.updated_at_ms) <= MARKET_MARK_EVIDENCE_FRESHNESS_MS,
        "Paper Exchange executable mark is stale or future-dated"
    );
    let previous = store.market_mark(&symbol);
    if let Some(previous) = previous.as_ref() {
        reuse_market_mark_source_verification(previous, &mut mark);
    }
    if !mark.source_evidence_checked && market_mark_has_complete_source_identity(&symbol, &mark) {
        mark.source_evidence_checked = true;
        mark.source_evidence_verified =
            verify_market_mark_source_evidence(&endpoint, &symbol, &mark).await;
    }
    let is_new = previous
        .as_ref()
        .is_none_or(|previous| !same_market_mark_observation(previous, &mark));
    store
        .market_marks
        .write()
        .expect("market mark map poisoned")
        .insert(symbol.clone(), mark);
    if is_new {
        store.match_resting(&symbol, &endpoint).await?;
    }
    Ok(())
}

fn ingest_execution_market_mark(
    store: &Arc<PositionStore>,
    symbol: &str,
    bytes: &[u8],
) -> anyhow::Result<bool> {
    let mut mark: MarketMark = serde_json::from_slice(bytes)?;
    let symbol = symbol.to_ascii_uppercase();
    anyhow::ensure!(
        mark.symbol.as_deref() == Some(symbol.as_str()),
        "stream symbol mismatch"
    );
    anyhow::ensure!(
        mark.updated_at_ms > 0,
        "stream mark has no source timestamp"
    );
    anyhow::ensure!(
        mark.bid
            .is_some_and(|price| price.is_finite() && price > 0.0)
            && mark
                .ask
                .is_some_and(|price| price.is_finite() && price >= mark.bid.unwrap()),
        "stream mark has invalid executable bid/ask"
    );
    let now = store.now_ms()?;
    anyhow::ensure!(
        mark.updated_at_ms <= now
            && now.saturating_sub(mark.updated_at_ms) <= MARKET_MARK_EVIDENCE_FRESHNESS_MS,
        "stream mark is stale"
    );
    mark.source_evidence_checked = false;
    mark.source_evidence_verified = false;
    let has_source_identity = execution_mark_has_source_identity(&mark, &symbol);
    let mut source_backed_marks = store
        .source_backed_execution_market_marks
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if has_source_identity
        && source_backed_marks
            .get(&symbol)
            .is_some_and(|previous| !source_backed_mark_advances(previous, &mark))
    {
        return Ok(false);
    }
    let mut marks = store
        .execution_market_marks
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(previous) = marks.get(&symbol) {
        if previous.updated_at_ms > mark.updated_at_ms
            || (previous.updated_at_ms == mark.updated_at_ms
                && (previous.source_record_id.is_some() || mark.source_record_id.is_none()))
        {
            return Ok(false);
        }
    }
    marks.insert(symbol.clone(), mark.clone());
    drop(marks);
    if has_source_identity {
        source_backed_marks.insert(symbol, mark);
    }
    drop(source_backed_marks);
    let _ = store.state_updates.send(());
    Ok(true)
}

fn source_backed_mark_advances(previous: &MarketMark, candidate: &MarketMark) -> bool {
    if previous.source_epoch == candidate.source_epoch {
        candidate.updated_at_ms >= previous.updated_at_ms
            && candidate.source_cursor > previous.source_cursor
    } else {
        candidate.updated_at_ms > previous.updated_at_ms
    }
}

fn execution_mark_has_source_identity(mark: &MarketMark, symbol: &str) -> bool {
    let (Some(epoch), Some(cursor), Some(record_id)) = (
        mark.source_epoch.as_deref(),
        mark.source_cursor,
        mark.source_record_id.as_deref(),
    ) else {
        return false;
    };
    !epoch.trim().is_empty()
        && cursor > 0
        && mark.source_system.as_deref() == Some("paper_exchange.market_data_cache")
        && record_id == format!("paper-book:v1:{epoch}:{symbol}:{cursor}")
}

#[cfg(all(test, feature = "test-support"))]
mod executable_mark_stream_tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    fn store(now_ms: u64) -> Arc<PositionStore> {
        let (state_updates, _) = broadcast::channel(8);
        Arc::new(PositionStore {
            path: PathBuf::from(":memory:"),
            ledger: Arc::new(Mutex::new(Ledger::default())),
            persistence_notify: Arc::new(Notify::new()),
            persistence_write_lock: Arc::new(Mutex::new(())),
            pending_client_order_commits: StdMutex::new(HashSet::new()),
            state_updates,
            persistence_timings_ms: Arc::new(StdMutex::new(BTreeMap::new())),
            trade_index: StdMutex::new(LedgerTradeIndex::default()),
            realized_pnl_cache: StdMutex::new(None),
            market_marks: StdRwLock::new(HashMap::new()),
            execution_market_marks: StdRwLock::new(HashMap::new()),
            source_backed_execution_market_marks: StdRwLock::new(HashMap::new()),
            market_mark_pollers: StdMutex::new(HashSet::new()),
            vwap_runs: Mutex::new(HashMap::new()),
            test_clock: Some(Arc::new(AtomicU64::new(now_ms))),
            test_paper_exchange_endpoint: None,
        })
    }

    fn stream_mark(timestamp_ms: u64, cursor: u64, bid: f64, ask: f64) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "symbol":"BTC-USDT",
            "bid":bid,
            "ask":ask,
            "mid":(bid+ask)/2.0,
            "worst_ask":ask,
            "updated_at_ms":timestamp_ms,
            "source_system":"paper_exchange.market_data_cache",
            "source_epoch":"epoch-1",
            "source_cursor":cursor,
            "source_record_id":format!("paper-book:v1:epoch-1:BTC-USDT:{cursor}")
        }))
        .unwrap()
    }

    #[test]
    fn source_cleared_live_update_does_not_erase_crossing_for_adjusted_barrier() {
        let now_ms = 1_000_000;
        let store = store(now_ms + 2);
        let crossing = stream_mark(now_ms, 10, 100.5, 100.52);
        assert!(ingest_execution_market_mark(&store, "BTC-USDT", &crossing).unwrap());

        let barrier: BarrierOrder = serde_json::from_value(serde_json::json!({
            "id":"barrier-1", "symbol":"BTC-USDT", "side":"sell", "quantity":1.0,
            "remaining_quantity":1.0, "filled_quantity":0.0, "trigger_price":100.67,
            "trigger_direction":"below", "created_at":now_ms, "status":"armed",
            "trigger_adjustments":[{
                "request_id":"adjustment-1", "barrier_id":"barrier-1", "symbol":"BTC-USDT",
                "side":"sell", "quantity":1.0, "parent_order_id":"auto-stop-BTC-USDT",
                "lifecycle_trade_id":"trade-1", "profile_id":"profile-1", "profile_version":1,
                "policy_source":"learned_strategy_profile", "reason":"trailing-stop",
                "target_net_return_percent":0.4, "expected_trigger_price":98.8,
                "new_trigger_price":100.67, "observed_source_epoch":"epoch-1",
                "observed_source_cursor":9,
                "observed_source_record_id":"paper-book:v1:epoch-1:BTC-USDT:9",
                "observed_source_timestamp_ms":now_ms - 1
            }]
        }))
        .unwrap();

        let mut live_update: serde_json::Value =
            serde_json::from_slice(&stream_mark(now_ms + 1, 11, 100.5, 100.52)).unwrap();
        for key in ["source_epoch", "source_cursor", "source_record_id"] {
            live_update.as_object_mut().unwrap().remove(key);
        }
        assert!(
            ingest_execution_market_mark(
                &store,
                "BTC-USDT",
                &serde_json::to_vec(&live_update).unwrap()
            )
            .unwrap()
        );

        let latest_live = store.execution_market_mark("BTC-USDT").unwrap();
        assert_eq!(latest_live.bid, Some(100.5));
        assert_eq!(latest_live.source_cursor, None);
        let selected_for_barrier = if barrier_requires_source_backed_mark(&barrier) {
            store.source_backed_execution_market_mark("BTC-USDT")
        } else {
            Some(latest_live.clone())
        }
        .expect("the persisted crossing remains available to the source-bound barrier");
        assert_eq!(selected_for_barrier.source_cursor, Some(10));
        let active_trigger = supported_trigger_price(&barrier, &selected_for_barrier);
        assert_eq!(active_trigger, 100.67);
        assert!(selected_for_barrier.bid.unwrap() <= active_trigger);
        assert!(barrier_price_reached(
            &barrier,
            active_trigger,
            &latest_live
        ));

        let mut recovered_quote: serde_json::Value =
            serde_json::from_slice(&stream_mark(now_ms + 2, 12, 100.8, 100.82)).unwrap();
        for key in ["source_epoch", "source_cursor", "source_record_id"] {
            recovered_quote.as_object_mut().unwrap().remove(key);
        }
        assert!(
            ingest_execution_market_mark(
                &store,
                "BTC-USDT",
                &serde_json::to_vec(&recovered_quote).unwrap()
            )
            .unwrap()
        );
        let recovered_live = store.execution_market_mark("BTC-USDT").unwrap();
        assert!(!barrier_price_reached(
            &barrier,
            active_trigger,
            &recovered_live
        ));

        store
            .test_clock
            .as_ref()
            .unwrap()
            .store(now_ms + 3, std::sync::atomic::Ordering::Relaxed);
        assert!(
            !ingest_execution_market_mark(
                &store,
                "BTC-USDT",
                &stream_mark(now_ms + 3, 9, 100.5, 100.52)
            )
            .unwrap()
        );
        assert_eq!(
            store
                .source_backed_execution_market_mark("BTC-USDT")
                .unwrap()
                .source_cursor,
            Some(10),
            "a later timestamp cannot regress the source cursor within one epoch"
        );
    }

    #[test]
    fn fresh_stream_marks_wake_exit_evaluation_and_reject_stale_duplicate_or_out_of_order() {
        let now_ms = 1_000_000;
        let store = store(now_ms);
        let mut updates = store.state_updates.subscribe();

        assert!(
            ingest_execution_market_mark(&store, "BTC-USDT", &stream_mark(now_ms, 1, 99.0, 100.0))
                .unwrap()
        );
        updates.try_recv().unwrap();
        let first = store.execution_market_mark("BTC-USDT").unwrap();
        assert_eq!(first.bid, Some(99.0));
        assert_eq!(first.ask, Some(100.0));
        assert_eq!(first.source_epoch.as_deref(), Some("epoch-1"));
        assert_eq!(first.source_cursor, Some(1));
        assert_eq!(
            first.source_record_id.as_deref(),
            Some("paper-book:v1:epoch-1:BTC-USDT:1")
        );

        store
            .test_clock
            .as_ref()
            .unwrap()
            .store(now_ms + 1, std::sync::atomic::Ordering::Relaxed);
        assert!(
            ingest_execution_market_mark(
                &store,
                "BTC-USDT",
                &stream_mark(now_ms + 1, 2, 98.0, 99.0)
            )
            .unwrap()
        );
        updates.try_recv().unwrap();
        assert!(
            !ingest_execution_market_mark(
                &store,
                "BTC-USDT",
                &stream_mark(now_ms + 1, 2, 98.0, 99.0)
            )
            .unwrap()
        );
        assert!(
            !ingest_execution_market_mark(&store, "BTC-USDT", &stream_mark(now_ms, 3, 97.0, 98.0))
                .unwrap()
        );
        assert!(
            ingest_execution_market_mark(
                &store,
                "BTC-USDT",
                &stream_mark(now_ms + 2, 3, 97.0, 98.0)
            )
            .is_err()
        );
        assert!(matches!(
            updates.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        assert!(
            ingest_execution_market_mark(
                &store,
                "BTC-USDT",
                &stream_mark(
                    now_ms - MARKET_MARK_EVIDENCE_FRESHNESS_MS - 1,
                    4,
                    96.0,
                    97.0
                )
            )
            .is_err()
        );
        let retained = store.execution_market_mark("BTC-USDT").unwrap();
        assert_eq!(retained.source_cursor, Some(2));
        assert_eq!(retained.bid, Some(98.0));
        assert!(matches!(
            updates.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }
}

impl PositionStore {
    fn ensure_market_mark_polling(self: &Arc<Self>, symbol: &str) {
        let _ = self.start_market_mark_polling(symbol);
    }

    fn start_market_mark_polling(
        self: &Arc<Self>,
        symbol: &str,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let symbol = symbol.to_ascii_uppercase();
        let should_start = {
            let mut market_mark_pollers = self
                .market_mark_pollers
                .lock()
                .expect("market mark poller lock poisoned");
            if market_mark_pollers.contains(&symbol) {
                false
            } else if market_mark_pollers.len() >= MAX_MARKET_MARKS {
                crate::service_log!(
                    "WARN",
                    "Market mark cache is full; not subscribing to {symbol}"
                );
                false
            } else {
                market_mark_pollers.insert(symbol.clone())
            }
        };
        if !should_start {
            return None;
        }
        let store = Arc::clone(self);
        let paper_exchange_endpoint = self.paper_exchange_endpoint();
        Some(tokio::spawn(async move {
            // Establish a source-verified snapshot before waiting on the
            // streaming subscription. This avoids a startup hole when the
            // RSocket stream connects before its first durable PEx mark.
            if let Err(error) = refresh_market_mark_from_paper_exchange(&store, &symbol).await {
                crate::service_log!(
                    "WARN",
                    "Unable to load initial verified market mark for {symbol}: {error:#}"
                );
            }
            let mut market_mark_stream =
                paper_exchange_client::paper_exchange_market_mark_stream_at(
                    &paper_exchange_endpoint,
                    &symbol,
                )
                .await
                .ok();
            let mut refresh_timer = tokio::time::interval(Duration::from_secs(1));
            refresh_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume interval's immediate first tick; the explicit initial
            // snapshot above already performed that refresh.
            refresh_timer.tick().await;
            loop {
                tokio::select! {
                    _ = refresh_timer.tick() => {
                        if let Err(error) = refresh_market_mark_from_paper_exchange(&store, &symbol).await {
                            crate::service_log!("WARN", "Unable to refresh verified market mark for {symbol}: {error:#}");
                        }
                    }
                    item = async {
                        match market_mark_stream.as_mut() {
                            Some(stream) => stream.next().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        match item {
                            Some(Ok(bytes)) => {
                                if let Err(error) = ingest_execution_market_mark(&store, &symbol, &bytes) {
                                    crate::service_log!("WARN", "Rejected streamed executable mark for {symbol}: {error:#}");
                                }
                            }
                            Some(Err(error)) => {
                                crate::service_log!("WARN", "Paper Exchange mark stream failed for {symbol}: {error:#}");
                                market_mark_stream = None;
                            }
                            None => market_mark_stream = None,
                        }
                    }
                }
                if market_mark_stream.is_none() {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    market_mark_stream =
                        paper_exchange_client::paper_exchange_market_mark_stream_at(
                            &paper_exchange_endpoint,
                            &symbol,
                        )
                        .await
                        .ok();
                }
            }
        }))
    }

    #[cfg(feature = "test-support")]
    async fn start_test_market_mark_poller(
        self: &Arc<Self>,
        symbol: &str,
    ) -> anyhow::Result<tokio::task::JoinHandle<()>> {
        let worker = self.start_market_mark_polling(symbol).ok_or_else(|| {
            anyhow::anyhow!("market mark poller already exists or capacity is full")
        })?;
        // The deterministic source still needs a persisted four-second PEx
        // sample and a PM verification round-trip before this helper can
        // return. Leave startup margin for that two-service path.
        let readiness = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if self.market_mark(symbol).is_some_and(|mark| {
                    mark.updated_at_ms > 0
                        && mark.source_evidence_checked
                        && mark.source_evidence_verified
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        if readiness.is_err() {
            worker.abort();
            let current = self.market_mark(symbol).map(|mark| {
                serde_json::json!({
                    "updated_at_ms":mark.updated_at_ms,
                    "source_epoch":mark.source_epoch,
                    "source_cursor":mark.source_cursor,
                    "source_record_id":mark.source_record_id,
                    "source_evidence_checked":mark.source_evidence_checked,
                    "source_evidence_verified":mark.source_evidence_verified,
                })
            });
            let endpoint = self.paper_exchange_endpoint();
            let exchange_mark = paper_exchange_client::paper_exchange_get_at(
                &endpoint,
                &format!("/internal/market-mark?symbol={symbol}"),
            )
            .await;
            let exchange_evidence = if let Ok(mark) = &exchange_mark {
                match (
                    mark["source_epoch"].as_str(),
                    mark["source_cursor"].as_u64(),
                    mark["source_record_id"].as_str(),
                ) {
                    (Some(epoch), Some(cursor), Some(record_id)) => {
                        paper_exchange_client::paper_exchange_get_at(
                            &endpoint,
                            &format!("/internal/market-mark-evidence?symbol={symbol}&source_epoch={epoch}&source_cursor={cursor}&source_record_id={record_id}"),
                        )
                        .await
                    }
                    _ => Err(anyhow::anyhow!("Paper Exchange market mark omitted source identity")),
                }
            } else {
                Err(anyhow::anyhow!(
                    "Paper Exchange market mark was unavailable"
                ))
            };
            anyhow::bail!(
                "PM market-mark poller did not ingest verified {symbol} mark; current={current:?}; Paper Exchange response={exchange_mark:?}; evidence={exchange_evidence:?}"
            );
        }
        Ok(worker)
    }
    async fn match_resting(&self, symbol: &str, endpoint: &str) -> anyhow::Result<()> {
        let now = self.now_ms()?;
        {
            let mut ledger = self.ledger.lock().await;
            let mut retained = Vec::with_capacity(ledger.orders.len());
            let mut expired = Vec::new();
            for order in std::mem::take(&mut ledger.orders) {
                if order.expires_at.is_some_and(|expires| expires <= now) {
                    expired.push(order);
                } else {
                    retained.push(order);
                }
            }
            ledger.orders = retained;
            let expired_any = !expired.is_empty();
            for order in expired {
                terminalize_resting_order(&mut ledger, order, "expired", now);
            }
            if expired_any {
                self.persist(&ledger).await?;
            }
        }
        // Post-only is checked when accepting the order. Once resting, a
        // later crossing book is a fill opportunity, not a reason to cancel.
        let orders = {
            let ledger = self.ledger.lock().await;
            ledger
                .orders
                .iter()
                .filter(|order| order.symbol == symbol)
                .cloned()
                .collect::<Vec<_>>()
        };
        if orders.is_empty() {
            return Ok(());
        }
        let mut matches = Vec::with_capacity(orders.len());
        let mut stale_reduce_only_orders = Vec::new();
        for order in orders {
            let match_quantity = if order.reduce_only {
                let ledger = self.ledger.lock().await;
                let current_quantity = indexed_position_summary(self, &ledger, Some(&order.source))
                    .positions
                    .into_iter()
                    .find(|position| position.symbol == symbol)
                    .map(|position| position.quantity)
                    .unwrap_or(0.0);
                let closes = (matches!(&order.side, TradeSide::Sell) && current_quantity > EPSILON)
                    || (matches!(&order.side, TradeSide::Buy) && current_quantity < -EPSILON);
                if !closes {
                    0.0
                } else {
                    order.remaining_quantity.min(current_quantity.abs())
                }
            } else {
                order.remaining_quantity
            };
            if match_quantity <= EPSILON {
                if order.reduce_only {
                    stale_reduce_only_orders.push(order.id);
                }
                continue;
            }
            let book_timestamp = self
                .execution_market_mark(&order.symbol)
                .map(|mark| mark.updated_at_ms)
                .unwrap_or(now);
            let attempt_order_id = format!("{}:resting:{book_timestamp}", order.id);
            let parent_order_id = order
                .parent_order_id
                .as_deref()
                .or(order.client_order_id.as_deref());
            let mut response = paper_exchange_match(
                endpoint,
                &order.symbol,
                &order.side,
                match_quantity,
                Some(order.limit_price),
                Some(&attempt_order_id),
                parent_order_id,
                "resting_limit",
                Some(order.limit_price),
            )
            .await
            .map_err(|(status, message)| {
                anyhow::anyhow!("paper exchange returned {status}: {message}")
            })?;
            response.source_reported_filled_quantity = Some(response.filled_quantity);
            for fill in &mut response.fills {
                fill.source_quantity = Some(fill.quantity);
                fill.source_price = Some(fill.price);
            }
            // This order was already resting: its maker fills execute at
            // its own limit, even if the next observed book gaps through it.
            for fill in &mut response.fills {
                fill.price = order.limit_price;
            }
            response.average_execution_price =
                (response.filled_quantity > EPSILON).then_some(order.limit_price);
            let path_sample = ObservedMarketPathSample {
                source_system: "paper_exchange.match_response".to_owned(),
                source_epoch: response.source_epoch.clone(),
                source_cursor: response.source_cursor,
                source_cursor_kind: response.source_cursor_kind.clone(),
                source_capture_complete: response.capture_complete,
                request_fingerprint: response.request_fingerprint.clone(),
                attempt_order_id: attempt_order_id.clone(),
                parent_order_id: parent_order_id.map(str::to_owned),
                recorded_at_utc_ms: response.recorded_at_utc_ms,
                book_updated_at_ms: response.book_updated_at_ms,
                best_bid: response.best_bid.filter(|price| price.is_finite()),
                best_ask: response.best_ask.filter(|price| price.is_finite()),
                reference_price: response.reference_price.filter(|price| price.is_finite()),
            };
            matches.push((order.id, match_quantity, response, path_sample));
        }
        let mut ledger = self.ledger.lock().await;
        let original_order_count = ledger.orders.len();
        let had_match_responses = !matches.is_empty();
        for order in &mut ledger.orders {
            if stale_reduce_only_orders.iter().any(|id| id == &order.id) {
                order.remaining_quantity = 0.0;
            }
        }
        let mut terminalized = Vec::new();
        let mut fills = Vec::new();
        for (id, requested_quantity, result, path_sample) in matches {
            record_execution_path_sample(&mut ledger, &id, path_sample);
            let reduce_allowance = ledger
                .orders
                .iter()
                .find(|order| order.id == id)
                .filter(|order| order.reduce_only)
                .map(|order| {
                    let current_quantity =
                        indexed_position_summary(self, &ledger, Some(&order.source))
                            .positions
                            .into_iter()
                            .find(|position| position.symbol == symbol)
                            .map(|position| position.quantity)
                            .unwrap_or(0.0);
                    let closes = (matches!(&order.side, TradeSide::Sell)
                        && current_quantity > EPSILON)
                        || (matches!(&order.side, TradeSide::Buy) && current_quantity < -EPSILON);
                    if closes { current_quantity.abs() } else { 0.0 }
                });
            if let Some(order) = ledger.orders.iter_mut().find(|order| order.id == id) {
                let mut result = result;
                if let Some(allowance) = reduce_allowance {
                    limit_match_quantity(&mut result, allowance.min(order.remaining_quantity));
                    if allowance <= EPSILON {
                        order.remaining_quantity = 0.0;
                    }
                }
                let prior_remaining = order.remaining_quantity;
                order.remaining_quantity = (prior_remaining - result.filled_quantity).max(0.0);
                order.estimated_fee =
                    order.remaining_quantity * order.limit_price * -order.maker_fee_rate;
                let fee_rate = if order.maker_fee_rate == 0.0 {
                    configured_fee_rates().maker
                } else {
                    order.maker_fee_rate
                };
                let source_evidence = paper_exchange_fill_evidence(
                    &result,
                    &symbol,
                    result.order_id.as_deref(),
                    requested_quantity,
                );
                fills.extend(result.fills.into_iter().zip(source_evidence).map(
                    |(fill, evidence)| {
                        (
                            order.id.clone(),
                            order.side.clone(),
                            fill.quantity,
                            fill.price,
                            fee_rate,
                            order.source.clone(),
                            order.parent_order_id.clone(),
                            order.client_order_id.clone(),
                            order.lifecycle.clone(),
                            order.action_arm_lineage.clone(),
                            evidence,
                        )
                    },
                ));
            }
        }
        let mut retained = Vec::with_capacity(ledger.orders.len());
        for order in std::mem::take(&mut ledger.orders) {
            if stale_reduce_only_orders.iter().any(|id| id == &order.id) {
                terminalized.push((order, "reduce_only_no_longer_applicable"));
            } else if order.remaining_quantity <= EPSILON {
                terminalized.push((order, "filled"));
            } else {
                retained.push(order);
            }
        }
        ledger.orders = retained;
        let terminalized_any = !terminalized.is_empty();
        for (order, reason) in terminalized {
            terminalize_resting_order(&mut ledger, order, reason, now);
        }
        if !fills.is_empty() {
            let timestamp = self.now_ms()?;
            let offset = ledger.trades.len();
            let action_fill_rates = USD_RATE_ORDER_SNAPSHOT
                .get()
                .and_then(|rates| rates.load_full());
            let mut canonical_lifecycle_fill = false;
            for (
                index,
                (
                    order_id,
                    side,
                    quantity,
                    execution_price,
                    fee_rate,
                    source,
                    parent_order_id,
                    client_order_id,
                    lifecycle,
                    action_arm_lineage,
                    source_evidence,
                ),
            ) in fills.into_iter().enumerate()
            {
                canonical_lifecycle_fill |= lifecycle.is_some();
                let fill_id = allocate_fill_id(&mut ledger, timestamp);
                let fee = -quantity * execution_price * fee_rate.abs();
                let fee_currency = symbol
                    .split_once('-')
                    .map(|(_, quote)| quote.to_owned())
                    .unwrap_or_default();
                let action_fill_cashflow_evidence = action_arm_lineage.as_ref().map(|lineage| {
                    ActionFillCashflowEvidenceV1::from_fill(
                        lineage,
                        &fill_id,
                        symbol,
                        &side,
                        quantity,
                        execution_price,
                        source_evidence.recorded_at_utc_ms.unwrap_or_default(),
                        source_evidence.source_epoch.as_deref(),
                        source_evidence.source_cursor,
                        source_evidence.execution_id.as_deref(),
                        source_evidence.complete == Some(true),
                        fee,
                        true,
                        &fee_currency,
                        action_fill_rates.as_deref(),
                    )
                });
                ledger.trades.push(PositionTrade {
                    id: format!("{timestamp}-{index}-{offset}"),
                    fill_id: Some(fill_id),
                    paper_exchange_schema_version: source_evidence.schema_version,
                    paper_exchange_source_epoch: source_evidence.source_epoch,
                    paper_exchange_source_cursor: source_evidence.source_cursor,
                    paper_exchange_request_fingerprint: source_evidence.request_fingerprint,
                    paper_exchange_execution_id: source_evidence.execution_id,
                    paper_exchange_recorded_at_utc_ms: source_evidence.recorded_at_utc_ms,
                    paper_exchange_source_quantity: source_evidence.source_quantity,
                    paper_exchange_source_price: source_evidence.source_price,
                    paper_exchange_source_complete: source_evidence.complete,
                    paper_exchange_fee_amount: source_evidence.fee,
                    paper_exchange_fee_currency: source_evidence.fee_currency,
                    paper_exchange_fee_schedule_id: source_evidence.fee_schedule_id,
                    paper_exchange_fee_schedule_version: source_evidence.fee_schedule_version,
                    paper_exchange_fee_order_class: source_evidence.fee_order_class,
                    paper_exchange_fee_schedule_evidence: source_evidence.fee_schedule_evidence,
                    paper_exchange_settled_execution_evidence: None,
                    symbol: symbol.to_owned(),
                    side,
                    quantity,
                    execution_price,
                    reference_price: None,
                    timestamp,
                    source,
                    parent_order_id,
                    client_order_id,
                    lifecycle,
                    action_arm_lineage,
                    action_fill_cashflow_evidence,
                    fee,
                    fee_known: true,
                    fee_currency,
                    fee_rate,
                    fee_liquidity: "maker".to_owned(),
                    resting_order_id: Some(order_id),
                    decision_timestamp: None,
                    decision_price: None,
                    decision_mid_price: None,
                    slippage: None,
                    slippage_bps: None,
                });
            }
            if canonical_lifecycle_fill {
                // Do not let a maker fill advance its order state while its
                // canonical ledger row is still only queued for persistence.
                drop(ledger);
                self.persist_durable_snapshot(None).await?;
                return Ok(());
            }
            self.persist(&ledger).await?;
        } else if ledger.orders.len() != original_order_count
            || had_match_responses
            || terminalized_any
        {
            self.persist(&ledger).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod market_mark_source_evidence_tests {
    use super::*;

    fn mark() -> MarketMark {
        MarketMark {
            symbol: Some("BTC-USD".to_owned()),
            bid: Some(99.0),
            ask: Some(100.0),
            mid: Some(99.5),
            worst_ask: Some(100.0),
            updated_at_ms: 1_700_000_000_000,
            source_system: Some("paper_exchange.market_data_cache".to_owned()),
            source_epoch: Some("paper-exchange-market-data:v1:123:456".to_owned()),
            source_cursor: Some(7),
            source_record_id: Some(
                "paper-book:v1:paper-exchange-market-data:v1:123:456:BTC-USD:7".to_owned(),
            ),
            source_evidence_checked: false,
            source_evidence_verified: false,
        }
    }

    fn evidence_page() -> MarketMarkEvidencePage {
        let mark = mark();
        MarketMarkEvidencePage {
            evidence: vec![MarketMarkEvidence {
                symbol: "BTC-USD".to_owned(),
                quote_timestamp_ms: mark.updated_at_ms,
                bid: 99.0,
                ask: 100.0,
                source_epoch: mark.source_epoch.unwrap(),
                source_cursor: 7,
                source_record_id: mark.source_record_id.unwrap(),
            }],
            contract_version: 1,
            retention_ms: MARKET_MARK_EVIDENCE_RETENTION_MS,
            sample_interval_ms: MARKET_MARK_EVIDENCE_SAMPLE_INTERVAL_MS,
            freshness_max_age_ms: MARKET_MARK_EVIDENCE_FRESHNESS_MS,
        }
    }

    #[test]
    fn source_evidence_requires_exact_identity_timestamp_and_both_book_sides() {
        let mark = mark();
        let mut page = evidence_page();
        assert_eq!(MARKET_MARK_EVIDENCE_RETENTION_MS, 30 * 60 * 1_000);
        assert_eq!(MARKET_MARK_EVIDENCE_SAMPLE_INTERVAL_MS, 1_000);
        assert_eq!(MARKET_MARK_EVIDENCE_FRESHNESS_MS, 5_000);
        assert!(market_mark_has_complete_source_identity("BTC-USD", &mark));
        assert!(market_mark_source_evidence_matches("BTC-USD", &mark, &page));

        page.sample_interval_ms = 10_000;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();

        page.sample_interval_ms = 4_000;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();

        page.freshness_max_age_ms = 10_000;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();

        page.retention_ms = 10 * 60 * 1_000;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();

        page.evidence[0].source_cursor += 1;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();
        page.evidence[0].quote_timestamp_ms += 1;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();
        page.evidence[0].bid += 1.0;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();
        page.evidence[0].ask += 1.0;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();
        page.contract_version += 1;
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
        page = evidence_page();
        page.evidence.clear();
        assert!(!market_mark_source_evidence_matches(
            "BTC-USD", &mark, &page
        ));
    }

    #[test]
    fn source_evidence_query_is_bounded_and_requires_canonical_safe_identity() {
        let mark = mark();
        assert_eq!(
            market_mark_evidence_query_path("BTC-USD", &mark).as_deref(),
            Some(
                "/internal/market-mark-evidence?symbol=BTC-USD&source_epoch=paper-exchange-market-data:v1:123:456&source_cursor=7&source_record_id=paper-book:v1:paper-exchange-market-data:v1:123:456:BTC-USD:7"
            )
        );
        let mut malformed = mark.clone();
        malformed.source_epoch = Some("epoch&source_cursor=999".to_owned());
        assert!(!market_mark_has_complete_source_identity(
            "BTC-USD", &malformed
        ));
        malformed = mark;
        malformed.source_record_id = Some("different-record".to_owned());
        assert!(!market_mark_has_complete_source_identity(
            "BTC-USD", &malformed
        ));
    }

    #[test]
    fn source_verification_is_reused_only_for_the_same_exact_sample() {
        let mut previous = mark();
        previous.source_evidence_checked = true;
        previous.source_evidence_verified = true;

        let mut same_sample = mark();
        reuse_market_mark_source_verification(&previous, &mut same_sample);
        assert!(same_sample.source_evidence_checked);
        assert!(same_sample.source_evidence_verified);

        let mut changed_quote = mark();
        changed_quote.ask = Some(101.0);
        reuse_market_mark_source_verification(&previous, &mut changed_quote);
        assert!(changed_quote.source_evidence_checked);
        assert!(!changed_quote.source_evidence_verified);

        let mut changed_identity = mark();
        changed_identity.source_cursor = Some(8);
        reuse_market_mark_source_verification(&previous, &mut changed_identity);
        assert!(!changed_identity.source_evidence_checked);
        assert!(!changed_identity.source_evidence_verified);
    }
}
