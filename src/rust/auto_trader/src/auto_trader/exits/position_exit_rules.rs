#[derive(Clone, Copy)]
struct ProfitProtectionParameters {
    activation_percent: f64,
    giveback_percent: f64,
    minimum_lock_percent: f64,
}

fn rectangle_pattern_anchor_prices(
    geometry: &strategy::StructurePatternGeometry,
    direction: &str,
) -> Option<(f64, f64)> {
    if geometry.detector_id != "CLASS-RECTANGLE:v1" || !matches!(direction, "bullish" | "bearish") {
        return None;
    }
    let pivots = geometry.pivots.as_ref()?;
    let (invalidation, target, anchor) = (
        geometry.invalidation_level?,
        geometry.target_level?,
        geometry.invalidation_anchor_index?,
    );
    if pivots.len() != 4 {
        return None;
    }
    let high_low_high_low = pivots[0].1 > pivots[1].1
        && pivots[0].1 > pivots[3].1
        && pivots[2].1 > pivots[1].1
        && pivots[2].1 > pivots[3].1;
    let low_high_low_high = pivots[1].1 > pivots[0].1
        && pivots[1].1 > pivots[2].1
        && pivots[3].1 > pivots[0].1
        && pivots[3].1 > pivots[2].1;
    if high_low_high_low == low_high_low_high {
        return None;
    }
    let (highs, lows) = if high_low_high_low {
        ([0, 2], [1, 3])
    } else {
        ([1, 3], [0, 2])
    };
    let anchor_index = if direction == "bullish" {
        lows[1]
    } else {
        highs[1]
    };
    let same_price = |left: f64, right: f64| {
        (left - right).abs() <= f64::EPSILON * left.abs().max(right.abs()).max(1.0) * 8.0
    };
    if anchor != anchor_index
        || !invalidation.is_finite()
        || invalidation <= 0.0
        || !same_price(invalidation, pivots[anchor_index].1)
    {
        return None;
    }
    let at_ms = geometry.confirmed_at_ms?;
    let line_at = |indices: [usize; 2]| -> Option<f64> {
        let first = pivots[indices[0]];
        let second = pivots[indices[1]];
        let duration = second.0.checked_sub(first.0)?;
        if duration == 0 || at_ms < first.0 {
            return None;
        }
        let value =
            first.1 + (second.1 - first.1) / duration as f64 * at_ms.saturating_sub(first.0) as f64;
        (value.is_finite() && value > 0.0).then_some(value)
    };
    let upper = line_at(highs)?;
    let lower = line_at(lows)?;
    let width = upper - lower;
    if !width.is_finite() || width <= 0.0 {
        return None;
    }
    let expected_target = if direction == "bullish" {
        upper + width
    } else {
        lower - width
    };
    (expected_target.is_finite() && expected_target > 0.0 && same_price(target, expected_target))
        .then_some((invalidation, target))
}

fn structure_policy_identity(
    attribution: &strategy::StructureAttribution,
) -> Option<strategy::StructurePolicyIdentity> {
    Some(strategy::StructurePolicyIdentity {
        schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
        catalogue_id: attribution.catalogue_id.clone(),
        detector_id: attribution.detector_id.clone(),
        detector_version: attribution.detector_version.clone(),
        variant_id: attribution.variant_id.clone(),
        parameters_sha256: attribution.parameters_sha256.clone(),
        parameters: attribution.parameters.clone(),
        context: Some(attribution.context.as_ref()?.policy_scope()),
    })
}

fn thesis_failure_parameters(position: &TraderPosition) -> Option<(f64, u32, f64)> {
    let strategy = position.strategy.as_deref().and_then(Strategy::from_name)?;
    if !strategy.is_live_insight() {
        return None;
    }
    let specs = strategy.parameter_specs();
    let value = |key: StrategyParameterKey| {
        let spec = specs.iter().find(|spec| spec.key == key)?;
        let configured = position
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(|parameters| parameters.get(key.as_str()))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(spec.default);
        configured
            .is_finite()
            .then_some(configured.clamp(spec.min, spec.max))
    };
    let loss_activation = value(StrategyParameterKey::ThesisFailureLossActivationPercent)?;
    let confirmations =
        value(StrategyParameterKey::ThesisFailureConfirmationSamples)?.round() as u32;
    let minimum_signal_strength = value(StrategyParameterKey::ThesisFailureMinimumSignalStrength)?;
    Some((
        loss_activation,
        confirmations.max(1),
        minimum_signal_strength,
    ))
}

fn opposing_strategy_signal_strength(
    signals: &[Signal],
    strategy: &str,
    symbol: &str,
    position_quantity: f64,
    now_ms: u64,
) -> Option<(f64, u64)> {
    let signal = signals
        .iter()
        .filter(|signal| {
            signal.strategy.as_deref() == Some(strategy)
                && signal.symbol == symbol
                && signal.strategy_candidate
                && !signal.stale
                && signal.strength.is_finite()
                && signal.timestamp <= now_ms
                && now_ms.saturating_sub(signal.timestamp) <= MAX_SIGNAL_AGE_SECONDS * 1_000
        })
        .max_by(|left, right| {
            left.timestamp
                .cmp(&right.timestamp)
                .then_with(|| left.strength.total_cmp(&right.strength))
        })?;
    let opposes_position = if position_quantity > 0.0 {
        signal.direction == "bearish"
    } else if position_quantity < 0.0 {
        signal.direction == "bullish"
    } else {
        false
    };
    let strength = signal.strength;
    (opposes_position && strength.is_finite())
        .then_some((strength.clamp(0.0, 1.0), signal.timestamp))
}

/// Returns decision-time evidence only when a fresh, durable terminal event
/// invalidates the exact selected structure attached to this position.
/// Terminal projections are not ordinary matches, so normalize only a clone
/// through the canonical attribution validator and compare it back to the
/// immutable entry attribution before considering the terminal event.
fn structural_invalidation_evidence(
    position: &TraderPosition,
    signals: &[strategy::Signal],
    symbol: &str,
    strategy_name: &str,
    now_ms: u64,
) -> Option<serde_json::Value> {
    let lifecycle = position.lifecycle_identity.as_ref()?;
    let entry_attribution = lifecycle.structure_attribution.as_ref()?;
    if !matches!(
        entry_attribution.catalogue_id.as_str(),
        "REV-SFP"
            | "CLASS-RECTANGLE"
            | "CLASS-ASCENDING-TRIANGLE"
            | "CLASS-DESCENDING-TRIANGLE"
            | "CLASS-SYMMETRIC-TRIANGLE"
            | "CLASS-RISING-WEDGE"
            | "CLASS-FALLING-WEDGE"
            | "CLASS-TRIPLE"
    ) || position.quantity == 0.0
        || !position.quantity.is_finite()
    {
        return None;
    }
    // Only a position whose selected structural stop was revalidated from its
    // entry-time policy provenance may use a later structure event as an exit.
    let selected_stop = validated_structure_policy_anchor(position, "stop_loss", now_ms)?;
    let expected_direction = if position.quantity > 0.0 {
        "bullish"
    } else {
        "bearish"
    };
    let confirmed_at_ms = entry_attribution.context.as_ref()?.confirmed_at_ms?;

    for signal in signals {
        if signal.symbol != symbol
            || signal.strategy.as_deref() != Some(strategy_name)
            || signal.stale
            || signal.timestamp > now_ms
            || now_ms.saturating_sub(signal.timestamp) > MAX_SIGNAL_AGE_SECONDS * 1_000
        {
            continue;
        }
        for projection in &signal.candle_reversals {
            let Some(terminal) = projection.terminal_disposition.as_ref() else {
                continue;
            };
            if projection.result != "terminal_invalidated"
                || terminal.reason != strategy::TerminalStructureReason::Invalidated
                || terminal.detector_id != entry_attribution.detector_id
                || terminal.opportunity_cluster_id != entry_attribution.opportunity_cluster_id
                || terminal.event_epoch == 0
                || terminal.cursor == 0
                || projection.detector_id != entry_attribution.detector_id
                || projection.direction.as_deref() != Some(expected_direction)
                || projection.observed_at_ms != Some(terminal.source_time_ms)
                || projection
                    .invalidated_at_ms
                    .is_some_and(|timestamp| timestamp != terminal.source_time_ms)
                || terminal.source_time_ms < position.entry_timestamp_ms
                || terminal.source_time_ms < confirmed_at_ms
                || terminal.source_time_ms > signal.timestamp
            {
                continue;
            }

            let mut matched_projection = projection.clone();
            matched_projection.result = "match".to_owned();
            let Some(terminal_attribution) =
                matched_projection.source_attribution(signal.market_regime.as_deref(), None)
            else {
                continue;
            };
            if &terminal_attribution != entry_attribution {
                continue;
            }

            let policy_reference = lifecycle.structure_policy_reference.as_ref()?;
            return Some(serde_json::json!({
                "schema_version": 1,
                "status": "confirmed_invalidated",
                "catalogue_id": entry_attribution.catalogue_id,
                "detector_id": terminal.detector_id,
                "detector_version": entry_attribution.detector_version,
                "variant_id": entry_attribution.variant_id,
                "parameters_sha256": entry_attribution.parameters_sha256,
                "opportunity_cluster_id": terminal.opportunity_cluster_id,
                "source_time_ms": terminal.source_time_ms,
                "event_epoch": terminal.event_epoch,
                "cursor": terminal.cursor,
                "entry_policy_reference": policy_reference,
                "selected_stop_anchor_price": selected_stop,
                "decision_signal_timestamp_ms": signal.timestamp,
            }));
        }
    }
    None
}

/// Revalidates a selected CLASS-RECTANGLE policy from the immutable entry
/// audit and lifecycle identity before either exact anchor can affect exits
/// or protective-stop maintenance.
fn validated_rectangle_policy_anchor(
    position: &TraderPosition,
    kind: &str,
    now_ms: u64,
) -> Option<f64> {
    if !matches!(kind, "stop_loss" | "take_profit")
        || !position.quantity.is_finite()
        || position.quantity == 0.0
    {
        return None;
    }
    let provenance = position.exit_parameter_provenance.as_ref()?;
    let application = provenance.get("structure_policy_application")?;
    if application["status"].as_str() != Some("applied")
        || application["catalogue_id"].as_str() != Some("CLASS-RECTANGLE")
    {
        return None;
    }
    let profile_id = provenance["profile_id"].as_str()?;
    let profile_version = provenance["profile_version"].as_u64()?;
    let reference = serde_json::from_value::<strategy::StructurePolicyReference>(
        application["policy_reference"].clone(),
    )
    .ok()?;
    let lifecycle = position.lifecycle_identity.as_ref()?;
    if lifecycle.structure_policy_reference.as_ref() != Some(&reference)
        || !reference.matches_profile(profile_id, profile_version)
        || lifecycle.profile_id.as_deref() != Some(profile_id)
        || lifecycle.profile_version != Some(profile_version)
    {
        return None;
    }
    let attribution = lifecycle.structure_attribution.as_ref()?;
    if !attribution.is_valid()
        || attribution.catalogue_id != "CLASS-RECTANGLE"
        || attribution.detector_id != "CLASS-RECTANGLE:v1"
        || attribution.detector_version != "CLASS-RECTANGLE:v1"
        || attribution.variant_id != "default"
        || attribution.detector_id != application["detector_id"].as_str()?
        || attribution.detector_version != application["detector_version"].as_str()?
        || attribution.variant_id != application["variant_id"].as_str()?
        || attribution.parameters_sha256 != application["parameters_sha256"].as_str()?
        || attribution.opportunity_cluster_id != application["opportunity_cluster_id"].as_str()?
        || application["source_pattern_geometry"]
            != serde_json::to_value(
                attribution
                    .context
                    .as_ref()?
                    .structure_pattern_geometry
                    .as_ref()?,
            )
            .ok()?
    {
        return None;
    }
    let context = attribution.context.as_ref()?;
    if context.direction.as_deref()
        != Some(if position.quantity > 0.0 {
            "bullish"
        } else {
            "bearish"
        })
    {
        return None;
    }
    let geometry = context.structure_pattern_geometry.as_ref()?;
    if geometry.invalidated_at_ms.is_some()
        || geometry.expired_at_ms.is_some()
        || application["confirmed_at_ms"].as_u64() != geometry.confirmed_at_ms
        || application["expiry_at_ms"].as_u64() != geometry.expiry_at_ms
        || application["decision_timestamp_ms"].as_u64() != geometry.confirmed_at_ms
        || position.entry_timestamp_ms < geometry.confirmed_at_ms?
        || now_ms < geometry.confirmed_at_ms?
        || now_ms > geometry.expiry_at_ms?
    {
        return None;
    }
    let policy_as_of_ms = application["policy_as_of_ms"].as_u64()?;
    if policy_as_of_ms > now_ms.saturating_add(MAX_STRUCTURE_POLICY_CLOCK_SKEW_MS)
        || now_ms.saturating_sub(policy_as_of_ms) > MAX_STRUCTURE_POLICY_AGE_MS
        || !application["source_insight_event_id"]
            .as_str()
            .is_some_and(strategy::core::feedback::valid_source_insight_event_id)
    {
        return None;
    }
    let policy_identity = structure_policy_identity(attribution)?;
    if application["policy_identity"] != serde_json::to_value(&policy_identity).ok()? {
        return None;
    }
    let action = serde_json::from_value::<strategy::StructurePolicyAction>(
        application["selected_policy_action"].clone(),
    )
    .ok()?;
    let action_sha256 = application["action_sha256"].as_str()?;
    if !action.is_valid()
        || !action.matches_identity(&policy_identity)
        || action_sha256 != action.sha256()
        || application["stop_anchor"].as_str() != Some("pattern_invalidation")
        || application["target_anchor"].as_str() != Some("pattern_target")
        || action.stop_anchor != "pattern_invalidation"
        || action.stop_buffer_atr != 0.0
        || action.target_anchor != "pattern_target"
        || action
            .pattern_boundary
            .as_ref()
            .is_none_or(|selector| !selector.is_valid() || selector.pattern_id != "CLASS-RECTANGLE")
    {
        return None;
    }
    let (stop_price, target_price) =
        rectangle_pattern_anchor_prices(geometry, context.direction.as_deref()?)?;
    let stop_source = "validated_class_rectangle_structure_policy";
    if provenance["stop_loss"]["source"].as_str() != Some(stop_source)
        || provenance["take_profit"]["source"].as_str() != Some(stop_source)
        || !same_exit_price(
            provenance["stop_loss"]["absolute_anchor_price"].as_f64()?,
            stop_price,
        )
        || !same_exit_price(
            provenance["take_profit"]["absolute_anchor_price"].as_f64()?,
            target_price,
        )
        || !same_exit_price(application["selected_stop_price"].as_f64()?, stop_price)
        || !same_exit_price(application["selected_target_price"].as_f64()?, target_price)
    {
        return None;
    }
    let average_entry = position.average_entry_price;
    let side_valid = average_entry.is_finite()
        && average_entry > 0.0
        && if position.quantity > 0.0 {
            stop_price < average_entry && target_price > average_entry
        } else {
            stop_price > average_entry && target_price < average_entry
        };
    if !side_valid || !absolute_stop_anchor_within_initial_risk(position, stop_price) {
        return None;
    }
    Some(if kind == "stop_loss" {
        stop_price
    } else {
        target_price
    })
}

fn same_exit_price(left: f64, right: f64) -> bool {
    left.is_finite()
        && right.is_finite()
        && (left - right).abs() <= f64::EPSILON * left.abs().max(right.abs()).max(1.0) * 8.0
}

pub(super) fn validated_structure_policy_anchor(
    position: &TraderPosition,
    kind: &str,
    now_ms: u64,
) -> Option<f64> {
    match position
        .exit_parameter_provenance
        .as_ref()
        .and_then(|provenance| provenance["structure_policy_application"]["catalogue_id"].as_str())
    {
        Some("CLASS-RECTANGLE")
        | Some("CLASS-ASCENDING-TRIANGLE")
        | Some("CLASS-DESCENDING-TRIANGLE")
        | Some("CLASS-SYMMETRIC-TRIANGLE")
        | Some("CLASS-RISING-WEDGE")
        | Some("CLASS-FALLING-WEDGE")
        | Some("CLASS-TRIPLE") => validated_pattern_policy_anchor(position, kind, now_ms),
        _ => validated_rev_sfp_policy_anchor(position, kind),
    }
}

fn structural_policy_source(catalogue_id: &str) -> Option<&'static str> {
    Some(match catalogue_id {
        "CLASS-RECTANGLE" => "validated_class_rectangle_structure_policy",
        "CLASS-ASCENDING-TRIANGLE" => "validated_class_ascending_triangle_structure_policy",
        "CLASS-DESCENDING-TRIANGLE" => "validated_class_descending_triangle_structure_policy",
        "CLASS-SYMMETRIC-TRIANGLE" => "validated_class_symmetric_triangle_structure_policy",
        "CLASS-RISING-WEDGE" => "validated_class_rising_wedge_structure_policy",
        "CLASS-FALLING-WEDGE" => "validated_class_falling_wedge_structure_policy",
        "CLASS-TRIPLE" => "validated_class_triple_structure_policy",
        _ => return None,
    })
}

fn validated_pattern_policy_anchor(
    position: &TraderPosition,
    kind: &str,
    now_ms: u64,
) -> Option<f64> {
    if (kind != "stop_loss" && kind != "take_profit")
        || !position.quantity.is_finite()
        || position.quantity == 0.0
    {
        return None;
    }
    let provenance = position.exit_parameter_provenance.as_ref()?;
    let application = provenance.get("structure_policy_application")?;
    let catalogue = application["catalogue_id"].as_str()?;
    let expected_source = structural_policy_source(catalogue)?;
    if application["status"].as_str() != Some("applied") {
        return None;
    }
    if catalogue == "CLASS-RECTANGLE" {
        return validated_rectangle_policy_anchor(position, kind, now_ms);
    }
    let profile_id = provenance["profile_id"].as_str()?;
    let profile_version = provenance["profile_version"].as_u64()?;
    let reference = serde_json::from_value::<strategy::StructurePolicyReference>(
        application["policy_reference"].clone(),
    )
    .ok()?;
    let lifecycle = position.lifecycle_identity.as_ref()?;
    if lifecycle.structure_policy_reference.as_ref() != Some(&reference)
        || !reference.matches_profile(profile_id, profile_version)
        || lifecycle.profile_id.as_deref() != Some(profile_id)
        || lifecycle.profile_version != Some(profile_version)
    {
        return None;
    }
    let attribution = lifecycle.structure_attribution.as_ref()?;
    let detector = format!("{catalogue}:v1");
    if !attribution.is_valid()
        || attribution.catalogue_id != catalogue
        || attribution.detector_id != detector
        || attribution.detector_version != detector
        || attribution.variant_id != "default"
        || attribution.detector_id != application["detector_id"].as_str()?
        || attribution.detector_version != application["detector_version"].as_str()?
        || attribution.variant_id != application["variant_id"].as_str()?
        || attribution.parameters_sha256 != application["parameters_sha256"].as_str()?
        || attribution.opportunity_cluster_id != application["opportunity_cluster_id"].as_str()?
        || application["source_pattern_geometry"]
            != serde_json::to_value(
                attribution
                    .context
                    .as_ref()?
                    .structure_pattern_geometry
                    .as_ref()?,
            )
            .ok()?
    {
        return None;
    }
    let context = attribution.context.as_ref()?;
    let direction = context.direction.as_deref()?;
    if context.direction.as_deref()
        != Some(if position.quantity > 0.0 {
            "bullish"
        } else {
            "bearish"
        })
    {
        return None;
    }
    let geometry = context.structure_pattern_geometry.as_ref()?;
    let confirmed = geometry.confirmed_at_ms?;
    let expiry = geometry.expiry_at_ms?;
    if geometry.detector_id != detector
        || geometry.invalidated_at_ms.is_some()
        || geometry.expired_at_ms.is_some()
        || application["confirmed_at_ms"].as_u64() != Some(confirmed)
        || application["expiry_at_ms"].as_u64() != Some(expiry)
        || application["decision_timestamp_ms"].as_u64() != Some(confirmed)
        || position.entry_timestamp_ms < confirmed
        || now_ms < confirmed
        || now_ms > expiry
    {
        return None;
    }
    let policy_as_of = application["policy_as_of_ms"].as_u64()?;
    if policy_as_of > now_ms.saturating_add(MAX_STRUCTURE_POLICY_CLOCK_SKEW_MS)
        || now_ms.saturating_sub(policy_as_of) > MAX_STRUCTURE_POLICY_AGE_MS
        || !application["source_insight_event_id"]
            .as_str()
            .is_some_and(strategy::core::feedback::valid_source_insight_event_id)
    {
        return None;
    }
    let identity = structure_policy_identity(attribution)?;
    if application["policy_identity"] != serde_json::to_value(&identity).ok()? {
        return None;
    }
    let action = serde_json::from_value::<strategy::StructurePolicyAction>(
        application["selected_policy_action"].clone(),
    )
    .ok()?;
    let selector = action.pattern_boundary.as_ref()?;
    if !action.is_valid()
        || !action.matches_identity(&identity)
        || application["action_sha256"].as_str()? != action.sha256()
        || action.stop_anchor != "pattern_invalidation"
        || action.stop_buffer_atr != 0.0
        || action.target_anchor != "pattern_target"
        || application["stop_anchor"].as_str() != Some("pattern_invalidation")
        || application["target_anchor"].as_str() != Some("pattern_target")
        || !selector.is_valid()
        || selector.pattern_id != catalogue
    {
        return None;
    }
    let stop = geometry.invalidation_level?;
    let target = geometry.target_level?;
    let entry = position.average_entry_price;
    let levels_valid = stop.is_finite()
        && target.is_finite()
        && entry.is_finite()
        && stop > 0.0
        && target > 0.0
        && entry > 0.0
        && if direction == "bullish" {
            stop < entry && target > entry
        } else {
            stop > entry && target < entry
        };
    if !levels_valid
        || provenance["stop_loss"]["source"].as_str() != Some(expected_source)
        || provenance["take_profit"]["source"].as_str() != Some(expected_source)
        || !same_exit_price(
            provenance["stop_loss"]["absolute_anchor_price"].as_f64()?,
            stop,
        )
        || !same_exit_price(
            provenance["take_profit"]["absolute_anchor_price"].as_f64()?,
            target,
        )
        || !same_exit_price(application["selected_stop_price"].as_f64()?, stop)
        || !same_exit_price(application["selected_target_price"].as_f64()?, target)
    {
        return None;
    }
    Some(if kind == "stop_loss" { stop } else { target })
}

fn select_position_exit_reason(
    existing_reason: Option<&'static str>,
    has_structural_invalidation: bool,
) -> Option<&'static str> {
    existing_reason.or_else(|| has_structural_invalidation.then_some("structural-invalidation"))
}

fn threshold_profit_exits_enabled(position: &TraderPosition) -> bool {
    !position
        .strategy
        .as_deref()
        .and_then(Strategy::from_name)
        .is_some_and(Strategy::is_live_insight)
}

fn position_strategy_parameters(position: &TraderPosition) -> BTreeMap<String, f64> {
    position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_parameters"))
        .and_then(serde_json::Value::as_object)
        .map(|values| {
            values
                .iter()
                .filter_map(|(key, value)| value.as_f64().map(|value| (key.clone(), value)))
                .collect()
        })
        .unwrap_or_default()
}

fn position_take_profit_candidate(
    position: &TraderPosition,
    global_fallback_percent: f64,
) -> (f64, &'static str) {
    let provenance_source = position
        .exit_parameter_provenance
        .as_ref()
        .and_then(|provenance| provenance["take_profit"]["source"].as_str());
    if let Some(target) = position
        .take_profit_percent
        .filter(|target| target.is_finite())
    {
        (
            target,
            match provenance_source {
                Some("validated_exit_policy") => "validated_exit_policy",
                Some("learned_strategy_profile") => "learned_strategy_profile",
                Some("strategy_default_profile") => "strategy_default_profile",
                Some("configured_profile_override") => "configured_profile_override",
                Some("contextual_stop_overlay") => "contextual_profile_overlay",
                Some(_) => "persisted_position_parameter",
                None => "unknown_position_parameter",
            },
        )
    } else if let Some(target) = position
        .horizon_take_profit_percent
        .filter(|target| target.is_finite())
    {
        (
            target,
            match provenance_source {
                Some("validated_exit_policy") => "validated_exit_policy",
                Some("learned_strategy_profile") => "learned_strategy_profile",
                Some("strategy_default_profile") => "strategy_default_profile",
                Some("configured_profile_override") => "configured_profile_override",
                Some(_) => "persisted_horizon_parameter",
                None => "unknown_horizon_parameter",
            },
        )
    } else {
        (global_fallback_percent, "global_fallback")
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MaximumHoldStatus {
    status: &'static str,
    source: &'static str,
    maximum_hold_days: Option<f64>,
    maximum_hold_ms: Option<u64>,
    age_ms: Option<u64>,
    expired: bool,
}

fn maximum_hold_status(position: &TraderPosition, now_ms: u64) -> MaximumHoldStatus {
    let Some(strategy) = position.strategy.as_deref().and_then(Strategy::from_name) else {
        return MaximumHoldStatus {
            status: "not_applicable",
            source: "none",
            maximum_hold_days: None,
            maximum_hold_ms: None,
            age_ms: None,
            expired: false,
        };
    };
    let specs = strategy.parameter_specs();
    let Some(spec) = specs
        .iter()
        .find(|spec| spec.key == StrategyParameterKey::MaximumHoldDays)
    else {
        return MaximumHoldStatus {
            status: "not_applicable",
            source: "none",
            maximum_hold_days: None,
            maximum_hold_ms: None,
            age_ms: None,
            expired: false,
        };
    };
    let configured = position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_parameters"))
        .and_then(|parameters| parameters.get(spec.key.as_str()));
    let (days, source) = match configured {
        Some(value) => {
            let Some(days) = value.as_f64() else {
                return MaximumHoldStatus {
                    status: "invalid_profile_parameter",
                    source: "entry_profile",
                    maximum_hold_days: None,
                    maximum_hold_ms: None,
                    age_ms: None,
                    expired: false,
                };
            };
            (days, "entry_profile")
        }
        None => (spec.default, "catalog_default"),
    };
    if !days.is_finite() || days < spec.min || days > spec.max {
        return MaximumHoldStatus {
            status: "invalid_profile_parameter",
            source,
            maximum_hold_days: Some(days),
            maximum_hold_ms: None,
            age_ms: None,
            expired: false,
        };
    }
    let maximum_hold_ms = (days * 86_400_000.0).ceil() as u64;
    if maximum_hold_ms == 0 || position.entry_timestamp_ms == 0 {
        return MaximumHoldStatus {
            status: "unknown_entry_timestamp",
            source,
            maximum_hold_days: Some(days),
            maximum_hold_ms: Some(maximum_hold_ms),
            age_ms: None,
            expired: false,
        };
    }
    if position.entry_timestamp_ms > now_ms {
        return MaximumHoldStatus {
            status: "invalid_entry_timestamp",
            source,
            maximum_hold_days: Some(days),
            maximum_hold_ms: Some(maximum_hold_ms),
            age_ms: None,
            expired: false,
        };
    }
    let age_ms = now_ms.saturating_sub(position.entry_timestamp_ms);
    let expired = age_ms >= maximum_hold_ms;
    MaximumHoldStatus {
        status: if expired { "expired" } else { "within_limit" },
        source,
        maximum_hold_days: Some(days),
        maximum_hold_ms: Some(maximum_hold_ms),
        age_ms: Some(age_ms),
        expired,
    }
}

fn position_exit_reason(
    strategy_disabled: bool,
    thesis_failure_confirmed: bool,
    research_exit: bool,
    strategy_rebalance: bool,
    signal_managed_strategy: bool,
    immediate_exit_return_fraction: f64,
    stop_loss_percent: f64,
    profit_protection_exit: bool,
    trailing_stop_exit: bool,
    breakeven_exit: bool,
    maximum_hold_expired: bool,
    profit_exit_return_fraction: f64,
    take_profit_percent: f64,
) -> Option<&'static str> {
    if strategy_disabled {
        Some("strategy-disabled")
    } else if thesis_failure_confirmed {
        Some("thesis-failure")
    } else if research_exit {
        Some("research-regime-exit")
    } else if strategy_rebalance {
        Some("strategy-monthly-rebalance")
    } else if trailing_stop_exit {
        Some("trailing-stop")
    } else if breakeven_exit {
        Some("breakeven-protection")
    } else if signal_managed_strategy {
        maximum_hold_expired.then_some("maximum-hold")
    } else if immediate_exit_return_fraction <= -stop_loss_percent / 100.0 {
        Some("stop-loss")
    } else if profit_protection_exit {
        Some("profit-protection")
    } else if maximum_hold_expired {
        Some("maximum-hold")
    } else if profit_exit_return_fraction >= take_profit_percent / 100.0 {
        Some("take-profit")
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ProfileExitProtectionState {
    trailing_peak_return_percent: Option<f64>,
    breakeven_activated: bool,
    trailing_stop_exit: bool,
    breakeven_exit: bool,
}

fn profile_exit_parameter(position: &TraderPosition, key: &str) -> Option<f64> {
    let strategy = position.strategy.as_deref().and_then(Strategy::from_name)?;
    let spec = strategy
        .parameter_specs()
        .into_iter()
        .find(|spec| spec.key.as_str() == key)?;
    let value = position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_parameters"))
        .and_then(|parameters| parameters.get(key))
        .and_then(serde_json::Value::as_f64)?;
    (value.is_finite() && value >= spec.min && value <= spec.max).then_some(value)
}

fn profile_exit_protection_state(
    position: &TraderPosition,
    current_net_return_percent: f64,
) -> ProfileExitProtectionState {
    let trailing_activation = profile_exit_parameter(position, "trailing_activation_percent")
        .filter(|activation| *activation > 0.0);
    let trailing_distance = profile_exit_parameter(position, "trailing_distance_percent")
        .filter(|distance| *distance > 0.0);
    let breakeven_activation = profile_exit_parameter(position, "breakeven_activation_percent")
        .filter(|activation| *activation > 0.0);
    let trailing_enabled = trailing_activation.is_some() && trailing_distance.is_some();
    if !trailing_enabled && breakeven_activation.is_none() {
        return ProfileExitProtectionState {
            trailing_peak_return_percent: position.trailing_peak_return_percent,
            breakeven_activated: position.breakeven_protection_activated,
            ..ProfileExitProtectionState::default()
        };
    }

    let peak = [
        position.trailing_peak_return_percent,
        Some(current_net_return_percent).filter(|value| value.is_finite()),
    ]
    .into_iter()
    .flatten()
    .max_by(f64::total_cmp);

    let breakeven_activated = position.breakeven_protection_activated
        || breakeven_activation
            .is_some_and(|activation| peak.is_some_and(|peak| peak >= activation));
    let trailing_stop_exit = trailing_enabled
        && trailing_activation
            .zip(trailing_distance)
            .is_some_and(|(activation, distance)| {
                peak.is_some_and(|peak| {
                    peak >= activation && current_net_return_percent <= peak - distance
                })
            });
    ProfileExitProtectionState {
        trailing_peak_return_percent: if trailing_enabled {
            peak
        } else {
            position.trailing_peak_return_percent
        },
        breakeven_activated,
        trailing_stop_exit,
        breakeven_exit: breakeven_activated && current_net_return_percent <= 0.0,
    }
}

fn position_uses_learned_exit_policy(position: &TraderPosition) -> bool {
    position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("learned_exit_protection_policy"))
        .is_some_and(serde_json::Value::is_object)
}

fn next_thesis_failure_confirmation(
    current_count: u32,
    last_signal_timestamp_ms: u64,
    signal_timestamp_ms: Option<u64>,
    invalidated: bool,
    required: u32,
) -> (u32, u64) {
    let Some(signal_timestamp_ms) = signal_timestamp_ms.filter(|timestamp| *timestamp > 0) else {
        return (0, 0);
    };
    if !invalidated {
        return (0, 0);
    }
    if signal_timestamp_ms <= last_signal_timestamp_ms {
        return (current_count.min(required), last_signal_timestamp_ms);
    }
    (
        current_count.saturating_add(1).min(required),
        signal_timestamp_ms,
    )
}

fn profit_protection_parameters(position: &TraderPosition) -> ProfitProtectionParameters {
    let strategy_parameters = position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_parameters"));
    let parameter = |key: &str, legacy_key: &str, default: f64| {
        strategy_parameters
            .and_then(|parameters| parameters.get(key).or_else(|| parameters.get(legacy_key)))
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite())
            .unwrap_or(default)
    };
    let activation_percent = parameter(
        "profit_protection_activation_percent",
        "scout_profit_activation_percent",
        DEFAULT_PROFIT_PROTECTION_ACTIVATION_PERCENT,
    )
    .clamp(0.10, 0.50);
    ProfitProtectionParameters {
        activation_percent,
        giveback_percent: parameter(
            "profit_protection_giveback_percent",
            "scout_profit_giveback_percent",
            DEFAULT_PROFIT_PROTECTION_GIVEBACK_PERCENT,
        )
        .clamp(0.05, 0.30),
        minimum_lock_percent: parameter(
            "profit_protection_minimum_lock_percent",
            "scout_profit_minimum_lock_percent",
            DEFAULT_PROFIT_PROTECTION_MINIMUM_LOCK_PERCENT,
        )
        .clamp(0.0, 0.20)
        .min(activation_percent),
    }
}

fn position_exit_fee_rate(position: &TraderPosition, profit_exit: bool) -> f64 {
    if position.exploratory && profit_exit {
        configured_maker_fee_rate()
    } else {
        configured_taker_fee_rate()
    }
}

/// Projects the net-return PP activation threshold to an executable price.
/// Keep the same maker/taker fee basis used by `profit_protection_state`.
fn profit_protection_activation_price(position: &TraderPosition) -> Option<f64> {
    let protection = position
        .exit_parameter_provenance
        .as_ref()?
        .get("profit_protection")?;
    let source = protection.get("source")?.as_str()?;
    if source.trim().is_empty() {
        return None;
    }
    let sourced_activation = protection.get("activation_percent")?.as_f64()?;
    if !sourced_activation.is_finite() || sourced_activation <= 0.0 {
        return None;
    }

    let activation_percent = profit_protection_parameters(position).activation_percent;
    if (activation_percent - sourced_activation).abs() > 1e-9 {
        return None;
    }
    let quantity = position.quantity.abs();
    let direction = position.quantity.signum();
    let entry_price = position.average_entry_price;
    let entry_notional = quantity * entry_price;
    let exit_fee_rate = position_exit_fee_rate(position, true);
    let denominator = quantity * (direction - exit_fee_rate);
    if !quantity.is_finite()
        || quantity <= 0.0
        || !direction.is_finite()
        || !entry_price.is_finite()
        || entry_price <= 0.0
        || !entry_notional.is_finite()
        || !position.entry_fees.is_finite()
        || !exit_fee_rate.is_finite()
        || exit_fee_rate < 0.0
        || exit_fee_rate >= 1.0
        || !denominator.is_finite()
        || denominator.abs() <= f64::EPSILON
    {
        return None;
    }
    let target_net_return = entry_notional * activation_percent / 100.0;
    let price = (target_net_return + position.entry_fees + direction * quantity * entry_price)
        / denominator;
    (price.is_finite() && price > 0.0).then_some(price)
}

fn net_exit_return_fraction(position: &TraderPosition, exit_price: f64, exit_fee_rate: f64) -> f64 {
    let entry_notional = position.quantity.abs() * position.average_entry_price;
    if !entry_notional.is_finite() || entry_notional <= 0.0 {
        return 0.0;
    }
    let gross_open_pnl = (exit_price - position.average_entry_price) * position.quantity;
    let exit_fees = position.quantity.abs() * exit_price * exit_fee_rate;
    (gross_open_pnl - position.entry_fees - exit_fees) / entry_notional
}

fn profit_protection_state(
    position: &TraderPosition,
    current_return_percent: f64,
    parameters: ProfitProtectionParameters,
) -> (Option<f64>, bool) {
    let long = position.quantity > 0.0;
    let mut peak = position.profit_protection_peak_return_percent;
    let fee_rate = position_exit_fee_rate(position, true);
    let mut crossed_floor = false;

    if current_return_percent >= parameters.activation_percent {
        peak = Some(peak.map_or(current_return_percent, |prior| {
            prior.max(current_return_percent)
        }));
    }
    if peak.is_some_and(|high| {
        current_return_percent
            <= (high - parameters.giveback_percent).max(parameters.minimum_lock_percent)
    }) {
        crossed_floor = true;
    }
    (peak, crossed_floor)
}

fn position_exit_order_matches_position(
    order: &TraderOrder,
    symbol: &str,
    canonical_strategy: &str,
    position: &TraderPosition,
) -> bool {
    order.symbol == symbol
        && order.strategy.as_deref() == Some(canonical_strategy)
        && order.purpose != "signal"
        && (position.scout_arm_position_key.is_none()
            || order.decision_id == position.entry_decision_id)
}

fn immutable_candidate_configuration_snapshot(
    position: &TraderPosition,
) -> Option<(
    strategy::CandidateConfigurationIdentity,
    strategy::StrategyConfiguration,
)> {
    let snapshot = position.candidate_configuration_snapshot.as_ref()?;
    let identity: strategy::CandidateConfigurationIdentity =
        serde_json::from_value(snapshot.get("identity")?.clone()).ok()?;
    let configuration: strategy::StrategyConfiguration =
        serde_json::from_value(snapshot.get("configuration")?.clone()).ok()?;
    let content_hash = configuration.content_hash().ok()?;
    (identity.candidate_id == configuration.candidate_id
        && identity.configuration_version == configuration.configuration_version
        && identity.content_hash == content_hash)
        .then_some((identity, configuration))
}

async fn evaluate_configured_candidate_position_exit(
    state: &AutoTraderState,
    symbol: &str,
    position: &TraderPosition,
    evaluation_time_ms: u64,
) -> Option<strategy::CandidateExitDecision> {
    let Some((identity, configuration)) = immutable_candidate_configuration_snapshot(position)
    else {
        return None;
    };
    if !configuration.market.symbols.iter().any(|allowed| {
        strategy::canonical_autotrader_symbol(allowed) == Some(symbol)
    }) {
        return None;
    }
    let uses_signal_invalidation = configuration
        .exits
        .ordered_rules
        .iter()
        .any(|rule| rule.component == strategy::ExitComponent::SignalInvalidation);
    let mut market_data = strategy::CandidateMarketData::default();
    let mut required_symbols = BTreeMap::<String, BTreeSet<String>>::new();
    let primary_symbol = [symbol.to_owned()];
    let candidate_symbols = configuration
        .market
        .symbols
        .iter()
        .chain(configuration.market.reference_markets.iter());
    let symbols = if uses_signal_invalidation {
        candidate_symbols.map(String::as_str).collect::<BTreeSet<_>>()
    } else {
        primary_symbol.iter().map(String::as_str).collect()
    };
    for configured_symbol in symbols {
        let canonical = match configuration.source {
            strategy::CandidateSource::QeprFrozen => {
                strategy::canonical_qepr_candle_symbol(configured_symbol)
            }
            _ => strategy::canonical_autotrader_symbol(configured_symbol),
        };
        if let Some(canonical) = canonical {
            required_symbols
                .entry(canonical.to_owned())
                .or_default()
                .insert(configured_symbol.to_owned());
        }
    }
    let mut required_timeframes = BTreeSet::from([configuration.market.signal_timeframe.clone()]);
    if uses_signal_invalidation {
        let invalidation = configuration
            .exits
            .signal_invalidation_condition
            .as_ref()
            .unwrap_or(&configuration.entry);
        configured_exit_condition_timeframes(invalidation, &mut required_timeframes);
    }
    let mut held_bars = None;
    for timeframe in required_timeframes {
        let symbols = required_symbols.keys().cloned().collect::<Vec<_>>();
        let series = match crate::service_rpc::configured_candidate_candle_series(
            &symbols,
            &timeframe,
            1_000,
            evaluation_time_ms,
        )
        .await
        {
            Ok(series) => series,
            Err(error) => {
                crate::service_log!(
                    "WARN",
                    "Skipping configured candidate exit for {symbol}: completed candle source unavailable timeframe={timeframe} ({error})"
                );
                return None;
            }
        };
        for item in series {
            let Some(aliases) = required_symbols.get(&item.symbol) else {
                crate::service_log!(
                    "WARN",
                    "Configured candidate exit response skipped unexpected symbol={} timeframe={}",
                    item.symbol,
                    item.timeframe
                );
                continue;
            };
            if item.symbol == symbol && item.timeframe == configuration.market.signal_timeframe {
                held_bars = Some(
                    item.candles
                        .iter()
                        .filter(|candle| candle.open_time_ms >= position.entry_timestamp_ms)
                        .count()
                        .min(u32::MAX as usize) as u32,
                );
            }
            market_data.insert(
                item.symbol.clone(),
                item.timeframe.clone(),
                item.candles.clone(),
            );
            for alias in aliases {
                market_data.insert(alias.clone(), item.timeframe.clone(), item.candles.clone());
            }
        }
    }
    let Some(held_bars) = held_bars else {
        return None;
    };
    let snapshot = strategy::CandidatePositionSnapshot {
        identity,
        symbol: symbol.to_owned(),
        direction: if position.quantity >= 0.0 {
            strategy::TradeDirection::Long
        } else {
            strategy::TradeDirection::Short
        },
        entry_price: position.average_entry_price,
        entry_time_ms: position.entry_timestamp_ms,
        entry_atr: None,
        held_bars,
    };
    match strategy::evaluate_candidate_exit(
        &configuration,
        &market_data,
        &snapshot,
        evaluation_time_ms,
    ) {
        Ok(exit) => exit,
        Err(error) => {
            crate::service_log!(
                "WARN",
                "Configured candidate exit evaluation failed closed for {symbol}: {error:?}"
            );
            None
        }
    }
}

fn configured_exit_condition_timeframes(
    expression: &strategy::ConditionExpression,
    timeframes: &mut BTreeSet<String>,
) {
    match expression {
        strategy::ConditionExpression::All(conditions)
        | strategy::ConditionExpression::Any(conditions) => {
            for condition in conditions {
                configured_exit_condition_timeframes(condition, timeframes);
            }
        }
        strategy::ConditionExpression::Not(condition)
        | strategy::ConditionExpression::RisingEdge(condition) => {
            configured_exit_condition_timeframes(condition, timeframes);
        }
        strategy::ConditionExpression::Component(component) => {
            if component.component == strategy::StrategyComponent::HigherTimeframeTrend {
                if let Some(strategy::ComponentParameter::Text(timeframe)) =
                    component.parameters.get("timeframe")
                {
                    timeframes.insert(timeframe.clone());
                }
            }
        }
    }
}

async fn evaluate_position_exit(
    state: &AutoTraderState,
    symbol: String,
    strategy_key: String,
    mut position: TraderPosition,
    inputs_by_symbol: &mut BTreeMap<String, serde_json::Value>,
) -> Result<Option<CycleResult>, (StatusCode, String)> {
    let canonical_strategy_key = position
        .strategy
        .as_deref()
        .unwrap_or_else(|| canonical_strategy_from_position_key(&strategy_key))
        .to_owned();
    let position_is_current = {
        let settings = state.settings.lock().await;
        let already_exiting = settings.orders.iter().any(|order| {
            position_exit_order_matches_position(order, &symbol, &canonical_strategy_key, &position)
                && matches!(
                    order.status.as_str(),
                    "submitting" | "accepted" | "resting" | "partially_filled"
                )
        });
        !already_exiting
            && settings
                .strategy_positions
                .get(&symbol)
                .and_then(|lots| lots.get(&strategy_key))
                .is_some_and(|current| {
                    (current.quantity - position.quantity).abs() <= 1e-12
                        && (current.average_entry_price - position.average_entry_price).abs()
                            <= 1e-12
                })
    };
    if !position_is_current {
        return Ok(None);
    }
    let Some(inputs) = inputs_by_symbol.get(&symbol).cloned() else {
        return Ok(None);
    };
    let market = inputs;
    let bid = market["bid"].as_f64();
    let ask = market["ask"].as_f64();
    let Some((bid, ask)) = bid
        .zip(ask)
        .filter(|(bid, ask)| bid.is_finite() && ask.is_finite() && *bid > 0.0 && *ask >= *bid)
    else {
        return Ok(None);
    };
    let observed_at = state.now_ms();
    // QEPR positions carry the exact approved configuration captured at entry.
    // Evaluate its ordered exit policy from completed FeedHandlers candles;
    // a rollback cannot rewrite risk/exit semantics for an already-open lot.
    let configured_candidate_exit =
        evaluate_configured_candidate_position_exit(state, &symbol, &position, observed_at).await;
    let source_updated_at_ms = market["updated_at_ms"].as_u64();
    let freshness_contract_version = market["symbol_freshness"]["contract_version"]
        .as_u64()
        .and_then(|version| u16::try_from(version).ok());
    let freshness_max_age_ms = market["symbol_freshness"]["max_age_ms"].as_u64();
    let quote_source_system = market["source_system"].as_str().map(str::to_owned);
    let quote_source_epoch = market["source_epoch"].as_str().map(str::to_owned);
    let quote_source_cursor = market["source_cursor"].as_u64();
    let quote_source_record_id = market["source_record_id"].as_str().map(str::to_owned);
    let source_fresh = match (
        freshness_contract_version,
        market["symbol_freshness"]["state"].as_str(),
        source_updated_at_ms,
        freshness_max_age_ms,
    ) {
        (Some(1), Some("fresh"), Some(updated_at), Some(max_age)) => Some(
            market["symbol"].as_str() == Some(symbol.as_str())
                && updated_at <= observed_at
                && observed_at - updated_at <= max_age,
        ),
        (Some(1), _, _, _) => Some(false),
        _ => None,
    };
    let path_quote_timestamp_ms =
        source_updated_at_ms.filter(|timestamp| *timestamp > 0 && *timestamp <= observed_at);
    {
        let mut settings = state.settings.lock().await;
        if let Some(current) = settings
            .strategy_positions
            .get_mut(&symbol)
            .and_then(|lots| lots.get_mut(&strategy_key))
        {
            let path_update = if let Some(path_timestamp_ms) = path_quote_timestamp_ms {
                record_running_excursion_mark(
                    current,
                    path_timestamp_ms,
                    bid,
                    ask,
                    source_updated_at_ms,
                    freshness_contract_version,
                    freshness_max_age_ms,
                    source_fresh,
                    quote_source_system.as_deref(),
                    quote_source_epoch.as_deref(),
                    quote_source_cursor,
                    quote_source_record_id.as_deref(),
                    None,
                )
            } else {
                current.excursion_continuity_complete = false;
                ExcursionMarkUpdate {
                    changed: true,
                    new_source_event: false,
                }
            };
            position.running_mfe_percent = current.running_mfe_percent;
            position.running_mae_percent = current.running_mae_percent;
            position.excursion_continuity_complete = current.excursion_continuity_complete;
            position.last_mark_timestamp_ms = current.last_mark_timestamp_ms;
            if path_update.changed {
                request_running_excursion_persist_if_due(state)?;
            }
        }
    }
    let is_long = position.quantity > 0.0;
    let exit_price = if is_long { bid } else { ask };
    let immediate_exit_fee_rate = position_exit_fee_rate(&position, false);
    let immediate_exit_return_fraction =
        net_exit_return_fraction(&position, exit_price, immediate_exit_fee_rate);
    let profit_exit_fee_rate = position_exit_fee_rate(&position, true);
    let profit_exit_return_fraction =
        net_exit_return_fraction(&position, exit_price, profit_exit_fee_rate);
    let (stop_loss_percent, configured_take_profit_percent, closed_trade_returns) = {
        let settings = state.settings.lock().await;
        (
            settings.stop_loss_percent,
            settings.take_profit_percent,
            closed_trade_learning_returns(&settings),
        )
    };
    let stop_loss_percent = position.stop_loss_percent.unwrap_or(stop_loss_percent);
    let structural_take_profit = validated_structure_policy_anchor(
        &position,
        "take_profit",
        observed_at,
    )
    .and_then(|target_price| {
        let source = match position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|provenance| {
                provenance["structure_policy_application"]["catalogue_id"].as_str()
            }) {
            Some("REV-SFP") => "validated_rev_sfp_structure_policy",
            Some("REV-123") => "validated_rev_123_structure_policy",
            Some("CLASS-RECTANGLE") => "validated_class_rectangle_structure_policy",
            Some("CLASS-ASCENDING-TRIANGLE") => {
                "validated_class_ascending_triangle_structure_policy"
            }
            Some("CLASS-DESCENDING-TRIANGLE") => {
                "validated_class_descending_triangle_structure_policy"
            }
            Some("CLASS-SYMMETRIC-TRIANGLE") => {
                "validated_class_symmetric_triangle_structure_policy"
            }
            Some("CLASS-RISING-WEDGE") => "validated_class_rising_wedge_structure_policy",
            Some("CLASS-FALLING-WEDGE") => "validated_class_falling_wedge_structure_policy",
            Some("CLASS-TRIPLE") => "validated_class_triple_structure_policy",
            _ => return None,
        };
        let target_percent =
            net_exit_return_fraction(&position, target_price, profit_exit_fee_rate) * 100.0;
        target_percent
            .is_finite()
            .then_some((target_percent, source))
    });
    let (fallback_take_profit_percent, fallback_take_profit_source) =
        position_take_profit_candidate(&position, configured_take_profit_percent);
    let (take_profit_percent, take_profit_source, structural_policy_target) =
        if let Some((target_percent, source)) = structural_take_profit {
            (target_percent, source, true)
        } else {
            (
                fallback_take_profit_percent,
                fallback_take_profit_source,
                false,
            )
        };
    let learned_exit_policy = position_uses_learned_exit_policy(&position);
    let take_profit_percent = if learned_exit_policy || structural_policy_target {
        take_profit_percent
    } else {
        confidence_adjusted_take_profit_percent(
            &closed_trade_returns,
            take_profit_percent,
            stop_loss_percent,
        )
    };
    let take_profit_percent = if learned_exit_policy || structural_policy_target {
        take_profit_percent
    } else {
        age_adjusted_take_profit_percent(
            position.strategy.as_deref(),
            position.entry_timestamp_ms,
            observed_at,
            take_profit_percent,
        )
    };
    let protection_parameters = profit_protection_parameters(&position);
    let immediate_net_return_percent = immediate_exit_return_fraction * 100.0;
    let profit_exit_net_return_percent = profit_exit_return_fraction * 100.0;
    let previous_protection_peak = position.profit_protection_peak_return_percent;
    let (protection_peak, profit_protection_exit) = profit_protection_state(
        &position,
        profit_exit_net_return_percent,
        protection_parameters,
    );
    let previous_trailing_peak = position.trailing_peak_return_percent;
    let previous_breakeven_activated = position.breakeven_protection_activated;
    let profile_exit_protection =
        profile_exit_protection_state(&position, immediate_net_return_percent);
    if protection_peak != previous_protection_peak
        || profile_exit_protection.trailing_peak_return_percent != previous_trailing_peak
        || profile_exit_protection.breakeven_activated != previous_breakeven_activated
    {
        let mut settings = state.settings.lock().await;
        if let Some(current) = settings
            .strategy_positions
            .get_mut(&symbol)
            .and_then(|lots| lots.get_mut(&strategy_key))
        {
            if (current.quantity - position.quantity).abs() <= 1e-12
                && (current.average_entry_price - position.average_entry_price).abs() <= 1e-12
            {
                current.profit_protection_peak_return_percent = protection_peak;
                position.profit_protection_peak_return_percent = protection_peak;
                current.trailing_peak_return_percent =
                    profile_exit_protection.trailing_peak_return_percent;
                position.trailing_peak_return_percent =
                    profile_exit_protection.trailing_peak_return_percent;
                current.breakeven_protection_activated =
                    profile_exit_protection.breakeven_activated;
                position.breakeven_protection_activated =
                    profile_exit_protection.breakeven_activated;
                request_settings_persist(state)?;
            }
        }
    }
    let (legacy_strategy_enabled, strategy_no_longer_eligible) = {
        let settings = state.settings.lock().await;
        let enabled = position.strategy.as_ref().is_some_and(|name| {
            settings
                .strategies
                .iter()
                .any(|strategy| strategy.as_str() == name)
        });
        (enabled, position.strategy.clone())
    };
    let is_configured_candidate_position = position.candidate_configuration_snapshot.is_some();
    let strategy_enabled = legacy_strategy_enabled || is_configured_candidate_position;
    let expected_profile_id = position.strategy.as_deref().map(|strategy_name| {
        let parameters = position_strategy_parameters(&position);
        let profile_symbol = position
            .strategy_decision
            .as_ref()
            .and_then(|decision| {
                decision
                    .get("learning_profile_symbol")
                    .or_else(|| decision.get("scout_parameter_profile_symbol"))
            })
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&symbol);
        strategy::profile_id(profile_symbol, strategy_name, &parameters)
    });
    let minimum_hold_days = position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_parameters"))
        .and_then(|parameters| parameters.get("minimum_hold_days"))
        .and_then(serde_json::Value::as_f64)
        .filter(|days| days.is_finite() && *days > 0.0)
        .unwrap_or(3.0);
    let minimum_hold_active = strategy_no_longer_eligible.as_deref()
        == Some("donchian-20-btc200-hold3")
        && position.entry_timestamp_ms > 0
        && observed_at.saturating_sub(position.entry_timestamp_ms)
            < (minimum_hold_days * 86_400_000.0) as u64;
    // Strategy workers own entry and exit decisions from their Insights
    // subscriptions. AutoTrader consumes the latest profile-attributed result.
    let strategy_decision = if configured_candidate_exit.is_some() {
        StrategyDecision::Exit
    } else if !strategy_enabled {
        StrategyDecision::Exit
    } else if minimum_hold_active {
        StrategyDecision::Hold
    } else if let Some(strategy_name) = strategy_no_longer_eligible.as_deref() {
        if let Some(strategy) = Strategy::from_name(strategy_name) {
            let maximum_age_ms = if strategy.is_live_insight() {
                10_000
            } else {
                90_000
            };
            state
                .latest_worker_decisions
                .lock()
                .await
                .get(&(
                    symbol.clone(),
                    strategy_name.to_owned(),
                    expected_profile_id.clone().unwrap_or_default(),
                ))
                .filter(|report| {
                    expected_profile_id
                        .as_ref()
                        .is_some_and(|profile_id| &report.profile_id == profile_id)
                        && observed_at.saturating_sub(report.event_time_ms) <= maximum_age_ms
                })
                .map(|report| match report.decision {
                    strategy::LiveStrategyDecision::Exit => StrategyDecision::Exit,
                    strategy::LiveStrategyDecision::Rebalance => StrategyDecision::Rebalance,
                    strategy::LiveStrategyDecision::Enter
                    | strategy::LiveStrategyDecision::Hold
                    | strategy::LiveStrategyDecision::Reject => StrategyDecision::Hold,
                })
                .unwrap_or(StrategyDecision::Hold)
        } else {
            StrategyDecision::Hold
        }
    } else {
        StrategyDecision::Hold
    };
    let strategy_disabled = strategy_decision == StrategyDecision::Exit && !strategy_enabled;
    let latest_worker_report = if let Some(profile_id) = expected_profile_id.as_ref() {
        state
            .latest_worker_decisions
            .lock()
            .await
            .get(&(
                symbol.clone(),
                canonical_strategy_key.clone(),
                profile_id.clone(),
            ))
            .cloned()
    } else {
        None
    };
    let research_signal_active = latest_worker_report
        .as_ref()
        .map(|report| report.decision != strategy::LiveStrategyDecision::Exit);
    let thesis_failure_parameters = thesis_failure_parameters(&position);
    let latest_live_signals = state
        .latest_live_strategy_signals
        .lock()
        .await
        .get(&(symbol.clone(), canonical_strategy_key.clone()))
        .cloned()
        .unwrap_or_default();
    let structural_invalidation = structural_invalidation_evidence(
        &position,
        &latest_live_signals,
        &symbol,
        &canonical_strategy_key,
        observed_at,
    );
    let opposing_signal = opposing_strategy_signal_strength(
        &latest_live_signals,
        &canonical_strategy_key,
        &symbol,
        position.quantity,
        observed_at,
    );
    let thesis_invalidation = strategy_enabled
        && !minimum_hold_active
        && thesis_failure_parameters.is_some_and(|(_, _, minimum_strength)| {
            opposing_signal.is_some_and(|(strength, _)| strength >= minimum_strength)
        });
    let signal_timestamp_ms = opposing_signal.map(|(_, timestamp)| timestamp);
    if let Some((_, required, _)) = thesis_failure_parameters {
        let (next_count, next_signal_timestamp_ms) = next_thesis_failure_confirmation(
            position.thesis_failure_confirmation_count,
            position.thesis_failure_last_signal_timestamp_ms,
            signal_timestamp_ms,
            thesis_invalidation,
            required,
        );
        if next_count != position.thesis_failure_confirmation_count
            || next_signal_timestamp_ms != position.thesis_failure_last_signal_timestamp_ms
        {
            let mut settings = state.settings.lock().await;
            if let Some(current) = settings
                .strategy_positions
                .get_mut(&symbol)
                .and_then(|lots| lots.get_mut(&strategy_key))
            {
                if (current.quantity - position.quantity).abs() <= 1e-12
                    && (current.average_entry_price - position.average_entry_price).abs() <= 1e-12
                {
                    current.thesis_failure_confirmation_count = next_count;
                    current.thesis_failure_last_signal_timestamp_ms = next_signal_timestamp_ms;
                    position.thesis_failure_confirmation_count = next_count;
                    position.thesis_failure_last_signal_timestamp_ms = next_signal_timestamp_ms;
                    request_settings_persist(state)?;
                }
            }
        }
    }
    let thesis_failure_confirmed = thesis_invalidation
        && thesis_failure_parameters
            .is_some_and(|(_, required, _)| position.thesis_failure_confirmation_count >= required);
    // Existing strategy invalidation remains immediate. A confirmed opposing
    // signal can also exit a losing position while the strategy remains active.
    let research_exit = strategy_decision == StrategyDecision::Exit && strategy_enabled;
    let maximum_hold = maximum_hold_status(&position, observed_at);
    let forecast_strategy = position
        .strategy
        .as_deref()
        .unwrap_or(canonical_strategy_key.as_str());
    let forecast_report_max_age_ms = Strategy::from_name(forecast_strategy)
        .map(|strategy| {
            if strategy.is_live_insight() {
                10_000
            } else {
                90_000
            }
        })
        .unwrap_or(0);
    let forecast_market_regime = market["market_regime"].as_str().or_else(|| {
        latest_worker_report
            .as_ref()
            .filter(|report| {
                report.event_time_ms <= observed_at
                    && observed_at.saturating_sub(report.event_time_ms)
                        <= forecast_report_max_age_ms
            })
            .and_then(|report| report.signal.market_regime.as_deref())
    });
    let validated_close_forecast = validated_close_forecast_5m(
        &market,
        &symbol,
        forecast_strategy,
        expected_profile_id.as_deref(),
        if position.quantity > 0.0 {
            "long"
        } else {
            "short"
        },
        forecast_market_regime,
        observed_at,
    );
    let exit_decision_context = serde_json::json!({
        "strategy_decision": format!("{strategy_decision:?}"),
        "configured_candidate_exit": configured_candidate_exit.as_ref().map(|decision| serde_json::json!({
            "identity": decision.identity,
            "component": decision.component,
            "rule_index": decision.rule_index,
            "completed_candle_timestamp_ms": decision.timestamp_ms,
            "trigger_price": decision.trigger_price,
            "reason": decision.reason,
            "configuration_source": "immutable_entry_snapshot",
        })),
        "exit_parameter_provenance": position.exit_parameter_provenance.as_ref(),
        "selected_take_profit_percent": position.exit_parameter_provenance
            .as_ref()
            .and_then(|provenance| provenance["take_profit"]["selected_percent"].as_f64()),
        "take_profit_candidate_percent": take_profit_percent,
        "take_profit_candidate_source": take_profit_source,
        "minimum_hold_active": minimum_hold_active,
        "maximum_hold": {
            "status": maximum_hold.status,
            "source": maximum_hold.source,
            "maximum_hold_days": maximum_hold.maximum_hold_days,
            "maximum_hold_ms": maximum_hold.maximum_hold_ms,
            "age_ms": maximum_hold.age_ms,
            "expired": maximum_hold.expired,
        },
        "take_profit_forecast": {
            "status": validated_close_forecast.status,
            "forecast_id": validated_close_forecast.forecast_id,
            "model_id": validated_close_forecast.model_id,
            "validation_id": validated_close_forecast.validation_id,
            "as_of_ms": validated_close_forecast.as_of_ms,
            "age_ms": validated_close_forecast.age_ms,
            "max_age_ms": validated_close_forecast.max_age_ms,
            "validation_effective_samples": validated_close_forecast.validation_effective_samples,
            "calibration_error": validated_close_forecast.calibration_error,
            "probability_lower_bound": validated_close_forecast.probability_lower_bound,
            "net_return_lower_bound_percent": validated_close_forecast.net_return_lower_bound_percent,
            "only_validated_forecasts_affect_take_profit": true,
        },
        "strategy_worker_report_available": latest_worker_report.is_some(),
        "strategy_worker_report_event_id": latest_worker_report.as_ref().map(|report| report.event_id.clone()),
        "strategy_worker_report_timestamp_ms": latest_worker_report.as_ref().map(|report| report.event_time_ms),
        "symbol_evaluated": research_signal_active.is_some(),
        "signal_active": research_signal_active,
        "opposing_signal_strength": opposing_signal.map(|(strength, _)| strength),
        "opposing_signal_timestamp_ms": opposing_signal.map(|(_, timestamp)| timestamp),
        "thesis_failure_loss_activation_percent": thesis_failure_parameters.map(|(activation, _, _)| activation),
        "thesis_failure_required_confirmations": thesis_failure_parameters.map(|(_, count, _)| count),
        "thesis_failure_minimum_signal_strength": thesis_failure_parameters.map(|(_, _, strength)| strength),
        "thesis_failure_confirmation_count": position.thesis_failure_confirmation_count,
        "thesis_failure_last_signal_timestamp_ms": position.thesis_failure_last_signal_timestamp_ms,
        "thesis_failure_confirmed": thesis_failure_confirmed,
        "structural_invalidation": structural_invalidation,
        "immediate_exit_net_return_percent": immediate_net_return_percent,
        "profit_exit_net_return_percent": profit_exit_net_return_percent,
        "profile_exit_protection": {
            "trailing_activation_percent": profile_exit_parameter(&position, "trailing_activation_percent"),
            "trailing_distance_percent": profile_exit_parameter(&position, "trailing_distance_percent"),
            "trailing_peak_return_percent": profile_exit_protection.trailing_peak_return_percent,
            "trailing_stop_exit": profile_exit_protection.trailing_stop_exit,
            "breakeven_activation_percent": profile_exit_parameter(&position, "breakeven_activation_percent"),
            "breakeven_activated": profile_exit_protection.breakeven_activated,
            "breakeven_exit": profile_exit_protection.breakeven_exit,
            "threshold_basis": "net_executable_return_after_entry_and_taker_exit_fees",
            "entry_profile_parameters_are_immutable": true,
        },
        "immediate_exit_fee_rate": immediate_exit_fee_rate,
        "profit_exit_fee_rate": profit_exit_fee_rate,
        "symbol_diagnostic": latest_worker_report
            .as_ref()
            .and_then(|report| report.signal.strategy_decision.clone()),
    });
    let strategy_rebalance = strategy_decision == StrategyDecision::Rebalance;
    let threshold_profit_exits_enabled = threshold_profit_exits_enabled(&position);
    let signal_managed_strategy = strategy_no_longer_eligible
        .as_deref()
        .and_then(Strategy::from_name)
        .is_some_and(|strategy| !strategy.uses_fixed_take_profit());
    let reason = select_position_exit_reason(
        position_exit_reason(
            strategy_disabled,
            thesis_failure_confirmed,
            research_exit,
            strategy_rebalance,
            signal_managed_strategy,
            immediate_exit_return_fraction,
            stop_loss_percent,
            profit_protection_exit && threshold_profit_exits_enabled,
            profile_exit_protection.trailing_stop_exit && threshold_profit_exits_enabled,
            profile_exit_protection.breakeven_exit && threshold_profit_exits_enabled,
            maximum_hold.expired,
            profit_exit_return_fraction,
            if threshold_profit_exits_enabled {
                take_profit_percent
            } else {
                f64::INFINITY
            },
        ),
        structural_invalidation.is_some(),
    );
    let Some(reason) = reason else {
        return Ok(None);
    };
    let return_fraction = if matches!(reason, "take-profit" | "profit-protection") {
        profit_exit_return_fraction
    } else {
        immediate_exit_return_fraction
    };
    if reason == "take-profit" {
        if win_rate_supports_extended_hold(&closed_trade_returns)
            && validated_close_forecast.eligible
            && validated_close_forecast
                .probability_lower_bound
                .is_some_and(|value| value >= TAKE_PROFIT_HOLD_PROBABILITY_FLOOR)
        {
            let now_ms = state.now_ms();
            let mut settings = state.settings.lock().await;
            if let Some(current) = settings
                .strategy_positions
                .get_mut(&symbol)
                .and_then(|lots| lots.get_mut(&strategy_key))
            {
                let was_deferred = current.take_profit_deferred_at_ms.is_some();
                let deferred_at = *current.take_profit_deferred_at_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(deferred_at) < MAX_TAKE_PROFIT_HOLD_MS {
                    if !was_deferred {
                        request_settings_persist(state)?;
                        crate::service_log!(
                            "INFO",
                            "Deferring take-profit for {symbol}: validated forecast {} has five-minute profitable-close probability lower bound {:.1}%",
                            validated_close_forecast
                                .forecast_id
                                .as_deref()
                                .unwrap_or("unknown"),
                            validated_close_forecast
                                .probability_lower_bound
                                .unwrap_or_default()
                                * 100.0
                        );
                    }
                    return Ok(None);
                }
            }
        }
    }
    // Serialize only the state-changing exit order. Position and market
    // evaluation above may overlap with signal processing, so verify the
    // captured position is still current once the lock has been acquired.
    let _cycle = acquire_cycle_lock(state, "position_maintenance").await;
    let settings_lock_started = Instant::now();
    let settings = state.settings.lock().await;
    record_cycle_lock_scope(
        state,
        "position_exit_revalidation_settings_lock_wait",
        settings_lock_started.elapsed(),
    );
    let revalidation_started = Instant::now();
    let already_exiting = settings.orders.iter().any(|order| {
        position_exit_order_matches_position(order, &symbol, &canonical_strategy_key, &position)
            && matches!(
                order.status.as_str(),
                "submitting" | "accepted" | "resting" | "partially_filled"
            )
    });
    let position_is_current = !already_exiting
        && settings
            .strategy_positions
            .get(&symbol)
            .and_then(|lots| lots.get(&strategy_key))
            .is_some_and(|current| {
                (current.quantity - position.quantity).abs() <= 1e-12
                    && (current.average_entry_price - position.average_entry_price).abs() <= 1e-12
            });
    let revalidation_elapsed = revalidation_started.elapsed();
    drop(settings);
    record_cycle_lock_scope(state, "position_exit_revalidation", revalidation_elapsed);
    if !position_is_current {
        return Ok(None);
    }
    if reason == "stop-loss"
        && position
            .protective_stops
            .iter()
            .map(|stop| (stop.quantity - stop.processed_quantity).max(0.0))
            .sum::<f64>()
            + 1e-12
            >= position.quantity.abs()
    {
        return Ok(None);
    }
    // Reserve the exit while holding the cycle lock, then release it before
    // protective-stop cancellation and order submission perform network I/O.
    let reservation_prepare_started = Instant::now();
    // Protective-stop records use the simulated `now_ms` directly rather than
    // the global order timestamp allocator. Reserve an order timestamp beyond
    // that instant, then check the persisted order set while holding its lock
    // so a stop and an IOC exit cannot share the timestamp used for fill
    // reconciliation below.
    let mut timestamp = next_unique_order_timestamp(state.now_ms().saturating_add(1));
    let side = if position.quantity > 0.0 {
        "sell"
    } else {
        "buy"
    };
    let notional = position.quantity.abs() * (bid + (ask - bid) * 0.5);
    record_cycle_lock_scope(
        state,
        "position_exit_reservation_prepare",
        reservation_prepare_started.elapsed(),
    );
    let settings_lock_started = Instant::now();
    let order_record_elapsed;
    {
        let mut settings = state.settings.lock().await;
        record_cycle_lock_scope(
            state,
            "position_exit_reservation_settings_lock_wait",
            settings_lock_started.elapsed(),
        );
        let order_record_started = Instant::now();
        reset_daily_budget(&mut settings);
        settings.used_notional_today = allocated_notional(&settings);
        while settings
            .orders
            .iter()
            .any(|order| order.timestamp == timestamp)
        {
            timestamp = next_unique_order_timestamp(timestamp.saturating_add(1));
        }
        settings.orders.push(new_position_exit_order(
            timestamp,
            &symbol,
            side,
            reason,
            &position,
            position.quantity.abs(),
            notional,
        ));
        order_record_elapsed = order_record_started.elapsed();
    }
    drop(_cycle);
    record_cycle_lock_scope(state, "position_exit_order_record", order_record_elapsed);
    submit_position_exit_order(
        state,
        symbol,
        strategy_key,
        position,
        bid,
        ask,
        reason,
        return_fraction,
        stop_loss_percent,
        take_profit_percent,
        timestamp,
        exit_decision_context,
    )
    .await
}

#[cfg(test)]
mod position_exit_profit_protection_tests {
    use super::*;

    fn class_triple_exit_position(bullish: bool, now_ms: u64) -> TraderPosition {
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
        let detection = pivots.iter().map(|(at, _)| at + 1).collect::<Vec<_>>();
        let confirmation = pivots.iter().map(|(at, _)| at + 2).collect::<Vec<_>>();
        let confirmed_at_ms = now_ms - 1;
        let neckline_span = pivots[4].0 - pivots[2].0;
        let neckline = pivots[2].1
            + (pivots[4].1 - pivots[2].1) * confirmed_at_ms.saturating_sub(pivots[2].0) as f64
                / neckline_span as f64;
        let level = if bullish {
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
            pivot_detection_at_ms: Some(detection.clone()),
            pivot_confirmation_at_ms: Some(confirmation.clone()),
            invalidation_anchor_index: Some(if bullish { 3 } else { 3 }),
            invalidation_level: Some(level),
            target_level: Some(target),
            occurred_at_ms: Some(pivots[0].0),
            detected_at_ms: detection.iter().copied().max(),
            confirmed_at_ms: Some(confirmed_at_ms),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: Some(now_ms + 2_000),
            harmonic_geometry: None,
        };
        let hash = strategy::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
        let projection = strategy::StructureReversalProjection {
            detector_id: detector_id.into(),
            result: "match".into(),
            direction: Some(if bullish { "bullish" } else { "bearish" }.into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            level: Some(level),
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
            parameters_sha256: Some(hash),
            parameters: Some(parameters),
            ..Default::default()
        };
        let attribution = projection
            .source_attribution(Some("trend"), None)
            .expect("canonical six-pivot source geometry attributes");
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
            average_entry_price: if bullish { level + 1.0 } else { level - 1.0 },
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
            "stop_loss": {"source":source, "absolute_anchor_price":level},
            "take_profit": {"source":source, "absolute_anchor_price":target},
            "structure_policy_application": {
                "status":"applied", "catalogue_id":"CLASS-TRIPLE",
                "policy_reference":reference, "detector_id":detector_id,
                "detector_version":detector_id, "variant_id":"default",
                "parameters_sha256":attribution.parameters_sha256,
                "opportunity_cluster_id":attribution.opportunity_cluster_id,
                "confirmed_at_ms":confirmed_at_ms, "expiry_at_ms":now_ms + 2_000,
                "decision_timestamp_ms":confirmed_at_ms, "policy_as_of_ms":now_ms,
                "source_insight_event_id":"insights-event:class-triple-exit",
                "source_pattern_geometry":geometry,
                "policy_identity":identity, "selected_policy_action":action,
                "action_sha256":action.sha256(),
                "stop_anchor":"pattern_invalidation", "target_anchor":"pattern_target",
                "selected_stop_price":level, "selected_target_price":target
            }
        }));
        position
    }

    fn triangle_wedge_exit_position(
        catalogue_id: &str,
        bullish: bool,
        now_ms: u64,
    ) -> TraderPosition {
        let shape = match catalogue_id {
            "CLASS-ASCENDING-TRIANGLE" => Some(1.0),
            "CLASS-DESCENDING-TRIANGLE" => Some(2.0),
            "CLASS-SYMMETRIC-TRIANGLE" => Some(3.0),
            "CLASS-RISING-WEDGE" => Some(1.0),
            "CLASS-FALLING-WEDGE" => Some(2.0),
            _ => panic!("unsupported triangle/wedge fixture ID: {catalogue_id}"),
        };
        let parameters = if catalogue_id.ends_with("WEDGE") {
            BTreeMap::from([
                ("confirmed_pivots".to_owned(), 4.0),
                ("wedge_shape".to_owned(), shape.unwrap()),
                ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_initial_width_atr".to_owned(), 0.5),
                ("maximum_initial_width_atr".to_owned(), 8.0),
                ("minimum_width_reduction_fraction".to_owned(), 0.10),
                ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
                ("expiry_bars_after_breakout".to_owned(), 10.0),
                ("pivot_left".to_owned(), 2.0),
                ("pivot_right".to_owned(), 2.0),
            ])
        } else {
            BTreeMap::from([
                ("confirmed_shared_high_low_trendlines".to_owned(), 1.0),
                ("confirmed_pivots".to_owned(), 4.0),
                ("triangle_shape".to_owned(), shape.unwrap()),
                ("maximum_flat_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_initial_width_atr".to_owned(), 0.5),
                ("maximum_initial_width_atr".to_owned(), 8.0),
                ("minimum_width_reduction_fraction".to_owned(), 0.10),
                ("strict_closed_bar_breakout".to_owned(), 1.0),
                ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
                ("expiry_bars_after_breakout".to_owned(), 10.0),
                ("pivot_left".to_owned(), 2.0),
                ("pivot_right".to_owned(), 2.0),
            ])
        };
        let pivot_prices = match catalogue_id {
            "CLASS-ASCENDING-TRIANGLE" => [100.0, 90.0, 100.5, 95.0],
            "CLASS-DESCENDING-TRIANGLE" => [110.0, 100.0, 105.0, 99.0],
            "CLASS-SYMMETRIC-TRIANGLE" => [110.0, 90.0, 105.0, 95.0],
            "CLASS-RISING-WEDGE" => [100.0, 90.0, 102.0, 95.0],
            "CLASS-FALLING-WEDGE" => [110.0, 100.0, 105.0, 99.0],
            _ => unreachable!(),
        };
        let detector_id = format!("{catalogue_id}:v1");
        let pivots = pivot_prices
            .into_iter()
            .enumerate()
            .map(|(index, price)| (now_ms - 400 + index as u64 * 100, price))
            .collect::<Vec<_>>();
        let anchor_index = if bullish { 3 } else { 2 };
        let stop = pivots[anchor_index].1;
        let target = if bullish { stop + 10.0 } else { stop - 10.0 };
        let geometry = strategy::StructurePatternGeometry {
            detector_id: detector_id.clone(),
            observed_at_ms: Some(now_ms),
            pivots: Some(pivots.clone()),
            pivot_detection_at_ms: Some(vec![
                now_ms - 390,
                now_ms - 290,
                now_ms - 190,
                now_ms - 90,
            ]),
            pivot_confirmation_at_ms: Some(vec![
                now_ms - 380,
                now_ms - 280,
                now_ms - 180,
                now_ms - 80,
            ]),
            invalidation_anchor_index: Some(anchor_index),
            invalidation_level: Some(stop),
            target_level: Some(target),
            occurred_at_ms: Some(pivots[0].0),
            detected_at_ms: Some(now_ms - 90),
            confirmed_at_ms: Some(now_ms),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: Some(now_ms + 2_000),
            harmonic_geometry: None,
        };
        let parameter_hash = strategy::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .expect("canonical parameter hash prefix")
            .to_owned();
        let projection = strategy::StructureReversalProjection {
            detector_id: detector_id.clone(),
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
            opportunity_cluster_id: Some("op1-11111111111111111111111111111111".into()),
            catalogue_id: Some(catalogue_id.into()),
            opportunity_identity_version: Some(1),
            detector_version: Some(detector_id.clone()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(parameter_hash),
            parameters: Some(parameters),
            ..Default::default()
        };
        let attribution = projection
            .source_attribution(Some("trend"), None)
            .expect("source projection produces exact triangle/wedge attribution");
        assert!(
            attribution.is_valid(),
            "{catalogue_id} {bullish} geometry valid"
        );
        let reference = strategy::StructurePolicyReference {
            policy_id: format!("policy-{}", catalogue_id.to_ascii_lowercase()),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "a".repeat(64)),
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
                pattern_id: catalogue_id.into(),
                stop_anchor: "pattern_invalidation".into(),
                target_anchor: "pattern_target".into(),
            }),
        };
        let source = structural_policy_source(catalogue_id).unwrap();
        let mut position = TraderPosition {
            quantity: if bullish { 1.0 } else { -1.0 },
            average_entry_price: if bullish { stop + 1.0 } else { stop - 1.0 },
            entry_timestamp_ms: now_ms,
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
            opportunity_id: "opportunity-structure".into(),
            episode_id: "episode-structure".into(),
            trade_id: "trade-structure".into(),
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
                "status":"applied",
                "catalogue_id":catalogue_id,
                "policy_reference":reference,
                "detector_id":detector_id,
                "detector_version":detector_id,
                "variant_id":"default",
                "parameters_sha256":attribution.parameters_sha256,
                "opportunity_cluster_id":attribution.opportunity_cluster_id,
                "confirmed_at_ms":now_ms,
                "expiry_at_ms":now_ms + 2_000,
                "decision_timestamp_ms":now_ms,
                "policy_as_of_ms":now_ms,
                "source_insight_event_id":"insights-event:triangle-wedge-exit-matrix",
                "source_pattern_geometry":geometry,
                "policy_identity":identity,
                "selected_policy_action":action,
                "action_sha256":action.sha256(),
                "stop_anchor":"pattern_invalidation",
                "target_anchor":"pattern_target",
                "selected_stop_price":stop,
                "selected_target_price":target
            }
        }));
        position
    }

    #[test]
    fn all_triangle_and_wedge_exit_anchors_revalidate_for_both_directions() {
        let now_ms = 1_800_000_000_500;
        for catalogue in [
            "CLASS-ASCENDING-TRIANGLE",
            "CLASS-DESCENDING-TRIANGLE",
            "CLASS-SYMMETRIC-TRIANGLE",
            "CLASS-RISING-WEDGE",
            "CLASS-FALLING-WEDGE",
        ] {
            for bullish in [true, false] {
                let position = triangle_wedge_exit_position(catalogue, bullish, now_ms);
                let stop = position.exit_parameter_provenance.as_ref().unwrap()["stop_loss"]
                    ["absolute_anchor_price"]
                    .as_f64()
                    .unwrap();
                let target = position.exit_parameter_provenance.as_ref().unwrap()["take_profit"]
                    ["absolute_anchor_price"]
                    .as_f64()
                    .unwrap();
                assert_eq!(
                    validated_structure_policy_anchor(&position, "stop_loss", now_ms),
                    Some(stop),
                    "{catalogue} bullish={bullish} applies only its exact source stop"
                );
                assert_eq!(
                    validated_structure_policy_anchor(&position, "take_profit", now_ms),
                    Some(target),
                    "{catalogue} bullish={bullish} applies only its exact source target"
                );
                let protection = profile_trigger_override_at(
                    &position,
                    ProfileProtectionTarget {
                        net_return_percent: -0.5,
                        reason: "initial-stop-floor",
                    },
                    now_ms,
                )
                .expect("existing protective maintenance consumes the exact bounded stop");
                assert_eq!(protection.trigger_price, stop);
                assert_eq!(
                    protection.policy_source,
                    format!(
                        "validated_{}_structure_policy_absolute_stop_anchor",
                        catalogue.to_ascii_lowercase().replace('-', "_")
                    )
                );
            }
        }

        let valid = triangle_wedge_exit_position("CLASS-ASCENDING-TRIANGLE", true, now_ms);
        let mut mismatched_opportunity = valid.clone();
        mismatched_opportunity
            .exit_parameter_provenance
            .as_mut()
            .unwrap()["structure_policy_application"]["opportunity_cluster_id"] =
            serde_json::json!("op1-22222222222222222222222222222222");
        assert_eq!(
            validated_structure_policy_anchor(&mismatched_opportunity, "stop_loss", now_ms),
            None,
            "policy opportunity must match immutable entry attribution"
        );
        let mut stale_policy = valid.clone();
        stale_policy.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]
            ["policy_as_of_ms"] = serde_json::json!(now_ms - MAX_STRUCTURE_POLICY_AGE_MS - 1);
        assert_eq!(
            validated_structure_policy_anchor(&stale_policy, "stop_loss", now_ms),
            None,
            "stale policy provenance cannot update protection"
        );
        let mut wrong_profile = valid.clone();
        wrong_profile.exit_parameter_provenance.as_mut().unwrap()["profile_version"] =
            serde_json::json!(2);
        assert_eq!(
            validated_structure_policy_anchor(&wrong_profile, "stop_loss", now_ms),
            None,
            "profile reference must remain exact"
        );
        let mut incomplete = valid.clone();
        incomplete.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]
            .as_object_mut()
            .unwrap()
            .remove("source_pattern_geometry");
        assert_eq!(
            validated_structure_policy_anchor(&incomplete, "take_profit", now_ms),
            None,
            "missing source geometry preserves the baseline exit"
        );
        let mut mutated_geometry = valid.clone();
        mutated_geometry.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]
            ["source_pattern_geometry"]["target_level"] = serde_json::json!(999.0);
        assert_eq!(
            validated_structure_policy_anchor(&mutated_geometry, "take_profit", now_ms),
            None,
            "mutable exit provenance cannot replace immutable source target geometry"
        );
        let mut invalidated = valid.clone();
        let invalidated_geometry = {
            let attribution = invalidated
                .lifecycle_identity
                .as_mut()
                .unwrap()
                .structure_attribution
                .as_mut()
                .unwrap();
            let geometry = attribution
                .context
                .as_mut()
                .unwrap()
                .structure_pattern_geometry
                .as_mut()
                .unwrap();
            geometry.observed_at_ms = Some(now_ms + 1);
            geometry.invalidated_at_ms = Some(now_ms + 1);
            serde_json::to_value(geometry).unwrap()
        };
        invalidated.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["source_pattern_geometry"] =
            invalidated_geometry;
        assert_eq!(
            validated_structure_policy_anchor(&invalidated, "stop_loss", now_ms + 1),
            None,
            "terminal source geometry cannot continue controlling protection"
        );
        let mut unsupported = valid;
        unsupported.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["catalogue_id"] =
            serde_json::json!("CLASS-UNKNOWN");
        assert_eq!(
            validated_structure_policy_anchor(&unsupported, "stop_loss", now_ms),
            None,
            "unsupported catalogue IDs fail closed"
        );
    }

    #[test]
    fn class_triple_policy_uses_exact_mirrored_six_pivot_geometry_and_fails_closed() {
        let now_ms = 1_800_000_000_500;
        for bullish in [true, false] {
            let valid = class_triple_exit_position(bullish, now_ms);
            let provenance = valid.exit_parameter_provenance.as_ref().unwrap();
            let stop = provenance["stop_loss"]["absolute_anchor_price"]
                .as_f64()
                .unwrap();
            let target = provenance["take_profit"]["absolute_anchor_price"]
                .as_f64()
                .unwrap();
            assert_eq!(
                validated_structure_policy_anchor(&valid, "stop_loss", now_ms),
                Some(stop)
            );
            assert_eq!(
                validated_structure_policy_anchor(&valid, "take_profit", now_ms),
                Some(target)
            );
            let protected = profile_trigger_override_at(
                &valid,
                ProfileProtectionTarget {
                    net_return_percent: -0.5,
                    reason: "initial-stop-floor",
                },
                now_ms,
            )
            .expect("exact policy stop remains bounded protective input");
            assert_eq!(protected.trigger_price, stop);
            assert_eq!(
                protected.policy_source,
                "validated_class_triple_structure_policy_absolute_stop_anchor"
            );
            let initial_risk = valid.initial_risk_reference.as_ref().unwrap();
            assert_eq!(initial_risk.status, "complete");
            assert_eq!(initial_risk.quote_amount, Some(1.0));
            assert!(
                (valid.quantity.abs()
                    * (valid.average_entry_price - protected.trigger_price).abs())
                    <= initial_risk.quote_amount.unwrap(),
                "CLASS-TRIPLE protective trigger remains within the entry monetary-risk budget"
            );
            let target_return =
                net_exit_return_fraction(&valid, target, position_exit_fee_rate(&valid, true))
                    * 100.0;
            assert!(target_return.is_finite());
            assert_eq!(
                position_exit_fee_rate(&valid, true),
                configured_taker_fee_rate(),
                "strict CLASS-TRIPLE profit exits retain taker-cost accounting"
            );
            assert_eq!(
                position_exit_fee_rate(&valid, false),
                configured_taker_fee_rate(),
                "strict CLASS-TRIPLE immediate exits retain taker-cost accounting"
            );
            assert_eq!(
                target_return,
                net_exit_return_fraction(&valid, target, configured_taker_fee_rate()) * 100.0,
                "the structural target is evaluated after entry and taker exit costs"
            );

            let mut malformed = valid.clone();
            malformed.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]
                ["source_pattern_geometry"]["pivots"] = serde_json::json!([[1, 2], [2, 3]]);
            assert_eq!(
                validated_structure_policy_anchor(&malformed, "stop_loss", now_ms),
                None
            );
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
                "malformed source abstains instead of widening/falling back to another stop"
            );

            let mut terminal_geometry = valid.clone();
            terminal_geometry
                .exit_parameter_provenance
                .as_mut()
                .unwrap()["structure_policy_application"]["source_pattern_geometry"]["invalidated_at_ms"] =
                serde_json::json!(now_ms);
            assert_eq!(
                validated_structure_policy_anchor(&terminal_geometry, "stop_loss", now_ms),
                None
            );

            let mut expired = valid.clone();
            expired.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["expiry_at_ms"] =
                serde_json::json!(now_ms - 1);
            assert_eq!(
                validated_structure_policy_anchor(&expired, "stop_loss", now_ms),
                None
            );
            assert!(
                profile_trigger_override_at(
                    &expired,
                    ProfileProtectionTarget {
                        net_return_percent: -0.5,
                        reason: "initial-stop-floor",
                    },
                    now_ms,
                )
                .is_none(),
                "expired source abstains instead of widening/falling back to another stop"
            );

            let mut wrong_direction = valid.clone();
            wrong_direction.quantity *= -1.0;
            assert_eq!(
                validated_structure_policy_anchor(&wrong_direction, "stop_loss", now_ms),
                None
            );

            let mut wrong_geometry = valid;
            wrong_geometry.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]
                ["source_pattern_geometry"]["target_level"] = serde_json::json!(target + 1.0);
            assert_eq!(
                validated_structure_policy_anchor(&wrong_geometry, "take_profit", now_ms),
                None
            );
        }
    }

    #[test]
    fn triangle_and_wedge_terminal_invalidation_selects_exact_policy_exit() {
        let confirmed_at_ms = 1_800_000_000_500;
        let source_time_ms = confirmed_at_ms + 1;
        let decision_time_ms = source_time_ms + 1;
        for catalogue in [
            "CLASS-ASCENDING-TRIANGLE",
            "CLASS-DESCENDING-TRIANGLE",
            "CLASS-SYMMETRIC-TRIANGLE",
            "CLASS-RISING-WEDGE",
            "CLASS-FALLING-WEDGE",
            "CLASS-TRIPLE",
        ] {
            for bullish in [true, false] {
                let position = if catalogue == "CLASS-TRIPLE" {
                    class_triple_exit_position(bullish, confirmed_at_ms)
                } else {
                    triangle_wedge_exit_position(catalogue, bullish, confirmed_at_ms)
                };
                let attribution = position
                    .lifecycle_identity
                    .as_ref()
                    .unwrap()
                    .structure_attribution
                    .as_ref()
                    .unwrap();
                let context = attribution.context.as_ref().unwrap();
                let geometry = context.structure_pattern_geometry.as_ref().unwrap();
                let detector_id = attribution.detector_id.clone();
                let mut projection = strategy::StructureReversalProjection {
                    detector_id: detector_id.clone(),
                    result: "terminal_invalidated".into(),
                    direction: context.direction.clone(),
                    timeframe_ms: 60_000,
                    availability: "available".into(),
                    market_stream_status: "continuous".into(),
                    volume_status: "unknown".into(),
                    observed_at_ms: Some(source_time_ms),
                    level: context.level,
                    target_level: context.target_level,
                    occurred_at_ms: context
                        .structure_pattern_geometry
                        .as_ref()
                        .and_then(|g| g.occurred_at_ms),
                    detected_at_ms: geometry.detected_at_ms,
                    confirmed_at_ms: geometry.confirmed_at_ms,
                    invalidated_at_ms: Some(source_time_ms),
                    expiry_at_ms: geometry.expiry_at_ms,
                    pattern_geometry: Some(geometry.clone()),
                    opportunity_cluster_id: Some(attribution.opportunity_cluster_id.clone()),
                    catalogue_id: Some(attribution.catalogue_id.clone()),
                    opportunity_identity_version: Some(1),
                    detector_version: Some(attribution.detector_version.clone()),
                    variant_id: Some(attribution.variant_id.clone()),
                    parameters_sha256: Some(
                        attribution
                            .parameters_sha256
                            .strip_prefix("sha256:")
                            .expect("typed attribution stores the canonical hash prefix")
                            .to_owned(),
                    ),
                    parameters: attribution.parameters.clone(),
                    terminal_disposition: Some(strategy::TerminalStructureDisposition {
                        detector_id: detector_id.clone(),
                        reason: strategy::TerminalStructureReason::Invalidated,
                        opportunity_cluster_id: attribution.opportunity_cluster_id.clone(),
                        source_time_ms,
                        event_epoch: 1,
                        cursor: 1,
                    }),
                    ..Default::default()
                };
                let mut signal = strategy::Signal {
                    symbol: "BTC-USDT".into(),
                    direction: if bullish { "bullish" } else { "bearish" }.into(),
                    strength: 0.8,
                    timestamp: decision_time_ms,
                    stale: false,
                    score: 0.8,
                    ranging_probability: Some(0.2),
                    range_location: Some(0.5),
                    components: strategy::SignalComponents::default(),
                    strategy_candidate: true,
                    strategy: Some("live-momentum".into()),
                    strategy_decision: None,
                    market_regime: Some("trend".into()),
                    market_state: None,
                    news_attribution: None,
                    entry_gate: None,
                    candle_reversals: vec![projection.clone()],
                    continuations: Vec::new(),
                };
                let mut source_projection = projection.clone();
                source_projection.result = "match".to_owned();
                assert_eq!(
                    source_projection.source_attribution(signal.market_regime.as_deref(), None,),
                    Some(attribution.clone()),
                    "terminal projection must retain exact entry attribution for {catalogue} bullish={bullish}"
                );
                assert!(
                    validated_structure_policy_anchor(&position, "stop_loss", decision_time_ms,)
                        .is_some(),
                    "entry structural policy must still validate for {catalogue} bullish={bullish}"
                );
                let evidence = structural_invalidation_evidence(
                    &position,
                    std::slice::from_ref(&signal),
                    "BTC-USDT",
                    "live-momentum",
                    decision_time_ms,
                )
                .unwrap_or_else(|| {
                    panic!("{catalogue} bullish={bullish} exact invalidation accepted")
                });
                let expected_stop = position.exit_parameter_provenance.as_ref().unwrap()
                    ["stop_loss"]["absolute_anchor_price"]
                    .as_f64()
                    .unwrap();
                assert_eq!(evidence["catalogue_id"], catalogue);
                assert_eq!(evidence["selected_stop_anchor_price"], expected_stop);
                assert_eq!(evidence["source_time_ms"], source_time_ms);
                assert_eq!(
                    select_position_exit_reason(None, true),
                    Some("structural-invalidation")
                );

                let mut stale_signal = signal.clone();
                stale_signal.stale = true;
                assert!(
                    structural_invalidation_evidence(
                        &position,
                        std::slice::from_ref(&stale_signal),
                        "BTC-USDT",
                        "live-momentum",
                        decision_time_ms,
                    )
                    .is_none(),
                    "stale CLASS-TRIPLE terminal evidence cannot trigger an exit for bullish={bullish}"
                );

                if catalogue == "CLASS-TRIPLE" {
                    let assert_emergency_stop_survives_abstention =
                        |candidate: &TraderPosition, candidate_signal: &strategy::Signal| {
                            let terminal_evidence = structural_invalidation_evidence(
                                candidate,
                                std::slice::from_ref(candidate_signal),
                                "BTC-USDT",
                                "live-momentum",
                                decision_time_ms,
                            );
                            let ordinary_reason = position_exit_reason(
                                false, false, false, false, false, -0.006, 0.5, false, false,
                                false, false, 0.0, 0.8,
                            );
                            assert_eq!(ordinary_reason, Some("stop-loss"));
                            assert_eq!(
                                select_position_exit_reason(
                                    ordinary_reason,
                                    terminal_evidence.is_some(),
                                ),
                                Some("stop-loss"),
                                "structural abstention must not suppress an otherwise-qualified hard stop"
                            );
                            assert!(terminal_evidence.is_none());
                        };
                    assert_emergency_stop_survives_abstention(&position, &stale_signal);

                    let mut malformed_signal = signal.clone();
                    malformed_signal.candle_reversals[0].pattern_geometry =
                        Some(strategy::StructurePatternGeometry {
                            pivots: Some(vec![(source_time_ms, 1.0)]),
                            ..geometry.clone()
                        });
                    assert!(
                        structural_invalidation_evidence(
                            &position,
                            std::slice::from_ref(&malformed_signal),
                            "BTC-USDT",
                            "live-momentum",
                            decision_time_ms,
                        )
                        .is_none(),
                        "malformed CLASS-TRIPLE terminal source abstains from emergency exit"
                    );
                    assert_emergency_stop_survives_abstention(&position, &malformed_signal);

                    let mut malformed_policy = position.clone();
                    malformed_policy.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]
                        ["source_pattern_geometry"]["pivots"] =
                        serde_json::json!([[source_time_ms, 1.0]]);
                    assert_eq!(
                        validated_structure_policy_anchor(
                            &malformed_policy,
                            "stop_loss",
                            decision_time_ms,
                        ),
                        None,
                        "malformed entry attribution abstains from policy stop selection"
                    );
                    assert_emergency_stop_survives_abstention(&malformed_policy, &signal);

                    let mut terminal_policy = position.clone();
                    terminal_policy.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]
                        ["source_pattern_geometry"]["invalidated_at_ms"] =
                        serde_json::json!(source_time_ms);
                    assert_eq!(
                        validated_structure_policy_anchor(
                            &terminal_policy,
                            "stop_loss",
                            decision_time_ms,
                        ),
                        None,
                        "terminal entry attribution abstains from policy stop selection"
                    );
                    assert_emergency_stop_survives_abstention(&terminal_policy, &signal);

                    let mut expired_policy = position.clone();
                    expired_policy.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]
                        ["expiry_at_ms"] = serde_json::json!(source_time_ms);
                    assert_eq!(
                        validated_structure_policy_anchor(
                            &expired_policy,
                            "stop_loss",
                            decision_time_ms,
                        ),
                        None,
                        "stale entry attribution abstains from policy stop selection"
                    );
                    assert_emergency_stop_survives_abstention(&expired_policy, &signal);
                }

                // The same projection cannot transfer invalidation to a different opportunity.
                projection
                    .terminal_disposition
                    .as_mut()
                    .unwrap()
                    .opportunity_cluster_id = "op1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into();
                signal.candle_reversals[0] = projection;
                assert!(
                    structural_invalidation_evidence(
                        &position,
                        std::slice::from_ref(&signal),
                        "BTC-USDT",
                        "live-momentum",
                        decision_time_ms,
                    )
                    .is_none()
                );
            }
        }
    }

    #[test]
    fn ascending_triangle_policy_anchor_is_exact_and_fail_closed() {
        let now_ms = 1_800_000_000_500;
        let parameters = BTreeMap::from([
            ("confirmed_shared_high_low_trendlines".to_owned(), 1.0),
            ("confirmed_pivots".to_owned(), 4.0),
            ("triangle_shape".to_owned(), 1.0),
            ("maximum_flat_boundary_slope_atr".to_owned(), 0.25),
            ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
            ("minimum_initial_width_atr".to_owned(), 0.5),
            ("maximum_initial_width_atr".to_owned(), 8.0),
            ("minimum_width_reduction_fraction".to_owned(), 0.10),
            ("strict_closed_bar_breakout".to_owned(), 1.0),
            ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
            ("expiry_bars_after_breakout".to_owned(), 10.0),
            ("pivot_left".to_owned(), 2.0),
            ("pivot_right".to_owned(), 2.0),
        ]);
        let parameter_hash = strategy::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .expect("canonical SHA-256 prefix")
            .to_owned();
        let geometry = strategy::StructurePatternGeometry {
            detector_id: "CLASS-ASCENDING-TRIANGLE:v1".into(),
            observed_at_ms: Some(now_ms),
            pivots: Some(vec![
                (now_ms - 400, 100.0),
                (now_ms - 300, 90.0),
                (now_ms - 200, 100.5),
                (now_ms - 100, 95.0),
            ]),
            pivot_detection_at_ms: Some(vec![
                now_ms - 390,
                now_ms - 290,
                now_ms - 190,
                now_ms - 90,
            ]),
            pivot_confirmation_at_ms: Some(vec![
                now_ms - 380,
                now_ms - 280,
                now_ms - 180,
                now_ms - 80,
            ]),
            invalidation_anchor_index: Some(3),
            invalidation_level: Some(95.0),
            target_level: Some(110.0),
            occurred_at_ms: Some(now_ms - 400),
            detected_at_ms: Some(now_ms - 90),
            confirmed_at_ms: Some(now_ms),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: Some(now_ms + 2_000),
            harmonic_geometry: None,
        };
        let projection = strategy::StructureReversalProjection {
            detector_id: "CLASS-ASCENDING-TRIANGLE:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            level: Some(95.0),
            target_level: Some(110.0),
            occurred_at_ms: Some(now_ms - 400),
            detected_at_ms: Some(now_ms - 90),
            confirmed_at_ms: Some(now_ms),
            expiry_at_ms: Some(now_ms + 2_000),
            pattern_geometry: Some(geometry.clone()),
            opportunity_cluster_id: Some("op1-00000000000000000000000000000001".into()),
            catalogue_id: Some("CLASS-ASCENDING-TRIANGLE".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("CLASS-ASCENDING-TRIANGLE:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(parameter_hash),
            parameters: Some(parameters),
            ..Default::default()
        };
        let attribution = projection
            .source_attribution(Some("range"), Some(60))
            .expect("confirmed triangle source yields exact attribution");
        assert!(attribution.is_valid());
        let reference = strategy::StructurePolicyReference {
            policy_id: "triangle-policy".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "a".repeat(64)),
            profile_id: "profile-btc-v4".into(),
            profile_version: 4,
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
                pattern_id: "CLASS-ASCENDING-TRIANGLE".into(),
                stop_anchor: "pattern_invalidation".into(),
                target_anchor: "pattern_target".into(),
            }),
        };
        assert!(action.is_valid() && action.matches_identity(&identity));
        let mut position = TraderPosition {
            quantity: 1.0,
            average_entry_price: 101.0,
            entry_timestamp_ms: now_ms,
            initial_risk_reference: Some(InitialRiskReference {
                schema_version: 1,
                quote_amount: Some(6.0),
                status: "complete".into(),
                ..InitialRiskReference::default()
            }),
            ..TraderPosition::default()
        };
        position.lifecycle_identity = Some(CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-triangle".into(),
            episode_id: "episode-triangle".into(),
            trade_id: "trade-triangle".into(),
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
            "stop_loss": {"source":"validated_class_ascending_triangle_structure_policy", "absolute_anchor_price":95.0},
            "take_profit": {"source":"validated_class_ascending_triangle_structure_policy", "absolute_anchor_price":110.0},
            "structure_policy_application": {
                "status":"applied",
                "catalogue_id":"CLASS-ASCENDING-TRIANGLE",
                "policy_reference":reference,
                "detector_id":"CLASS-ASCENDING-TRIANGLE:v1",
                "detector_version":"CLASS-ASCENDING-TRIANGLE:v1",
                "variant_id":"default",
                "parameters_sha256":attribution.parameters_sha256,
                "opportunity_cluster_id":attribution.opportunity_cluster_id,
                "confirmed_at_ms":now_ms,
                "expiry_at_ms":now_ms + 2_000,
                "decision_timestamp_ms":now_ms,
                "policy_as_of_ms":now_ms,
                "source_insight_event_id":"insights-event:triangle-exit-test",
                "source_pattern_geometry":geometry,
                "policy_identity":identity,
                "selected_policy_action":action,
                "action_sha256":action.sha256(),
                "stop_anchor":"pattern_invalidation",
                "target_anchor":"pattern_target",
                "selected_stop_price":95.0,
                "selected_target_price":110.0
            }
        }));
        assert_eq!(
            validated_structure_policy_anchor(&position, "stop_loss", now_ms),
            Some(95.0)
        );
        assert_eq!(
            validated_structure_policy_anchor(&position, "take_profit", now_ms),
            Some(110.0)
        );
        assert!(
            profile_trigger_override_at(
                &position,
                ProfileProtectionTarget {
                    net_return_percent: -0.5,
                    reason: "initial-stop-floor"
                },
                now_ms,
            )
            .is_some_and(|trigger| trigger.trigger_price == 95.0)
        );
        let mut short_position = position.clone();
        short_position.quantity = -1.0;
        short_position.average_entry_price = 100.0;
        let mut short_attribution = attribution.clone();
        let short_context = short_attribution
            .context
            .as_mut()
            .expect("short mirror retains the exact source context");
        short_context.direction = Some("bearish".into());
        short_context.level = Some(100.5);
        short_context.target_level = Some(98.0);
        let short_geometry = short_context
            .structure_pattern_geometry
            .as_mut()
            .expect("short mirror retains typed pattern geometry");
        short_geometry.invalidation_anchor_index = Some(2);
        short_geometry.invalidation_level = Some(100.5);
        short_geometry.target_level = Some(98.0);
        let short_geometry_value = serde_json::to_value(short_geometry).unwrap();
        short_position
            .lifecycle_identity
            .as_mut()
            .unwrap()
            .structure_attribution = Some(short_attribution.clone());
        let short_identity = structure_policy_identity(&short_attribution).unwrap();
        let short_provenance = short_position.exit_parameter_provenance.as_mut().unwrap();
        short_provenance["stop_loss"]["absolute_anchor_price"] = serde_json::json!(100.5);
        short_provenance["take_profit"]["absolute_anchor_price"] = serde_json::json!(98.0);
        short_provenance["structure_policy_application"]["source_pattern_geometry"] =
            short_geometry_value;
        short_provenance["structure_policy_application"]["policy_identity"] =
            serde_json::to_value(&short_identity).unwrap();
        short_provenance["structure_policy_application"]["selected_stop_price"] =
            serde_json::json!(100.5);
        short_provenance["structure_policy_application"]["selected_target_price"] =
            serde_json::json!(98.0);
        assert_eq!(
            validated_structure_policy_anchor(&short_position, "stop_loss", now_ms),
            Some(100.5),
            "the exact mirrored bearish geometry applies only to a short position"
        );
        assert_eq!(
            validated_structure_policy_anchor(&short_position, "take_profit", now_ms),
            Some(98.0)
        );
        short_position.quantity = 1.0;
        assert_eq!(
            validated_structure_policy_anchor(&short_position, "stop_loss", now_ms),
            None,
            "a bearish source cannot protect a long position"
        );
        assert_eq!(
            validated_structure_policy_anchor(&position, "stop_loss", now_ms + 2_001),
            None
        );
        position.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["catalogue_id"] =
            serde_json::json!("CLASS-FALLING-WEDGE");
        assert_eq!(
            validated_structure_policy_anchor(&position, "take_profit", now_ms),
            None
        );
    }

    #[test]
    fn rectangle_policy_anchor_is_revalidated_by_protective_maintenance() {
        let now_ms = 1_800_000_000_500;
        let parameters = BTreeMap::from([
            ("shared_confirmed_channel_lines".to_owned(), 1.0),
            (
                "confirmed_alternating_boundary_interactions".to_owned(),
                4.0,
            ),
            ("minimum_formation_bars".to_owned(), 10.0),
            ("maximum_formation_bars".to_owned(), 100.0),
            ("maximum_boundary_drift_atr".to_owned(), 0.25),
            ("minimum_width_atr".to_owned(), 0.5),
            ("maximum_width_atr".to_owned(), 8.0),
            ("strict_closed_bar_breakout".to_owned(), 1.0),
            ("invalidation_close_reclaims_rectangle".to_owned(), 1.0),
            ("expiry_bars_after_line_confirmation".to_owned(), 20.0),
        ]);
        let parameter_hash = strategy::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .expect("canonical SHA-256 prefix")
            .to_owned();
        let geometry = strategy::StructurePatternGeometry {
            detector_id: "CLASS-RECTANGLE:v1".into(),
            observed_at_ms: Some(now_ms),
            pivots: Some(vec![
                (now_ms - 400, 101.0),
                (now_ms - 300, 100.0),
                (now_ms - 200, 101.1),
                (now_ms - 100, 100.1),
            ]),
            pivot_detection_at_ms: Some(vec![
                now_ms - 390,
                now_ms - 290,
                now_ms - 190,
                now_ms - 90,
            ]),
            pivot_confirmation_at_ms: Some(vec![
                now_ms - 380,
                now_ms - 280,
                now_ms - 180,
                now_ms - 80,
            ]),
            invalidation_anchor_index: Some(3),
            invalidation_level: Some(100.1),
            target_level: Some(102.25),
            occurred_at_ms: Some(now_ms - 400),
            detected_at_ms: Some(now_ms - 90),
            confirmed_at_ms: Some(now_ms),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: Some(now_ms + 2_000),
            harmonic_geometry: None,
        };
        let projection = strategy::StructureReversalProjection {
            detector_id: "CLASS-RECTANGLE:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            level: Some(100.1),
            target_level: Some(102.25),
            occurred_at_ms: Some(now_ms - 400),
            detected_at_ms: Some(now_ms - 90),
            confirmed_at_ms: Some(now_ms),
            expiry_at_ms: Some(now_ms + 2_000),
            pattern_geometry: Some(geometry.clone()),
            opportunity_cluster_id: Some("op1-00000000000000000000000000000001".into()),
            catalogue_id: Some("CLASS-RECTANGLE".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("CLASS-RECTANGLE:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(parameter_hash),
            parameters: Some(parameters),
            ..Default::default()
        };
        let attribution = projection
            .source_attribution(Some("range"), Some(60))
            .expect("actual typed source projection must produce attribution");
        assert!(attribution.is_valid());
        let reference = strategy::StructurePolicyReference {
            policy_id: "rectangle-policy".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "a".repeat(64)),
            profile_id: "profile-btc-v4".into(),
            profile_version: 4,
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
                pattern_id: "CLASS-RECTANGLE".into(),
                stop_anchor: "pattern_invalidation".into(),
                target_anchor: "pattern_target".into(),
            }),
        };
        let mut position = TraderPosition {
            quantity: 1.0,
            average_entry_price: 101.3,
            entry_timestamp_ms: now_ms,
            initial_risk_reference: Some(InitialRiskReference {
                schema_version: 1,
                quote_amount: Some(2.0),
                status: "complete".into(),
                ..InitialRiskReference::default()
            }),
            ..TraderPosition::default()
        };
        position.lifecycle_identity = Some(CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-1".into(),
            episode_id: "episode-1".into(),
            trade_id: "trade-1".into(),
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
            "stop_loss": {"source":"validated_class_rectangle_structure_policy", "absolute_anchor_price":100.1},
            "take_profit": {"source":"validated_class_rectangle_structure_policy", "absolute_anchor_price":102.25},
            "structure_policy_application": {
                "status":"applied",
                "catalogue_id":"CLASS-RECTANGLE",
                "policy_reference":reference,
                "detector_id":"CLASS-RECTANGLE:v1",
                "detector_version":"CLASS-RECTANGLE:v1",
                "variant_id":"default",
                "parameters_sha256":attribution.parameters_sha256,
                "opportunity_cluster_id":attribution.opportunity_cluster_id,
                "confirmed_at_ms":now_ms,
                "expiry_at_ms":now_ms + 2_000,
                "decision_timestamp_ms":now_ms,
                "policy_as_of_ms":now_ms,
                "source_insight_event_id":"insights-event:rectangle-exit-test",
                "source_pattern_geometry":geometry,
                "policy_identity":identity,
                "selected_policy_action":action,
                "action_sha256":action.sha256(),
                "stop_anchor":"pattern_invalidation",
                "target_anchor":"pattern_target",
                "selected_stop_price":100.1,
                "selected_target_price":102.25
            }
        }));

        assert_eq!(
            validated_structure_policy_anchor(&position, "stop_loss", now_ms),
            Some(100.1)
        );
        assert_eq!(
            validated_structure_policy_anchor(&position, "take_profit", now_ms),
            Some(102.25)
        );
        let trigger = profile_trigger_override_at(
            &position,
            ProfileProtectionTarget {
                net_return_percent: -0.5,
                reason: "initial-stop-floor",
            },
            now_ms,
        )
        .expect("PM consumes a fresh source-backed rectangle stop");
        assert_eq!(trigger.trigger_price, 100.1);
        assert_eq!(
            trigger.policy_source,
            "validated_class_rectangle_structure_policy_absolute_stop_anchor"
        );

        let mut expired = position.clone();
        assert_eq!(
            validated_structure_policy_anchor(&expired, "stop_loss", now_ms + 2_001),
            None
        );
        expired.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["opportunity_cluster_id"] =
            serde_json::json!("other-opportunity");
        assert_eq!(
            validated_structure_policy_anchor(&expired, "take_profit", now_ms),
            None
        );
        expired.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["opportunity_cluster_id"] =
            serde_json::json!(attribution.opportunity_cluster_id);
        expired
            .initial_risk_reference
            .as_mut()
            .unwrap()
            .quote_amount = Some(0.5);
        assert_eq!(
            validated_structure_policy_anchor(&expired, "stop_loss", now_ms),
            None
        );
    }

    #[test]
    fn profile_promotion_does_not_rewrite_an_open_positions_entry_policy() {
        let original_profile = serde_json::json!({
            "learning_profile_id": "profile-rsi-v1",
            "learning_profile_version": 1,
            "strategy_parameters": {
                "stop_loss_percent": 0.4,
                "take_profit_percent": 0.6
            }
        });
        let promoted_profile = serde_json::json!({
            "learning_profile_id": "profile-rsi-v2",
            "learning_profile_version": 2,
            "strategy_parameters": {
                "stop_loss_percent": 0.8,
                "take_profit_percent": 1.2
            }
        });
        let mut open = position(1.0, original_profile, None);
        open.strategy = Some("rsi2-oversold-rebound".into());
        open.stop_loss_percent = Some(0.4);
        open.take_profit_percent = Some(0.6);
        open.exit_parameter_provenance = Some(serde_json::json!({
            "profile_id": "profile-rsi-v1",
            "profile_version": 1,
            "stop_loss": {"source":"learned_strategy_profile", "selected_percent":0.4},
            "take_profit": {"source":"learned_strategy_profile", "selected_percent":0.6}
        }));
        let initial_risk = Some(InitialRiskReference {
            schema_version: 1,
            quote_currency: Some("USDT".into()),
            stop_loss_percent: Some(0.4),
            quote_amount: Some(0.40),
            fill_ids: vec!["entry-fill-v1".into()],
            status: "complete".into(),
        });
        open.initial_risk_reference = initial_risk.clone();

        // Promotion updates the new-entry profile snapshot. Existing position
        // protection continues to use its entry snapshot and risk denominator.
        assert_eq!(promoted_profile["learning_profile_version"], 2);
        assert_eq!(
            open.strategy_decision.as_ref().unwrap()["learning_profile_version"],
            1
        );
        let (take_profit, source) = position_take_profit_candidate(&open, 0.75);
        assert_eq!(take_profit, 0.6);
        assert_eq!(source, "learned_strategy_profile");
        assert_eq!(open.stop_loss_percent, Some(0.4));
        assert_eq!(
            open.exit_parameter_provenance.as_ref().unwrap()["profile_version"],
            1
        );
        assert_eq!(
            open.initial_risk_reference.as_ref().unwrap().quote_amount,
            initial_risk.unwrap().quote_amount
        );
        assert_eq!(
            position_exit_reason(
                false,
                false,
                false,
                false,
                false,
                0.0,
                0.4,
                false,
                false,
                false,
                false,
                0.007,
                take_profit
            ),
            Some("take-profit")
        );
    }

    #[test]
    fn selected_horizon_target_below_global_fallback_controls_the_take_profit_exit() {
        let mut selected = position(
            1.0,
            serde_json::json!({
                "learning_profile_id":"profile-rsi-v1",
                "strategy_parameters":{"take_profit_percent":0.5}
            }),
            None,
        );
        selected.strategy = Some("rsi2-oversold-rebound".into());
        selected.horizon_take_profit_percent = Some(0.5);
        selected.exit_parameter_provenance = Some(serde_json::json!({
            "profile_id":"profile-rsi-v1",
            "take_profit":{
                "source":"learned_strategy_profile",
                "selected_percent":0.5,
                "global_fallback_percent":0.75
            }
        }));

        let (selected_target, source) = position_take_profit_candidate(&selected, 0.75);
        assert_eq!(selected_target, 0.5);
        assert_eq!(source, "learned_strategy_profile");
        assert_eq!(
            position_exit_reason(
                false,
                false,
                false,
                false,
                false,
                0.0,
                0.5,
                false,
                false,
                false,
                false,
                0.006,
                selected_target,
            ),
            Some("take-profit")
        );
        assert_eq!(
            position_exit_reason(
                false, false, false, false, false, 0.0, 0.5, false, false, false, false, 0.006,
                0.75,
            ),
            None,
            "the larger global fallback would have incorrectly delayed the selected horizon exit"
        );
    }

    #[test]
    fn maximum_hold_uses_the_entry_profile_and_expires_at_the_exact_boundary() {
        let mut position = position(
            1.0,
            serde_json::json!({
                "strategy_parameters": {"maximum_hold_days": 1.5}
            }),
            None,
        );
        position.strategy = Some("rsi2-oversold-rebound".into());
        position.entry_timestamp_ms = 1_000;

        let before = maximum_hold_status(&position, 1_000 + 129_599_999);
        assert_eq!(before.status, "within_limit");
        assert_eq!(before.source, "entry_profile");
        assert_eq!(before.maximum_hold_days, Some(1.5));
        assert_eq!(before.maximum_hold_ms, Some(129_600_000));
        assert!(!before.expired);

        let at_boundary = maximum_hold_status(&position, 1_000 + 129_600_000);
        assert_eq!(at_boundary.status, "expired");
        assert_eq!(at_boundary.age_ms, Some(129_600_000));
        assert!(at_boundary.expired);
        let exit_reason = |expired| {
            position_exit_reason(
                false, false, false, false, false, 0.0, 0.5, false, false, false, expired, 0.0, 0.8,
            )
        };
        assert_eq!(exit_reason(before.expired), None);
        assert_eq!(exit_reason(at_boundary.expired), Some("maximum-hold"));
    }

    #[test]
    fn maximum_hold_uses_catalog_default_only_for_missing_legacy_parameter() {
        let mut position = position(1.0, serde_json::json!({"strategy_parameters": {}}), None);
        position.strategy = Some("rsi2-oversold-rebound".into());
        position.entry_timestamp_ms = 1_000;
        let status = maximum_hold_status(&position, 1_000 + 5 * 86_400_000);
        assert_eq!(status.status, "expired");
        assert_eq!(status.source, "catalog_default");
        assert_eq!(status.maximum_hold_days, Some(5.0));
        assert_eq!(status.age_ms, Some(5 * 86_400_000));
    }

    #[test]
    fn maximum_hold_does_not_infer_duration_from_unknown_or_invalid_inputs() {
        let mut position = position(
            1.0,
            serde_json::json!({"strategy_parameters": {"maximum_hold_days": 1.0}}),
            None,
        );
        position.strategy = Some("rsi2-oversold-rebound".into());
        assert_eq!(
            maximum_hold_status(&position, 10 * 86_400_000).status,
            "unknown_entry_timestamp"
        );
        assert!(!maximum_hold_status(&position, 10 * 86_400_000).expired);

        position.entry_timestamp_ms = 1;
        position.strategy_decision.as_mut().unwrap()["strategy_parameters"]["maximum_hold_days"] =
            serde_json::json!(0.5);
        let invalid = maximum_hold_status(&position, 10 * 86_400_000);
        assert_eq!(invalid.status, "invalid_profile_parameter");
        assert!(!invalid.expired);

        position.strategy_decision.as_mut().unwrap()["strategy_parameters"]["maximum_hold_days"] =
            serde_json::json!(1.0);
        let future = maximum_hold_status(&position, 0);
        assert_eq!(future.status, "invalid_entry_timestamp");
        assert!(!future.expired);

        position.strategy = Some("live-momentum".into());
        assert_eq!(
            maximum_hold_status(&position, u64::MAX).status,
            "not_applicable"
        );
    }

    #[test]
    fn maximum_hold_exit_preserves_prior_reasons_and_hard_stop_priority() {
        let reason = |signal_managed_strategy,
                      immediate_exit_return_fraction,
                      profit_protection_exit,
                      maximum_hold_expired,
                      research_exit| {
            position_exit_reason(
                false,
                false,
                research_exit,
                false,
                signal_managed_strategy,
                immediate_exit_return_fraction,
                0.5,
                profit_protection_exit,
                false,
                false,
                maximum_hold_expired,
                0.0,
                0.8,
            )
        };
        assert_eq!(reason(true, 0.0, false, true, false), Some("maximum-hold"));
        assert_eq!(reason(true, 0.0, false, false, false), None);
        assert_eq!(reason(false, -0.005, true, true, false), Some("stop-loss"));
        assert_eq!(
            reason(false, 0.0, true, true, false),
            Some("profit-protection")
        );
        assert_eq!(
            reason(true, 0.0, false, true, true),
            Some("research-regime-exit")
        );
        assert_eq!(
            position_exit_reason(
                false, false, false, false, true, 0.0, 0.5, false, true, false, false, 0.0, 0.8,
            ),
            Some("trailing-stop"),
            "profile protection remains active for a signal-managed strategy"
        );
    }

    #[test]
    fn threshold_profit_exits_are_disabled_only_for_live_insight_strategies() {
        let mut live = position(1.0, serde_json::json!({}), None);
        live.strategy = Some("live-momentum".into());
        assert!(!threshold_profit_exits_enabled(&live));

        let mut historical = position(1.0, serde_json::json!({}), None);
        historical.strategy = Some("rsi2-oversold-rebound".into());
        assert!(threshold_profit_exits_enabled(&historical));

        let live_reason = position_exit_reason(
            false,
            false,
            false,
            false,
            false,
            0.01,
            0.5,
            false,
            false,
            false,
            false,
            0.01,
            f64::INFINITY,
        );
        assert_eq!(
            live_reason, None,
            "profit alone does not close a live thesis"
        );
        let hard_stop_reason = position_exit_reason(
            false,
            false,
            false,
            false,
            false,
            -0.006,
            0.5,
            false,
            false,
            false,
            false,
            0.0,
            f64::INFINITY,
        );
        assert_eq!(hard_stop_reason, Some("stop-loss"));
    }

    #[test]
    fn monthly_momentum_global_fallbacks_do_not_create_fixed_protection() {
        let strategy = Strategy::from_name("risk-adjusted-monthly-momentum").unwrap();
        assert!(!strategy.uses_protective_stops());
        assert!(!strategy.uses_fixed_take_profit());

        // The configured global defaults are not an active stop or target for
        // this strategy. Its exits come from strategy invalidation/rebalance.
        assert_eq!(
            position_exit_reason(
                false, false, false, false, true, -0.01, 0.5, false, false, false, false, 0.01,
                0.75,
            ),
            None
        );
        assert_eq!(
            position_exit_reason(
                false, false, true, false, true, -0.01, 0.5, false, false, false, false, 0.01,
                0.75,
            ),
            Some("research-regime-exit")
        );
    }

    #[test]
    fn profile_trailing_policy_uses_net_executable_peak_and_is_restart_durable() {
        let mut position = position(
            1.0,
            serde_json::json!({
                "learning_profile_id":"profile-v1",
                "learning_profile_version":1,
                "strategy_parameters": {
                    "trailing_activation_percent":0.30,
                    "trailing_distance_percent":0.15,
                    "breakeven_activation_percent":0.25
                }
            }),
            None,
        );
        position.strategy = Some("live-momentum".into());
        let activated = profile_exit_protection_state(&position, 0.40);
        assert_eq!(activated.trailing_peak_return_percent, Some(0.40));
        assert!(activated.breakeven_activated);
        assert!(!activated.trailing_stop_exit);
        assert!(!activated.breakeven_exit);

        position.trailing_peak_return_percent = activated.trailing_peak_return_percent;
        position.breakeven_protection_activated = activated.breakeven_activated;
        let restored: TraderPosition =
            serde_json::from_value(serde_json::to_value(position).unwrap()).unwrap();
        assert_eq!(restored.trailing_peak_return_percent, Some(0.40));
        assert!(restored.breakeven_protection_activated);

        let trail_exit = profile_exit_protection_state(&restored, 0.25);
        assert!(trail_exit.trailing_stop_exit);
        assert!(!trail_exit.breakeven_exit);
        assert_eq!(
            position_exit_reason(
                false, false, false, false, false, 0.0, 0.5, false, true, false, false, 0.0, 0.8
            ),
            Some("trailing-stop")
        );
    }

    #[test]
    fn breakeven_policy_is_disabled_at_zero_and_exits_at_net_flat_after_activation() {
        let mut disabled = position(
            1.0,
            serde_json::json!({
                "strategy_parameters": {
                    "trailing_activation_percent":0.0,
                    "trailing_distance_percent":0.0,
                    "breakeven_activation_percent":0.0
                }
            }),
            None,
        );
        disabled.strategy = Some("live-momentum".into());
        let off = profile_exit_protection_state(&disabled, -0.01);
        assert!(!off.breakeven_activated);
        assert!(!off.breakeven_exit);

        disabled.strategy_decision.as_mut().unwrap()["strategy_parameters"]["breakeven_activation_percent"] =
            serde_json::json!(0.25);
        disabled.breakeven_protection_activated = true;
        let at_flat = profile_exit_protection_state(&disabled, 0.0);
        assert!(at_flat.breakeven_exit);
        assert_eq!(
            position_exit_reason(
                false, false, false, false, false, 0.0, 0.5, false, false, true, false, 0.0, 0.8
            ),
            Some("breakeven-protection")
        );
    }

    #[test]
    fn exploratory_profit_exits_use_maker_cost_but_immediate_exits_use_taker_cost() {
        let exploratory = TraderPosition {
            exploratory: true,
            ..TraderPosition::default()
        };
        let strict = TraderPosition::default();
        assert_eq!(
            position_exit_fee_rate(&exploratory, true),
            configured_maker_fee_rate()
        );
        assert_eq!(
            position_exit_fee_rate(&exploratory, false),
            configured_taker_fee_rate()
        );
        assert_eq!(
            position_exit_fee_rate(&strict, true),
            configured_taker_fee_rate()
        );
    }

    #[test]
    fn profit_protection_activation_uses_net_return_after_entry_and_exit_fees() {
        let parameters = ProfitProtectionParameters {
            activation_percent: 0.15,
            giveback_percent: 0.05,
            minimum_lock_percent: 0.0,
        };
        let mut long = position(1.0, serde_json::json!({}), None);
        long.entry_fees = 0.10;
        let below_net_floor = net_exit_return_fraction(&long, 100.30, 0.001);
        assert!((below_net_floor * 100.0 - 0.0997).abs() < 1e-9);
        assert_eq!(
            profit_protection_state(&long, below_net_floor * 100.0, parameters),
            (None, false),
            "gross return above 0.15% does not activate below 0.15% after both fees"
        );
        let above_net_floor = net_exit_return_fraction(&long, 100.351, 0.001);
        assert!(above_net_floor * 100.0 > parameters.activation_percent);
        assert!(
            profit_protection_state(&long, above_net_floor * 100.0, parameters)
                .0
                .is_some()
        );

        let mut short = position(-1.0, serde_json::json!({}), None);
        short.entry_fees = 0.10;
        let short_net = net_exit_return_fraction(&short, 99.649, 0.001);
        assert!(short_net * 100.0 > parameters.activation_percent);
        assert!(
            profit_protection_state(&short, short_net * 100.0, parameters)
                .0
                .is_some()
        );
    }

    #[test]
    fn profit_protection_activation_price_uses_sourced_net_fee_basis_for_both_sides() {
        for quantity in [1.0, -1.0] {
            let mut position = position(
                quantity,
                serde_json::json!({
                    "strategy_parameters": {
                        "profit_protection_activation_percent": 0.15
                    }
                }),
                None,
            );
            position.exploratory = true;
            position.entry_fees = 0.10;
            position.exit_parameter_provenance = Some(serde_json::json!({
                "profit_protection": {
                    "source": "validated_exit_policy",
                    "activation_percent": 0.15
                }
            }));

            let trigger = profit_protection_activation_price(&position).unwrap();
            let exit_fee_rate = position_exit_fee_rate(&position, true);
            let trigger_return =
                net_exit_return_fraction(&position, trigger, exit_fee_rate) * 100.0;
            let quantity_abs = position.quantity.abs();
            let direction = position.quantity.signum();
            let taker_fee_rate = position_exit_fee_rate(&position, false);
            let break_even_price = (position.entry_fees
                + direction * quantity_abs * position.average_entry_price)
                / (quantity_abs * (direction - taker_fee_rate));

            assert!((trigger_return - 0.15).abs() < 1e-9);
            if quantity > 0.0 {
                assert!(trigger > break_even_price);
            } else {
                assert!(trigger < break_even_price);
            }
        }
    }

    #[test]
    fn profile_bound_profit_protection_activation_and_giveback_select_exit_reason() {
        let mut long = position(
            1.0,
            serde_json::json!({
                "strategy_parameters": {
                    "profit_protection_activation_percent": 0.20,
                    "profit_protection_giveback_percent": 0.10,
                    "profit_protection_minimum_lock_percent": 0.05
                }
            }),
            None,
        );
        long.strategy = Some("live-momentum".into());
        long.exploratory = true;
        long.entry_fees = 0.10;
        let catalog_specs = Strategy::from_name("live-momentum")
            .unwrap()
            .parameter_specs();
        for (key, value) in [
            ("profit_protection_activation_percent", 0.20),
            ("profit_protection_giveback_percent", 0.10),
            ("profit_protection_minimum_lock_percent", 0.05),
        ] {
            let spec = catalog_specs
                .iter()
                .find(|spec| spec.key.as_str() == key)
                .expect("profit protection field is in the selected strategy catalog");
            assert!((spec.min..=spec.max).contains(&value), "{key}");
        }
        let parameters = profit_protection_parameters(&long);
        assert_eq!(parameters.activation_percent, 0.20);
        assert_eq!(parameters.giveback_percent, 0.10);
        assert_eq!(parameters.minimum_lock_percent, 0.05);
        let profit_exit_fee_rate = position_exit_fee_rate(&long, true);
        let return_at = |target_percent: f64| {
            let executable_bid =
                (100.0 + long.entry_fees + target_percent) / (1.0 - profit_exit_fee_rate);
            net_exit_return_fraction(&long, executable_bid, profit_exit_fee_rate) * 100.0
        };

        let below_activation = return_at(0.199);
        assert!(below_activation < parameters.activation_percent);
        let (peak, triggered) = profit_protection_state(&long, below_activation, parameters);
        assert_eq!(peak, None);
        assert!(
            !triggered,
            "sub-activation net return does not start protection"
        );

        let activated_return = return_at(0.201);
        assert!(activated_return > parameters.activation_percent);
        let (peak, triggered) = profit_protection_state(&long, activated_return, parameters);
        assert_eq!(peak, Some(activated_return));
        assert!(!triggered, "activation alone does not close the position");
        let mut peaked_long = long.clone();
        peaked_long.profit_protection_peak_return_percent = peak;

        let just_above_giveback_return = return_at(0.1011);
        let (_, just_above_giveback) =
            profit_protection_state(&peaked_long, just_above_giveback_return, parameters);
        assert!(
            !just_above_giveback,
            "return above the giveback floor remains open"
        );
        let giveback_return = return_at(0.1009);
        let (_, giveback_crossed) =
            profit_protection_state(&peaked_long, giveback_return, parameters);
        assert!(
            giveback_crossed,
            "profile giveback crossing triggers protection"
        );
        assert_eq!(
            position_exit_reason(
                false,
                false,
                false,
                false,
                false,
                giveback_return / 100.0,
                0.5,
                giveback_crossed,
                false,
                false,
                false,
                giveback_return / 100.0,
                0.8,
            ),
            Some("profit-protection")
        );
    }

    fn position(quantity: f64, decision: serde_json::Value, peak: Option<f64>) -> TraderPosition {
        serde_json::from_value(serde_json::json!({
            "quantity": quantity,
            "average_entry_price": 100.0,
            "entry_fees": 0.0,
            "realized_pnl": 0.0,
            "strategy_decision": decision,
            "profit_protection_peak_return_percent": peak
        }))
        .unwrap()
    }

    fn invalidated_rev_sfp_fixture(
        now_ms: u64,
    ) -> (
        TraderPosition,
        strategy::Signal,
        strategy::StructureAttribution,
    ) {
        let parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("penetration_atr_max".to_owned(), 0.25),
        ]);
        let parameters_hash = strategy::StructureAttribution::parameters_sha256_for(&parameters);
        let projection: strategy::StructureReversalProjection =
            serde_json::from_value(serde_json::json!({
                "detector_id":"REV-SFP:v1",
                "result":"match",
                "direction":"bullish",
                "timeframe_ms":60000,
                "availability":"available",
                "market_stream_status":"continuous",
                "volume_status":"complete",
                "observed_at_ms":now_ms - 1,
                "level":100.0,
                "sweep_extreme":99.0,
                "target_level":103.0,
                "atr_at_sweep":2.0,
                "penetration_atr":0.1,
                "occurred_at_ms":now_ms - 100,
                "detected_at_ms":now_ms - 80,
                "confirmed_at_ms":now_ms - 50,
                "expiry_at_ms":now_ms + 60000,
                "confirmation_bars":1,
                "opportunity_cluster_id":"op1-0123456789abcdef0123456789abcdef",
                "catalogue_id":"REV-SFP",
                "opportunity_identity_version":1,
                "detector_version":"REV-SFP:v1",
                "variant_id":"default",
                "parameters_sha256":parameters_hash.strip_prefix("sha256:").unwrap(),
                "parameters":parameters,
            }))
            .unwrap();
        let attribution = projection
            .source_attribution(Some("range"), None)
            .expect("fixture is exact source-issued REV-SFP attribution");
        let policy_reference = strategy::StructurePolicyReference {
            policy_id: "rev-sfp-policy".into(),
            policy_version: 3,
            policy_hash: "sha256:policy".into(),
            profile_id: "profile-1".into(),
            profile_version: 2,
        };
        let mut position = position(1.0, serde_json::json!({}), None);
        position.strategy = Some("live-momentum".into());
        position.entry_timestamp_ms = now_ms - 25;
        position.lifecycle_identity = Some(CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-1".into(),
            episode_id: "episode-1".into(),
            trade_id: "trade-1".into(),
            profile_id: Some("profile-1".into()),
            profile_hash: None,
            profile_version: Some(2),
            structure_attribution: Some(attribution.clone()),
            structure_policy_reference: Some(policy_reference.clone()),
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            source: "auto_trader_entry_reservation".into(),
        });
        position.exit_parameter_provenance = Some(serde_json::json!({
            "profile_id":"profile-1",
            "profile_version":2,
            "stop_loss": {
                "source":"validated_rev_sfp_structure_policy",
                "absolute_anchor_price":98.8
            },
            "structure_policy_application": {
                "status":"applied",
                "catalogue_id":"REV-SFP",
                "detector_id":"REV-SFP:v1",
                "detector_version":"REV-SFP:v1",
                "variant_id":"default",
                "parameters_sha256":attribution.parameters_sha256,
                "opportunity_cluster_id":attribution.opportunity_cluster_id,
                "policy_reference":policy_reference,
                "stop_anchor":"sweep_extreme_plus_atr_buffer",
                "stop_buffer_atr":0.1
            }
        }));
        let mut projection = projection;
        projection.result = "terminal_invalidated".into();
        projection.invalidated_at_ms = Some(now_ms - 1);
        projection.terminal_disposition = Some(strategy::TerminalStructureDisposition {
            detector_id: "REV-SFP:v1".into(),
            reason: strategy::TerminalStructureReason::Invalidated,
            opportunity_cluster_id: attribution.opportunity_cluster_id.clone(),
            source_time_ms: now_ms - 1,
            event_epoch: 8,
            cursor: 21,
        });
        let signal = strategy::Signal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 0.8,
            timestamp: now_ms,
            stale: false,
            score: 0.8,
            ranging_probability: Some(0.8),
            range_location: Some(0.2),
            components: strategy::SignalComponents::default(),
            strategy_candidate: true,
            strategy: Some("live-momentum".into()),
            strategy_decision: None,
            market_regime: Some("range".into()),
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: vec![projection],
            continuations: Vec::new(),
        };
        (position, signal, attribution)
    }

    #[test]
    fn selected_structure_invalidation_selects_and_persists_exact_exit_reason() {
        let now_ms = 1_800_000_000_100;
        let (position, signal, attribution) = invalidated_rev_sfp_fixture(now_ms);
        let evidence = structural_invalidation_evidence(
            &position,
            std::slice::from_ref(&signal),
            "BTC-USDT",
            "live-momentum",
            now_ms,
        )
        .expect("fresh exact terminal invalidation exits the selected structure position");
        assert_eq!(evidence["status"], "confirmed_invalidated");
        assert_eq!(evidence["catalogue_id"], attribution.catalogue_id);
        assert_eq!(
            evidence["opportunity_cluster_id"],
            attribution.opportunity_cluster_id
        );
        assert_eq!(evidence["source_time_ms"], now_ms - 1);
        assert_eq!(evidence["event_epoch"], 8);
        assert_eq!(evidence["cursor"], 21);
        assert_eq!(evidence["selected_stop_anchor_price"], 98.8);

        let reason = select_position_exit_reason(None, true);
        assert_eq!(reason, Some("structural-invalidation"));
        assert_eq!(
            select_position_exit_reason(Some("stop-loss"), true),
            Some("stop-loss")
        );
        let order = new_position_exit_order(
            now_ms,
            "BTC-USDT",
            "sell",
            reason.unwrap(),
            &position,
            position.quantity,
            position.quantity * position.average_entry_price,
        );
        let persisted_order = serde_json::to_value(order).unwrap();
        assert_eq!(persisted_order["purpose"], "structural-invalidation");
    }

    #[test]
    fn structural_invalidation_rejects_stale_future_expired_and_mismatched_evidence() {
        let now_ms = 1_800_000_000_100;
        let (position, signal, _) = invalidated_rev_sfp_fixture(now_ms);
        let accepted = |candidate: &TraderPosition, event: &strategy::Signal, at: u64| {
            structural_invalidation_evidence(
                candidate,
                std::slice::from_ref(event),
                "BTC-USDT",
                "live-momentum",
                at,
            )
            .is_some()
        };
        assert!(accepted(&position, &signal, now_ms));

        let mut stale = signal.clone();
        stale.stale = true;
        assert!(!accepted(&position, &stale, now_ms));
        let mut future = signal.clone();
        future.timestamp = now_ms + 1;
        assert!(!accepted(&position, &future, now_ms));
        assert!(!accepted(
            &position,
            &signal,
            now_ms + MAX_SIGNAL_AGE_SECONDS * 1_000 + 1
        ));

        let mut expired = signal.clone();
        expired.candle_reversals[0]
            .terminal_disposition
            .as_mut()
            .unwrap()
            .reason = strategy::TerminalStructureReason::Expired;
        expired.candle_reversals[0].result = "terminal_expired".into();
        assert!(!accepted(&position, &expired, now_ms));
        let mut mismatched = signal.clone();
        mismatched.candle_reversals[0]
            .terminal_disposition
            .as_mut()
            .unwrap()
            .opportunity_cluster_id = "op1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into();
        assert!(!accepted(&position, &mismatched, now_ms));
        let mut zero_cursor = signal.clone();
        zero_cursor.candle_reversals[0]
            .terminal_disposition
            .as_mut()
            .unwrap()
            .cursor = 0;
        assert!(!accepted(&position, &zero_cursor, now_ms));
        let mut before_entry = signal.clone();
        before_entry.candle_reversals[0]
            .terminal_disposition
            .as_mut()
            .unwrap()
            .source_time_ms = now_ms - 26;
        before_entry.candle_reversals[0].observed_at_ms = Some(now_ms - 26);
        before_entry.candle_reversals[0].invalidated_at_ms = Some(now_ms - 26);
        assert!(!accepted(&position, &before_entry, now_ms));
        assert!(!accepted(&position, &signal, now_ms + 20_001));
    }

    #[test]
    fn strategy_parameters_and_legacy_aliases_are_bounded() {
        let defaults = profit_protection_parameters(&position(1.0, serde_json::json!({}), None));
        assert_eq!(
            defaults.activation_percent,
            DEFAULT_PROFIT_PROTECTION_ACTIVATION_PERCENT
        );
        assert_eq!(
            defaults.giveback_percent,
            DEFAULT_PROFIT_PROTECTION_GIVEBACK_PERCENT
        );
        assert_eq!(
            defaults.minimum_lock_percent,
            DEFAULT_PROFIT_PROTECTION_MINIMUM_LOCK_PERCENT
        );

        let custom = profit_protection_parameters(&position(
            1.0,
            serde_json::json!({
                "strategy_parameters": {
                    "profit_protection_activation_percent": 9.0,
                    "profit_protection_giveback_percent": 0.001,
                    "profit_protection_minimum_lock_percent": 1.0
                }
            }),
            None,
        ));
        assert_eq!(custom.activation_percent, 0.50);
        assert_eq!(custom.giveback_percent, 0.05);
        assert_eq!(custom.minimum_lock_percent, 0.20);

        let legacy = profit_protection_parameters(&position(
            1.0,
            serde_json::json!({
                "strategy_parameters": {
                    "scout_profit_activation_percent": 0.25,
                    "scout_profit_giveback_percent": 0.1,
                    "scout_profit_minimum_lock_percent": 0.05
                }
            }),
            None,
        ));
        assert_eq!(legacy.activation_percent, 0.25);
        assert_eq!(legacy.giveback_percent, 0.1);
        assert_eq!(legacy.minimum_lock_percent, 0.05);
    }

    #[test]
    fn peak_profit_is_raised_and_giveback_crosses_the_minimum_lock_floor() {
        let open_position = position(1.0, serde_json::json!({}), Some(1.0));
        let parameters = ProfitProtectionParameters {
            activation_percent: 1.0,
            giveback_percent: 0.5,
            minimum_lock_percent: 0.25,
        };
        assert_eq!(
            profit_protection_state(&open_position, 1.5, parameters),
            (Some(1.5), false)
        );
        assert_eq!(
            profit_protection_state(&open_position, 1.0, parameters),
            (Some(1.0), false)
        );
        assert_eq!(
            profit_protection_state(&open_position, 0.5, parameters),
            (Some(1.0), true)
        );
        assert_eq!(
            profit_protection_state(&position(1.0, serde_json::json!({}), None), 0.5, parameters),
            (None, false)
        );
    }

    #[test]
    fn retired_historical_price_path_is_ignored_and_live_exit_uses_current_state() {
        let parameters = ProfitProtectionParameters {
            activation_percent: 0.1,
            giveback_percent: 0.2,
            minimum_lock_percent: 0.0,
        };
        let long: TraderPosition = serde_json::from_value(serde_json::json!({
            "quantity": 1.0, "average_entry_price": 100.0, "entry_fees": 0.0,
            "realized_pnl": 0.0,
            "price_path": [
                {"timestamp":1,"bid":-1.0,"ask":101.0},
                {"timestamp":2,"bid":101.0,"ask":102.0},
                {"timestamp":3,"bid":100.5,"ask":101.0}
            ]
        }))
        .unwrap();
        assert_eq!(
            profit_protection_state(&long, 0.0, parameters),
            (None, false)
        );

        let short: TraderPosition = serde_json::from_value(serde_json::json!({
            "quantity": -1.0, "average_entry_price": 100.0, "entry_fees": 0.0,
            "realized_pnl": 0.0,
            "price_path": [{"timestamp":1,"bid":98.0,"ask":99.0}]
        }))
        .unwrap();
        assert_eq!(
            profit_protection_state(&short, 0.0, parameters),
            (None, false)
        );
    }

    #[test]
    fn thesis_failure_requires_distinct_invalidated_snapshots_regardless_of_pnl() {
        let first = next_thesis_failure_confirmation(0, 0, Some(100), true, 2);
        assert_eq!(first, (1, 100));
        assert_eq!(
            next_thesis_failure_confirmation(first.0, first.1, Some(100), true, 2),
            first,
            "reprocessing one snapshot must not count twice"
        );
        let second = next_thesis_failure_confirmation(first.0, first.1, Some(200), true, 2);
        assert_eq!(second, (2, 200));
        assert_eq!(
            next_thesis_failure_confirmation(second.0, second.1, Some(300), false, 2),
            (0, 0),
            "an active signal resets invalidation evidence"
        );
    }

    #[test]
    fn thesis_failure_defaults_come_from_each_strategy_parameter_spec() {
        let mut position = position(
            1.0,
            serde_json::json!({
                "strategy": "live-momentum",
                "strategy_parameters": {}
            }),
            None,
        );
        position.strategy = Some("live-momentum".into());
        let parameters = thesis_failure_parameters(&position).unwrap();
        let specs = Strategy::LiveMomentum.parameter_specs();
        let activation = specs
            .iter()
            .find(|spec| spec.key == StrategyParameterKey::ThesisFailureLossActivationPercent)
            .unwrap();
        let confirmations = specs
            .iter()
            .find(|spec| spec.key == StrategyParameterKey::ThesisFailureConfirmationSamples)
            .unwrap();
        let minimum_strength = specs
            .iter()
            .find(|spec| spec.key == StrategyParameterKey::ThesisFailureMinimumSignalStrength)
            .unwrap();
        assert_eq!(
            parameters,
            (
                activation.default,
                confirmations.default as u32,
                minimum_strength.default
            )
        );
    }

    #[test]
    fn thesis_failure_uses_only_fresh_opposing_strategy_signals() {
        let signal = |strategy: &str, direction: &str, timestamp, stale| Signal {
            range_location: None,
            symbol: "BTC-USDT".into(),
            direction: direction.into(),
            strength: 0.8,
            timestamp,
            stale,
            score: 0.8,
            ranging_probability: None,
            components: Default::default(),
            strategy_candidate: true,
            strategy: Some(strategy.into()),
            strategy_decision: None,
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let bearish = vec![signal("live-momentum", "bearish", 9_500, false)];
        assert_eq!(
            opposing_strategy_signal_strength(&bearish, "live-momentum", "BTC-USDT", 1.0, 10_000),
            Some((0.8, 9_500))
        );
        assert_eq!(
            opposing_strategy_signal_strength(&bearish, "live-momentum", "BTC-USDT", -1.0, 10_000),
            None
        );
        let wrong_strategy = vec![signal("live-trade-flow", "bearish", 9_500, false)];
        assert_eq!(
            opposing_strategy_signal_strength(
                &wrong_strategy,
                "live-momentum",
                "BTC-USDT",
                1.0,
                10_000
            ),
            None
        );
        let stale = vec![signal("live-momentum", "bearish", 9_000, true)];
        assert_eq!(
            opposing_strategy_signal_strength(&stale, "live-momentum", "BTC-USDT", 1.0, 10_000),
            None
        );
    }
}
