use crate::{Strategy, StrategyDecision, StrategySignal};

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
    let qualifies = input.daily_features.is_some_and(|features| {
        features
            .primary_metric_value
            .zip(features.primary_level)
            .is_some_and(|(rsi, max_entry)| {
                rsi.is_finite() && max_entry.is_finite() && rsi <= max_entry
            })
            && features.close_above(features.secondary_level)
    });
    if signal.strategy_candidate
        && input.strategy == Some(Strategy::Rsi2OversoldRebound)
        && qualifies
    {
        Ok(StrategyDecision::Enter)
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
        let parameters = BTreeMap::new();
        let own = signal("rsi2-oversold-rebound", true);
        let wrong = signal("another-strategy", true);
        let inactive = signal("rsi2-oversold-rebound", false);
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
        features["observed_close"] = serde_json::json!(90.0);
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
    fn rsi_entry_maximum_is_inclusive_and_sma200_gate_is_strict() {
        let parameters = BTreeMap::new();
        for (rsi, expected) in [
            (9.99, StrategyDecision::Enter),
            (10.0, StrategyDecision::Enter),
            (10.01, StrategyDecision::Reject),
        ] {
            let mut candidate = signal("rsi2-oversold-rebound", true);
            let features = candidate.strategy_decision.as_mut().unwrap();
            features["primary_metric_value"] = serde_json::json!(rsi);
            features["primary_level"] = serde_json::json!(10.0);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "RSI(2) {rsi}"
            );
        }
        for (close, expected) in [
            (99.99, StrategyDecision::Reject),
            (100.0, StrategyDecision::Reject),
            (100.01, StrategyDecision::Enter),
        ] {
            let mut candidate = signal("rsi2-oversold-rebound", true);
            let features = candidate.strategy_decision.as_mut().unwrap();
            features["observed_close"] = serde_json::json!(close);
            features["secondary_level"] = serde_json::json!(100.0);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "SMA200 close {close}"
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
    "exit at RSI(2) 70, five-day maximum hold expiry, or when the SMA200 gate fails"
}

#[cfg(test)]
mod parameter_bounds_rsi2_oversold_rebound {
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
    fn parameter_bounds_rsi2_oversold_rebound() {
        let strategy = Strategy::Rsi2OversoldRebound;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
