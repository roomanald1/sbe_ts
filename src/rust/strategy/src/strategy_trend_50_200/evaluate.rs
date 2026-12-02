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
        features.close_above(features.primary_level)
            && features.close_above(features.secondary_level)
    });
    if signal.strategy_candidate && input.strategy == Some(Strategy::Trend50200) && qualifies {
        Ok(StrategyDecision::Enter)
    } else {
        Ok(StrategyDecision::Reject)
    }
}

pub(crate) fn entry_rejection_gate_measurements(
    input: &StrategySignal<'_>,
) -> Vec<crate::StrategyGateMeasurement> {
    let Some(features) = input.daily_features else {
        return Vec::new();
    };
    let mut measurements = Vec::with_capacity(2);
    if let Some(required) = features.primary_level.filter(|value| value.is_finite()) {
        measurements.push(crate::strategy_gate_measurement(
            "own_primary_sma",
            features.observed_close,
            ">",
            required,
        ));
    }
    if let Some(required) = features.secondary_level.filter(|value| value.is_finite()) {
        measurements.push(crate::strategy_gate_measurement(
            "own_secondary_sma",
            features.observed_close,
            ">",
            required,
        ));
    }
    measurements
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
        let own = signal("trend-50-200", true);
        let wrong = signal("another-strategy", true);
        let inactive = signal("trend-50-200", false);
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
    fn daily_sma_gate_measurements_use_only_structured_close_and_levels() {
        let mut candidate = signal("trend-50-200", true);
        candidate.strategy_decision = Some(serde_json::json!({
            "observed_close":0.94,
            "primary_level":1.15,
            "secondary_level":0.80
        }));
        let parameters = BTreeMap::new();
        let input = StrategySignal::entry(&candidate, &parameters);
        assert_eq!(evaluate(&input).unwrap(), StrategyDecision::Reject);

        let measurements = entry_rejection_gate_measurements(&input);
        assert_eq!(measurements.len(), 2);
        assert_eq!(measurements[0].gate_id, "own_primary_sma");
        assert_eq!(measurements[0].observed, Some(0.94));
        assert_eq!(measurements[0].operator, ">");
        assert_eq!(measurements[0].required, 1.15);
        assert_eq!(measurements[0].status, "failed");
        assert_eq!(measurements[1].gate_id, "own_secondary_sma");
        assert_eq!(measurements[1].observed, Some(0.94));
        assert_eq!(measurements[1].operator, ">");
        assert_eq!(measurements[1].required, 0.80);
        assert_eq!(measurements[1].status, "passed");

        candidate.strategy_decision = Some(serde_json::json!({
            "observed_close":0.94,
            "primary_level":null,
            "secondary_level":0.80
        }));
        let missing_primary = StrategySignal::entry(&candidate, &parameters);
        let measurements = entry_rejection_gate_measurements(&missing_primary);
        assert_eq!(measurements.len(), 1);
        assert_eq!(measurements[0].gate_id, "own_secondary_sma");
        assert!(
            measurements
                .iter()
                .all(|gate| gate.gate_id != "own_primary_sma")
        );

        candidate.strategy_decision = Some(serde_json::json!({
            "observed_close":null,
            "primary_level":1.15,
            "secondary_level":0.80
        }));
        let missing_close = StrategySignal::entry(&candidate, &parameters);
        let measurements = entry_rejection_gate_measurements(&missing_close);
        assert_eq!(measurements.len(), 2);
        for gate in measurements {
            assert_eq!(gate.observed, None, "{}", gate.gate_id);
            assert_eq!(gate.status, "unavailable", "{}", gate.gate_id);
            assert!(gate.required.is_finite(), "{}", gate.gate_id);
        }
    }

    #[test]
    fn both_daily_sma_entry_gates_are_strictly_above_at_the_boundary() {
        let parameters = BTreeMap::new();
        for (field, other_level) in [
            ("primary_level", "secondary_level"),
            ("secondary_level", "primary_level"),
        ] {
            for (close, expected) in [
                (99.99, StrategyDecision::Reject),
                (100.0, StrategyDecision::Reject),
                (100.01, StrategyDecision::Enter),
            ] {
                let mut candidate = signal("trend-50-200", true);
                candidate.strategy_decision = Some(serde_json::json!({
                    "observed_close":close,
                    "primary_level":100.0,
                    "secondary_level":100.0
                }));
                candidate.strategy_decision.as_mut().unwrap()[other_level] =
                    serde_json::json!(90.0);
                assert_eq!(
                    evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                    expected,
                    "{field}: close {close}"
                );
            }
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
    "exit when either own-asset SMA trend gate becomes inactive"
}

#[cfg(test)]
mod parameter_bounds_trend_50_200 {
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
    fn parameter_bounds_trend_50_200() {
        let strategy = Strategy::Trend50200;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
