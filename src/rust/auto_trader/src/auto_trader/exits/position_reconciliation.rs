fn reconstructed_unattributed_lot(
    quantity: f64,
    average_entry_price: f64,
    entry_fees: f64,
    last_trade_timestamp: u64,
) -> TraderPosition {
    let entry_fees = entry_fees.abs();
    TraderPosition {
        quantity,
        average_entry_price,
        entry_fees,
        // This is a fresh open lifecycle. The aggregate position's realized
        // P&L is account history and must not be carried into one trade.
        realized_pnl: 0.0,
        initial_entry_notional: quantity.abs() * average_entry_price,
        total_fees_paid: entry_fees,
        total_entry_fees_paid: entry_fees,
        entries: 1,
        entry_context: UNATTRIBUTED_POSITION_MANAGER_CONTEXT.into(),
        strategy: Some("unattributed".into()),
        entry_timestamp_ms: last_trade_timestamp,
        ..TraderPosition::default()
    }
}

fn position_record_can_reconcile_lifecycle(position: &serde_json::Value) -> bool {
    let Some(quantity) = position["quantity"]
        .as_f64()
        .filter(|value| value.is_finite())
    else {
        return false;
    };
    quantity.abs() > 1e-12
        || position["realized_pnl"]
            .as_f64()
            .is_some_and(f64::is_finite)
}

fn position_is_ledger_flat(
    symbol: &str,
    ledger_positions: &BTreeMap<String, (f64, f64, f64, u64)>,
    nonflat_or_unknown_symbols: &BTreeSet<String>,
) -> bool {
    match ledger_positions.get(symbol) {
        Some((quantity, _, _, _)) => quantity.abs() <= 1e-12,
        None => !nonflat_or_unknown_symbols.contains(symbol),
    }
}

async fn reconcile_auto_positions_with_ledger(
    state: &AutoTraderState,
) -> Result<(), (StatusCode, String)> {
    let response = state
        .position_management_get("/positions?source=auto")
        .await
        .map_err(|error| (StatusCode::BAD_GATEWAY, error.to_string()))?;
    // A finite zero quantity is authoritative flat evidence even when other
    // valuation fields (such as average_entry_price) are null. Preserve
    // symbols only when the ledger reports a non-flat or unknown quantity.
    let nonflat_or_unknown_symbols = response["positions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|position| {
            let symbol = position["symbol"].as_str()?;
            let quantity = position["quantity"].as_f64();
            (quantity.is_none_or(|quantity| !quantity.is_finite() || quantity.abs() > 1e-12))
                .then(|| symbol.to_owned())
        })
        .collect::<BTreeSet<_>>();
    let ledger_positions = response["positions"]
        .as_array()
        .ok_or((
            StatusCode::BAD_GATEWAY,
            "Position manager response did not contain positions".into(),
        ))?
        .iter()
        .filter(|position| position_record_can_reconcile_lifecycle(position))
        .filter_map(|position| {
            Some((
                position["symbol"].as_str()?.to_owned(),
                position["quantity"].as_f64()?,
                position["average_entry_price"].as_f64()?,
                position["entry_fees"].as_f64().unwrap_or_default(),
                position["last_trade_timestamp"]
                    .as_u64()
                    .unwrap_or_default(),
            ))
        })
        .filter(|(_, quantity, average_entry_price, entry_fees, _)| {
            quantity.is_finite() && average_entry_price.is_finite() && entry_fees.is_finite()
        })
        .map(
            |(symbol, quantity, average_entry_price, entry_fees, last_trade_timestamp)| {
                (
                    symbol,
                    (
                        quantity,
                        average_entry_price,
                        entry_fees,
                        last_trade_timestamp,
                    ),
                )
            },
        )
        .collect::<BTreeMap<_, _>>();

    let mut settings = state.settings.lock().await;
    let flat_symbols = settings
        .positions
        .keys()
        .chain(settings.strategy_positions.keys())
        .chain(
            settings
                .orders
                .iter()
                .filter(|order| order.purpose == "stop-loss" && order.status == "unfilled")
                .map(|order| &order.symbol),
        )
        .filter(|symbol| {
            position_is_ledger_flat(symbol, &ledger_positions, &nonflat_or_unknown_symbols)
        })
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut changed = false;

    for (symbol, position) in &mut settings.positions {
        if flat_symbols.contains(symbol) {
            if position.quantity.abs() > 1e-12 || !position.protective_stops.is_empty() {
                crate::service_log!(
                    "INFO",
                    "Reconciling stale AutoTrader position for {symbol}: {} -> 0; the position manager ledger is flat",
                    position.quantity
                );
                *position = TraderPosition::default();
                changed = true;
            }
            continue;
        }
        let Some((quantity, average_entry_price, entry_fees, last_trade_timestamp)) =
            ledger_positions.get(symbol)
        else {
            continue;
        };
        let quantity_changed = (position.quantity - quantity).abs() > 1e-12;
        let normalized_entry_fees = entry_fees.abs();
        if quantity_changed
            || (position.average_entry_price - average_entry_price).abs() > 1e-12
            || (position.entry_fees - normalized_entry_fees).abs() > 1e-12
        {
            if quantity_changed {
                crate::service_log!(
                    "INFO",
                    "Reconciling AutoTrader quantity for {symbol}: {} -> {} from the position manager ledger",
                    position.quantity,
                    quantity
                );
            }
            position.quantity = *quantity;
            position.average_entry_price = *average_entry_price;
            // Position manager stores signed cash flows; AutoTrader stores costs as positive values.
            position.entry_fees = normalized_entry_fees;
            if position.entry_timestamp_ms == 0 {
                position.entry_timestamp_ms = *last_trade_timestamp;
            }
            if quantity_changed {
                position.protective_stops.clear();
            }
            changed = true;
        }
    }

    for symbol in &flat_symbols {
        if settings.strategy_positions.remove(symbol).is_some() {
            changed = true;
        }
    }

    // Preserve independent strategy lots while matching their combined size to the authoritative ledger.
    for (symbol, (ledger_quantity, ledger_average_price, ledger_fees, last_trade_timestamp)) in
        &ledger_positions
    {
        // The position manager ledger is authoritative. AutoTrader settings may
        // have been reset or may predate this position, so recreate the missing
        // aggregate before rebuilding strategy lots.
        let aggregate = settings
            .positions
            .entry(symbol.clone())
            .or_insert_with(|| {
                changed = true;
                let mut position = TraderPosition {
                    quantity: *ledger_quantity,
                    average_entry_price: *ledger_average_price,
                    entry_fees: ledger_fees.abs(),
                    entries: 1,
                    entry_timestamp_ms: *last_trade_timestamp,
                    strategy: Some("unattributed".into()),
                    ..TraderPosition::default()
                };
                position.trade_id = position.entry_decision_id.clone();
                position
            })
            .clone();
        let aggregate_quantity = aggregate.quantity;
        if aggregate_quantity.abs() <= 1e-12 {
            continue;
        }
        if let Some(lots) = settings.strategy_positions.get_mut(symbol) {
            let lot_quantity = lots.values().map(|lot| lot.quantity).sum::<f64>();
            let same_direction =
                lot_quantity.abs() > 1e-12 && lot_quantity.signum() == ledger_quantity.signum();
            if same_direction && (lot_quantity - ledger_quantity).abs() > 1e-12 {
                let scale = ledger_quantity.abs() / lot_quantity.abs();
                let fee_total = lots.values().map(|lot| lot.entry_fees).sum::<f64>();
                for lot in lots.values_mut() {
                    let old_quantity = lot.quantity.abs();
                    lot.quantity *= scale;
                    lot.entry_fees = if fee_total > 1e-12 {
                        *ledger_fees * (lot.entry_fees / fee_total)
                    } else {
                        *ledger_fees * old_quantity / lot_quantity.abs()
                    };
                    lot.protective_stops.clear();
                }
                changed = true;
            } else if !same_direction {
                lots.clear();
                let replacement = reconstructed_unattributed_lot(
                    *ledger_quantity,
                    *ledger_average_price,
                    *ledger_fees,
                    *last_trade_timestamp,
                );
                lots.insert("unattributed".into(), replacement);
                changed = true;
            }
        } else {
            let restored = reconstructed_unattributed_lot(
                *ledger_quantity,
                *ledger_average_price,
                *ledger_fees,
                *last_trade_timestamp,
            );
            settings
                .strategy_positions
                .entry(symbol.clone())
                .or_default()
                .insert("unattributed".into(), restored);
            changed = true;
        }
    }

    for order in &mut settings.orders {
        if order.purpose == "stop-loss"
            && order.status == "unfilled"
            && flat_symbols.contains(&order.symbol)
        {
            order.status = "cancelled".into();
            order.failure_reason = None;
            changed = true;
        }
    }
    if changed {
        request_settings_persist(state)?;
    }
    Ok(())
}

#[cfg(test)]
mod reconstructed_position_tests {
    use super::*;

    #[test]
    fn incomplete_observed_ledger_row_does_not_flatten_cached_position() {
        assert!(!position_record_can_reconcile_lifecycle(
            &serde_json::json!({"quantity": 0.0, "realized_pnl": null})
        ));
        assert!(position_record_can_reconcile_lifecycle(
            &serde_json::json!({"quantity": 1.0, "realized_pnl": null})
        ));

        let ledger_positions = BTreeMap::new();
        let observed_symbols = BTreeSet::from(["ADA-USDT".to_owned()]);

        assert!(!position_is_ledger_flat(
            "ADA-USDT",
            &ledger_positions,
            &observed_symbols,
        ));
        assert!(position_is_ledger_flat(
            "DOGE-USDT",
            &ledger_positions,
            &observed_symbols,
        ));

        let ledger_positions = BTreeMap::from([("ADA-USDT".to_owned(), (0.0, 0.0, 0.0, 0))]);
        assert!(position_is_ledger_flat(
            "ADA-USDT",
            &ledger_positions,
            &observed_symbols,
        ));
    }

    #[test]
    fn recovered_lot_starts_a_fresh_unattributed_trade_without_changing_account_pnl() {
        let aggregate = TraderPosition {
            quantity: 0.0,
            realized_pnl: -0.9374,
            initial_entry_notional: 17.0,
            total_fees_paid: 2.0,
            strategy: Some("old-strategy".into()),
            entry_decision_id: Some("old-decision".into()),
            ..TraderPosition::default()
        };
        let account_realized_pnl = aggregate.realized_pnl;

        let lot = reconstructed_unattributed_lot(0.001881512, 553.2, -0.0008327, 1_795_350_456_402);

        assert_eq!(lot.quantity, 0.001881512);
        assert_eq!(lot.average_entry_price, 553.2);
        assert_eq!(lot.realized_pnl, 0.0);
        assert!((lot.initial_entry_notional - 1.0408524384).abs() < 1e-9);
        assert_eq!(lot.entry_fees, 0.0008327);
        assert_eq!(lot.total_fees_paid, 0.0008327);
        assert_eq!(lot.total_entry_fees_paid, 0.0008327);
        assert_eq!(lot.strategy.as_deref(), Some("unattributed"));
        assert_eq!(lot.entry_decision_id, None);
        assert_eq!(lot.trade_id, None);
        assert_eq!(lot.strategy_decision, None);
        assert_eq!(aggregate.realized_pnl, account_realized_pnl);
    }
}
