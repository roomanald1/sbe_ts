use crate::{
    SignalDirection, StrategyDecision, StrategyParameterKey, StrategySignal,
    regime_conditioned_parameter_value, strategy_parameter_value,
};

fn structure_policy_entry_rejection_reason(insight: &StrategySignal<'_>) -> Option<&'static str> {
    let policy = insight.structure_policy?;
    let signal = insight.signal?;
    if signal.stale {
        return Some("Current strategy signal is stale");
    }
    if !policy.action.is_valid()
        || !policy.opportunity.is_valid()
        || !policy.opportunity.has_verified_parameters()
    {
        return Some("Validated structure policy or opportunity contract is unsupported");
    }
    let identity = crate::StructurePolicyIdentity {
        schema_version: crate::StructurePolicyIdentity::SCHEMA_VERSION.to_owned(),
        catalogue_id: policy.opportunity.catalogue_id.clone(),
        detector_id: policy.opportunity.detector_id.clone(),
        detector_version: policy.opportunity.detector_version.clone(),
        variant_id: policy.opportunity.variant_id.clone(),
        parameters_sha256: policy.opportunity.parameters_sha256.clone(),
        parameters: policy.opportunity.parameters.clone(),
        context: policy.opportunity.context.clone(),
    };
    if !policy.action.matches_identity(&identity) {
        return Some("Structure policy action does not match its exact source identity");
    }
    if !matches!(
        policy.opportunity.catalogue_id.as_str(),
        "REV-SFP" | "REV-123"
    ) {
        return Some("Structure policy opportunity is unsupported by absorption pressure");
    }
    let Some(strategy) = insight.strategy else {
        return Some("Validated structure policy strategy identity is unavailable");
    };
    let Some(decision) = signal.strategy_decision.as_ref() else {
        return Some("Validated structure policy profile identity is unavailable");
    };
    let Some(profile_id) = decision
        .get("learning_profile_id")
        .and_then(|value| value.as_str())
    else {
        return Some("Validated structure policy profile identity is unavailable");
    };
    let Some(profile_symbol) = decision
        .get("learning_profile_symbol")
        .and_then(|value| value.as_str())
    else {
        return Some("Validated structure policy profile identity is unavailable");
    };
    let Some(profile_version) = decision
        .get("learning_profile_version")
        .and_then(|value| value.as_u64())
    else {
        return Some("Validated structure policy profile identity is unavailable");
    };
    let expected_profile_id =
        crate::profile_id(profile_symbol, strategy.as_str(), insight.parameters);
    if strategy != crate::Strategy::LiveAbsorptionPressure
        || profile_symbol != signal.symbol
        || expected_profile_id != profile_id
        || !policy
            .reference
            .matches_profile(profile_id, profile_version)
    {
        return Some("Validated structure policy profile identity does not match");
    }

    let expected_direction = match insight.direction {
        Some(SignalDirection::Long) => "bullish",
        Some(SignalDirection::Short) => "bearish",
        _ => return Some("Validated structure opportunity direction is unsupported"),
    };
    let Some(context) = policy.opportunity.context.as_ref() else {
        return Some("Validated structure opportunity lifecycle context is unavailable");
    };
    if context.direction.as_deref() != Some(expected_direction)
        || context
            .occurred_at_ms
            .is_some_and(|timestamp| timestamp > signal.timestamp)
        || context
            .detected_at_ms
            .is_some_and(|timestamp| timestamp > signal.timestamp)
        || context
            .confirmed_at_ms
            .is_none_or(|timestamp| timestamp > signal.timestamp)
        || context
            .expiry_at_ms
            .is_none_or(|timestamp| timestamp <= signal.timestamp)
    {
        return Some("Validated structure opportunity is stale or mismatched");
    }

    let exact_current_source = signal.candle_reversals.iter().any(|projection| {
        projection
            .observed_at_ms
            .is_some_and(|timestamp| timestamp <= signal.timestamp)
            && projection
                .confirmed_at_ms
                .is_some_and(|timestamp| timestamp <= signal.timestamp)
            && projection
                .expiry_at_ms
                .is_some_and(|timestamp| timestamp > signal.timestamp)
            && projection
                .invalidated_at_ms
                .is_none_or(|timestamp| timestamp > signal.timestamp)
            && projection
                .expired_at_ms
                .is_none_or(|timestamp| timestamp > signal.timestamp)
            && projection
                .source_attribution(signal.market_regime.as_deref(), None)
                .as_ref()
                == Some(&policy.opportunity)
    });
    if !exact_current_source {
        return Some("Validated structure opportunity does not match the current source event");
    }
    if policy.action.entry_buffer_atr.is_some() {
        return Some("Structure policy entry buffer is unsupported by absorption pressure");
    }
    match policy.action.entry_timing.as_str() {
        "confirmation_close" => None,
        _ => Some("Structure policy entry timing is unsupported by absorption pressure"),
    }
}

pub(crate) fn evaluate(insight: &StrategySignal<'_>) -> Result<StrategyDecision, String> {
    if let Some(decision) =
        insight.position_decision(should_exit_when_disabled(insight.strategy_enabled), false)
    {
        return Ok(decision);
    }
    let Some(signal) = insight.signal.as_ref() else {
        return Ok(StrategyDecision::Reject);
    };
    let Some(minimum) = regime_conditioned_parameter_value(
        signal,
        &insight.parameters,
        StrategyParameterKey::MinimumAbsorptionPressure,
    ) else {
        return Ok(StrategyDecision::Reject);
    };
    let Some(minimum_strength) = strategy_parameter_value(
        &insight.parameters,
        StrategyParameterKey::MinimumSignalStrength,
    ) else {
        return Ok(StrategyDecision::Reject);
    };
    if !signal.strength.is_finite() || signal.strength < minimum_strength {
        return Ok(StrategyDecision::Reject);
    }
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Ok(StrategyDecision::Reject),
    };
    let baseline_enters = signal
        .components
        .pressure_without_price_move
        .is_some_and(|value| -side * value >= minimum);
    Ok(
        if !baseline_enters || structure_policy_entry_rejection_reason(insight).is_some() {
            StrategyDecision::Reject
        } else {
            StrategyDecision::Enter
        },
    )
}

pub(crate) fn entry_rejection_reason(insight: &StrategySignal<'_>) -> Option<String> {
    let Some(signal) = insight.signal.as_ref() else {
        return Some("No live insight signal was provided".to_owned());
    };
    let Some(minimum_strength) = strategy_parameter_value(
        &insight.parameters,
        StrategyParameterKey::MinimumSignalStrength,
    ) else {
        return Some("Learned parameter minimum_signal_strength is unavailable".to_owned());
    };
    if !signal.strength.is_finite() || signal.strength < minimum_strength {
        let observed = if signal.strength.is_finite() {
            format!("{:.3}", signal.strength)
        } else {
            "non-finite".to_owned()
        };
        return Some(format!("Strength {observed} < {:.3}", minimum_strength));
    }
    let Some(minimum) = regime_conditioned_parameter_value(
        signal,
        &insight.parameters,
        StrategyParameterKey::MinimumAbsorptionPressure,
    ) else {
        return Some("Learned parameter minimum_absorption_pressure is unavailable".to_owned());
    };
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Some(SignalDirection::non_directional_reason(&signal.direction)),
    };
    let directional = signal
        .components
        .pressure_without_price_move
        .map(|value| -side * value);
    if directional.is_some_and(|value| value >= minimum) {
        return structure_policy_entry_rejection_reason(insight).map(str::to_owned);
    }
    let observed = match directional {
        Some(value) if value.is_finite() => format!("{value:.3}"),
        Some(_) => "non-finite".to_owned(),
        None => "unavailable".to_owned(),
    };
    Some(format!(
        "Opposing absorption pressure {observed}; requires at least {minimum:.3}"
    ))
}

pub(super) fn should_exit_when_disabled(enabled: bool) -> bool {
    !enabled
}
pub(super) fn description() -> &'static str {
    "shared StopMarket protective stop and IOC stop/target exits; disabling this strategy closes its attributed positions"
}

#[cfg(test)]
mod entry_gate_edges {
    use super::*;
    use crate::{Signal, SignalComponents};
    use std::collections::BTreeMap;

    #[test]
    fn opposing_pressure_floor_accepts_at_threshold_for_both_sides() {
        let parameters = BTreeMap::from([
            ("minimum_absorption_pressure".to_owned(), 0.2),
            ("minimum_signal_strength".to_owned(), 0.3),
        ]);
        for (direction, pressure, expected) in [
            ("bullish", -0.2, StrategyDecision::Enter),
            ("bullish", -0.199, StrategyDecision::Reject),
            ("bearish", 0.2, StrategyDecision::Enter),
            ("bearish", 0.199, StrategyDecision::Reject),
        ] {
            let signal = Signal {
                symbol: "BTC-USDT".into(),
                direction: direction.into(),
                strength: 0.3,
                components: SignalComponents {
                    pressure_without_price_move: Some(pressure),
                    ..Default::default()
                },
                market_regime: Some("trend".into()),
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..Default::default()
            };
            assert_eq!(
                evaluate(&StrategySignal::entry(&signal, &parameters)).unwrap(),
                expected,
                "{direction} pressure {pressure}"
            );
        }
    }
}

#[cfg(test)]
mod structure_policy_consumption_tests {
    use super::*;
    use crate::input::ValidatedStructurePolicyInput;
    use crate::{
        Signal, SignalComponents, Strategy, StructureAttribution, StructurePolicyAction,
        StructurePolicyReference, StructureReversalProjection,
    };
    use std::collections::BTreeMap;

    fn fixture(direction: &str) -> (Signal, BTreeMap<String, f64>, ValidatedStructurePolicyInput) {
        let parameters = BTreeMap::from([
            ("minimum_absorption_pressure".to_owned(), 0.2),
            ("minimum_signal_strength".to_owned(), 0.3),
        ]);
        let opposing_pressure = match direction {
            "bullish" => -0.3,
            "bearish" => 0.3,
            _ => unreachable!("fixture only covers supported directional signals"),
        };
        let mut signal = Signal {
            symbol: "BTC-USDT".into(),
            direction: direction.into(),
            strength: 0.8,
            timestamp: 1_000,
            stale: false,
            strategy_candidate: true,
            strategy: Some(Strategy::LiveAbsorptionPressure.as_str().to_owned()),
            market_regime: Some("trend".into()),
            components: SignalComponents {
                pressure_without_price_move: Some(opposing_pressure),
                ..Default::default()
            },
            ..Default::default()
        };
        let profile_id = crate::profile_id(
            &signal.symbol,
            Strategy::LiveAbsorptionPressure.as_str(),
            &parameters,
        );
        signal.strategy_decision = Some(serde_json::json!({
            "learning_profile_id": profile_id.clone(),
            "learning_profile_symbol": signal.symbol.clone(),
            "learning_profile_version": 7,
        }));

        let detector_parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("penetration_atr_max".to_owned(), 0.25),
        ]);
        let (level, sweep_extreme, target_level) = if direction == "bullish" {
            (100.0, 99.0, 102.0)
        } else {
            (100.0, 101.0, 98.0)
        };
        let projection = StructureReversalProjection {
            detector_id: "REV-SFP:v1".into(),
            result: "match".into(),
            direction: Some(direction.into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            observed_at_ms: Some(950),
            level: Some(level),
            sweep_extreme: Some(sweep_extreme),
            target_level: Some(target_level),
            atr_at_sweep: Some(2.0),
            penetration_atr: Some(0.2),
            occurred_at_ms: Some(800),
            detected_at_ms: Some(850),
            confirmed_at_ms: Some(950),
            expiry_at_ms: Some(1_100),
            confirmation_bars: Some(1),
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some("REV-SFP".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("REV-SFP:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(
                StructureAttribution::parameters_sha256_for(&detector_parameters)
                    .strip_prefix("sha256:")
                    .unwrap()
                    .to_owned(),
            ),
            parameters: Some(detector_parameters),
            ..Default::default()
        };
        let opportunity = projection
            .source_attribution(signal.market_regime.as_deref(), None)
            .expect("fixture has exact source-issued REV-SFP attribution");
        signal.candle_reversals.push(projection);
        let reference = StructurePolicyReference {
            policy_id: "structure-policy:live-absorption-test-v1".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "b".repeat(64)),
            profile_id,
            profile_version: 7,
        };
        let action = StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.1,
            target_anchor: "confirmed_opposing_swing".into(),
            pattern_boundary: None,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
        };
        (
            signal,
            parameters,
            ValidatedStructurePolicyInput {
                reference,
                action,
                opportunity,
            },
        )
    }

    fn evaluate_with_policy(
        signal: &Signal,
        parameters: &BTreeMap<String, f64>,
        policy: &ValidatedStructurePolicyInput,
    ) -> Result<StrategyDecision, String> {
        let mut input = StrategySignal::entry(signal, parameters);
        input.structure_policy = Some(policy);
        Strategy::LiveAbsorptionPressure.evaluate(&input)
    }

    #[test]
    fn confirmed_source_policy_preserves_only_existing_absorption_entries() {
        for direction in ["bullish", "bearish"] {
            let (signal, parameters, policy) = fixture(direction);
            let baseline = Strategy::LiveAbsorptionPressure
                .evaluate(&StrategySignal::entry(&signal, &parameters))
                .unwrap();
            assert_eq!(baseline, StrategyDecision::Enter);
            assert_eq!(
                evaluate_with_policy(&signal, &parameters, &policy).unwrap(),
                baseline,
                "confirmed exact {direction} REV-SFP policy preserves an already-qualified baseline"
            );

            let mut below_floor = signal.clone();
            below_floor.components.pressure_without_price_move =
                Some(if direction == "bullish" { -0.19 } else { 0.19 });
            assert_eq!(
                evaluate_with_policy(&below_floor, &parameters, &policy).unwrap(),
                StrategyDecision::Reject,
                "a structure policy cannot create an absorption entry below the unchanged pressure floor"
            );
        }
    }

    #[test]
    fn stale_mismatched_and_unsupported_absorption_policies_fail_closed() {
        let (mut stale_signal, parameters, policy) = fixture("bullish");
        stale_signal.stale = true;
        assert_eq!(
            evaluate_with_policy(&stale_signal, &parameters, &policy).unwrap(),
            StrategyDecision::Reject
        );

        let (signal, parameters, mut expired) = fixture("bullish");
        expired.opportunity.context.as_mut().unwrap().expiry_at_ms = Some(1_000);
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &expired).unwrap(),
            StrategyDecision::Reject,
            "equal-time source expiry is not current"
        );

        let (signal, parameters, mut mismatched) = fixture("bullish");
        mismatched.opportunity.opportunity_cluster_id =
            "op1-ffeeddccbbaa00998877665544332211".into();
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &mismatched).unwrap(),
            StrategyDecision::Reject,
            "policy must remain bound to the exact current source opportunity"
        );

        let (signal, parameters, mut wrong_profile) = fixture("bullish");
        wrong_profile.reference.profile_id = "wrong-profile".into();
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &wrong_profile).unwrap(),
            StrategyDecision::Reject
        );

        let (signal, parameters, mut unsupported_timing) = fixture("bullish");
        unsupported_timing.action.entry_timing = "first_reclaim_retest".into();
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &unsupported_timing).unwrap(),
            StrategyDecision::Reject,
            "Absorption has no source-backed retest consumer"
        );

        let (signal, parameters, policy) = fixture("bullish");
        assert_eq!(
            Strategy::LiveAbsorptionPressure
                .evaluate(&StrategySignal::entry(&signal, &parameters))
                .unwrap(),
            StrategyDecision::Enter,
            "absence of policy preserves the exact baseline behavior"
        );
        let mut no_current_source = signal.clone();
        no_current_source.candle_reversals.clear();
        assert_eq!(
            evaluate_with_policy(&no_current_source, &parameters, &policy).unwrap(),
            StrategyDecision::Reject,
            "validated policy without an exact current source projection fails closed"
        );
    }
}

#[cfg(test)]
mod parameter_bounds_live_absorption_pressure {
    use crate::{
        Strategy, StrategyParameterSpec, all_strategy_parameter_specs,
        validate_strategy_parameter_overrides,
    };
    use std::collections::BTreeMap;

    fn assert_bounds(spec: &StrategyParameterSpec, strategy: Strategy) {
        let key = format!("BOUNDS:{}:{}", strategy.as_str(), spec.key.as_str());
        let mut values = BTreeMap::from([(key.clone(), spec.min)]);
        assert!(
            validate_strategy_parameter_overrides(&values).is_ok(),
            "{}:{} should accept its minimum",
            strategy.as_str(),
            spec.key.as_str()
        );
        values.insert(key.clone(), spec.max);
        assert!(
            validate_strategy_parameter_overrides(&values).is_ok(),
            "{}:{} should accept its maximum",
            strategy.as_str(),
            spec.key.as_str()
        );
        values.insert(key.clone(), spec.min - spec.step);
        assert!(
            validate_strategy_parameter_overrides(&values).is_err(),
            "{}:{} should reject below minimum",
            strategy.as_str(),
            spec.key.as_str()
        );
        values.insert(key, spec.max + spec.step);
        assert!(
            validate_strategy_parameter_overrides(&values).is_err(),
            "{}:{} should reject above maximum",
            strategy.as_str(),
            spec.key.as_str()
        );
    }

    #[test]
    fn parameter_bounds_live_absorption_pressure() {
        let strategy = Strategy::LiveAbsorptionPressure;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
