fn is_daily_strategy_signal(signal: &Signal) -> bool {
    signal.strategy_candidate
        && signal.strategy.as_deref().is_some_and(is_independent_daily_strategy)
}

fn daily_signal_candidate(signal: &Signal) -> bool {
    let is_daily_candidate = is_daily_strategy_signal(signal);
    // A rejected RSI rule can only proceed as a validated parameter probe that
    // raises the entry ceiling enough to include the observed RSI. This makes
    // the exploratory fill attributable to the tested threshold variant.
    let rsi_entry_probe = rsi_entry_parameter_probe(signal);
    let failed_rsi_entry_gate = signal.strategy.as_deref() == Some("rsi2-oversold-rebound")
        && signal.strategy_decision.as_ref()
            .and_then(|decision| decision.get("primary_passed"))
            .and_then(serde_json::Value::as_bool) == Some(false);
    let failed_donchian_entry_gate = is_explored_donchian_strategy(signal)
        && signal.strategy_decision.as_ref()
            .and_then(|decision| decision.get("primary_passed"))
            .and_then(serde_json::Value::as_bool) == Some(false);
    is_daily_candidate
        && (!failed_rsi_entry_gate || rsi_entry_probe)
        && (!failed_donchian_entry_gate || donchian_breakout_parameter_probe(signal))
}

fn is_explored_donchian_strategy(signal: &Signal) -> bool {
    matches!(
        signal.strategy.as_deref(),
        Some("donchian-20-sma200" | "donchian-55-btc200")
    )
}

fn donchian_breakout_parameter_probe(signal: &Signal) -> bool {
    if !is_explored_donchian_strategy(signal) {
        return false;
    }
    let Some(decision) = signal.strategy_decision.as_ref() else {
        return false;
    };
    let distance = decision
        .get("primary_distance_percent")
        .and_then(serde_json::Value::as_f64);
    let probe_value = decision
        .get("scout_parameter_value")
        .and_then(serde_json::Value::as_f64);
    let strategy = if signal.strategy.as_deref() == Some("donchian-20-sma200") {
        Strategy::Donchian20Sma200
    } else {
        Strategy::Donchian55Btc200
    };
    let required_gate_passed = if strategy == Strategy::Donchian20Sma200 {
        decision.get("secondary_passed").and_then(serde_json::Value::as_bool) == Some(true)
    } else {
        decision.get("btc_gate_passed").and_then(serde_json::Value::as_bool) == Some(true)
    };
    decision
        .get("scout_parameter_key")
        .and_then(serde_json::Value::as_str)
        == Some("breakout_entry_distance_percent")
        && decision
            .get("scout_parameter_probe")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        && required_gate_passed
        && distance.zip(probe_value).is_some_and(|(distance, probe)| {
            distance.is_finite() && distance <= 0.0 && probe.is_finite() && probe >= -distance
        })
        && strategy::daily::valid_scout_parameter_probe(signal, strategy)
}

fn rsi_entry_parameter_probe(signal: &Signal) -> bool {
    if signal.strategy.as_deref() != Some("rsi2-oversold-rebound") {
        return false;
    }
    let Some(decision) = signal.strategy_decision.as_ref() else {
        return false;
    };
    let observed = decision
        .get("primary_metric_value")
        .and_then(serde_json::Value::as_f64);
    let probe_value = decision
        .get("scout_parameter_value")
        .and_then(serde_json::Value::as_f64);
    decision.get("scout_parameter_key").and_then(serde_json::Value::as_str)
        == Some("rsi_entry_max")
        && decision.get("scout_parameter_probe").and_then(serde_json::Value::as_bool)
            == Some(true)
        && decision.get("secondary_passed").and_then(serde_json::Value::as_bool)
            == Some(true)
        && observed.zip(probe_value).is_some_and(|(observed, ceiling)| {
            observed.is_finite() && ceiling.is_finite() && ceiling >= observed
        })
        && strategy::daily::valid_scout_parameter_probe(
            signal,
            Strategy::Rsi2OversoldRebound,
        )
}

fn normalize_rsi_entry_parameter_probe(signal: &mut Signal) {
    if !rsi_entry_parameter_probe(signal) {
        return;
    }
    let Some(decision) = signal
        .strategy_decision
        .as_mut()
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    let Some(probe_value) = decision
        .get("scout_parameter_value")
        .and_then(serde_json::Value::as_f64)
    else {
        return;
    };
    decision.insert("primary_level".into(), serde_json::json!(probe_value));
    decision.insert("primary_passed".into(), serde_json::json!(true));
    decision.insert(
        "entry_exploration".into(),
        serde_json::json!({
            "kind": "rsi_entry_max_parameter_probe",
            "tested_ceiling": probe_value,
        }),
    );
}

fn normalize_donchian_breakout_parameter_probe(signal: &mut Signal) {
    if !donchian_breakout_parameter_probe(signal) {
        return;
    }
    let Some(decision) = signal
        .strategy_decision
        .as_mut()
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    let Some(probe_value) = decision
        .get("scout_parameter_value")
        .and_then(serde_json::Value::as_f64)
    else {
        return;
    };
    decision.insert(
        "entry_exploration".into(),
        serde_json::json!({
            "kind": "donchian_breakout_distance_parameter_probe",
            "tested_entry_distance_percent": probe_value,
        }),
    );
}

fn is_daily_parameter_exploration_probe(signal: &Signal) -> bool {
    rsi_entry_parameter_probe(signal) || donchian_breakout_parameter_probe(signal)
}

fn is_daily_cold_start_exploration_candidate(signal: &Signal) -> bool {
    if is_daily_parameter_exploration_probe(signal) {
        return false;
    }
    let is_daily_strategy = signal
        .strategy
        .as_deref()
        .and_then(Strategy::from_name)
        .is_some_and(|kind| !kind.is_live_insight() && !kind.is_dated_carry());
    if !is_daily_strategy {
        return false;
    }
    let decision = signal
        .strategy_decision
        .as_ref()
        .or_else(|| {
            signal
                .entry_gate
                .as_ref()
                .and_then(|gate| gate.get("strategy_decision"))
        });
    let Some(decision) = decision else {
        return false;
    };
    let Some(rule_evidence) = decision
        .get("candidate_evidence")
        .or_else(|| {
            signal
                .entry_gate
                .as_ref()
                .and_then(|gate| gate.get("strategy_decision"))
                .and_then(|decision| decision.get("candidate_evidence"))
        })
    else {
        return false;
    };
    if rule_evidence.get("available").and_then(serde_json::Value::as_bool) != Some(true)
        || rule_evidence.get("eligible").and_then(serde_json::Value::as_bool) != Some(true)
    {
        return false;
    }
    let sample_count = decision
        .get("strategy_walk_forward")
        .filter(|evidence| !evidence.is_null())
        .and_then(|evidence| {
            evidence
                .get("sampleCount")
                .or_else(|| evidence.get("sample_count"))
        })
        .and_then(|value| {
            value.as_u64().or_else(|| {
                value
                    .as_f64()
                    .filter(|value| value.is_finite() && *value >= 0.0)
                    .map(|value| value.floor() as u64)
            })
        })
        .unwrap_or_default();
    let required_samples = decision
        .get("strategy_parameters")
        .and_then(|parameters| parameters.get("scout_minimum_walk_forward_samples"))
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 1.0)
        .map(|value| value.ceil() as u64)
        .unwrap_or(1);
    sample_count < required_samples
}

fn daily_cold_start_exploration_checks(signal: &Signal) -> (bool, bool, bool) {
    let decision = signal.strategy_decision.as_ref().or_else(|| {
        signal
            .entry_gate
            .as_ref()
            .and_then(|gate| gate.get("strategy_decision"))
    });
    let Some(decision) = decision else {
        return (false, false, false);
    };
    let evidence = decision.get("candidate_evidence").or_else(|| {
        signal
            .entry_gate
            .as_ref()
            .and_then(|gate| gate.get("strategy_decision"))
            .and_then(|decision| decision.get("candidate_evidence"))
    });
    let rule_available = evidence
        .and_then(|evidence| evidence.get("available"))
        .and_then(serde_json::Value::as_bool)
        == Some(true);
    let rule_eligible = evidence
        .and_then(|evidence| evidence.get("eligible"))
        .and_then(serde_json::Value::as_bool)
        == Some(true);
    let walk_forward_present = decision
        .get("strategy_walk_forward")
        .is_some_and(serde_json::Value::is_object);
    (rule_available, rule_eligible, walk_forward_present)
}

fn is_fallback_signal_candidate(signal: &Signal) -> bool {
    !is_daily_strategy_signal(signal)
}

fn live_strategy_source_signals<'a>(signals: &'a [Signal]) -> impl Iterator<Item = &'a Signal> + 'a {
    signals.iter().filter(|signal| !is_daily_strategy_signal(signal))
}

fn live_worker_pre_evaluated(signal: &Signal) -> bool {
    signal.strategy_decision.as_ref()
        .and_then(|decision| decision.get("live_worker_decision"))
        .and_then(serde_json::Value::as_str)
        .is_some()
}

#[cfg(test)]
fn live_strategy_feature_signal(
    signal: &Signal,
    strategy: Strategy,
    parameters: &BTreeMap<String, f64>,
) -> Result<Signal, String> {
    strategy::prepare_live_strategy_signal(signal, strategy, parameters)
}

#[cfg(test)]
fn live_scout_direction_probes(
    signal: &Signal,
    strategy: Strategy,
    parameters: &BTreeMap<String, f64>,
) -> Vec<Signal> {
    let Ok(signal) = live_strategy_feature_signal(signal, strategy, parameters) else {
        return Vec::new();
    };
    let source_values: Vec<f64> = match strategy {
        Strategy::LiveMomentum => [
            signal.components.momentum_10s_percent,
            signal.components.trend_5m_volatility_units,
        ]
        .into_iter()
        .flatten()
        .collect(),
        Strategy::LiveTradeFlow => signal.components.trade_flow_imbalance.into_iter().collect(),
        Strategy::LiveOrderBook => signal.components.book_imbalance.into_iter().collect(),
        Strategy::LiveVwapDislocation => signal.components.mispricing_vs_vwap_bps.into_iter().collect(),
        Strategy::LiveAbsorptionPressure => signal.components.pressure_without_price_move
            .map(|pressure| -pressure)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    };
    let mut directions = source_values
        .into_iter()
        .filter(|value| value.is_finite() && *value != 0.0)
        .map(|value| if value > 0.0 { "bullish" } else { "bearish" })
        .collect::<Vec<_>>();
    directions.sort_unstable();
    directions.dedup();
    directions.into_iter().map(|direction| {
        let mut candidate = signal.clone();
        candidate.direction = direction.to_owned();
        candidate
    }).collect()
}

#[cfg(test)]
fn live_scout_direction_candidates(
    signal: &Signal,
    strategy: Strategy,
    parameters: &BTreeMap<String, f64>,
) -> Vec<Signal> {
    let passing = live_scout_direction_probes(signal, strategy, parameters)
        .into_iter()
        .filter_map(|candidate| {
            let input = StrategySignal::entry(&candidate, parameters);
            matches!(strategy.evaluate(&input), Ok(StrategyDecision::Enter)).then_some(candidate)
        })
        .collect::<Vec<_>>();
    let distinct_directions = passing
        .iter()
        .map(|candidate| candidate.direction.as_str())
        .collect::<std::collections::BTreeSet<_>>();

    // Momentum has two inputs. If they independently qualify in opposite
    // directions, the scout has no unambiguous side and must wait.
    if distinct_directions.len() == 1 { passing } else { Vec::new() }
}

fn signal_max_age_seconds(signal: &Signal) -> u64 {
    if signal.strategy.as_deref().and_then(Strategy::from_name)
        .is_some_and(|strategy| !strategy.is_live_insight() && !strategy.is_dated_carry())
    {
        MAX_DAILY_SIGNAL_AGE_SECONDS
    } else {
        MAX_SIGNAL_AGE_SECONDS
    }
}

fn signal_is_fresh(signal: &Signal, now: u64) -> bool {
    !signal.stale && now.saturating_sub(signal.timestamp / 1_000) <= signal_max_age_seconds(signal)
}

#[cfg(test)]
mod live_signal_freshness_tests {
    use super::*;

    fn live_signal() -> Signal {
        Signal {
            range_location: None,
            symbol: "XSOXL-USDT".into(),
            direction: "bearish".into(),
            strength: 0.7,
            timestamp: 1_000_000,
            stale: false,
            score: -0.5,
            ranging_probability: None,
            components: SignalComponents::default(),
            strategy_candidate: true,
            strategy: Some("live-vwap-dislocation".into()),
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
    fn live_signals_allow_processing_latency_but_reject_old_or_stale_inputs() {
        let mut signal = live_signal();
        assert!(signal_is_fresh(&signal, 1_006));
        assert!(signal_is_fresh(&signal, 1_020));
        assert!(!signal_is_fresh(&signal, 1_021));

        signal.stale = true;
        assert!(!signal_is_fresh(&signal, 1_001));
    }
}

#[cfg(test)]
#[cfg(test)]
fn signal_allowed_by_positions(
    signal: &Signal,
    open_positions: &BTreeMap<String, TraderPosition>,
    strategy_positions: &BTreeMap<String, BTreeMap<String, TraderPosition>>,
    max_entries_per_auto_position: u32,
) -> bool {
    let direction = if signal.direction == "bullish" { 1.0 } else { -1.0 };
    let Some(strategy_key) = signal.strategy.as_deref() else {
        return open_positions.get(&signal.symbol).is_none_or(|position| {
            position.quantity.signum() == direction
                && position_entries_for_category(position, StrategyCategory::Intraday)
                    < max_entries_per_auto_position
        });
    };
    let category = strategy_category(Some(strategy_key));
    let has_portfolio_weight = signal.strategy.as_deref() == Some("risk-adjusted-trend-portfolio")
        && signal.strategy_decision.as_ref()
            .and_then(|decision| decision.get("strategy_order_size_multiplier"))
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|weight| weight.is_finite() && (0.0..=0.25).contains(&weight));
    let aggregate_position = open_positions.get(&signal.symbol);
    if aggregate_position.is_some_and(|position| position.quantity.signum() != direction) {
        return false;
    }
    if daily_signal_candidate(signal) {
        let strategy_position = strategy_positions.get(&signal.symbol)
            .and_then(|lots| lots.get(strategy_key))
            .filter(|position| position.quantity.abs() > 1e-12)
            .or_else(|| aggregate_position.filter(|position| {
                strategy_positions.is_empty()
                    && position.strategy.as_deref() == Some(strategy_key)
            }));
        return strategy_position.is_none_or(|position| {
            position.quantity.signum() == direction
                && (has_portfolio_weight || position_entries_for_category(position, category) < max_entries_per_auto_position)
        });
    }
    aggregate_position.is_none_or(|position| {
        position.quantity.signum() == direction
            && position_entries_for_category(position, category) < max_entries_per_auto_position
    })
}

fn signal_candidate_position_block_reason(
    signal: &Signal,
    open_positions: &BTreeMap<String, TraderPosition>,
    strategy_positions: &BTreeMap<String, BTreeMap<String, TraderPosition>>,
    max_entries_per_auto_position: u32,
) -> Option<String> {
    let direction = if signal.direction == "bullish" { 1.0 } else { -1.0 };
    let strategy = signal.strategy.as_deref();
    let aggregate = open_positions.get(&signal.symbol);
    if let Some(position) = aggregate.filter(|position| position.quantity.signum() != direction) {
        return Some(format!("opposite aggregate position ({:.8})", position.quantity));
    }
    if daily_signal_candidate(signal) {
        if let Some(strategy) = strategy {
            let existing = strategy_positions.get(&signal.symbol).and_then(|lots| lots.get(strategy))
                .filter(|position| position.quantity.abs() > 1e-12)
                .or_else(|| aggregate.filter(|position| {
                    strategy_positions.is_empty() && position.strategy.as_deref() == Some(strategy)
                }));
            if let Some(position) = existing {
                if position.quantity.signum() != direction {
                    return Some(format!("opposite {strategy} position ({:.8})", position.quantity));
                }
                let portfolio_weight = strategy == "risk-adjusted-trend-portfolio"
                    && signal.strategy_decision.as_ref()
                        .and_then(|decision| decision.get("strategy_order_size_multiplier"))
                        .and_then(serde_json::Value::as_f64)
                        .is_some_and(|weight| weight.is_finite() && (0.0..=0.25).contains(&weight));
                let entries = position_entries_for_category(position, strategy_category(Some(strategy)));
                if !portfolio_weight && entries >= max_entries_per_auto_position {
                    return Some(format!("{strategy} entries {entries} reached per-position maximum {max_entries_per_auto_position}"));
                }
            }
        }
    } else if let Some(position) = aggregate {
        let category = strategy_category(strategy);
        let entries = position_entries_for_category(position, category);
        if entries >= max_entries_per_auto_position {
            return Some(format!("aggregate {} entries {entries} reached per-position maximum {max_entries_per_auto_position}", strategy_category_key(category)));
        }
    }
    None
}

fn collect_signal_candidates<'a>(
    signals: &'a [Signal],
    now: u64,
    open_positions: &BTreeMap<String, TraderPosition>,
    strategy_positions: &BTreeMap<String, BTreeMap<String, TraderPosition>>,
    max_entries_per_auto_position: u32,
) -> FreshSignalCandidates<'a> {
    let mut stale_signal_count = 0;
    let mut stalest_signal_age_seconds = 0u64;
    let mut stale_symbols = Vec::new();
    let mut non_directional_count = 0;
    let mut position_blocked_count = 0;
    let mut fresh_directional_count = 0;
    let mut position_block_details = Vec::new();
    let fresh_directional = signals
        .iter()
        .filter(|signal| {
            if is_stablecoin_pair(&signal.symbol) {
                return false;
            }
            if !matches!(signal.direction.as_str(), "bullish" | "bearish") {
                non_directional_count += 1;
                return false;
            }
            // Only count stale directional signals as stale candidates. Neutral
            // and ranging snapshots cannot enter a position, so including them
            // inflated the stale-signal metric with signals that were never
            // actionable.
            if !signal_is_fresh(signal, now) {
                stale_signal_count += 1;
                let age = now.saturating_sub(signal.timestamp / 1000);
                stalest_signal_age_seconds = stalest_signal_age_seconds.max(age);
                if !stale_symbols.iter().any(|symbol| symbol == &signal.symbol) {
                    stale_symbols.push(signal.symbol.clone());
                }
                return false;
            }
            fresh_directional_count += 1;
            let block_reason = signal_candidate_position_block_reason(
                signal, open_positions, strategy_positions, max_entries_per_auto_position,
            );
            let allowed_by_position = block_reason.is_none();
            if !allowed_by_position {
                position_blocked_count += 1;
                if position_block_details.len() < 20 {
                    position_block_details.push(format!(
                        "{} {} [{}] · Existing position / re-entry limit: {}",
                        signal.symbol,
                        signal.direction,
                        signal.strategy.as_deref().unwrap_or("unattributed"),
                        block_reason.unwrap_or_default()
                    ));
                }
            }
            allowed_by_position
        })
        .collect::<Vec<_>>();
    FreshSignalCandidates {
        fresh_directional,
        fresh_directional_count,
        stale_signal_count,
        stalest_signal_age_seconds,
        stale_symbols,
        non_directional_count,
        position_blocked_count,
        position_block_details,
    }
}

#[derive(Clone, Copy)]
struct SignalSelectionInput<'a> {
    dashboard: &'a Dashboard,
    signals: &'a [Signal],
    fresh_directional: &'a [&'a Signal],
    now: u64,
    inferred_direction_count: usize,
    neutral_direction_floor: f64,
    stale_signal_count: usize,
    stalest_signal_age_seconds: u64,
    stale_symbols: &'a [String],
    non_directional_count: usize,
    position_blocked_count: usize,
    position_block_details: &'a [String],
    learning_thresholds: &'a BTreeMap<String, strategy::ContextThresholds>,
    risk_appetite: f64,
    open_positions: &'a BTreeMap<String, TraderPosition>,
    active_portfolio_revision: Option<&'a strategy::PortfolioRevision>,
    max_entries_per_auto_position: u32,
    exploratory_execution_authorized: bool,
}

fn format_no_tradeable_bias(
    input: &SignalSelectionInput<'_>,
    exploration_qualified: &[&Signal],
    strength_qualified: &[&Signal],
) -> String {
    let SignalSelectionInput {
        dashboard,
        signals,
        fresh_directional,
        now,
        inferred_direction_count,
        neutral_direction_floor,
        stale_signal_count,
        stalest_signal_age_seconds,
        stale_symbols,
        non_directional_count,
        position_blocked_count,
        position_block_details,
        learning_thresholds,
        risk_appetite,
        open_positions,
        active_portfolio_revision,
        max_entries_per_auto_position,
        ..
    } = *input;
    let waiting_for_pullback = fresh_directional
        .iter()
        .filter(|signal| needs_pullback_confirmation(signal) && !passes_pullback_confirmation(signal))
        .count();
    let mut reason = format!(
        "No tradeable bias: fresh directional {}/{} ({} inferred from neutral score; filtered: {} stale, {} non-directional, {} blocked by existing positions, {} awaiting 10s pullback); contextual learned strength floors passed {}; exploration strength floor {:.2}; contextual raw-score floors passed {}",
        fresh_directional.len(),
        signals.len(),
        inferred_direction_count,
        stale_signal_count,
        non_directional_count,
        position_blocked_count,
        waiting_for_pullback,
        strength_qualified.len(),
        MIN_EXPLORATION_STRENGTH * risk_floor_scale(risk_appetite),
        exploration_qualified.len()
    );
    if stale_signal_count > 0 {
        reason.push_str(&format!(
            "; oldest stale signal {}s; symbols {}",
            stalest_signal_age_seconds,
            stale_symbols.join(", ")
        ));
    }
    let mut early_filter_details = signals.iter().filter_map(|candidate| {
                let age = now.saturating_sub(candidate.timestamp / 1000);
                if is_stablecoin_pair(&candidate.symbol) {
                    Some(format!(
                        "{} {} · Stablecoin pair excluded from directional and scout entries",
                        candidate.symbol, candidate.direction
                    ))
                } else if candidate.stale {
                    Some(format!("{} {} · Signal freshness (stale flag true; age {}s; max age {}s)", candidate.symbol, candidate.direction, age, signal_max_age_seconds(candidate)))
                } else if age > signal_max_age_seconds(candidate) {
                    Some(format!("{} {} · Signal freshness (age {}s > max {}s)", candidate.symbol, candidate.direction, age, signal_max_age_seconds(candidate)))
                } else if let Some(blocker) = portfolio_direction_blocker(candidate, active_portfolio_revision) {
                    Some(format!("{} {} · {}", candidate.symbol, candidate.direction, blocker))
                } else if !matches!(candidate.direction.as_str(), "bullish" | "bearish") {
                    let ranging = candidate.ranging_probability.map(|value| format!("{:.1}%", value * 100.0)).unwrap_or_else(|| "n/a (defaults to 0%)".into());
                    Some(format!("{} {} · Directional signal (|score| {:.3} vs floor {:.2}; range probability {} must be below {:.0}% to infer direction)", candidate.symbol, candidate.direction, candidate.score.abs(), neutral_direction_floor, ranging, NEUTRAL_INFERENCE_MAX_RANGE_PROBABILITY * 100.0))
                } else {
                    open_positions.get(&candidate.symbol).and_then(|position| {
                        let signal_quantity = if candidate.direction == "bullish" { 1.0 } else { -1.0 };
                        let matching_side = position.quantity.signum() == signal_quantity;
                        if !matching_side {
                            Some(format!("{} {} · Existing position / re-entry limit (opposite position qty {:.8}; signal side {})", candidate.symbol, candidate.direction, position.quantity, candidate.direction))
                        } else if position_entries_for_category(position, strategy_category(candidate.strategy.as_deref())) >= max_entries_per_auto_position {
                            let entries = position_entries_for_category(position, strategy_category(candidate.strategy.as_deref()));
                            Some(format!("{} {} · Existing position / re-entry limit (category entries {} >= max {})", candidate.symbol, candidate.direction, entries, max_entries_per_auto_position))
                        } else { None }
                    })
                }
            }).collect::<Vec<_>>();
    if !early_filter_details.is_empty() {
        early_filter_details.extend(position_block_details.iter().cloned());
        reason.push_str("; early filters: ");
        reason.push_str(&early_filter_details.join(" | "));
    } else if !position_block_details.is_empty() {
        reason.push_str("; early filters: ");
        reason.push_str(&position_block_details.join(" | "));
    }
    let candidate_details = fresh_directional
        .iter()
        .copied()
        .map(|candidate| {
            candidate_entry_diagnostic(
                candidate,
                dashboard,
                learning_thresholds,
                risk_appetite,
                now.saturating_mul(1000),
            )
        })
        .collect::<Vec<_>>();
    if !candidate_details.is_empty() {
        reason.push_str("; candidate checks: ");
        reason.push_str(&candidate_details.join(" | "));
    }
    reason
}




include!("../diagnostics/candidate_entry_review.rs");

#[cfg(test)]
mod live_scout_direction_tests {
    use super::*;

    fn source() -> Signal {
        Signal {
            range_location: None,
            symbol: "ETH-USDT".into(),
            direction: "neutral".into(),
            strength: 0.5,
            timestamp: 100_000,
            stale: false,
            score: 0.0,
            ranging_probability: None,
            components: SignalComponents::default(),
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

    fn parameters(strategy: Strategy) -> BTreeMap<String, f64> {
        strategy.parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect()
    }

    #[test]
    fn live_feature_blocker_identifies_the_missing_configured_window() {
        let prepared = live_strategy_feature_signal(
            &source(),
            Strategy::LiveMomentum,
            &parameters(Strategy::LiveMomentum),
        )
        .expect("missing rolling features should produce a neutral prepared signal");
        assert_eq!(prepared.direction, "neutral");
        assert!(live_scout_direction_candidates(
            &source(),
            Strategy::LiveMomentum,
            &parameters(Strategy::LiveMomentum),
        )
        .is_empty());
    }

    #[test]
    fn absorption_blocker_identifies_a_feature_window_still_warming_up() {
        let mut signal = source();
        signal.components.momentum_by_window = vec![WindowedSignalValue {
            window_seconds: 10,
            value: None,
            ..Default::default()
        }];
        let error = live_strategy_feature_signal(
            &signal,
            Strategy::LiveAbsorptionPressure,
            &parameters(Strategy::LiveAbsorptionPressure),
        )
        .unwrap_err();
        assert_eq!(error, "Momentum feature window 10s has no value yet");
    }

    #[test]
    fn neutral_aggregate_signal_can_produce_independent_live_scout_directions() {
        let cases = [
            (Strategy::LiveMomentum, "bullish", 0),
            (Strategy::LiveTradeFlow, "bearish", 1),
            (Strategy::LiveOrderBook, "bullish", 2),
            (Strategy::LiveVwapDislocation, "bearish", 3),
            (Strategy::LiveAbsorptionPressure, "bearish", 4),
        ];
        for (strategy, expected_direction, component) in cases {
            let mut signal = source();
            match component {
                0 => {
                    signal.components.momentum_by_window = vec![WindowedSignalValue {
                        window_seconds: 10, value: Some(0.05), ..Default::default()
                    }];
                    signal.components.trend_volatility_units_by_window = vec![WindowedSignalValue {
                        window_seconds: 300, value: Some(0.1), ..Default::default()
                    }];
                }
                1 => signal.components.trade_flow_by_window = vec![WindowedSignalValue {
                    window_seconds: 60, value: Some(-0.5), ..Default::default()
                }],
                2 => {
                    signal.components.book_imbalance_by_depth = vec![DepthSignalValue {
                        depth_levels: 5, value: Some(0.5)
                    }];
                    signal.components.momentum_by_window = vec![WindowedSignalValue {
                        window_seconds: 10, value: Some(-0.1), ..Default::default()
                    }];
                }
                3 => {
                    signal.components.vwap_dislocation_by_window = vec![WindowedSignalValue {
                        window_seconds: 60, value: Some(-2.0), sample_count: 5, span_ms: 10_000
                    }];
                    signal.components.momentum_by_window = vec![WindowedSignalValue {
                        window_seconds: 10, value: Some(0.1), ..Default::default()
                    }];
                }
                4 => {
                    signal.components.momentum_by_window = vec![WindowedSignalValue {
                        window_seconds: 10, value: Some(0.0), ..Default::default()
                    }];
                    signal.components.absorption_pressure_by_window = vec![AbsorptionPressureValue {
                        window_seconds: 30, replenishment_window_ms: 2_000,
                        touch_tolerance_bps: 2.0, value: Some(0.5)
                    }];
                }
                _ => unreachable!(),
            }
            let candidates = live_scout_direction_candidates(&signal, strategy, &parameters(strategy));
            assert_eq!(candidates.len(), 1, "{} should pass from its own input", strategy.as_str());
            assert_eq!(candidates[0].direction, expected_direction);
        }
    }

    #[test]
    fn live_parameter_probe_can_sample_a_direction_rejected_by_baseline() {
        let mut signal = source();
        signal.components.trade_flow_by_window = vec![WindowedSignalValue {
            window_seconds: 60, value: Some(0.1), ..Default::default()
        }];
        let parameters = parameters(Strategy::LiveTradeFlow);
        let probes = live_scout_direction_probes(&signal, Strategy::LiveTradeFlow, &parameters);
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].direction, "bullish");
        assert!(!matches!(
            Strategy::LiveTradeFlow.evaluate(&StrategySignal::entry(&probes[0], &parameters)),
            Ok(StrategyDecision::Enter)
        ));
    }

    #[test]
    fn learned_book_depth_parameter_selects_the_matching_insight() {
        let mut signal = source();
        signal.components.book_imbalance_by_depth = vec![
            DepthSignalValue { depth_levels: 1, value: Some(0.5) },
            DepthSignalValue { depth_levels: 5, value: Some(-0.5) },
        ];
        signal.components.momentum_by_window = vec![WindowedSignalValue {
            window_seconds: 10, value: Some(0.1), ..Default::default()
        }];
        let mut parameters = parameters(Strategy::LiveOrderBook);
        let baseline = live_scout_direction_candidates(&signal, Strategy::LiveOrderBook, &parameters);
        assert_eq!(baseline[0].direction, "bearish");
        parameters.insert("book_depth_levels".into(), 1.0);
        let learned = live_scout_direction_candidates(&signal, Strategy::LiveOrderBook, &parameters);
        assert_eq!(learned[0].direction, "bullish");
    }

    #[test]
    fn conflicting_live_momentum_inputs_do_not_create_two_opposing_scouts() {
        let mut signal = source();
        signal.components.momentum_by_window = vec![WindowedSignalValue {
            window_seconds: 10, value: Some(0.05), ..Default::default()
        }];
        signal.components.trend_volatility_units_by_window = vec![WindowedSignalValue {
            window_seconds: 300, value: Some(-1.0), ..Default::default()
        }];
        let probes = live_scout_direction_probes(
            &signal,
            Strategy::LiveMomentum,
            &parameters(Strategy::LiveMomentum),
        );
        assert_eq!(probes.len(), 2);
        let candidates = live_scout_direction_candidates(
            &signal,
            Strategy::LiveMomentum,
            &parameters(Strategy::LiveMomentum),
        );
        let directions = candidates
            .iter()
            .map(|candidate| candidate.direction.as_str())
            .collect::<BTreeSet<_>>();
        assert!(directions.len() <= 1);
    }
}

#[cfg(test)]
mod parallel_daily_candidate_tests {
    use super::*;

    fn signal(strategy: &str, direction: &str) -> Signal {
        Signal {
            range_location: None,
            symbol: "ETH-USDT".into(),
            direction: direction.into(),
            strength: 1.0,
            timestamp: 100_000,
            stale: false,
            score: 1.0,
            ranging_probability: None,
            components: SignalComponents::default(),
            strategy_candidate: true,
            strategy: Some(strategy.into()),
            strategy_decision: None,
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    fn breakout_probe(
        strategy: &str,
        direction: &str,
        btc_gate_passed: Option<bool>,
        secondary_passed: Option<bool>,
    ) -> Signal {
        let mut candidate = signal(strategy, direction);
        candidate.strategy_decision = Some(serde_json::json!({
            "primary_passed": false,
            "primary_distance_percent": -1.0,
            "scout_parameter_probe": true,
            "scout_parameter_key": "breakout_entry_distance_percent",
            "scout_parameter_value": 1.0,
            "scout_parameter_profile_symbol": "ETH-USDT",
            "strategy_parameters": {"breakout_entry_distance_percent": 1.0},
            "btc_gate_required": matches!(strategy, "donchian-55-btc200" | "donchian-20-btc200"),
            "btc_gate_passed": btc_gate_passed,
            "secondary_passed": secondary_passed
        }));
        candidate
    }

    #[test]
    fn btc_regime_donchian_probe_requires_explicit_gate_for_both_directions() {
        for direction in ["bullish", "bearish"] {
            let allowed = breakout_probe("donchian-55-btc200", direction, Some(true), None);
            assert!(daily_signal_candidate(&allowed));

            for unavailable_or_failed in [Some(false), None] {
                let blocked =
                    breakout_probe("donchian-55-btc200", direction, unavailable_or_failed, None);
                assert!(!daily_signal_candidate(&blocked));
            }
        }
    }

    #[test]
    fn own_sma_donchian_probe_uses_secondary_gate_not_btc_fields() {
        for direction in ["bullish", "bearish"] {
            let allowed = breakout_probe("donchian-20-sma200", direction, Some(false), Some(true));
            assert!(daily_signal_candidate(&allowed));

            for unavailable_or_failed in [Some(false), None] {
                let blocked = breakout_probe(
                    "donchian-20-sma200",
                    direction,
                    Some(true),
                    unavailable_or_failed,
                );
                assert!(!daily_signal_candidate(&blocked));
            }
        }
    }

    #[test]
    fn donchian_20_btc_exploratory_probe_remains_unclassified() {
        for direction in ["bullish", "bearish"] {
            let candidate = breakout_probe("donchian-20-btc200", direction, Some(true), None);
            assert!(!donchian_breakout_parameter_probe(&candidate));
            assert!(!is_daily_parameter_exploration_probe(&candidate));
        }
    }

    #[test]
    fn failed_rsi_daily_candidate_cannot_fall_back_to_strict_selection() {
        let mut candidate = signal("rsi2-oversold-rebound", "bullish");
        candidate.strategy_decision = Some(serde_json::json!({
            "primary_passed": false,
            "primary_metric_value": 100.0,
            "primary_level": 10.0,
            "scout_parameter_probe": true,
            "scout_parameter_key": "maximum_hold_days",
            "scout_parameter_value": 4.0
        }));

        assert!(is_daily_strategy_signal(&candidate));
        assert!(!daily_signal_candidate(&candidate));
        assert!(!is_fallback_signal_candidate(&candidate));
    }

    #[test]
    fn live_signal_sources_remain_available_alongside_daily_candidates() {
        let daily = signal("trend-50-200", "bullish");
        let mut live_source = signal("unattributed", "bullish");
        live_source.strategy_candidate = false;
        let second_live_source = signal("another-live-source", "bearish");
        let inputs = [daily, live_source, second_live_source];

        let sources = live_strategy_source_signals(&inputs).collect::<Vec<_>>();
        assert_eq!(sources.len(), 2);
        assert!(std::ptr::eq(sources[0], &inputs[1]));
        assert!(std::ptr::eq(sources[1], &inputs[2]));
        assert_eq!(sources[0].strategy.as_deref(), Some("unattributed"));
        assert_eq!(sources[1].direction, "bearish");
    }

    #[test]
    fn same_side_daily_strategy_is_not_blocked_by_another_strategy_lot() {
        let mut aggregate = TraderPosition::default();
        aggregate.quantity = 1.0;
        aggregate.entries_by_category.insert("daily".into(), 1);
        let open = BTreeMap::from([("ETH-USDT".into(), aggregate)]);
        let mut existing_lot = TraderPosition::default();
        existing_lot.quantity = 1.0;
        existing_lot.entries_by_category.insert("daily".into(), 1);
        let lots = BTreeMap::from([(
            "ETH-USDT".into(),
            BTreeMap::from([("donchian-55-btc200".into(), existing_lot)]),
        )]);

        assert!(signal_allowed_by_positions(
            &signal("trend-50-200", "bullish"), &open, &lots, 1,
        ));
        assert!(!signal_allowed_by_positions(
            &signal("donchian-55-btc200", "bullish"), &open, &lots, 1,
        ));
        assert!(!signal_allowed_by_positions(
            &signal("trend-50-200", "bearish"), &open, &lots, 1,
        ));
    }
}

#[cfg(test)]
mod signal_freshness_tests {
    use super::*;

    fn signal(strategy: Option<&str>, timestamp: u64, stale: bool) -> Signal {
        Signal {
            range_location: None,
            symbol: "ETH-USDT".into(),
            direction: "bullish".into(),
            strength: 1.0,
            timestamp,
            stale,
            score: 1.0,
            ranging_probability: None,
            components: SignalComponents::default(),
            strategy_candidate: strategy.is_some(),
            strategy: strategy.map(str::to_owned),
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
    fn live_signals_expire_at_twenty_seconds_and_daily_signals_at_ten_minutes() {
        let now = 10_000;
        assert!(signal_is_fresh(&signal(None, 9_980_000, false), now));
        assert!(!signal_is_fresh(&signal(None, 9_979_000, false), now));
        assert!(signal_is_fresh(
            &signal(Some("donchian-20-btc200"), 9_400_000, false),
            now,
        ));
        assert!(!signal_is_fresh(
            &signal(Some("donchian-20-btc200"), 9_399_000, false),
            now,
        ));
        assert!(!signal_is_fresh(&signal(None, 9_999_000, true), now));
    }
}
