use crate::{
    SignalDirection, StrategyDecision, StrategyParameterKey, StrategySignal,
    regime_conditioned_parameter_value, strategy_parameter_value,
};

fn structure_policy_entry_rejection_reason(input: &StrategySignal<'_>) -> Option<&'static str> {
    let policy = input.structure_policy?;
    let signal = input.signal?;
    if !policy.action.is_valid()
        || !policy.opportunity.is_valid()
        || !policy.opportunity.has_verified_parameters()
    {
        return Some("Validated structure policy or opportunity contract is unsupported");
    }
    let Some(strategy) = input.strategy else {
        return Some("Validated structure policy strategy identity is unavailable");
    };
    if strategy != crate::Strategy::LiveOrderBook {
        return Some("Validated structure policy strategy identity does not match");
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
    let expected_profile_id =
        crate::profile_id(profile_symbol, strategy.as_str(), input.parameters);
    if profile_symbol != signal.symbol
        || expected_profile_id != profile_id
        || !policy
            .reference
            .matches_profile(profile_id, profile_version)
    {
        return Some("Validated structure policy profile identity does not match");
    }
    let expected_direction = match signal.direction.as_str() {
        "bullish" => "bullish",
        "bearish" => "bearish",
        _ => return Some("Validated structure opportunity direction is unsupported"),
    };
    let Some(context) = policy.opportunity.context.as_ref() else {
        return Some("Validated structure opportunity lifecycle context is unavailable");
    };
    if context.direction.as_deref() != Some(expected_direction)
        || context
            .confirmed_at_ms
            .is_none_or(|at| at > signal.timestamp)
        || context.expiry_at_ms.is_none_or(|at| at <= signal.timestamp)
        || context
            .detected_at_ms
            .is_some_and(|at| at > signal.timestamp)
        || context
            .occurred_at_ms
            .is_some_and(|at| at > signal.timestamp)
    {
        return Some("Validated structure opportunity is stale or mismatched");
    }
    let exact_current_source = signal.candle_reversals.iter().any(|projection| {
        projection
            .observed_at_ms
            .is_some_and(|at| at <= signal.timestamp)
            && projection
                .confirmed_at_ms
                .is_some_and(|at| at <= signal.timestamp)
            && projection
                .expiry_at_ms
                .is_some_and(|at| at > signal.timestamp)
            && projection
                .invalidated_at_ms
                .is_none_or(|at| at > signal.timestamp)
            && projection
                .expired_at_ms
                .is_none_or(|at| at > signal.timestamp)
            && projection
                .source_attribution(signal.market_regime.as_deref(), None)
                .as_ref()
                == Some(&policy.opportunity)
    });
    if !exact_current_source {
        return Some("Validated structure opportunity does not match the current source event");
    }
    if policy.action.entry_buffer_atr.is_some() {
        return Some("Structure policy entry buffer is unsupported by order-book imbalance");
    }
    match policy.action.entry_timing.as_str() {
        "confirmation_close" => None,
        "first_reclaim_retest" => {
            Some("Order-book strategy source has no observed retest evidence")
        }
        _ => Some("Structure policy entry timing is unsupported"),
    }
}

/// Use only the exact causal cohort emitted by Insights. Positive pressure is
/// sell-side replenishment (against longs); negative pressure is buy-side
/// replenishment (against shorts). Any missing, malformed, or ambiguous cohort
/// is non-evidence and leaves the existing decision unchanged.
fn absorption_pressure_entry_veto_reason(
    signal: &crate::Signal,
    direction: SignalDirection,
) -> Option<&'static str> {
    let mut matching = signal
        .components
        .absorption_pressure_by_window
        .iter()
        .filter(|feature| {
            feature.window_seconds == 10
                && feature.replenishment_window_ms == 1_000
                && feature.touch_tolerance_bps == 1.0
        });
    let feature = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    let pressure = feature
        .value
        .filter(|value| value.is_finite() && (-1.0..=1.0).contains(value))?;
    match direction {
        SignalDirection::Long if pressure > 0.0 => {
            Some("Causal 10s absorption pressure opposes the long order-book signal")
        }
        SignalDirection::Short if pressure < 0.0 => {
            Some("Causal 10s absorption pressure opposes the short order-book signal")
        }
        _ => None,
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
        StrategyParameterKey::MinimumBookImbalance,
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
    let Some(direction) = insight.direction else {
        return Ok(StrategyDecision::Reject);
    };
    let side = match direction {
        SignalDirection::Long => 1.0,
        SignalDirection::Short => -1.0,
    };
    let baseline_enters = signal
        .components
        .book_imbalance
        .is_some_and(|value| side * value >= minimum);
    if !baseline_enters
        || structure_policy_entry_rejection_reason(insight).is_some()
        || absorption_pressure_entry_veto_reason(signal, direction).is_some()
    {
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
    let Some(minimum) = regime_conditioned_parameter_value(
        signal,
        &insight.parameters,
        StrategyParameterKey::MinimumBookImbalance,
    ) else {
        return Some("Learned parameter minimum_book_imbalance is unavailable".to_owned());
    };
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Some(SignalDirection::non_directional_reason(&signal.direction)),
    };
    let directional = signal.components.book_imbalance.map(|value| side * value);
    if directional.is_some_and(|value| value >= minimum) {
        if let Some(direction) = insight.direction {
            if let Some(reason) = absorption_pressure_entry_veto_reason(signal, direction) {
                return Some(reason.to_owned());
            }
        }
        return structure_policy_entry_rejection_reason(insight).map(str::to_owned);
    }
    let observed = match directional {
        Some(value) if value.is_finite() => format!("{value:.3}"),
        Some(_) => "non-finite".to_owned(),
        None => "unavailable".to_owned(),
    };
    Some(format!(
        "Directional order-book imbalance {observed}; requires at least {minimum:.3}"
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
    use crate::input::ValidatedStructurePolicyInput;
    use crate::{
        Signal, SignalComponents, StrategyInput, StrategyInputLike, StructureAttribution,
        StructurePolicyAction, StructurePolicyReference, StructureReversalProjection,
    };
    use std::collections::BTreeMap;

    fn input_with_structure_policy(
        direction: &str,
        imbalance: f64,
        entry_timing: &str,
    ) -> StrategyInput {
        let parameters = BTreeMap::from([
            ("minimum_book_imbalance".to_owned(), 0.15),
            ("minimum_signal_strength".to_owned(), 0.3),
        ]);
        let mut signal = Signal {
            symbol: "BTC-USDT".into(),
            strategy: Some(crate::Strategy::LiveOrderBook.as_str().to_owned()),
            direction: direction.to_owned(),
            strength: 0.5,
            timestamp: 1_000,
            market_regime: Some("trend".into()),
            components: SignalComponents {
                book_imbalance: Some(imbalance),
                ..Default::default()
            },
            ..Default::default()
        };
        let profile_id = crate::profile_id(
            &signal.symbol,
            crate::Strategy::LiveOrderBook.as_str(),
            &parameters,
        );
        signal.strategy_decision = Some(serde_json::json!({
            "learning_profile_id": profile_id,
            "learning_profile_symbol": signal.symbol,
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
        let mut input = StrategyInput::entry(&signal, &parameters);
        input.structure_policy = Some(ValidatedStructurePolicyInput {
            reference: StructurePolicyReference {
                policy_id: "structure-policy:order-book-test-v1".into(),
                policy_version: 1,
                policy_hash: format!("sha256:{}", "a".repeat(64)),
                profile_id,
                profile_version: 7,
            },
            action: StructurePolicyAction {
                schema_version: 1,
                entry_timing: entry_timing.into(),
                entry_buffer_atr: None,
                stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
                stop_buffer_atr: 0.1,
                target_anchor: "confirmed_opposing_swing".into(),
                pattern_boundary: None,
                trailing_activation_percent: None,
                trailing_distance_percent: None,
            },
            opportunity,
        });
        input
    }

    fn evaluate_with_absorption_pressure(
        direction: &str,
        absorption_pressure_by_window: Vec<crate::AbsorptionPressureValue>,
    ) -> StrategyDecision {
        let parameters = BTreeMap::from([
            ("minimum_book_imbalance".to_owned(), 0.15),
            ("minimum_signal_strength".to_owned(), 0.3),
        ]);
        let side = if direction == "bullish" { 1.0 } else { -1.0 };
        let signal = Signal {
            symbol: "BTC-USDT".into(),
            strategy: Some(crate::Strategy::LiveOrderBook.as_str().into()),
            direction: direction.into(),
            strength: 0.5,
            timestamp: 1_000,
            components: SignalComponents {
                book_imbalance: Some(side * 0.2),
                absorption_pressure_by_window,
                ..Default::default()
            },
            ..Default::default()
        };
        crate::Strategy::LiveOrderBook
            .evaluate(&StrategyInput::entry(&signal, &parameters))
            .unwrap()
    }

    fn absorption_pressure(value: Option<f64>) -> crate::AbsorptionPressureValue {
        crate::AbsorptionPressureValue {
            window_seconds: 10,
            replenishment_window_ms: 1_000,
            touch_tolerance_bps: 1.0,
            value,
        }
    }

    #[test]
    fn directional_book_floor_accepts_at_threshold_for_both_sides() {
        let parameters = BTreeMap::from([
            ("minimum_book_imbalance".to_owned(), 0.15),
            ("minimum_signal_strength".to_owned(), 0.3),
        ]);
        for (direction, imbalance, strength, expected) in [
            ("bullish", 0.149, 0.3, StrategyDecision::Reject),
            ("bullish", 0.15, 0.3, StrategyDecision::Enter),
            ("bullish", 0.151, 0.3, StrategyDecision::Enter),
            ("bearish", -0.149, 0.3, StrategyDecision::Reject),
            ("bearish", -0.15, 0.3, StrategyDecision::Enter),
            ("bearish", -0.151, 0.3, StrategyDecision::Enter),
            ("bullish", 0.2, 0.299, StrategyDecision::Reject),
        ] {
            let signal = Signal {
                symbol: "BTC-USDT".into(),
                direction: direction.into(),
                strength,
                components: SignalComponents {
                    book_imbalance: Some(imbalance),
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
                "{direction} imbalance {imbalance} at strength {strength}"
            );
        }
    }

    #[test]
    fn causal_absorption_pressure_vetoes_only_conflicting_baseline_entries() {
        for (direction, pressure, expected) in [
            ("bullish", None, StrategyDecision::Enter),
            ("bearish", None, StrategyDecision::Enter),
            ("bullish", Some(-0.4), StrategyDecision::Enter),
            ("bearish", Some(0.4), StrategyDecision::Enter),
            ("bullish", Some(0.0), StrategyDecision::Enter),
            ("bearish", Some(0.0), StrategyDecision::Enter),
            ("bullish", Some(0.4), StrategyDecision::Reject),
            ("bearish", Some(-0.4), StrategyDecision::Reject),
        ] {
            let features = pressure
                .map(|value| absorption_pressure(Some(value)))
                .into_iter()
                .collect();
            assert_eq!(
                evaluate_with_absorption_pressure(direction, features),
                expected,
                "direction={direction} pressure={pressure:?}"
            );
        }

        let parameters = BTreeMap::from([
            ("minimum_book_imbalance".to_owned(), 0.15),
            ("minimum_signal_strength".to_owned(), 0.3),
        ]);
        let below_floor = Signal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 0.5,
            components: SignalComponents {
                book_imbalance: Some(0.149),
                absorption_pressure_by_window: vec![absorption_pressure(Some(-1.0))],
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            crate::Strategy::LiveOrderBook
                .evaluate(&StrategyInput::entry(&below_floor, &parameters))
                .unwrap(),
            StrategyDecision::Reject,
            "supportive pressure cannot create an entry below the existing book floor"
        );
    }

    #[test]
    fn missing_malformed_or_unrecognized_absorption_is_non_evidence() {
        let mut missing_value = absorption_pressure(None);
        missing_value.value = None;
        let mut non_finite = absorption_pressure(Some(f64::NAN));
        non_finite.value = Some(f64::INFINITY);
        let mut out_of_range = absorption_pressure(Some(1.1));
        out_of_range.value = Some(1.1);
        let wrong_window = crate::AbsorptionPressureValue {
            window_seconds: 30,
            value: Some(0.9),
            ..absorption_pressure(Some(0.9))
        };
        let wrong_replenishment = crate::AbsorptionPressureValue {
            replenishment_window_ms: 2_000,
            value: Some(0.9),
            ..absorption_pressure(Some(0.9))
        };
        let wrong_tolerance = crate::AbsorptionPressureValue {
            touch_tolerance_bps: 2.0,
            value: Some(0.9),
            ..absorption_pressure(Some(0.9))
        };
        let baseline = evaluate_with_absorption_pressure("bullish", Vec::new());
        assert_eq!(
            baseline,
            StrategyDecision::Enter,
            "feature-off is unchanged"
        );
        for feature in [
            missing_value,
            non_finite,
            out_of_range,
            wrong_window,
            wrong_replenishment,
            wrong_tolerance,
        ] {
            assert_eq!(
                evaluate_with_absorption_pressure("bullish", vec![feature]),
                baseline,
                "unsupported source dimensions and invalid values are non-evidence"
            );
        }
        assert_eq!(
            evaluate_with_absorption_pressure(
                "bullish",
                vec![
                    absorption_pressure(Some(0.9)),
                    absorption_pressure(Some(-0.9))
                ],
            ),
            baseline,
            "duplicate matching cohorts are ambiguous and remain non-evidence"
        );
    }

    #[test]
    fn validated_structure_policy_preserves_only_existing_order_book_entries() {
        for (direction, imbalance) in [("bullish", 0.15), ("bearish", -0.15)] {
            let input = input_with_structure_policy(direction, imbalance, "confirmation_close");
            let baseline = StrategyInput::entry(input.signal.as_ref().unwrap(), &input.parameters);
            assert_eq!(
                crate::Strategy::LiveOrderBook.evaluate(&baseline).unwrap(),
                StrategyDecision::Enter,
                "feature-off baseline must remain unchanged for {direction}"
            );
            assert_eq!(
                crate::Strategy::LiveOrderBook.evaluate(&input).unwrap(),
                StrategyDecision::Enter,
                "exact confirmed source attribution preserves baseline for {direction}"
            );
        }

        let below_baseline = input_with_structure_policy("bullish", 0.149, "confirmation_close");
        let baseline = StrategyInput::entry(
            below_baseline.signal.as_ref().unwrap(),
            &below_baseline.parameters,
        );
        assert_eq!(
            crate::Strategy::LiveOrderBook.evaluate(&baseline).unwrap(),
            StrategyDecision::Reject
        );
        assert_eq!(
            crate::Strategy::LiveOrderBook
                .evaluate(&below_baseline)
                .unwrap(),
            StrategyDecision::Reject,
            "structure policy cannot create an entry below the unchanged imbalance floor"
        );
    }

    #[test]
    fn unsupported_stale_or_mismatched_order_book_structure_policy_fails_closed() {
        let retest = input_with_structure_policy("bullish", 0.15, "first_reclaim_retest");
        assert_eq!(
            crate::Strategy::LiveOrderBook.evaluate(&retest).unwrap(),
            StrategyDecision::Reject
        );
        assert_eq!(
            retest.with_strategy_signal(entry_rejection_reason),
            Some("Order-book strategy source has no observed retest evidence".to_owned())
        );

        let mut buffered = input_with_structure_policy("bullish", 0.15, "confirmation_close");
        buffered
            .structure_policy
            .as_mut()
            .unwrap()
            .action
            .entry_buffer_atr = Some(0.1);
        assert_eq!(
            crate::Strategy::LiveOrderBook.evaluate(&buffered).unwrap(),
            StrategyDecision::Reject,
            "order-book imbalance evaluator cannot silently ignore a structure entry buffer"
        );

        let mut stale = input_with_structure_policy("bullish", 0.15, "confirmation_close");
        stale.signal.as_mut().unwrap().timestamp = 1_100;
        stale.signal.as_mut().unwrap().candle_reversals[0].expiry_at_ms = Some(1_100);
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
            crate::Strategy::LiveOrderBook.evaluate(&stale).unwrap(),
            StrategyDecision::Reject,
            "expiry is exclusive at the decision-time boundary"
        );

        let mut invalidated = input_with_structure_policy("bullish", 0.15, "confirmation_close");
        invalidated.signal.as_mut().unwrap().candle_reversals[0].invalidated_at_ms = Some(1_000);
        assert_eq!(
            crate::Strategy::LiveOrderBook
                .evaluate(&invalidated)
                .unwrap(),
            StrategyDecision::Reject,
            "invalidated source opportunity cannot preserve an order-book entry"
        );

        let mut mismatch = input_with_structure_policy("bullish", 0.15, "confirmation_close");
        mismatch.signal.as_mut().unwrap().candle_reversals[0].opportunity_cluster_id =
            Some("op1-fedcba9876543210fedcba9876543210".into());
        assert_eq!(
            crate::Strategy::LiveOrderBook.evaluate(&mismatch).unwrap(),
            StrategyDecision::Reject,
            "policy opportunity must equal the current source event"
        );

        let mut wrong_profile = input_with_structure_policy("bullish", 0.15, "confirmation_close");
        wrong_profile
            .structure_policy
            .as_mut()
            .unwrap()
            .reference
            .profile_version += 1;
        assert_eq!(
            crate::Strategy::LiveOrderBook
                .evaluate(&wrong_profile)
                .unwrap(),
            StrategyDecision::Reject,
            "profile-mismatched policy cannot influence the decision"
        );
    }
}

#[cfg(test)]
mod parameter_bounds_live_order_book {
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
    fn parameter_bounds_live_order_book() {
        let strategy = Strategy::LiveOrderBook;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
