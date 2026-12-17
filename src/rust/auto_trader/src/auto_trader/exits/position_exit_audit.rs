const RUNNING_EXCURSION_MAX_GAP_MS: u64 = 1_000;

async fn fetch_independent_closed_trade_reconciliation(
    state: &AutoTraderState,
    identity: &CanonicalLifecycleIdentity,
) -> Option<strategy::IndependentClosedTradeReconciliation> {
    if identity.schema_version != 1
        || identity.trade_id.trim().is_empty()
        || identity.episode_id.trim().is_empty()
        || identity.opportunity_id.trim().is_empty()
        || identity.trade_id.chars().any(|character| {
            !character.is_ascii_alphanumeric() && !matches!(character, '-' | '_' | '.' | ':')
        })
    {
        return None;
    }
    let response = state
        .position_management_get(&format!(
            "/positions/closed-trade-reconciliation?trade_id={}",
            identity.trade_id
        ))
        .await
        .ok()?;
    if response.get("status").and_then(serde_json::Value::as_str) != Some("reconciled") {
        return None;
    }
    let receipt: strategy::IndependentClosedTradeReconciliation =
        serde_json::from_value(response.get("receipt")?.clone()).ok()?;
    (receipt.schema_version == 1
        && receipt.status == strategy::IndependentClosedTradeReconciliationStatus::Reconciled
        && receipt.source == "paper_exchange_settled_execution_exact_id_lookup"
        && receipt.canonical_trade_id == identity.trade_id
        && receipt.episode_id == identity.episode_id
        && receipt.opportunity_id == identity.opportunity_id
        && !receipt.match_ledger_epoch.trim().is_empty()
        && !receipt.financial_evidence_epoch.trim().is_empty()
        && receipt.observed_max_cursor > 0
        && receipt.reconciled_at_ms > 0)
        .then_some(receipt)
}

fn gross_executable_return_percent(
    signed_quantity: f64,
    entry_price: f64,
    bid: f64,
    ask: f64,
) -> Option<f64> {
    if !signed_quantity.is_finite()
        || signed_quantity.abs() <= f64::EPSILON
        || !entry_price.is_finite()
        || entry_price <= 0.0
        || !bid.is_finite()
        || bid <= 0.0
        || !ask.is_finite()
        || ask < bid
    {
        return None;
    }
    let value = if signed_quantity > 0.0 {
        (bid / entry_price - 1.0) * 100.0
    } else {
        (entry_price / ask - 1.0) * 100.0
    };
    value.is_finite().then_some(value)
}

fn quote_source_event_identity<'a>(
    quote_source_system: Option<&'a str>,
    quote_source_epoch: Option<&'a str>,
    quote_source_cursor: Option<u64>,
    quote_source_record_id: Option<&'a str>,
) -> Option<(&'a str, &'a str, u64, &'a str)> {
    let system = quote_source_system.filter(|value| !value.trim().is_empty())?;
    let epoch = quote_source_epoch.filter(|value| !value.trim().is_empty())?;
    let cursor = quote_source_cursor.filter(|cursor| *cursor > 0)?;
    let record_id = quote_source_record_id.filter(|value| !value.trim().is_empty())?;
    Some((system, epoch, cursor, record_id))
}

fn record_event_driven_gross_excursion(
    position: &mut TraderPosition,
    observed_at_ms: u64,
    return_percent: Option<f64>,
    quote_identity: Option<(&str, &str, u64, &str)>,
    freshness_complete: bool,
) -> bool {
    if position.excursion_continuity_uncertain {
        position.excursion_continuity_complete = false;
    }
    let quote_identity_complete = quote_identity.is_some();
    if let Some(value) = return_percent.filter(|value| value.is_finite()) {
        if position
            .running_mfe_percent
            .is_none_or(|prior| value > prior)
        {
            position.running_mfe_percent = Some(value);
            position.running_mfe_at_ms = Some(observed_at_ms);
        }
        if position
            .running_mae_percent
            .is_none_or(|prior| value < prior)
        {
            position.running_mae_percent = Some(value);
            position.running_mae_at_ms = Some(observed_at_ms);
        }
    }
    let Some((system, epoch, cursor, record_id)) = quote_identity else {
        position.excursion_continuity_complete = false;
        return false;
    };
    if position.last_mark_source_system.as_deref() == Some(system)
        && position.last_mark_source_epoch.as_deref() == Some(epoch)
        && position.last_mark_source_cursor == Some(cursor)
        && position.last_mark_source_record_id.as_deref() == Some(record_id)
    {
        return false;
    }
    let source_identity_continuity_complete = match (
        position.last_mark_source_system.as_deref(),
        position.last_mark_source_epoch.as_deref(),
        position.last_mark_source_cursor,
    ) {
        (None, None, None) => true,
        (Some(previous_system), Some(previous_epoch), Some(previous_cursor))
            if previous_system == system && previous_epoch == epoch =>
        {
            cursor > previous_cursor
        }
        _ => false,
    };
    let first_event = position.last_mark_timestamp_ms.is_none();
    let cadence_complete = if let Some(previous_timestamp) = position.last_mark_timestamp_ms {
        let gap_ms = observed_at_ms.saturating_sub(previous_timestamp);
        observed_at_ms > previous_timestamp && gap_ms <= RUNNING_EXCURSION_MAX_GAP_MS
    } else {
        position.entry_timestamp_ms > 0
            && observed_at_ms >= position.entry_timestamp_ms
            && observed_at_ms.saturating_sub(position.entry_timestamp_ms)
                <= RUNNING_EXCURSION_MAX_GAP_MS
    };
    let event_has_return = return_percent.is_some_and(f64::is_finite);
    if !quote_identity_complete
        || !source_identity_continuity_complete
        || !freshness_complete
        || !event_has_return
        || !cadence_complete
    {
        position.excursion_continuity_complete = false;
    } else if first_event && !position.excursion_continuity_uncertain {
        position.excursion_continuity_complete = true;
    }
    position.last_mark_source_system = Some(system.to_owned());
    position.last_mark_source_epoch = Some(epoch.to_owned());
    position.last_mark_source_cursor = Some(cursor);
    position.last_mark_source_record_id = Some(record_id.to_owned());
    position.last_mark_timestamp_ms = Some(observed_at_ms);
    true
}

#[derive(Clone, Copy, Debug, Default)]
struct ExcursionMarkUpdate {
    changed: bool,
    new_source_event: bool,
}

fn record_running_excursion_mark(
    position: &mut TraderPosition,
    observed_at_ms: u64,
    bid: f64,
    ask: f64,
    source_updated_at_ms: Option<u64>,
    freshness_contract_version: Option<u16>,
    freshness_max_age_ms: Option<u64>,
    source_fresh: Option<bool>,
    quote_source_system: Option<&str>,
    quote_source_epoch: Option<&str>,
    quote_source_cursor: Option<u64>,
    quote_source_record_id: Option<&str>,
    _fee_schedule_reference: Option<serde_json::Value>,
) -> ExcursionMarkUpdate {
    // Maintain only the operational running MFE/MAE extrema. Never retain
    // market observations, sample sequences or replay evidence in AutoTrader.
    let Some(value) = (source_fresh == Some(true))
        .then(|| {
            gross_executable_return_percent(
                position.quantity,
                position.average_entry_price,
                bid,
                ask,
            )
        })
        .flatten()
    else {
        let changed = position.excursion_continuity_complete;
        position.excursion_continuity_complete = false;
        return ExcursionMarkUpdate {
            changed,
            new_source_event: false,
        };
    };
    let freshness_complete = source_fresh == Some(true)
        && freshness_contract_version == Some(1)
        && source_updated_at_ms.is_some_and(|updated_at| {
            updated_at <= observed_at_ms
                && freshness_max_age_ms
                    .is_some_and(|max_age| observed_at_ms.saturating_sub(updated_at) <= max_age)
        });
    let identity = quote_source_event_identity(
        quote_source_system,
        quote_source_epoch,
        quote_source_cursor,
        quote_source_record_id,
    );
    let prior_mfe = position.running_mfe_percent;
    let prior_mae = position.running_mae_percent;
    let was_complete = position.excursion_continuity_complete;
    let new_source_event = record_event_driven_gross_excursion(
        position,
        observed_at_ms,
        Some(value),
        identity,
        freshness_complete,
    );
    let changed = prior_mfe != position.running_mfe_percent
        || prior_mae != position.running_mae_percent
        || was_complete != position.excursion_continuity_complete
        || new_source_event;
    ExcursionMarkUpdate {
        changed,
        new_source_event,
    }
}

fn entry_fill_identity_complete(position: &TraderPosition) -> bool {
    let unique_ids = position
        .entry_fill_ids
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let linked_fee_currencies = position
        .entry_fill_links
        .iter()
        .filter_map(|fill| fill.fee_currency.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let recorded_fee_currencies = position
        .entry_fee_currencies
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    !position.entry_fill_ids.is_empty()
        && unique_ids.len() == position.entry_fill_ids.len()
        && position.entry_fill_costs_complete
        && !position.entry_fee_currencies.is_empty()
        && linked_fee_currencies == recorded_fee_currencies
        && position.entry_fill_links.len() == position.entry_fill_ids.len()
        && position
            .entry_fill_ids
            .iter()
            .all(|fill_id| stable_pm_exit_fill_id(fill_id))
        && position.entry_fill_links.iter().all(|fill| {
            unique_ids.contains(&fill.fill_id)
                && !fill.client_order_id.trim().is_empty()
                && !fill.symbol.trim().is_empty()
                && matches!(fill.side.as_str(), "buy" | "sell")
                && fill.quantity.is_finite()
                && fill.quantity > 0.0
                && fill.execution_price.is_finite()
                && fill.execution_price > 0.0
                && fill.fee_known
                && fill.fee_amount.is_some_and(f64::is_finite)
                && fill
                    .fee_currency
                    .as_deref()
                    .is_some_and(|currency| !currency.trim().is_empty())
        })
}

fn running_excursion_evidence(
    position: &TraderPosition,
    exit_observed_at_ms: u64,
) -> serde_json::Value {
    let event_metrics_complete =
        position.excursion_continuity_complete && !position.excursion_continuity_uncertain;
    let identity = position.lifecycle_identity.as_ref();
    let identity_complete = identity.is_some_and(|identity| {
        identity.schema_version == 1
            && !identity.trade_id.trim().is_empty()
            && !identity.episode_id.trim().is_empty()
            && !identity.opportunity_id.trim().is_empty()
            && position.trade_id.as_deref() == Some(identity.trade_id.as_str())
            && entry_fill_identity_complete(position)
    });
    let mut missing_coverage = Vec::new();
    if !event_metrics_complete {
        missing_coverage.push(serde_json::json!("event_driven_excursion_incomplete"));
    }
    let continuity_complete = event_metrics_complete;
    if !identity_complete {
        missing_coverage.push(serde_json::json!(
            "position_trade_identity_or_entry_fills_missing"
        ));
    }
    let gross_mfe_at_ms = position.running_mfe_at_ms;
    let gross_mae_at_ms = position.running_mae_at_ms;
    let initial_risk_complete = position
        .initial_risk_reference
        .as_ref()
        .is_some_and(|risk| {
            risk.schema_version == 1
                && risk.status == "complete"
                && risk
                    .quote_amount
                    .is_some_and(|amount| amount.is_finite() && amount > 0.0)
                && risk
                    .quote_currency
                    .as_deref()
                    .is_some_and(|currency| !currency.is_empty())
                && !risk.fill_ids.is_empty()
        });
    let mut policy_evaluation_blockers = Vec::new();
    if !continuity_complete {
        policy_evaluation_blockers.push("running_excursion_source_coverage_incomplete");
    }
    if !identity_complete {
        policy_evaluation_blockers.push("position_trade_identity_or_entry_fills_missing");
    }
    if !initial_risk_complete {
        policy_evaluation_blockers.push("authoritative_initial_risk_missing_or_incomplete");
    }
    serde_json::json!({
        "schema_version": 1,
        "scope": "running_executable_excursion_summary",
        "complete": continuity_complete && identity_complete,
        "continuity_complete": continuity_complete,
        "restart_interrupted": position.excursion_continuity_uncertain,
        "identity_complete": identity_complete,
        "trade_id": position.trade_id,
        "source_episode_id": identity.map(|identity| &identity.episode_id),
        "opportunity_id": identity.map(|identity| &identity.opportunity_id),
        "gross_mfe_percent": position.running_mfe_percent,
        "gross_mae_percent": position.running_mae_percent,
        "gross_mfe_at_ms": gross_mfe_at_ms,
        "gross_mae_at_ms": gross_mae_at_ms,
        "time_to_gross_mfe_ms": gross_mfe_at_ms.filter(|timestamp| *timestamp >= position.entry_timestamp_ms).map(|timestamp| timestamp - position.entry_timestamp_ms),
        "time_to_gross_mae_ms": gross_mae_at_ms.filter(|timestamp| *timestamp >= position.entry_timestamp_ms).map(|timestamp| timestamp - position.entry_timestamp_ms),
        "observed_at_ms": exit_observed_at_ms,
        "initial_risk_complete": initial_risk_complete,
        "net_mfe_percent": serde_json::Value::Null,
        "net_mae_percent": serde_json::Value::Null,
        "net_status": "unavailable_without_path_dependent_fee_attribution",
        "missing_reasons": missing_coverage,
        "policy_evaluation_eligible": false,
        "policy_evaluation_blockers": policy_evaluation_blockers,
    })
}

fn stable_pm_exit_fill_id(value: &str) -> bool {
    value
        .strip_prefix("pm-fill:v1:")
        .and_then(|identity| identity.split_once(':'))
        .is_some_and(|(epoch, sequence)| {
            !epoch.trim().is_empty() && sequence.parse::<u64>().is_ok()
        })
}

fn realized_r_evidence(
    position: &TraderPosition,
    symbol: &str,
    trade_closed: bool,
    cumulative_realized_pnl: f64,
    fee_currency: Option<&str>,
    fee_coverage_complete: bool,
) -> serde_json::Value {
    let expected_quote = symbol
        .split_once('-')
        .map(|(_, quote)| quote)
        .filter(|quote| !quote.trim().is_empty());
    let reference = position.initial_risk_reference.as_ref();
    let quote_amount = reference
        .and_then(|reference| reference.quote_amount)
        .filter(|amount| amount.is_finite() && *amount > 0.0);
    let quote_currency = reference.and_then(|reference| reference.quote_currency.as_deref());
    let identity_complete = position
        .lifecycle_identity
        .as_ref()
        .is_some_and(|identity| {
            identity.schema_version == 1
                && !identity.episode_id.trim().is_empty()
                && !identity.opportunity_id.trim().is_empty()
                && position.trade_id.as_deref() == Some(identity.trade_id.as_str())
        });
    let eligible = trade_closed
        && cumulative_realized_pnl.is_finite()
        && fee_coverage_complete
        && fee_currency == expected_quote
        && identity_complete
        && reference.is_some_and(|reference| {
            reference.schema_version == 1
                && reference.status == "complete"
                && quote_amount.is_some()
                && expected_quote.is_some()
                && quote_currency == expected_quote
                && !reference.fill_ids.is_empty()
                && reference
                    .fill_ids
                    .iter()
                    .all(|fill_id| position.entry_fill_ids.contains(fill_id))
                && reference.fill_ids.len() == position.entry_fill_ids.len()
                && entry_fill_identity_complete(position)
        });
    let mut missing_coverage = Vec::new();
    if !trade_closed {
        missing_coverage.push("trade_not_closed");
    } else {
        if !identity_complete {
            missing_coverage.push("canonical_trade_episode_identity_missing_or_mismatched");
        }
        if !fee_coverage_complete || fee_currency != expected_quote {
            missing_coverage.push("known_quote_currency_entry_exit_fees_incomplete");
        }
        if !reference.is_some_and(|reference| {
            reference.schema_version == 1
                && reference.status == "complete"
                && quote_amount.is_some()
                && quote_currency == expected_quote
                && !reference.fill_ids.is_empty()
                && reference.fill_ids.len() == position.entry_fill_ids.len()
                && reference
                    .fill_ids
                    .iter()
                    .all(|fill_id| position.entry_fill_ids.contains(fill_id))
                && entry_fill_identity_complete(position)
        }) {
            missing_coverage
                .push("authoritative_initial_risk_or_entry_fills_missing_or_mismatched");
        }
    }
    serde_json::json!({
        "schema_version": 1,
        "status": if eligible { "complete" } else if trade_closed { "unavailable" } else { "not_closed" },
        "net_realized_r_multiple": if eligible { Some(cumulative_realized_pnl / quote_amount.unwrap()) } else { None },
        "cumulative_realized_pnl_quote": trade_closed.then_some(cumulative_realized_pnl),
        "initial_risk_quote_amount": quote_amount,
        "quote_currency": quote_currency,
        "expected_quote_currency": expected_quote,
        "fee_coverage_complete": fee_coverage_complete,
        "fee_currency": fee_currency,
        "identity_complete": identity_complete,
        "initial_risk_fill_ids": reference.map(|reference| &reference.fill_ids),
        "missing_coverage": missing_coverage,
    })
}

fn exit_fill_lineage_evidence(
    response: &serde_json::Value,
    expected_client_order_id: Option<&str>,
    expected_symbol: &str,
    expected_side: &str,
) -> serde_json::Value {
    let reported_filled = response["filled_quantity"].as_f64().unwrap_or(f64::NAN);
    let fills = response["fill_evidence"].as_array();
    if reported_filled.is_finite()
        && reported_filled <= 1e-12
        && fills.is_none_or(|rows| rows.is_empty())
    {
        return serde_json::json!({
            "schema_version": 1,
            "expected_client_order_id": expected_client_order_id,
            "expected_symbol": expected_symbol,
            "expected_side": expected_side,
            "coverage_status": "not_applicable",
            "fee_coverage_status": "not_applicable",
            "fill_lineage_complete": true,
            "fees_complete": true,
            "complete": true,
            "exit_fill_ids": [],
            "fills": [],
            "missing_coverage": [],
        });
    }

    let mut missing = Vec::new();
    let expected_client_order_id =
        expected_client_order_id.filter(|value| !value.trim().is_empty());
    if expected_client_order_id.is_none() {
        missing.push("exit_client_order_id_missing");
    }
    let mut output_fills = Vec::new();
    let mut exit_fill_ids = Vec::new();
    let mut seen_fill_ids = std::collections::BTreeSet::new();
    let mut filled_quantity = 0.0;
    let mut known_fee_total = 0.0;
    let mut all_order_links_valid = expected_client_order_id.is_some();
    let mut all_fill_ids_valid = true;
    let mut all_fees_complete = response["fee_complete"].as_bool() == Some(true);
    if !all_fees_complete {
        missing.push("response_fee_completeness_false_or_missing");
    }

    let Some(fills) = fills else {
        missing.push("exit_fill_evidence_missing");
        return serde_json::json!({
            "schema_version": 1,
            "expected_client_order_id": expected_client_order_id,
            "expected_symbol": expected_symbol,
            "expected_side": expected_side,
            "coverage_status": "missing",
            "fee_coverage_status": "missing",
            "fill_lineage_complete": false,
            "fees_complete": false,
            "complete": false,
            "exit_fill_ids": [],
            "fills": [],
            "missing_coverage": missing,
        });
    };
    if fills.is_empty() {
        missing.push("exit_fill_evidence_empty_for_filled_order");
    }

    for fill in fills {
        let fill_id = fill["fill_id"].as_str();
        let valid_fill_id = fill_id.is_some_and(stable_pm_exit_fill_id);
        if !valid_fill_id {
            all_fill_ids_valid = false;
            missing.push("exit_fill_id_missing_or_unsupported");
        }
        let unique_fill_id = fill_id.is_some_and(|id| seen_fill_ids.insert(id.to_owned()));
        if valid_fill_id && !unique_fill_id {
            all_fill_ids_valid = false;
            missing.push("exit_fill_id_duplicate");
        }
        let parent_order_id = fill["parent_order_id"].as_str();
        let client_order_id = fill["client_order_id"].as_str();
        let order_link_valid = expected_client_order_id.is_some_and(|expected| {
            parent_order_id == Some(expected) && client_order_id == Some(expected)
        });
        let market_identity_valid = fill["symbol"].as_str() == Some(expected_symbol)
            && fill["side"].as_str() == Some(expected_side);
        if !order_link_valid {
            all_order_links_valid = false;
            missing.push("exit_fill_order_identity_missing_or_mismatched");
        }
        if !market_identity_valid {
            all_order_links_valid = false;
            missing.push("exit_fill_symbol_or_side_mismatched");
        }
        if order_link_valid && market_identity_valid && valid_fill_id && unique_fill_id {
            exit_fill_ids.push(fill_id.unwrap().to_owned());
        }

        let quantity = fill["quantity"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0);
        let execution_price = fill["execution_price"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0);
        if let Some(quantity) = quantity {
            filled_quantity += quantity;
        } else {
            missing.push("exit_fill_quantity_missing_or_invalid");
        }
        if execution_price.is_none() {
            missing.push("exit_fill_execution_price_missing_or_invalid");
        }

        let raw_fee = fill["fee"].as_f64().filter(|value| value.is_finite());
        let fee_known = fill["fee_known"].as_bool() == Some(true) && raw_fee.is_some();
        let fee_currency = fill["fee_currency"]
            .as_str()
            .filter(|value| !value.trim().is_empty());
        let fee_currency_known = fee_currency.is_some();
        if fee_known {
            known_fee_total += raw_fee.unwrap().abs();
        }
        if !fee_known || !fee_currency_known {
            all_fees_complete = false;
            missing.push(if fee_known {
                "exit_fill_fee_currency_missing"
            } else {
                "exit_fill_fee_amount_unknown"
            });
        }
        let fee_status = match (fee_known, fee_currency_known) {
            (true, true) => "known",
            (true, false) => "currency_unknown",
            _ => "unknown",
        };
        output_fills.push(serde_json::json!({
            "pm_trade_id": fill["id"],
            "fill_id": fill_id,
            "parent_order_id": parent_order_id,
            "client_order_id": client_order_id,
            "symbol": fill["symbol"],
            "side": fill["side"],
            "order_link_status": if order_link_valid && market_identity_valid { "linked" } else { "mismatched" },
            "quantity": quantity,
            "execution_price": execution_price,
            "timestamp_ms": fill["timestamp"],
            "decision_timestamp_ms": fill["decision_timestamp"],
            "decision_price": fill["decision_price"],
            "decision_mid_price": fill["decision_mid_price"],
            "slippage": fill["slippage"],
            "slippage_bps": fill["slippage_bps"],
            "fee_known": fee_known,
            "fee_amount": fee_known.then_some(raw_fee).flatten(),
            "fee_currency": fee_currency,
            "fee_currency_known": fee_currency_known,
            "fee_status": fee_status,
            "paper_exchange_fee_amount": fill["paper_exchange_fee_amount"],
            "paper_exchange_fee_currency": fill["paper_exchange_fee_currency"],
            "paper_exchange_fee_schedule_id": fill["paper_exchange_fee_schedule_id"],
            "paper_exchange_fee_schedule_version": fill["paper_exchange_fee_schedule_version"],
            "paper_exchange_fee_order_class": fill["paper_exchange_fee_order_class"],
            "paper_exchange_fee_schedule_evidence": fill["paper_exchange_fee_schedule_evidence"],
        }));
    }

    let quantity_matches = reported_filled.is_finite()
        && reported_filled >= 0.0
        && (filled_quantity - reported_filled).abs()
            <= 1e-9 * filled_quantity.abs().max(reported_filled.abs()).max(1.0);
    if !quantity_matches {
        missing.push("exit_fill_quantity_does_not_match_response");
    }
    let reported_fee = response["estimated_fee"]
        .as_f64()
        .filter(|value| value.is_finite())
        .map(f64::abs);
    let fee_total_matches = reported_fee.is_some_and(|reported| {
        (known_fee_total - reported).abs()
            <= 1e-9 * known_fee_total.abs().max(reported.abs()).max(1.0)
    });
    if !fee_total_matches {
        all_fees_complete = false;
        missing.push("per_fill_fee_total_does_not_match_response");
    }
    let fill_lineage_complete = all_order_links_valid && all_fill_ids_valid && quantity_matches;
    let fees_complete = all_fees_complete && fill_lineage_complete;
    let coverage_status = if fills.is_empty() {
        "missing"
    } else if fill_lineage_complete {
        "complete"
    } else {
        "incomplete"
    };
    let fee_coverage_status = if fills.is_empty() {
        "missing"
    } else if fees_complete {
        "complete"
    } else {
        "incomplete"
    };
    serde_json::json!({
        "schema_version": 1,
        "expected_client_order_id": expected_client_order_id,
        "expected_symbol": expected_symbol,
        "expected_side": expected_side,
        "coverage_status": coverage_status,
        "fee_coverage_status": fee_coverage_status,
        "fill_lineage_complete": fill_lineage_complete,
        "fees_complete": fees_complete,
        "complete": fill_lineage_complete && fees_complete,
        "reported_filled_quantity": reported_filled.is_finite().then_some(reported_filled),
        "fill_evidence_quantity": filled_quantity,
        "reported_estimated_fee": reported_fee,
        "known_fee_amount_abs_total": known_fee_total,
        "fee_total_matches": fee_total_matches,
        "exit_fill_ids": exit_fill_ids,
        "fills": output_fills,
        "missing_coverage": missing,
    })
}

fn position_exit_audit_payload(
    decision_id: &str,
    observed_at: u64,
    submitted_at: u64,
    symbol: &str,
    reason: &str,
    side: &str,
    order_type: &str,
    response: &serde_json::Value,
    expected_client_order_id: Option<&str>,
    lifecycle_identity: Option<&CanonicalLifecycleIdentity>,
    position: &TraderPosition,
    quantity: f64,
    filled: f64,
    average_price: Option<f64>,
    fee: f64,
    realized_pnl: f64,
    entry_notional: f64,
    return_fraction: f64,
    bid: f64,
    ask: f64,
    submit_response_ms: f64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    exit_decision_context: &serde_json::Value,
) -> serde_json::Value {
    let mid = bid + (ask - bid) * 0.5;
    let exit_fill_evidence =
        exit_fill_lineage_evidence(response, expected_client_order_id, symbol, side);
    let trade_id = lifecycle_identity
        .map(|identity| identity.trade_id.as_str())
        .or(position.trade_id.as_deref())
        .unwrap_or(decision_id);
    let canonical_identity_status = match lifecycle_identity {
        None => "missing",
        Some(identity)
            if identity.schema_version == 1
                && !identity.episode_id.trim().is_empty()
                && !identity.opportunity_id.trim().is_empty()
                && position.trade_id.as_deref() == Some(identity.trade_id.as_str()) =>
        {
            "complete"
        }
        Some(_) => "mismatched",
    };
    let lineage_status = if canonical_identity_status == "complete"
        && entry_fill_identity_complete(position)
        && exit_fill_evidence["complete"].as_bool() == Some(true)
    {
        "complete"
    } else {
        "NeedsAudit"
    };
    let mut payload = serde_json::json!({
        "record_schema_version": 2,
        "decision_id": decision_id,
        "trade_id": trade_id,
        "canonical_lifecycle_identity": lifecycle_identity,
        "canonical_identity_status": canonical_identity_status,
        "lineage_status": lineage_status,
        "exit_client_order_id": expected_client_order_id,
        "exit_fill_evidence": exit_fill_evidence,
        "trade_closed": filled + 1e-12 >= quantity,
        "strategy": position.strategy,
        "stage": format!("exit:{submitted_at}"),
        "timestamp": observed_at,
        "symbol": symbol,
        "status": exit_fill_status(filled, quantity),
        "reason": reason,
        "exit_order_type": order_type,
        "exit_order_quantity": quantity,
        "exit_filled_quantity": filled,
        "exit_average_price": average_price,
        "exit_fees": fee,
        "realized_pnl": realized_pnl,
        "execution_response": response,
        "net_return_percent": (entry_notional > 0.0).then_some(realized_pnl / entry_notional * 100.0),
        "side": side,
        "decision_mid_price": mid,
        "submitted_at": submitted_at,
        "response_received_at": observed_at,
        "submit_response_ms": submit_response_ms,
        "fill_rate": (quantity > 0.0).then_some((filled / quantity).clamp(0.0, 1.0)),
        "implementation_shortfall_bps": average_price.map(|price| if side == "buy" { (price / mid - 1.0) * 10_000.0 } else { (1.0 - price / mid) * 10_000.0 }),
        "fee_bps": (filled > 0.0).then_some(fee / (filled * mid) * 10_000.0),
        "exit_bid": bid,
        "exit_ask": ask,
        "effective_stop_loss_percent": stop_loss_percent,
        "effective_take_profit_percent": take_profit_percent,
        "exit_parameter_provenance": position.exit_parameter_provenance,
        "selected_stop_loss_percent": position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|provenance| provenance["stop_loss"]["selected_percent"].as_f64()),
        "selected_take_profit_percent": position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|provenance| provenance["take_profit"]["selected_percent"].as_f64()),
    });
    let trade_closed = filled + 1e-12 >= quantity;
    let exit_fee_currencies = response["fill_evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|fill| fill["fee_currency"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let fee_currency = (position.entry_fee_currencies.len() == 1
        && exit_fee_currencies.len() == 1
        && position.entry_fee_currencies[0].as_str()
            == *exit_fee_currencies.iter().next().unwrap())
    .then(|| position.entry_fee_currencies[0].as_str());
    payload["realized_r_evidence"] = realized_r_evidence(
        position,
        symbol,
        trade_closed,
        position.realized_pnl + realized_pnl,
        fee_currency,
        exit_fill_evidence["fees_complete"].as_bool() == Some(true)
            && response["fee_complete"].as_bool() == Some(true),
    );
    let identity = position.lifecycle_identity.as_ref();
    payload["running_excursion_evidence"] = running_excursion_evidence(position, observed_at);
    let entry_fill_links_full = serde_json::json!(position.entry_fill_links);
    let realized_net_pnl_at_close = position.realized_pnl + realized_pnl;
    let actual_entry_notional = position.initial_entry_notional;
    payload["realized_net_pnl_quote"] = serde_json::json!(realized_net_pnl_at_close);
    payload["realized_net_return_percent"] = serde_json::json!(
        (actual_entry_notional.is_finite() && actual_entry_notional > 0.0)
            .then_some(realized_net_pnl_at_close / actual_entry_notional * 100.0)
    );
    payload["entry_context"] = serde_json::json!({
        "trade_id": trade_id,
        "strategy_decision": position.strategy_decision,
        "average_price": position.average_entry_price,
        "fees": position.entry_fees,
        "initial_entry_notional": position.initial_entry_notional,
        "total_entry_fees_paid": position.total_entry_fees_paid,
        "total_fees_paid": position.total_fees_paid + fee,
        "learning_context": position.entry_context,
        "timestamp_ms": position.entry_timestamp_ms,
        "duration_ms": (position.entry_timestamp_ms > 0).then_some(observed_at.saturating_sub(position.entry_timestamp_ms)),
        "quantity": position.quantity.abs(),
        "entry_fill_ids": position.entry_fill_ids,
        "entry_fill_links": entry_fill_links_full,
        "entry_fee_currencies": position.entry_fee_currencies,
        "entry_fill_costs_complete": position.entry_fill_costs_complete,
        "initial_risk_reference": position.initial_risk_reference,
        "exit_parameter_provenance": position.exit_parameter_provenance,
        "lifecycle_identity": lifecycle_identity.or(position.lifecycle_identity.as_ref()),
    });
    payload["exit_decision_context"] = exit_decision_context.clone();
    payload["exit_rule_trace"] = serde_json::json!({
        "reason": reason,
        "net_open_pnl": return_fraction * entry_notional,
        "net_return_fraction": return_fraction,
        "stop_loss_percent": stop_loss_percent,
        "take_profit_percent": take_profit_percent,
        "entry_notional": entry_notional,
        "entry_average_price": position.average_entry_price,
        "entry_fees": position.entry_fees,
        "observed_bid": bid,
        "observed_ask": ask,
    });
    let protection = profit_protection_parameters(position);
    payload["exit_rule_trace"]["profit_protection"] = serde_json::json!({
        "activation_percent": protection.activation_percent,
        "giveback_percent": protection.giveback_percent,
        "minimum_lock_percent": protection.minimum_lock_percent,
        "peak_return_percent": position.profit_protection_peak_return_percent,
        "triggered": reason == "profit-protection",
        "learning_profile_id": position.strategy_decision.as_ref()
            .and_then(|decision| decision.get("learning_profile_id")),
        "learning_profile_version": position.strategy_decision.as_ref()
            .and_then(|decision| decision.get("learning_profile_version")),
        "learned_exit_protection_policy": position.strategy_decision.as_ref()
            .and_then(|decision| decision.get("learned_exit_protection_policy")),
    });
    payload
}

fn queue_post_exit_observation(
    settings: &mut Settings,
    payload: &serde_json::Value,
    now: u64,
) -> Option<String> {
    let reason = payload["reason"].as_str().unwrap_or_default();
    // Every terminal exit starts the same independent post-exit observation
    // lifecycle, including manual and strategy-managed reasons. Partial fills
    // remain open positions and therefore do not enqueue a closed-path job.
    if payload["trade_closed"].as_bool() != Some(true) {
        return None;
    }
    let Some(exit_price) = payload["exit_average_price"]
        .as_f64()
        .filter(|value| *value > 0.0)
    else {
        return None;
    };
    // A lifecycle identity marked complete is the authoritative key for path
    // retention. Do not let a decision ID alias the canonical trade's path.
    let payload_trade_id = payload["trade_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty());
    let lifecycle_trade_id = payload["canonical_lifecycle_identity"]["trade_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty());
    let trade_id = if payload["canonical_identity_status"].as_str() == Some("complete")
        && payload["canonical_lifecycle_identity"]["schema_version"].as_u64() == Some(1)
    {
        let Some(lifecycle_trade_id) = lifecycle_trade_id else {
            return None;
        };
        lifecycle_trade_id
    } else if let Some(payload_trade_id) = payload_trade_id {
        payload_trade_id
    } else {
        return None;
    };
    let direction = if payload["side"].as_str() == Some("sell") {
        1.0
    } else {
        -1.0
    };
    let strategy_horizon_ms =
        payload["exit_parameter_provenance"]["maximum_holding_duration"]["effective_ms"]
            .as_u64()
            .zip(payload["entry_context"]["timestamp_ms"].as_u64())
            .map(|(maximum_hold_ms, entry_at_ms)| {
                maximum_hold_ms.saturating_sub(now.saturating_sub(entry_at_ms))
            })
            .unwrap_or(0);
    let target_horizon_ms = POST_EXIT_OBSERVATION_HORIZON_MS
        .max(strategy_horizon_ms)
        .min(30 * 24 * 60 * 60 * 1_000);
    let event_id = format!("exit-timing:{trade_id}");
    if settings
        .post_exit_observations
        .iter()
        .any(|item| item["event_id"] == event_id)
    {
        return Some(event_id);
    }
    settings.post_exit_observations.push(serde_json::json!({
        "event_id": event_id.clone(),
        "decision_id": payload["decision_id"],
        "trade_id": trade_id,
        "entry_timestamp_ms": payload["entry_context"]["timestamp_ms"],
        "symbol": payload["symbol"],
        "strategy": payload["strategy"],
        "reason": reason,
        "side": payload["side"],
        "direction": direction,
        "exit_price": exit_price,
        "exit_return_percent": payload["net_return_percent"],
        "exit_fees": payload["exit_fees"],
        "exit_filled_quantity": payload["exit_filled_quantity"],
        "effective_stop_loss_percent": payload["effective_stop_loss_percent"],
        "effective_take_profit_percent": payload["effective_take_profit_percent"],
        "running_excursion_evidence": payload["running_excursion_evidence"],
        "exit_fill_evidence": payload["exit_fill_evidence"],
        "realized_r_evidence": payload["realized_r_evidence"],
        "canonical_lifecycle_identity": payload["canonical_lifecycle_identity"],
        "exit_parameter_provenance": payload["exit_parameter_provenance"],
        "canonical_identity_status": payload["canonical_identity_status"],
        "lineage_status": payload["lineage_status"],
        "independent_reconciliation": payload["independent_reconciliation"],
        "exit_timestamp_ms": now,
        "observe_at_ms": now.saturating_add(target_horizon_ms),
        "horizon_source": if target_horizon_ms > POST_EXIT_OBSERVATION_HORIZON_MS { "remaining_strategy_holding_horizon" } else { "minimum_sixty_minute_horizon" },
        "original_entry_notional": payload["entry_context"]["initial_entry_notional"],
        "realized_net_pnl_at_close": payload["realized_net_pnl_quote"],
        "realized_gross_pnl_at_close": payload["realized_net_pnl_quote"].as_f64()
            .zip(payload["entry_context"]["total_fees_paid"].as_f64())
            .map(|(net, fees)| net + fees),
        "total_fees_at_close": payload["entry_context"]["total_fees_paid"],
        "entry_context": payload["entry_context"],
        "strategy_decision": payload["entry_context"]["strategy_decision"],
        "learning_context": payload["entry_context"]["learning_context"]
    }));
    Some(event_id)
}

async fn durably_checkpoint_post_exit_observation(state: &AutoTraderState, event_id: &str) {
    if let Err(error) = persist_settings_snapshot_durable(state).await {
        // The fill/close is already authoritative. Keep the in-memory tracker
        // queued for the normal coalescing writer and fail What-if closed until
        // its durable sample rows exist; never roll back the completed trade.
        crate::service_log!(
            "ERROR",
            "Could not durably checkpoint post-exit tracker {event_id}; tracker retained for retry: {}",
            error.1
        );
    }
}

fn exit_fill_status(filled: f64, quantity: f64) -> &'static str {
    if filled + 1e-12 >= quantity {
        "filled"
    } else if filled > 0.0 {
        "partially_filled_closed"
    } else {
        "expired_or_cancelled"
    }
}

fn new_position_exit_order(
    timestamp: u64,
    symbol: &str,
    side: &str,
    reason: &str,
    position: &TraderPosition,
    quantity: f64,
    notional: f64,
) -> TraderOrder {
    let scout_assignment = position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("scout_execution_assignment"))
        .cloned();
    let revalidation_snapshot = scout_assignment.as_ref().and_then(|assignment| {
        Some(RestingOrderRevalidationSnapshot {
            symbol: symbol.to_owned(),
            strategy: position.strategy.as_deref()?.to_owned(),
            direction: assignment["direction"].as_str()?.to_owned(),
            signal_timestamp_ms: assignment["source_signal"]["timestamp"].as_u64()?,
            opportunity_id: position
                .lifecycle_identity
                .as_ref()
                .map(|identity| identity.opportunity_id.clone()),
            profile_id: assignment["profile_id"].as_str().map(str::to_owned),
            profile_version: assignment["profile_version"].as_u64(),
            execution_profile_id: Some("scout-paper-arm-exit:v1".into()),
            execution_profile_version: Some(1),
            parameter_hash: assignment["profile_id"].as_str().map(str::to_owned),
            event_identity_version: None,
            event_id: assignment["source_insight_event_id"]
                .as_str()
                .map(str::to_owned),
            episode_id: None,
            submission_request: None,
            submission_recovery_context: Some(serde_json::json!({
                "schema_version":1,
                "signal":{"strategy_decision":{"scout_execution_assignment":assignment}}
            })),
        })
    });
    TraderOrder {
        timestamp,
        triggered_at: None,
        symbol: symbol.to_owned(),
        side: side.to_owned(),
        order_type: if position.exploratory && matches!(reason, "take-profit" | "profit-protection")
        {
            "PostOnlyLimit · exit".into()
        } else {
            "Ioc".into()
        },
        purpose: reason.into(),
        exploratory: position.exploratory,
        strategy: Some(
            position
                .strategy
                .clone()
                .unwrap_or_else(|| "unattributed".into()),
        ),
        // Link the protective exit to the decision that opened this position.
        decision_id: position.entry_decision_id.clone(),
        revalidation_snapshot,
        strength: 0.0,
        ioc_fallback_for: None,
        quantity,
        filled_quantity: 0.0,
        fill_rate: 0.0,
        average_price: None,
        fees_paid: 0.0,
        reserved_notional: notional,
        execution_order_id: None,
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
        target_price: None,
        horizon_take_profit_percent: None,
        limit_to_mid_bps: None,
        limit_to_crossing_quote_bps: None,
        expires_at: None,
        failure_reason: None,
        stage_timings_ms: BTreeMap::new(),
        status: "submitting".into(),
        realized_pnl: 0.0,
        strategy_realized_pnl: None,
        strategy_realized_pnl_today: None,
        strategy_realized_pnl_day: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_driven_gross_excursion_uses_executable_side_for_long_and_short() {
        assert!(
            (gross_executable_return_percent(1.0, 100.0, 103.0, 104.0).unwrap() - 3.0).abs()
                < 1e-12
        );
        assert!(
            (gross_executable_return_percent(-1.0, 100.0, 96.0, 97.0).unwrap()
                - (100.0 / 97.0 - 1.0) * 100.0)
                .abs()
                < 1e-12
        );
        assert_eq!(
            gross_executable_return_percent(1.0, 0.0, 103.0, 104.0),
            None
        );
    }

    #[test]
    fn event_driven_excursion_aggregates_monotonically_and_fails_closed_on_gap_or_identity() {
        let mut position = TraderPosition {
            entry_timestamp_ms: 1_000,
            ..TraderPosition::default()
        };
        let identity = |cursor: u64| {
            let record = match cursor {
                1 => "quote-1",
                2 => "quote-2",
                _ => "quote-3",
            };
            quote_source_event_identity(
                Some("paper_exchange"),
                Some("epoch-1"),
                Some(cursor),
                Some(record),
            )
        };
        assert!(record_event_driven_gross_excursion(
            &mut position,
            2_000,
            Some(1.0),
            identity(1),
            true
        ));
        assert!(!record_event_driven_gross_excursion(
            &mut position,
            2_100,
            Some(0.5),
            identity(1),
            true
        ));
        assert!(record_event_driven_gross_excursion(
            &mut position,
            3_000,
            Some(-2.0),
            identity(2),
            true
        ));
        assert!(record_event_driven_gross_excursion(
            &mut position,
            5_000,
            Some(0.5),
            identity(3),
            true
        ));
        assert!(!record_event_driven_gross_excursion(
            &mut position,
            6_000,
            None,
            None,
            true
        ));
        assert_eq!(position.running_mfe_percent, Some(1.0));
        assert_eq!(position.running_mae_percent, Some(-2.0));
        assert_eq!(position.running_mfe_at_ms, Some(2_000));
        assert_eq!(position.running_mae_at_ms, Some(3_000));
        assert!(!position.excursion_continuity_complete);
    }

    #[test]
    fn event_driven_excursion_fails_closed_on_cursor_regression_within_source_epoch() {
        let mut position = TraderPosition {
            entry_timestamp_ms: 1_000,
            ..TraderPosition::default()
        };
        let identity = |cursor| {
            quote_source_event_identity(
                Some("paper_exchange.market_data_cache"),
                Some("market-epoch-1"),
                Some(cursor),
                Some(if cursor == 12 { "quote-12" } else { "quote-11" }),
            )
        };
        assert!(record_event_driven_gross_excursion(
            &mut position,
            2_000,
            Some(0.5),
            identity(12),
            true,
        ));
        assert!(position.excursion_continuity_complete);
        assert!(record_event_driven_gross_excursion(
            &mut position,
            3_000,
            Some(-1.0),
            identity(11),
            true,
        ));
        assert_eq!(position.last_mark_source_cursor, Some(11));
        assert!(!position.excursion_continuity_complete);
    }

    #[test]
    fn event_driven_extrema_continue_across_quote_cadence_changes() {
        let entry = 1_000_u64;
        let mut position = TraderPosition {
            entry_timestamp_ms: entry,
            ..TraderPosition::default()
        };
        let identity = quote_source_event_identity(
            Some("paper_exchange"),
            Some("epoch-1"),
            Some(10),
            Some("quote-10"),
        );
        assert!(record_event_driven_gross_excursion(
            &mut position,
            2_000,
            Some(1.25),
            identity,
            true
        ));
        assert_eq!(position.running_mfe_percent, Some(1.25));
    }

    #[test]
    fn position_exit_audit_includes_execution_and_entry_context() {
        let position = TraderPosition {
            quantity: 2.0,
            average_entry_price: 100.0,
            entry_fees: 0.2,
            trade_id: Some("trade-1".into()),
            lifecycle_identity: Some(CanonicalLifecycleIdentity {
                schema_version: 1,
                opportunity_id: "opportunity-1".into(),
                episode_id: "episode-1".into(),
                trade_id: "trade-1".into(),
                profile_id: Some("profile-1".into()),
                profile_hash: Some("sha256:profile-1".into()),
                profile_version: Some(1),
                execution_mode: "paper".into(),
                entry_policy: "strict".into(),
                structure_attribution: None,
                structure_policy_reference: None,
                source: "auto_trader_entry_reservation".into(),
            }),
            entry_timestamp_ms: 1_000,
            entry_fill_ids: vec!["pm-fill:v1:entry-1:1".into(), "pm-fill:v1:entry-1:2".into()],
            entry_fill_links: vec![
                PositionEntryFillLink {
                    fill_id: "pm-fill:v1:entry-1:1".into(),
                    client_order_id: "entry-order-1".into(),
                    symbol: "BTC-USDT".into(),
                    side: "buy".into(),
                    quantity: 1.0,
                    execution_price: 100.0,
                    timestamp_ms: Some(1_000),
                    fee_known: true,
                    fee_amount: Some(0.05),
                    fee_currency: Some("USDT".into()),
                    ..PositionEntryFillLink::default()
                },
                PositionEntryFillLink {
                    fill_id: "pm-fill:v1:entry-1:2".into(),
                    client_order_id: "entry-order-1".into(),
                    symbol: "BTC-USDT".into(),
                    side: "buy".into(),
                    quantity: 1.0,
                    execution_price: 100.0,
                    timestamp_ms: Some(1_100),
                    fee_known: true,
                    fee_amount: Some(0.05),
                    fee_currency: Some("USDT".into()),
                    ..PositionEntryFillLink::default()
                },
            ],
            entry_fee_currencies: vec!["USDT".into()],
            entry_fill_costs_complete: true,
            initial_risk_reference: Some(InitialRiskReference {
                schema_version: 1,
                quote_currency: Some("USDT".into()),
                stop_loss_percent: Some(0.5),
                quote_amount: Some(10.0),
                fill_ids: vec!["pm-fill:v1:entry-1:1".into(), "pm-fill:v1:entry-1:2".into()],
                status: "complete".into(),
            }),
            strategy_decision: Some(serde_json::json!({"strategy": "test"})),
            ..TraderPosition::default()
        };
        let payload = position_exit_audit_payload(
            "decision-1",
            2_000,
            1_800,
            "BTC-USDT",
            "take-profit",
            "sell",
            "PostOnlyLimit",
            &serde_json::json!({
                "filled_quantity":2.0,
                "estimated_fee":0.1,
                "fee_complete":true,
                "fill_evidence":[
                    {"id":"pm-row-1","fill_id":"pm-fill:v1:epoch-1:1",
                     "parent_order_id":"1800","client_order_id":"1800",
                     "symbol":"BTC-USDT","side":"sell",
                     "quantity":1.0,"execution_price":109.0,"fee":-0.05,
                     "fee_known":true,"fee_currency":"USDT"},
                    {"id":"pm-row-2","fill_id":"pm-fill:v1:epoch-1:2",
                     "parent_order_id":"1800","client_order_id":"1800",
                     "symbol":"BTC-USDT","side":"sell",
                     "quantity":1.0,"execution_price":110.0,"fee":-0.05,
                     "fee_known":true,"fee_currency":"USDT"}
                ]
            }),
            Some("1800"),
            position.lifecycle_identity.as_ref(),
            &position,
            2.0,
            2.0,
            Some(110.0),
            0.1,
            19.7,
            200.0,
            0.0985,
            109.0,
            111.0,
            2.0,
            5.0,
            10.0,
            &serde_json::json!({"signal_active": true}),
        );

        assert_eq!(payload["stage"], "exit:1800");
        assert_eq!(payload["status"], "filled");
        assert_eq!(payload["net_return_percent"], 9.85);
        assert_eq!(payload["entry_context"]["duration_ms"], 1_000);
        assert_eq!(
            payload["entry_context"]["entry_fill_links"][0]["timestamp_ms"],
            1_000
        );
        assert_eq!(
            payload["entry_context"]["entry_fill_links"][1]["timestamp_ms"],
            1_100
        );
        assert!(payload.get("price_path").is_none());
        assert!(payload.get("price_path_evidence").is_none());
        assert_eq!(
            payload["running_excursion_evidence"]["scope"],
            "running_executable_excursion_summary"
        );
        assert_eq!(payload["realized_r_evidence"]["status"], "complete");
        assert_eq!(
            payload["realized_r_evidence"]["net_realized_r_multiple"],
            1.97
        );
        let partial_r = realized_r_evidence(&position, "BTC-USDT", false, 10.0, Some("USDT"), true);
        assert_eq!(partial_r["status"], "not_closed");
        assert_eq!(
            partial_r["net_realized_r_multiple"],
            serde_json::Value::Null
        );
        let foreign_fee_r =
            realized_r_evidence(&position, "BTC-USDT", true, 19.7, Some("BNB"), true);
        assert_eq!(foreign_fee_r["status"], "unavailable");
        assert_eq!(
            foreign_fee_r["net_realized_r_multiple"],
            serde_json::Value::Null
        );
        assert_eq!(payload["exit_rule_trace"]["reason"], "take-profit");
        assert_eq!(payload["exit_order_type"], "PostOnlyLimit");
        assert_eq!(payload["exit_decision_context"]["signal_active"], true);
        assert_eq!(payload["trade_id"], "trade-1");
        assert_eq!(
            payload["canonical_lifecycle_identity"]["episode_id"],
            "episode-1"
        );
        assert_eq!(payload["canonical_identity_status"], "complete");
        assert_eq!(payload["lineage_status"], "complete");
        assert_eq!(payload["exit_fill_evidence"]["coverage_status"], "complete");
        assert_eq!(
            payload["exit_fill_evidence"]["fee_coverage_status"],
            "complete"
        );
        assert_eq!(
            payload["exit_fill_evidence"]["exit_fill_ids"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            payload["exit_fill_evidence"]["fills"][0]["fee_amount"],
            -0.05
        );
        assert_eq!(
            payload["exit_fill_evidence"]["fills"][0]["fee_currency"],
            "USDT"
        );
    }

    #[test]
    fn position_exit_audit_handles_zero_quantity_metrics() {
        let payload = position_exit_audit_payload(
            "decision-2",
            2,
            1,
            "ETH-USDT",
            "stop-loss",
            "buy",
            "Ioc",
            &serde_json::json!({
                "filled_quantity":0.0,
                "estimated_fee":0.0,
                "fee_complete":true,
                "fill_evidence":[]
            }),
            None,
            None,
            &TraderPosition::default(),
            0.0,
            0.0,
            None,
            0.0,
            0.0,
            0.0,
            0.0,
            99.0,
            101.0,
            0.0,
            5.0,
            10.0,
            &serde_json::Value::Null,
        );
        assert_eq!(payload["status"], "filled");
        assert_eq!(payload["fill_rate"], serde_json::Value::Null);
        assert_eq!(payload["net_return_percent"], serde_json::Value::Null);
        assert_eq!(payload["fee_bps"], serde_json::Value::Null);
        assert_eq!(
            payload["exit_fill_evidence"]["coverage_status"],
            "not_applicable"
        );
    }

    #[test]
    fn exit_fill_evidence_keeps_unknown_fees_null_and_rejects_mismatched_parent() {
        let response = serde_json::json!({
            "filled_quantity":2.0,
            "estimated_fee":0.04,
            "fee_complete":false,
            "fill_evidence":[
                {"id":"pm-row-1","fill_id":"pm-fill:v1:epoch-1:1",
                 "parent_order_id":"order-7","client_order_id":"order-7",
                 "symbol":"BTC-USDT","side":"sell",
                 "quantity":1.0,"execution_price":109.0,"fee":-0.05,
                 "fee_known":true,"fee_currency":"USDT"},
                {"id":"pm-row-2","fill_id":"pm-fill:v1:epoch-1:2",
                 "parent_order_id":"different-order","client_order_id":"order-7",
                 "symbol":"ETH-USDT","side":"buy",
                 "quantity":1.0,"execution_price":110.0,"fee":0.0,
                 "fee_known":false,"fee_currency":""}
            ]
        });
        let evidence = exit_fill_lineage_evidence(&response, Some("order-7"), "BTC-USDT", "sell");
        assert_eq!(evidence["coverage_status"], "incomplete");
        assert_eq!(evidence["fee_coverage_status"], "incomplete");
        assert_eq!(evidence["complete"], false);
        assert_eq!(
            evidence["exit_fill_ids"],
            serde_json::json!(["pm-fill:v1:epoch-1:1"])
        );
        assert_eq!(evidence["fills"][0]["fee_amount"], -0.05);
        assert_eq!(evidence["fills"][0]["fee_currency"], "USDT");
        assert_eq!(evidence["fills"][1]["fee_amount"], serde_json::Value::Null);
        assert_eq!(
            evidence["fills"][1]["fee_currency"],
            serde_json::Value::Null
        );
        assert_eq!(evidence["fills"][1]["fee_status"], "unknown");
        assert_eq!(evidence["fee_total_matches"], false);
        assert!(
            evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "exit_fill_order_identity_missing_or_mismatched")
        );
        assert!(
            evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "exit_fill_symbol_or_side_mismatched")
        );
        assert!(
            evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "per_fill_fee_total_does_not_match_response")
        );

        let missing = exit_fill_lineage_evidence(
            &serde_json::json!({"filled_quantity":1.0,"estimated_fee":0.0,"fee_complete":false}),
            Some("order-7"),
            "BTC-USDT",
            "sell",
        );
        assert_eq!(missing["coverage_status"], "missing");
        assert_eq!(missing["exit_fill_ids"], serde_json::json!([]));
    }

    #[test]
    fn known_fee_amount_without_currency_remains_unconvertible_and_incomplete() {
        let evidence = exit_fill_lineage_evidence(
            &serde_json::json!({
                "filled_quantity":1.0,
                "estimated_fee":0.05,
                "fee_complete":false,
                "fill_evidence":[{
                    "id":"pm-row-1","fill_id":"pm-fill:v1:epoch-1:1",
                    "parent_order_id":"order-7","client_order_id":"order-7",
                    "symbol":"BTC-USDT","side":"sell",
                    "quantity":1.0,"execution_price":109.0,"fee":-0.05,
                    "fee_known":true,"fee_currency":""
                }]
            }),
            Some("order-7"),
            "BTC-USDT",
            "sell",
        );
        assert_eq!(evidence["fees_complete"], false);
        assert_eq!(evidence["fills"][0]["fee_amount"], -0.05);
        assert_eq!(
            evidence["fills"][0]["fee_currency"],
            serde_json::Value::Null
        );
        assert_eq!(evidence["fills"][0]["fee_status"], "currency_unknown");
    }

    #[test]
    fn thesis_failure_exits_enter_the_existing_post_exit_counterfactual_loop() {
        let mut settings = Settings::default();
        let payload = serde_json::json!({
            "reason": "thesis-failure",
            "trade_closed": true,
            "exit_average_price": 99.5,
            "trade_id": "trade-early-exit",
            "decision_id": "decision-early-exit",
            "symbol": "BTC-USDT",
            "strategy": "live-momentum",
            // This fixture is a short position, so its closing order buys.
            "side": "buy",
            "exit_fees": 0.1,
            "exit_filled_quantity": 1.0,
            "effective_stop_loss_percent": 0.5,
            "effective_take_profit_percent": 0.8,
            "exit_fill_evidence": {"coverage_status":"complete", "exit_fill_ids":["pm-fill:v1:e:1"]},
            "canonical_lifecycle_identity": {"schema_version":1,"trade_id":"trade-early-exit"},
            "canonical_identity_status":"complete",
            "lineage_status":"complete",
            "entry_context": {
                "learning_context": "btc:live-momentum:short",
                "average_price": 100.0,
                "fees": 0.1,
                "quantity": 1.0
            }
        });

        assert_eq!(
            queue_post_exit_observation(&mut settings, &payload, 1_000).as_deref(),
            Some("exit-timing:trade-early-exit")
        );

        assert_eq!(settings.post_exit_observations.len(), 1);
        assert_eq!(
            settings.post_exit_observations[0]["reason"],
            "thesis-failure"
        );
        let observation = &settings.post_exit_observations[0];
        assert_eq!(observation["direction"], -1.0);
        assert_eq!(observation["entry_context"]["average_price"], 100.0);
        assert_eq!(observation["entry_context"]["fees"], 0.1);
        assert_eq!(observation["exit_fees"], 0.1);
        assert_eq!(observation["exit_filled_quantity"], 1.0);
        assert_eq!(observation["effective_stop_loss_percent"], 0.5);
        assert!(observation.get("price_path").is_none());
        assert!(observation.get("pre_exit_price_path").is_none());
        assert_eq!(
            observation["exit_fill_evidence"]["coverage_status"],
            "complete"
        );
        assert_eq!(
            observation["canonical_lifecycle_identity"]["trade_id"],
            "trade-early-exit"
        );
        assert_eq!(observation["lineage_status"], "complete");
    }

    #[test]
    fn profile_policy_exit_reasons_enter_post_exit_learning_capture() {
        let policy_reasons = [
            "stop-loss",
            "take-profit",
            "profit-protection",
            "trailing-stop",
            "breakeven-protection",
            "maximum-hold",
        ];
        let mut settings = Settings::default();

        for (index, reason) in policy_reasons.iter().copied().enumerate() {
            let trade_id = format!("policy-exit-trade-{index}");
            let expected_event_id = format!("exit-timing:{trade_id}");
            let payload = serde_json::json!({
                "reason":reason,
                "trade_closed":true,
                "exit_average_price":99.5,
                "trade_id":trade_id.clone(),
                "canonical_identity_status":"complete",
                "canonical_lifecycle_identity":{"schema_version":1,"trade_id":trade_id.clone()},
                "symbol":"BTC-USDT",
                "strategy":"live-momentum",
                "side":"sell",
                "exit_filled_quantity":1.0,
                "exit_fill_evidence":{"coverage_status":"complete"}
            });

            assert_eq!(
                queue_post_exit_observation(&mut settings, &payload, index as u64 + 1_000)
                    .as_deref(),
                Some(expected_event_id.as_str()),
                "profile-controlled exit reason {reason} must be retained"
            );
        }

        let operator_closed = serde_json::json!({
            "reason":"strategy-disabled",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"operator-disabled-trade",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"operator-disabled-trade"}
        });
        assert_eq!(
            queue_post_exit_observation(&mut settings, &operator_closed, 2_000).as_deref(),
            Some("exit-timing:operator-disabled-trade")
        );
        let manual_closed = serde_json::json!({
            "reason":"manual-close",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"manual-trade",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"manual-trade"}
        });
        assert_eq!(
            queue_post_exit_observation(&mut settings, &manual_closed, 3_000).as_deref(),
            Some("exit-timing:manual-trade")
        );
        let still_open_partial_fill = serde_json::json!({
            "reason":"manual-close",
            "trade_closed":false,
            "exit_average_price":99.5,
            "trade_id":"partial-trade"
        });
        assert!(
            queue_post_exit_observation(&mut settings, &still_open_partial_fill, 4_000).is_none()
        );
        assert_eq!(
            settings.post_exit_observations.len(),
            policy_reasons.len() + 2
        );
    }

    #[test]
    fn post_exit_queue_uses_validated_canonical_trade_identity() {
        let mut settings = Settings::default();
        let payload = serde_json::json!({
            "reason":"profit-protection",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"decision-alias",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"canonical-trade"},
            "side":"sell",
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "entry_context":{"quantity":1.0,"average_price":100.0}
        });

        assert_eq!(
            queue_post_exit_observation(&mut settings, &payload, 3_000).as_deref(),
            Some("exit-timing:canonical-trade")
        );
        assert_eq!(
            settings.post_exit_observations[0]["trade_id"],
            "canonical-trade"
        );

        assert_eq!(settings.post_exit_observations.len(), 1);
    }

    #[test]
    fn post_exit_queue_extends_to_remaining_strategy_holding_horizon() {
        let mut settings = Settings::default();
        let exit_at = 10 * 86_400_000_u64;
        let payload = serde_json::json!({
            "reason":"maximum-hold",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"long-horizon-trade",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"long-horizon-trade"},
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "side":"sell",
            "entry_context":{"timestamp_ms":0,"initial_entry_notional":100.0},
            "exit_parameter_provenance":{"maximum_holding_duration":{"effective_ms":3 * 86_400_000_u64}}
        });

        queue_post_exit_observation(&mut settings, &payload, exit_at);

        let observation = &settings.post_exit_observations[0];
        assert_eq!(
            observation["observe_at_ms"],
            exit_at + POST_EXIT_OBSERVATION_HORIZON_MS
        );
        assert_eq!(
            observation["horizon_source"],
            "minimum_sixty_minute_horizon"
        );

        let mut longer_settings = Settings::default();
        let longer_payload = serde_json::json!({
            "reason":"stop-loss",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"remaining-horizon-trade",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"remaining-horizon-trade"},
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "side":"sell",
            "entry_context":{"timestamp_ms":exit_at - 86_400_000,"initial_entry_notional":100.0},
            "exit_parameter_provenance":{"maximum_holding_duration":{"effective_ms":3 * 86_400_000_u64}}
        });
        queue_post_exit_observation(&mut longer_settings, &longer_payload, exit_at);
        let longer = &longer_settings.post_exit_observations[0];
        assert_eq!(longer["observe_at_ms"], exit_at + 2 * 86_400_000_u64);
        assert_eq!(
            longer["horizon_source"],
            "remaining_strategy_holding_horizon"
        );
    }
}
