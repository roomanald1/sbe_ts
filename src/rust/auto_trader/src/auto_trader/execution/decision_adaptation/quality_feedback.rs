const MIN_EXECUTION_QUALITY_SAMPLES: usize = 10;
const MIN_EXECUTION_QUALITY_FILLS: usize = 5;
const MAX_EXECUTION_FILL_EVIDENCE_ORDERS: usize = 256;
const MAX_EXECUTION_FILL_EVIDENCE_ROWS_PER_ORDER: usize = 64;

#[cfg(test)]
fn execution_quality_key(context: &str, order_type: &str) -> String {
    format!("{context}:exec:{order_type}")
}

fn terminal_execution_status(order: &TraderOrder) -> strategy::ExecutionTerminalStatus {
    let requested = order.quantity;
    let filled = order.filled_quantity;
    let quantities_valid =
        requested.is_finite() && requested > 0.0 && filled.is_finite() && filled >= 0.0;
    if !quantities_valid {
        return strategy::ExecutionTerminalStatus::Unknown;
    }
    if filled > requested {
        return strategy::ExecutionTerminalStatus::Unknown;
    }
    match order.status.as_str() {
        "filled" | "partially_filled_closed" if filled == requested => {
            strategy::ExecutionTerminalStatus::Filled
        }
        "filled" | "partially_filled_closed" if filled > 0.0 && filled < requested => {
            strategy::ExecutionTerminalStatus::PartiallyFilled
        }
        "expired_or_cancelled" | "cancelled" | "failed" | "interrupted" if filled == 0.0 => {
            strategy::ExecutionTerminalStatus::NoFill
        }
        "expired_or_cancelled" | "cancelled" | "failed" | "interrupted" if filled > 0.0 => {
            if filled >= requested {
                strategy::ExecutionTerminalStatus::Filled
            } else {
                strategy::ExecutionTerminalStatus::PartiallyFilled
            }
        }
        _ => strategy::ExecutionTerminalStatus::Unknown,
    }
}

fn execution_outcome_event_id(order: &TraderOrder) -> String {
    let opportunity_id = order
        .revalidation_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.opportunity_id.as_deref())
        .filter(|value| !value.trim().is_empty() && value.len() <= 512);
    let decision_id = order
        .decision_id
        .as_deref()
        .filter(|value| !value.trim().is_empty() && value.len() <= 512);
    let execution_order_id = order
        .execution_order_id
        .as_deref()
        .filter(|value| !value.trim().is_empty() && value.len() <= 512);
    let primary_identity = opportunity_id
        .map(|value| format!("opportunity:{value}"))
        .or_else(|| decision_id.map(|value| format!("decision:{value}")));
    let identity = primary_identity
        .map(|primary| {
            let order_identity = execution_order_id
                .map(|value| format!("order:{value}"))
                .unwrap_or_else(|| format!("timestamp:{}", order.timestamp));
            format!("{primary}|{order_identity}")
        })
        .or_else(|| execution_order_id.map(|value| format!("order:{value}")));
    let Some(identity) = identity else {
        // Preserve the old deterministic ID for legacy orders with no lineage.
        return order.timestamp.to_string();
    };

    // Learning deduplicates event IDs globally and caps them at 240 bytes.
    // Hash the exact identity plus the durable AutoTrader order timestamp.
    use sha2::Digest;
    let input = format!("execution-outcome:v1:{identity}");
    format!("sha256:v1:{:x}", sha2::Sha256::digest(input.as_bytes()))
}

fn record_order_fill_fee_evidence(
    evidence_by_order: &mut BTreeMap<u64, Vec<serde_json::Value>>,
    order: &TraderOrder,
    fills: &[serde_json::Value],
) {
    if !evidence_by_order.contains_key(&order.timestamp)
        && evidence_by_order.len() >= MAX_EXECUTION_FILL_EVIDENCE_ORDERS
    {
        return;
    }
    let opportunity_id = order
        .revalidation_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.opportunity_id.clone());
    let execution_order_id = order.execution_order_id.clone();
    let rows = evidence_by_order.entry(order.timestamp).or_default();
    for fill in fills {
        if rows.len() >= MAX_EXECUTION_FILL_EVIDENCE_ROWS_PER_ORDER {
            break;
        }
        let fill_id = fill.get("fill_id").and_then(serde_json::Value::as_str);
        let amount = fill.get("fee").and_then(serde_json::Value::as_f64);
        let currency = fill.get("fee_currency").and_then(serde_json::Value::as_str);
        let pex_amount = fill
            .get("paper_exchange_fee_amount")
            .and_then(serde_json::Value::as_f64);
        let pex_currency = fill
            .get("paper_exchange_fee_currency")
            .and_then(serde_json::Value::as_str);
        let schedule = fill.get("paper_exchange_fee_schedule_evidence");
        let schedule_id = fill
            .get("paper_exchange_fee_schedule_id")
            .and_then(serde_json::Value::as_str);
        let schedule_version = fill
            .get("paper_exchange_fee_schedule_version")
            .and_then(serde_json::Value::as_str);
        let schedule_valid = schedule.is_some_and(|event| {
            event["event_type"].as_str() == Some("fee_schedule")
                && event["source_system"]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty())
                && event["source_epoch"]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty())
                && event["source_cursor"]
                    .as_u64()
                    .is_some_and(|value| value > 0)
                && event["source_record_id"]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty())
                && event["fee_schedule_id"].as_str() == schedule_id
                && event["fee_schedule_version"].as_str() == schedule_version
                && event["symbol"].as_str() == Some(order.symbol.as_str())
        });
        let values_match = |left: Option<f64>, right: Option<f64>| {
            left.zip(right).is_some_and(|(left, right)| {
                left.is_finite()
                    && right.is_finite()
                    && (left - right).abs() <= 1e-9 * left.abs().max(right.abs()).max(1.0)
            })
        };
        let quantity = fill["quantity"].as_f64();
        let execution_price = fill["execution_price"].as_f64();
        let timestamp = fill["timestamp"].as_u64();
        let order_class = fill["paper_exchange_fee_order_class"].as_str();
        let schedule_rate = schedule.and_then(|event| match order_class {
            Some("maker") => event["maker_rate"].as_f64(),
            Some("taker") => event["taker_rate"].as_f64(),
            _ => None,
        });
        let expected_fee = quantity
            .zip(execution_price)
            .zip(schedule_rate)
            .map(|((quantity, price), rate)| -(quantity * price * rate));
        let source_fee_matches = values_match(amount, expected_fee);
        let opportunity_matches = opportunity_id.as_deref().is_some_and(|opportunity_id| {
            fill["parent_order_id"].as_str() == Some(opportunity_id)
                && fill["client_order_id"].as_str() == Some(opportunity_id)
        });
        let symbol_side_match = fill["symbol"].as_str() == Some(order.symbol.as_str())
            && fill["side"].as_str() == Some(order.side.as_str());
        let stable_fill_id = fill_id.is_some_and(|value| {
            value
                .strip_prefix("pm-fill:v1:")
                .and_then(|rest| rest.split_once(':'))
                .is_some_and(|(epoch, sequence)| {
                    !epoch.trim().is_empty() && sequence.parse::<u64>().is_ok()
                })
        });
        let source_amounts_match =
            values_match(quantity, fill["paper_exchange_source_quantity"].as_f64())
                && values_match(
                    execution_price,
                    fill["paper_exchange_source_price"].as_f64(),
                );
        let schedule_time_matches = timestamp.is_some_and(|timestamp| {
            schedule.is_some_and(|event| {
                event["effective_from_utc_ms"]
                    .as_u64()
                    .is_some_and(|start| start <= timestamp)
                    && event["effective_to_utc_ms"]
                        .as_u64()
                        .is_none_or(|end| timestamp < end)
            })
        });
        let quote_currency = order.symbol.split_once('-').map(|(_, quote)| quote);
        let settled_evidence = fill.get("paper_exchange_settled_execution_evidence");
        let settled_lookup = settled_evidence.and_then(|value| value.get("lookup"));
        let settled_entry = settled_lookup.and_then(|value| value.get("entry"));
        let settlement = settled_entry.and_then(|entry| entry.get("settlement"));
        let settlement_event = settlement.and_then(|receipt| receipt.get("event"));
        let settled_id = fill["paper_exchange_execution_id"].as_str();
        let settled_receipt_valid = settled_evidence.is_some_and(|evidence| {
            let schedule_receipt = settled_entry.and_then(|entry| entry.get("fee_schedule"));
            let schedule_receipt_event = schedule_receipt.and_then(|receipt| receipt.get("event"));
            evidence["validation_status"].as_str() == Some("verified")
                && settled_lookup.is_some_and(|lookup| {
                    lookup["match_ledger_epoch"].as_str()
                        == fill["paper_exchange_source_epoch"].as_str()
                        && lookup["entry"]["execution_id"].as_str() == settled_id
                        && lookup["entry"]["execution_status"].as_str() == Some("matched")
                        && lookup["entry"]["fee_schedule_status"].as_str() == Some("matched")
                        && lookup["entry"]["match_fill_cursor"].as_u64()
                            == fill["paper_exchange_source_cursor"].as_u64()
                        && lookup["entry"]["match_symbol"].as_str() == Some(order.symbol.as_str())
                        && lookup["entry"]["match_side"].as_str() == Some(order.side.as_str())
                        && values_match(lookup["entry"]["match_quantity"].as_f64(), quantity)
                        && values_match(lookup["entry"]["match_price"].as_f64(), execution_price)
                })
                && settlement.is_some_and(|receipt| {
                    receipt["source_system"].as_str() == Some("paper_exchange_simulator")
                        && receipt["source_epoch"]
                            .as_str()
                            .is_some_and(|value| !value.trim().is_empty())
                        && receipt["provider_cursor"].as_u64()
                            == fill["paper_exchange_source_cursor"].as_u64()
                        && receipt["source_record_id"].as_str() == settled_id
                        && receipt["local_cursor"]
                            .as_u64()
                            .is_some_and(|value| value > 0)
                        && receipt["source_timestamp_utc_ms"]
                            .as_u64()
                            .is_some_and(|value| value > 0)
                })
                && settlement_event.is_some_and(|event| {
                    event["event_type"].as_str() == Some("settled_execution")
                        && event["schema_version"].as_str()
                            == Some("paper_exchange_financial_evidence:v1")
                        && event["source_system"].as_str() == Some("paper_exchange_simulator")
                        && event["source_epoch"].as_str()
                            == settlement
                                .and_then(|receipt| receipt.get("source_epoch"))
                                .and_then(serde_json::Value::as_str)
                        && event["source_cursor"].as_u64()
                            == settlement
                                .and_then(|receipt| receipt.get("provider_cursor"))
                                .and_then(serde_json::Value::as_u64)
                        && event["source_record_id"].as_str() == settled_id
                        && event["source_timestamp_utc_ms"].as_u64()
                            == settlement
                                .and_then(|receipt| receipt.get("source_timestamp_utc_ms"))
                                .and_then(serde_json::Value::as_u64)
                        && event["execution_id"].as_str() == settled_id
                        && event["order_id"].as_str() == fill["parent_order_id"].as_str()
                        && event["symbol"].as_str() == Some(order.symbol.as_str())
                        && event["side"].as_str() == Some(order.side.as_str())
                        && values_match(event["quantity"].as_f64(), quantity)
                        && values_match(event["price"].as_f64(), execution_price)
                        && values_match(event["fee"].as_f64(), amount)
                        && event["fee_currency"].as_str() == currency
                        && event["fee_schedule_id"].as_str() == schedule_id
                        && event["fee_schedule_version"].as_str() == schedule_version
                })
                && schedule_receipt.is_some_and(|receipt| {
                    receipt["source_system"].as_str()
                        == schedule.and_then(|event| event["source_system"].as_str())
                        && receipt["source_epoch"].as_str()
                            == schedule.and_then(|event| event["source_epoch"].as_str())
                        && receipt["provider_cursor"].as_u64()
                            == schedule.and_then(|event| event["source_cursor"].as_u64())
                        && receipt["source_record_id"].as_str()
                            == schedule.and_then(|event| event["source_record_id"].as_str())
                        && receipt["source_timestamp_utc_ms"].as_u64()
                            == schedule.and_then(|event| event["source_timestamp_utc_ms"].as_u64())
                        && receipt["local_cursor"]
                            .as_u64()
                            .is_some_and(|value| value > 0)
                })
                && schedule_receipt_event.is_some_and(|event| Some(event) == schedule)
        });
        let fee_known = fill["fee_known"].as_bool() == Some(true)
            && fill["paper_exchange_source_complete"].as_bool() == Some(true)
            && fill["paper_exchange_schema_version"].as_str() == Some("paper_exchange_match:v1")
            && fill["paper_exchange_source_epoch"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && fill["paper_exchange_source_cursor"]
                .as_u64()
                .is_some_and(|value| value > 0)
            && fill["paper_exchange_execution_id"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && fill["paper_exchange_request_fingerprint"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && amount.is_some_and(f64::is_finite)
            && currency.is_some_and(|value| !value.trim().is_empty())
            && values_match(amount, pex_amount)
            && currency == pex_currency
            && currency == quote_currency
            && schedule_valid
            && schedule_time_matches
            && settled_receipt_valid
            && source_fee_matches
            && source_amounts_match
            && opportunity_matches
            && symbol_side_match
            && stable_fill_id;
        let raw = serde_json::json!({
            "schema_version": 1,
            "autotrader_order_timestamp": order.timestamp,
            "execution_order_id": execution_order_id,
            "opportunity_id": opportunity_id,
            "decision_id": order.decision_id,
            "fill_id": fill_id,
            "settled_pex_fill_id": if settled_receipt_valid { settled_id } else { None },
            "paper_exchange_execution_id": fill["paper_exchange_execution_id"],
            "fee_known": fee_known && settled_receipt_valid,
            "fee_amount": if fee_known && settled_receipt_valid { amount } else { None },
            "fee_currency": currency,
            "fee_schedule_event": schedule,
            "source_receipt_identity": {
                "source_schema_version": fill["paper_exchange_schema_version"],
                "source_epoch": fill["paper_exchange_source_epoch"],
                "source_cursor": fill["paper_exchange_source_cursor"],
                "request_fingerprint": fill["paper_exchange_request_fingerprint"],
                "execution_id": fill["paper_exchange_execution_id"],
                "settlement_receipt": settlement,
                "fee_schedule_receipt": settled_entry.and_then(|entry| entry.get("fee_schedule")),
            },
            "same_fill_fx_evidence": fill.get("paper_exchange_fx_evidence"),
            "quote_currency": quote_currency,
            "cost_data_complete": fee_known && settled_receipt_valid,
            "source_fill": fill,
        });
        if !rows.iter().any(|existing| existing == &raw) {
            rows.push(raw);
        }
    }
}

fn attach_order_fill_fee_evidence(
    feedback_outbox: &mut [strategy::ExecutionOutcomeEvent],
    evidence_by_order: &mut BTreeMap<u64, Vec<serde_json::Value>>,
    order: &TraderOrder,
) {
    let id = execution_outcome_event_id(order);
    let Some(event) = feedback_outbox
        .iter_mut()
        .find(|event| event.event_id == id)
    else {
        if matches!(
            order.status.as_str(),
            "filled"
                | "partially_filled_closed"
                | "expired_or_cancelled"
                | "cancelled"
                | "failed"
                | "interrupted"
        ) {
            evidence_by_order.remove(&order.timestamp);
        }
        return;
    };
    let Some(evidence) = evidence_by_order.remove(&order.timestamp) else {
        return;
    };
    for row in evidence {
        if !event
            .per_fill_fee_evidence
            .iter()
            .any(|existing| existing == &row)
        {
            event.per_fill_fee_evidence.push(row);
        }
    }
    let mut fill_ids = BTreeSet::new();
    let mut settled_fill_ids = BTreeSet::new();
    let mut total_quantity = 0.0;
    let fee_evidence_complete = !event.per_fill_fee_evidence.is_empty()
        && event.per_fill_fee_evidence.iter().all(|row| {
            let valid_id = row["fill_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("pm-fill:v1:") && fill_ids.insert(id.to_owned()));
            let settled_id_is_unique = row["settled_pex_fill_id"]
                .as_str()
                .is_some_and(|id| settled_fill_ids.insert(id.to_owned()));
            if let Some(quantity) = row["source_fill"]["quantity"]
                .as_f64()
                .filter(|quantity| quantity.is_finite() && *quantity > 0.0)
            {
                total_quantity += quantity;
            }
            valid_id
                && row["autotrader_order_timestamp"].as_u64() == Some(order.timestamp)
                && row["execution_order_id"].as_str() == order.execution_order_id.as_deref()
                && row["opportunity_id"].as_str()
                    == order
                        .revalidation_snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.opportunity_id.as_deref())
                && row["fee_known"].as_bool() == Some(true)
                && settled_id_is_unique
        })
        && order.filled_quantity.is_finite()
        && (total_quantity - order.filled_quantity).abs()
            <= 1e-9
                * total_quantity
                    .abs()
                    .max(order.filled_quantity.abs())
                    .max(1.0);
    event.fee_data_complete = Some(fee_evidence_complete);
    // Accepted fees are validated in the instrument's quote currency. The
    // resulting 5s metric subtracts entry fees only; no close fee is inferred.
    event.cost_data_complete = Some(fee_evidence_complete);
}

fn decay_execution_quality(stats: &mut ExecutionLearningStats, now_ms: u64) {
    if stats.updated_at_ms == 0 {
        stats.updated_at_ms = now_ms;
        return;
    }
    let elapsed = now_ms.saturating_sub(stats.updated_at_ms);
    if elapsed == 0 {
        return;
    }
    let weight = 0.5_f64.powf(elapsed as f64 / LEARNING_HALF_LIFE_MS as f64);
    stats.samples = (stats.samples as f64 * weight).round() as usize;
    stats.filled_samples =
        ((stats.filled_samples as f64 * weight).round() as usize).min(stats.samples);
    stats.fill_rate_total *= weight;
    stats.cost_notional *= weight;
    stats.all_in_cost_notional_bps *= weight;
    stats.updated_at_ms = now_ms;
}

fn record_execution_order_quality(
    feedback_outbox: &mut Vec<strategy::ExecutionOutcomeEvent>,
    recorded_order_ids: &mut BTreeSet<String>,
    order: &TraderOrder,
) {
    let id = execution_outcome_event_id(order);
    let legacy_id = order.timestamp.to_string();
    if recorded_order_ids.contains(&id)
        || feedback_outbox.iter().any(|event| event.event_id == id)
        || (id != legacy_id
            && (recorded_order_ids.contains(&legacy_id)
                || feedback_outbox
                    .iter()
                    .any(|event| event.event_id == legacy_id)))
        || !matches!(
            order.status.as_str(),
            "filled"
                | "partially_filled_closed"
                | "expired_or_cancelled"
                | "cancelled"
                | "failed"
                | "interrupted"
        )
        || !matches!(order.purpose.as_str(), "signal" | "scout")
    {
        return;
    }
    let Some(context) = order.learning_context.as_deref() else {
        return;
    };
    let order_type = order
        .order_type
        .split(" · ")
        .next()
        .unwrap_or(&order.order_type);
    // `fees_paid` defaults to zero for legacy settings and has no durable
    // completeness bit, while decision_mid has no source quote identity. Keep
    // legacy cost aggregates empty instead of presenting either default as a
    // complete after-cost observation.
    let cost_notional = 0.0;
    let all_in_cost_notional_bps = 0.0;
    let lineage = order.revalidation_snapshot.as_ref();
    let decision_mark = order.decision_mark.clone();
    let terminal_status = terminal_execution_status(order);
    let filled = matches!(
        terminal_status,
        strategy::ExecutionTerminalStatus::Filled
            | strategy::ExecutionTerminalStatus::PartiallyFilled
    );
    feedback_outbox.push(strategy::ExecutionOutcomeEvent {
        event_id: id.clone(),
        observed_at_ms: current_time_ms(),
        context: context.to_owned(),
        order_type: order_type.to_owned(),
        filled,
        fill_rate: order.fill_rate.clamp(0.0, 1.0),
        cost_notional,
        all_in_cost_notional_bps,
        opportunity_id: lineage.and_then(|snapshot| snapshot.opportunity_id.clone()),
        symbol: Some(order.symbol.clone()),
        execution_order_id: order.execution_order_id.clone(),
        strategy_profile_id: lineage.and_then(|snapshot| snapshot.profile_id.clone()),
        strategy_profile_version: lineage.and_then(|snapshot| snapshot.profile_version),
        execution_profile_id: lineage.and_then(|snapshot| snapshot.execution_profile_id.clone()),
        execution_profile_version: lineage.and_then(|snapshot| snapshot.execution_profile_version),
        // Keep the legacy single-quote alias empty; decision_mark below carries
        // the exact source identity. Fees still have no authoritative completeness bit.
        source_quote_id: None,
        source_quote_timestamp_ms: None,
        fee_data_complete: None,
        cost_data_complete: None,
        requested_quantity: order
            .quantity
            .is_finite()
            .then_some(order.quantity)
            .filter(|quantity| *quantity > 0.0),
        filled_quantity: order
            .filled_quantity
            .is_finite()
            .then_some(order.filled_quantity)
            .filter(|quantity| *quantity >= 0.0),
        side: matches!(order.side.as_str(), "buy" | "sell").then(|| order.side.clone()),
        signed_filled_quantity: if !order.filled_quantity.is_finite() || order.filled_quantity < 0.0
        {
            None
        } else {
            match order.side.as_str() {
                "buy" => Some(order.filled_quantity),
                "sell" => Some(-order.filled_quantity),
                _ => None,
            }
        },
        terminal_status: Some(terminal_status),
        horizon_ms: Some(5_000),
        horizon_status: Some(if decision_mark.is_some() {
            strategy::ExecutionOutcomeHorizonStatus::Pending
        } else {
            strategy::ExecutionOutcomeHorizonStatus::Unavailable
        }),
        decision_mark,
        outcome_mark: None,
        after_cost_status: Some(if order.decision_mark.is_some() {
            strategy::ExecutionAfterCostStatus::Pending
        } else {
            strategy::ExecutionAfterCostStatus::UnknownHorizon
        }),
        per_fill_fee_evidence: Vec::new(),
        executable_arm_evidence: None,
    });
    recorded_order_ids.insert(id);
    while recorded_order_ids.len() > 20_000 {
        if let Some(oldest) = recorded_order_ids.iter().next().cloned() {
            recorded_order_ids.remove(&oldest);
        }
    }
}

fn aggregate_execution_quality(
    learning: &BTreeMap<String, ExecutionLearningStats>,
    prefix: &str,
    suffix: &str,
) -> ExecutionLearningStats {
    learning
        .iter()
        .filter(|(key, _)| key.starts_with(prefix) && key.ends_with(suffix))
        .map(|(_, stats)| {
            let mut recent = stats.clone();
            decay_execution_quality(&mut recent, current_time_ms());
            recent
        })
        .fold(ExecutionLearningStats::default(), |mut total, stats| {
            total.samples += stats.samples;
            total.filled_samples += stats.filled_samples;
            total.fill_rate_total += stats.fill_rate_total;
            total.cost_notional += stats.cost_notional;
            total.all_in_cost_notional_bps += stats.all_in_cost_notional_bps;
            total
        })
}

fn score_execution_order_type(
    signal: &Signal,
    risk_appetite: f64,
    notional: f64,
    baseline: AutoOrderType,
    learned: AutoOrderType,
    book: Option<DeepBookAssessment>,
    schedule_depth_threshold: f64,
) -> AutoOrderType {
    // The heuristic compares order types using book impact. Missing, negative,
    // or non-finite impact is not evidence of zero cost; keep the configured
    // baseline until a usable assessment is available. Downstream affordability
    // and risk checks remain responsible for rejecting unsafe orders.
    let Some(assessment) = book else {
        return baseline;
    };
    let side_depth = if signal.direction == "bullish" {
        assessment.ask_depth_10bps
    } else {
        assessment.bid_depth_10bps
    };
    if !assessment.impact_bps.is_finite()
        || assessment.impact_bps < 0.0
        || !side_depth.is_finite()
        || side_depth < 0.0
    {
        return baseline;
    }
    let depth_ratio = if side_depth > 0.0 {
        notional / side_depth
    } else {
        0.0
    };
    // Large parent orders use the scheduler to work child slices against volume.
    let large_order = depth_ratio >= schedule_depth_threshold;
    let urgency = (signal.components.momentum_10s_percent.unwrap_or(0.0).abs() / 0.30)
        .max(
            signal
                .components
                .pressure_without_price_move
                .unwrap_or(0.0)
                .abs(),
        )
        .clamp(0.0, 1.0);
    // `learned` is returned only after its observed all-in cost beats the
    // baseline without materially worse fill rate. Preserve that choice for
    // normal-sized, non-urgent orders instead of letting the heuristic score
    // silently switch back to the baseline (or another candidate).
    if !large_order
        && learned != baseline
        && urgency < 0.80
        && !(learned == AutoOrderType::Ioc && baseline == AutoOrderType::PostOnlyLimit)
    {
        return learned;
    }
    let ranging = signal.ranging_probability.unwrap_or(0.0).clamp(0.0, 1.0);
    let trend = (signal
        .components
        .trend_5m_volatility_units
        .unwrap_or(0.0)
        .abs()
        / 3.0)
        .clamp(0.0, 1.0);
    let fee_bps = configured_taker_fee_rate() * 10_000.0;
    let impact_bps = assessment.impact_bps;
    let scaled_impact_bps = if side_depth > 0.0 {
        impact_bps
            * (notional / (side_depth * DEEP_BOOK_MAX_PARTICIPATION).max(1.0)).clamp(0.25, 4.0)
    } else {
        impact_bps
    };
    let candidates = [
        baseline,
        learned,
        AutoOrderType::Vwap,
        AutoOrderType::Twap,
        AutoOrderType::PostOnlyLimit,
        AutoOrderType::Gtd,
        AutoOrderType::Ioc,
        AutoOrderType::Market,
    ];
    let mut best = learned;
    let mut best_score = f64::NEG_INFINITY;
    for (index, candidate) in candidates.into_iter().enumerate() {
        if candidates[..index].contains(&candidate) {
            continue;
        }
        if large_order && !matches!(candidate, AutoOrderType::Vwap | AutoOrderType::Twap) {
            continue;
        }
        if candidate == AutoOrderType::Ioc
            && baseline == AutoOrderType::PostOnlyLimit
            && urgency < 0.80
        {
            continue;
        }
        let maker = matches!(candidate, AutoOrderType::PostOnlyLimit | AutoOrderType::Gtd);
        let impact_multiplier = match candidate {
            AutoOrderType::Vwap | AutoOrderType::Twap => 0.45,
            AutoOrderType::PostOnlyLimit | AutoOrderType::Gtd => 0.10,
            _ => 1.0,
        };
        let expected_cost_bps = (if maker {
            configured_fee_rates_maker_bps()
        } else {
            fee_bps
        }) + scaled_impact_bps * impact_multiplier
            + if maker {
                0.0
            } else {
                signal.components.aggressor_cost_bps.unwrap_or(0.0).abs() * 0.25
            };
        let mut score = if candidate == baseline { 1.0 } else { 0.0 };
        if candidate == learned {
            score += 0.35;
        }
        score += match candidate {
            AutoOrderType::Vwap => signal.strength.clamp(0.0, 1.0) * 0.6,
            AutoOrderType::Twap => ranging * 0.7,
            AutoOrderType::PostOnlyLimit | AutoOrderType::Gtd => ranging * 0.8 - urgency * 0.7,
            AutoOrderType::Market | AutoOrderType::Ioc => urgency * 0.7 + trend * 0.2,
            _ => 0.0,
        };
        if matches!(candidate, AutoOrderType::Vwap | AutoOrderType::Twap) {
            score += ((depth_ratio - MIN_SCHEDULE_DEPTH_RATIO)
                / (schedule_depth_threshold - MIN_SCHEDULE_DEPTH_RATIO).max(0.01))
            .clamp(0.0, 1.0)
                * 2.0;
            score -= urgency * (risk_appetite / 100.0) * 0.7;
        }
        // Cost is a meaningful score component, but its bounded weight cannot
        // override a strong signal/regime fit by itself.
        score -= (expected_cost_bps / 10.0).clamp(0.0, 2.0) * 0.35;
        if score > best_score {
            best = candidate;
            best_score = score;
        }
    }
    best
}

const LOSS_CLUSTER_SIZE: usize = 3;
const LOSS_CLUSTER_WINDOW_MS: u64 = 6 * 60 * 60 * 1_000;
const LOSS_CLUSTER_SIZE_MULTIPLIER: f64 = 0.5;

#[derive(Clone, Copy)]
struct ExplorationRiskAdjustment {
    scale: f64,
    sample_count: usize,
    weighted_net_return_percent: Option<f64>,
    weighted_net_return_lcb_percent: Option<f64>,
    regime_scoped: bool,
}

fn weighted_exploration_risk_scale(samples: &[(u64, f64)], now_ms: u64) -> (f64, f64) {
    const LOSS_HALF_LIFE_MS: f64 = 3.0 * 60.0 * 60.0 * 1_000.0;
    const WIN_HALF_LIFE_MS: f64 = 60.0 * 60.0 * 1_000.0;
    let (weight, loss_weight, weighted_return) = samples.iter().fold(
        (0.0, 0.0, 0.0),
        |(weight, loss_weight, total), (timestamp, net)| {
            let age = now_ms.saturating_sub(*timestamp) as f64;
            // Loss evidence decays more slowly than wins, so recovery requires
            // sustained positive realized outcomes.
            let half_life = if *net < 0.0 {
                LOSS_HALF_LIFE_MS
            } else {
                WIN_HALF_LIFE_MS
            };
            let sample_weight = 0.5_f64.powf(age / half_life);
            (
                weight + sample_weight,
                loss_weight + if *net < 0.0 { sample_weight } else { 0.0 },
                total + sample_weight * net,
            )
        },
    );
    if weight <= 0.0 {
        return (1.0, 0.0);
    }
    let mean = weighted_return / weight;
    let confidence = ((loss_weight - 1.0) / 7.0).clamp(0.0, 1.0);
    let shortfall = (-mean / 0.50).clamp(0.0, 1.0);
    ((1.0 - 0.65 * confidence * shortfall).clamp(0.35, 1.0), mean)
}

fn weighted_exploration_net_return_lcb_percent(samples: &[(u64, f64)], now_ms: u64) -> Option<f64> {
    const LOSS_HALF_LIFE_MS: f64 = 3.0 * 60.0 * 60.0 * 1_000.0;
    const WIN_HALF_LIFE_MS: f64 = 60.0 * 60.0 * 1_000.0;
    let (weight, squared_weight, weighted_return, weighted_square) = samples.iter().fold(
        (0.0, 0.0, 0.0, 0.0),
        |(weight, squared_weight, weighted_return, weighted_square), (timestamp, net)| {
            if !net.is_finite() {
                return (weight, squared_weight, weighted_return, weighted_square);
            }
            let age = now_ms.saturating_sub(*timestamp) as f64;
            let half_life = if *net < 0.0 {
                LOSS_HALF_LIFE_MS
            } else {
                WIN_HALF_LIFE_MS
            };
            let sample_weight = 0.5_f64.powf(age / half_life);
            (
                weight + sample_weight,
                squared_weight + sample_weight * sample_weight,
                weighted_return + sample_weight * net,
                weighted_square + sample_weight * net * net,
            )
        },
    );
    if weight <= 0.0 || squared_weight <= 0.0 {
        return None;
    }
    let mean = weighted_return / weight;
    let effective_samples = weight * weight / squared_weight;
    let variance = (weighted_square / weight - mean * mean).max(0.0);
    let variance = if variance <= 1e-12 { 0.0 } else { variance };
    let standard_error = (variance / effective_samples).sqrt();
    Some(mean - 1.645 * standard_error)
}

impl ExplorationRiskAdjustment {
    fn neutral() -> Self {
        Self {
            scale: 1.0,
            sample_count: 0,
            weighted_net_return_percent: None,
            weighted_net_return_lcb_percent: None,
            regime_scoped: false,
        }
    }
}

fn contextual_exploration_risk_adjustment(
    signal: &Signal,
    settings: &impl EntryDecisionSettings,
    now_ms: u64,
) -> ExplorationRiskAdjustment {
    let settings = settings.entry_settings();
    let Some(strategy) = signal
        .strategy
        .as_deref()
        .and_then(Strategy::from_name)
        .filter(|strategy| strategy.is_live_insight())
    else {
        return ExplorationRiskAdjustment::neutral();
    };
    let direction = match signal.direction.as_str() {
        "bullish" => "long",
        "bearish" => "short",
        _ => return ExplorationRiskAdjustment::neutral(),
    };
    const WINDOW_MS: u64 = 6 * 60 * 60 * 1_000;
    let as_of_ms = now_ms.min(signal.timestamp);
    let mut samples = Vec::<(u64, f64, String)>::new();
    for (key, returns) in settings.recent_profile_context_returns {
        let Some((_, context)) = key.split_once('|') else {
            continue;
        };
        let mut parts = context.split(':');
        let (Some(side), Some(regime), Some(symbol), Some(kind)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if side != direction || symbol != signal.symbol || kind != strategy.as_str() {
            continue;
        }
        for &(timestamp, net_return) in returns {
            if timestamp < as_of_ms
                && as_of_ms.saturating_sub(timestamp) <= WINDOW_MS
                && net_return.is_finite()
            {
                samples.push((timestamp, net_return, regime.to_owned()));
            }
        }
    }
    let requested_regime = signal
        .market_regime
        .as_deref()
        .filter(|regime| matches!(*regime, "range" | "trend" | "volatile" | "mixed"));
    let regime_samples = requested_regime.map(|regime| {
        samples
            .iter()
            .filter(|(_, _, sample_regime)| sample_regime == regime)
            .cloned()
            .collect::<Vec<_>>()
    });
    let regime_scoped = regime_samples
        .as_ref()
        .is_some_and(|subset| subset.len() >= 6);
    if regime_scoped {
        samples = regime_samples.unwrap_or_default();
    }
    samples.sort_unstable_by_key(|sample| std::cmp::Reverse(sample.0));
    samples.dedup_by_key(|sample| sample.0);
    samples.truncate(64);
    if samples.len() < 3 {
        return ExplorationRiskAdjustment::neutral();
    }
    let risk_samples = samples
        .iter()
        .map(|(timestamp, net, _)| (*timestamp, *net))
        .collect::<Vec<_>>();
    let (scale, mean) = weighted_exploration_risk_scale(&risk_samples, now_ms);
    let net_return_lcb = weighted_exploration_net_return_lcb_percent(&risk_samples, as_of_ms);
    ExplorationRiskAdjustment {
        scale,
        sample_count: samples.len(),
        weighted_net_return_percent: Some(mean),
        weighted_net_return_lcb_percent: net_return_lcb,
        regime_scoped,
    }
}

#[cfg(test)]
mod exploration_risk_tests {
    use super::*;

    #[test]
    fn large_supported_net_losses_cut_risk_and_keep_a_probe_floor() {
        let now = 20_000_000;
        let losses = vec![(now, -0.5); 12];
        let (scale, mean) = weighted_exploration_risk_scale(&losses, now);
        assert!(mean <= -0.25);
        assert_eq!(scale, 0.35);
    }

    #[test]
    fn risk_recovery_is_slower_than_a_fresh_win() {
        let now = 20_000_000;
        let prior_losses = vec![(now - 4 * 60 * 60 * 1_000, -0.5); 8];
        let (loss_scale, _) = weighted_exploration_risk_scale(&prior_losses, now);
        let mut with_one_win = prior_losses.clone();
        with_one_win.push((now, 0.2));
        let (one_win_scale, _) = weighted_exploration_risk_scale(&with_one_win, now);
        let mut with_sustained_recovery = prior_losses;
        with_sustained_recovery.extend(vec![(now, 0.2); 8]);
        let (recovered_scale, _) = weighted_exploration_risk_scale(&with_sustained_recovery, now);
        assert!(loss_scale < 1.0);
        assert!(one_win_scale > loss_scale);
        assert!(one_win_scale < recovered_scale);
        assert!(recovered_scale <= 1.0);
    }

    #[test]
    fn recent_net_edge_lower_bound_requires_a_positive_conservative_estimate() {
        let now = 20_000_000;
        let supported_wins = vec![(now, 0.2); 6];
        assert!(
            (weighted_exploration_net_return_lcb_percent(&supported_wins, now).unwrap() - 0.2)
                .abs()
                < 1e-12
        );

        let mixed = vec![(now, 0.2); 5]
            .into_iter()
            .chain([(now, -1.0)])
            .collect::<Vec<_>>();
        assert!(
            weighted_exploration_net_return_lcb_percent(&mixed, now)
                .is_some_and(|lower_bound| lower_bound < 0.0)
        );
    }
}

#[cfg(test)]
mod execution_outcome_feedback_tests {
    use super::*;

    fn order(status: &str, filled_quantity: f64) -> TraderOrder {
        order_with_quantities(status, 3.0, filled_quantity)
    }

    fn order_with_quantities(
        status: &str,
        requested_quantity: f64,
        filled_quantity: f64,
    ) -> TraderOrder {
        order_with_lineage(
            status,
            requested_quantity,
            filled_quantity,
            Some("opportunity-7"),
        )
    }

    fn order_with_lineage(
        status: &str,
        requested_quantity: f64,
        filled_quantity: f64,
        opportunity_id: Option<&str>,
    ) -> TraderOrder {
        serde_json::from_value(serde_json::json!({
            "timestamp": 42,
            "symbol": "ETH-USDT",
            "side": "buy",
            "order_type": "Limit · P1",
            "purpose": "signal",
            "quantity": requested_quantity,
            "filled_quantity": filled_quantity,
            "status": status,
            "realized_pnl": 0.0,
            "decision_mark": {
                "symbol":"ETH-USDT",
                "quote_timestamp_ms":120,
                "bid":99.0,
                "ask":101.0,
                "source_system":"paper_exchange.market_data_cache",
                "source_epoch":"paper-epoch-1",
                "source_cursor":8,
                "source_record_id":"paper-book:v1:paper-epoch-1:ETH-USDT:8"
            },
            "learning_context": "context:P1:depth:medium",
            "revalidation_snapshot": {
                "symbol": "ETH-USDT",
                "strategy": "trend",
                "direction": "bullish",
                "signal_timestamp_ms": 123,
                "opportunity_id": opportunity_id,
                "profile_id": "strategy-profile-2",
                "profile_version": 4,
                "execution_profile_id": "Limit:P1",
                "execution_profile_version": 1,
                "parameter_hash": "strategy-profile-2"
            }
        }))
        .unwrap()
    }

    fn record(status: &str, filled: f64) -> Vec<strategy::ExecutionOutcomeEvent> {
        let mut events = Vec::new();
        record_execution_order_quality(&mut events, &mut BTreeSet::new(), &order(status, filled));
        events
    }

    #[test]
    fn event_keeps_exact_lineage_and_unknown_fee_and_quote_coverage() {
        let events = record("partially_filled_closed", 1.0);
        let event = &events[0];
        assert!(event.event_id.starts_with("sha256:v1:"));
        assert_eq!(event.opportunity_id.as_deref(), Some("opportunity-7"));
        assert_eq!(
            event.strategy_profile_id.as_deref(),
            Some("strategy-profile-2")
        );
        assert_eq!(event.strategy_profile_version, Some(4));
        assert_eq!(event.execution_profile_id.as_deref(), Some("Limit:P1"));
        assert_eq!(event.execution_profile_version, Some(1));
        assert_eq!(event.requested_quantity, Some(3.0));
        assert_eq!(event.filled_quantity, Some(1.0));
        assert_eq!(event.side.as_deref(), Some("buy"));
        assert_eq!(event.signed_filled_quantity, Some(1.0));
        assert_eq!(
            event.terminal_status,
            Some(strategy::ExecutionTerminalStatus::PartiallyFilled)
        );
        assert_eq!(event.source_quote_id, None);
        assert_eq!(event.source_quote_timestamp_ms, None);
        assert_eq!(event.fee_data_complete, None);
        assert_eq!(event.cost_data_complete, None);
        assert_eq!(event.cost_notional, 0.0);
        assert_eq!(event.all_in_cost_notional_bps, 0.0);
        assert_eq!(event.horizon_ms, Some(5_000));
        assert_eq!(
            event.horizon_status,
            Some(strategy::ExecutionOutcomeHorizonStatus::Pending)
        );
        assert_eq!(
            event.after_cost_status,
            Some(strategy::ExecutionAfterCostStatus::Pending)
        );
        assert_eq!(event.decision_mark.as_ref().unwrap().source_cursor, 8);
        assert_eq!(event.outcome_mark, None);
    }

    #[test]
    fn terminal_outcomes_distinguish_no_fill_unknown_and_retry() {
        assert_eq!(
            record("cancelled", 0.0)[0].terminal_status,
            Some(strategy::ExecutionTerminalStatus::NoFill)
        );
        assert!(record("accepted", 0.0).is_empty());
        assert!(record("pending", 0.0).is_empty());

        let mut events = Vec::new();
        let mut recorded = BTreeSet::new();
        let order = order("cancelled", 0.0);
        record_execution_order_quality(&mut events, &mut recorded, &order);
        record_execution_order_quality(&mut events, &mut recorded, &order);
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn overfill_and_malformed_quantities_are_unknown_and_not_legacy_filled() {
        for order in [
            order_with_quantities("filled", 3.0, 4.0),
            order_with_quantities("filled", 0.0, 1.0),
        ] {
            let mut events = Vec::new();
            record_execution_order_quality(&mut events, &mut BTreeSet::new(), &order);
            assert_eq!(
                events[0].terminal_status,
                Some(strategy::ExecutionTerminalStatus::Unknown)
            );
            assert!(!events[0].filled);
        }
    }

    #[test]
    fn same_time_distinct_opportunities_have_distinct_stable_event_ids() {
        let first = order_with_lineage("cancelled", 3.0, 0.0, Some("opportunity-a"));
        let second = order_with_lineage("cancelled", 3.0, 0.0, Some("opportunity-b"));
        let mut events = Vec::new();
        let mut recorded = BTreeSet::new();

        record_execution_order_quality(&mut events, &mut recorded, &first);
        record_execution_order_quality(&mut events, &mut recorded, &second);
        record_execution_order_quality(&mut events, &mut recorded, &first);

        assert_eq!(events.len(), 2);
        assert_ne!(events[0].event_id, events[1].event_id);
        assert_eq!(events[0].event_id, execution_outcome_event_id(&first));
        assert_eq!(events[1].event_id, execution_outcome_event_id(&second));
        assert!(events.iter().all(|event| event.event_id.len() <= 240));
    }

    fn settled_fill_evidence(
        order: &TraderOrder,
        sequence: u64,
        quantity: f64,
        price: f64,
        fee_currency: &str,
    ) -> serde_json::Value {
        let execution_id = format!("paper-match-{sequence}");
        let fee = -(quantity * price * 0.001);
        let fee_schedule = serde_json::json!({
            "event_type":"fee_schedule",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"fee-epoch-1",
            "source_cursor":10,
            "source_record_id":"fee-schedule-record-1",
            "source_timestamp_utc_ms":500,
            "symbol":order.symbol,
            "fee_schedule_id":"fee-schedule-1",
            "fee_schedule_version":"v1",
            "effective_from_utc_ms":1,
            "effective_to_utc_ms":null,
            "maker_rate":0.001,
            "taker_rate":0.001
        });
        let settlement_event = serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "source_system":"paper_exchange_simulator",
            "source_epoch":"financial-epoch-1",
            "source_cursor":sequence,
            "source_record_id":execution_id,
            "source_timestamp_utc_ms":900 + sequence,
            "event_type":"settled_execution",
            "execution_id":execution_id,
            "order_id":"opportunity-7",
            "symbol":order.symbol,
            "side":order.side,
            "quantity":quantity,
            "price":price,
            "fee":fee,
            "fee_currency":fee_currency,
            "fee_schedule_id":"fee-schedule-1",
            "fee_schedule_version":"v1"
        });
        let settlement = serde_json::json!({
            "local_cursor":100 + sequence,
            "source_system":"paper_exchange_simulator",
            "source_epoch":"financial-epoch-1",
            "provider_cursor":sequence,
            "source_record_id":execution_id,
            "source_timestamp_utc_ms":900 + sequence,
            "event":settlement_event
        });
        let fee_schedule_receipt = serde_json::json!({
            "local_cursor":90,
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"fee-epoch-1",
            "provider_cursor":10,
            "source_record_id":"fee-schedule-record-1",
            "source_timestamp_utc_ms":500,
            "event":fee_schedule
        });
        let settled_lookup = serde_json::json!({
            "match_ledger_epoch":"paper-epoch-1",
            "entry":{
                "execution_id":execution_id,
                "execution_status":"matched",
                "fee_schedule_status":"matched",
                "match_fill_cursor":sequence,
                "match_symbol":order.symbol,
                "match_side":order.side,
                "match_quantity":quantity,
                "match_price":price,
                "settlement":settlement,
                "fee_schedule":fee_schedule_receipt
            }
        });
        let settled_execution = serde_json::json!({
            "validation_status":"verified",
            "lookup":settled_lookup
        });
        serde_json::json!({
            "id":format!("fill-row-{sequence}"),
            "fill_id":format!("pm-fill:v1:pm-epoch-1:{sequence}"),
            "symbol":order.symbol,
            "side":order.side,
            "quantity":quantity,
            "execution_price":price,
            "fee":fee,
            "fee_known":true,
            "fee_currency":fee_currency,
            "client_order_id":"opportunity-7",
            "parent_order_id":"opportunity-7",
            "source":"auto",
            "timestamp":1_000 + sequence,
            "paper_exchange_source_complete":true,
            "paper_exchange_schema_version":"paper_exchange_match:v1",
            "paper_exchange_source_epoch":"paper-epoch-1",
            "paper_exchange_source_cursor":sequence,
            "paper_exchange_request_fingerprint":format!("fingerprint-{sequence}"),
            "paper_exchange_execution_id":execution_id,
            "paper_exchange_source_quantity":quantity,
            "paper_exchange_source_price":price,
            "paper_exchange_fee_amount":fee,
            "paper_exchange_fee_currency":fee_currency,
            "paper_exchange_fee_schedule_id":"fee-schedule-1",
            "paper_exchange_fee_schedule_version":"v1",
            "paper_exchange_fee_order_class":"maker",
            "paper_exchange_fee_schedule_evidence":fee_schedule,
            "paper_exchange_settled_execution_evidence":settled_execution
        })
    }

    #[test]
    fn exact_multi_fill_fee_lineage_is_deduplicated_and_fx_cost_stays_unknown() {
        let mut order = order_with_lineage("filled", 1.0, 1.0, Some("opportunity-7"));
        order.execution_order_id = Some("resting-order-7".into());
        let fills = vec![
            settled_fill_evidence(&order, 1, 0.4, 100.0, "USDT"),
            settled_fill_evidence(&order, 2, 0.6, 101.0, "USDT"),
        ];
        let mut outbox = Vec::new();
        record_execution_order_quality(&mut outbox, &mut BTreeSet::new(), &order);
        let mut evidence_by_order = BTreeMap::new();
        record_order_fill_fee_evidence(&mut evidence_by_order, &order, &fills);
        attach_order_fill_fee_evidence(&mut outbox, &mut evidence_by_order, &order);

        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].per_fill_fee_evidence.len(), 2);
        assert_eq!(outbox[0].fee_data_complete, Some(true));
        assert_eq!(outbox[0].cost_data_complete, Some(true));
        assert!(
            outbox[0]
                .per_fill_fee_evidence
                .iter()
                .all(|row| row["fee_known"] == true
                    && row["settled_pex_fill_id"].as_str().is_some()
                    && row["source_receipt_identity"]["settlement_receipt"].is_object())
        );

        // Retransmitting the same settled fills cannot duplicate IDs or lower
        // completeness for the already durable opportunity.
        record_order_fill_fee_evidence(&mut evidence_by_order, &order, &fills);
        attach_order_fill_fee_evidence(&mut outbox, &mut evidence_by_order, &order);
        assert_eq!(outbox[0].per_fill_fee_evidence.len(), 2);
        assert_eq!(outbox[0].fee_data_complete, Some(true));

        let non_quote_fill = settled_fill_evidence(&order, 3, 1.0, 100.0, "BTC");
        let mut non_quote_by_order = BTreeMap::new();
        let mut non_quote_order = order.clone();
        non_quote_order.timestamp = order.timestamp + 1;
        non_quote_order.filled_quantity = 1.0;
        let mut non_quote_outbox = Vec::new();
        record_execution_order_quality(
            &mut non_quote_outbox,
            &mut BTreeSet::new(),
            &non_quote_order,
        );
        record_order_fill_fee_evidence(
            &mut non_quote_by_order,
            &non_quote_order,
            &[non_quote_fill],
        );
        attach_order_fill_fee_evidence(
            &mut non_quote_outbox,
            &mut non_quote_by_order,
            &non_quote_order,
        );
        assert_eq!(non_quote_outbox[0].fee_data_complete, Some(false));
        assert_eq!(non_quote_outbox[0].cost_data_complete, Some(false));
        assert_eq!(
            non_quote_outbox[0].per_fill_fee_evidence[0]["fee_known"],
            false
        );
        assert!(
            non_quote_outbox[0].per_fill_fee_evidence[0]["settled_pex_fill_id"]
                .as_str()
                .is_some()
        );
        assert_eq!(
            non_quote_outbox[0].per_fill_fee_evidence[0]["fee_amount"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn fill_evidence_capacity_drops_excess_without_claiming_complete_fees() {
        let mut order = order_with_lineage("filled", 1.0, 1.0, Some("opportunity-7"));
        order.execution_order_id = Some("resting-order-7".into());
        let fills = (1..=MAX_EXECUTION_FILL_EVIDENCE_ROWS_PER_ORDER as u64 + 1)
            .map(|sequence| settled_fill_evidence(&order, sequence, 0.01, 100.0, "USDT"))
            .collect::<Vec<_>>();
        let mut evidence_by_order = BTreeMap::new();
        record_order_fill_fee_evidence(&mut evidence_by_order, &order, &fills);
        assert_eq!(
            evidence_by_order[&order.timestamp].len(),
            MAX_EXECUTION_FILL_EVIDENCE_ROWS_PER_ORDER
        );
        let mut outbox = Vec::new();
        record_execution_order_quality(&mut outbox, &mut BTreeSet::new(), &order);
        attach_order_fill_fee_evidence(&mut outbox, &mut evidence_by_order, &order);
        assert_eq!(outbox[0].fee_data_complete, Some(false));
        assert_eq!(outbox[0].cost_data_complete, Some(false));
    }

    #[test]
    fn pending_fill_evidence_orders_have_a_global_cap() {
        let mut evidence_by_order = BTreeMap::new();
        for timestamp in 0..MAX_EXECUTION_FILL_EVIDENCE_ORDERS as u64 {
            let mut order = order_with_lineage("resting", 1.0, 0.0, Some("opportunity-7"));
            order.timestamp = timestamp;
            order.execution_order_id = Some(format!("resting-order-{timestamp}"));
            let fill = settled_fill_evidence(&order, 1, 1.0, 100.0, "USDT");
            record_order_fill_fee_evidence(
                &mut evidence_by_order,
                &order,
                std::slice::from_ref(&fill),
            );
        }
        let mut overflow_order = order_with_lineage("resting", 1.0, 0.0, Some("opportunity-7"));
        overflow_order.timestamp = MAX_EXECUTION_FILL_EVIDENCE_ORDERS as u64;
        overflow_order.execution_order_id = Some("overflow-order".into());
        let overflow_fill = settled_fill_evidence(&overflow_order, 1, 1.0, 100.0, "USDT");
        record_order_fill_fee_evidence(
            &mut evidence_by_order,
            &overflow_order,
            std::slice::from_ref(&overflow_fill),
        );
        assert_eq!(evidence_by_order.len(), MAX_EXECUTION_FILL_EVIDENCE_ORDERS);
        assert!(!evidence_by_order.contains_key(&overflow_order.timestamp));
    }
}

fn has_recent_profile_loss_cluster(
    signal: &Signal,
    settings: &impl EntryDecisionSettings,
    now_ms: u64,
) -> bool {
    let settings = settings.entry_settings();
    let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
        return false;
    };
    let parameters = signal_strategy_parameters(signal);
    let profile = strategy::profile_id(&signal.symbol, strategy.as_str(), &parameters);
    let key = format!("{profile}|{}", market_context(signal));
    let Some(returns) = settings.recent_profile_context_returns.get(&key) else {
        return false;
    };
    returns.len() >= LOSS_CLUSTER_SIZE
        && returns
            .iter()
            .take(LOSS_CLUSTER_SIZE)
            .all(|(timestamp, value)| {
                *timestamp <= now_ms
                    && now_ms.saturating_sub(*timestamp) <= LOSS_CLUSTER_WINDOW_MS
                    && value.is_finite()
                    && *value < 0.0
            })
}
