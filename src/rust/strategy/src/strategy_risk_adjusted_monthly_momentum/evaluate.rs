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
            && features.btc_gate_passes()
            && features.cross_sectional_leader()
            && features
                .strategy_order_size_multiplier
                .is_some_and(|weight| weight.is_finite() && weight > 0.0)
            && features
                .monthly_anchor_close_time_ms
                .is_some_and(|anchor| anchor > 0)
    });
    if signal.strategy_candidate
        && input.strategy == Some(Strategy::RiskAdjustedMonthlyMomentum)
        && qualifies
    {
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
    let Some(required) = features.primary_level.filter(|value| value.is_finite()) else {
        return Vec::new();
    };
    vec![crate::strategy_gate_measurement(
        "own_primary_sma",
        features.observed_close,
        ">",
        required,
    )]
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
        let own = signal("risk-adjusted-monthly-momentum", true);
        let wrong = signal("another-strategy", true);
        let inactive = signal("risk-adjusted-monthly-momentum", false);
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
    fn primary_sma_rejection_measurement_uses_structured_daily_features() {
        let parameters = BTreeMap::new();
        let mut candidate = signal("risk-adjusted-monthly-momentum", true);
        candidate.strategy_decision = Some(serde_json::json!({
            "observed_close":0.94,
            "primary_level":1.15,
            "secondary_level":null,
            "btc_gate_required":false,
            "strategy_order_size_multiplier":0.5,
            "monthly_anchor_close_time_ms":1,
            "cross_sectional_metric_value":10.0,
            "cross_sectional_threshold":5.0
        }));
        let input = StrategySignal::entry(&candidate, &parameters);
        assert_eq!(evaluate(&input).unwrap(), StrategyDecision::Reject);
        let measurement = entry_rejection_gate_measurements(&input)
            .into_iter()
            .find(|gate| gate.gate_id == "own_primary_sma")
            .unwrap();
        assert_eq!(measurement.observed, Some(0.94));
        assert_eq!(measurement.operator, ">");
        assert_eq!(measurement.required, 1.15);
        assert_eq!(measurement.status, "failed");

        candidate.strategy_decision.as_mut().unwrap()["primary_level"] = serde_json::Value::Null;
        let missing_primary = StrategySignal::entry(&candidate, &parameters);
        assert!(entry_rejection_gate_measurements(&missing_primary).is_empty());

        candidate.strategy_decision = Some(serde_json::json!({
            "observed_close":null,
            "primary_level":1.15,
            "btc_gate_required":false,
            "strategy_order_size_multiplier":0.5,
            "monthly_anchor_close_time_ms":1,
            "cross_sectional_metric_value":10.0,
            "cross_sectional_threshold":5.0
        }));
        let missing_close = StrategySignal::entry(&candidate, &parameters);
        let measurement = entry_rejection_gate_measurements(&missing_close)
            .into_iter()
            .find(|gate| gate.gate_id == "own_primary_sma")
            .unwrap();
        assert_eq!(measurement.observed, None);
        assert_eq!(measurement.operator, ">");
        assert_eq!(measurement.required, 1.15);
        assert_eq!(measurement.status, "unavailable");
    }

    #[test]
    fn monthly_entry_thresholds_keep_strict_and_inclusive_boundaries() {
        let parameters = BTreeMap::new();
        for (metric, expected) in [
            (4.99, StrategyDecision::Reject),
            (5.0, StrategyDecision::Enter),
            (5.01, StrategyDecision::Enter),
        ] {
            let mut candidate = signal("risk-adjusted-monthly-momentum", true);
            let features = candidate.strategy_decision.as_mut().unwrap();
            features["cross_sectional_metric_value"] = serde_json::json!(metric);
            features["cross_sectional_threshold"] = serde_json::json!(5.0);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "cross-sectional score {metric}"
            );
        }
        for (btc_close, expected) in [
            (99.99, StrategyDecision::Reject),
            (100.0, StrategyDecision::Reject),
            (100.01, StrategyDecision::Enter),
        ] {
            let mut candidate = signal("risk-adjusted-monthly-momentum", true);
            let features = candidate.strategy_decision.as_mut().unwrap();
            features["btc_gate_required"] = serde_json::json!(true);
            features["btc_close"] = serde_json::json!(btc_close);
            features["btc_sma"] = serde_json::json!(100.0);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "BTC regime close {btc_close}"
            );
        }
        for (weight, expected) in [
            (-0.01, StrategyDecision::Reject),
            (0.0, StrategyDecision::Reject),
            (0.01, StrategyDecision::Enter),
        ] {
            let mut candidate = signal("risk-adjusted-monthly-momentum", true);
            candidate.strategy_decision.as_mut().unwrap()["strategy_order_size_multiplier"] =
                serde_json::json!(weight);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "order weight {weight}"
            );
        }
        let mut no_anchor = signal("risk-adjusted-monthly-momentum", true);
        no_anchor.strategy_decision.as_mut().unwrap()["monthly_anchor_close_time_ms"] =
            serde_json::json!(0);
        assert_eq!(
            evaluate(&StrategySignal::entry(&no_anchor, &parameters)).unwrap(),
            StrategyDecision::Reject
        );
    }

    #[test]
    fn primary_sma_entry_is_strictly_above_at_the_boundary() {
        let parameters = BTreeMap::new();
        for (close, expected) in [
            (99.99, StrategyDecision::Reject),
            (100.0, StrategyDecision::Reject),
            (100.01, StrategyDecision::Enter),
        ] {
            let mut candidate = signal("risk-adjusted-monthly-momentum", true);
            let features = candidate.strategy_decision.as_mut().unwrap();
            features["observed_close"] = serde_json::json!(close);
            features["primary_level"] = serde_json::json!(100.0);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "close {close} against primary SMA 100.0"
            );
        }
    }
}

pub(super) fn should_exit_when_insight_inactive(active: bool) -> bool {
    !active
}

pub(super) fn should_exit_when_disabled(enabled: bool) -> bool {
    !enabled
}

pub(crate) fn uses_protective_stops() -> bool {
    false
}

pub(super) fn description() -> &'static str {
    "monthly signal exit when BTC regime or selected leader changes"
}

#[cfg(test)]
mod parameter_bounds_risk_adjusted_monthly_momentum {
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
    fn parameter_bounds_risk_adjusted_monthly_momentum() {
        let strategy = Strategy::RiskAdjustedMonthlyMomentum;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
