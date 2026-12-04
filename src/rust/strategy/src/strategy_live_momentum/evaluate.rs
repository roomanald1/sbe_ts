use crate::{
    SignalDirection, StrategyDecision, StrategyParameterKey, StrategySignal,
    regime_conditioned_parameter_value, strategy_parameter_value,
};

fn structure_policy_entry_rejection_reason(insight: &StrategySignal<'_>) -> Option<&'static str> {
    let policy = insight.structure_policy?;
    let signal = insight.signal?;
    if !policy.action.is_valid()
        || !policy.opportunity.is_valid()
        || !policy.opportunity.has_verified_parameters()
    {
        return Some("Validated structure policy or opportunity contract is unsupported");
    }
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
    let Some(strategy) = insight.strategy else {
        return Some("Validated structure policy strategy identity is unavailable");
    };
    let expected_profile_id =
        crate::profile_id(profile_symbol, strategy.as_str(), insight.parameters);
    if expected_profile_id != profile_id
        || !policy
            .reference
            .matches_profile(profile_id, profile_version)
    {
        return Some("Validated structure policy profile identity does not match");
    }
    if !policy.opportunity.context.as_ref().is_some_and(|context| {
        context
            .detected_at_ms
            .is_none_or(|timestamp| timestamp <= signal.timestamp)
            && context
                .occurred_at_ms
                .is_none_or(|timestamp| timestamp <= signal.timestamp)
            && context
                .confirmed_at_ms
                .is_some_and(|timestamp| timestamp <= signal.timestamp)
            && context
                .expiry_at_ms
                .is_some_and(|timestamp| timestamp > signal.timestamp)
    }) {
        return Some("Validated structure opportunity is stale or outside its lifecycle");
    }
    let opportunity_is_current = signal.candle_reversals.iter().any(|projection| {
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
    if !opportunity_is_current {
        return Some("Validated structure opportunity does not match the current source event");
    }
    let Some(context) = policy.opportunity.context.as_ref() else {
        return Some("Validated structure opportunity lifecycle context is unavailable");
    };
    if context
        .detected_at_ms
        .is_some_and(|timestamp| timestamp > signal.timestamp)
        || context
            .occurred_at_ms
            .is_some_and(|timestamp| timestamp > signal.timestamp)
        || context
            .confirmed_at_ms
            .is_none_or(|timestamp| timestamp > signal.timestamp)
    {
        return Some("Validated structure opportunity is not confirmed at decision time");
    }
    if context
        .expiry_at_ms
        .is_none_or(|timestamp| timestamp <= signal.timestamp)
    {
        return Some("Validated structure opportunity is stale or expired");
    }
    let expected_direction = match insight.direction {
        Some(SignalDirection::Long) => "bullish",
        Some(SignalDirection::Short) => "bearish",
        _ => return Some("Validated structure opportunity direction is unsupported"),
    };
    if context.direction.as_deref() != Some(expected_direction) {
        return Some(
            "Validated structure opportunity direction does not match the strategy signal",
        );
    }
    match policy.action.entry_timing.as_str() {
        "confirmation_close" => None,
        "first_reclaim_retest" => {
            if context
                .retest_tolerance_atr
                .is_some_and(|value| value.is_finite() && (0.0..=1.0).contains(&value))
            {
                None
            } else {
                Some("Structure policy requires retest evidence that is unavailable")
            }
        }
        _ => Some("Structure policy entry timing is unsupported"),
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
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Ok(StrategyDecision::Reject),
    };
    let Some(minimum) = regime_conditioned_parameter_value(
        signal,
        &insight.parameters,
        StrategyParameterKey::MinimumMomentum,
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
    let entry_condition =
        |value: Option<f64>| value.is_some_and(|value| value.is_finite() && side * value > minimum);
    if !entry_condition(signal.components.momentum_10s_percent) {
        return Ok(StrategyDecision::Reject);
    }
    if structure_policy_entry_rejection_reason(insight).is_some() {
        return Ok(StrategyDecision::Reject);
    }
    Ok(StrategyDecision::Enter)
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
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Some(SignalDirection::non_directional_reason(&signal.direction)),
    };
    let Some(minimum) = regime_conditioned_parameter_value(
        signal,
        &insight.parameters,
        StrategyParameterKey::MinimumMomentum,
    ) else {
        return Some("Learned parameter minimum_momentum is unavailable".to_owned());
    };
    let momentum = signal
        .components
        .momentum_10s_percent
        .map(|value| side * value);
    let passes =
        |value: Option<f64>| value.is_some_and(|value| value.is_finite() && value > minimum);
    if passes(momentum) {
        return structure_policy_entry_rejection_reason(insight).map(str::to_owned);
    }
    let describe = |value: Option<f64>| match value {
        Some(value) if value.is_finite() => format!("{value:.4}%"),
        Some(_) => "non-finite".to_owned(),
        None => "unavailable".to_owned(),
    };
    Some(format!(
        "Directional 10s momentum {} (threshold > {:.4}%); threshold not met",
        describe(momentum),
        minimum
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::ValidatedStructurePolicyInput;
    use crate::{
        Signal, SignalComponents, Strategy, StrategyInput, StructureAttribution,
        StructurePolicyAction, StructurePolicyReference, StructureReversalProjection,
    };
    use std::collections::BTreeMap;

    fn signal(direction: &str, momentum: Option<f64>, trend: Option<f64>) -> Signal {
        Signal {
            range_location: None,
            symbol: "BTC-USDT".into(),
            direction: direction.into(),
            strength: 1.0,
            timestamp: 1,
            stale: false,
            score: 1.0,
            ranging_probability: None,
            components: SignalComponents {
                momentum_10s_percent: momentum,
                trend_5m_volatility_units: trend,
                ..Default::default()
            },
            strategy_candidate: false,
            strategy: None,
            strategy_decision: None,
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    fn enters(direction: &str, momentum: Option<f64>, trend: Option<f64>) -> bool {
        let signal = signal(direction, momentum, trend);
        let parameters = BTreeMap::from([
            ("minimum_momentum".to_owned(), 0.0),
            ("minimum_signal_strength".to_owned(), 0.0),
        ]);
        let signal_input = StrategySignal::entry(&signal, &parameters);
        matches!(evaluate(&signal_input), Ok(StrategyDecision::Enter))
    }

    fn sourced_structure_input(momentum: Option<f64>, entry_timing: &str) -> StrategyInput {
        let parameters = BTreeMap::from([
            ("minimum_momentum".to_owned(), 0.0),
            ("minimum_signal_strength".to_owned(), 0.0),
        ]);
        let mut signal = signal("bullish", momentum, None);
        signal.timestamp = 1_000;
        signal.strategy = Some(crate::Strategy::LiveMomentum.as_str().to_owned());
        signal.market_regime = Some("trend".into());
        let profile_id = crate::profile_id(
            "BTC-USDT",
            crate::Strategy::LiveMomentum.as_str(),
            &parameters,
        );
        signal.strategy_decision = Some(serde_json::json!({
            "learning_profile_id": profile_id,
            "learning_profile_symbol": "BTC-USDT",
            "learning_profile_version": 7,
        }));
        let detector_parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("penetration_atr_max".to_owned(), 0.25),
        ]);
        let projection = StructureReversalProjection {
            detector_id: "REV-SFP:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            observed_at_ms: Some(950),
            level: Some(100.0),
            sweep_extreme: Some(99.0),
            target_level: Some(102.0),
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
            .source_attribution(Some("trend"), None)
            .expect("fixture has source-issued REV-SFP identity");
        signal.candle_reversals.push(projection);
        let reference = StructurePolicyReference {
            policy_id: "structure-policy:test-v1".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "a".repeat(64)),
            profile_id,
            profile_version: 7,
        };
        let action = StructurePolicyAction {
            schema_version: 1,
            entry_timing: entry_timing.into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.1,
            target_anchor: "confirmed_opposing_swing".into(),
            pattern_boundary: None,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
        };
        let mut input = StrategyInput::entry(&signal, &parameters);
        input.structure_policy = Some(ValidatedStructurePolicyInput {
            reference,
            action,
            opportunity,
        });
        input
    }

    #[test]
    fn entry_requires_signal_aligned_momentum_or_trend() {
        assert!(enters("bullish", Some(0.1), None));
        assert!(enters("bearish", Some(-0.1), None));
        assert!(!enters("bullish", None, Some(0.1)));
        assert!(!enters("bullish", Some(-0.1), None));
        assert!(!enters("bearish", Some(0.1), None));
        assert!(!enters("neutral", Some(1.0), Some(1.0)));
        assert!(!enters("bullish", None, None));
    }

    #[test]
    fn momentum_floor_is_strict_and_regime_override_precedes_base() {
        let mut signal = signal("bullish", Some(0.002), None);
        signal.market_regime = Some("range".into());
        let parameters = BTreeMap::from([
            ("minimum_momentum".to_owned(), 0.001),
            ("minimum_momentum_range".to_owned(), 0.002),
            ("minimum_signal_strength".to_owned(), 0.3),
        ]);

        // The regime-specific value takes precedence over the lower base value,
        // and momentum equal to that threshold does not satisfy the strict `>`.
        assert_eq!(
            evaluate(&StrategySignal::entry(&signal, &parameters)).unwrap(),
            StrategyDecision::Reject
        );

        signal.components.momentum_10s_percent = Some(0.0021);
        assert_eq!(
            evaluate(&StrategySignal::entry(&signal, &parameters)).unwrap(),
            StrategyDecision::Enter
        );

        // Without a regime override, the base threshold is used.
        signal.market_regime = Some("trend".into());
        signal.components.momentum_10s_percent = Some(0.001);
        assert_eq!(
            evaluate(&StrategySignal::entry(&signal, &parameters)).unwrap(),
            StrategyDecision::Reject
        );
        signal.components.momentum_10s_percent = Some(0.0011);
        assert_eq!(
            evaluate(&StrategySignal::entry(&signal, &parameters)).unwrap(),
            StrategyDecision::Enter
        );
    }

    #[test]
    fn validated_structure_timing_vetoes_only_baseline_momentum_entries() {
        let mut input = sourced_structure_input(Some(0.1), "confirmation_close");
        let without_structure =
            StrategyInput::entry(input.signal.as_ref().unwrap(), &input.parameters);
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&without_structure).unwrap(),
            StrategyDecision::Enter,
            "feature-off decision remains the existing evaluator baseline"
        );
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&input).unwrap(),
            StrategyDecision::Enter,
            "a valid exact confirmed opportunity preserves the baseline decision"
        );

        input
            .signal
            .as_mut()
            .unwrap()
            .components
            .momentum_10s_percent = Some(0.0);
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&input).unwrap(),
            StrategyDecision::Reject,
            "structure evidence cannot create an entry below the unchanged momentum rule"
        );
    }

    #[test]
    fn structure_timing_rejects_stale_mismatched_unsupported_and_unavailable_evidence() {
        let mut stale = sourced_structure_input(Some(0.1), "confirmation_close");
        let stale_signal = stale.signal.as_mut().unwrap();
        stale_signal.timestamp = 1_100;
        stale_signal.candle_reversals[0].expiry_at_ms = Some(1_100);
        stale
            .structure_policy
            .as_mut()
            .unwrap()
            .opportunity
            .context
            .as_mut()
            .unwrap()
            .expiry_at_ms = Some(1_100);
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&stale).unwrap(),
            StrategyDecision::Reject,
            "expiry is exclusive at the decision-time boundary"
        );

        let mut mismatch = sourced_structure_input(Some(0.1), "confirmation_close");
        mismatch.signal.as_mut().unwrap().candle_reversals[0].opportunity_cluster_id =
            Some("op1-fedcba9876543210fedcba9876543210".into());
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&mismatch).unwrap(),
            StrategyDecision::Reject,
            "policy opportunity must be the exact source-issued current event"
        );

        let mut unsupported = sourced_structure_input(Some(0.1), "breakout_only");
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&unsupported).unwrap(),
            StrategyDecision::Reject,
            "unsupported entry timing fails closed"
        );

        let mut missing_retest = sourced_structure_input(Some(0.1), "first_reclaim_retest");
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&missing_retest).unwrap(),
            StrategyDecision::Reject,
            "a retest policy cannot pass without source retest-tolerance evidence"
        );

        let mut wrong_profile = sourced_structure_input(Some(0.1), "confirmation_close");
        wrong_profile
            .structure_policy
            .as_mut()
            .unwrap()
            .reference
            .profile_version += 1;
        assert_eq!(
            Strategy::LiveMomentum.evaluate(&wrong_profile).unwrap(),
            StrategyDecision::Reject,
            "profile-mismatched policy must not influence the live decision"
        );
    }
}

pub(super) fn should_exit_when_disabled(enabled: bool) -> bool {
    !enabled
}
pub(super) fn description() -> &'static str {
    "shared StopMarket protective stop and IOC stop/target exits; disabling this strategy closes its attributed positions"
}

#[cfg(test)]
mod parameter_bounds_live_momentum {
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
    fn parameter_bounds_live_momentum() {
        let strategy = Strategy::LiveMomentum;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
