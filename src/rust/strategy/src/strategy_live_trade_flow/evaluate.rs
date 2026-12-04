use crate::{
    SignalDirection, StrategyDecision, StrategyParameterKey, StrategySignal,
    regime_conditioned_parameter_value, strategy_parameter_value,
};

/// A validated policy is an additional gate on an already-qualified flow
/// opportunity; it can never create an entry or relax the existing flow and
/// strength thresholds. The worker binds policy/profile/source identity, and
/// this final consumer check ensures the same source remains current at the
/// strategy decision boundary.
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
    if profile_symbol != signal.symbol
        || strategy != crate::Strategy::LiveTradeFlow
        || expected_profile_id != profile_id
        || !policy
            .reference
            .matches_profile(profile_id, profile_version)
    {
        return Some("Validated structure policy profile identity does not match");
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
    let Some(minimum) = regime_conditioned_parameter_value(
        signal,
        &insight.parameters,
        StrategyParameterKey::MinimumFlowImbalance,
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
    let flow_confirms = signal
        .components
        .trade_flow_imbalance
        .is_some_and(|value| side * value >= minimum);
    // In choppy or high-volatility states, rolling notional-flow sign can flip
    // without a price response. High volatility is an orthogonal state overlay
    // and can coexist with the coarse "trend" evidence regime. Confirm by sign
    // only, avoiding a comparison between flow ratio and percent momentum units.
    let price_confirms = !requires_price_confirmation(signal)
        || signal
            .components
            .momentum_10s_percent
            .is_some_and(|value| value.is_finite() && side * value > 0.0);
    let structure_policy_confirms = structure_policy_entry_rejection_reason(insight).is_none();
    Ok(
        if flow_confirms && price_confirms && structure_policy_confirms {
            StrategyDecision::Enter
        } else {
            StrategyDecision::Reject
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
        StrategyParameterKey::MinimumFlowImbalance,
    ) else {
        return Some("Learned parameter minimum_flow_imbalance is unavailable".to_owned());
    };
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Some(SignalDirection::non_directional_reason(&signal.direction)),
    };
    let directional = signal
        .components
        .trade_flow_imbalance
        .map(|value| side * value);
    if !directional.is_some_and(|value| value >= minimum) {
        let observed = match directional {
            Some(value) if value.is_finite() => format!("{value:.3}"),
            Some(_) => "non-finite".to_owned(),
            None => "unavailable".to_owned(),
        };
        return Some(format!(
            "Directional trade-flow imbalance {observed}; requires at least {minimum:.3}"
        ));
    }
    if requires_price_confirmation(signal)
        && !signal
            .components
            .momentum_10s_percent
            .is_some_and(|value| value.is_finite() && side * value > 0.0)
    {
        let momentum = signal.components.momentum_10s_percent;
        let observed = match momentum {
            Some(value) if value.is_finite() => format!("{value:.4}%"),
            Some(_) => "non-finite".to_owned(),
            None => "unavailable".to_owned(),
        };
        return Some(format!(
            "Directional trade flow is not price-confirmed in the {} state: 10s momentum {observed} does not confirm the selected side",
            price_confirmation_context(signal)
        ));
    }
    if let Some(reason) = structure_policy_entry_rejection_reason(insight) {
        return Some(reason.to_owned());
    }
    None
}

pub(crate) fn requires_price_confirmation(signal: &crate::Signal) -> bool {
    signal
        .market_state
        .as_ref()
        .is_some_and(|state| state.volatility_overlay == "high")
        || matches!(
            signal.market_regime.as_deref(),
            Some("range" | "mixed" | "volatile")
        )
}

fn price_confirmation_context(signal: &crate::Signal) -> String {
    let regime = signal.market_regime.as_deref().unwrap_or("unknown");
    if signal
        .market_state
        .as_ref()
        .is_some_and(|state| state.volatility_overlay == "high")
    {
        format!("high-volatility {regime}")
    } else {
        regime.to_owned()
    }
}

pub(super) fn should_exit_when_disabled(enabled: bool) -> bool {
    !enabled
}
pub(super) fn description() -> &'static str {
    "shared StopMarket protective stop and IOC stop/target exits; disabling this strategy closes its attributed positions"
}

#[cfg(test)]
mod parameter_bounds_live_trade_flow {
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
    fn parameter_bounds_live_trade_flow() {
        let strategy = Strategy::LiveTradeFlow;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}

#[cfg(test)]
mod strategy_walk_forward_tests {
    use super::*;
    use crate::{Signal, SignalComponents, Strategy, StrategyWalkForwardEvidence};
    use std::collections::BTreeMap;

    fn signal() -> Signal {
        Signal {
            range_location: None,
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 0.8,
            timestamp: 100_000,
            stale: false,
            score: 0.8,
            ranging_probability: None,
            components: SignalComponents {
                trade_flow_imbalance: Some(0.5),
                ..SignalComponents::default()
            },
            strategy_candidate: false,
            strategy: Some("live-trade-flow".into()),
            strategy_decision: None,
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    #[test]
    fn directional_flow_floor_accepts_at_threshold_for_both_sides() {
        let parameters = BTreeMap::from([
            ("minimum_flow_imbalance".into(), 0.5),
            ("minimum_signal_strength".into(), 0.3),
        ]);
        for (direction, flow, expected) in [
            ("bullish", 0.499, StrategyDecision::Reject),
            ("bullish", 0.5, StrategyDecision::Enter),
            ("bullish", 0.501, StrategyDecision::Enter),
            ("bearish", -0.499, StrategyDecision::Reject),
            ("bearish", -0.5, StrategyDecision::Enter),
            ("bearish", -0.501, StrategyDecision::Enter),
        ] {
            let mut candidate = signal();
            candidate.direction = direction.into();
            candidate.market_regime = Some("trend".into());
            candidate.components.trade_flow_imbalance = Some(flow);
            assert_eq!(
                Strategy::LiveTradeFlow
                    .evaluate(&StrategySignal::entry(&candidate, &parameters))
                    .unwrap(),
                expected,
                "{direction} flow {flow}"
            );
        }
    }

    #[test]
    fn only_mature_negative_strategy_evidence_blocks_an_entry() {
        let signal = signal();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let parameters = BTreeMap::from([
            ("minimum_flow_imbalance".into(), 0.2),
            ("scout_minimum_walk_forward_samples".into(), 3.0),
            ("scout_minimum_positive_net_rate".into(), 0.5),
            ("scout_maximum_evidence_age_seconds".into(), 86400.0),
            ("minimum_signal_strength".into(), 0.0),
        ]);
        let mut no_evidence = StrategySignal::entry(&signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&no_evidence).unwrap(),
            StrategyDecision::Enter
        );

        no_evidence.walk_forward_evidence = Some(StrategyWalkForwardEvidence {
            sample_count: 1,
            positive_net_rate: Some(0.0),
            average_net_return_percent: Some(-0.1),
            last_sample_timestamp_ms: now_ms,
            ..Default::default()
        });
        let immature = no_evidence.clone();
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&immature).unwrap(),
            StrategyDecision::Enter
        );

        no_evidence.walk_forward_evidence = Some(StrategyWalkForwardEvidence {
            sample_count: 3,
            positive_net_rate: Some(0.0),
            average_net_return_percent: Some(-0.1),
            last_sample_timestamp_ms: now_ms,
            ..Default::default()
        });
        let mature_negative = no_evidence;
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&mature_negative).unwrap(),
            StrategyDecision::Reject
        );
    }
}

#[cfg(test)]
mod regime_price_confirmation_tests {
    use super::*;
    use crate::{Signal, SignalComponents, Strategy, StrategyMarketSignal};
    use std::collections::BTreeMap;

    fn signal(regime: &str, direction: &str, flow: f64, momentum: Option<f64>) -> Signal {
        Signal {
            range_location: None,
            symbol: "OP-USDT".into(),
            direction: direction.into(),
            strength: 0.8,
            timestamp: 100_000,
            stale: false,
            score: 0.8,
            ranging_probability: None,
            components: SignalComponents {
                trade_flow_imbalance: Some(flow),
                momentum_10s_percent: momentum,
                ..SignalComponents::default()
            },
            strategy_candidate: true,
            strategy: Some("live-trade-flow".into()),
            strategy_decision: None,
            market_regime: Some(regime.to_owned()),
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    fn parameters() -> BTreeMap<String, f64> {
        BTreeMap::from([
            ("minimum_flow_imbalance".into(), 0.2),
            ("minimum_signal_strength".into(), 0.0),
        ])
    }

    #[test]
    fn choppy_regimes_require_same_side_price_confirmation_without_changing_flow_threshold() {
        let parameters = parameters();
        let range_opposing_signal = signal("range", "bullish", 0.5, Some(-0.01));
        let range_flow_without_confirmation =
            StrategySignal::entry(&range_opposing_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow
                .evaluate(&range_flow_without_confirmation)
                .unwrap(),
            StrategyDecision::Reject
        );
        assert!(
            Strategy::LiveTradeFlow
                .entry_rejection_reason(&range_flow_without_confirmation)
                .unwrap()
                .contains("not price-confirmed")
        );

        let range_confirmed_signal = signal("range", "bullish", 0.5, Some(0.01));
        let range_confirmed = StrategySignal::entry(&range_confirmed_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&range_confirmed).unwrap(),
            StrategyDecision::Enter
        );

        let volatile_signal = signal("volatile", "bearish", -0.5, None);
        let volatile_without_confirmation = StrategySignal::entry(&volatile_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow
                .evaluate(&volatile_without_confirmation)
                .unwrap(),
            StrategyDecision::Reject
        );

        let trend_signal = signal("trend", "bullish", 0.5, Some(-0.01));
        let trend_flow_leads_price = StrategySignal::entry(&trend_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow
                .evaluate(&trend_flow_leads_price)
                .unwrap(),
            StrategyDecision::Enter
        );

        let below_threshold_signal = signal("range", "bullish", 0.19, Some(0.01));
        let below_threshold = StrategySignal::entry(&below_threshold_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&below_threshold).unwrap(),
            StrategyDecision::Reject
        );
        assert!(
            Strategy::LiveTradeFlow
                .entry_rejection_reason(&below_threshold)
                .unwrap()
                .contains("requires at least 0.200")
        );
    }

    #[test]
    fn high_volatility_overlay_requires_price_confirmation_even_in_a_trend() {
        let classified = crate::classify_live_market_state(&StrategyMarketSignal {
            direction: "bullish".into(),
            market_regime: Some("trend".into()),
            ranging_probability: Some(0.1),
            components: SignalComponents {
                trend_5m_volatility_units: Some(2.0),
                volatility_1m_percent: Some(1.2),
                ..SignalComponents::default()
            },
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..StrategyMarketSignal::default()
        })
        .unwrap();
        assert_eq!(classified.evidence_regime, "trend");
        assert_eq!(classified.volatility_overlay, "high");
        let parameters = parameters();

        let mut opposing_momentum = signal("trend", "bullish", 0.5, Some(-0.01));
        opposing_momentum.market_state = Some(classified.clone());
        let opposing = StrategySignal::entry(&opposing_momentum, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&opposing).unwrap(),
            StrategyDecision::Reject
        );
        assert!(
            Strategy::LiveTradeFlow
                .entry_rejection_reason(&opposing)
                .unwrap()
                .contains("high-volatility trend")
        );

        let mut aligned_momentum = signal("trend", "bullish", 0.5, Some(0.01));
        aligned_momentum.market_state = Some(classified);
        let aligned = StrategySignal::entry(&aligned_momentum, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&aligned).unwrap(),
            StrategyDecision::Enter
        );
    }

    #[test]
    fn choppy_price_confirmation_requires_strictly_positive_directional_momentum() {
        let parameters = parameters();
        for (direction, side) in [("bullish", 1.0), ("bearish", -1.0)] {
            for (directional_momentum, expected) in [
                (-0.01, StrategyDecision::Reject),
                (0.0, StrategyDecision::Reject),
                (0.01, StrategyDecision::Enter),
            ] {
                let candidate = signal(
                    "range",
                    direction,
                    side * 0.5,
                    Some(side * directional_momentum),
                );
                assert_eq!(
                    Strategy::LiveTradeFlow
                        .evaluate(&StrategySignal::entry(&candidate, &parameters))
                        .unwrap(),
                    expected,
                    "{direction} direction with directional momentum {directional_momentum}"
                );
            }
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

    fn fixture(
        direction: &str,
        flow: f64,
    ) -> (Signal, BTreeMap<String, f64>, ValidatedStructurePolicyInput) {
        let parameters = BTreeMap::from([
            ("minimum_flow_imbalance".to_owned(), 0.2),
            ("minimum_signal_strength".to_owned(), 0.3),
        ]);
        let mut signal = Signal {
            range_location: None,
            symbol: "OP-USDT".into(),
            direction: direction.into(),
            strength: 0.8,
            timestamp: 1_000,
            stale: false,
            score: 0.8,
            ranging_probability: None,
            components: SignalComponents {
                trade_flow_imbalance: Some(flow),
                ..Default::default()
            },
            strategy_candidate: true,
            strategy: Some(Strategy::LiveTradeFlow.as_str().to_owned()),
            strategy_decision: None,
            market_regime: Some("trend".into()),
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let profile_id = crate::profile_id(
            &signal.symbol,
            Strategy::LiveTradeFlow.as_str(),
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
            .source_attribution(signal.market_regime.as_deref(), None)
            .expect("fixture has source-issued REV-SFP identity");
        signal.candle_reversals.push(projection);
        let reference = StructurePolicyReference {
            policy_id: "structure-policy:live-trade-flow-test-v1".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "a".repeat(64)),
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
        Strategy::LiveTradeFlow.evaluate(&input)
    }

    #[test]
    fn validated_policy_gates_but_does_not_create_flow_entries() {
        let (signal, parameters, policy) = fixture("bullish", 0.5);
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &policy).unwrap(),
            StrategyDecision::Enter
        );

        let mut below_flow_floor = signal.clone();
        below_flow_floor.components.trade_flow_imbalance = Some(0.19);
        assert_eq!(
            evaluate_with_policy(&below_flow_floor, &parameters, &policy).unwrap(),
            StrategyDecision::Reject,
            "a structural policy must not create an entry below the unchanged flow floor"
        );

        let baseline = StrategySignal::entry(&signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&baseline).unwrap(),
            StrategyDecision::Enter,
            "an absent policy preserves the existing qualified baseline"
        );
    }

    #[test]
    fn stale_expired_or_invalidated_source_policy_is_rejected() {
        let (mut signal, parameters, policy) = fixture("bullish", 0.5);
        signal.stale = true;
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &policy).unwrap(),
            StrategyDecision::Reject,
            "stale strategy source must fail closed when a policy is present"
        );

        let (mut signal, parameters, policy) = fixture("bullish", 0.5);
        signal.timestamp = 1_100;
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &policy).unwrap(),
            StrategyDecision::Reject,
            "expiry is exclusive at the exact expiry timestamp"
        );

        let (mut signal, parameters, policy) = fixture("bullish", 0.5);
        signal.candle_reversals[0].invalidated_at_ms = Some(999);
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &policy).unwrap(),
            StrategyDecision::Reject,
            "source invalidation before decision time must fail closed"
        );

        let (signal, parameters, mut policy) = fixture("bullish", 0.5);
        policy.action.entry_timing = "unsupported-timing".into();
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &policy).unwrap(),
            StrategyDecision::Reject,
            "unsupported policy actions cannot authorize the baseline signal"
        );
    }

    #[test]
    fn source_profile_and_context_mismatches_reject_policy_consumption() {
        let (signal, parameters, mut wrong_source) = fixture("bullish", 0.5);
        wrong_source.opportunity.opportunity_cluster_id =
            "op1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into();
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &wrong_source).unwrap(),
            StrategyDecision::Reject
        );

        let (signal, parameters, mut wrong_profile) = fixture("bullish", 0.5);
        wrong_profile.reference.profile_version += 1;
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &wrong_profile).unwrap(),
            StrategyDecision::Reject
        );

        let (signal, parameters, mut wrong_context) = fixture("bullish", 0.5);
        wrong_context
            .opportunity
            .context
            .as_mut()
            .unwrap()
            .market_regime = Some("range".into());
        assert_eq!(
            evaluate_with_policy(&signal, &parameters, &wrong_context).unwrap(),
            StrategyDecision::Reject
        );

        let (mut opposite, parameters, policy) = fixture("bearish", -0.5);
        opposite.candle_reversals[0].direction = Some("bearish".into());
        assert_eq!(
            evaluate_with_policy(&opposite, &parameters, &policy).unwrap(),
            StrategyDecision::Reject,
            "the source attribution remains bullish and cannot be rebound to the opposite side"
        );
    }
}
