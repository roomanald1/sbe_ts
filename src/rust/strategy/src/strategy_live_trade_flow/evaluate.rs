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
        StrategyParameterKey::MinimumFlowImbalance,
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
    let flow_confirms = signal
        .components
        .trade_flow_imbalance
        .is_some_and(|value| side * value >= minimum);
    // In choppy or high-volatility states, rolling notional-flow sign can flip
    // without a price response. High volatility is an orthogonal state overlay
    // and can coexist with the coarse "trend" evidence regime. Confirm by sign
    // only, avoiding a comparison between flow ratio and percent momentum units.
    let price_confirms = !requires_price_confirmation(signal)
        || signal
            .components
            .momentum_10s_percent
            .is_some_and(|value| value.is_finite() && side * value > 0.0);
    Ok(if flow_confirms && price_confirms {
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
        return Some(format!("Strength {observed} < {:.3}", minimum_strength));
    }
    let Some(minimum) = regime_conditioned_parameter_value(
        signal,
        &insight.parameters,
        StrategyParameterKey::MinimumFlowImbalance,
    ) else {
        return Some("Learned parameter minimum_flow_imbalance is unavailable".to_owned());
    };
    let side = match insight.direction {
        Some(SignalDirection::Long) => 1.0,
        Some(SignalDirection::Short) => -1.0,
        None => return Some(SignalDirection::non_directional_reason(&signal.direction)),
    };
    let directional = signal
        .components
        .trade_flow_imbalance
        .map(|value| side * value);
    if !directional.is_some_and(|value| value >= minimum) {
        let observed = match directional {
            Some(value) if value.is_finite() => format!("{value:.3}"),
            Some(_) => "non-finite".to_owned(),
            None => "unavailable".to_owned(),
        };
        return Some(format!(
            "Directional trade-flow imbalance {observed}; requires at least {minimum:.3}"
        ));
    }
    if requires_price_confirmation(signal)
        && !signal
            .components
            .momentum_10s_percent
            .is_some_and(|value| value.is_finite() && side * value > 0.0)
    {
        let momentum = signal.components.momentum_10s_percent;
        let observed = match momentum {
            Some(value) if value.is_finite() => format!("{value:.4}%"),
            Some(_) => "non-finite".to_owned(),
            None => "unavailable".to_owned(),
        };
        return Some(format!(
            "Directional trade flow is not price-confirmed in the {} state: 10s momentum {observed} does not confirm the selected side",
            price_confirmation_context(signal)
        ));
    }
    None
}

pub(crate) fn requires_price_confirmation(signal: &crate::Signal) -> bool {
    signal
        .market_state
        .as_ref()
        .is_some_and(|state| state.volatility_overlay == "high")
        || matches!(
            signal.market_regime.as_deref(),
            Some("range" | "mixed" | "volatile")
        )
}

fn price_confirmation_context(signal: &crate::Signal) -> String {
    let regime = signal.market_regime.as_deref().unwrap_or("unknown");
    if signal
        .market_state
        .as_ref()
        .is_some_and(|state| state.volatility_overlay == "high")
    {
        format!("high-volatility {regime}")
    } else {
        regime.to_owned()
    }
}

pub(super) fn should_exit_when_disabled(enabled: bool) -> bool {
    !enabled
}
pub(super) fn description() -> &'static str {
    "shared StopMarket protective stop and IOC stop/target exits; disabling this strategy closes its attributed positions"
}

#[cfg(test)]
mod parameter_bounds_live_trade_flow {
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
    fn parameter_bounds_live_trade_flow() {
        let strategy = Strategy::LiveTradeFlow;
        let specs = all_strategy_parameter_specs(strategy);
        assert!(!specs.is_empty(), "strategy must define parameters");
        for spec in &specs {
            assert_bounds(spec, strategy);
        }
    }
}

#[cfg(test)]
mod strategy_walk_forward_tests {
    use super::*;
    use crate::{Signal, SignalComponents, Strategy, StrategyWalkForwardEvidence};
    use std::collections::BTreeMap;

    fn signal() -> Signal {
        Signal {
            range_location: None,
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 0.8,
            timestamp: 100_000,
            stale: false,
            score: 0.8,
            ranging_probability: None,
            components: SignalComponents {
                trade_flow_imbalance: Some(0.5),
                ..SignalComponents::default()
            },
            strategy_candidate: false,
            strategy: Some("live-trade-flow".into()),
            strategy_decision: None,
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    #[test]
    fn directional_flow_floor_accepts_at_threshold_for_both_sides() {
        let parameters = BTreeMap::from([
            ("minimum_flow_imbalance".into(), 0.5),
            ("minimum_signal_strength".into(), 0.3),
        ]);
        for (direction, flow, expected) in [
            ("bullish", 0.499, StrategyDecision::Reject),
            ("bullish", 0.5, StrategyDecision::Enter),
            ("bullish", 0.501, StrategyDecision::Enter),
            ("bearish", -0.499, StrategyDecision::Reject),
            ("bearish", -0.5, StrategyDecision::Enter),
            ("bearish", -0.501, StrategyDecision::Enter),
        ] {
            let mut candidate = signal();
            candidate.direction = direction.into();
            candidate.market_regime = Some("trend".into());
            candidate.components.trade_flow_imbalance = Some(flow);
            assert_eq!(
                Strategy::LiveTradeFlow
                    .evaluate(&StrategySignal::entry(&candidate, &parameters))
                    .unwrap(),
                expected,
                "{direction} flow {flow}"
            );
        }
    }

    #[test]
    fn only_mature_negative_strategy_evidence_blocks_an_entry() {
        let signal = signal();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let parameters = BTreeMap::from([
            ("minimum_flow_imbalance".into(), 0.2),
            ("scout_minimum_walk_forward_samples".into(), 3.0),
            ("scout_minimum_positive_net_rate".into(), 0.5),
            ("scout_maximum_evidence_age_seconds".into(), 86400.0),
            ("minimum_signal_strength".into(), 0.0),
        ]);
        let mut no_evidence = StrategySignal::entry(&signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&no_evidence).unwrap(),
            StrategyDecision::Enter
        );

        no_evidence.walk_forward_evidence = Some(StrategyWalkForwardEvidence {
            sample_count: 1,
            positive_net_rate: Some(0.0),
            average_net_return_percent: Some(-0.1),
            last_sample_timestamp_ms: now_ms,
            ..Default::default()
        });
        let immature = no_evidence.clone();
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&immature).unwrap(),
            StrategyDecision::Enter
        );

        no_evidence.walk_forward_evidence = Some(StrategyWalkForwardEvidence {
            sample_count: 3,
            positive_net_rate: Some(0.0),
            average_net_return_percent: Some(-0.1),
            last_sample_timestamp_ms: now_ms,
            ..Default::default()
        });
        let mature_negative = no_evidence;
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&mature_negative).unwrap(),
            StrategyDecision::Reject
        );
    }
}

#[cfg(test)]
mod regime_price_confirmation_tests {
    use super::*;
    use crate::{Signal, SignalComponents, Strategy, StrategyMarketSignal};
    use std::collections::BTreeMap;

    fn signal(regime: &str, direction: &str, flow: f64, momentum: Option<f64>) -> Signal {
        Signal {
            range_location: None,
            symbol: "OP-USDT".into(),
            direction: direction.into(),
            strength: 0.8,
            timestamp: 100_000,
            stale: false,
            score: 0.8,
            ranging_probability: None,
            components: SignalComponents {
                trade_flow_imbalance: Some(flow),
                momentum_10s_percent: momentum,
                ..SignalComponents::default()
            },
            strategy_candidate: true,
            strategy: Some("live-trade-flow".into()),
            strategy_decision: None,
            market_regime: Some(regime.to_owned()),
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    fn parameters() -> BTreeMap<String, f64> {
        BTreeMap::from([
            ("minimum_flow_imbalance".into(), 0.2),
            ("minimum_signal_strength".into(), 0.0),
        ])
    }

    #[test]
    fn choppy_regimes_require_same_side_price_confirmation_without_changing_flow_threshold() {
        let parameters = parameters();
        let range_opposing_signal = signal("range", "bullish", 0.5, Some(-0.01));
        let range_flow_without_confirmation =
            StrategySignal::entry(&range_opposing_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow
                .evaluate(&range_flow_without_confirmation)
                .unwrap(),
            StrategyDecision::Reject
        );
        assert!(
            Strategy::LiveTradeFlow
                .entry_rejection_reason(&range_flow_without_confirmation)
                .unwrap()
                .contains("not price-confirmed")
        );

        let range_confirmed_signal = signal("range", "bullish", 0.5, Some(0.01));
        let range_confirmed = StrategySignal::entry(&range_confirmed_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&range_confirmed).unwrap(),
            StrategyDecision::Enter
        );

        let volatile_signal = signal("volatile", "bearish", -0.5, None);
        let volatile_without_confirmation = StrategySignal::entry(&volatile_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow
                .evaluate(&volatile_without_confirmation)
                .unwrap(),
            StrategyDecision::Reject
        );

        let trend_signal = signal("trend", "bullish", 0.5, Some(-0.01));
        let trend_flow_leads_price = StrategySignal::entry(&trend_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow
                .evaluate(&trend_flow_leads_price)
                .unwrap(),
            StrategyDecision::Enter
        );

        let below_threshold_signal = signal("range", "bullish", 0.19, Some(0.01));
        let below_threshold = StrategySignal::entry(&below_threshold_signal, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&below_threshold).unwrap(),
            StrategyDecision::Reject
        );
        assert!(
            Strategy::LiveTradeFlow
                .entry_rejection_reason(&below_threshold)
                .unwrap()
                .contains("requires at least 0.200")
        );
    }

    #[test]
    fn high_volatility_overlay_requires_price_confirmation_even_in_a_trend() {
        let classified = crate::classify_live_market_state(&StrategyMarketSignal {
            direction: "bullish".into(),
            market_regime: Some("trend".into()),
            ranging_probability: Some(0.1),
            components: SignalComponents {
                trend_5m_volatility_units: Some(2.0),
                volatility_1m_percent: Some(1.2),
                ..SignalComponents::default()
            },
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..StrategyMarketSignal::default()
        })
        .unwrap();
        assert_eq!(classified.evidence_regime, "trend");
        assert_eq!(classified.volatility_overlay, "high");
        let parameters = parameters();

        let mut opposing_momentum = signal("trend", "bullish", 0.5, Some(-0.01));
        opposing_momentum.market_state = Some(classified.clone());
        let opposing = StrategySignal::entry(&opposing_momentum, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&opposing).unwrap(),
            StrategyDecision::Reject
        );
        assert!(
            Strategy::LiveTradeFlow
                .entry_rejection_reason(&opposing)
                .unwrap()
                .contains("high-volatility trend")
        );

        let mut aligned_momentum = signal("trend", "bullish", 0.5, Some(0.01));
        aligned_momentum.market_state = Some(classified);
        let aligned = StrategySignal::entry(&aligned_momentum, &parameters);
        assert_eq!(
            Strategy::LiveTradeFlow.evaluate(&aligned).unwrap(),
            StrategyDecision::Enter
        );
    }

    #[test]
    fn choppy_price_confirmation_requires_strictly_positive_directional_momentum() {
        let parameters = parameters();
        for (direction, side) in [("bullish", 1.0), ("bearish", -1.0)] {
            for (directional_momentum, expected) in [
                (-0.01, StrategyDecision::Reject),
                (0.0, StrategyDecision::Reject),
                (0.01, StrategyDecision::Enter),
            ] {
                let candidate = signal(
                    "range",
                    direction,
                    side * 0.5,
                    Some(side * directional_momentum),
                );
                assert_eq!(
                    Strategy::LiveTradeFlow
                        .evaluate(&StrategySignal::entry(&candidate, &parameters))
                        .unwrap(),
                    expected,
                    "{direction} direction with directional momentum {directional_momentum}"
                );
            }
        }
    }
}
