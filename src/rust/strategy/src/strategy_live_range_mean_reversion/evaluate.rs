use crate::{StrategyDecision, StrategyParameterKey, StrategySignal, strategy_parameter_value};

const MINIMUM_RANGE_PROBABILITY: f64 = 0.70;
const RANGE_EDGE_FRACTION: f64 = 0.12;

pub(crate) fn rejection_thresholds() -> (f64, f64) {
    (MINIMUM_RANGE_PROBABILITY, RANGE_EDGE_FRACTION)
}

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
    if strategy != crate::Strategy::LiveRangeMeanReversion {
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
        return Some("Structure policy entry buffer is unsupported by range mean reversion");
    }
    match policy.action.entry_timing.as_str() {
        "confirmation_close" => None,
        "first_reclaim_retest" => {
            Some("Range mean reversion source has no observed retest evidence")
        }
        _ => Some("Structure policy entry timing is unsupported"),
    }
}

pub(crate) fn evaluate(input: &StrategySignal<'_>) -> Result<StrategyDecision, String> {
    if let Some(decision) = input.position_decision(!input.strategy_enabled, false) {
        return Ok(decision);
    }
    let Some(signal) = input.signal.as_ref() else {
        return Ok(StrategyDecision::Reject);
    };
    let Some(minimum_strength) = strategy_parameter_value(
        &input.parameters,
        StrategyParameterKey::MinimumSignalStrength,
    ) else {
        return Ok(StrategyDecision::Reject);
    };
    let range_probability = signal.ranging_probability.unwrap_or_default();
    let location = signal.range_location.unwrap_or(f64::NAN);
    let is_edge = (signal.direction == "bullish" && location <= RANGE_EDGE_FRACTION)
        || (signal.direction == "bearish" && location >= 1.0 - RANGE_EDGE_FRACTION);
    let baseline_enters = signal.strength.is_finite()
        && signal.strength >= minimum_strength
        && range_probability.is_finite()
        && range_probability >= MINIMUM_RANGE_PROBABILITY
        && location.is_finite()
        && (0.0..=1.0).contains(&location)
        && is_edge;
    if !baseline_enters || structure_policy_entry_rejection_reason(input).is_some() {
        return Ok(StrategyDecision::Reject);
    }
    Ok(StrategyDecision::Enter)
}

pub(crate) fn entry_rejection_reason(input: &StrategySignal<'_>) -> Option<String> {
    let signal = input.signal.as_ref()?;
    let probability = signal.ranging_probability.unwrap_or_default();
    let location = signal.range_location.unwrap_or(f64::NAN);
    if probability < MINIMUM_RANGE_PROBABILITY {
        return Some(format!(
            "Range probability {probability:.3} is below {MINIMUM_RANGE_PROBABILITY:.3}"
        ));
    }
    if !location.is_finite() || !(0.0..=1.0).contains(&location) {
        return Some("Range location is unavailable or invalid".to_owned());
    }
    if !((signal.direction == "bullish" && location <= RANGE_EDGE_FRACTION)
        || (signal.direction == "bearish" && location >= 1.0 - RANGE_EDGE_FRACTION))
    {
        return Some(format!(
            "Price location {location:.3} is not at the range edge for {} mean reversion",
            signal.direction
        ));
    }
    if strategy_parameter_value(
        &input.parameters,
        StrategyParameterKey::MinimumSignalStrength,
    )
    .is_some_and(|minimum| signal.strength.is_finite() && signal.strength >= minimum)
    {
        return structure_policy_entry_rejection_reason(input).map(str::to_owned);
    }
    None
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
        location: f64,
        entry_timing: &str,
    ) -> StrategyInput {
        let parameters = BTreeMap::from([("minimum_signal_strength".to_owned(), 0.3)]);
        let mut signal = Signal {
            symbol: "BTC-USDT".into(),
            strategy: Some(crate::Strategy::LiveRangeMeanReversion.as_str().to_owned()),
            direction: direction.to_owned(),
            strength: 0.5,
            timestamp: 1_000,
            market_regime: Some("range".into()),
            range_location: Some(location),
            ranging_probability: Some(0.8),
            ..Default::default()
        };
        let profile_id = crate::profile_id(
            &signal.symbol,
            crate::Strategy::LiveRangeMeanReversion.as_str(),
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
                policy_id: "structure-policy:range-test-v1".into(),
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

    #[test]
    fn range_probability_and_edges_accept_the_exact_limits_on_both_sides() {
        let parameters = BTreeMap::from([("minimum_signal_strength".to_owned(), 0.3)]);
        for (direction, location, probability, expected) in [
            ("bullish", 0.12, 0.70, StrategyDecision::Enter),
            ("bullish", 0.1199, 0.70, StrategyDecision::Enter),
            ("bullish", 0.1201, 0.70, StrategyDecision::Reject),
            ("bearish", 0.88, 0.70, StrategyDecision::Enter),
            ("bearish", 0.8801, 0.70, StrategyDecision::Enter),
            ("bearish", 0.8799, 0.70, StrategyDecision::Reject),
            ("bullish", 0.0, 0.70, StrategyDecision::Enter),
            ("bullish", -0.001, 0.70, StrategyDecision::Reject),
            ("bearish", 1.0, 0.70, StrategyDecision::Enter),
            ("bearish", 1.001, 0.70, StrategyDecision::Reject),
            ("bullish", 0.12, 0.699, StrategyDecision::Reject),
            ("bullish", 0.12, 0.701, StrategyDecision::Enter),
        ] {
            let signal = Signal {
                symbol: "BTC-USDT".into(),
                direction: direction.into(),
                strength: 0.3,
                range_location: Some(location),
                ranging_probability: Some(probability),
                components: SignalComponents::default(),
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..Default::default()
            };
            assert_eq!(
                evaluate(&StrategySignal::entry(&signal, &parameters)).unwrap(),
                expected,
                "{direction} location {location} at range probability {probability}"
            );
        }
    }

    #[test]
    fn validated_structure_policy_preserves_only_existing_range_edge_entries() {
        for (direction, location) in [("bullish", 0.12), ("bearish", 0.88)] {
            let input = input_with_structure_policy(direction, location, "confirmation_close");
            let baseline = StrategyInput::entry(input.signal.as_ref().unwrap(), &input.parameters);
            assert_eq!(
                crate::Strategy::LiveRangeMeanReversion
                    .evaluate(&baseline)
                    .unwrap(),
                StrategyDecision::Enter,
                "feature-off baseline must remain unchanged for {direction}"
            );
            assert_eq!(
                crate::Strategy::LiveRangeMeanReversion
                    .evaluate(&input)
                    .unwrap(),
                StrategyDecision::Enter,
                "exact confirmed source attribution preserves baseline for {direction}"
            );
        }

        let below_baseline = input_with_structure_policy("bullish", 0.5, "confirmation_close");
        let baseline = StrategyInput::entry(
            below_baseline.signal.as_ref().unwrap(),
            &below_baseline.parameters,
        );
        assert_eq!(
            crate::Strategy::LiveRangeMeanReversion
                .evaluate(&baseline)
                .unwrap(),
            StrategyDecision::Reject
        );
        assert_eq!(
            crate::Strategy::LiveRangeMeanReversion
                .evaluate(&below_baseline)
                .unwrap(),
            StrategyDecision::Reject,
            "structure policy cannot create an entry away from the unchanged range edge"
        );
    }

    #[test]
    fn unsupported_stale_or_mismatched_range_structure_policy_fails_closed() {
        let retest = input_with_structure_policy("bullish", 0.12, "first_reclaim_retest");
        assert_eq!(
            crate::Strategy::LiveRangeMeanReversion
                .evaluate(&retest)
                .unwrap(),
            StrategyDecision::Reject
        );
        assert_eq!(
            retest.with_strategy_signal(entry_rejection_reason),
            Some("Range mean reversion source has no observed retest evidence".to_owned())
        );

        let mut buffered = input_with_structure_policy("bullish", 0.12, "confirmation_close");
        buffered
            .structure_policy
            .as_mut()
            .unwrap()
            .action
            .entry_buffer_atr = Some(0.1);
        assert_eq!(
            crate::Strategy::LiveRangeMeanReversion
                .evaluate(&buffered)
                .unwrap(),
            StrategyDecision::Reject,
            "range mean reversion cannot silently ignore a required structure entry buffer"
        );

        let mut stale = input_with_structure_policy("bullish", 0.12, "confirmation_close");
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
            crate::Strategy::LiveRangeMeanReversion
                .evaluate(&stale)
                .unwrap(),
            StrategyDecision::Reject,
            "expiry is exclusive at the decision-time boundary"
        );

        let mut invalidated = input_with_structure_policy("bullish", 0.12, "confirmation_close");
        invalidated.signal.as_mut().unwrap().candle_reversals[0].invalidated_at_ms = Some(1_000);
        assert_eq!(
            crate::Strategy::LiveRangeMeanReversion
                .evaluate(&invalidated)
                .unwrap(),
            StrategyDecision::Reject,
            "the exact current source opportunity must not be invalidated at decision time"
        );

        let mut mismatch = input_with_structure_policy("bullish", 0.12, "confirmation_close");
        mismatch.signal.as_mut().unwrap().candle_reversals[0].opportunity_cluster_id =
            Some("op1-fedcba9876543210fedcba9876543210".into());
        assert_eq!(
            crate::Strategy::LiveRangeMeanReversion
                .evaluate(&mismatch)
                .unwrap(),
            StrategyDecision::Reject,
            "policy opportunity must equal the current source event"
        );

        let mut wrong_profile = input_with_structure_policy("bullish", 0.12, "confirmation_close");
        wrong_profile
            .structure_policy
            .as_mut()
            .unwrap()
            .reference
            .profile_version += 1;
        assert_eq!(
            crate::Strategy::LiveRangeMeanReversion
                .evaluate(&wrong_profile)
                .unwrap(),
            StrategyDecision::Reject,
            "profile-mismatched policy must not influence the live decision"
        );
    }
}
