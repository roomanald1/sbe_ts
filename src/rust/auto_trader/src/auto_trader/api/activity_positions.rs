struct ActivityPositionSnapshot {
    orders: Vec<TraderOrder>,
    lifecycle_links: BTreeMap<String, serde_json::Value>,
    auto_positions: Vec<(String, TraderPosition)>,
    strategy_positions: Vec<OpenStrategyPosition>,
    open_position_symbols: Vec<String>,
    position_exit_policies: Vec<PositionExitPolicy>,
}

/// Minimal immutable input captured under Settings' mutex. Projection work is
/// performed after releasing the lock so retained-order scans and derived
/// adaptive exit-policy fields cannot block execution or status readers.
struct ActivityPositionInputs {
    eligible_closed_trade_returns: Vec<f64>,
    orders: Vec<TraderOrder>,
    canonical_lifecycle_links: BTreeMap<String, CanonicalLifecycleIdentity>,
    positions: BTreeMap<String, TraderPosition>,
    strategy_positions: BTreeMap<String, BTreeMap<String, TraderPosition>>,
    stop_loss_percent: f64,
    take_profit_percent: f64,
}

fn selected_exit_parameter_source(position: &TraderPosition, parameter: &str) -> String {
    position
        .exit_parameter_provenance
        .as_ref()
        .and_then(|provenance| provenance.get(parameter))
        .and_then(|selection| selection.get("source"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let value_is_missing = match parameter {
                "stop_loss" => position.stop_loss_percent.is_none(),
                "take_profit" => {
                    position.take_profit_percent.is_none()
                        && position.horizon_take_profit_percent.is_none()
                }
                _ => false,
            };
            if value_is_missing {
                "global_fallback".into()
            } else {
                "unknown".into()
            }
        })
}

fn provenance_selected_percent(position: &TraderPosition, parameter: &str) -> Option<f64> {
    position
        .exit_parameter_provenance
        .as_ref()
        .and_then(|provenance| provenance.get(parameter))
        .and_then(|selection| selection.get("selected_percent"))
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite())
}

fn activity_exit_parameter_provenance(position: &TraderPosition) -> Option<serde_json::Value> {
    let mut provenance = position.exit_parameter_provenance.clone()?;
    if let Some(profit_protection) = provenance
        .get_mut("profit_protection")
        .and_then(serde_json::Value::as_object_mut)
    {
        if let Some(activation_price) = profit_protection_activation_price(position) {
            profit_protection.insert(
                "activation_price".into(),
                serde_json::json!(activation_price),
            );
            profit_protection.insert(
                "activation_price_basis".into(),
                serde_json::json!("net_return_after_entry_and_profit_exit_fees"),
            );
        } else {
            profit_protection.remove("activation_price");
            profit_protection.remove("activation_price_basis");
        }
    }
    Some(provenance)
}

fn initial_risk_evidence_status(position: &TraderPosition, symbol: &str) -> &'static str {
    let Some(reference) = position.initial_risk_reference.as_ref() else {
        return "unavailable";
    };
    if reference.status != "complete"
        || reference.schema_version != 1
        || reference
            .quote_amount
            .is_none_or(|amount| !amount.is_finite() || amount <= 0.0)
        || reference.fill_ids.is_empty()
    {
        return "incomplete";
    }
    let quote_currency = symbol.split_once('-').map(|(_, quote)| quote);
    if quote_currency.is_none() || reference.quote_currency.as_deref() != quote_currency {
        return "quote_currency_mismatch";
    }
    let identity_complete = position
        .lifecycle_identity
        .as_ref()
        .is_some_and(|identity| {
            identity.schema_version == 1
                && !identity.episode_id.trim().is_empty()
                && !identity.opportunity_id.trim().is_empty()
                && position.trade_id.as_deref() == Some(identity.trade_id.as_str())
        });
    if !identity_complete {
        return "canonical_identity_incomplete";
    }
    if reference.fill_ids.len() != position.entry_fill_ids.len()
        || !reference
            .fill_ids
            .iter()
            .all(|fill_id| position.entry_fill_ids.contains(fill_id))
        || !entry_fill_identity_complete(position)
    {
        return "entry_fill_lineage_incomplete";
    }
    if position.entry_fee_currencies.len() != 1
        || position.entry_fee_currencies[0].as_str() != quote_currency.unwrap_or_default()
    {
        return "fee_currency_not_quote";
    }
    "eligible_for_r_multiple"
}

fn entry_order_stop_risk_percent(order: Option<&TraderOrder>) -> Option<f64> {
    let percent = order?
        .revalidation_snapshot
        .as_ref()?
        .submission_recovery_context
        .as_ref()?
        .get("effective_stop_loss_percent")?
        .as_f64()?;
    (percent.is_finite() && percent > 0.0 && percent <= 100.0).then_some(percent)
}

fn external_close_order_for_trade<'a>(
    trade: &serde_json::Value,
    orders: &'a [TraderOrder],
    remaining_quantity: &[f64],
) -> Option<usize> {
    if trade["source"].as_str().unwrap_or("auto") != "auto" {
        return None;
    }
    let symbol = trade["symbol"].as_str()?;
    let side = trade["side"].as_str()?;
    let timestamp = trade["timestamp"].as_u64()?;
    let quantity = trade["quantity"].as_f64()?;
    orders
        .iter()
        .enumerate()
        .filter(|(index, order)| {
            order.purpose == "external-close"
                && order.symbol == symbol
                && order.side == side
                && order.timestamp >= timestamp
                && remaining_quantity.get(*index).copied().unwrap_or_default() + 1e-12 >= quantity
        })
        .min_by_key(|(_, order)| order.timestamp.saturating_sub(timestamp))
        .map(|(index, _)| index)
}

fn build_closed_ledger_rows(
    orders: &[TraderOrder],
    lifecycle_links: &BTreeMap<String, serde_json::Value>,
    open_positions: &[OpenStrategyPosition],
    carry_positions: &[DatedCarryPosition],
    body: &serde_json::Value,
    realized_by_parent: Option<&BTreeMap<String, f64>>,
) -> Vec<serde_json::Value> {
    let mut order_by_id = BTreeMap::<String, &TraderOrder>::new();
    let mut orders_by_opportunity = BTreeMap::<String, Vec<&TraderOrder>>::new();
    for order in orders {
        order_by_id.insert(order.timestamp.to_string(), order);
        if let Some(id) = order.execution_order_id.as_ref() {
            order_by_id.insert(id.clone(), order);
        }
        if matches!(order.purpose.as_str(), "signal" | "scout") {
            if let Some(opportunity_id) = order
                .decision_id
                .as_ref()
                .and_then(|decision_id| lifecycle_links.get(decision_id))
                .and_then(|identity| identity.get("opportunity_id"))
                .and_then(serde_json::Value::as_str)
                .filter(|id| !id.is_empty())
            {
                orders_by_opportunity
                    .entry(opportunity_id.to_owned())
                    .or_default()
                    .push(order);
            }
        }
    }
    let mut groups = BTreeMap::<(String, String, String), Vec<serde_json::Value>>::new();
    let mut entry_groups = std::collections::BTreeSet::new();
    let mut manual_close_groups = std::collections::BTreeSet::new();
    let mut unassigned_auto_trades = BTreeMap::<String, Vec<serde_json::Value>>::new();
    let mut external_close_remaining = orders
        .iter()
        .map(|order| order.filled_quantity.max(0.0))
        .collect::<Vec<_>>();
    for trade in body["trades"].as_array().into_iter().flatten() {
        let parent = trade["parent_order_id"].as_str().unwrap_or_default();
        let Some(symbol) = trade["symbol"].as_str() else {
            continue;
        };
        let side = trade["side"].as_str();
        let exact_opportunity_order = orders_by_opportunity
            .get(parent)
            .filter(|matches| matches.len() == 1)
            .and_then(|matches| matches.first().copied())
            .filter(|order| order.symbol == symbol && Some(order.side.as_str()) == side);
        let order = order_by_id
            .get(parent)
            .copied()
            .or(exact_opportunity_order)
            .or_else(|| {
                let index =
                    external_close_order_for_trade(trade, orders, &external_close_remaining)?;
                let quantity = trade["quantity"].as_f64().unwrap_or_default();
                external_close_remaining[index] =
                    (external_close_remaining[index] - quantity).max(0.0);
                orders.get(index)
            });
        let trade_source = trade["source"].as_str().unwrap_or("auto");
        // Manual Auto orders bypass AutoTrader's strategy order registry, so
        // their fills have no strategy/decision attribution. Keep them for
        // position-cycle reconstruction below, including fills with no order
        // object at all (for example, immediate IOC market orders).
        let Some(order) = order else {
            if trade_source == "auto" {
                unassigned_auto_trades
                    .entry(symbol.to_owned())
                    .or_default()
                    .push(trade.clone());
            }
            continue;
        };
        if trade_source != "auto" && (order.strategy.is_none() || order.decision_id.is_none()) {
            continue;
        }
        if order.strategy.is_none() || order.decision_id.is_none() {
            if trade_source != "auto" {
                continue;
            }
            unassigned_auto_trades
                .entry(symbol.to_owned())
                .or_default()
                .push(trade.clone());
            continue;
        }
        let strategy = order.strategy.as_deref().expect("strategy checked above");
        let decision_id = order
            .decision_id
            .as_deref()
            .expect("decision ID checked above");
        let key = (
            strategy.to_owned(),
            decision_id.to_owned(),
            symbol.to_owned(),
        );
        if matches!(order.purpose.as_str(), "signal" | "scout") {
            entry_groups.insert(key.clone());
        }
        if order.purpose == "external-close" {
            manual_close_groups.insert(key.clone());
        }
        groups.entry(key).or_default().push(trade.clone());
    }
    for (symbol, mut trades) in unassigned_auto_trades {
        trades.sort_by_key(|trade| trade["timestamp"].as_u64().unwrap_or_default());
        let mut cycle = Vec::new();
        let mut quantity = 0.0_f64;
        for trade in trades {
            let fill_quantity = trade["quantity"].as_f64().unwrap_or_default();
            let incoming = if trade["side"].as_str() == Some("buy") {
                fill_quantity
            } else {
                -fill_quantity
            };
            if !incoming.is_finite() || incoming.abs() <= 1e-12 {
                continue;
            }
            cycle.push(trade);
            quantity += incoming;
            if quantity.abs() <= 1e-12 {
                let opened_at = cycle
                    .first()
                    .and_then(|fill| fill["timestamp"].as_u64())
                    .unwrap_or_default();
                let manually_closed = cycle.iter().any(|fill| {
                    let parent = fill["parent_order_id"].as_str().unwrap_or_default();
                    parent.starts_with("execution-check-")
                        || parent.starts_with("auto-manual-close:")
                });
                let strategy = if manually_closed {
                    "manual"
                } else {
                    "unattributed-auto"
                };
                let decision_id = format!("{strategy}:{symbol}:{opened_at}");
                let key = (strategy.to_owned(), decision_id, symbol.clone());
                entry_groups.insert(key.clone());
                if manually_closed {
                    manual_close_groups.insert(key.clone());
                }
                groups.insert(key, std::mem::take(&mut cycle));
            }
        }
        // Any remaining non-flat cycle stays out of closed positions. It is an
        // open inventory position, not a completed trade.
    }
    let open = open_positions
        .iter()
        .filter_map(|position| {
            position.decision_id.as_ref().map(|id| {
                (
                    position.strategy.clone(),
                    id.clone(),
                    position.symbol.clone(),
                )
            })
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut rows = Vec::new();
    let mut represented_parent_orders = std::collections::BTreeSet::<String>::new();
    for ((strategy, decision_id, symbol), mut trades) in groups {
        trades.sort_by_key(|trade| trade["timestamp"].as_u64().unwrap_or_default());
        let net = trades
            .iter()
            .map(|trade| {
                if trade["side"].as_str() == Some("buy") {
                    trade["quantity"].as_f64().unwrap_or_default()
                } else {
                    -trade["quantity"].as_f64().unwrap_or_default()
                }
            })
            .sum::<f64>();
        // Keep open lots out of closed-trade rows even if the strategy snapshot
        // and fill history disagree about the decision ID.
        let key = (strategy.clone(), decision_id.clone(), symbol.clone());
        if open.contains(&key) || (entry_groups.contains(&key) && net.abs() > 1e-12) {
            continue;
        }
        let first = trades.first().cloned().unwrap_or_default();
        let last = trades.last().cloned().unwrap_or_default();
        let entry_side = first["side"].as_str().unwrap_or("buy");
        let quantity = trades
            .iter()
            .filter(|trade| trade["side"].as_str() == Some(entry_side))
            .map(|trade| trade["quantity"].as_f64().unwrap_or_default())
            .sum::<f64>();
        let entry_notional = trades
            .iter()
            .filter(|trade| trade["side"].as_str() == Some(entry_side))
            .map(|trade| {
                trade["quantity"].as_f64().unwrap_or_default()
                    * trade["execution_price"].as_f64().unwrap_or_default()
            })
            .sum::<f64>();
        let entry_price = if quantity > 0.0 {
            entry_notional / quantity
        } else {
            first["execution_price"].as_f64().unwrap_or_default()
        };
        let quote_currency = symbol
            .split_once('-')
            .map(|(_, quote)| quote)
            .unwrap_or("USD");
        let fees_complete = trades.iter().all(|trade| {
            trade["fee_known"].as_bool() == Some(true)
                && trade["fee_currency"].as_str() == Some(quote_currency)
                && trade["fee"].as_f64().is_some_and(f64::is_finite)
        });
        let total_fees = fees_complete.then(|| {
            trades
                .iter()
                .map(|trade| trade["fee"].as_f64().unwrap_or_default().abs())
                .sum::<f64>()
        });
        let entry_fees = fees_complete.then(|| {
            trades
                .iter()
                .filter(|trade| trade["side"].as_str() == Some(entry_side))
                .map(|trade| trade["fee"].as_f64().unwrap_or_default().abs())
                .sum::<f64>()
        });
        let parent_orders = trades
            .iter()
            .filter_map(|trade| trade["parent_order_id"].as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let realized_pnl = if realized_by_parent.is_some_and(|realized| {
            parent_orders
                .iter()
                .any(|parent| realized.contains_key(*parent))
        }) {
            let realized_by_parent = realized_by_parent.expect("availability checked above");
            parent_orders
                .iter()
                .filter_map(|parent| realized_by_parent.get(*parent))
                .sum::<f64>()
        } else if net.abs() <= 1e-12 {
            // Fallback only for complete round trips when the ledger P&L
            // endpoint is unavailable. Partial cash flows resemble notional,
            // so they must never be shown as realized P&L.
            trades
                .iter()
                .map(|trade| {
                    let notional = trade["quantity"].as_f64().unwrap_or_default()
                        * trade["execution_price"].as_f64().unwrap_or_default();
                    let cashflow = if trade["side"].as_str() == Some("buy") {
                        -notional
                    } else {
                        notional
                    };
                    cashflow - trade["fee"].as_f64().unwrap_or_default().abs()
                })
                .sum::<f64>()
        } else {
            0.0
        };
        let manually_closed =
            manual_close_groups.contains(&(strategy.clone(), decision_id.clone(), symbol.clone()));
        // Provenance comes only from the persisted entry order and its durable
        // lifecycle link. Legacy rows intentionally retain unknown values.
        let entry_order = orders.iter().find(|order| {
            order.decision_id.as_deref() == Some(decision_id.as_str())
                && order.symbol == symbol
                && matches!(order.purpose.as_str(), "signal" | "scout")
        });
        let entry_stop_risk_percent = entry_order_stop_risk_percent(entry_order);
        let authoritative_realized_pnl = realized_by_parent.is_some_and(|realized| {
            parent_orders
                .iter()
                .any(|parent| realized.get(*parent).is_some_and(|value| value.is_finite()))
        });
        let entry_risk_quote_amount = entry_stop_risk_percent
            .map(|percent| entry_notional * percent / 100.0)
            .filter(|amount| amount.is_finite() && *amount > 0.0);
        let stop_based_realized_r = authoritative_realized_pnl
            .then_some(entry_risk_quote_amount)
            .flatten()
            .map(|risk| realized_pnl / risk)
            .filter(|value| value.is_finite());
        let lifecycle = lifecycle_links.get(&decision_id);
        let worker_identity = entry_order
            .and_then(|order| order.revalidation_snapshot.as_ref())
            .filter(|snapshot| snapshot.event_identity_version.is_some());
        let provenance = serde_json::json!({
            "exploratory": entry_order.map(|order| order.exploratory),
            "purpose": entry_order.map(|order| order.purpose.as_str()),
            "opportunityId": lifecycle.and_then(|identity| identity["opportunity_id"].as_str()),
            "episodeId": lifecycle.and_then(|identity| identity["episode_id"].as_str()),
            "tradeId": lifecycle.and_then(|identity| identity["trade_id"].as_str()),
            "profileId": lifecycle.and_then(|identity| identity["profile_id"].as_str()),
            "profileHash": lifecycle.and_then(|identity| identity["profile_hash"].as_str()),
            "profileVersion": lifecycle.and_then(|identity| identity["profile_version"].as_u64()),
            "executionMode": lifecycle.and_then(|identity| identity["execution_mode"].as_str()),
            "entryPolicy": lifecycle.and_then(|identity| identity["entry_policy"].as_str()),
            "structureAttribution": lifecycle.and_then(|identity| identity.get("structure_attribution")).cloned(),
            "structurePolicyReference": lifecycle.and_then(|identity| identity.get("structure_policy_reference")).cloned(),
            "workerEventIdentityVersion": worker_identity.and_then(|snapshot| snapshot.event_identity_version),
            "workerEventId": worker_identity.and_then(|snapshot| snapshot.event_id.as_deref()),
            "workerEpisodeId": worker_identity.and_then(|snapshot| snapshot.episode_id.as_deref()),
        });
        let outcome_source = if entry_order.is_some_and(|order| order.purpose == "scout") {
            "scout"
        } else {
            match lifecycle.and_then(|identity| identity["entry_policy"].as_str()) {
                Some("strict") => "strict",
                Some("exploratory") => "exploratory",
                _ => "unknown",
            }
        };
        let key = format!("{strategy}:{decision_id}:{symbol}");
        rows.push(serde_json::json!({"rowId":format!("ledger-summary:{key}"),"status":"Closed","decisionId":decision_id,"strategyInstanceId":decision_id,"symbol":symbol,"side":entry_side,"openedAt":first["timestamp"],"closedAt":last["timestamp"],"quantity":quantity,"signedQuantity":if entry_side == "buy" {quantity} else {-quantity},"entryPrice":entry_price,"pnl":realized_pnl,"realizedRMultiple":stop_based_realized_r,"realizedREvidence":if stop_based_realized_r.is_some() {serde_json::json!({"source":"entry_order_effective_stop","status":"derived","initial_risk_quote_amount":entry_risk_quote_amount,"effective_stop_loss_percent":entry_stop_risk_percent,"pnl_source":"position_management_realized_pnl"})} else {serde_json::Value::Null},"entryRiskQuoteAmount":entry_risk_quote_amount,"entryRiskSource":entry_stop_risk_percent.map(|_| "entry_order_effective_stop"),"entryFees":entry_fees,"totalFees":total_fees,"estimatedExitFeeRate":0,"estimatedExitSlippageBps":0,"pnlQuoteCurrency":quote_currency,"strategy":strategy,"direction":if entry_side == "buy" {"LONG"} else {"SHORT"},"strength":null,"scout":entry_order.is_some_and(|order| order.purpose == "scout"),"source":outcome_source,"provenance":provenance.clone(),"manuallyClosed":manually_closed,"components":{}}));
        represented_parent_orders.extend(parent_orders.iter().map(|parent| (*parent).to_owned()));
        for trade in trades {
            let trade_source = trade["source"].as_str().unwrap_or("auto");
            let fee = (trade["fee_known"].as_bool() == Some(true)
                && trade["fee_currency"].as_str() == Some(quote_currency))
            .then(|| {
                trade["fee"]
                    .as_f64()
                    .filter(|fee| fee.is_finite())
                    .map(f64::abs)
            })
            .flatten();
            rows.push(serde_json::json!({"rowId":format!("ledger-trade:{}",trade["id"].as_str().unwrap_or_default()),"status":"Closed","decisionId":decision_id,"strategyInstanceId":decision_id,"symbol":symbol,"side":trade["side"],"openedAt":trade["timestamp"],"closedAt":trade["timestamp"],"quantity":trade["quantity"],"signedQuantity":if trade["side"].as_str()==Some("buy"){trade["quantity"].as_f64().unwrap_or_default()}else{-trade["quantity"].as_f64().unwrap_or_default()},"entryPrice":trade["execution_price"],"pnl":0,"entryFees":trade["fee"],"totalFees":fee,"estimatedExitFeeRate":trade["fee_rate"],"estimatedExitSlippageBps":0,"pnlQuoteCurrency":quote_currency,"strategy":strategy,"direction":trade["side"],"strength":null,"scout":entry_order.is_some_and(|order| order.purpose == "scout"),"source":outcome_source,"provenance":provenance.clone(),"components":{},"ledgerTrade":trade,"ledgerSource":trade_source}));
        }
    }
    // A closed cycle can outlive its AutoTrader order/lifecycle records while
    // Position Management still retains the fills and durable realized P&L.
    // Preserve those realizations as explicit order-level, unattributed rows;
    // never infer strategy, entry price, direction, or complete fee coverage.
    if let Some(realized) = realized_by_parent {
        let mut orphaned_realized_fills = BTreeMap::<String, Vec<&serde_json::Value>>::new();
        for trade in body["trades"].as_array().into_iter().flatten() {
            if trade["source"].as_str().unwrap_or("auto") != "auto" {
                continue;
            }
            let Some(parent) = trade["parent_order_id"].as_str() else {
                continue;
            };
            if realized.contains_key(parent) && !represented_parent_orders.contains(parent) {
                orphaned_realized_fills
                    .entry(parent.to_owned())
                    .or_default()
                    .push(trade);
            }
        }
        for (parent_order_id, mut fills) in orphaned_realized_fills {
            let Some(pnl) = realized
                .get(&parent_order_id)
                .copied()
                .filter(|value| value.is_finite())
            else {
                continue;
            };
            fills.sort_by_key(|trade| trade["timestamp"].as_u64().unwrap_or_default());
            let Some(first) = fills.first() else {
                continue;
            };
            let Some(last) = fills.last() else {
                continue;
            };
            let Some(symbol) = first["symbol"].as_str() else {
                continue;
            };
            let quantity = fills
                .iter()
                .map(|trade| trade["quantity"].as_f64().unwrap_or_default())
                .sum::<f64>();
            let exit_notional = fills
                .iter()
                .map(|trade| {
                    trade["quantity"].as_f64().unwrap_or_default()
                        * trade["execution_price"].as_f64().unwrap_or_default()
                })
                .sum::<f64>();
            let exit_reference_price = (quantity > 0.0)
                .then_some(exit_notional / quantity)
                .filter(|price| price.is_finite() && *price > 0.0);
            let close_side = first["side"].as_str().unwrap_or("unattributed");
            let post_exit_direction = match close_side {
                "sell" => Some(1.0),
                "buy" => Some(-1.0),
                _ => None,
            };
            let closed_at = last["timestamp"].clone();
            let decision_id = format!("unattributed-auto-parent:{parent_order_id}");
            let fee_total = fills.iter().try_fold(0.0, |sum, trade| {
                (trade["fee_known"].as_bool() == Some(true)
                    && trade["fee_currency"].as_str()
                        == symbol.split_once('-').map(|(_, quote)| quote)
                    && trade["fee"].as_f64().is_some_and(f64::is_finite))
                .then(|| sum + trade["fee"].as_f64().unwrap_or_default().abs())
            });
            rows.push(serde_json::json!({
                "rowId":format!("ledger-summary:unattributed-auto-parent:{parent_order_id}"),
                "status":"Closed",
                "decisionId":decision_id,
                "strategyInstanceId":decision_id,
                "symbol":symbol,
                "side":"unattributed",
                "openedAt":closed_at,
                "closedAt":closed_at,
                "quantity":quantity,
                "signedQuantity":0,
                "entryPrice":null,
                "postExitReferencePrice":exit_reference_price,
                "postExitDirection":post_exit_direction,
                "postExitReferenceBasis":"exit_fill_price",
                "pnl":pnl,
                "entryFees":null,
                "totalFees":fee_total,
                "estimatedExitFeeRate":null,
                "estimatedExitSlippageBps":null,
                "pnlQuoteCurrency":symbol.split_once('-').map(|(_,q)|q).unwrap_or("USD"),
                "strategy":"unattributed-auto",
                "direction":"UNATTRIBUTED",
                "strength":null,
                "scout":false,
                "source":"unknown",
                "provenance":{"parentOrderId":parent_order_id,"attributionStatus":"order_history_unavailable"},
                "manuallyClosed":false,
                "components":{},
                "unattributedCloseSide":close_side
            }));
        }
    }
    rows.extend(
        carry_positions
            .iter()
            .filter(|position| position.status.starts_with("closed"))
            .filter_map(|position| {
                let pnl = position.net_pnl_usdt.filter(|value| value.is_finite())?;
                let closed_at = position.closed_at_ms?;
                Some(serde_json::json!({
                    "rowId": format!(
                        "ledger-summary:dated-futures-carry:dated-carry:{}:{}",
                        position.future_symbol,
                        position.spot_symbol.replace("USDT", "-USDT"),
                    ),
                    "status": "Closed",
                    "decisionId": format!("dated-carry:{}", position.future_symbol),
                    "strategyInstanceId": format!("dated-carry:{}", position.future_symbol),
                    "symbol": position.spot_symbol.replace("USDT", "-USDT"),
                    "side": "paired",
                    "openedAt": position.entry_ms,
                    "closedAt": closed_at,
                    "quantity": position.quantity,
                    "signedQuantity": position.quantity,
                    "entryPrice": position.spot_entry_price,
                    "pnl": pnl,
                    "netPnlUsd": pnl,
                    "entryFees": position.entry_fees,
                    "estimatedExitFeeRate": 0,
                    "estimatedExitSlippageBps": 0,
                    "pnlQuoteCurrency": "USDT",
                    "strategy": "dated-futures-carry",
                    "direction": "Spot long / future short",
                    "strength": null,
                    "scout": false,
                    "source": "paper-carry",
                    "manuallyClosed": position.status == "closed_manual",
                    "carryDetails": position,
                    "components": {},
                }))
            }),
    );
    rows
}

fn attach_closed_excursion_summaries(
    rows: &mut [serde_json::Value],
    summaries: &BTreeMap<String, serde_json::Value>,
    pending_observations: &BTreeMap<String, u64>,
) {
    for row in rows.iter_mut().filter(|row| row["status"] == "Closed") {
        let trade_id = row["provenance"]["tradeId"].as_str().map(str::to_owned);
        let Some(trade_id) = trade_id.filter(|trade_id| !trade_id.trim().is_empty()) else {
            row["grossMfePercent"] = serde_json::Value::Null;
            row["grossMaePercent"] = serde_json::Value::Null;
            row["lifetimeExcursionEvidence"] = serde_json::json!({
                "complete":false,
                "missing_reasons":["canonical_trade_id_missing"]
            });
            row["extendedObservation"] = serde_json::json!({
                "status":"unavailable",
                "sampleCount":0,
                "complete":false,
                "missingReasons":["canonical_trade_id_missing"]
            });
            continue;
        };
        let Some(summary) = summaries.get(&trade_id) else {
            row["grossMfePercent"] = serde_json::Value::Null;
            row["grossMaePercent"] = serde_json::Value::Null;
            row["lifetimeExcursionEvidence"] = serde_json::json!({
                "complete":false,
                "missing_reasons":["lifetime_excursion_summary_not_persisted"]
            });
            row["extendedObservation"] = serde_json::json!({
                "status":"unavailable",
                "sampleCount":0,
                "complete":false,
                "missingReasons":["lifetime_excursion_summary_not_persisted"]
            });
            continue;
        };
        let evidence = &summary["lifetime_excursion_evidence"];
        row["grossMfePercent"] = evidence["gross_mfe_percent"].clone();
        row["grossMaePercent"] = evidence["gross_mae_percent"].clone();
        row["lifetimeExcursionEvidence"] = evidence.clone();
        let stored_status = summary["extended_observation"]["status"]
            .as_str()
            .unwrap_or("unavailable");
        let pending_count = pending_observations.get(&trade_id).copied();
        let (status, missing_reason) = match (stored_status, pending_count) {
            ("complete", _) => ("complete", None),
            (_, Some(count)) if count > 0 => ("collecting", Some("post_exit_observation_pending")),
            (_, Some(_)) => ("pending", Some("post_exit_observation_pending")),
            ("interrupted", _) => ("interrupted", Some("post_exit_observation_interrupted")),
            ("collecting", _) => ("interrupted", Some("post_exit_observation_not_rescheduled")),
            _ => ("unavailable", Some("post_exit_observation_unavailable")),
        };
        let mut missing_reasons = summary["extended_observation"]["missing_reasons"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if let Some(reason) = missing_reason {
            if !missing_reasons.iter().any(|item| item == reason) {
                missing_reasons.push(serde_json::json!(reason));
            }
        }
        row["extendedObservation"] = serde_json::json!({
            "status":status,
            "sampleCount":summary["extended_observation"]["sample_count"],
            "complete":status == "complete",
            "missingReasons":missing_reasons
        });
    }
}

fn attach_live_extended_observations(
    rows: &mut [serde_json::Value],
    observations: &BTreeMap<String, serde_json::Value>,
) {
    for row in rows.iter_mut().filter(|row| row["status"] == "Closed") {
        row["learningIngestion"] = serde_json::json!({
            "status":"unavailable",
            "missingReason":"no_post_exit_observation_record"
        });
        let Some(trade_id) = row["provenance"]["tradeId"].as_str() else {
            continue;
        };
        let Some(observation) = observations.get(trade_id) else {
            continue;
        };
        let candle_evidence = &observation["candle_history_evidence"];
        let mut used_historical_candle_fallback = false;
        let existing_lifetime_complete =
            row["lifetimeExcursionEvidence"]["complete"].as_bool() == Some(true);
        for (row_field, evidence_field) in [
            ("grossMfePercent", "pre_exit_gross_mfe_percent"),
            ("grossMaePercent", "pre_exit_gross_mae_percent"),
        ] {
            if !existing_lifetime_complete
                && candle_evidence[evidence_field]
                    .as_f64()
                    .is_some_and(f64::is_finite)
            {
                row[row_field] = candle_evidence[evidence_field].clone();
                used_historical_candle_fallback = true;
            }
        }
        if used_historical_candle_fallback {
            let lifetime = row
                .get("lifetimeExcursionEvidence")
                .and_then(serde_json::Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut lifetime = serde_json::Value::Object(lifetime);
            lifetime["gross_mfe_percent"] = row["grossMfePercent"].clone();
            lifetime["gross_mae_percent"] = row["grossMaePercent"].clone();
            lifetime["source"] = serde_json::json!("okx_historical_candles");
            lifetime["measurement"] = serde_json::json!("pre_exit_gross_ohlc_from_entry");
            lifetime["candle_count"] = candle_evidence["pre_exit_candle_count"].clone();
            lifetime["complete"] = serde_json::json!(
                candle_evidence["pre_exit_coverage_complete"]
                    .as_bool()
                    .unwrap_or(false)
            );
            lifetime["gross_mfe_at_ms"] = candle_evidence["pre_exit_gross_mfe_at_ms"].clone();
            lifetime["gross_mae_at_ms"] = candle_evidence["pre_exit_gross_mae_at_ms"].clone();
            lifetime["missing_reasons"] = if lifetime["complete"].as_bool() == Some(true) {
                serde_json::json!([])
            } else {
                serde_json::json!(["pre_exit_candle_coverage_incomplete"])
            };
            row["lifetimeExcursionEvidence"] = lifetime;
        }
        if row["realizedRMultiple"].as_f64().is_none() {
            row["realizedRMultiple"] =
                observation["realized_r_evidence"]["net_realized_r_multiple"]
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .map_or(serde_json::Value::Null, serde_json::Value::from);
        }
        let exit_timestamp_ms = observation["exit_timestamp_ms"].as_u64();
        let status = observation["collection_status"]
            .as_str()
            .unwrap_or_else(|| {
                if observation["observation_coverage"]["complete"].as_bool() == Some(true) {
                    "complete"
                } else if observation["observed_at_ms"].as_u64().is_some() {
                    "interrupted"
                } else {
                    "collecting"
                }
            });
        row["extendedMfePercent"] = candle_evidence["post_exit_gross_mfe_percent"].clone();
        row["extendedMaePercent"] = candle_evidence["post_exit_gross_mae_percent"].clone();
        row["extendedGrossMfePercent"] = candle_evidence["post_exit_gross_mfe_percent"].clone();
        row["extendedGrossMaePercent"] = candle_evidence["post_exit_gross_mae_percent"].clone();
        row["extendedExcursionEvidence"] = candle_evidence.clone();
        row["exitTimestampMs"] = serde_json::json!(exit_timestamp_ms);
        row["extendedObservedAtMs"] = observation["observed_at_ms"].clone();
        row["extendedObservation"] = serde_json::json!({
            "status":status,
            "sampleCount":candle_evidence["post_exit_candle_count"],
            "elapsedMs":observation["elapsed_observation_ms"],
            "targetHorizonMs":observation["target_horizon_ms"].as_u64()
                .or_else(|| observation["horizon_ms"].as_u64()),
            "progressPercent":observation["collection_progress_percent"],
            "complete":status == "complete",
            "missingReasons":observation["observation_coverage"]["missing_reasons"]
                .as_array().cloned().unwrap_or_default(),
            "source":candle_evidence["source"],
            "coverageComplete":candle_evidence["coverage_complete"],
            "measurement":"post_exit_gross_candle_ohlc"
        });
        let delivery_status = observation["delivery_status"].as_str().unwrap_or_else(|| {
            if status == "complete" {
                "pending"
            } else {
                "not_ready"
            }
        });
        row["learningIngestion"] = serde_json::json!({
            "status":delivery_status,
            "eventId":observation["event_id"],
            "missingReason":if delivery_status == "unavailable" {
                observation["learning_delivery_missing_reason"].clone()
            } else {
                serde_json::Value::Null
            }
        });
    }
}

fn attach_closed_position_candle_evidence(
    rows: &mut [serde_json::Value],
    records: &[serde_json::Value],
) {
    let by_row_id = records
        .iter()
        .filter_map(|record| Some((record["row_id"].as_str()?.to_owned(), record)))
        .collect::<BTreeMap<_, _>>();
    for row in rows.iter_mut().filter(|row| row["status"] == "Closed") {
        let Some(row_id) = row["rowId"].as_str() else {
            continue;
        };
        let Some(record) = by_row_id.get(row_id) else {
            continue;
        };
        if row["realizedRMultiple"].as_f64().is_none()
            && record["realized_r_multiple"]
                .as_f64()
                .is_some_and(f64::is_finite)
        {
            row["realizedRMultiple"] = record["realized_r_multiple"].clone();
            row["realizedREvidence"] = record["realized_r_evidence"].clone();
            row["entryRiskQuoteAmount"] = record["entry_risk_quote_amount"].clone();
            row["entryRiskSource"] = record["entry_risk_source"].clone();
        }
        let evidence = &record["candle_history_evidence"];
        if !evidence.is_object() {
            continue;
        }
        for (row_field, evidence_field) in [
            ("extendedMfePercent", "post_exit_gross_mfe_percent"),
            ("extendedMaePercent", "post_exit_gross_mae_percent"),
            ("extendedGrossMfePercent", "post_exit_gross_mfe_percent"),
            ("extendedGrossMaePercent", "post_exit_gross_mae_percent"),
        ] {
            if row[row_field].as_f64().is_none()
                && evidence[evidence_field]
                    .as_f64()
                    .is_some_and(f64::is_finite)
            {
                row[row_field] = evidence[evidence_field].clone();
            }
        }
        if row["lifetimeExcursionEvidence"]["complete"].as_bool() != Some(true)
            && evidence["pre_exit_gross_mfe_percent"]
                .as_f64()
                .is_some_and(f64::is_finite)
            && evidence["pre_exit_gross_mae_percent"]
                .as_f64()
                .is_some_and(f64::is_finite)
        {
            row["grossMfePercent"] = evidence["pre_exit_gross_mfe_percent"].clone();
            row["grossMaePercent"] = evidence["pre_exit_gross_mae_percent"].clone();
            row["lifetimeExcursionEvidence"] = serde_json::json!({
                "complete": evidence["pre_exit_coverage_complete"],
                "gross_mfe_percent": evidence["pre_exit_gross_mfe_percent"],
                "gross_mae_percent": evidence["pre_exit_gross_mae_percent"],
                "gross_mfe_at_ms": evidence["pre_exit_gross_mfe_at_ms"],
                "gross_mae_at_ms": evidence["pre_exit_gross_mae_at_ms"],
                "source": evidence["source"],
                "measurement": "pre_exit_gross_ohlc_from_entry",
                "candle_count": evidence["pre_exit_candle_count"],
                "partial_boundary_candles_excluded": true,
                "missing_reasons": if evidence["pre_exit_coverage_complete"].as_bool() == Some(true) {
                    serde_json::json!([])
                } else {
                    serde_json::json!(["pre_exit_candle_coverage_incomplete"])
                }
            });
        }
        row["extendedExcursionEvidence"] = evidence.clone();
        row["extendedObservedAtMs"] = record["last_attempt_at_ms"].clone();
        let complete = evidence["complete"].as_bool() == Some(true);
        row["extendedObservation"] = serde_json::json!({
            "status": if complete {"complete"} else {"collecting"},
            "sampleCount": evidence["post_exit_candle_count"],
            "complete": complete,
            "targetHorizonMs": evidence["target_end_ms"].as_u64()
                .zip(evidence["exit_timestamp_ms"].as_u64())
                .map(|(end, exit)| end.saturating_sub(exit)),
            "source": evidence["source"],
            "coverageComplete": evidence["coverage_complete"],
            "measurement": evidence["measurement"],
            "referenceBasis": evidence["reference_basis"],
            "missingReasons": if evidence["post_exit_candle_count"].as_u64().unwrap_or_default() == 0 {
                serde_json::json!(["no_complete_post_exit_candles_yet"])
            } else if complete {
                serde_json::json!([])
            } else {
                serde_json::json!(["post_exit_horizon_or_candle_coverage_incomplete"])
            }
        });
    }
}

/// Reconciles excursion and Learning coverage over position summaries only.
/// Fill-detail rows are intentionally excluded: they are components of a
/// position, not additional closed positions.
fn closed_population_excursion_coverage(
    rows: &[serde_json::Value],
    as_of_ms: u64,
) -> serde_json::Value {
    let mut population = BTreeMap::<String, &serde_json::Value>::new();
    for row in rows.iter().filter(|row| {
        row["status"] == "Closed"
            && row["closedAt"]
                .as_u64()
                .is_none_or(|closed_at_ms| closed_at_ms <= as_of_ms)
            && row["rowId"]
                .as_str()
                .is_some_and(|row_id| row_id.starts_with("ledger-summary:"))
    }) {
        let identity = row["provenance"]["tradeId"]
            .as_str()
            .filter(|trade_id| !trade_id.trim().is_empty())
            .map(|trade_id| format!("trade:{trade_id}"))
            .or_else(|| {
                row["rowId"]
                    .as_str()
                    .filter(|row_id| !row_id.trim().is_empty())
                    .map(|row_id| format!("row:{row_id}"))
            });
        if let Some(identity) = identity {
            population.entry(identity).or_insert(row);
        }
    }

    let mut eligible = 0_u64;
    let mut ineligible = 0_u64;
    let mut missing_closed_timestamp = 0_u64;
    let mut lifetime_complete = 0_u64;
    let mut extended_complete = 0_u64;
    let mut learning = BTreeMap::<String, u64>::from([
        ("pending".to_owned(), 0),
        ("acknowledged".to_owned(), 0),
        ("rejected".to_owned(), 0),
        ("unavailable".to_owned(), 0),
    ]);
    let mut missing_reasons = BTreeMap::<String, u64>::new();
    let mut overflow_missing_reason_count = 0_u64;
    let mut source_coverage = BTreeMap::<String, u64>::new();

    for row in population.values() {
        if row["closedAt"].as_u64().is_none() {
            missing_closed_timestamp += 1;
        }
        let trade_id_present = row["provenance"]["tradeId"]
            .as_str()
            .is_some_and(|trade_id| !trade_id.trim().is_empty());
        let lifetime = &row["lifetimeExcursionEvidence"];
        let lifetime_valid = lifetime["complete"].as_bool() == Some(true)
            && lifetime["gross_mfe_percent"]
                .as_f64()
                .is_some_and(f64::is_finite)
            && lifetime["gross_mae_percent"]
                .as_f64()
                .is_some_and(f64::is_finite)
            && lifetime["gross_mfe_at_ms"].as_u64().is_some()
            && lifetime["gross_mae_at_ms"].as_u64().is_some();
        if lifetime_valid {
            eligible += 1;
            lifetime_complete += 1;
        } else {
            ineligible += 1;
        }

        let extended = &row["extendedObservation"];
        if extended["complete"].as_bool() == Some(true) {
            extended_complete += 1;
        }
        let learning_status = row["learningIngestion"]["status"]
            .as_str()
            .unwrap_or("unavailable");
        let bucket = match learning_status {
            "acknowledged" | "acked" | "delivered" => "acknowledged",
            "rejected" | "permanent_rejection" => "rejected",
            "pending" | "queued" | "retrying" => "pending",
            _ => "unavailable",
        };
        *learning.entry(bucket.to_owned()).or_default() += 1;

        let mut reasons = BTreeSet::new();
        if !trade_id_present {
            reasons.insert("canonical_trade_id_missing".to_owned());
        }
        if row["closedAt"].as_u64().is_none() {
            reasons.insert("closed_timestamp_missing".to_owned());
        }
        if !lifetime_valid {
            if let Some(items) = lifetime["missing_reasons"].as_array() {
                reasons.extend(
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned)),
                );
            }
            if reasons.is_empty() {
                reasons.insert("lifetime_excursion_incomplete_or_invalid".to_owned());
            }
        }
        if extended["complete"].as_bool() != Some(true) {
            if let Some(items) = extended["missingReasons"].as_array() {
                reasons.extend(
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned)),
                );
            }
        }
        if bucket == "unavailable" {
            let reason = row["learningIngestion"]["missingReason"]
                .as_str()
                .filter(|reason| !reason.trim().is_empty())
                .unwrap_or("learning_ingestion_status_unavailable");
            reasons.insert(reason.to_owned());
        }
        for reason in reasons {
            let reason = if reason.len() > 96 {
                format!("{}…", reason.chars().take(96).collect::<String>())
            } else {
                reason
            };
            if missing_reasons.contains_key(&reason) || missing_reasons.len() < 64 {
                *missing_reasons.entry(reason).or_default() += 1;
            } else {
                overflow_missing_reason_count += 1;
            }
        }

        let source = if !trade_id_present {
            "legacy_without_canonical_trade_id"
        } else if lifetime_valid {
            "persisted_complete_lifetime_excursion"
        } else {
            "canonical_trade_without_complete_excursion"
        };
        *source_coverage.entry(source.to_owned()).or_default() += 1;
    }

    let total = population.len() as u64;
    serde_json::json!({
        "schemaVersion":1,
        "asOfMs":as_of_ms,
        "freshness":{"state":"fresh","generatedAtMs":as_of_ms,"ageMs":0},
        "cutoff":{
            "population":"closed ledger summary rows in this activity snapshot",
            "closedAtBeforeOrAtMs":as_of_ms,
            "futureClosedAtRows":"excluded",
            "missingClosedAtRows":"included_and_counted_as_missing",
            "denominator":"unique canonical trade IDs, with row ID fallback for legacy positions"
        },
        "population":{
            "totalClosed":total,
            "eligible":eligible,
            "ineligible":ineligible,
            "closedTimestampMissing":missing_closed_timestamp,
            "eligibilityBasis":"complete finite gross MFE/MAE with authoritative extrema timestamps",
            "reconciles":eligible + ineligible == total
        },
        "excursion":{
            "lifetimeComplete":lifetime_complete,
            "extendedComplete":extended_complete,
            "missingReasonCounts":missing_reasons,
            "overflowMissingReasonCount":overflow_missing_reason_count
        },
        "learningIngestion":learning,
        "sourceCoverage":source_coverage
    })
}

#[cfg(test)]
mod closed_ledger_rows_tests {
    use super::*;

    #[test]
    fn closed_population_excursion_coverage_reconciles_unique_positions_and_learning_states() {
        let rows = vec![
            serde_json::json!({
                "rowId":"ledger-summary:position-a",
                "status":"Closed",
                "provenance":{"tradeId":"trade-a"},
                "lifetimeExcursionEvidence":{
                    "complete":true,"gross_mfe_percent":0.8,"gross_mae_percent":-0.3,
                    "gross_mfe_at_ms":110,"gross_mae_at_ms":120
                },
                "extendedObservation":{"complete":true,"missingReasons":[]},
                "learningIngestion":{"status":"acknowledged"}
            }),
            // Fill rows must never inflate the denominator.
            serde_json::json!({
                "rowId":"ledger-trade:fill-a",
                "status":"Closed",
                "provenance":{"tradeId":"trade-a"}
            }),
            // Duplicate summaries for one canonical trade count once.
            serde_json::json!({
                "rowId":"ledger-summary:duplicate-a",
                "status":"Closed",
                "provenance":{"tradeId":"trade-a"}
            }),
            serde_json::json!({
                "rowId":"ledger-summary:position-b",
                "status":"Closed",
                "provenance":{"tradeId":"trade-b"},
                "lifetimeExcursionEvidence":{
                    "complete":false,"missing_reasons":["authoritative_path_missing"]
                },
                "extendedObservation":{"complete":false,"missingReasons":["post_exit_not_recorded"]},
                "learningIngestion":{"status":"pending"}
            }),
            serde_json::json!({
                "rowId":"ledger-summary:legacy",
                "status":"Closed",
                "provenance":{"tradeId":null},
                "lifetimeExcursionEvidence":{
                    "complete":false,"missing_reasons":["canonical_trade_id_missing"]
                },
                "extendedObservation":{"complete":false,"missingReasons":[]},
                "learningIngestion":{"status":"unavailable","missingReason":"no_learning_record"}
            }),
        ];

        let summary = closed_population_excursion_coverage(&rows, 2_000);
        assert_eq!(summary["asOfMs"], 2_000);
        assert_eq!(summary["freshness"]["state"], "fresh");
        assert_eq!(summary["population"]["totalClosed"], 3);
        assert_eq!(summary["population"]["eligible"], 1);
        assert_eq!(summary["population"]["ineligible"], 2);
        assert_eq!(summary["population"]["reconciles"], true);
        assert_eq!(summary["excursion"]["lifetimeComplete"], 1);
        assert_eq!(summary["excursion"]["extendedComplete"], 1);
        assert_eq!(summary["learningIngestion"]["acknowledged"], 1);
        assert_eq!(summary["learningIngestion"]["pending"], 1);
        assert_eq!(summary["learningIngestion"]["unavailable"], 1);
        assert_eq!(summary["learningIngestion"]["rejected"], 0);
        assert_eq!(
            summary["excursion"]["missingReasonCounts"]["authoritative_path_missing"],
            1
        );
        assert_eq!(
            summary["excursion"]["missingReasonCounts"]["no_learning_record"],
            1
        );
    }

    #[test]
    fn live_extended_excursion_updates_preserve_metrics_without_returning_historical_paths() {
        let mut rows = vec![serde_json::json!({
            "status":"Closed",
            "grossMfePercent":0.65,
            "grossMaePercent":-0.12,
                "lifetimeExcursionEvidence":{"complete":true,"gross_mfe_at_ms":1201,"gross_mae_at_ms":1203},
            "provenance":{"tradeId":"trade-live"}
        })];
        let observations = BTreeMap::from([(
            "trade-live".to_owned(),
            serde_json::json!({
                "collection_status":"collecting",
                "delivery_status":"acknowledged",
                "event_id":"exit-timing:trade-live",
                "elapsed_observation_ms":12_000,
                "target_horizon_ms":60_000,
                "collection_progress_percent":20.0,
                "exit_timestamp_ms":1500,
                "candle_history_evidence":{
                    "pre_exit_gross_mfe_percent":0.7,
                    "pre_exit_gross_mae_percent":-0.25,
                    "pre_exit_candle_count":4,
                    "pre_exit_coverage_complete":true,
                    "post_exit_gross_mfe_percent":0.84,
                    "post_exit_gross_mae_percent":-0.31,
                    "post_exit_candle_count":9,
                    "source":"okx_historical_candles",
                    "coverage_complete":true
                },
                "exit_price":100.2,
                "side":"sell",
                "direction":1.0,
                "entry_context":{"average_price":100.0,"timestamp_ms":1000},
                "extended_excursion":{
                    "gross_mfe_percent":1.1,"gross_mae_percent":-0.2,
                    "gross_mfe_at_ms":2100,"gross_mae_at_ms":2200,
                    "net_mfe_percent":0.92,"net_mae_percent":-0.18,
                    "net_mfe_at_ms":1800,"net_mae_at_ms":1900,
                    "potential_missed_profit_percent":0.71,"avoided_loss_percent":0.12,
                    "net_status":"source_costed","sample_count":12
                },
                "realized_r_evidence":{"net_realized_r_multiple":0.6},
                "pre_exit_price_path":(0..300).map(|index| serde_json::json!({
                    "timestamp":1000 + index,
                    "bid":100.0 + index as f64 / 100.0,
                    "ask":100.01 + index as f64 / 100.0
                })).collect::<Vec<_>>(),
                "price_path":[
                    {"timestamp":1201,"bid":999.0,"ask":999.01},
                    {"timestamp":1800,"bid":100.92,"ask":100.93}
                ],
                "observation_coverage":{"missing_reasons":[]}
            }),
        )]);
        attach_live_extended_observations(&mut rows, &observations);
        assert_eq!(rows[0]["grossMfePercent"], 0.65);
        assert_eq!(rows[0]["grossMaePercent"], -0.12);
        assert_eq!(
            rows[0]["lifetimeExcursionEvidence"]["gross_mfe_at_ms"],
            1201
        );
        assert_eq!(
            rows[0]["lifetimeExcursionEvidence"]["gross_mae_at_ms"],
            1203
        );
        assert!(rows[0].get("continuousPricePath").is_none());
        assert!(rows[0].get("price_path").is_none());
        assert!(rows[0].get("pre_exit_price_path").is_none());
        assert_eq!(rows[0]["extendedMfePercent"], 0.84);
        assert_eq!(rows[0]["extendedGrossMfePercent"], 0.84);
        assert_eq!(rows[0]["extendedMaePercent"], -0.31);
        assert_eq!(rows[0]["extendedObservation"]["status"], "collecting");
        assert_eq!(rows[0]["extendedObservation"]["progressPercent"], 20.0);
        assert_eq!(rows[0]["learningIngestion"]["status"], "acknowledged");
        assert_eq!(rows[0]["realizedRMultiple"], 0.6);
    }

    #[test]
    fn historical_candles_fill_missing_lifetime_metrics_without_replacing_live_values() {
        let mut rows = vec![serde_json::json!({
            "status":"Closed",
            "provenance":{"tradeId":"trade-candles"}
        })];
        let observations = BTreeMap::from([(
            "trade-candles".to_owned(),
            serde_json::json!({
                "exit_timestamp_ms":1_500,
                "realized_r_evidence":{"net_realized_r_multiple":-0.25},
                "candle_history_evidence":{
                    "source":"okx_historical_candles",
                    "pre_exit_gross_mfe_percent":0.9,
                    "pre_exit_gross_mae_percent":-0.4,
                    "pre_exit_gross_mfe_at_ms":1_200,
                    "pre_exit_gross_mae_at_ms":1_300,
                    "pre_exit_candle_count":5,
                    "pre_exit_coverage_complete":true,
                    "post_exit_gross_mfe_percent":1.1,
                    "post_exit_gross_mae_percent":-0.7,
                    "post_exit_candle_count":3
                }
            }),
        )]);

        attach_live_extended_observations(&mut rows, &observations);

        assert_eq!(rows[0]["grossMfePercent"], 0.9);
        assert_eq!(rows[0]["grossMaePercent"], -0.4);
        assert_eq!(
            rows[0]["lifetimeExcursionEvidence"]["source"],
            "okx_historical_candles"
        );
        assert_eq!(rows[0]["lifetimeExcursionEvidence"]["complete"], true);
        assert_eq!(
            rows[0]["lifetimeExcursionEvidence"]["gross_mfe_at_ms"],
            1_200
        );
        assert_eq!(
            rows[0]["lifetimeExcursionEvidence"]["gross_mae_at_ms"],
            1_300
        );
        assert_eq!(rows[0]["extendedMfePercent"], 1.1);
        assert_eq!(rows[0]["extendedMaePercent"], -0.7);
        assert_eq!(rows[0]["realizedRMultiple"], -0.25);
    }

    #[test]
    fn entry_order_stop_risk_produces_r_only_with_authoritative_realized_pnl() {
        let mut entry = lineage_order(false, true);
        entry
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .submission_recovery_context = Some(serde_json::json!({
            "effective_stop_loss_percent":0.5
        }));
        let mut close = external_close_order();
        close.decision_id = Some("decision-1".into());
        let trades = closed_trades();
        let realized = BTreeMap::from([("exit-order".to_owned(), 0.1)]);
        let rows = build_closed_ledger_rows(
            &[entry.clone(), close.clone()],
            &BTreeMap::new(),
            &[],
            &[],
            &trades,
            Some(&realized),
        );
        let summary = rows
            .iter()
            .find(|row| {
                row["rowId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("ledger-summary:"))
            })
            .unwrap();
        assert_eq!(summary["entryRiskQuoteAmount"], 0.05);
        assert_eq!(summary["realizedRMultiple"], 2.0);
        assert_eq!(
            summary["realizedREvidence"]["source"],
            "entry_order_effective_stop"
        );

        let without_authoritative_pnl =
            build_closed_ledger_rows(&[entry, close], &BTreeMap::new(), &[], &[], &trades, None);
        let summary = without_authoritative_pnl
            .iter()
            .find(|row| {
                row["rowId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("ledger-summary:"))
            })
            .unwrap();
        assert!(summary["realizedRMultiple"].is_null());
    }

    #[test]
    fn closed_row_without_learning_record_has_explicit_ingestion_gap() {
        let mut rows = vec![serde_json::json!({
            "status":"Closed",
            "provenance":{"tradeId":"historical-no-learning-record"}
        })];
        attach_live_extended_observations(&mut rows, &BTreeMap::new());
        assert_eq!(rows[0]["learningIngestion"]["status"], "unavailable");
        assert_eq!(
            rows[0]["learningIngestion"]["missingReason"],
            "no_post_exit_observation_record"
        );
    }

    #[test]
    fn open_strategy_position_exposes_only_its_persisted_lifecycle_identity() {
        let decision_id = "decision-open";
        let mut settings = Settings::default();
        settings.strategy_positions.insert(
            "DOGE-USDT".into(),
            BTreeMap::from([(
                "live-vwap-dislocation".to_owned(),
                serde_json::from_value(serde_json::json!({
                    "quantity": -2.0,
                    "entry_decision_id": decision_id,
                    "entry_timestamp_ms": 100,
                    "average_entry_price": 0.05,
                    "entry_fees": 0.001,
                    "realized_pnl": 0.0,
                    "entry_order_type": "PostOnlyLimit",
                    "entry_order_types": ["PostOnlyLimit"],
                    "stop_loss_percent": 0.5,
                    "take_profit_percent": 0.75
                }))
                .unwrap(),
            )]),
        );
        settings.canonical_lifecycle_links.insert(
            decision_id.to_owned(),
            serde_json::from_value(serde_json::json!({
                "schema_version": 1,
                "opportunity_id": "opportunity-1",
                "episode_id": "episode-1",
                "trade_id": "trade-1",
                "profile_id": "profile-1",
                "profile_hash": "sha256:v1:profile",
                "profile_version": 2,
                "execution_mode": "paper",
                "entry_policy": "exploratory",
                "source": "auto_trader_entry_reservation",
                "structure_attribution": {
                    "schema_version":"structure_attribution:v1",
                    "catalogue_id":"REV-SFP",
                    "detector_id":"REV-SFP:v1",
                    "detector_version":"REV-SFP:v1",
                    "variant_id":"test-only",
                    "opportunity_cluster_id":"test-only-opportunity-1",
                    "arm_role":"context",
                    "parameters_sha256":"sha256:0000000000000000000000000000000000000000000000000000000000000000",
                    "parameters":{"lookback_bars":20.0},
                    "context":{"timeframe":"1m","direction":"bullish","market_regime":"range","horizon_seconds":60}
                },
                "structure_policy_reference": {
                    "policy_id":"test-only-policy", "policy_version":1,
                    "policy_hash":"test-only", "profile_id":"profile-1", "profile_version":2
                }
            }))
            .unwrap(),
        );

        let snapshot = snapshot_activity_positions(&settings, 0);
        let row = serde_json::to_value(&snapshot.strategy_positions[0]).unwrap();
        assert_eq!(row["decision_id"], decision_id);
        assert_eq!(row["lifecycle"]["trade_id"], "trade-1");
        assert_eq!(row["exit_profile_id"], "profile-1");
        assert_eq!(row["exit_profile_version"], 2);
        assert_eq!(row["lifecycle"]["opportunity_id"], "opportunity-1");
        assert_eq!(row["lifecycle"]["episode_id"], "episode-1");
        assert_eq!(
            row["lifecycle"]["structure_attribution"]["catalogue_id"],
            "REV-SFP"
        );
        assert_eq!(
            row["lifecycle"]["structure_policy_reference"]["policy_id"],
            "test-only-policy"
        );
        assert!(row.get("price_path_evidence").is_none());
        assert_eq!(row["stop_loss_source"], "unknown");
        assert_eq!(row["selected_stop_loss_percent"], serde_json::Value::Null);
        assert_eq!(row["take_profit_active"], false);
        assert_eq!(row["effective_take_profit_percent"], serde_json::Value::Null);
        assert_eq!(row["exit_control_mode"], "protective_stop_only");

        settings.canonical_lifecycle_links.clear();
        let legacy = snapshot_activity_positions(&settings, 0);
        assert!(legacy.strategy_positions[0].lifecycle.is_none());
    }

    #[test]
    fn activity_provenance_exposes_fee_aware_profit_protection_activation_price() {
        let mut position: TraderPosition = serde_json::from_value(serde_json::json!({
            "quantity": 1.0,
            "average_entry_price": 100.0,
            "entry_fees": 0.10,
            "realized_pnl": 0.0,
            "exploratory": true,
            "strategy_decision": {
                "strategy_parameters": {
                    "profit_protection_activation_percent": 0.15
                }
            },
            "exit_parameter_provenance": {
                "profit_protection": {
                    "source": "validated_exit_policy",
                    "activation_percent": 0.15
                }
            }
        }))
        .unwrap();
        position.exploratory = true;

        let expected = profit_protection_activation_price(&position).unwrap();
        let provenance = activity_exit_parameter_provenance(&position).unwrap();
        let protection = &provenance["profit_protection"];

        assert_eq!(protection["activation_price"].as_f64(), Some(expected));
        assert_eq!(
            protection["activation_price_basis"],
            "net_return_after_entry_and_profit_exit_fees"
        );
    }

    #[test]
    fn signal_managed_strategy_is_explicitly_inactive_for_fixed_protection() {
        let mut settings = Settings::default();
        settings.strategy_positions.insert(
            "BTC-USDT".into(),
            BTreeMap::from([(
                "risk-adjusted-monthly-momentum".to_owned(),
                TraderPosition {
                    quantity: 1.0,
                    average_entry_price: 100.0,
                    ..TraderPosition::default()
                },
            )]),
        );
        let snapshot = snapshot_activity_positions(&settings, 0);
        let row = serde_json::to_value(&snapshot.strategy_positions[0]).unwrap();
        assert_eq!(row["stop_loss_active"], false);
        assert_eq!(row["take_profit_active"], false);
        assert_eq!(row["stop_loss_percent"], serde_json::Value::Null);
        assert_eq!(row["take_profit_percent"], serde_json::Value::Null);
        assert_eq!(
            row["fallback_stop_loss_percent"],
            settings.stop_loss_percent
        );
        assert_eq!(
            row["fallback_take_profit_percent"],
            settings.take_profit_percent
        );
        assert_eq!(row["exit_control_mode"], "signal_managed");
    }

    #[test]
    fn exit_parameter_source_is_explicit_when_selected_equals_global_fallback() {
        let mut settings = Settings::default();
        let provenance = serde_json::json!({
            "schema_version":1,
            "profile_id":"profile-btc-momentum-v4",
            "profile_version":4,
            "exit_policy_as_of_ms":1_000,
            "risk_appetite_at_selection":50.0,
            "stop_loss":{
                "source":"validated_exit_policy",
                "selected_percent":0.5,
                "profile_percent":0.5,
                "effective_percent":0.5,
                "global_fallback_percent":0.5
            },
            "take_profit":{
                "source":"validated_exit_policy",
                "selected_percent":0.75,
                "profile_percent":0.75,
                "effective_percent":0.75,
                "global_fallback_percent":0.75
            }
        });
        settings.strategy_positions.insert(
            "BTC-USDT".into(),
            BTreeMap::from([(
                "live-momentum".to_owned(),
                TraderPosition {
                    quantity: 1.0,
                    average_entry_price: 100.0,
                    entry_decision_id: Some("decision-profile".into()),
                    trade_id: Some("trade-profile".into()),
                    lifecycle_identity: Some(CanonicalLifecycleIdentity {
                        schema_version: 1,
                        opportunity_id: "opportunity-profile".into(),
                        episode_id: "episode-profile".into(),
                        trade_id: "trade-profile".into(),
                        profile_id: Some("profile-btc-momentum-v4".into()),
                        profile_hash: None,
                        profile_version: Some(4),
                        execution_mode: "paper".into(),
                        entry_policy: "strict".into(),
                        structure_attribution: None,
                        structure_policy_reference: None,
                        source: "auto_trader_entry_reservation".into(),
                    }),
                    stop_loss_percent: Some(0.5),
                    take_profit_percent: Some(0.75),
                    exit_parameter_provenance: Some(provenance),
                    ..TraderPosition::default()
                },
            )]),
        );
        settings.canonical_lifecycle_links.insert(
            "decision-profile".into(),
            CanonicalLifecycleIdentity {
                schema_version: 1,
                opportunity_id: "opportunity-profile".into(),
                episode_id: "episode-profile".into(),
                trade_id: "trade-profile".into(),
                profile_id: Some("profile-btc-momentum-v4".into()),
                profile_hash: None,
                profile_version: Some(4),
                execution_mode: "paper".into(),
                entry_policy: "strict".into(),
                structure_attribution: None,
                structure_policy_reference: None,
                source: "auto_trader_entry_reservation".into(),
            },
        );
        settings.stop_loss_percent = 0.5;
        settings.take_profit_percent = 0.75;

        let snapshot = snapshot_activity_positions(&settings, 0);
        let row = serde_json::to_value(&snapshot.strategy_positions[0]).unwrap();
        assert_eq!(row["selected_stop_loss_percent"], 0.5);
        assert_eq!(row["selected_take_profit_percent"], 0.75);
        assert_eq!(row["stop_loss_source"], "validated_exit_policy");
        assert_eq!(row["take_profit_source"], "validated_exit_policy");
        assert_eq!(row["effective_stop_loss_percent"], 0.5);
        assert_eq!(row["effective_take_profit_percent"], 0.75);
        assert_eq!(row["fallback_stop_loss_percent"], 0.5);
        assert_eq!(row["fallback_take_profit_percent"], 0.75);
        assert_eq!(row["exit_profile_id"], "profile-btc-momentum-v4");
        assert_eq!(row["exit_profile_version"], 4);
        assert_eq!(row["exit_policy_as_of_ms"], 1_000);
        assert_eq!(row["initial_risk_evidence_status"], "unavailable");
    }

    fn lineage_order(exploratory: bool, with_worker_identity: bool) -> TraderOrder {
        serde_json::from_value(serde_json::json!({
            "timestamp": 100, "symbol": "LINK-USDT", "side": "buy",
            "order_type": "Limit", "purpose": "signal", "exploratory": exploratory,
            "strategy": "risk-adjusted-trend-portfolio", "decision_id": "decision-1",
            "quantity": 1.0, "filled_quantity": 1.0, "status": "filled", "realized_pnl": 0.0,
            "execution_order_id": "entry-order",
            "revalidation_snapshot": if with_worker_identity { serde_json::json!({
                "symbol":"LINK-USDT", "strategy":"risk-adjusted-trend-portfolio", "direction":"LONG",
                "signal_timestamp_ms":99, "profile_id":"profile-a", "profile_version":3,
                "parameter_hash":"hash-a", "event_identity_version":1,
                "event_id":"event-7", "episode_id":"episode-2"
            }) } else { serde_json::Value::Null }
        })).unwrap()
    }

    fn closed_trades() -> serde_json::Value {
        serde_json::json!({"trades":[
            {"id":"fill-1", "source":"auto", "symbol":"LINK-USDT", "side":"buy", "timestamp":100,
             "quantity":1.0, "execution_price":10.0, "fee":0.1, "fee_known":true, "fee_currency":"USDT", "fee_rate":0.01, "parent_order_id":"entry-order"},
            {"id":"fill-2", "source":"auto", "symbol":"LINK-USDT", "side":"sell", "timestamp":120,
             "quantity":1.0, "execution_price":11.0, "fee":0.1, "fee_known":true, "fee_currency":"USDT", "fee_rate":0.01, "parent_order_id":"exit-order"}
        ]})
    }

    #[test]
    fn closed_rows_retain_realized_cycles_when_order_attribution_has_expired() {
        // This mirrors the live regression: Position Management retains the
        // entry/exit fills and realized-by-parent values after AutoTrader's
        // bounded order snapshot has rotated out both order identities.
        let trades = serde_json::json!({"trades":[
            {"id":"btc-entry", "source":"auto", "symbol":"BTC-USDT", "side":"buy", "timestamp":10,
             "quantity":0.001, "execution_price":50000.0, "fee":-0.05, "fee_known":true, "fee_currency":"USDT", "parent_order_id":"opportunity-btc"},
            {"id":"btc-exit", "source":"auto", "symbol":"BTC-USDT", "side":"sell", "timestamp":20,
             "quantity":0.001, "execution_price":50136.0, "fee":-0.05, "fee_known":true, "fee_currency":"USDT", "parent_order_id":"1798724821194"},
            {"id":"eth-entry", "source":"auto", "symbol":"ETH-USDT", "side":"buy", "timestamp":30,
             "quantity":0.01, "execution_price":1600.0, "fee":-0.01, "fee_known":true, "fee_currency":"USDT", "parent_order_id":"opportunity-eth"},
            {"id":"eth-exit", "source":"auto", "symbol":"ETH-USDT", "side":"sell", "timestamp":40,
             "quantity":0.01, "execution_price":1602.5, "fee":-0.01, "fee_known":true, "fee_currency":"USDT", "parent_order_id":"1798723966214"},
            {"id":"avax-entry", "source":"auto", "symbol":"AVAX-USDT", "side":"buy", "timestamp":50,
             "quantity":1.0, "execution_price":5.50, "fee":-0.04, "fee_known":true, "fee_currency":"USDT", "parent_order_id":"opportunity-avax"},
            {"id":"avax-exit", "source":"auto", "symbol":"AVAX-USDT", "side":"sell", "timestamp":60,
             "quantity":1.0, "execution_price":5.70, "fee":-0.04, "fee_known":false, "fee_currency":"USDT", "parent_order_id":"1798723964894"}
        ]});
        let realized = BTreeMap::from([
            ("1798724821194".to_owned(), 0.03610649979117797),
            ("1798723966214".to_owned(), 0.004855808064569533),
            ("1798723964894".to_owned(), 0.1197133704964859),
        ]);

        let rows =
            build_closed_ledger_rows(&[], &BTreeMap::new(), &[], &[], &trades, Some(&realized));
        let summaries = rows
            .iter()
            .filter(|row| {
                row["rowId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("ledger-summary:"))
            })
            .collect::<Vec<_>>();
        assert_eq!(summaries.len(), 3);
        for (symbol, expected_pnl, expected_fees) in [
            ("BTC-USDT", 0.03610649979117797, 0.1),
            ("ETH-USDT", 0.004855808064569533, 0.02),
            ("AVAX-USDT", 0.1197133704964859, 0.08),
        ] {
            let row = summaries
                .iter()
                .find(|row| row["symbol"] == symbol)
                .unwrap();
            assert_eq!(row["strategy"], "unattributed-auto");
            assert_eq!(row["pnl"].as_f64().unwrap(), expected_pnl);
            if symbol == "AVAX-USDT" {
                assert!(row["totalFees"].is_null());
            } else {
                assert!((row["totalFees"].as_f64().unwrap() - expected_fees).abs() < 1e-12);
            }
            assert_eq!(row["manuallyClosed"], false);
        }
        let avax_fill = rows
            .iter()
            .find(|row| row["rowId"] == "ledger-trade:avax-exit")
            .unwrap();
        assert!(avax_fill["totalFees"].is_null());
        assert_eq!(avax_fill["entryFees"], -0.04);
    }

    #[test]
    fn closed_rows_surface_parent_realizations_when_only_the_entry_is_attributed() {
        let orders =
            vec![
            serde_json::from_value(serde_json::json!({
                "timestamp":10,"symbol":"BTC-USDT","side":"buy","order_type":"Market",
                "purpose":"signal","strategy":"live-vwap-dislocation","decision_id":"btc-decision",
                "quantity":0.001,"filled_quantity":0.001,"status":"filled","realized_pnl":0.0
            })).unwrap(),
            serde_json::from_value(serde_json::json!({
                "timestamp":30,"symbol":"ETH-USDT","side":"buy","order_type":"Market",
                "purpose":"signal","strategy":"live-vwap-dislocation","decision_id":"eth-decision",
                "quantity":0.01,"filled_quantity":0.01,"status":"filled","realized_pnl":0.0
            })).unwrap(),
            serde_json::from_value(serde_json::json!({
                "timestamp":50,"symbol":"AVAX-USDT","side":"buy","order_type":"Market",
                "purpose":"signal","strategy":"live-trade-flow","decision_id":"avax-decision",
                "quantity":1.0,"filled_quantity":1.0,"status":"filled","realized_pnl":0.0
            })).unwrap(),
        ];
        let links = BTreeMap::from([
            (
                "btc-decision".to_owned(),
                serde_json::json!({"opportunity_id":"opportunity-btc"}),
            ),
            (
                "eth-decision".to_owned(),
                serde_json::json!({"opportunity_id":"opportunity-eth"}),
            ),
            (
                "avax-decision".to_owned(),
                serde_json::json!({"opportunity_id":"opportunity-avax"}),
            ),
        ]);
        let trades = serde_json::json!({"trades":[
            {"id":"btc-entry", "source":"auto", "symbol":"BTC-USDT", "side":"buy", "timestamp":10,
             "quantity":0.001, "execution_price":50000.0, "fee":-0.05, "parent_order_id":"opportunity-btc"},
            {"id":"btc-exit", "source":"auto", "symbol":"BTC-USDT", "side":"sell", "timestamp":20,
             "quantity":0.001, "execution_price":50136.0, "fee":-0.05, "parent_order_id":"1798724821194"},
            {"id":"eth-entry", "source":"auto", "symbol":"ETH-USDT", "side":"buy", "timestamp":30,
             "quantity":0.01, "execution_price":1600.0, "fee":-0.01, "parent_order_id":"opportunity-eth"},
            {"id":"eth-exit", "source":"auto", "symbol":"ETH-USDT", "side":"sell", "timestamp":40,
             "quantity":0.01, "execution_price":1602.5, "fee":-0.01, "parent_order_id":"1798723966214"},
            {"id":"avax-entry", "source":"auto", "symbol":"AVAX-USDT", "side":"buy", "timestamp":50,
             "quantity":1.0, "execution_price":5.50, "fee":-0.04, "parent_order_id":"opportunity-avax"},
            {"id":"avax-exit", "source":"auto", "symbol":"AVAX-USDT", "side":"sell", "timestamp":60,
             "quantity":1.0, "execution_price":5.70, "fee":-0.04, "parent_order_id":"1798723964894"}
        ]});
        let realized = BTreeMap::from([
            ("1798724821194".to_owned(), 0.03610649979117797),
            ("1798723966214".to_owned(), 0.004855808064569533),
            ("1798723964894".to_owned(), 0.1197133704964859),
        ]);

        let rows = build_closed_ledger_rows(&orders, &links, &[], &[], &trades, Some(&realized));
        let summaries = rows
            .iter()
            .filter(|row| {
                row["rowId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("ledger-summary:unattributed-auto-parent:"))
            })
            .collect::<Vec<_>>();
        assert_eq!(summaries.len(), 3);
        for (symbol, expected_pnl) in [
            ("BTC-USDT", 0.03610649979117797),
            ("ETH-USDT", 0.004855808064569533),
            ("AVAX-USDT", 0.1197133704964859),
        ] {
            let row = summaries
                .iter()
                .find(|row| row["symbol"] == symbol)
                .unwrap();
            assert_eq!(row["strategy"], "unattributed-auto");
            assert_eq!(row["direction"], "UNATTRIBUTED");
            assert_eq!(row["pnl"].as_f64().unwrap(), expected_pnl);
            assert!(row["totalFees"].is_null());
            assert_eq!(row["manuallyClosed"], false);
        }
    }

    #[test]
    fn canonical_opportunity_id_joins_entry_fill_with_protective_exit() {
        let entry = serde_json::from_value::<TraderOrder>(serde_json::json!({
            "timestamp":100,"symbol":"DOGE-USDT","side":"sell","order_type":"Limit",
            "purpose":"signal","exploratory":true,"strategy":"live-vwap-dislocation",
            "decision_id":"decision-1","quantity":2.0,"filled_quantity":2.0,
            "status":"filled","realized_pnl":0.0,"execution_order_id":"entry-execution-1"
        }))
        .unwrap();
        let stop = serde_json::from_value::<TraderOrder>(serde_json::json!({
            "timestamp":120,"symbol":"DOGE-USDT","side":"buy","order_type":"StopMarket",
            "purpose":"stop-loss","exploratory":false,"strategy":"live-vwap-dislocation",
            "decision_id":"decision-1","quantity":2.0,"filled_quantity":2.0,
            "status":"filled","realized_pnl":0.0,"execution_order_id":"barrier-1"
        }))
        .unwrap();
        let links = BTreeMap::from([(
            "decision-1".to_owned(),
            serde_json::json!({
                "opportunity_id":"opportunity-1","episode_id":"episode-1",
                "trade_id":"trade-1","profile_id":"profile-1",
                "execution_mode":"paper","entry_policy":"exploratory"
            }),
        )]);
        let trades = serde_json::json!({"trades":[
            {"id":"fill-entry","source":"auto","symbol":"DOGE-USDT","side":"sell",
             "timestamp":100,"quantity":2.0,"execution_price":0.05,"fee":-0.00008,
             "fee_rate":-0.0008,"parent_order_id":"opportunity-1"},
            {"id":"fill-stop","source":"auto","symbol":"DOGE-USDT","side":"buy",
             "timestamp":120,"quantity":2.0,"execution_price":0.051,"fee":-0.000102,
             "fee_rate":-0.001,"parent_order_id":"barrier-1"}
        ]});

        let rows = build_closed_ledger_rows(&[entry, stop], &links, &[], &[], &trades, None);
        assert_eq!(rows.len(), 3, "one summary plus two visible fill records");
        let summary = rows
            .iter()
            .find(|row| {
                row["rowId"]
                    .as_str()
                    .unwrap()
                    .starts_with("ledger-summary:")
            })
            .unwrap();
        assert_eq!(summary["openedAt"], 100);
        assert_eq!(summary["closedAt"], 120);
        assert_eq!(summary["entryPrice"], 0.05);
        assert_eq!(summary["source"], "exploratory");
        assert_eq!(summary["entryFees"], 0.00008);
        assert_eq!(summary["totalFees"], 0.000182);
        assert_eq!(summary["provenance"]["exploratory"], true);
        assert_eq!(summary["provenance"]["tradeId"], "trade-1");
        let fill_parents = rows
            .iter()
            .filter_map(|row| row.get("ledgerTrade"))
            .filter_map(|trade| trade["parent_order_id"].as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(fill_parents, ["barrier-1", "opportunity-1"].into());
    }

    #[test]
    fn closed_activity_rows_project_versioned_exploratory_lineage() {
        let orders = vec![
            lineage_order(true, true),
            serde_json::from_value(serde_json::json!({
                "timestamp":120,"symbol":"LINK-USDT","side":"sell","order_type":"Market",
                "purpose":"external-close","strategy":"risk-adjusted-trend-portfolio",
                "decision_id":"decision-1","quantity":1.0,"filled_quantity":1.0,
                "status":"filled","realized_pnl":0.0,"execution_order_id":"exit-order"
            }))
            .unwrap(),
        ];
        let links = BTreeMap::from([(
            "decision-1".to_owned(),
            serde_json::json!({
                "opportunity_id":"opportunity-1", "episode_id":"canonical-episode-1", "trade_id":"trade-1",
                "profile_id":"profile-a", "profile_hash":"sha256:v1:abc", "profile_version":3,
                "execution_mode":"paper", "entry_policy":"exploratory",
                "structure_attribution":{
                    "test_only_synthetic":true,
                    "catalogue_id":"REV-SFP",
                    "detector_id":"REV-SFP:v1",
                    "detector_version":"REV-SFP:v1",
                    "variant_id":"test-only",
                    "opportunity_cluster_id":"test-only-opportunity-2",
                    "parameters_sha256":"test-only"
                },
                "structure_policy_reference":{
                    "policy_id":"test-only-policy", "policy_version":2,
                    "policy_hash":"test-only", "profile_id":"profile-a", "profile_version":3
                }
            }),
        )]);
        let rows = build_closed_ledger_rows(&orders, &links, &[], &[], &closed_trades(), None);
        assert_eq!(rows.len(), 3);
        let summary = rows
            .iter()
            .find(|row| {
                row["rowId"]
                    .as_str()
                    .unwrap()
                    .starts_with("ledger-summary:")
            })
            .unwrap();
        let provenance = &summary["provenance"];
        assert_eq!(provenance["exploratory"], true);
        assert_eq!(provenance["purpose"], "signal");
        assert_eq!(provenance["opportunityId"], "opportunity-1");
        assert_eq!(provenance["episodeId"], "canonical-episode-1");
        assert_eq!(provenance["tradeId"], "trade-1");
        assert_eq!(provenance["profileId"], "profile-a");
        assert_eq!(provenance["profileHash"], "sha256:v1:abc");
        assert_eq!(provenance["profileVersion"], 3);
        assert_eq!(provenance["executionMode"], "paper");
        assert_eq!(provenance["entryPolicy"], "exploratory");
        assert_eq!(
            provenance["structureAttribution"]["catalogue_id"],
            "REV-SFP"
        );
        assert_eq!(
            provenance["structureAttribution"]["test_only_synthetic"],
            true
        );
        assert_eq!(
            provenance["structurePolicyReference"]["policy_id"],
            "test-only-policy"
        );
        assert_eq!(provenance["workerEventIdentityVersion"], 1);
        assert_eq!(provenance["workerEventId"], "event-7");
        assert_eq!(provenance["workerEpisodeId"], "episode-2");
        assert!((summary["pnl"].as_f64().unwrap() - 0.8).abs() < 1e-12);
        assert!((summary["totalFees"].as_f64().unwrap() - 0.2).abs() < 1e-12);
        assert_eq!(summary["pnlQuoteCurrency"], "USDT");
        assert!(
            rows.iter()
                .filter(|row| row["ledgerTrade"].is_object())
                .all(|row| row["provenance"] == *provenance)
        );
        let entry_fill = rows
            .iter()
            .find(|row| row["rowId"] == "ledger-trade:fill-1")
            .unwrap();
        assert_eq!(entry_fill["entryFees"], 0.1);
        assert_eq!(entry_fill["ledgerTrade"]["parent_order_id"], "entry-order");
    }

    #[test]
    fn legacy_closed_activity_rows_keep_missing_lineage_unknown() {
        // Legacy orders keep exploratory status from the durable order while
        // absent lifecycle and worker identities remain unknown.
        let orders = vec![
            lineage_order(true, false),
            serde_json::from_value(serde_json::json!({
                "timestamp":120,"symbol":"LINK-USDT","side":"sell","order_type":"Market",
                "purpose":"external-close","strategy":"risk-adjusted-trend-portfolio",
                "decision_id":"decision-1","quantity":1.0,"filled_quantity":1.0,
                "status":"filled","realized_pnl":0.0,"execution_order_id":"exit-order"
            }))
            .unwrap(),
        ];
        let links = BTreeMap::new();
        let rows = build_closed_ledger_rows(&orders, &links, &[], &[], &closed_trades(), None);
        let summary = rows
            .iter()
            .find(|row| {
                row["rowId"]
                    .as_str()
                    .unwrap()
                    .starts_with("ledger-summary:")
            })
            .unwrap();
        let provenance = &summary["provenance"];
        assert_eq!(provenance["exploratory"], true);
        assert_eq!(provenance["opportunityId"], serde_json::Value::Null);
        assert_eq!(provenance["tradeId"], serde_json::Value::Null);
        assert_eq!(provenance["executionMode"], serde_json::Value::Null);
        assert_eq!(
            provenance["workerEventIdentityVersion"],
            serde_json::Value::Null
        );
        assert_eq!(provenance["workerEventId"], serde_json::Value::Null);
        assert_eq!(provenance["workerEpisodeId"], serde_json::Value::Null);
    }

    fn external_close_order() -> TraderOrder {
        serde_json::from_value(serde_json::json!({
            "timestamp": 120,
            "symbol": "LINK-USDT",
            "side": "sell",
            "order_type": "ExternalLedgerClose",
            "purpose": "external-close",
            "strategy": "risk-adjusted-trend-portfolio",
            "decision_id": "entry-1",
            "quantity": 7.0,
            "filled_quantity": 7.0,
            "average_price": 10.9,
            "status": "filled",
            "realized_pnl": 0.3
        }))
        .unwrap()
    }

    #[test]
    fn attributes_parentless_auto_close_fills_to_external_close_order() {
        let orders = vec![external_close_order()];
        let trade = serde_json::json!({
            "source": "auto",
            "symbol": "LINK-USDT",
            "side": "sell",
            "timestamp": 119,
            "quantity": 7.0
        });
        assert_eq!(
            external_close_order_for_trade(&trade, &orders, &[7.0]),
            Some(0)
        );
    }

    #[test]
    fn does_not_attribute_manual_fills_or_wrong_side_to_auto_close() {
        let orders = vec![external_close_order()];
        let manual_trade = serde_json::json!({
            "source": "manual", "symbol": "LINK-USDT", "side": "sell",
            "timestamp": 119, "quantity": 7.0
        });
        let wrong_side = serde_json::json!({
            "source": "auto", "symbol": "LINK-USDT", "side": "buy",
            "timestamp": 119, "quantity": 7.0
        });
        assert_eq!(
            external_close_order_for_trade(&manual_trade, &orders, &[7.0]),
            None
        );
        assert_eq!(
            external_close_order_for_trade(&wrong_side, &orders, &[7.0]),
            None
        );
    }

    #[test]
    fn closed_ledger_rows_expose_persisted_excursions_and_post_exit_state() {
        let mut rows = vec![serde_json::json!({
            "status":"Closed",
            "provenance":{"tradeId":"trade-1"}
        })];
        let summaries = BTreeMap::from([(
            "trade-1".to_owned(),
            serde_json::json!({
                "lifetime_excursion_evidence": {
                    "gross_mfe_percent": 2.5,
                    "gross_mae_percent": -1.25,
                    "complete": true,
                    "missing_reasons": []
                },
                "extended_observation": {
                    "status":"not_recorded",
                    "sample_count":0,
                    "complete":false,
                    "missing_reasons":["post_exit_observations_not_persisted"]
                }
            }),
        )]);
        attach_closed_excursion_summaries(&mut rows, &summaries, &BTreeMap::new());
        assert_eq!(rows[0]["grossMfePercent"], 2.5);
        assert_eq!(rows[0]["grossMaePercent"], -1.25);
        assert_eq!(rows[0]["lifetimeExcursionEvidence"]["complete"], true);
        assert_eq!(rows[0]["extendedObservation"]["status"], "unavailable");
        assert_eq!(
            rows[0]["extendedObservation"]["missingReasons"][0],
            "post_exit_observations_not_persisted"
        );
    }

    #[test]
    fn closed_ledger_rows_report_pending_or_collecting_post_exit_observation() {
        let mut rows = vec![serde_json::json!({
            "status":"Closed",
            "provenance":{"tradeId":"trade-2"}
        })];
        let summaries = BTreeMap::from([(
            "trade-2".to_owned(),
            serde_json::json!({
                "lifetime_excursion_evidence":{"gross_mfe_percent":null,"gross_mae_percent":null},
                "extended_observation":{"status":"not_recorded","sample_count":0,"complete":false,"missing_reasons":[]}
            }),
        )]);
        attach_closed_excursion_summaries(
            &mut rows,
            &summaries,
            &BTreeMap::from([("trade-2".to_owned(), 3)]),
        );
        assert_eq!(rows[0]["extendedObservation"]["status"], "collecting");
        assert_eq!(rows[0]["extendedObservation"]["sampleCount"], 0);
        assert_eq!(rows[0]["extendedObservation"]["complete"], false);
    }
}

#[cfg(test)]
fn snapshot_activity_positions(settings: &Settings, today_start: u64) -> ActivityPositionSnapshot {
    snapshot_activity_positions_from_inputs(capture_activity_position_inputs(settings, today_start))
}

fn capture_activity_position_inputs(
    settings: &Settings,
    today_start: u64,
) -> ActivityPositionInputs {
    let today = utc_day();
    let orders = settings
        .orders
        .iter()
        // A protective order can be armed on a prior day and execute today.
        // Keep it so the position ledger's since-today barrier P&L is attributed.
        .filter(|order| {
            order.timestamp >= today_start
                || order.purpose == "stop-loss"
                || order.strategy_realized_pnl_day.as_deref() == Some(today.as_str())
        })
        .rev()
        .take(MAX_RETAINED_AUTO_TRADER_ORDERS)
        .cloned()
        .collect();
    ActivityPositionInputs {
        eligible_closed_trade_returns: closed_trade_learning_returns(settings),
        orders,
        canonical_lifecycle_links: settings.canonical_lifecycle_links.clone(),
        positions: settings.positions.clone(),
        strategy_positions: settings.strategy_positions.clone(),
        stop_loss_percent: settings.stop_loss_percent,
        take_profit_percent: settings.take_profit_percent,
    }
}

fn snapshot_activity_positions_from_inputs(
    inputs: ActivityPositionInputs,
) -> ActivityPositionSnapshot {
    let ActivityPositionInputs {
        eligible_closed_trade_returns,
        mut orders,
        canonical_lifecycle_links,
        positions,
        strategy_positions: source_strategy_positions,
        stop_loss_percent,
        take_profit_percent,
    } = inputs;
    for order in &mut orders {
        if order.target_price.is_none() && order.purpose == "stop-loss" {
            if let Some(position) = positions
                .get(&order.symbol)
                .filter(|position| position.quantity.abs() > 1e-12)
            {
                let quantity = position.quantity.abs();
                let loss_fraction = stop_loss_percent / 100.0;
                let fee_rate = configured_taker_fee_rate();
                order.target_price = Some(if position.quantity > 0.0 {
                    (quantity * position.average_entry_price * (1.0 - loss_fraction)
                        + position.entry_fees)
                        / (quantity * (1.0 - fee_rate))
                } else {
                    (quantity * position.average_entry_price * (1.0 + loss_fraction)
                        - position.entry_fees)
                        / (quantity * (1.0 + fee_rate))
                });
            }
        }
        if order.quantity > 0.0
            && order.filled_quantity >= order.quantity
            && matches!(order.status.as_str(), "armed" | "resting")
        {
            order.status = "filled".into();
        }
    }
    let auto_positions = positions
        .iter()
        .filter(|(_, position)| position.quantity.abs() > 1e-12)
        .map(|(symbol, position)| {
            let mut position = position.clone();
            if position.strategy.is_none() {
                // Reconciliation can leave zero-quantity strategy lots behind. They must
                // not make an otherwise unambiguous live position lose its attribution.
                let active_lots = source_strategy_positions
                    .get(symbol)
                    .into_iter()
                    .flat_map(|lots| lots.iter())
                    .filter(|(_, lot)| lot.quantity.abs() > 1e-12)
                    .collect::<Vec<_>>();
                if let [(strategy, lot)] = active_lots.as_slice() {
                    position.strategy = Some((*strategy).clone());
                    if position.entry_decision_id.is_none() {
                        position.entry_decision_id = lot.entry_decision_id.clone();
                    }
                }
            }
            (symbol.clone(), position)
        })
        .collect::<Vec<_>>();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut strategy_positions = source_strategy_positions
        .iter()
        .flat_map(|(symbol, lots)| {
            lots.iter()
                .filter(|(_, position)| position.quantity.abs() > 1e-12)
                .map(|(strategy, position)| {
                    let strategy_kind = Strategy::from_name(strategy);
                    let stop_loss_active =
                        strategy_kind.map_or(true, Strategy::uses_protective_stops);
                    let take_profit_active = strategy_kind
                        .map_or(true, Strategy::uses_fixed_take_profit)
                        && !strategy_kind.is_some_and(Strategy::is_live_insight);
                    let effective_stop_loss =
                        position.stop_loss_percent.unwrap_or(stop_loss_percent);
                    let effective_take_profit = if take_profit_active {
                        let (candidate, _) =
                            position_take_profit_candidate(position, take_profit_percent);
                        let learned_exit_policy = position_uses_learned_exit_policy(position);
                        let effective_candidate = if learned_exit_policy {
                            candidate
                        } else {
                            confidence_adjusted_take_profit_percent(
                                &eligible_closed_trade_returns,
                                candidate,
                                effective_stop_loss,
                            )
                        };
                        Some(if learned_exit_policy {
                            effective_candidate
                        } else {
                            age_adjusted_take_profit_percent(
                                Some(strategy.as_str()),
                                position.entry_timestamp_ms,
                                now_ms,
                                effective_candidate,
                            )
                        })
                    } else {
                        None
                    };
                    OpenStrategyPosition {
                        symbol: symbol.clone(),
                        strategy: strategy.clone(),
                        decision_id: position.entry_decision_id.clone(),
                        candidate_configuration_identity: position
                            .candidate_configuration_snapshot
                            .as_ref()
                            .and_then(|snapshot| snapshot.get("identity"))
                            .filter(|identity| identity.is_object())
                            .cloned(),
                        lifecycle: None,
                        quantity: position.quantity,
                        average_entry_price: position.average_entry_price,
                        entry_fees: -position.entry_fees.abs(),
                        entry_timestamp_ms: position.entry_timestamp_ms,
                        entry_order_type: position.entry_order_type.clone(),
                        entry_order_types: if position.entry_order_types.is_empty()
                            && !position.entry_order_type.is_empty()
                        {
                            vec![
                                position
                                    .entry_order_type
                                    .split(" · ")
                                    .next()
                                    .unwrap_or(&position.entry_order_type)
                                    .to_owned(),
                            ]
                        } else {
                            position.entry_order_types.clone()
                        },
                        stop_loss_percent: stop_loss_active.then_some(effective_stop_loss),
                        take_profit_percent: effective_take_profit,
                        effective_stop_loss_percent: stop_loss_active
                            .then_some(effective_stop_loss),
                        effective_take_profit_percent: effective_take_profit,
                        selected_stop_loss_percent: provenance_selected_percent(
                            position,
                            "stop_loss",
                        ),
                        selected_take_profit_percent: provenance_selected_percent(
                            position,
                            "take_profit",
                        ),
                        stop_loss_source: selected_exit_parameter_source(position, "stop_loss"),
                        take_profit_source: selected_exit_parameter_source(position, "take_profit"),
                        fallback_stop_loss_percent: Some(stop_loss_percent),
                        fallback_take_profit_percent: Some(take_profit_percent),
                        exit_profile_id: position
                            .exit_parameter_provenance
                            .as_ref()
                            .and_then(|provenance| provenance.get("profile_id"))
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                            .or_else(|| {
                                position
                                    .lifecycle_identity
                                    .as_ref()
                                    .and_then(|identity| identity.profile_id.clone())
                            }),
                        exit_profile_version: position
                            .exit_parameter_provenance
                            .as_ref()
                            .and_then(|provenance| provenance.get("profile_version"))
                            .and_then(serde_json::Value::as_u64)
                            .or_else(|| {
                                position
                                    .lifecycle_identity
                                    .as_ref()
                                    .and_then(|identity| identity.profile_version)
                            }),
                        exit_policy_as_of_ms: position
                            .exit_parameter_provenance
                            .as_ref()
                            .and_then(|provenance| provenance.get("exit_policy_as_of_ms"))
                            .and_then(serde_json::Value::as_u64),
                        exit_parameter_provenance: activity_exit_parameter_provenance(position),
                        protective_barrier: None,
                        protective_barrier_ids: position
                            .protective_stops
                            .iter()
                            .map(|stop| stop.barrier_id.clone())
                            .collect(),
                        initial_risk_reference: position.initial_risk_reference.clone(),
                        initial_risk_evidence_status: initial_risk_evidence_status(
                            position, symbol,
                        )
                        .into(),
                        horizon_take_profit_percent: position.horizon_take_profit_percent,
                        stop_loss_active,
                        take_profit_active,
                        exit_control_mode: match (stop_loss_active, take_profit_active) {
                            (false, false) => "signal_managed",
                            (true, false) => "protective_stop_only",
                            (false, true) => "fixed_target_only",
                            (true, true) => "protective_stop_and_target",
                        }
                        .into(),
                        carry_details: None,
                        running_excursion_evidence: Some(serde_json::json!({
                            "gross_mfe_percent": position.running_mfe_percent,
                            "gross_mae_percent": position.running_mae_percent,
                            "gross_mfe_at_ms": position.running_mfe_at_ms,
                            "gross_mae_at_ms": position.running_mae_at_ms,
                            "complete": position.excursion_continuity_complete
                                && !position.excursion_continuity_uncertain,
                            "missing_reasons": if position.excursion_continuity_complete
                                && !position.excursion_continuity_uncertain { vec![] }
                                else { vec!["event_source_coverage_incomplete"] },
                        })),
                    }
                })
        })
        .collect::<Vec<_>>();
    let lifecycle_links = canonical_lifecycle_links
        .into_iter()
        .filter_map(|(key, identity)| {
            serde_json::to_value(identity)
                .ok()
                .map(|value| (key, value))
        })
        .collect::<BTreeMap<_, _>>();
    for position in &mut strategy_positions {
        position.lifecycle = position
            .decision_id
            .as_ref()
            .and_then(|decision_id| lifecycle_links.get(decision_id).cloned());
        if position.exit_profile_id.is_none() {
            position.exit_profile_id = position
                .lifecycle
                .as_ref()
                .and_then(|identity| identity["profile_id"].as_str())
                .map(str::to_owned);
        }
        if position.exit_profile_version.is_none() {
            position.exit_profile_version = position
                .lifecycle
                .as_ref()
                .and_then(|identity| identity["profile_version"].as_u64());
        }
    }
    let open_position_symbols = auto_positions
        .iter()
        .map(|(symbol, _)| symbol.clone())
        .collect::<Vec<_>>();
    let position_exit_policies = auto_positions
        .iter()
        .map(|(symbol, position)| {
            let (take_profit_candidate, _) =
                position_take_profit_candidate(position, take_profit_percent);
            let stop_loss_percent = position.stop_loss_percent.unwrap_or(stop_loss_percent);
            let take_profit_percent = confidence_adjusted_take_profit_percent(
                &eligible_closed_trade_returns,
                take_profit_candidate,
                stop_loss_percent,
            );
            PositionExitPolicy {
                symbol: symbol.clone(),
                stop_loss_percent,
                take_profit_percent: age_adjusted_take_profit_percent(
                    position.strategy.as_deref(),
                    position.entry_timestamp_ms,
                    now_ms,
                    take_profit_percent,
                ),
                source: "global_fallback".into(),
                is_global_fallback: true,
            }
        })
        .collect();
    ActivityPositionSnapshot {
        orders,
        lifecycle_links,
        auto_positions,
        strategy_positions,
        open_position_symbols,
        position_exit_policies,
    }
}

fn activity_realized_pnl(
    orders: &mut [TraderOrder],
    ledger_pnl: Option<&LedgerRealizedPnl>,
) -> (
    Option<f64>,
    Option<BTreeMap<String, f64>>,
    Vec<PnlBreakdown>,
) {
    let (realized_pnl, realized_pnl_by_quote, pnl_breakdown) = if let Some(pnl) = ledger_pnl {
        for order in orders.iter_mut() {
            let realized = if order.purpose == "stop-loss" {
                // Barrier IDs are the ledger parent_order_id for stop fills.
                // Timestamp keys collide when multiple stops are armed in the
                // same millisecond, incorrectly repeating their combined P&L.
                order
                    .execution_order_id
                    .as_ref()
                    .and_then(|id| pnl.realized_pnl_by_parent_order.get(id))
                    .copied()
            } else if order.order_type.starts_with("Twap") || order.order_type.starts_with("Vwap") {
                order
                    .execution_order_id
                    .as_ref()
                    .and_then(|id| pnl.realized_pnl_by_parent_order.get(id))
                    .copied()
            } else {
                let key = order.timestamp.to_string();
                pnl.realized_pnl_by_parent_order.get(&key).copied()
            };
            order.realized_pnl = realized.unwrap_or(0.0);
        }
        let mut grouped =
            BTreeMap::<(String, String, String, String, Option<String>), (f64, usize)>::new();
        for order in orders.iter() {
            let today = utc_day();
            let strategy_realized =
                if order.strategy_realized_pnl_day.as_deref() == Some(today.as_str()) {
                    order.strategy_realized_pnl_today.unwrap_or_default()
                } else if order.purpose == "stop-loss" {
                    // For legacy or pre-midnight barriers, `realized_pnl` has just
                    // been replaced with the ledger's since-UTC-midnight amount.
                    order.realized_pnl
                } else {
                    order.strategy_realized_pnl.unwrap_or(order.realized_pnl)
                };
            if strategy_realized.abs() <= 1e-12 {
                continue;
            }
            let direction = if order.side.eq_ignore_ascii_case("sell") {
                "LONG"
            } else {
                "SHORT"
            };
            let total = grouped
                .entry((
                    order.symbol.clone(),
                    direction.to_owned(),
                    order.purpose.clone(),
                    order
                        .strategy
                        .clone()
                        .unwrap_or_else(|| "legacy-unknown".into()),
                    order.decision_id.clone(),
                ))
                .or_default();
            total.0 += strategy_realized;
            total.1 += 1;
        }
        let mut breakdown = grouped
            .into_iter()
            .map(
                |(
                    (symbol, direction, purpose, strategy, decision_id),
                    (realized_pnl, outcomes),
                )| PnlBreakdown {
                    symbol,
                    direction,
                    purpose,
                    strategy,
                    decision_id,
                    realized_pnl,
                    outcomes,
                },
            )
            .collect::<Vec<_>>();
        breakdown
            .sort_by(|left, right| right.realized_pnl.abs().total_cmp(&left.realized_pnl.abs()));
        (
            pnl.realized_pnl_all_time_usd,
            Some(pnl.realized_pnl_by_quote.clone()),
            breakdown,
        )
    } else {
        for order in orders.iter_mut() {
            order.realized_pnl = 0.0;
        }
        (None, None, Vec::new())
    };
    (realized_pnl, realized_pnl_by_quote, pnl_breakdown)
}
