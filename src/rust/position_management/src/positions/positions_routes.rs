static POSITION_STORE_FOR_QUEUE_METRICS: OnceLock<Arc<PositionStore>> = OnceLock::new();

pub async fn router() -> anyhow::Result<Router> {
    let store = Arc::new(PositionStore::load().await?);
    let _ = POSITION_STORE_FOR_QUEUE_METRICS.set(Arc::clone(&store));
    let mut symbols = store
        .ledger
        .lock()
        .await
        .orders
        .iter()
        .map(|order| order.symbol.clone())
        .collect::<std::collections::HashSet<_>>();
    symbols.extend(
        store
            .ledger
            .lock()
            .await
            .barrier_orders
            .iter()
            .filter(|order| order.status == "armed")
            .map(|order| order.symbol.clone()),
    );
    symbols.extend(
        summarize_positions(&store.ledger.lock().await.trades)
            .positions
            .into_iter()
            .filter(|position| position.quantity.abs() > EPSILON)
            .map(|position| position.symbol),
    );
    for symbol in symbols {
        store.ensure_market_mark_polling(&symbol);
    }
    let barrier_store = Arc::clone(&store);
    tokio::spawn(async move {
        barrier_order_loop(barrier_store).await;
    });
    let expiry_store = Arc::clone(&store);
    tokio::spawn(async move {
        expire_orders_loop(expiry_store).await;
    });
    spawn_feedhandlers_fx_consumer(Arc::clone(&store));
    // Keep the REST fallback cache warm so order capacity checks do not need
    // to wait on an OKX request when the USD-rate feed is temporarily stale.
    tokio::spawn(async move {
        loop {
            if let Err((status, error)) = get_usd_rates().await {
                crate::service_log!(
                    "WARN",
                    "Could not refresh USD conversion rates ({status}): {error}"
                );
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    });
    let router = position_router(Arc::clone(&store));
    let port =
        std::env::var("POSITION_MANAGEMENT_RSOCKET_PORT").unwrap_or_else(|_| "10005".to_owned());
    start_position_rsocket(
        router.clone(),
        Arc::clone(&store),
        format!("0.0.0.0:{port}"),
    );
    Ok(router)
}

fn spawn_feedhandlers_fx_consumer(store: Arc<PositionStore>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match crate::feed_client::stream("usd-rates:*".to_owned()).await {
                Ok(mut stream) => {
                    while let Some(item) = stream.next().await {
                        match item.and_then(|bytes| {
                            serde_json::from_slice::<UsdRatesResponse>(&bytes)
                                .map_err(anyhow::Error::from)
                        }) {
                            Ok(snapshot)
                                if snapshot
                                    .rates
                                    .values()
                                    .any(|rate| rate.is_finite() && *rate > 0.0) =>
                            {
                                persist_feedhandlers_fx_evidence(&snapshot, &store).await;
                                let cache =
                                    USD_RATE_STREAM_CACHE.get_or_init(|| StdRwLock::new(None));
                                if let Ok(mut current) = cache.write() {
                                    *current = Some(snapshot);
                                }
                                refresh_order_usd_rate_snapshot();
                            }
                            Ok(_) => crate::service_log!(
                                "WARN",
                                "Ignoring empty or invalid FeedHandlers USD rate snapshot"
                            ),
                            Err(error) => crate::service_log!(
                                "WARN",
                                "Ignoring invalid FeedHandlers USD rate update: {error}"
                            ),
                        }
                    }
                }
                Err(error) => crate::service_log!(
                    "ERROR",
                    "FeedHandlers USD rate stream disconnected: {error:#}"
                ),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

async fn persist_feedhandlers_fx_evidence(snapshot: &UsdRatesResponse, store: &PositionStore) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    let ledger = store.ledger.lock().await;
    let mut required_currencies = std::collections::BTreeSet::from(["USD".to_owned()]);
    for trade in &ledger.trades {
        if let Some((_, quote)) = trade.symbol.split_once('-') {
            if !quote.is_empty() {
                required_currencies.insert(quote.to_owned());
            }
        }
        if trade.fee_known && !trade.fee_currency.trim().is_empty() {
            required_currencies.insert(trade.fee_currency.clone());
        }
    }
    drop(ledger);
    for event in paper_exchange_fx_evidence_events(snapshot, now_ms, &required_currencies) {
        let currency = event
            .get("currency")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        if let Err(error) =
            paper_exchange_client::paper_exchange_post("/internal/financial/evidence", event).await
        {
            crate::service_log!(
                "WARN",
                "Could not persist independent OKX FX evidence for {currency}: {error:#}"
            );
        }
    }
}

fn position_router(store: Arc<PositionStore>) -> Router {
    position_router_with_candidate_execution_context(store, None)
}

fn position_router_with_candidate_execution_context(
    store: Arc<PositionStore>,
    candidate_execution_context: Option<Arc<VerifiedCandidateExecutionContext>>,
) -> Router {
    let router = Router::new()
        .route("/internal/persistence-timing", get(get_persistence_timing))
        .route("/positions", get(get_positions))
        .route("/positions/operational", get(get_operational_positions))
        .route("/positions/realized-pnl", get(get_realized_pnl))
        .route("/positions/fee-summary", get(get_fee_summary))
        .route("/positions/financial-snapshot", get(get_financial_snapshot))
        .route(
            "/positions/portfolio-evidence/intervals",
            get(get_portfolio_evidence_intervals).post(request_portfolio_evidence_baseline),
        )
        .route(
            "/positions/portfolio-evidence/risk-metrics",
            get(get_portfolio_risk_metrics),
        )
        .route("/positions/account", get(get_account))
        .route("/account", get(get_account))
        .route("/positions/account/topups", post(top_up_account))
        .route("/positions/account/leverage", post(set_account_leverage))
        .route(
            "/positions/dated-carry/ledger",
            post(sync_dated_carry_ledger),
        )
        .route("/account/topups", post(top_up_account))
        .route("/positions/usd-rates", get(get_usd_rates))
        .route("/positions/fee-rates", get(get_fee_rates))
        .route("/positions/trades", get(get_position_trades))
        .route(
            "/positions/closed-trade-reconciliation",
            get(get_closed_trade_reconciliation),
        )
        .route("/positions/vwap", get(get_vwap_runs).post(start_vwap))
        .route("/positions/twap", post(start_twap))
        .route("/positions/vwap/{id}", axum::routing::delete(cancel_vwap))
        .route(
            "/positions/orders",
            get(get_orders)
                .post(submit_order_with_candidate_context)
                .layer(middleware::from_fn(order_handler_timing)),
        )
        .route("/positions/orders/history", get(get_orders_history))
        .route("/positions/orders/open", get(get_full_account_open_orders))
        .route("/positions/barriers", get(get_barrier_orders))
        .route(
            "/positions/barriers/profit-target",
            post(create_profit_barrier),
        )
        .route("/positions/close-profitable", post(close_profitable))
        .route(
            "/positions/orders/{id}",
            axum::routing::delete(cancel_order),
        )
        .route(
            "/positions/orders/{id}/trigger",
            post(adjust_barrier_trigger),
        );
    #[cfg(feature = "test-support")]
    let router = router.route(
        "/__test/position-management/source-backed-market-mark",
        get(get_test_source_backed_market_mark),
    );
    router
        .layer(axum::Extension(candidate_execution_context))
        .with_state(store)
}

#[cfg(feature = "test-support")]
async fn get_test_source_backed_market_mark(
    State(store): State<Arc<PositionStore>>,
    Query(query): Query<MarketMarkQuery>,
) -> Json<serde_json::Value> {
    Json(
        store
            .test_source_backed_execution_market_mark(&query.symbol)
            .unwrap_or(serde_json::Value::Null),
    )
}

#[cfg(feature = "test-support")]
#[derive(Deserialize)]
struct MarketMarkQuery {
    symbol: String,
}

/// Start the real Position Management RSocket adapter against a test-owned
/// SQLite ledger and explicit loopback address. Service background workers are
/// intentionally omitted so tests have no dependency on feed/OKX runtime data.
#[cfg(feature = "test-support")]
pub async fn start_test_rsocket_service(
    path: PathBuf,
    address: String,
) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    crate::positions::paper_exchange_client::clear_paper_exchange_client_for_tests();
    let store = Arc::new(PositionStore::load_from_path_without_writer(path).await?);
    let _ = POSITION_STORE_FOR_QUEUE_METRICS.set(Arc::clone(&store));
    let router = position_router(Arc::clone(&store));
    Ok(start_position_rsocket(router, store, address))
}

/// Start the real test PM adapter with the existing durable snapshot writer.
/// This is for lifecycle tests that must verify persistence/restart semantics;
/// the ordinary test starter keeps background writers disabled.
#[cfg(feature = "test-support")]
pub async fn start_test_rsocket_service_with_writer(
    path: PathBuf,
    address: String,
) -> anyhow::Result<tokio::task::JoinHandle<()>> {
    crate::positions::paper_exchange_client::clear_paper_exchange_client_for_tests();
    let store = Arc::new(PositionStore::load_from_path(path).await?);
    let _ = POSITION_STORE_FOR_QUEUE_METRICS.set(Arc::clone(&store));
    let router = position_router(Arc::clone(&store));
    Ok(start_position_rsocket(router, store, address))
}

/// Start the durable test PM service with its real barrier worker and
/// source-validating market-mark pollers for every supplied fixture symbol.
#[cfg(feature = "test-support")]
pub async fn start_test_rsocket_service_with_writer_barrier_worker_and_market_mark_pollers(
    path: PathBuf,
    address: String,
    symbols: &[&str],
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
    Vec<tokio::task::JoinHandle<()>>,
)> {
    crate::positions::paper_exchange_client::clear_paper_exchange_client_for_tests();
    let store = Arc::new(PositionStore::load_from_path(path).await?);
    let _ = POSITION_STORE_FOR_QUEUE_METRICS.set(Arc::clone(&store));
    let mut market_mark_pollers = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        match store.start_test_market_mark_poller(symbol).await {
            Ok(worker) => market_mark_pollers.push(worker),
            Err(error) => {
                for worker in market_mark_pollers {
                    worker.abort();
                }
                return Err(error);
            }
        }
    }
    let router = position_router(Arc::clone(&store));
    let barrier_worker = tokio::spawn(barrier_order_loop(Arc::clone(&store)));
    let server = start_position_rsocket(router, store, address);
    Ok((server, barrier_worker, market_mark_pollers))
}

/// Start the real test RSocket service with only its existing barrier matcher
/// worker enabled and a caller-owned virtual clock. Other service pollers stay
/// disabled so this fixture has no unrelated feed or exchange dependencies.
#[cfg(feature = "test-support")]
pub async fn start_test_rsocket_service_with_barrier_worker(
    path: PathBuf,
    address: String,
    clock: Arc<std::sync::atomic::AtomicU64>,
) -> anyhow::Result<(tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>)> {
    crate::positions::paper_exchange_client::clear_paper_exchange_client_for_tests();
    let mut store = PositionStore::load_from_path_without_writer(path).await?;
    store.test_clock = Some(clock);
    let store = Arc::new(store);
    let _ = POSITION_STORE_FOR_QUEUE_METRICS.set(Arc::clone(&store));
    let router = position_router(Arc::clone(&store));
    let barrier_worker = tokio::spawn(barrier_order_loop(Arc::clone(&store)));
    let server = start_position_rsocket(router, store, address);
    Ok((server, barrier_worker))
}

/// Start the real PM service with its barrier matcher and the existing
/// source-validating market-mark poller for a deterministic fixture symbol.
/// The poller handle is returned so the caller can stop it with the service.
#[cfg(feature = "test-support")]
pub async fn start_test_rsocket_service_with_barrier_worker_and_market_mark_poller(
    path: PathBuf,
    address: String,
    clock: Arc<std::sync::atomic::AtomicU64>,
    symbol: &str,
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
)> {
    start_test_rsocket_service_with_candidate_execution_context(path, address, clock, symbol, None)
        .await
}

/// Test-only service starter that attaches a fixed verified execution context
/// to real order requests before the ordinary PM admission and matching path.
/// Production constructors never set this context and still fail closed.
#[cfg(feature = "test-support")]
pub async fn start_test_rsocket_service_with_barrier_worker_and_market_mark_poller_and_candidate_execution_context(
    path: PathBuf,
    address: String,
    clock: Arc<std::sync::atomic::AtomicU64>,
    symbol: &str,
    candidate_execution_context: VerifiedCandidateExecutionContext,
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
)> {
    start_test_rsocket_service_with_candidate_execution_context(
        path,
        address,
        clock,
        symbol,
        Some(candidate_execution_context),
    )
    .await
}

#[cfg(feature = "test-support")]
async fn start_test_rsocket_service_with_candidate_execution_context(
    path: PathBuf,
    address: String,
    clock: Arc<std::sync::atomic::AtomicU64>,
    symbol: &str,
    candidate_execution_context: Option<VerifiedCandidateExecutionContext>,
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
)> {
    crate::positions::paper_exchange_client::clear_paper_exchange_client_for_tests();
    let mut store = PositionStore::load_from_path_without_writer(path).await?;
    store.test_clock = Some(clock);
    let store = Arc::new(store);
    let _ = POSITION_STORE_FOR_QUEUE_METRICS.set(Arc::clone(&store));
    let market_mark_poller = store.start_test_market_mark_poller(symbol).await?;
    let router = position_router_with_candidate_execution_context(
        Arc::clone(&store),
        candidate_execution_context.map(Arc::new),
    );
    let barrier_worker = tokio::spawn(barrier_order_loop(Arc::clone(&store)));
    let server = start_position_rsocket(router, store, address);
    Ok((server, barrier_worker, market_mark_poller))
}

/// Start the isolated PM test service with its real FeedHandlers USD-rate
/// stream consumer enabled, using the same payload parser and FX persistence
/// path as production startup.
#[cfg(feature = "test-support")]
pub async fn start_test_rsocket_service_with_barrier_worker_market_mark_poller_and_fx_stream(
    path: PathBuf,
    address: String,
    clock: Arc<std::sync::atomic::AtomicU64>,
    symbol: &str,
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
)> {
    crate::positions::paper_exchange_client::clear_paper_exchange_client_for_tests();
    let mut store = PositionStore::load_from_path_without_writer(path).await?;
    store.test_clock = Some(clock);
    let store = Arc::new(store);
    let _ = POSITION_STORE_FOR_QUEUE_METRICS.set(Arc::clone(&store));
    spawn_feedhandlers_fx_consumer(Arc::clone(&store));
    let market_mark_poller = store.start_test_market_mark_poller(symbol).await?;
    let router = position_router(Arc::clone(&store));
    let barrier_worker = tokio::spawn(barrier_order_loop(Arc::clone(&store)));
    let server = start_position_rsocket(router, store, address);
    Ok((server, barrier_worker, market_mark_poller))
}

/// Start an isolated test PM service whose market-source client is bound to
/// the supplied per-arm Paper Exchange endpoint and durable ledger path.
/// Production startup continues to use its process-level endpoint setting.
#[cfg(feature = "test-support")]
pub async fn start_test_rsocket_service_with_barrier_worker_and_market_mark_poller_at(
    path: PathBuf,
    address: String,
    clock: Arc<std::sync::atomic::AtomicU64>,
    symbol: &str,
    paper_exchange_endpoint: String,
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
)> {
    let mut store = PositionStore::load_from_path_without_writer(path).await?;
    store.test_clock = Some(clock);
    store.test_paper_exchange_endpoint = Some(paper_exchange_endpoint);
    let store = Arc::new(store);
    let _ = POSITION_STORE_FOR_QUEUE_METRICS.set(Arc::clone(&store));
    spawn_feedhandlers_fx_consumer(Arc::clone(&store));
    let market_mark_poller = store.start_test_market_mark_poller(symbol).await?;
    let router = position_router(Arc::clone(&store));
    let barrier_worker = tokio::spawn(barrier_order_loop(Arc::clone(&store)));
    let server = start_position_rsocket(router, store, address);
    Ok((server, barrier_worker, market_mark_poller))
}

pub fn queue_metrics() -> Vec<serde_json::Value> {
    let Some(store) = POSITION_STORE_FOR_QUEUE_METRICS.get() else {
        return Vec::new();
    };
    vec![serde_json::json!({
        "queue": "position_management_position_ui",
        "depth": store.state_updates.len(),
        "capacity": POSITION_UI_EVENT_QUEUE_CAPACITY,
    })]
}

async fn sync_dated_carry_ledger(
    State(store): State<Arc<PositionStore>>,
    Json(positions): Json<Vec<DatedCarryLedgerPosition>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if positions.iter().any(|position| {
        !position.quantity.is_finite()
            || position.quantity <= 0.0
            || !position.spot_entry_price.is_finite()
            || position.spot_entry_price <= 0.0
            || !position.future_entry_price.is_finite()
            || position.future_entry_price <= 0.0
            || position.spot_symbol.is_empty()
            || position.future_symbol.is_empty()
    }) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid dated-carry ledger position".into(),
        ));
    }
    let mut ledger = store.ledger.lock().await;
    ledger.dated_carry_positions = positions;
    let completed_carries = ledger
        .dated_carry_positions
        .iter()
        .filter(|position| {
            position.status.starts_with("closed")
                && position.net_pnl_usdt.is_some_and(f64::is_finite)
                && position.closed_at_ms.is_some()
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut carry_fills_changed = false;
    for position in &completed_carries {
        let Some((spot_symbol, quote)) = carry_ledger_symbol(&position.spot_symbol, None) else {
            continue;
        };
        let future_symbol = if position.future_symbol.contains('-') {
            position.future_symbol.clone()
        } else {
            format!("{}-{quote}", position.future_symbol)
        };
        let Some(spot_exit) = position
            .spot_exit_twap
            .filter(|price| price.is_finite() && *price > 0.0)
        else {
            continue;
        };
        let Some(future_exit) = position
            .settlement_price
            .filter(|price| price.is_finite() && *price > 0.0)
        else {
            continue;
        };
        let spot_entry_fee = position.quantity * position.spot_entry_price * 0.001;
        let future_entry_fee = (position.entry_fees - spot_entry_fee).max(0.0);
        let spot_exit_fee = position.quantity * spot_exit * 0.001;
        let future_exit_fee = position.quantity * future_exit * 0.0005;
        let parent = format!(
            "dated-carry:{}:{}",
            position.future_symbol, position.entry_ms
        );
        let fills = [
            dated_carry_fill(
                position,
                "spot-entry",
                &spot_symbol,
                TradeSide::Buy,
                position.spot_entry_price,
                spot_entry_fee,
                0.001,
                position.entry_ms,
                &parent,
                &quote,
            ),
            dated_carry_fill(
                position,
                "future-entry",
                &future_symbol,
                TradeSide::Sell,
                position.future_entry_price,
                future_entry_fee,
                0.0005,
                position.entry_ms,
                &parent,
                &quote,
            ),
            dated_carry_fill(
                position,
                "spot-exit",
                &spot_symbol,
                TradeSide::Sell,
                spot_exit,
                spot_exit_fee,
                0.001,
                position.closed_at_ms.unwrap(),
                &parent,
                &quote,
            ),
            dated_carry_fill(
                position,
                "future-exit",
                &future_symbol,
                TradeSide::Buy,
                future_exit,
                future_exit_fee,
                0.0005,
                position.closed_at_ms.unwrap(),
                &parent,
                &quote,
            ),
        ];
        for fill in fills {
            if let Some(existing) = ledger.trades.iter_mut().find(|trade| trade.id == fill.id) {
                if existing.symbol != fill.symbol
                    || existing.side != fill.side
                    || existing.quantity != fill.quantity
                    || existing.execution_price != fill.execution_price
                    || existing.fee != fill.fee
                {
                    let mut replacement = fill;
                    replacement.fill_id = existing.fill_id.clone();
                    *existing = replacement;
                    carry_fills_changed = true;
                }
            } else {
                let mut fill = fill;
                fill.fill_id = Some(allocate_fill_id(&mut ledger, fill.timestamp));
                ledger.trades.push(fill);
                carry_fills_changed = true;
            }
        }
    }
    if carry_fills_changed {
        // Carry fill symbols may be migrated without changing the fill count;
        // rebuild the append-only index so realized P&L no longer mixes the
        // paired spot leg with ordinary spot trades.
        *store.trade_index.lock().unwrap_or_else(|p| p.into_inner()) = LedgerTradeIndex::default();
        *store
            .realized_pnl_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
    }
    store.persist(&ledger).await.map_err(|error| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Could not persist dated-carry ledger: {error}"),
        )
    })?;
    Ok(Json(serde_json::json!({
        "status": "recorded",
        "positions": ledger.dated_carry_positions.len(),
    })))
}

fn carry_ledger_symbol(symbol: &str, quote_hint: Option<&str>) -> Option<(String, String)> {
    if let Some((base, quote)) = symbol.split_once('-') {
        if !base.is_empty() && !quote.is_empty() {
            return Some((format!("CARRY{base}-{quote}"), quote.to_owned()));
        }
    }
    let quote = quote_hint.or_else(|| {
        ["USDT", "USDC", "USD"]
            .iter()
            .find(|quote| symbol.ends_with(**quote))
            .copied()
    })?;
    let base = symbol.strip_suffix(quote).unwrap_or(symbol);
    (!base.is_empty()).then(|| (format!("CARRY{base}-{quote}"), quote.to_owned()))
}

fn dated_carry_fill(
    position: &DatedCarryLedgerPosition,
    leg: &str,
    symbol: &str,
    side: TradeSide,
    price: f64,
    fee: f64,
    fee_rate: f64,
    timestamp: u64,
    parent: &str,
    quote: &str,
) -> PositionTrade {
    PositionTrade {
        id: format!(
            "dated-carry:{}:{}:{leg}",
            position.future_symbol, position.entry_ms
        ),
        fill_id: None,
        paper_exchange_schema_version: None,
        paper_exchange_source_epoch: None,
        paper_exchange_source_cursor: None,
        paper_exchange_request_fingerprint: None,
        paper_exchange_execution_id: None,
        paper_exchange_recorded_at_utc_ms: None,
        paper_exchange_source_quantity: None,
        paper_exchange_source_price: None,
        paper_exchange_source_complete: None,
        paper_exchange_fee_amount: None,
        paper_exchange_fee_currency: None,
        paper_exchange_fee_schedule_id: None,
        paper_exchange_fee_schedule_version: None,
        paper_exchange_fee_order_class: None,
        paper_exchange_fee_schedule_evidence: None,
        paper_exchange_settled_execution_evidence: None,
        symbol: symbol.to_owned(),
        side,
        quantity: position.quantity,
        execution_price: price,
        reference_price: None,
        timestamp,
        source: "auto".into(),
        parent_order_id: Some(parent.to_owned()),
        client_order_id: None,
        lifecycle: None,
        action_arm_lineage: None,
        action_fill_cashflow_evidence: None,
        fee: -fee.abs(),
        fee_known: true,
        fee_currency: quote.to_owned(),
        fee_rate,
        fee_liquidity: "taker".into(),
        resting_order_id: None,
        decision_timestamp: Some(position.entry_ms),
        decision_price: None,
        decision_mid_price: None,
        slippage: None,
        slippage_bps: None,
    }
}

fn position_ui_events(
    store: Arc<PositionStore>,
) -> impl futures_util::Stream<Item = Result<serde_json::Value, anyhow::Error>> + Send {
    let updates = store.state_updates.subscribe();
    let rates_refresh = tokio::time::interval(Duration::from_secs(30));
    futures_util::stream::unfold(
        (store, updates, None, false, rates_refresh),
        |(store, mut updates, mut previous, initialized, mut rates_refresh)| async move {
            if !initialized {
                let snapshot = position_ui_snapshot(&store).await;
                let event = serde_json::json!({ "type": "snapshot", "state": snapshot });
                return Some((
                    Ok(event),
                    (store, updates, Some(snapshot), true, rates_refresh),
                ));
            }
            loop {
                tokio::select! {
                    update = updates.recv() => match update {
                        Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                            let snapshot = position_ui_snapshot(&store).await;
                            let mut changes = serde_json::Map::new();
                            let mut auto_trade_appends = Vec::new();
                            if let (Some(current), Some(old)) = (snapshot.as_object(), previous.as_ref().and_then(serde_json::Value::as_object)) {
                                for (key, value) in current {
                                    if key == "auto_trades" {
                                        let current_trades = value.get("trades").and_then(serde_json::Value::as_array);
                                        let previous_trades = old.get(key).and_then(|value| value.get("trades")).and_then(serde_json::Value::as_array);
                                        if let (Some(current_trades), Some(previous_trades)) = (current_trades, previous_trades) {
                                            let previous_last_id = previous_trades.last().and_then(|trade| trade.get("id"));
                                            if let Some(last_index) = previous_last_id.and_then(|id| current_trades.iter().position(|trade| trade.get("id") == Some(id))) {
                                                auto_trade_appends.extend(current_trades[last_index + 1..].iter().cloned());
                                                continue;
                                            }
                                            if current_trades.last().and_then(|trade| trade.get("id")) == previous_last_id { continue; }
                                        }
                                    }
                                    if old.get(key) != Some(value) { changes.insert(key.clone(), value.clone()); }
                                }
                            }
                            previous = Some(snapshot);
                            if !changes.is_empty() || !auto_trade_appends.is_empty() {
                                let event = serde_json::json!({ "type": "delta", "changes": changes, "auto_trade_appends": auto_trade_appends });
                                return Some((Ok(event), (store, updates, previous, true, rates_refresh)));
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => return None,
                    },
                    _ = rates_refresh.tick() => {
                        let rates = serde_json::to_value(latest_ui_usd_rates()).unwrap_or(serde_json::Value::Null);
                        let account = account_ui_snapshot(&store, &rates).await;
                        let mut changes = serde_json::Map::new();
                        if previous.as_ref().and_then(|p| p.get("usd_rates")) != Some(&rates) { changes.insert("usd_rates".into(), rates.clone()); }
                        if previous.as_ref().and_then(|p| p.get("account")) != Some(&account) { changes.insert("account".into(), account.clone()); }
                        if let Some(old) = previous.as_mut() { old["usd_rates"] = rates; old["account"] = account; }
                        if !changes.is_empty() {
                            return Some((Ok(serde_json::json!({ "type": "delta", "changes": changes })), (store, updates, previous, true, rates_refresh)));
                        }
                    },
                }
            }
        },
    )
}

async fn position_ui_snapshot(store: &Arc<PositionStore>) -> serde_json::Value {
    let (positions, auto_positions, orders, trades, auto_trades, account) = {
        let (ledger, _, _, _) = snapshot_position_ledger(&store.ledger).await;
        let positions = cached_position_summary(store, &ledger, None);
        let auto_positions = cached_position_summary(store, &ledger, Some("auto"));
        let orders = OrdersResponse {
            orders: ledger.orders.clone(),
            barrier_orders: ledger.barrier_orders.clone(),
        };
        const STREAM_TRADE_LIMIT: usize = 256;
        let mut recent_trades = ledger
            .trades
            .iter()
            .rev()
            .take(STREAM_TRADE_LIMIT)
            .cloned()
            .map(|mut trade| {
                trade.fee = signed_fee_cashflow(trade.fee);
                trade
            })
            .collect::<Vec<_>>();
        recent_trades.reverse();
        let trades = TradesResponse {
            trades: recent_trades,
            total: None,
            next_offset: None,
            has_older: None,
        };
        let mut recent_auto_trades = ledger
            .trades
            .iter()
            .rev()
            .filter(|trade| trade.source == "auto")
            .take(STREAM_TRADE_LIMIT)
            .cloned()
            .map(|mut trade| {
                trade.fee = signed_fee_cashflow(trade.fee);
                trade
            })
            .collect::<Vec<_>>();
        recent_auto_trades.reverse();
        let auto_trades = TradesResponse {
            trades: recent_auto_trades,
            total: None,
            next_offset: None,
            has_older: None,
        };
        let rates = latest_ui_usd_rates().rates;
        let account = account_snapshot_with_rates(store, &ledger, &rates).ok();
        (
            positions,
            auto_positions,
            orders,
            trades,
            auto_trades,
            account,
        )
    };
    let Json(vwap_runs) = get_vwap_runs(State(Arc::clone(store))).await;
    let Json(fee_rates) = get_fee_rates().await;
    // Keep fee-aware valuation in the same backend snapshot/delta as the
    // positions. Consumers that are already on the live stream must not need
    // a second route read to display net return.
    let operational_positions = get_operational_positions(
        State(Arc::clone(store)),
        Query(PositionSourceQuery {
            source: Some("auto".into()),
        }),
    )
    .await
    .ok()
    .map(|Json(response)| response);
    serde_json::json!({
        "positions": positions,
        "auto_positions": auto_positions,
        "orders": orders,
        "trades": trades,
        "auto_trades": auto_trades,
        "account": account,
        "fee_rates": fee_rates,
        "vwap_runs": vwap_runs,
        "usd_rates": latest_ui_usd_rates(),
        "operational_positions": operational_positions,
    })
}

async fn account_ui_snapshot(
    store: &Arc<PositionStore>,
    rates: &serde_json::Value,
) -> serde_json::Value {
    let rates = rates
        .get("rates")
        .cloned()
        .and_then(|rates| serde_json::from_value(rates).ok())
        .unwrap_or_default();
    let account = {
        let ledger = store.ledger.lock().await;
        account_snapshot_with_rates(store, &ledger, &rates).ok()
    };
    serde_json::to_value(account).unwrap_or(serde_json::Value::Null)
}

async fn order_handler_timing(request: Request<Body>, next: Next) -> Response {
    let started = Instant::now();
    let mut response = next.run(request).await;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
    if let Ok(value) = elapsed_ms.to_string().parse() {
        response.headers_mut().insert(
            HeaderName::from_static("x-position-manager-handler-ms"),
            value,
        );
    }
    response
}

#[derive(Serialize)]
struct PersistenceTimingSummary {
    latest_ms: f64,
    average_ms: f64,
    p95_ms: f64,
    samples: usize,
}

async fn get_persistence_timing(
    State(store): State<Arc<PositionStore>>,
) -> Json<BTreeMap<String, PersistenceTimingSummary>> {
    let samples = store
        .persistence_timings_ms
        .lock()
        .map(|samples| samples.clone())
        .unwrap_or_default();
    Json(
        samples
            .into_iter()
            .filter_map(|(phase, values)| {
                if values.is_empty() {
                    return None;
                }
                let mut sorted = values.clone();
                sorted.sort_by(f64::total_cmp);
                Some((
                    phase,
                    PersistenceTimingSummary {
                        latest_ms: *values.last().unwrap_or(&0.0),
                        average_ms: sorted.iter().sum::<f64>() / sorted.len() as f64,
                        p95_ms: sorted[(95 * sorted.len()).div_ceil(100).saturating_sub(1)],
                        samples: sorted.len(),
                    },
                ))
            })
            .collect(),
    )
}

#[derive(Clone, serde::Deserialize)]
struct PositionRpcRequest {
    method: String,
    path: String,
    #[serde(default)]
    body: Option<serde_json::Value>,
}

struct PositionRSocketResponder {
    router: Router,
    store: Arc<PositionStore>,
}

impl RSocket for PositionRSocketResponder {
    fn metadata_push<'life0, 'async_trait>(
        &'life0 self,
        _request: Payload,
    ) -> Pin<Box<dyn futures_util::Future<Output = anyhow::Result<()>> + Send + 'async_trait>>
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        Box::pin(async { Err(anyhow::anyhow!("RSocket metadata push is unsupported")) })
    }

    fn fire_and_forget<'life0, 'async_trait>(
        &'life0 self,
        _request: Payload,
    ) -> Pin<Box<dyn futures_util::Future<Output = anyhow::Result<()>> + Send + 'async_trait>>
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        Box::pin(async { Err(anyhow::anyhow!("RSocket fire-and-forget is unsupported")) })
    }

    fn request_response<'life0, 'async_trait>(
        &'life0 self,
        request: Payload,
    ) -> Pin<
        Box<
            dyn futures_util::Future<Output = anyhow::Result<Option<Payload>>>
                + Send
                + 'async_trait,
        >,
    >
    where
        Self: 'async_trait,
        'life0: 'async_trait,
    {
        let router = self.router.clone();
        Box::pin(async move {
            let bytes = request
                .data()
                .ok_or_else(|| anyhow::anyhow!("RSocket request data is required"))?;
            let rpc: PositionRpcRequest = serde_json::from_slice(bytes.as_ref())?;
            let method = rpc.method.parse::<axum::http::Method>()?;
            if !is_position_rpc_path(&rpc.path) {
                anyhow::bail!("unsupported Position Management RSocket path");
            }
            let body = rpc
                .body
                .map(|value| serde_json::to_vec(&value))
                .transpose()?
                .unwrap_or_default();
            let request = Request::builder()
                .method(method)
                .uri(&rpc.path)
                .header(axum::http::header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))?;
            use tower::ServiceExt;
            let response = router.oneshot(request).await?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .filter_map(|(name, value)| {
                    value
                        .to_str()
                        .ok()
                        .map(|value| (name.as_str().to_owned(), value.to_owned()))
                })
                .collect::<std::collections::BTreeMap<_, _>>();
            let body = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
            let response = serde_json::json!({
                "status": status,
                "headers": headers,
                "body": serde_json::from_slice::<serde_json::Value>(&body)
                    .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&body).into_owned()))
            });
            Ok(Some(Payload::new(
                Some(Bytes::from(serde_json::to_vec(&response)?)),
                None,
            )))
        })
    }

    fn request_stream(
        &self,
        request: Payload,
    ) -> Pin<Box<dyn futures_util::Stream<Item = Result<Payload, anyhow::Error>> + Send + 'static>>
    {
        let is_ui_stream = request
            .data()
            .is_some_and(|data| data.as_ref() == b"position-ui:*");
        if !is_ui_stream {
            return Box::pin(futures_util::stream::once(async {
                Err(anyhow::anyhow!(
                    "unsupported Position Management RSocket stream"
                ))
            }));
        }
        Box::pin(position_ui_events(Arc::clone(&self.store)).map(|event| {
            let event = event?;
            Ok(Payload::new(
                Some(Bytes::from(serde_json::to_vec(&event)?)),
                None,
            ))
        }))
    }

    fn request_channel(
        &self,
        _requests: Flux<Result<Payload, anyhow::Error>>,
    ) -> Flux<Result<Payload, anyhow::Error>> {
        futures_util::stream::once(async {
            Err(anyhow::anyhow!("RSocket request-channel is unsupported"))
        })
        .boxed()
    }
}

fn is_position_rpc_path(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    (path.starts_with("/positions") && !path.starts_with("/positions/auto-trader"))
        || matches!(path, "/account" | "/account/topups")
        || path == "/internal/persistence-timing"
        || {
            #[cfg(feature = "test-support")]
            {
                path == "/__test/position-management/source-backed-market-mark"
            }
            #[cfg(not(feature = "test-support"))]
            {
                false
            }
        }
}

fn start_position_rsocket(
    router: Router,
    store: Arc<PositionStore>,
    address: String,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        crate::service_log!(
            "INFO",
            "Position Management RSocket server listening on ws://{address}"
        );
        if let Err(error) = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(PositionRSocketResponder {
                    router: router.clone(),
                    store: Arc::clone(&store),
                }))
            }))
            .serve()
            .await
        {
            crate::service_log!(
                "ERROR",
                "Position Management RSocket server stopped: {error:#}"
            );
        }
    })
}

#[cfg(test)]
mod position_rsocket_contract_tests {
    use super::{PositionRpcRequest, is_position_rpc_path};

    #[test]
    fn accepts_only_position_management_rpc_routes() {
        for route in [
            "/positions?source=auto",
            "/positions/operational?source=auto",
            "/positions/portfolio-evidence/intervals?limit=10",
            "/positions/account",
            "/positions/trades?limit=100",
            "/account/topups",
            "/internal/persistence-timing",
        ] {
            assert!(is_position_rpc_path(route), "unexpectedly rejected {route}");
        }
        for route in [
            "/positions/auto-trader",
            "/positions/auto-trader/activity",
            "/signals/stream",
            "/health",
            "/internal/other",
        ] {
            assert!(
                !is_position_rpc_path(route),
                "unexpectedly accepted {route}"
            );
        }
    }

    #[test]
    fn rpc_request_contract_carries_method_path_query_and_body() {
        let request: PositionRpcRequest = serde_json::from_str(
            r#"{"method":"POST","path":"/positions/account/topups?dry_run=false","body":{"amount":25.0,"contribution_id":"topup-fixture-1"}}"#,
        ).unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/positions/account/topups?dry_run=false");
        assert_eq!(request.body.unwrap()["amount"], 25.0);
    }
}
