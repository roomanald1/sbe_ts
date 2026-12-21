#[cfg(feature = "benchmark-support")]
#[derive(Clone, Debug)]
pub struct BenchmarkOrderResponseTiming {
    pub decision_id: String,
    pub request_prepare_local_ms: f64,
    pub rsocket_request_response_ms: f64,
}

#[cfg(feature = "benchmark-support")]
fn benchmark_order_response_timings() -> &'static std::sync::Mutex<Vec<BenchmarkOrderResponseTiming>>
{
    static TIMINGS: std::sync::OnceLock<std::sync::Mutex<Vec<BenchmarkOrderResponseTiming>>> =
        std::sync::OnceLock::new();
    TIMINGS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

#[cfg(feature = "benchmark-support")]
fn benchmark_order_response_timing_enabled() -> &'static std::sync::atomic::AtomicBool {
    static ENABLED: std::sync::OnceLock<std::sync::atomic::AtomicBool> = std::sync::OnceLock::new();
    ENABLED.get_or_init(|| std::sync::atomic::AtomicBool::new(false))
}

/// Enable capture of exact production order-request preparation and
/// Position Management request/response durations for benchmark-support
/// builds. The ordinary service build has no collector or capture branch.
#[cfg(feature = "benchmark-support")]
pub(super) fn begin_benchmark_order_response_timing_capture() {
    let _ = take_benchmark_order_response_timings();
    benchmark_order_response_timing_enabled().store(true, Ordering::Release);
}

#[cfg(feature = "benchmark-support")]
fn record_benchmark_order_response_timing(
    decision_id: &str,
    request_prepare_local_ms: f64,
    rsocket_request_response_ms: f64,
) {
    if !benchmark_order_response_timing_enabled().load(Ordering::Acquire) {
        return;
    }
    benchmark_order_response_timings()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(BenchmarkOrderResponseTiming {
            decision_id: decision_id.to_owned(),
            request_prepare_local_ms,
            rsocket_request_response_ms,
        });
}

#[cfg(feature = "benchmark-support")]
pub(super) fn take_benchmark_order_response_timings() -> Vec<BenchmarkOrderResponseTiming> {
    benchmark_order_response_timing_enabled().store(false, Ordering::Release);
    std::mem::take(
        &mut *benchmark_order_response_timings()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    )
}

async fn submit_and_record_selected_order(
    input: SelectedOrderExecution,
) -> Result<CycleResult, (StatusCode, String)> {
    let SelectedOrderExecution {
        state,
        signal,
        exploratory,
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
        effective_stop_loss_percent,
        effective_take_profit_percent,
        exit_parameter_provenance,
        side,
        quantity,
        notional,
        bid,
        ask,
        mid,
        order_type,
        execution_params: _execution_params,
        timestamp,
        decision_id,
        lifecycle_identity: _lifecycle_identity,
        learning_context,
        exploration_risk_adjustment,
        horizon_take_profit_percent,
        mut stage_timings_ms,
        deep_book,
        estimated_ioc_all_in_bps,
        submitted_limit_price,
        limit_to_mid_bps,
        limit_to_crossing_quote_bps,
        expires_at,
        persisted_request,
        is_recovery,
    } = input;
    let state = &state;
    let signal = &signal;
    let scout_assignment = scout_assignment_for_signal(signal);
    let candidate_identity = candidate_configuration_identity_for_signal(signal)
        .ok()
        .flatten();
    let candidate_strategy_key = candidate_attributed_strategy_key(
        signal.strategy.as_deref().unwrap_or("unattributed"),
        candidate_identity.as_ref(),
    );
    let arm_position_key = strategy_position_key(
        &candidate_strategy_key,
        scout_assignment.as_ref(),
    );
    let candidate_configuration_snapshot = persisted_request
        .body
        .get("lifecycle")
        .and_then(|lifecycle| lifecycle.get("candidate_configuration_snapshot"))
        .filter(|snapshot| snapshot.is_object())
        .cloned();
    let side = side.as_str();
    let decision_id = decision_id.as_str();
    let learning_context = learning_context.as_str();
    let entries_paused = state.entries_paused.load(Ordering::Acquire);
    let auto_trader_disabled = !state.enabled.load(Ordering::Relaxed);
    if auto_trader_disabled || entries_paused_blocks_submission(entries_paused, is_recovery) {
        if is_recovery {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Auto Trader disabled during ambiguous submission recovery; request was not replayed".to_owned(),
            ));
        }
        let mut settings = state.settings.lock().await;
        if let Some(order) = settings
            .orders
            .iter_mut()
            .find(|order| order.timestamp == timestamp)
        {
            order.status = "cancelled_before_submit".into();
        }
        settings.used_notional_today = allocated_notional(&settings);
        request_settings_persist(state)?;
        let rejection_reason = if entries_paused {
            "Auto Trader entries are paused before order submission"
        } else {
            "Auto Trader was disabled before order submission"
        };
        if let Some(strategy) = signal.strategy.as_deref() {
            queue_strategy_rejection_audit(
                state,
                signal,
                strategy,
                rejection_reason,
                timestamp,
                counterfactual_stop_loss_percent,
                counterfactual_take_profit_percent,
                "async_submission",
            );
        }
        return Ok(skipped_for_signal(signal, rejection_reason));
    }
    let source_event_id = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("live_worker_event_id"))
        .and_then(serde_json::Value::as_str);
    // Persist the attempt before crossing the AutoTrader -> Position
    // Management boundary. Retries retain the persisted client order ID and
    // therefore deduplicate to the same canonical attempt.
    let client_order_id = persisted_request
        .body
        .get("client_order_id")
        .and_then(serde_json::Value::as_str);
    if let Some(client_order_id) = client_order_id {
        let mut attempt = signal_audit_payload(
            signal,
            "order_attempt",
            timestamp,
            "submitting",
            None,
            Some(exploratory),
            counterfactual_stop_loss_percent,
            counterfactual_take_profit_percent,
        );
        attempt["event_id"] = serde_json::json!(format!("order-attempt:v1:{client_order_id}"));
        attempt["client_order_id"] = serde_json::json!(client_order_id);
        if let Some(gate) = attempt["canonical_gate_evaluations"][0].as_object_mut() {
            gate.insert("attemptId".to_owned(), serde_json::json!(client_order_id));
        }
        attempt["order_quantity"] = serde_json::json!(quantity);
        queue_auto_trader_audit(state, attempt);
    }
    let response = match submit_persisted_entry_request(
        state,
        &persisted_request,
        decision_id,
        source_event_id,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => {
            if matches!(
                error.disposition,
                SubmissionFailureDisposition::DefinitiveRejection
            ) {
                if let Some(client_order_id) = client_order_id {
                    let mut rejection = signal_audit_payload(
                        signal,
                        "order_rejection",
                        timestamp,
                        "rejected",
                        Some(&error.reason),
                        Some(exploratory),
                        counterfactual_stop_loss_percent,
                        counterfactual_take_profit_percent,
                    );
                    rejection["event_id"] =
                        serde_json::json!(format!("order-rejection:v1:{client_order_id}"));
                    rejection["client_order_id"] = serde_json::json!(client_order_id);
                    if let Some(gate) = rejection["canonical_gate_evaluations"][0].as_object_mut() {
                        gate.insert("attemptId".to_owned(), serde_json::json!(client_order_id));
                    }
                    queue_auto_trader_audit(state, rejection);
                }
            }
            let mut settings = state.settings.lock().await;
            let mut terminal_rejection_applied = false;
            if let Some(order) = settings
                .orders
                .iter_mut()
                .find(|order| order.timestamp == timestamp && order.status == "submitting")
            {
                match error.disposition {
                    SubmissionFailureDisposition::DefinitiveRejection => {
                        order.status = "failed".into();
                        order.failure_reason =
                            Some(format!("position_manager_rejected: {}", error.reason));
                        terminal_rejection_applied = true;
                    }
                    SubmissionFailureDisposition::RetryableAmbiguity => {
                        // The transport or PM failure may follow a durable PM
                        // commit. Keep the exact reservation for same-key replay.
                        order.status = "submitting".into();
                        order.failure_reason =
                            Some(format!("submission_pending_recovery: {}", error.reason));
                    }
                }
            }
            settings.used_notional_today = allocated_notional(&settings);
            if terminal_rejection_applied {
                if let Some(order) = settings
                    .orders
                    .iter()
                    .find(|order| order.timestamp == timestamp)
                    .cloned()
                {
                    let Settings {
                        execution_feedback_outbox,
                        execution_learning_order_ids,
                        ..
                    } = &mut *settings;
                    record_execution_order_quality(
                        execution_feedback_outbox,
                        execution_learning_order_ids,
                        &order,
                    );
                }
            }
            request_settings_persist(state)?;
            drop(settings);
            persist_settings_snapshot_durable(state).await?;
            return Err((error.status, error.reason));
        }
    };
    if let Some(client_order_id) = client_order_id {
        let mut acceptance = signal_audit_payload(
            signal,
            "order_acceptance",
            current_time_ms(),
            "accepted",
            None,
            Some(exploratory),
            counterfactual_stop_loss_percent,
            counterfactual_take_profit_percent,
        );
        acceptance["event_id"] =
            serde_json::json!(format!("order-acceptance:v1:{client_order_id}"));
        acceptance["client_order_id"] = serde_json::json!(client_order_id);
        if let Some(gate) = acceptance["canonical_gate_evaluations"][0].as_object_mut() {
            gate.insert("attemptId".to_owned(), serde_json::json!(client_order_id));
        }
        queue_auto_trader_audit(state, acceptance);
    }
    let submit_response_ms = response
        .get("client_response_headers_ms")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or_default()
        + response
            .get("client_body_read_ms")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or_default();
    record_execution_stage_timings(&response, submit_response_ms, &mut stage_timings_ms);
    let response_apply_started = Instant::now();
    let cycle_guard = acquire_cycle_lock(state, "signal").await;
    let completed_trade_reconciliation = {
        let settings = state.settings.lock().await;
        settings
            .strategy_positions
            .get(&signal.symbol)
            .and_then(|lots| lots.get(&arm_position_key))
            .filter(|position| {
                let incoming_sign = if side == "buy" { 1.0_f64 } else { -1.0_f64 };
                let filled = response
                    .get("filled_quantity")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or_default();
                position.quantity.abs() > 1e-12
                    && position.quantity.signum() != incoming_sign
                    && filled.is_finite()
                    && filled + 1e-12 >= position.quantity.abs()
            })
            .and_then(|position| {
                position.lifecycle_identity.clone().or_else(|| {
                    position.trade_id.as_deref().and_then(|id| {
                        settings
                            .canonical_lifecycle_links
                            .values()
                            .find(|identity| identity.trade_id == id)
                            .cloned()
                    })
                })
            })
    };
    let independent_reconciliation = if let Some(identity) = completed_trade_reconciliation.as_ref()
    {
        fetch_independent_closed_trade_reconciliation(state, identity).await
    } else {
        None
    };
    let mut settings = state.settings.lock().await;
    if !settings
        .orders
        .iter()
        .any(|order| order.timestamp == timestamp && order.status == "submitting")
    {
        drop(settings);
        drop(cycle_guard);
        return Ok(CycleResult {
            status: "submission_already_applied",
            reason: Some("A concurrent response handler already applied this reservation".into()),
            symbol: Some(signal.symbol.clone()),
            side: Some(side.to_owned()),
            quantity: Some(quantity),
            order_type: Some(format!("{order_type:?}")),
            order_response: Some(response),
            filled_quantity: None,
            entry_diagnostic: None,
        });
    }
    reset_daily_budget(&mut settings);
    let filled = response
        .get("filled_quantity")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let average_price = response
        .get("average_execution_price")
        .and_then(serde_json::Value::as_f64);
    let fee = response
        .get("estimated_fee")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0)
        .abs();
    let mut strategy_realized_delta = 0.0;
    let mut completed_strategy_trade: Option<(
        String,
        String,
        bool,
        f64,
        Option<f64>,
        Option<serde_json::Value>,
        Option<String>,
        Option<strategy::TradeReplayContext>,
    )> = None;
    let mut position_trade_id = decision_id.to_owned();
    let (realized_delta, _learned_type) = if filled > 0.0 {
        let prior_quantity = settings
            .positions
            .get(&signal.symbol)
            .map_or(0.0, |position| position.quantity);
        let incoming_sign = if side == "buy" { 1.0_f64 } else { -1.0_f64 };
        let is_new_position_direction =
            prior_quantity == 0.0 || incoming_sign != prior_quantity.signum();
        let strategy_key = signal.strategy.as_deref().unwrap_or("unattributed");
        let prior_strategy_position = settings
            .strategy_positions
            .get(&signal.symbol)
            .and_then(|lots| lots.get(&arm_position_key))
            .cloned();
        let is_new_strategy_position_direction =
            prior_strategy_position.as_ref().is_none_or(|position| {
                position.quantity.abs() <= 1e-12 || incoming_sign != position.quantity.signum()
            });
        let result = average_price
            .map(|price| {
                apply_auto_fill(
                    &mut settings.positions,
                    &signal.symbol,
                    side,
                    filled,
                    price,
                    fee,
                    &format!("{order_type:?}"),
                    &learning_context,
                    true,
                    horizon_take_profit_percent,
                )
            })
            .unwrap_or_default();
        if let Some(price) = average_price {
            let lifecycle_identity_for_position =
                settings.canonical_lifecycle_links.get(decision_id).cloned();
            let executable_entry_context = settings
                .orders
                .iter()
                .find(|order| order.decision_id.as_deref() == Some(decision_id))
                .and_then(|order| {
                    let mark = order.decision_mark.as_ref()?;
                    Some(serde_json::json!({
                        "schema_version": 1,
                        "symbol": mark.symbol,
                        "opportunity_id": lifecycle_identity_for_position.as_ref().map(|identity| identity.opportunity_id.as_str()),
                        "opportunity_cluster_id": lifecycle_identity_for_position.as_ref().and_then(|identity| identity.structure_attribution.as_ref()).map(|attribution| attribution.opportunity_cluster_id.as_str()),
                        "structure_attribution": lifecycle_identity_for_position.as_ref().and_then(|identity| identity.structure_attribution.as_ref()),
                        "scout_execution_assignment": signal
                            .strategy_decision
                            .as_ref()
                            .and_then(|decision| decision.get("scout_execution_assignment")),
                        "action_arm_lineage": persisted_request.body.get("action_arm_lineage"),
                        "signal_timestamp_ms": signal.timestamp,
                        "decision_timestamp_ms": mark.quote_timestamp_ms,
                        "decision_mark": mark,
                        "depth": {
                            "status": if order.book_bid_depth_10bps.is_some() && order.book_ask_depth_10bps.is_some() { "complete" } else { "missing" },
                            "source_system": mark.source_system,
                            "source_epoch": mark.source_epoch,
                            "source_cursor": mark.source_cursor,
                            "source_record_id": mark.source_record_id,
                            "bid_depth_10bps": order.book_bid_depth_10bps,
                            "ask_depth_10bps": order.book_ask_depth_10bps,
                            "imbalance_10bps": order.book_depth_imbalance_10bps,
                            "estimated_sweep_bps": order.estimated_sweep_bps,
                            "estimated_ioc_all_in_bps": order.estimated_ioc_all_in_bps,
                            "requested_quantity": order.quantity,
                            "submitted_limit_price": order.submitted_limit_price,
                        },
                        "modeled_fill": {
                            "model_id": "autotrader_deep_book_ioc_v1",
                            "eligibility": if order.book_bid_depth_10bps.zip(order.book_ask_depth_10bps).is_some() { "eligible" } else { "ineligible" },
                            "source_lineage": mark
                        }
                    }))
                });
            let Settings {
                strategy_positions,
                positions,
                ..
            } = &mut *settings;
            (strategy_realized_delta, _) = apply_strategy_position_fill(
                strategy_positions,
                positions,
                &signal.symbol,
                &candidate_strategy_key,
                side,
                filled,
                price,
                fee,
                &format!("{order_type:?}"),
                &learning_context,
                true,
                horizon_take_profit_percent,
                Some(decision_id),
                signal.strategy_decision.as_ref(),
                Some(effective_stop_loss_percent),
                Some(effective_take_profit_percent),
            );
            position_trade_id = strategy_positions
                .get(&signal.symbol)
                .and_then(|lots| lots.get(&arm_position_key))
                .and_then(|position| position.trade_id.clone())
                .unwrap_or_else(|| decision_id.to_owned());
            if let Some(position) = positions.get_mut(&signal.symbol).filter(|position| {
                position.quantity.abs() > 1e-12 && position.quantity.signum() == incoming_sign
            }) {
                update_initial_risk_reference(
                    position,
                    &response,
                    &persisted_request.body,
                    effective_stop_loss_percent,
                );
                append_entry_fill_evidence(position, &response, &persisted_request.body);
                if is_new_position_direction {
                    position.entry_decision_id = Some(decision_id.to_owned());
                    position.trade_id = Some(position_trade_id.clone());
                    position.lifecycle_identity = lifecycle_identity_for_position.clone();
                    position.executable_entry_context = executable_entry_context.clone();
                    position.candidate_configuration_snapshot =
                        candidate_configuration_snapshot.clone();
                }
            }
            if let Some(position) = strategy_positions
                .get_mut(&signal.symbol)
                .and_then(|lots| lots.get_mut(&arm_position_key))
                .filter(|position| {
                    position.quantity.abs() > 1e-12 && position.quantity.signum() == incoming_sign
                })
            {
                update_initial_risk_reference(
                    position,
                    &response,
                    &persisted_request.body,
                    effective_stop_loss_percent,
                );
                append_entry_fill_evidence(position, &response, &persisted_request.body);
                if is_new_strategy_position_direction {
                    position.entry_decision_id = Some(decision_id.to_owned());
                    position.trade_id = Some(position_trade_id.clone());
                    position.lifecycle_identity = lifecycle_identity_for_position.clone();
                    position.exit_parameter_provenance = Some(exit_parameter_provenance.clone());
                    position.executable_entry_context = executable_entry_context.clone();
                    position.candidate_configuration_snapshot =
                        candidate_configuration_snapshot.clone();
                }
            }
            if exploratory {
                if let Some(position) = strategy_positions
                    .get_mut(&signal.symbol)
                    .and_then(|lots| lots.get_mut(&arm_position_key))
                {
                    position.exploratory = true;
                }
                if let Some(position) = positions.get_mut(&signal.symbol) {
                    position.exploratory = true;
                }
            }
        }
        if let Some(prior) = prior_strategy_position.filter(|position| {
            position.quantity.abs() > 1e-12
                && incoming_sign != position.quantity.signum()
                && filled + 1e-12 >= position.quantity.abs()
        }) {
            let replay_context = average_price.and_then(|exit_price| {
                let trade_key = prior.trade_id.as_deref()?;
                let context = build_trade_replay_context(
                    &signal.symbol,
                    prior.entry_timestamp_ms,
                    current_time_ms(),
                    if prior.quantity > 0.0 {
                        "long"
                    } else {
                        "short"
                    },
                    prior.average_entry_price,
                    exit_price,
                    prior.quantity.abs(),
                    prior.total_entry_fees_paid.max(prior.entry_fees),
                    fee,
                    entry_walk_forward_evidence(prior.strategy_decision.as_ref()),
                )?;
                let lifecycle_identity = settings
                    .canonical_lifecycle_links
                    .get(trade_key)
                    .cloned()
                    .or_else(|| prior.lifecycle_identity.clone());
                Some(attach_authoritative_outcome_lineage(
                    context,
                    &prior,
                    &response,
                    lifecycle_identity.as_ref(),
                    trade_key,
                    independent_reconciliation.clone(),
                ))
            });
            let total_trade_pnl = prior.realized_pnl + strategy_realized_delta;
            let entry_notional = if prior.initial_entry_notional > 0.0 {
                prior.initial_entry_notional
            } else {
                prior.quantity.abs() * prior.average_entry_price
            };
            completed_strategy_trade = Some((
                strategy_key.to_owned(),
                prior.entry_context,
                prior.scout_entry,
                total_trade_pnl,
                (entry_notional > 0.0).then_some(total_trade_pnl / entry_notional * 100.0),
                prior.strategy_decision.clone(),
                prior.trade_id,
                replay_context,
            ));
        }
        if let Some(position) = settings.positions.get_mut(&signal.symbol) {
            if position.entry_decision_id.is_none() {
                position.entry_decision_id = Some(decision_id.to_owned());
            }
            if signal.strategy.is_some() {
                position.strategy = signal.strategy.clone();
                if position.strategy_decision.is_none() {
                    position.strategy_decision = signal.strategy_decision.clone();
                }
            }
            if position.quantity.abs() > 1e-12 && is_new_position_direction {
                position.stop_loss_percent = Some(effective_stop_loss_percent);
                position.take_profit_percent = Some(effective_take_profit_percent);
            }
        }
        result
    } else {
        (0.0, None)
    };
    let realized_delta_usd = realized_usd(&settings, &signal.symbol, realized_delta);
    settings.realized_pnl += realized_delta_usd;
    settings.daily_realized_pnl += realized_delta_usd;
    let mut trade_feedback_enqueued = false;
    if let Some((
        strategy,
        learning_context,
        scout_entry,
        total_pnl,
        net_return_percent,
        decision,
        trade_id,
        replay_context,
    )) = completed_strategy_trade
    {
        let total_pnl_usd = realized_usd(&settings, &signal.symbol, total_pnl);
        trade_feedback_enqueued = record_strategy_trade_outcome(
            &mut settings,
            &signal.symbol,
            Some(&strategy),
            Some(&learning_context),
            scout_entry,
            total_pnl_usd,
            net_return_percent,
            decision.as_ref(),
            trade_id.as_deref(),
            replay_context,
        );
    }
    let status = if response
        .get("barrier_order")
        .is_some_and(|value| !value.is_null())
    {
        "armed"
    } else if response.get("order").is_some_and(|value| !value.is_null()) {
        "resting"
    } else if filled > 0.0 {
        "filled"
    } else {
        "accepted"
    };
    if let Some(order) = settings
        .orders
        .iter_mut()
        .find(|order| order.timestamp == timestamp)
    {
        order.filled_quantity = filled;
        order.fill_rate = (filled / quantity).clamp(0.0, 1.0);
        order.average_price = average_price;
        order.fees_paid = fee;
        order.execution_order_id = response
            .get("order")
            .and_then(|order| order.get("id"))
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                (matches!(&order_type, AutoOrderType::Twap | AutoOrderType::Vwap))
                    .then(|| response.get("id").and_then(serde_json::Value::as_str))
                    .flatten()
            })
            .map(str::to_owned);
        order.status = status.to_owned();
        order.realized_pnl = realized_delta;
        record_strategy_order_realized_pnl(order, strategy_realized_delta);
        order.failure_reason = None;
    }
    settings.used_notional_today = allocated_notional(&settings);
    stage_timings_ms.insert(
        "order_response_apply_local".to_owned(),
        response_apply_started.elapsed().as_secs_f64() * 1_000.0,
    );
    if let Some(order) = settings
        .orders
        .iter_mut()
        .find(|order| order.timestamp == timestamp)
    {
        order.stage_timings_ms = stage_timings_ms;
    }
    if let Some(order) = settings
        .orders
        .iter()
        .find(|order| order.timestamp == timestamp)
        .cloned()
    {
        if let Some(fills) = response["fill_evidence"].as_array() {
            record_order_fill_fee_evidence(
                &mut settings.execution_fill_evidence_by_order,
                &order,
                fills,
            );
        }
        let Settings {
            execution_feedback_outbox,
            execution_learning_order_ids,
            execution_fill_evidence_by_order,
            ..
        } = &mut *settings;
        record_execution_order_quality(
            execution_feedback_outbox,
            execution_learning_order_ids,
            &order,
        );
        attach_order_fill_fee_evidence(
            execution_feedback_outbox,
            execution_fill_evidence_by_order,
            &order,
        );
    }
    // Keep realized trade calibration separate from Scout walk-forward
    // evidence so a selected strict entry can be evaluated against both.
    let realized_trade_calibration = signal.strategy.as_deref().and_then(|strategy| {
        settings
            .learned_profiles
            .get(&format!("{}:{strategy}", signal.symbol))
            .map(|profile| {
                serde_json::json!({
                    "samples": profile.learning_samples,
                    "positive": profile.positive_samples,
                    "realized_pnl": profile.realized_pnl,
                })
            })
    });
    request_settings_persist(state)?;
    drop(settings);
    // The response is applied under the Settings mutex. Its pre-submit durable
    // intent remains until the coalescing full-state writer commits this fill
    // and any outcome outbox; a crash before that snapshot replays the exact
    // PM request with the same idempotent client order ID. Feedback delivery
    // independently waits for a durable full snapshot.
    drop(cycle_guard);
    if trade_feedback_enqueued {
        crate::service_log!(
            "INFO",
            "Recovered or live entry feedback outcome awaits the durable settings snapshot before delivery"
        );
    }
    let mut audit_payload = signal_audit_payload(
        signal,
        "entry",
        timestamp,
        status,
        None,
        Some(exploratory),
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
    );
    audit_payload["trade_id"] = serde_json::json!(position_trade_id);
    audit_payload["exploration_risk"] = serde_json::json!({
        "scale": exploration_risk_adjustment.scale,
        "sample_count": exploration_risk_adjustment.sample_count,
        "weighted_net_return_percent": exploration_risk_adjustment.weighted_net_return_percent,
        "regime_scoped": exploration_risk_adjustment.regime_scoped,
    });
    audit_payload["realized_trade_calibration"] = serde_json::json!(realized_trade_calibration);
    audit_payload["effective_stop_loss_percent"] = serde_json::json!(effective_stop_loss_percent);
    audit_payload["effective_take_profit_percent"] =
        serde_json::json!(effective_take_profit_percent);
    audit_payload["order_type"] = serde_json::json!(format!("{order_type:?}"));
    audit_payload["order_quantity"] = serde_json::json!(quantity);
    audit_payload["filled_quantity"] = serde_json::json!(filled);
    audit_payload["average_price"] = serde_json::json!(average_price);
    audit_payload["fees"] = serde_json::json!(fee);
    audit_payload["realized_pnl"] = serde_json::json!(realized_delta);
    let response_received_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let implementation_shortfall_bps = average_price.map(|price| {
        if side == "buy" {
            (price / mid - 1.0) * 10_000.0
        } else {
            (1.0 - price / mid) * 10_000.0
        }
    });
    let fee_bps = (filled > 0.0 && mid > 0.0).then(|| fee / (filled * mid) * 10_000.0);
    audit_payload["entry_fill_timestamp_ms"] = serde_json::json!(response_received_at);
    audit_payload["side"] = serde_json::json!(side);
    audit_payload["decision_mid_price"] = serde_json::json!(mid);
    audit_payload["submitted_at"] = serde_json::json!(timestamp);
    audit_payload["response_received_at"] = serde_json::json!(response_received_at);
    audit_payload["submit_response_ms"] = serde_json::json!(submit_response_ms);
    audit_payload["fill_rate"] = serde_json::json!((filled / quantity).clamp(0.0, 1.0));
    audit_payload["implementation_shortfall_bps"] = serde_json::json!(implementation_shortfall_bps);
    audit_payload["fee_bps"] = serde_json::json!(fee_bps);
    audit_payload["all_in_cost_bps"] = serde_json::json!(
        implementation_shortfall_bps
            .zip(fee_bps)
            .map(|(shortfall, fees)| shortfall + fees)
    );
    audit_payload["volatility_size_scale"] = serde_json::json!(volatility_size_scale(
        counterfactual_stop_loss_percent,
        effective_stop_loss_percent,
    ));
    audit_payload["submitted_notional"] = serde_json::json!(notional);
    audit_payload["volatility_1m_percent"] =
        serde_json::json!(signal.components.volatility_1m_percent);
    audit_payload["bid"] = serde_json::json!(bid);
    audit_payload["ask"] = serde_json::json!(ask);
    audit_payload["spread_bps"] = serde_json::json!((ask - bid) / mid * 10_000.0);
    audit_payload["book_bid_depth_10bps"] =
        serde_json::json!(deep_book.map(|assessment| assessment.bid_depth_10bps));
    audit_payload["book_ask_depth_10bps"] =
        serde_json::json!(deep_book.map(|assessment| assessment.ask_depth_10bps));
    audit_payload["book_depth_imbalance_10bps"] =
        serde_json::json!(deep_book.map(|assessment| assessment.depth_imbalance_10bps));
    // Observe this candidate risk scale before applying it to live sizing.
    // Wide spreads and opposing depth had weaker net outcomes in the recent
    // trade audit, but both groups still contained winners.
    let spread_bps = (ask - bid) / mid * 10_000.0;
    let opposed_depth = deep_book.is_some_and(|assessment| {
        (side == "buy" && assessment.depth_imbalance_10bps < 0.0)
            || (side == "sell" && assessment.depth_imbalance_10bps > 0.0)
    });
    let shadow_microstructure_size_scale = if spread_bps > 3.0 || opposed_depth {
        0.5
    } else {
        1.0
    };
    audit_payload["shadow_microstructure_size_scale"] =
        serde_json::json!(shadow_microstructure_size_scale);
    audit_payload["shadow_microstructure_notional"] =
        serde_json::json!(notional * shadow_microstructure_size_scale);
    audit_payload["estimated_sweep_bps"] =
        serde_json::json!(deep_book.map(|assessment| assessment.impact_bps));
    audit_payload["estimated_ioc_all_in_bps"] = serde_json::json!(estimated_ioc_all_in_bps);
    audit_payload["submitted_limit_price"] = serde_json::json!(submitted_limit_price);
    audit_payload["limit_to_mid_bps"] = serde_json::json!(limit_to_mid_bps);
    audit_payload["limit_to_crossing_quote_bps"] = serde_json::json!(limit_to_crossing_quote_bps);
    audit_payload["expires_at"] = serde_json::json!(expires_at);
    audit_payload["execution_response"] = response.clone();
    queue_auto_trader_audit(state, audit_payload);
    let stop_armed = if filled > 0.0 {
        // Reconcile aggregate exposure without cancelling correctly sided stops;
        // newly filled quantity gets its own barrier while existing protection stays armed.
        match ensure_protective_stops(state).await {
            Ok(()) => {
                let settings = state.settings.lock().await;
                settings
                    .positions
                    .get(&signal.symbol)
                    .is_some_and(|position| !position.protective_stops.is_empty())
            }
            Err((_, error)) => {
                let mut settings = state.settings.lock().await;
                settings.last_risk_note = format!(
                    "Protective stop could not be refreshed: {error}; five-second exit monitor remains as fallback"
                );
                let _ = request_settings_persist(state);
                false
            }
        }
    } else {
        false
    };
    Ok(CycleResult {
        status: "order_submitted",
        reason: stop_armed.then(|| "Protective stop-market armed".into()),
        symbol: Some(signal.symbol.clone()),
        side: Some(side.into()),
        quantity: Some(quantity),
        order_type: Some(format!("{order_type:?}")),
        order_response: Some(response),
        filled_quantity: Some(filled),
        entry_diagnostic: None,
    })
}

/// Submit the already persisted body byte-for-byte at the same path. The two
/// supported AutoTrader entry endpoints resolve `client_order_id` before
/// matching/starting a run, so repeating this request returns the original
/// result rather than creating a second fill.
async fn submit_persisted_entry_request(
    state: &AutoTraderState,
    request: &PersistedEntryRequest,
    decision_id: &str,
    source_event_id: Option<&str>,
) -> Result<serde_json::Value, PersistedEntrySubmissionError> {
    if !persisted_entry_request_is_replayable(request) {
        return Err(PersistedEntrySubmissionError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            reason: "Stored entry request is unsupported or incomplete; refusing replay".to_owned(),
            disposition: SubmissionFailureDisposition::DefinitiveRejection,
        });
    }
    let prepare_started = Instant::now();
    let request_body = request.body.clone();
    let request_prepare_ms = prepare_started.elapsed().as_secs_f64() * 1_000.0;
    // Reaching this point means the durable reservation has already committed
    // and the exact persisted request body/client identity has been validated
    // and copied. Benchmark-only observers run immediately before transport.
    #[cfg(feature = "benchmark-support")]
    notify_benchmark_order_ready(decision_id, source_event_id);
    #[cfg(not(feature = "benchmark-support"))]
    let _ = (decision_id, source_event_id);
    let started = Instant::now();
    let response = state
        .position_management_request(&request.method, &request.path, Some(request_body))
        .await
        .map_err(|error| transport_submission_error(error.to_string()))?;
    let response_ms = started.elapsed().as_secs_f64() * 1_000.0;
    #[cfg(feature = "benchmark-support")]
    record_benchmark_order_response_timing(decision_id, request_prepare_ms, response_ms);
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut payload = response.body;
    if !payload.is_object() {
        payload = serde_json::json!({"error": payload.to_string()});
    }
    payload["client_request_prepare_local_ms"] = serde_json::json!(request_prepare_ms);
    payload["client_response_headers_ms"] = serde_json::json!(response_ms);
    payload["client_body_read_ms"] = serde_json::json!(0.0);
    add_order_submission_timing_metadata(&mut payload, request_prepare_ms, response_ms);
    if let Some(handler_ms) = response
        .headers
        .get("x-position-manager-handler-ms")
        .and_then(|value| value.parse::<f64>().ok())
    {
        payload["position_manager_handler_ms"] = serde_json::json!(handler_ms);
    }
    if !status.is_success() {
        return Err(PersistedEntrySubmissionError {
            status,
            reason: format!(
                "Position Management rejected persisted entry replay ({status}): {}",
                payload
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("no error detail")
            ),
            disposition: classify_pm_response_failure(status),
        });
    }
    Ok(payload)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubmissionFailureDisposition {
    DefinitiveRejection,
    RetryableAmbiguity,
}

#[derive(Debug)]
struct PersistedEntrySubmissionError {
    status: StatusCode,
    reason: String,
    disposition: SubmissionFailureDisposition,
}

fn classify_pm_response_failure(status: StatusCode) -> SubmissionFailureDisposition {
    if status.is_client_error() {
        SubmissionFailureDisposition::DefinitiveRejection
    } else {
        SubmissionFailureDisposition::RetryableAmbiguity
    }
}

fn transport_submission_error(reason: String) -> PersistedEntrySubmissionError {
    PersistedEntrySubmissionError {
        status: StatusCode::BAD_GATEWAY,
        reason,
        disposition: SubmissionFailureDisposition::RetryableAmbiguity,
    }
}

fn entries_paused_blocks_submission(entries_paused: bool, is_recovery: bool) -> bool {
    entries_paused && !is_recovery
}

#[cfg(test)]
mod persisted_entry_failure_classification_tests {
    use super::{
        SubmissionFailureDisposition, classify_pm_response_failure,
        entries_paused_blocks_submission, transport_submission_error,
    };
    use axum::http::StatusCode;

    #[test]
    fn definitive_pm_client_rejection_is_terminal() {
        assert_eq!(
            classify_pm_response_failure(StatusCode::UNPROCESSABLE_ENTITY),
            SubmissionFailureDisposition::DefinitiveRejection
        );
        assert_eq!(
            classify_pm_response_failure(StatusCode::BAD_REQUEST),
            SubmissionFailureDisposition::DefinitiveRejection
        );
    }

    #[test]
    fn transport_and_server_failures_remain_retryable_ambiguities() {
        assert_eq!(
            transport_submission_error("RSocket timed out".to_owned()).disposition,
            SubmissionFailureDisposition::RetryableAmbiguity
        );
        assert_eq!(
            classify_pm_response_failure(StatusCode::SERVICE_UNAVAILABLE),
            SubmissionFailureDisposition::RetryableAmbiguity
        );
        assert_eq!(
            classify_pm_response_failure(StatusCode::GATEWAY_TIMEOUT),
            SubmissionFailureDisposition::RetryableAmbiguity
        );
    }

    #[test]
    fn entry_pause_blocks_new_orders_but_preserves_position_recovery() {
        assert!(entries_paused_blocks_submission(true, false));
        assert!(!entries_paused_blocks_submission(true, true));
        assert!(!entries_paused_blocks_submission(false, false));
    }
}

fn persisted_entry_request_is_replayable(request: &PersistedEntryRequest) -> bool {
    request.schema_version == 1
        && request.method == "POST"
        && matches!(
            request.path.as_str(),
            "/positions/orders" | "/positions/vwap"
        )
        && request
            .body
            .get("source")
            .and_then(serde_json::Value::as_str)
            == Some("auto")
        && request
            .body
            .get("client_order_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.is_empty())
        && request
            .body
            .get("lifecycle")
            .and_then(|value| value.get("schema_version"))
            .and_then(serde_json::Value::as_u64)
            == Some(1)
}
