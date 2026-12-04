use sha2::{Digest, Sha256};

const PROTECTIVE_TRIGGER_MARK_MAX_AGE_MS: u64 = 5_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProtectiveTriggerSourceMark {
    source_epoch: String,
    source_cursor: u64,
    source_record_id: String,
    timestamp_ms: u64,
}

fn protective_trigger_source_mark(
    position: &TraderPosition,
    symbol: &str,
    now_ms: u64,
) -> Option<ProtectiveTriggerSourceMark> {
    let source_system = position
        .price_path_last_event_quote_source_system
        .as_deref()?;
    let source_epoch = position
        .price_path_last_event_quote_source_epoch
        .as_deref()?;
    let source_cursor = position.price_path_last_event_quote_source_cursor?;
    let source_record_id = position
        .price_path_last_event_quote_source_record_id
        .as_deref()?;
    let timestamp_ms = position.price_path_last_event_timestamp_ms?;
    if source_system != "paper_exchange.market_data_cache"
        || source_epoch.is_empty()
        || source_epoch.len() > 256
        || source_cursor == 0
        || source_cursor > i64::MAX as u64
        || source_record_id != format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}")
        || timestamp_ms == 0
        || timestamp_ms > now_ms
        || now_ms.saturating_sub(timestamp_ms) > PROTECTIVE_TRIGGER_MARK_MAX_AGE_MS
    {
        return None;
    }
    Some(ProtectiveTriggerSourceMark {
        source_epoch: source_epoch.to_owned(),
        source_cursor,
        source_record_id: source_record_id.to_owned(),
        timestamp_ms,
    })
}

fn protective_trigger_adjustment_request_id(
    barrier_id: &str,
    current_trigger: f64,
    next_trigger: f64,
    source_mark: &ProtectiveTriggerSourceMark,
) -> String {
    let digest = Sha256::digest(source_mark.source_epoch.as_bytes());
    let epoch_hash = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!(
        "autotrader-protection-v2:{barrier_id}:{:016x}:{:016x}:{epoch_hash}:{:016x}",
        current_trigger.to_bits(),
        next_trigger.to_bits(),
        source_mark.source_cursor,
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ProfileProtectionTarget {
    pub(super) net_return_percent: f64,
    pub(super) reason: &'static str,
}

#[derive(Clone, Debug)]
pub(super) struct ProfileTriggerOverride {
    pub(super) trigger_price: f64,
    pub(super) target_net_return_percent: f64,
    pub(super) reason: &'static str,
    pub(super) policy_source: String,
    pub(super) profile_id: String,
    pub(super) profile_version: u64,
}

fn absolute_stop_anchor_within_initial_risk(position: &TraderPosition, trigger_price: f64) -> bool {
    let Some(authorized_risk) = position
        .initial_risk_reference
        .as_ref()
        .filter(|risk| risk.schema_version == 1 && risk.status == "complete")
        .and_then(|risk| risk.quote_amount)
        .filter(|amount| amount.is_finite() && *amount > 0.0)
    else {
        return false;
    };
    let quantity = position.quantity.abs();
    let entry_price = position.average_entry_price;
    if !quantity.is_finite()
        || quantity <= 0.0
        || !entry_price.is_finite()
        || entry_price <= 0.0
        || !trigger_price.is_finite()
        || trigger_price <= 0.0
    {
        return false;
    }
    let is_protective = if position.quantity > 0.0 {
        trigger_price < entry_price
    } else {
        trigger_price > entry_price
    };
    let gross_risk = quantity * (entry_price - trigger_price).abs();
    let tolerance = (authorized_risk * 1e-9).max(1e-9);
    is_protective && gross_risk.is_finite() && gross_risk <= authorized_risk + tolerance
}

fn profile_protective_barrier_target_return_percent(
    position: &TraderPosition,
) -> Option<ProfileProtectionTarget> {
    let stop_percent = position
        .stop_loss_percent
        .filter(|value| value.is_finite() && *value > 0.0)?;
    let mut target = -stop_percent;
    let mut reason = "initial-stop-floor";
    let trailing_activation = profile_exit_parameter(position, "trailing_activation_percent")
        .filter(|value| *value > 0.0);
    let trailing_distance =
        profile_exit_parameter(position, "trailing_distance_percent").filter(|value| *value > 0.0);
    if let (Some(activation), Some(distance), Some(peak)) = (
        trailing_activation,
        trailing_distance,
        position
            .trailing_peak_return_percent
            .filter(|value| value.is_finite()),
    ) {
        if peak >= activation && peak - distance > target {
            target = peak - distance;
            reason = "trailing-stop";
        }
    }
    if position.breakeven_protection_activated && target < 0.0 {
        target = 0.0;
        reason = "breakeven-protection";
    }
    let selected_structure_stop =
        position
            .exit_parameter_provenance
            .as_ref()
            .is_some_and(|provenance| {
                if provenance["structure_policy_application"]["status"] != "applied" {
                    return false;
                }
                matches!(
                    (
                        provenance["structure_policy_application"]["catalogue_id"].as_str(),
                        provenance["stop_loss"]["source"].as_str(),
                    ),
                    (Some("REV-SFP"), Some("validated_rev_sfp_structure_policy"))
                        | (Some("REV-123"), Some("validated_rev_123_structure_policy"))
                        | (
                            Some("CLASS-RECTANGLE"),
                            Some("validated_class_rectangle_structure_policy")
                        )
                        | (
                            Some("CLASS-ASCENDING-TRIANGLE"),
                            Some("validated_class_ascending_triangle_structure_policy")
                        )
                        | (
                            Some("CLASS-DESCENDING-TRIANGLE"),
                            Some("validated_class_descending_triangle_structure_policy")
                        )
                        | (
                            Some("CLASS-SYMMETRIC-TRIANGLE"),
                            Some("validated_class_symmetric_triangle_structure_policy")
                        )
                        | (
                            Some("CLASS-RISING-WEDGE"),
                            Some("validated_class_rising_wedge_structure_policy")
                        )
                        | (
                            Some("CLASS-FALLING-WEDGE"),
                            Some("validated_class_falling_wedge_structure_policy")
                        )
                        | (
                            Some("CLASS-TRIPLE"),
                            Some("validated_class_triple_structure_policy")
                        )
                )
            });
    (target > -stop_percent + 1e-9 || (reason == "initial-stop-floor" && selected_structure_stop))
        .then_some(ProfileProtectionTarget {
            net_return_percent: target,
            reason,
        })
}

fn protective_barrier_trigger_for_net_return(
    position: &TraderPosition,
    net_return_percent: f64,
) -> Option<f64> {
    let quantity = position.quantity.abs();
    let entry_price = position.average_entry_price;
    let entry_fees = position.entry_fees;
    if !quantity.is_finite()
        || quantity <= 0.0
        || !entry_price.is_finite()
        || entry_price <= 0.0
        || !entry_fees.is_finite()
        || entry_fees < 0.0
        || !net_return_percent.is_finite()
    {
        return None;
    }
    let entry_notional = quantity * entry_price;
    let target_fraction = net_return_percent / 100.0;
    let fee_rate = configured_taker_fee_rate();
    let trigger = if position.quantity > 0.0 {
        (target_fraction * entry_notional + entry_notional + entry_fees)
            / (quantity * (1.0 - fee_rate))
    } else {
        (entry_notional - entry_fees - target_fraction * entry_notional)
            / (quantity * (1.0 + fee_rate))
    };
    (trigger.is_finite() && trigger > 0.0).then_some(trigger)
}

fn profile_trigger_override(
    position: &TraderPosition,
    target: ProfileProtectionTarget,
) -> Option<ProfileTriggerOverride> {
    profile_trigger_override_at(position, target, current_time_ms())
}

pub(super) fn profile_trigger_override_at(
    position: &TraderPosition,
    target: ProfileProtectionTarget,
    now_ms: u64,
) -> Option<ProfileTriggerOverride> {
    let provenance = position.exit_parameter_provenance.as_ref()?;
    let profile_id = provenance["profile_id"].as_str()?.to_owned();
    let profile_version = provenance["profile_version"].as_u64()?;
    let applied_structure_catalogue = provenance["structure_policy_application"]["catalogue_id"]
        .as_str()
        .filter(|catalogue| {
            matches!(
                *catalogue,
                "REV-SFP"
                    | "REV-123"
                    | "CLASS-RECTANGLE"
                    | "CLASS-ASCENDING-TRIANGLE"
                    | "CLASS-DESCENDING-TRIANGLE"
                    | "CLASS-SYMMETRIC-TRIANGLE"
                    | "CLASS-RISING-WEDGE"
                    | "CLASS-FALLING-WEDGE"
                    | "CLASS-TRIPLE"
            )
        });
    let expected_structure_stop_source =
        applied_structure_catalogue.map(|catalogue| match catalogue {
            "REV-SFP" => "validated_rev_sfp_structure_policy",
            "REV-123" => "validated_rev_123_structure_policy",
            "CLASS-RECTANGLE" => "validated_class_rectangle_structure_policy",
            "CLASS-ASCENDING-TRIANGLE" => "validated_class_ascending_triangle_structure_policy",
            "CLASS-DESCENDING-TRIANGLE" => "validated_class_descending_triangle_structure_policy",
            "CLASS-SYMMETRIC-TRIANGLE" => "validated_class_symmetric_triangle_structure_policy",
            "CLASS-RISING-WEDGE" => "validated_class_rising_wedge_structure_policy",
            "CLASS-FALLING-WEDGE" => "validated_class_falling_wedge_structure_policy",
            "CLASS-TRIPLE" => "validated_class_triple_structure_policy",
            _ => unreachable!(),
        });
    if target.reason == "initial-stop-floor"
        && expected_structure_stop_source
            .is_some_and(|source| provenance["stop_loss"]["source"].as_str() == Some(source))
        && provenance["structure_policy_application"]["status"].as_str() == Some("applied")
    {
        let reference = serde_json::from_value::<strategy::StructurePolicyReference>(
            provenance["structure_policy_application"]["policy_reference"].clone(),
        )
        .ok()?;
        let lifecycle = position.lifecycle_identity.as_ref()?;
        if lifecycle.structure_policy_reference.as_ref() != Some(&reference)
            || lifecycle.profile_id.as_deref() != Some(profile_id.as_str())
            || lifecycle.profile_version != Some(profile_version)
        {
            return None;
        }
        let trigger_price = validated_structure_policy_anchor(position, "stop_loss", now_ms)?;
        if !absolute_stop_anchor_within_initial_risk(position, trigger_price) {
            return None;
        }
        let target_net_return_percent = net_exit_return_fraction(
            position,
            trigger_price,
            position_exit_fee_rate(position, false),
        ) * 100.0;
        return Some(ProfileTriggerOverride {
            trigger_price,
            target_net_return_percent,
            reason: target.reason,
            policy_source: format!(
                "validated_{}_structure_policy_absolute_stop_anchor",
                applied_structure_catalogue?
                    .to_ascii_lowercase()
                    .replace('-', "_")
            ),
            profile_id,
            profile_version,
        });
    }
    if target.reason == "initial-stop-floor"
        && provenance["stop_loss"]["source"].as_str() == Some("exploratory_scout_structural_arm")
        && provenance["scout_exploratory_arm_application"]["status"] == "applied_exploratory"
    {
        let lifecycle = position.lifecycle_identity.as_ref()?;
        let assignment_value = position
            .executable_entry_context
            .as_ref()
            .and_then(|context| context.get("scout_execution_assignment"))
            .cloned()
            .or_else(|| {
                position
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("scout_execution_assignment"))
                    .cloned()
            })?;
        let assignment: ScoutExecutionAssignment = serde_json::from_value(assignment_value).ok()?;
        let ScoutExecutionArmAction::Structural {
            policy,
            stop_price,
            action_sha256,
            ..
        } = &assignment.action
        else {
            return None;
        };
        let source_stop = provenance["stop_loss"]["absolute_anchor_price"].as_f64()?;
        if assignment.arm_role != "candidate"
            || assignment.attribution.catalogue_id != "REV-SFP"
            || lifecycle.structure_attribution.as_ref() != Some(&assignment.attribution)
            || lifecycle.profile_id.as_deref() != Some(profile_id.as_str())
            || lifecycle.profile_version != Some(profile_version)
            || assignment.profile_id != profile_id
            || assignment.profile_version != profile_version
            || !policy.is_valid()
            || action_sha256 != &policy.sha256()
            || (source_stop - *stop_price).abs() > 1e-9
            || provenance["scout_exploratory_arm_application"]["source_insight_event_id"].as_str()
                != Some(assignment.source_insight_event_id.as_str())
            || provenance["scout_exploratory_arm_application"]["opportunity_cluster_id"].as_str()
                != Some(assignment.opportunity_cluster_id.as_str())
            || provenance["scout_exploratory_arm_application"]["comparison_id"].as_str()
                != Some(assignment.comparison_id.as_str())
            || provenance["scout_exploratory_arm_application"]["arm_id"].as_str()
                != Some(assignment.arm_id.as_str())
            || provenance["scout_exploratory_arm_application"]["action_sha256"].as_str()
                != Some(action_sha256.as_str())
            || !absolute_stop_anchor_within_initial_risk(position, *stop_price)
        {
            return None;
        }
        let target_net_return_percent = net_exit_return_fraction(
            position,
            *stop_price,
            position_exit_fee_rate(position, false),
        ) * 100.0;
        return Some(ProfileTriggerOverride {
            trigger_price: *stop_price,
            target_net_return_percent,
            reason: target.reason,
            policy_source: "source_issued_exploratory_scout_structural_arm_absolute_stop_anchor"
                .into(),
            profile_id,
            profile_version,
        });
    }
    let trigger_price =
        protective_barrier_trigger_for_net_return(position, target.net_return_percent)?;
    let source_key = if target.reason == "trailing-stop" {
        "trailing_protection"
    } else {
        "breakeven_protection"
    };
    let policy_source = provenance[source_key]["source"].as_str()?.to_owned();
    Some(ProfileTriggerOverride {
        trigger_price,
        target_net_return_percent: target.net_return_percent,
        reason: target.reason,
        policy_source,
        profile_id,
        profile_version,
    })
}

const MAX_RETAINED_PROTECTION_ADJUSTMENTS: usize = 64;

fn append_protection_adjustment(
    provenance: &mut serde_json::Value,
    adjustment: serde_json::Value,
) -> bool {
    let Some(object) = provenance.as_object_mut() else {
        return false;
    };
    let request_id = adjustment["request_id"].as_str();
    if request_id.is_some_and(|request_id| {
        object
            .get("protection_adjustments")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .any(|existing| existing["request_id"].as_str() == Some(request_id))
    }) {
        return false;
    }
    let too_many = object
        .get("protection_adjustments")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|adjustments| adjustments.len() >= MAX_RETAINED_PROTECTION_ADJUSTMENTS);
    if too_many {
        if let Some(adjustments) = object
            .get_mut("protection_adjustments")
            .and_then(serde_json::Value::as_array_mut)
        {
            adjustments.remove(0);
        }
        let dropped = object
            .get("protection_adjustments_dropped")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default()
            .saturating_add(1);
        object.insert(
            "protection_adjustments_dropped".into(),
            serde_json::json!(dropped),
        );
    }
    let Some(adjustments) = object
        .entry("protection_adjustments")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
    else {
        return false;
    };
    adjustments.push(adjustment);
    true
}

async fn reconcile_protection_adjustments_from_barrier(
    state: &AutoTraderState,
    symbol: &str,
    strategy: &str,
    position: &TraderPosition,
    barrier: &serde_json::Value,
) -> Result<(), (StatusCode, String)> {
    let (Some(barrier_id), Some(lifecycle), Some(position_lifecycle)) = (
        barrier["id"].as_str(),
        barrier.get("lifecycle"),
        position.lifecycle_identity.as_ref(),
    ) else {
        return Ok(());
    };
    if barrier["source"].as_str() != Some("auto")
        || barrier["parent_order_id"]
            .as_str()
            .is_none_or(|parent| !parent.starts_with("auto-stop-"))
        || barrier["symbol"].as_str() != Some(symbol)
        || lifecycle["trade_id"].as_str() != Some(position_lifecycle.trade_id.as_str())
        || lifecycle["profile_id"].as_str() != position_lifecycle.profile_id.as_deref()
        || lifecycle["profile_version"].as_u64() != position_lifecycle.profile_version
    {
        return Ok(());
    }
    let Some(rows) = barrier["trigger_adjustments"].as_array() else {
        return Ok(());
    };
    let provenance_identity_matches =
        position
            .exit_parameter_provenance
            .as_ref()
            .is_some_and(|provenance| {
                provenance["profile_id"].as_str() == position_lifecycle.profile_id.as_deref()
                    && provenance["profile_version"].as_u64() == position_lifecycle.profile_version
            });
    if !provenance_identity_matches {
        return Ok(());
    }
    let matching = rows
        .iter()
        .filter(|row| {
            row["barrier_id"].as_str() == Some(barrier_id)
                && row["symbol"].as_str() == Some(symbol)
                && row["lifecycle_trade_id"].as_str() == Some(position_lifecycle.trade_id.as_str())
                && row["profile_id"].as_str() == position_lifecycle.profile_id.as_deref()
                && row["profile_version"].as_u64() == position_lifecycle.profile_version
                && row["request_id"].as_str().is_some_and(|id| {
                    id.starts_with("autotrader-protection-v1:")
                        || id.starts_with("autotrader-protection-v2:")
                })
                && row["reason"].as_str().is_some_and(|reason| {
                    matches!(reason, "trailing-stop" | "breakeven-protection")
                })
                && row["expected_trigger_price"]
                    .as_f64()
                    .is_some_and(|value| value.is_finite() && value > 0.0)
                && row["new_trigger_price"]
                    .as_f64()
                    .is_some_and(|value| value.is_finite() && value > 0.0)
                && row["adjusted_at_ms"]
                    .as_u64()
                    .is_some_and(|timestamp| timestamp > 0)
        })
        .cloned()
        .collect::<Vec<_>>();
    if matching.is_empty() {
        return Ok(());
    }
    let current_trigger = barrier["trigger_price"].as_f64();
    let mut changed = false;
    {
        let mut settings = state.settings.lock().await;
        if let Some(current) = settings
            .strategy_positions
            .get_mut(symbol)
            .and_then(|lots| lots.get_mut(strategy))
            .filter(|current| {
                (current.quantity - position.quantity).abs() <= 1e-12
                    && (current.average_entry_price - position.average_entry_price).abs() <= 1e-12
            })
        {
            let Some(provenance) = current.exit_parameter_provenance.as_mut() else {
                return Ok(());
            };
            for row in matching {
                changed |= append_protection_adjustment(
                    provenance,
                    serde_json::json!({
                        "schema_version": 1,
                        "request_id": row["request_id"],
                        "barrier_id": barrier_id,
                        "reason": row["reason"],
                        "policy_source": row["policy_source"],
                        "profile_id": row["profile_id"],
                        "profile_version": row["profile_version"],
                        "target_net_return_percent": row["target_net_return_percent"],
                        "previous_trigger_price": row["expected_trigger_price"],
                        "trigger_price": row["new_trigger_price"],
                        "updated_at_ms": row["adjusted_at_ms"],
                        "recovered_from_durable_pm_barrier": true,
                    }),
                );
            }
        }
        if let (Some(current_trigger), Some(order)) = (
            current_trigger,
            settings.orders.iter_mut().find(|order| {
                order.symbol == symbol
                    && order.strategy.as_deref() == position.strategy.as_deref()
                    && order.decision_id == position.entry_decision_id
                    && order.execution_order_id.as_deref() == Some(barrier_id)
            }),
        ) {
            if order.target_price != Some(current_trigger) {
                order.target_price = Some(current_trigger);
                changed = true;
            }
        }
    }
    if changed {
        persist_settings_snapshot_durable(state).await?;
    }
    Ok(())
}

async fn adjust_protective_barrier_trigger(
    state: &AutoTraderState,
    symbol: &str,
    strategy: &str,
    position: &TraderPosition,
    barrier: &serde_json::Value,
    target: ProfileProtectionTarget,
) -> Result<(), (StatusCode, String)> {
    if barrier["status"].as_str() != Some("armed") {
        return Ok(());
    }
    let (Some(barrier_id), Some(current_trigger), Some(side), Some(quantity)) = (
        barrier["id"].as_str(),
        barrier["trigger_price"].as_f64(),
        barrier["side"].as_str(),
        barrier["quantity"].as_f64(),
    ) else {
        return Ok(());
    };
    let Some(next_trigger) =
        protective_barrier_trigger_for_net_return(position, target.net_return_percent)
    else {
        return Ok(());
    };
    let Some(source_mark) = protective_trigger_source_mark(position, symbol, state.now_ms()) else {
        // A stricter profile stop may only be activated against an executable
        // source quote that PM can order after. The original static barrier
        // remains armed while mark lineage is unavailable or stale.
        return Ok(());
    };
    let protective_move = match (side, barrier["trigger_direction"].as_str()) {
        ("sell", Some("below")) => next_trigger > current_trigger + 1e-12,
        ("buy", Some("above")) => next_trigger < current_trigger - 1e-12,
        _ => false,
    };
    if !protective_move {
        return Ok(());
    }
    let Some(parent_order_id) = barrier["parent_order_id"].as_str() else {
        return Ok(());
    };
    let Some(profile_id) = barrier["lifecycle"]["profile_id"].as_str() else {
        return Ok(());
    };
    let Some(profile_version) = barrier["lifecycle"]["profile_version"].as_u64() else {
        return Ok(());
    };
    let provenance_profile_id = position
        .exit_parameter_provenance
        .as_ref()
        .and_then(|value| value["profile_id"].as_str());
    let provenance_profile_version = position
        .exit_parameter_provenance
        .as_ref()
        .and_then(|value| value["profile_version"].as_u64());
    if provenance_profile_id != Some(profile_id)
        || provenance_profile_version != Some(profile_version)
    {
        return Ok(());
    }
    let policy_source = position
        .exit_parameter_provenance
        .as_ref()
        .and_then(|value| {
            if target.reason == "trailing-stop" {
                value["trailing_protection"]["source"].as_str()
            } else {
                value["breakeven_protection"]["source"].as_str()
            }
        })
        .filter(|value| !value.trim().is_empty());
    let Some(policy_source) = policy_source else {
        return Ok(());
    };
    let lifecycle_trade_id = barrier["lifecycle"]["trade_id"].as_str();
    let request_id = protective_trigger_adjustment_request_id(
        barrier_id,
        current_trigger,
        next_trigger,
        &source_mark,
    );
    let request = serde_json::json!({
        "request_id": request_id.clone(),
        "symbol": symbol,
        "side": side,
        "quantity": quantity,
        "expected_parent_order_id": parent_order_id,
        "expected_lifecycle_trade_id": lifecycle_trade_id,
        "profile_id": profile_id,
        "profile_version": profile_version,
        "policy_source": policy_source,
        "reason": target.reason,
        "target_net_return_percent": target.net_return_percent,
        "expected_trigger_price": current_trigger,
        "new_trigger_price": next_trigger,
        "observed_source_epoch": source_mark.source_epoch,
        "observed_source_cursor": source_mark.source_cursor,
        "observed_source_record_id": source_mark.source_record_id,
        "observed_source_timestamp_ms": source_mark.timestamp_ms,
    });
    let response = state
        .position_management_request(
            "POST",
            &format!("/positions/orders/{barrier_id}/trigger"),
            Some(request),
        )
        .await
        .map_err(|error| (StatusCode::BAD_GATEWAY, error.to_string()))?;
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::BAD_GATEWAY);
    if !status.is_success() {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!(
                "Protective barrier trigger update rejected ({status}): {}",
                response.body
            ),
        ));
    }
    let applied_trigger = response.body["trigger_price"]
        .as_f64()
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(next_trigger);
    let adjustment = serde_json::json!({
        "schema_version": 1,
        "request_id": request_id,
        "barrier_id": barrier_id,
        "reason": target.reason,
        "target_net_return_percent": target.net_return_percent,
        "previous_trigger_price": current_trigger,
        "trigger_price": applied_trigger,
        "profile_id": position.exit_parameter_provenance.as_ref()
            .and_then(|value| value["profile_id"].as_str()),
        "profile_version": position.exit_parameter_provenance.as_ref()
            .and_then(|value| value["profile_version"].as_u64()),
        "policy_source": policy_source,
        "updated_at_ms": response.body["adjusted_at_ms"].as_u64().unwrap_or_else(current_time_ms),
    });
    {
        let mut settings = state.settings.lock().await;
        if let Some(current) = settings
            .strategy_positions
            .get_mut(symbol)
            .and_then(|lots| lots.get_mut(strategy))
            .filter(|current| {
                (current.quantity - position.quantity).abs() <= 1e-12
                    && (current.average_entry_price - position.average_entry_price).abs() <= 1e-12
            })
        {
            if let Some(provenance) = current.exit_parameter_provenance.as_mut() {
                append_protection_adjustment(provenance, adjustment);
            }
        }
        if let Some(order) = settings.orders.iter_mut().find(|order| {
            order.symbol == symbol
                && order.strategy.as_deref() == position.strategy.as_deref()
                && order.decision_id == position.entry_decision_id
                && order.execution_order_id.as_deref() == Some(barrier_id)
        }) {
            order.target_price = Some(applied_trigger);
        }
    }
    persist_settings_snapshot_durable(state).await?;
    Ok(())
}

async fn ensure_protective_stops(state: &AutoTraderState) -> Result<(), (StatusCode, String)> {
    let barriers: Vec<serde_json::Value> = serde_json::from_value(
        state
            .position_management_get("/positions/barriers")
            .await
            .map_err(|error| (StatusCode::BAD_GATEWAY, error.to_string()))?,
    )
    .map_err(|error| (StatusCode::BAD_GATEWAY, error.to_string()))?;
    reconcile_local_stop_order_statuses(state, &barriers).await?;
    let (lots, stop_strategies) = {
        let settings = state.settings.lock().await;
        let lots = if settings.strategy_positions.is_empty() {
            settings
                .positions
                .iter()
                .filter(|(_, position)| position.quantity.abs() > 1e-12)
                .map(|(symbol, position)| {
                    (
                        symbol.clone(),
                        position
                            .strategy
                            .clone()
                            .unwrap_or_else(|| "unattributed".into()),
                        position.clone(),
                    )
                })
                .collect::<Vec<_>>()
        } else {
            settings
                .strategy_positions
                .iter()
                .flat_map(|(symbol, strategies)| {
                    strategies
                        .iter()
                        .filter(|(_, position)| position.quantity.abs() > 1e-12)
                        .map(|(strategy, position)| {
                            (symbol.clone(), strategy.clone(), position.clone())
                        })
                })
                .collect::<Vec<_>>()
        };
        let stop_strategies = if settings.strategy_positions.is_empty() {
            settings
                .positions
                .iter()
                .flat_map(|(symbol, position)| {
                    position.protective_stops.iter().map(move |stop| {
                        (
                            (symbol.clone(), stop.barrier_id.clone()),
                            position
                                .strategy
                                .clone()
                                .unwrap_or_else(|| "unattributed".into()),
                        )
                    })
                })
                .collect::<BTreeMap<_, _>>()
        } else {
            settings
                .strategy_positions
                .iter()
                .flat_map(|(symbol, strategies)| {
                    strategies
                        .iter()
                        .filter(|(_, position)| position.quantity.abs() > 1e-12)
                        .flat_map(move |(strategy, position)| {
                            position.protective_stops.iter().map(move |stop| {
                                ((symbol.clone(), stop.barrier_id.clone()), strategy.clone())
                            })
                        })
                })
                .collect::<BTreeMap<_, _>>()
        };
        (lots, stop_strategies)
    };

    // Position Manager survives AutoTrader state resets. Barriers from old
    // strategy lots must be removed before they can act on a later position
    // in the same symbol. A triggering barrier is left alone and blocks new
    // coverage for that symbol until its fill can be reconciled.
    let mut blocked_symbols = BTreeSet::new();
    for barrier in barriers.iter().filter(|barrier| {
        barrier["source"].as_str() == Some("auto")
            && barrier["parent_order_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("auto-stop-"))
            && matches!(barrier["status"].as_str(), Some("armed" | "triggering"))
    }) {
        let symbol = barrier["symbol"].as_str().unwrap_or_default();
        let barrier_id = barrier["id"].as_str().unwrap_or_default();
        if stop_strategies.contains_key(&(symbol.to_owned(), barrier_id.to_owned())) {
            continue;
        }
        if barrier["status"].as_str() == Some("triggering") {
            blocked_symbols.insert(symbol.to_owned());
            continue;
        }
        let created_at = barrier["created_at"].as_u64().unwrap_or_default();
        if !cancel_protective_barrier(state, symbol, barrier_id, created_at, None).await? {
            blocked_symbols.insert(symbol.to_owned());
            let mut settings = state.settings.lock().await;
            settings.last_risk_note = format!(
                "Orphan auto-stop {barrier_id} for {symbol} could not be canceled; stop coverage is deferred"
            );
        }
    }
    let now_ms = state.now_ms();
    for (symbol, strategy, position) in lots {
        if blocked_symbols.contains(&symbol) {
            continue;
        }
        for stop in &position.protective_stops {
            if let Some(barrier) = barriers
                .iter()
                .find(|barrier| barrier["id"].as_str() == Some(stop.barrier_id.as_str()))
            {
                if let Err((_, error)) = reconcile_protection_adjustments_from_barrier(
                    state, &symbol, &strategy, &position, barrier,
                )
                .await
                {
                    let mut settings = state.settings.lock().await;
                    settings.last_risk_note = format!(
                        "Could not persist recovered protection history for {symbol} ({strategy}): {error}"
                    );
                }
            }
        }
        let uses_protective_stops = Strategy::from_name(&strategy)
            .map(Strategy::uses_protective_stops)
            .unwrap_or(true);
        if !uses_protective_stops {
            for stop in &position.protective_stops {
                if !cancel_protective_barrier(
                    state,
                    &symbol,
                    &stop.barrier_id,
                    stop.order_timestamp,
                    Some(&strategy),
                )
                .await?
                {
                    let mut settings = state.settings.lock().await;
                    settings.last_risk_note = format!(
                        "Could not cancel obsolete stop for {symbol} ({strategy}); retrying"
                    );
                }
            }
            continue;
        }
        let desired_quantity = position.quantity.abs();
        let active = barriers
            .iter()
            .filter(|barrier| {
                if barrier["symbol"].as_str() != Some(symbol.as_str())
                    || barrier["source"].as_str() != Some("auto")
                    || !barrier["parent_order_id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("auto-stop-"))
                    || !matches!(barrier["status"].as_str(), Some("armed" | "triggering"))
                {
                    return false;
                }
                let barrier_id = barrier["id"].as_str().unwrap_or_default();
                stop_strategies
                    .get(&(symbol.clone(), barrier_id.to_owned()))
                    .is_some_and(|owner| owner == &strategy)
            })
            .collect::<Vec<_>>();
        if active
            .iter()
            .any(|barrier| barrier["status"].as_str() == Some("triggering"))
        {
            continue;
        }
        let protection_target = profile_protective_barrier_target_return_percent(&position);
        let source_structural_stop = matches!(
            position
                .exit_parameter_provenance
                .as_ref()
                .and_then(|provenance| { provenance["stop_loss"]["source"].as_str() }),
            Some(
                "validated_rev_sfp_structure_policy"
                    | "validated_rev_123_structure_policy"
                    | "validated_class_rectangle_structure_policy"
                    | "validated_class_triple_structure_policy"
                    | "exploratory_scout_structural_arm"
            )
        );
        let initial_stop_floor = position
            .stop_loss_percent
            .filter(|value| value.is_finite() && *value > 0.0)
            .map(|stop| ProfileProtectionTarget {
                net_return_percent: -stop,
                reason: "initial-stop-floor",
            });
        let trigger_override = protection_target
            .and_then(|target| profile_trigger_override_at(&position, target, now_ms))
            .or_else(|| {
                (source_structural_stop && protection_target.is_none())
                    .then_some(initial_stop_floor)
                    .flatten()
                    .and_then(|target| profile_trigger_override_at(&position, target, now_ms))
            });
        if let Some(target) = protection_target {
            for barrier in &active {
                if let Err((_, error)) = adjust_protective_barrier_trigger(
                    state, &symbol, &strategy, &position, barrier, target,
                )
                .await
                {
                    let mut settings = state.settings.lock().await;
                    settings.last_risk_note = format!(
                        "Profile protective threshold update failed for {symbol} ({strategy}); existing stop remains armed: {error}"
                    );
                }
            }
        }
        let expected_side = if position.quantity > 0.0 {
            "sell"
        } else {
            "buy"
        };
        let covered_quantity = active
            .iter()
            .filter(|barrier| barrier["side"].as_str() == Some(expected_side))
            .map(|barrier| {
                barrier["remaining_quantity"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .max(0.0)
            })
            .sum::<f64>();
        let wrong_side = active
            .iter()
            .any(|barrier| barrier["side"].as_str() != Some(expected_side));
        let tolerance = (desired_quantity * 1e-6).max(1e-12);
        let coverage_mismatch =
            wrong_side || (covered_quantity - desired_quantity).abs() > tolerance;
        if !wrong_side && desired_quantity > covered_quantity + tolerance && !active.is_empty() {
            let uncovered_quantity = desired_quantity - covered_quantity;
            let uncovered_fees = position.entry_fees * (uncovered_quantity / desired_quantity);
            if let Err((_, error)) = arm_protective_stop(
                state,
                &symbol,
                &strategy,
                if position.quantity > 0.0 {
                    "buy"
                } else {
                    "sell"
                },
                uncovered_quantity,
                position.average_entry_price,
                uncovered_fees,
                position.stop_loss_percent,
                trigger_override.clone(),
            )
            .await
            {
                let mut settings = state.settings.lock().await;
                settings.last_risk_note =
                    format!("Additional protective stop failed for {symbol} ({strategy}): {error}");
            }
            continue;
        }
        if coverage_mismatch && !active.is_empty() {
            let mut cancelled_all = true;
            for barrier in &active {
                let Some(id) = barrier["id"].as_str() else {
                    cancelled_all = false;
                    break;
                };
                let created_at = barrier["created_at"].as_u64().unwrap_or_default();
                if !cancel_protective_barrier(state, &symbol, id, created_at, Some(&strategy))
                    .await?
                {
                    cancelled_all = false;
                    break;
                }
            }
            if !cancelled_all {
                let mut settings = state.settings.lock().await;
                settings.last_risk_note = format!(
                    "Could not replace stop protection for {symbol} ({strategy}); no replacement added"
                );
                continue;
            }
        }
        if desired_quantity <= 1e-12 || (!active.is_empty() && !coverage_mismatch) {
            continue;
        }
        if let Err((_, error)) = arm_protective_stop(
            state,
            &symbol,
            &strategy,
            if position.quantity > 0.0 {
                "buy"
            } else {
                "sell"
            },
            desired_quantity,
            position.average_entry_price,
            position.entry_fees,
            position.stop_loss_percent,
            trigger_override.clone(),
        )
        .await
        {
            let mut settings = state.settings.lock().await;
            settings.last_risk_note = format!(
                "Protective stop failed for {symbol} ({strategy}): {error}; exit monitor remains active"
            );
        }
    }
    Ok(())
}

async fn reconcile_local_stop_order_statuses(
    state: &AutoTraderState,
    barriers: &[serde_json::Value],
) -> Result<(), (StatusCode, String)> {
    let mut settings = state.settings.lock().await;
    let mut changed = false;
    for order in settings
        .orders
        .iter_mut()
        .filter(|order| order.purpose == "stop-loss")
    {
        let barrier = barriers.iter().find(|barrier| {
            barrier["symbol"].as_str() == Some(order.symbol.as_str())
                && barrier["created_at"].as_u64() == Some(order.timestamp)
                && barrier["source"].as_str() == Some("auto")
                && barrier["parent_order_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("auto-stop-"))
        });
        let next_status = if let Some(barrier) = barrier {
            let status = barrier["status"].as_str().unwrap_or("cancelled");
            if status == "partially_filled" {
                "partially_filled_closed"
            } else {
                status
            }
        } else if matches!(
            order.status.as_str(),
            "armed" | "triggering" | "partially_filled"
        ) {
            "cancelled"
        } else {
            continue;
        };
        if order.status != next_status {
            order.status = next_status.to_owned();
            changed = true;
        }
        if let Some(barrier) = barrier {
            let filled = barrier["filled_quantity"]
                .as_f64()
                .unwrap_or(order.filled_quantity);
            let average_price = barrier["average_execution_price"]
                .as_f64()
                .or(order.average_price);
            let fee = barrier["fee_paid"]
                .as_f64()
                .unwrap_or(order.fees_paid)
                .abs();
            if (order.filled_quantity - filled).abs() > 1e-12
                || order.average_price != average_price
                || (order.fees_paid - fee).abs() > 1e-12
                || order.triggered_at != barrier["triggered_at"].as_u64()
            {
                order.filled_quantity = filled;
                order.fill_rate = if order.quantity > 0.0 {
                    (filled / order.quantity).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                order.average_price = average_price;
                order.fees_paid = fee;
                order.triggered_at = barrier["triggered_at"].as_u64();
                changed = true;
            }
        }
    }
    if changed {
        request_settings_persist(state)?;
    }
    Ok(())
}

#[cfg(test)]
mod profile_protective_barrier_adjustment_tests {
    use super::*;

    fn position(quantity: f64, strategy: &str) -> TraderPosition {
        TraderPosition {
            quantity,
            average_entry_price: 100.0,
            entry_fees: 1.0,
            stop_loss_percent: Some(0.5),
            strategy: Some(strategy.to_owned()),
            ..TraderPosition::default()
        }
    }

    fn class_triple_policy_position(bullish: bool, now_ms: u64) -> TraderPosition {
        let detector_id = "CLASS-TRIPLE:v1";
        let parameters = BTreeMap::from([
            ("confirmed_pivots".to_owned(), 6.0),
            ("maximum_extreme_difference_atr".to_owned(), 0.25),
            ("minimum_reaction_depth_atr".to_owned(), 0.75),
            ("minimum_prior_extension_atr".to_owned(), 0.75),
            ("minimum_reaction_separation_bars".to_owned(), 2.0),
            ("maximum_formation_bars".to_owned(), 100.0),
            (
                "confirmation_close_strictly_beyond_projected_neckline".to_owned(),
                1.0,
            ),
            ("invalidation_strictly_beyond_outer_extreme".to_owned(), 1.0),
            (
                "expiry_bars_after_third_extreme_confirmation".to_owned(),
                20.0,
            ),
            ("pivot_left".to_owned(), 2.0),
            ("pivot_right".to_owned(), 2.0),
        ]);
        let prices = if bullish {
            [111.0, 100.0, 105.0, 99.0, 104.0, 99.5]
        } else {
            [89.0, 100.0, 95.0, 101.0, 96.0, 100.5]
        };
        let pivots = prices
            .into_iter()
            .enumerate()
            .map(|(index, price)| (now_ms - 600 + index as u64 * 100, price))
            .collect::<Vec<_>>();
        let detections = pivots.iter().map(|(at, _)| at + 1).collect::<Vec<_>>();
        let confirmations = pivots.iter().map(|(at, _)| at + 2).collect::<Vec<_>>();
        let confirmed_at_ms = now_ms - 1;
        let neckline = pivots[2].1
            + (pivots[4].1 - pivots[2].1) * confirmed_at_ms.saturating_sub(pivots[2].0) as f64
                / (pivots[4].0 - pivots[2].0) as f64;
        let stop = if bullish {
            pivots[1].1.min(pivots[3].1).min(pivots[5].1)
        } else {
            pivots[1].1.max(pivots[3].1).max(pivots[5].1)
        };
        let target = if bullish {
            neckline + (pivots[2].1 + pivots[4].1) / 2.0
                - (pivots[1].1 + pivots[3].1 + pivots[5].1) / 3.0
        } else {
            neckline - (pivots[1].1 + pivots[3].1 + pivots[5].1) / 3.0
                + (pivots[2].1 + pivots[4].1) / 2.0
        };
        let geometry = strategy::StructurePatternGeometry {
            detector_id: detector_id.into(),
            observed_at_ms: Some(now_ms),
            pivots: Some(pivots.clone()),
            pivot_detection_at_ms: Some(detections.clone()),
            pivot_confirmation_at_ms: Some(confirmations.clone()),
            invalidation_anchor_index: Some(3),
            invalidation_level: Some(stop),
            target_level: Some(target),
            occurred_at_ms: Some(pivots[0].0),
            detected_at_ms: detections.iter().copied().max(),
            confirmed_at_ms: Some(confirmed_at_ms),
            expiry_at_ms: Some(now_ms + 2_000),
            ..Default::default()
        };
        let source_parameters_hash =
            strategy::StructureAttribution::parameters_sha256_for(&parameters);
        let projection = strategy::StructureReversalProjection {
            detector_id: detector_id.into(),
            result: "match".into(),
            direction: Some(if bullish { "bullish" } else { "bearish" }.into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            level: Some(stop),
            target_level: Some(target),
            occurred_at_ms: geometry.occurred_at_ms,
            detected_at_ms: geometry.detected_at_ms,
            confirmed_at_ms: geometry.confirmed_at_ms,
            expiry_at_ms: geometry.expiry_at_ms,
            pattern_geometry: Some(geometry.clone()),
            opportunity_cluster_id: Some("op1-33333333333333333333333333333333".into()),
            catalogue_id: Some("CLASS-TRIPLE".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some(detector_id.into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(
                source_parameters_hash
                    .strip_prefix("sha256:")
                    .unwrap()
                    .to_owned(),
            ),
            parameters: Some(parameters),
            ..Default::default()
        };
        let attribution = projection
            .source_attribution(Some("trend"), None)
            .expect("canonical CLASS-TRIPLE source projection has typed attribution");
        assert!(attribution.is_valid());
        let reference = strategy::StructurePolicyReference {
            policy_id: "policy-class-triple".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "b".repeat(64)),
            profile_id: "profile-structure-v1".into(),
            profile_version: 1,
        };
        let identity = structure_policy_identity(&attribution).unwrap();
        let action = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "pattern_invalidation".into(),
            stop_buffer_atr: 0.0,
            target_anchor: "pattern_target".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: Some(strategy::core::feedback::StructurePatternBoundarySelector {
                pattern_id: "CLASS-TRIPLE".into(),
                stop_anchor: "pattern_invalidation".into(),
                target_anchor: "pattern_target".into(),
            }),
        };
        let source = "validated_class_triple_structure_policy";
        let mut position = TraderPosition {
            quantity: if bullish { 1.0 } else { -1.0 },
            average_entry_price: if bullish { stop + 1.0 } else { stop - 1.0 },
            entry_timestamp_ms: confirmed_at_ms,
            initial_risk_reference: Some(InitialRiskReference {
                schema_version: 1,
                quote_amount: Some(1.0),
                status: "complete".into(),
                ..InitialRiskReference::default()
            }),
            ..TraderPosition::default()
        };
        position.lifecycle_identity = Some(CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-class-triple".into(),
            episode_id: "episode-class-triple".into(),
            trade_id: "trade-class-triple".into(),
            profile_id: Some(reference.profile_id.clone()),
            profile_version: Some(reference.profile_version),
            structure_attribution: Some(attribution.clone()),
            structure_policy_reference: Some(reference.clone()),
            profile_hash: None,
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            source: "auto_trader_entry_reservation".into(),
        });
        position.exit_parameter_provenance = Some(serde_json::json!({
            "profile_id": reference.profile_id,
            "profile_version": reference.profile_version,
            "stop_loss": {"source":source, "absolute_anchor_price":stop},
            "take_profit": {"source":source, "absolute_anchor_price":target},
            "structure_policy_application": {
                "status":"applied", "catalogue_id":"CLASS-TRIPLE",
                "policy_reference":reference, "detector_id":detector_id,
                "detector_version":detector_id, "variant_id":"default",
                "parameters_sha256":attribution.parameters_sha256,
                "opportunity_cluster_id":attribution.opportunity_cluster_id,
                "confirmed_at_ms":confirmed_at_ms, "expiry_at_ms":now_ms + 2_000,
                "decision_timestamp_ms":confirmed_at_ms, "policy_as_of_ms":now_ms,
                "source_insight_event_id":"insights-event:class-triple-protective-test",
                "source_pattern_geometry":geometry,
                "policy_identity":identity, "selected_policy_action":action,
                "action_sha256":action.sha256(),
                "stop_anchor":"pattern_invalidation", "target_anchor":"pattern_target",
                "selected_stop_price":stop, "selected_target_price":target
            }
        }));
        position
    }

    fn replace_class_triple_source_geometry(
        position: &mut TraderPosition,
        geometry: strategy::StructurePatternGeometry,
    ) {
        position
            .lifecycle_identity
            .as_mut()
            .unwrap()
            .structure_attribution
            .as_mut()
            .unwrap()
            .context
            .as_mut()
            .unwrap()
            .structure_pattern_geometry = Some(geometry.clone());
        position.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["source_pattern_geometry"] =
            serde_json::to_value(geometry).unwrap();
    }

    #[test]
    fn rev123_policy_uses_exact_fill_risk_bounded_absolute_stop_anchor() {
        let reference = strategy::StructurePolicyReference {
            policy_id: "rev123-policy".into(),
            policy_version: 3,
            policy_hash: "sha256:policy".into(),
            profile_id: "profile-1".into(),
            profile_version: 2,
        };
        let context = strategy::StructureAttributionContext {
            direction: Some("bullish".into()),
            level: Some(100.0),
            target_level: Some(103.0),
            structure_geometry: Some(strategy::StructureReversalGeometry {
                point1: Some((1, 99.0)),
                point2: Some((2, 100.0)),
                point3: Some((3, 101.0)),
                invalidation_level: Some(99.0),
                pivots: None,
            }),
            ..strategy::StructureAttributionContext::default()
        };
        let attribution = strategy::StructureAttribution {
            schema_version: "structure_attribution:v1".into(),
            catalogue_id: "REV-123".into(),
            detector_id: "REV-123:v1".into(),
            detector_version: "REV-123:v1".into(),
            variant_id: "default".into(),
            parameters_sha256: "sha256:parameters".into(),
            parameters: None,
            opportunity_cluster_id: "cluster-1".into(),
            arm_role: "candidate".into(),
            context: Some(context.clone()),
        };
        let mut position = position(1.0, "live-momentum");
        position.initial_risk_reference = Some(InitialRiskReference {
            schema_version: 1,
            quote_amount: Some(1.0),
            status: "complete".into(),
            ..InitialRiskReference::default()
        });
        position.lifecycle_identity = Some(CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-1".into(),
            episode_id: "episode-1".into(),
            trade_id: "trade-1".into(),
            profile_id: Some("profile-1".into()),
            profile_hash: None,
            profile_version: Some(2),
            structure_attribution: Some(attribution.clone()),
            structure_policy_reference: Some(reference.clone()),
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            source: "auto_trader_entry_reservation".into(),
        });
        position.exit_parameter_provenance = Some(serde_json::json!({
            "profile_id":"profile-1",
            "profile_version":2,
            "stop_loss": {
                "source":"validated_rev_123_structure_policy",
                "absolute_anchor_price":99.0
            },
            "structure_policy_application": {
                "status":"applied",
                "catalogue_id":"REV-123",
                "stop_anchor":"point1_invalidation",
                "stop_buffer_atr":0.0,
                "policy_reference":reference,
                "detector_id":"REV-123:v1",
                "detector_version":"REV-123:v1",
                "variant_id":"default",
                "parameters_sha256":"sha256:parameters",
                "opportunity_cluster_id":"cluster-1",
                "source_structure_geometry":context.structure_geometry
            }
        }));

        let override_target = profile_trigger_override(
            &position,
            ProfileProtectionTarget {
                net_return_percent: -0.5,
                reason: "initial-stop-floor",
            },
        )
        .expect("validated REV-123 anchor should arm the PM absolute trigger");
        assert_eq!(override_target.trigger_price, 99.0);
        assert_eq!(
            override_target.policy_source,
            "validated_rev_123_structure_policy_absolute_stop_anchor"
        );
        assert!(absolute_stop_anchor_within_initial_risk(
            &position,
            override_target.trigger_price
        ));
        assert!(!absolute_stop_anchor_within_initial_risk(&position, 98.9));
    }

    #[test]
    fn class_triple_protective_policy_requires_exact_fresh_risk_bounded_provenance() {
        let now_ms = 1_800_000_000_500;
        for bullish in [true, false] {
            let valid = class_triple_policy_position(bullish, now_ms);
            let provenance = valid.exit_parameter_provenance.as_ref().unwrap();
            let stop = provenance["stop_loss"]["absolute_anchor_price"]
                .as_f64()
                .unwrap();
            let target = provenance["take_profit"]["absolute_anchor_price"]
                .as_f64()
                .unwrap();
            let override_target = profile_trigger_override_at(
                &valid,
                ProfileProtectionTarget {
                    net_return_percent: -0.5,
                    reason: "initial-stop-floor",
                },
                now_ms,
            )
            .expect("exact fresh CLASS-TRIPLE policy should supply the PM stop trigger");
            assert_eq!(override_target.trigger_price, stop);
            assert_eq!(
                override_target.policy_source,
                "validated_class_triple_structure_policy_absolute_stop_anchor"
            );
            assert_eq!(
                validated_structure_policy_anchor(&valid, "stop_loss", now_ms),
                Some(stop),
                "exact policy stop remains the selected absolute boundary"
            );
            assert_eq!(
                validated_structure_policy_anchor(&valid, "take_profit", now_ms),
                Some(target),
                "exact policy target remains the selected absolute boundary"
            );
            assert!(absolute_stop_anchor_within_initial_risk(&valid, stop));
            let gross_fill_risk = valid.quantity.abs() * (valid.average_entry_price - stop).abs();
            assert!(
                gross_fill_risk
                    <= valid
                        .initial_risk_reference
                        .as_ref()
                        .unwrap()
                        .quote_amount
                        .unwrap()
            );

            let mut malformed = valid.clone();
            let mut malformed_geometry = malformed
                .lifecycle_identity
                .as_ref()
                .unwrap()
                .structure_attribution
                .as_ref()
                .unwrap()
                .context
                .as_ref()
                .unwrap()
                .structure_pattern_geometry
                .clone()
                .unwrap();
            malformed_geometry.pivots = Some(vec![(now_ms, stop)]);
            replace_class_triple_source_geometry(&mut malformed, malformed_geometry);
            assert!(
                profile_trigger_override_at(
                    &malformed,
                    ProfileProtectionTarget {
                        net_return_percent: -0.5,
                        reason: "initial-stop-floor",
                    },
                    now_ms,
                )
                .is_none(),
                "malformed source abstains without widening or fallback"
            );

            let mut terminal = valid.clone();
            let mut terminal_geometry = terminal
                .lifecycle_identity
                .as_ref()
                .unwrap()
                .structure_attribution
                .as_ref()
                .unwrap()
                .context
                .as_ref()
                .unwrap()
                .structure_pattern_geometry
                .clone()
                .unwrap();
            terminal_geometry.invalidated_at_ms = Some(now_ms);
            replace_class_triple_source_geometry(&mut terminal, terminal_geometry);
            assert!(
                profile_trigger_override_at(
                    &terminal,
                    ProfileProtectionTarget {
                        net_return_percent: -0.5,
                        reason: "initial-stop-floor",
                    },
                    now_ms,
                )
                .is_none(),
                "terminal source abstains without widening or fallback"
            );

            assert!(
                profile_trigger_override_at(
                    &valid,
                    ProfileProtectionTarget {
                        net_return_percent: -0.5,
                        reason: "initial-stop-floor",
                    },
                    now_ms + 2_001,
                )
                .is_none(),
                "stale/expired source abstains without widening or fallback"
            );

            let mut inexact = valid.clone();
            inexact.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["selected_stop_price"] =
                serde_json::json!(stop - if bullish { 0.01 } else { -0.01 });
            assert!(
                profile_trigger_override_at(
                    &inexact,
                    ProfileProtectionTarget {
                        net_return_percent: -0.5,
                        reason: "initial-stop-floor",
                    },
                    now_ms,
                )
                .is_none(),
                "inexact selected anchor abstains without fallback"
            );

            let mut over_budget = valid.clone();
            over_budget
                .initial_risk_reference
                .as_mut()
                .unwrap()
                .quote_amount = Some(gross_fill_risk * 0.99);
            assert!(
                profile_trigger_override_at(
                    &over_budget,
                    ProfileProtectionTarget {
                        net_return_percent: -0.5,
                        reason: "initial-stop-floor",
                    },
                    now_ms,
                )
                .is_none(),
                "stop outside authorized fill-risk budget abstains instead of widening risk"
            );
        }
    }

    #[test]
    fn absolute_stop_anchor_respects_fill_based_initial_risk_for_both_sides() {
        let mut long = position(2.0, "live-momentum");
        long.initial_risk_reference = Some(InitialRiskReference {
            schema_version: 1,
            quote_amount: Some(5.0),
            status: "complete".into(),
            ..InitialRiskReference::default()
        });
        assert!(absolute_stop_anchor_within_initial_risk(&long, 98.0));
        assert!(!absolute_stop_anchor_within_initial_risk(&long, 97.0));
        assert!(!absolute_stop_anchor_within_initial_risk(&long, 101.0));

        let mut short = position(-2.0, "live-momentum");
        short.initial_risk_reference = long.initial_risk_reference.clone();
        assert!(absolute_stop_anchor_within_initial_risk(&short, 102.0));
        assert!(!absolute_stop_anchor_within_initial_risk(&short, 103.0));
        assert!(!absolute_stop_anchor_within_initial_risk(&short, 99.0));
        short.initial_risk_reference.as_mut().unwrap().status = "incomplete".into();
        assert!(!absolute_stop_anchor_within_initial_risk(&short, 102.0));
    }

    #[test]
    fn selected_trailing_and_breakeven_raise_the_live_stop_floor_monotonically() {
        let mut position = position(1.0, "live-momentum");
        position.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": {
                "trailing_activation_percent":0.30,
                "trailing_distance_percent":0.10,
                "breakeven_activation_percent":0.25
            }
        }));
        position.trailing_peak_return_percent = Some(0.35);
        let trailing_target = profile_protective_barrier_target_return_percent(&position).unwrap();
        assert!((trailing_target.net_return_percent - 0.25).abs() < 1e-12);
        assert_eq!(trailing_target.reason, "trailing-stop");
        position.breakeven_protection_activated = true;
        position.strategy_decision.as_mut().unwrap()["strategy_parameters"]["trailing_distance_percent"] =
            serde_json::json!(0.50);
        let breakeven_target = profile_protective_barrier_target_return_percent(&position).unwrap();
        assert!((breakeven_target.net_return_percent - 0.0).abs() < 1e-12);
        assert_eq!(breakeven_target.reason, "breakeven-protection");
        position.strategy_decision.as_mut().unwrap()["strategy_parameters"]["trailing_distance_percent"] =
            serde_json::json!(0.10);
        position.trailing_peak_return_percent = Some(0.80);
        let raised_target = profile_protective_barrier_target_return_percent(&position).unwrap();
        assert!((raised_target.net_return_percent - 0.70).abs() < 1e-12);
        assert_eq!(raised_target.reason, "trailing-stop");
    }

    #[test]
    fn trigger_conversion_matches_net_fee_aware_long_and_short_targets() {
        let long = position(1.0, "live-momentum");
        let short = position(-1.0, "live-momentum");
        for (position, target) in [(&long, 0.0), (&short, 0.0), (&long, -0.5), (&short, -0.5)] {
            let trigger = protective_barrier_trigger_for_net_return(position, target).unwrap();
            let observed =
                net_exit_return_fraction(position, trigger, configured_taker_fee_rate()) * 100.0;
            assert!((observed - target).abs() < 1e-9, "{observed} != {target}");
            if position.quantity > 0.0 {
                assert!(trigger > 0.0);
            } else {
                assert!(trigger > 0.0);
            }
        }
    }

    #[test]
    fn trigger_adjustment_requires_a_fresh_identity_complete_paper_mark() {
        let now_ms = 10_000;
        let mut position = position(1.0, "live-momentum");
        position.price_path_last_event_quote_source_system =
            Some("paper_exchange.market_data_cache".to_owned());
        position.price_path_last_event_quote_source_epoch = Some("epoch-1".to_owned());
        position.price_path_last_event_quote_source_cursor = Some(42);
        position.price_path_last_event_quote_source_record_id =
            Some("paper-book:v1:epoch-1:BTC-USDT:42".to_owned());
        position.price_path_last_event_timestamp_ms = Some(now_ms - 1_000);

        let mark = protective_trigger_source_mark(&position, "BTC-USDT", now_ms).unwrap();
        assert_eq!(mark.source_epoch, "epoch-1");
        assert_eq!(mark.source_cursor, 42);
        assert_eq!(mark.timestamp_ms, now_ms - 1_000);

        position.price_path_last_event_quote_source_record_id =
            Some("paper-book:v1:epoch-1:ETH-USDT:42".to_owned());
        assert!(protective_trigger_source_mark(&position, "BTC-USDT", now_ms).is_none());
        position.price_path_last_event_quote_source_record_id =
            Some("paper-book:v1:epoch-1:BTC-USDT:42".to_owned());
        position.price_path_last_event_timestamp_ms = Some(now_ms - 6_000);
        assert!(protective_trigger_source_mark(&position, "BTC-USDT", now_ms).is_none());
        position.price_path_last_event_timestamp_ms = Some(now_ms + 1);
        assert!(protective_trigger_source_mark(&position, "BTC-USDT", now_ms).is_none());
    }

    #[test]
    fn trigger_adjustment_retry_identity_changes_with_the_observed_mark() {
        let first = ProtectiveTriggerSourceMark {
            source_epoch: "epoch-1".to_owned(),
            source_cursor: 42,
            source_record_id: "paper-book:v1:epoch-1:BTC-USDT:42".to_owned(),
            timestamp_ms: 9_000,
        };
        let mut next = first.clone();
        next.source_cursor = 43;
        next.source_record_id = "paper-book:v1:epoch-1:BTC-USDT:43".to_owned();
        next.timestamp_ms += 1;
        let first_id = protective_trigger_adjustment_request_id("barrier-1", 99.0, 100.0, &first);
        assert_eq!(
            protective_trigger_adjustment_request_id("barrier-1", 99.0, 100.0, &first),
            first_id
        );
        assert_ne!(
            first_id,
            protective_trigger_adjustment_request_id("barrier-1", 99.0, 100.0, &next)
        );
        next.source_epoch = "epoch-2".to_owned();
        next.source_cursor = 42;
        assert_ne!(
            first_id,
            protective_trigger_adjustment_request_id("barrier-1", 99.0, 100.0, &next)
        );
        let max_id = protective_trigger_adjustment_request_id(
            "barrier-1796202180982-123",
            99.68972972972973,
            100.63990990990992,
            &ProtectiveTriggerSourceMark {
                source_epoch: "x".repeat(256),
                source_cursor: i64::MAX as u64,
                source_record_id: "record".to_owned(),
                timestamp_ms: 9_000,
            },
        );
        assert!(max_id.len() <= 128, "request id length {}", max_id.len());
    }

    #[test]
    fn bootstrap_or_invalid_trailing_values_do_not_move_the_existing_barrier() {
        let mut position = position(1.0, "live-momentum");
        position.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": {
                "trailing_activation_percent":0.0,
                "trailing_distance_percent":0.0,
                "breakeven_activation_percent":0.0
            }
        }));
        position.trailing_peak_return_percent = Some(1.0);
        assert!(profile_protective_barrier_target_return_percent(&position).is_none());
        position.strategy_decision.as_mut().unwrap()["strategy_parameters"]["trailing_distance_percent"] =
            serde_json::json!(100.0);
        assert!(profile_protective_barrier_target_return_percent(&position).is_none());
    }
}
