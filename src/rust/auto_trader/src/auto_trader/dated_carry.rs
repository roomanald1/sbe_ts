// Paper-only dated futures cash-and-carry. It never submits exchange orders.
#[cfg(test)]
const CARRY_COST_GATE_PERCENT: f64 = strategy::DATED_CARRY_COST_BUDGET_PERCENT;
const CARRY_ENTRY_SLIPPAGE: f64 = 0.0005;

#[derive(Clone, Serialize, Deserialize)]
struct DatedCarryPosition {
    spot_symbol: String,
    future_symbol: String,
    expiry_ms: u64,
    entry_ms: u64,
    quantity: f64,
    spot_entry_price: f64,
    future_entry_price: f64,
    entry_fees: f64,
    status: String,
    #[serde(default)]
    spot_exit_twap: Option<f64>,
    #[serde(default)]
    settlement_price: Option<f64>,
    #[serde(default)]
    net_pnl_usdt: Option<f64>,
    #[serde(default)]
    settlement_source: Option<String>,
    #[serde(default)]
    spot_mark_bid: Option<f64>,
    #[serde(default)]
    future_mark_ask: Option<f64>,
    #[serde(default)]
    spot_leg_pnl_usdt: Option<f64>,
    #[serde(default)]
    future_leg_pnl_usdt: Option<f64>,
    #[serde(default)]
    estimated_exit_fees_usdt: Option<f64>,
    #[serde(default)]
    estimated_exit_slippage_usdt: Option<f64>,
    #[serde(default)]
    marked_net_pnl_usdt: Option<f64>,
    #[serde(default)]
    mark_checked_at_ms: Option<u64>,
    #[serde(default)]
    closed_at_ms: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct DatedCarryBook {
    enabled: bool,
    max_spot_notional_usdt: f64,
    #[serde(default)]
    candidates: Vec<DatedCarryCandidate>,
    #[serde(default)]
    positions: Vec<DatedCarryPosition>,
    #[serde(default)]
    checked_at_ms: u64,
    #[serde(default)]
    last_error: Option<String>,
}

impl Default for DatedCarryBook {
    fn default() -> Self {
        Self {
            enabled: false,
            max_spot_notional_usdt: 1_000.0,
            candidates: Vec::new(),
            positions: Vec::new(),
            checked_at_ms: 0,
            last_error: None,
        }
    }
}

fn dated_carry_open_spot_notional_usdt(book: &DatedCarryBook) -> Result<f64, String> {
    book.positions
        .iter()
        .filter(|position| position.status == "open")
        .try_fold(0.0, |total, position| {
            let notional = position.quantity * position.spot_entry_price;
            if !position.quantity.is_finite()
                || position.quantity <= 0.0
                || !position.spot_entry_price.is_finite()
                || position.spot_entry_price <= 0.0
                || !notional.is_finite()
                || notional <= 0.0
            {
                return Err(format!(
                    "Invalid open dated-carry spot exposure for {}",
                    position.future_symbol
                ));
            }
            let sum = total + notional;
            sum.is_finite()
                .then_some(sum)
                .ok_or_else(|| "Dated-carry spot exposure overflow".to_owned())
        })
}

fn dated_carry_open_gross_reserved_usd(
    settings: &Settings,
    book: &DatedCarryBook,
) -> Result<f64, String> {
    book.positions
        .iter()
        .filter(|position| position.status == "open")
        .try_fold(0.0, |total, position| {
            let profile_symbol = position.spot_symbol.replace("USDT", "-USDT");
            let rate = quote_usd_rate(settings, &profile_symbol);
            let gross = position.quantity
                * (position.spot_entry_price + position.future_entry_price)
                * rate;
            if !position.quantity.is_finite()
                || position.quantity <= 0.0
                || !position.spot_entry_price.is_finite()
                || position.spot_entry_price <= 0.0
                || !position.future_entry_price.is_finite()
                || position.future_entry_price <= 0.0
                || !rate.is_finite()
                || rate <= 0.0
                || !gross.is_finite()
                || gross <= 0.0
            {
                return Err(format!(
                    "Invalid open dated-carry gross exposure for {}",
                    position.future_symbol
                ));
            }
            let sum = total + gross;
            sum.is_finite()
                .then_some(sum)
                .ok_or_else(|| "Dated-carry USD reserve overflow".to_owned())
        })
}

fn proposed_dated_carry_reserve_usd(
    settings: &Settings,
    book: &DatedCarryBook,
    spot_symbol: &str,
    spot_entry_price: f64,
    future_entry_price: f64,
    quantity: f64,
) -> Result<f64, (StatusCode, String)> {
    let current_spot =
        dated_carry_open_spot_notional_usdt(book).map_err(|error| (StatusCode::CONFLICT, error))?;
    let proposed_spot = quantity * spot_entry_price;
    let next_spot_total = current_spot + proposed_spot;
    if !proposed_spot.is_finite()
        || proposed_spot <= 0.0
        || !next_spot_total.is_finite()
        || next_spot_total > book.max_spot_notional_usdt + 0.01
    {
        return Err((
            StatusCode::CONFLICT,
            "Dated-carry entry exceeds the per-book spot capital ceiling".to_owned(),
        ));
    }
    let profile_symbol = spot_symbol.replace("USDT", "-USDT");
    let rate = quote_usd_rate(settings, &profile_symbol);
    let current_gross = dated_carry_open_gross_reserved_usd(settings, book)
        .map_err(|error| (StatusCode::CONFLICT, error))?;
    let entry_gross = quantity * (spot_entry_price + future_entry_price) * rate;
    let proposed_total = current_gross + entry_gross;
    if !entry_gross.is_finite()
        || entry_gross <= 0.0
        || !proposed_total.is_finite()
        || !rate.is_finite()
        || rate <= 0.0
    {
        return Err((
            StatusCode::CONFLICT,
            "Dated-carry USD capital reservation is invalid".to_owned(),
        ));
    }
    let non_carry_allocated = allocated_notional_for_category(settings, None);
    if non_carry_allocated + proposed_total > settings.daily_notional_limit + 1e-9 {
        return Err((
            StatusCode::CONFLICT,
            "Dated-carry entry exceeds remaining shared AutoTrader capital".to_owned(),
        ));
    }
    Ok(proposed_total)
}

fn reconcile_dated_carry_capital(
    settings: &mut Settings,
    book: &DatedCarryBook,
) -> Result<(), String> {
    settings.dated_carry_reserved_usd = dated_carry_open_gross_reserved_usd(settings, book)?;
    settings.used_notional_today = allocated_notional(settings);
    Ok(())
}

fn carry_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn update_dated_carry_mark(
    position: &mut DatedCarryPosition,
    spot_mark_bid: f64,
    future_mark_ask: f64,
    checked_at_ms: u64,
) {
    if !spot_mark_bid.is_finite()
        || spot_mark_bid <= 0.0
        || !future_mark_ask.is_finite()
        || future_mark_ask <= 0.0
    {
        return;
    }
    let quantity = position.quantity;
    let spot_leg_pnl = quantity * (spot_mark_bid - position.spot_entry_price);
    let future_leg_pnl = quantity * (position.future_entry_price - future_mark_ask);
    let exit_fees = quantity * (0.001 * spot_mark_bid + 0.0005 * future_mark_ask);
    let exit_slippage = quantity * CARRY_ENTRY_SLIPPAGE * (spot_mark_bid + future_mark_ask);
    let net = spot_leg_pnl + future_leg_pnl - position.entry_fees - exit_fees - exit_slippage;
    if [spot_leg_pnl, future_leg_pnl, exit_fees, exit_slippage, net]
        .iter()
        .any(|value| !value.is_finite())
    {
        return;
    }
    position.spot_mark_bid = Some(spot_mark_bid);
    position.future_mark_ask = Some(future_mark_ask);
    position.spot_leg_pnl_usdt = Some(spot_leg_pnl);
    position.future_leg_pnl_usdt = Some(future_leg_pnl);
    position.estimated_exit_fees_usdt = Some(exit_fees);
    position.estimated_exit_slippage_usdt = Some(exit_slippage);
    position.marked_net_pnl_usdt = Some(net);
    position.mark_checked_at_ms = Some(checked_at_ms);
}

fn dated_carry_legacy_path(settings_path: &PathBuf) -> PathBuf {
    settings_path.with_extension("dated_carry.json")
}

async fn save_dated_carry(path: &PathBuf, book: &DatedCarryBook) -> Result<(), String> {
    let path = path.clone();
    let book = book.clone();
    tokio::task::spawn_blocking(move || persist_dated_carry_book(&path, &book))
        .await
        .map_err(|error| error.to_string())?
}

async fn sync_dated_carry_ledger(book: &DatedCarryBook) -> Result<(), String> {
    crate::service_rpc::position_send(
        "POST",
        "/positions/dated-carry/ledger",
        serde_json::to_value(&book.positions).map_err(|error| error.to_string())?,
    )
    .await
    .map_err(|error| format!("dated-carry ledger sync failed: {error}"))?;
    Ok(())
}

async fn get_dated_carry(State(state): State<AutoTraderState>) -> Json<DatedCarryBook> {
    let mut book = state.dated_carry.lock().await.clone();
    let settings = state.settings.lock().await;
    book.enabled = state.enabled.load(Ordering::Relaxed)
        && settings.strategies.contains(&Strategy::DatedCarry);
    Json(book)
}

#[derive(Deserialize)]
struct DatedCarryUpdate {
    max_spot_notional_usdt: f64,
}

async fn update_dated_carry(
    State(state): State<AutoTraderState>,
    Json(update): Json<DatedCarryUpdate>,
) -> Result<Json<DatedCarryBook>, (StatusCode, String)> {
    if !update.max_spot_notional_usdt.is_finite()
        || !(100.0..=10_000.0).contains(&update.max_spot_notional_usdt)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Paper spot notional must be between 100 and 10,000 USDT".into(),
        ));
    }
    let _work = state.dated_carry_work_lock.lock().await;
    let mut book = state.dated_carry.lock().await;
    let current_spot_notional = dated_carry_open_spot_notional_usdt(&book)
        .map_err(|error| (StatusCode::CONFLICT, error))?;
    if current_spot_notional > update.max_spot_notional_usdt + 0.01 {
        return Err((
            StatusCode::CONFLICT,
            "Paper spot notional cannot be lowered below open dated-carry exposure".into(),
        ));
    }
    book.max_spot_notional_usdt = update.max_spot_notional_usdt;
    let mut response = book.clone();
    drop(book);
    save_dated_carry(&state.dated_carry_path, &response)
        .await
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let settings = state.settings.lock().await;
    response.enabled = state.enabled.load(Ordering::Relaxed)
        && settings.strategies.contains(&Strategy::DatedCarry);
    Ok(Json(response))
}

#[derive(Deserialize)]
struct DatedCarryCloseRequest {
    future_symbol: String,
}

async fn close_dated_carry(
    State(state): State<AutoTraderState>,
    Json(request): Json<DatedCarryCloseRequest>,
) -> Result<Json<DatedCarryBook>, (StatusCode, String)> {
    let _work = state.dated_carry_work_lock.lock().await;
    let mut book = state.dated_carry.lock().await;
    let original_book = book.clone();
    let position = book
        .positions
        .iter_mut()
        .find(|position| {
            position.future_symbol == request.future_symbol && position.status == "open"
        })
        .ok_or((
            StatusCode::NOT_FOUND,
            "Open dated carry position not found".into(),
        ))?;
    let (spot_bid, future_ask) = match (position.spot_mark_bid, position.future_mark_ask) {
        (Some(spot_bid), Some(future_ask))
            if spot_bid.is_finite()
                && spot_bid > 0.0
                && future_ask.is_finite()
                && future_ask > 0.0 =>
        {
            (spot_bid, future_ask)
        }
        _ => {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Waiting for a valid market mark before closing dated carry".into(),
            ));
        }
    };
    let closed_at_ms = carry_now_ms();
    let close_path_capture_task = start_dated_carry_close_path_capture(position, closed_at_ms);
    let quantity = position.quantity;
    let spot_exit = spot_bid * (1.0 - CARRY_ENTRY_SLIPPAGE);
    let future_exit = future_ask * (1.0 + CARRY_ENTRY_SLIPPAGE);
    let exit_fees = quantity * (0.001 * spot_exit + 0.0005 * future_exit);
    let net = quantity
        * (spot_exit - position.spot_entry_price + position.future_entry_price - future_exit)
        - position.entry_fees
        - exit_fees;
    position.spot_exit_twap = Some(spot_exit);
    position.settlement_price = Some(future_exit);
    position.settlement_source = Some("manual_mark".into());
    position.net_pnl_usdt = Some(net);
    position.closed_at_ms = Some(closed_at_ms);
    position.status = "closed_manual".into();
    let closed_position = position.clone();
    let audit = serde_json::json!({
        "decision_id": format!("dated-carry:{}", position.future_symbol),
        "stage": "dated_carry_exit",
        "timestamp": carry_now_ms(),
        "symbol": position.spot_symbol,
        "future_symbol": position.future_symbol,
        "quantity": quantity,
        "spot_exit_twap": spot_exit,
        "settlement_price": future_exit,
        "settlement_source": "manual_mark",
        "net_pnl_usdt": net,
        "reason": "manual_close",
    });
    let updated_book = book.clone();
    drop(book);
    if let Err(error) = save_dated_carry(&state.dated_carry_path, &updated_book).await {
        close_path_capture_task.abort();
        *state.dated_carry.lock().await = original_book.clone();
        return Err((StatusCode::INTERNAL_SERVER_ERROR, error));
    }
    persist_dated_carry_close_path_capture(
        &state,
        closed_position,
        closed_at_ms,
        close_path_capture_task,
    );
    {
        let mut settings = state.settings.lock().await;
        reconcile_dated_carry_capital(&mut settings, &updated_book)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
        request_settings_persist(&state)?;
    }
    sync_dated_carry_ledger(&updated_book)
        .await
        .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
    queue_auto_trader_audit(&state, audit);
    Ok(Json(updated_book))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum DatedCarrySignal {
    Scan {
        emitted_at_ms: u64,
        candidates: Vec<DatedCarryCandidate>,
        last_error: Option<String>,
    },
    Entry {
        emitted_at_ms: u64,
        candidate: DatedCarryCandidate,
        worker_decision: strategy::LiveStrategyDecision,
    },
    Settlement {
        emitted_at_ms: u64,
        spot_symbol: String,
        future_symbol: String,
        expiry_ms: u64,
        spot_exit_twap: f64,
        settlement_price: f64,
        settlement_source: DatedCarrySettlementSource,
        worker_decision: strategy::LiveStrategyDecision,
    },
}

async fn receive_dated_carry_signal(
    State(state): State<AutoTraderState>,
    Json(signal): Json<DatedCarrySignal>,
) -> Result<StatusCode, (StatusCode, String)> {
    let _work = state.dated_carry_work_lock.lock().await;
    let now_ms = carry_now_ms();
    let mut book = state.dated_carry.lock().await;
    let original_book = book.clone();
    let mut changed = false;
    let mut audit_payload = None;
    let mut entry_path_capture_tasks = Vec::new();
    let mut close_path_capture_tasks = Vec::new();
    match signal {
        DatedCarrySignal::Scan {
            emitted_at_ms,
            candidates,
            last_error,
        } => {
            if emitted_at_ms > now_ms + 5_000 || now_ms.saturating_sub(emitted_at_ms) > 120_000 {
                return Err((StatusCode::BAD_REQUEST, "Carry scan update is stale".into()));
            }
            book.checked_at_ms = emitted_at_ms;
            book.last_error = last_error;
            if book.last_error.is_none() {
                for position in book
                    .positions
                    .iter_mut()
                    .filter(|position| position.status == "open")
                {
                    if let Some(candidate) = candidates.iter().find(|candidate| {
                        candidate.future_symbol == position.future_symbol
                            && candidate.spot_symbol == position.spot_symbol
                    }) {
                        update_dated_carry_mark(
                            position,
                            candidate.spot_bid,
                            candidate.future_ask,
                            emitted_at_ms,
                        );
                    }
                }

                book.candidates = candidates;
            }
            reconcile_dated_future_sources(&book);
            changed = true;
        }
        DatedCarrySignal::Entry {
            emitted_at_ms,
            candidate,
            worker_decision,
        } => {
            if emitted_at_ms > now_ms + 5_000 || now_ms.saturating_sub(emitted_at_ms) > 120_000 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Carry entry signal is stale".into(),
                ));
            }
            let spot_profile_symbol = candidate.spot_symbol.replace("USDT", "-USDT");
            let strategy_parameters = {
                let settings = state.settings.lock().await;
                strategy_parameter_values(&settings, &spot_profile_symbol, Strategy::DatedCarry)
            };
            if strategy_parameter_value(
                &strategy_parameters,
                StrategyParameterKey::CarryMinimumDaysToExpiry,
            )
            .is_none()
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Missing learned carry expiry parameter".into(),
                ));
            }
            let entry_decision = match worker_decision {
                strategy::LiveStrategyDecision::Enter => StrategyDecision::Enter,
                strategy::LiveStrategyDecision::Hold => StrategyDecision::Hold,
                strategy::LiveStrategyDecision::Exit => StrategyDecision::Exit,
                strategy::LiveStrategyDecision::Rebalance => StrategyDecision::Rebalance,
                strategy::LiveStrategyDecision::Reject => StrategyDecision::Reject,
            };
            if !candidate.quantity.is_finite()
                || !candidate.spot_ask.is_finite()
                || !candidate.future_bid.is_finite()
                || !candidate.spot_bid.is_finite()
                || !candidate.future_ask.is_finite()
                || !candidate.basis_percent.is_finite()
                || !candidate.net_after_budget_percent.is_finite()
                || candidate.quantity <= 0.0
                || candidate.spot_ask <= 0.0
                || candidate.future_bid <= 0.0
                || candidate.spot_bid <= 0.0
                || candidate.future_ask <= 0.0
                || candidate.expiry_ms <= now_ms
                || candidate.spot_symbol != "BTCUSDT" && candidate.spot_symbol != "ETHUSDT"
                || !candidate
                    .future_symbol
                    .starts_with(&format!("{}_", candidate.spot_symbol))
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Invalid dated carry entry signal".into(),
                ));
            }
            book.checked_at_ms = emitted_at_ms;
            book.last_error = None;
            book.candidates
                .retain(|item| item.future_symbol != candidate.future_symbol);
            book.candidates.push(candidate.clone());
            let selected = {
                let settings = state.settings.lock().await;
                state.enabled.load(Ordering::Relaxed)
                    && !state.entries_paused.load(Ordering::Acquire)
                    && settings.strategies.contains(&Strategy::DatedCarry)
            };
            if selected
                && entry_decision == StrategyDecision::Enter
                && !book.positions.iter().any(|position| {
                    position.spot_symbol == candidate.spot_symbol && position.status == "open"
                })
            {
                if state.audit_health.load(Ordering::Relaxed) != 3
                    || state.audit_failure_latched.load(Ordering::Relaxed)
                {
                    book.last_error = Some(
                        "Audit persistence unavailable; new dated-carry entries are paused".into(),
                    );
                    changed = true;
                } else {
                    let spot_entry = candidate.spot_ask * (1.0 + CARRY_ENTRY_SLIPPAGE);
                    let future_entry = candidate.future_bid * (1.0 - CARRY_ENTRY_SLIPPAGE);
                    let mut settings = state.settings.lock().await;
                    if !state.enabled.load(Ordering::Relaxed)
                        || state.entries_paused.load(Ordering::Acquire)
                        || !settings.strategies.contains(&Strategy::DatedCarry)
                    {
                        return Err((
                            StatusCode::CONFLICT,
                            if state.entries_paused.load(Ordering::Acquire) {
                                "Auto Trader entries are paused; dated-carry position management remains active".into()
                            } else {
                                "Dated-carry strategy is no longer enabled".into()
                            },
                        ));
                    }
                    let reserve = proposed_dated_carry_reserve_usd(
                        &settings,
                        &book,
                        &candidate.spot_symbol,
                        spot_entry,
                        future_entry,
                        candidate.quantity,
                    )?;
                    settings.dated_carry_reserved_usd = reserve;
                    settings.used_notional_today = allocated_notional(&settings);
                    request_settings_persist(&state)?;
                    drop(settings);
                    let fees = candidate.quantity * (0.001 * spot_entry + 0.0005 * future_entry);
                    // Start observation-only source capture without holding up
                    // the accepted entry transition. Late quotes are rejected
                    // by the entry-boundary sample validator.
                    let entry_future = latest_dated_future_source(
                        &candidate.future_symbol,
                        candidate.expiry_ms,
                        now_ms,
                    );
                    let entry_path_capture_task =
                        tokio::spawn(capture_dated_carry_entry_path_sources(
                            candidate.clone(),
                            now_ms,
                            entry_future,
                        ));
                    audit_payload = Some(serde_json::json!({
                        "decision_id": format!("dated-carry:{}", candidate.future_symbol),
                        "stage": "dated_carry_entry",
                        "timestamp": now_ms,
                        "symbol": candidate.spot_symbol,
                        "future_symbol": candidate.future_symbol,
                        "quantity": candidate.quantity,
                        "spot_entry_price": spot_entry,
                        "future_entry_price": future_entry,
                        "entry_fees": fees,
                        "signal_basis_percent": candidate.basis_percent,
                    }));
                    let mut position = DatedCarryPosition {
                        spot_symbol: candidate.spot_symbol,
                        future_symbol: candidate.future_symbol,
                        expiry_ms: candidate.expiry_ms,
                        entry_ms: now_ms,
                        quantity: candidate.quantity,
                        spot_entry_price: spot_entry,
                        future_entry_price: future_entry,
                        entry_fees: fees,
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
                    update_dated_carry_mark(
                        &mut position,
                        candidate.spot_bid,
                        candidate.future_ask,
                        emitted_at_ms,
                    );
                    entry_path_capture_tasks.push((entry_path_capture_task, position.clone()));
                    book.positions.push(position);
                    changed = true;
                }
            }
        }
        DatedCarrySignal::Settlement {
            emitted_at_ms,
            spot_symbol,
            future_symbol,
            expiry_ms,
            spot_exit_twap,
            settlement_price,
            settlement_source,
            worker_decision,
        } => {
            if emitted_at_ms > now_ms + 5_000 || now_ms.saturating_sub(emitted_at_ms) > 120_000 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Carry settlement decision is stale".into(),
                ));
            }
            let exit_decision = match worker_decision {
                strategy::LiveStrategyDecision::Enter => StrategyDecision::Enter,
                strategy::LiveStrategyDecision::Hold => StrategyDecision::Hold,
                strategy::LiveStrategyDecision::Exit => StrategyDecision::Exit,
                strategy::LiveStrategyDecision::Rebalance => StrategyDecision::Rebalance,
                strategy::LiveStrategyDecision::Reject => StrategyDecision::Reject,
            };
            if exit_decision != StrategyDecision::Exit {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Invalid dated carry settlement signal".into(),
                ));
            }
            if let Some(position) = book.positions.iter_mut().find(|position| {
                position.future_symbol == future_symbol
                    && position.spot_symbol == spot_symbol
                    && position.expiry_ms == expiry_ms
                    && !position.status.starts_with("closed")
            }) {
                let close_path_capture_task =
                    start_dated_carry_close_path_capture(position, now_ms);
                let spot_exit = spot_exit_twap * (1.0 - CARRY_ENTRY_SLIPPAGE);
                let q = position.quantity;
                let exit_fees = q
                    * (0.001 * spot_exit
                        + 0.0005 * settlement_price
                        + CARRY_ENTRY_SLIPPAGE * settlement_price);
                let net = q
                    * (position.future_entry_price - position.spot_entry_price + spot_exit
                        - settlement_price)
                    - position.entry_fees
                    - exit_fees;
                position.spot_exit_twap = Some(spot_exit);
                position.settlement_price = Some(settlement_price);
                position.settlement_source = Some(settlement_source.as_str().into());
                position.net_pnl_usdt = Some(net);
                position.closed_at_ms = Some(now_ms);
                audit_payload = Some(serde_json::json!({
                    "decision_id": format!("dated-carry:{}", position.future_symbol),
                    "stage": "dated_carry_exit",
                    "timestamp": now_ms,
                    "symbol": position.spot_symbol,
                    "future_symbol": position.future_symbol,
                    "quantity": q,
                    "spot_exit_twap": spot_exit,
                    "settlement_price": settlement_price,
                    "settlement_source": settlement_source,
                    "net_pnl_usdt": net,
                }));
                position.status = if settlement_source == DatedCarrySettlementSource::Official {
                    "closed"
                } else {
                    "closed_estimated"
                }
                .into();
                close_path_capture_tasks.push((position.clone(), now_ms, close_path_capture_task));
                changed = true;
            }
        }
    }
    if changed {
        let updated_book = book.clone();
        drop(book);
        if let Err(error) = save_dated_carry(&state.dated_carry_path, &updated_book).await {
            for (_, _, capture_task) in close_path_capture_tasks {
                capture_task.abort();
            }
            for (capture_task, _) in entry_path_capture_tasks {
                capture_task.abort();
            }
            let mut book = state.dated_carry.lock().await;
            *book = original_book.clone();
            drop(book);
            let mut settings = state.settings.lock().await;
            reconcile_dated_carry_capital(&mut settings, &original_book)
                .map_err(|reconcile| (StatusCode::INTERNAL_SERVER_ERROR, reconcile))?;
            request_settings_persist(&state)?;
            return Err((StatusCode::INTERNAL_SERVER_ERROR, error));
        }
        for (capture_task, position) in entry_path_capture_tasks {
            let path = state.dated_carry_path.clone();
            tokio::spawn(async move {
                let capture = capture_task
                    .await
                    .unwrap_or_else(|_| DatedCarryEntryPathCapture::unavailable(carry_now_ms()));
                let sample = dated_carry_entry_path_sample(&position, position.entry_ms, capture);
                if let Err(error) = append_dated_carry_path_sample(&path, &sample) {
                    crate::service_log!(
                        "WARN",
                        "Dated-carry entry path persistence failed for {}: {error}",
                        sample.future_symbol
                    );
                }
            });
        }
        for (position, closed_at_ms, capture_task) in close_path_capture_tasks {
            persist_dated_carry_close_path_capture(&state, position, closed_at_ms, capture_task);
        }
        {
            let mut settings = state.settings.lock().await;
            reconcile_dated_carry_capital(&mut settings, &updated_book)
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
            request_settings_persist(&state)?;
        }
        sync_dated_carry_ledger(&updated_book)
            .await
            .map_err(|error| (StatusCode::SERVICE_UNAVAILABLE, error))?;
    } else {
        drop(book);
    }
    if let Some(payload) = audit_payload {
        queue_auto_trader_audit(&state, payload);
    }
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod dated_carry_probe_contract_tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Barrier;

    fn candidate() -> DatedCarryCandidate {
        DatedCarryCandidate {
            spot_symbol: "BTCUSDT".into(),
            future_symbol: "BTCUSDT_Q1".into(),
            expiry_ms: 1_700_000_000_000 + 10 * 86_400_000,
            days_to_expiry: 10.0,
            quantity: 0.01,
            spot_ask: 100.0,
            future_bid: 100.95,
            spot_bid: 99.9,
            future_ask: 101.05,
            basis_percent: 0.95,
            net_after_budget_percent: 0.95 - CARRY_COST_GATE_PERCENT,
            eligible: true,
            reason: "eligible".into(),
        }
    }

    fn open_position(quantity: f64, spot_price: f64, future_price: f64) -> DatedCarryPosition {
        DatedCarryPosition {
            spot_symbol: "BTCUSDT".into(),
            future_symbol: "BTCUSDT_Q1".into(),
            expiry_ms: 1_800_000_000_000,
            entry_ms: 1_700_000_000_000,
            quantity,
            spot_entry_price: spot_price,
            future_entry_price: future_price,
            entry_fees: 0.0,
            status: "open".into(),
            spot_exit_twap: None,
            settlement_price: None,
            net_pnl_usdt: None,
            settlement_source: None,
            spot_mark_bid: Some(spot_price),
            future_mark_ask: Some(future_price),
            spot_leg_pnl_usdt: None,
            future_leg_pnl_usdt: None,
            estimated_exit_fees_usdt: None,
            estimated_exit_slippage_usdt: None,
            marked_net_pnl_usdt: None,
            mark_checked_at_ms: None,
            closed_at_ms: None,
        }
    }

    fn standard_order(notional: f64) -> TraderOrder {
        serde_json::from_value(serde_json::json!({
            "timestamp": 1,
            "symbol": "ETH-USDT",
            "side": "buy",
            "order_type": "Limit",
            "purpose": "signal",
            "strategy": "live-momentum",
            "quantity": 1.0,
            "filled_quantity": 0.0,
            "reserved_notional": notional,
            "status": "submitting",
            "realized_pnl": 0.0
        }))
        .unwrap()
    }

    #[test]
    fn startup_rebuilds_two_leg_usd_reserve_from_reopened_carry_book() {
        let path = std::env::temp_dir().join(format!(
            "dated-carry-capital-recovery-{}.sqlite",
            carry_now_ms()
        ));
        let book = DatedCarryBook {
            enabled: true,
            positions: vec![open_position(1.0, 300.0, 400.0)],
            ..DatedCarryBook::default()
        };
        persist_dated_carry_book(&path, &book).unwrap();
        let reopened = read_dated_carry_database(&path).unwrap().unwrap();
        let mut settings = Settings::default();
        settings.daily_notional_limit = 650.0;
        settings.usd_rates.insert("USDT".into(), 1.0);
        reconcile_dated_carry_capital(&mut settings, &reopened).unwrap();
        assert_eq!(settings.dated_carry_reserved_usd, 700.0);
        assert_eq!(allocated_notional(&settings), 700.0);
        assert_eq!(
            (settings.daily_notional_limit - allocated_notional(&settings)).max(0.0),
            0.0
        );
        let mut closed_book = reopened.clone();
        closed_book.positions[0].status = "closed".to_owned();
        reconcile_dated_carry_capital(&mut settings, &closed_book).unwrap();
        assert_eq!(settings.dated_carry_reserved_usd, 0.0);
        assert_eq!(allocated_notional(&settings), 0.0);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn concurrent_standard_and_carry_reservations_cannot_exceed_shared_pool() {
        let settings = Arc::new(Mutex::new(Settings::default()));
        {
            let mut settings = settings.lock().await;
            settings.daily_notional_limit = 1_000.0;
            settings.usd_rates.insert("USDT".into(), 1.0);
        }
        let carry_book = Arc::new(Mutex::new(DatedCarryBook::default()));
        let barrier = Arc::new(Barrier::new(3));

        let standard_settings = Arc::clone(&settings);
        let standard_barrier = Arc::clone(&barrier);
        let standard = tokio::spawn(async move {
            standard_barrier.wait().await;
            let mut settings = standard_settings.lock().await;
            if settings.daily_notional_limit - allocated_notional(&settings) < 600.0 {
                return false;
            }
            settings.orders.push(standard_order(600.0));
            settings.used_notional_today = allocated_notional(&settings);
            true
        });

        let carry_settings = Arc::clone(&settings);
        let carry_book_for_task = Arc::clone(&carry_book);
        let carry_barrier = Arc::clone(&barrier);
        let carry = tokio::spawn(async move {
            carry_barrier.wait().await;
            let book = carry_book_for_task.lock().await;
            let mut settings = carry_settings.lock().await;
            let mut candidate = candidate();
            candidate.future_bid = 100.0;
            let spot_entry = candidate.spot_ask * (1.0 + CARRY_ENTRY_SLIPPAGE);
            let future_entry = candidate.future_bid * (1.0 - CARRY_ENTRY_SLIPPAGE);
            let Ok(reserve) = proposed_dated_carry_reserve_usd(
                &settings,
                &book,
                &candidate.spot_symbol,
                spot_entry,
                future_entry,
                3.0,
            ) else {
                return false;
            };
            settings.dated_carry_reserved_usd = reserve;
            settings.used_notional_today = allocated_notional(&settings);
            true
        });

        barrier.wait().await;
        let (standard_won, carry_won) = (standard.await.unwrap(), carry.await.unwrap());
        assert_ne!(standard_won, carry_won);
        let settings = settings.lock().await;
        assert!(allocated_notional(&settings) <= settings.daily_notional_limit + 1e-9);
        assert_eq!(allocated_notional(&settings), 600.0);
    }
}
