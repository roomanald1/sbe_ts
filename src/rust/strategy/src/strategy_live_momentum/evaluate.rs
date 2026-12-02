use crate::{
    regime_conditioned_parameter_value, strategy_parameter_value, SignalDirection, StrategyDecision, StrategyParameterKey,
    StrategySignal,
};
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
    let Some(minimum) =
        regime_conditioned_parameter_value(signal, &insight.parameters, StrategyParameterKey::MinimumMomentum)
    else {
        return Ok(StrategyDecision::Reject);
    };
    let Some(minimum_strength) =
        strategy_parameter_value(&insight.parameters, StrategyParameterKey::MinimumSignalStrength)
    else {
        return Ok(StrategyDecision::Reject);
    };
    if !signal.strength.is_finite() || signal.strength < minimum_strength {
        return Ok(StrategyDecision::Reject);
    }
    let entry_condition =
        |value: Option<f64>| value.is_some_and(|value| value.is_finite() && side * value > minimum);
    Ok(if entry_condition(signal.components.momentum_10s_percent) {
        StrategyDecision::Enter
    } else {
        StrategyDecision::Reject
    })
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
        return Some(format!(
            "Strength {observed} < {:.3}",
            minimum_strength
        ));
    }
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Some(SignalDirection::non_directional_reason(&signal.direction)),
    };
    let Some(minimum) =
        regime_conditioned_parameter_value(signal, &insight.parameters, StrategyParameterKey::MinimumMomentum)
    else {
        return Some("Learned parameter minimum_momentum is unavailable".to_owned());
    };
    let momentum = signal.components.momentum_10s_percent.map(|value| side * value);
    let passes = |value: Option<f64>| {
        value.is_some_and(|value| value.is_finite() && value > minimum)
    };
    if passes(momentum) {
        return None;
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
    use crate::{Signal, SignalComponents};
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
    fn parameter_bounds_live_momentum() {
        let strategy = Strategy::LiveMomentum;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}
