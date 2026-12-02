use crate::{
    Strategy, StrategyDecision, StrategyParameterKey, StrategySignal, strategy_parameter_value,
};

pub(crate) fn evaluate(input: &StrategySignal<'_>) -> Result<StrategyDecision, String> {
    if input.position_open
        && input.strategy == Some(Strategy::RiskAdjustedTrendPortfolio)
        && input.daily_features.is_some_and(|features| {
            features
                .strategy_order_size_multiplier
                .zip(strategy_parameter_value(
                    &input.parameters,
                    StrategyParameterKey::TrendPortfolioExitWeightFloor,
                ))
                .is_some_and(|(weight, floor)| {
                    weight.is_finite() && floor.is_finite() && weight < floor
                })
        })
    {
        return Ok(StrategyDecision::Exit);
    }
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
            .strategy_order_size_multiplier
            .is_some_and(|weight| weight.is_finite() && weight > 0.0)
            && features.btc_gate_passes()
    });
    if signal.strategy_candidate
        && input.strategy == Some(Strategy::RiskAdjustedTrendPortfolio)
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
        let own = signal("risk-adjusted-trend-portfolio", true);
        let wrong = signal("another-strategy", true);
        let inactive = signal("risk-adjusted-trend-portfolio", false);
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
        features["strategy_order_size_multiplier"] = serde_json::json!(0.0);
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
    fn exits_open_position_when_target_weight_falls_below_learned_floor() {
        let parameters = BTreeMap::from([("trend_portfolio_exit_weight_floor".into(), 0.05)]);
        let own = signal("risk-adjusted-trend-portfolio", true);
        let mut input = StrategySignal::entry(&own, &parameters);
        input.position_open = true;
        input.daily_features = serde_json::from_value(serde_json::json!({
            "strategy_order_size_multiplier": 0.04
        }))
        .ok();
        assert_eq!(evaluate(&input).unwrap(), StrategyDecision::Exit);

        input.daily_features = serde_json::from_value(serde_json::json!({
            "strategy_order_size_multiplier": 0.06
        }))
        .ok();
        assert_eq!(evaluate(&input).unwrap(), StrategyDecision::Hold);

        input.daily_features = serde_json::from_value(serde_json::json!({
            "strategy_order_size_multiplier": 0.05
        }))
        .ok();
        assert_eq!(evaluate(&input).unwrap(), StrategyDecision::Hold);
    }

    #[test]
    fn entry_weight_and_btc_regime_use_strict_positive_and_above_gates() {
        let parameters = BTreeMap::new();
        for (weight, expected) in [
            (-0.01, StrategyDecision::Reject),
            (0.0, StrategyDecision::Reject),
            (0.01, StrategyDecision::Enter),
        ] {
            let mut candidate = signal("risk-adjusted-trend-portfolio", true);
            candidate.strategy_decision.as_mut().unwrap()["strategy_order_size_multiplier"] =
                serde_json::json!(weight);
            assert_eq!(
                evaluate(&StrategySignal::entry(&candidate, &parameters)).unwrap(),
                expected,
                "order weight {weight}"
            );
        }
        for (btc_close, expected) in [
            (99.99, StrategyDecision::Reject),
            (100.0, StrategyDecision::Reject),
            (100.01, StrategyDecision::Enter),
        ] {
            let mut candidate = signal("risk-adjusted-trend-portfolio", true);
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
    "exit when BTC loses SMA200, the asset loses eligibility, or its learned trend-sizing floor is breached"
}

#[cfg(test)]
mod parameter_bounds_risk_adjusted_trend_portfolio {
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
    fn parameter_bounds_risk_adjusted_trend_portfolio() {
        let strategy = Strategy::RiskAdjustedTrendPortfolio;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
