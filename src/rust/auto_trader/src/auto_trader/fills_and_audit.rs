fn tag_position_strategy(
    positions: &mut BTreeMap<String, TraderPosition>,
    symbol: &str,
    strategy: Option<&str>,
) {
    let Some(strategy) = strategy.filter(|strategy| *strategy != "generic-insight-signals") else {
        return;
    };
    if let Some(position) = positions
        .get_mut(symbol)
        .filter(|position| position.quantity.abs() > 1e-12)
    {
        position.strategy = Some(strategy.to_owned());
    }
}

fn strategy_from_entry_context(context: &str) -> Option<String> {
    [
        "donchian-55-btc200",
        "donchian-20-sma200",
        "donchian-20-btc200",
        "donchian-10-btc200",
        "donchian-20-btc200-hold3",
        "risk-adjusted-trend-portfolio",
        "trend-sleeves-btc200",
        "trend-50-200",
        "relative-strength-90-sma200",
        "risk-adjusted-monthly-momentum",
        "rsi2-oversold-rebound",
    ]
    .into_iter()
    .find(|strategy| context.contains(strategy))
    .map(str::to_owned)
}

fn append_entry_fill_evidence(
    position: &mut TraderPosition,
    response: &serde_json::Value,
    request_body: &serde_json::Value,
) {
    const MAX_ENTRY_FILL_LINKS: usize = 4096;
    let expected_order_id = request_body["client_order_id"].as_str();
    let expected_symbol = request_body["symbol"].as_str();
    let expected_side = request_body["side"].as_str();
    let Some(fills) = response["fill_evidence"]
        .as_array()
        .filter(|fills| !fills.is_empty())
    else {
        position.entry_fill_costs_complete = false;
        return;
    };
    let mut valid = expected_order_id.is_some()
        && expected_symbol.is_some()
        && matches!(expected_side, Some("buy" | "sell"))
        && response["fee_complete"].as_bool() == Some(true);
    let mut page_ids = std::collections::BTreeSet::new();
    let mut response_quantity = 0.0;
    let mut known_fee_total = 0.0;
    let mut page_fee_currencies = std::collections::BTreeSet::new();
    for fill in fills {
        let fill_id = fill["fill_id"].as_str();
        let stable_fill_id = fill_id.is_some_and(|value| {
            value
                .strip_prefix("pm-fill:v1:")
                .and_then(|rest| rest.split_once(':'))
                .is_some_and(|(epoch, sequence)| {
                    !epoch.trim().is_empty() && sequence.parse::<u64>().is_ok()
                })
        });
        let quantity = fill["quantity"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0);
        let execution_price = fill["execution_price"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0);
        let identity_matches = fill["parent_order_id"].as_str() == expected_order_id
            && fill["client_order_id"].as_str() == expected_order_id
            && fill["symbol"].as_str() == expected_symbol
            && fill["side"].as_str() == expected_side;
        if let Some(fill_id) = fill_id.filter(|_| stable_fill_id) {
            if !position
                .entry_fill_ids
                .iter()
                .any(|existing| existing == fill_id)
            {
                position.entry_fill_ids.push(fill_id.to_owned());
            }
        } else {
            valid = false;
        }
        let unique_in_page = fill_id.is_some_and(|fill_id| page_ids.insert(fill_id.to_owned()));
        if let Some(quantity) = quantity {
            response_quantity += quantity;
        }
        if !stable_fill_id
            || !unique_in_page
            || !identity_matches
            || quantity.is_none()
            || execution_price.is_none()
        {
            valid = false;
            continue;
        }
        let fee_amount = fill["fee"].as_f64().filter(|value| value.is_finite());
        let fee_known = fill["fee_known"].as_bool() == Some(true) && fee_amount.is_some();
        let fee_currency = fill["fee_currency"]
            .as_str()
            .filter(|currency| !currency.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_fee_amount = fill["paper_exchange_fee_amount"]
            .as_f64()
            .filter(|value| value.is_finite());
        let paper_exchange_fee_currency = fill["paper_exchange_fee_currency"]
            .as_str()
            .filter(|currency| !currency.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_fee_schedule_id = fill["paper_exchange_fee_schedule_id"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_fee_schedule_version = fill["paper_exchange_fee_schedule_version"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_fee_order_class = fill["paper_exchange_fee_order_class"]
            .as_str()
            .filter(|value| matches!(*value, "maker" | "taker"))
            .map(str::to_owned);
        let paper_exchange_fee_schedule_evidence = fill
            .get("paper_exchange_fee_schedule_evidence")
            .filter(|value| value.is_object())
            .cloned();
        let paper_exchange_fx_evidence = fill
            .get("paper_exchange_fx_evidence")
            .filter(|value| value.is_object())
            .cloned()
            .or_else(|| action_fill_cashflow_fx_evidence(fill));
        let position_manager_row_id = fill["id"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_schema_version = fill["paper_exchange_schema_version"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_source_epoch = fill["paper_exchange_source_epoch"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_source_cursor = fill["paper_exchange_source_cursor"].as_u64();
        let paper_exchange_request_fingerprint = fill["paper_exchange_request_fingerprint"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_execution_id = fill["paper_exchange_execution_id"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let paper_exchange_source_quantity = fill["paper_exchange_source_quantity"]
            .as_f64()
            .filter(|value| value.is_finite());
        let paper_exchange_source_price = fill["paper_exchange_source_price"]
            .as_f64()
            .filter(|value| value.is_finite());
        let paper_exchange_source_complete = fill["paper_exchange_source_complete"].as_bool();
        if let Some(currency) = fee_currency.as_ref() {
            page_fee_currencies.insert(currency.clone());
            if !position
                .entry_fee_currencies
                .iter()
                .any(|existing| existing == currency)
            {
                position.entry_fee_currencies.push(currency.clone());
            }
        } else {
            valid = false;
        }
        if !fee_known {
            valid = false;
        } else {
            known_fee_total += fee_amount.unwrap().abs();
        }
        let link = PositionEntryFillLink {
            fill_id: fill_id.unwrap().to_owned(),
            client_order_id: expected_order_id.unwrap().to_owned(),
            symbol: expected_symbol.unwrap().to_owned(),
            side: expected_side.unwrap().to_owned(),
            quantity: quantity.unwrap(),
            execution_price: execution_price.unwrap(),
            timestamp_ms: fill["timestamp"]
                .as_u64()
                .filter(|timestamp| *timestamp > 0),
            paper_exchange_recorded_at_utc_ms: fill["paper_exchange_recorded_at_utc_ms"]
                .as_u64()
                .filter(|timestamp| *timestamp > 0),
            decision_timestamp_ms: fill["decision_timestamp"]
                .as_u64()
                .filter(|timestamp| *timestamp > 0),
            decision_price: fill["decision_price"]
                .as_f64()
                .filter(|price| price.is_finite() && *price > 0.0),
            decision_mid_price: fill["decision_mid_price"]
                .as_f64()
                .filter(|price| price.is_finite() && *price > 0.0),
            slippage: fill["slippage"].as_f64().filter(|value| value.is_finite()),
            slippage_bps: fill["slippage_bps"]
                .as_f64()
                .filter(|value| value.is_finite()),
            fee_known,
            fee_amount,
            fee_currency,
            position_manager_row_id,
            paper_exchange_schema_version,
            paper_exchange_source_epoch,
            paper_exchange_source_cursor,
            paper_exchange_request_fingerprint,
            paper_exchange_execution_id,
            paper_exchange_source_quantity,
            paper_exchange_source_price,
            paper_exchange_source_complete,
            paper_exchange_fee_amount,
            paper_exchange_fee_currency,
            paper_exchange_fee_schedule_id,
            paper_exchange_fee_schedule_version,
            paper_exchange_fee_order_class,
            paper_exchange_fee_schedule_evidence,
            paper_exchange_fx_evidence,
            action_fill_cashflow_evidence: fill
                .get("action_fill_cashflow_evidence")
                .filter(|value| value.is_object())
                .cloned(),
        };
        if let Some(existing) = position
            .entry_fill_links
            .iter()
            .find(|existing| existing.fill_id == link.fill_id)
        {
            if existing.client_order_id != link.client_order_id
                || existing.symbol != link.symbol
                || existing.side != link.side
                || (existing.quantity - link.quantity).abs() > 1e-12
                || (existing.execution_price - link.execution_price).abs() > 1e-9
                || existing.timestamp_ms != link.timestamp_ms
                || existing.paper_exchange_recorded_at_utc_ms
                    != link.paper_exchange_recorded_at_utc_ms
                || existing.decision_timestamp_ms != link.decision_timestamp_ms
                || existing.decision_price != link.decision_price
                || existing.decision_mid_price != link.decision_mid_price
                || existing.slippage != link.slippage
                || existing.slippage_bps != link.slippage_bps
                || existing.position_manager_row_id != link.position_manager_row_id
                || existing.fee_amount != link.fee_amount
                || existing.fee_currency != link.fee_currency
                || existing.paper_exchange_schema_version != link.paper_exchange_schema_version
                || existing.paper_exchange_source_epoch != link.paper_exchange_source_epoch
                || existing.paper_exchange_source_cursor != link.paper_exchange_source_cursor
                || existing.paper_exchange_request_fingerprint
                    != link.paper_exchange_request_fingerprint
                || existing.paper_exchange_execution_id != link.paper_exchange_execution_id
                || existing.paper_exchange_source_quantity != link.paper_exchange_source_quantity
                || existing.paper_exchange_source_price != link.paper_exchange_source_price
                || existing.paper_exchange_source_complete != link.paper_exchange_source_complete
                || existing.paper_exchange_fee_amount != link.paper_exchange_fee_amount
                || existing.paper_exchange_fee_currency != link.paper_exchange_fee_currency
                || existing.paper_exchange_fee_schedule_id != link.paper_exchange_fee_schedule_id
                || existing.paper_exchange_fee_schedule_version
                    != link.paper_exchange_fee_schedule_version
                || existing.paper_exchange_fee_order_class != link.paper_exchange_fee_order_class
                || existing.paper_exchange_fee_schedule_evidence
                    != link.paper_exchange_fee_schedule_evidence
                || existing.action_fill_cashflow_evidence != link.action_fill_cashflow_evidence
            {
                valid = false;
            }
        } else if position.entry_fill_links.len() < MAX_ENTRY_FILL_LINKS {
            position.entry_fill_links.push(link);
        } else {
            valid = false;
        }
    }
    let quantity_matches = response["filled_quantity"]
        .as_f64()
        .is_some_and(|reported| {
            reported.is_finite()
                && reported >= 0.0
                && (reported - response_quantity).abs()
                    <= 1e-9 * response_quantity.abs().max(reported.abs()).max(1.0)
        });
    let reported_fee = response["estimated_fee"]
        .as_f64()
        .filter(|fee| fee.is_finite())
        .map(f64::abs);
    let fee_total_matches = page_fee_currencies.len() == 1
        && reported_fee.is_some_and(|reported| {
            (reported - known_fee_total).abs()
                <= 1e-9 * known_fee_total.abs().max(reported.abs()).max(1.0)
        });
    position.entry_fill_costs_complete &= valid && quantity_matches && fee_total_matches;
}

fn update_initial_risk_reference(
    position: &mut TraderPosition,
    response: &serde_json::Value,
    request_body: &serde_json::Value,
    stop_loss_percent: f64,
) {
    const MAX_RISK_FILL_IDS: usize = 4096;

    let expected_client_order_id = request_body["client_order_id"].as_str();
    let expected_symbol = request_body["symbol"].as_str();
    let expected_side = request_body["side"].as_str();
    let quote_currency = expected_symbol
        .and_then(|symbol| symbol.split_once('-').map(|(_, quote)| quote))
        .filter(|quote| !quote.trim().is_empty());
    let existing_reference = position.initial_risk_reference.take();
    let had_reference = existing_reference.is_some();
    let mut reference = existing_reference.unwrap_or_else(|| InitialRiskReference {
        schema_version: 1,
        quote_currency: quote_currency.map(str::to_owned),
        stop_loss_percent: (stop_loss_percent.is_finite() && stop_loss_percent > 0.0)
            .then_some(stop_loss_percent),
        quote_amount: Some(0.0),
        fill_ids: Vec::new(),
        status: "incomplete".into(),
    });

    let mut valid = expected_client_order_id.is_some()
        && expected_symbol.is_some()
        && matches!(expected_side, Some("buy" | "sell"))
        && quote_currency.is_some()
        && stop_loss_percent.is_finite()
        && stop_loss_percent > 0.0
        && position
            .entry_fill_ids
            .iter()
            .all(|fill_id| reference.fill_ids.contains(fill_id));
    if had_reference && reference.status != "complete" {
        valid = false;
    }
    if reference.schema_version != 1
        || reference.quote_currency.as_deref() != quote_currency
        || reference.stop_loss_percent.is_none_or(|baseline| {
            (baseline - stop_loss_percent).abs() > 1e-9 * baseline.abs().max(1.0)
        })
    {
        valid = false;
    }
    let fills = response["fill_evidence"].as_array();
    let reported_filled = response["filled_quantity"].as_f64();
    let mut request_fill_ids = std::collections::BTreeSet::new();
    let existing_ids = reference
        .fill_ids
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let mut response_quantity = 0.0;
    let mut response_risk = 0.0;
    let Some(fills) = fills.filter(|fills| !fills.is_empty()) else {
        reference.status = "incomplete".into();
        position.initial_risk_reference = Some(reference);
        return;
    };
    for fill in fills {
        let fill_id = fill["fill_id"].as_str();
        let stable_fill_id = fill_id.is_some_and(|value| {
            value
                .strip_prefix("pm-fill:v1:")
                .and_then(|rest| rest.split_once(':'))
                .is_some_and(|(epoch, sequence)| {
                    !epoch.trim().is_empty() && sequence.parse::<u64>().is_ok()
                })
        });
        let quantity = fill["quantity"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0);
        let execution_price = fill["execution_price"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0);
        let identity_matches = fill["parent_order_id"].as_str() == expected_client_order_id
            && fill["client_order_id"].as_str() == expected_client_order_id
            && fill["symbol"].as_str() == expected_symbol
            && fill["side"].as_str() == expected_side;
        let unique = fill_id.is_some_and(|id| request_fill_ids.insert(id.to_owned()));
        if !stable_fill_id
            || !identity_matches
            || !unique
            || quantity.is_none()
            || execution_price.is_none()
        {
            valid = false;
            continue;
        }
        let (quantity, execution_price) = (quantity.unwrap(), execution_price.unwrap());
        response_quantity += quantity;
        if !existing_ids.contains(fill_id.unwrap()) {
            response_risk += quantity * execution_price * stop_loss_percent / 100.0;
        }
    }
    let quantity_matches = reported_filled.is_some_and(|reported| {
        reported.is_finite()
            && reported >= 0.0
            && (reported - response_quantity).abs()
                <= 1e-9 * response_quantity.abs().max(reported.abs()).max(1.0)
    });
    valid &= quantity_matches && response_risk.is_finite() && response_risk >= 0.0;

    if valid {
        let new_ids = request_fill_ids
            .into_iter()
            .filter(|fill_id| !existing_ids.contains(fill_id))
            .collect::<Vec<_>>();
        if reference.fill_ids.len().saturating_add(new_ids.len()) > MAX_RISK_FILL_IDS {
            valid = false;
        } else {
            // Replayed pages are idempotent: only risk rows not already linked
            // to this position are added to the persisted baseline.
            for fill_id in new_ids {
                reference.fill_ids.push(fill_id);
            }
            let existing_risk = reference.quote_amount.unwrap_or(0.0);
            if existing_risk.is_finite() && existing_risk >= 0.0 {
                reference.quote_amount = Some(existing_risk + response_risk);
            } else {
                valid = false;
            }
        }
    }
    reference.status = if valid { "complete" } else { "incomplete" }.into();
    position.initial_risk_reference = Some(reference);
}

fn executable_arm_evidence_from_position(
    position: &TraderPosition,
    identity: &CanonicalLifecycleIdentity,
    outcome_key: &str,
    exit_timestamp_ms: u64,
    response: &serde_json::Value,
    reconciled: bool,
) -> Option<strategy::ExecutableAlternativeEvidence> {
    // Unit/integration and benchmark-support builds can use deterministic
    // FeedHandlers/Paper fixtures with valid-looking source IDs. Preserve
    // their shape for lifecycle/replay tests, but never classify them as
    // empirical or allow them to affect production qualification.
    let synthetic = cfg!(any(test, feature = "benchmark-support"));
    let attribution = identity.structure_attribution.as_ref()?;
    let entry = position.executable_entry_context.as_ref()?;
    let assignment: ScoutExecutionAssignment =
        serde_json::from_value(entry.get("scout_execution_assignment")?.clone()).ok()?;
    if assignment.opportunity_cluster_id != attribution.opportunity_cluster_id
        || assignment.profile_id != identity.profile_id.as_deref().unwrap_or_default()
        || assignment.profile_version != identity.profile_version.unwrap_or_default()
        || assignment.attribution != *attribution
        || assignment.arm_role == "abstention"
    {
        return None;
    }
    let mark: strategy::ExecutionMarketMark =
        serde_json::from_value(entry.get("decision_mark")?.clone()).ok()?;
    if assignment.comparison_id.trim().is_empty()
        || assignment.arm_id.trim().is_empty()
        || attribution.opportunity_cluster_id.trim().is_empty()
    {
        return None;
    }
    let quote = strategy::ExecutableEvidenceQuote {
        source_system: mark.source_system.clone(),
        source_epoch: mark.source_epoch.clone(),
        source_cursor: mark.source_cursor,
        source_record_id: mark.source_record_id.clone(),
        timestamp_ms: mark.quote_timestamp_ms,
        bid: mark.bid,
        ask: mark.ask,
    };
    let assignment_receipt = serde_json::json!({
        "schema_version":assignment.schema_version,
        "request_id":assignment.request_id,
        "source_insight_event_id":assignment.source_insight_event_id,
        "opportunity_cluster_id":assignment.opportunity_cluster_id,
        "family_id":assignment.family_id,
        "comparison_id":assignment.comparison_id,
        "paired_action_sha256":assignment.paired_action_sha256,
        "arm_id":assignment.arm_id,
        "arm_role":assignment.arm_role,
        "profile_id":assignment.profile_id,
        "profile_version":assignment.profile_version,
        "decision_time_ms":assignment.decision_time_ms,
        "expires_at_ms":assignment.expires_at_ms,
        "pair_notional_budget_usd":assignment.pair_notional_budget_usd,
        "pair_stop_risk_budget_usd":assignment.pair_stop_risk_budget_usd,
        "arm_notional_cap_usd":assignment.arm_notional_cap_usd,
        "arm_stop_risk_cap_usd":assignment.arm_stop_risk_cap_usd,
        "attribution":assignment.attribution,
        "action":assignment.action,
    });
    let quote_path = build_executable_quote_path(position, &mark, exit_timestamp_ms);
    let missing = |reason: &str| strategy::ExecutableEvidenceSlot {
        status: strategy::ExecutableEvidenceSlotStatus::Missing,
        source_system: None,
        evidence: None,
        reason: Some(reason.to_owned()),
    };
    let depth = entry
        .get("depth")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let depth_slot = if depth["status"] == "complete" {
        strategy::ExecutableEvidenceSlot {
            status: strategy::ExecutableEvidenceSlotStatus::Available,
            source_system: depth["source_system"].as_str().map(str::to_owned),
            evidence: Some(depth),
            reason: None,
        }
    } else {
        missing("decision-time depth snapshot is unavailable")
    };
    let modeled = entry.get("modeled_fill").cloned();
    let modeled_slot = modeled
        .filter(|value| value["model_id"].as_str().is_some() && value["source_lineage"].is_object())
        .map(|value| strategy::ExecutableEvidenceSlot {
            status: strategy::ExecutableEvidenceSlotStatus::Available,
            source_system: Some("autotrader_deep_book_ioc_v1".to_owned()),
            evidence: Some(value),
            reason: None,
        })
        .unwrap_or_else(|| missing("modeled fill eligibility lacks source lineage"));
    let exit_fills = response["fill_evidence"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let entry_fill_rows = position
        .entry_fill_links
        .iter()
        .map(|fill| {
            let mut row = serde_json::to_value(fill).unwrap_or(serde_json::Value::Null);
            row["fee"] = serde_json::json!(fill.fee_amount);
            row["fee_known"] = serde_json::json!(fill.fee_known);
            row["fee_currency"] = serde_json::json!(fill.fee_currency);
            row["paper_exchange_fx_evidence"] = serde_json::json!(fill.paper_exchange_fx_evidence);
            row["action_fill_cashflow_evidence"] =
                serde_json::json!(fill.action_fill_cashflow_evidence);
            row["paper_exchange_recorded_at_utc_ms"] =
                serde_json::json!(fill.paper_exchange_recorded_at_utc_ms);
            row["source_lineage"] = fill_source_lineage(
                pm_fill_epoch(Some(&fill.fill_id)),
                pm_fill_cursor(Some(&fill.fill_id)),
                fill.position_manager_row_id
                    .as_deref()
                    .or(Some(fill.fill_id.as_str())),
                "position_management_fill_ledger",
            );
            row["paper_exchange_source_lineage"] = fill_source_lineage(
                fill.paper_exchange_source_epoch.as_deref(),
                fill.paper_exchange_source_cursor,
                fill.paper_exchange_execution_id.as_deref(),
                "paper_exchange_settlement",
            );
            row
        })
        .collect::<Vec<_>>();
    let trigger = &response["exit_trigger_evidence"];
    let trigger_reference = trigger["trigger_price"]
        .as_f64()
        .filter(|price| price.is_finite() && *price > 0.0)
        .zip(trigger["trigger_timestamp_ms"].as_u64())
        .zip(trigger["barrier_order_id"].as_str());
    let exit_fill_rows = exit_fills
        .iter()
        .cloned()
        .map(|mut row| {
            // PM market-stop fills do not have a market-order decision quote.
            // Measure actual stop execution slippage against the settled
            // absolute trigger and retain both trigger and fill provenance.
            if row["slippage"].as_f64().is_none() || row["slippage_bps"].as_f64().is_none() {
                if let (
                    Some(((trigger_price, trigger_timestamp_ms), barrier_order_id)),
                    Some(execution_price),
                    Some(side),
                ) = (
                    trigger_reference,
                    row["execution_price"].as_f64(),
                    row["side"].as_str(),
                ) {
                    if execution_price.is_finite()
                        && execution_price > 0.0
                        && matches!(side, "buy" | "sell")
                    {
                        let favorable_slippage = if side == "sell" {
                            execution_price - trigger_price
                        } else {
                            trigger_price - execution_price
                        };
                        row["slippage"] = serde_json::json!(favorable_slippage);
                        row["slippage_bps"] =
                            serde_json::json!(favorable_slippage / trigger_price * 10_000.0);
                        row["slippage_reference"] = serde_json::json!({
                            "basis":"absolute_stop_trigger_to_settled_execution",
                            "trigger_price":trigger_price,
                            "trigger_timestamp_ms":trigger_timestamp_ms,
                            "barrier_order_id":barrier_order_id,
                            "trigger_source_lineage":trigger["source_lineage"],
                        });
                    }
                }
            }
            if row["paper_exchange_fx_evidence"].is_null() {
                row["paper_exchange_fx_evidence"] =
                    action_fill_cashflow_fx_evidence(&row).unwrap_or(serde_json::Value::Null);
            }
            row["source_lineage"] = fill_source_lineage(
                pm_fill_epoch(row["fill_id"].as_str())
                    .or_else(|| row["position_manager_source_epoch"].as_str()),
                pm_fill_cursor(row["fill_id"].as_str())
                    .or_else(|| row["position_manager_source_cursor"].as_u64()),
                row["source_record_id"]
                    .as_str()
                    .or_else(|| row["id"].as_str())
                    .or_else(|| row["fill_id"].as_str()),
                row["source_system"]
                    .as_str()
                    .unwrap_or("position_management_fill_ledger"),
            );
            row["paper_exchange_source_lineage"] = fill_source_lineage(
                row["paper_exchange_source_epoch"].as_str(),
                row["paper_exchange_source_cursor"].as_u64(),
                row["paper_exchange_execution_id"].as_str(),
                "paper_exchange_settlement",
            );
            row
        })
        .collect::<Vec<_>>();
    let all_fills = entry_fill_rows
        .iter()
        .chain(exit_fill_rows.iter())
        .collect::<Vec<_>>();
    let compact_fill = |row: &serde_json::Value| {
        serde_json::json!({
            "fill_id":row["fill_id"],
            "order_id":row["parent_order_id"].as_str().or_else(|| row["client_order_id"].as_str()),
            "symbol":row["symbol"],
            "side":row["side"],
            "quantity":row["quantity"],
            "execution_price":row["execution_price"],
            "timestamp_ms":row["timestamp_ms"].as_u64().or_else(|| row["timestamp"].as_u64()),
            "fee":row["fee"],
            "fee_known":row["fee_known"],
            "fee_currency":row["fee_currency"],
            "fee_schedule_id":row["paper_exchange_fee_schedule_id"],
            "fee_schedule_version":row["paper_exchange_fee_schedule_version"],
            "fee_order_class":row["paper_exchange_fee_order_class"],
            "slippage":row["slippage"],
            "slippage_bps":row["slippage_bps"],
            "slippage_reference":row["slippage_reference"],
            "source_lineage":row["source_lineage"],
            "paper_exchange_source_lineage":row["paper_exchange_source_lineage"],
            "paper_exchange_execution_id":row["paper_exchange_execution_id"],
        })
    };
    let fill_lineage_complete = !entry_fill_rows.is_empty()
        && !exit_fill_rows.is_empty()
        && all_fills.iter().all(|row| {
            row["source_lineage"].is_object()
                && row["source_lineage"]["source_epoch"].as_str().is_some()
                && row["source_lineage"]["source_cursor"].as_u64().is_some()
                && row["source_lineage"]["source_record_id"].as_str().is_some()
        });
    let actual_fill = if fill_lineage_complete {
        let first = all_fills.first()?;
        let disposition = if response["filled_quantity"].as_f64().is_some_and(|filled| {
            response["requested_quantity"]
                .as_f64()
                .is_some_and(|requested| filled + 1e-12 < requested)
        }) {
            "partially_filled"
        } else {
            "filled"
        };
        available_slot(
            "position_management_paper_exchange_settlement",
            serde_json::json!({
                "execution_kind":"actual",
                "disposition":disposition,
                "source_order_id":first["client_order_id"].as_str().or_else(|| first["parent_order_id"].as_str()).or_else(|| first["client_order_id"].as_str()).unwrap_or_default(),
                "source_execution_id":first["paper_exchange_execution_id"].as_str().or_else(|| first["source_lineage"]["source_record_id"].as_str()),
                "source_lineage":first["source_lineage"],
                "entry_fill_ids":position.entry_fill_ids,
                "exit_fill_ids":exit_fill_rows.iter().map(|row| row["fill_id"].clone()).collect::<Vec<_>>(),
                "entry_fill_count":entry_fill_rows.len(),
                "exit_fill_count":exit_fill_rows.len(),
                "per_fill_costs":all_fills.iter().map(|row| compact_fill(row)).collect::<Vec<_>>(),
                "quantity":position.quantity.abs(),
                "requested_quantity":response["requested_quantity"],
                "entry_fee_costs_complete":position.entry_fill_costs_complete,
                "independent_reconciliation_complete":reconciled,
                "replay_outcome_key":outcome_key,
                "scout_execution_assignment":assignment_receipt
            }),
        )
    } else {
        missing("exact actual entry and exit fill source lineage is incomplete")
    };
    let fees_complete = position.entry_fill_costs_complete
        && response["fee_complete"].as_bool() == Some(true)
        && reconciled
        && all_fills.iter().all(|row| {
            row["fee_known"].as_bool() == Some(true)
                && row["fee"].as_f64().is_some_and(f64::is_finite)
                && row["fee_currency"].as_str().is_some()
                && row["source_lineage"].is_object()
        });
    let fee_rows = serde_json::json!({
        "fill_ids":all_fills.iter().map(|row| row["fill_id"].clone()).collect::<Vec<_>>(),
        "source_reference":"actual_fill_disposition.per_fill_costs",
        "source_lineage":all_fills.first().map(|row| &row["source_lineage"]),
        "independent_reconciliation_complete":reconciled,
    });
    let fee_slot = if fees_complete {
        available_slot("paper_exchange_settled_fee_ledger", fee_rows.clone())
    } else {
        missing("complete reconciled actual entry and exit fees are unavailable")
    };
    let slippage_complete = fill_lineage_complete
        && all_fills.iter().all(|row| {
            row["slippage"].as_f64().is_some_and(f64::is_finite)
                && row["slippage_bps"].as_f64().is_some_and(f64::is_finite)
        });
    let slippage_slot = if slippage_complete {
        available_slot(
            "position_management_fill_ledger",
            serde_json::json!({
                "fill_ids":all_fills.iter().map(|row| row["fill_id"].clone()).collect::<Vec<_>>(),
                "source_reference":"actual_fill_disposition.per_fill_costs",
                "source_lineage":all_fills.first().map(|row| &row["source_lineage"])
            }),
        )
    } else {
        missing("complete source-linked entry and exit slippage is unavailable")
    };
    let trigger_source = trigger["source_lineage"].is_object()
        && trigger["trigger_kind"].as_str().is_some()
        && trigger["trigger_timestamp_ms"].as_u64().is_some()
        && trigger["source_record_id"].as_str().is_some();
    let trigger_slot = if trigger_source {
        available_slot(
            trigger["source_lineage"]["source_system"]
                .as_str()
                .unwrap_or("position_management"),
            trigger.clone(),
        )
    } else {
        missing("actual exit trigger source lineage is unavailable")
    };
    let exit_cost_slot = if fees_complete && !exit_fill_rows.is_empty() {
        available_slot(
            "paper_exchange_settled_fee_ledger",
            serde_json::json!({
                "fill_ids":exit_fill_rows.iter().map(|row| row["fill_id"].clone()).collect::<Vec<_>>(),
                "source_reference":"actual_fill_disposition.per_fill_costs",
                "source_lineage":exit_fill_rows.first().map(|row| &row["source_lineage"]),
                "fee_complete":true
            }),
        )
    } else {
        missing("actual reconciled exit fill fee and cost evidence is unavailable")
    };
    let quote_currency = mark.symbol.split_once('-').map(|(_, quote)| quote);
    let fx_slot = if quote_currency == Some("USD") {
        strategy::ExecutableEvidenceSlot {
            status: strategy::ExecutableEvidenceSlotStatus::NotRequired,
            source_system: None,
            evidence: None,
            reason: Some("trade quote currency is USD; no FX conversion applies".into()),
        }
    } else {
        let fx_rows = all_fills
            .iter()
            .map(|row| {
                let recorded = row["paper_exchange_fx_evidence"].clone();
                if recorded.is_object() && has_source_lineage_for_auto_trader(&recorded) {
                    return recorded;
                }
                let fill_timestamp = row["timestamp_ms"]
                    .as_u64()
                    .or_else(|| row["timestamp"].as_u64());
                let linked = fill_timestamp.and_then(|fill_timestamp| {
                    timestamp_aligned_quote_fx_for_fill(
                        position,
                        quote_currency.unwrap_or_default(),
                        mark.quote_timestamp_ms,
                        fill_timestamp,
                        exit_timestamp_ms,
                    )
                });
                linked.map_or(serde_json::Value::Null, |(timestamp, fx)| {
                    serde_json::json!({
                        "schema_version":1,
                        "status":"timestamp_aligned_source_mark",
                        "currency":quote_currency,
                        "fill_id":row["fill_id"],
                        "fill_timestamp_ms":fill_timestamp,
                        "timestamp_aligned_mark_timestamp_ms":timestamp,
                        "rate_bid_usd":fx["bid"],
                        "rate_ask_usd":fx["ask"],
                        "source_fx_mark":fx,
                    })
                })
            })
            .collect::<Vec<_>>();
        if fill_lineage_complete
            && !fx_rows.is_empty()
            && fx_rows
                .iter()
                .all(|row| row.is_object() && has_source_lineage_for_auto_trader(row))
        {
            available_slot(
                "paper_market_fx_and_settlement",
                serde_json::json!({"rows":fx_rows,"source_lineage":all_fills.first().map(|row| &row["source_lineage"])}),
            )
        } else {
            missing("same-fill and timestamp-aligned quote FX lineage is unavailable")
        }
    };
    let mut evidence = strategy::ExecutableAlternativeEvidence {
        schema_version: 1,
        symbol: mark.symbol.clone(),
        opportunity_cluster_id: attribution.opportunity_cluster_id.clone(),
        comparison_id: assignment.comparison_id.clone(),
        arm_id: assignment.arm_id.clone(),
        arm_role: assignment.arm_role.clone(),
        signal_timestamp_ms: assignment.source_signal.timestamp,
        decision_timestamp_ms: mark.quote_timestamp_ms,
        evaluated_timestamp_ms: exit_timestamp_ms.max(mark.quote_timestamp_ms),
        disposition: strategy::ExecutableEvidenceDisposition::Complete,
        certification_eligible: false,
        synthetic,
        entry_quote: Some(quote),
        exit_quote: quote_path.as_ref().map(|(_, exit, _)| exit.clone()),
        quote_path_evidence: quote_path
            .as_ref()
            .map(|(_, _, path)| path.clone())
            .unwrap_or(serde_json::Value::Null),
        depth_evidence: depth_slot,
        modeled_fill_eligibility: modeled_slot,
        actual_fill_disposition: actual_fill,
        fee_evidence: fee_slot,
        slippage_evidence: slippage_slot,
        fx_evidence: fx_slot,
        exit_trigger_execution: trigger_slot,
        exit_cost_evidence: exit_cost_slot,
        blockers: Vec::new(),
    };
    if !evidence.is_source_lineage_complete() || !reconciled {
        evidence.disposition = strategy::ExecutableEvidenceDisposition::Incomplete;
        evidence.certification_eligible = false;
        evidence
            .blockers
            .push("one or more source-backed executable evidence slots are incomplete".into());
        if quote_path.is_none() {
            let source_times = position
                .price_path
                .iter()
                .map(|sample| sample.source_updated_at_ms)
                .collect::<Vec<_>>();
            let in_window = position
                .price_path
                .iter()
                .filter(|sample| {
                    sample.source_updated_at_ms.is_some_and(|timestamp| {
                        timestamp >= mark.quote_timestamp_ms && timestamp <= exit_timestamp_ms
                    })
                })
                .count();
            let source_samples = position
                .price_path
                .iter()
                .map(|sample| {
                    (
                        sample.source_updated_at_ms,
                        sample.quote_source_cursor,
                        sample.source_fresh,
                        sample.quote_source_system.as_deref(),
                        sample.quote_source_epoch.as_deref(),
                        sample.quote_source_record_id.as_deref(),
                    )
                })
                .collect::<Vec<_>>();
            evidence.blockers.push(format!(
                "causal_quote_path_unavailable:finalized={}:samples={}:in_window={in_window}:source_times={source_times:?}:source_samples={source_samples:?}:truncated={}:memory_truncated={}:restart_interrupted={}:exit_before_entry_quote={}",
                position.price_path_finalized,
                position.price_path.len(),
                position.price_path_truncated,
                position.price_path_memory_window_truncated,
                position.price_path_restart_interrupted,
                exit_timestamp_ms < mark.quote_timestamp_ms,
            ));
        }
        if !reconciled {
            evidence
                .blockers
                .push("independent exact-fill reconciliation is incomplete".into());
        }
    } else {
        evidence.certification_eligible = !synthetic;
    }
    Some(evidence)
}

fn available_slot(
    source_system: &str,
    evidence: serde_json::Value,
) -> strategy::ExecutableEvidenceSlot {
    strategy::ExecutableEvidenceSlot {
        status: strategy::ExecutableEvidenceSlotStatus::Available,
        source_system: Some(source_system.to_owned()),
        evidence: Some(evidence),
        reason: None,
    }
}

fn fill_source_lineage(
    epoch: Option<&str>,
    cursor: Option<u64>,
    record_id: Option<&str>,
    source_system: &str,
) -> serde_json::Value {
    match (epoch, cursor, record_id) {
        (Some(epoch), Some(cursor), Some(record_id))
            if !epoch.trim().is_empty() && cursor > 0 && !record_id.trim().is_empty() =>
        {
            serde_json::json!({
                "source_system":source_system,
                "source_epoch":epoch,
                "source_cursor":cursor,
                "source_record_id":record_id,
            })
        }
        _ => serde_json::Value::Null,
    }
}

fn pm_fill_epoch(fill_id: Option<&str>) -> Option<&str> {
    fill_id
        .and_then(|value| value.strip_prefix("pm-fill:v1:"))
        .and_then(|value| value.rsplit_once(':'))
        .map(|(epoch, _)| epoch)
        .filter(|epoch| !epoch.trim().is_empty())
}

fn pm_fill_cursor(fill_id: Option<&str>) -> Option<u64> {
    fill_id
        .and_then(|value| value.strip_prefix("pm-fill:v1:"))
        .and_then(|value| value.rsplit_once(':'))
        .and_then(|(_, cursor)| cursor.parse().ok())
        .filter(|cursor| *cursor > 0)
}

fn has_source_lineage_for_auto_trader(value: &serde_json::Value) -> bool {
    if value["source_epoch"]
        .as_str()
        .or_else(|| value["sourceEpoch"].as_str())
        .is_some_and(|value| !value.trim().is_empty())
        && value["source_cursor"]
            .as_u64()
            .or_else(|| value["sourceCursor"].as_u64())
            .is_some_and(|value| value > 0)
        && value["source_record_id"]
            .as_str()
            .or_else(|| value["sourceRecordId"].as_str())
            .is_some_and(|value| !value.trim().is_empty())
    {
        return true;
    }
    value
        .as_object()
        .is_some_and(|fields| fields.values().any(has_source_lineage_for_auto_trader))
}

const EXECUTABLE_QUOTE_FX_MAX_AGE_MS: u64 = 5_000;
// Matches Position Management's USD_RATE_STREAM_MAX_AGE for the separately
// versioned same-fill action cashflow contract.
const ACTION_FILL_FX_MAX_AGE_MS: u64 = 120_000;

/// Convert the PM same-fill action cashflow record into AutoTrader's bounded
/// per-fill FX evidence shape. This does not fall back to an unrelated mark:
/// every currency required by the quote consideration and fee must have a
/// non-synthetic source mark no later than the exact fill timestamp.
fn action_fill_cashflow_fx_evidence(fill: &serde_json::Value) -> Option<serde_json::Value> {
    let fill_id = fill["fill_id"].as_str()?.trim();
    let fill_timestamp_ms = fill["paper_exchange_recorded_at_utc_ms"]
        .as_u64()
        .or_else(|| fill["timestamp_ms"].as_u64())
        .or_else(|| fill["timestamp"].as_u64())?;
    let symbol = fill["symbol"].as_str()?.trim();
    let (base_currency, quote_currency) = symbol
        .split_once('-')
        .filter(|(base, quote)| !base.trim().is_empty() && !quote.trim().is_empty())?;
    let quote_currency = quote_currency.to_ascii_uppercase();
    let fee_currency = fill
        .get("fee_currency")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            fill.get("paper_exchange_fee_currency")
                .and_then(serde_json::Value::as_str)
        })
        .filter(|currency| !currency.trim().is_empty())
        .map(str::to_ascii_uppercase);
    let cashflow = &fill["action_fill_cashflow_evidence"];
    let blockers = cashflow["blockers"].as_array()?;
    let complete_source_cashflow =
        cashflow["complete"] == true && cashflow["synthetic"] == false && blockers.is_empty();
    // A controlled synthetic action arm may make the aggregate cashflow
    // ineligible for certification without invalidating its independently
    // source-backed fill-time FX observations. Accept that one exact blocker
    // here; the enclosing executable evidence remains synthetic and
    // non-certifiable, while every FX mark below still passes fill identity,
    // timestamp, freshness and source-lineage checks.
    let synthetic_action_lineage_only = cashflow["complete"] == false
        && cashflow["synthetic"] == true
        && blockers.len() == 1
        && blockers[0].as_str() == Some("synthetic_action_arm_lineage_ineligible");
    if fill_id.is_empty()
        || fill_timestamp_ms == 0
        || cashflow["schema_version"].as_u64() != Some(1)
        || !(complete_source_cashflow || synthetic_action_lineage_only)
        || cashflow["fill_id"].as_str() != Some(fill_id)
        || cashflow["fill_timestamp_utc_ms"].as_u64() != Some(fill_timestamp_ms)
        || cashflow["symbol"].as_str() != Some(symbol)
        || cashflow["quote_currency"]
            .as_str()
            .is_none_or(|currency| !currency.eq_ignore_ascii_case(&quote_currency))
        || fee_currency.as_deref().is_none_or(|currency| {
            cashflow["fee_currency"]
                .as_str()
                .is_none_or(|value| !value.eq_ignore_ascii_case(currency))
        })
    {
        return None;
    }

    let mut required_currencies = vec![quote_currency.clone()];
    if let Some(fee_currency) = fee_currency {
        if !required_currencies
            .iter()
            .any(|currency| currency.eq_ignore_ascii_case(&fee_currency))
        {
            required_currencies.push(fee_currency);
        }
    }
    let fx_marks = cashflow["fx_marks"].as_array()?;
    let validated_marks = required_currencies
        .iter()
        .map(|currency| {
            let mark = fx_marks.iter().find(|mark| {
                mark["currency"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(currency))
            })?;
            let rate_usd = mark["rate_usd"].as_f64()?;
            let source_system = mark["source_system"].as_str()?.trim();
            let source_epoch = mark["source_epoch"].as_str()?.trim();
            let source_cursor = mark["source_cursor"].as_u64()?;
            let source_record_id = mark["source_record_id"].as_str()?.trim();
            let source_timestamp_ms = mark["source_timestamp_utc_ms"].as_u64()?;
            let valid_record_id = if currency == "USD" {
                source_system == "fixed-usd-parity"
                    && source_epoch == "usd-parity:v1"
                    && source_record_id == format!("usd-parity:v1:{fill_timestamp_ms}")
                    && rate_usd == 1.0
                    && source_timestamp_ms == fill_timestamp_ms
            } else {
                source_record_id == format!("{currency}-USD:{source_timestamp_ms}")
            };
            if mark["synthetic"] != false
                || !rate_usd.is_finite()
                || rate_usd <= 0.0
                || source_system.is_empty()
                || source_epoch.is_empty()
                || source_cursor == 0
                || source_record_id.is_empty()
                || source_timestamp_ms == 0
                || source_cursor != source_timestamp_ms
                || !valid_record_id
                || source_timestamp_ms > fill_timestamp_ms
                || fill_timestamp_ms.saturating_sub(source_timestamp_ms) > ACTION_FILL_FX_MAX_AGE_MS
            {
                return None;
            }
            Some(serde_json::json!({
                "currency":currency,
                "rate_usd":rate_usd,
                "source_timestamp_utc_ms":source_timestamp_ms,
                "synthetic":false,
                "source_lineage":{
                    "source_system":source_system,
                    "source_epoch":source_epoch,
                    "source_cursor":source_cursor,
                    "source_record_id":source_record_id,
                }
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let source_lineage = validated_marks.first()?.get("source_lineage")?.clone();
    Some(serde_json::json!({
        "schema_version":1,
        "status":"same_fill_source_mark",
        "source_reference":"action_fill_cashflow_evidence.fx_marks",
        "fill_id":fill_id,
        "fill_timestamp_ms":fill_timestamp_ms,
        "quote_currency":quote_currency,
        "base_currency":base_currency.to_ascii_uppercase(),
        "fx_marks":validated_marks,
        "source_lineage":source_lineage,
    }))
}

fn source_backed_quote_fx_timestamp_ms(
    fx: &serde_json::Value,
    currency: &str,
    path_timestamp_ms: u64,
    fill_timestamp_ms: u64,
) -> Option<u64> {
    let expected_symbol = format!("{currency}-USD");
    let timestamp_ms = fx["timestamp_ms"].as_u64()?;
    let source_updated_at_ms = fx["source_updated_at_ms"].as_u64()?;
    let freshness_max_age_ms = fx["freshness_max_age_ms"].as_u64()?;
    let bid = fx["bid"].as_f64()?;
    let ask = fx["ask"].as_f64()?;
    let source_system = fx["source_system"].as_str()?;
    let source_epoch = fx["source_epoch"].as_str()?;
    let source_cursor = fx["source_cursor"].as_u64()?;
    let source_record_id = fx["source_record_id"].as_str()?;
    if fx["schema_version"].as_u64() != Some(1)
        || fx["status"].as_str() != Some("source_backed")
        || fx["currency"].as_str() != Some(currency)
        || fx["symbol"].as_str() != Some(expected_symbol.as_str())
        || fx["source_fresh"].as_bool() != Some(true)
        || timestamp_ms == 0
        || timestamp_ms != source_updated_at_ms
        || timestamp_ms > path_timestamp_ms
        || timestamp_ms > fill_timestamp_ms
        || fill_timestamp_ms.saturating_sub(timestamp_ms)
            > freshness_max_age_ms.min(EXECUTABLE_QUOTE_FX_MAX_AGE_MS)
        || freshness_max_age_ms == 0
        || !bid.is_finite()
        || bid <= 0.0
        || !ask.is_finite()
        || ask < bid
        || source_system.trim().is_empty()
        || source_epoch.trim().is_empty()
        || source_cursor == 0
        || source_record_id.trim().is_empty()
    {
        return None;
    }
    Some(timestamp_ms)
}

fn timestamp_aligned_quote_fx_for_fill(
    position: &TraderPosition,
    currency: &str,
    entry_quote_timestamp_ms: u64,
    fill_timestamp_ms: u64,
    exit_timestamp_ms: u64,
) -> Option<(u64, serde_json::Value)> {
    position
        .price_path
        .iter()
        .filter_map(|sample| {
            let path_timestamp_ms = sample.source_updated_at_ms?;
            if path_timestamp_ms < entry_quote_timestamp_ms || path_timestamp_ms > exit_timestamp_ms
            {
                return None;
            }
            let fx = sample.quote_currency_fx.as_ref()?;
            let timestamp_ms = source_backed_quote_fx_timestamp_ms(
                fx,
                currency,
                path_timestamp_ms,
                fill_timestamp_ms,
            )?;
            Some((timestamp_ms, fx.clone()))
        })
        .max_by_key(|(timestamp_ms, _)| *timestamp_ms)
}

fn build_executable_quote_path(
    position: &TraderPosition,
    entry: &strategy::ExecutionMarketMark,
    exit_timestamp_ms: u64,
) -> Option<(
    strategy::ExecutableEvidenceQuote,
    strategy::ExecutableEvidenceQuote,
    serde_json::Value,
)> {
    use sha2::Digest;
    if position.price_path_restart_interrupted
        || position.price_path_truncated
        || position.price_path_memory_window_truncated
        || !position.price_path_finalized
        || exit_timestamp_ms < entry.quote_timestamp_ms
    {
        return None;
    }
    let expected_entry_record_id = format!(
        "paper-book:v1:{}:{}:{}",
        entry.source_epoch, entry.symbol, entry.source_cursor
    );
    if entry.source_system != "paper_exchange.market_data_cache"
        || entry.symbol.trim().is_empty()
        || entry.source_epoch.trim().is_empty()
        || entry.source_cursor == 0
        || entry.source_record_id != expected_entry_record_id
        || entry.quote_timestamp_ms == 0
        || !entry.bid.is_finite()
        || entry.bid <= 0.0
        || !entry.ask.is_finite()
        || entry.ask < entry.bid
    {
        return None;
    }
    let mut events = vec![serde_json::json!({
        "sourceSystem":entry.source_system,
        "sourceEpoch":entry.source_epoch,
        "sourceCursor":entry.source_cursor,
        "sourceRecordId":entry.source_record_id,
        "timestampMs":entry.quote_timestamp_ms,
        "bid":entry.bid,
        "ask":entry.ask,
    })];
    let mut last_timestamp = entry.quote_timestamp_ms;
    let mut last_cursor = entry.source_cursor;
    let mut maximum_gap_ms = 0_u64;
    let mut sample_interval_ms = 0_u64;
    let mut maximum_freshness_ms = u64::MAX;
    for sample in &position.price_path {
        let Some(source_timestamp_ms) = sample.source_updated_at_ms else {
            if sample.timestamp >= entry.quote_timestamp_ms && sample.timestamp <= exit_timestamp_ms
            {
                return None;
            }
            continue;
        };
        if source_timestamp_ms < entry.quote_timestamp_ms || source_timestamp_ms > exit_timestamp_ms
        {
            continue;
        }
        if sample.source_fresh != Some(true)
            || sample.quote_source_system.as_deref() != Some("feed_handlers.book_stream")
            || sample.quote_source_epoch.as_deref() != Some(entry.source_epoch.as_str())
        {
            return None;
        }
        let record_id = sample
            .quote_source_record_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())?;
        let cursor = sample.quote_source_cursor?;
        let source_timestamp_ms = sample.source_updated_at_ms?;
        let expected_record_id = format!(
            "paper-book:v1:{}:{}:{cursor}",
            entry.source_epoch, entry.symbol
        );
        if record_id != expected_record_id {
            return None;
        }
        if cursor == last_cursor
            && record_id == entry.source_record_id
            && source_timestamp_ms == last_timestamp
        {
            // The price-path sampler may persist the decision quote itself
            // as its first row. It is already the path's initial event.
            if sample.bid != entry.bid || sample.ask != entry.ask {
                return None;
            }
            continue;
        }
        if cursor <= last_cursor {
            return None;
        }
        let freshness = sample.freshness_max_age_ms.filter(|value| *value > 0)?;
        // Price-path rows are persisted when AutoTrader polls them. Replay
        // chronology must use the exchange quote's source timestamp instead
        // of that later observation time.
        if source_timestamp_ms <= last_timestamp {
            return None;
        }
        let gap = source_timestamp_ms.saturating_sub(last_timestamp);
        maximum_gap_ms = maximum_gap_ms.max(gap);
        sample_interval_ms = sample_interval_ms.max(trade_price_path_interval_ms(
            last_timestamp,
            source_timestamp_ms,
        ));
        maximum_freshness_ms = maximum_freshness_ms.min(freshness);
        events.push(serde_json::json!({
            "sourceSystem":sample.quote_source_system,
            "sourceEpoch":sample.quote_source_epoch,
            "sourceCursor":cursor,
            "sourceRecordId":record_id,
            "timestampMs":source_timestamp_ms,
            "bid":sample.bid,
            "ask":sample.ask,
            "feeScheduleReference":sample.fee_schedule_reference,
            "quoteCurrencyFx":sample.quote_currency_fx,
        }));
        last_timestamp = source_timestamp_ms;
        last_cursor = cursor;
    }
    let last = events.last()?;
    let freshness_limit = maximum_freshness_ms.min(5_000);
    sample_interval_ms = sample_interval_ms.max(trade_price_path_interval_ms(
        position.entry_timestamp_ms,
        exit_timestamp_ms,
    ));
    if events.len() < 2
        || exit_timestamp_ms.saturating_sub(last_timestamp)
            > sample_interval_ms.saturating_add(freshness_limit)
        || maximum_gap_ms > sample_interval_ms.saturating_add(freshness_limit)
    {
        return None;
    }
    let exit = strategy::ExecutableEvidenceQuote {
        source_system: last["sourceSystem"].as_str()?.to_owned(),
        source_epoch: entry.source_epoch.clone(),
        source_cursor: last["sourceCursor"].as_u64()?,
        source_record_id: last["sourceRecordId"].as_str()?.to_owned(),
        timestamp_ms: last["timestampMs"].as_u64()?,
        bid: last["bid"].as_f64()?,
        ask: last["ask"].as_f64()?,
    };
    let source_ids = events
        .iter()
        .filter_map(|event| event["sourceRecordId"].as_str())
        .collect::<Vec<_>>();
    let signed_quantity = position
        .quantity
        .is_finite()
        .then_some(position.quantity)
        .filter(|quantity| quantity.abs() > 1e-12)?;
    let average_entry = position
        .average_entry_price
        .is_finite()
        .then_some(position.average_entry_price)
        .filter(|price| *price > 0.0)?;
    let excursion_start_ms = position
        .entry_fill_links
        .iter()
        .map(|fill| fill.timestamp_ms)
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .max()?;
    let excursion_rows = events
        .iter()
        .filter(|event| {
            event["timestampMs"].as_u64().is_some_and(|timestamp| {
                timestamp >= excursion_start_ms && timestamp <= exit_timestamp_ms
            })
        })
        .filter_map(|event| {
            let executable_price = if signed_quantity > 0.0 {
                event["bid"].as_f64()?
            } else {
                event["ask"].as_f64()?
            };
            let return_percent = if signed_quantity > 0.0 {
                (executable_price - average_entry) / average_entry * 100.0
            } else {
                (average_entry - executable_price) / average_entry * 100.0
            };
            return_percent
                .is_finite()
                .then_some((return_percent, event["timestampMs"].as_u64()?))
        })
        .collect::<Vec<_>>();
    if excursion_rows.is_empty() {
        return None;
    }
    let maximum_favorable = excursion_rows
        .iter()
        .max_by(|left, right| left.0.total_cmp(&right.0))?;
    let maximum_adverse = excursion_rows
        .iter()
        .min_by(|left, right| left.0.total_cmp(&right.0))?;
    let digest = format!(
        "sha256:{:x}",
        sha2::Sha256::digest(source_ids.join("\n").as_bytes())
    );
    let path = serde_json::json!({
        "schemaVersion":1,
        "status":"complete",
        "sourceSystem":entry.source_system,
        "pathSourceSystem":"feed_handlers.book_stream",
        "sourceEpoch":entry.source_epoch,
        "symbol":entry.symbol,
        "entryQuote":events.first(),
        "exitQuote":last,
        "sourceEvents":events,
        "mfeMaeBasis":"gross_executable_from_last_entry_fill",
        "maximum_favorable_excursion_percent":maximum_favorable.0,
        "maximum_favorable_excursion_at_ms":maximum_favorable.1,
        "maximum_adverse_excursion_percent":maximum_adverse.0,
        "maximum_adverse_excursion_at_ms":maximum_adverse.1,
        "coverage":{
            "sourceEpoch":entry.source_epoch,
            "entrySourceSystem":entry.source_system,
            "pathSourceSystem":"feed_handlers.book_stream",
            "sourceCursorStart":entry.source_cursor,
            "sourceCursorEnd":last_cursor,
            "eventCount":source_ids.len(),
            "maximumGapMs":maximum_gap_ms,
            "sampleIntervalMs":sample_interval_ms,
            "freshnessMaxAgeMs":freshness_limit,
            "sourceEventIdsSha256":digest,
        }
    });
    let entry_quote = strategy::ExecutableEvidenceQuote {
        source_system: entry.source_system.clone(),
        source_epoch: entry.source_epoch.clone(),
        source_cursor: entry.source_cursor,
        source_record_id: entry.source_record_id.clone(),
        timestamp_ms: entry.quote_timestamp_ms,
        bid: entry.bid,
        ask: entry.ask,
    };
    Some((entry_quote, exit, path))
}

fn attach_authoritative_outcome_lineage(
    mut context: strategy::TradeReplayContext,
    position: &TraderPosition,
    response: &serde_json::Value,
    identity: Option<&CanonicalLifecycleIdentity>,
    outcome_key: &str,
    independent_reconciliation: Option<strategy::IndependentClosedTradeReconciliation>,
) -> strategy::TradeReplayContext {
    let Some(identity) = identity else {
        return context;
    };
    let exit_fills = response
        .get("fill_evidence")
        .and_then(serde_json::Value::as_array);
    let mut exit_fill_ids = Vec::new();
    let mut currencies = position
        .entry_fee_currencies
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut fees_complete = position.entry_fill_costs_complete
        && !position.entry_fill_ids.is_empty()
        && response
            .get("fee_complete")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
    if let Some(fills) = exit_fills {
        if fills.is_empty() {
            fees_complete = false;
        }
        for fill in fills {
            if let Some(fill_id) = fill
                .get("fill_id")
                .and_then(serde_json::Value::as_str)
                .filter(|fill_id| !fill_id.trim().is_empty())
            {
                exit_fill_ids.push(fill_id.to_owned());
            } else {
                fees_complete = false;
            }
            if fill.get("fee_known").and_then(serde_json::Value::as_bool) != Some(true) {
                fees_complete = false;
            }
            if let Some(currency) = fill
                .get("fee_currency")
                .and_then(serde_json::Value::as_str)
                .filter(|currency| !currency.trim().is_empty())
            {
                currencies.insert(currency.to_owned());
            } else {
                fees_complete = false;
            }
        }
    } else {
        fees_complete = false;
    }
    let fee_currency = (currencies.len() == 1).then(|| currencies.into_iter().next().unwrap());
    fees_complete &= fee_currency.is_some();
    let receipt_matches_fills = independent_reconciliation.as_ref().is_some_and(|receipt| {
        receipt.schema_version == 1
            && receipt.status == strategy::IndependentClosedTradeReconciliationStatus::Reconciled
            && receipt.source == "paper_exchange_settled_execution_exact_id_lookup"
            && receipt.canonical_trade_id == identity.trade_id
            && receipt.episode_id == identity.episode_id
            && receipt.opportunity_id == identity.opportunity_id
            && receipt.entry_fill_ids == position.entry_fill_ids
            && receipt.exit_fill_ids == exit_fill_ids
            && receipt.fills.len() == receipt.entry_fill_ids.len() + receipt.exit_fill_ids.len()
            && receipt
                .fills
                .iter()
                .take(receipt.entry_fill_ids.len())
                .zip(&receipt.entry_fill_ids)
                .all(|(fill, id)| {
                    fill.role == strategy::ReconciledExecutionRole::Entry && fill.pm_fill_id == *id
                })
            && receipt
                .fills
                .iter()
                .skip(receipt.entry_fill_ids.len())
                .zip(&receipt.exit_fill_ids)
                .all(|(fill, id)| {
                    fill.role == strategy::ReconciledExecutionRole::Exit && fill.pm_fill_id == *id
                })
    });
    let independent_reconciliation = receipt_matches_fills
        .then_some(independent_reconciliation)
        .flatten()
        .map(compact_reconciliation_receipt_for_learning);
    // The replay context already contains the measured entry/exit prices and
    // quantities. Its cost flag becomes complete only when the exact fee
    // lineage for both sides passes the checks above.
    context.execution_costs_complete = fees_complete;
    let source_event_id = position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("live_worker_event_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    context.lineage = Some(strategy::TradeOutcomeLineage {
        outcome_event_id: format!("trade:{outcome_key}"),
        source_event_id,
        episode_id: Some(identity.episode_id.clone()),
        opportunity_id: Some(identity.opportunity_id.clone()),
        trade_id: Some(identity.trade_id.clone()),
        profile_hash: identity.profile_hash.clone(),
        profile_version: identity.profile_version,
        execution_mode: Some(identity.execution_mode.clone()),
        entry_policy: Some(identity.entry_policy.clone()),
        source: Some(identity.source.clone()),
        entry_fill_ids: position.entry_fill_ids.clone(),
        exit_fill_ids,
        fee_currency,
        fees_complete,
        evidence_gain_correlation: position
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("evidence_gain_correlation_id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        structure_attribution: identity.structure_attribution.clone(),
        structure_policy_reference: identity.structure_policy_reference.clone(),
        executable_arm_evidence: executable_arm_evidence_from_position(
            position,
            identity,
            outcome_key,
            context.exit_timestamp_ms,
            response,
            receipt_matches_fills,
        ),
        independent_reconciliation,
    });
    context
}

/// Preserve every source field the independent Learning verifier checks while
/// removing redundant fields from the nested Paper Exchange event envelopes.
/// The authoritative receipt IDs, fill values, fee schedule, and epochs remain
/// independently verifiable, but are not serialized a second time verbatim.
fn compact_reconciliation_receipt_for_learning(
    mut receipt: strategy::IndependentClosedTradeReconciliation,
) -> strategy::IndependentClosedTradeReconciliation {
    for fill in &mut receipt.fills {
        let settlement = &fill.settlement_event;
        fill.settlement_event = serde_json::json!({
            "schema_version":settlement["schema_version"],
            "event_type":settlement["event_type"],
            "event_id":settlement["event_id"],
            "execution_id":settlement["execution_id"],
            "execution_origin":settlement["execution_origin"],
            "order_id":settlement["order_id"],
            "symbol":settlement["symbol"],
            "side":settlement["side"],
            "quantity":settlement["quantity"],
            "price":settlement["price"],
            "fee":settlement["fee"],
            "fee_currency":settlement["fee_currency"],
            "fee_schedule_id":settlement["fee_schedule_id"],
            "fee_schedule_version":settlement["fee_schedule_version"],
            "source_epoch":settlement["source_epoch"],
            "source_cursor":settlement["source_cursor"],
            "source_record_id":settlement["source_record_id"],
            "source_timestamp_utc_ms":settlement["source_timestamp_utc_ms"],
            "source_system":settlement["source_system"],
        });
        let schedule = &fill.fee_schedule_event;
        fill.fee_schedule_event = serde_json::json!({
            "schema_version":schedule["schema_version"],
            "event_type":schedule["event_type"],
            "event_id":schedule["event_id"],
            "source_system":schedule["source_system"],
            "source_epoch":schedule["source_epoch"],
            "source_cursor":schedule["source_cursor"],
            "source_record_id":schedule["source_record_id"],
            "source_timestamp_utc_ms":schedule["source_timestamp_utc_ms"],
            "symbol":schedule["symbol"],
            "fee_schedule_id":schedule["fee_schedule_id"],
            "fee_schedule_version":schedule["fee_schedule_version"],
            "effective_from_utc_ms":schedule["effective_from_utc_ms"],
            "effective_to_utc_ms":schedule["effective_to_utc_ms"],
            "maker_rate":schedule["maker_rate"],
            "taker_rate":schedule["taker_rate"],
        });
    }
    receipt
}

fn apply_auto_fill(
    positions: &mut BTreeMap<String, TraderPosition>,
    symbol: &str,
    side: &str,
    quantity: f64,
    price: f64,
    fee: f64,
    order_type: &str,
    context: &str,
    count_entry: bool,
    horizon_take_profit_percent: Option<f64>,
) -> (f64, Option<String>) {
    let position = positions.entry(symbol.to_owned()).or_default();
    let old = position.quantity;
    let incoming = if side == "buy" { quantity } else { -quantity };
    if old == 0.0 || old.signum() == incoming.signum() {
        if position.entry_order_types.is_empty() && !position.entry_order_type.is_empty() {
            position.entry_order_types.push(
                position
                    .entry_order_type
                    .split(" · ")
                    .next()
                    .unwrap_or(&position.entry_order_type)
                    .to_owned(),
            );
        }
        let entry_kind = order_type
            .split(" · ")
            .next()
            .unwrap_or(order_type)
            .to_owned();
        if !position
            .entry_order_types
            .iter()
            .any(|kind| kind == &entry_kind)
        {
            position.entry_order_types.push(entry_kind);
        }
        // A changed entry basis starts a fresh profit-protection trail.
        position.profit_protection_peak_return_percent = None;
        position.thesis_failure_confirmation_count = 0;
        position.thesis_failure_last_signal_timestamp_ms = 0;
        if old == 0.0 {
            position.take_profit_deferred_at_ms = None;
            position.entries = 1;
            position.entry_timestamp_ms = current_time_ms();
            position.price_path.clear();
            position.price_path_total_samples = 0;
            position.price_path_truncated = false;
            position.price_path_memory_window_truncated = false;
            position.price_path_finalized = false;
            position.price_path_restart_interrupted = false;
            position.price_path_gross_mfe_percent = None;
            position.price_path_gross_mae_percent = None;
            position.price_path_event_sample_count = 0;
            position.price_path_event_metrics_complete = false;
            position.price_path_last_event_quote_source_system = None;
            position.price_path_last_event_quote_source_epoch = None;
            position.price_path_last_event_quote_source_cursor = None;
            position.price_path_last_event_quote_source_record_id = None;
            position.price_path_last_event_timestamp_ms = None;
            position.price_path_event_maximum_gap_ms = 0;
            position.price_path_threshold_crossings.clear();
            position.initial_entry_notional = incoming.abs() * price;
            position.total_fees_paid = fee;
            position.total_entry_fees_paid = fee;
            position.entry_fill_ids.clear();
            position.entry_fill_links.clear();
            position.entry_fee_currencies.clear();
            position.entry_fill_costs_complete = true;
            position.initial_risk_reference = None;
            position.price_path_epoch = None;
            position.exit_parameter_provenance = None;
            position.executable_entry_context = None;
        } else {
            if position.initial_entry_notional <= 0.0 {
                position.initial_entry_notional = old.abs() * position.average_entry_price;
            }
            position.initial_entry_notional += incoming.abs() * price;
            position.total_fees_paid += fee;
            position.total_entry_fees_paid += fee;
            if count_entry {
                position.entries = position.entries.saturating_add(1);
            }
        }
        let total = old.abs() + incoming.abs();
        position.average_entry_price =
            (old.abs() * position.average_entry_price + incoming.abs() * price) / total;
        position.quantity = old + incoming;
        position.entry_fees += fee;
        if let Some(target) = horizon_take_profit_percent {
            position.horizon_take_profit_percent = Some(
                position
                    .horizon_take_profit_percent
                    .map_or(target, |current| current.max(target)),
            );
        }
        if position.entry_order_type.is_empty() {
            position.entry_order_type = order_type.to_owned();
            position.entry_context = context.to_owned();
            position.scout_entry = context.starts_with("scout:");
        } else if !context.starts_with("scout:") {
            // The aggregate position is real as soon as any real strategy adds to it.
            position.scout_entry = false;
        }
        return (0.0, None);
    }
    let entry_type = if position.entry_order_type.is_empty() {
        order_type.to_owned()
    } else {
        position.entry_order_type.clone()
    };
    let entry_context = if position.entry_context.is_empty() {
        context.to_owned()
    } else {
        position.entry_context.clone()
    };
    let closed = old.abs().min(incoming.abs());
    let entry_fee_closed = position.entry_fees * (closed / old.abs());
    let closing_fee = fee * (closed / incoming.abs());
    let pnl = closed
        * if old > 0.0 {
            price - position.average_entry_price
        } else {
            position.average_entry_price - price
        }
        - entry_fee_closed
        - closing_fee;
    position.realized_pnl += pnl;
    let net = old + incoming;
    if net.abs() < 1e-12 {
        *position = TraderPosition::default();
    } else if net.signum() != old.signum() {
        position.profit_protection_peak_return_percent = None;
        position.quantity = net;
        position.average_entry_price = price;
        position.entry_fees = fee - closing_fee;
        position.realized_pnl = 0.0;
        position.initial_entry_notional = net.abs() * price;
        position.total_fees_paid = fee - closing_fee;
        position.total_entry_fees_paid = fee - closing_fee;
        position.entry_order_type = order_type.to_owned();
        position.entry_order_types = vec![
            order_type
                .split(" · ")
                .next()
                .unwrap_or(order_type)
                .to_owned(),
        ];
        position.entry_context = context.to_owned();
        position.scout_entry = context.starts_with("scout:");
        position.entries = 1;
        position.horizon_take_profit_percent = horizon_take_profit_percent;
        position.take_profit_deferred_at_ms = None;
        position.entry_fill_ids.clear();
        position.entry_fill_links.clear();
        position.entry_fee_currencies.clear();
        position.entry_fill_costs_complete = true;
        position.initial_risk_reference = None;
        position.price_path.clear();
        position.price_path_total_samples = 0;
        position.price_path_truncated = false;
        position.price_path_memory_window_truncated = false;
        position.price_path_restart_interrupted = false;
        position.price_path_gross_mfe_percent = None;
        position.price_path_gross_mae_percent = None;
        position.price_path_event_sample_count = 0;
        position.price_path_event_metrics_complete = false;
        position.price_path_last_event_quote_source_system = None;
        position.price_path_last_event_quote_source_epoch = None;
        position.price_path_last_event_quote_source_cursor = None;
        position.price_path_last_event_quote_source_record_id = None;
        position.price_path_last_event_timestamp_ms = None;
        position.price_path_event_maximum_gap_ms = 0;
        position.price_path_threshold_crossings.clear();
        position.price_path_epoch = None;
        position.entry_timestamp_ms = current_time_ms();
        position.entry_decision_id = None;
        position.trade_id = None;
        position.lifecycle_identity = None;
        position.strategy_decision = None;
        position.exit_parameter_provenance = None;
        position.executable_entry_context = None;
        position.stop_loss_percent = None;
        position.take_profit_percent = None;
        position.protective_stops.clear();
    } else {
        position.quantity = net;
        position.entry_fees -= entry_fee_closed;
        position.total_fees_paid += fee;
    }
    (pnl, Some(format!("{entry_context}:{entry_type}")))
}

fn apply_strategy_position_fill(
    strategy_positions: &mut BTreeMap<String, BTreeMap<String, TraderPosition>>,
    aggregate_positions: &mut BTreeMap<String, TraderPosition>,
    symbol: &str,
    strategy: &str,
    side: &str,
    quantity: f64,
    price: f64,
    fee: f64,
    order_type: &str,
    context: &str,
    count_entry: bool,
    horizon_take_profit_percent: Option<f64>,
    decision_id: Option<&str>,
    strategy_decision: Option<&serde_json::Value>,
    stop_loss_percent: Option<f64>,
    take_profit_percent: Option<f64>,
) -> (f64, Option<String>) {
    let canonical_strategy = canonical_strategy_from_position_key(strategy).to_owned();
    let assignment = strategy_decision
        .and_then(|decision| decision.get("scout_execution_assignment"))
        .cloned()
        .and_then(|value| serde_json::from_value::<ScoutExecutionAssignment>(value).ok());
    let position_key = if strategy.contains("::scout-arm:v1:") {
        strategy.to_owned()
    } else {
        strategy_position_key(&canonical_strategy, assignment.as_ref())
    };
    let reversed_position = strategy_positions
        .get(symbol)
        .and_then(|lots| lots.get(&position_key))
        .is_some_and(|position| {
            position.quantity.abs() > 1e-12
                && position.quantity.signum() != if side == "buy" { 1.0 } else { -1.0 }
        });
    let mut one_position = BTreeMap::new();
    if let Some(position) = strategy_positions
        .get(symbol)
        .and_then(|lots| lots.get(&position_key))
    {
        one_position.insert(position_key.clone(), position.clone());
    }
    let result = apply_auto_fill(
        &mut one_position,
        &position_key,
        side,
        quantity,
        price,
        fee,
        order_type,
        context,
        count_entry,
        horizon_take_profit_percent,
    );
    let updated = one_position.remove(&position_key).unwrap_or_default();
    let active = updated.quantity.abs() > 1e-12;
    let lots = strategy_positions.entry(symbol.to_owned()).or_default();
    if active {
        let mut updated = updated;
        updated.strategy = Some(canonical_strategy.clone());
        updated.scout_arm_position_key = assignment.as_ref().map(|_| position_key.clone());
        // One strategy/symbol lot can receive add-on fills. Keep its original
        // trade key so every later exit stays attached to the same position.
        if updated.entry_decision_id.is_none() {
            updated.entry_decision_id = decision_id.map(str::to_owned);
        }
        if updated.trade_id.is_none() {
            updated.trade_id = decision_id.map(str::to_owned);
        }
        if updated.strategy_decision.is_none() {
            updated.strategy_decision = strategy_decision.cloned();
        }
        if updated.stop_loss_percent.is_none() {
            updated.stop_loss_percent = stop_loss_percent;
        }
        if updated.take_profit_percent.is_none() {
            updated.take_profit_percent = take_profit_percent;
        }
        if reversed_position || updated.price_path_epoch.is_none() {
            updated.price_path_epoch = updated.trade_id.as_ref().map(|trade_id| {
                format!(
                    "auto-trader-position-path:v1:{}:{trade_id}",
                    updated.entry_timestamp_ms
                )
            });
        }
        lots.insert(position_key.clone(), updated);
    } else {
        lots.remove(&position_key);
    }
    let category_key =
        strategy_category_key(strategy_category(Some(&canonical_strategy))).to_owned();
    let category_entries = lots
        .values()
        .filter(|position| {
            strategy_category(position.strategy.as_deref())
                == strategy_category(Some(&canonical_strategy))
        })
        .map(|position| position.entries)
        .sum::<u32>();
    if let Some(aggregate) = aggregate_positions.get_mut(symbol) {
        if category_entries > 0 {
            aggregate
                .entries_by_category
                .insert(category_key, category_entries);
        } else {
            aggregate.entries_by_category.remove(&category_key);
        }
    }
    if lots.is_empty() {
        strategy_positions.remove(symbol);
    }
    result
}

fn signal_decision_id(signal: &Signal) -> String {
    if let Some(assignment) = scout_assignment_for_signal(signal) {
        return format!("scout-arm:v1:{}", assignment.request_id);
    }
    let worker_event_id = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("live_worker_event_id"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let profile_id = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| {
            decision
                .get("learning_profile_id")
                .or_else(|| decision.get("scout_parameter_profile_id"))
        })
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let cycle_id = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("entry_cycle_id"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if worker_event_id.is_empty() && profile_id.is_empty() && cycle_id.is_empty() {
        return format!(
            "{}|{}|{}",
            signal.timestamp, signal.symbol, signal.direction
        );
    }
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        cycle_id,
        signal.timestamp,
        signal.symbol,
        signal.direction,
        signal.strategy.as_deref().unwrap_or_default(),
        profile_id,
        worker_event_id,
    )
}

static LAST_ORDER_TIMESTAMP_MS: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "benchmark-support")]
pub(super) fn reset_order_timestamp_for_benchmark(now_ms: u64) {
    LAST_ORDER_TIMESTAMP_MS.store(now_ms.saturating_sub(1), Ordering::Relaxed);
}

fn next_unique_order_timestamp(now: u64) -> u64 {
    loop {
        let previous = LAST_ORDER_TIMESTAMP_MS.load(Ordering::Relaxed);
        let next = now.max(previous.saturating_add(1));
        if LAST_ORDER_TIMESTAMP_MS
            .compare_exchange(previous, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return next;
        }
    }
}

fn record_strategy_order_realized_pnl(order: &mut TraderOrder, realized_delta: f64) {
    order.strategy_realized_pnl =
        Some(order.strategy_realized_pnl.unwrap_or_default() + realized_delta);
    let today = utc_day();
    if order.strategy_realized_pnl_day.as_deref() != Some(today.as_str()) {
        order.strategy_realized_pnl_day = Some(today);
        order.strategy_realized_pnl_today = Some(0.0);
    }
    order.strategy_realized_pnl_today =
        Some(order.strategy_realized_pnl_today.unwrap_or_default() + realized_delta);
}

fn effective_audit_entry_threshold(
    parameters: &serde_json::Map<String, serde_json::Value>,
    key: StrategyParameterKey,
    market_regime: Option<&str>,
) -> Option<f64> {
    market_regime
        .and_then(|regime| key.regime_threshold(regime))
        .and_then(|regime_key| parameters.get(regime_key.as_str()))
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite())
        .or_else(|| {
            parameters
                .get(key.as_str())
                .and_then(serde_json::Value::as_f64)
                .filter(|value| value.is_finite())
        })
}

fn signal_audit_payload(
    signal: &Signal,
    stage: &str,
    timestamp: u64,
    status: &str,
    reason: Option<&str>,
    exploratory: Option<bool>,
    stop_loss_percent: f64,
    take_profit_percent: f64,
) -> serde_json::Value {
    let decision_id = signal_decision_id(signal);
    let mut audited_components = serde_json::to_value(&signal.components).unwrap_or_default();
    if let (Some(component_values), Some(parameters)) = (
        audited_components.as_object_mut(),
        signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(serde_json::Value::as_object),
    ) {
        for key in [
            StrategyParameterKey::MinimumMomentum,
            StrategyParameterKey::MinimumFlowImbalance,
            StrategyParameterKey::MinimumBookImbalance,
            StrategyParameterKey::MinimumVwapDislocationBps,
            StrategyParameterKey::MinimumAbsorptionPressure,
        ] {
            if let Some(value) =
                effective_audit_entry_threshold(parameters, key, signal.market_regime.as_deref())
            {
                component_values
                    .insert(format!("{}_floor", key.as_str()), serde_json::json!(value));
            }
        }
    }
    let mut payload = serde_json::json!({
        "record_schema_version": 3,
        "decision_id": decision_id,
        "stage": stage,
        "timestamp": timestamp,
        "signal_timestamp": signal.timestamp,
        "symbol": signal.symbol,
        "direction": signal.direction,
        "score": signal.score,
        "strength": signal.strength,
        "signal_strategy_candidate": signal.strategy_candidate,
        "daily_cold_start_candidate_eligible": is_daily_cold_start_exploration_candidate(signal),
        "strength_size_multiplier": signal_confidence_size_multiplier(signal),
        "confidence_size_multiplier": signal_confidence_size_multiplier(signal),
        "ranging_probability": signal.ranging_probability,
        "market_context": market_context(signal),
        // Keep execution audit strategy aligned with the entry order fallback.
        "strategy": signal.strategy.as_deref().unwrap_or("unattributed"),
        "strategy_decision": signal.strategy_decision,
        "market_regime": signal.market_regime,
        "news_attribution": signal.news_attribution,
        "entry_gate": signal.entry_gate,
        "signal_components": audited_components,
        "exploratory": exploratory,
        "stop_loss_percent": stop_loss_percent,
        "take_profit_percent": take_profit_percent,
        "status": status,
        "reason": reason,
    });
    if let Some(decision) = signal.strategy_decision.as_ref() {
        payload["learning_profile_id"] = decision
            .get("learning_profile_id")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        payload["learning_profile_version"] = decision
            .get("learning_profile_version")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        payload["effective_exit_protection_parameters"] = decision
            .get("effective_exit_protection_parameters")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        payload["learned_exit_protection_policy"] = decision
            .get("learned_exit_protection_policy")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
    }
    if stage == "entry" || (stage == "decision" && matches!(status, "selected" | "scouted")) {
        payload["trade_id"] = serde_json::json!(decision_id);
    }
    payload
}

fn strategy_rejection_audit_payload(
    signal: &Signal,
    strategy: &str,
    reason: &str,
    timestamp_ms: u64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    phase: &str,
) -> serde_json::Value {
    let mut payload = signal_audit_payload(
        signal,
        "strategy_rejection",
        timestamp_ms,
        "rejected",
        Some(reason),
        None,
        stop_loss_percent,
        take_profit_percent,
    );
    payload["decision_id"] = serde_json::json!(format!(
        "{}|strategy:{strategy}|phase:{phase}|audit:{timestamp_ms}",
        signal_decision_id(signal),
    ));
    let mut entry_gate = signal
        .entry_gate
        .clone()
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    entry_gate["selection_mode"] = serde_json::json!("strategy_rejection");
    entry_gate["rejection_reasons"] = serde_json::json!([reason]);
    payload["entry_gate"] = entry_gate;
    if phase == "daily_execution" || phase == "async_submission" {
        let gate_id = if phase == "daily_execution" {
            "daily_strategy_execution"
        } else {
            "async_order_submission"
        };
        payload["execution_gate"] = serde_json::json!({
            "gate_id": gate_id,
            "stage": "post_selection_execution",
            "status": "blocked",
            "result_status": "rejected",
            "reason": reason,
            "evaluated": true,
            "order_submitted": false,
            "short_circuited": true,
            "subsequent_checks": "not_evaluated_after_block",
        });
        payload["gate_path"] = serde_json::json!([
            {
                "stage": "candidate_selection",
                "status": "selected",
                "selection_mode": signal.entry_gate.as_ref().and_then(|gate| gate.get("selection_mode")),
                "gate": signal.entry_gate.as_ref(),
            },
            {
                "stage": "execution",
                "status": "blocked",
                "gate_id": gate_id,
                "reason": reason,
                "evaluated": true,
                "short_circuited": true,
                "subsequent_checks": "not_evaluated_after_block",
            }
        ]);
    }
    payload
}

fn strategy_rejection_audit_payload_with_gate_measurements(
    signal: &Signal,
    strategy: &str,
    reason: &str,
    timestamp_ms: u64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    phase: &str,
    measurements: &[strategy::StrategyGateMeasurement],
) -> serde_json::Value {
    let mut payload = strategy_rejection_audit_payload(
        signal,
        strategy,
        reason,
        timestamp_ms,
        stop_loss_percent,
        take_profit_percent,
        phase,
    );
    attach_strategy_rejection_gate_measurements(&mut payload, measurements);
    payload
}

#[cfg(feature = "benchmark-support")]
#[doc(hidden)]
pub fn test_support_strategy_rejection_audit_payload_with_gate_measurements(
    signal: &Signal,
    strategy: &str,
    reason: &str,
    timestamp_ms: u64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    phase: &str,
    measurements: &[strategy::StrategyGateMeasurement],
) -> serde_json::Value {
    strategy_rejection_audit_payload_with_gate_measurements(
        signal,
        strategy,
        reason,
        timestamp_ms,
        stop_loss_percent,
        take_profit_percent,
        phase,
        measurements,
    )
}

fn attach_strategy_rejection_gate_measurements(
    payload: &mut serde_json::Value,
    measurements: &[strategy::StrategyGateMeasurement],
) {
    if measurements.is_empty() {
        return;
    }
    let entry_gate = payload
        .get_mut("entry_gate")
        .and_then(serde_json::Value::as_object_mut);
    let Some(entry_gate) = entry_gate else {
        return;
    };
    if let Some(primary) = measurements.iter().find(|measurement| {
        measurement.status == "failed"
            && matches!(
                measurement.gate_id.as_str(),
                "strength_floor" | "range_probability_floor" | "range_edge_location"
            )
    }) {
        entry_gate.insert(
            "gate_id".to_owned(),
            serde_json::Value::String(primary.gate_id.clone()),
        );
    }
    if let Ok(value) = serde_json::to_value(measurements) {
        entry_gate.insert("measurements".to_owned(), value);
    }
}

#[cfg(test)]
mod strategy_rejection_gate_payload_tests {
    use super::*;

    #[test]
    fn structured_gate_evidence_sets_canonical_id_and_preserves_exact_values() {
        let mut payload = serde_json::json!({
            "entry_gate": { "selection_mode": "strategy_rejection" }
        });
        let measurements = [strategy::StrategyGateMeasurement {
            gate_id: "range_probability_floor".to_owned(),
            observed: Some(0.35),
            operator: ">=".to_owned(),
            required: 0.70,
            unit: None,
            status: "failed".to_owned(),
        }];
        attach_strategy_rejection_gate_measurements(&mut payload, &measurements);
        assert_eq!(payload["entry_gate"]["gate_id"], "range_probability_floor");
        assert_eq!(payload["entry_gate"]["measurements"][0]["observed"], 0.35);
        assert_eq!(payload["entry_gate"]["measurements"][0]["required"], 0.70);
        assert_eq!(payload["entry_gate"]["measurements"][0]["status"], "failed");
    }

    #[test]
    fn directional_strategy_measurements_serialize_without_legacy_primary_id() {
        let mut payload = serde_json::json!({
            "entry_gate": { "selection_mode": "strategy_rejection" }
        });
        let measurements = [
            ("momentum_floor", 0.03, ">", 0.05, Some("percent")),
            (
                "trade_flow_imbalance_floor",
                0.20,
                ">=",
                0.30,
                Some("ratio"),
            ),
            (
                "trade_flow_price_confirmation",
                -0.01,
                ">",
                0.0,
                Some("percent"),
            ),
            (
                "order_book_imbalance_floor",
                0.10,
                ">=",
                0.25,
                Some("ratio"),
            ),
            (
                "opposing_absorption_pressure_floor",
                0.25,
                ">=",
                0.40,
                Some("ratio"),
            ),
            ("vwap_dislocation_floor", 3.0, ">=", 4.0, Some("bps")),
            ("own_primary_sma", 99.5, ">", 100.0, None),
            ("own_secondary_sma", 98.0, ">", 101.0, None),
        ]
        .into_iter()
        .map(
            |(gate_id, observed, operator, required, unit)| strategy::StrategyGateMeasurement {
                gate_id: gate_id.to_owned(),
                observed: Some(observed),
                operator: operator.to_owned(),
                required,
                unit: unit.map(str::to_owned),
                status: "failed".to_owned(),
            },
        )
        .collect::<Vec<_>>();

        attach_strategy_rejection_gate_measurements(&mut payload, &measurements);

        assert!(payload["entry_gate"].get("gate_id").is_none());
        let serialized = payload["entry_gate"]["measurements"].as_array().unwrap();
        assert_eq!(serialized.len(), measurements.len());
        for (actual, expected) in serialized.iter().zip(measurements) {
            assert_eq!(actual["gateId"], expected.gate_id);
            assert_eq!(actual["observed"], expected.observed.unwrap());
            assert_eq!(actual["operator"], expected.operator);
            assert_eq!(actual["required"], expected.required);
            match expected.unit {
                Some(unit) => assert_eq!(actual["unit"], unit),
                None => assert!(actual["unit"].is_null()),
            }
            assert_eq!(actual["status"], expected.status);
        }
    }

    #[test]
    fn unavailable_strategy_measurement_preserves_null_and_does_not_claim_failed_gate() {
        let mut payload = serde_json::json!({
            "entry_gate": { "selection_mode": "strategy_rejection" }
        });
        let measurements = [strategy::StrategyGateMeasurement {
            gate_id: "momentum_floor".to_owned(),
            observed: None,
            operator: ">".to_owned(),
            required: 0.02,
            unit: Some("percent".to_owned()),
            status: "unavailable".to_owned(),
        }];

        attach_strategy_rejection_gate_measurements(&mut payload, &measurements);

        assert!(payload["entry_gate"].get("gate_id").is_none());
        let serialized = &payload["entry_gate"]["measurements"][0];
        assert_eq!(serialized["gateId"], "momentum_floor");
        assert!(serialized["observed"].is_null());
        assert_eq!(serialized["operator"], ">");
        assert_eq!(serialized["required"], 0.02);
        assert_eq!(serialized["unit"], "percent");
        assert_eq!(serialized["status"], "unavailable");
    }
}

fn daily_execution_blocker_audit_payload(
    signal: &Signal,
    strategy: &str,
    reason: &str,
    result_status: &str,
    timestamp_ms: u64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    exploratory: bool,
) -> serde_json::Value {
    let mut payload = strategy_rejection_audit_payload(
        signal,
        strategy,
        reason,
        timestamp_ms,
        stop_loss_percent,
        take_profit_percent,
        "daily_execution",
    );
    payload["exploratory"] = serde_json::json!(exploratory);
    payload["actual_order_path_status"] = serde_json::json!(result_status);
    payload["execution_gate"]["result_status"] = serde_json::json!(result_status);
    payload["gate_path"][1]["result_status"] = serde_json::json!(result_status);
    let mut entry_gate = signal
        .entry_gate
        .clone()
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    entry_gate["rejection_reasons"] = serde_json::json!([reason]);
    entry_gate["execution_result_status"] = serde_json::json!(result_status);
    payload["entry_gate"] = entry_gate;
    payload
}

fn queue_strategy_rejection_audit(
    state: &AutoTraderState,
    signal: &Signal,
    strategy: &str,
    reason: &str,
    timestamp_ms: u64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    phase: &str,
) {
    enqueue_strategy_rejection_audit(
        &state.audit_tx,
        signal,
        strategy,
        reason,
        timestamp_ms,
        stop_loss_percent,
        take_profit_percent,
        phase,
    );
}

fn queue_strategy_rejection_audit_with_gate_measurements(
    state: &AutoTraderState,
    signal: &Signal,
    strategy: &str,
    reason: &str,
    timestamp_ms: u64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    phase: &str,
    measurements: &[strategy::StrategyGateMeasurement],
) {
    let payload = strategy_rejection_audit_payload_with_gate_measurements(
        signal,
        strategy,
        reason,
        timestamp_ms,
        stop_loss_percent,
        take_profit_percent,
        phase,
        measurements,
    );
    queue_auto_trader_audit(state, payload);
}

fn enqueue_strategy_rejection_audit(
    queue: &AuditQueue,
    signal: &Signal,
    strategy: &str,
    reason: &str,
    timestamp_ms: u64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    phase: &str,
) -> AuditEnqueueResult {
    queue.enqueue(strategy_rejection_audit_payload(
        signal,
        strategy,
        reason,
        timestamp_ms,
        stop_loss_percent,
        take_profit_percent,
        phase,
    ))
}

fn queue_auto_trader_audit(state: &AutoTraderState, payload: serde_json::Value) {
    let is_execution = payload
        .get("stage")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|stage| {
            stage == "entry"
                || stage == "entry_fill"
                || stage == "dated_carry_entry"
                || stage.starts_with("exit")
        });
    let queue = if is_execution {
        &state.execution_audit_tx
    } else {
        &state.audit_tx
    };
    match queue.enqueue(payload) {
        // Decision rejections/skips are explicitly replaceable under pressure.
        // Evicting one is an accounted loss, but it must not pause trading:
        // critical decisions and all execution records remain queued. The
        // execution queue never evicts; an admission failure is always fatal.
        AuditEnqueueResult::Queued
        | AuditEnqueueResult::Coalesced
        | AuditEnqueueResult::EvictedOld => {}
        AuditEnqueueResult::Dropped => {
            let bit = if is_execution { 2 } else { 1 };
            state.audit_health.fetch_and(!bit, Ordering::Relaxed);
            if !state.audit_failure_latched.swap(true, Ordering::Relaxed) {
                crate::service_log!(
                    "ERROR",
                    "Auto-trader audit queue reached capacity; an audit event was dropped and new signal entries are paused until restart"
                );
            }
        }
    }
}

async fn store_auto_trader_audit(payload: &serde_json::Value) -> bool {
    match crate::service_rpc::insights_browser_request(
        "POST",
        "/signals/auto-trader-audit",
        Some(payload.clone()),
    )
    .await
    {
        Ok(response) if (200..300).contains(&response.status) => true,
        Ok(response) => {
            crate::service_log!(
                "ERROR",
                "Auto-trader audit write failed with status {}",
                response.status
            );
            false
        }
        Err(error) => {
            crate::service_log!("ERROR", "Auto-trader audit write failed: {error}");
            false
        }
    }
}

async fn store_auto_trader_audit_batch(payloads: &[serde_json::Value]) -> bool {
    const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;
    if payloads.len() == 1 && serialized_json_value_bytes(&payloads[0]) > MAX_BATCH_BYTES {
        // Preserve the pre-batch route for a single event that cannot fit the
        // bounded batch envelope; never split or reject an audit identity.
        return store_auto_trader_audit(&payloads[0]).await;
    }
    let payload = serde_json::Value::Array(payloads.to_vec());
    match crate::service_rpc::insights_browser_request(
        "POST",
        "/signals/auto-trader-audit/batch",
        Some(payload),
    )
    .await
    {
        Ok(response) if (200..300).contains(&response.status) => true,
        Ok(response) => {
            crate::service_log!(
                "ERROR",
                "Auto-trader audit batch write failed with status {}",
                response.status
            );
            false
        }
        Err(error) => {
            crate::service_log!("ERROR", "Auto-trader audit batch write failed: {error}");
            false
        }
    }
}

async fn store_auto_trader_audit_batch_until_saved(
    payloads: &[serde_json::Value],
    audit_health: &AtomicU64,
    healthy_bit: u64,
) {
    let mut retry_delay = Duration::from_secs(1);
    while !store_auto_trader_audit_batch(payloads).await {
        if audit_health.fetch_and(!healthy_bit, Ordering::Relaxed) & healthy_bit != 0 {
            crate::service_log!(
                "ERROR",
                "Auto-trader audit persistence unavailable; new signal entries are paused while queued batches retry"
            );
        }
        tokio::time::sleep(retry_delay).await;
        retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
    }
}

async fn store_execution_audit_until_saved(
    payload: &serde_json::Value,
    audit_health: &AtomicU64,
    healthy_bit: u64,
) {
    let mut retry_delay = Duration::from_secs(1);
    while !store_auto_trader_audit(payload).await {
        if audit_health.fetch_and(!healthy_bit, Ordering::Relaxed) & healthy_bit != 0 {
            crate::service_log!(
                "ERROR",
                "Auto-trader audit persistence unavailable; new signal entries are paused while queued events retry"
            );
        }
        tokio::time::sleep(retry_delay).await;
        retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
    }
}

#[cfg(test)]
mod strategy_lot_pnl_tests {
    use super::*;

    fn fill_response(
        client_order_id: &str,
        fill_id: &str,
        quantity: f64,
        price: f64,
    ) -> serde_json::Value {
        serde_json::json!({
            "filled_quantity": quantity,
            "estimated_fee": 0.01,
            "fee_complete": true,
            "fill_evidence": [{
                "id": format!("pm-row-{fill_id}"),
                "fill_id": fill_id,
                "parent_order_id": client_order_id,
                "client_order_id": client_order_id,
                "symbol": "BTC-USDT",
                "side": "buy",
                "quantity": quantity,
                "execution_price": price,
                "timestamp": 1_500,
                "decision_timestamp": 1_499,
                "decision_price": price,
                "decision_mid_price": price,
                "slippage": 0.0,
                "slippage_bps": 0.0,
                "fee": 0.01,
                "fee_known": true,
                "fee_currency": "USDT"
            }]
        })
    }

    #[test]
    fn trade_replay_costs_require_complete_exact_fee_lineage_on_both_sides() {
        let structure_attribution = strategy::StructureAttribution {
            schema_version: strategy::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "swing-failure".into(),
            detector_version: "1".into(),
            variant_id: "baseline".into(),
            parameters_sha256: format!("sha256:{}", "0".repeat(64)),
            parameters: None,
            opportunity_cluster_id: "cluster-entry-1".into(),
            arm_role: "baseline".into(),
            context: None,
        };
        let structure_policy_reference = strategy::StructurePolicyReference {
            policy_id: "policy-entry-1".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "0".repeat(64)),
            profile_id: "profile-cost-lineage".into(),
            profile_version: 1,
        };
        let identity = CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-cost-lineage".into(),
            episode_id: "episode-cost-lineage".into(),
            trade_id: "trade-cost-lineage".into(),
            profile_id: Some("profile-cost-lineage".into()),
            profile_hash: Some("sha256:v1:cost-lineage".into()),
            profile_version: Some(0),
            structure_attribution: Some(structure_attribution.clone()),
            structure_policy_reference: Some(structure_policy_reference.clone()),
            execution_mode: "paper".into(),
            entry_policy: "exploratory".into(),
            source: "auto_trader_entry_reservation".into(),
        };
        let position = TraderPosition {
            entry_fill_ids: vec!["entry-fill-1".into()],
            entry_fee_currencies: vec!["USDT".into()],
            entry_fill_costs_complete: true,
            strategy_decision: Some(serde_json::json!({
                "live_worker_event_id":"worker-event-1"
            })),
            ..TraderPosition::default()
        };
        let context = || strategy::TradeReplayContext {
            market_symbol: "AVAX-USDT".into(),
            entry_timestamp_ms: 1_000,
            exit_timestamp_ms: 2_000,
            side: "long".into(),
            entry_price: 6.45,
            exit_price: 6.428,
            quantity: 1.0,
            entry_fees: 0.01,
            exit_fees: 0.02,
            entry_walk_forward_evidence: None,
            execution_costs_complete: false,
            lineage: None,
        };
        let response = serde_json::json!({
            "fee_complete":true,
            "fill_evidence":[{
                "fill_id":"exit-fill-1",
                "fee_known":true,
                "fee_currency":"USDT"
            }]
        });

        let complete = attach_authoritative_outcome_lineage(
            context(),
            &position,
            &response,
            Some(&identity),
            "trade-cost-lineage",
            None,
        );
        assert!(complete.execution_costs_complete);
        let complete_lineage = complete.lineage.unwrap();
        assert!(complete_lineage.fees_complete);
        assert_eq!(
            complete_lineage.structure_attribution,
            Some(structure_attribution)
        );
        assert_eq!(
            complete_lineage.structure_policy_reference,
            Some(structure_policy_reference)
        );
        assert_eq!(
            complete_lineage.entry_fill_ids,
            vec!["entry-fill-1".to_owned()]
        );
        assert_eq!(
            complete_lineage.exit_fill_ids,
            vec!["exit-fill-1".to_owned()]
        );
        assert_eq!(complete_lineage.fee_currency.as_deref(), Some("USDT"));

        let incomplete_response = serde_json::json!({
            "fee_complete":true,
            "fill_evidence":[{
                "fill_id":"exit-fill-1",
                "fee_known":false,
                "fee_currency":"USDT"
            }]
        });
        let incomplete = attach_authoritative_outcome_lineage(
            context(),
            &position,
            &incomplete_response,
            Some(&identity),
            "trade-cost-lineage-incomplete",
            None,
        );
        assert!(!incomplete.execution_costs_complete);
        assert!(!incomplete.lineage.unwrap().fees_complete);

        let mismatched_currency_response = serde_json::json!({
            "fee_complete":true,
            "fill_evidence":[{
                "fill_id":"exit-fill-2",
                "fee_known":true,
                "fee_currency":"USD"
            }]
        });
        let mismatched_currency = attach_authoritative_outcome_lineage(
            context(),
            &position,
            &mismatched_currency_response,
            Some(&identity),
            "trade-cost-lineage-currency-mismatch",
            None,
        );
        assert!(!mismatched_currency.execution_costs_complete);
        assert!(!mismatched_currency.lineage.unwrap().fees_complete);
    }

    #[test]
    fn actual_structural_entry_context_reaches_learning_as_incomplete_source_evidence() {
        let attribution: strategy::StructureAttribution =
            serde_json::from_value(serde_json::json!({
                "schema_version":"structure_attribution:v1",
                "catalogue_id":"REV-SFP",
                "detector_id":"REV-SFP:v1",
                "detector_version":"REV-SFP:v1",
                "variant_id":"reclaim-close",
                "parameters_sha256":format!("sha256:{}", "a".repeat(64)),
                "parameters":{"lookback":3.0},
                "opportunity_cluster_id":"op1-0123456789abcdef0123456789abcdef",
                "arm_role":"candidate",
                "context":{
                    "scout_arm_evidence":{
                        "schema_version":1,
                        "request_id":"scout-request-1",
                        "comparison_id":"comparison-1",
                        "arm_id":"arm-stop-buffer-005",
                        "arm_role":"context",
                        "signal_timestamp_ms":100,
                        "evaluated_timestamp_ms":120,
                        "hypothesis":"stop buffer candidate",
                        "status":"untested",
                        "modeled_cost_status":"missing",
                        "blockers":["actual exit evidence pending"]
                    }
                }
            }))
            .unwrap();
        let identity = CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-1".into(),
            episode_id: "episode-1".into(),
            trade_id: "trade-1".into(),
            profile_id: Some("profile-1".into()),
            profile_hash: Some("sha256:profile".into()),
            profile_version: Some(1),
            structure_attribution: Some(attribution),
            structure_policy_reference: None,
            execution_mode: "paper".into(),
            entry_policy: "exploratory".into(),
            source: "auto_trader_entry_reservation".into(),
        };
        let mut position = TraderPosition::default();
        position.executable_entry_context = Some(serde_json::json!({
            "scout_execution_assignment":{
                "schemaVersion":1,"requestId":"request-1","sourceInsightEventId":"insights:event-1",
                "opportunityClusterId":"op1-0123456789abcdef0123456789abcdef",
                "familyId":"revsfp-family-test-1","pairedActionSha256":format!("sha256:{}", "a".repeat(64)),
                "comparisonId":"comparison-1","armId":"arm-stop-buffer-005","armRole":"candidate",
                "profileId":"profile-1","profileVersion":1,"decisionTimeMs":125,"expiresAtMs":2_000,
                "pairNotionalBudgetUsd":100.0,"pairStopRiskBudgetUsd":1.0,
                "armNotionalCapUsd":50.0,"armStopRiskCapUsd":0.5,
                "symbol":"BTC-USDT","strategy":"live-momentum","direction":"bullish",
                "sourceSignal":serde_json::to_value(strategy::Signal {
                    symbol:"BTC-USDT".into(), direction:"bullish".into(), timestamp:100,
                    strategy_candidate:true, strategy:Some("live-momentum".into()),
                    ..strategy::Signal::default()
                }).unwrap(),
                "attribution":identity.structure_attribution,
                "action":{"kind":"baseline"}
            },
            "decision_mark":{
                "symbol":"BTC-USDT","quote_timestamp_ms":125,"bid":99.0,"ask":101.0,
                "source_system":"paper_exchange.market_data_cache","source_epoch":"epoch-1",
                "source_cursor":25,"source_record_id":"paper-book:v1:epoch-1:BTC-USDT:25"
            },
            "depth":{
                "status":"complete","source_system":"paper_exchange.market_data_cache",
                "source_epoch":"epoch-1","source_cursor":25,"source_record_id":"book-25",
                "bid_depth_10bps":10000.0,"ask_depth_10bps":12000.0
            },
            "modeled_fill":{
                "model_id":"autotrader_deep_book_ioc_v1","eligibility":"eligible",
                "source_lineage":{"source_epoch":"epoch-1","source_cursor":25,"source_record_id":"book-25"}
            }
        }));
        let evidence = executable_arm_evidence_from_position(
            &position,
            &identity,
            "trade-1",
            150,
            &serde_json::json!({"fill_evidence":[]}),
            false,
        )
        .expect("exact Scout arm metadata and the source entry quote are retained");
        assert_eq!(evidence.comparison_id, "comparison-1");
        assert_eq!(evidence.arm_id, "arm-stop-buffer-005");
        assert_eq!(
            evidence.opportunity_cluster_id,
            "op1-0123456789abcdef0123456789abcdef"
        );
        assert_eq!(
            evidence.entry_quote.as_ref().unwrap().source_record_id,
            "paper-book:v1:epoch-1:BTC-USDT:25"
        );
        assert_eq!(
            evidence.disposition,
            strategy::ExecutableEvidenceDisposition::Incomplete
        );
        assert!(!evidence.is_certification_eligible());
        position.quantity = 1.0;
        position.average_entry_price = 100.0;
        position.entry_fill_links.push(PositionEntryFillLink {
            fill_id: "pm-fill:v1:epoch-1:24".into(),
            timestamp_ms: Some(126),
            ..PositionEntryFillLink::default()
        });
        assert_eq!(
            evidence.exit_trigger_execution.status,
            strategy::ExecutableEvidenceSlotStatus::Missing
        );
        position.price_path_finalized = true;
        for (timestamp, cursor) in [(126, 26), (127, 27)] {
            position.price_path.push(TradePriceSample {
                timestamp,
                bid: 99.5,
                ask: 100.5,
                source_fresh: Some(true),
                source_updated_at_ms: Some(timestamp),
                freshness_max_age_ms: Some(5_000),
                quote_source_system: Some("feed_handlers.book_stream".into()),
                quote_source_epoch: Some("epoch-1".into()),
                quote_source_cursor: Some(cursor),
                quote_source_record_id: Some(format!("paper-book:v1:epoch-1:BTC-USDT:{cursor}")),
                ..TradePriceSample::default()
            });
        }
        let source_mark = strategy::ExecutionMarketMark {
            symbol: "BTC-USDT".into(),
            quote_timestamp_ms: 125,
            bid: 99.0,
            ask: 101.0,
            source_system: "paper_exchange.market_data_cache".into(),
            source_epoch: "epoch-1".into(),
            source_cursor: 25,
            source_record_id: "paper-book:v1:epoch-1:BTC-USDT:25".into(),
        };
        let (path_entry, path_exit, path) =
            build_executable_quote_path(&position, &source_mark, 127)
                .expect("continuous fresh exact-source path is retained");
        assert_eq!(path_entry.timestamp_ms, 125);
        assert_eq!(path_exit.timestamp_ms, 127);
        assert_eq!(path_exit.source_system, "feed_handlers.book_stream");
        assert_eq!(path["pathSourceSystem"], "feed_handlers.book_stream");
        assert_eq!(path["coverage"]["eventCount"], 3);
        assert_eq!(
            path["coverage"]["sourceEventIdsSha256"]
                .as_str()
                .unwrap()
                .len(),
            71
        );
        assert_eq!(path["mfeMaeBasis"], "gross_executable_from_last_entry_fill");
        assert_eq!(path["maximum_favorable_excursion_percent"], -0.5);
        assert_eq!(path["maximum_adverse_excursion_percent"], -0.5);
    }

    fn linked_executable_quote_path_fixture() -> (TraderPosition, strategy::ExecutionMarketMark) {
        let epoch = "source-epoch-1";
        let symbol = "BTC-USDT";
        let mut position = TraderPosition {
            quantity: 1.0,
            average_entry_price: 100.0,
            entry_timestamp_ms: 10_000,
            price_path_finalized: true,
            ..TraderPosition::default()
        };
        position.entry_fill_links.push(PositionEntryFillLink {
            fill_id: "pm-fill:v1:epoch-1:10".into(),
            timestamp_ms: Some(10_000),
            ..PositionEntryFillLink::default()
        });
        for (timestamp_ms, cursor, price_offset) in
            [(10_000, 10, 0.0), (11_000, 11, 0.1), (12_000, 12, 0.2)]
        {
            position.price_path.push(TradePriceSample {
                timestamp: timestamp_ms,
                bid: 100.0 + price_offset,
                ask: 100.1 + price_offset,
                source_updated_at_ms: Some(timestamp_ms),
                freshness_max_age_ms: Some(5_000),
                source_fresh: Some(true),
                quote_source_system: Some("feed_handlers.book_stream".into()),
                quote_source_epoch: Some(epoch.into()),
                quote_source_cursor: Some(cursor),
                quote_source_record_id: Some(format!("paper-book:v1:{epoch}:{symbol}:{cursor}")),
                ..TradePriceSample::default()
            });
        }
        let entry = strategy::ExecutionMarketMark {
            symbol: symbol.into(),
            quote_timestamp_ms: 10_000,
            // The cache-mark identity is also persisted as the first
            // feed-handler path row, so both projections must carry the
            // exact same quote values as well as the exact same record ID.
            bid: 100.0,
            ask: 100.1,
            source_system: "paper_exchange.market_data_cache".into(),
            source_epoch: epoch.into(),
            source_cursor: 10,
            source_record_id: format!("paper-book:v1:{epoch}:{symbol}:10"),
        };
        (position, entry)
    }

    fn quote_fx_fixture(timestamp_ms: u64) -> serde_json::Value {
        serde_json::json!({
            "schema_version":1,
            "status":"source_backed",
            "currency":"USDT",
            "symbol":"USDT-USD",
            "timestamp_ms":timestamp_ms,
            "bid":0.9998,
            "ask":1.0002,
            "source_updated_at_ms":timestamp_ms,
            "freshness_max_age_ms":5_000,
            "source_fresh":true,
            "source_system":"paper_exchange.market_data_cache",
            "source_epoch":"fx-epoch-7",
            "source_cursor":7,
            "source_record_id":"paper-book:v1:fx-epoch-7:USDT-USD:7"
        })
    }

    fn action_fill_cashflow_fixture() -> serde_json::Value {
        serde_json::json!({
            "fill_id":"pm-fill:v1:ledger-1:2",
            "timestamp_ms":200_005,
            "paper_exchange_recorded_at_utc_ms":200_005,
            "symbol":"BTC-USDT",
            "fee_currency":"USDT",
            "action_fill_cashflow_evidence":{
                "schema_version":1,
                "fill_id":"pm-fill:v1:ledger-1:2",
                "fill_timestamp_utc_ms":200_005,
                "symbol":"BTC-USDT",
                "quote_currency":"USDT",
                "fee_currency":"USDT",
                "complete":true,
                "synthetic":false,
                "blockers":[],
                "fx_marks":[{
                    "currency":"USDT",
                    "rate_usd":1.0001,
                    "source_system":"feed_handlers.index_ticker_stream",
                    "source_epoch":"fx-epoch-1",
                    "source_cursor":195_000,
                    "source_record_id":"USDT-USD:195000",
                    "source_timestamp_utc_ms":195_000,
                    "synthetic":false
                }]
            }
        })
    }

    #[test]
    fn same_fill_action_cashflow_fx_requires_exact_source_backed_prefill_mark() {
        let fill = action_fill_cashflow_fixture();
        let evidence = action_fill_cashflow_fx_evidence(&fill)
            .expect("complete exact PM cashflow carries a valid same-fill FX mark");
        assert_eq!(evidence["status"], "same_fill_source_mark");
        assert_eq!(evidence["fill_id"], "pm-fill:v1:ledger-1:2");
        assert_eq!(evidence["fill_timestamp_ms"], 200_005);
        assert_eq!(evidence["fx_marks"][0]["currency"], "USDT");
        assert_eq!(evidence["fx_marks"][0]["rate_usd"], 1.0001);
        assert_eq!(
            evidence["source_lineage"]["source_record_id"],
            "USDT-USD:195000"
        );

        let mut usd_fee = action_fill_cashflow_fixture();
        usd_fee["fee_currency"] = serde_json::json!("USD");
        usd_fee["action_fill_cashflow_evidence"]["fee_currency"] = serde_json::json!("USD");
        usd_fee["action_fill_cashflow_evidence"]["fx_marks"] = serde_json::json!([
            {"currency":"USDT","rate_usd":1.0001,"source_system":"feed_handlers.index_ticker_stream","source_epoch":"fx-epoch-1","source_cursor":195_000,"source_record_id":"USDT-USD:195000","source_timestamp_utc_ms":195_000,"synthetic":false},
            {"currency":"USD","rate_usd":1.0,"source_system":"fixed-usd-parity","source_epoch":"usd-parity:v1","source_cursor":200_005,"source_record_id":"usd-parity:v1:200005","source_timestamp_utc_ms":200_005,"synthetic":false}
        ]);
        let usd_evidence = action_fill_cashflow_fx_evidence(&usd_fee)
            .expect("PM's exact non-synthetic USD parity mark is valid same-fill evidence");
        assert_eq!(usd_evidence["fx_marks"][1]["rate_usd"], 1.0);
        assert_eq!(
            usd_evidence["fx_marks"][1]["source_lineage"]["source_record_id"],
            "usd-parity:v1:200005"
        );

        let mut source_time = action_fill_cashflow_fixture();
        source_time["timestamp_ms"] = serde_json::json!(200_004);
        source_time["paper_exchange_recorded_at_utc_ms"] = serde_json::json!(200_005);
        assert!(
            action_fill_cashflow_fx_evidence(&source_time).is_some(),
            "PM's source-recorded timestamp is authoritative when handler bookkeeping time differs"
        );

        let mut mismatched_id = fill.clone();
        mismatched_id["action_fill_cashflow_evidence"]["fill_id"] =
            serde_json::json!("pm-fill:v1:another-fill:2");
        assert!(action_fill_cashflow_fx_evidence(&mismatched_id).is_none());

        let mut mismatched_timestamp = fill.clone();
        mismatched_timestamp["action_fill_cashflow_evidence"]["fill_timestamp_utc_ms"] =
            serde_json::json!(200_004);
        assert!(action_fill_cashflow_fx_evidence(&mismatched_timestamp).is_none());

        let mut synthetic = fill.clone();
        synthetic["action_fill_cashflow_evidence"]["synthetic"] = serde_json::json!(true);
        assert!(action_fill_cashflow_fx_evidence(&synthetic).is_none());

        let mut incomplete = fill.clone();
        incomplete["action_fill_cashflow_evidence"]["complete"] = serde_json::json!(false);
        assert!(action_fill_cashflow_fx_evidence(&incomplete).is_none());

        let mut synthetic_action_lineage = action_fill_cashflow_fixture();
        synthetic_action_lineage["action_fill_cashflow_evidence"]["complete"] =
            serde_json::json!(false);
        synthetic_action_lineage["action_fill_cashflow_evidence"]["synthetic"] =
            serde_json::json!(true);
        synthetic_action_lineage["action_fill_cashflow_evidence"]["blockers"] =
            serde_json::json!(["synthetic_action_arm_lineage_ineligible"]);
        let evidence = action_fill_cashflow_fx_evidence(&synthetic_action_lineage)
            .expect("synthetic action lineage does not invalidate an exact source-backed FX mark");
        assert_eq!(evidence["fill_id"], synthetic_action_lineage["fill_id"]);
        assert_eq!(evidence["fill_timestamp_ms"], 200_005);
        assert_eq!(evidence["fx_marks"][0]["synthetic"], false);
        assert_eq!(
            evidence["fx_marks"][0]["source_lineage"]["source_record_id"],
            "USDT-USD:195000"
        );

        synthetic_action_lineage["action_fill_cashflow_evidence"]["blockers"] =
            serde_json::json!([
                "synthetic_action_arm_lineage_ineligible",
                "action_fill_cash_source_fx_mark_missing:EUR"
            ]);
        assert!(action_fill_cashflow_fx_evidence(&synthetic_action_lineage).is_none());

        let mut synthetic_fx = action_fill_cashflow_fixture();
        synthetic_fx["action_fill_cashflow_evidence"]["synthetic"] = serde_json::json!(true);
        synthetic_fx["action_fill_cashflow_evidence"]["complete"] = serde_json::json!(false);
        synthetic_fx["action_fill_cashflow_evidence"]["blockers"] =
            serde_json::json!(["synthetic_action_arm_lineage_ineligible"]);
        synthetic_fx["action_fill_cashflow_evidence"]["fx_marks"][0]["synthetic"] =
            serde_json::json!(true);
        assert!(action_fill_cashflow_fx_evidence(&synthetic_fx).is_none());

        let mut wrong_currency = fill.clone();
        wrong_currency["action_fill_cashflow_evidence"]["fx_marks"][0]["currency"] =
            serde_json::json!("EUR");
        assert!(action_fill_cashflow_fx_evidence(&wrong_currency).is_none());

        let mut missing_lineage = fill.clone();
        missing_lineage["action_fill_cashflow_evidence"]["fx_marks"][0]
            .as_object_mut()
            .unwrap()
            .remove("source_record_id");
        assert!(action_fill_cashflow_fx_evidence(&missing_lineage).is_none());

        let mut late_mark = fill;
        late_mark["action_fill_cashflow_evidence"]["fx_marks"][0]["source_timestamp_utc_ms"] =
            serde_json::json!(200_006);
        assert!(action_fill_cashflow_fx_evidence(&late_mark).is_none());

        let mut stale_mark = action_fill_cashflow_fixture();
        stale_mark["action_fill_cashflow_evidence"]["fx_marks"][0]["source_timestamp_utc_ms"] =
            serde_json::json!(80_004);
        stale_mark["action_fill_cashflow_evidence"]["fx_marks"][0]["source_cursor"] =
            serde_json::json!(80_004);
        stale_mark["action_fill_cashflow_evidence"]["fx_marks"][0]["source_record_id"] =
            serde_json::json!("USDT-USD:80004");
        assert!(action_fill_cashflow_fx_evidence(&stale_mark).is_none());
    }

    fn position_with_fx_on_later_quote(
        fx: serde_json::Value,
        quote_timestamp_ms: u64,
    ) -> TraderPosition {
        let mut position = TraderPosition::default();
        position.price_path.push(TradePriceSample {
            timestamp: 3_315,
            source_updated_at_ms: Some(quote_timestamp_ms),
            quote_currency_fx: Some(fx),
            ..TradePriceSample::default()
        });
        position
    }

    #[test]
    fn quote_fx_alignment_uses_fx_mark_time_not_later_btc_path_time() {
        let fx = quote_fx_fixture(1_755);
        let position = position_with_fx_on_later_quote(fx.clone(), 3_315);

        let selected = timestamp_aligned_quote_fx_for_fill(&position, "USDT", 1_800, 2_005, 4_000)
            .expect("250ms pre-fill sourced FX mark is carried by a later BTC event");
        assert_eq!(selected.0, 1_755);
        assert_eq!(selected.1, fx);
    }

    #[test]
    fn quote_fx_alignment_rejects_after_fill_stale_and_unattributed_marks() {
        let after_fill = position_with_fx_on_later_quote(quote_fx_fixture(2_006), 3_315);
        assert!(
            timestamp_aligned_quote_fx_for_fill(&after_fill, "USDT", 1_800, 2_005, 4_000).is_none()
        );

        let stale = position_with_fx_on_later_quote(quote_fx_fixture(3_004), 9_000);
        assert!(timestamp_aligned_quote_fx_for_fill(&stale, "USDT", 1_800, 8_005, 9_000).is_none());

        let mut missing_lineage = quote_fx_fixture(1_755);
        missing_lineage
            .as_object_mut()
            .unwrap()
            .remove("source_record_id");
        let missing_lineage = position_with_fx_on_later_quote(missing_lineage, 3_315);
        assert!(
            timestamp_aligned_quote_fx_for_fill(&missing_lineage, "USDT", 1_800, 2_005, 4_000)
                .is_none()
        );
    }

    #[test]
    fn quote_path_builder_links_entry_mark_only_to_exact_volatile_source_identity() {
        let (position, entry) = linked_executable_quote_path_fixture();
        let (path_entry, path_exit, path) = build_executable_quote_path(&position, &entry, 12_000)
            .expect("exact cache-to-book identity and subsequent path rows are accepted");
        assert_eq!(path_entry.source_system, "paper_exchange.market_data_cache");
        assert_eq!(path_exit.source_system, "feed_handlers.book_stream");
        assert_eq!(path["sourceSystem"], "paper_exchange.market_data_cache");
        assert_eq!(path["pathSourceSystem"], "feed_handlers.book_stream");
        assert_eq!(path["coverage"]["eventCount"], 3);
        assert_eq!(path["sourceEvents"][0]["sourceCursor"], 10);
        assert_eq!(
            path["sourceEvents"][0]["sourceSystem"],
            "paper_exchange.market_data_cache"
        );
        assert_eq!(path["sourceEvents"][1]["sourceCursor"], 11);
        assert_eq!(
            path["sourceEvents"][1]["sourceSystem"],
            "feed_handlers.book_stream"
        );

        let rejects = |position: TraderPosition,
                       entry: strategy::ExecutionMarketMark,
                       exit_timestamp_ms: u64| {
            build_executable_quote_path(&position, &entry, exit_timestamp_ms).is_none()
        };

        let (mut mismatched_symbol, entry) = linked_executable_quote_path_fixture();
        mismatched_symbol.price_path[1].quote_source_record_id =
            Some("paper-book:v1:source-epoch-1:ETH-USDT:11".into());
        assert!(rejects(mismatched_symbol, entry.clone(), 12_000));

        let (mut mismatched_epoch, entry) = linked_executable_quote_path_fixture();
        mismatched_epoch.price_path[1].quote_source_epoch = Some("restarted-epoch".into());
        mismatched_epoch.price_path[1].quote_source_record_id =
            Some("paper-book:v1:restarted-epoch:BTC-USDT:11".into());
        assert!(rejects(mismatched_epoch, entry.clone(), 12_000));

        let (mut mismatched_cursor, entry) = linked_executable_quote_path_fixture();
        mismatched_cursor.price_path[1].quote_source_cursor = Some(10);
        mismatched_cursor.price_path[1].quote_source_record_id =
            Some("paper-book:v1:source-epoch-1:BTC-USDT:10".into());
        assert!(rejects(mismatched_cursor, entry.clone(), 12_000));

        let (mut mismatched_record, entry) = linked_executable_quote_path_fixture();
        mismatched_record.price_path[1].quote_source_record_id = Some("unbound-record".into());
        assert!(rejects(mismatched_record, entry.clone(), 12_000));

        let (mut unsupported_source, entry) = linked_executable_quote_path_fixture();
        unsupported_source.price_path[1].quote_source_system =
            Some("paper_exchange.market_data_cache".into());
        assert!(rejects(unsupported_source, entry.clone(), 12_000));
        let (position, mut unsupported_entry_source) = linked_executable_quote_path_fixture();
        unsupported_entry_source.source_system = "feed_handlers.book_stream".into();
        assert!(rejects(position, unsupported_entry_source, 12_000));

        let (mut stale, entry) = linked_executable_quote_path_fixture();
        stale.price_path[2].source_fresh = Some(false);
        assert!(rejects(stale, entry.clone(), 12_000));

        let (mut truncated, entry) = linked_executable_quote_path_fixture();
        truncated.price_path_truncated = true;
        assert!(rejects(truncated, entry.clone(), 12_000));

        let (mut restarted, entry) = linked_executable_quote_path_fixture();
        restarted.price_path_restart_interrupted = true;
        assert!(rejects(restarted, entry, 12_000));
    }

    #[test]
    fn authoritative_initial_risk_links_partial_fill_pages_idempotently() {
        let request = serde_json::json!({
            "client_order_id": "entry-order-1",
            "symbol": "BTC-USDT",
            "side": "buy"
        });
        let first = fill_response("entry-order-1", "pm-fill:v1:paper:11", 0.5, 100.0);
        let second = fill_response("entry-order-1", "pm-fill:v1:paper:12", 0.5, 102.0);
        let mut position = TraderPosition {
            entry_fill_costs_complete: true,
            ..TraderPosition::default()
        };

        update_initial_risk_reference(&mut position, &first, &request, 0.5);
        append_entry_fill_evidence(&mut position, &first, &request);
        update_initial_risk_reference(&mut position, &second, &request, 0.5);
        append_entry_fill_evidence(&mut position, &second, &request);
        update_initial_risk_reference(&mut position, &second, &request, 0.5);

        let risk = position.initial_risk_reference.as_ref().unwrap();
        assert_eq!(risk.status, "complete");
        assert_eq!(risk.quote_currency.as_deref(), Some("USDT"));
        assert_eq!(risk.fill_ids.len(), 2);
        assert!((risk.quote_amount.unwrap() - 0.505).abs() < 1e-12);
        assert!(position.entry_fill_costs_complete);
        assert_eq!(position.entry_fill_links.len(), 2);
        assert!(
            position
                .entry_fill_links
                .iter()
                .all(|link| link.client_order_id == "entry-order-1")
        );
        assert!(
            position
                .entry_fill_links
                .iter()
                .all(|link| link.timestamp_ms == Some(1_500))
        );
        assert!(position.entry_fill_links.iter().all(|link| {
            link.decision_timestamp_ms == Some(1_499)
                && link.decision_mid_price == link.decision_price
                && link.slippage == Some(0.0)
                && link.slippage_bps == Some(0.0)
        }));
    }

    #[test]
    fn mismatched_or_missing_execution_identity_keeps_initial_risk_unavailable() {
        let request = serde_json::json!({
            "client_order_id": "entry-order-1",
            "symbol": "BTC-USDT",
            "side": "buy"
        });
        let mut mismatched = fill_response("entry-order-2", "pm-fill:v1:paper:11", 1.0, 100.0);
        mismatched["fill_evidence"][0]["parent_order_id"] = serde_json::json!("entry-order-1");
        let mut position = TraderPosition::default();
        update_initial_risk_reference(&mut position, &mismatched, &request, 0.5);
        assert_eq!(
            position.initial_risk_reference.as_ref().unwrap().status,
            "incomplete"
        );
        position.entry_fill_costs_complete = true;
        append_entry_fill_evidence(&mut position, &mismatched, &request);
        assert!(!position.entry_fill_costs_complete);
        assert!(position.entry_fill_links.is_empty());

        let mut legacy = TraderPosition {
            entry_fill_ids: vec!["legacy-fill-without-execution-fields".into()],
            ..TraderPosition::default()
        };
        let complete_future_fill =
            fill_response("entry-order-1", "pm-fill:v1:paper:12", 1.0, 100.0);
        update_initial_risk_reference(&mut legacy, &complete_future_fill, &request, 0.5);
        assert_eq!(legacy.initial_risk_reference.unwrap().status, "incomplete");
    }

    #[test]
    fn add_on_fill_keeps_the_original_entry_exit_policy_and_profile_trace() {
        let mut lots = BTreeMap::new();
        let mut aggregate = BTreeMap::new();
        let captured = serde_json::json!({
            "strategy_parameters": {
                "profit_protection_activation_percent": 0.20,
                "profit_protection_giveback_percent": 0.15,
                "profit_protection_minimum_lock_percent": 0.10
            },
            "learning_profile_id": "entry-profile",
            "learning_profile_version": 17,
            "learned_exit_protection_policy": { "as_of_ms": 1234 }
        });
        apply_strategy_position_fill(
            &mut lots,
            &mut aggregate,
            "BTC-USDT",
            "live-momentum",
            "buy",
            1.0,
            100.0,
            0.0,
            "Limit",
            "live-momentum:strict",
            true,
            None,
            Some("entry-1"),
            Some(&captured),
            Some(0.5),
            Some(0.8),
        );
        let refreshed = serde_json::json!({
            "strategy_parameters": { "profit_protection_activation_percent": 0.50 },
            "learning_profile_id": "later-profile",
            "learning_profile_version": 18
        });
        apply_strategy_position_fill(
            &mut lots,
            &mut aggregate,
            "BTC-USDT",
            "live-momentum",
            "buy",
            0.5,
            101.0,
            0.0,
            "Limit",
            "live-momentum:strict",
            true,
            None,
            Some("entry-2"),
            Some(&refreshed),
            Some(0.7),
            Some(1.2),
        );
        let position = &lots["BTC-USDT"]["live-momentum"];
        assert_eq!(position.strategy_decision.as_ref(), Some(&captured));
        assert_eq!(position.stop_loss_percent, Some(0.5));
        assert_eq!(position.take_profit_percent, Some(0.8));
    }

    #[test]
    fn real_fill_turns_scout_only_aggregate_into_real_position() {
        let mut positions = BTreeMap::new();
        apply_auto_fill(
            &mut positions,
            "ETH-USDT",
            "buy",
            1.0,
            100.0,
            0.0,
            "Limit",
            "scout:scout",
            true,
            None,
        );
        assert!(positions["ETH-USDT"].scout_entry);

        apply_auto_fill(
            &mut positions,
            "ETH-USDT",
            "buy",
            1.0,
            101.0,
            0.0,
            "Limit",
            "live-momentum:strict",
            true,
            None,
        );
        assert!(!positions["ETH-USDT"].scout_entry);
    }

    #[test]
    fn direction_reversal_starts_a_new_path_and_identity_lifetime() {
        let mut lots = BTreeMap::new();
        let mut aggregate = BTreeMap::new();
        apply_strategy_position_fill(
            &mut lots,
            &mut aggregate,
            "BTC-USDT",
            "live-momentum",
            "buy",
            1.0,
            100.0,
            0.0,
            "Limit",
            "live-momentum:strict",
            true,
            None,
            Some("trade-old"),
            None,
            Some(0.5),
            Some(0.8),
        );
        {
            let position = lots
                .get_mut("BTC-USDT")
                .unwrap()
                .get_mut("live-momentum")
                .unwrap();
            position.price_path.push(TradePriceSample {
                timestamp: 1,
                bid: 99.0,
                ask: 101.0,
                sequence: 1,
                epoch: Some("old-path".into()),
                ..TradePriceSample::default()
            });
            position.initial_risk_reference = Some(InitialRiskReference {
                schema_version: 1,
                status: "complete".into(),
                ..InitialRiskReference::default()
            });
        }
        apply_strategy_position_fill(
            &mut lots,
            &mut aggregate,
            "BTC-USDT",
            "live-momentum",
            "sell",
            2.0,
            99.0,
            0.0,
            "Limit",
            "live-momentum:strict",
            true,
            None,
            Some("trade-new"),
            None,
            Some(0.6),
            Some(0.9),
        );

        let position = &lots["BTC-USDT"]["live-momentum"];
        assert_eq!(position.quantity, -1.0);
        assert_eq!(position.trade_id.as_deref(), Some("trade-new"));
        assert_eq!(position.entry_decision_id.as_deref(), Some("trade-new"));
        assert!(position.price_path.is_empty());
        assert_eq!(position.price_path_total_samples, 0);
        assert!(position.initial_risk_reference.is_none());
        assert_eq!(position.stop_loss_percent, Some(0.6));
    }

    #[test]
    fn closing_return_uses_the_strategy_lot_basis() {
        let symbol = "BTC-USDT";
        let strategy = "live-trade-flow";
        let mut aggregate = BTreeMap::from([(
            symbol.to_owned(),
            TraderPosition {
                quantity: 0.01,
                average_entry_price: 120.0,
                ..TraderPosition::default()
            },
        )]);
        let mut lots = BTreeMap::from([(
            symbol.to_owned(),
            BTreeMap::from([(
                strategy.to_owned(),
                TraderPosition {
                    quantity: 1.0,
                    average_entry_price: 100.0,
                    entry_fees: 0.1,
                    ..TraderPosition::default()
                },
            )]),
        )]);
        let (lot_pnl, _) = apply_strategy_position_fill(
            &mut lots,
            &mut aggregate,
            symbol,
            strategy,
            "sell",
            1.0,
            101.0,
            0.1,
            "Ioc",
            "take-profit",
            false,
            None,
            None,
            None,
            None,
            None,
        );
        assert!((lot_pnl - 0.8).abs() < 1e-12);
        assert!(!lots.contains_key(symbol));
    }

    fn scout_assignment(arm_role: &str, arm_id: &str) -> ScoutExecutionAssignment {
        let parameters = BTreeMap::from([("lookback_bars".to_owned(), 20.0)]);
        ScoutExecutionAssignment {
            schema_version: 1,
            request_id: format!("scout-test:{arm_id}"),
            source_insight_event_id: "insights:test-event".into(),
            opportunity_cluster_id: "op1-test-source-01".into(),
            family_id: "revsfp-family-test-1".into(),
            comparison_id: "comparison-test-1".into(),
            paired_action_sha256: format!("sha256:{}", "a".repeat(64)),
            arm_id: arm_id.into(),
            arm_role: arm_role.into(),
            profile_id: "profile-test-1".into(),
            profile_version: 1,
            decision_time_ms: 1_500,
            expires_at_ms: 2_000,
            pair_notional_budget_usd: 100.0,
            pair_stop_risk_budget_usd: 2.0,
            arm_notional_cap_usd: 100.0,
            arm_stop_risk_cap_usd: 2.0,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            direction: "bullish".into(),
            source_signal: Signal::default(),
            attribution: strategy::StructureAttribution {
                schema_version: strategy::StructureAttribution::SCHEMA_VERSION.to_owned(),
                catalogue_id: "REV-SFP".into(),
                detector_id: "REV-SFP:v1".into(),
                detector_version: "REV-SFP:v1".into(),
                variant_id: "default".into(),
                parameters_sha256: strategy::StructureAttribution::parameters_sha256_for(
                    &parameters,
                ),
                parameters: Some(parameters),
                opportunity_cluster_id: "op1-test-source-01".into(),
                arm_role: arm_role.into(),
                context: None,
            },
            action: ScoutExecutionArmAction::Baseline,
        }
    }

    #[test]
    fn paired_scout_fills_keep_same_strategy_lots_distinct_and_aggregate_quantity_reconciles() {
        let baseline = scout_assignment("baseline", "baseline-1");
        let candidate = scout_assignment("candidate", "candidate-1");
        let baseline_decision = serde_json::json!({
            "scout_execution_assignment": baseline,
            "strategy_parameters": {}
        });
        let candidate_decision = serde_json::json!({
            "scout_execution_assignment": candidate,
            "strategy_parameters": {}
        });
        let mut strategy_positions = BTreeMap::new();
        let mut aggregate_positions = BTreeMap::new();

        for (decision_id, decision) in [
            ("baseline-entry", &baseline_decision),
            ("candidate-entry", &candidate_decision),
        ] {
            apply_auto_fill(
                &mut aggregate_positions,
                "BTC-USDT",
                "buy",
                1.0,
                100.0,
                0.1,
                "PostOnlyLimit",
                "paper-arm:rev-sfp:comparison-test-1",
                true,
                None,
            );
            apply_strategy_position_fill(
                &mut strategy_positions,
                &mut aggregate_positions,
                "BTC-USDT",
                "live-momentum",
                "buy",
                1.0,
                100.0,
                0.1,
                "PostOnlyLimit",
                "paper-arm:rev-sfp:comparison-test-1",
                true,
                None,
                Some(decision_id),
                Some(decision),
                Some(1.0),
                Some(2.0),
            );
        }
        let baseline_key = strategy_position_key("live-momentum", Some(&baseline));
        let candidate_key = strategy_position_key("live-momentum", Some(&candidate));
        assert_ne!(baseline_key, candidate_key);
        let lots = &strategy_positions["BTC-USDT"];
        assert_eq!(lots.len(), 2);
        assert_eq!(lots[&baseline_key].quantity, 1.0);
        assert_eq!(lots[&candidate_key].quantity, 1.0);
        assert_eq!(
            lots[&baseline_key].strategy.as_deref(),
            Some("live-momentum")
        );
        assert_eq!(
            lots[&candidate_key].strategy.as_deref(),
            Some("live-momentum")
        );
        assert_eq!(aggregate_positions["BTC-USDT"].quantity, 2.0);

        let settings = Settings {
            positions: aggregate_positions,
            strategy_positions,
            ..Settings::default()
        };
        let mut restored: Settings =
            serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(restored.strategy_positions["BTC-USDT"].len(), 2);
        assert_eq!(restored.positions["BTC-USDT"].quantity, 2.0);

        apply_auto_fill(
            &mut restored.positions,
            "BTC-USDT",
            "sell",
            1.0,
            101.0,
            0.1,
            "Ioc",
            "take-profit",
            false,
            None,
        );
        apply_strategy_position_fill(
            &mut restored.strategy_positions,
            &mut restored.positions,
            "BTC-USDT",
            "live-momentum",
            "sell",
            1.0,
            101.0,
            0.1,
            "Ioc",
            "take-profit",
            false,
            None,
            Some("baseline-entry"),
            Some(&baseline_decision),
            Some(1.0),
            Some(2.0),
        );
        let lots = &restored.strategy_positions["BTC-USDT"];
        assert!(!lots.contains_key(&baseline_key));
        assert_eq!(lots[&candidate_key].quantity, 1.0);
        assert_eq!(restored.positions["BTC-USDT"].quantity, 1.0);
    }
}

#[cfg(test)]
mod audit_retry_tests {
    use super::*;
    use rsocket_rust::prelude::*;
    use rsocket_rust_transport_websocket::WebsocketServerTransport;
    use std::sync::{Arc, Mutex};

    struct InsightsEndpointGuard(Option<String>);

    impl InsightsEndpointGuard {
        fn set(endpoint: String) -> Self {
            let previous = std::env::var("INSIGHTS_BROWSER_RSOCKET_URL").ok();
            unsafe { std::env::set_var("INSIGHTS_BROWSER_RSOCKET_URL", endpoint) };
            Self(previous)
        }
    }

    impl Drop for InsightsEndpointGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(previous) => unsafe {
                    std::env::set_var("INSIGHTS_BROWSER_RSOCKET_URL", previous)
                },
                None => unsafe { std::env::remove_var("INSIGHTS_BROWSER_RSOCKET_URL") },
            }
        }
    }

    struct RetryResponder {
        requests: Arc<Mutex<Vec<crate::service_rpc::RpcRequest>>>,
    }

    #[rsocket_rust::async_trait]
    impl RSocket for RetryResponder {
        async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
            anyhow::bail!("unsupported")
        }

        async fn request_response(
            &self,
            payload: Payload,
        ) -> rsocket_rust::Result<Option<Payload>> {
            let request: crate::service_rpc::RpcRequest =
                serde_json::from_slice(payload.data().unwrap())?;
            let mut requests = self.requests.lock().unwrap();
            requests.push(request);
            let status = if requests.len() == 1 { 503 } else { 202 };
            let response = crate::service_rpc::RpcResponse {
                status,
                body: serde_json::json!({"accepted": status == 202}),
                headers: Default::default(),
            };
            Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response).unwrap())
                    .build(),
            ))
        }

        fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
            Box::pin(futures_util::stream::empty())
        }

        fn request_channel(
            &self,
            _requests: Flux<rsocket_rust::Result<Payload>>,
        ) -> Flux<rsocket_rust::Result<Payload>> {
            Box::pin(futures_util::stream::empty())
        }
    }

    #[tokio::test]
    async fn failed_insights_audit_request_retries_same_event_without_reopening_entries() {
        let _environment = service_endpoint_environment_lock();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);

        let requests = Arc::new(Mutex::new(Vec::new()));
        let responder_requests = Arc::clone(&requests);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| {
                Ok(Box::new(RetryResponder {
                    requests: Arc::clone(&responder_requests),
                }))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        let _endpoint = InsightsEndpointGuard::set(format!("ws://{address}"));
        tokio::time::sleep(Duration::from_millis(20)).await;

        let payload = serde_json::json!({
            "decision_id": "decision:v1:audit-retry-once",
            "stage": "decision",
            "timestamp": 1_800_000_000_000_u64,
            "symbol": "BTC-USDT",
            "decision": {"status": "held"}
        });
        let audit_health = AtomicU64::new(1);
        store_execution_audit_until_saved(&payload, &audit_health, 1).await;

        let attempts = requests.lock().unwrap().clone();
        assert_eq!(attempts.len(), 2, "one failed write is retried once");
        assert_eq!(
            attempts[0], attempts[1],
            "retry preserves exact audit identity and body"
        );
        assert_eq!(attempts[0].method, "POST");
        assert_eq!(attempts[0].path, "/signals/auto-trader-audit");
        assert_eq!(attempts[0].body.as_ref(), Some(&payload));
        assert_eq!(audit_health.load(Ordering::Relaxed) & 1, 0);

        server_task.abort();
    }

    #[tokio::test]
    async fn sustained_execution_audit_saturation_is_bounded_and_loss_remains_accounted_after_drain()
     {
        const QUEUE_CAPACITY: usize = 2;
        const QUEUE_MAX_BYTES: usize = 4_096;
        const OVERFLOW_EVENTS: u64 = 24;
        const HOUR_MS: u64 = 60 * 60 * 1_000;
        let now_ms = 10 * 24 * HOUR_MS;
        let queue = AuditQueue::new_at(QUEUE_CAPACITY, QUEUE_MAX_BYTES, now_ms - 2 * HOUR_MS);
        let event = |id: &str, timestamp_ms: u64| {
            serde_json::json!({
                "decision_id": id,
                "stage": "exit_fill",
                "status": "filled",
                "timestamp": timestamp_ms,
                "symbol": "BTC-USDT",
                "trade_id": id,
                "detail": "execution audit fixture"
            })
        };

        let first = event("execution:bounded:first", now_ms - 1_000);
        let second = event("execution:bounded:second", now_ms - 900);
        assert_eq!(
            queue.enqueue_at(first.clone(), now_ms - 1_000),
            AuditEnqueueResult::Queued
        );
        assert_eq!(
            queue.enqueue_at(second.clone(), now_ms - 900),
            AuditEnqueueResult::Queued
        );
        assert_eq!(queue.depth(), QUEUE_CAPACITY);

        for index in 0..OVERFLOW_EVENTS {
            assert_eq!(
                queue.enqueue_at(
                    event(
                        &format!("execution:bounded:dropped:{index}"),
                        now_ms - 800 + index,
                    ),
                    now_ms - 800 + index,
                ),
                AuditEnqueueResult::Dropped,
                "critical execution audit {index} must not evict queued records"
            );
            assert_eq!(queue.depth(), QUEUE_CAPACITY);
            assert!(queue.estimated_bytes() <= QUEUE_MAX_BYTES);
        }

        let saturated = queue.loss_watermark(now_ms);
        assert_eq!(queue.dropped.load(Ordering::Relaxed), OVERFLOW_EVENTS);
        assert_eq!(saturated.one_hour.dropped_events, OVERFLOW_EVENTS);
        assert!(saturated.one_hour.complete);

        let first_bytes = estimate_json_value_bytes(&first);
        assert_eq!(queue.recv().await, first);
        assert_eq!(queue.in_flight_depth(), 1);
        assert_eq!(
            queue.enqueue_at(
                event("execution:bounded:after-drain", now_ms),
                now_ms,
            ),
            AuditEnqueueResult::Dropped,
            "in-flight critical evidence remains inside the queue budget"
        );
        queue.acknowledge_in_flight(1, first_bytes);
        let recovered = event("execution:bounded:after-drain", now_ms);
        assert_eq!(
            queue.enqueue_at(recovered.clone(), now_ms),
            AuditEnqueueResult::Queued,
            "draining frees bounded capacity for subsequent durable work"
        );
        assert_eq!(queue.depth(), QUEUE_CAPACITY);
        assert!(queue.estimated_bytes() <= QUEUE_MAX_BYTES);
        let second_bytes = estimate_json_value_bytes(&second);
        assert_eq!(queue.recv().await, second);
        queue.acknowledge_in_flight(1, second_bytes);
        let recovered_bytes = estimate_json_value_bytes(&recovered);
        assert_eq!(queue.recv().await, recovered);
        queue.acknowledge_in_flight(1, recovered_bytes);
        assert_eq!(queue.depth(), 0);

        let recovered_watermark = queue.loss_watermark(now_ms);
        assert_eq!(
            recovered_watermark.one_hour.dropped_events, OVERFLOW_EVENTS + 1,
            "successful drain/re-admission must not erase explicit loss history"
        );
        assert!(recovered_watermark.one_hour.complete);
    }
}
