//! Evaluators for configured component families that have an explicit
//! deterministic OHLCV contract but are not part of the core dispatch yet.

use crate::core::{
    ComponentConfiguration, ComponentParameter, ComponentPredicate, StrategyComponent,
};
use crate::{ConfiguredCandle, ConfiguredEvaluationError};

/// Evaluate the schema-defined `relative_momentum` component on completed
/// candles. Momentum is the close-to-close return over `lookback`; predicates
/// use `threshold_bps` exactly as the canonical configuration contract defines.
///
/// `index` is the current candle index in an oldest-to-newest slice. For
/// rising/falling, the previous value is computed from the immediately
/// preceding candle using the same lookback.
pub fn evaluate_relative_momentum_component(
    component: &ComponentConfiguration,
    candles: &[ConfiguredCandle],
    index: usize,
) -> Result<bool, ConfiguredEvaluationError> {
    if component.component != StrategyComponent::RelativeMomentum {
        return Err(ConfiguredEvaluationError::UnsupportedComponent(
            component.component,
        ));
    }
    let lookback = match component.parameters.get("lookback") {
        Some(ComponentParameter::Integer(value)) if *value > 0 => *value as usize,
        Some(_) => return Err(ConfiguredEvaluationError::InvalidParameter("lookback")),
        None => return Err(ConfiguredEvaluationError::MissingParameter("lookback")),
    };
    let threshold_bps = match component.parameters.get("threshold_bps") {
        Some(ComponentParameter::Number(value)) if value.is_finite() && *value >= 0.0 => *value,
        Some(_) => {
            return Err(ConfiguredEvaluationError::InvalidParameter("threshold_bps"));
        }
        None => {
            return Err(ConfiguredEvaluationError::MissingParameter("threshold_bps"));
        }
    } / 10_000.0;
    if index >= candles.len() {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: index.saturating_add(1),
            available: candles.len(),
        });
    }
    if index < lookback {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: lookback + 1,
            available: index + 1,
        });
    }
    let current = candles[index].close / candles[index - lookback].close - 1.0;
    let previous = (index > lookback)
        .then(|| candles[index - 1].close / candles[index - lookback - 1].close - 1.0);
    Ok(match component.predicate {
        ComponentPredicate::Positive => current > threshold_bps,
        ComponentPredicate::Negative => current < -threshold_bps,
        ComponentPredicate::Rising => previous.is_some_and(|previous| current > previous),
        ComponentPredicate::Falling => previous.is_some_and(|previous| current < previous),
        _ => {
            return Err(ConfiguredEvaluationError::UnsupportedComponent(
                StrategyComponent::RelativeMomentum,
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::evaluate_relative_momentum_component;
    use crate::core::{
        ComponentConfiguration, ComponentParameter, ComponentPredicate, StrategyComponent,
    };
    use crate::{ConfiguredCandle, ConfiguredEvaluationError};
    use std::collections::BTreeMap;

    fn candles(closes: &[f64]) -> Vec<ConfiguredCandle> {
        closes
            .iter()
            .enumerate()
            .map(|(index, close)| ConfiguredCandle {
                open_time_ms: index as u64 * 60_000,
                close_time_ms: (index as u64 + 1) * 60_000,
                open: *close,
                high: *close,
                low: *close,
                close: *close,
                volume: 1.0,
            })
            .collect()
    }

    fn component(predicate: ComponentPredicate) -> ComponentConfiguration {
        ComponentConfiguration {
            component: StrategyComponent::RelativeMomentum,
            version: 1,
            predicate,
            parameters: BTreeMap::from([
                ("lookback".into(), ComponentParameter::Integer(1)),
                ("threshold_bps".into(), ComponentParameter::Number(100.0)),
            ]),
            direction: None,
        }
    }

    #[test]
    fn relative_momentum_applies_canonical_return_and_bps_predicates() {
        let candles = candles(&[100.0, 102.0, 105.0, 104.0]);
        assert!(
            evaluate_relative_momentum_component(
                &component(ComponentPredicate::Positive),
                &candles,
                1
            )
            .unwrap()
        );
        assert!(
            evaluate_relative_momentum_component(
                &component(ComponentPredicate::Rising),
                &candles,
                2
            )
            .unwrap()
        );
        assert!(
            evaluate_relative_momentum_component(
                &component(ComponentPredicate::Falling),
                &candles,
                3
            )
            .unwrap()
        );
        assert!(
            !evaluate_relative_momentum_component(
                &component(ComponentPredicate::Negative),
                &candles,
                1
            )
            .unwrap()
        );
    }

    #[test]
    fn relative_momentum_fails_closed_for_warmup_and_unsupported_predicate() {
        let single_candle = candles(&[100.0]);
        assert!(matches!(
            evaluate_relative_momentum_component(
                &component(ComponentPredicate::Positive),
                &single_candle,
                0
            ),
            Err(ConfiguredEvaluationError::InsufficientWarmup { .. })
        ));
        assert!(matches!(
            evaluate_relative_momentum_component(
                &component(ComponentPredicate::Bullish),
                &candles(&[100.0, 102.0]),
                1
            ),
            Err(ConfiguredEvaluationError::UnsupportedComponent(_))
        ));
    }
}
