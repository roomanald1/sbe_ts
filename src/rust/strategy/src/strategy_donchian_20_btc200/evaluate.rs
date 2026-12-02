use crate::{strategy_parameter_value, Strategy, StrategyDecision, StrategyParameterKey, StrategySignal};

pub(crate) fn evaluate(input: &StrategySignal<'_>) -> Result<StrategyDecision, String> {
    let exit_when_inactive = input
        .signal_active
        .is_some_and(|active| should_exit_when_insight_inactive(active));
    if let Some(decision) = input.position_decision(
        should_exit_when_disabled(input.strategy_enabled),
        exit_when_inactive,
    ) {
        return Ok(decision);
    }
    let Some(signal) = input.signal.as_ref() else {
        return Ok(StrategyDecision::Reject);
    };
    let Some(entry_distance) = strategy_parameter_value(&input.parameters, StrategyParameterKey::BreakoutEntryDistancePercent) else {
        return Err("Missing learned breakout entry distance".into());
    };
    let qualifies = input.within_learned_breakout_entry_distance(entry_distance)
        && input.daily_features.is_some_and(|features| features.btc_gate_passes());
    if signal.strategy_candidate && input.strategy == Some(Strategy::Donchian20Btc200) && qualifies {
        Ok(StrategyDecision::Enter)
    } else if signal.strategy_candidate
        && input.strategy == Some(Strategy::Donchian20Btc200)
        && input.within_scout_breakout_buffer()
        && input.daily_features.is_some_and(|features| features.btc_gate_passes())
    {
        Ok(StrategyDecision::Scout)
    } else {
        Ok(StrategyDecision::Reject)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Signal, SignalComponents};
    use std::collections::BTreeMap;

    fn signal(strategy: &str, candidate: bool) -> Signal {
        Signal {
            range_location: None,
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 1.0,
            timestamp: 1,
            stale: false,
            score: 1.0,
            ranging_probability: None,
            components: SignalComponents::default(),
            strategy_candidate: candidate,
            strategy: Some(strategy.into()),
            strategy_decision: Some(serde_json::json!({
                "observed_close": 120.0,
                "primary_level": 100.0,
                "secondary_level": 100.0,
                "btc_gate_required": true,
                "btc_close": 120.0,
                "btc_sma": 100.0,
                "primary_metric_value": 10.0,
                "strategy_order_size_multiplier": 0.5,
                "monthly_anchor_close_time_ms": 1,
                "cross_sectional_metric_value": 10.0,
                "cross_sectional_threshold": 5.0
            })),
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    #[test]
    fn accepts_only_its_own_published_candidate_signal() {
        let parameters = BTreeMap::from([
            ("breakout_entry_distance_percent".to_owned(), 0.0),
            ("scout_breakout_buffer_percent".to_owned(), 10.0),
        ]);
        let own = signal("donchian-20-btc200", true);
        let wrong = signal("another-strategy", true);
        let inactive = signal("donchian-20-btc200", false);
        assert_eq!(
            evaluate(&StrategySignal::entry(&own, &parameters)).unwrap(),
            StrategyDecision::Enter
        );
        assert_eq!(
            evaluate(&StrategySignal::entry(&wrong, &parameters)).unwrap(),
            StrategyDecision::Reject
        );
        assert_eq!(
            evaluate(&StrategySignal::entry(&inactive, &parameters)).unwrap(),
            StrategyDecision::Reject
        );
        let mut scout_at_limit = own.clone();
        scout_at_limit.strategy_decision.as_mut().unwrap()["observed_close"] = serde_json::json!(90.0);
        assert_eq!(
            evaluate(&StrategySignal::entry(&scout_at_limit, &parameters)).unwrap(),
            StrategyDecision::Scout
        );
        let mut beyond_limit = scout_at_limit.clone();
        beyond_limit.strategy_decision.as_mut().unwrap()["observed_close"] = serde_json::json!(89.9);
        assert_eq!(
            evaluate(&StrategySignal::entry(&beyond_limit, &parameters)).unwrap(),
            StrategyDecision::Reject
        );
        let mut failed_rule = own.clone();
        let features = failed_rule.strategy_decision.as_mut().unwrap();
        features["observed_close"] = serde_json::json!(89.9);
        assert_eq!(
            evaluate(&StrategySignal::entry(&failed_rule, &parameters)).unwrap(),
            StrategyDecision::Reject
        );

        let invalidated = StrategySignal::position(&parameters, true, Some(false), false);
        let still_active = StrategySignal::position(&parameters, true, Some(true), false);
        let disabled = StrategySignal::position(&parameters, false, None, false);
        assert_eq!(evaluate(&invalidated).unwrap(), StrategyDecision::Exit);
        assert_eq!(evaluate(&still_active).unwrap(), StrategyDecision::Hold);
        assert_eq!(evaluate(&disabled).unwrap(), StrategyDecision::Exit);
    }

    #[test]
    fn failed_btc_regime_blocks_strict_and_scout_entries_for_either_direction() {
        let parameters = BTreeMap::from([
            ("breakout_entry_distance_percent".to_owned(), 0.0),
            ("scout_breakout_buffer_percent".to_owned(), 10.0),
        ]);
        for direction in ["bullish", "bearish"] {
            let mut strict = signal("donchian-20-btc200", true);
            strict.symbol = "ETH-USDT".into();
            strict.direction = direction.into();
            let decision = strict.strategy_decision.as_mut().unwrap();
            decision["btc_gate_required"] = serde_json::json!(true);
            decision["btc_gate_passed"] = serde_json::json!(false);
            decision["btc_close"] = serde_json::json!(90.0);
            decision["btc_sma"] = serde_json::json!(100.0);
            assert_eq!(
                evaluate(&StrategySignal::entry(&strict, &parameters)).unwrap(),
                StrategyDecision::Reject,
                "strict {direction} candidate must retain the declared BTC gate"
            );

            let mut missing_regime = strict.clone();
            let decision = missing_regime.strategy_decision.as_mut().unwrap();
            decision["btc_close"] = serde_json::Value::Null;
            decision["btc_sma"] = serde_json::Value::Null;
            assert_eq!(
                evaluate(&StrategySignal::entry(&missing_regime, &parameters)).unwrap(),
                StrategyDecision::Reject,
                "strict {direction} candidate must fail closed when its required regime is missing"
            );

            let mut scout = strict;
            let decision = scout.strategy_decision.as_mut().unwrap();
            decision["observed_close"] = serde_json::json!(99.0);
            decision["primary_level"] = serde_json::json!(100.0);
            assert_eq!(
                evaluate(&StrategySignal::entry(&scout, &parameters)).unwrap(),
                StrategyDecision::Reject,
                "exploratory {direction} candidate must not bypass the declared BTC gate"
            );
        }
    }

    #[test]
    fn learned_breakout_pullback_uses_percent_and_inclusive_limit() {
        let parameters = BTreeMap::from([
            ("breakout_entry_distance_percent".to_owned(), 6.25),
            ("scout_breakout_buffer_percent".to_owned(), 0.0),
        ]);
        for (observed_close, expected) in [
            (120.01, StrategyDecision::Enter),
            (120.0, StrategyDecision::Enter),
            (119.99, StrategyDecision::Reject),
        ] {
            let mut candidate = signal("donchian-20-btc200", true);
            candidate.strategy_decision.as_mut().unwrap()["primary_level"] =
                serde_json::json!(128.0);
            candidate.strategy_decision.as_mut().unwrap()["observed_close"] =
                serde_json::json!(observed_close);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "close {observed_close} against 128.0 breakout at a 6.25% pullback limit"
            );
        }
    }

    #[test]
    fn mature_profile_specific_forward_losses_reject_a_daily_entry() {
        let parameters = BTreeMap::from([
            ("breakout_entry_distance_percent".to_owned(), 0.0),
            ("scout_minimum_walk_forward_samples".to_owned(), 10.0),
            ("scout_minimum_positive_net_rate".to_owned(), 0.45),
        ]);
        let mut candidate = signal("donchian-20-btc200", true);
        candidate.strategy_decision.as_mut().unwrap()["strategy_walk_forward"] =
            serde_json::json!({
                "sampleCount": 10,
                "positiveNetRate": 0.2,
                "averageNetReturnPercent": -0.1,
                "lastSampleTimestampMs": 2
            });

        assert_eq!(
            Strategy::Donchian20Btc200
                .evaluate(&StrategySignal::entry(&candidate, &parameters))
                .unwrap(),
            StrategyDecision::Reject
        );
    }
}

pub(super) fn should_exit_when_insight_inactive(entry_insight_active: bool) -> bool {
    !entry_insight_active
}

pub(super) fn should_exit_when_disabled(enabled: bool) -> bool {
    !enabled
}

pub(crate) fn uses_protective_stops() -> bool {
    false
}

pub(super) fn description() -> &'static str {
    "exit when the 20-day breakout or BTC SMA200 regime becomes inactive"
}

#[cfg(test)]
mod parameter_bounds_donchian_20_btc200 {
    use crate::{
        all_strategy_parameter_specs, validate_strategy_parameter_overrides, Strategy,
        StrategyParameterSpec,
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
    fn parameter_bounds_donchian_20_btc200() {
        let strategy = Strategy::Donchian20Btc200;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
