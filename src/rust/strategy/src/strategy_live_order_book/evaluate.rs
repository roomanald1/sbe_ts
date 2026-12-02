use crate::{
    SignalDirection, StrategyDecision, StrategyParameterKey, StrategySignal,
    regime_conditioned_parameter_value, strategy_parameter_value,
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
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Ok(StrategyDecision::Reject),
    };
    Ok(
        if signal
            .components
            .book_imbalance
            .is_some_and(|value| side * value >= minimum)
        {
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
        return None;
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
    use crate::{Signal, SignalComponents};
    use std::collections::BTreeMap;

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
