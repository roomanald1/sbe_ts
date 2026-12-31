fn needs_pullback_confirmation(signal: &Signal) -> bool {
    !signal.strategy_candidate
        && matches!(
            signal.strategy.as_deref(),
            Some("live-order-book" | "live-vwap-dislocation")
        )
}

fn minimum_counter_momentum_percent(signal: &Signal) -> Option<f64> {
    let strategy = signal.strategy.as_deref().and_then(Strategy::from_name)?;
    let spec = strategy
        .parameter_specs()
        .into_iter()
        .find(|spec| spec.key == StrategyParameterKey::MinimumCounterMomentumPercent)?;
    let value = signal
        .strategy_decision
        .as_ref()?
        .get("strategy_parameters")?
        .get(StrategyParameterKey::MinimumCounterMomentumPercent.as_str())?
        .as_f64()?;
    let step_position = (value - spec.min) / spec.step;
    (value.is_finite()
        && value >= spec.min
        && value <= spec.max
        && (step_position - step_position.round()).abs() <= 1e-6)
        .then_some(value)
}

fn passes_pullback_confirmation(signal: &Signal) -> bool {
    if !needs_pullback_confirmation(signal) {
        return true;
    }
    let side = match signal.direction.as_str() {
        "bullish" => 1.0,
        "bearish" => -1.0,
        _ => return false,
    };
    let Some(minimum_counter_momentum_percent) = minimum_counter_momentum_percent(signal) else {
        return false;
    };
    signal
        .components
        .momentum_10s_percent
        .is_some_and(|momentum| {
            momentum.is_finite() && side * momentum < -minimum_counter_momentum_percent
        })
}

fn validated_strategy_evidence(signal: &Signal) -> bool {
    let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
        return false;
    };
    let parameters = signal_strategy_parameters(signal);
    let minimum_samples = parameters
        .get(StrategyParameterKey::ScoutMinimumWalkForwardSamples.as_str())
        .copied()
        .filter(|value| value.is_finite() && *value >= 1.0)
        .map(|value| value.round() as usize);
    let maximum_evidence_age_seconds = parameters
        .get(StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds.as_str())
        .copied()
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| value as u64);
    let Some(decision) = signal.strategy_decision.as_ref() else {
        return false;
    };
    let Some(evidence) = decision.get("strategy_walk_forward") else {
        return false;
    };
    let sample_count = evidence
        .get("sampleCount")
        .and_then(serde_json::Value::as_u64);
    let effective_samples = evidence
        .get("effectiveSampleSize")
        .and_then(serde_json::Value::as_f64);
    let expectancy_lower_bound = evidence
        .get("expectancyCiLowPercent")
        .and_then(serde_json::Value::as_f64);
    let last_sample = evidence
        .get("lastSampleTimestampMs")
        .and_then(serde_json::Value::as_u64);
    let strategy_validated = strategy
        .parameter_specs()
        .iter()
        .any(|spec| spec.key == StrategyParameterKey::ScoutMinimumWalkForwardSamples)
        && sample_count.is_some_and(|samples| {
            minimum_samples.is_some_and(|minimum| samples as usize >= minimum)
        })
        && effective_samples.is_some_and(|samples| {
            minimum_samples.is_some_and(|minimum| samples.is_finite() && samples >= minimum as f64)
        })
        && expectancy_lower_bound.is_some_and(|lower| lower.is_finite() && lower > 0.0)
        && last_sample.is_some_and(|timestamp| {
            maximum_evidence_age_seconds.is_some_and(|max_age| {
                timestamp < signal.timestamp
                    && signal.timestamp.saturating_sub(timestamp) <= max_age * 1_000
            })
        });
    if !strategy_validated {
        return false;
    }
    true
}

pub(in crate::auto_trader) fn strict_strategy_entry_is_valid(
    signal: &Signal,
    now_seconds: u64,
) -> bool {
    strict_strategy_entry_rejection(signal, now_seconds).is_none()
}

pub(in crate::auto_trader) fn has_accepted_live_worker_entry(
    signal: &Signal,
    strategy: Strategy,
    now_seconds: u64,
) -> bool {
    if !strategy.is_live_insight() || signal.strategy.as_deref() != Some(strategy.as_str()) {
        return false;
    }
    let Some(decision) = signal
        .strategy_decision
        .as_ref()
        .and_then(serde_json::Value::as_object)
    else {
        return false;
    };
    let Some(source_event_id) = decision
        .get("live_worker_source_event_id")
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    let Some(parameters) = decision
        .get("autotrader_validated_entry_parameters")
        .cloned()
        .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
    else {
        return false;
    };
    let profile_id = decision
        .get("live_worker_profile_id")
        .and_then(serde_json::Value::as_str);
    let profile_symbol = decision
        .get("learning_profile_symbol")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&signal.symbol);
    let expected_profile_id = strategy::profile_id(profile_symbol, strategy.as_str(), &parameters);
    let checks = [
        decision
            .get("autotrader_strict_entry_authorization_version")
            .and_then(serde_json::Value::as_u64)
            == Some(1),
        decision
            .get("live_worker_decision")
            .and_then(serde_json::Value::as_str)
            == Some("enter"),
        decision
            .get("live_worker_strategy")
            .and_then(serde_json::Value::as_str)
            == Some(strategy.as_str()),
        decision
            .get("live_worker_event_identity_version")
            .and_then(serde_json::Value::as_u64)
            == Some(strategy::LIVE_STRATEGY_EVENT_ID_VERSION as u64),
        decision
            .get("live_worker_event_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|identity| !identity.trim().is_empty()),
        decision
            .get("live_worker_profile_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|profile| !profile.trim().is_empty()),
        decision
            .get("live_worker_parameter_hash")
            .and_then(serde_json::Value::as_str)
            == Some(expected_profile_id.as_str()),
        profile_id == Some(expected_profile_id.as_str()),
        decision
            .get("live_worker_profile_version")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|version| {
                decision
                    .get("learning_profile_version")
                    .and_then(serde_json::Value::as_u64)
                    == Some(version)
            }),
        decision
            .get("learning_profile_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|profile| !profile.trim().is_empty()),
        profile_symbol == signal.symbol,
        decision
            .get("live_worker_symbol")
            .and_then(serde_json::Value::as_str)
            == Some(signal.symbol.as_str()),
        decision
            .get("live_worker_direction")
            .and_then(serde_json::Value::as_str)
            == Some(signal.direction.as_str()),
        decision
            .get("live_worker_event_time_ms")
            .and_then(serde_json::Value::as_u64)
            == Some(signal.timestamp),
        decision
            .get("live_worker_episode_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|episode| !episode.trim().is_empty()),
        strategy::LiveStrategyEventIdentity::from_source_event_id(source_event_id).event_id
            == decision
                .get("live_worker_event_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default(),
        source_event_id
            .strip_prefix("insights-event:v1:sha256:")
            .is_some_and(|digest| {
                digest.len() == 64
                    && digest
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            }),
        decision
            .get("autotrader_strict_entry_authorization_expires_at_ms")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|expires_at| now_seconds.saturating_mul(1_000) < expires_at),
    ];
    checks.into_iter().all(|valid| valid)
}

pub(in crate::auto_trader) fn strict_strategy_entry_rejection(
    signal: &Signal,
    now_seconds: u64,
) -> Option<String> {
    match candidate_configuration_identity_for_signal(signal) {
        Ok(Some(identity)) => {
            let evaluation = signal
                .strategy_decision
                .as_ref()
                .and_then(|decision| decision.get("configured_candidate_evaluation"));
            let evaluation_matches_signal = evaluation.is_some_and(|evaluation| {
                evaluation
                    .get("signal_close_time_ms")
                    .and_then(serde_json::Value::as_u64)
                    == Some(signal.timestamp)
                    && evaluation
                        .get("entry_conditions_met")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                    && evaluation
                        .get("regime_conditions_met")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            });
            if signal.strategy.as_deref() == Some("qepr_candidate")
                && signal.strategy_candidate
                && !identity.candidate_id.trim().is_empty()
                && evaluation_matches_signal
            {
                if qepr_strict_entry_evidence_is_valid(signal, &identity, evaluation) {
                    return None;
                }
                return Some("qepr_strict_entry_evidence_missing_or_invalid".into());
            }
            return Some("configured_candidate_evaluation_invalid".into());
        }
        Err(()) => return Some("configured_candidate_identity_invalid".into()),
        Ok(None) => {}
    }
    let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
        return Some("walk_forward_strategy_missing".into());
    };
    if has_accepted_live_worker_entry(signal, strategy, now_seconds) {
        return None;
    }
    // Dated carry and bearish portfolio reductions use their own specific
    // execution contract rather than the walk-forward entry certificate.
    if strategy.is_dated_carry()
        || (is_portfolio_rebalance_signal(signal, Some(strategy)) && signal.direction == "bearish")
    {
        return None;
    }
    validated_strategy_entry_edge_at(signal, strategy, now_seconds.saturating_mul(1_000)).err()
}

fn qepr_strict_entry_evidence_is_valid(
    signal: &Signal,
    identity: &strategy::CandidateConfigurationIdentity,
    evaluation: Option<&serde_json::Value>,
) -> bool {
    let decision = signal.strategy_decision.as_ref();
    let Some(evaluation) = evaluation else {
        return false;
    };
    let Some(evidence) = decision.and_then(|value| value.get("qepr_strict_entry_evidence")) else {
        return false;
    };
    let evidence_identity = evidence
        .get("candidate_configuration_identity")
        .and_then(|value| {
            serde_json::from_value::<strategy::CandidateConfigurationIdentity>(value.clone()).ok()
        });
    let source_candle_identity = evidence
        .get("source_candle_identity")
        .and_then(serde_json::Value::as_str);
    let portfolio_revision_id = evidence
        .get("portfolio_revision_id")
        .and_then(serde_json::Value::as_str);
    evidence
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        == Some(1)
        && evidence
            .get("selection_mode")
            .and_then(serde_json::Value::as_str)
            == Some("strict_paper")
        && evidence_identity.as_ref() == Some(identity)
        && portfolio_revision_id.is_some_and(|value| {
            !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        })
        && evidence
            .get("paper_parity_gate_enabled")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        && evidence
            .get("completed_candle")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        && source_candle_identity.is_some_and(|value| {
            !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
        })
        && evaluation
            .get("evaluated_at_ms")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|evaluated_at_ms| evaluated_at_ms >= signal.timestamp)
        && evaluation
            .get("timeframe")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|timeframe| !timeframe.trim().is_empty())
}

fn validated_scout_lower_bound(signal: &Signal) -> f64 {
    signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_walk_forward"))
        .and_then(|evidence| evidence.get("expectancyCiLowPercent"))
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

struct CycleSignalSelection<'a> {
    signal: &'a Signal,
    exploratory: bool,
    eligible_candidate_count: usize,
}

/// Enforce the durable portfolio's spot-long-only contract without changing
/// the evaluator's source-defined direction semantics. A bearish or unknown
/// direction must never be translated into a spot sell or an exit.
fn portfolio_direction_blocker(
    signal: &Signal,
    revision: Option<&strategy::PortfolioRevision>,
) -> Option<&'static str> {
    let strategy_id = signal.strategy.as_deref()?;
    let entry = revision?.entries.get(strategy_id)?;
    (entry.status == strategy::PortfolioEntryStatus::Enabled
        && entry.execution_mode == strategy::PortfolioExecutionMode::PaperLongOnly
        && signal.direction != "bullish")
        .then_some("active_portfolio_paper_long_only_rejects_non_bullish_entry")
}

fn select_cycle_signal<'a>(
    input: SignalSelectionInput<'a>,
) -> Result<CycleSignalSelection<'a>, CycleResult> {
    let SignalSelectionInput {
        fresh_directional,
        learning_thresholds,
        risk_appetite,
        now,
        active_portfolio_revision,
        ..
    } = input;
    let eligible_candidates = fresh_directional
        .iter()
        .copied()
        .filter(|signal| {
            portfolio_direction_blocker(signal, active_portfolio_revision).is_none()
                && signal.strategy_candidate
                && !is_live_scout_only_signal(signal)
                && passes_pullback_confirmation(signal)
                && signal
                    .strategy
                    .as_deref()
                    .and_then(Strategy::from_name)
                    .is_none_or(|strategy| {
                        !strategy.is_live_insight()
                            || has_accepted_live_worker_entry(signal, strategy, now)
                            || validated_strategy_evidence(signal)
                    })
                && signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("scout_parameter_probe"))
                    .and_then(serde_json::Value::as_bool)
                    != Some(true)
        })
        .collect::<Vec<_>>();
    let strongest_other = eligible_candidates
        .iter()
        .copied()
        .filter(|signal| {
            !signal
                .strategy
                .as_deref()
                .and_then(Strategy::from_name)
                .is_some_and(Strategy::is_live_insight)
        })
        .max_by(|a, b| a.strength.total_cmp(&b.strength));
    let best_live = eligible_candidates
        .iter()
        .copied()
        .filter(|signal| {
            signal
                .strategy
                .as_deref()
                .and_then(Strategy::from_name)
                .is_some_and(Strategy::is_live_insight)
        })
        .max_by(|a, b| {
            validated_scout_lower_bound(a)
                .total_cmp(&validated_scout_lower_bound(b))
                .then_with(|| a.strength.total_cmp(&b.strength))
        });
    let preferred = match (strongest_other, best_live) {
        (Some(other), Some(live)) if other.strength >= live.strength => Some(other),
        (Some(_), Some(live)) => Some(live),
        (Some(other), None) => Some(other),
        (None, Some(live)) => Some(live),
        (None, None) => None,
    };
    if let Some(signal) =
        preferred.filter(|signal| strict_strategy_entry_is_valid(signal, input.now))
    {
        return Ok(CycleSignalSelection {
            signal,
            exploratory: false,
            eligible_candidate_count: eligible_candidates
                .iter()
                .filter(|candidate| strict_strategy_entry_is_valid(candidate, input.now))
                .count(),
        });
    }
    let strength_qualified = fresh_directional
        .iter()
        .filter(|signal| {
            if portfolio_direction_blocker(signal, active_portfolio_revision).is_some() {
                return false;
            }
            if is_live_scout_only_signal(signal) || !passes_pullback_confirmation(signal) {
                return false;
            }
            let context = market_context(signal);
            let learned_floor = learning_thresholds
                .get(&context)
                .map(|thresholds| thresholds.strength_floor)
                .unwrap_or(MIN_STRENGTH);
            let floor = (learned_floor * risk_floor_scale(risk_appetite)).clamp(0.0, 1.0);
            let mixed_exploration = is_mixed_market_context(&context)
                && validated_strategy_evidence(signal)
                && signal.strength >= MIXED_EXPLORATION_STRENGTH * risk_floor_scale(risk_appetite);
            let validated_strategy = validated_strategy_evidence(signal)
                && signal.strength
                    >= VALIDATED_STRATEGY_STRENGTH_FLOOR * risk_floor_scale(risk_appetite);
            signal.strength.is_finite()
                && (signal.strength >= floor || mixed_exploration || validated_strategy)
        })
        .copied()
        .collect::<Vec<_>>();
    let validated_candidates = strength_qualified
        .iter()
        .copied()
        .filter(|signal| {
            strict_strategy_entry_is_valid(signal, input.now)
                && signal.strength.is_finite()
                && signal.strength
                    >= VALIDATED_STRATEGY_STRENGTH_FLOOR * risk_floor_scale(risk_appetite)
        })
        .collect::<Vec<_>>();
    if let Some(signal) = validated_candidates
        .iter()
        .copied()
        .max_by(|a, b| a.strength.total_cmp(&b.strength))
    {
        return Ok(CycleSignalSelection {
            signal,
            exploratory: false,
            eligible_candidate_count: validated_candidates.len(),
        });
    }
    let strict_candidates = strength_qualified
        .iter()
        .copied()
        .filter(|signal| {
            if is_mixed_market_context(&market_context(signal)) {
                return false;
            }
            if is_live_scout_only_signal(signal) {
                return false;
            }
            let requires_strict_certificate = signal.strategy_candidate
                || signal
                    .strategy
                    .as_deref()
                    .and_then(Strategy::from_name)
                    .is_some();
            (!requires_strict_certificate || strict_strategy_entry_is_valid(signal, input.now))
                && (signal.strategy.is_some() || signal.strategy_candidate)
        })
        .collect::<Vec<_>>();
    if let Some(signal) = strict_candidates
        .iter()
        .copied()
        .max_by(|a, b| a.strength.total_cmp(&b.strength))
    {
        return Ok(CycleSignalSelection {
            signal,
            exploratory: false,
            eligible_candidate_count: strict_candidates.len(),
        });
    }
    if !input.exploratory_execution_authorized {
        let strict_failure = fresh_directional
            .iter()
            .filter(|signal| signal.strategy_candidate || signal.strategy.is_some())
            .filter_map(|signal| {
                portfolio_direction_blocker(signal, active_portfolio_revision)
                    .map(str::to_owned)
                    .or_else(|| strict_strategy_entry_rejection(signal, input.now))
                    .map(|reason| (signal, reason))
            })
            .max_by(|(left, _), (right, _)| left.strength.total_cmp(&right.strength));
        let reason = match strict_failure {
            Some((signal, reason)) => format!(
                "strict_entry_rejected: strategy={} symbol={} reason={reason}; exploratory_execution_not_authorized",
                signal.strategy.as_deref().unwrap_or("unknown"),
                signal.symbol
            ),
            None => "exploratory_execution_not_authorized".to_owned(),
        };
        return Err(skipped(&reason));
    }
    let exploration_strength_floor = MIN_EXPLORATION_STRENGTH * risk_floor_scale(risk_appetite);
    let exploratory_candidates = fresh_directional
        .iter()
        .copied()
        .filter(|signal| {
            if portfolio_direction_blocker(signal, active_portfolio_revision).is_some() {
                return false;
            }
            // QEPR has its own exact-hash strict-paper adapter. It is never
            // eligible for exploratory allocation, even if that policy is
            // enabled for unrelated exploratory candidates.
            if signal.strategy.as_deref() == Some("qepr_candidate") {
                return false;
            }
            let context = market_context(signal);
            !is_live_scout_only_signal(signal)
                && passes_pullback_confirmation(signal)
                && signal.strength.is_finite()
                && signal.strength
                    >= if is_mixed_market_context(&context) {
                        MIXED_EXPLORATION_STRENGTH * risk_floor_scale(risk_appetite)
                    } else {
                        exploration_strength_floor
                    }
                && signal.score.is_finite()
                && signal.score.abs()
                    >= (learning_thresholds
                        .get(&context)
                        .map(|thresholds| thresholds.exploration_score_floor)
                        .unwrap_or(MIN_EXPLORATION_SCORE)
                        * risk_floor_scale(risk_appetite))
                    .max(0.0)
                && (!is_mixed_market_context(&context)
                    || validated_strategy_evidence(signal)
                    || (signal.strategy_candidate
                        && signal
                            .strategy
                            .as_deref()
                            .and_then(Strategy::from_name)
                            .is_some_and(|strategy| strategy.is_live_insight())))
        })
        .collect::<Vec<_>>();
    if let Some(signal) = exploratory_candidates.iter().copied().max_by(|a, b| {
        a.strategy_candidate
            .cmp(&b.strategy_candidate)
            .then_with(|| (a.strength * a.score.abs()).total_cmp(&(b.strength * b.score.abs())))
    }) {
        return Ok(CycleSignalSelection {
            signal,
            exploratory: true,
            eligible_candidate_count: exploratory_candidates.len(),
        });
    }
    let reason = format_no_tradeable_bias(&input, &[], &strength_qualified);
    Err(skipped(&reason))
}

struct PreparedSignals {
    signals: Vec<Signal>,
    inferred_direction_count: usize,
    neutral_direction_floor: f64,
}

#[cfg(test)]
mod signal_selection_behavior_tests {
    use super::*;

    static EMPTY_LEARNING_THRESHOLDS: std::sync::LazyLock<
        BTreeMap<String, strategy::ContextThresholds>,
    > = std::sync::LazyLock::new(BTreeMap::new);
    static EMPTY_POSITIONS: std::sync::LazyLock<BTreeMap<String, TraderPosition>> =
        std::sync::LazyLock::new(BTreeMap::new);

    fn signal(strength: f64, score: f64, strategy: Option<&str>, candidate: bool) -> Signal {
        Signal {
            range_location: None,
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength,
            timestamp: 100,
            stale: false,
            score,
            ranging_probability: None,
            components: SignalComponents {
                trend_5m_volatility_units: Some(2.0),
                ..SignalComponents::default()
            },
            strategy_candidate: candidate,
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

    fn input<'a>(
        dashboard: &'a Dashboard,
        signals: &'a [Signal],
        fresh: &'a [&'a Signal],
        risk: f64,
    ) -> SignalSelectionInput<'a> {
        SignalSelectionInput {
            dashboard,
            signals,
            fresh_directional: fresh,
            now: 100,
            inferred_direction_count: 0,
            neutral_direction_floor: 0.15,
            stale_signal_count: 0,
            stalest_signal_age_seconds: 0,
            stale_symbols: &[],
            non_directional_count: 0,
            position_blocked_count: 0,
            position_block_details: &[],
            risk_appetite: risk,
            learning_thresholds: &EMPTY_LEARNING_THRESHOLDS,
            open_positions: &EMPTY_POSITIONS,
            active_portfolio_revision: None,
            max_entries_per_auto_position: 3,
            exploratory_execution_authorized: true,
        }
    }

    #[test]
    fn paper_long_only_rejects_bearish_live_entries_before_strict_or_exploratory_selection() {
        let mut bearish = signal(0.9, -0.9, Some("live-momentum"), true);
        bearish.direction = "bearish".to_owned();
        let signals = [bearish.clone()];
        let fresh = [&signals[0]];
        let dashboard = dashboard();
        let revision = strategy::PortfolioRevision {
            schema_version: 1,
            revision_id: "test-long-only".to_owned(),
            revision: 1,
            created_at_ms: 1,
            provenance: "test".to_owned(),
            entries: BTreeMap::from([(
                "live-momentum".to_owned(),
                strategy::PortfolioEntry {
                    strategy_id: "live-momentum".to_owned(),
                    implementation_version: "1".to_owned(),
                    status: strategy::PortfolioEntryStatus::Enabled,
                    configuration_hash: Some("sha256:test".to_owned()),
                    parameters: serde_json::json!({}),
                    symbols: Vec::new(),
                    timeframe: None,
                    market_universe: None,
                    execution_mode: strategy::PortfolioExecutionMode::PaperLongOnly,
                    execution_destination: Some("paper_exchange".to_owned()),
                    allocation_pool_id: None,
                },
            )]),
        };
        let mut selection = input(&dashboard, &signals, &fresh, 50.0);
        selection.active_portfolio_revision = Some(&revision);
        selection.exploratory_execution_authorized = false;

        let result = match select_cycle_signal(selection) {
            Err(result) => result,
            Ok(_) => panic!(
                "bearish evaluator output must not enter either strict or exploratory allocation"
            ),
        };
        assert!(result
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("active_portfolio_paper_long_only_rejects_non_bullish_entry")));
        assert_eq!(
            portfolio_direction_blocker(&signals[0], Some(&revision)),
            Some("active_portfolio_paper_long_only_rejects_non_bullish_entry")
        );

        let mut bullish = signals[0].clone();
        bullish.direction = "bullish".to_owned();
        assert_eq!(portfolio_direction_blocker(&bullish, Some(&revision)), None);
    }

    fn dashboard() -> Dashboard {
        Dashboard {
            best: Vec::new(),
            markets: Arc::new(BTreeMap::new()),
            queued_at: None,
            queue_wait_ms: None,
        }
    }

    #[test]
    fn daily_strategy_candidates_take_priority_and_pullback_strategies_require_counter_momentum() {
        // This legacy strategy candidate has no full strict certificate, but
        // it must independently meet the configured exploratory score floor.
        let daily = signal(0.2, 0.4, Some("donchian-20-btc200"), true);
        let live = signal(0.9, 0.9, None, false);
        let signals = vec![daily.clone(), live.clone()];
        let fresh = vec![&daily, &live];
        let empty_dashboard = dashboard();
        let selected = select_cycle_signal(input(&empty_dashboard, &signals, &fresh, 50.0))
            .unwrap_or_else(|_| panic!("expected signal selection to succeed"));
        assert_eq!(selected.signal.symbol, "BTC-USDT");
        assert!(selected.signal.strategy_candidate);
        assert!(selected.exploratory);
        assert_eq!(selected.eligible_candidate_count, 2);

        let mut pullback = signal(0.9, 0.9, Some("live-order-book"), false);
        assert!(needs_pullback_confirmation(&pullback));
        pullback.components.momentum_10s_percent = Some(-0.1);
        assert!(!passes_pullback_confirmation(&pullback));
        pullback.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": { "minimum_counter_momentum_percent": 0.0 }
        }));
        assert!(passes_pullback_confirmation(&pullback));
        pullback.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": { "minimum_counter_momentum_percent": 0.02 }
        }));
        pullback.components.momentum_10s_percent = Some(-0.01);
        assert!(!passes_pullback_confirmation(&pullback));
        pullback.components.momentum_10s_percent = Some(-0.03);
        assert!(passes_pullback_confirmation(&pullback));
        pullback.direction = "neutral".into();
        assert!(!passes_pullback_confirmation(&pullback));
    }

    #[test]
    fn exploratory_fallback_is_suppressed_without_explicit_authorization() {
        let exploratory = signal(0.9, 0.9, None, false);
        let signals = vec![exploratory.clone()];
        let fresh = vec![&exploratory];
        let selection_dashboard = dashboard();
        let mut selection_input = input(&selection_dashboard, &signals, &fresh, 50.0);
        selection_input.exploratory_execution_authorized = false;
        let error = match select_cycle_signal(selection_input) {
            Ok(_) => panic!("exploration was not explicitly authorized"),
            Err(error) => error,
        };
        assert!(error
            .reason
            .as_deref()
            .unwrap_or_default()
            .contains("exploratory_execution_not_authorized"));
    }

    #[test]
    fn explicitly_authorized_exploration_is_independent_of_learning_state() {
        let exploratory = signal(0.9, 0.9, None, false);
        let signals = vec![exploratory.clone()];
        let fresh = vec![&exploratory];
        let selection_dashboard = dashboard();
        let mut selection_input = input(&selection_dashboard, &signals, &fresh, 50.0);
        selection_input.exploratory_execution_authorized = true;
        let selected = select_cycle_signal(selection_input)
            .unwrap_or_else(|_| panic!("explicit exploratory authorization should be honored"));
        assert!(selected.exploratory);
    }

    #[test]
    fn accepted_live_worker_entry_is_strict_without_learning_or_scout_evidence() {
        let mut approved = signal(0.8, 0.8, Some("live-momentum"), true);
        let parameters = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile_id = strategy::profile_id("BTC-USDT", "live-momentum", &parameters);
        let source_event_id = format!("insights-event:v1:sha256:{}", "a".repeat(64));
        let identity = strategy::LiveStrategyEventIdentity::from_source_event_id(&source_event_id);
        approved.strategy_decision = Some(serde_json::json!({
            "autotrader_strict_entry_authorization_version": 1,
            "live_worker_decision": "enter",
            "live_worker_strategy": "live-momentum",
            "live_worker_event_identity_version": identity.schema_version,
            "live_worker_event_id": identity.event_id,
            "live_worker_episode_id": identity.episode_id,
            "live_worker_source_event_id": source_event_id,
            "live_worker_profile_id": profile_id,
            "live_worker_parameter_hash": profile_id,
            "live_worker_profile_version": 1,
            "live_worker_symbol": "BTC-USDT",
            "live_worker_direction": approved.direction,
            "live_worker_event_time_ms": approved.timestamp,
            "autotrader_strict_entry_authorization_expires_at_ms": (approved.timestamp / 1_000 + 10) * 1_000,
            "learning_profile_id": profile_id,
            "learning_profile_symbol": "BTC-USDT",
            "learning_profile_version": 1,
            "autotrader_validated_entry_parameters": parameters.clone(),
            "strategy_parameters": parameters
        }));
        assert!(
            has_accepted_live_worker_entry(
                &approved,
                Strategy::LiveMomentum,
                approved.timestamp / 1_000
            ),
            "constructed accepted metadata should validate: {:?}",
            approved.strategy_decision
        );
        assert_eq!(
            strict_strategy_entry_rejection(&approved, approved.timestamp / 1_000),
            None
        );
        let signals = vec![approved.clone()];
        let fresh = vec![&approved];
        let selection_dashboard = dashboard();
        let mut selection_input = input(&selection_dashboard, &signals, &fresh, 50.0);
        selection_input.now = approved.timestamp / 1_000;
        selection_input.exploratory_execution_authorized = false;
        let selected = match select_cycle_signal(selection_input) {
            Ok(selected) => selected,
            Err(error) => panic!(
                "approved worker entry must stay strict: {}",
                error
                    .reason
                    .as_deref()
                    .unwrap_or("unknown selection failure")
            ),
        };
        assert!(!selected.exploratory);
        assert_eq!(selected.signal.strategy.as_deref(), Some("live-momentum"));
    }

    #[test]
    fn live_worker_entry_attestation_rejects_identity_profile_binding_and_expiry_mismatches() {
        let mut approved = signal(0.8, 0.8, Some("live-momentum"), true);
        let parameters = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile_id = strategy::profile_id("BTC-USDT", "live-momentum", &parameters);
        let source_event_id = format!("insights-event:v1:sha256:{}", "b".repeat(64));
        let identity = strategy::LiveStrategyEventIdentity::from_source_event_id(&source_event_id);
        approved.strategy_decision = Some(serde_json::json!({
            "autotrader_strict_entry_authorization_version": 1,
            "live_worker_decision": "enter",
            "live_worker_strategy": "live-momentum",
            "live_worker_event_identity_version": identity.schema_version,
            "live_worker_event_id": identity.event_id,
            "live_worker_episode_id": identity.episode_id,
            "live_worker_source_event_id": source_event_id,
            "live_worker_profile_id": profile_id,
            "live_worker_parameter_hash": profile_id,
            "live_worker_profile_version": 1,
            "live_worker_symbol": "BTC-USDT",
            "live_worker_direction": approved.direction,
            "live_worker_event_time_ms": approved.timestamp,
            "autotrader_strict_entry_authorization_expires_at_ms": approved.timestamp + 10_000,
            "learning_profile_id": profile_id,
            "learning_profile_symbol": "BTC-USDT",
            "learning_profile_version": 1,
            "autotrader_validated_entry_parameters": parameters.clone(),
            "strategy_parameters": parameters
        }));
        let now = approved.timestamp / 1_000;
        assert!(has_accepted_live_worker_entry(
            &approved,
            Strategy::LiveMomentum,
            now
        ));

        let mut mismatched_symbol = approved.clone();
        mismatched_symbol.symbol = "ETH-USDT".into();
        assert!(!has_accepted_live_worker_entry(
            &mismatched_symbol,
            Strategy::LiveMomentum,
            now
        ));

        let mut mismatched_direction = approved.clone();
        mismatched_direction.direction = if approved.direction == "bullish" {
            "bearish".into()
        } else {
            "bullish".into()
        };
        assert!(!has_accepted_live_worker_entry(
            &mismatched_direction,
            Strategy::LiveMomentum,
            now
        ));

        let mut mismatched_profile = approved.clone();
        mismatched_profile.strategy_decision.as_mut().unwrap()["live_worker_profile_id"] =
            serde_json::json!("other-profile");
        assert!(!has_accepted_live_worker_entry(
            &mismatched_profile,
            Strategy::LiveMomentum,
            now
        ));

        let mut stale = approved.clone();
        stale.strategy_decision.as_mut().unwrap()
            ["autotrader_strict_entry_authorization_expires_at_ms"] =
            serde_json::json!(now * 1_000);
        assert!(!has_accepted_live_worker_entry(
            &stale,
            Strategy::LiveMomentum,
            now
        ));

        let mut wrong_identity = approved.clone();
        wrong_identity.strategy_decision.as_mut().unwrap()["live_worker_event_id"] =
            serde_json::json!("strategy-insight:v1:another-event");
        assert!(!has_accepted_live_worker_entry(
            &wrong_identity,
            Strategy::LiveMomentum,
            now
        ));

        let mut missing_source = approved.clone();
        missing_source
            .strategy_decision
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("live_worker_source_event_id");
        assert!(!has_accepted_live_worker_entry(
            &missing_source,
            Strategy::LiveMomentum,
            now
        ));

        assert!(!has_accepted_live_worker_entry(
            &approved,
            Strategy::LiveVwapDislocation,
            now
        ));
        let mut observation_only = approved.clone();
        observation_only.strategy = Some("qepr_candidate".into());
        assert!(!has_accepted_live_worker_entry(
            &observation_only,
            Strategy::LiveMomentum,
            now
        ));
        approved.strategy_candidate = false;
        assert!(has_accepted_live_worker_entry(
            &approved,
            Strategy::LiveMomentum,
            now
        ));
    }

    #[test]
    fn missing_strict_entry_evidence_is_reported_before_exploration_authorization() {
        let mut missing = signal(0.8, 0.8, Some("live-momentum"), true);
        let parameters = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        missing.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": parameters
        }));
        let signals = vec![missing.clone()];
        let fresh = vec![&missing];
        let selection_dashboard = dashboard();
        let mut selection_input = input(&selection_dashboard, &signals, &fresh, 50.0);
        selection_input.exploratory_execution_authorized = false;
        let error = match select_cycle_signal(selection_input) {
            Ok(_) => panic!("missing strict evidence must remain blocked"),
            Err(error) => error,
        };
        let reason = error.reason.as_deref().unwrap_or_default();
        assert!(reason.contains("strict_entry_rejected"), "{reason}");
        assert!(reason.contains("walk_forward_missing"), "{reason}");
        assert!(
            reason.contains("exploratory_execution_not_authorized"),
            "{reason}"
        );
    }

    #[test]
    fn approved_strict_entry_remains_selectable_when_learning_is_off() {
        // Dated carry has a separate strict execution contract and no
        // Learning dependency; it is representative of an already-approved
        // strategy entry rather than an exploratory Scout candidate.
        let approved = signal(0.8, 0.8, Some("dated-futures-carry"), true);
        let signals = vec![approved.clone()];
        let fresh = vec![&approved];
        let selection_dashboard = dashboard();
        let mut selection_input = input(&selection_dashboard, &signals, &fresh, 50.0);
        selection_input.exploratory_execution_authorized = false;
        let selected = select_cycle_signal(selection_input)
            .unwrap_or_else(|_| panic!("strict approved strategy must remain selectable"));
        assert_eq!(
            selected.signal.strategy.as_deref(),
            Some("dated-futures-carry")
        );
        assert!(!selected.exploratory);
    }

    #[test]
    fn qepr_candidate_with_exact_strict_entry_evidence_reaches_normal_selection() {
        let mut configured = signal(0.9, 0.9, Some("qepr_candidate"), true);
        configured.strategy_decision = Some(serde_json::json!({
            "candidate_configuration_identity": {
                "candidateId":"DAY001",
                "configurationVersion":1,
                "contentHash":format!("sha256:{}", "a".repeat(64))
            },
            "configured_candidate_evaluation": {
                "timeframe":"1d",
                "evaluated_at_ms":100,
                "signal_close_time_ms":100,
                "entry_conditions_met":true,
                "regime_conditions_met":true
            },
            "qepr_strict_entry_evidence": {
                "schema_version":1,
                "selection_mode":"strict_paper",
                "portfolio_revision_id":"portfolio-r3-test",
                "candidate_configuration_identity": {
                    "candidateId":"DAY001",
                    "configurationVersion":1,
                    "contentHash":format!("sha256:{}", "a".repeat(64))
                },
                "source_candle_identity":"epoch:source-record",
                "paper_parity_gate_enabled":true,
                "completed_candle":true
            }
        }));
        assert_eq!(strict_strategy_entry_rejection(&configured, 100), None);

        let signals = vec![configured.clone()];
        let fresh = vec![&configured];
        let selection_dashboard = dashboard();
        let mut selection_input = input(&selection_dashboard, &signals, &fresh, 50.0);
        selection_input.exploratory_execution_authorized = false;
        let selected = select_cycle_signal(selection_input).unwrap_or_else(|_| {
            panic!("authenticated strict QEPR evidence must reach normal selection")
        });
        assert!(!selected.exploratory);
        assert_eq!(selected.signal.strategy.as_deref(), Some("qepr_candidate"));

        let mut missing_revision = configured.clone();
        missing_revision.strategy_decision.as_mut().unwrap()
            ["qepr_strict_entry_evidence"]
            .as_object_mut()
            .unwrap()
            .remove("portfolio_revision_id");
        assert_eq!(
            strict_strategy_entry_rejection(&missing_revision, 100).as_deref(),
            Some("qepr_strict_entry_evidence_missing_or_invalid")
        );

        let mut observation_only = configured.clone();
        observation_only.strategy_decision.as_mut().unwrap()["qepr_strict_entry_evidence"]
            ["paper_parity_gate_enabled"] = serde_json::Value::Bool(false);
        assert_eq!(
            strict_strategy_entry_rejection(&observation_only, 100).as_deref(),
            Some("qepr_strict_entry_evidence_missing_or_invalid")
        );
        let observation_signals = vec![observation_only.clone()];
        let observation_fresh = vec![&observation_only];
        let mut exploratory_input = input(
            &selection_dashboard,
            &observation_signals,
            &observation_fresh,
            50.0,
        );
        exploratory_input.exploratory_execution_authorized = true;
        assert!(select_cycle_signal(exploratory_input).is_err());

        let mut malformed = configured.clone();
        malformed.strategy_decision.as_mut().unwrap()["candidate_configuration_identity"] = serde_json::json!({
            "candidateId":"DAY001",
            "configurationVersion":1,
            "contentHash":"not-a-hash"
        });
        let malformed_signals = vec![malformed.clone()];
        let malformed_fresh = vec![&malformed];
        assert!(select_cycle_signal(input(
            &selection_dashboard,
            &malformed_signals,
            &malformed_fresh,
            50.0,
        ))
        .is_err());
    }

    #[test]
    fn selection_reports_the_exact_count_of_eligible_candidates() {
        let first = signal(0.8, 0.4, Some("donchian-20-btc200"), true);
        let second = signal(0.8, 0.6, Some("trend-50-200"), true);
        let signals = vec![first.clone(), second.clone()];
        let fresh = vec![&first, &second];
        let selection_dashboard = dashboard();
        let result = select_cycle_signal(input(&selection_dashboard, &signals, &fresh, 50.0))
            .unwrap_or_else(|_| panic!("both source candidates are eligible"));

        assert_eq!(result.signal.strategy.as_deref(), Some("trend-50-200"));
        assert_eq!(result.eligible_candidate_count, 2);
        assert!(result.exploratory);
    }

    #[test]
    fn generic_signal_walk_forward_is_not_an_entry_evidence_source() {
        let strict = signal(0.9, 0.9, None, false);
        let signals = vec![strict.clone()];
        let fresh = vec![&strict];
        let strict_dashboard = dashboard();
        let selected = select_cycle_signal(input(&strict_dashboard, &signals, &fresh, 50.0))
            .unwrap_or_else(|_| panic!("expected signal selection to succeed"));
        assert_eq!(selected.signal.symbol, strict.symbol);
        assert!(selected.exploratory);
        assert_eq!(selected.eligible_candidate_count, 1);

        let unvalidated = signal(0.9, 0.9, None, false);
        let unvalidated_signals = vec![unvalidated.clone()];
        let unvalidated_fresh = vec![&unvalidated];
        let empty_dashboard = dashboard();
        let selected = select_cycle_signal(input(
            &empty_dashboard,
            &unvalidated_signals,
            &unvalidated_fresh,
            50.0,
        ))
        .unwrap_or_else(|_| panic!("eligible paper exploration should be selected"));
        assert_eq!(selected.signal.symbol, unvalidated.symbol);
        assert!(selected.exploratory);
        assert_eq!(selected.eligible_candidate_count, 1);

        let weak = signal(0.9, 0.29, None, false);
        let weak_signals = vec![weak.clone()];
        let weak_fresh = vec![&weak];
        assert!(
            select_cycle_signal(input(&empty_dashboard, &weak_signals, &weak_fresh, 50.0,))
                .is_err()
        );
    }

    #[test]
    fn strategy_attributed_signal_does_not_need_generic_signal_walk_forward() {
        let strategy_signal = signal(0.9, 0.9, Some("live-momentum"), false);
        let signals = vec![strategy_signal.clone()];
        let fresh = vec![&strategy_signal];
        let no_strategy_evidence = dashboard();

        let selected = select_cycle_signal(input(&no_strategy_evidence, &signals, &fresh, 50.0));

        let selected = selected
            .unwrap_or_else(|_| panic!("generic signal evidence must not veto a named strategy"));
        assert_eq!(selected.signal.strategy.as_deref(), Some("live-momentum"));
    }

    #[test]
    fn mixed_context_accepts_profile_validated_strategy_at_its_floor() {
        let mut mixed = signal(0.26, 0.9, Some("live-momentum"), false);
        mixed.components.trend_5m_volatility_units = None;
        let attributed_evidence = serde_json::json!({
            "strategy_parameters": {
                "scout_minimum_walk_forward_samples": 3.0,
                "scout_maximum_evidence_age_seconds": 86400.0
            },
            "strategy_walk_forward": {
                "sampleCount": 7, "effectiveSampleSize": 7.0,
                "positiveNetRate": 0.0, "averageNetReturnPercent": -0.5,
                "expectancyCiLowPercent": 0.01, "lastSampleTimestampMs": 99
            }
        });
        let signals = vec![mixed.clone()];
        let fresh = vec![&mixed];
        let no_evidence = dashboard();
        assert!(select_cycle_signal(input(&no_evidence, &signals, &fresh, 50.0)).is_err());
        mixed.strategy_decision = Some(attributed_evidence);
        let signals = vec![mixed.clone()];
        let fresh = vec![&mixed];

        let selected = select_cycle_signal(input(&no_evidence, &signals, &fresh, 50.0))
            .unwrap_or_else(|_| panic!("positive mixed evidence should permit exploration"));
        assert_eq!(selected.signal.symbol, mixed.symbol);
        assert!(selected.exploratory);
        assert_eq!(selected.eligible_candidate_count, 1);
    }

    #[test]
    fn validated_named_strategy_can_use_a_lower_profile_floor() {
        let mut candidate = signal(0.26, 0.9, Some("live-momentum"), false);
        candidate.ranging_probability = Some(0.9);
        candidate.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": {
                "scout_minimum_walk_forward_samples": 3.0,
                "scout_maximum_evidence_age_seconds": 86400.0
            },
            "strategy_walk_forward": {
                "sampleCount": 7,
                "effectiveSampleSize": 7.0,
                "positiveNetRate": 0.0,
                "averageNetReturnPercent": -0.5,
                "expectancyCiLowPercent": 0.01,
                "lastSampleTimestampMs": 99
            }
        }));
        let signals = vec![candidate.clone()];
        let fresh = vec![&candidate];
        let dashboard = dashboard();
        let selected = select_cycle_signal(input(&dashboard, &signals, &fresh, 50.0))
            .unwrap_or_else(|_| panic!("validated strategy should pass its relaxed profile floor"));
        assert_eq!(selected.signal.symbol, candidate.symbol);
        assert!(selected.exploratory);
        assert_eq!(selected.eligible_candidate_count, 1);
    }
}
