use crate::{
    Strategy, StrategyDecision, StrategyParameterKey, StrategySignal, strategy_parameter_value,
};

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
    let Some(entry_distance) = strategy_parameter_value(
        &input.parameters,
        StrategyParameterKey::BreakoutEntryDistancePercent,
    ) else {
        return Err("Missing learned breakout entry distance".into());
    };
    let qualifies = input.daily_features.is_some_and(|features| {
        input.within_learned_breakout_entry_distance(entry_distance)
            && features.close_above(features.secondary_level)
    });
    if signal.strategy_candidate && input.strategy == Some(Strategy::Donchian20Sma200) && qualifies
    {
        Ok(StrategyDecision::Enter)
    } else if signal.strategy_candidate
        && input.strategy == Some(Strategy::Donchian20Sma200)
        && input.within_scout_breakout_buffer()
        && input
            .daily_features
            .is_some_and(|features| features.close_above(features.secondary_level))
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
        let parameters = BTreeMap::from([("breakout_entry_distance_percent".to_owned(), 0.0)]);
        let own = signal("donchian-20-sma200", true);
        let wrong = signal("another-strategy", true);
        let inactive = signal("donchian-20-sma200", false);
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
    fn own_asset_sma_entry_does_not_require_btc_regime_data() {
        let parameters = BTreeMap::from([("breakout_entry_distance_percent".to_owned(), 0.0)]);
        let mut candidate = signal("donchian-20-sma200", true);
        candidate.symbol = "ETH-USDT".into();
        let decision = candidate.strategy_decision.as_mut().unwrap();
        decision["btc_gate_required"] = serde_json::json!(false);
        decision["btc_close"] = serde_json::Value::Null;
        decision["btc_sma"] = serde_json::Value::Null;

        assert_eq!(
            evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
            StrategyDecision::Enter
        );
    }

    #[test]
    fn own_sma_boundary_is_strict_even_when_the_breakout_passes() {
        let parameters = BTreeMap::from([("breakout_entry_distance_percent".to_owned(), 0.0)]);
        for (close, expected) in [
            (99.99, StrategyDecision::Reject),
            (100.0, StrategyDecision::Reject),
            (100.01, StrategyDecision::Enter),
        ] {
            let mut candidate = signal("donchian-20-sma200", true);
            let features = candidate.strategy_decision.as_mut().unwrap();
            features["observed_close"] = serde_json::json!(close);
            features["primary_level"] = serde_json::json!(90.0);
            features["secondary_level"] = serde_json::json!(100.0);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "SMA close {close}"
            );
        }
    }
}

pub(super) fn should_exit_when_insight_inactive(entry_insight_active: bool) -> bool {
    !entry_insight_active
}
pub(super) fn should_exit_when_disabled(enabled: bool) -> bool {
    !enabled
}
pub(super) fn description() -> &'static str {
    "exit when the 20-day breakout or own-SMA200 insight becomes inactive"
}

#[cfg(test)]
mod parameter_bounds_donchian_20_sma200 {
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
    fn parameter_bounds_donchian_20_sma200() {
        let strategy = Strategy::Donchian20Sma200;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
