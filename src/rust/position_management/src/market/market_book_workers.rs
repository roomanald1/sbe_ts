async fn expire_orders_loop(store: Arc<PositionStore>) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Ok(now) = store.now_ms() else {
            continue;
        };
        let mut ledger = store.ledger.lock().await;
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
            if let Err(error) = store.persist(&ledger).await {
                crate::service_log!("ERROR", "Could not persist GTD expiry: {error}");
            }
        }
    }
}

async fn barrier_order_loop(store: Arc<PositionStore>) {
    let mut market_updates = store.state_updates.subscribe();
    loop {
        tokio::select! {
            _ = market_updates.recv() => {},
            _ = tokio::time::sleep(Duration::from_millis(500)) => {},
        }
        let barriers = store
            .ledger
            .lock()
            .await
            .barrier_orders
            .iter()
            .filter(|order| order.status == "armed")
            .cloned()
            .collect::<Vec<_>>();
        if barriers.is_empty() {
            continue;
        }
        let live_marks = store.execution_market_marks_snapshot();
        let source_backed_marks = store.source_backed_execution_market_marks_snapshot();
        let Ok(now) = store.now_ms() else {
            continue;
        };
        for barrier in barriers {
            let source_bound_adjustment = barrier_requires_source_backed_mark(&barrier);
            let selected_mark = if source_bound_adjustment {
                source_backed_marks.get(&barrier.symbol).cloned()
            } else {
                // Static protective barriers may use the independently
                // source-verified REST mark when it is newer than the
                // stream cache. The stream is an optimization; losing or
                // stalling it must not suppress an otherwise evidenced stop.
                select_unadjusted_barrier_mark(
                    &barrier.symbol,
                    live_marks.get(&barrier.symbol).cloned(),
                    store.market_mark(&barrier.symbol),
                    now,
                )
            };
            let Some(mark) = selected_mark.as_ref() else {
                continue;
            };
            let live_mark = if source_bound_adjustment {
                live_marks.get(&barrier.symbol).unwrap_or(mark)
            } else {
                mark
            };
            if barrier
                .retry_after
                .is_some_and(|retry_after| now < retry_after)
                || now.saturating_sub(mark.updated_at_ms) > 5_000
                || now.saturating_sub(live_mark.updated_at_ms) > 5_000
                || live_mark.updated_at_ms < mark.updated_at_ms
            {
                continue;
            }
            let current = executable_barrier_price(&barrier.side, live_mark);
            let Some(current) = current.filter(|price| price.is_finite() && *price > 0.0) else {
                continue;
            };
            let mut effective_barrier = barrier.clone();
            // New trigger prices are bound to the exact source quote that
            // produced them. Until this cache has consumed that quote, retain
            // the earliest unsupported adjustment's prior protective level.
            effective_barrier.trigger_price = supported_trigger_price(&barrier, mark);
            if barrier.trailing_amount.is_some() || barrier.trailing_percent.is_some() {
                let prior = barrier.extreme_price.unwrap_or(current);
                let favorable = if matches!(barrier.side, TradeSide::Sell) {
                    current > prior
                } else {
                    current < prior
                };
                if favorable {
                    let distance = barrier
                        .trailing_amount
                        .unwrap_or(current * barrier.trailing_percent.unwrap_or_default());
                    effective_barrier.extreme_price = Some(current);
                    effective_barrier.trigger_price = if matches!(barrier.side, TradeSide::Sell) {
                        current - distance
                    } else {
                        current + distance
                    };
                    let mut ledger = store.ledger.lock().await;
                    if let Some(order) = ledger
                        .barrier_orders
                        .iter_mut()
                        .find(|order| order.id == barrier.id && order.status == "armed")
                    {
                        order.extreme_price = effective_barrier.extreme_price;
                        order.trigger_price = effective_barrier.trigger_price;
                        if let Err(error) = store.persist(&ledger).await {
                            crate::service_log!(
                                "ERROR",
                                "Could not persist trailing stop {}: {error}",
                                barrier.id
                            );
                        }
                    }
                }
            }
            let triggered = barrier_price_reached(
                &effective_barrier,
                effective_barrier.trigger_price,
                live_mark,
            ) && (!source_bound_adjustment
                || barrier_price_reached(
                    &effective_barrier,
                    effective_barrier.trigger_price,
                    mark,
                ));
            if !triggered {
                continue;
            }
            let claimed = {
                let mut ledger = store.ledger.lock().await;
                let Some(index) = ledger
                    .barrier_orders
                    .iter()
                    .position(|order| order.id == barrier.id && order.status == "armed")
                else {
                    continue;
                };
                // `barrier` is a polling snapshot. A concurrent durable trigger
                // adjustment may have replaced its threshold before this claim
                // lock was acquired, so make the claim decision against the
                // authoritative current ledger value while holding the same
                // mutex used by the adjustment route and matcher.
                let current_barrier = &ledger.barrier_orders[index];
                let Ok(claim_now) = store.now_ms() else {
                    continue;
                };
                let current_mark = if barrier_requires_source_backed_mark(&current_barrier) {
                    store.source_backed_execution_market_mark(&barrier.symbol)
                } else {
                    select_unadjusted_barrier_mark(
                        &barrier.symbol,
                        store.execution_market_mark(&barrier.symbol),
                        store.market_mark(&barrier.symbol),
                        claim_now,
                    )
                };
                let Some(current_mark) = current_mark else {
                    continue;
                };
                if !same_mark_observation(mark, &current_mark) {
                    continue;
                }
                let current_threshold = supported_trigger_price(current_barrier, &current_mark);
                let latest_live_mark = if barrier_requires_source_backed_mark(current_barrier) {
                    let Some(live_mark) = store.execution_market_mark(&barrier.symbol) else {
                        continue;
                    };
                    if claim_now.saturating_sub(live_mark.updated_at_ms) > 5_000
                        || live_mark.updated_at_ms < current_mark.updated_at_ms
                    {
                        continue;
                    }
                    live_mark
                } else {
                    current_mark.clone()
                };
                let current_threshold_reached =
                    barrier_price_reached(current_barrier, current_threshold, &latest_live_mark)
                        && (!barrier_requires_source_backed_mark(current_barrier)
                            || barrier_price_reached(
                                current_barrier,
                                current_threshold,
                                &current_mark,
                            ));
                if !current_threshold_reached {
                    continue;
                }
                let is_auto_stop = barrier.source == "auto"
                    && barrier
                        .parent_order_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("auto-stop-"));
                let superseded_auto_stop = is_auto_stop
                    && ledger
                        .trades
                        .iter()
                        .filter(|trade| {
                            trade.symbol == barrier.symbol && trade.source == barrier.source
                        })
                        .max_by_key(|trade| trade.timestamp)
                        .is_some_and(|trade| {
                            trade.timestamp > barrier.created_at
                                && trade.parent_order_id.as_deref() != Some(barrier.id.as_str())
                        });
                if superseded_auto_stop {
                    // A later trade means this barrier belongs to an older
                    // position generation. Reduce-only alone is insufficient:
                    // it could still close a newer same-side position.
                    ledger.barrier_orders[index].status = "cancelled".to_owned();
                    ledger.barrier_orders[index].triggered_at = None;
                    ledger.barrier_orders[index].retry_after = None;
                    if let Err(error) = store.persist(&ledger).await {
                        crate::service_log!(
                            "ERROR",
                            "Could not cancel superseded protective barrier {}: {error}",
                            barrier.id
                        );
                        ledger.barrier_orders[index].status = "armed".to_owned();
                    }
                    continue;
                }
                ledger.barrier_orders[index].status = "triggering".to_owned();
                ledger.barrier_orders[index].triggered_at = Some(now);
                ledger.barrier_orders[index].retry_after = None;
                if let Err(error) = store.persist(&ledger).await {
                    crate::service_log!(
                        "ERROR",
                        "Could not persist triggered barrier {}: {error}",
                        barrier.id
                    );
                    ledger.barrier_orders[index].status = "armed".to_owned();
                    ledger.barrier_orders[index].triggered_at = None;
                    ledger.barrier_orders[index].retry_after = None;
                    continue;
                }
                ledger.barrier_orders[index].clone()
            };
            let result = submit_order(
                State(Arc::clone(&store)),
                Json(NewOrder {
                    symbol: claimed.symbol.clone(),
                    side: claimed.side.clone(),
                    order_type: if claimed.execution_type == "limit" {
                        OrderType::Limit
                    } else {
                        OrderType::Market
                    },
                    quantity: claimed.remaining_quantity,
                    limit_price: claimed.limit_price,
                    trigger_price: None,
                    trigger_direction: None,
                    trailing_amount: None,
                    trailing_percent: None,
                    expires_at: None,
                    time_in_force: None,
                    measure_execution_quality: false,
                    source: claimed.source.clone(),
                    client_order_id: Some(claimed.id.clone()),
                    lifecycle: claimed.lifecycle.clone(),
                    action_arm_lineage: claimed.action_arm_lineage.clone(),
                    reduce_only: claimed.source == "auto"
                        && claimed
                            .parent_order_id
                            .as_deref()
                            .is_some_and(|id| id.starts_with("auto-stop-")),
                }),
            )
            .await;
            let mut ledger = store.ledger.lock().await;
            if let Some(order) = ledger
                .barrier_orders
                .iter_mut()
                .find(|order| order.id == claimed.id)
            {
                match result {
                    Ok(response) => {
                        let response = response.0;
                        let is_auto_stop = claimed.source == "auto"
                            && claimed
                                .parent_order_id
                                .as_deref()
                                .is_some_and(|id| id.starts_with("auto-stop-"));
                        order.filled_quantity += response.filled_quantity;
                        order.remaining_quantity =
                            (order.quantity - order.filled_quantity).max(0.0);
                        if response.filled_quantity > EPSILON {
                            order.average_execution_price = response.average_execution_price;
                        }
                        order.fee_paid += response.estimated_fee;
                        order.status = if is_auto_stop
                            && response.remaining_quantity > EPSILON
                            && order.remaining_quantity > EPSILON
                        {
                            order.triggered_at = None;
                            order.retry_after = Some(now.saturating_add(5_000));
                            "armed".to_owned()
                        } else if is_auto_stop && response.filled_quantity <= EPSILON {
                            "cancelled".to_owned()
                        } else if claimed.execution_type == "limit" && response.order.is_some() {
                            "activated".to_owned()
                        } else if order.remaining_quantity <= EPSILON {
                            "filled".to_owned()
                        } else if order.filled_quantity > EPSILON {
                            "partially_filled".to_owned()
                        } else {
                            "unfilled".to_owned()
                        };
                        order.error = None;
                    }
                    Err((_, error)) => {
                        order.status = "rejected".to_owned();
                        order.error = Some(error);
                    }
                }
            }
            let persistence = if claimed.lifecycle.is_some() {
                drop(ledger);
                store.persist_durable_snapshot(None).await
            } else {
                store.persist(&ledger).await
            };
            if let Err(error) = persistence {
                crate::service_log!(
                    "ERROR",
                    "Could not persist barrier execution {}: {error}",
                    claimed.id
                );
            }
        }
    }
}

fn same_mark_observation(left: &MarketMark, right: &MarketMark) -> bool {
    left.source_epoch == right.source_epoch
        && left.source_cursor == right.source_cursor
        && left.source_record_id == right.source_record_id
        && left.updated_at_ms == right.updated_at_ms
        && left.bid == right.bid
        && left.ask == right.ask
}

fn select_unadjusted_barrier_mark(
    symbol: &str,
    streamed: Option<MarketMark>,
    verified: Option<MarketMark>,
    now_ms: u64,
) -> Option<MarketMark> {
    let fresh = |mark: &MarketMark| {
        mark.updated_at_ms > 0
            && mark.updated_at_ms <= now_ms
            && now_ms.saturating_sub(mark.updated_at_ms) <= 5_000
            && mark
                .bid
                .is_some_and(|price| price.is_finite() && price > 0.0)
            && mark
                .ask
                .is_some_and(|price| price.is_finite() && price >= mark.bid.unwrap())
    };
    let streamed = streamed.filter(fresh);
    let verified = verified.filter(|mark| {
        fresh(mark)
            && mark.source_evidence_checked
            && mark.source_evidence_verified
            && mark.source_system.as_deref() == Some("paper_exchange.market_data_cache")
            && mark.symbol.as_deref() == Some(symbol)
            && mark
                .source_epoch
                .as_deref()
                .zip(mark.source_cursor)
                .is_some_and(|(epoch, cursor)| {
                    let expected_record_id = format!("paper-book:v1:{epoch}:{symbol}:{cursor}");
                    !epoch.is_empty()
                        && cursor > 0
                        && mark.source_record_id.as_deref() == Some(expected_record_id.as_str())
                })
    });

    match (streamed, verified) {
        (Some(streamed), Some(verified)) if verified.updated_at_ms >= streamed.updated_at_ms => {
            Some(verified)
        }
        (Some(streamed), _) => Some(streamed),
        (None, verified) => verified,
    }
}

fn barrier_requires_source_backed_mark(barrier: &BarrierOrder) -> bool {
    barrier.trigger_adjustments.iter().any(|adjustment| {
        adjustment.observed_source_epoch.is_some()
            || adjustment.observed_source_cursor.is_some()
            || adjustment.observed_source_record_id.is_some()
            || adjustment.observed_source_timestamp_ms.is_some()
    })
}

fn executable_barrier_price(side: &TradeSide, mark: &MarketMark) -> Option<f64> {
    match side {
        TradeSide::Buy => mark.ask,
        TradeSide::Sell => mark.bid,
    }
}

fn barrier_price_reached(barrier: &BarrierOrder, trigger_price: f64, mark: &MarketMark) -> bool {
    let Some(current) = executable_barrier_price(&barrier.side, mark)
        .filter(|price| price.is_finite() && *price > 0.0)
    else {
        return false;
    };
    match barrier.trigger_direction {
        BarrierDirection::Above => current >= trigger_price,
        BarrierDirection::Below => current <= trigger_price,
    }
}

fn supported_trigger_price(barrier: &BarrierOrder, mark: &MarketMark) -> f64 {
    for adjustment in &barrier.trigger_adjustments {
        let lineage = (
            adjustment.observed_source_epoch.as_deref(),
            adjustment.observed_source_cursor,
            adjustment.observed_source_record_id.as_deref(),
            adjustment.observed_source_timestamp_ms,
        );
        match lineage {
            (None, None, None, None) => continue, // legacy behavior
            (Some(epoch), Some(cursor), Some(record_id), Some(timestamp))
                if !epoch.is_empty()
                    && epoch
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
                    && !record_id.is_empty()
                    && cursor > 0
                    && timestamp > 0 =>
            {
                let supported = if mark.source_epoch.as_deref() == Some(epoch) {
                    mark.source_cursor
                        .is_some_and(|candidate| candidate >= cursor)
                } else {
                    mark.updated_at_ms > timestamp
                };
                if !supported {
                    return adjustment.expected_trigger_price;
                }
                let expected_mark_id = mark.source_epoch.as_deref().zip(mark.source_cursor).map(
                    |(mark_epoch, mark_cursor)| {
                        format!(
                            "paper-book:v1:{mark_epoch}:{}:{mark_cursor}",
                            barrier.symbol
                        )
                    },
                );
                if record_id != format!("paper-book:v1:{epoch}:{}:{cursor}", barrier.symbol)
                    || mark.symbol.as_deref() != Some(barrier.symbol.as_str())
                    || mark.source_system.as_deref() != Some("paper_exchange.market_data_cache")
                    || mark.source_record_id.as_deref() != expected_mark_id.as_deref()
                    || expected_mark_id.is_none()
                    || mark.source_epoch.as_deref().is_none_or(str::is_empty)
                    || mark.source_cursor.is_none_or(|cursor| cursor == 0)
                    || mark.updated_at_ms == 0
                {
                    return adjustment.expected_trigger_price;
                }
            }
            _ => return adjustment.expected_trigger_price,
        }
    }
    barrier.trigger_price
}

#[cfg(test)]
mod barrier_lineage_tests {
    use super::*;

    fn barrier(adjustment: serde_json::Value) -> BarrierOrder {
        serde_json::from_value(serde_json::json!({
            "id":"b", "symbol":"BTC-USDT", "side":"sell", "quantity":1.0,
            "remaining_quantity":1.0, "filled_quantity":0.0, "trigger_price":95.0,
            "trigger_direction":"below", "created_at":1, "status":"armed",
            "trigger_adjustments":[adjustment]
        }))
        .unwrap()
    }

    fn adjustment(epoch: &str, cursor: u64, timestamp: u64) -> serde_json::Value {
        serde_json::json!({
            "request_id":"r", "barrier_id":"b", "symbol":"BTC-USDT", "side":"sell",
            "quantity":1.0, "parent_order_id":null, "lifecycle_trade_id":null,
            "profile_id":"p", "profile_version":1, "policy_source":"p",
            "reason":"trailing-stop", "target_net_return_percent":0.0,
            "expected_trigger_price":90.0, "new_trigger_price":95.0,
            "observed_source_epoch":epoch, "observed_source_cursor":cursor,
            "observed_source_record_id":format!("paper-book:v1:{epoch}:BTC-USDT:{cursor}"),
            "observed_source_timestamp_ms":timestamp
        })
    }

    fn mark(epoch: &str, cursor: u64, timestamp: u64) -> MarketMark {
        serde_json::from_value(serde_json::json!({
            "updated_at_ms":timestamp, "bid":89.0, "ask":90.0,
            "symbol":"BTC-USDT", "source_system":"paper_exchange.market_data_cache",
            "source_epoch":epoch, "source_cursor":cursor,
            "source_record_id":format!("paper-book:v1:{epoch}:BTC-USDT:{cursor}")
        }))
        .unwrap()
    }

    fn verified_mark(epoch: &str, cursor: u64, timestamp: u64) -> MarketMark {
        let mut mark = mark(epoch, cursor, timestamp);
        mark.source_evidence_checked = true;
        mark.source_evidence_verified = true;
        mark
    }

    #[test]
    fn static_barrier_uses_newer_verified_mark_when_stream_is_stale_or_behind() {
        let stream = mark("e1", 10, 1_000);
        let verified = verified_mark("e1", 12, 1_500);
        let selected =
            select_unadjusted_barrier_mark("BTC-USDT", Some(stream), Some(verified.clone()), 2_000)
                .unwrap();
        assert!(same_mark_observation(&selected, &verified));
        let barrier: BarrierOrder = serde_json::from_value(serde_json::json!({
            "id":"b", "symbol":"BTC-USDT", "side":"sell", "quantity":1.0,
            "remaining_quantity":1.0, "filled_quantity":0.0, "trigger_price":90.0,
            "trigger_direction":"below", "created_at":1, "status":"armed"
        }))
        .unwrap();
        assert!(barrier_price_reached(&barrier, 90.0, &selected));
    }

    #[test]
    fn static_barrier_never_falls_back_to_unverified_or_wrong_symbol_rest_mark() {
        let stream = mark("e1", 10, 1_900);
        let mut unverified = mark("e1", 12, 1_950);
        unverified.bid = Some(80.0);
        let selected = select_unadjusted_barrier_mark(
            "BTC-USDT",
            Some(stream.clone()),
            Some(unverified),
            2_000,
        )
        .unwrap();
        assert!(same_mark_observation(&selected, &stream));

        let wrong_symbol = verified_mark("e1", 13, 1_960);
        let selected = select_unadjusted_barrier_mark("ETH-USDT", None, Some(wrong_symbol), 2_000);
        assert!(selected.is_none());
    }

    #[test]
    fn static_barrier_falls_back_when_stream_mark_is_stale() {
        let stale_stream = mark("e1", 10, 1_000);
        let verified = verified_mark("e1", 12, 1_950);
        let selected = select_unadjusted_barrier_mark(
            "BTC-USDT",
            Some(stale_stream),
            Some(verified.clone()),
            2_000,
        )
        .unwrap();
        assert!(same_mark_observation(&selected, &verified));
    }

    #[test]
    fn adjustment_threshold_waits_for_source_cursor_or_new_epoch_timestamp() {
        let barrier = barrier(adjustment("e1", 12, 100));
        let mut pending_mark = mark("e1", 11, 101);
        pending_mark.bid = Some(92.0);
        assert_eq!(supported_trigger_price(&barrier, &pending_mark), 90.0);
        assert!(!(pending_mark.bid.unwrap() <= supported_trigger_price(&barrier, &pending_mark)));
        pending_mark.bid = Some(89.0);
        assert!(pending_mark.bid.unwrap() <= supported_trigger_price(&barrier, &pending_mark));
        assert_eq!(
            supported_trigger_price(&barrier, &mark("e1", 12, 100)),
            95.0
        );
        assert_eq!(supported_trigger_price(&barrier, &mark("e1", 13, 99)), 95.0);
        assert_eq!(supported_trigger_price(&barrier, &mark("e2", 1, 100)), 90.0);
        assert_eq!(supported_trigger_price(&barrier, &mark("e2", 1, 101)), 95.0);
    }

    #[test]
    fn competing_adjustment_keeps_prior_protection_until_its_cursor_arrives() {
        let mut barrier = barrier(adjustment("e1", 12, 100));
        barrier.trigger_adjustments.push(
            serde_json::from_value({
                let mut next = adjustment("e1", 14, 102);
                next["request_id"] = serde_json::json!("r-next");
                next["expected_trigger_price"] = serde_json::json!(95.0);
                next["new_trigger_price"] = serde_json::json!(96.0);
                next
            })
            .unwrap(),
        );
        barrier.trigger_price = 96.0;

        let mut before_next_adjustment = mark("e1", 13, 103);
        before_next_adjustment.bid = Some(94.0);
        let supported = supported_trigger_price(&barrier, &before_next_adjustment);
        assert_eq!(supported, 95.0);
        assert!(barrier_price_reached(
            &barrier,
            supported,
            &before_next_adjustment
        ));

        let mut next_adjustment_arrived = mark("e1", 14, 104);
        next_adjustment_arrived.bid = Some(94.0);
        let supported = supported_trigger_price(&barrier, &next_adjustment_arrived);
        assert_eq!(supported, 96.0);
        assert!(barrier_price_reached(
            &barrier,
            supported,
            &next_adjustment_arrived
        ));
    }

    #[test]
    fn claim_snapshot_comparison_rejects_changed_mark_identity_time_or_price() {
        let snapshot = mark("e1", 12, 100);
        assert!(same_mark_observation(&snapshot, &mark("e1", 12, 100)));
        assert!(!same_mark_observation(&snapshot, &mark("e1", 13, 101)));
        let mut changed_price = mark("e1", 12, 100);
        changed_price.bid = Some(88.0);
        assert!(!same_mark_observation(&snapshot, &changed_price));
    }

    #[test]
    fn absent_legacy_lineage_preserves_threshold_and_partial_lineage_fails_closed() {
        let legacy = barrier(serde_json::json!({
            "request_id":"r", "barrier_id":"b", "symbol":"BTC-USDT", "side":"sell",
            "quantity":1.0, "parent_order_id":null, "lifecycle_trade_id":null,
            "profile_id":"p", "profile_version":1, "policy_source":"p",
            "reason":"trailing-stop", "target_net_return_percent":0.0,
            "expected_trigger_price":90.0, "new_trigger_price":95.0
        }));
        assert_eq!(supported_trigger_price(&legacy, &mark("e1", 1, 1)), 95.0);
        let mut partial = adjustment("e1", 12, 100);
        partial
            .as_object_mut()
            .unwrap()
            .remove("observed_source_cursor");
        assert_eq!(
            supported_trigger_price(&barrier(partial), &mark("e1", 99, 200)),
            90.0
        );
    }

    #[test]
    fn barrier_without_adjustments_keeps_initial_emergency_trigger() {
        let barrier: BarrierOrder = serde_json::from_value(serde_json::json!({
            "id":"emergency", "symbol":"BTC-USDT", "side":"sell", "quantity":1.0,
            "remaining_quantity":1.0, "filled_quantity":0.0, "trigger_price":87.5,
            "trigger_direction":"below", "created_at":1, "status":"armed"
        }))
        .unwrap();
        assert!(barrier.trigger_adjustments.is_empty());
        assert_eq!(supported_trigger_price(&barrier, &mark("e1", 1, 100)), 87.5);
    }

    #[test]
    fn streamed_exits_select_the_executable_side_for_each_barrier() {
        let quote = mark("e1", 2, 100);
        assert_eq!(
            executable_barrier_price(&TradeSide::Sell, &quote),
            Some(89.0)
        );
        assert_eq!(
            executable_barrier_price(&TradeSide::Buy, &quote),
            Some(90.0)
        );
    }
}
