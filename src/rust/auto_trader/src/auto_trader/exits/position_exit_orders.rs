fn completed_stop_position_fill(
    reason: &str,
    filled_quantity: f64,
    requested_quantity: f64,
    position_fully_closed: bool,
) -> bool {
    reason == "stop-loss"
        && filled_quantity.is_finite()
        && requested_quantity.is_finite()
        && requested_quantity > 0.0
        && filled_quantity + 1e-12 >= requested_quantity
        && position_fully_closed
}

fn position_exit_trigger_evidence(
    reason: &str,
    response: &serde_json::Value,
    fill_lineage: &serde_json::Value,
    exit_decision_context: &serde_json::Value,
    order_id: &str,
) -> serde_json::Value {
    if fill_lineage["complete"].as_bool() != Some(true) {
        return serde_json::Value::Null;
    }
    let (Some(fill), Some(trigger_kind)) = (
        fill_lineage["fills"]
            .as_array()
            .and_then(|fills| fills.first()),
        match reason {
            "stop-loss" => Some("stop"),
            "trailing-stop" | "profit-protection" => Some("trailing_stop"),
            "breakeven-protection" => Some("breakeven_stop"),
            "take-profit" => Some("target"),
            "research-regime-exit"
                if exit_decision_context["signal_active"].as_bool() == Some(true)
                    && exit_decision_context["opposing_signal_timestamp_ms"]
                        .as_u64()
                        .is_some()
                    && exit_decision_context["strategy_worker_report_event_id"]
                        .as_str()
                        .is_some_and(|id| !id.trim().is_empty()) =>
            {
                Some("signal")
            }
            "emergency" | "emergency-close" => Some("emergency"),
            _ => None,
        },
    ) else {
        return serde_json::Value::Null;
    };
    let Some(source_record_id) = fill["pm_trade_id"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
    else {
        return serde_json::Value::Null;
    };
    let Some(fill_id) = fill["fill_id"].as_str() else {
        return serde_json::Value::Null;
    };
    let Some((source_epoch, source_cursor)) = fill_id
        .strip_prefix("pm-fill:v1:")
        .and_then(|identity| identity.split_once(':'))
        .and_then(|(epoch, sequence)| {
            let cursor = sequence.parse::<u64>().ok()?;
            (!epoch.trim().is_empty() && cursor > 0).then_some((epoch, cursor))
        })
    else {
        return serde_json::Value::Null;
    };
    let trigger_timestamp_ms = if trigger_kind == "signal" {
        exit_decision_context["opposing_signal_timestamp_ms"]
            .as_u64()
            .filter(|timestamp| *timestamp > 0)
    } else {
        fill["timestamp_ms"]
            .as_u64()
            .filter(|timestamp| *timestamp > 0)
    };
    let Some(trigger_timestamp_ms) = trigger_timestamp_ms else {
        return serde_json::Value::Null;
    };
    let mut evidence = serde_json::json!({
        "trigger_kind": trigger_kind,
        "trigger_timestamp_ms": trigger_timestamp_ms,
        "source_record_id": source_record_id,
        "barrier_order_id": order_id,
        "source_lineage": {
            "source_system": "position_management",
            "source_epoch": source_epoch,
            "source_cursor": source_cursor,
            "source_record_id": source_record_id,
        },
    });
    if trigger_kind == "signal" {
        evidence["trigger_source_record_id"] =
            exit_decision_context["strategy_worker_report_event_id"].clone();
        evidence["trigger_source_system"] = serde_json::json!("strategy");
    }
    if response["filled_quantity"]
        .as_f64()
        .is_none_or(|filled| !filled.is_finite() || filled <= 0.0)
    {
        serde_json::Value::Null
    } else {
        evidence
    }
}

async fn submit_position_exit_order(
    state: &AutoTraderState,
    symbol: String,
    strategy_key: String,
    position: TraderPosition,
    bid: f64,
    ask: f64,
    reason: &str,
    return_fraction: f64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    timestamp: u64,
    exit_decision_context: serde_json::Value,
) -> Result<Option<CycleResult>, (StatusCode, String)> {
    let canonical_strategy_key = position
        .strategy
        .as_deref()
        .unwrap_or_else(|| canonical_strategy_from_position_key(&strategy_key))
        .to_owned();
    let is_long = position.quantity > 0.0;
    let passive_profit_exit =
        position.exploratory && matches!(reason, "take-profit" | "profit-protection");
    let entry_notional = position.quantity.abs() * position.average_entry_price;
    let entry_decision_id = position.entry_decision_id.clone();
    let lifecycle_identity = {
        let settings = state.settings.lock().await;
        entry_decision_id
            .as_deref()
            .and_then(|decision_id| settings.canonical_lifecycle_links.get(decision_id).cloned())
    };
    let protected_quantity = position
        .protective_stops
        .iter()
        .map(|stop| (stop.quantity - stop.processed_quantity).max(0.0))
        .sum::<f64>();
    if reason == "stop-loss" && protected_quantity + 1e-12 >= position.quantity.abs() {
        // The server-side barrier is already watching this price; don't race it with a second IOC.
        return Ok(None);
    }
    let stops_cancelled = if passive_profit_exit {
        true
    } else {
        match cancel_protective_stops(state, &symbol, Some(&strategy_key)).await {
            Ok(cancelled) => cancelled,
            Err(error) => {
                let mut settings = state.settings.lock().await;
                if let Some(order) = settings
                    .orders
                    .iter_mut()
                    .find(|order| order.timestamp == timestamp)
                {
                    order.status = "failed".into();
                }
                request_settings_persist(state)?;
                return Err(error);
            }
        }
    };
    if !stops_cancelled {
        // A stop is already triggering or could not be cancelled. Let its server-side execution settle.
        let mut settings = state.settings.lock().await;
        if let Some(order) = settings
            .orders
            .iter_mut()
            .find(|order| order.timestamp == timestamp)
        {
            order.status = "cancelled".into();
        }
        request_settings_persist(state)?;
        return Ok(None);
    }
    let side = if is_long { "sell" } else { "buy" };
    let quantity = position.quantity.abs();
    let notional = quantity * (bid + (ask - bid) * 0.5);
    let exit_client_order_id = timestamp.to_string();
    let submit_started = Instant::now();
    let mut response = match submit_configured_order(
        &symbol,
        side,
        quantity,
        notional,
        bid,
        ask,
        if passive_profit_exit {
            AutoOrderType::PostOnlyLimit
        } else {
            AutoOrderType::Ioc
        },
        ExecutionParameters::default(),
        exit_client_order_id.clone(),
        true,
        lifecycle_identity.as_ref(),
        position
            .executable_entry_context
            .as_ref()
            .and_then(|context| context.get("action_arm_lineage").cloned()),
        Some(state),
    )
    .await
    {
        Ok(response) => response,
        Err(error) => {
            let mut settings = state.settings.lock().await;
            if let Some(order) = settings
                .orders
                .iter_mut()
                .find(|order| order.timestamp == timestamp)
            {
                order.status = "failed".into();
            }
            request_settings_persist(state)?;
            return Err(error);
        }
    };
    let submit_response_ms = submit_started.elapsed().as_secs_f64() * 1000.0;
    let expected_client_order_id = Some(exit_client_order_id.as_str());
    let exit_fill_evidence =
        exit_fill_lineage_evidence(&response, expected_client_order_id, &symbol, side);
    let exit_trigger_evidence = position_exit_trigger_evidence(
        reason,
        &response,
        &exit_fill_evidence,
        &exit_decision_context,
        &exit_client_order_id,
    );
    response["exit_trigger_evidence"] = exit_trigger_evidence;
    let exit_fill_contract_complete = exit_fill_evidence["complete"].as_bool() == Some(true);
    let canonical_lifecycle_identity = position
        .lifecycle_identity
        .as_ref()
        .or(lifecycle_identity.as_ref());
    let reconciliation_fill_complete = response["filled_quantity"]
        .as_f64()
        .is_some_and(|filled| filled.is_finite() && filled + 1e-12 >= quantity);
    let independent_reconciliation = if reconciliation_fill_complete {
        match canonical_lifecycle_identity {
            Some(identity) => fetch_independent_closed_trade_reconciliation(state, identity).await,
            None => None,
        }
    } else {
        None
    };
    let mut settings = state.settings.lock().await;
    let filled = response["filled_quantity"].as_f64().unwrap_or(0.0);
    let average_price = response["average_execution_price"].as_f64();
    let fee = response["estimated_fee"].as_f64().unwrap_or(0.0).abs();
    let (realized_pnl, _learned_key) = if filled > 0.0 {
        average_price
            .map(|price| {
                apply_auto_fill(
                    &mut settings.positions,
                    &symbol,
                    side,
                    filled,
                    price,
                    fee,
                    if passive_profit_exit {
                        "PostOnlyLimit"
                    } else {
                        "Ioc"
                    },
                    reason,
                    false,
                    None,
                )
            })
            .unwrap_or_default()
    } else {
        (0.0, None)
    };
    let mut strategy_realized_pnl = 0.0;
    let mut trade_feedback_enqueued = false;
    let mut post_stop_cooldown_started = false;
    let mut authoritative_outcome_lineage_complete = false;
    if filled > 0.0 {
        if let Some(price) = average_price {
            let Settings {
                strategy_positions,
                positions,
                ..
            } = &mut *settings;
            (strategy_realized_pnl, _) = apply_strategy_position_fill(
                strategy_positions,
                positions,
                &symbol,
                &strategy_key,
                &side,
                filled,
                price,
                fee,
                if passive_profit_exit {
                    "PostOnlyLimit"
                } else {
                    "Ioc"
                },
                reason,
                false,
                None,
                position.entry_decision_id.as_deref(),
                position.strategy_decision.as_ref(),
                position.stop_loss_percent,
                position.take_profit_percent,
            );
        }
    }
    let realized_pnl_usd = realized_usd(&settings, &symbol, realized_pnl);
    settings.realized_pnl += realized_pnl_usd;
    settings.daily_realized_pnl += realized_pnl_usd;
    if filled + 1e-12 >= quantity {
        let strategy_position_closed = settings
            .strategy_positions
            .get(&symbol)
            .and_then(|lots| lots.get(&strategy_key))
            .is_none_or(|position| position.quantity.abs() <= 1e-12);
        if completed_stop_position_fill(reason, filled, quantity, strategy_position_closed) {
            post_stop_cooldown_started = record_post_stop_reentry_cooldown(
                &mut settings,
                &symbol,
                &canonical_strategy_key,
                &position,
                state.now_ms(),
            );
        }
        if !position.scout_entry
            && settings
                .positions
                .get(&symbol)
                .is_none_or(|position| position.quantity.abs() <= 1e-12)
        {
            mark_symbol_entry_floor_lift(
                &mut settings,
                &symbol,
                &canonical_strategy_key,
                position.realized_pnl + strategy_realized_pnl,
            );
        }
        let entry_notional = if position.initial_entry_notional > 0.0 {
            position.initial_entry_notional
        } else {
            position.quantity.abs() * position.average_entry_price
        };
        if entry_notional > 0.0 {
            let total_trade_pnl = position.realized_pnl + strategy_realized_pnl;
            let total_fees = if position.total_fees_paid > 0.0 {
                position.total_fees_paid + fee
            } else {
                position.entry_fees + fee
            };
            let fees_usd = realized_usd(&settings, &symbol, total_fees);
            let strategy_realized_usd = realized_usd(&settings, &symbol, total_trade_pnl);
            let replay_context = exit_fill_contract_complete
                .then_some(())
                .and_then(|_| average_price)
                .and_then(|exit_price| {
                    let trade_key = position.trade_id.as_deref()?;
                    let context = build_trade_replay_context(
                        &symbol,
                        position.entry_timestamp_ms,
                        state.now_ms(),
                        if position.quantity > 0.0 {
                            "long"
                        } else {
                            "short"
                        },
                        position.average_entry_price,
                        exit_price,
                        position.quantity.abs(),
                        position.total_entry_fees_paid.max(position.entry_fees),
                        fee,
                        entry_walk_forward_evidence(position.strategy_decision.as_ref()),
                    )?;
                    Some(attach_authoritative_outcome_lineage(
                        context,
                        &position,
                        &response,
                        canonical_lifecycle_identity,
                        trade_key,
                        independent_reconciliation.clone(),
                    ))
                });
            authoritative_outcome_lineage_complete =
                canonical_lifecycle_identity.is_some_and(|identity| {
                    let Some(trade_id) = position.trade_id.as_deref() else {
                        return false;
                    };
                    exit_fill_contract_complete
                        && authoritative_outcome_lineage_is_complete(
                            identity,
                            replay_context.as_ref(),
                            &format!("trade:{trade_id}"),
                        )
                });
            let mut closed_audit =
                closed_trade_audit_for_position(&position, &symbol, replay_context.as_ref());
            if !authoritative_outcome_lineage_complete {
                closed_audit.status = ClosedTradeAuditStatus::NeedsAudit;
                closed_audit.reason = Some(if !exit_fill_contract_complete {
                    "exit_fill_evidence_incomplete_or_mismatched".into()
                } else {
                    "canonical_exit_outcome_lineage_incomplete".into()
                });
            }
            record_closed_trade_outcome(
                &mut settings,
                total_trade_pnl / entry_notional * 100.0,
                strategy_realized_usd,
                fees_usd,
                closed_audit,
            );
            trade_feedback_enqueued = record_strategy_trade_outcome(
                &mut settings,
                &symbol,
                position.strategy.as_deref(),
                Some(&position.entry_context),
                position.scout_entry,
                strategy_realized_usd,
                Some(total_trade_pnl / entry_notional * 100.0),
                position.strategy_decision.as_ref(),
                position.trade_id.as_deref(),
                replay_context,
            );
            adapt_exit_policy(&mut settings);
        }
    }
    if let Some(order) = settings
        .orders
        .iter_mut()
        .find(|order| order.timestamp == timestamp)
    {
        order.filled_quantity = filled;
        order.fill_rate = if quantity > 0.0 {
            (filled / quantity).clamp(0.0, 1.0)
        } else {
            0.0
        };
        order.average_price = average_price;
        order.fees_paid = fee;
        order.realized_pnl = realized_pnl;
        if passive_profit_exit {
            order.order_type = "PostOnlyLimit · exit".into();
            order.execution_order_id = response["order"]["id"].as_str().map(str::to_owned);
            order.expires_at = response["order"]["expires_at"].as_u64();
        }
        record_strategy_order_realized_pnl(order, strategy_realized_pnl);
        order.status = if filled + 1e-12 >= quantity {
            "filled"
        } else if filled > 0.0 {
            if passive_profit_exit {
                "partially_filled"
            } else {
                "partially_filled_closed"
            }
        } else if passive_profit_exit && response["order"].is_object() {
            "resting"
        } else {
            "expired_or_cancelled"
        }
        .into();
    }
    request_settings_persist(state)?;
    drop(settings);
    if post_stop_cooldown_started {
        notify_live_profile_updates(state);
    }
    if trade_feedback_enqueued || post_stop_cooldown_started {
        if let Err(error) = persist_settings_snapshot_durable(state).await {
            crate::service_log!(
                "ERROR",
                "Could not durably persist closed-trade or post-stop state: {}",
                error.1
            );
        }
    }
    if let Some(decision_id) = entry_decision_id {
        let now = state.now_ms();
        let mut payload = position_exit_audit_payload(
            &decision_id,
            now,
            timestamp,
            &symbol,
            reason,
            side,
            if passive_profit_exit {
                "PostOnlyLimit"
            } else {
                "Ioc"
            },
            &response,
            Some(&exit_client_order_id),
            canonical_lifecycle_identity,
            &position,
            quantity,
            filled,
            average_price,
            fee,
            strategy_realized_pnl,
            entry_notional,
            return_fraction,
            bid,
            ask,
            submit_response_ms,
            stop_loss_percent,
            take_profit_percent,
            &exit_decision_context,
        );
        payload["authoritative_outcome_lineage_complete"] =
            serde_json::json!(authoritative_outcome_lineage_complete);
        payload["independent_reconciliation"] = independent_reconciliation
            .as_ref()
            .map(|receipt| serde_json::to_value(receipt).unwrap_or(serde_json::Value::Null))
            .unwrap_or(serde_json::Value::Null);
        if payload["trade_closed"].as_bool() == Some(true)
            && !authoritative_outcome_lineage_complete
        {
            payload["lineage_status"] = serde_json::json!("NeedsAudit");
        }
        if payload["trade_closed"].as_bool() == Some(true) {
            let mut settings = state.settings.lock().await;
            let post_exit_event_id =
                queue_post_exit_observation(&mut settings, &payload, state.now_ms());
            request_settings_persist(state)?;
            drop(settings);
            if let Some(event_id) = post_exit_event_id {
                durably_checkpoint_post_exit_observation(state, &event_id).await;
            }
        }
        queue_auto_trader_audit(state, payload);
    }
    Ok(Some(CycleResult {
        status: if passive_profit_exit && filled + 1e-12 < quantity {
            "order_resting"
        } else {
            "order_submitted"
        },
        reason: Some(format!(
            "Auto-trader {reason} at {:.4}%",
            return_fraction * 100.0
        )),
        symbol: Some(symbol),
        side: Some(side.into()),
        quantity: Some(quantity),
        order_type: Some(
            if passive_profit_exit {
                "Post-only exit"
            } else {
                "Ioc exit"
            }
            .into(),
        ),
        order_response: Some(response),
        filled_quantity: Some(filled),
        entry_diagnostic: None,
    }))
}

#[cfg(test)]
mod position_exit_order_tests {
    use super::*;

    fn fill_lineage(complete: bool) -> serde_json::Value {
        serde_json::json!({
            "complete": complete,
            "fills": [{
                "pm_trade_id":"pm-row-10",
                "fill_id":"pm-fill:v1:pm-epoch-2:10",
                "timestamp_ms":1500
            }]
        })
    }

    #[test]
    fn exit_trigger_evidence_types_source_backed_stop_target_and_signal() {
        let response = serde_json::json!({"filled_quantity":1.0});
        let lineage = fill_lineage(true);
        let context = serde_json::json!({
            "signal_active":true,
            "opposing_signal_timestamp_ms":1400,
            "strategy_worker_report_event_id":"worker-event-4"
        });
        let stop = position_exit_trigger_evidence(
            "trailing-stop",
            &response,
            &lineage,
            &context,
            "order-1",
        );
        assert_eq!(stop["trigger_kind"], "trailing_stop");
        assert_eq!(stop["trigger_timestamp_ms"], 1500);
        assert_eq!(stop["barrier_order_id"], "order-1");
        assert_eq!(stop["source_lineage"]["source_cursor"], 10);

        let target =
            position_exit_trigger_evidence("take-profit", &response, &lineage, &context, "order-2");
        assert_eq!(target["trigger_kind"], "target");

        let signal = position_exit_trigger_evidence(
            "research-regime-exit",
            &response,
            &lineage,
            &context,
            "order-3",
        );
        assert_eq!(signal["trigger_kind"], "signal");
        assert_eq!(signal["trigger_timestamp_ms"], 1400);
        assert_eq!(signal["trigger_source_record_id"], "worker-event-4");
    }

    #[test]
    fn exit_trigger_evidence_requires_complete_fill_and_exact_signal_source() {
        let response = serde_json::json!({"filled_quantity":0.5});
        let context = serde_json::json!({"signal_active":true});
        assert_eq!(
            position_exit_trigger_evidence(
                "stop-loss",
                &response,
                &fill_lineage(false),
                &context,
                "order-1"
            ),
            serde_json::Value::Null
        );
        assert_eq!(
            position_exit_trigger_evidence(
                "research-regime-exit",
                &response,
                &fill_lineage(true),
                &context,
                "order-1"
            ),
            serde_json::Value::Null
        );
        let mut malformed = fill_lineage(true);
        malformed["fills"][0]["fill_id"] = serde_json::json!("untrusted-id");
        assert_eq!(
            position_exit_trigger_evidence(
                "take-profit",
                &response,
                &malformed,
                &context,
                "order-1"
            ),
            serde_json::Value::Null
        );
    }

    #[test]
    fn position_exit_order_preserves_strategy_and_entry_decision() {
        let position = TraderPosition {
            strategy: Some("momentum-alpha".into()),
            entry_decision_id: Some("decision-123".into()),
            ..TraderPosition::default()
        };

        let order = new_position_exit_order(
            42,
            "BTC-USD",
            "sell",
            "take-profit",
            &position,
            1.25,
            50_000.0,
        );

        assert_eq!(order.timestamp, 42);
        assert_eq!(order.symbol, "BTC-USD");
        assert_eq!(order.side, "sell");
        assert_eq!(order.order_type, "Ioc");
        assert_eq!(order.purpose, "take-profit");
        assert_eq!(order.strategy.as_deref(), Some("momentum-alpha"));
        assert_eq!(order.decision_id.as_deref(), Some("decision-123"));
        assert_eq!(order.quantity, 1.25);
        assert_eq!(order.reserved_notional, 50_000.0);
        assert_eq!(order.status, "submitting");
        assert_eq!(order.filled_quantity, 0.0);
        assert_eq!(order.fill_rate, 0.0);
    }

    #[test]
    fn position_exit_order_uses_live_insights_fallback() {
        let position = TraderPosition::default();

        let order =
            new_position_exit_order(7, "ETH-USD", "buy", "stop-loss", &position, 2.0, 6_000.0);

        assert_eq!(order.strategy.as_deref(), Some("unattributed"));
        assert_eq!(order.decision_id, None);
    }
}
