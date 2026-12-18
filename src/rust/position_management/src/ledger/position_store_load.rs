// Trades are append-only after load. Capture metadata and its trade cutoff
// together, then copy that immutable prefix in short, fair lock acquisitions.
async fn snapshot_position_ledger(ledger: &Mutex<Ledger>) -> (Ledger, f64, f64, f64) {
    let wait_started = Instant::now();
    let guard = ledger.lock().await;
    let mut wait_ms = wait_started.elapsed().as_secs_f64() * 1_000.0;
    let mut copy_ms = 0.0;
    let hold_started = Instant::now();
    let copy_started = Instant::now();
    let trade_count = guard.trades.len();
    let mut snapshot = Ledger {
        trades: Vec::new(),
        dated_carry_positions: guard.dated_carry_positions.clone(),
        initial_cash: guard.initial_cash,
        topups: guard.topups.clone(),
        max_leverage: guard.max_leverage,
        orders: guard.orders.clone(),
        barrier_orders: guard.barrier_orders.clone(),
        scheduled_runs: guard.scheduled_runs.clone(),
        no_fill_order_responses: guard.no_fill_order_responses.clone(),
        execution_path_history: guard.execution_path_history.clone(),
        execution_path_history_truncated: guard.execution_path_history_truncated,
        fill_id_epoch: guard.fill_id_epoch.clone(),
        fill_id_sequence: guard.fill_id_sequence,
        portfolio_baseline_source_system: guard.portfolio_baseline_source_system.clone(),
        portfolio_baseline_source_record_id: guard.portfolio_baseline_source_record_id.clone(),
        portfolio_baseline_source_epoch: guard.portfolio_baseline_source_epoch.clone(),
        portfolio_baseline_source_cursor: guard.portfolio_baseline_source_cursor,
    };
    copy_ms += copy_started.elapsed().as_secs_f64() * 1_000.0;
    drop(guard);
    let mut max_hold_ms = hold_started.elapsed().as_secs_f64() * 1_000.0;
    // Allocation and all report calculations happen without the ledger lock.
    snapshot.trades.reserve_exact(trade_count);
    while snapshot.trades.len() < trade_count {
        tokio::task::yield_now().await;
        let start = snapshot.trades.len();
        // Keep each clone section short so order and fill processing can acquire the
        // ledger promptly even when the persisted trade history is large.
        let end = (start + 256).min(trade_count);
        let wait_started = Instant::now();
        let guard = ledger.lock().await;
        // Report the worst individual acquisition. Summing waits across hundreds
        // of chunks makes this stage look like one long lock stall.
        wait_ms = wait_ms.max(wait_started.elapsed().as_secs_f64() * 1_000.0);
        let hold_started = Instant::now();
        snapshot.trades.extend_from_slice(&guard.trades[start..end]);
        copy_ms += hold_started.elapsed().as_secs_f64() * 1_000.0;
        drop(guard);
        max_hold_ms = max_hold_ms.max(hold_started.elapsed().as_secs_f64() * 1_000.0);
    }
    (snapshot, wait_ms, max_hold_ms, copy_ms)
}

fn record_position_persistence_sample(
    samples: &StdMutex<BTreeMap<String, Vec<f64>>>,
    phase: &str,
    elapsed_ms: f64,
) {
    if let Ok(mut samples) = samples.lock() {
        let values = samples.entry(phase.to_owned()).or_default();
        values.push(elapsed_ms);
        if values.len() > 500 {
            values.remove(0);
        }
    }
}

impl PositionStore {
    fn market_mark(&self, symbol: &str) -> Option<MarketMark> {
        self.market_marks
            .read()
            .expect("market mark map poisoned")
            .get(symbol)
            .cloned()
    }

    fn market_marks_snapshot(&self) -> HashMap<String, MarketMark> {
        self.market_marks
            .read()
            .expect("market mark map poisoned")
            .clone()
    }

    async fn load() -> anyhow::Result<Self> {
        let json_path = std::env::var_os("POSITIONS_FILE")
            .map(PathBuf::from)
            .unwrap_or(std::env::current_dir()?.join("positions.json"));
        let path = std::env::var_os("POSITIONS_FILE")
            .map(PathBuf::from)
            .map(|path| path.with_extension("sqlite"))
            .unwrap_or_else(|| json_path.with_extension("sqlite"));
        let path = match std::env::var_os("PAPER_ACCOUNT_EPOCH_FILE") {
            Some(marker_path) => {
                let (path, marker) = paper_account_epoch::state_path_for_marker(
                    &path,
                    &PathBuf::from(marker_path),
                )?;
                if let Some(marker) = marker {
                    let configured_cash = std::env::var("PAPER_ACCOUNT_INITIAL_CASH")?
                        .parse::<f64>()?;
                    marker.validate_configured_balance(configured_cash)?;
                }
                path
            }
            None => path,
        };
        Self::load_from_path(path).await
    }

    async fn load_from_path(path: PathBuf) -> anyhow::Result<Self> {
        Self::load_from_path_with_writer(path, true).await
    }

    #[cfg(feature = "test-support")]
    async fn load_from_path_without_writer(path: PathBuf) -> anyhow::Result<Self> {
        Self::load_from_path_with_writer(path, false).await
    }

    async fn load_from_path_with_writer(
        path: PathBuf,
        start_background_writer: bool,
    ) -> anyhow::Result<Self> {
        let mut ledger = tokio::task::spawn_blocking({
            let path = path.clone();
            move || load_sqlite_ledger(&path)
        })
        .await??;
        for order in &mut ledger.orders {
            if order.maker_fee_rate == 0.0 {
                order.maker_fee_rate = configured_fee_rates().maker;
            }
            order.estimated_fee =
                order.remaining_quantity * order.limit_price * -order.maker_fee_rate;
        }
        let mut ledger_migrated = false;
        for order in &mut ledger.barrier_orders {
            if order.status == "triggering" {
                order.status = "interrupted".to_owned();
                order.error = Some("Backend restarted during barrier execution; review fills before replacing this order".to_owned());
                ledger_migrated = true;
            } else if order.status == "unfilled"
                && order.triggered_at.is_some()
                && order.source == "auto"
                && order
                    .parent_order_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("auto-stop-"))
            {
                // Older versions left triggered AutoTrader stops as "unfilled" when
                // the reduce-only fill returned no quantity. They are terminal, not armed.
                order.status = "cancelled".to_owned();
                ledger_migrated = true;
            }
        }
        let mut vwap_runs = HashMap::new();
        for run in &mut ledger.scheduled_runs {
            if run.status == "running" {
                run.status = "interrupted".to_owned();
                run.error = Some("Recoverable scheduled execution requires review after Position Manager restart; automatic replay is disabled to prevent duplicate fills. Persisted cumulative progress and fills are retained.".to_owned());
                ledger_migrated = true;
            }
            vwap_runs.insert(
                run.id.clone(),
                VwapRunEntry {
                    status: Arc::new(Mutex::new(run.clone())),
                    cancelled: Arc::new(AtomicBool::new(true)),
                },
            );
        }
        crate::service_log!(
            "INFO",
            "Loaded {} paper fills and {} resting orders from {}",
            ledger.trades.len(),
            ledger.orders.len(),
            path.display()
        );
        let (state_updates, _) = broadcast::channel(POSITION_UI_EVENT_QUEUE_CAPACITY);
        let store = Self {
            path,
            ledger: Arc::new(Mutex::new(ledger)),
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
            vwap_runs: Mutex::new(vwap_runs),
            #[cfg(feature = "test-support")]
            test_clock: None,
            #[cfg(feature = "test-support")]
            test_paper_exchange_endpoint: None,
        };
        {
            let ledger = store.ledger.lock().await;
            with_ledger_trade_index(&store, &ledger, |_| ());
        }
        if start_background_writer && !ledger_migrated {
            if let Err(error) = store.ensure_clean_start_portfolio_baseline().await {
                crate::service_log!(
                    "WARN",
                    "Clean-start independent portfolio baseline unavailable: {error:#}"
                );
            }
        }
        if start_background_writer {
            let writer_ledger = Arc::clone(&store.ledger);
            let writer_notify = Arc::clone(&store.persistence_notify);
            let writer_write_lock = Arc::clone(&store.persistence_write_lock);
            let writer_timings = Arc::clone(&store.persistence_timings_ms);
            let writer_path = store.path.clone();
            tokio::spawn(async move {
                let mut heartbeat = tokio::time::interval_at(
                    Instant::now() + Duration::from_secs(30),
                    Duration::from_secs(30),
                );
                heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = writer_notify.notified() => {},
                        _ = heartbeat.tick() => {},
                    }
                    // Let a burst of fills and book updates collapse into one current snapshot.
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    // Serialize before snapshotting: a queued background write must
                    // never capture stale state and overwrite a durable commit.
                    let _write_guard = writer_write_lock.lock().await;
                    let (ledger_snapshot, wait_ms, max_hold_ms, copy_ms) =
                        snapshot_position_ledger(&writer_ledger).await;
                    record_position_persistence_sample(
                        &writer_timings,
                        "snapshot_lock_wait",
                        wait_ms,
                    );
                    record_position_persistence_sample(
                        &writer_timings,
                        "snapshot_max_lock_hold",
                        max_hold_ms,
                    );
                    record_position_persistence_sample(&writer_timings, "snapshot_copy", copy_ms);
                    let serialization_started = Instant::now();
                    let snapshot = match tokio::task::spawn_blocking(move || ledger_snapshot).await
                    {
                        Ok(snapshot) => snapshot,
                        Err(error) => {
                            crate::service_log!(
                                "ERROR",
                                "Position ledger serializer failed: {error}"
                            );
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            writer_notify.notify_one();
                            continue;
                        }
                    };
                    record_position_persistence_sample(
                        &writer_timings,
                        "snapshot_serialize",
                        serialization_started.elapsed().as_secs_f64() * 1_000.0,
                    );
                    let path = writer_path.clone();
                    let write_started = Instant::now();
                    match tokio::task::spawn_blocking(move || save_sqlite_ledger(&path, &snapshot))
                        .await
                    {
                        Ok(Ok(())) => {
                            record_position_persistence_sample(
                                &writer_timings,
                                "snapshot_write",
                                write_started.elapsed().as_secs_f64() * 1_000.0,
                            );
                        }
                        Ok(Err(error)) => {
                            crate::service_log!(
                                "ERROR",
                                "Position ledger snapshot write failed: {error:#}"
                            );
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            writer_notify.notify_one();
                        }
                        Err(error) => {
                            crate::service_log!(
                                "ERROR",
                                "Position ledger snapshot writer failed: {error}"
                            );
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            writer_notify.notify_one();
                        }
                    }
                }
            });
        }
        if ledger_migrated {
            if start_background_writer {
                let ledger = store.ledger.lock().await;
                store.persist(&ledger).await?;
            } else {
                store.persist_durable_snapshot(None).await?;
            }
        }
        Ok(store)
    }
    async fn persist(&self, _ledger: &Ledger) -> anyhow::Result<()> {
        // Snapshotting and disk I/O are handled by one coalescing background writer.
        // It reads the latest ledger after the caller releases its ledger lock.
        self.persistence_notify.notify_one();
        let _ = self.state_updates.send(());
        Ok(())
    }

    fn mark_client_order_commit_pending(&self, client_order_id: &str) {
        self.pending_client_order_commits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(client_order_id.to_owned());
    }

    fn client_order_commit_pending(&self, client_order_id: &str) -> bool {
        self.pending_client_order_commits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(client_order_id)
    }

    async fn persist_durable_snapshot(
        &self,
        committed_client_order_id: Option<&str>,
    ) -> anyhow::Result<()> {
        let _write_guard = self.persistence_write_lock.lock().await;
        let (snapshot, wait_ms, max_hold_ms, copy_ms) =
            snapshot_position_ledger(&self.ledger).await;
        record_position_persistence_sample(
            &self.persistence_timings_ms,
            "snapshot_lock_wait",
            wait_ms,
        );
        record_position_persistence_sample(
            &self.persistence_timings_ms,
            "snapshot_max_lock_hold",
            max_hold_ms,
        );
        record_position_persistence_sample(&self.persistence_timings_ms, "snapshot_copy", copy_ms);
        let path = self.path.clone();
        let market_marks = self.market_marks_snapshot();
        let write_started = Instant::now();
        let observed_at_ms = now_ms()?;
        tokio::task::spawn_blocking(move || {
            save_sqlite_ledger_with_market_marks_at(
                &path,
                &snapshot,
                observed_at_ms,
                false,
                &market_marks,
            )
        })
        .await??;
        record_position_persistence_sample(
            &self.persistence_timings_ms,
            "snapshot_write",
            write_started.elapsed().as_secs_f64() * 1_000.0,
        );
        if let Some(client_order_id) = committed_client_order_id {
            self.pending_client_order_commits
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(client_order_id);
        }
        let _ = self.state_updates.send(());
        Ok(())
    }

    async fn ensure_clean_start_portfolio_baseline(&self) -> anyhow::Result<bool> {
        let Some(configured_cash) = std::env::var("PAPER_ACCOUNT_INITIAL_CASH")
            .ok()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|amount| amount.is_finite() && *amount > 0.0)
        else {
            return Ok(false);
        };
        {
            let ledger = self.ledger.lock().await;
            if !should_initialize_clean_start_baseline(&ledger)
                || ledger.initial_cash != configured_cash
            {
                return Ok(false);
            }
        }

        let page = match fetch_initial_paper_evidence_with_retry(|| {
            paper_exchange_client::paper_exchange_get(
                "/internal/financial/evidence?after_cursor=0&limit=500",
            )
        })
        .await
        {
            Ok(page) => page,
            Err(error) => {
                crate::service_log!(
                    "WARN",
                    "Paper Exchange opening capital evidence unavailable: {error:#}"
                );
                return Ok(false);
            }
        };
        let Some(reference) =
            paper_exchange_opening_capital_reference(&page, "paper-default", configured_cash)
        else {
            crate::service_log!(
                "WARN",
                "Fresh PM ledger remains without baseline: Paper Exchange opening capital is missing, incomplete, or mismatched"
            );
            return Ok(false);
        };

        let baseline_observed_at_ms = now_ms()?;
        let new_fill_epoch = create_fill_id_epoch(baseline_observed_at_ms);
        let previous_baseline_state = {
            let mut ledger = self.ledger.lock().await;
            if !should_initialize_clean_start_baseline(&ledger)
                || ledger.initial_cash != reference.amount_usd
            {
                return Ok(false);
            }
            let previous = (
                ledger.fill_id_epoch.clone(),
                ledger.fill_id_sequence,
                ledger.portfolio_baseline_source_system.clone(),
                ledger.portfolio_baseline_source_record_id.clone(),
                ledger.portfolio_baseline_source_epoch.clone(),
                ledger.portfolio_baseline_source_cursor,
            );
            ledger.fill_id_epoch = Some(new_fill_epoch.clone());
            ledger.portfolio_baseline_source_system = Some(reference.source_system);
            ledger.portfolio_baseline_source_record_id = Some(reference.source_record_id);
            ledger.portfolio_baseline_source_epoch = Some(reference.source_epoch);
            ledger.portfolio_baseline_source_cursor = Some(reference.source_cursor);
            previous
        };
        if let Err(error) = self
            .persist_portfolio_evidence_baseline_at(baseline_observed_at_ms)
            .await
        {
            let mut ledger = self.ledger.lock().await;
            if ledger.fill_id_epoch.as_deref() == Some(new_fill_epoch.as_str()) {
                ledger.fill_id_epoch = previous_baseline_state.0;
                ledger.fill_id_sequence = previous_baseline_state.1;
                ledger.portfolio_baseline_source_system = previous_baseline_state.2;
                ledger.portfolio_baseline_source_record_id = previous_baseline_state.3;
                ledger.portfolio_baseline_source_epoch = previous_baseline_state.4;
                ledger.portfolio_baseline_source_cursor = previous_baseline_state.5;
            }
            return Err(error);
        }
        Ok(true)
    }

    async fn persist_portfolio_evidence_baseline(&self) -> anyhow::Result<serde_json::Value> {
        let observed_at_ms = now_ms()?;
        self.persist_portfolio_evidence_baseline_at(observed_at_ms)
            .await
    }

    async fn persist_portfolio_evidence_baseline_at(
        &self,
        observed_at_ms: u64,
    ) -> anyhow::Result<serde_json::Value> {
        let _write_guard = self.persistence_write_lock.lock().await;
        let (snapshot, _, _, _) = snapshot_position_ledger(&self.ledger).await;
        let market_marks = self.market_marks_snapshot();
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            save_sqlite_ledger_with_market_marks_at(
                &path,
                &snapshot,
                observed_at_ms,
                true,
                &market_marks,
            )
        })
        .await??;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || -> anyhow::Result<serde_json::Value> {
            let db = rusqlite::Connection::open(path)?;
            let payload = db.query_row(
                "SELECT payload FROM portfolio_evidence_intervals ORDER BY observed_at_ms DESC, rowid DESC LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )?;
            Ok(serde_json::from_str(&payload)?)
        })
        .await?
    }
}

fn load_sqlite_ledger(path: &std::path::Path) -> anyhow::Result<Ledger> {
    if !path.exists() {
        return Ok(Ledger {
            initial_cash: default_account_cash(),
            ..Ledger::default()
        });
    }
    let db = rusqlite::Connection::open(path)?;
    db.execute(
        "CREATE TABLE IF NOT EXISTS dated_carry_positions(id TEXT PRIMARY KEY, payload TEXT NOT NULL)",
        [],
    )?;
    let mut ledger = Ledger {
        initial_cash: default_account_cash(),
        ..Ledger::default()
    };
    if let Some(payload) = rusqlite::OptionalExtension::optional(db.query_row(
        "SELECT payload FROM ledger_meta WHERE id=1",
        [],
        |r| r.get::<_, String>(0),
    ))? {
        let meta: serde_json::Value = serde_json::from_str(&payload)?;
        ledger.initial_cash = meta["initial_cash"]
            .as_f64()
            .unwrap_or_else(default_account_cash);
        ledger.max_leverage = meta["max_leverage"].as_f64();
        ledger.no_fill_order_responses = meta
            .get("no_fill_order_responses")
            .cloned()
            .map(serde_json::from_value::<Vec<NoFillOrderResponse>>)
            .transpose()?
            .unwrap_or_default();
        ledger.execution_path_history = meta
            .get("execution_path_history")
            .cloned()
            .map(serde_json::from_value::<Vec<ExecutionPathTerminalRecord>>)
            .transpose()?
            .unwrap_or_default();
        ledger.execution_path_history_truncated = meta
            .get("execution_path_history_truncated")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        ledger.fill_id_epoch = meta
            .get("fill_id_epoch")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        ledger.fill_id_sequence = meta
            .get("fill_id_sequence")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default();
        ledger.portfolio_baseline_source_system = meta
            .get("portfolio_baseline_source_system")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        ledger.portfolio_baseline_source_record_id = meta
            .get("portfolio_baseline_source_record_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        ledger.portfolio_baseline_source_epoch = meta
            .get("portfolio_baseline_source_epoch")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        ledger.portfolio_baseline_source_cursor = meta
            .get("portfolio_baseline_source_cursor")
            .and_then(serde_json::Value::as_u64);
        if ledger.no_fill_order_responses.len() > NO_FILL_IDEMPOTENCY_CAPACITY {
            let excess = ledger.no_fill_order_responses.len() - NO_FILL_IDEMPOTENCY_CAPACITY;
            ledger.no_fill_order_responses.drain(..excess);
        }
        if ledger.execution_path_history.len() > MAX_TERMINAL_EXECUTION_PATH_ORDERS {
            let excess = ledger.execution_path_history.len() - MAX_TERMINAL_EXECUTION_PATH_ORDERS;
            ledger.execution_path_history.drain(..excess);
            ledger.execution_path_history_truncated = true;
        }
    }
    macro_rules! read_rows {
        ($table:literal, $field:ident, $ty:ty) => {{
            let mut stmt =
                db.prepare(concat!("SELECT payload FROM ", $table, " ORDER BY rowid"))?;
            ledger.$field = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .map(|r| serde_json::from_str::<$ty>(&r?).map_err(Into::into))
                .collect::<anyhow::Result<Vec<_>>>()?;
        }};
    }
    read_rows!("trades", trades, PositionTrade);
    read_rows!(
        "dated_carry_positions",
        dated_carry_positions,
        DatedCarryLedgerPosition
    );
    read_rows!("topups", topups, AccountTopup);
    read_rows!("resting_orders", orders, RestingOrder);
    read_rows!("barrier_orders", barrier_orders, BarrierOrder);
    read_rows!("scheduled_runs", scheduled_runs, VwapRunStatus);
    trim_global_execution_path_samples(&mut ledger);
    Ok(ledger)
}

fn save_sqlite_ledger(path: &std::path::Path, ledger: &Ledger) -> anyhow::Result<()> {
    let observed_at_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    save_sqlite_ledger_at(path, ledger, observed_at_ms, false)
}

/// Copy only cached conversion marks that are not future-dated and are fresh
/// under the existing USD-rate stream contract. Durable writes never fetch FX.
fn current_portfolio_fx_marks(
    observed_at_ms: u64,
) -> (
    BTreeMap<String, f64>,
    BTreeMap<String, u64>,
    BTreeMap<String, String>,
) {
    let Some(snapshot) = USD_RATE_ORDER_SNAPSHOT
        .get()
        .and_then(|rates| rates.load_full())
    else {
        let (rates, updated_at, mut source_ids) = fixed_usd_parity_fx_mark();
        source_ids.insert(
            "USD".to_owned(),
            format!("fixed-usd-parity:{observed_at_ms}"),
        );
        return (rates, updated_at, source_ids);
    };
    let (mut rates, mut updated_at, mut source_record_ids) = fixed_usd_parity_fx_mark();
    for (currency, rate) in &snapshot.rates {
        if currency == "USD" {
            continue;
        }
        let timestamp = snapshot
            .updated_at_by_currency
            .get(currency)
            .copied()
            .unwrap_or(snapshot.updated_at);
        if !rate.is_finite()
            || *rate <= 0.0
            || timestamp > observed_at_ms
            || (currency != "USD"
                && observed_at_ms.saturating_sub(timestamp)
                    > USD_RATE_STREAM_MAX_AGE.as_millis() as u64)
        {
            continue;
        }
        rates.insert(currency.clone(), *rate);
        updated_at.insert(currency.clone(), timestamp);
        if let Some(record_id) = snapshot.source_record_id_by_currency.get(currency) {
            if !record_id.trim().is_empty() {
                source_record_ids.insert(currency.clone(), record_id.clone());
            }
        }
    }
    source_record_ids.insert(
        "USD".to_owned(),
        format!("fixed-usd-parity:{observed_at_ms}"),
    );
    (rates, updated_at, source_record_ids)
}

fn fixed_usd_parity_fx_mark() -> (
    BTreeMap<String, f64>,
    BTreeMap<String, u64>,
    BTreeMap<String, String>,
) {
    (
        BTreeMap::from([("USD".to_owned(), 1.0)]),
        BTreeMap::from([("USD".to_owned(), 0)]),
        BTreeMap::from([("USD".to_owned(), "fixed-usd-parity:0".to_owned())]),
    )
}

fn retain_cash_currency_fx_marks(
    cash_balances_by_currency: &BTreeMap<String, f64>,
    mut rates: BTreeMap<String, f64>,
    mut updated_at: BTreeMap<String, u64>,
    mut source_record_ids: BTreeMap<String, String>,
) -> (
    BTreeMap<String, f64>,
    BTreeMap<String, u64>,
    BTreeMap<String, String>,
) {
    rates.retain(|currency, _| cash_balances_by_currency.contains_key(currency));
    updated_at.retain(|currency, _| cash_balances_by_currency.contains_key(currency));
    source_record_ids.retain(|currency, _| cash_balances_by_currency.contains_key(currency));
    (rates, updated_at, source_record_ids)
}

fn value_cash_balances_usd(
    balances: &BTreeMap<String, f64>,
    rates: &BTreeMap<String, f64>,
) -> Option<BTreeMap<String, f64>> {
    balances
        .iter()
        .map(|(currency, amount)| {
            let rate = rates.get(currency)?;
            let value = amount * rate;
            (amount.is_finite() && rate.is_finite() && value.is_finite())
                .then(|| (currency.clone(), value))
        })
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PositionValuationEvidenceV1 {
    symbol: String,
    quantity: f64,
    position_side: String,
    close_side: String,
    close_price: f64,
    #[serde(default)]
    mark_bid: Option<f64>,
    #[serde(default)]
    mark_ask: Option<f64>,
    quote_currency: String,
    signed_close_value_quote: f64,
    signed_close_value_usd: f64,
    mark_source_system: String,
    mark_source_epoch: String,
    mark_source_cursor: u64,
    mark_source_record_id: String,
    mark_updated_at_utc_ms: u64,
    valued_at_utc_ms: u64,
    fx_rate_usd: f64,
    fx_updated_at_utc_ms: u64,
    fx_source_record_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PortfolioEvidenceIntervalV1 {
    schema_version: u32,
    evidence_id: String,
    portfolio_id: String,
    execution_mode: String,
    /// UTC half-open interval start: `[interval_start_utc_ms, interval_end_utc_ms)`.
    interval_start_utc_ms: Option<u64>,
    interval_end_utc_ms: u64,
    ledger_epoch: Option<String>,
    fill_cursor_start: Option<u64>,
    fill_cursor_end: u64,
    #[serde(default)]
    trade_row_cursor_end: usize,
    topup_cursor_start: Option<usize>,
    topup_cursor_end: usize,
    baseline_source: Option<String>,
    #[serde(default)]
    baseline_independent_source_system: Option<String>,
    #[serde(default)]
    baseline_independent_source_record_id: Option<String>,
    #[serde(default)]
    baseline_independent_source_epoch: Option<String>,
    #[serde(default)]
    baseline_independent_source_cursor: Option<u64>,
    #[serde(default)]
    baseline_evidence_id: Option<String>,
    #[serde(default)]
    is_baseline: bool,
    #[serde(default)]
    baseline_reason: Option<String>,
    #[serde(default)]
    opening_cash_amount: Option<f64>,
    #[serde(default)]
    opening_cash_currency: Option<String>,
    /// Per-currency opening balances and their as-of USD valuations. These are
    /// absent at the first baseline because no prior observed state exists.
    #[serde(default)]
    opening_cash_balances_by_currency: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    opening_cash_value_usd_by_currency: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    opening_cash_total_usd: Option<f64>,
    #[serde(default)]
    opening_fx_rates_usd_by_currency: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    opening_fx_rates_updated_at_by_currency: Option<BTreeMap<String, u64>>,
    #[serde(default)]
    opening_fx_source_record_ids_by_currency: Option<BTreeMap<String, String>>,
    known_symbols: Vec<String>,
    positions: Vec<serde_json::Value>,
    explicit_flat_symbols: Vec<String>,
    all_symbols_covered: bool,
    /// Coverage is scoped to symbols represented by the PM ledger, not the
    /// market's tradable-symbol universe.
    #[serde(default)]
    symbol_coverage_scope: String,
    cashflow_since_origin_by_currency: BTreeMap<String, f64>,
    #[serde(default)]
    cash_balances_by_currency: BTreeMap<String, f64>,
    cash_movements_by_currency: BTreeMap<String, f64>,
    /// External capital is separately identified from trade cashflows and fees.
    #[serde(default)]
    external_contributions_by_currency: BTreeMap<String, f64>,
    #[serde(default)]
    external_contribution_events: Vec<PortfolioCashContributionV1>,
    #[serde(default)]
    closing_cash_value_usd_by_currency: Option<BTreeMap<String, f64>>,
    #[serde(default)]
    closing_fx_rates_usd_by_currency: BTreeMap<String, f64>,
    #[serde(default)]
    closing_fx_rates_updated_at_by_currency: BTreeMap<String, u64>,
    #[serde(default)]
    closing_fx_source_record_ids_by_currency: BTreeMap<String, String>,
    #[serde(default)]
    position_valuations: Vec<PositionValuationEvidenceV1>,
    #[serde(default)]
    open_position_valuation_complete: bool,
    #[serde(default)]
    open_position_valuation_reasons: Vec<String>,
    #[serde(default)]
    closing_cash_total_usd: Option<f64>,
    #[serde(default)]
    portfolio_return_complete: bool,
    #[serde(default)]
    portfolio_return_completeness_reasons: Vec<String>,
    #[serde(default)]
    flat_cash_period_net_pnl_usd: Option<f64>,
    #[serde(default)]
    flat_cash_period_return_pct: Option<f64>,
    #[serde(default)]
    portfolio_return_scope: String,
    #[serde(default)]
    unknown_cashflow_fills: usize,
    known_fee_fills: usize,
    unknown_fee_fills: usize,
    #[serde(default)]
    legacy_fill_rows_without_allocator_identity: usize,
    provenance: Vec<String>,
    heartbeat_at_utc_ms: u64,
    heartbeat_source: String,
    heartbeat_gap: bool,
    #[serde(default)]
    gap_before_baseline: bool,
    #[serde(default)]
    ledger_epoch_changed: bool,
    valuation_status: String,
    market_mark_at_utc_ms: Option<u64>,
    coverage_gap: bool,
    truncated: bool,
    complete: bool,
    #[serde(default)]
    completeness_scope: String,
    #[serde(default)]
    independent_execution_ledger_reconciled: bool,
    #[serde(default)]
    quantitative_eligibility: String,
    /// Action-level rows are additive to the established account aggregate.
    /// They remain partial until PM has complete assignment/cash/mark lineage.
    #[serde(default)]
    action_scoped_portfolio_evidence: ActionScopedPortfolioEvidenceV1,
    completeness_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ActionScopedPortfolioEvidenceV1 {
    schema_version: u32,
    status: String,
    source_epoch: Option<String>,
    source_cursor_start: Option<u64>,
    source_cursor_end: Option<u64>,
    source_record_ids: Vec<String>,
    comparisons: Vec<ActionScopedComparisonV1>,
    blockers: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ActionScopedComparisonV1 {
    family: String,
    comparison_id: String,
    profile_id: String,
    profile_version: u64,
    source_profile_hash: String,
    source_event_ids: Vec<String>,
    source_insight_event_ids: Vec<String>,
    opportunity_ids: Vec<String>,
    opportunity_cluster_ids: Vec<String>,
    baseline_daily_portfolio_returns: Vec<ActionDailyPortfolioReturnV1>,
    candidate_daily_portfolio_returns: Vec<ActionDailyPortfolioReturnV1>,
    baseline_arms: Vec<ActionArmPortfolioIntervalV1>,
    candidate_arms: Vec<ActionArmPortfolioIntervalV1>,
    blockers: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ActionArmPortfolioIntervalV1 {
    schema_version: u32,
    arm_id: String,
    arm_role: String,
    action_sha256: String,
    assignment_ids: Vec<String>,
    symbol: String,
    strategy: String,
    /// Exact catalogue identity from the source action assignment. Empty on
    /// legacy rows, which Learning treats as non-matching evidence.
    #[serde(default)]
    catalogue_id: String,
    detector_id: String,
    detector_version: String,
    #[serde(default)]
    variant_id: String,
    parameter_digest: String,
    context_hash: String,
    direction: Option<String>,
    risk_cap_usd: f64,
    notional_cap_usd: f64,
    assignment_source_epochs: Vec<String>,
    assignment_source_cursors: Vec<u64>,
    interval_start_utc_ms: Option<u64>,
    interval_end_utc_ms: u64,
    opening_position_quantity: Option<f64>,
    closing_position_quantity: Option<f64>,
    fill_count: usize,
    reconciled_fill_count: usize,
    known_fee_count: usize,
    paper_exchange_fee_match_count: usize,
    synthetic: bool,
    action_cashflow_complete_count: usize,
    action_cashflow_usd: Option<f64>,
    capital_basis: String,
    opening_equity_usd: Option<f64>,
    closing_equity_usd: Option<f64>,
    period_net_pnl_usd: Option<f64>,
    portfolio_return_percent: Option<f64>,
    daily_start_utc_ms: Option<u64>,
    daily_start_equity_usd: Option<f64>,
    daily_return_percent: Option<f64>,
    position_mark_evidence: Option<ActionPositionMarkEvidenceV1>,
    fill_evidence: Vec<ActionArmFillEvidenceV1>,
    /// The arm cash book is rebuilt from durable per-fill currency legs and
    /// valued with sourced checkpoint FX. It is separate from account cash.
    opening_cash_usd: Option<f64>,
    closing_cash_usd: Option<f64>,
    opening_cash_balances_by_currency: BTreeMap<String, f64>,
    cash_balances_by_currency: BTreeMap<String, f64>,
    opening_fx_rates_usd_by_currency: BTreeMap<String, f64>,
    fx_rates_usd_by_currency: BTreeMap<String, f64>,
    fx_rates_updated_at_by_currency: BTreeMap<String, u64>,
    opening_fx_source_record_ids_by_currency: BTreeMap<String, String>,
    fx_source_record_ids_by_currency: BTreeMap<String, String>,
    opening_position_mark_evidence: Option<ActionPositionMarkEvidenceV1>,
    daily_portfolio_returns: Vec<ActionDailyPortfolioReturnV1>,
    flat_days_utc: Vec<String>,
    source_epoch: Option<String>,
    source_cursor_start: Option<u64>,
    source_cursor_end: Option<u64>,
    source_record_ids: Vec<String>,
    complete: bool,
    blockers: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ActionPositionMarkEvidenceV1 {
    symbol: String,
    signed_quantity: f64,
    executable_close_price: f64,
    fx_rate_usd: f64,
    source_system: String,
    source_epoch: String,
    source_cursor: u64,
    source_record_id: String,
    source_timestamp_utc_ms: u64,
    fx_source_epoch: String,
    fx_source_cursor: u64,
    fx_source_record_id: String,
    fx_source_timestamp_utc_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ActionArmFillEvidenceV1 {
    fill_id: Option<String>,
    pm_ingested_at_utc_ms: u64,
    paper_exchange_recorded_at_utc_ms: Option<u64>,
    timestamp_utc_ms: u64,
    side: String,
    quantity: f64,
    execution_price: f64,
    fee: Option<f64>,
    fee_currency: Option<String>,
    paper_exchange_fee_amount: Option<f64>,
    paper_exchange_fee_currency: Option<String>,
    paper_exchange_fee_schedule_id: Option<String>,
    paper_exchange_fee_schedule_version: Option<String>,
    slippage: Option<f64>,
    slippage_bps: Option<f64>,
    paper_exchange_source_epoch: Option<String>,
    paper_exchange_source_cursor: Option<u64>,
    paper_exchange_execution_id: Option<String>,
    paper_exchange_source_match_complete: bool,
    paper_exchange_settled_receipt_available: bool,
    settled_execution_evidence: Option<serde_json::Value>,
    action_fill_cashflow_evidence: Option<ActionFillCashflowEvidenceV1>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ActionDailyPortfolioReturnV1 {
    utc_day: String,
    baseline_return_pct: Option<f64>,
    candidate_return_pct: Option<f64>,
    baseline_flat: Option<bool>,
    candidate_flat: Option<bool>,
    daily_net_pnl_usd: Option<f64>,
    daily_capital_usd: Option<f64>,
    source_record_ids: Vec<String>,
    complete: bool,
    blockers: Vec<String>,
}

fn action_arm_authorized_capital(trades: &[&PositionTrade], as_of_utc_ms: u64) -> Option<f64> {
    let mut authorized_capital: Option<f64> = None;
    for trade in trades {
        let Some(lineage) = trade.action_arm_lineage.as_ref() else {
            return None;
        };
        if lineage.assigned_at_utc_ms > as_of_utc_ms {
            continue;
        }
        if !lineage.notional_cap_usd.is_finite() || lineage.notional_cap_usd <= 0.0 {
            return None;
        }
        if let Some(prior) = authorized_capital {
            // The paired action receives one stable existing allocator budget.
            // Repeated opportunities reuse that pool; assignment rows must not
            // multiply the same capital cap.
            if (prior - lineage.notional_cap_usd).abs() > 1e-8 {
                return None;
            }
        } else {
            authorized_capital = Some(lineage.notional_cap_usd);
        }
    }
    authorized_capital.or(Some(0.0))
}

fn action_fill_timestamp_utc_ms(trade: &PositionTrade) -> u64 {
    trade
        .paper_exchange_recorded_at_utc_ms
        .unwrap_or(trade.timestamp)
}

fn action_arm_cashflow_usd(trades: &[&PositionTrade], as_of_utc_ms: u64) -> Option<f64> {
    let mut cashflow_usd = 0.0;
    for trade in trades
        .iter()
        .filter(|trade| action_fill_timestamp_utc_ms(trade) <= as_of_utc_ms)
    {
        let evidence = trade.action_fill_cashflow_evidence.as_ref()?;
        if !evidence.complete
            || evidence.synthetic
            || evidence.fill_id != trade.fill_id.as_deref()?
            || trade.paper_exchange_recorded_at_utc_ms != Some(evidence.fill_timestamp_utc_ms)
        {
            return None;
        }
        for leg in evidence
            .cash_legs
            .iter()
            .filter(|leg| matches!(leg.kind.as_str(), "quote_consideration" | "fee"))
        {
            let mark = evidence
                .fx_marks
                .iter()
                .find(|mark| mark.currency.eq_ignore_ascii_case(&leg.currency))?;
            if mark.synthetic
                || mark.source_timestamp_utc_ms > trade.timestamp
                || mark.source_record_id.trim().is_empty()
                || !mark.rate_usd.is_finite()
                || mark.rate_usd <= 0.0
            {
                return None;
            }
            cashflow_usd += leg.amount * mark.rate_usd;
        }
    }
    cashflow_usd.is_finite().then_some(cashflow_usd)
}

fn action_arm_cash_balances_by_currency(
    trades: &[&PositionTrade],
    as_of_utc_ms: u64,
) -> Option<BTreeMap<String, f64>> {
    let mut balances = BTreeMap::<String, f64>::new();
    for trade in trades {
        let lineage = trade.action_arm_lineage.as_ref()?;
        if lineage.assigned_at_utc_ms <= as_of_utc_ms {
            if !lineage.notional_cap_usd.is_finite() || lineage.notional_cap_usd <= 0.0 {
                return None;
            }
        }
        let fill_timestamp = action_fill_timestamp_utc_ms(trade);
        if fill_timestamp > as_of_utc_ms {
            continue;
        }
        let evidence = trade.action_fill_cashflow_evidence.as_ref()?;
        if !evidence.complete
            || evidence.synthetic
            || evidence.fill_id != trade.fill_id.as_deref()?
            || trade.paper_exchange_recorded_at_utc_ms != Some(evidence.fill_timestamp_utc_ms)
        {
            return None;
        }
        for leg in evidence
            .cash_legs
            .iter()
            .filter(|leg| leg.kind != "base_asset")
        {
            if !leg.amount.is_finite() || leg.currency.trim().is_empty() {
                return None;
            }
            *balances
                .entry(leg.currency.to_ascii_uppercase())
                .or_default() += leg.amount;
        }
    }
    let authorized_capital = action_arm_authorized_capital(trades, as_of_utc_ms)?;
    *balances.entry("USD".to_owned()).or_default() += authorized_capital;
    balances
        .values()
        .all(|amount| amount.is_finite())
        .then_some(balances)
}

fn action_cash_balances_usd(
    balances: &BTreeMap<String, f64>,
    rates_usd: &BTreeMap<String, f64>,
    rates_updated_at: &BTreeMap<String, u64>,
    source_record_ids: &BTreeMap<String, String>,
    as_of_utc_ms: u64,
) -> Option<(f64, BTreeMap<String, f64>, BTreeMap<String, String>)> {
    let mut valued = 0.0;
    let mut used_rates = BTreeMap::new();
    let mut used_source_ids = BTreeMap::new();
    for (currency, amount) in balances {
        let (rate, source_id) = if currency.eq_ignore_ascii_case("USD") {
            (1.0, format!("fixed-usd-parity:{as_of_utc_ms}"))
        } else {
            let rate = *rates_usd.get(currency)?;
            let timestamp = *rates_updated_at.get(currency)?;
            let source_id = source_record_ids.get(currency)?.clone();
            if timestamp == 0
                || timestamp > as_of_utc_ms
                || as_of_utc_ms.saturating_sub(timestamp)
                    > USD_RATE_STREAM_MAX_AGE.as_millis() as u64
                || source_id.trim().is_empty()
            {
                return None;
            }
            (rate, source_id)
        };
        let value = amount * rate;
        if !amount.is_finite() || !rate.is_finite() || rate <= 0.0 || !value.is_finite() {
            return None;
        }
        valued += value;
        used_rates.insert(currency.clone(), rate);
        used_source_ids.insert(currency.clone(), source_id);
    }
    valued
        .is_finite()
        .then_some((valued, used_rates, used_source_ids))
}

fn action_arm_signed_quantity(trades: &[&PositionTrade], as_of_utc_ms: u64) -> f64 {
    trades
        .iter()
        .filter(|trade| action_fill_timestamp_utc_ms(trade) <= as_of_utc_ms)
        .map(|trade| {
            if matches!(trade.side, TradeSide::Buy) {
                trade.quantity.abs()
            } else {
                -trade.quantity.abs()
            }
        })
        .sum()
}

fn action_position_mark_evidence(
    symbol: &str,
    signed_quantity: f64,
    valuations: &[PositionValuationEvidenceV1],
    as_of_utc_ms: u64,
) -> Option<ActionPositionMarkEvidenceV1> {
    if signed_quantity.abs() <= EPSILON {
        return None;
    }
    let valuation = valuations.iter().find(|row| row.symbol == symbol)?;
    let quote_currency = symbol.split_once('-').map(|(_, quote)| quote)?;
    let (source_epoch, source_cursor, source_record_id, fx_source_record_id) = (
        valuation.mark_source_epoch.as_str(),
        valuation.mark_source_cursor,
        valuation.mark_source_record_id.as_str(),
        valuation.fx_source_record_id.as_str(),
    );
    let executable_close_price = if signed_quantity > 0.0 {
        valuation.mark_bid?
    } else {
        valuation.mark_ask?
    };
    if source_epoch.is_empty()
        || source_cursor == 0
        || valuation.mark_source_system != "paper_exchange.market_data_cache"
        || source_record_id != format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}")
        || fx_source_record_id.is_empty()
        || valuation.mark_updated_at_utc_ms > as_of_utc_ms
        || as_of_utc_ms.saturating_sub(valuation.mark_updated_at_utc_ms)
            > MARKET_MARK_EVIDENCE_FRESHNESS_MS
        || valuation.fx_updated_at_utc_ms > valuation.mark_updated_at_utc_ms
        || (quote_currency.eq_ignore_ascii_case("USD")
            && !fx_source_record_id.starts_with("fixed-usd-parity:"))
        || (!quote_currency.eq_ignore_ascii_case("USD")
            && fx_source_record_id
                != format!("{quote_currency}-USD:{}", valuation.fx_updated_at_utc_ms))
        || !executable_close_price.is_finite()
        || executable_close_price <= 0.0
        || !valuation.fx_rate_usd.is_finite()
        || valuation.fx_rate_usd <= 0.0
    {
        return None;
    }
    Some(ActionPositionMarkEvidenceV1 {
        symbol: symbol.to_owned(),
        signed_quantity,
        executable_close_price,
        fx_rate_usd: valuation.fx_rate_usd,
        source_system: valuation.mark_source_system.clone(),
        source_epoch: source_epoch.to_owned(),
        source_cursor,
        source_record_id: source_record_id.to_owned(),
        source_timestamp_utc_ms: valuation.mark_updated_at_utc_ms,
        fx_source_epoch: "position-manager-cached-usd-fx:v1".to_owned(),
        fx_source_cursor: valuation.fx_updated_at_utc_ms,
        fx_source_record_id: fx_source_record_id.to_owned(),
        fx_source_timestamp_utc_ms: valuation.fx_updated_at_utc_ms,
    })
}

fn action_equity_usd(
    authorized_capital_usd: Option<f64>,
    cashflow_usd: Option<f64>,
    signed_quantity: f64,
    position_mark: Option<&ActionPositionMarkEvidenceV1>,
) -> Option<f64> {
    let capital = authorized_capital_usd?;
    let cashflow = cashflow_usd?;
    let position_value = if signed_quantity.abs() <= EPSILON {
        0.0
    } else {
        let mark = position_mark?;
        if (mark.signed_quantity - signed_quantity).abs() > 1e-8 {
            return None;
        }
        signed_quantity * mark.executable_close_price * mark.fx_rate_usd
    };
    let equity = capital + cashflow + position_value;
    (equity.is_finite() && equity >= 0.0).then_some(equity)
}

fn build_action_scoped_portfolio_evidence(
    trades: &[PositionTrade],
    ledger_epoch: Option<&str>,
    source_cursor_start: Option<u64>,
    source_cursor_end: u64,
    interval_start_utc_ms: Option<u64>,
    interval_end_utc_ms: u64,
    current_position_valuations: &[PositionValuationEvidenceV1],
    previous_action_evidence: Option<&ActionScopedPortfolioEvidenceV1>,
    current_fx_rates_usd: &BTreeMap<String, f64>,
    current_fx_rates_updated_at: &BTreeMap<String, u64>,
    current_fx_source_record_ids: &BTreeMap<String, String>,
) -> ActionScopedPortfolioEvidenceV1 {
    const MAX_ACTION_COMPARISONS: usize = 256;
    const MAX_ARMS_PER_COMPARISON: usize = 128;
    const MAX_FILL_EVIDENCE_PER_ARM: usize = 128;
    const MAX_SOURCE_RECORD_IDS: usize = 4_096;
    // A comparison is a candidate family over many source opportunities, not
    // one row per event. Keep source event/cluster membership inside the
    // comparison projection so Learning can assess the complete action
    // portfolio across its observed days.
    type ComparisonKey = (String, String, String, u64, String);
    type ArmKey = (String, String, String, String, String, String);

    let mut blockers = Vec::new();
    let mut comparisons = BTreeMap::<ComparisonKey, Vec<&PositionTrade>>::new();
    let mut source_record_ids = BTreeSet::new();
    let mut source_record_ids_truncated = false;
    let mut attributed_fill_count = 0usize;
    for trade in trades {
        let Some(lineage) = trade.action_arm_lineage.as_ref() else {
            continue;
        };
        attributed_fill_count += 1;
        if source_record_ids.len() < MAX_SOURCE_RECORD_IDS {
            if let Some(id) = trade.fill_id.as_ref().filter(|id| !id.trim().is_empty()) {
                source_record_ids.insert(id.clone());
            }
        } else if trade
            .fill_id
            .as_ref()
            .is_some_and(|id| !source_record_ids.contains(id))
        {
            source_record_ids_truncated = true;
        }
        if source_record_ids.len() < MAX_SOURCE_RECORD_IDS {
            if let Some(id) = trade.paper_exchange_execution_id.as_ref() {
                source_record_ids.insert(id.clone());
            }
        } else if trade
            .paper_exchange_execution_id
            .as_ref()
            .is_some_and(|id| !source_record_ids.contains(id))
        {
            source_record_ids_truncated = true;
        }
        let key = (
            lineage.family.clone(),
            lineage.comparison_id.clone(),
            lineage.profile_id.clone(),
            lineage.profile_version,
            lineage.source_profile_hash.clone(),
        );
        comparisons.entry(key).or_default().push(trade);
    }
    if attributed_fill_count == 0 {
        blockers.push("action_arm_lineage_missing_from_existing_pm_fill_rows".to_owned());
        blockers
            .push("action_assignment_nonfill_abstention_and_flat_census_unavailable".to_owned());
    } else if attributed_fill_count < trades.len() {
        blockers.push(
            "action_assignment_census_contains_unattributed_legacy_or_other_fills".to_owned(),
        );
    }

    if comparisons.len() > MAX_ACTION_COMPARISONS {
        blockers.push("action_comparison_projection_truncated".to_owned());
    }
    if source_record_ids_truncated {
        blockers.push("action_source_record_id_projection_truncated".to_owned());
    }
    let mut output = Vec::new();
    for (key, comparison_trades) in comparisons.into_iter().take(MAX_ACTION_COMPARISONS) {
        let mut comparison_blockers = Vec::new();
        let mut arms = BTreeMap::<ArmKey, Vec<&PositionTrade>>::new();
        for trade in comparison_trades.iter().copied() {
            let lineage = trade.action_arm_lineage.as_ref().expect("grouped lineage");
            let arm_key = (
                lineage.arm_id.clone(),
                lineage.arm_role.clone(),
                lineage.action_sha256.clone(),
                lineage.symbol.clone(),
                lineage.strategy.clone(),
                lineage.detector_id.clone(),
            );
            arms.entry(arm_key).or_default().push(trade);
            for reason in lineage.completeness_blockers(action_fill_timestamp_utc_ms(trade)) {
                comparison_blockers.push(reason);
            }
            if trade
                .action_arm_lineage
                .as_ref()
                .is_some_and(|lineage| lineage.symbol != trade.symbol)
            {
                comparison_blockers.push("action_arm_lineage_symbol_mismatch".to_owned());
            }
        }
        if arms.len() > MAX_ARMS_PER_COMPARISON {
            comparison_blockers.push("action_arm_projection_truncated".to_owned());
        }
        let mut baseline_arms = Vec::new();
        let mut candidate_arms = Vec::new();
        for ((arm_id, role, action_sha256, _symbol, _strategy, _detector_id), arm_trades) in
            arms.into_iter().take(MAX_ARMS_PER_COMPARISON)
        {
            let first = arm_trades[0]
                .action_arm_lineage
                .as_ref()
                .expect("grouped lineage")
                .clone();
            let mut arm_blockers = Vec::new();
            let mut evidence_rows = Vec::with_capacity(arm_trades.len());
            let mut interval_open_quantity = 0.0;
            let mut source_cursors = BTreeSet::new();
            let mut assignment_source_epochs = BTreeSet::new();
            let mut assignment_source_cursors = BTreeSet::new();
            let mut assignment_ids = BTreeSet::new();
            let mut fill_ids = BTreeSet::new();
            let mut reconciled_fill_count = 0usize;
            let mut known_fee_count = 0usize;
            let mut paper_exchange_fee_match_count = 0usize;
            let mut action_cashflow_complete_count = 0usize;
            let mut action_cashflow_usd = 0.0;
            let mut synthetic = false;
            let mut fill_count = 0usize;
            let mut identity_consistent = true;
            for trade in &arm_trades {
                fill_count += 1;
                let lineage = trade.action_arm_lineage.as_ref().expect("grouped lineage");
                let fill_timestamp_utc_ms = action_fill_timestamp_utc_ms(trade);
                arm_blockers.extend(lineage.completeness_blockers(fill_timestamp_utc_ms));
                if trade.paper_exchange_recorded_at_utc_ms.is_none() {
                    arm_blockers.push("paper_exchange_recorded_at_timestamp_missing".to_owned());
                }
                synthetic |= lineage.synthetic;
                assignment_ids.insert(lineage.assignment_id.clone());
                assignment_source_epochs.insert(lineage.source_epoch.clone());
                assignment_source_cursors.insert(lineage.source_cursor);
                if lineage.action_sha256 != action_sha256
                    || lineage.arm_id != arm_id
                    || lineage.arm_role != role
                    || lineage.symbol != first.symbol
                    || lineage.strategy != first.strategy
                    || lineage.catalogue_id != first.catalogue_id
                    || lineage.detector_id != first.detector_id
                    || lineage.detector_version != first.detector_version
                    || lineage.variant_id != first.variant_id
                    || lineage.parameter_digest != first.parameter_digest
                    || lineage.context_hash != first.context_hash
                    || lineage.direction != first.direction
                    || lineage.risk_cap_usd != first.risk_cap_usd
                    || lineage.notional_cap_usd != first.notional_cap_usd
                {
                    identity_consistent = false;
                }
                if let Some(sequence) = trade.fill_id.as_deref().and_then(|id| {
                    ledger_epoch.and_then(|epoch| canonical_fill_sequence(id, epoch))
                }) {
                    source_cursors.insert(sequence);
                }
                if let Some(fill_id) = trade.fill_id.clone() {
                    fill_ids.insert(fill_id);
                }
                let signed_quantity = if matches!(&trade.side, TradeSide::Buy) {
                    trade.quantity.abs()
                } else {
                    -trade.quantity.abs()
                };
                if interval_start_utc_ms.is_some_and(|start| fill_timestamp_utc_ms < start) {
                    interval_open_quantity += signed_quantity;
                }
                let reconciled = trade.paper_exchange_source_complete == Some(true)
                    && trade
                        .paper_exchange_source_epoch
                        .as_deref()
                        .is_some_and(|v| !v.is_empty())
                    && trade.paper_exchange_source_cursor.is_some_and(|v| v > 0)
                    && trade
                        .paper_exchange_execution_id
                        .as_deref()
                        .is_some_and(|v| !v.is_empty());
                reconciled_fill_count += usize::from(reconciled);
                known_fee_count +=
                    usize::from(trade.fee_known && !trade.fee_currency.trim().is_empty());
                let paper_fee_matches = trade.fee_known
                    && trade
                        .paper_exchange_fee_amount
                        .is_some_and(|fee| fee.is_finite() && (fee - trade.fee).abs() <= 1e-8)
                    && trade
                        .paper_exchange_fee_currency
                        .as_deref()
                        .is_some_and(|currency| currency.eq_ignore_ascii_case(&trade.fee_currency));
                paper_exchange_fee_match_count += usize::from(paper_fee_matches);
                let action_cashflow = trade.action_fill_cashflow_evidence.as_ref();
                let action_cashflow_eligible = action_cashflow.is_some_and(|evidence| {
                    let lineage_matches = evidence.family == lineage.family
                        && evidence.comparison_id == lineage.comparison_id
                        && evidence.arm_id == lineage.arm_id
                        && evidence.arm_role == lineage.arm_role
                        && evidence.action_sha256 == lineage.action_sha256
                        && evidence.assignment_id == lineage.assignment_id
                        && evidence.fill_id == trade.fill_id.as_deref().unwrap_or_default()
                        && evidence.fill_timestamp_utc_ms
                            == trade.paper_exchange_recorded_at_utc_ms.unwrap_or_default()
                        && evidence.symbol == trade.symbol
                        && evidence.quantity == trade.quantity
                        && evidence.execution_price == trade.execution_price
                        && evidence.fill_timestamp_utc_ms == trade.timestamp;
                    if !lineage_matches || !evidence.complete || evidence.synthetic {
                        return false;
                    }
                    let quote_cash = evidence
                        .cash_legs
                        .iter()
                        .filter(|leg| leg.kind == "quote_consideration")
                        .map(|leg| {
                            evidence
                                .fx_marks
                                .iter()
                                .find(|mark| mark.currency.eq_ignore_ascii_case(&leg.currency))
                                .map(|mark| leg.amount * mark.rate_usd)
                        })
                        .collect::<Option<Vec<_>>>();
                    let fee_cash = evidence
                        .cash_legs
                        .iter()
                        .filter(|leg| leg.kind == "fee")
                        .map(|leg| {
                            evidence
                                .fx_marks
                                .iter()
                                .find(|mark| mark.currency.eq_ignore_ascii_case(&leg.currency))
                                .map(|mark| leg.amount * mark.rate_usd)
                        })
                        .collect::<Option<Vec<_>>>();
                    match quote_cash.zip(fee_cash) {
                        Some((quote_cash, fee_cash)) => {
                            action_cashflow_usd += quote_cash.into_iter().sum::<f64>()
                                + fee_cash.into_iter().sum::<f64>();
                            true
                        }
                        None => false,
                    }
                });
                action_cashflow_complete_count += usize::from(action_cashflow_eligible);
                if evidence_rows.len() < MAX_FILL_EVIDENCE_PER_ARM {
                    evidence_rows.push(ActionArmFillEvidenceV1 {
                        fill_id: trade.fill_id.clone(),
                        pm_ingested_at_utc_ms: trade.timestamp,
                        paper_exchange_recorded_at_utc_ms: trade.paper_exchange_recorded_at_utc_ms,
                        timestamp_utc_ms: fill_timestamp_utc_ms,
                        side: if matches!(&trade.side, TradeSide::Buy) {
                            "buy"
                        } else {
                            "sell"
                        }
                        .to_owned(),
                        quantity: trade.quantity,
                        execution_price: trade.execution_price,
                        fee: trade.fee_known.then_some(trade.fee),
                        fee_currency: trade.fee_known.then(|| trade.fee_currency.clone()),
                        paper_exchange_fee_amount: trade.paper_exchange_fee_amount,
                        paper_exchange_fee_currency: trade.paper_exchange_fee_currency.clone(),
                        paper_exchange_fee_schedule_id: trade
                            .paper_exchange_fee_schedule_id
                            .clone(),
                        paper_exchange_fee_schedule_version: trade
                            .paper_exchange_fee_schedule_version
                            .clone(),
                        slippage: trade.slippage,
                        slippage_bps: trade.slippage_bps,
                        paper_exchange_source_epoch: trade.paper_exchange_source_epoch.clone(),
                        paper_exchange_source_cursor: trade.paper_exchange_source_cursor,
                        paper_exchange_execution_id: trade.paper_exchange_execution_id.clone(),
                        paper_exchange_source_match_complete: reconciled,
                        paper_exchange_settled_receipt_available: trade
                            .paper_exchange_settled_execution_evidence
                            .is_some(),
                        settled_execution_evidence: trade
                            .paper_exchange_settled_execution_evidence
                            .clone(),
                        action_fill_cashflow_evidence: action_cashflow.cloned(),
                    });
                }
            }
            let previous_arm = previous_action_evidence
                .into_iter()
                .flat_map(|evidence| evidence.comparisons.iter())
                .filter(|comparison| {
                    comparison.family == key.0
                        && comparison.comparison_id == key.1
                        && comparison.profile_id == key.2
                        && comparison.profile_version == key.3
                        && comparison.source_profile_hash == key.4
                })
                .flat_map(|comparison| {
                    comparison
                        .baseline_arms
                        .iter()
                        .chain(comparison.candidate_arms.iter())
                })
                .find(|arm| {
                    arm.arm_id == arm_id
                        && arm.arm_role == role
                        && arm.action_sha256 == action_sha256
                        && arm.symbol == first.symbol
                        && arm.strategy == first.strategy
                        && arm.detector_id == first.detector_id
                });
            let opening_capital =
                action_arm_authorized_capital(&arm_trades, interval_start_utc_ms.unwrap_or(0));
            let closing_capital = action_arm_authorized_capital(&arm_trades, interval_end_utc_ms);
            let opening_cashflow =
                interval_start_utc_ms.map(|start| action_arm_cashflow_usd(&arm_trades, start));
            let closing_cashflow = action_arm_cashflow_usd(&arm_trades, interval_end_utc_ms);
            let opening_quantity = interval_start_utc_ms
                .map(|start| action_arm_signed_quantity(&arm_trades, start))
                .unwrap_or_default();
            let closing_quantity = action_arm_signed_quantity(&arm_trades, interval_end_utc_ms);
            let pre_interval_fills_exist = interval_start_utc_ms
                .is_some_and(|start| arm_trades.iter().any(|trade| trade.timestamp < start));
            let opening_cash_balances_by_currency = if let Some(previous) = previous_arm {
                Some(previous.cash_balances_by_currency.clone())
            } else if pre_interval_fills_exist {
                None
            } else {
                interval_start_utc_ms
                    .and_then(|start| action_arm_cash_balances_by_currency(&arm_trades, start))
            };
            let opening_cash_usd = if let Some(previous) = previous_arm {
                (previous.complete
                    && previous.interval_end_utc_ms <= interval_start_utc_ms.unwrap_or_default())
                .then_some(previous.closing_cash_usd)
                .flatten()
            } else if !pre_interval_fills_exist {
                opening_capital
            } else {
                None
            };
            let closing_cash_balances_by_currency =
                action_arm_cash_balances_by_currency(&arm_trades, interval_end_utc_ms);
            let (closing_cash_usd, closing_cash_fx_rates, closing_cash_fx_source_ids) =
                closing_cash_balances_by_currency
                    .as_ref()
                    .and_then(|balances| {
                        action_cash_balances_usd(
                            balances,
                            current_fx_rates_usd,
                            current_fx_rates_updated_at,
                            current_fx_source_record_ids,
                            interval_end_utc_ms,
                        )
                    })
                    .map(|(value, rates, ids)| (Some(value), rates, ids))
                    .unwrap_or((None, BTreeMap::new(), BTreeMap::new()));
            if opening_cash_usd.is_none() {
                arm_blockers.push("action_opening_cash_fx_checkpoint_missing".to_owned());
            }
            if closing_cash_usd.is_none() {
                arm_blockers.push("action_closing_cash_fx_checkpoint_missing".to_owned());
            }
            let opening_mark = interval_start_utc_ms.and_then(|start| {
                previous_arm
                    .filter(|arm| arm.interval_end_utc_ms <= start)
                    .and_then(|arm| arm.position_mark_evidence.clone())
                    .or_else(|| {
                        (opening_quantity.abs() <= EPSILON)
                            .then_some(None)
                            .flatten()
                    })
            });
            let closing_mark = action_position_mark_evidence(
                &first.symbol,
                closing_quantity,
                current_position_valuations,
                interval_end_utc_ms,
            );
            let opening_equity_usd = action_equity_usd(
                opening_cash_usd,
                Some(0.0),
                opening_quantity,
                opening_mark.as_ref(),
            );
            let closing_equity_usd = action_equity_usd(
                closing_cash_usd,
                Some(0.0),
                closing_quantity,
                closing_mark.as_ref(),
            );
            let assigned_capital_during_interval = closing_capital
                .zip(opening_capital)
                .map(|(closing, opening)| closing - opening);
            let period_net_pnl_usd = closing_equity_usd
                .zip(opening_equity_usd)
                .zip(assigned_capital_during_interval)
                .map(|((closing, opening), contribution)| closing - opening - contribution)
                .filter(|value| value.is_finite());
            let period_return_denominator = opening_equity_usd
                .filter(|value| value.is_finite() && *value > 0.0)
                .or(assigned_capital_during_interval
                    .filter(|value| value.is_finite() && *value > 0.0));
            let portfolio_return_percent = period_net_pnl_usd
                .zip(period_return_denominator)
                .map(|(pnl, capital)| pnl / capital * 100.0)
                .filter(|value| value.is_finite());
            let day_start_utc_ms = interval_end_utc_ms / 86_400_000 * 86_400_000;
            let previous_daily_start = previous_arm
                .filter(|arm| arm.daily_start_utc_ms == Some(day_start_utc_ms))
                .and_then(|arm| arm.daily_start_equity_usd);
            let daily_start_equity_usd = previous_daily_start.or(opening_equity_usd);
            let daily_open_capital =
                action_arm_authorized_capital(&arm_trades, day_start_utc_ms.saturating_sub(1));
            let daily_capital_contributions = match (daily_open_capital, closing_capital) {
                (Some(opening), Some(closing)) if opening <= EPSILON => closing,
                (Some(_), Some(_)) => 0.0,
                _ => f64::NAN,
            };
            let daily_net_pnl_usd = closing_equity_usd
                .zip(daily_start_equity_usd)
                .map(|(closing, opening)| closing - opening - daily_capital_contributions)
                .filter(|value| value.is_finite());
            let daily_return_percent = daily_net_pnl_usd
                .zip(daily_start_equity_usd)
                .map(|(pnl, opening)| {
                    let capital = opening + daily_capital_contributions;
                    (capital > 0.0).then_some(pnl / capital * 100.0)
                })
                .flatten()
                .filter(|value| value.is_finite());
            let daily_capital_usd = daily_start_equity_usd
                .map(|opening| opening + daily_capital_contributions)
                .filter(|capital| capital.is_finite() && *capital > 0.0);
            if !opening_cashflow.flatten().is_some_and(f64::is_finite)
                || !closing_cashflow.is_some_and(f64::is_finite)
            {
                arm_blockers.push("action_fill_cashflow_or_point_in_time_fx_incomplete".to_owned());
            }
            if closing_quantity.abs() > EPSILON && closing_mark.is_none() {
                arm_blockers.push("action_position_executable_mark_or_fx_missing".to_owned());
            }
            if opening_quantity.abs() > EPSILON && opening_mark.is_none() {
                arm_blockers.push("action_opening_position_mark_missing".to_owned());
            }
            let mut daily_source_ids = BTreeSet::new();
            daily_source_ids.extend(closing_cash_fx_source_ids.values().cloned());
            if let Some(epoch) = ledger_epoch.filter(|epoch| !epoch.is_empty()) {
                daily_source_ids.insert(format!(
                    "position-manager-portfolio-interval:v1:{epoch}:{source_cursor_end}"
                ));
            }
            for mark in opening_mark.iter().chain(closing_mark.iter()) {
                daily_source_ids.insert(mark.source_record_id.clone());
                daily_source_ids.insert(mark.fx_source_record_id.clone());
            }
            for trade in &arm_trades {
                let fill_timestamp = action_fill_timestamp_utc_ms(trade);
                if fill_timestamp >= day_start_utc_ms && fill_timestamp <= interval_end_utc_ms {
                    if let Some(id) = trade.fill_id.as_ref() {
                        daily_source_ids.insert(id.clone());
                    }
                    if let Some(evidence) = trade.action_fill_cashflow_evidence.as_ref() {
                        daily_source_ids.extend(
                            evidence
                                .fx_marks
                                .iter()
                                .map(|mark| mark.source_record_id.clone()),
                        );
                    }
                }
            }
            let had_fill_during_day = arm_trades.iter().any(|trade| {
                let fill_timestamp = action_fill_timestamp_utc_ms(trade);
                fill_timestamp >= day_start_utc_ms && fill_timestamp <= interval_end_utc_ms
            });
            let flat_for_full_day = opening_quantity.abs() <= EPSILON
                && closing_quantity.abs() <= EPSILON
                && !had_fill_during_day
                && daily_capital_contributions == 0.0;
            let daily_source_ids_truncated = daily_source_ids.len() > MAX_SOURCE_RECORD_IDS;
            let mut daily_row = ActionDailyPortfolioReturnV1 {
                utc_day: (day_start_utc_ms / 86_400_000).to_string(),
                baseline_return_pct: (role == "baseline")
                    .then_some(daily_return_percent)
                    .flatten(),
                candidate_return_pct: (role == "candidate")
                    .then_some(daily_return_percent)
                    .flatten(),
                baseline_flat: (role == "baseline").then_some(flat_for_full_day),
                candidate_flat: (role == "candidate").then_some(flat_for_full_day),
                daily_net_pnl_usd,
                daily_capital_usd,
                source_record_ids: daily_source_ids
                    .iter()
                    .take(MAX_SOURCE_RECORD_IDS)
                    .cloned()
                    .collect(),
                complete: false,
                blockers: {
                    let mut reasons = arm_blockers.clone();
                    if daily_return_percent.is_none() {
                        reasons.push("action_daily_equity_or_denominator_unavailable".to_owned());
                    }
                    if daily_source_ids_truncated || daily_source_ids.is_empty() {
                        reasons.push("action_daily_source_record_coverage_incomplete".to_owned());
                    }
                    reasons.push("action_utc_day_observation_in_progress".to_owned());
                    reasons.sort();
                    reasons.dedup();
                    reasons
                },
            };
            if !identity_consistent {
                arm_blockers.push("mismatched_action_identity_within_arm".to_owned());
            }
            if reconciled_fill_count != fill_count {
                arm_blockers.push("paper_exchange_exact_fill_reconciliation_incomplete".to_owned());
            }
            if known_fee_count != fill_count {
                arm_blockers.push("fill_fee_or_fee_currency_unknown".to_owned());
            }
            if paper_exchange_fee_match_count != fill_count {
                arm_blockers
                    .push("pm_fee_not_exactly_matched_to_paper_exchange_fee_evidence".to_owned());
            }
            if action_cashflow_complete_count != fill_count {
                arm_blockers.push("action_fill_cashflow_or_point_in_time_fx_incomplete".to_owned());
            }
            if fill_count != evidence_rows.len() {
                arm_blockers.push("action_arm_fill_evidence_truncated".to_owned());
            }
            if source_cursors.len() != fill_count {
                arm_blockers.push("pm_fill_source_cursor_missing_or_mismatched".to_owned());
            }
            let mut arm_record_ids = fill_ids.into_iter().collect::<Vec<_>>();
            for row in &evidence_rows {
                if let Some(id) = row.paper_exchange_execution_id.as_ref() {
                    arm_record_ids.push(id.clone());
                }
                if let Some(evidence) = row.action_fill_cashflow_evidence.as_ref() {
                    arm_record_ids.extend(
                        evidence
                            .fx_marks
                            .iter()
                            .map(|mark| mark.source_record_id.clone()),
                    );
                }
            }
            arm_record_ids.sort();
            arm_record_ids.dedup();
            arm_blockers.sort();
            arm_blockers.dedup();
            daily_row.complete = false;
            daily_row.blockers.extend(arm_blockers.iter().cloned());
            daily_row.blockers.sort();
            daily_row.blockers.dedup();
            let opening_fx_rates_usd_by_currency = previous_arm
                .map(|arm| arm.fx_rates_usd_by_currency.clone())
                .unwrap_or_else(|| BTreeMap::from([("USD".to_owned(), 1.0)]));
            let fx_rates_updated_at_by_currency = current_fx_rates_updated_at
                .iter()
                .filter(|(currency, _)| closing_cash_fx_rates.contains_key(*currency))
                .map(|(currency, updated_at)| (currency.clone(), *updated_at))
                .collect();
            let opening_fx_source_record_ids_by_currency = previous_arm
                .map(|arm| arm.fx_source_record_ids_by_currency.clone())
                .unwrap_or_default();
            let mut daily_portfolio_returns = previous_arm
                .map(|arm| arm.daily_portfolio_returns.clone())
                .unwrap_or_default();
            let current_day = day_start_utc_ms / 86_400_000;
            if let Some(last_day) = daily_portfolio_returns.last_mut() {
                let last_day_number = last_day.utc_day.parse::<u64>().ok();
                if last_day_number.is_some_and(|day| day < current_day) {
                    let previous_day_end_ms = last_day_number
                        .unwrap_or_default()
                        .saturating_add(1)
                        .saturating_mul(86_400_000);
                    let checkpoint_near_day_end = previous_arm.is_some_and(|arm| {
                        let mark_boundary_valid = arm
                            .closing_position_quantity
                            .is_none_or(|quantity| quantity.abs() <= EPSILON)
                            || arm.position_mark_evidence.as_ref().is_some_and(|mark| {
                                mark.source_timestamp_utc_ms <= previous_day_end_ms
                                    && previous_day_end_ms
                                        .saturating_sub(mark.source_timestamp_utc_ms)
                                        <= MARKET_MARK_EVIDENCE_FRESHNESS_MS
                            });
                        let cash_fx_boundary_valid = arm
                            .cash_balances_by_currency
                            .iter()
                            .filter(|(currency, amount)| {
                                !currency.eq_ignore_ascii_case("USD") && amount.abs() > EPSILON
                            })
                            .all(|(currency, _)| {
                                arm.fx_rates_updated_at_by_currency
                                    .get(currency)
                                    .is_some_and(|updated_at| {
                                        *updated_at <= previous_day_end_ms
                                            && previous_day_end_ms.saturating_sub(*updated_at)
                                                <= USD_RATE_STREAM_MAX_AGE.as_millis() as u64
                                    })
                            });
                        arm.interval_end_utc_ms <= previous_day_end_ms
                            && previous_day_end_ms.saturating_sub(arm.interval_end_utc_ms) <= 60_000
                            && interval_start_utc_ms
                                .is_some_and(|start| start == arm.interval_end_utc_ms)
                            && interval_end_utc_ms.saturating_sub(previous_day_end_ms) <= 60_000
                            && mark_boundary_valid
                            && cash_fx_boundary_valid
                    });
                    let prior_daily_inputs_complete = last_day
                        .blockers
                        .iter()
                        .all(|reason| reason == "action_utc_day_observation_in_progress");
                    if checkpoint_near_day_end
                        && prior_daily_inputs_complete
                        && last_day
                            .baseline_return_pct
                            .or(last_day.candidate_return_pct)
                            .is_some()
                    {
                        last_day.complete = true;
                        last_day.blockers.clear();
                    } else {
                        last_day.complete = false;
                        last_day.blockers.push(
                            "action_utc_day_close_checkpoint_or_source_coverage_missing".to_owned(),
                        );
                        last_day.blockers.sort();
                        last_day.blockers.dedup();
                    }
                    daily_portfolio_returns.push(daily_row.clone());
                } else if last_day_number == Some(current_day) {
                    *last_day = daily_row.clone();
                } else {
                    daily_portfolio_returns.push(daily_row.clone());
                }
            } else {
                daily_portfolio_returns.push(daily_row.clone());
            }
            if daily_portfolio_returns.len() > 1_000 {
                daily_portfolio_returns.remove(0);
            }
            let mut flat_days_utc = previous_arm
                .map(|arm| arm.flat_days_utc.clone())
                .unwrap_or_default();
            for finalized in daily_portfolio_returns.iter().filter(|row| {
                row.complete
                    && (row.baseline_flat == Some(true) || row.candidate_flat == Some(true))
            }) {
                if !flat_days_utc.contains(&finalized.utc_day) {
                    flat_days_utc.push(finalized.utc_day.clone());
                }
            }
            if flat_days_utc.len() > 1_000 {
                flat_days_utc.remove(0);
            }
            let projection = ActionArmPortfolioIntervalV1 {
                schema_version: 1,
                arm_id,
                arm_role: role.clone(),
                action_sha256,
                assignment_ids: assignment_ids.into_iter().collect(),
                symbol: first.symbol.clone(),
                strategy: first.strategy.clone(),
                catalogue_id: first.catalogue_id.clone(),
                detector_id: first.detector_id.clone(),
                detector_version: first.detector_version.clone(),
                variant_id: first.variant_id.clone(),
                parameter_digest: first.parameter_digest.clone(),
                context_hash: first.context_hash.clone(),
                direction: first.direction.clone(),
                risk_cap_usd: first.risk_cap_usd,
                notional_cap_usd: first.notional_cap_usd,
                assignment_source_epochs: assignment_source_epochs.into_iter().collect(),
                assignment_source_cursors: assignment_source_cursors.into_iter().collect(),
                interval_start_utc_ms,
                interval_end_utc_ms,
                opening_position_quantity: interval_start_utc_ms.map(|_| interval_open_quantity),
                closing_position_quantity: Some(closing_quantity),
                fill_count,
                reconciled_fill_count,
                known_fee_count,
                paper_exchange_fee_match_count,
                synthetic,
                action_cashflow_complete_count,
                action_cashflow_usd: action_cashflow_usd
                    .is_finite()
                    .then_some(action_cashflow_usd),
                fill_evidence: evidence_rows,
                opening_cash_usd,
                closing_cash_usd,
                opening_cash_balances_by_currency: opening_cash_balances_by_currency
                    .unwrap_or_default(),
                cash_balances_by_currency: closing_cash_balances_by_currency.unwrap_or_default(),
                opening_fx_rates_usd_by_currency,
                fx_rates_usd_by_currency: closing_cash_fx_rates,
                fx_rates_updated_at_by_currency,
                opening_fx_source_record_ids_by_currency,
                fx_source_record_ids_by_currency: closing_cash_fx_source_ids,
                capital_basis: "shared_action_authorized_notional_cap_usd".to_owned(),
                opening_equity_usd,
                closing_equity_usd,
                period_net_pnl_usd,
                portfolio_return_percent,
                daily_start_utc_ms: Some(day_start_utc_ms),
                daily_start_equity_usd,
                daily_return_percent,
                opening_position_mark_evidence: opening_mark,
                position_mark_evidence: closing_mark,
                daily_portfolio_returns,
                flat_days_utc,
                source_epoch: ledger_epoch.map(str::to_owned),
                source_cursor_start,
                source_cursor_end: Some(source_cursor_end),
                source_record_ids: arm_record_ids,
                complete: arm_blockers.is_empty()
                    && opening_cash_usd.is_some()
                    && closing_cash_usd.is_some()
                    && opening_equity_usd.is_some()
                    && closing_equity_usd.is_some(),
                blockers: arm_blockers,
            };
            if role == "baseline" {
                baseline_arms.push(projection);
            } else if role == "candidate" {
                candidate_arms.push(projection);
            } else {
                comparison_blockers.push(
                    "unsupported_action_arm_role_for_baseline_candidate_portfolio".to_owned(),
                );
            }
        }
        if baseline_arms.is_empty() {
            comparison_blockers.push("source_backed_baseline_action_arm_missing".to_owned());
        }
        if candidate_arms.is_empty() {
            comparison_blockers.push("source_backed_candidate_action_arm_missing".to_owned());
        }
        comparison_blockers.push(
            "complete_assignment_census_with_nonfills_and_abstentions_unavailable".to_owned(),
        );
        if baseline_arms
            .iter()
            .chain(candidate_arms.iter())
            .any(|arm| !arm.complete)
        {
            comparison_blockers
                .push("action_specific_portfolio_cash_fx_or_mark_period_incomplete".to_owned());
        }
        comparison_blockers.sort();
        comparison_blockers.dedup();
        let baseline_daily_portfolio_returns = baseline_arms
            .iter()
            .flat_map(|arm| arm.daily_portfolio_returns.iter().cloned())
            .collect::<Vec<_>>();
        let candidate_daily_portfolio_returns = candidate_arms
            .iter()
            .flat_map(|arm| arm.daily_portfolio_returns.iter().cloned())
            .collect::<Vec<_>>();
        let opportunity_ids = comparison_trades
            .iter()
            .filter_map(|trade| trade.action_arm_lineage.as_ref())
            .map(|lineage| lineage.opportunity_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let source_event_ids = comparison_trades
            .iter()
            .filter_map(|trade| trade.action_arm_lineage.as_ref())
            .map(|lineage| lineage.source_event_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let source_insight_event_ids = comparison_trades
            .iter()
            .filter_map(|trade| trade.action_arm_lineage.as_ref())
            .map(|lineage| lineage.source_insight_event_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let opportunity_cluster_ids = comparison_trades
            .iter()
            .filter_map(|trade| trade.action_arm_lineage.as_ref())
            .map(|lineage| lineage.opportunity_cluster_id.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        output.push(ActionScopedComparisonV1 {
            family: key.0,
            comparison_id: key.1,
            profile_id: key.2,
            profile_version: key.3,
            source_profile_hash: key.4,
            source_event_ids,
            source_insight_event_ids,
            opportunity_ids,
            opportunity_cluster_ids,
            baseline_daily_portfolio_returns,
            candidate_daily_portfolio_returns,
            baseline_arms,
            candidate_arms,
            blockers: comparison_blockers,
        });
    }
    output.sort_by(|a, b| {
        a.family
            .cmp(&b.family)
            .then_with(|| a.comparison_id.cmp(&b.comparison_id))
            .then_with(|| a.opportunity_cluster_ids.cmp(&b.opportunity_cluster_ids))
    });
    if output.is_empty() {
        blockers.push("no_exact_action_comparison_rows_available".to_owned());
    }
    blockers.push(
        "position_manager_has_no_durable_action_assignment_census_for_no_order_or_abstention"
            .to_owned(),
    );
    for comparison in &output {
        for arm in comparison
            .baseline_arms
            .iter()
            .chain(comparison.candidate_arms.iter())
        {
            source_record_ids.extend(arm.source_record_ids.iter().cloned());
            source_record_ids.extend(arm.fx_source_record_ids_by_currency.values().cloned());
            source_record_ids.extend(
                arm.daily_portfolio_returns
                    .iter()
                    .flat_map(|row| row.source_record_ids.iter().cloned()),
            );
        }
    }
    if source_record_ids.len() > MAX_SOURCE_RECORD_IDS {
        blockers.push("action_source_record_id_projection_truncated".to_owned());
    }
    blockers.sort();
    blockers.dedup();
    let source_record_ids = source_record_ids
        .into_iter()
        .take(MAX_SOURCE_RECORD_IDS)
        .collect();
    ActionScopedPortfolioEvidenceV1 {
        schema_version: 1,
        status: "partial".to_owned(),
        source_epoch: ledger_epoch.map(str::to_owned),
        source_cursor_start,
        source_cursor_end: Some(source_cursor_end),
        source_record_ids,
        comparisons: output,
        blockers,
    }
}

fn capture_open_position_valuations(
    positions: &[Position],
    market_marks: &HashMap<String, MarketMark>,
    fx_rates_usd: &BTreeMap<String, f64>,
    fx_updated_at_by_currency: &BTreeMap<String, u64>,
    fx_source_record_ids_by_currency: &BTreeMap<String, String>,
    observed_at_ms: u64,
) -> (Vec<PositionValuationEvidenceV1>, bool, Vec<String>) {
    const MAX_MARK_AGE_MS: u64 = 5_000;
    let mut rows = Vec::new();
    let mut reasons = Vec::new();
    let mut open_symbols = positions
        .iter()
        .filter(|position| position.quantity.abs() > EPSILON)
        .collect::<Vec<_>>();
    open_symbols.sort_by(|left, right| left.symbol.cmp(&right.symbol));

    for position in open_symbols {
        let invalid = |reason: &str| format!("{reason}:{}", position.symbol);
        let Some((_, quote_currency)) = position.symbol.split_once('-') else {
            reasons.push(invalid("position_symbol_currency_invalid"));
            continue;
        };
        let Some(mark) = market_marks.get(&position.symbol) else {
            reasons.push(invalid("open_position_market_mark_missing"));
            continue;
        };
        if !position.quantity.is_finite()
            || mark.updated_at_ms == 0
            || mark.updated_at_ms > observed_at_ms
            || observed_at_ms.saturating_sub(mark.updated_at_ms) > MAX_MARK_AGE_MS
            || mark.source_system.as_deref() != Some("paper_exchange.market_data_cache")
            || mark.source_epoch.as_deref().is_none_or(str::is_empty)
            || mark.source_cursor.is_none_or(|cursor| cursor == 0)
            || mark.source_record_id.as_deref().is_none_or(str::is_empty)
        {
            reasons.push(invalid(
                "open_position_market_mark_provenance_invalid_or_stale",
            ));
            continue;
        }
        if !mark.source_evidence_verified {
            reasons.push(invalid(
                "open_position_market_mark_source_evidence_unverified",
            ));
            continue;
        }
        let (close_side, close_price) = if position.quantity > 0.0 {
            ("bid", mark.bid)
        } else {
            ("ask", mark.ask)
        };
        let (Some(bid), Some(ask), Some(close_price)) = (mark.bid, mark.ask, close_price) else {
            reasons.push(invalid("open_position_executable_close_side_unavailable"));
            continue;
        };
        if !bid.is_finite()
            || !ask.is_finite()
            || bid <= 0.0
            || ask < bid
            || !close_price.is_finite()
            || close_price <= 0.0
        {
            reasons.push(invalid("open_position_executable_book_invalid"));
            continue;
        }
        let Some(fx_rate) = fx_rates_usd.get(quote_currency).copied() else {
            reasons.push(invalid("open_position_quote_fx_missing"));
            continue;
        };
        let Some(fx_updated_at_ms) = fx_updated_at_by_currency.get(quote_currency).copied() else {
            reasons.push(invalid("open_position_quote_fx_timestamp_missing"));
            continue;
        };
        let Some(fx_source_record_id) = fx_source_record_ids_by_currency
            .get(quote_currency)
            .filter(|record_id| !record_id.trim().is_empty())
        else {
            reasons.push(invalid("open_position_quote_fx_source_identity_missing"));
            continue;
        };
        if !fx_rate.is_finite()
            || fx_rate <= 0.0
            || fx_updated_at_ms > observed_at_ms
            || (quote_currency != "USD"
                && observed_at_ms.saturating_sub(fx_updated_at_ms)
                    > USD_RATE_STREAM_MAX_AGE.as_millis() as u64)
        {
            reasons.push(invalid("open_position_quote_fx_invalid_or_stale"));
            continue;
        }
        let signed_close_value_quote = position.quantity * close_price;
        let signed_close_value_usd = signed_close_value_quote * fx_rate;
        if !signed_close_value_quote.is_finite() || !signed_close_value_usd.is_finite() {
            reasons.push(invalid("open_position_marked_value_non_finite"));
            continue;
        }
        rows.push(PositionValuationEvidenceV1 {
            symbol: position.symbol.clone(),
            quantity: position.quantity,
            position_side: if position.quantity > 0.0 {
                "long"
            } else {
                "short"
            }
            .to_owned(),
            close_side: close_side.to_owned(),
            close_price,
            mark_bid: Some(bid),
            mark_ask: Some(ask),
            quote_currency: quote_currency.to_owned(),
            signed_close_value_quote,
            signed_close_value_usd,
            mark_source_system: mark.source_system.clone().unwrap_or_default(),
            mark_source_epoch: mark.source_epoch.clone().unwrap_or_default(),
            mark_source_cursor: mark.source_cursor.unwrap_or_default(),
            mark_source_record_id: mark.source_record_id.clone().unwrap_or_default(),
            mark_updated_at_utc_ms: mark.updated_at_ms,
            valued_at_utc_ms: observed_at_ms,
            fx_rate_usd: fx_rate,
            fx_updated_at_utc_ms: fx_updated_at_ms,
            fx_source_record_id: fx_source_record_id.clone(),
        });
    }
    let expected = positions
        .iter()
        .filter(|position| position.quantity.abs() > EPSILON)
        .count();
    let complete = rows.len() == expected && reasons.is_empty();
    (rows, complete, reasons)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PortfolioCashContributionV1 {
    contribution_id: String,
    source: String,
    source_cursor: usize,
    timestamp_utc_ms: u64,
    currency: String,
    amount: f64,
    #[serde(default)]
    value_usd: Option<f64>,
    #[serde(default)]
    independent_source_record_id: Option<String>,
    #[serde(default)]
    independent_source_epoch: Option<String>,
    #[serde(default)]
    independent_source_cursor: Option<u64>,
}

#[derive(Clone)]
struct PaperOpeningCapitalReference {
    amount_usd: f64,
    source_system: String,
    source_record_id: String,
    source_epoch: String,
    source_cursor: u64,
}

fn clean_start_ledger_is_empty(ledger: &Ledger) -> bool {
    ledger.trades.is_empty()
        && ledger.dated_carry_positions.is_empty()
        && ledger.topups.is_empty()
        && ledger.orders.is_empty()
        && ledger.barrier_orders.is_empty()
        && ledger.scheduled_runs.is_empty()
        && ledger.no_fill_order_responses.is_empty()
        && ledger.fill_id_sequence == 0
}

fn should_initialize_clean_start_baseline(ledger: &Ledger) -> bool {
    clean_start_ledger_is_empty(ledger)
}

async fn fetch_initial_paper_evidence_with_retry<F, Fut>(
    mut fetch: F,
) -> anyhow::Result<serde_json::Value>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<serde_json::Value>>,
{
    let mut last_error = None;
    for attempt in 0..4 {
        match fetch().await {
            Ok(page) => return Ok(page),
            Err(error) => last_error = Some(error),
        }
        if attempt < 3 {
            tokio::time::sleep(Duration::from_millis(100_u64 << attempt)).await;
        }
    }
    Err(last_error
        .unwrap_or_else(|| anyhow::anyhow!("Paper Exchange opening evidence unavailable")))
}

fn paper_exchange_opening_capital_reference(
    page: &serde_json::Value,
    expected_portfolio_id: &str,
    expected_amount_usd: f64,
) -> Option<PaperOpeningCapitalReference> {
    if page.get("schema_version")?.as_str()? != "paper_exchange_financial_evidence:v1"
        || page.get("evidence_kind")?.as_str()?
            != "paper_exchange_source_attributed_account_evidence"
        || page.get("cursor_kind")?.as_str()? != "financial_event"
        || page.get("opening_capital_status")?.as_str()?
            != "explicit_simulator_opening_capital_captured"
        || page.get("after_cursor")?.as_u64()? != 0
        || page.get("execution_history_empty")?.as_bool()? != true
    {
        return None;
    }
    let pex_source_epoch = page.get("source_epoch")?.as_str()?;
    let events = page.get("events")?.as_array()?;
    if events.first()?.get("source_cursor")?.as_u64()? != 1 {
        return None;
    }
    for stored in events {
        let Some(event) = stored.get("event") else {
            continue;
        };
        if event.get("event_type").and_then(serde_json::Value::as_str) != Some("account_balance")
            || event.get("source_system")?.as_str()?
                != "paper_exchange_simulator_account_configuration"
            || event.get("portfolio_id")?.as_str()? != expected_portfolio_id
            || event.get("boundary")?.as_str()? != "opening"
        {
            continue;
        }
        let amount_usd = event.get("balances_by_currency")?.get("USD")?.as_f64()?;
        let timestamp_utc_ms = event.get("source_timestamp_utc_ms")?.as_u64()?;
        let local_cursor = stored.get("source_cursor")?.as_u64()?;
        let source_record_id = event.get("source_record_id")?.as_str()?;
        let source_system = event.get("source_system")?.as_str()?;
        if amount_usd != expected_amount_usd
            || !amount_usd.is_finite()
            || amount_usd <= 0.0
            || timestamp_utc_ms == 0
            || local_cursor == 0
            || source_record_id.is_empty()
            || pex_source_epoch.is_empty()
        {
            return None;
        }
        return Some(PaperOpeningCapitalReference {
            amount_usd,
            source_system: source_system.to_owned(),
            source_record_id: source_record_id.to_owned(),
            source_epoch: pex_source_epoch.to_owned(),
            source_cursor: local_cursor,
        });
    }
    None
}

fn save_sqlite_ledger_at(
    path: &std::path::Path,
    ledger: &Ledger,
    observed_at_ms: u64,
    explicit_baseline_request: bool,
) -> anyhow::Result<()> {
    save_sqlite_ledger_with_market_marks_at(
        path,
        ledger,
        observed_at_ms,
        explicit_baseline_request,
        &HashMap::new(),
    )
}

fn save_sqlite_ledger_with_market_marks_at(
    path: &std::path::Path,
    ledger: &Ledger,
    observed_at_ms: u64,
    explicit_baseline_request: bool,
    market_marks: &HashMap<String, MarketMark>,
) -> anyhow::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let mut db = rusqlite::Connection::open(path)?;
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS ledger_meta(id INTEGER PRIMARY KEY CHECK(id=1), payload TEXT NOT NULL); CREATE TABLE IF NOT EXISTS trades(id TEXT PRIMARY KEY, symbol TEXT NOT NULL, timestamp INTEGER NOT NULL, side TEXT NOT NULL, quantity REAL NOT NULL, execution_price REAL NOT NULL, payload TEXT NOT NULL); CREATE INDEX IF NOT EXISTS trades_symbol_time ON trades(symbol,timestamp); CREATE TABLE IF NOT EXISTS dated_carry_positions(id TEXT PRIMARY KEY, payload TEXT NOT NULL); CREATE TABLE IF NOT EXISTS topups(id INTEGER PRIMARY KEY, payload TEXT NOT NULL); CREATE TABLE IF NOT EXISTS resting_orders(id TEXT PRIMARY KEY, payload TEXT NOT NULL); CREATE TABLE IF NOT EXISTS barrier_orders(id TEXT PRIMARY KEY, payload TEXT NOT NULL); CREATE TABLE IF NOT EXISTS scheduled_runs(id TEXT PRIMARY KEY, payload TEXT NOT NULL); CREATE TABLE IF NOT EXISTS portfolio_evidence_intervals(evidence_id TEXT PRIMARY KEY, observed_at_ms INTEGER NOT NULL, fill_cursor_end INTEGER NOT NULL, payload TEXT NOT NULL); CREATE INDEX IF NOT EXISTS portfolio_evidence_observed ON portfolio_evidence_intervals(observed_at_ms);")?;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO ledger_meta(id,payload) VALUES(1,?1)",
        [serde_json::to_string(&serde_json::json!({
            "initial_cash": ledger.initial_cash,
            "max_leverage": ledger.max_leverage,
            "no_fill_order_responses": ledger.no_fill_order_responses,
            "execution_path_history": ledger.execution_path_history,
            "execution_path_history_truncated": ledger.execution_path_history_truncated,
            "fill_id_epoch": ledger.fill_id_epoch,
            "fill_id_sequence": ledger.fill_id_sequence,
            "portfolio_baseline_source_system": ledger.portfolio_baseline_source_system,
            "portfolio_baseline_source_record_id": ledger.portfolio_baseline_source_record_id,
            "portfolio_baseline_source_epoch": ledger.portfolio_baseline_source_epoch,
            "portfolio_baseline_source_cursor": ledger.portfolio_baseline_source_cursor,
        }))?],
    )?;
    tx.execute("DELETE FROM trades", [])?;
    tx.execute("DELETE FROM dated_carry_positions", [])?;
    tx.execute("DELETE FROM topups", [])?;
    tx.execute("DELETE FROM resting_orders", [])?;
    tx.execute("DELETE FROM barrier_orders", [])?;
    tx.execute("DELETE FROM scheduled_runs", [])?;
    for t in &ledger.trades {
        let side = match t.side {
            TradeSide::Buy => "buy",
            TradeSide::Sell => "sell",
        };
        tx.execute(
            "INSERT INTO trades VALUES(?1,?2,?3,?4,?5,?6,?7)",
            rusqlite::params![
                t.id,
                t.symbol,
                i64::try_from(t.timestamp)?,
                side,
                t.quantity,
                t.execution_price,
                serde_json::to_string(t)?
            ],
        )?;
    }
    for position in &ledger.dated_carry_positions {
        tx.execute(
            "INSERT INTO dated_carry_positions(id,payload) VALUES(?1,?2)",
            rusqlite::params![
                format!(
                    "{}:{}:{}",
                    position.future_symbol, position.expiry_ms, position.entry_ms
                ),
                serde_json::to_string(position)?
            ],
        )?;
    }
    macro_rules! write_rows {
        ($table:literal, $items:expr) => {
            for item in $items {
                tx.execute(
                    concat!("INSERT INTO ", $table, "(id,payload) VALUES(?1,?2)"),
                    rusqlite::params![item.id, serde_json::to_string(item)?],
                )?;
            }
        };
    }
    for (i, item) in ledger.topups.iter().enumerate() {
        tx.execute(
            "INSERT INTO topups(id,payload) VALUES(?1,?2)",
            rusqlite::params![i64::try_from(i)?, serde_json::to_string(item)?],
        )?;
    }
    write_rows!("resting_orders", &ledger.orders);
    write_rows!("barrier_orders", &ledger.barrier_orders);
    write_rows!("scheduled_runs", &ledger.scheduled_runs);
    let previous_payload = rusqlite::OptionalExtension::optional(tx.query_row(
            "SELECT payload FROM portfolio_evidence_intervals ORDER BY observed_at_ms DESC, rowid DESC LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        ))?;
    let previous = previous_payload
        .map(|payload| serde_json::from_str::<PortfolioEvidenceIntervalV1>(&payload))
        .transpose()?;
    let fill_cursor_end = ledger.fill_id_sequence;
    let evidence_id = format!(
        "pm-portfolio-evidence:v1:{}:{}:{}:{}:{}:{}",
        ledger.fill_id_epoch.as_deref().unwrap_or("unknown"),
        observed_at_ms,
        fill_cursor_end,
        ledger.trades.len(),
        ledger.topups.len(),
        ledger.dated_carry_positions.len()
    );
    let summary = summarize_positions(&ledger.trades);
    let known_symbols =
        summary
            .positions
            .iter()
            .map(|position| position.symbol.clone())
            .chain(ledger.dated_carry_positions.iter().flat_map(|position| {
                [position.spot_symbol.clone(), position.future_symbol.clone()]
            }))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
    let explicit_flat_symbols = summary
        .positions
        .iter()
        .filter(|position| position.quantity.abs() <= EPSILON)
        .map(|position| position.symbol.clone())
        .chain(ledger.dated_carry_positions.iter().filter_map(|position| {
            (position.status.starts_with("closed") && position.closed_at_ms.is_some())
                .then(|| format!("carry:{}", position.future_symbol))
        }))
        .collect::<Vec<_>>();
    let mut cashflow_since_origin_by_currency = BTreeMap::new();
    let mut cash_balances_by_currency = BTreeMap::new();
    let mut cash_movements_by_currency = BTreeMap::new();
    let mut external_contributions_by_currency = BTreeMap::new();
    let mut external_contribution_events = Vec::new();
    *cash_balances_by_currency
        .entry("USD".to_owned())
        .or_insert(0.0) += ledger.initial_cash;
    let movement_start_cursor = previous
        .as_ref()
        .filter(|prior| prior.ledger_epoch == ledger.fill_id_epoch)
        .and_then(|prior| prior.fill_cursor_end.checked_add(1))
        .unwrap_or(1);
    let prior_fill_cursor = previous
        .as_ref()
        .filter(|prior| prior.ledger_epoch == ledger.fill_id_epoch)
        .map(|prior| prior.fill_cursor_end);
    let prior_topup_cursor = previous
        .as_ref()
        .filter(|prior| prior.ledger_epoch == ledger.fill_id_epoch)
        .map(|prior| prior.topup_cursor_end);
    let topup_cursor_start = prior_topup_cursor.unwrap_or(0).min(ledger.topups.len());
    let known_fee_fills = ledger.trades.iter().filter(|trade| trade.fee_known).count();
    let unknown_fee_fills = ledger
        .trades
        .iter()
        .filter(|trade| !trade.fee_known)
        .count();
    let legacy_fill_rows_without_allocator_identity = ledger
        .trades
        .iter()
        .filter(|trade| trade.fill_id.as_deref().is_none_or(str::is_empty))
        .count();
    let fee_currency_missing_fills = ledger
        .trades
        .iter()
        .filter(|trade| trade.fee_known && trade.fee_currency.trim().is_empty())
        .count();
    let unknown_cashflow_fills = ledger
        .trades
        .iter()
        .filter(|trade| {
            !trade.fee_known
                || trade.fee_currency.trim().is_empty()
                || trade
                    .symbol
                    .split_once('-')
                    .is_none_or(|(_, quote)| quote.is_empty())
        })
        .count();
    let invalid_fill_amounts = ledger.trades.iter().any(|trade| {
        !trade.quantity.is_finite()
            || trade.quantity <= 0.0
            || !trade.execution_price.is_finite()
            || trade.execution_price <= 0.0
            || (trade.fee_known && !trade.fee.is_finite())
            || trade
                .symbol
                .split_once('-')
                .is_none_or(|(base, quote)| base.is_empty() || quote.is_empty())
    });
    for trade in &ledger.trades {
        let quote = trade
            .symbol
            .split_once('-')
            .map(|(_, quote)| quote)
            .unwrap_or("");
        if quote.is_empty() {
            continue;
        }
        let notional = trade.quantity * trade.execution_price;
        let cash = if matches!(trade.side, TradeSide::Buy) {
            -notional
        } else {
            notional
        };
        let fee = if trade.fee_known {
            -trade.fee.abs()
        } else {
            0.0
        };
        *cashflow_since_origin_by_currency
            .entry(quote.to_owned())
            .or_insert(0.0) += cash;
        *cash_balances_by_currency
            .entry(quote.to_owned())
            .or_insert(0.0) += cash;
        let fill_sequence = trade.fill_id.as_deref().and_then(|id| {
            ledger
                .fill_id_epoch
                .as_deref()
                .and_then(|epoch| canonical_fill_sequence(id, epoch))
        });
        if fill_sequence.is_some_and(|sequence| sequence >= movement_start_cursor) {
            *cash_movements_by_currency
                .entry(quote.to_owned())
                .or_insert(0.0) += cash;
        }
        if trade.fee_known && !trade.fee_currency.trim().is_empty() {
            *cashflow_since_origin_by_currency
                .entry(trade.fee_currency.clone())
                .or_insert(0.0) += fee;
            *cash_balances_by_currency
                .entry(trade.fee_currency.clone())
                .or_insert(0.0) += fee;
            if fill_sequence.is_some_and(|sequence| sequence >= movement_start_cursor) {
                *cash_movements_by_currency
                    .entry(trade.fee_currency.clone())
                    .or_insert(0.0) += fee;
            }
        }
    }
    for topup in &ledger.topups {
        *cashflow_since_origin_by_currency
            .entry("USD".to_owned())
            .or_insert(0.0) += topup.amount;
        *cash_balances_by_currency
            .entry("USD".to_owned())
            .or_insert(0.0) += topup.amount;
    }
    for (cursor, topup) in ledger.topups.iter().enumerate().skip(topup_cursor_start) {
        *cash_movements_by_currency
            .entry("USD".to_owned())
            .or_insert(0.0) += topup.amount;
        *external_contributions_by_currency
            .entry("USD".to_owned())
            .or_insert(0.0) += topup.amount;
        external_contribution_events.push(PortfolioCashContributionV1 {
            contribution_id: format!("pm-topup:v1:{cursor}"),
            source: "position_manager_account_topup_ledger".to_owned(),
            source_cursor: cursor,
            timestamp_utc_ms: topup.timestamp,
            currency: "USD".to_owned(),
            amount: topup.amount,
            value_usd: (topup.amount.is_finite() && topup.amount > 0.0).then_some(topup.amount),
            independent_source_record_id: topup.contribution_id.clone(),
            independent_source_epoch: topup.financial_evidence_epoch.clone(),
            independent_source_cursor: topup.financial_evidence_cursor,
        });
    }
    let (mut fx_rates, mut fx_updated_at, mut fx_source_record_ids) =
        current_portfolio_fx_marks(observed_at_ms);
    // Open-position quotes need FX coverage even if their cash currency nets to
    // zero. Retain those currencies in the bounded interval snapshot too.
    for position in summary
        .positions
        .iter()
        .filter(|position| position.quantity.abs() > EPSILON)
    {
        if let Some((_, quote)) = position.symbol.split_once('-') {
            cash_balances_by_currency
                .entry(quote.to_owned())
                .or_insert(0.0);
        }
    }
    // The source rate cache contains every subscribed instrument base. Portfolio
    // evidence only values currencies that actually carry cash in this interval.
    let (
        closing_fx_rates_usd_by_currency,
        closing_fx_rates_updated_at_by_currency,
        closing_fx_source_record_ids_by_currency,
    ) = retain_cash_currency_fx_marks(
        &cash_balances_by_currency,
        std::mem::take(&mut fx_rates),
        std::mem::take(&mut fx_updated_at),
        std::mem::take(&mut fx_source_record_ids),
    );
    let closing_cash_value_usd_by_currency = value_cash_balances_usd(
        &cash_balances_by_currency,
        &closing_fx_rates_usd_by_currency,
    );
    let closing_cash_total_usd = closing_cash_value_usd_by_currency
        .as_ref()
        .map(|values| values.values().sum::<f64>())
        .filter(|value| value.is_finite());
    let (position_valuations, open_position_valuation_complete, open_position_valuation_reasons) =
        capture_open_position_valuations(
            &summary.positions,
            market_marks,
            &closing_fx_rates_usd_by_currency,
            &closing_fx_rates_updated_at_by_currency,
            &closing_fx_source_record_ids_by_currency,
            observed_at_ms,
        );
    let heartbeat_gap = previous
        .as_ref()
        .is_some_and(|prior| observed_at_ms.saturating_sub(prior.heartbeat_at_utc_ms) > 60_000);
    let mut completeness_reasons = Vec::new();
    if ledger.fill_id_epoch.is_none() {
        completeness_reasons.push("fill_allocator_epoch_missing".to_owned());
    }
    if unknown_fee_fills > 0 {
        completeness_reasons.push("one_or_more_fill_fees_unknown".to_owned());
    }
    if fee_currency_missing_fills > 0 {
        completeness_reasons.push("one_or_more_fee_currencies_missing".to_owned());
    }
    if invalid_fill_amounts {
        completeness_reasons.push("one_or_more_fill_amounts_or_symbols_invalid".to_owned());
    }
    if !ledger.initial_cash.is_finite() || ledger.initial_cash <= 0.0 {
        completeness_reasons.push("authoritative_usd_initial_cash_unavailable".to_owned());
    }
    if ledger
        .topups
        .iter()
        .any(|topup| !topup.amount.is_finite() || topup.amount <= 0.0)
    {
        completeness_reasons.push("invalid_or_unknown_topup_cash_movement".to_owned());
    }
    let current_epoch_sequences = ledger.fill_id_epoch.as_deref().map(|epoch| {
        ledger
            .trades
            .iter()
            .filter_map(|trade| {
                trade
                    .fill_id
                    .as_deref()
                    .map(|id| canonical_fill_sequence(id, epoch))
            })
            .collect::<Vec<_>>()
    });
    let allocator_cursor_complete = current_epoch_sequences.as_ref().is_some_and(|sequences| {
        sequences.len() == usize::try_from(fill_cursor_end).unwrap_or(usize::MAX)
            && sequences
                .iter()
                .enumerate()
                .all(|(index, sequence)| *sequence == Some(index as u64 + 1))
    }) && ledger.trades.iter().all(|trade| {
        trade
            .fill_id
            .as_deref()
            .is_none_or(|id| id.starts_with("pm-fill:v1:"))
    });
    if !allocator_cursor_complete {
        completeness_reasons.push("fill_identity_or_cursor_coverage_incomplete".to_owned());
    }
    let dated_carry_complete = ledger.dated_carry_positions.iter().all(|position| {
        position.status.starts_with("closed")
            && position.closed_at_ms.is_some()
            && position.entry_fees.is_finite()
            && position.entry_fees >= 0.0
            && ["spot-entry", "future-entry", "spot-exit", "future-exit"]
                .iter()
                .all(|leg| {
                    ledger.trades.iter().any(|trade| {
                        trade.id
                            == format!(
                                "dated-carry:{}:{}:{leg}",
                                position.future_symbol, position.entry_ms
                            )
                    })
                })
    });
    if !dated_carry_complete {
        completeness_reasons.push("dated_carry_position_state_not_fully_reconciled".to_owned());
    }
    let all_flat = summary
        .positions
        .iter()
        .all(|position| position.quantity.abs() <= EPSILON)
        && ledger.dated_carry_positions.iter().all(|position| {
            position.status.starts_with("closed") && position.closed_at_ms.is_some()
        });
    if !open_position_valuation_complete {
        completeness_reasons.extend(open_position_valuation_reasons.iter().cloned());
    }
    if explicit_baseline_request && !all_flat {
        completeness_reasons.push("explicit_opening_baseline_requires_flat_portfolio".to_owned());
    }
    // Every covered symbol is a symbol represented by this PM-owned paper
    // ledger. This field does not certify coverage of an exchange universe.
    let sequences_complete =
        allocator_cursor_complete && dated_carry_complete && open_position_valuation_complete;
    if ledger.dated_carry_positions.iter().any(|position| {
        position.status == "open" && (!position.entry_fees.is_finite() || position.entry_fees < 0.0)
    }) {
        completeness_reasons.push("dated_carry_fee_coverage_incomplete".to_owned());
    }
    let epoch_changed = previous.as_ref().is_some_and(|prior| {
        prior.ledger_epoch != ledger.fill_id_epoch
            || (explicit_baseline_request && prior.ledger_epoch_changed)
    });
    if heartbeat_gap && !explicit_baseline_request {
        completeness_reasons.push("persistence_checkpoint_gap_exceeds_60_seconds".to_owned());
    }
    if epoch_changed && !explicit_baseline_request {
        completeness_reasons.push("fill_allocator_epoch_changed".to_owned());
    }
    let source_quality = completeness_reasons.is_empty();
    let recovered_after_gap = !explicit_baseline_request
        && source_quality
        && all_flat
        && previous.as_ref().is_some_and(|prior| {
            !prior.complete
                && prior
                    .baseline_evidence_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty())
        });
    let baseline_source = if recovered_after_gap {
        Some("position_manager_recovered_flat_cash_checkpoint_v1".to_owned())
    } else if explicit_baseline_request && source_quality {
        if ledger.portfolio_baseline_source_record_id.is_some()
            && ledger.portfolio_baseline_source_epoch.is_some()
            && ledger.portfolio_baseline_source_cursor.is_some()
        {
            Some("paper_exchange_simulator_opening_capital_v1".to_owned())
        } else {
            Some("position_manager_account_fill_topup_ledger_v1".to_owned())
        }
    } else if !explicit_baseline_request {
        previous
            .as_ref()
            .and_then(|prior| prior.baseline_source.clone())
    } else {
        None
    };
    let is_baseline =
        (explicit_baseline_request && source_quality && all_flat) || recovered_after_gap;
    let baseline_reason = if recovered_after_gap {
        Some("recovered_after_incomplete_interval_at_source_complete_flat_boundary".to_owned())
    } else if explicit_baseline_request && source_quality {
        Some("explicit_opening_baseline".to_owned())
    } else {
        None
    };
    let opening_cash_balances_by_currency = if is_baseline {
        Some(cash_balances_by_currency.clone())
    } else {
        previous
            .as_ref()
            .map(|prior| prior.cash_balances_by_currency.clone())
    };
    let opening_cash_value_usd_by_currency = if is_baseline {
        closing_cash_value_usd_by_currency.clone()
    } else {
        previous
            .as_ref()
            .and_then(|prior| prior.closing_cash_value_usd_by_currency.clone())
    };
    let opening_cash_total_usd = if is_baseline {
        closing_cash_total_usd
    } else {
        previous
            .as_ref()
            .and_then(|prior| prior.closing_cash_total_usd)
    };
    let opening_fx_rates_usd_by_currency = if is_baseline {
        Some(closing_fx_rates_usd_by_currency.clone())
    } else {
        previous
            .as_ref()
            .map(|prior| prior.closing_fx_rates_usd_by_currency.clone())
    };
    let opening_fx_rates_updated_at_by_currency = if is_baseline {
        Some(closing_fx_rates_updated_at_by_currency.clone())
    } else {
        previous
            .as_ref()
            .map(|prior| prior.closing_fx_rates_updated_at_by_currency.clone())
    };
    let opening_fx_source_record_ids_by_currency = if is_baseline {
        Some(closing_fx_source_record_ids_by_currency.clone())
    } else {
        previous
            .as_ref()
            .map(|prior| prior.closing_fx_source_record_ids_by_currency.clone())
    };
    if is_baseline {
        // A baseline anchors current balances; it is not itself a period of
        // cash movement from the unknown prior state.
        cash_movements_by_currency.clear();
        external_contributions_by_currency.clear();
        external_contribution_events.clear();
    }
    let baseline_evidence_id = if is_baseline {
        Some(evidence_id.clone())
    } else {
        previous
            .as_ref()
            .and_then(|prior| prior.baseline_evidence_id.clone())
    };
    if explicit_baseline_request && !source_quality {
        completeness_reasons
            .push("explicit_baseline_rejected_source_coverage_incomplete".to_owned());
    }
    let checkpoint_contiguous = previous.as_ref().is_some_and(|prior| {
        prior.complete
            && prior.ledger_epoch == ledger.fill_id_epoch
            && fill_cursor_end >= prior.fill_cursor_end
            && prior.trade_row_cursor_end <= ledger.trades.len()
            && ledger.topups.len() >= prior.topup_cursor_end
            && !heartbeat_gap
            && ledger.trades[prior.trade_row_cursor_end..]
                .iter()
                .enumerate()
                .all(|(offset, trade)| {
                    trade.fill_id.as_deref().and_then(|id| {
                        ledger
                            .fill_id_epoch
                            .as_deref()
                            .and_then(|epoch| canonical_fill_sequence(id, epoch))
                    }) == Some(prior.fill_cursor_end + offset as u64 + 1)
                })
            && ledger
                .trades
                .len()
                .saturating_sub(prior.trade_row_cursor_end)
                == usize::try_from(fill_cursor_end.saturating_sub(prior.fill_cursor_end))
                    .unwrap_or(usize::MAX)
    });
    let complete = source_quality && (is_baseline || checkpoint_contiguous);
    if !is_baseline && !checkpoint_contiguous {
        completeness_reasons.push("no_contiguous_complete_baseline_interval".to_owned());
    }
    let mut portfolio_return_completeness_reasons = Vec::new();
    if is_baseline {
        portfolio_return_completeness_reasons
            .push("baseline_anchor_is_not_a_return_period".to_owned());
    }
    if !complete {
        portfolio_return_completeness_reasons
            .push("portfolio_interval_source_incomplete".to_owned());
    }
    if !all_flat {
        portfolio_return_completeness_reasons.push(if open_position_valuation_complete {
            "open_positions_valued_but_independent_mark_reconciliation_unavailable".to_owned()
        } else {
            "open_positions_not_valued_at_interval_end".to_owned()
        });
    }
    if opening_cash_balances_by_currency.is_none() {
        portfolio_return_completeness_reasons
            .push("opening_per_currency_cash_values_unavailable".to_owned());
    }
    if opening_cash_value_usd_by_currency.is_none() {
        portfolio_return_completeness_reasons
            .push("opening_timestamp_aligned_fx_valuation_unavailable".to_owned());
    }
    if closing_cash_value_usd_by_currency.is_none() {
        portfolio_return_completeness_reasons
            .push("closing_timestamp_aligned_fx_valuation_incomplete".to_owned());
    }
    if opening_cash_total_usd.is_none_or(|value| !value.is_finite() || value <= 0.0) {
        portfolio_return_completeness_reasons
            .push("opening_usd_cash_capital_unavailable_or_nonpositive".to_owned());
    }
    if unknown_cashflow_fills > 0 {
        portfolio_return_completeness_reasons
            .push("fill_cashflows_or_fees_not_fully_known".to_owned());
    }
    if ledger.topups[topup_cursor_start..]
        .iter()
        .any(|topup| !topup.amount.is_finite() || topup.amount <= 0.0)
    {
        portfolio_return_completeness_reasons
            .push("external_contribution_amount_unknown_or_invalid".to_owned());
    }
    let external_contributions_usd = external_contribution_events
        .iter()
        .map(|event| {
            (event.currency == "USD")
                .then_some(event.value_usd)
                .flatten()
        })
        .try_fold(0.0, |sum, amount| {
            amount
                .filter(|amount| amount.is_finite())
                .map(|amount| sum + amount)
        })
        .filter(|sum: &f64| sum.is_finite());
    if external_contributions_usd.is_none() {
        portfolio_return_completeness_reasons
            .push("external_contribution_usd_valuation_unavailable".to_owned());
    }
    let portfolio_return_complete = portfolio_return_completeness_reasons.is_empty();
    let flat_cash_period_net_pnl_usd = portfolio_return_complete
        .then(|| {
            Some(closing_cash_total_usd? - opening_cash_total_usd? - external_contributions_usd?)
        })
        .flatten()
        .filter(|value| value.is_finite());
    let flat_cash_period_return_pct = flat_cash_period_net_pnl_usd
        .zip(opening_cash_total_usd)
        .map(|(pnl, opening)| pnl / opening * 100.0)
        .filter(|value| value.is_finite());
    let interval_start_utc_ms = if is_baseline {
        Some(observed_at_ms)
    } else {
        previous.as_ref().map(|prior| prior.interval_end_utc_ms)
    };
    let action_scoped_portfolio_evidence = build_action_scoped_portfolio_evidence(
        &ledger.trades,
        ledger.fill_id_epoch.as_deref(),
        prior_fill_cursor,
        fill_cursor_end,
        interval_start_utc_ms,
        observed_at_ms,
        &position_valuations,
        previous
            .as_ref()
            .map(|prior| &prior.action_scoped_portfolio_evidence),
        &closing_fx_rates_usd_by_currency,
        &closing_fx_rates_updated_at_by_currency,
        &closing_fx_source_record_ids_by_currency,
    );
    let checkpoint = PortfolioEvidenceIntervalV1 {
        schema_version: 1,
        evidence_id: evidence_id.clone(),
        portfolio_id: "paper-default".to_owned(),
        execution_mode: "paper".to_owned(),
        interval_start_utc_ms,
        interval_end_utc_ms: observed_at_ms,
        ledger_epoch: ledger.fill_id_epoch.clone(),
        fill_cursor_start: if is_baseline {
            Some(fill_cursor_end)
        } else {
            prior_fill_cursor
        },
        fill_cursor_end,
        trade_row_cursor_end: ledger.trades.len(),
        topup_cursor_start: if is_baseline {
            Some(ledger.topups.len())
        } else {
            prior_topup_cursor
        },
        topup_cursor_end: ledger.topups.len(),
        baseline_source,
        baseline_independent_source_system: if recovered_after_gap {
            None
        } else if is_baseline {
            ledger.portfolio_baseline_source_system.clone()
        } else {
            previous
                .as_ref()
                .and_then(|prior| prior.baseline_independent_source_system.clone())
        },
        baseline_independent_source_record_id: if recovered_after_gap {
            None
        } else if is_baseline {
            ledger.portfolio_baseline_source_record_id.clone()
        } else {
            previous
                .as_ref()
                .and_then(|prior| prior.baseline_independent_source_record_id.clone())
        },
        baseline_independent_source_epoch: if recovered_after_gap {
            None
        } else if is_baseline {
            ledger.portfolio_baseline_source_epoch.clone()
        } else {
            previous
                .as_ref()
                .and_then(|prior| prior.baseline_independent_source_epoch.clone())
        },
        baseline_independent_source_cursor: if recovered_after_gap {
            None
        } else if is_baseline {
            ledger.portfolio_baseline_source_cursor
        } else {
            previous
                .as_ref()
                .and_then(|prior| prior.baseline_independent_source_cursor)
        },
        baseline_evidence_id,
        is_baseline,
        baseline_reason,
        opening_cash_amount: if is_baseline {
            if recovered_after_gap {
                cash_balances_by_currency.get("USD").copied()
            } else {
                Some(ledger.initial_cash)
            }
        } else {
            previous
                .as_ref()
                .and_then(|prior| prior.opening_cash_amount)
        },
        opening_cash_currency: if is_baseline {
            Some("USD".to_owned())
        } else {
            previous
                .as_ref()
                .and_then(|prior| prior.opening_cash_currency.clone())
        },
        opening_cash_balances_by_currency,
        opening_cash_value_usd_by_currency,
        opening_cash_total_usd,
        opening_fx_rates_usd_by_currency,
        opening_fx_rates_updated_at_by_currency,
        opening_fx_source_record_ids_by_currency,
        known_symbols,
        positions: summary
            .positions
            .into_iter()
            .map(serde_json::to_value)
            .chain(
                ledger
                    .dated_carry_positions
                    .iter()
                    .map(serde_json::to_value),
            )
            .collect::<Result<_, _>>()?,
        explicit_flat_symbols,
        all_symbols_covered: sequences_complete,
        symbol_coverage_scope: "all_position_symbols_in_position_manager_ledger".to_owned(),
        cashflow_since_origin_by_currency,
        cash_balances_by_currency,
        cash_movements_by_currency,
        external_contributions_by_currency,
        external_contribution_events,
        closing_cash_value_usd_by_currency,
        closing_fx_rates_usd_by_currency,
        closing_fx_rates_updated_at_by_currency,
        closing_fx_source_record_ids_by_currency,
        position_valuations,
        open_position_valuation_complete,
        open_position_valuation_reasons,
        closing_cash_total_usd,
        portfolio_return_complete,
        portfolio_return_completeness_reasons,
        flat_cash_period_net_pnl_usd,
        flat_cash_period_return_pct,
        portfolio_return_scope: "pm_internal_flat_cash_only".to_owned(),
        unknown_cashflow_fills,
        known_fee_fills,
        unknown_fee_fills,
        legacy_fill_rows_without_allocator_identity,
        provenance: if recovered_after_gap {
            vec![
                "position_manager_sqlite_fill_ledger".to_owned(),
                "position_manager_recovered_flat_cash_checkpoint_pending_independent_reconciliation".to_owned(),
                "position_manager_sqlite_usd_topup_ledger".to_owned(),
                "position_manager_dated_carry_ledger".to_owned(),
            ]
        } else if ledger.portfolio_baseline_source_record_id.is_some() {
            vec![
                "position_manager_sqlite_fill_ledger".to_owned(),
                "paper_exchange_simulator_opening_capital_v1".to_owned(),
                "position_manager_sqlite_usd_topup_ledger".to_owned(),
                "position_manager_dated_carry_ledger".to_owned(),
            ]
        } else {
            vec![
                "position_manager_sqlite_fill_ledger".to_owned(),
                "position_manager_account_api_usd_cash_baseline".to_owned(),
                "position_manager_sqlite_usd_topup_ledger".to_owned(),
                "position_manager_dated_carry_ledger".to_owned(),
            ]
        },
        heartbeat_at_utc_ms: observed_at_ms,
        heartbeat_source: "position_manager_ledger_persistence_only".to_owned(),
        heartbeat_gap: heartbeat_gap && !is_baseline,
        gap_before_baseline: is_baseline
            && (heartbeat_gap
                || epoch_changed
                || previous.as_ref().is_some_and(|prior| !prior.complete)),
        ledger_epoch_changed: epoch_changed,
        valuation_status: if all_flat {
            "flat_cash_only"
        } else if open_position_valuation_complete {
            "source_backed_positions_pending_independent_reconciliation"
        } else {
            "unavailable_for_open_positions"
        }
        .to_owned(),
        market_mark_at_utc_ms: (!all_flat && open_position_valuation_complete)
            .then_some(observed_at_ms),
        coverage_gap: !complete,
        truncated: false,
        complete,
        completeness_scope: "position_manager_internal_source".to_owned(),
        independent_execution_ledger_reconciled: false,
        quantitative_eligibility: "blocked_pending_independent_reconciliation".to_owned(),
        action_scoped_portfolio_evidence,
        completeness_reasons,
    };
    tx.execute(
        "INSERT OR IGNORE INTO portfolio_evidence_intervals(evidence_id,observed_at_ms,fill_cursor_end,payload) VALUES(?1,?2,?3,?4)",
        rusqlite::params![evidence_id, i64::try_from(observed_at_ms)?, i64::try_from(fill_cursor_end)?, serde_json::to_string(&checkpoint)?],
    )?;
    tx.commit()?;
    Ok(())
}

fn canonical_fill_sequence(fill_id: &str, epoch: &str) -> Option<u64> {
    let identity = fill_id.strip_prefix("pm-fill:v1:")?;
    let (fill_epoch, sequence) = identity.rsplit_once(':')?;
    (fill_epoch == epoch)
        .then(|| sequence.parse::<u64>().ok())
        .flatten()
}

#[cfg(test)]
mod ledger_snapshot_tests {
    use super::*;

    fn action_lineage(arm_role: &str, arm_id: &str, action_hash: &str) -> ActionArmLineageV1 {
        serde_json::from_value(serde_json::json!({
            "schema_version":1,
            "family":"rev_sfp",
            "comparison_id":"cmp-1",
            "arm_id":arm_id,
            "arm_role":arm_role,
            "action_sha256":action_hash,
            "profile_id":"profile-1",
            "profile_version":2,
            "source_profile_hash":"sha256:profile",
            "source_event_id":"strategy-event-1",
            "source_insight_event_id":"insight-event-1",
            "opportunity_id":"opportunity-1",
            "opportunity_cluster_id":"cluster-1",
            "assignment_id":format!("assignment-{arm_id}"),
            "symbol":"BTC-USDT",
            "strategy":"sfp-reclaim",
            "catalogue_id":"REV-SFP",
            "detector_id":"REV-SFP",
            "detector_version":"2",
            "variant_id":"confirmation-close",
            "parameter_digest":"sha256:params",
            "context_hash":"sha256:context",
            "direction":"long",
            "risk_cap_usd":25.0,
            "notional_cap_usd":500.0,
            "source_epoch":"scout-epoch-1",
            "source_cursor":17,
            "assigned_at_utc_ms":100,
            "expires_at_utc_ms":10000,
            "synthetic":true
        }))
        .unwrap()
    }

    fn action_fill(
        id: &str,
        side: &str,
        sequence: u64,
        role: &str,
        arm: &str,
        hash: &str,
    ) -> PositionTrade {
        let mut trade = fill(id, side, sequence, 2_000 + sequence);
        trade.action_arm_lineage = Some(action_lineage(role, arm, hash));
        trade.action_fill_cashflow_evidence = None;
        trade.paper_exchange_source_epoch = Some("paper-epoch-1".to_owned());
        trade.paper_exchange_source_cursor = Some(sequence + 100);
        trade.paper_exchange_execution_id = Some(format!("paper-exec-{sequence}"));
        trade.paper_exchange_source_complete = Some(true);
        trade.paper_exchange_fee_amount = Some(trade.fee);
        trade.paper_exchange_fee_currency = Some(trade.fee_currency.clone());
        trade.paper_exchange_fee_schedule_id = Some("paper-fees-v1".to_owned());
        trade.paper_exchange_fee_schedule_version = Some("1".to_owned());
        trade
    }

    fn sourced_action_fill(
        id: &str,
        sequence: u64,
        role: &str,
        arm: &str,
        action_hash: &str,
        fill_timestamp: u64,
        side: &str,
        quantity: f64,
    ) -> PositionTrade {
        let mut trade = action_fill(id, side, sequence, role, arm, action_hash);
        trade.timestamp = fill_timestamp;
        trade.quantity = quantity;
        trade.fee = -quantity * trade.execution_price * 0.001;
        trade.paper_exchange_recorded_at_utc_ms = Some(fill_timestamp);
        trade.fee_currency = "USDT".to_owned();
        trade.paper_exchange_fee_amount = Some(trade.fee);
        trade.paper_exchange_fee_currency = Some("USDT".to_owned());
        trade.action_arm_lineage.as_mut().unwrap().synthetic = false;
        trade.action_arm_lineage.as_mut().unwrap().expires_at_utc_ms = Some(u64::MAX);
        trade.paper_exchange_settled_execution_evidence = Some(serde_json::json!({
            "source_system":"paper_exchange.settled_execution",
            "source_epoch":"paper-epoch-1",
            "source_cursor":sequence + 100,
            "execution_id":format!("paper-exec-{sequence}"),
            "synthetic":false
        }));
        let fx_timestamp = fill_timestamp.saturating_sub(1);
        let rates = UsdRatesResponse {
            rates: BTreeMap::from([("USD".to_owned(), 1.0), ("USDT".to_owned(), 1.0)]),
            updated_at: fx_timestamp,
            updated_at_by_currency: BTreeMap::from([
                ("USD".to_owned(), 0),
                ("USDT".to_owned(), fx_timestamp),
            ]),
            source_record_id_by_currency: BTreeMap::from([(
                "USDT".to_owned(),
                format!("USDT-USD:{fx_timestamp}"),
            )]),
            source_system: "OKX".to_owned(),
            synthetic: false,
        };
        let fill_id = trade.fill_id.clone().unwrap();
        trade.action_fill_cashflow_evidence = Some(ActionFillCashflowEvidenceV1::from_fill(
            trade.action_arm_lineage.as_ref().unwrap(),
            &fill_id,
            &trade.symbol,
            &trade.side,
            trade.quantity,
            trade.execution_price,
            trade.timestamp,
            trade.paper_exchange_source_epoch.as_deref(),
            trade.paper_exchange_source_cursor,
            trade.paper_exchange_execution_id.as_deref(),
            trade.paper_exchange_source_complete == Some(true),
            trade.fee,
            trade.fee_known,
            &trade.fee_currency,
            Some(&rates),
        ));
        trade
    }

    fn action_mark(timestamp: u64, cursor: u64, bid: f64, ask: f64) -> PositionValuationEvidenceV1 {
        let fx_timestamp = timestamp.saturating_sub(1);
        PositionValuationEvidenceV1 {
            symbol: "BTC-USDT".to_owned(),
            quantity: 0.25,
            position_side: "long".to_owned(),
            close_side: "sell".to_owned(),
            close_price: bid,
            mark_bid: Some(bid),
            mark_ask: Some(ask),
            quote_currency: "USDT".to_owned(),
            signed_close_value_quote: bid * 0.25,
            signed_close_value_usd: bid * 0.25,
            mark_source_system: "paper_exchange.market_data_cache".to_owned(),
            mark_source_epoch: "mark-epoch-1".to_owned(),
            mark_source_cursor: cursor,
            mark_source_record_id: format!("paper-book:v1:mark-epoch-1:BTC-USDT:{cursor}"),
            mark_updated_at_utc_ms: timestamp,
            valued_at_utc_ms: timestamp,
            fx_rate_usd: 1.0,
            fx_updated_at_utc_ms: fx_timestamp,
            fx_source_record_id: format!("USDT-USD:{fx_timestamp}"),
        }
    }

    #[test]
    fn portfolio_fx_evidence_contains_only_cash_currencies() {
        let cash = BTreeMap::from([("USD".to_owned(), 10_000.0)]);
        let rates = BTreeMap::from([
            ("USD".to_owned(), 1.0),
            ("BTC".to_owned(), 60_000.0),
            ("AAPL".to_owned(), 300.0),
        ]);
        let timestamps = BTreeMap::from([
            ("USD".to_owned(), 0),
            ("BTC".to_owned(), 1_900),
            ("AAPL".to_owned(), 1_900),
        ]);
        let (rates, timestamps, source_ids) =
            retain_cash_currency_fx_marks(&cash, rates, timestamps, BTreeMap::new());
        assert_eq!(rates, BTreeMap::from([("USD".to_owned(), 1.0)]));
        assert_eq!(timestamps, BTreeMap::from([("USD".to_owned(), 0)]));
        assert!(source_ids.is_empty());
    }

    #[test]
    fn action_portfolio_projection_isolates_same_symbol_arms_and_survives_restart_fail_closed() {
        let path = std::env::temp_dir().join(format!(
            "position-management-action-portfolio-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let mut candidate = action_fill(
            "candidate",
            "buy",
            1,
            "candidate",
            "candidate-a",
            "sha256:candidate",
        );
        candidate.quantity = 0.25;
        candidate.fee = 0.1;
        candidate.fee_currency = "USDT".to_owned();
        candidate.paper_exchange_fee_amount = Some(0.1);
        candidate.paper_exchange_fee_currency = Some("USDT".to_owned());
        candidate
            .action_arm_lineage
            .as_mut()
            .unwrap()
            .opportunity_id = "arm-local-opportunity-candidate".to_owned();
        let mut later_candidate = action_fill(
            "candidate-later-opportunity",
            "buy",
            3,
            "candidate",
            "candidate-a",
            "sha256:candidate",
        );
        {
            let lineage = later_candidate.action_arm_lineage.as_mut().unwrap();
            lineage.source_event_id = "strategy-event-2".to_owned();
            lineage.source_insight_event_id = "insight-event-2".to_owned();
            lineage.opportunity_id = "opportunity-2".to_owned();
            lineage.opportunity_cluster_id = "cluster-2".to_owned();
            lineage.assignment_id = "assignment-candidate-a-2".to_owned();
        }
        let mut baseline = action_fill(
            "baseline",
            "sell",
            2,
            "baseline",
            "baseline",
            "sha256:baseline",
        );
        baseline.quantity = 0.5;
        baseline.fee = 0.2;
        baseline.fee_currency = "USDT".to_owned();
        baseline.paper_exchange_fee_amount = Some(0.2);
        baseline.paper_exchange_fee_currency = Some("USDT".to_owned());
        baseline.action_arm_lineage.as_mut().unwrap().opportunity_id =
            "arm-local-opportunity-baseline".to_owned();
        let ledger = Ledger {
            fill_id_epoch: Some("test-epoch".to_owned()),
            fill_id_sequence: 3,
            trades: vec![candidate, baseline, later_candidate],
            initial_cash: 10_000.0,
            ..Ledger::default()
        };
        save_sqlite_ledger_at(&path, &ledger, 5_000, true).unwrap();
        let persisted = latest_portfolio_evidence(&path).unwrap();
        let comparison = &persisted.action_scoped_portfolio_evidence.comparisons[0];
        assert_eq!(
            persisted.action_scoped_portfolio_evidence.comparisons.len(),
            1
        );
        assert_eq!(comparison.opportunity_ids.len(), 3);
        assert_eq!(persisted.action_scoped_portfolio_evidence.status, "partial");
        assert_eq!(comparison.baseline_arms.len(), 1);
        assert_eq!(comparison.candidate_arms.len(), 1);
        assert_eq!(
            comparison.candidate_arms[0].closing_position_quantity,
            Some(1.25)
        );
        assert_eq!(
            comparison.baseline_arms[0].closing_position_quantity,
            Some(-0.5)
        );
        assert_eq!(comparison.candidate_arms[0].known_fee_count, 2);
        assert_eq!(
            comparison.candidate_arms[0].paper_exchange_fee_match_count,
            2
        );
        assert_eq!(comparison.candidate_arms[0].reconciled_fill_count, 2);
        assert_eq!(comparison.candidate_arms[0].fill_count, 2);
        assert_eq!(comparison.candidate_arms[0].assignment_ids.len(), 2);
        assert_eq!(comparison.candidate_arms[0].catalogue_id, "REV-SFP");
        assert_eq!(
            comparison.candidate_arms[0].variant_id,
            "confirmation-close"
        );
        assert_eq!(comparison.baseline_arms[0].catalogue_id, "REV-SFP");
        assert_eq!(comparison.baseline_arms[0].variant_id, "confirmation-close");
        assert_eq!(comparison.source_event_ids.len(), 2);
        assert_eq!(comparison.source_insight_event_ids.len(), 2);
        assert_eq!(comparison.opportunity_cluster_ids.len(), 2);
        assert_eq!(comparison.opportunity_ids.len(), 3);
        assert_eq!(comparison.candidate_arms[0].fill_evidence[0].fee, Some(0.1));
        assert_eq!(
            comparison.candidate_arms[0].fill_evidence[0].paper_exchange_source_cursor,
            Some(101)
        );
        assert_eq!(
            comparison.candidate_arms[0].capital_basis,
            "shared_action_authorized_notional_cap_usd"
        );
        assert!(comparison.candidate_arms[0].synthetic);
        assert!(
            !comparison.candidate_arms[0]
                .daily_portfolio_returns
                .is_empty()
        );
        assert!(!comparison.candidate_arms[0].complete);
        assert!(
            comparison.candidate_arms[0]
                .blockers
                .iter()
                .any(|reason| reason == "action_fill_cashflow_or_point_in_time_fx_incomplete")
        );
        assert!(
            persisted.action_scoped_portfolio_evidence.comparisons[0]
                .blockers
                .iter()
                .any(|reason| reason == "synthetic_action_arm_lineage_ineligible")
        );
        assert!(
            comparison.candidate_arms[0]
                .blockers
                .iter()
                .any(|reason| reason == "action_fill_cashflow_or_point_in_time_fx_incomplete")
        );
        assert!(comparison.blockers.iter().any(|reason| reason
            == "complete_assignment_census_with_nonfills_and_abstentions_unavailable"));

        let restarted = load_sqlite_ledger(&path).unwrap();
        let resumed = build_action_scoped_portfolio_evidence(
            &restarted.trades,
            restarted.fill_id_epoch.as_deref(),
            Some(2),
            2,
            Some(5_000),
            6_000,
            &[],
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert_eq!(resumed.comparisons[0].candidate_arms[0].fill_count, 2);
        assert_eq!(
            resumed.comparisons[0].candidate_arms[0].action_sha256,
            "sha256:candidate"
        );
        assert_eq!(
            resumed.comparisons[0].candidate_arms[0].catalogue_id,
            "REV-SFP"
        );
        assert_eq!(
            resumed.comparisons[0].candidate_arms[0].variant_id,
            "confirmation-close"
        );
        assert_eq!(
            resumed.comparisons[0].baseline_arms[0].action_sha256,
            "sha256:baseline"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn action_portfolio_projection_rejects_unattributed_gap_and_mismatched_fill_cost_evidence() {
        let legacy = fill("legacy", "buy", 1, 2_001);
        let projection = build_action_scoped_portfolio_evidence(
            &[legacy],
            Some("test-epoch"),
            Some(0),
            1,
            Some(1_000),
            3_000,
            &[],
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert!(projection.comparisons.is_empty());
        assert!(
            projection
                .blockers
                .iter()
                .any(|reason| reason == "action_arm_lineage_missing_from_existing_pm_fill_rows")
        );
        assert!(
            projection.blockers.iter().any(|reason| reason
                == "action_assignment_nonfill_abstention_and_flat_census_unavailable")
        );

        let mut missing_reconciliation = action_fill(
            "candidate",
            "buy",
            1,
            "candidate",
            "candidate-a",
            "sha256:candidate",
        );
        missing_reconciliation.paper_exchange_source_complete = Some(false);
        missing_reconciliation.paper_exchange_source_cursor = None;
        missing_reconciliation.fee_known = false;
        missing_reconciliation.fee_currency.clear();
        let projection = build_action_scoped_portfolio_evidence(
            &[missing_reconciliation],
            Some("test-epoch"),
            Some(0),
            1,
            Some(1_000),
            3_000,
            &[],
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let arm = &projection.comparisons[0].candidate_arms[0];
        assert_eq!(arm.reconciled_fill_count, 0);
        assert_eq!(arm.known_fee_count, 0);
        assert!(
            arm.blockers
                .iter()
                .any(|reason| reason == "paper_exchange_exact_fill_reconciliation_incomplete")
        );
        assert!(
            arm.blockers
                .iter()
                .any(|reason| reason == "fill_fee_or_fee_currency_unknown")
        );
    }

    #[test]
    fn action_portfolio_identity_preserves_exact_variant_and_fails_closed_on_missing_or_mixed_identity()
     {
        let mut first = action_fill(
            "candidate-first",
            "buy",
            1,
            "candidate",
            "candidate-a",
            "sha256:candidate",
        );
        let mut mixed = action_fill(
            "candidate-mixed",
            "buy",
            2,
            "candidate",
            "candidate-a",
            "sha256:candidate",
        );
        let mixed_lineage = mixed.action_arm_lineage.as_mut().unwrap();
        mixed_lineage.catalogue_id = "CONT-BP".to_owned();
        mixed_lineage.variant_id = "different-variant".to_owned();
        let mixed_identity = build_action_scoped_portfolio_evidence(
            &[first.clone(), mixed],
            Some("test-epoch"),
            Some(0),
            2,
            Some(1_000),
            3_000,
            &[],
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let mixed_arm = &mixed_identity.comparisons[0].candidate_arms[0];
        assert_eq!(mixed_arm.catalogue_id, "REV-SFP");
        assert_eq!(mixed_arm.variant_id, "confirmation-close");
        assert!(
            mixed_arm
                .blockers
                .contains(&"mismatched_action_identity_within_arm".to_owned())
        );

        let lineage = first.action_arm_lineage.as_mut().unwrap();
        lineage.catalogue_id.clear();
        lineage.variant_id.clear();
        let missing_identity = build_action_scoped_portfolio_evidence(
            &[first],
            Some("test-epoch"),
            Some(0),
            1,
            Some(1_000),
            3_000,
            &[],
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        let missing_arm = &missing_identity.comparisons[0].candidate_arms[0];
        assert!(missing_arm.catalogue_id.is_empty());
        assert!(missing_arm.variant_id.is_empty());
        assert!(
            missing_arm
                .blockers
                .contains(&"action_arm_lineage_missing_catalogue_id".to_owned())
        );
        assert!(
            missing_arm
                .blockers
                .contains(&"action_arm_lineage_missing_variant_id".to_owned())
        );
    }

    #[test]
    fn isolated_offline_action_cash_fx_marks_daily_returns_and_finalizes_flat_days_after_restart_boundaries()
     {
        // Deterministic source-shaped records stay in this test's temporary
        // SQLite database and are never inserted into production evidence.
        const DAY_MS: u64 = 86_400_000;
        let mut baseline = sourced_action_fill(
            "baseline-open",
            1,
            "baseline",
            "baseline",
            "sha256:baseline",
            500,
            "sell",
            0.25,
        );
        let mut candidate = sourced_action_fill(
            "candidate-open",
            2,
            "candidate",
            "candidate-a",
            "sha256:candidate",
            500,
            "buy",
            0.25,
        );
        let candidate_partial = sourced_action_fill(
            "candidate-partial",
            3,
            "candidate",
            "candidate-a",
            "sha256:candidate",
            600,
            "buy",
            0.10,
        );
        baseline.paper_exchange_settled_execution_evidence =
            Some(serde_json::json!({"source":"offline-settled-receipt"}));
        candidate.paper_exchange_settled_execution_evidence =
            Some(serde_json::json!({"source":"offline-settled-receipt"}));
        let persistence_path = std::env::temp_dir().join(format!(
            "position-management-action-fill-fx-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let source_cashflow = candidate.action_fill_cashflow_evidence.clone().unwrap();
        let ledger = Ledger {
            fill_id_epoch: Some("test-epoch".to_owned()),
            fill_id_sequence: 3,
            trades: vec![
                baseline.clone(),
                candidate.clone(),
                candidate_partial.clone(),
            ],
            ..Ledger::default()
        };
        save_sqlite_ledger_at(&persistence_path, &ledger, 1_000, true).unwrap();
        let restored = load_sqlite_ledger(&persistence_path).unwrap();
        assert_eq!(
            restored.trades[1].action_fill_cashflow_evidence.as_ref(),
            Some(&source_cashflow)
        );
        let _ = std::fs::remove_file(&persistence_path);
        let _ = std::fs::remove_file(persistence_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(persistence_path.with_extension("sqlite-shm"));
        let make_fx = |as_of: u64| {
            let timestamp = as_of.saturating_sub(1);
            (
                BTreeMap::from([("USD".to_owned(), 1.0), ("USDT".to_owned(), 1.0)]),
                BTreeMap::from([("USD".to_owned(), 0), ("USDT".to_owned(), timestamp)]),
                BTreeMap::from([("USDT".to_owned(), format!("USDT-USD:{timestamp}"))]),
            )
        };
        let make_snapshot = |trades: &[PositionTrade],
                             start: u64,
                             end: u64,
                             cursor: u64,
                             previous: Option<&ActionScopedPortfolioEvidenceV1>,
                             position_open: bool| {
            let fx = make_fx(end);
            let marks = if position_open {
                vec![action_mark(end, cursor + 100, 101.0, 102.0)]
            } else {
                Vec::new()
            };
            build_action_scoped_portfolio_evidence(
                trades,
                Some("test-epoch"),
                Some(cursor.saturating_sub(1)),
                cursor,
                Some(start),
                end,
                &marks,
                previous,
                &fx.0,
                &fx.1,
                &fx.2,
            )
        };

        let day_one_close = DAY_MS - 2_000;
        let first = make_snapshot(
            &[
                baseline.clone(),
                candidate.clone(),
                candidate_partial.clone(),
            ],
            0,
            day_one_close,
            2,
            None,
            true,
        );
        let first_candidate = &first.comparisons[0].candidate_arms[0];
        assert_eq!(
            first.comparisons[0].baseline_arms[0]
                .position_mark_evidence
                .as_ref()
                .unwrap()
                .executable_close_price,
            102.0,
            "short positions mark to the executable ask"
        );
        assert!(first_candidate.complete, "{:?}", first_candidate.blockers);
        assert_eq!(
            first_candidate.capital_basis,
            "shared_action_authorized_notional_cap_usd"
        );
        assert_eq!(first_candidate.action_cashflow_complete_count, 2);
        assert_eq!(first_candidate.assignment_ids.len(), 1);
        assert!((first_candidate.closing_equity_usd.unwrap() - 500.315).abs() < 1e-8);
        assert!(
            first_candidate.daily_portfolio_returns[0]
                .candidate_return_pct
                .is_some()
        );
        assert_eq!(
            first_candidate.daily_portfolio_returns[0].daily_capital_usd,
            Some(500.0)
        );
        assert!(
            (first_candidate.daily_portfolio_returns[0]
                .daily_net_pnl_usd
                .unwrap()
                - 0.315)
                .abs()
                < 1e-8
        );
        assert!(!first_candidate.daily_portfolio_returns[0].complete);

        let day_two_start = DAY_MS;
        let second = make_snapshot(
            &[
                baseline.clone(),
                candidate.clone(),
                candidate_partial.clone(),
            ],
            day_one_close,
            day_two_start + 1_000,
            2,
            Some(&first),
            true,
        );
        let second_candidate = &second.comparisons[0].candidate_arms[0];
        assert!(second_candidate.daily_portfolio_returns[0].complete);
        assert_eq!(second_candidate.daily_portfolio_returns[0].utc_day, "0");

        let baseline_close = sourced_action_fill(
            "baseline-close",
            4,
            "baseline",
            "baseline",
            "sha256:baseline",
            day_two_start + 500,
            "buy",
            0.25,
        );
        let candidate_close = sourced_action_fill(
            "candidate-close",
            5,
            "candidate",
            "candidate-a",
            "sha256:candidate",
            day_two_start + 500,
            "sell",
            0.35,
        );
        let open_and_close = [
            baseline,
            candidate,
            candidate_partial,
            baseline_close,
            candidate_close,
        ];
        let day_two_close = 2 * DAY_MS - 2_000;
        let third = make_snapshot(
            &open_and_close,
            day_two_start + 1_000,
            day_two_close,
            5,
            Some(&second),
            false,
        );
        let third_candidate = &third.comparisons[0].candidate_arms[0];
        assert_eq!(third_candidate.closing_position_quantity, Some(0.0));
        assert!(
            third_candidate.daily_portfolio_returns[1]
                .candidate_return_pct
                .is_some()
        );
        assert_eq!(
            third_candidate.daily_portfolio_returns[1].candidate_flat,
            Some(false)
        );

        let day_three_start = 2 * DAY_MS;
        let fourth = make_snapshot(
            &open_and_close,
            day_two_close,
            day_three_start + 1_000,
            5,
            Some(&third),
            false,
        );
        let fourth_candidate = &fourth.comparisons[0].candidate_arms[0];
        assert_eq!(
            fourth_candidate.daily_portfolio_returns[2].candidate_flat,
            Some(true)
        );
        assert!(!fourth_candidate.daily_portfolio_returns[2].complete);

        let day_three_close = 3 * DAY_MS - 2_000;
        let fifth = make_snapshot(
            &open_and_close,
            day_three_start + 1_000,
            day_three_close,
            5,
            Some(&fourth),
            false,
        );
        let sixth = make_snapshot(
            &open_and_close,
            day_three_close,
            3 * DAY_MS + 1_000,
            5,
            Some(&fifth),
            false,
        );
        let sixth_candidate = &sixth.comparisons[0].candidate_arms[0];
        assert!(sixth_candidate.daily_portfolio_returns[2].complete);
        assert!(sixth_candidate.flat_days_utc.iter().any(|day| day == "2"));
        assert!(sixth_candidate.fill_evidence.iter().all(|fill| {
            fill.action_fill_cashflow_evidence
                .as_ref()
                .is_some_and(|evidence| evidence.complete)
        }));
    }

    #[test]
    fn usd_cash_has_fixed_parity_valuation_without_an_upstream_rate_snapshot() {
        let (rates, timestamps, source_ids) = fixed_usd_parity_fx_mark();
        assert_eq!(rates, BTreeMap::from([("USD".to_owned(), 1.0)]));
        assert_eq!(timestamps, BTreeMap::from([("USD".to_owned(), 0)]));
        assert_eq!(
            source_ids.get("USD").map(String::as_str),
            Some("fixed-usd-parity:0")
        );
    }

    fn market_mark_fixture(
        updated_at_ms: u64,
        source_system: &str,
        source_epoch: &str,
        source_cursor: u64,
        source_record_id: &str,
    ) -> MarketMark {
        market_mark_fixture_for_symbol(
            "BTC-USD",
            updated_at_ms,
            source_system,
            source_epoch,
            source_cursor,
            source_record_id,
        )
    }

    fn market_mark_fixture_for_symbol(
        symbol: &str,
        updated_at_ms: u64,
        source_system: &str,
        source_epoch: &str,
        source_cursor: u64,
        source_record_id: &str,
    ) -> MarketMark {
        serde_json::from_value::<MarketMark>(serde_json::json!({
            "symbol": symbol,
            "bid": 99.0,
            "ask": 100.0,
            "mid": 99.5,
            "updated_at_ms": updated_at_ms,
            "source_system": source_system,
            "source_epoch": source_epoch,
            "source_cursor": source_cursor,
            "source_record_id": source_record_id,
        }))
        .map(|mut mark| {
            mark.source_evidence_checked = true;
            mark.source_evidence_verified = true;
            mark
        })
        .unwrap()
    }

    fn open_position_ledger() -> Ledger {
        let mut trade = fill("open", "buy", 1, 2_000);
        trade.symbol = "BTC-USD".to_owned();
        trade.fee_currency = "USD".to_owned();
        Ledger {
            trades: vec![trade],
            initial_cash: 10_000.0,
            fill_id_epoch: Some("test-epoch".to_owned()),
            fill_id_sequence: 1,
            ..Ledger::default()
        }
    }

    #[test]
    fn open_position_mark_capture_is_exact_source_backed_and_restart_fail_closed() {
        let path = std::env::temp_dir().join(format!(
            "position-management-open-mark-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let baseline = Ledger {
            initial_cash: 10_000.0,
            fill_id_epoch: Some("test-epoch".to_owned()),
            ..Ledger::default()
        };
        save_sqlite_ledger_at(&path, &baseline, 1_000, true).unwrap();

        let ledger = open_position_ledger();
        let marks = HashMap::from([(
            "BTC-USD".to_owned(),
            market_mark_fixture(
                2_900,
                "paper_exchange.market_data_cache",
                "book-epoch-7",
                9,
                "paper-book:v1:book-epoch-7:BTC-USD:9",
            ),
        )]);
        save_sqlite_ledger_with_market_marks_at(&path, &ledger, 3_000, false, &marks).unwrap();
        let captured = latest_portfolio_evidence(&path).unwrap();
        assert!(captured.complete);
        assert!(captured.open_position_valuation_complete);
        assert_eq!(captured.market_mark_at_utc_ms, Some(3_000));
        assert_eq!(
            captured.valuation_status,
            "source_backed_positions_pending_independent_reconciliation"
        );
        assert_eq!(captured.position_valuations.len(), 1);
        let valuation = &captured.position_valuations[0];
        assert_eq!(valuation.close_side, "bid");
        assert_eq!(valuation.close_price, 99.0);
        assert_eq!(valuation.mark_bid, Some(99.0));
        assert_eq!(valuation.mark_ask, Some(100.0));
        assert_eq!(valuation.mark_source_epoch, "book-epoch-7");
        assert_eq!(valuation.mark_source_cursor, 9);
        assert_eq!(
            valuation.mark_source_record_id,
            "paper-book:v1:book-epoch-7:BTC-USD:9"
        );
        assert_eq!(valuation.fx_source_record_id, "fixed-usd-parity:3000");
        let mut legacy_valuation = serde_json::to_value(valuation).unwrap();
        legacy_valuation.as_object_mut().unwrap().remove("mark_bid");
        legacy_valuation.as_object_mut().unwrap().remove("mark_ask");
        let decoded_legacy: PositionValuationEvidenceV1 =
            serde_json::from_value(legacy_valuation).unwrap();
        assert_eq!(decoded_legacy.mark_bid, None);
        assert_eq!(decoded_legacy.mark_ask, None);
        assert!(!captured.portfolio_return_complete);
        assert!(captured.flat_cash_period_net_pnl_usd.is_none());

        // A restart does not reuse this in-memory mark. The persisted interval
        // remains auditable, while the first post-restart checkpoint needs a
        // newly polled mark and cannot bridge the missing checkpoint.
        let restarted = load_sqlite_ledger(&path).unwrap();
        save_sqlite_ledger_at(&path, &restarted, 4_000, false).unwrap();
        let missing = latest_portfolio_evidence(&path).unwrap();
        assert!(!missing.complete);
        assert!(!missing.open_position_valuation_complete);
        assert_eq!(missing.market_mark_at_utc_ms, None);
        assert!(
            missing
                .open_position_valuation_reasons
                .iter()
                .any(|reason| reason == "open_position_market_mark_missing:BTC-USD")
        );

        let fresh_after_restart = HashMap::from([(
            "BTC-USD".to_owned(),
            market_mark_fixture(
                4_500,
                "paper_exchange.market_data_cache",
                "book-epoch-8",
                1,
                "paper-book:v1:book-epoch-8:BTC-USD:1",
            ),
        )]);
        save_sqlite_ledger_with_market_marks_at(
            &path,
            &restarted,
            5_000,
            false,
            &fresh_after_restart,
        )
        .unwrap();
        let resumed = latest_portfolio_evidence(&path).unwrap();
        assert!(resumed.open_position_valuation_complete);
        assert!(!resumed.complete);
        assert!(
            resumed
                .completeness_reasons
                .iter()
                .any(|reason| reason == "no_contiguous_complete_baseline_interval")
        );

        let db = rusqlite::Connection::open(&path).unwrap();
        let row_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM portfolio_evidence_intervals",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(row_count, 4);
        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn open_position_marks_reject_stale_and_mismatched_provenance() {
        let positions = summarize_positions(&open_position_ledger().trades).positions;
        let fx_rates = BTreeMap::from([("USD".to_owned(), 1.0)]);
        let fx_times = BTreeMap::from([("USD".to_owned(), 0)]);
        let fx_sources = BTreeMap::from([("USD".to_owned(), "fixed-usd-parity:v1".to_owned())]);
        for (mark, expected_reason) in [
            (
                market_mark_fixture(
                    1_000,
                    "paper_exchange.market_data_cache",
                    "epoch",
                    1,
                    "book",
                ),
                "open_position_market_mark_provenance_invalid_or_stale:BTC-USD",
            ),
            (
                market_mark_fixture(9_900, "other-source", "epoch", 1, "book"),
                "open_position_market_mark_provenance_invalid_or_stale:BTC-USD",
            ),
            (
                market_mark_fixture(9_900, "paper_exchange.market_data_cache", "", 1, "book"),
                "open_position_market_mark_provenance_invalid_or_stale:BTC-USD",
            ),
        ] {
            let marks = HashMap::from([("BTC-USD".to_owned(), mark)]);
            let (_, complete, reasons) = capture_open_position_valuations(
                &positions,
                &marks,
                &fx_rates,
                &fx_times,
                &fx_sources,
                10_000,
            );
            assert!(!complete);
            assert!(reasons.iter().any(|reason| reason == expected_reason));
        }
        let (rows, complete, reasons) = capture_open_position_valuations(
            &positions,
            &HashMap::new(),
            &fx_rates,
            &fx_times,
            &fx_sources,
            3_000,
        );
        assert!(rows.is_empty());
        assert!(!complete);
        assert_eq!(reasons, vec!["open_position_market_mark_missing:BTC-USD"]);

        let mut unverified = market_mark_fixture(
            9_900,
            "paper_exchange.market_data_cache",
            "epoch",
            1,
            "book",
        );
        unverified.source_evidence_verified = false;
        let (_, complete, reasons) = capture_open_position_valuations(
            &positions,
            &HashMap::from([("BTC-USD".to_owned(), unverified)]),
            &fx_rates,
            &fx_times,
            &fx_sources,
            10_000,
        );
        assert!(!complete);
        assert_eq!(
            reasons,
            vec!["open_position_market_mark_source_evidence_unverified:BTC-USD"]
        );
    }

    #[test]
    fn open_position_mark_lineage_records_both_sides_and_selects_executable_close_side() {
        let mut ledger = open_position_ledger();
        let mut short = fill("open-short", "sell", 2, 2_100);
        short.symbol = "ETH-USD".to_owned();
        short.fee_currency = "USD".to_owned();
        ledger.trades.push(short);
        let positions = summarize_positions(&ledger.trades).positions;
        let marks = HashMap::from([
            (
                "BTC-USD".to_owned(),
                market_mark_fixture(
                    9_900,
                    "paper_exchange.market_data_cache",
                    "epoch",
                    1,
                    "book",
                ),
            ),
            (
                "ETH-USD".to_owned(),
                market_mark_fixture_for_symbol(
                    "ETH-USD",
                    9_900,
                    "paper_exchange.market_data_cache",
                    "epoch",
                    2,
                    "book-2",
                ),
            ),
        ]);
        let (rows, complete, reasons) = capture_open_position_valuations(
            &positions,
            &marks,
            &BTreeMap::from([("USD".to_owned(), 1.0)]),
            &BTreeMap::from([("USD".to_owned(), 0)]),
            &BTreeMap::from([("USD".to_owned(), "fixed-usd-parity:v1".to_owned())]),
            10_000,
        );

        assert!(complete, "{reasons:?}");
        assert_eq!(rows.len(), 2);
        let long = rows.iter().find(|row| row.symbol == "BTC-USD").unwrap();
        assert_eq!(long.position_side, "long");
        assert_eq!(long.close_side, "bid");
        assert_eq!(long.close_price, 99.0);
        assert_eq!((long.mark_bid, long.mark_ask), (Some(99.0), Some(100.0)));
        let short = rows.iter().find(|row| row.symbol == "ETH-USD").unwrap();
        assert_eq!(short.position_side, "short");
        assert_eq!(short.close_side, "ask");
        assert_eq!(short.close_price, 100.0);
        assert_eq!((short.mark_bid, short.mark_ask), (Some(99.0), Some(100.0)));
    }

    #[test]
    fn open_position_mark_capture_requires_timestamp_aligned_fx_identity() {
        let mut ledger = open_position_ledger();
        ledger.trades[0].symbol = "BTC-USDT".to_owned();
        ledger.trades[0].fee_currency = "USDT".to_owned();
        let positions = summarize_positions(&ledger.trades).positions;
        let marks = HashMap::from([(
            "BTC-USDT".to_owned(),
            market_mark_fixture_for_symbol(
                "BTC-USDT",
                199_900,
                "paper_exchange.market_data_cache",
                "epoch",
                1,
                "paper-book:v1:epoch:BTC-USDT:1",
            ),
        )]);
        let rates = BTreeMap::from([("USDT".to_owned(), 1.0)]);
        let times = BTreeMap::from([("USDT".to_owned(), 199_000)]);
        let sources = BTreeMap::from([("USDT".to_owned(), "fx-usdt:199000".to_owned())]);
        let (_, complete, reasons) =
            capture_open_position_valuations(&positions, &marks, &rates, &times, &sources, 200_000);
        assert!(complete, "{reasons:?}");

        for (rates, times, sources, expected_reason) in [
            (
                BTreeMap::new(),
                times.clone(),
                sources.clone(),
                "open_position_quote_fx_missing:BTC-USDT",
            ),
            (
                rates.clone(),
                BTreeMap::new(),
                sources.clone(),
                "open_position_quote_fx_timestamp_missing:BTC-USDT",
            ),
            (
                rates.clone(),
                times.clone(),
                BTreeMap::new(),
                "open_position_quote_fx_source_identity_missing:BTC-USDT",
            ),
            (
                rates.clone(),
                BTreeMap::from([("USDT".to_owned(), 1)]),
                sources.clone(),
                "open_position_quote_fx_invalid_or_stale:BTC-USDT",
            ),
        ] {
            let (_, complete, reasons) = capture_open_position_valuations(
                &positions, &marks, &rates, &times, &sources, 200_000,
            );
            assert!(!complete);
            assert!(reasons.iter().any(|reason| reason == expected_reason));
        }
    }

    fn opening_evidence_page(amount: f64) -> serde_json::Value {
        serde_json::json!({
            "schema_version": "paper_exchange_financial_evidence:v1",
            "evidence_kind": "paper_exchange_source_attributed_account_evidence",
            "source_epoch": "pex-financial-epoch-1",
            "cursor_kind": "financial_event",
            "after_cursor": 0,
            "page_complete": true,
            "execution_history_empty": true,
            "opening_capital_status": "explicit_simulator_opening_capital_captured",
            "events": [{
                "source_cursor": 1,
                "source_system": "paper_exchange_simulator_account_configuration",
                "source_epoch": "match-ledger-epoch-1",
                "source_record_id": "opening-capital:paper-default",
                "source_timestamp_utc_ms": 1_000,
                "event": {
                    "schema_version": "paper_exchange_financial_evidence:v1",
                    "event_id": "opening-1",
                    "source_system": "paper_exchange_simulator_account_configuration",
                    "source_epoch": "match-ledger-epoch-1",
                    "source_cursor": 1,
                    "source_record_id": "opening-capital:paper-default",
                    "source_timestamp_utc_ms": 1_000,
                    "event_type": "account_balance",
                    "portfolio_id": "paper-default",
                    "boundary": "opening",
                    "balances_by_currency": {"USD": amount},
                },
            }],
        })
    }

    #[tokio::test]
    async fn startup_opening_evidence_fetch_retries_transient_rsocket_unavailability() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let page = opening_evidence_page(10_000.0);
        let page_for_fetch = page.clone();
        let calls_for_fetch = std::sync::Arc::clone(&calls);
        let fetched = fetch_initial_paper_evidence_with_retry(move || {
            let calls = std::sync::Arc::clone(&calls_for_fetch);
            let page = page_for_fetch.clone();
            async move {
                if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                    anyhow::bail!("RSocket not ready")
                }
                Ok(page)
            }
        })
        .await
        .unwrap();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert!(
            paper_exchange_opening_capital_reference(&fetched, "paper-default", 10_000.0).is_some()
        );
    }

    #[test]
    fn clean_start_baseline_requires_an_exact_independent_paper_capital_event() {
        let page = opening_evidence_page(10_000.0);
        assert!(
            paper_exchange_opening_capital_reference(&page, "paper-default", 10_000.0).is_some()
        );
        assert!(
            paper_exchange_opening_capital_reference(&page, "paper-default", 9_999.0).is_none()
        );
        let mut paged_history = page.clone();
        paged_history["page_complete"] = false.into();
        assert!(
            paper_exchange_opening_capital_reference(&paged_history, "paper-default", 10_000.0,)
                .is_some()
        );

        let mut legacy_echo = page.clone();
        legacy_echo["events"][0]["event"]["source_system"] = "position_management".into();
        assert!(
            paper_exchange_opening_capital_reference(&legacy_echo, "paper-default", 10_000.0)
                .is_none()
        );
        let mut existing_execution = page.clone();
        existing_execution["execution_history_empty"] = false.into();
        assert!(
            paper_exchange_opening_capital_reference(
                &existing_execution,
                "paper-default",
                10_000.0
            )
            .is_none()
        );
        assert!(should_initialize_clean_start_baseline(&Ledger::default()));
        let interrupted_clean_start = Ledger {
            fill_id_epoch: Some("attempted-epoch".to_owned()),
            portfolio_baseline_source_system: Some(
                "paper_exchange_simulator_account_configuration".to_owned(),
            ),
            portfolio_baseline_source_record_id: Some("opening-capital:paper-default".to_owned()),
            portfolio_baseline_source_epoch: Some("paper-exchange-epoch".to_owned()),
            portfolio_baseline_source_cursor: Some(1),
            ..Ledger::default()
        };
        assert!(should_initialize_clean_start_baseline(
            &interrupted_clean_start
        ));

        let mut legacy = Ledger::default();
        legacy.trades.push(fill("legacy", "buy", 1, 500));
        assert!(!should_initialize_clean_start_baseline(&legacy));
        let mut topped_up = Ledger::default();
        topped_up.topups.push(AccountTopup {
            amount: 1.0,
            timestamp: 1,
            ..AccountTopup::default()
        });
        assert!(!should_initialize_clean_start_baseline(&topped_up));
        let mut ordered = Ledger::default();
        ordered.orders.push(
            serde_json::from_value(serde_json::json!({
                "id":"legacy-order", "symbol":"BTC-USDT", "side":"buy", "quantity":1.0,
                "remaining_quantity":1.0, "limit_price":10.0, "timestamp":1
            }))
            .unwrap(),
        );
        assert!(!should_initialize_clean_start_baseline(&ordered));
    }

    #[test]
    fn clean_start_baseline_source_link_survives_restart_without_duplicate_baseline() {
        let path = std::env::temp_dir().join(format!(
            "position-management-clean-baseline-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let mut ledger = Ledger {
            initial_cash: 10_000.0,
            fill_id_epoch: Some(create_fill_id_epoch(1_000)),
            ..Ledger::default()
        };
        ledger.portfolio_baseline_source_system =
            Some("paper_exchange_simulator_account_configuration".to_owned());
        ledger.portfolio_baseline_source_record_id =
            Some("opening-capital:paper-default".to_owned());
        ledger.portfolio_baseline_source_epoch = Some("pex-financial-epoch-1".to_owned());
        ledger.portfolio_baseline_source_cursor = Some(1);
        save_sqlite_ledger_at(&path, &ledger, 1_000, true).unwrap();

        let baseline = latest_portfolio_evidence(&path).unwrap();
        assert!(baseline.is_baseline && baseline.complete);
        assert_eq!(
            baseline.baseline_source.as_deref(),
            Some("paper_exchange_simulator_opening_capital_v1")
        );
        assert_eq!(
            baseline.baseline_independent_source_system.as_deref(),
            Some("paper_exchange_simulator_account_configuration")
        );
        assert_eq!(
            baseline.baseline_independent_source_record_id.as_deref(),
            Some("opening-capital:paper-default")
        );
        assert_eq!(
            baseline.baseline_independent_source_epoch.as_deref(),
            Some("pex-financial-epoch-1")
        );
        assert_eq!(baseline.baseline_independent_source_cursor, Some(1));

        let restarted = load_sqlite_ledger(&path).unwrap();
        assert_eq!(restarted.fill_id_epoch, ledger.fill_id_epoch);
        assert_eq!(
            restarted.portfolio_baseline_source_record_id,
            ledger.portfolio_baseline_source_record_id
        );
        save_sqlite_ledger_at(&path, &restarted, 2_000, false).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        let (rows, baselines): (i64, i64) = db.query_row(
            "SELECT COUNT(*), SUM(CASE WHEN json_extract(payload, '$.is_baseline') = 1 THEN 1 ELSE 0 END)
             FROM portfolio_evidence_intervals",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(rows, 2);
        assert_eq!(baselines, 1);
        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    fn fill(id: &str, side: &str, sequence: u64, timestamp: u64) -> PositionTrade {
        let mut trade: PositionTrade = serde_json::from_value(serde_json::json!({
            "id": id,
            "symbol": "BTC-USDT",
            "side": side,
            "quantity": 1.0,
            "execution_price": 100.0,
            "timestamp": timestamp,
            "parent_order_id": format!("order-{id}"),
            "fee": 0.1,
            "fee_known": true,
            "fee_currency": "USDT"
        }))
        .unwrap();
        trade.fill_id = Some(format!("pm-fill:v1:test-epoch:{sequence}"));
        trade
    }

    #[test]
    fn portfolio_intervals_persist_unknown_baseline_flat_period_and_cursor_across_restart() {
        let path = std::env::temp_dir().join(format!(
            "position-management-portfolio-evidence-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let ledger = Ledger {
            fill_id_epoch: Some("test-epoch".to_owned()),
            fill_id_sequence: 1,
            trades: vec![fill("open", "buy", 1, 900)],
            topups: vec![AccountTopup {
                amount: 50.0,
                timestamp: 800,
                ..AccountTopup::default()
            }],
            ..Ledger::default()
        };

        save_sqlite_ledger_at(&path, &ledger, 1_000, true).unwrap();
        save_sqlite_ledger_at(&path, &ledger, 1_000, true).unwrap();
        let restarted = load_sqlite_ledger(&path).unwrap();
        assert_eq!(restarted.fill_id_epoch.as_deref(), Some("test-epoch"));
        assert_eq!(restarted.fill_id_sequence, 1);
        let mut ledger = restarted;
        ledger.trades.push(fill("close", "sell", 2, 1_500));
        ledger.fill_id_sequence = 2;
        save_sqlite_ledger_at(&path, &ledger, 2_000, false).unwrap();
        ledger.topups.push(AccountTopup {
            amount: 25.0,
            timestamp: 2_500,
            ..AccountTopup::default()
        });
        save_sqlite_ledger_at(&path, &ledger, 3_000, false).unwrap();
        ledger.topups.push(AccountTopup {
            amount: 10.0,
            timestamp: 70_000,
            ..AccountTopup::default()
        });
        save_sqlite_ledger_at(&path, &ledger, 70_001, false).unwrap();

        let db = rusqlite::Connection::open(&path).unwrap();
        let rows = {
            let mut statement = db.prepare(
                "SELECT payload FROM portfolio_evidence_intervals ORDER BY observed_at_ms, rowid",
            ).unwrap();
            statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .map(|row| {
                    serde_json::from_str::<PortfolioEvidenceIntervalV1>(&row.unwrap()).unwrap()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(rows.len(), 4, "same checkpoint retry must be idempotent");
        assert_eq!(rows[0].ledger_epoch.as_deref(), Some("test-epoch"));
        assert_eq!(rows[0].fill_cursor_end, 1);
        assert_eq!(rows[0].baseline_source, None);
        assert!(!rows[0].complete, "unknown initial state must fail closed");
        assert_eq!(rows[1].fill_cursor_start, Some(1));
        assert_eq!(rows[1].fill_cursor_end, 2);
        assert!(
            rows[1]
                .explicit_flat_symbols
                .iter()
                .any(|symbol| symbol == "BTC-USDT")
        );
        assert!(rows[1].cash_movements_by_currency.get("USDT").is_some());
        assert!(rows[0].cash_movements_by_currency.get("USD").is_some());
        assert_eq!(rows[2].interval_start_utc_ms, Some(2_000));
        assert!(
            rows[2]
                .explicit_flat_symbols
                .iter()
                .any(|symbol| symbol == "BTC-USDT")
        );
        assert!(rows[3].heartbeat_gap);
        assert!(rows[3].coverage_gap);
        assert!(rows.iter().all(|row| !row.complete));

        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn source_complete_flat_recovery_appends_a_new_reporting_baseline_after_restart() {
        let path = std::env::temp_dir().join(format!(
            "position-management-portfolio-recovered-baseline-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let mut ledger = Ledger {
            initial_cash: 10_000.0,
            fill_id_epoch: Some("test-epoch".to_owned()),
            ..Ledger::default()
        };
        save_sqlite_ledger_at(&path, &ledger, 1_000, true).unwrap();
        let original_baseline = latest_portfolio_evidence(&path).unwrap();
        assert!(original_baseline.is_baseline && original_baseline.complete);

        let mut opening_fill = fill("open", "buy", 1, 2_000);
        opening_fill.symbol = "BTC-USD".to_owned();
        opening_fill.fee_currency = "USD".to_owned();
        ledger.trades.push(opening_fill);
        ledger.fill_id_sequence = 1;
        save_sqlite_ledger_at(&path, &ledger, 3_000, false).unwrap();
        let unvalued = latest_portfolio_evidence(&path).unwrap();
        assert!(!unvalued.complete);
        assert!(
            unvalued
                .completeness_reasons
                .iter()
                .any(|reason| reason == "open_position_market_mark_missing:BTC-USD")
        );

        // Simulate process restart during the unvalued interval.
        let mut restarted = load_sqlite_ledger(&path).unwrap();
        let mut closing_fill = fill("close", "sell", 2, 4_000);
        closing_fill.symbol = "BTC-USD".to_owned();
        closing_fill.fee_currency = "USD".to_owned();
        restarted.trades.push(closing_fill);
        restarted.fill_id_sequence = 2;
        save_sqlite_ledger_at(&path, &restarted, 5_000, false).unwrap();
        let recovered_baseline = latest_portfolio_evidence(&path).unwrap();
        assert!(recovered_baseline.is_baseline && recovered_baseline.complete);
        assert_eq!(
            recovered_baseline.baseline_source.as_deref(),
            Some("position_manager_recovered_flat_cash_checkpoint_v1")
        );
        assert_eq!(
            recovered_baseline.baseline_reason.as_deref(),
            Some("recovered_after_incomplete_interval_at_source_complete_flat_boundary")
        );
        assert!((recovered_baseline.opening_cash_amount.unwrap() - 9_999.8).abs() < 1e-8);
        assert_eq!(
            recovered_baseline.baseline_independent_source_record_id,
            None
        );
        assert_eq!(
            recovered_baseline.baseline_evidence_id.as_deref(),
            Some(recovered_baseline.evidence_id.as_str())
        );
        assert!(!recovered_baseline.portfolio_return_complete);
        assert!(recovered_baseline.flat_cash_period_net_pnl_usd.is_none());
        assert!(recovered_baseline.gap_before_baseline);

        // Historical rows remain unchanged and the new period continues from
        // the append-only anchor after another restart.
        let db = rusqlite::Connection::open(&path).unwrap();
        let rows = {
            let mut statement = db
                .prepare(
                    "SELECT payload FROM portfolio_evidence_intervals ORDER BY observed_at_ms, rowid",
                )
                .unwrap();
            statement
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .map(|row| {
                    serde_json::from_str::<PortfolioEvidenceIntervalV1>(&row.unwrap()).unwrap()
                })
                .collect::<Vec<_>>()
        };
        drop(db);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].evidence_id, original_baseline.evidence_id);
        assert!(!rows[1].complete);
        assert!(rows[2].is_baseline);
        let next_ledger = load_sqlite_ledger(&path).unwrap();
        save_sqlite_ledger_at(&path, &next_ledger, 6_000, false).unwrap();
        let next_period = latest_portfolio_evidence(&path).unwrap();
        assert!(next_period.complete && !next_period.is_baseline);
        assert_eq!(next_period.interval_start_utc_ms, Some(5_000));
        assert_eq!(
            next_period.baseline_evidence_id.as_deref(),
            Some(recovered_baseline.evidence_id.as_str())
        );
        assert!(next_period.portfolio_return_complete);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn explicit_flat_baseline_heartbeat_topup_and_fill_coverage_survive_restart() {
        let path = std::env::temp_dir().join(format!(
            "position-management-portfolio-baseline-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let mut ledger = Ledger {
            initial_cash: 10_000.0,
            fill_id_epoch: Some("test-epoch".to_owned()),
            fill_id_sequence: 2,
            trades: vec![fill("open", "buy", 1, 900), fill("close", "sell", 2, 950)],
            topups: vec![AccountTopup {
                amount: 50.0,
                timestamp: 800,
                ..AccountTopup::default()
            }],
            ..Ledger::default()
        };
        save_sqlite_ledger_at(&path, &ledger, 1_000, true).unwrap();
        let restarted = load_sqlite_ledger(&path).unwrap();
        let baseline = latest_portfolio_evidence(&path).unwrap();
        assert!(baseline.is_baseline && baseline.complete, "{baseline:?}");
        assert_eq!(
            baseline.baseline_source.as_deref(),
            Some("position_manager_account_fill_topup_ledger_v1")
        );
        assert_eq!(baseline.opening_cash_amount, Some(ledger.initial_cash));
        assert_eq!(baseline.opening_cash_currency.as_deref(), Some("USD"));
        assert_eq!(baseline.ledger_epoch.as_deref(), Some("test-epoch"));
        assert_eq!(baseline.fill_cursor_end, 2);
        assert_eq!(baseline.topup_cursor_end, 1);
        assert_eq!(baseline.unknown_cashflow_fills, 0);
        assert!(
            baseline
                .provenance
                .iter()
                .any(|source| source == "position_manager_account_api_usd_cash_baseline")
        );
        assert!(
            baseline
                .explicit_flat_symbols
                .iter()
                .any(|symbol| symbol == "BTC-USDT")
        );
        assert_eq!(
            baseline.cash_balances_by_currency.get("USD"),
            Some(&10_050.0)
        );

        save_sqlite_ledger_at(&path, &restarted, 30_000, false).unwrap();
        let heartbeat = latest_portfolio_evidence(&path).unwrap();
        assert!(heartbeat.complete && !heartbeat.heartbeat_gap);
        assert_eq!(heartbeat.interval_start_utc_ms, Some(1_000));
        assert_eq!(
            heartbeat.baseline_evidence_id.as_deref(),
            Some(baseline.evidence_id.as_str())
        );

        ledger.topups.push(AccountTopup {
            amount: 25.0,
            timestamp: 31_000,
            ..AccountTopup::default()
        });
        save_sqlite_ledger_at(&path, &ledger, 32_000, false).unwrap();
        let after_topup = latest_portfolio_evidence(&path).unwrap();
        assert!(after_topup.complete);
        assert_eq!(after_topup.topup_cursor_start, Some(1));
        assert_eq!(after_topup.topup_cursor_end, 2);
        assert_eq!(
            after_topup.cash_movements_by_currency.get("USD"),
            Some(&25.0)
        );
        assert_eq!(
            after_topup.cash_balances_by_currency.get("USD"),
            Some(&10_075.0)
        );
        assert!(!after_topup.portfolio_return_complete);
        assert!(after_topup.flat_cash_period_net_pnl_usd.is_none());
        assert!(
            after_topup
                .portfolio_return_completeness_reasons
                .iter()
                .any(|reason| reason == "closing_timestamp_aligned_fx_valuation_incomplete")
        );

        ledger.trades.push(fill("reopen", "buy", 3, 33_000));
        ledger.fill_id_sequence = 3;
        save_sqlite_ledger_at(&path, &ledger, 34_000, false).unwrap();
        let after_fill = latest_portfolio_evidence(&path).unwrap();
        assert!(!after_fill.complete);
        assert_eq!(after_fill.fill_cursor_end, 3);
        assert!(after_fill.cash_movements_by_currency.contains_key("USDT"));
        assert!(
            after_fill
                .portfolio_return_completeness_reasons
                .iter()
                .any(|reason| reason == "open_positions_not_valued_at_interval_end")
        );

        save_sqlite_ledger_at(&path, &ledger, 94_001, false).unwrap();
        let after_gap = latest_portfolio_evidence(&path).unwrap();
        assert!(after_gap.heartbeat_gap && after_gap.coverage_gap);
        assert!(!after_gap.complete);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn unknown_baseline_and_allocator_epoch_change_fail_closed_until_reanchored() {
        let path = std::env::temp_dir().join(format!(
            "position-management-portfolio-epoch-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        save_sqlite_ledger_at(&path, &Ledger::default(), 1_000, true).unwrap();
        let unknown = latest_portfolio_evidence(&path).unwrap();
        assert!(!unknown.complete && unknown.baseline_source.is_none());
        assert!(unknown.coverage_gap);

        let mut ledger = Ledger {
            fill_id_epoch: Some("epoch-a".to_owned()),
            initial_cash: 10_000.0,
            ..Ledger::default()
        };
        save_sqlite_ledger_at(&path, &ledger, 2_000, true).unwrap();
        assert!(latest_portfolio_evidence(&path).unwrap().complete);
        ledger.fill_id_epoch = Some("epoch-b".to_owned());
        save_sqlite_ledger_at(&path, &ledger, 3_000, false).unwrap();
        let changed = latest_portfolio_evidence(&path).unwrap();
        assert!(!changed.complete && changed.coverage_gap);
        assert!(
            changed
                .completeness_reasons
                .iter()
                .any(|reason| reason == "fill_allocator_epoch_changed")
        );
        save_sqlite_ledger_at(&path, &ledger, 4_000, true).unwrap();
        let reanchored = latest_portfolio_evidence(&path).unwrap();
        assert!(reanchored.is_baseline && reanchored.complete);
        assert_eq!(reanchored.ledger_epoch.as_deref(), Some("epoch-b"));
        assert!(reanchored.gap_before_baseline && reanchored.ledger_epoch_changed);

        let mut unknown_fee = fill("unknown-fee", "buy", 1, 5_000);
        unknown_fee.fill_id = Some("pm-fill:v1:epoch-b:1".to_owned());
        unknown_fee.fee_known = false;
        unknown_fee.fee_currency.clear();
        ledger.trades.push(unknown_fee);
        ledger.fill_id_sequence = 1;
        save_sqlite_ledger_at(&path, &ledger, 5_000, false).unwrap();
        let incomplete_fee = latest_portfolio_evidence(&path).unwrap();
        assert!(!incomplete_fee.complete);
        assert_eq!(incomplete_fee.unknown_cashflow_fills, 1);
        assert!(
            incomplete_fee
                .completeness_reasons
                .iter()
                .any(|reason| reason == "one_or_more_fill_fees_unknown")
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    fn latest_portfolio_evidence(
        path: &std::path::Path,
    ) -> anyhow::Result<PortfolioEvidenceIntervalV1> {
        let db = rusqlite::Connection::open(path)?;
        let payload = db.query_row(
            "SELECT payload FROM portfolio_evidence_intervals ORDER BY observed_at_ms DESC, rowid DESC LIMIT 1",
            [],
            |row| row.get::<_, String>(0),
        )?;
        Ok(serde_json::from_str(&payload)?)
    }

    #[tokio::test]
    async fn batched_snapshot_keeps_cutoff_consistent_during_append() {
        let trade: PositionTrade = serde_json::from_value(serde_json::json!({
            "id": "original", "symbol": "BTC-USDT", "side": "buy",
            "quantity": 1.0, "execution_price": 100.0, "timestamp": 1
        }))
        .unwrap();
        let ledger = Mutex::new(Ledger {
            trades: vec![trade.clone(); 300],
            initial_cash: 1000.0,
            ..Ledger::default()
        });
        let (snapshot, ()) = tokio::join!(snapshot_position_ledger(&ledger), async {
            let mut ledger = ledger.lock().await;
            ledger.trades.push(trade);
            ledger.initial_cash = 2000.0;
        });
        assert_eq!(snapshot.0.trades.len(), 300);
        assert_eq!(snapshot.0.initial_cash, 1000.0);
        assert!(snapshot.0.trades.iter().all(|trade| trade.id == "original"));
        assert_eq!(ledger.lock().await.trades.len(), 301);
    }

    #[test]
    fn sqlite_ledger_round_trip_preserves_metadata_trades_and_topups() {
        let path = std::env::temp_dir().join(format!(
            "position-management-coverage-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let trade: PositionTrade = serde_json::from_value(serde_json::json!({
            "id": "round-trip", "symbol": "BTC-USDT", "side": "buy",
            "quantity": 0.25, "execution_price": 40000.0, "timestamp": 123
        }))
        .unwrap();
        let mut ledger = Ledger {
            trades: vec![trade],
            initial_cash: 12_345.0,
            topups: vec![AccountTopup {
                amount: 50.0,
                timestamp: 456,
                ..AccountTopup::default()
            }],
            max_leverage: Some(3.0),
            ..Ledger::default()
        };
        let expired: RestingOrder = serde_json::from_value(serde_json::json!({
            "id":"expired-round-trip", "symbol":"BTC-USDT", "side":"buy",
            "quantity":1.0, "remaining_quantity":0.0, "limit_price":99.0,
            "timestamp":456, "parent_order_id":"parent-round-trip",
            "client_order_id":"client-round-trip", "market_path_completeness":"observed_only",
            "market_path":[{
                "source_system":"paper_exchange.match_response", "source_epoch":"epoch-1",
                "source_cursor":7, "source_cursor_kind":"global", "source_capture_complete":true,
                "request_fingerprint":"sha256:7", "attempt_order_id":"attempt-7",
                "parent_order_id":"parent-round-trip", "recorded_at_utc_ms":700,
                "book_updated_at_ms":699, "best_bid":98.0, "best_ask":100.0,
                "reference_price":99.0
            }]
        }))
        .unwrap();
        terminalize_resting_order(&mut ledger, expired, "expired", 800);
        save_sqlite_ledger(&path, &ledger).unwrap();
        let restored = load_sqlite_ledger(&path).unwrap();
        assert_eq!(restored.initial_cash, 12_345.0);
        assert_eq!(restored.max_leverage, Some(3.0));
        assert_eq!(restored.trades.len(), 1);
        assert_eq!(restored.trades[0].id, "round-trip");
        assert_eq!(restored.topups.len(), 1);
        assert_eq!(restored.topups[0].amount, 50.0);
        let path_record = &restored.execution_path_history[0];
        assert_eq!(path_record.terminal_reason, "expired");
        assert_eq!(path_record.terminal_at_ms, 800);
        assert_eq!(
            path_record.order.market_path[0].source_epoch.as_deref(),
            Some("epoch-1")
        );
        assert_eq!(path_record.order.market_path[0].source_cursor, Some(7));
        assert_eq!(path_record.order.market_path[0].best_bid, Some(98.0));
        assert_eq!(
            path_record.order.parent_order_id.as_deref(),
            Some("parent-round-trip")
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn sqlite_fill_allocator_and_fill_ids_survive_restart_without_reuse() {
        let path = std::env::temp_dir().join(format!(
            "position-management-fill-id-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let mut ledger = Ledger::default();
        let first_fill_id = allocate_fill_id(&mut ledger, 100);
        let evidence_epoch = ledger_evidence_epoch_id(ledger.fill_id_epoch.as_deref());
        let mut first_fill: PositionTrade = serde_json::from_value(serde_json::json!({
            "id": "row-1", "symbol": "BTC-USDT", "side": "buy", "quantity": 0.25,
            "execution_price": 40000.0, "timestamp": 100, "parent_order_id": "parent-1"
        }))
        .unwrap();
        first_fill.fill_id = Some(first_fill_id.clone());
        ledger.trades.push(first_fill);

        save_sqlite_ledger(&path, &ledger).unwrap();
        let mut restarted = load_sqlite_ledger(&path).unwrap();
        assert_eq!(restarted.fill_id_epoch, ledger.fill_id_epoch);
        assert_eq!(
            ledger_evidence_epoch_id(restarted.fill_id_epoch.as_deref()),
            evidence_epoch
        );
        assert_eq!(restarted.fill_id_sequence, 1);
        assert_eq!(
            restarted.trades[0].fill_id.as_deref(),
            Some(first_fill_id.as_str())
        );

        let second_fill_id = allocate_fill_id(&mut restarted, 101);
        assert_ne!(first_fill_id, second_fill_id);
        let mut second_fill: PositionTrade = serde_json::from_value(serde_json::json!({
            "id": "row-2", "symbol": "BTC-USDT", "side": "buy", "quantity": 0.25,
            "execution_price": 40001.0, "timestamp": 101, "parent_order_id": "parent-1"
        }))
        .unwrap();
        second_fill.fill_id = Some(second_fill_id.clone());
        restarted.trades.push(second_fill);

        save_sqlite_ledger(&path, &restarted).unwrap();
        let restored = load_sqlite_ledger(&path).unwrap();
        assert_eq!(restored.fill_id_epoch, ledger.fill_id_epoch);
        assert_eq!(
            ledger_evidence_epoch_id(restored.fill_id_epoch.as_deref()),
            evidence_epoch
        );
        assert_eq!(restored.fill_id_sequence, 2);
        assert_eq!(restored.trades.len(), 2);
        assert_eq!(
            restored.trades[0].fill_id.as_deref(),
            Some(first_fill_id.as_str())
        );
        assert_eq!(
            restored.trades[1].fill_id.as_deref(),
            Some(second_fill_id.as_str())
        );
        assert_ne!(restored.trades[0].fill_id, restored.trades[1].fill_id);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn sqlite_legacy_metadata_without_no_fill_registry_loads_with_empty_registry() {
        let path = std::env::temp_dir().join(format!(
            "position-management-legacy-meta-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        save_sqlite_ledger(&path, &Ledger::default()).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE ledger_meta SET payload=?1 WHERE id=1",
            [r#"{"initial_cash":10000.0,"max_leverage":null}"#],
        )
        .unwrap();
        drop(db);

        let restored = load_sqlite_ledger(&path).unwrap();
        assert!(restored.no_fill_order_responses.is_empty());
        assert_eq!(restored.fill_id_epoch, None);
        assert_eq!(restored.fill_id_sequence, 0);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn loading_store_recovers_interrupted_barriers_and_scheduled_runs() {
        let path = std::env::temp_dir().join(format!(
            "position-management-load-{}-{}.sqlite",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let barrier: BarrierOrder = serde_json::from_value(serde_json::json!({
            "id": "triggering", "symbol": "BTC-USDT", "side": "sell",
            "quantity": 1.0, "remaining_quantity": 1.0, "filled_quantity": 0.0,
            "trigger_price": 100.0, "trigger_direction": "below", "created_at": 1,
            "status": "triggering"
        }))
        .unwrap();
        let auto_stop: BarrierOrder = serde_json::from_value(serde_json::json!({
            "id": "legacy-stop", "symbol": "BTC-USDT", "side": "sell",
            "quantity": 1.0, "remaining_quantity": 1.0, "filled_quantity": 0.0,
            "trigger_price": 100.0, "trigger_direction": "below", "created_at": 1,
            "triggered_at": 2, "status": "unfilled", "source": "auto",
            "parent_order_id": "auto-stop-parent"
        }))
        .unwrap();
        let run: VwapRunStatus = serde_json::from_value(serde_json::json!({
            "id": "running", "symbol": "BTC-USDT", "side": "buy", "quantity": 1.0,
            "executed_quantity": 0.4, "strategy": "vwap", "duration_minutes": 5,
            "started_at": 1, "status": "running", "market_vwap": 0.0,
            "execution_vwap": 100.0, "slippage": 0.0,
            "lifecycle": {
                "schema_version": 1,
                "opportunity_id": "opportunity-1",
                "episode_id": "episode-1",
                "trade_id": "trade-1",
                "execution_mode": "paper",
                "entry_policy": "scheduled",
                "source": "auto"
            }
        }))
        .unwrap();
        let legacy_run: VwapRunStatus = serde_json::from_value(serde_json::json!({
            "id": "legacy-completed", "symbol": "ETH-USDT", "side": "sell", "quantity": 2.0,
            "executed_quantity": 2.0, "strategy": "twap", "duration_minutes": 10,
            "started_at": 2, "status": "completed", "market_vwap": 90.0,
            "execution_vwap": 89.0, "slippage": 1.0
        }))
        .unwrap();
        assert!(legacy_run.lifecycle.is_none());
        save_sqlite_ledger(
            &path,
            &Ledger {
                barrier_orders: vec![barrier, auto_stop],
                scheduled_runs: vec![run, legacy_run],
                ..Ledger::default()
            },
        )
        .unwrap();
        let store = PositionStore::load_from_path(path.clone()).await.unwrap();
        let ledger = store.ledger.lock().await;
        assert_eq!(ledger.barrier_orders[0].status, "interrupted");
        assert_eq!(ledger.barrier_orders[1].status, "cancelled");
        assert_eq!(ledger.scheduled_runs[0].status, "interrupted");
        assert_eq!(ledger.scheduled_runs[0].executed_quantity, 0.4);
        assert_eq!(
            ledger.scheduled_runs[0]
                .lifecycle
                .as_ref()
                .unwrap()
                .trade_id,
            "trade-1"
        );
        assert!(
            ledger.scheduled_runs[0]
                .error
                .as_deref()
                .unwrap()
                .contains("automatic replay is disabled")
        );
        assert_eq!(ledger.scheduled_runs[1].status, "completed");
        assert!(ledger.scheduled_runs[1].lifecycle.is_none());
        assert!(
            store.vwap_runs.lock().await["running"]
                .cancelled
                .load(Ordering::Relaxed)
        );
        drop(ledger);

        // The recovery decision is durable. A second process load must not turn
        // the run back into a workerless `running` row or reset its progress.
        store.persist_durable_snapshot(None).await.unwrap();
        drop(store);
        let restarted = PositionStore::load_from_path(path.clone()).await.unwrap();
        let ledger = restarted.ledger.lock().await;
        let recovered = &ledger.scheduled_runs[0];
        assert_eq!(recovered.status, "interrupted");
        assert_eq!(recovered.executed_quantity, 0.4);
        assert_eq!(recovered.lifecycle.as_ref().unwrap().trade_id, "trade-1");
        assert!(
            recovered
                .error
                .as_deref()
                .unwrap()
                .contains("automatic replay is disabled")
        );
        assert!(
            restarted.vwap_runs.lock().await["running"]
                .cancelled
                .load(Ordering::Relaxed)
        );
        drop(ledger);
        drop(restarted);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
