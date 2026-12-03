fn build_protective_stop_request(
    symbol: &str,
    side: &str,
    quantity: f64,
    trigger_price: f64,
    trigger_direction: &str,
    client_order_id: String,
    lifecycle_identity: Option<&CanonicalLifecycleIdentity>,
    action_arm_lineage: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut request = serde_json::json!({
        "symbol": symbol,
        "side": side,
        "order_type": "stop-market",
        "quantity": quantity,
        "trigger_price": trigger_price,
        "trigger_direction": trigger_direction,
        "source": "auto",
        "client_order_id": client_order_id,
    });
    if let Some(identity) = lifecycle_identity {
        request["lifecycle"] = serde_json::json!({
            "schema_version": identity.schema_version,
            "opportunity_id": identity.opportunity_id,
            "episode_id": identity.episode_id,
            "trade_id": identity.trade_id,
            "profile_id": identity.profile_id,
            "profile_hash": identity.profile_hash,
            "profile_version": identity.profile_version,
            "execution_mode": identity.execution_mode,
            "entry_policy": identity.entry_policy,
            "source": identity.source,
        });
    }
    if let Some(lineage) = action_arm_lineage {
        request["action_arm_lineage"] = lineage;
    }
    request
}

async fn arm_protective_stop(
    state: &AutoTraderState,
    symbol: &str,
    strategy: &str,
    position_side: &str,
    quantity: f64,
    entry_price: f64,
    entry_fees: f64,
    stop_loss_override: Option<f64>,
    profile_trigger_override: Option<ProfileTriggerOverride>,
) -> Result<(), (StatusCode, String)> {
    if quantity <= 0.0 || entry_price <= 0.0 {
        return Ok(());
    }
    let (
        stop_loss_percent,
        is_enabled,
        decision_id,
        lifecycle_identity,
        canonical_strategy,
        action_arm_lineage,
    ) = {
        let settings = state.settings.lock().await;
        let position = settings
            .strategy_positions
            .get(symbol)
            .and_then(|lots| lots.get(strategy));
        let decision_id = position.and_then(|position| position.entry_decision_id.clone());
        let lifecycle_identity = decision_id
            .as_deref()
            .and_then(|id| settings.canonical_lifecycle_links.get(id).cloned());
        (
            stop_loss_override.unwrap_or(settings.stop_loss_percent),
            state.enabled.load(Ordering::Relaxed),
            decision_id,
            lifecycle_identity,
            position
                .and_then(|position| position.strategy.clone())
                .unwrap_or_else(|| canonical_strategy_from_position_key(strategy).to_owned()),
            position
                .and_then(|position| position.executable_entry_context.as_ref())
                .and_then(|context| context.get("action_arm_lineage"))
                .cloned(),
        )
    };
    if !is_enabled {
        return Ok(());
    }
    let is_long = position_side == "buy";
    let side = if is_long { "sell" } else { "buy" };
    let fee_rate = configured_taker_fee_rate();
    let loss_fraction = stop_loss_percent / 100.0;
    let trigger_price = if let Some(profile_override) = profile_trigger_override.as_ref() {
        if !profile_override.trigger_price.is_finite() || profile_override.trigger_price <= 0.0 {
            return Err((
                StatusCode::BAD_REQUEST,
                "Profile protective trigger override is invalid".into(),
            ));
        }
        profile_override.trigger_price
    } else if is_long {
        (quantity * entry_price * (1.0 - loss_fraction) + entry_fees)
            / (quantity * (1.0 - fee_rate))
    } else {
        (quantity * entry_price * (1.0 + loss_fraction) - entry_fees)
            / (quantity * (1.0 + fee_rate))
    };
    let trigger_direction = if is_long { "below" } else { "above" };
    // Multiple isolated Scout arms may protect the same symbol in one clock
    // tick. Include the canonical per-lot key so deterministic timestamps do
    // not collide and the PM barrier remains uniquely attributable.
    use sha2::Digest;
    let arm_key_digest = format!("{:x}", sha2::Sha256::digest(strategy.as_bytes()));
    let client_order_id = format!(
        "auto-stop-{symbol}-{}-{}",
        &arm_key_digest[..16],
        state.now_ms()
    );
    let request = build_protective_stop_request(
        symbol,
        side,
        quantity,
        trigger_price,
        trigger_direction,
        client_order_id,
        lifecycle_identity.as_ref(),
        action_arm_lineage,
    );
    let response = crate::service_rpc::position_request("POST", "/positions/orders", Some(request))
        .await
        .map_err(|error| (StatusCode::BAD_GATEWAY, error.to_string()))?;
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let payload = response.body;
    if !status.is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("Protective stop rejected ({status}): {payload}"),
        ));
    }
    let barrier = &payload["barrier_order"];
    let id = barrier["id"]
        .as_str()
        .ok_or((
            StatusCode::BAD_GATEWAY,
            "Protective stop response did not include a barrier id".into(),
        ))?
        .to_owned();
    let timestamp = barrier["created_at"]
        .as_u64()
        .unwrap_or_else(|| state.now_ms());
    let mut settings = state.settings.lock().await;
    let stop = ProtectiveStop {
        barrier_id: id.clone(),
        strategy: canonical_strategy.clone(),
        order_timestamp: timestamp,
        quantity,
        processed_quantity: 0.0,
        processed_notional: 0.0,
        processed_fee: 0.0,
    };
    let aggregate_active = settings.positions.get(symbol).is_some_and(|position| {
        position.quantity.abs() > 1e-12
            && position.quantity.signum() == if is_long { 1.0 } else { -1.0 }
    });
    let lot_active = settings
        .strategy_positions
        .get(symbol)
        .and_then(|lots| lots.get(strategy))
        .is_some_and(|position| {
            position.quantity.abs() > 1e-12
                && position.quantity.signum() == if is_long { 1.0 } else { -1.0 }
        });
    if aggregate_active && lot_active {
        let aggregate_stop_exists = settings
            .positions
            .get(symbol)
            .is_some_and(|position| {
                position
                    .protective_stops
                    .iter()
                    .any(|existing| existing.barrier_id == id)
            });
        let lot_stop_exists = settings
            .strategy_positions
            .get(symbol)
            .and_then(|lots| lots.get(strategy))
            .is_some_and(|position| {
                position
                    .protective_stops
                    .iter()
                    .any(|existing| existing.barrier_id == id)
            });
        let order_exists = settings.orders.iter().any(|order| {
            order.timestamp == timestamp && order.execution_order_id.as_deref() == Some(id.as_str())
        });
        if !aggregate_stop_exists {
            if let Some(position) = settings.positions.get_mut(symbol) {
                position.protective_stops.push(stop.clone());
            }
        }
        if let Some(position) = settings
            .strategy_positions
            .get_mut(symbol)
            .and_then(|lots| lots.get_mut(strategy))
        {
            if !lot_stop_exists {
                position.protective_stops.push(stop);
            }
        }
        if let (Some(profile_override), Some(position)) = (
            profile_trigger_override.as_ref(),
            settings
                .strategy_positions
                .get_mut(symbol)
                .and_then(|lots| lots.get_mut(strategy)),
        ) {
            if let Some(provenance) = position.exit_parameter_provenance.as_mut() {
                append_protection_adjustment(
                    provenance,
                    serde_json::json!({
                        "schema_version":1,
                        "request_id":format!("autotrader-protection-arm-v1:{id}"),
                        "barrier_id":id,
                        "reason":profile_override.reason,
                        "policy_source":profile_override.policy_source,
                        "profile_id":profile_override.profile_id,
                        "profile_version":profile_override.profile_version,
                        "target_net_return_percent":profile_override.target_net_return_percent,
                        "previous_trigger_price":null,
                        "trigger_price":trigger_price,
                        "updated_at_ms":timestamp,
                        "source_action":"created_at_profile_protection_threshold",
                    }),
                );
            }
        }
        if !order_exists {
            settings.orders.push(new_protective_stop_order(
                timestamp,
                symbol,
                side,
                canonical_strategy,
                decision_id,
                quantity,
                trigger_price,
                id,
            ));
        }
        if settings.orders.len() > MAX_RETAINED_AUTO_TRADER_ORDERS {
            let excess = settings.orders.len() - MAX_RETAINED_AUTO_TRADER_ORDERS;
            settings.orders.drain(..excess);
        }
        if profile_trigger_override.is_some() {
            drop(settings);
            persist_settings_snapshot_durable(state).await?;
        } else {
            request_settings_persist(state)?;
        }
    } else {
        drop(settings);
        let _ = crate::service_rpc::position_request(
            "DELETE",
            &format!("/positions/orders/{id}"),
            None,
        )
        .await;
    }
    Ok(())
}

fn new_protective_stop_order(
    timestamp: u64,
    symbol: &str,
    side: &str,
    strategy: String,
    decision_id: Option<String>,
    quantity: f64,
    trigger_price: f64,
    barrier_id: String,
) -> TraderOrder {
    TraderOrder {
        timestamp,
        triggered_at: None,
        symbol: symbol.to_owned(),
        side: side.to_owned(),
        order_type: "StopMarket".into(),
        purpose: "stop-loss".into(),
        exploratory: false,
        strategy: Some(strategy),
        decision_id,
        revalidation_snapshot: None,
        strength: 0.0,
        ioc_fallback_for: None,
        quantity,
        filled_quantity: 0.0,
        fill_rate: 0.0,
        average_price: None,
        fees_paid: 0.0,
        reserved_notional: 0.0,
        execution_order_id: Some(barrier_id),
        processed_fill_trade_ids: Vec::new(),
        learning_context: None,
        book_bid_depth_10bps: None,
        book_ask_depth_10bps: None,
        book_depth_imbalance_10bps: None,
        estimated_sweep_bps: None,
        estimated_ioc_all_in_bps: None,
        decision_bid: None,
        decision_ask: None,
        decision_mid: None,
        decision_mark: None,
        submitted_limit_price: None,
        target_price: Some(trigger_price),
        horizon_take_profit_percent: None,
        limit_to_mid_bps: None,
        limit_to_crossing_quote_bps: None,
        expires_at: None,
        failure_reason: None,
        stage_timings_ms: BTreeMap::new(),
        status: "armed".into(),
        realized_pnl: 0.0,
        strategy_realized_pnl: None,
        strategy_realized_pnl_today: None,
        strategy_realized_pnl_day: None,
    }
}

#[cfg(test)]
mod protective_stop_order_tests {
    use super::*;

    #[test]
    fn protective_stop_retains_entry_attribution_and_barrier_id() {
        let order = new_protective_stop_order(
            200,
            "PEPE-USDT",
            "buy",
            "live-vwap-dislocation".into(),
            Some("entry-decision".into()),
            1.0,
            4.8e-6,
            "barrier-200-1".into(),
        );
        assert_eq!(order.decision_id.as_deref(), Some("entry-decision"));
        assert_eq!(order.execution_order_id.as_deref(), Some("barrier-200-1"));
    }
}
