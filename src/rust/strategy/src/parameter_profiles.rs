use crate::{ParameterSpec, Signal, Strategy, StrategyParameterKey, StrategyParameterProfile};
use std::collections::BTreeMap;

pub fn signal_strategy_parameters(signal: &Signal) -> BTreeMap<String, f64> {
    signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_parameters"))
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_f64()?)))
        .collect()
}

pub fn strategy_parameter_key(symbol: &str, strategy: Strategy, parameter: &str) -> String {
    format!("{symbol}:{}:{parameter}", strategy.as_str())
}

pub fn legacy_strategy_parameter_name(parameter: &str) -> Option<&'static str> {
    match parameter {
        "profit_protection_activation_percent" => Some("shadow_profit_activation_percent"),
        "profit_protection_giveback_percent" => Some("shadow_profit_giveback_percent"),
        "profit_protection_minimum_lock_percent" => Some("shadow_profit_minimum_lock_percent"),
        _ => None,
    }
}

/// Validate persisted overrides against the owning strategy's current bounds and step size.
pub fn validate_strategy_parameter_overrides(values: &BTreeMap<String, f64>) -> Result<(), String> {
    for (key, value) in values {
        if !value.is_finite() {
            return Err(format!("Strategy parameter {key} must be finite"));
        }
        let mut parts = key.splitn(3, ':');
        let Some(symbol) = parts.next() else {
            return Err(format!("Invalid strategy parameter key {key}"));
        };
        let Some(strategy_name) = parts.next() else {
            return Err(format!("Invalid strategy parameter key {key}"));
        };
        let Some(parameter_name) = parts.next() else {
            return Err(format!("Invalid strategy parameter key {key}"));
        };
        let Some(strategy) = Strategy::from_name(strategy_name) else {
            return Err(format!("Unknown strategy in parameter key {key}"));
        };
        let specs = strategy.parameter_specs();
        let Some(spec) = specs.iter().find(|spec| {
            spec.key.as_str() == parameter_name
                || legacy_strategy_parameter_name(spec.key.as_str()) == Some(parameter_name)
        }) else {
            return Err(format!("Unknown strategy parameter {key}"));
        };
        let step_position = (*value - spec.min) / spec.step;
        if symbol.is_empty()
            || *value < spec.min
            || *value > spec.max
            || (step_position - step_position.round()).abs() > 1e-6
        {
            return Err(format!(
                "Strategy parameter {key} must be between {} and {} in steps of {}",
                spec.min, spec.max, spec.step
            ));
        }
    }
    Ok(())
}

/// Combine learned values, bounded configured overrides, and a Scout probe variant.
pub fn effective_parameter_values(
    strategy: Strategy,
    profile_symbol: &str,
    learned: &BTreeMap<String, f64>,
    overrides: &BTreeMap<String, f64>,
    probe: Option<(&str, f64)>,
) -> BTreeMap<String, f64> {
    let mut parameters = strategy
        .parameter_specs()
        .into_iter()
        .map(|spec| (spec.key.as_str().to_owned(), spec.default))
        .collect::<BTreeMap<_, _>>();
    let specs = strategy.parameter_specs();
    // Learned profiles can outlive parameter catalog changes. Keep the safe
    // catalog default when an older profile contains a value the live worker
    // would reject.
    for spec in &specs {
        if let Some(value) = learned.get(spec.key.as_str()).copied()
            && parameter_value_is_valid(value, spec.min, spec.max, spec.step)
        {
            parameters.insert(spec.key.as_str().to_owned(), value);
        }
    }
    for spec in &specs {
        let key = strategy_parameter_key(profile_symbol, strategy, spec.key.as_str());
        let configured = overrides.get(&key).copied().or_else(|| {
            legacy_strategy_parameter_name(spec.key.as_str()).and_then(|legacy| {
                overrides
                    .get(&strategy_parameter_key(profile_symbol, strategy, legacy))
                    .copied()
            })
        });
        if let Some(value) = configured
            .filter(|value| parameter_value_is_valid(*value, spec.min, spec.max, spec.step))
        {
            parameters.insert(spec.key.as_str().to_owned(), value);
        }
    }
    // New regime-specific fields inherit the previously learned shared
    // threshold until they have acquired a non-default value of their own.
    for base_key in [
        StrategyParameterKey::MinimumMomentum,
        StrategyParameterKey::MinimumFlowImbalance,
        StrategyParameterKey::MinimumBookImbalance,
        StrategyParameterKey::MinimumVwapDislocationBps,
        StrategyParameterKey::MinimumAbsorptionPressure,
    ] {
        let Some(base_value) = parameters.get(base_key.as_str()).copied() else {
            continue;
        };
        for regime in ["trend", "range", "volatile"] {
            let Some(regime_key) = base_key.regime_threshold(regime) else {
                continue;
            };
            let configured_key =
                strategy_parameter_key(profile_symbol, strategy, regime_key.as_str());
            let Some(spec) = strategy
                .parameter_specs()
                .into_iter()
                .find(|spec| spec.key == regime_key)
            else {
                continue;
            };
            if !overrides.contains_key(&configured_key)
                && parameters.get(regime_key.as_str()) == Some(&spec.default)
            {
                parameters.insert(regime_key.as_str().to_owned(), base_value);
            }
        }
    }
    if let Some((key, value)) = probe {
        if key.starts_with("combo:") {
            if let Some(variant) = crate::daily::parse_scout_combination(key, strategy) {
                parameters.extend(variant);
            }
        } else {
            if let Some(spec) = specs.iter().find(|spec| spec.key.as_str() == key)
                && parameter_value_is_valid(value, spec.min, spec.max, spec.step)
            {
                parameters.insert(key.to_owned(), value);
            }
        }
    }
    parameters
}

fn parameter_value_is_valid(value: f64, min: f64, max: f64, step: f64) -> bool {
    if !value.is_finite() || step <= 0.0 || value < min || value > max {
        return false;
    }
    let step_position = (value - min) / step;
    (step_position - step_position.round()).abs() <= 1e-6
}

pub fn scout_parameter_specs(strategy: Strategy) -> Vec<ParameterSpec> {
    strategy
        .parameter_specs()
        .into_iter()
        .map(|spec| ParameterSpec {
            key: spec.key.as_str().to_owned(),
            label: spec.label.to_owned(),
            default: spec.default,
            min: spec.min,
            max: spec.max,
            step: spec.step,
            unit: spec.unit.to_owned(),
            learning_direction: spec.learning_direction,
        })
        .collect()
}

pub fn confident_win_rate_edge(positive: usize, samples: usize) -> f64 {
    if samples == 0 || positive > samples {
        return 0.0;
    }
    let n = samples as f64;
    let posterior_rate = (positive as f64 + 1.0) / (n + 2.0);
    let confidence = n / (n + 2.0);
    ((posterior_rate - 0.5) * 2.0 * confidence).clamp(-1.0, 1.0)
}

pub fn strategy_profile_value(profile: &StrategyParameterProfile, key: &str) -> Option<f64> {
    profile
        .parameters
        .iter()
        .find(|parameter| parameter.key == key)
        .map(|parameter| parameter.value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protective_strategies_expose_a_bounded_post_stop_cooldown_probe() {
        let specs = scout_parameter_specs(Strategy::LiveMomentum);
        let cooldown = specs
            .iter()
            .find(|spec| spec.key == "post_stop_cooldown_minutes")
            .unwrap();
        assert_eq!(
            (cooldown.default, cooldown.min, cooldown.max, cooldown.step),
            (2.0, 0.5, 10.0, 0.5)
        );
    }

    #[test]
    fn override_validation_checks_bounds_steps_and_legacy_names() {
        let strategy = Strategy::LiveMomentum;
        let spec = strategy.parameter_specs()[0];
        let key = strategy_parameter_key("BTC-USDT", strategy, spec.key.as_str());
        assert!(
            validate_strategy_parameter_overrides(&BTreeMap::from([(key.clone(), spec.min)]))
                .is_ok()
        );
        assert!(
            validate_strategy_parameter_overrides(&BTreeMap::from([(
                key.clone(),
                spec.min + spec.step / 2.0
            )]))
            .is_err()
        );
        assert!(validate_strategy_parameter_overrides(&BTreeMap::from([(key, f64::NAN)])).is_err());
        let legacy =
            strategy_parameter_key("BTC-USDT", strategy, "shadow_profit_activation_percent");
        assert_eq!(
            legacy_strategy_parameter_name("profit_protection_activation_percent"),
            Some("shadow_profit_activation_percent")
        );
        assert!(validate_strategy_parameter_overrides(&BTreeMap::from([(legacy, 0.5)])).is_ok());
    }

    #[test]
    fn profile_values_override_learning_and_apply_probe_variants() {
        let strategy = Strategy::LiveMomentum;
        let spec = strategy.parameter_specs()[0];
        let key = spec.key.as_str().to_owned();
        let learned = BTreeMap::from([(key.clone(), spec.default)]);
        let override_key = strategy_parameter_key("BTC-USDT", strategy, &key);
        let overrides = BTreeMap::from([(override_key, spec.min)]);
        let values = effective_parameter_values(
            strategy,
            "BTC-USDT",
            &learned,
            &overrides,
            Some((&key, spec.max)),
        );
        assert_eq!(values[&key], spec.max);
    }

    #[test]
    fn configured_regime_threshold_overrides_learned_inheritance_and_probe_is_last() {
        let strategy = Strategy::LiveMomentum;
        let symbol = "BTC-USDT";
        let base = StrategyParameterKey::MinimumMomentum.as_str();
        let regime = StrategyParameterKey::MinimumMomentumTrend.as_str();
        let learned = BTreeMap::from([(base.to_owned(), 0.003)]);
        let base_override =
            BTreeMap::from([(strategy_parameter_key(symbol, strategy, base), 0.005)]);

        let inherited =
            effective_parameter_values(strategy, symbol, &learned, &base_override, None);
        assert_eq!(inherited[base], 0.005);
        assert_eq!(inherited[regime], 0.005);

        let regime_override = BTreeMap::from([
            (strategy_parameter_key(symbol, strategy, base), 0.005),
            (strategy_parameter_key(symbol, strategy, regime), 0.007),
        ]);
        let configured =
            effective_parameter_values(strategy, symbol, &learned, &regime_override, None);
        assert_eq!(configured[base], 0.005);
        assert_eq!(configured[regime], 0.007);

        let probed = effective_parameter_values(
            strategy,
            symbol,
            &learned,
            &regime_override,
            Some((regime, 0.009)),
        );
        assert_eq!(probed[regime], 0.009);

        let invalid_override =
            BTreeMap::from([(strategy_parameter_key(symbol, strategy, base), 0.021)]);
        let fallback =
            effective_parameter_values(strategy, symbol, &learned, &invalid_override, None);
        assert_eq!(fallback[base], 0.003);
        assert_eq!(fallback[regime], 0.003);

        let defaults =
            effective_parameter_values(strategy, symbol, &BTreeMap::new(), &BTreeMap::new(), None);
        assert_eq!(defaults[base], 0.0);
        assert_eq!(defaults[regime], 0.0);
    }

    #[test]
    fn confidence_edge_is_bounded_and_empty_samples_are_neutral() {
        assert_eq!(confident_win_rate_edge(0, 0), 0.0);
        assert!(confident_win_rate_edge(10, 10) <= 1.0);
        assert!(confident_win_rate_edge(0, 10) >= -1.0);
        assert_eq!(confident_win_rate_edge(11, 10), 0.0);
    }
}
