fn is_maker_execution_order_type(order_type: &str) -> bool {
    order_type.starts_with("PostOnlyLimit") || order_type.starts_with("Gtd")
}

fn is_maker_order_reconcilable(order_type: &str, status: &str) -> bool {
    is_maker_execution_order_type(order_type)
        && matches!(
            status,
            "resting"
                | "partially_filled"
                | "accepted"
                | "expired_or_cancelled"
                | "partially_filled_closed"
        )
}

fn passive_retest_action_hash_is_valid(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// Read only the bounded source-assignment expiry persisted with a passive
/// retest request. This is not derived from an order-book touch or a modeled
/// fill; the source event's immutable expiry is the only structure-time bound
/// this worker can enforce without a live detector disposition. PM's bounded
/// market_path contains match-response snapshots with a match-request cursor,
/// not a canonical market-mark record ID or a detector acceptance state, so a
/// quote beyond the sweep boundary alone is not enough to cancel as invalidated.
pub(super) fn passive_retest_source_expiry_ms(order: &TraderOrder) -> Option<u64> {
    let snapshot = order.revalidation_snapshot.as_ref()?;
    let request = snapshot.submission_request.as_ref()?;
    let body = &request.body;
    let revalidation = &body["scout_passive_entry_revalidation"];
    let lineage = &body["action_arm_lineage"];
    let source_mark = &revalidation["decision_mark"];
    let nonempty = |value: &serde_json::Value| {
        value
            .as_str()
            .is_some_and(|text| !text.trim().is_empty() && text.len() <= 512)
    };
    let Some(expiry_ms) = revalidation["expires_at_ms"].as_u64() else {
        return None;
    };
    let Some(source_limit_price) = revalidation["limit_price"].as_f64() else {
        return None;
    };
    let Some(action_sha256) = revalidation["action_sha256"].as_str() else {
        return None;
    };
    let Some(source_epoch) = source_mark["source_epoch"].as_str() else {
        return None;
    };
    let Some(source_cursor) = source_mark["source_cursor"].as_u64() else {
        return None;
    };
    (request.method == "POST"
        && request.path == "/positions/orders"
        && body["order_type"] == "post-only-limit"
        && revalidation["schema_version"].as_u64() == Some(1)
        && revalidation["entry_timing"] == "first_reclaim_retest"
        && revalidation["market_touch_is_not_a_fill"] == true
        && revalidation["realized_outcomes_require_authoritative_pm_fill"] == true
        && nonempty(&revalidation["request_id"])
        && nonempty(&revalidation["source_insight_event_id"])
        && nonempty(&revalidation["opportunity_cluster_id"])
        && nonempty(&revalidation["comparison_id"])
        && nonempty(&revalidation["arm_id"])
        && passive_retest_action_hash_is_valid(action_sha256)
        && lineage["arm_role"] == "candidate"
        && lineage["action_sha256"].as_str() == Some(action_sha256)
        && lineage["assignment_id"] == revalidation["request_id"]
        && lineage["source_insight_event_id"] == revalidation["source_insight_event_id"]
        && lineage["opportunity_cluster_id"] == revalidation["opportunity_cluster_id"]
        && lineage["comparison_id"] == revalidation["comparison_id"]
        && lineage["arm_id"] == revalidation["arm_id"]
        && lineage["symbol"] == order.symbol
        && body["lifecycle"]["opportunity_id"].as_str() == snapshot.opportunity_id.as_deref()
        && order.execution_order_id.is_some()
        && order.submitted_limit_price == Some(source_limit_price)
        && !source_epoch.trim().is_empty()
        && source_cursor > 0
        && source_mark["symbol"] == order.symbol
        && source_mark["source_system"] == "paper_exchange.market_data_cache"
        && source_mark["source_record_id"]
            == format!(
                "paper-book:v1:{source_epoch}:{}:{source_cursor}",
                order.symbol
            )
        && source_mark["quote_timestamp_ms"].as_u64().is_some()
        && revalidation["source_level"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && value > 0.0)
        && revalidation["sweep_extreme"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && value > 0.0)
        && revalidation["atr_at_sweep"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && value > 0.0)
        && source_limit_price.is_finite()
        && source_limit_price > 0.0
        && body["limit_price"].as_f64() == Some(source_limit_price)
        && body["expires_at"].as_u64() == Some(expiry_ms))
    .then_some(expiry_ms)
}

fn passive_retest_order_expiry_cancel_reason(order: &TraderOrder, now_ms: u64) -> Option<String> {
    let source_expiry = passive_retest_source_expiry_ms(order)?;
    match order.expires_at {
        Some(order_expiry) if order_expiry <= source_expiry && now_ms < source_expiry => None,
        Some(order_expiry) if order_expiry > source_expiry => Some(format!(
            "passive_source_expiry_not_enforced_by_pm_order:{order_expiry}>{source_expiry}"
        )),
        None => Some("passive_source_expiry_missing_from_pm_order".to_owned()),
        _ => Some("passive_source_expired".to_owned()),
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct MakerFillRecord {
    id: String,
    #[serde(default)]
    fill_id: Option<String>,
    symbol: String,
    side: String,
    quantity: f64,
    execution_price: f64,
    fee: f64,
    #[serde(default)]
    fee_known: Option<bool>,
    #[serde(default)]
    fee_currency: Option<String>,
    #[serde(default)]
    client_order_id: Option<String>,
    #[serde(default)]
    parent_order_id: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    timestamp: Option<u64>,
    resting_order_id: Option<String>,
    #[serde(default)]
    lifecycle: Option<serde_json::Value>,
    #[serde(default)]
    paper_exchange_source_complete: Option<bool>,
    #[serde(default)]
    paper_exchange_schema_version: Option<String>,
    #[serde(default)]
    paper_exchange_source_epoch: Option<String>,
    #[serde(default)]
    paper_exchange_source_cursor: Option<u64>,
    #[serde(default)]
    paper_exchange_request_fingerprint: Option<String>,
    #[serde(default)]
    paper_exchange_execution_id: Option<String>,
    #[serde(default)]
    paper_exchange_source_quantity: Option<f64>,
    #[serde(default)]
    paper_exchange_source_price: Option<f64>,
    #[serde(default)]
    paper_exchange_fee_amount: Option<f64>,
    #[serde(default)]
    paper_exchange_fee_currency: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_id: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_version: Option<String>,
    #[serde(default)]
    paper_exchange_fee_order_class: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_evidence: Option<serde_json::Value>,
    #[serde(default)]
    paper_exchange_settled_execution_evidence: Option<serde_json::Value>,
}

fn maker_fill_lifecycle_matches(
    fill: &MakerFillRecord,
    identity: &CanonicalLifecycleIdentity,
) -> bool {
    let Some(lifecycle) = fill.lifecycle.as_ref() else {
        return false;
    };
    let optional_string_matches = |field: &str, expected: Option<&str>| {
        lifecycle.get(field).and_then(serde_json::Value::as_str) == expected
    };
    lifecycle["schema_version"].as_u64() == Some(u64::from(identity.schema_version))
        && lifecycle["opportunity_id"].as_str() == Some(identity.opportunity_id.as_str())
        && lifecycle["episode_id"].as_str() == Some(identity.episode_id.as_str())
        && lifecycle["trade_id"].as_str() == Some(identity.trade_id.as_str())
        && optional_string_matches("profile_id", identity.profile_id.as_deref())
        && optional_string_matches("profile_hash", identity.profile_hash.as_deref())
        && lifecycle["profile_version"].as_u64() == identity.profile_version
        && lifecycle["execution_mode"].as_str() == Some(identity.execution_mode.as_str())
        && lifecycle["entry_policy"].as_str() == Some(identity.entry_policy.as_str())
        && lifecycle["source"].as_str() == Some(identity.source.as_str())
}

fn authoritative_maker_entry_fill_response(
    order: &TraderOrder,
    fill: &MakerFillRecord,
    lifecycle_identity: Option<&CanonicalLifecycleIdentity>,
) -> Option<(serde_json::Value, serde_json::Value)> {
    if !matches!(order.purpose.as_str(), "signal" | "scout") {
        return None;
    }
    let identity = lifecycle_identity?;
    let execution_order_id = order.execution_order_id.as_deref()?;
    order.decision_id.as_deref()?;
    let quote_currency = order.symbol.split_once('-').map(|(_, quote)| quote)?;
    let fill_id = fill.fill_id.as_deref().filter(|value| {
        value
            .strip_prefix("pm-fill:v1:")
            .and_then(|identity| identity.split_once(':'))
            .is_some_and(|(epoch, sequence)| {
                !epoch.trim().is_empty() && sequence.parse::<u64>().is_ok()
            })
    })?;
    let amount_matches = |actual: Option<f64>, expected: f64| {
        actual.is_some_and(|actual| {
            actual.is_finite()
                && (actual - expected).abs() <= 1e-9 * actual.abs().max(expected.abs()).max(1.0)
        })
    };
    let order_remaining = (order.quantity - order.filled_quantity).max(0.0);
    let fee_schedule = fill.paper_exchange_fee_schedule_evidence.as_ref()?;
    let order_class = fill.paper_exchange_fee_order_class.as_deref()?;
    let applied_rate = match order_class {
        "maker" => fee_schedule["maker_rate"].as_f64(),
        "taker" => fee_schedule["taker_rate"].as_f64(),
        _ => None,
    }?;
    let expected_fee = -(fill.quantity * fill.execution_price * applied_rate);
    let recorded_at_ms = fill.timestamp.unwrap_or_default();
    let schedule_has_source = fee_schedule["event_type"].as_str() == Some("fee_schedule")
        && fee_schedule["source_system"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
        && fee_schedule["source_epoch"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
        && fee_schedule["source_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
        && fee_schedule["source_record_id"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
        && fee_schedule["source_timestamp_utc_ms"]
            .as_u64()
            .is_some_and(|timestamp| timestamp > 0)
        && fee_schedule["symbol"].as_str() == Some(order.symbol.as_str())
        && fee_schedule["fee_schedule_id"].as_str()
            == fill.paper_exchange_fee_schedule_id.as_deref()
        && fee_schedule["fee_schedule_version"].as_str()
            == fill.paper_exchange_fee_schedule_version.as_deref()
        && fee_schedule["effective_from_utc_ms"]
            .as_u64()
            .is_some_and(|start| start <= recorded_at_ms)
        && fee_schedule["effective_to_utc_ms"]
            .as_u64()
            .is_none_or(|end| recorded_at_ms < end)
        && fee_schedule["maker_rate"]
            .as_f64()
            .is_some_and(|rate| rate.is_finite() && (0.0..=0.1).contains(&rate))
        && fee_schedule["taker_rate"]
            .as_f64()
            .is_some_and(|rate| rate.is_finite() && (0.0..=0.1).contains(&rate))
        && expected_fee.is_finite()
        && amount_matches(Some(fill.fee), expected_fee);
    let settlement = fill.paper_exchange_settled_execution_evidence.as_ref();
    let settlement_lookup = settlement.and_then(|evidence| evidence.get("lookup"));
    let settlement_entry = settlement_lookup.and_then(|evidence| evidence.get("entry"));
    let settlement_receipt = settlement_entry.and_then(|entry| entry.get("settlement"));
    let settlement_event = settlement_receipt.and_then(|receipt| receipt.get("event"));
    let fee_schedule_receipt = settlement_entry.and_then(|entry| entry.get("fee_schedule"));
    let settled_fee_is_exact = settlement.is_some_and(|evidence| {
        evidence["validation_status"].as_str() == Some("verified")
            && settlement_lookup.is_some_and(|lookup| {
                lookup["match_ledger_epoch"].as_str() == fill.paper_exchange_source_epoch.as_deref()
                    && lookup["entry"]["execution_id"].as_str()
                        == fill.paper_exchange_execution_id.as_deref()
                    && lookup["entry"]["execution_status"].as_str() == Some("matched")
                    && lookup["entry"]["fee_schedule_status"].as_str() == Some("matched")
            })
            && settlement_receipt.is_some_and(|receipt| {
                receipt["source_system"].as_str() == Some("paper_exchange_simulator")
                    && receipt["source_epoch"]
                        .as_str()
                        .is_some_and(|value| !value.trim().is_empty())
                    && receipt["provider_cursor"].as_u64() == fill.paper_exchange_source_cursor
                    && receipt["source_record_id"].as_str()
                        == fill.paper_exchange_execution_id.as_deref()
                    && receipt["local_cursor"]
                        .as_u64()
                        .is_some_and(|value| value > 0)
                    && receipt["source_timestamp_utc_ms"]
                        .as_u64()
                        .is_some_and(|value| value > 0)
            })
            && settlement_event.is_some_and(|event| {
                event["event_type"].as_str() == Some("settled_execution")
                    && event["execution_id"].as_str() == fill.paper_exchange_execution_id.as_deref()
                    && event["order_id"].as_str() == fill.parent_order_id.as_deref()
                    && event["symbol"].as_str() == Some(order.symbol.as_str())
                    && event["side"].as_str() == Some(order.side.as_str())
                    && amount_matches(event["quantity"].as_f64(), fill.quantity)
                    && amount_matches(event["price"].as_f64(), fill.execution_price)
                    && amount_matches(event["fee"].as_f64(), fill.fee)
                    && event["fee_currency"].as_str() == fill.fee_currency.as_deref()
                    && event["fee_schedule_id"].as_str()
                        == fill.paper_exchange_fee_schedule_id.as_deref()
                    && event["fee_schedule_version"].as_str()
                        == fill.paper_exchange_fee_schedule_version.as_deref()
            })
            && fee_schedule_receipt.is_some_and(|receipt| {
                receipt["source_epoch"]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty())
                    && receipt["provider_cursor"]
                        .as_u64()
                        .is_some_and(|value| value > 0)
                    && receipt["source_record_id"]
                        .as_str()
                        .is_some_and(|value| !value.trim().is_empty())
                    && receipt["local_cursor"]
                        .as_u64()
                        .is_some_and(|value| value > 0)
            })
            && fee_schedule_receipt.and_then(|receipt| receipt.get("event")) == Some(fee_schedule)
    });
    let expected_notional = fill.quantity * fill.execution_price;
    let exact_fill = fill.id.trim() != ""
        && fill.source.as_deref() == Some("auto")
        && fill.resting_order_id.as_deref() == Some(execution_order_id)
        && fill.parent_order_id.as_deref() == Some(identity.opportunity_id.as_str())
        && fill.client_order_id.as_deref() == Some(identity.opportunity_id.as_str())
        && fill.symbol == order.symbol
        && fill.side == order.side
        && maker_fill_lifecycle_matches(fill, identity)
        && fill.quantity.is_finite()
        && fill.quantity > 0.0
        && fill.quantity <= order_remaining + 1e-12
        && fill.execution_price.is_finite()
        && fill.execution_price > 0.0
        && fill.fee.is_finite()
        && fill.fee_known == Some(true)
        && fill.fee_currency.as_deref() == Some(quote_currency)
        && fill.paper_exchange_source_complete == Some(true)
        && fill.paper_exchange_schema_version.as_deref() == Some("paper_exchange_match:v1")
        && fill
            .paper_exchange_source_epoch
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        && fill.paper_exchange_source_cursor.is_some()
        && fill
            .paper_exchange_request_fingerprint
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        && fill
            .paper_exchange_execution_id
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        && amount_matches(fill.paper_exchange_source_quantity, fill.quantity)
        && amount_matches(fill.paper_exchange_source_price, fill.execution_price)
        && fill.paper_exchange_fee_currency.as_deref() == Some(quote_currency)
        && amount_matches(fill.paper_exchange_fee_amount, fill.fee)
        && fill
            .paper_exchange_fee_schedule_id
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        && fill
            .paper_exchange_fee_schedule_version
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        && matches!(
            fill.paper_exchange_fee_order_class.as_deref(),
            Some("maker" | "taker")
        )
        && schedule_has_source
        && settled_fee_is_exact
        && fill.timestamp.is_some()
        && expected_notional.is_finite()
        && expected_notional > 0.0;
    if !exact_fill {
        return None;
    }

    let fill_evidence = serde_json::json!({
        "id": fill.id,
        "fill_id": fill_id,
        "symbol": fill.symbol,
        "side": fill.side,
        "quantity": fill.quantity,
        "execution_price": fill.execution_price,
        "fee": fill.fee,
        "fee_known": fill.fee_known,
        "fee_currency": fill.fee_currency,
        "client_order_id": fill.client_order_id,
        "parent_order_id": fill.parent_order_id,
        "source": fill.source,
        "timestamp": fill.timestamp,
        "lifecycle": fill.lifecycle,
        "paper_exchange_source_complete": fill.paper_exchange_source_complete,
        "paper_exchange_schema_version": fill.paper_exchange_schema_version,
        "paper_exchange_source_epoch": fill.paper_exchange_source_epoch,
        "paper_exchange_source_cursor": fill.paper_exchange_source_cursor,
        "paper_exchange_request_fingerprint": fill.paper_exchange_request_fingerprint,
        "paper_exchange_execution_id": fill.paper_exchange_execution_id,
        "paper_exchange_source_quantity": fill.paper_exchange_source_quantity,
        "paper_exchange_source_price": fill.paper_exchange_source_price,
        "paper_exchange_fee_amount": fill.paper_exchange_fee_amount,
        "paper_exchange_fee_currency": fill.paper_exchange_fee_currency,
        "paper_exchange_fee_schedule_id": fill.paper_exchange_fee_schedule_id,
        "paper_exchange_fee_schedule_version": fill.paper_exchange_fee_schedule_version,
        "paper_exchange_fee_order_class": fill.paper_exchange_fee_order_class,
        "paper_exchange_fee_schedule_evidence": fee_schedule,
        "paper_exchange_settled_execution_evidence": fill.paper_exchange_settled_execution_evidence,
    });
    let response = serde_json::json!({
        "fee_complete": true,
        "filled_quantity": fill.quantity,
        "estimated_fee": fill.fee.abs(),
        "fill_evidence": [fill_evidence],
    });
    let request = serde_json::json!({
        "client_order_id": identity.opportunity_id,
        "symbol": order.symbol,
        "side": order.side,
    });
    Some((response, request))
}

fn attach_maker_fill_lifecycle_identity(
    position: &mut TraderPosition,
    decision_id: &str,
    identity: &CanonicalLifecycleIdentity,
) {
    if position.entry_decision_id.as_deref() != Some(decision_id) {
        return;
    }
    if position
        .lifecycle_identity
        .as_ref()
        .is_some_and(|existing| existing != identity)
    {
        return;
    }
    position.trade_id = Some(identity.trade_id.clone());
    position.lifecycle_identity = Some(identity.clone());
}

fn maker_fill_strategy_decision(order: &TraderOrder) -> Option<serde_json::Value> {
    let snapshot = order.revalidation_snapshot.as_ref()?;
    let decision = snapshot
        .submission_recovery_context
        .as_ref()?
        .get("signal")?
        .get("strategy_decision")?;
    // Strict QEPR decisions carry a different, exact-hash identity contract
    // from historical worker events. Validate it against the same durable
    // submission snapshot instead of dropping attribution at scheduled fills.
    let lifecycle = snapshot
        .submission_request
        .as_ref()
        .and_then(|request| request.body.get("lifecycle"));
    let candidate_identity = lifecycle
        .and_then(|lifecycle| lifecycle.get("candidate_configuration_identity"));
    let candidate_snapshot = lifecycle
        .and_then(|lifecycle| lifecycle.get("candidate_configuration_snapshot"));
    let strict_evidence = decision.get("qepr_strict_entry_evidence");
    if let (Some(identity), Some(candidate_snapshot), Some(strict_evidence)) =
        (candidate_identity, candidate_snapshot, strict_evidence)
    {
        let canonical_identity = candidate_snapshot.get("identity");
        if identity.is_object()
            && canonical_identity == Some(identity)
            && decision.get("candidate_configuration_identity") == Some(identity)
            && strict_evidence.get("candidate_configuration_identity") == Some(identity)
            && strict_evidence.get("completed_candle").and_then(serde_json::Value::as_bool)
                == Some(true)
            && strict_evidence.get("selection_mode").and_then(serde_json::Value::as_str)
                == Some("strict_paper")
            && identity.get("candidateId").and_then(serde_json::Value::as_str).is_some()
            && identity.get("contentHash").and_then(serde_json::Value::as_str).is_some()
        {
            return Some(decision.clone());
        }
    }
    if let Some(assignment) = decision.get("scout_execution_assignment") {
        let request_id = assignment["request_id"].as_str()?;
        if assignment["schema_version"].as_u64() != Some(1)
            || assignment["symbol"].as_str() != Some(order.symbol.as_str())
            || assignment["strategy"].as_str() != order.strategy.as_deref()
            || assignment["profile_id"].as_str() != snapshot.profile_id.as_deref()
            || assignment["profile_version"].as_u64() != snapshot.profile_version
            || snapshot.strategy != order.strategy.as_deref().unwrap_or("unattributed")
            || order
                .decision_id
                .as_deref()
                .is_none_or(|id| id != format!("scout-arm:v1:{request_id}"))
        {
            return None;
        }
        return Some(decision.clone());
    }
    if snapshot.event_identity_version != Some(1) {
        return None;
    }
    let event_id = snapshot
        .event_id
        .as_deref()
        .filter(|value| !value.is_empty())?;
    let episode_id = snapshot
        .episode_id
        .as_deref()
        .filter(|value| !value.is_empty())?;
    if decision["live_worker_event_identity_version"].as_u64() != Some(1)
        || decision["live_worker_event_id"].as_str() != Some(event_id)
        || decision["live_worker_episode_id"].as_str() != Some(episode_id)
    {
        return None;
    }
    Some(decision.clone())
}

fn maker_fill_exit_parameter_provenance(
    order: &TraderOrder,
    lifecycle_identity: Option<&CanonicalLifecycleIdentity>,
) -> Option<serde_json::Value> {
    let snapshot = order.revalidation_snapshot.as_ref()?;
    let profile_id = snapshot
        .profile_id
        .as_deref()
        .filter(|value| !value.is_empty())?;
    let profile_version = snapshot.profile_version.filter(|value| *value > 0)?;
    let identity = lifecycle_identity?;
    let decision = maker_fill_strategy_decision(order)?;
    let scout_assignment = decision
        .get("scout_execution_assignment")
        .filter(|value| value.is_object());
    let scout_assignment_present = scout_assignment.is_some();
    let lifecycle_identity_matches = scout_assignment.map_or_else(
        || identity.episode_id == snapshot.episode_id.as_deref().unwrap_or_default(),
        |assignment| {
            identity.entry_policy == "exploratory"
                && identity
                    .structure_attribution
                    .as_ref()
                    .is_some_and(|attribution| {
                        attribution.opportunity_cluster_id
                            == assignment["opportunity_cluster_id"]
                                .as_str()
                                .unwrap_or_default()
                    })
                && assignment["comparison_id"].as_str().is_some()
                && assignment["arm_id"].as_str().is_some()
        },
    );
    if snapshot.symbol != order.symbol
        || snapshot.strategy != order.strategy.as_deref().unwrap_or("unattributed")
        || (snapshot.event_identity_version != Some(1) && !scout_assignment_present)
        || snapshot.parameter_hash.as_deref() != Some(profile_id)
        || identity.schema_version != 1
        || !lifecycle_identity_matches
        || identity.profile_id.as_deref() != Some(profile_id)
        || identity.profile_version != Some(profile_version)
    {
        return None;
    }
    let recovery = snapshot.submission_recovery_context.as_ref()?;
    if recovery["schema_version"].as_u64() != Some(1) {
        return None;
    }
    if (decision["learning_profile_id"].as_str() != Some(profile_id)
        || decision["learning_profile_version"].as_u64() != Some(profile_version))
        && (!scout_assignment_present
            || decision["scout_execution_assignment"]["profile_id"].as_str() != Some(profile_id)
            || decision["scout_execution_assignment"]["profile_version"].as_u64()
                != Some(profile_version))
    {
        return None;
    }
    let provenance = recovery.get("exit_parameter_provenance")?;
    if provenance["schema_version"].as_u64() != Some(1)
        || provenance["profile_id"].as_str() != Some(profile_id)
        || provenance["profile_version"].as_u64() != Some(profile_version)
        || provenance["selected_parameter_profile_id"].as_str() != Some(profile_id)
        || provenance["selected_parameter_profile_version"].as_u64() != Some(profile_version)
    {
        return None;
    }
    Some(provenance.clone())
}

fn maker_fill_effective_exit_parameters(
    order: &TraderOrder,
    lifecycle_identity: Option<&CanonicalLifecycleIdentity>,
) -> Option<(f64, f64)> {
    let provenance = maker_fill_exit_parameter_provenance(order, lifecycle_identity)?;
    let recovery = order
        .revalidation_snapshot
        .as_ref()?
        .submission_recovery_context
        .as_ref()?;
    let stop_loss = recovery["effective_stop_loss_percent"].as_f64()?;
    let take_profit = recovery["effective_take_profit_percent"].as_f64()?;
    let matches = |actual: f64, recorded: Option<f64>| {
        recorded.is_some_and(|recorded| {
            recorded.is_finite()
                && (actual - recorded).abs() <= 1e-12 * actual.abs().max(recorded.abs()).max(1.0)
        })
    };
    if !stop_loss.is_finite()
        || !(MIN_STOP_LOSS_PERCENT..=MAX_STOP_LOSS_PERCENT).contains(&stop_loss)
        || !take_profit.is_finite()
        || !(MIN_TAKE_PROFIT_PERCENT..=MAX_TAKE_PROFIT_PERCENT).contains(&take_profit)
        || !matches(
            stop_loss,
            provenance["stop_loss"]["effective_percent"].as_f64(),
        )
        || !matches(
            stop_loss,
            provenance["volatility_stop_adjustment"]["effective_percent"].as_f64(),
        )
        || !matches(
            take_profit,
            provenance["take_profit"]["effective_percent"].as_f64(),
        )
    {
        return None;
    }
    Some((stop_loss, take_profit))
}

fn attach_maker_fill_exit_parameter_provenance(
    position: &mut TraderPosition,
    decision_id: &str,
    provenance: Option<&serde_json::Value>,
) {
    if position.entry_decision_id.as_deref() != Some(decision_id) {
        return;
    }
    let Some(provenance) = provenance else {
        return;
    };
    match position.exit_parameter_provenance.as_ref() {
        None => position.exit_parameter_provenance = Some(provenance.clone()),
        Some(existing) if existing == provenance => {}
        Some(_) => {}
    }
}

fn apply_maker_entry_fill_evidence(
    position: &mut TraderPosition,
    evidence: Option<&(serde_json::Value, serde_json::Value)>,
) {
    if let Some((response, request_body)) = evidence {
        append_entry_fill_evidence(position, response, request_body);
    } else {
        position.entry_fill_costs_complete = false;
    }
}

fn inactive_maker_order_failure_reason(existing: Option<&str>, expired: bool) -> String {
    if let Some(reason) =
        existing.filter(|reason| reason.starts_with("revalidation_cancel_requested:"))
    {
        return reason.to_owned();
    }
    if expired {
        "expired_without_full_fill".to_owned()
    } else {
        "removed_before_expiry".to_owned()
    }
}

async fn reconcile_maker_fills(
    endpoint: &str,
    state: &AutoTraderState,
) -> Result<(), (StatusCode, String)> {
    let has_pending = state.settings.lock().await.orders.iter().any(|order| {
        order.execution_order_id.is_some()
            && is_maker_order_reconcilable(&order.order_type, &order.status)
    });
    if !has_pending {
        return Ok(());
    }
    let fills = crate::service_rpc::position_get_at(endpoint, "/positions/trades")
        .await
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("Unable to fetch maker fills: {error}"),
            )
        })?;
    let records = serde_json::from_value::<Vec<MakerFillRecord>>(fills["trades"].clone()).map_err(
        |error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("Invalid maker trade records: {error}"),
            )
        },
    )?;
    let open = crate::service_rpc::position_get_at(endpoint, "/positions/orders")
        .await
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("Unable to fetch resting orders: {error}"),
            )
        })?;
    let active_ids = open["orders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["id"].as_str().map(str::to_owned))
        .collect::<std::collections::HashSet<_>>();
    let source_expiry_cancellations = {
        let settings = state.settings.lock().await;
        settings
            .orders
            .iter()
            .filter(|order| {
                order.purpose == "signal"
                    && is_maker_execution_order_type(&order.order_type)
                    && matches!(
                        order.status.as_str(),
                        "accepted" | "resting" | "partially_filled"
                    )
                    && order.failure_reason.is_none()
                    && order
                        .execution_order_id
                        .as_ref()
                        .is_some_and(|id| active_ids.contains(id))
            })
            .filter_map(|order| {
                let order_id = order.execution_order_id.clone()?;
                let reason = passive_retest_order_expiry_cancel_reason(order, state.now_ms())?;
                Some((order_id, reason))
            })
            .take(32)
            .collect::<Vec<_>>()
    };
    let mut settings = state.settings.lock().await;
    let mut changed = false;
    let canonical_lifecycle_links = settings.canonical_lifecycle_links.clone();
    let Settings {
        orders,
        positions,
        strategy_positions,
        execution_feedback_outbox,
        execution_learning_order_ids,
        execution_fill_evidence_by_order,
        ..
    } = &mut *settings;
    for order in orders
        .iter_mut()
        .filter(|order| is_maker_order_reconcilable(&order.order_type, &order.status))
    {
        // An inactive order may already have been mirrored into aggregate
        // inventory by sync_auto_positions. Recover its lot attribution without
        // applying that inventory a second time.
        let recovering_inactive = matches!(
            order.status.as_str(),
            "expired_or_cancelled" | "partially_filled_closed"
        );
        let Some(id) = order.execution_order_id.clone() else {
            continue;
        };
        let pending_fills = records
            .iter()
            .filter(|fill| {
                fill.resting_order_id.as_deref() == Some(id.as_str())
                    && fill.symbol == order.symbol
                    && fill.side == order.side
                    && !order
                        .processed_fill_trade_ids
                        .iter()
                        .any(|processed| processed == &fill.id)
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut fill_updated = false;
        for fill in pending_fills {
            if !fill.quantity.is_finite()
                || fill.quantity <= 0.0
                || !fill.execution_price.is_finite()
                || fill.execution_price <= 0.0
            {
                continue;
            }
            let count_entry = order.purpose == "signal" && order.filled_quantity <= 1e-12;
            let lifecycle_identity = order
                .decision_id
                .as_deref()
                .and_then(|decision_id| canonical_lifecycle_links.get(decision_id));
            let strategy_decision = maker_fill_strategy_decision(&order);
            let scout_assignment_marker = order
                .revalidation_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.submission_recovery_context.as_ref())
                .and_then(|context| context.get("signal"))
                .and_then(|signal| signal.get("strategy_decision"))
                .and_then(|decision| decision.get("scout_execution_assignment"))
                .is_some();
            if scout_assignment_marker && strategy_decision.is_none() {
                order.status = "failed".into();
                order.failure_reason = Some(
                    "Scout arm recovery identity is incomplete; fill was not attributed to a canonical strategy lot".into(),
                );
                record_execution_order_quality(
                    execution_feedback_outbox,
                    execution_learning_order_ids,
                    &order,
                );
                changed = true;
                continue;
            }
            let scout_assignment = strategy_decision
                .as_ref()
                .and_then(|decision| decision.get("scout_execution_assignment"))
                .cloned()
                .and_then(|value| serde_json::from_value::<ScoutExecutionAssignment>(value).ok());
            let arm_position_key = strategy_position_key(
                order.strategy.as_deref().unwrap_or("unattributed"),
                scout_assignment.as_ref(),
            );
            let exit_parameter_provenance =
                maker_fill_exit_parameter_provenance(&order, lifecycle_identity);
            let (stop_loss_percent, take_profit_percent) =
                maker_fill_effective_exit_parameters(&order, lifecycle_identity)
                    .map(|(stop, target)| (Some(stop), Some(target)))
                    .unwrap_or((None, None));
            let maker_entry_evidence =
                authoritative_maker_entry_fill_response(&order, &fill, lifecycle_identity);
            let execution_kind = order
                .order_type
                .split(" · ")
                .next()
                .unwrap_or("PostOnlyLimit");
            let realized = if recovering_inactive {
                0.0
            } else {
                apply_auto_fill(
                    positions,
                    &order.symbol,
                    &order.side,
                    fill.quantity,
                    fill.execution_price,
                    fill.fee.abs(),
                    execution_kind,
                    order.learning_context.as_deref().unwrap_or(&order.symbol),
                    count_entry,
                    order.horizon_take_profit_percent,
                )
                .0
            };
            let attribution_changed = positions
                .get(&order.symbol)
                .is_some_and(|position| position.strategy != order.strategy);
            tag_position_strategy(positions, &order.symbol, order.strategy.as_deref());
            let (strategy_realized, _) = apply_strategy_position_fill(
                strategy_positions,
                positions,
                &order.symbol,
                order.strategy.as_deref().unwrap_or("unattributed"),
                &order.side,
                fill.quantity,
                fill.execution_price,
                fill.fee.abs(),
                execution_kind,
                order.learning_context.as_deref().unwrap_or(&order.symbol),
                count_entry,
                order.horizon_take_profit_percent,
                order.decision_id.as_deref(),
                strategy_decision.as_ref(),
                stop_loss_percent,
                take_profit_percent,
            );
            if let Some(decision_id) = order.decision_id.as_deref() {
                if let Some(position) = strategy_positions
                    .get_mut(&order.symbol)
                    .and_then(|lots| lots.get_mut(&arm_position_key))
                {
                    attach_maker_fill_exit_parameter_provenance(
                        position,
                        decision_id,
                        exit_parameter_provenance.as_ref(),
                    );
                }
            }
            if order.exploratory && order.purpose == "signal" {
                if let Some(position) = strategy_positions
                    .get_mut(&order.symbol)
                    .and_then(|lots| lots.get_mut(&arm_position_key))
                {
                    position.exploratory = true;
                }
                if let Some(position) = positions.get_mut(&order.symbol) {
                    position.exploratory = true;
                }
            }
            if attribution_changed {
                if let Some(position) = positions.get_mut(&order.symbol) {
                    position.entry_decision_id = order.decision_id.clone();
                    position.strategy_decision = None;
                    position.entry_context = order.learning_context.clone().unwrap_or_default();
                    position.entry_order_type = execution_kind.to_owned();
                    position.entry_order_types = vec![execution_kind.to_owned()];
                }
            }
            if matches!(order.purpose.as_str(), "signal" | "scout") {
                let decision_id = order.decision_id.as_deref();
                if let (Some(decision_id), Some(identity)) = (decision_id, lifecycle_identity) {
                    if let Some(position) = positions.get_mut(&order.symbol) {
                        attach_maker_fill_lifecycle_identity(position, decision_id, identity);
                    }
                    if let Some(position) = strategy_positions
                        .get_mut(&order.symbol)
                        .and_then(|lots| lots.get_mut(&arm_position_key))
                    {
                        attach_maker_fill_lifecycle_identity(position, decision_id, identity);
                    }
                }
                let candidate_configuration_snapshot = order
                    .revalidation_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.submission_request.as_ref())
                    .and_then(|request| request.body.get("lifecycle"))
                    .and_then(|lifecycle| lifecycle.get("candidate_configuration_snapshot"))
                    .cloned();
                if let Some(snapshot) = candidate_configuration_snapshot {
                    if let Some(position) = positions
                        .get_mut(&order.symbol)
                        .filter(|position| position.candidate_configuration_snapshot.is_none())
                    {
                        position.candidate_configuration_snapshot = Some(snapshot.clone());
                    }
                    if let Some(position) = strategy_positions
                        .get_mut(&order.symbol)
                        .and_then(|lots| lots.get_mut(&arm_position_key))
                        .filter(|position| position.candidate_configuration_snapshot.is_none())
                    {
                        position.candidate_configuration_snapshot = Some(snapshot);
                    }
                }
                if let Some((response, request_body)) = maker_entry_evidence {
                    let evidence = Some((response, request_body));
                    if let Some(position) = positions.get_mut(&order.symbol) {
                        apply_maker_entry_fill_evidence(position, evidence.as_ref());
                    }
                    if let Some(position) = strategy_positions
                        .get_mut(&order.symbol)
                        .and_then(|lots| lots.get_mut(&arm_position_key))
                    {
                        apply_maker_entry_fill_evidence(position, evidence.as_ref());
                    }
                } else {
                    if let Some(position) = positions.get_mut(&order.symbol) {
                        apply_maker_entry_fill_evidence(position, None);
                    }
                    if let Some(position) = strategy_positions
                        .get_mut(&order.symbol)
                        .and_then(|lots| lots.get_mut(&arm_position_key))
                    {
                        apply_maker_entry_fill_evidence(position, None);
                    }
                }
            }
            order.filled_quantity += fill.quantity;
            order.fill_rate = (order.filled_quantity / order.quantity).clamp(0.0, 1.0);
            order.fees_paid += fill.fee.abs();
            let total_notional = order.average_price.unwrap_or(0.0)
                * (order.filled_quantity - fill.quantity)
                + fill.execution_price * fill.quantity;
            order.average_price = Some(total_notional / order.filled_quantity);
            order.realized_pnl += realized;
            record_strategy_order_realized_pnl(order, strategy_realized);
            order.processed_fill_trade_ids.push(fill.id.clone());
            if order.purpose == "signal" {
                let mut fill_audit = serde_json::json!({
                    "decision_id": order.decision_id,
                    "stage": "entry_fill",
                    "timestamp": fill.timestamp.unwrap_or_else(current_time_ms),
                    "source_timestamp_ms": fill.timestamp,
                    "symbol": order.symbol,
                    "strategy": order.strategy,
                    "status": "filled",
                    "exchange_order_id": order.execution_order_id,
                    "order_quantity": order.quantity,
                    "filled_quantity": fill.quantity,
                    "price": fill.execution_price,
                    "fees": fill.fee,
                    "fee_known": fill.fee_known,
                    "fee_currency": fill.fee_currency,
                    "paper_exchange_execution_id": fill.paper_exchange_execution_id,
                });
                if let Some(fill_id) = fill.fill_id.as_deref() {
                    fill_audit["fill_id"] = serde_json::json!(fill_id);
                    fill_audit["event_id"] = serde_json::json!(format!("entry-fill:v1:{fill_id}"));
                }
                if let Some(snapshot) = order.revalidation_snapshot.as_ref() {
                    fill_audit["opportunity_id"] = serde_json::json!(snapshot.opportunity_id);
                    fill_audit["opportunity_identity_version"] = serde_json::json!(snapshot.event_identity_version);
                }
                queue_auto_trader_audit(state, fill_audit);
            }
            if matches!(order.purpose.as_str(), "signal" | "scout") {
                if let Ok(raw_fill) = serde_json::to_value(&fill) {
                    record_order_fill_fee_evidence(
                        execution_fill_evidence_by_order,
                        &order,
                        std::slice::from_ref(&raw_fill),
                    );
                }
            }
            changed = true;
            fill_updated = true;
        }
        let prior_status = order.status.clone();
        if order.filled_quantity + 1e-12 >= order.quantity {
            order.status = "filled".into();
            order.failure_reason = None;
        } else if active_ids.contains(&id) {
            order.status = if order.filled_quantity > 0.0 {
                "partially_filled"
            } else {
                "resting"
            }
            .into();
        } else if !active_ids.contains(&id) {
            order.status = if order.filled_quantity > 0.0 {
                "partially_filled_closed"
            } else {
                "expired_or_cancelled"
            }
            .into();
            let expired = order.expires_at.is_some_and(|expires| {
                expires
                    <= SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64
            });
            order.failure_reason = Some(inactive_maker_order_failure_reason(
                order.failure_reason.as_deref(),
                expired,
            ));
        }
        if fill_updated && order.decision_id.is_some() {
            queue_auto_trader_audit(
                state,
                serde_json::json!({
                    "decision_id": order.decision_id,
                    "trade_id": order.decision_id,
                    "stage": if order.purpose == "signal" { "entry_status" } else { "exit_fill" },
                    "timestamp": current_time_ms(),
                    "symbol": order.symbol,
                    "strategy": order.strategy,
                    "purpose": order.purpose,
                    "exploratory": order.exploratory,
                    "side": order.side,
                    "status": order.status,
                    "order_type": order.order_type,
                    "order_quantity": order.quantity,
                    "filled_quantity": order.filled_quantity,
                    "average_price": order.average_price,
                    "fees": order.fees_paid,
                    "realized_pnl": order.realized_pnl,
                    "fill_rate": order.fill_rate,
                    "learning_context": order.learning_context,
                }),
            );
        }
        changed |= order.status != prior_status;
        if order.status != prior_status && order.purpose == "signal" {
            if let Some(decision_id) = order.decision_id.as_ref() {
                queue_auto_trader_audit(
                    state,
                    serde_json::json!({
                        "decision_id": decision_id,
                        "trade_id": decision_id,
                        "stage": "entry_status",
                        "timestamp": current_time_ms(),
                        "symbol": order.symbol,
                        "strategy": order.strategy,
                        "purpose": order.purpose,
                        "status": order.status,
                        "reason": order.failure_reason,
                        "execution_order_id": order.execution_order_id,
                        "order_type": order.order_type,
                        "order_quantity": order.quantity,
                        "filled_quantity": order.filled_quantity,
                        "average_price": order.average_price,
                        "fees": order.fees_paid,
                        "fill_rate": order.fill_rate,
                    }),
                );
            }
        }
        record_execution_order_quality(
            execution_feedback_outbox,
            execution_learning_order_ids,
            order,
        );
        attach_order_fill_fee_evidence(
            execution_feedback_outbox,
            execution_fill_evidence_by_order,
            order,
        );
    }
    if changed {
        request_settings_persist(state)?;
    }
    drop(settings);

    // The normal PM order TTL is source-capped at submission. This is a
    // defensive reconciliation for legacy/corrupted passive rows whose PM TTL
    // is absent or later than the immutable source expiry, and for expiry
    // races where PM still reports the order active. Do not mutate fill or
    // position state from the cancellation response; the next reconciliation
    // re-reads authoritative fills first, so a fill/cancel race cannot become
    // an inferred no-fill.
    for (execution_order_id, reason) in source_expiry_cancellations {
        let path = format!("/positions/orders/{execution_order_id}");
        let response = state
            .position_management_request("DELETE", &path, None)
            .await
            .map_err(|error| {
                (
                    StatusCode::BAD_GATEWAY,
                    format!("Unable to cancel source-expired passive order {execution_order_id}: {error}"),
                )
            })?;
        if !((200..300).contains(&response.status) || response.status == 404) {
            return Err((
                StatusCode::BAD_GATEWAY,
                format!(
                    "Position Management rejected source-expiry cancellation for {execution_order_id}: {}",
                    response.status
                ),
            ));
        }
        let mut settings = state.settings.lock().await;
        if let Some(order) = settings.orders.iter_mut().find(|order| {
            order.execution_order_id.as_deref() == Some(execution_order_id.as_str())
                && matches!(
                    order.status.as_str(),
                    "accepted" | "resting" | "partially_filled"
                )
                && order.failure_reason.is_none()
        }) {
            order.failure_reason = Some(format!("passive_source_expiry_cancel_requested:{reason}"));
            request_settings_persist(state)?;
            drop(settings);
            persist_settings_snapshot_durable(state).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod maker_reconciliation_tests {
    use super::*;

    #[test]
    fn inactive_order_preserves_exact_revalidation_cancellation_intent() {
        let reason = "revalidation_cancel_requested: REV-SFP source cluster invalidated";

        assert_eq!(
            inactive_maker_order_failure_reason(Some(reason), false),
            reason
        );
        assert_eq!(
            inactive_maker_order_failure_reason(Some(reason), true),
            reason,
            "the durable cancellation reason remains authoritative after restart even past expiry"
        );
        assert_eq!(
            inactive_maker_order_failure_reason(None, false),
            "removed_before_expiry"
        );
        assert_eq!(
            inactive_maker_order_failure_reason(None, true),
            "expired_without_full_fill"
        );
        assert_eq!(
            inactive_maker_order_failure_reason(Some("other prior reason"), false),
            "removed_before_expiry",
            "unrelated inactive-order reason mapping is unchanged"
        );
    }

    fn test_lifecycle_identity() -> CanonicalLifecycleIdentity {
        CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-1".into(),
            episode_id: "episode-1".into(),
            trade_id: "canonical-trade-1".into(),
            profile_id: Some("profile-1".into()),
            profile_hash: Some("sha256:v1:profile-1".into()),
            profile_version: Some(2),
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            structure_attribution: None,
            structure_policy_reference: None,
            source: "auto_trader_entry_reservation".into(),
        }
    }

    fn test_maker_fill(quantity: f64, fee_currency: &str) -> MakerFillRecord {
        let identity = test_lifecycle_identity();
        let fee_schedule = serde_json::json!({
            "event_type":"fee_schedule",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"fee-epoch-1",
            "source_cursor":10,
            "source_record_id":"fee-schedule-record-1",
            "source_timestamp_utc_ms":500,
            "symbol":"BTC-USDT",
            "fee_schedule_id":"fee-schedule-1",
            "fee_schedule_version":"v1",
            "effective_from_utc_ms":1,
            "effective_to_utc_ms":null,
            "maker_rate":0.0008,
            "taker_rate":0.001
        });
        let settled_execution = serde_json::json!({
            "validation_status":"verified",
            "lookup":{
                "match_ledger_epoch":"paper-epoch-1",
                "entry":{
                    "execution_id":"paper-match-1",
                    "execution_status":"matched",
                    "fee_schedule_status":"matched",
                    "match_fill_cursor":1,
                    "match_symbol":"BTC-USDT",
                    "match_side":"buy",
                    "match_quantity":quantity,
                    "match_price":100.0,
                    "settlement":{
                        "local_cursor":41,
                        "source_system":"paper_exchange_simulator",
                        "source_epoch":"financial-epoch-1",
                        "provider_cursor":1,
                        "source_record_id":"paper-match-1",
                        "source_timestamp_utc_ms":900,
                        "event":{
                            "schema_version":"paper_exchange_financial_evidence:v1",
                            "source_system":"paper_exchange_simulator",
                            "source_epoch":"financial-epoch-1",
                            "source_cursor":1,
                            "source_record_id":"paper-match-1",
                            "source_timestamp_utc_ms":900,
                            "event_type":"settled_execution",
                            "execution_id":"paper-match-1",
                            "order_id":identity.opportunity_id,
                            "symbol":"BTC-USDT",
                            "side":"buy",
                            "quantity":quantity,
                            "price":100.0,
                            "fee":-0.08,
                            "fee_currency":fee_currency,
                            "fee_schedule_id":"fee-schedule-1",
                            "fee_schedule_version":"v1"
                        }
                    },
                    "fee_schedule":{
                        "local_cursor":40,
                        "source_system":"paper_exchange_simulator_configuration",
                        "source_epoch":"fee-epoch-1",
                        "provider_cursor":10,
                        "source_record_id":"fee-schedule-record-1",
                        "source_timestamp_utc_ms":500,
                        "event":fee_schedule
                    }
                }
            }
        });
        MakerFillRecord {
            id: "maker-fill-row-1".into(),
            fill_id: Some("pm-fill:v1:epoch-1:1".into()),
            symbol: "BTC-USDT".into(),
            side: "buy".into(),
            quantity,
            execution_price: 100.0,
            fee: -0.08,
            fee_known: Some(true),
            fee_currency: Some(fee_currency.into()),
            client_order_id: Some(identity.opportunity_id.clone()),
            parent_order_id: Some(identity.opportunity_id.clone()),
            source: Some("auto".into()),
            timestamp: Some(1_000),
            resting_order_id: Some("resting-1".into()),
            lifecycle: Some(serde_json::to_value(identity).unwrap()),
            paper_exchange_source_complete: Some(true),
            paper_exchange_schema_version: Some("paper_exchange_match:v1".into()),
            paper_exchange_source_epoch: Some("paper-epoch-1".into()),
            paper_exchange_source_cursor: Some(1),
            paper_exchange_request_fingerprint: Some("fingerprint-1".into()),
            paper_exchange_execution_id: Some("paper-match-1".into()),
            paper_exchange_source_quantity: Some(quantity),
            paper_exchange_source_price: Some(100.0),
            paper_exchange_fee_amount: Some(-0.08),
            paper_exchange_fee_currency: Some(fee_currency.into()),
            paper_exchange_fee_schedule_id: Some("fee-schedule-1".into()),
            paper_exchange_fee_schedule_version: Some("v1".into()),
            paper_exchange_fee_order_class: Some("maker".into()),
            paper_exchange_fee_schedule_evidence: Some(fee_schedule),
            paper_exchange_settled_execution_evidence: Some(settled_execution),
        }
    }

    fn test_maker_order() -> TraderOrder {
        let mut order = strategy_cleanup_integration_tests::order("live-vwap-dislocation", 42);
        order.side = "buy".into();
        order.order_type = "PostOnlyLimit · P0".into();
        order.purpose = "signal".into();
        order.status = "expired_or_cancelled".into();
        order.quantity = 1.0;
        order.filled_quantity = 0.0;
        order.execution_order_id = Some("resting-1".into());
        order.decision_id = Some("decision-1".into());
        order
    }

    fn maker_order_with_passive_source_expiry() -> TraderOrder {
        let mut order = test_maker_order();
        order.status = "resting".into();
        order.expires_at = Some(3_000);
        order.submitted_limit_price = Some(100.0);
        let source_hash = format!("sha256:{}", "a".repeat(64));
        order.revalidation_snapshot = Some(RestingOrderRevalidationSnapshot {
            symbol: "BTC-USDT".into(),
            strategy: "live-vwap-dislocation".into(),
            direction: "bullish".into(),
            signal_timestamp_ms: 1_000,
            opportunity_id: Some("opportunity-passive".into()),
            profile_id: Some("profile-1".into()),
            profile_version: Some(1),
            execution_profile_id: Some("PostOnlyLimit:P0".into()),
            execution_profile_version: Some(1),
            parameter_hash: Some("profile-1".into()),
            event_identity_version: None,
            event_id: None,
            episode_id: None,
            submission_request: Some(PersistedEntryRequest {
                schema_version: 1,
                method: "POST".into(),
                path: "/positions/orders".into(),
                body: serde_json::json!({
                    "order_type":"post-only-limit",
                    "limit_price":100.0,
                    "expires_at":2_000,
                    "lifecycle":{"opportunity_id":"opportunity-passive"},
                    "action_arm_lineage":{
                        "family":"execution_alternative",
                        "comparison_id":"comparison-1",
                        "arm_id":"candidate-1",
                        "arm_role":"candidate",
                        "action_sha256":source_hash,
                        "assignment_id":"request-1",
                        "source_insight_event_id":"insights:event-1",
                        "opportunity_cluster_id":"cluster-1",
                        "symbol":"BTC-USDT"
                    },
                    "scout_passive_entry_revalidation":{
                        "schema_version":1,
                        "entry_timing":"first_reclaim_retest",
                        "action_sha256":source_hash,
                        "request_id":"request-1",
                        "source_insight_event_id":"insights:event-1",
                        "opportunity_cluster_id":"cluster-1",
                        "comparison_id":"comparison-1",
                        "arm_id":"candidate-1",
                        "source_level":100.0,
                        "sweep_extreme":99.0,
                        "atr_at_sweep":1.0,
                        "limit_price":100.0,
                        "expires_at_ms":2_000,
                        "market_touch_is_not_a_fill":true,
                        "realized_outcomes_require_authoritative_pm_fill":true,
                        "decision_mark":{
                            "symbol":"BTC-USDT",
                            "quote_timestamp_ms":1_100,
                            "bid":100.5,
                            "ask":100.6,
                            "source_system":"paper_exchange.market_data_cache",
                            "source_epoch":"market-epoch-1",
                            "source_cursor":7,
                            "source_record_id":"paper-book:v1:market-epoch-1:BTC-USDT:7"
                        }
                    }
                }),
            }),
            submission_recovery_context: Some(serde_json::json!({"signal":{}})),
        });
        order
    }

    #[test]
    fn source_expiry_cancel_requires_exact_persisted_passive_assignment_and_pm_ttl() {
        let mut order = maker_order_with_passive_source_expiry();
        assert_eq!(passive_retest_source_expiry_ms(&order), Some(2_000));
        assert!(passive_retest_order_expiry_cancel_reason(&order, 1_999)
            .is_some_and(|reason| reason.contains("not_enforced_by_pm_order")));

        order.expires_at = Some(2_000);
        assert_eq!(
            passive_retest_order_expiry_cancel_reason(&order, 1_999),
            None
        );
        assert_eq!(
            passive_retest_order_expiry_cancel_reason(&order, 2_000).as_deref(),
            Some("passive_source_expired")
        );

        order
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .submission_request
            .as_mut()
            .unwrap()
            .body["scout_passive_entry_revalidation"]["decision_mark"] = serde_json::Value::Null;
        assert_eq!(passive_retest_source_expiry_ms(&order), None);
        assert_eq!(
            passive_retest_order_expiry_cancel_reason(&order, 2_500),
            None
        );
    }

    #[test]
    fn asynchronous_maker_entry_requires_exact_paper_lifecycle_and_quote_fee_evidence() {
        let order = test_maker_order();
        let identity = test_lifecycle_identity();
        let fill = test_maker_fill(1.0, "USDT");
        let (response, request) =
            authoritative_maker_entry_fill_response(&order, &fill, Some(&identity))
                .expect("exact maker fill should produce fee evidence");
        assert_eq!(response["fee_complete"], true);
        assert_eq!(response["filled_quantity"], 1.0);
        assert_eq!(response["estimated_fee"], 0.08);
        assert_eq!(
            response["fill_evidence"][0]["fill_id"],
            "pm-fill:v1:epoch-1:1"
        );
        assert_eq!(request["client_order_id"], "opportunity-1");

        let partial_order = TraderOrder {
            quantity: 2.0,
            ..order.clone()
        };
        let partial_fill = test_maker_fill(1.0, "USDT");
        let (response, request) =
            authoritative_maker_entry_fill_response(&partial_order, &partial_fill, Some(&identity))
                .expect(
                    "partial fill remains valid while it stays within remaining order quantity",
                );
        assert_eq!(response["fee_complete"], true);
        assert_eq!(request["side"], "buy");

        let overfill = test_maker_fill(1.01, "USDT");
        assert!(
            authoritative_maker_entry_fill_response(&order, &overfill, Some(&identity)).is_none()
        );
        let wrong_currency = test_maker_fill(1.0, "BTC");
        assert!(
            authoritative_maker_entry_fill_response(&order, &wrong_currency, Some(&identity))
                .is_none()
        );
        let mut position = TraderPosition::default();
        let mismatch_response =
            authoritative_maker_entry_fill_response(&order, &wrong_currency, Some(&identity));
        apply_maker_entry_fill_evidence(&mut position, mismatch_response.as_ref());
        assert!(!position.entry_fill_costs_complete);
    }

    #[test]
    fn maker_fill_strategy_decision_requires_exact_saved_worker_identity() {
        let mut order = test_maker_order();
        order.revalidation_snapshot = Some(
            serde_json::from_value(serde_json::json!({
                "symbol": "BTC-USDT",
                "strategy": "live-vwap-dislocation",
                "direction": "bullish",
                "signal_timestamp_ms": 1_000,
                "profile_id": "profile-1",
                "profile_version": 2,
                "parameter_hash": "profile-1",
                "event_identity_version": 1,
                "event_id": "worker-event-1",
                "episode_id": "episode-1",
                "submission_recovery_context": {
                    "signal": {
                        "strategy_decision": {
                            "live_worker_event_identity_version": 1,
                            "live_worker_event_id": "worker-event-1",
                            "live_worker_episode_id": "episode-1"
                        }
                    }
                }
            }))
            .unwrap(),
        );

        assert_eq!(
            maker_fill_strategy_decision(&order)
                .as_ref()
                .and_then(|decision| decision["live_worker_event_id"].as_str()),
            Some("worker-event-1")
        );

        order.revalidation_snapshot.as_mut().unwrap().event_id = Some("different-event".into());
        assert!(maker_fill_strategy_decision(&order).is_none());
    }

    fn maker_order_with_exit_provenance() -> TraderOrder {
        let mut order = test_maker_order();
        order.revalidation_snapshot = Some(
            serde_json::from_value(serde_json::json!({
                "symbol": "BTC-USDT",
                "strategy": "live-vwap-dislocation",
                "direction": "bullish",
                "signal_timestamp_ms": 1_000,
                "profile_id": "profile-1",
                "profile_version": 2,
                "parameter_hash": "profile-1",
                "event_identity_version": 1,
                "event_id": "worker-event-1",
                "episode_id": "episode-1",
                "submission_recovery_context": {
                    "schema_version": 1,
                    "effective_stop_loss_percent": 0.5,
                    "effective_take_profit_percent": 0.8,
                    "signal": {
                        "strategy_decision": {
                            "live_worker_event_identity_version": 1,
                            "live_worker_event_id": "worker-event-1",
                            "live_worker_episode_id": "episode-1",
                            "learning_profile_id": "profile-1",
                            "learning_profile_version": 2
                        }
                    },
                    "exit_parameter_provenance": {
                        "schema_version": 1,
                        "profile_id": "profile-1",
                        "profile_version": 2,
                        "selected_parameter_profile_id": "profile-1",
                        "selected_parameter_profile_version": 2,
                        "stop_loss": {"effective_percent": 0.5},
                        "volatility_stop_adjustment": {"effective_percent": 0.5},
                        "take_profit": {"effective_percent": 0.8},
                        "trailing_protection": {"source": "validated_exit_policy"}
                    }
                }
            }))
            .unwrap(),
        );
        order
    }

    #[test]
    fn maker_fill_propagates_only_exact_saved_exit_provenance() {
        let order = maker_order_with_exit_provenance();
        let identity = test_lifecycle_identity();
        let provenance = maker_fill_exit_parameter_provenance(&order, Some(&identity))
            .expect("matching persisted worker/profile identity permits exact provenance");
        let mut position = TraderPosition {
            entry_decision_id: Some("decision-1".into()),
            ..TraderPosition::default()
        };
        attach_maker_fill_exit_parameter_provenance(&mut position, "decision-1", Some(&provenance));
        assert_eq!(position.exit_parameter_provenance, Some(provenance.clone()));
        assert_eq!(
            maker_fill_effective_exit_parameters(&order, Some(&identity)),
            Some((0.5, 0.8))
        );

        let mut missing = order.clone();
        missing
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .submission_recovery_context
            .as_mut()
            .unwrap()["exit_parameter_provenance"] = serde_json::Value::Null;
        assert!(maker_fill_exit_parameter_provenance(&missing, Some(&identity)).is_none());

        let mut mismatched_profile = order.clone();
        mismatched_profile
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .submission_recovery_context
            .as_mut()
            .unwrap()["exit_parameter_provenance"]["profile_id"] =
            serde_json::json!("other-profile");
        assert!(
            maker_fill_exit_parameter_provenance(&mismatched_profile, Some(&identity)).is_none()
        );

        let mut mismatched_version = order.clone();
        mismatched_version
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .submission_recovery_context
            .as_mut()
            .unwrap()["exit_parameter_provenance"]["profile_version"] = serde_json::json!(3);
        assert!(
            maker_fill_exit_parameter_provenance(&mismatched_version, Some(&identity)).is_none()
        );

        let mut mismatched_event = order.clone();
        mismatched_event
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .event_id = Some("different-event".into());
        assert!(maker_fill_exit_parameter_provenance(&mismatched_event, Some(&identity)).is_none());

        let mut mismatched_lifecycle = test_lifecycle_identity();
        mismatched_lifecycle.profile_version = Some(3);
        assert!(
            maker_fill_exit_parameter_provenance(&order, Some(&mismatched_lifecycle)).is_none()
        );

        let mut mismatched_stop = order.clone();
        mismatched_stop
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .submission_recovery_context
            .as_mut()
            .unwrap()["effective_stop_loss_percent"] = serde_json::json!(0.6);
        assert!(maker_fill_effective_exit_parameters(&mismatched_stop, Some(&identity)).is_none());

        let mut missing_take_profit = order.clone();
        missing_take_profit
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .submission_recovery_context
            .as_mut()
            .unwrap()["effective_take_profit_percent"] = serde_json::Value::Null;
        assert!(
            maker_fill_effective_exit_parameters(&missing_take_profit, Some(&identity)).is_none()
        );

        let mut out_of_bounds_stop = order;
        out_of_bounds_stop
            .revalidation_snapshot
            .as_mut()
            .unwrap()
            .submission_recovery_context
            .as_mut()
            .unwrap()["effective_stop_loss_percent"] = serde_json::json!(2.0);
        assert!(
            maker_fill_effective_exit_parameters(&out_of_bounds_stop, Some(&identity)).is_none()
        );
    }

    #[test]
    fn maker_fills_are_recovered_after_order_disappears() {
        for kind in ["PostOnlyLimit ? P0", "Gtd ? P1"] {
            for status in ["resting", "expired_or_cancelled", "partially_filled_closed"] {
                assert!(is_maker_order_reconcilable(kind, status));
            }
            assert!(!is_maker_order_reconcilable(kind, "filled"));
            assert!(!is_maker_order_reconcilable(kind, "failed"));
        }
        assert!(!is_maker_order_reconcilable("Vwap", "resting"));
    }

    #[tokio::test]
    async fn recovers_true_strategy_without_double_counting_mirrored_inventory() {
        use rsocket_rust::prelude::*;
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::pin::Pin;

        #[derive(Clone)]
        struct Fixture;
        #[rsocket_rust::async_trait]
        impl RSocket for Fixture {
            async fn metadata_push(&self, _: Payload) -> anyhow::Result<()> {
                anyhow::bail!("unsupported")
            }
            async fn fire_and_forget(&self, _: Payload) -> anyhow::Result<()> {
                anyhow::bail!("unsupported")
            }
            async fn request_response(&self, req: Payload) -> anyhow::Result<Option<Payload>> {
                let request: crate::service_rpc::RpcRequest =
                    serde_json::from_slice(req.data().unwrap().as_ref())?;
                let body = match request.path.as_str() {
                    "/positions/trades" => serde_json::json!({
                        "trades": [serde_json::to_value(test_maker_fill(1.0, "USDT"))?]
                    }),
                    "/positions/orders" => serde_json::json!({"orders": []}),
                    path => anyhow::bail!("unexpected route: {path}"),
                };
                let response = serde_json::json!({"status": 200, "body": body});
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response)?)
                        .build(),
                ))
            }
            fn request_stream(
                &self,
                _: Payload,
            ) -> Pin<Box<dyn futures_util::Stream<Item = anyhow::Result<Payload>> + Send + 'static>>
            {
                Box::pin(futures_util::stream::empty())
            }
            fn request_channel(
                &self,
                _: Flux<anyhow::Result<Payload>>,
            ) -> Flux<anyhow::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let endpoint = format!("ws://{address}");
        let server = tokio::spawn(async move {
            RSocketFactory::receive()
                .transport(WebsocketServerTransport::from(address.to_string()))
                .acceptor(Box::new(|_, _| Ok(Box::new(Fixture))))
                .serve()
                .await
                .unwrap();
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let strategy = "risk-adjusted-trend-portfolio";
        let mut settings = Settings::default();
        let mut order = test_maker_order();
        order.strategy = Some(strategy.to_owned());
        order.decision_id = Some("current-entry".into());
        order.learning_context = Some("BTC-USDT:live-momentum:P0".into());
        order.revalidation_snapshot = Some(
            serde_json::from_value(serde_json::json!({
                "opportunity_id":"opportunity-1",
                "symbol": "BTC-USDT",
                "strategy": strategy,
                "direction": "bullish",
                "signal_timestamp_ms": 1_000,
                "profile_id": "profile-1",
                "profile_version": 2,
                "parameter_hash": "profile-1",
                "event_identity_version": 1,
                "event_id": "worker-event-1",
                "episode_id": "episode-1",
                "submission_recovery_context": {
                    "signal": {
                        "strategy_decision": {
                            "live_worker_event_identity_version": 1,
                            "live_worker_event_id": "worker-event-1",
                            "live_worker_episode_id": "episode-1"
                        }
                    }
                }
            }))
            .unwrap(),
        );
        settings.orders.push(order);
        settings.canonical_lifecycle_links.insert(
            "current-entry".into(),
            CanonicalLifecycleIdentity {
                opportunity_id: "opportunity-1".into(),
                ..test_lifecycle_identity()
            },
        );
        settings.positions.insert(
            "BTC-USDT".into(),
            TraderPosition {
                quantity: 1.0,
                average_entry_price: 100.0,
                strategy: Some("live-vwap-dislocation".into()),
                entry_decision_id: Some("stale-vwap-entry".into()),
                ..TraderPosition::default()
            },
        );
        let state = strategy_cleanup_integration_tests::test_state(settings);
        reconcile_maker_fills(&endpoint, &state).await.unwrap();
        // A second pass must not replay the same fill or duplicate its lot.
        reconcile_maker_fills(&endpoint, &state).await.unwrap();
        let settings = state.settings.lock().await;
        let aggregate = &settings.positions["BTC-USDT"];
        assert_eq!(aggregate.quantity, 1.0);
        assert_eq!(aggregate.strategy.as_deref(), Some(strategy));
        assert_eq!(
            aggregate.entry_decision_id.as_deref(),
            Some("current-entry")
        );
        assert_eq!(
            settings.strategy_positions["BTC-USDT"][strategy].quantity,
            1.0
        );
        assert_eq!(settings.orders[0].status, "filled");
        assert_eq!(
            settings.orders[0].processed_fill_trade_ids,
            vec!["maker-fill-row-1"]
        );
        let execution_outcome = settings
            .execution_feedback_outbox
            .iter()
            .find(|event| event.event_id == execution_outcome_event_id(&settings.orders[0]))
            .expect("maker fill must retain its exact execution outcome");
        assert_eq!(execution_outcome.per_fill_fee_evidence.len(), 1);
        assert_eq!(
            execution_outcome.per_fill_fee_evidence[0]["settled_pex_fill_id"],
            "paper-match-1"
        );
        assert_eq!(execution_outcome.fee_data_complete, Some(true));
        // Entry fee evidence is exact in the quote currency. This marks the
        // entry-side execution cost complete; it does not claim round-trip
        // closed-trade P&L or infer a close fee.
        assert_eq!(execution_outcome.cost_data_complete, Some(true));
        let entry = &settings.strategy_positions["BTC-USDT"][strategy];
        assert_eq!(entry.entry_fill_ids, vec!["pm-fill:v1:epoch-1:1"]);
        assert_eq!(entry.entry_fee_currencies, vec!["USDT"]);
        assert!(entry.entry_fill_costs_complete);
        let fill_link = &entry.entry_fill_links[0];
        assert_eq!(
            fill_link.position_manager_row_id.as_deref(),
            Some("maker-fill-row-1")
        );
        assert_eq!(
            fill_link.paper_exchange_source_epoch.as_deref(),
            Some("paper-epoch-1")
        );
        assert_eq!(fill_link.paper_exchange_source_cursor, Some(1));
        assert_eq!(
            fill_link.paper_exchange_execution_id.as_deref(),
            Some("paper-match-1")
        );
        assert_eq!(
            fill_link.paper_exchange_request_fingerprint.as_deref(),
            Some("fingerprint-1")
        );
        assert_eq!(
            fill_link.paper_exchange_fee_schedule_id.as_deref(),
            Some("fee-schedule-1")
        );
        assert_eq!(
            fill_link.paper_exchange_fee_schedule_version.as_deref(),
            Some("v1")
        );
        assert_eq!(entry.trade_id.as_deref(), Some("canonical-trade-1"));
        assert_eq!(
            entry
                .strategy_decision
                .as_ref()
                .and_then(|decision| decision["live_worker_event_id"].as_str()),
            Some("worker-event-1")
        );
        assert_eq!(
            entry
                .lifecycle_identity
                .as_ref()
                .map(|identity| identity.trade_id.as_str()),
            Some("canonical-trade-1")
        );
        server.abort();
    }
}
