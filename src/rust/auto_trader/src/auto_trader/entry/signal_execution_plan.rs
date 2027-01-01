fn recent_net_pnl_edge(outcomes: &LearningStats) -> Option<f64> {
    if outcomes.recent_trade_pnls.is_empty() {
        return None;
    }
    let now_ms = current_time_ms();
    let (net, gross, effective_samples) = outcomes.recent_trade_pnls.iter().fold(
        (0.0, 0.0, 0.0),
        |(net, gross, samples), (timestamp, pnl)| {
            let age_ms = now_ms.saturating_sub(*timestamp);
            let weight = 0.5_f64.powf(age_ms as f64 / LEARNING_HALF_LIFE_MS as f64);
            (
                net + pnl * weight,
                gross + pnl.abs() * weight,
                samples + weight,
            )
        },
    );
    if gross <= 1e-12 {
        return Some(0.0);
    }
    let confidence = effective_samples / (effective_samples + 2.0);
    Some((net / gross * confidence).clamp(-1.0, 1.0))
}

fn effective_entry_stop(strategy: Option<Strategy>, stop: f64, volatility: Option<f64>) -> f64 {
    if strategy.is_some_and(|kind| !kind.is_live_insight()) {
        stop
    } else {
        volatility_adjusted_stop_loss_percent(stop, volatility)
    }
}

fn learned_strategy_size_multiplier(outcomes: &LearningStats) -> f64 {
    if outcomes.samples == 0 || outcomes.positive > outcomes.samples {
        return 1.0;
    }
    let edge = recent_net_pnl_edge(outcomes)
        .unwrap_or_else(|| confident_win_rate_edge(outcomes.positive, outcomes.samples));
    // Net outcomes include allocated fees. This reduces size for frequent-small-
    // win strategies whose larger losses make the recent book unprofitable.
    let target = if edge < 0.0 {
        1.0 + edge * (1.0 - POOR_STRATEGY_SIZE_MULTIPLIER)
    } else {
        1.0 + edge * (MAX_LEARNED_STRATEGY_SIZE_MULTIPLIER - 1.0)
    };
    target.clamp(
        POOR_STRATEGY_SIZE_MULTIPLIER,
        MAX_LEARNED_STRATEGY_SIZE_MULTIPLIER,
    )
}

/// A continuous multiplier for paper exploration. Realized profile-context
/// returns are already net of execution costs, so the return distribution is
/// the single source for win rate, average win/loss, profit factor, and net
/// expectancy; those correlated summaries are not added together as separate
/// rewards. Loss-side evidence remains binding as it ages, while positive
/// evidence earns a larger multiplier only while it remains fresh.
fn partition_daily_returns(daily_returns: &[f64]) -> (Vec<&f64>, Vec<&f64>) {
    let mut wins = Vec::new();
    let mut losses = Vec::new();
    for value in daily_returns {
        if *value > 0.0 {
            wins.push(value);
        } else if *value < 0.0 {
            losses.push(value);
        }
    }
    (wins, losses)
}

fn progressive_exploration_size_multiplier(
    signal: &Signal,
    settings: &impl EntryDecisionSettings,
    now_ms: u64,
) -> f64 {
    let settings = settings.entry_settings();
    let baseline = MIN_SIGNAL_STRENGTH_SIZE_MULTIPLIER;
    let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
        return baseline;
    };
    let parameters = signal_strategy_parameters(signal);
    let profile_id = strategy::profile_id(&signal.symbol, strategy.as_str(), &parameters);
    let context_key = format!("{profile_id}|{}", market_context(signal));
    let mut returns = settings
        .recent_profile_context_returns
        .get(&context_key)
        .into_iter()
        .flatten()
        .filter_map(|(timestamp, value)| {
            (*timestamp <= signal.timestamp
                && *timestamp <= now_ms
                && value.is_finite()
                && *value >= -100.0)
                .then_some((*timestamp, *value))
        })
        .collect::<Vec<_>>();
    returns.sort_unstable_by_key(|(timestamp, _)| std::cmp::Reverse(*timestamp));
    returns.truncate(64);
    if !returns.is_empty() {
        let mut daily = BTreeMap::<u64, Vec<f64>>::new();
        for (timestamp, value) in returns {
            daily.entry(timestamp / 86_400_000).or_default().push(value);
        }
        let daily_returns = daily
            .into_values()
            .map(|values| values.iter().sum::<f64>() / values.len() as f64)
            .collect::<Vec<_>>();
        if daily_returns.iter().any(|value| !value.is_finite()) {
            return 0.0;
        }
        let (wins, losses) = partition_daily_returns(&daily_returns);
        let positive_count = wins.len();
        let win_rate = positive_count as f64 / daily_returns.len() as f64;
        let average_win = if wins.is_empty() {
            0.0
        } else {
            wins.iter().map(|value| **value).sum::<f64>() / wins.len() as f64
        };
        let average_loss = if losses.is_empty() {
            0.0
        } else {
            -losses.iter().map(|value| **value).sum::<f64>() / losses.len() as f64
        };
        let gross_wins = wins.iter().map(|value| **value).sum::<f64>();
        let gross_losses = losses.iter().map(|value| value.abs()).sum::<f64>();
        let profit_factor = if gross_losses > 0.0 {
            gross_wins / gross_losses
        } else if gross_wins > 0.0 {
            f64::INFINITY
        } else {
            0.0
        };
        // This identity is the one net expectancy estimate; win rate,
        // average win/loss, and profit factor are diagnostics of the same
        // samples and must not be counted as independent evidence.
        let net_expectancy = win_rate * average_win - (1.0 - win_rate) * average_loss;
        if !net_expectancy.is_finite()
            || (!profit_factor.is_finite() && gross_losses > 0.0)
            || (net_expectancy > 0.0 && profit_factor < 1.0)
            || (net_expectancy < 0.0 && profit_factor > 1.0)
        {
            return 0.0;
        }
        let mean = daily_returns.iter().sum::<f64>() / daily_returns.len() as f64;
        let variance = daily_returns
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / daily_returns.len() as f64;
        let standard_error = (variance / daily_returns.len() as f64).sqrt();
        let uncertainty_adjusted_edge = net_expectancy - 1.645 * standard_error;
        let mut equity = 1.0_f64;
        let mut peak = equity;
        let mut drawdown = 0.0_f64;
        for daily_return in &daily_returns {
            equity *= (1.0 + daily_return / 100.0).max(0.0);
            peak = peak.max(equity);
            if peak > 0.0 {
                drawdown = drawdown.max((peak - equity) / peak * 100.0);
            }
        }
        let downside = average_loss.max(drawdown);
        let risk_scale = (downside + standard_error).max(0.01);
        let confidence = daily_returns.len() as f64 / (daily_returns.len() as f64 + 2.0);
        let freshness = returns_freshness(
            signal,
            signal.timestamp,
            returns_latest_timestamp(&settings, &context_key, signal.timestamp),
        );
        let edge_scale = if uncertainty_adjusted_edge > 0.0 {
            baseline
                + (1.0 - baseline)
                    * (uncertainty_adjusted_edge / risk_scale * confidence * freshness)
                        .clamp(0.0, 1.0)
        } else {
            // Negative evidence remains binding as it ages; downtime cannot
            // decay a losing profile back into a larger cold-start allocation.
            baseline * (1.0 + uncertainty_adjusted_edge / risk_scale).clamp(0.0, 1.0)
        };
        return apply_execution_quality(edge_scale, signal, &settings);
    }

    // A source-backed exact-profile Learning row can support a continuous
    // increase before a complete walk-forward certificate exists. Incomplete
    // history, cost, or search coverage and invalid chronology never improve
    // sizing; they leave ordinary bounded cold-start exploration available.
    let Some(evidence_value) = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_walk_forward"))
    else {
        return apply_execution_quality(baseline, signal, &settings);
    };
    let Ok(evidence) =
        serde_json::from_value::<strategy::StrategyWalkForwardEvidence>(evidence_value.clone())
    else {
        return apply_execution_quality(baseline, signal, &settings);
    };
    if !matches!(
        evidence.evidence_scope,
        strategy::StrategyWalkForwardEvidenceScope::ExactProfileUnconditioned
            | strategy::StrategyWalkForwardEvidenceScope::ExactProfileRegime
    ) || evidence.history_coverage != strategy::StrategyWalkForwardCoverage::Complete
        || evidence.cost_coverage != strategy::StrategyWalkForwardCoverage::Complete
        || evidence.search_family_coverage != strategy::StrategyWalkForwardCoverage::Complete
        || evidence.sample_count == 0
        || evidence.window_count == 0
        || evidence.last_sample_timestamp_ms == 0
        || evidence.last_sample_timestamp_ms >= signal.timestamp
        || evidence.last_sample_timestamp_ms > now_ms
    {
        return apply_execution_quality(baseline, signal, &settings);
    }
    if let Some(lineage) = evidence.validation_lineage.as_ref() {
        let direction = if signal.direction == "bullish" {
            "long"
        } else {
            "short"
        };
        if lineage.profile_id.as_deref() != Some(profile_id.as_str())
            || lineage.profile_version
                != signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("learning_profile_version"))
                    .and_then(serde_json::Value::as_u64)
            || lineage.market_regime != signal.market_regime
            || lineage.direction.as_deref() != Some(direction)
        {
            return apply_execution_quality(baseline, signal, &settings);
        }
    }
    let (Some(net_edge), Some(effective_n), Some(positive_rate)) = (
        evidence.average_net_return_percent,
        evidence.effective_sample_size,
        evidence.positive_net_rate,
    ) else {
        return apply_execution_quality(baseline, signal, &settings);
    };
    if !net_edge.is_finite()
        || !effective_n.is_finite()
        || effective_n <= 0.0
        || effective_n > evidence.sample_count as f64
        || !positive_rate.is_finite()
        || !(0.0..=1.0).contains(&positive_rate)
    {
        return apply_execution_quality(baseline, signal, &settings);
    }
    let interval_width = match (
        evidence.expectancy_ci_low_percent,
        evidence.expectancy_ci_high_percent,
    ) {
        (Some(low), Some(high)) if low.is_finite() && high.is_finite() && low <= high => high - low,
        _ => return apply_execution_quality(baseline, signal, &settings),
    };
    let downside = evidence
        .downside_loss_percent
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(0.0);
    let drawdown = evidence
        .max_drawdown_percent
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(0.0);
    let risk_scale = (downside + drawdown + interval_width / 3.29).max(0.01);
    let freshness = returns_freshness(signal, signal.timestamp, evidence.last_sample_timestamp_ms);
    let confidence = (effective_n / (effective_n + 2.0) * evidence.window_count as f64
        / (evidence.window_count as f64 + 2.0))
        .sqrt()
        * freshness;
    let multiplier = if net_edge > 0.0 {
        baseline + (1.0 - baseline) * (net_edge / risk_scale * confidence).clamp(0.0, 1.0)
    } else {
        baseline * (1.0 + net_edge / risk_scale).clamp(0.0, 1.0)
    };
    apply_execution_quality(multiplier, signal, &settings)
}

fn returns_latest_timestamp(
    settings: &impl EntryDecisionSettings,
    context_key: &str,
    as_of_ms: u64,
) -> u64 {
    let settings = settings.entry_settings();
    settings
        .recent_profile_context_returns
        .get(context_key)
        .into_iter()
        .flatten()
        .filter(|(timestamp, value)| {
            *timestamp <= as_of_ms && value.is_finite() && *value >= -100.0
        })
        .map(|(timestamp, _)| *timestamp)
        .max()
        .unwrap_or_default()
}

fn returns_freshness(signal: &Signal, as_of_ms: u64, latest_ms: u64) -> f64 {
    if latest_ms == 0 || latest_ms > as_of_ms {
        return 0.0;
    }
    let age_ms = as_of_ms.saturating_sub(latest_ms);
    let maximum_age_ms = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("strategy_parameters"))
        .and_then(serde_json::Value::as_object)
        .and_then(|parameters| {
            parameters.get(StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds.as_str())
        })
        .and_then(serde_json::Value::as_f64)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map(|seconds| (seconds * 1_000.0) as u64)
        .unwrap_or(24 * 60 * 60 * 1_000);
    if maximum_age_ms == 0 {
        return 0.0;
    }
    0.5_f64.powf(age_ms as f64 / maximum_age_ms as f64)
}

fn apply_execution_quality(
    multiplier: f64,
    signal: &Signal,
    settings: &impl EntryDecisionSettings,
) -> f64 {
    let settings = settings.entry_settings();
    let prefix = format!("{}:exec:", market_context(signal));
    let (samples, fills) = settings
        .learned_execution_stats
        .iter()
        .filter(|(key, stat)| {
            key.starts_with(&prefix) && stat.samples > 0 && stat.filled_samples <= stat.samples
        })
        .fold((0_u64, 0_u64), |(samples, fills), (_, stat)| {
            (
                samples.saturating_add(stat.samples as u64),
                fills.saturating_add(stat.filled_samples as u64),
            )
        });
    if samples == 0 {
        return multiplier.clamp(0.0, 1.0);
    }
    // Uniform Beta prior: execution observations progressively inform the
    // reliability factor without a sample-count tier.
    let fill_quality = (fills as f64 + 1.0) / (samples as f64 + 2.0);
    (multiplier * fill_quality).clamp(0.0, 1.0)
}

fn signal_confidence_size_multiplier(signal: &Signal) -> f64 {
    let strength = if signal.strength.is_finite() {
        signal.strength.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let directionally_aligned_score = if signal.score.is_finite()
        && ((signal.direction == "bullish" && signal.score >= 0.0)
            || (signal.direction == "bearish" && signal.score <= 0.0))
    {
        signal.score.abs().clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Signal strength and score capture the setup itself. Market-state
    // confidence adds case-specific context when the classifier has evidence;
    // it must not replace the signal's own confidence.
    let signal_confidence = (strength * directionally_aligned_score).sqrt();
    let confidence = signal
        .market_state
        .as_ref()
        .map(|state| {
            let state_confidence = if state.confidence.is_finite() {
                state.confidence.clamp(0.0, 1.0)
            } else {
                0.0
            };
            0.75 * signal_confidence + 0.25 * state_confidence
        })
        .unwrap_or(signal_confidence);
    MIN_SIGNAL_STRENGTH_SIZE_MULTIPLIER
        + (MAX_SIGNAL_STRENGTH_SIZE_MULTIPLIER - MIN_SIGNAL_STRENGTH_SIZE_MULTIPLIER) * confidence
}

fn directional_budget_confidence(signal: &Signal) -> f64 {
    let strength = if signal.strength.is_finite() {
        signal.strength.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let directionally_aligned_score = if signal.score.is_finite()
        && ((signal.direction == "bullish" && signal.score > 0.0)
            || (signal.direction == "bearish" && signal.score < 0.0))
    {
        signal.score.abs().clamp(0.0, 1.0)
    } else {
        0.0
    };
    let setup_confidence = (strength * directionally_aligned_score).sqrt();
    if setup_confidence <= 0.0 {
        return 0.0;
    }
    let confidence = signal
        .market_state
        .as_ref()
        .map(|state| {
            let state_confidence = if state.confidence.is_finite() {
                state.confidence.clamp(0.0, 1.0)
            } else {
                0.0
            };
            0.75 * setup_confidence + 0.25 * state_confidence
        })
        .unwrap_or(setup_confidence);
    if confidence.is_finite() {
        confidence.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn strategy_learning_stats_across_symbols(
    settings: &impl EntryDecisionSettings,
    strategy: Strategy,
) -> LearningStats {
    let settings = settings.entry_settings();
    settings
        .learned_profiles
        .values()
        .filter(|profile| profile.strategy == strategy.as_str())
        .fold(LearningStats::default(), |mut total, profile| {
            total.samples = total.samples.saturating_add(profile.learning_samples);
            total.positive = total.positive.saturating_add(profile.positive_samples);
            total.realized_pnl += profile.realized_pnl;
            total
        })
}

fn daily_shared_pool_ceiling(settings: &impl EntryDecisionSettings, strategy: &str) -> f64 {
    let settings = settings.entry_settings();
    let Some(kind) = Strategy::from_name(strategy)
        .filter(|kind| !kind.is_live_insight() && !kind.is_dated_carry())
    else {
        return 0.0;
    };
    if !settings.active_portfolio_revision.is_some_and(|revision| {
        revision.entries.get(kind.as_str()).is_some_and(|entry| {
            entry.status == strategy::PortfolioEntryStatus::Enabled
        })
    }) {
        return 0.0;
    }
    settings.daily_notional_limit
        * settings
            .learned_strategy_size_multipliers
            .get(kind.as_str())
            .copied()
            .unwrap_or(1.0)
}

fn paper_learning_exploration_active(settings: &impl EntryDecisionSettings, now_ms: u64) -> bool {
    let settings = settings.entry_settings();
    now_ms < settings.paper_learning_exploration_until_ms
}

fn intraday_strategy_size_multiplier(
    settings: &impl EntryDecisionSettings,
    strategy: Strategy,
    now_ms: u64,
) -> f64 {
    let settings = settings.entry_settings();
    if strategy.is_live_insight() {
        // Live strategies use symbol/direction risk at the entry, while strict
        // promotion still requires validated Scout evidence.
        return if paper_learning_exploration_active(&settings, now_ms) {
            0.20
        } else {
            1.0
        };
    }
    settings
        .learned_strategy_size_multipliers
        .get(strategy.as_str())
        .copied()
        .unwrap_or(1.0)
        .min(1.0)
}

fn learned_strategy_entry_paused(
    settings: &impl EntryDecisionSettings,
    strategy: Strategy,
    now_ms: u64,
) -> bool {
    let settings = settings.entry_settings();
    if strategy.is_live_insight() {
        return false;
    }
    if strategy.is_live_insight() && paper_learning_exploration_active(&settings, now_ms) {
        return false;
    }
    settings
        .learned_strategy_size_multipliers
        .get(strategy.as_str())
        .is_some_and(|multiplier| multiplier.is_finite() && *multiplier <= 0.0)
}

fn is_portfolio_rebalance_signal(signal: &Signal, strategy: Option<Strategy>) -> bool {
    strategy == Some(Strategy::RiskAdjustedTrendPortfolio)
        && signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("portfolio_rebalance_delta_usd"))
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|delta| delta.is_finite() && delta > 0.0)
}

fn learned_pause_block_reason(
    settings: &impl EntryDecisionSettings,
    strategy: Option<Strategy>,
    signal: &Signal,
    is_portfolio_rebalance: bool,
    direction: &str,
    now_ms: u64,
) -> Option<String> {
    let settings = settings.entry_settings();
    if is_portfolio_rebalance && direction == "bearish" {
        return None;
    }
    let kind = strategy?;
    if !learned_strategy_entry_paused(&settings, kind, now_ms) {
        return None;
    }
    validated_strategy_entry_edge_at(signal, kind, now_ms).err()
}

fn validated_strategy_entry_edge_at(
    signal: &Signal,
    strategy: Strategy,
    now_ms: u64,
) -> Result<f64, String> {
    let parameters = signal_strategy_parameters(signal);
    let input = StrategySignal::entry(signal, &parameters);
    let (minimum, maximum_age_seconds) = strategy_scout_entry_limits(&parameters, strategy)?;
    let evidence = input.walk_forward_evidence.ok_or_else(|| {
        crate::service_log!(
            "INFO",
            "Walk-forward missing trace: strategy={} strategy_candidate={} daily_cold_start={} parameter_probe={} rule_evidence_available={} rule_evidence_eligible={} selection_mode={}",
            strategy.as_str(),
            signal.strategy_candidate,
            is_daily_cold_start_exploration_candidate(signal),
            is_daily_parameter_exploration_probe(signal),
            daily_cold_start_exploration_checks(signal).0,
            daily_cold_start_exploration_checks(signal).1,
            signal
                .entry_gate
                .as_ref()
                .and_then(|gate| gate.get("selection_mode"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("missing"),
        );
        "walk_forward_missing: no prior Scout outcomes match this strategy, symbol, and parameter profile".to_owned()
    })?;
    if signal.timestamp > now_ms {
        return Err(format!(
            "walk_forward_signal_in_future: signal {} is after current time {}",
            signal.timestamp, now_ms
        ));
    }
    if evidence.last_sample_timestamp_ms >= signal.timestamp {
        return Err(format!(
            "walk_forward_not_point_in_time: latest evidence {} is not before signal {}",
            evidence.last_sample_timestamp_ms, signal.timestamp
        ));
    }
    if evidence.last_sample_timestamp_ms > now_ms {
        return Err(format!(
            "walk_forward_evidence_in_future: evidence {} is after current time {}",
            evidence.last_sample_timestamp_ms, now_ms
        ));
    }
    let age_ms = now_ms - evidence.last_sample_timestamp_ms;
    if age_ms > maximum_age_seconds.saturating_mul(1_000) {
        return Err(format!(
            "walk_forward_stale: evidence is {}s old; maximum is {}s",
            age_ms / 1_000,
            maximum_age_seconds
        ));
    }
    if evidence.sample_count < minimum {
        return Err(format!(
            "walk_forward_insufficient_samples: {} outcomes; requires at least {}",
            evidence.sample_count, minimum
        ));
    }
    if evidence.history_coverage != strategy::StrategyWalkForwardCoverage::Complete {
        return Err("walk_forward_history_coverage_incomplete_or_unknown".to_owned());
    }
    if evidence.cost_coverage != strategy::StrategyWalkForwardCoverage::Complete {
        return Err("walk_forward_cost_coverage_incomplete_or_unknown".to_owned());
    }
    if evidence.search_family_coverage != strategy::StrategyWalkForwardCoverage::Complete {
        return Err("walk_forward_search_family_coverage_incomplete_or_unknown".to_owned());
    }
    if evidence.final_holdout_status != strategy::StrategyWalkForwardValidationStatus::Validated {
        return Err("walk_forward_final_holdout_not_validated".to_owned());
    }
    validate_walk_forward_validation_lineage(&evidence, signal.timestamp)?;
    validate_walk_forward_decision_context(&evidence, signal)?;
    if evidence.independence_status != strategy::StrategyWalkForwardValidationStatus::Validated {
        return Err("walk_forward_independence_not_validated".to_owned());
    }
    if evidence.evidence_contract_version < 3 {
        return Err("walk_forward_independence_contract_unsupported".to_owned());
    }
    if !matches!(
        evidence.evidence_scope,
        strategy::StrategyWalkForwardEvidenceScope::ExactProfileUnconditioned
            | strategy::StrategyWalkForwardEvidenceScope::ExactProfileRegime
    ) {
        return Err("walk_forward_evidence_not_exact_profile".to_owned());
    }
    let (expected_profile_id, expected_profile_version) =
        expected_walk_forward_profile_identity(signal, strategy, &parameters)?;
    validate_walk_forward_profile_binding(
        &evidence,
        &expected_profile_id,
        expected_profile_version,
    )?;
    let effective_samples = evidence
        .effective_sample_size
        .unwrap_or(evidence.sample_count as f64);
    if !effective_samples.is_finite() || effective_samples < minimum as f64 {
        return Err(format!(
            "walk_forward_insufficient_effective_samples: {} outcomes, effective n {:.1}; requires at least {}",
            evidence.sample_count, effective_samples, minimum
        ));
    }
    let lower_bound = evidence
        .expectancy_ci_low_percent
        .filter(|value| value.is_finite())
        .ok_or_else(|| {
            format!(
                "walk_forward_interval_unavailable: {} outcomes have no valid expectancy lower bound",
                evidence.sample_count
            )
        })?;
    if lower_bound <= 0.0 {
        return Err(format!(
            "walk_forward_expectancy_not_proven: lower 95% confidence bound {:.3}% requires > 0.000% (n={}, effective n={:.1})",
            lower_bound, evidence.sample_count, effective_samples
        ));
    }
    Ok(lower_bound)
}

fn expected_walk_forward_profile_identity(
    signal: &Signal,
    strategy: Strategy,
    parameters: &BTreeMap<String, f64>,
) -> Result<(String, u64), String> {
    let decision = signal.strategy_decision.as_ref();
    let profile_symbol = decision
        .and_then(|decision| decision.get("learning_profile_symbol"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&signal.symbol);
    let profile_id = decision
        .and_then(|decision| decision.get("learning_profile_id"))
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "walk_forward_signal_profile_id_missing".to_owned())?;
    let expected_profile_id = strategy::profile_id(profile_symbol, strategy.as_str(), parameters);
    if profile_id != expected_profile_id.as_str() {
        return Err("walk_forward_signal_profile_id_mismatch".to_owned());
    }
    let profile_version = decision
        .and_then(|decision| decision.get("learning_profile_version"))
        .or_else(|| decision.and_then(|decision| decision.get("live_worker_profile_version")))
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "walk_forward_signal_profile_version_missing".to_owned())?;
    Ok((expected_profile_id, profile_version))
}

fn validate_walk_forward_profile_binding(
    evidence: &strategy::StrategyWalkForwardEvidence,
    expected_profile_id: &str,
    expected_profile_version: u64,
) -> Result<(), String> {
    let lineage = evidence
        .validation_lineage
        .as_ref()
        .ok_or_else(|| "walk_forward_final_holdout_lineage_missing".to_owned())?;
    let profile_id = lineage
        .profile_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| "walk_forward_certificate_profile_id_missing".to_owned())?;
    if profile_id != expected_profile_id {
        return Err("walk_forward_certificate_profile_id_mismatch".to_owned());
    }
    let profile_version = lineage
        .profile_version
        .ok_or_else(|| "walk_forward_certificate_profile_version_missing".to_owned())?;
    if profile_version != expected_profile_version {
        return Err("walk_forward_certificate_profile_version_mismatch".to_owned());
    }
    Ok(())
}

fn validate_walk_forward_validation_lineage(
    evidence: &strategy::StrategyWalkForwardEvidence,
    signal_timestamp_ms: u64,
) -> Result<(), String> {
    if evidence.estimator != strategy::StrategyWalkForwardEstimator::RollingOriginPortfolio {
        return Err("walk_forward_estimator_not_approved".to_owned());
    }
    if evidence.oos_fold_count == 0 {
        return Err("walk_forward_oos_folds_unavailable".to_owned());
    }
    let cutoff = evidence
        .point_in_time_cutoff_timestamp_ms
        .ok_or_else(|| "walk_forward_cutoff_unavailable".to_owned())?;
    if cutoff >= signal_timestamp_ms {
        return Err("walk_forward_cutoff_not_point_in_time".to_owned());
    }
    if evidence.last_sample_timestamp_ms >= cutoff {
        return Err("walk_forward_sample_outside_cutoff".to_owned());
    }
    let lineage = evidence
        .validation_lineage
        .as_ref()
        .ok_or_else(|| "walk_forward_final_holdout_lineage_missing".to_owned())?;
    let bounded_ref = |value: &Option<String>, max_bytes| {
        value
            .as_deref()
            .is_some_and(|text| !text.trim().is_empty() && text.len() <= max_bytes)
    };
    let valid_sha256 = |value: &Option<String>| {
        value.as_deref().is_some_and(|digest| {
            digest.len() == 71
                && digest.starts_with("sha256:")
                && digest[7..]
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    };
    let source_strings_bytes = [
        &lineage.profile_id,
        &lineage.cost_evidence_class,
        &lineage.source_certificate_id,
        &lineage.source_epoch,
        &lineage.source_cursor_start,
        &lineage.source_cursor_end,
        &lineage.source_lineage_sha256,
        &lineage.oos_source_event_ids_sha256,
        &lineage.oos_fold_ranges_sha256,
        &lineage.final_holdout_source_event_ids_sha256,
        &lineage.oos_holdout_intersection_ids_sha256,
    ]
    .iter()
    .filter_map(|value| value.as_ref())
    .map(String::len)
    .sum::<usize>();
    let valid_regime = lineage
        .market_regime
        .as_deref()
        .is_some_and(|regime| matches!(regime, "range" | "trend" | "volatile" | "mixed"));
    let valid_direction = lineage
        .direction
        .as_deref()
        .is_some_and(|direction| matches!(direction, "long" | "short"));
    let valid_source_cursor_pair = match (
        lineage.source_cursor_start.as_ref(),
        lineage.source_cursor_end.as_ref(),
    ) {
        (Some(start), Some(end)) => {
            bounded_ref(&Some(start.clone()), 256) && bounded_ref(&Some(end.clone()), 256)
        }
        (None, None) => true,
        _ => false,
    };
    let valid_horizon_scope = match (lineage.horizon_scope.as_deref(), lineage.horizon_seconds) {
        (Some("fixed_seconds"), Some(seconds)) => seconds > 0,
        (Some("strategy_exit_unconditioned"), None) => true,
        _ => false,
    };
    if lineage.schema_version != 3
        || !bounded_ref(&lineage.profile_id, 512)
        || lineage.cost_evidence_class.as_deref()
            != Some("source_backed_modeled_counterfactual_spot")
        || lineage.profile_version.is_none()
        || !valid_regime
        || !valid_direction
        || !valid_horizon_scope
        || !bounded_ref(&lineage.source_certificate_id, 128)
        || !bounded_ref(&lineage.source_epoch, 128)
        || !valid_source_cursor_pair
        || !valid_sha256(&lineage.source_lineage_sha256)
        || source_strings_bytes > 1_536
        || lineage.oos_fold_count != evidence.oos_fold_count
        || lineage.oos_source_event_count < evidence.oos_fold_count
        || lineage.final_holdout_source_event_count == 0
        || !valid_sha256(&lineage.oos_source_event_ids_sha256)
        || !valid_sha256(&lineage.oos_fold_ranges_sha256)
        || !valid_sha256(&lineage.final_holdout_source_event_ids_sha256)
        || !valid_sha256(&lineage.oos_holdout_intersection_ids_sha256)
    {
        return Err("walk_forward_validation_lineage_incomplete".to_owned());
    }
    if lineage.oos_start_timestamp_ms == 0
        || lineage.oos_end_timestamp_ms < lineage.oos_start_timestamp_ms
        || lineage.final_holdout_start_timestamp_ms <= lineage.oos_end_timestamp_ms
        || lineage.final_holdout_end_timestamp_ms < lineage.final_holdout_start_timestamp_ms
        || lineage.final_holdout_end_timestamp_ms >= cutoff
        || lineage.oos_holdout_intersection_count != 0
        || lineage.oos_holdout_intersection_ids_sha256.as_deref()
            != Some("sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
    {
        return Err("walk_forward_validation_lineage_invalid_or_overlapping".to_owned());
    }
    Ok(())
}

fn validate_walk_forward_decision_context(
    evidence: &strategy::StrategyWalkForwardEvidence,
    signal: &Signal,
) -> Result<(), String> {
    let lineage = evidence
        .validation_lineage
        .as_ref()
        .ok_or_else(|| "walk_forward_final_holdout_lineage_missing".to_owned())?;
    let regime = strategy::market_regime(signal)
        .ok_or_else(|| "walk_forward_signal_regime_missing".to_owned())?;
    if lineage.market_regime.as_deref() != Some(regime) {
        return Err("walk_forward_certificate_regime_mismatch".to_owned());
    }
    let direction = match signal.direction.as_str() {
        "bullish" => "long",
        "bearish" => "short",
        _ => return Err("walk_forward_signal_direction_invalid".to_owned()),
    };
    if lineage.direction.as_deref() != Some(direction) {
        return Err("walk_forward_certificate_direction_mismatch".to_owned());
    }
    // StrategyMarketSignal has no fixed holding horizon. Such decisions can
    // consume only a certificate built from strategy-exit outcomes; a Scout
    // markout horizon is not a substitute for live decision context.
    if lineage.horizon_scope.as_deref() != Some("strategy_exit_unconditioned")
        || lineage.horizon_seconds.is_some()
    {
        return Err("walk_forward_certificate_horizon_scope_mismatch".to_owned());
    }
    Ok(())
}

fn allow_bounded_strategy_exploration(
    signal: &Signal,
    strategy: Strategy,
    now_ms: u64,
) -> Result<(), String> {
    let parameters = signal_strategy_parameters(signal);
    let (minimum_samples, maximum_age_seconds) =
        strategy_scout_entry_limits(&parameters, strategy)?;
    let input = StrategySignal::entry(signal, &parameters);
    let Some(evidence) = input.walk_forward_evidence else {
        return Ok(());
    };
    // Exploration is for profiles without enough prior observations. Never
    // use outcomes from after this signal, or continue probing a profile that
    // already has enough samples and negative net evidence.
    if evidence.sample_count < minimum_samples
        || evidence.last_sample_timestamp_ms >= signal.timestamp
    {
        return Ok(());
    }
    if now_ms.saturating_sub(evidence.last_sample_timestamp_ms)
        > maximum_age_seconds.saturating_mul(1_000)
    {
        return Ok(());
    }
    let effective_samples = evidence
        .effective_sample_size
        .unwrap_or(evidence.sample_count as f64);
    if !effective_samples.is_finite() || effective_samples < minimum_samples as f64 {
        return Ok(());
    }
    let Some(lower_bound) = evidence
        .expectancy_ci_low_percent
        .filter(|value| value.is_finite())
    else {
        return Ok(());
    };
    if lower_bound <= 0.0 {
        return Err(format!(
            "walk_forward_expectancy_not_proven: lower 95% confidence bound {:.3}% requires > 0.000% (n={}, effective n={:.1})",
            lower_bound, evidence.sample_count, effective_samples
        ));
    }
    Ok(())
}

fn strategy_entry_walk_forward_gate(
    settings: &impl EntryDecisionSettings,
    signal: &Signal,
    strategy: Option<Strategy>,
    is_portfolio_rebalance: bool,
    paper_learning_exploration: bool,
    exploratory: bool,
    now_ms: u64,
) -> Result<(), String> {
    let settings = settings.entry_settings();
    if strategy.is_some_and(|kind| has_accepted_live_worker_entry(signal, kind, now_ms / 1_000)) {
        return Ok(());
    }
    if !exploratory {
        if let Some(reason) = learned_pause_block_reason(
            &settings,
            strategy,
            signal,
            is_portfolio_rebalance,
            &signal.direction,
            now_ms,
        ) {
            return Err(format!("Strategy entry paused: {reason}"));
        }
    }
    if let Some(kind) = strategy.filter(|kind| !kind.is_dated_carry()) {
        if !(is_portfolio_rebalance && signal.direction == "bearish") {
            if paper_learning_exploration {
                // Reset Learning starts a temporary paper-only sampling window.
            } else if exploratory {
                allow_bounded_strategy_exploration(signal, kind, now_ms)?;
            } else {
                validated_strategy_entry_edge_at(signal, kind, now_ms)?;
            }
        }
    }
    Ok(())
}

fn exploratory_notional_cap(settings: &impl EntryDecisionSettings, risk_size_scale: f64) -> f64 {
    let settings = settings.entry_settings();
    settings.max_order_notional * (settings.exploration_percent / 100.0) * risk_size_scale
}

fn risk_fraction(settings: &impl EntryDecisionSettings) -> f64 {
    let settings = settings.entry_settings();
    if settings.risk_limited_sizing {
        0.25
    } else {
        1.0
    }
}

fn risk_bounded_order_cap(settings: &impl EntryDecisionSettings, initial_cap: f64) -> f64 {
    let settings = settings.entry_settings();
    initial_cap
        .min(settings.max_order_notional)
        .min(settings.max_order_notional * risk_fraction(&settings))
}

/// Bound notional against the risk allowance established before a profile exit
/// overlay is selected. Fees are included in both the reference allowance and
/// selected-stop cost, while the caller's notional remains a hard upper bound.
fn stop_risk_bounded_notional(
    notional_cap: f64,
    reference_stop_percent: f64,
    selected_stop_percent: f64,
    round_trip_cost_bps: f64,
) -> f64 {
    if !notional_cap.is_finite()
        || notional_cap <= 0.0
        || !reference_stop_percent.is_finite()
        || reference_stop_percent <= 0.0
        || !selected_stop_percent.is_finite()
        || selected_stop_percent <= 0.0
        || !round_trip_cost_bps.is_finite()
        || round_trip_cost_bps < 0.0
    {
        return 0.0;
    }

    let round_trip_cost_percent = round_trip_cost_bps / 100.0;
    let reference_loss_per_notional = reference_stop_percent + round_trip_cost_percent;
    let selected_loss_per_notional = selected_stop_percent + round_trip_cost_percent;
    if !reference_loss_per_notional.is_finite()
        || !selected_loss_per_notional.is_finite()
        || selected_loss_per_notional <= 0.0
    {
        return 0.0;
    }

    let allowed_loss = notional_cap * reference_loss_per_notional / 100.0;
    (allowed_loss * 100.0 / selected_loss_per_notional)
        .min(notional_cap)
        .max(0.0)
}

/// Return the stop-only adverse reserve that must be included when an exact
/// structural policy widens the selected protective stop. The current signal
/// contract has no authoritative stop-trigger/gap estimate, so callers must
/// pass `None` until such evidence is supplied; entry aggressor cost and
/// realized combined fill slippage are not substitutes.
fn structural_stop_adverse_reserve_bps(
    exact_structural_overlay_widens_stop: bool,
    authoritative_reserve_bps: Option<f64>,
) -> Result<f64, &'static str> {
    if !exact_structural_overlay_widens_stop {
        return Ok(0.0);
    }

    match authoritative_reserve_bps {
        Some(value) if value.is_finite() && value >= 0.0 => Ok(value),
        _ => Err("structural_stop_adverse_gap_reserve_unavailable_or_invalid"),
    }
}

fn minimum_book_order_for_entry(exploratory: bool, notional: f64) -> f64 {
    if exploratory {
        notional.min(MIN_DEEP_BOOK_ORDER_NOTIONAL)
    } else {
        MIN_DEEP_BOOK_ORDER_NOTIONAL
    }
}

fn strategy_scout_entry_limits(
    parameters: &BTreeMap<String, f64>,
    strategy: Strategy,
) -> Result<(usize, u64), String> {
    let specs = strategy.parameter_specs();
    let bounded = |key: StrategyParameterKey| {
        let spec = specs.iter().find(|spec| spec.key == key)?;
        let value = strategy_parameter_value(parameters, key)?;
        let position = (value - spec.min) / spec.step;
        (spec.step > 0.0
            && value >= spec.min
            && value <= spec.max
            && (position - position.round()).abs() <= 1e-6)
            .then_some(value)
    };
    let minimum_samples = bounded(StrategyParameterKey::ScoutMinimumWalkForwardSamples)
        .ok_or_else(|| {
            "Strategy entry is missing its bounded minimum Scout sample count".to_owned()
        })?
        .round() as usize;
    let maximum_age_seconds = bounded(StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds)
        .ok_or_else(|| {
            "walk_forward_invalid_config: maximum evidence age is missing or out of bounds"
                .to_owned()
        })?
        .round() as u64;
    Ok((minimum_samples, maximum_age_seconds))
}

fn signal_weighted_strategy_budget(
    settings: &impl EntryDecisionSettings,
    dashboard: &Dashboard,
    strategy: Strategy,
    category: StrategyCategory,
    now_ms: u64,
) -> f64 {
    let settings = settings.entry_settings();
    let _ = category;
    shared_candidate_allocations(&settings, dashboard, now_ms, None)
        .iter()
        .filter(|(key, _)| key.0 == strategy.as_str())
        .map(|(_, allocation)| allocation.effective_allocation)
        .sum()
}

fn allocation_horizon(strategy: Strategy) -> &'static str {
    match strategy_category(Some(strategy.as_str())) {
        StrategyCategory::Daily => "daily",
        StrategyCategory::Intraday => "intraday",
    }
}

fn signal_candidate_budget(
    state: &AutoTraderState,
    settings: &impl EntryDecisionSettings,
    dashboard: &Dashboard,
    strategy: Option<Strategy>,
    signal: &Signal,
    exploratory_authorized: bool,
    now_ms: u64,
) -> f64 {
    let candidates = shared_candidate_allocations(
        settings,
        dashboard,
        now_ms,
        Some((signal, exploratory_authorized)),
    );
    if let Ok(mut snapshot) = state.capital_allocation_snapshot.try_lock() {
        snapshot.as_of_ms = now_ms;
        snapshot.pool_limit = settings.entry_settings().daily_notional_limit;
        snapshot.candidates = candidates.clone();
    }
    let settings = settings.entry_settings();
    let key = configured_candidate_allocation_key(signal).or_else(|| {
        strategy.map(|strategy| {
            (
                strategy.as_str().to_owned(),
                signal.symbol.clone(),
                allocation_horizon(strategy).to_owned(),
            )
        })
    });
    let allocated = strategy
        .map(|strategy| {
            allocated_notional_for_candidate(&settings, strategy.as_str(), &signal.symbol)
        })
        .unwrap_or(0.0);
    let configured_strategy_remaining = strategy
        .map(|_| (settings.daily_strategy_notional_limit - allocated).max(0.0))
        .unwrap_or(f64::INFINITY);
    key.and_then(|key| candidates.get(&key))
        .map(|snapshot| snapshot.effective_allocation)
        .unwrap_or(0.0)
        .min(configured_strategy_remaining)
}

/// QEPR candidates reuse the existing shared allocator only when AutoTrader's
/// current selection explicitly authorizes exploration. Their immutable
/// identity keeps candidates on the same symbol/timeframe from borrowing one
/// another's allocation. A missing/malformed identity has no adapter key and
/// therefore receives no candidate allocation.
fn configured_candidate_allocation_key(signal: &Signal) -> Option<(String, String, String)> {
    if signal.strategy.as_deref() != Some("qepr_candidate") {
        return None;
    }
    let identity = candidate_configuration_identity_for_signal(signal)
        .ok()
        .flatten()?;
    let timeframe = signal
        .strategy_decision
        .as_ref()?
        .get("configured_candidate_evaluation")?
        .get("timeframe")?
        .as_str()?
        .trim();
    if timeframe.is_empty() {
        return None;
    }
    Some((
        format!(
            "qepr_candidate::qepr:{}:v{}:{}",
            identity.candidate_id, identity.configuration_version, identity.content_hash
        ),
        signal.symbol.clone(),
        timeframe.to_ascii_lowercase(),
    ))
}

fn same_allocation_candidate(left: &Signal, right: &Signal) -> bool {
    match (
        configured_candidate_allocation_key(left),
        configured_candidate_allocation_key(right),
    ) {
        (Some(left), Some(right)) => left == right,
        // Preserve the existing symbol/strategy matching for legacy signals,
        // but never let a missing QEPR identity authorize a different QEPR
        // candidate that happens to share the symbol and timeframe.
        (None, None) => left.strategy.as_deref() != Some("qepr_candidate"),
        _ => false,
    }
}

fn allocation_equity_series(
    signal: &Signal,
    settings: &impl EntryDecisionSettings,
    now_ms: u64,
) -> Vec<(u64, f64)> {
    let settings = settings.entry_settings();
    let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
        return Vec::new();
    };
    let profile_id = strategy::profile_id(
        &signal.symbol,
        strategy.as_str(),
        &signal_strategy_parameters(signal),
    );
    let key = format!("{profile_id}|{}", market_context(signal));
    let Some(samples) = settings.recent_profile_context_returns.get(&key) else {
        return Vec::new();
    };
    let mut samples = samples
        .iter()
        .filter_map(|(timestamp, value)| {
            (*timestamp <= now_ms && value.is_finite() && *value >= -100.0)
                .then_some((*timestamp, *value))
        })
        .collect::<Vec<_>>();
    samples.sort_unstable_by_key(|(timestamp, _)| *timestamp);
    let mut equity = 1.0_f64;
    samples
        .into_iter()
        .filter_map(|(timestamp, value)| {
            equity *= (1.0 + value / 100.0).max(0.0);
            (equity.is_finite() && equity > 0.0).then_some((timestamp, equity))
        })
        .collect()
}

/// Apply the same conservative covariance principle used by portfolio risk:
/// measured, aligned exact-profile returns may diversify; missing/sparse
/// covariance is treated as fully correlated. This scales the existing shared
/// pool instead of introducing per-strategy budgets or a second risk engine.
fn shared_allocation_correlation_factor(
    weights: &BTreeMap<(String, String, String), (f64, bool)>,
    candidates: &BTreeMap<(String, String, String), &Signal>,
    settings: &impl EntryDecisionSettings,
    now_ms: u64,
) -> f64 {
    let settings = settings.entry_settings();
    let active = weights
        .iter()
        .filter_map(|(key, (weight, _))| {
            (weight.is_finite() && *weight > 0.0)
                .then(|| candidates.get(key).map(|signal| (*weight, *signal)))
                .flatten()
        })
        .collect::<Vec<_>>();
    if active.len() < 2 {
        return 1.0;
    }
    let series = active
        .iter()
        .map(|(_, signal)| allocation_equity_series(signal, &settings, now_ms))
        .collect::<Vec<_>>();
    let diagonal = active
        .iter()
        .map(|(weight, _)| weight * weight)
        .sum::<f64>();
    if diagonal <= 0.0 || !diagonal.is_finite() {
        return 0.0;
    }
    let mut variance = diagonal;
    for left in 0..active.len() {
        for right in (left + 1)..active.len() {
            let (measured, paired) = return_correlation(&series[left], &series[right]);
            let correlation = if paired >= 10 {
                measured.unwrap_or(1.0)
            } else {
                1.0
            };
            variance += 2.0 * active[left].0 * active[right].0 * correlation.max(0.0);
        }
    }
    if !variance.is_finite() || variance <= 0.0 {
        0.0
    } else {
        (diagonal / variance).sqrt().clamp(0.0, 1.0)
    }
}

fn shared_candidate_allocations(
    settings: &impl EntryDecisionSettings,
    dashboard: &Dashboard,
    now_ms: u64,
    selected_candidate: Option<(&Signal, bool)>,
) -> BTreeMap<(String, String, String), CapitalAllocationCandidateSnapshot> {
    let settings = settings.entry_settings();
    const MAX_CANDIDATES: usize = 256;
    let available = (settings.daily_notional_limit - allocated_notional(&settings)).max(0.0);
    let mut result = BTreeMap::new();
    let enabled = settings
        .strategies
        .iter()
        .copied()
        .filter(|kind| !kind.is_legacy_composite() && !kind.is_dated_carry())
        .filter(|kind| {
            if kind.is_live_insight() {
                intraday_strategy_size_multiplier(&settings, *kind, now_ms) > 0.0
            } else {
                settings
                    .learned_strategy_size_multipliers
                    .get(kind.as_str())
                    .is_none_or(|multiplier| multiplier.is_finite() && *multiplier > 0.0)
            }
        })
        .collect::<Vec<_>>();
    let mut weights = BTreeMap::<(String, String, String), (f64, bool)>::new();
    let mut allocation_signals = BTreeMap::<(String, String, String), &Signal>::new();
    let mut maximum_exploratory_score = 0.0_f64;
    let mut signals = dashboard.best.iter().collect::<Vec<_>>();
    if let Some((selected, _)) = selected_candidate {
        // Keep the selected clone because it carries the authoritative current
        // strict/exploratory selection mode; the dashboard copy may be older.
        signals.push(selected);
    }
    for signal in signals.into_iter().filter(|signal| {
        signal.strategy_candidate
            && !signal.stale
            && matches!(signal.direction.as_str(), "bullish" | "bearish")
            && signal.timestamp <= now_ms
            && now_ms - signal.timestamp <= signal_max_age_seconds(signal) * 1_000
    }) {
        let configured_key = configured_candidate_allocation_key(signal);
        if signal.strategy.as_deref() == Some("qepr_candidate") {
            let strict = configured_key.is_some()
                && strict_strategy_entry_rejection(signal, now_ms / 1_000).is_none();
            if strict {
                let key = configured_key.expect("validated QEPR signal has an allocation key");
                // signal_candidate_budget subtracts this candidate's already
                // committed exposure after reading the snapshot. Add that
                // exposure back here so QEPR receives the shared pool's
                // remaining capacity, not a second candidate-specific cap.
                let candidate_committed =
                    allocated_notional_for_candidate(&settings, &key.0, &key.1);
                result.insert(
                    key,
                    CapitalAllocationCandidateSnapshot {
                        effective_allocation: available + candidate_committed,
                        evidence_eligible: Some(true),
                        state: if available > 0.0 {
                            "qepr_shared_strict".to_owned()
                        } else {
                            "capacity_exhausted".to_owned()
                        },
                        reason: if available > 0.0 {
                            "Individually authorized QEPR candidate competes for the single shared pool; durable order reservation and existing risk gates are binding".to_owned()
                        } else {
                            "The shared QEPR pool has no remaining daily notional capacity after existing usage and reservations".to_owned()
                        },
                    },
                );
            }
            // Observation-only or exploratory QEPR decisions never receive
            // candidate allocation. Strict QEPR candidates use the shared
            // pool above, without per-candidate weights or sublimits.
            continue;
        }
        let kind = signal
            .strategy
            .as_deref()
            .and_then(Strategy::from_name)
            .filter(|kind| enabled.contains(kind));
        if kind.is_none() && configured_key.is_none() {
            continue;
        }
        let key = configured_key.unwrap_or_else(|| {
            let kind = kind.expect("legacy allocation key has a Strategy");
            (
                kind.as_str().to_owned(),
                signal.symbol.clone(),
                allocation_horizon(kind).to_owned(),
            )
        });
        let edge = kind
            .and_then(|kind| {
                if has_accepted_live_worker_entry(signal, kind, now_ms / 1_000) {
                    Some(directional_budget_confidence(signal))
                } else {
                    validated_strategy_entry_edge_at(signal, kind, now_ms).ok()
                }
            })
            .filter(|edge| edge.is_finite() && *edge > 0.0);
        let selected_exploratory = selected_candidate.is_some_and(|(selected, allowed)| {
            allowed
                && selected.symbol == signal.symbol
                && selected.strategy == signal.strategy
                && same_allocation_candidate(selected, signal)
        });
        let selected_current = selected_candidate.is_some_and(|(selected, _)| {
            selected.symbol == signal.symbol
                && selected.strategy == signal.strategy
                && same_allocation_candidate(selected, signal)
        });
        let entry_gate_mode = signal
            .entry_gate
            .as_ref()
            .and_then(|gate| gate.get("selection_mode"))
            .and_then(serde_json::Value::as_str);
        let strict_eligible = kind.is_some()
            && edge.is_some()
            && ((selected_current && !selected_exploratory) || entry_gate_mode == Some("strict"));
        let exploratory_eligible =
            !strict_eligible && (selected_exploratory || entry_gate_mode == Some("exploratory"));
        if !strict_eligible && !exploratory_eligible {
            continue;
        }
        let setup_confidence = directional_budget_confidence(signal);
        let weight = if strict_eligible {
            let kind = kind.expect("strict candidate requires a registered Strategy");
            let learning = if kind.is_live_insight() {
                if has_accepted_live_worker_entry(signal, kind, now_ms / 1_000) {
                    1.0
                } else {
                    intraday_strategy_size_multiplier(&settings, kind, now_ms)
                }
            } else {
                settings
                    .learned_strategy_size_multipliers
                    .get(kind.as_str())
                    .copied()
                    .unwrap_or(1.0)
            };
            edge.map(|edge| {
                edge / (1.0 + edge)
                    * setup_confidence
                    * learning.clamp(0.0, MAX_LEARNED_STRATEGY_SIZE_MULTIPLIER)
            })
            .filter(|weight| weight.is_finite() && *weight > 0.0)
            .unwrap_or(0.0)
        } else if exploratory_eligible {
            let learning = progressive_exploration_size_multiplier(signal, &settings, now_ms);
            let regime_risk =
                contextual_exploration_risk_adjustment(signal, &settings, now_ms).scale;
            let score = setup_confidence * learning * regime_risk;
            maximum_exploratory_score = maximum_exploratory_score.max(score);
            score
        } else {
            0.0
        };
        if weight > 0.0 {
            weights
                .entry(key.clone())
                .and_modify(|existing| existing.0 = existing.0.max(weight))
                .or_insert((weight, strict_eligible));
            allocation_signals.entry(key).or_insert(signal);
        }
    }
    if weights.is_empty() {
        return result;
    }
    let strict_weight_total = weights
        .values()
        .filter(|(_, strict)| *strict)
        .map(|(weight, _)| *weight)
        .sum::<f64>();
    let exploratory_weight_total = weights
        .values()
        .filter(|(_, strict)| !*strict)
        .map(|(weight, _)| *weight)
        .sum::<f64>();
    let correlation_factor =
        shared_allocation_correlation_factor(&weights, &allocation_signals, &settings, now_ms);
    let risk_adjusted_available = available * correlation_factor;
    let exploratory_pool = if exploratory_weight_total > 0.0 {
        risk_adjusted_available
            * (settings.exploration_percent / 100.0).clamp(0.0, 1.0)
            * maximum_exploratory_score.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let strict_pool = if strict_weight_total > 0.0 {
        risk_adjusted_available - exploratory_pool
    } else {
        0.0
    };
    if (strict_weight_total <= 0.0 || !strict_weight_total.is_finite())
        && (exploratory_weight_total <= 0.0 || !exploratory_weight_total.is_finite())
    {
        return BTreeMap::new();
    }
    for (key, (weight, strict_eligible)) in weights.into_iter().take(MAX_CANDIDATES) {
        let committed = allocated_notional_for_candidate(&settings, &key.0, &key.1);
        let allocation = if strict_eligible {
            if strict_weight_total > 0.0 {
                strict_pool * weight / strict_weight_total
            } else {
                0.0
            }
        } else if exploratory_weight_total > 0.0 {
            exploratory_pool * weight / exploratory_weight_total
        } else {
            0.0
        };
        result.insert(
            key,
            CapitalAllocationCandidateSnapshot {
                effective_allocation: committed + allocation,
                evidence_eligible: Some(strict_eligible),
                state: if strict_eligible {
                    "strict".to_owned()
                } else {
                    "exploratory".to_owned()
                },
                reason: if strict_eligible {
                    "Validated positive edge; receives confidence-weighted shared-pool allocation"
                        .to_owned()
                } else {
                    "Strict certification is unavailable; exploratory allocation scales continuously with setup confidence, exact-profile Learning performance and contextual risk within the configured shared-pool limit"
                        .to_owned()
                },
            },
        );
    }
    result
}

fn intraday_shared_pool_ceiling(
    settings: &impl EntryDecisionSettings,
    strategy: &str,
    now_ms: u64,
) -> f64 {
    let settings = settings.entry_settings();
    let Some(kind) = Strategy::from_name(strategy).filter(|kind| kind.is_live_insight()) else {
        return 0.0;
    };
    if !settings.active_portfolio_revision.is_some_and(|revision| {
        revision.entries.get(kind.as_str()).is_some_and(|entry| {
            entry.status == strategy::PortfolioEntryStatus::Enabled
        })
    }) {
        return 0.0;
    }
    settings.daily_notional_limit * intraday_strategy_size_multiplier(&settings, kind, now_ms)
}

fn signal_strategy_order_size_multiplier(
    strategy: Option<Strategy>,
    decision: Option<&serde_json::Value>,
) -> Result<f64, String> {
    match strategy {
        Some(
            Strategy::RiskAdjustedMonthlyMomentum
            | Strategy::Donchian20Btc200Hold3
            | Strategy::RiskAdjustedTrendPortfolio,
        ) => decision
            .and_then(|decision| decision.get("strategy_order_size_multiplier"))
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0 && *value <= 1.0)
            .ok_or_else(|| {
                "Research strategy signal is missing a valid size multiplier".to_owned()
            }),
        _ => Ok(1.0),
    }
}

fn signal_agreement_size_multiplier(
    strategy: Option<Strategy>,
    decision: Option<&serde_json::Value>,
) -> Result<f64, String> {
    let Some(strategy) =
        strategy.filter(|strategy| !strategy.is_live_insight() && !strategy.is_dated_carry())
    else {
        return Ok(1.0);
    };
    let multiplier = decision
        .and_then(|decision| decision.get("strategy_agreement_size_multiplier"))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(1.0);
    if multiplier.is_finite() && (1.0..=1.2).contains(&multiplier) {
        Ok(multiplier)
    } else {
        Err(format!(
            "{} has an invalid strategy agreement size multiplier",
            strategy.as_str()
        ))
    }
}

struct SignalExecutionPlan {
    exploratory: bool,
    effective_stop_loss_percent: f64,
    effective_take_profit_percent: f64,
    exit_parameter_provenance: serde_json::Value,
    horizon_take_profit_percent: Option<f64>,
    notional: f64,
    minimum_book_order: f64,
    stop_headroom_multiplier: f64,
    deep_book: Option<DeepBookAssessment>,
    deep_book_ms: f64,
    side: &'static str,
    order_type: AutoOrderType,
    profile: usize,
    execution_params: ExecutionParameters,
    learning_context: String,
    execution_learning_ms: f64,
    imported_execution_learning: bool,
    exploration_risk_adjustment: ExplorationRiskAdjustment,
}

fn exit_parameter_source(
    settings: &impl EntryDecisionSettings,
    signal: &Signal,
    strategy_profile: Option<&StrategyParameterProfile>,
    strategy: Option<Strategy>,
    parameter_key: &str,
    validated_policy_supplies_value: bool,
) -> &'static str {
    let settings = settings.entry_settings();
    let Some(profile) = strategy_profile else {
        return "global_fallback";
    };
    let Some(parameter) = profile
        .parameters
        .iter()
        .find(|parameter| parameter.key == parameter_key)
    else {
        return "global_fallback";
    };
    if parameter.configured_value.is_some() {
        return "configured_profile_override";
    }
    if validated_policy_supplies_value {
        return "validated_exit_policy";
    }
    let profile_has_learned_value = strategy.is_some_and(|strategy| {
        settings
            .learned_profiles
            .get(&format!("{}:{}", signal.symbol, strategy.as_str()))
            .is_some_and(|profile| {
                profile.learning_samples > 0 && profile.parameters.contains_key(parameter_key)
            })
    });
    if profile_has_learned_value {
        "learned_strategy_profile"
    } else {
        "strategy_default_profile"
    }
}

fn exit_parameter_provenance(
    settings: &impl EntryDecisionSettings,
    signal: &Signal,
    strategy_profile: Option<&StrategyParameterProfile>,
    strategy: Option<Strategy>,
    active_policy: Option<&strategy::LearnedExitProtectionPolicy>,
    contextual_stop_percent: Option<f64>,
    selected_stop_loss_percent: f64,
    effective_stop_loss_percent: f64,
    selected_take_profit_percent: f64,
    effective_take_profit_percent: f64,
) -> serde_json::Value {
    let settings = settings.entry_settings();
    let stop_key = StrategyParameterKey::StopLossPercent.as_str();
    let target_key = StrategyParameterKey::TakeProfitPercent.as_str();
    let profile_values = strategy_profile
        .map(|profile| {
            profile
                .parameters
                .iter()
                .map(|parameter| (parameter.key.clone(), parameter.value))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let selected_parameter_profile_id = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("learning_profile_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let selected_parameter_profile_version = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("learning_profile_version"))
        .and_then(serde_json::Value::as_u64);
    let profile_id = selected_parameter_profile_id
        .clone()
        .or_else(|| strategy_profile.and_then(|profile| profile.profile_id.clone()))
        .or_else(|| {
            strategy.map(|strategy| {
                strategy::profile_id(&signal.symbol, strategy.as_str(), &profile_values)
            })
        });
    let profile_version = selected_parameter_profile_version
        .or_else(|| strategy_profile.and_then(|profile| profile.profile_version));
    let stop_source = if contextual_stop_percent.is_some() {
        "contextual_stop_overlay"
    } else {
        exit_parameter_source(
            &settings,
            signal,
            strategy_profile,
            strategy,
            stop_key,
            active_policy.is_some_and(|policy| policy.stop_loss_percent.is_some()),
        )
    };
    let parameter_support = |key: &str| profile_values.contains_key(key);
    let maximum_hold_days_spec = captured_maximum_hold_days_specification(strategy);
    serde_json::json!({
        "schema_version": 1,
        "selected_at_ms": current_time_ms(),
        "profile_id": profile_id,
        "profile_version": profile_version,
        "source_profile_id": strategy_profile.and_then(|profile| profile.profile_id.as_deref()),
        "source_profile_version": strategy_profile.and_then(|profile| profile.profile_version),
        "selected_parameter_profile_id": selected_parameter_profile_id,
        "selected_parameter_profile_version": selected_parameter_profile_version,
        "exit_policy_profile_id": active_policy.and_then(|policy| policy.profile_id.as_deref()),
        "exit_policy_profile_version": active_policy.and_then(|policy| policy.profile_version),
        "exit_policy_as_of_ms": active_policy.map(|policy| policy.as_of_ms),
        "maximum_holding_duration": {
            "source": if active_policy.is_some_and(|policy| policy.maximum_holding_duration_ms.is_some()) {
                "validated_exit_policy"
            } else if profile_values.contains_key(StrategyParameterKey::MaximumHoldDays.as_str()) {
                "strategy_profile"
            } else {
                "strategy_default_or_unavailable"
            },
            "selected_days": signal.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters"))
                .and_then(|parameters| parameters.get(StrategyParameterKey::MaximumHoldDays.as_str()))
                .and_then(serde_json::Value::as_f64),
            "selected_ms": signal.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters"))
                .and_then(|parameters| parameters.get(StrategyParameterKey::MaximumHoldDays.as_str()))
                .and_then(serde_json::Value::as_f64)
                .map(|days| (days * 86_400_000.0).ceil() as u64),
            "effective_ms": active_policy
                .and_then(|policy| policy.maximum_holding_duration_ms)
                .or_else(|| signal.strategy_decision.as_ref()
                    .and_then(|decision| decision.get("strategy_parameters"))
                    .and_then(|parameters| parameters.get(StrategyParameterKey::MaximumHoldDays.as_str()))
                    .and_then(serde_json::Value::as_f64)
                    .filter(|days| days.is_finite() && *days > 0.0)
                    .map(|days| (days * 86_400_000.0).ceil() as u64)),
        },
        "profile_parameters": profile_values,
        "profile_parameter_support": {
            "maximum_hold_days": parameter_support(StrategyParameterKey::MaximumHoldDays.as_str()),
            "minimum_hold_days": parameter_support(StrategyParameterKey::MinimumHoldDays.as_str()),
            "profit_protection_activation_percent": parameter_support(StrategyParameterKey::ProfitProtectionActivationPercent.as_str()),
            "profit_protection_giveback_percent": parameter_support(StrategyParameterKey::ProfitProtectionGivebackPercent.as_str()),
            "profit_protection_minimum_lock_percent": parameter_support(StrategyParameterKey::ProfitProtectionMinimumLockPercent.as_str()),
            "trailing_activation_percent": parameter_support(StrategyParameterKey::TrailingActivationPercent.as_str()),
            "trailing_distance_percent": parameter_support(StrategyParameterKey::TrailingDistancePercent.as_str()),
            "breakeven_activation_percent": parameter_support(StrategyParameterKey::BreakevenActivationPercent.as_str()),
        },
        "strategy_parameter_specification": {
            "schema_version": 1,
            "maximum_hold_days": maximum_hold_days_spec
        },
        "unsupported_profile_exit_parameters": ["server_side_trailing_barrier_amendment", "server_side_breakeven_barrier"],
        "volatility_stop_adjustment": {
            "applied": (effective_stop_loss_percent - selected_stop_loss_percent).abs() > 1e-12,
            "volatility_1m_percent": signal.components.volatility_1m_percent,
            "selected_percent": selected_stop_loss_percent,
            "effective_percent": effective_stop_loss_percent,
            "source": match (
                strategy.is_some(),
                (effective_stop_loss_percent - selected_stop_loss_percent).abs() > 1e-12,
            ) {
                (true, true) => "volatility_adjusted_strategy_profile",
                (true, false) => "strategy_profile_unmodified",
                (false, true) => "volatility_adjusted_global_fallback",
                (false, false) => "global_fallback_unmodified",
            },
        },
        "stop_loss": {
            "source": stop_source,
            "selected_percent": selected_stop_loss_percent,
            "effective_percent": effective_stop_loss_percent,
            "profile_percent": profile_values.get(stop_key),
            "contextual_stop_percent": contextual_stop_percent,
            "global_fallback_percent": settings.stop_loss_percent,
        },
        "take_profit": {
            "source": exit_parameter_source(
                &settings, signal, strategy_profile, strategy, target_key,
                active_policy.is_some_and(|policy| policy.take_profit_percent.is_some()),
            ),
            "selected_percent": selected_take_profit_percent,
            "effective_percent": effective_take_profit_percent,
            "profile_percent": profile_values.get(target_key),
            "global_fallback_percent": settings.take_profit_percent,
            "confidence_or_policy_adjustment_applied":
                (effective_take_profit_percent - selected_take_profit_percent).abs() > 1e-12,
        },
        "trailing_protection": {
            "source": exit_parameter_source(
                &settings, signal, strategy_profile, strategy,
                StrategyParameterKey::TrailingActivationPercent.as_str(),
                active_policy.is_some_and(|policy| policy.trailing_activation_percent.is_some()),
            ),
            "activation_percent": signal.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters"))
                .and_then(|parameters| parameters.get(StrategyParameterKey::TrailingActivationPercent.as_str()))
                .and_then(serde_json::Value::as_f64),
            "distance_percent": signal.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters"))
                .and_then(|parameters| parameters.get(StrategyParameterKey::TrailingDistancePercent.as_str()))
                .and_then(serde_json::Value::as_f64),
            "runtime_action": "AutoTrader_monitor_ioc_exit",
            "server_side_barrier": "initial_static_stop_remains_armed",
        },
        "profit_protection": {
            "source": exit_parameter_source(
                &settings, signal, strategy_profile, strategy,
                StrategyParameterKey::ProfitProtectionActivationPercent.as_str(),
                active_policy.is_some(),
            ),
            "activation_percent": signal.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters"))
                .and_then(|parameters| parameters.get(StrategyParameterKey::ProfitProtectionActivationPercent.as_str()))
                .and_then(serde_json::Value::as_f64),
            "giveback_percent": signal.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters"))
                .and_then(|parameters| parameters.get(StrategyParameterKey::ProfitProtectionGivebackPercent.as_str()))
                .and_then(serde_json::Value::as_f64),
            "minimum_lock_percent": signal.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters"))
                .and_then(|parameters| parameters.get(StrategyParameterKey::ProfitProtectionMinimumLockPercent.as_str()))
                .and_then(serde_json::Value::as_f64),
        },
        "breakeven_protection": {
            "source": exit_parameter_source(
                &settings, signal, strategy_profile, strategy,
                StrategyParameterKey::BreakevenActivationPercent.as_str(),
                active_policy.is_some_and(|policy| policy.breakeven_activation_percent.is_some()),
            ),
            "activation_percent": signal.strategy_decision.as_ref()
                .and_then(|decision| decision.get("strategy_parameters"))
                .and_then(|parameters| parameters.get(StrategyParameterKey::BreakevenActivationPercent.as_str()))
                .and_then(serde_json::Value::as_f64),
            "runtime_action": "AutoTrader_monitor_ioc_exit_at_net_flat",
            "server_side_barrier": "initial_static_stop_remains_armed",
        },
        "risk_appetite_at_selection": settings.risk_appetite,
    })
}

fn captured_maximum_hold_days_specification(strategy: Option<Strategy>) -> serde_json::Value {
    let specification = strategy.and_then(|kind| {
        kind.parameter_specs()
            .into_iter()
            .find(|spec| spec.key == StrategyParameterKey::MaximumHoldDays)
            .map(|spec| {
                serde_json::json!({
                    "key": StrategyParameterKey::MaximumHoldDays.as_str(),
                    "default": spec.default,
                    "min": spec.min,
                    "max": spec.max,
                    "step": spec.step,
                    "unit": spec.unit
                })
            })
    });
    serde_json::json!({
        "schema_version": 1,
        "maximum_hold_days": specification
    })
}

fn selected_exit_policy_profile_identity<'a>(
    strategy_profile: Option<&'a StrategyParameterProfile>,
    decision: Option<&'a serde_json::Value>,
) -> (Option<&'a str>, Option<u64>) {
    let profile_id = decision
        .and_then(|decision| decision.get("exit_policy_profile_id"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| strategy_profile.and_then(|profile| profile.profile_id.as_deref()))
        .or_else(|| {
            decision
                .and_then(|decision| decision.get("learning_profile_id"))
                .and_then(serde_json::Value::as_str)
        });
    let profile_version = decision
        .and_then(|decision| decision.get("exit_policy_profile_version"))
        .and_then(serde_json::Value::as_u64)
        .or_else(|| strategy_profile.and_then(|profile| profile.profile_version))
        .or_else(|| {
            decision
                .and_then(|decision| decision.get("learning_profile_version"))
                .and_then(serde_json::Value::as_u64)
        });
    (profile_id, profile_version)
}

struct RevSfpEntryOverlay {
    stop_loss_percent: f64,
    take_profit_percent: f64,
    stop_price: f64,
    target_price: f64,
    audit: serde_json::Value,
}

struct RevSfpPolicyResolution {
    overlay: Option<RevSfpEntryOverlay>,
    audit: serde_json::Value,
}

fn scout_exploratory_structural_overlay(
    signal: &Signal,
    strategy: Option<Strategy>,
    entry_reference_price: f64,
    executable_entry_reference_price: f64,
    now_ms: u64,
) -> Result<Option<RevSfpEntryOverlay>, String> {
    let Some(assignment) = scout_assignment_for_signal(signal) else {
        return Ok(None);
    };
    validate_scout_execution_assignment(&assignment, now_ms)?;
    if assignment.expires_at_ms < now_ms
        || signal.timestamp > assignment.decision_time_ms
        || assignment.decision_time_ms > now_ms
        || assignment.opportunity_cluster_id != assignment.attribution.opportunity_cluster_id
        || assignment.attribution.catalogue_id != "REV-SFP"
        || assignment.attribution.context.is_none()
    {
        return Err("Scout structural assignment identity is stale or incomplete".into());
    }
    if assignment.arm_role == "baseline"
        && matches!(&assignment.action, ScoutExecutionArmAction::Baseline)
    {
        return Ok(None);
    }
    if assignment.arm_role != "candidate" {
        return Err("Scout action role is not eligible for order execution".into());
    }
    let (
        policy,
        stop_anchor,
        stop_price,
        stop_buffer_atr,
        target_anchor,
        target_price,
        action_sha256,
    ) = match &assignment.action {
        ScoutExecutionArmAction::Structural {
            policy,
            stop_anchor,
            stop_price,
            stop_buffer_atr,
            target_anchor,
            target_price,
            action_sha256,
        } => (
            policy.clone(),
            stop_anchor.clone(),
            *stop_price,
            *stop_buffer_atr,
            target_anchor.clone(),
            *target_price,
            action_sha256.clone(),
        ),
        _ => return Err("Scout candidate assignment has no structural action".into()),
    };
    let expected_action_hash = policy.sha256();
    if action_sha256 != expected_action_hash {
        return Err("Scout structural action hash mismatch".into());
    }
    let direction = canonical_rev_sfp_policy_direction(Some(signal.direction.as_str()))
        .ok_or_else(|| "Scout structural assignment direction is invalid".to_owned())?;
    if !entry_reference_price.is_finite()
        || entry_reference_price <= 0.0
        || !stop_price.is_finite()
        || !target_price.is_finite()
        || !policy.is_valid()
        || policy.entry_timing != "confirmation_close"
        || policy.entry_buffer_atr.is_some()
        || policy.stop_anchor != "sweep_extreme_plus_atr_buffer"
        || policy.stop_buffer_atr != stop_buffer_atr
        || policy.target_anchor != "confirmed_opposing_swing"
        || policy.trailing_activation_percent.is_some()
        || policy.trailing_distance_percent.is_some()
        || stop_anchor != "sweep_extreme"
        || target_anchor != "confirmed_opposing_swing"
        || !stop_buffer_atr.is_finite()
        || !(0.05..=1.0).contains(&stop_buffer_atr)
    {
        return Err("Scout structural assignment geometry is invalid".into());
    }
    let directionally_valid = match direction {
        "bullish" => stop_price < entry_reference_price && target_price > entry_reference_price,
        "bearish" => stop_price > entry_reference_price && target_price < entry_reference_price,
        _ => false,
    };
    if !directionally_valid {
        return Err("Scout structural stop/target no longer brackets the executable entry".into());
    }
    let stop_percent = (entry_reference_price - stop_price).abs() / entry_reference_price * 100.0;
    let target_percent =
        (target_price - entry_reference_price).abs() / entry_reference_price * 100.0;
    let Some(strategy) = strategy else {
        return Err("Scout structural assignment strategy is unsupported".into());
    };
    let stop_spec = strategy
        .parameter_specs()
        .into_iter()
        .find(|spec| spec.key.as_str() == "stop_loss_percent")
        .ok_or_else(|| "Scout strategy has no structural stop parameter".to_owned())?;
    let target_spec = strategy
        .parameter_specs()
        .into_iter()
        .find(|spec| spec.key.as_str() == "take_profit_percent")
        .ok_or_else(|| "Scout strategy has no structural target parameter".to_owned())?;
    if !executable_entry_reference_price.is_finite() || executable_entry_reference_price <= 0.0 {
        return Err("Scout structural executable entry reference is invalid".into());
    }
    let executable_anchor_risk_percent = (executable_entry_reference_price - stop_price).abs()
        / executable_entry_reference_price
        * 100.0;
    let stop_budget_percent = if executable_anchor_risk_percent > stop_percent {
        let steps = ((executable_anchor_risk_percent - stop_spec.min) / stop_spec.step).ceil();
        stop_spec.min + steps.max(0.0) * stop_spec.step
    } else {
        stop_percent
    };
    if !strategy_parameter_value_is_valid(stop_budget_percent, &stop_spec)
        || !strategy_parameter_value_is_valid(target_percent, &target_spec)
    {
        return Err("Scout structural risk geometry is outside strategy bounds".into());
    }
    Ok(Some(RevSfpEntryOverlay {
        // Risk sizing uses a strategy-valid step rounded upward to cover the
        // executable-side distance to the absolute source anchor after spread.
        // PM protection still uses the exact source price, independently
        // checked against this persisted initial-risk budget.
        stop_loss_percent: stop_budget_percent,
        take_profit_percent: target_percent,
        stop_price,
        target_price,
        audit: serde_json::json!({
            "schema_version": 1,
            "status": "applied_exploratory",
            "reason": "source_issued_rev_sfp_scout_arm",
            "baseline_preserved": false,
            "source_insight_event_id": assignment.source_insight_event_id,
            "opportunity_cluster_id": assignment.opportunity_cluster_id,
            "comparison_id": assignment.comparison_id,
            "arm_id": assignment.arm_id,
            "arm_role": assignment.arm_role,
            "profile_id": assignment.profile_id,
            "profile_version": assignment.profile_version,
            "decision_timestamp_ms": assignment.decision_time_ms,
            "expiry_timestamp_ms": assignment.expires_at_ms,
            "entry_timing": "confirmation_close",
            "stop_anchor": stop_anchor,
            "stop_buffer_atr": stop_buffer_atr,
            "selected_stop_price": stop_price,
            "source_anchor_distance_percent": stop_percent,
            "executable_anchor_risk_percent": executable_anchor_risk_percent,
            "risk_budget_stop_percent": stop_budget_percent,
            "target_anchor": target_anchor,
            "selected_target_price": target_price,
            "selected_stop_loss_percent": stop_percent,
            "selected_take_profit_percent": target_percent,
            "action_sha256": action_sha256,
            "risk_bound": "existing_exploratory_pair_stop_risk_budget",
            "qualification": "exploratory_only_not_certified"
        }),
    }))
}

fn rev_sfp_anchor_exit_percents(
    direction: &str,
    entry_reference_price: f64,
    attribution: &strategy::StructureAttribution,
    action: &strategy::StructurePolicyAction,
) -> Option<(f64, f64, f64, f64)> {
    let is_rev_123 = attribution.catalogue_id == "REV-123";
    let expected_stop_anchor = if is_rev_123 {
        "point1_invalidation"
    } else {
        "sweep_extreme_plus_atr_buffer"
    };
    if !entry_reference_price.is_finite()
        || entry_reference_price <= 0.0
        || action.entry_timing != "confirmation_close"
        || action.entry_buffer_atr.is_some_and(|buffer| buffer != 0.0)
        || action.stop_anchor != expected_stop_anchor
        || (is_rev_123 && action.stop_buffer_atr != 0.0)
        || action.target_anchor != "confirmed_opposing_swing"
        || action.trailing_activation_percent.is_some()
        || action.trailing_distance_percent.is_some()
    {
        return None;
    }
    let context = attribution.context.as_ref()?;
    if is_rev_123 {
        let geometry = context.structure_geometry.as_ref()?;
        let (Some((t1, p1)), Some((t2, p2)), Some((t3, p3)), Some(invalidation)) = (
            geometry.point1,
            geometry.point2,
            geometry.point3,
            geometry.invalidation_level,
        ) else {
            return None;
        };
        if !(t1 < t2 && t2 < t3 && t3 <= context.confirmed_at_ms?)
            || ![p1, p2, p3, invalidation]
                .into_iter()
                .all(|price| price.is_finite() && price > 0.0)
            || (invalidation - p1).abs()
                > f64::EPSILON * invalidation.abs().max(p1.abs()).max(1.0) * 8.0
        {
            return None;
        }
        let level = context.level?;
        let target = context.target_level?;
        let stop = invalidation;
        let valid_ordering = match direction {
            "bullish" | "long"
                if context.direction.as_deref() == Some("bullish") && p1 < p3 && p3 < p2 =>
            {
                level == p2
                    && stop < entry_reference_price
                    && target > p2
                    && target > entry_reference_price
            }
            "bearish" | "short"
                if context.direction.as_deref() == Some("bearish") && p2 < p3 && p3 < p1 =>
            {
                level == p2
                    && stop > entry_reference_price
                    && target < p2
                    && target < entry_reference_price
            }
            _ => false,
        };
        if !valid_ordering {
            return None;
        }
        let stop_percent = (entry_reference_price - stop).abs() / entry_reference_price * 100.0;
        let target_percent = (target - entry_reference_price).abs() / entry_reference_price * 100.0;
        return (stop_percent.is_finite()
            && stop_percent > 0.0
            && target_percent.is_finite()
            && target_percent > 0.0)
            .then_some((stop, target, stop_percent, target_percent));
    }
    let (level, sweep, atr, target) = context
        .level
        .zip(context.sweep_extreme)
        .zip(context.atr_at_sweep)
        .zip(context.target_level)
        .map(|(((level, sweep), atr), target)| (level, sweep, atr, target))?;
    let stop = match direction {
        "bullish" | "long" if context.direction.as_deref() == Some("bullish") => {
            sweep - action.stop_buffer_atr * atr
        }
        "bearish" | "short" if context.direction.as_deref() == Some("bearish") => {
            sweep + action.stop_buffer_atr * atr
        }
        _ => return None,
    };
    let valid_ordering = match direction {
        "bullish" | "long" => {
            stop.is_finite()
                && stop < sweep
                && sweep < level
                && stop < entry_reference_price
                && target > level
                && target > entry_reference_price
        }
        "bearish" | "short" => {
            stop.is_finite()
                && stop > sweep
                && sweep > level
                && stop > entry_reference_price
                && target < level
                && target < entry_reference_price
        }
        _ => false,
    };
    if !valid_ordering {
        return None;
    }
    let stop_percent = (entry_reference_price - stop).abs() / entry_reference_price * 100.0;
    let target_percent = (target - entry_reference_price).abs() / entry_reference_price * 100.0;
    (stop_percent.is_finite()
        && stop_percent > 0.0
        && target_percent.is_finite()
        && target_percent > 0.0)
        .then_some((stop, target, stop_percent, target_percent))
}

/// A structural stop is an absolute price, while entry sizing stores a
/// strategy-percent budget. Round that budget upward to the supported step so
/// quantization can never authorize less risk than the source anchor requires.
fn round_stop_risk_budget_up(value: f64, spec: &strategy::StrategyParameterSpec) -> Option<f64> {
    if !value.is_finite()
        || !spec.min.is_finite()
        || !spec.max.is_finite()
        || !spec.step.is_finite()
        || spec.step <= 0.0
    {
        return None;
    }
    let position = (value - spec.min) / spec.step;
    if !position.is_finite() {
        return None;
    }
    let nearest = position.round();
    let steps = if (position - nearest).abs() <= 1e-9 {
        nearest
    } else {
        position.ceil()
    }
    .max(0.0);
    let mut rounded = spec.min + steps * spec.step;
    if rounded > spec.max && rounded - spec.max <= 1e-9 * spec.max.abs().max(1.0) {
        rounded = spec.max;
    }
    (rounded.is_finite()
        && rounded + 1e-9 >= value
        && strategy_parameter_value_is_valid(rounded, spec))
    .then_some(rounded)
}

fn round_parameter_to_nearest_step(
    value: f64,
    spec: &strategy::StrategyParameterSpec,
) -> Option<f64> {
    if !value.is_finite()
        || !spec.min.is_finite()
        || !spec.max.is_finite()
        || !spec.step.is_finite()
        || spec.step <= 0.0
        || value < spec.min
        || value > spec.max
    {
        return None;
    }
    let position = (value - spec.min) / spec.step;
    if !position.is_finite() {
        return None;
    }
    let mut rounded = spec.min + position.round() * spec.step;
    if rounded > spec.max && rounded - spec.max <= 1e-9 * spec.max.abs().max(1.0) {
        rounded = spec.max;
    }
    strategy_parameter_value_is_valid(rounded, spec).then_some(rounded)
}

fn rev_sfp_policy_reference_audit(
    reference: Option<&strategy::StructurePolicyReference>,
    status: &str,
    reason: &str,
) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "status": status,
        "reason": reason,
        "baseline_preserved": status != "applied",
        "policy_reference": reference,
    })
}

fn canonical_rev_sfp_policy_direction(direction: Option<&str>) -> Option<&'static str> {
    match direction {
        Some("bullish" | "long") => Some("bullish"),
        Some("bearish" | "short") => Some("bearish"),
        _ => None,
    }
}

fn is_supported_pattern_boundary_catalogue(catalogue_id: &str) -> bool {
    matches!(
        catalogue_id,
        "CLASS-ASCENDING-TRIANGLE"
            | "CLASS-DESCENDING-TRIANGLE"
            | "CLASS-SYMMETRIC-TRIANGLE"
            | "CLASS-RISING-WEDGE"
            | "CLASS-FALLING-WEDGE"
    )
}

fn pattern_boundary_anchor_prices(
    geometry: &strategy::StructurePatternGeometry,
    catalogue_id: &str,
    direction: &str,
    entry_reference_price: f64,
) -> Option<(f64, f64)> {
    if !is_supported_pattern_boundary_catalogue(catalogue_id)
        || geometry.detector_id != format!("{catalogue_id}:v1")
        || geometry.harmonic_geometry.is_some()
        || !matches!(direction, "bullish" | "bearish")
        || !entry_reference_price.is_finite()
        || entry_reference_price <= 0.0
        || geometry.invalidated_at_ms.is_some()
        || geometry.expired_at_ms.is_some()
    {
        return None;
    }
    let pivots = geometry.pivots.as_ref()?;
    if pivots.len() != 4 {
        return None;
    }
    let high_first = pivots[0].1 > pivots[1].1;
    let low_first = pivots[1].1 > pivots[0].1;
    if high_first == low_first {
        return None;
    }
    let (highs, lows) = if high_first {
        ([0, 2], [1, 3])
    } else {
        ([1, 3], [0, 2])
    };
    let anchor_index = if direction == "bullish" {
        lows[1]
    } else {
        highs[1]
    };
    let invalidation = geometry.invalidation_level?;
    let target = geometry.target_level?;
    if geometry.invalidation_anchor_index != Some(anchor_index)
        || !invalidation.is_finite()
        || invalidation <= 0.0
        || !target.is_finite()
        || target <= 0.0
    {
        return None;
    }
    let directionally_valid = match direction {
        "bullish" => invalidation < entry_reference_price && target > entry_reference_price,
        "bearish" => invalidation > entry_reference_price && target < entry_reference_price,
        _ => false,
    };
    directionally_valid.then_some((invalidation, target))
}

fn rev_sfp_source_event_id(decision: Option<&serde_json::Value>) -> Option<&str> {
    if let Some(direct) = decision.and_then(|decision| decision.get("source_insight_event_id")) {
        return direct
            .as_str()
            .filter(|event_id| strategy::core::feedback::valid_source_insight_event_id(event_id));
    }
    let decision = decision?;
    if decision
        .get("live_worker_event_identity_version")
        .and_then(serde_json::Value::as_u64)
        != Some(u64::from(strategy::LIVE_STRATEGY_EVENT_ID_VERSION))
    {
        return None;
    }
    decision
        .get("live_worker_event_id")
        .and_then(serde_json::Value::as_str)
        .filter(|event_id| strategy::core::feedback::valid_source_insight_event_id(event_id))
}

fn resolve_rev_sfp_entry_policy(
    settings: &impl EntryDecisionSettings,
    signal: &Signal,
    strategy_profile: Option<&StrategyParameterProfile>,
    strategy: Option<Strategy>,
    entry_reference_price: f64,
    immediate_entry_execution: bool,
    now_ms: u64,
    explicit_stop: bool,
    explicit_target: bool,
    has_validated_exit_policy: bool,
    has_contextual_stop: bool,
) -> RevSfpPolicyResolution {
    let settings = settings.entry_settings();
    let decision = signal.strategy_decision.as_ref();
    let (attribution, reference) = structure_lineage_for_decision(
        signal,
        decision,
        decision
            .and_then(|decision| decision.get("learning_profile_id"))
            .or_else(|| decision.and_then(|decision| decision.get("scout_parameter_profile_id")))
            .and_then(serde_json::Value::as_str)
            .or_else(|| strategy_profile.and_then(|profile| profile.profile_id.as_deref())),
        decision
            .and_then(|decision| decision.get("learning_profile_version"))
            .or_else(|| decision.and_then(|decision| decision.get("profile_version")))
            .and_then(serde_json::Value::as_u64)
            .or_else(|| strategy_profile.and_then(|profile| profile.profile_version)),
    );
    let Some(attribution) = attribution.filter(|value| {
        matches!(
            value.catalogue_id.as_str(),
            "REV-SFP"
                | "REV-123"
                | "CLASS-RECTANGLE"
                | "CLASS-ASCENDING-TRIANGLE"
                | "CLASS-DESCENDING-TRIANGLE"
                | "CLASS-SYMMETRIC-TRIANGLE"
                | "CLASS-RISING-WEDGE"
                | "CLASS-FALLING-WEDGE"
        )
    }) else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                reference.as_ref(),
                "baseline_no_structure",
                "no_valid_source_backed_supported_reversal_attribution",
            ),
        };
    };
    if attribution.catalogue_id == "REV-123" {
        let canonical_variant =
            strategy::structure_catalogue::structure_catalogue_variant_for_detector(
                &attribution.detector_version,
            );
        let source_matches = signal
            .candle_reversals
            .iter()
            .filter(|projection| projection.catalogue_id.as_deref() == Some("REV-123"))
            .filter_map(|projection| {
                projection.source_attribution(signal.market_regime.as_deref(), None)
            })
            .filter(|source| {
                source.opportunity_cluster_id == attribution.opportunity_cluster_id
                    && source.detector_id == attribution.detector_id
                    && source.detector_version == attribution.detector_version
                    && source.variant_id == attribution.variant_id
                    && source.parameters_sha256 == attribution.parameters_sha256
                    && source.parameters == attribution.parameters
                    && source
                        .context
                        .as_ref()
                        .and_then(|context| context.structure_geometry.as_ref())
                        == attribution
                            .context
                            .as_ref()
                            .and_then(|context| context.structure_geometry.as_ref())
            })
            .count()
            == 1;
        if attribution.detector_version != "REV-123:v1"
            || attribution.detector_id != "REV-123:v1"
            || canonical_variant != Some("default")
            || attribution.variant_id != "default"
            || !source_matches
        {
            return RevSfpPolicyResolution {
                overlay: None,
                audit: rev_sfp_policy_reference_audit(
                    reference.as_ref(),
                    "baseline_rejected_source_identity",
                    "rev_123_requires_exact_source_minted_detector_variant_parameters_and_geometry",
                ),
            };
        }
    }
    if attribution.catalogue_id == "CLASS-RECTANGLE" {
        let source_matches = signal
            .candle_reversals
            .iter()
            .filter(|projection| projection.catalogue_id.as_deref() == Some("CLASS-RECTANGLE"))
            .filter_map(|projection| {
                projection.source_attribution(
                    signal.market_regime.as_deref(),
                    attribution
                        .context
                        .as_ref()
                        .and_then(|context| context.horizon_seconds),
                )
            })
            .filter(|source| source == &attribution)
            .count();
        if attribution.detector_id != "CLASS-RECTANGLE:v1"
            || attribution.detector_version != "CLASS-RECTANGLE:v1"
            || attribution.variant_id != "default"
            || source_matches != 1
            || !attribution.is_valid()
        {
            return RevSfpPolicyResolution {
                overlay: None,
                audit: rev_sfp_policy_reference_audit(
                    reference.as_ref(),
                    "baseline_rejected_source_identity",
                    "rectangle_requires_exact_source_minted_detector_variant_parameters_geometry_and_opportunity",
                ),
            };
        }
    }
    if is_supported_pattern_boundary_catalogue(&attribution.catalogue_id) {
        let expected_detector = format!("{}:v1", attribution.catalogue_id);
        let canonical_variant =
            strategy::structure_catalogue::structure_catalogue_variant_for_detector(
                &attribution.detector_version,
            );
        let source_matches = signal
            .candle_reversals
            .iter()
            .filter(|projection| {
                projection.catalogue_id.as_deref() == Some(attribution.catalogue_id.as_str())
                    && projection.detector_id == expected_detector
            })
            .filter_map(|projection| {
                projection.source_attribution(
                    signal.market_regime.as_deref(),
                    attribution
                        .context
                        .as_ref()
                        .and_then(|context| context.horizon_seconds),
                )
            })
            .filter(|source| source == &attribution)
            .filter(|source| {
                source
                    .context
                    .as_ref()
                    .and_then(|context| context.structure_pattern_geometry.as_ref())
                    .is_some_and(|geometry| {
                        geometry.detector_id == expected_detector
                            && geometry.harmonic_geometry.is_none()
                    })
            })
            .count();
        if attribution.detector_id != expected_detector
            || attribution.detector_version != expected_detector
            || canonical_variant != Some("default")
            || attribution.variant_id != "default"
            || source_matches != 1
            || !attribution.is_valid()
        {
            return RevSfpPolicyResolution {
                overlay: None,
                audit: rev_sfp_policy_reference_audit(
                    reference.as_ref(),
                    "baseline_rejected_source_identity",
                    "pattern_boundary_requires_exact_source_minted_detector_variant_parameters_geometry_and_opportunity_without_harmonic_geometry",
                ),
            };
        }
    }
    let Some(reference) = reference else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                None,
                "baseline_no_policy_reference",
                "no_exact_structure_policy_reference",
            ),
        };
    };
    let decision_profile_id = decision
        .and_then(|decision| decision.get("learning_profile_id"))
        .or_else(|| decision.and_then(|decision| decision.get("scout_parameter_profile_id")))
        .and_then(serde_json::Value::as_str)
        .or_else(|| strategy_profile.and_then(|profile| profile.profile_id.as_deref()));
    let decision_profile_version = decision
        .and_then(|decision| decision.get("learning_profile_version"))
        .or_else(|| decision.and_then(|decision| decision.get("profile_version")))
        .and_then(serde_json::Value::as_u64)
        .or_else(|| strategy_profile.and_then(|profile| profile.profile_version));
    if decision_profile_id
        .zip(decision_profile_version)
        .is_none_or(|(profile_id, version)| !reference.matches_profile(profile_id, version))
    {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_profile_mismatch",
                "policy_reference_does_not_match_selected_profile_version",
            ),
        };
    }
    let key = format!("{}:v{}", reference.policy_id, reference.policy_version);
    let Some(policy) = settings.learned_structure_policies.get(&key) else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unknown_policy",
                "referenced_policy_is_not_in_the_validated_store",
            ),
        };
    };
    if policy.as_of_ms > now_ms.saturating_add(MAX_STRUCTURE_POLICY_CLOCK_SKEW_MS)
        || now_ms.saturating_sub(policy.as_of_ms) > MAX_STRUCTURE_POLICY_AGE_MS
    {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_stale_policy",
                "structure_policy_is_outside_its_freshness_window",
            ),
        };
    }
    let expected_policy_scope = attribution
        .context
        .as_ref()
        .map(strategy::StructureAttributionContext::policy_scope);
    let source_context = attribution.context.as_ref();
    let policy_valid = valid_structure_policy(policy, now_ms);
    #[cfg(test)]
    let policy_valid = policy_valid
        || settings
            .test_only_structure_policy_token
            .as_deref()
            .is_some_and(|token| valid_test_only_structure_policy(policy, now_ms, token));
    if !policy_valid
        || policy.policy_id != reference.policy_id
        || policy.policy_version != reference.policy_version
        || policy.policy_hash != reference.policy_hash
        || policy.profile_id != reference.profile_id
        || policy.profile_version != reference.profile_version
        || policy.symbol != signal.symbol
        || strategy.is_none_or(|strategy| policy.strategy != strategy.as_str())
        || policy.identity.catalogue_id != attribution.catalogue_id
        || policy.identity.detector_id != attribution.detector_id
        || policy.identity.detector_version != attribution.detector_version
        || policy.identity.variant_id != attribution.variant_id
        || policy.identity.parameters_sha256 != attribution.parameters_sha256
        || policy.identity.parameters != attribution.parameters
        || expected_policy_scope.is_none()
        || policy.identity.context.as_ref() != expected_policy_scope.as_ref()
        || canonical_rev_sfp_policy_direction(policy.direction.as_deref())
            != source_context.and_then(|context| {
                canonical_rev_sfp_policy_direction(context.direction.as_deref())
            })
        || policy.market_regime.as_deref()
            != source_context.and_then(|context| context.market_regime.as_deref())
        || policy.timeframe.as_deref()
            != source_context.and_then(|context| context.timeframe.as_deref())
        || policy.horizon_seconds != source_context.and_then(|context| context.horizon_seconds)
    {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_rejected_policy",
                "policy_certificate_action_or_source_scope_failed_validation",
            ),
        };
    }
    let Some(context) = attribution.context.as_ref() else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_incomplete_geometry",
                "source_structure_geometry_is_missing",
            ),
        };
    };
    let source_event_id = rev_sfp_source_event_id(decision);
    let time_is_confirmation_close = context
        .confirmed_at_ms
        .is_some_and(|confirmed| signal.timestamp == confirmed)
        && context
            .expiry_at_ms
            .is_some_and(|expiry| signal.timestamp <= expiry && now_ms <= expiry)
        && context
            .confirmed_at_ms
            .is_some_and(|confirmed| now_ms >= confirmed);
    let source_fields_valid = if attribution.catalogue_id == "REV-123" {
        context
            .level
            .is_some_and(|value| value.is_finite() && value > 0.0)
            && context
                .target_level
                .is_some_and(|value| value.is_finite() && value > 0.0)
            && context.structure_geometry.is_some()
    } else if attribution.catalogue_id == "CLASS-RECTANGLE" {
        context.direction.as_deref() == Some(signal.direction.as_str())
            && matches!(signal.direction.as_str(), "bullish" | "bearish")
            && context
                .structure_pattern_geometry
                .as_ref()
                .is_some_and(|geometry| {
                    geometry.detector_id == "CLASS-RECTANGLE:v1"
                        && geometry.invalidated_at_ms.is_none()
                        && geometry.expired_at_ms.is_none()
                        && geometry.observed_at_ms.is_some_and(|observed| {
                            observed >= signal.timestamp
                                && observed <= now_ms
                                && geometry
                                    .expiry_at_ms
                                    .is_some_and(|expiry| observed <= expiry)
                        })
                        && rectangle_pattern_anchor_prices(geometry, &signal.direction).is_some_and(
                            |(stop, target)| {
                                context.level.is_some_and(|level| {
                                    (level - stop).abs()
                                        <= f64::EPSILON * level.abs().max(stop.abs()).max(1.0) * 8.0
                                }) && context.target_level.is_some_and(|source_target| {
                                    (source_target - target).abs()
                                        <= f64::EPSILON
                                            * source_target.abs().max(target.abs()).max(1.0)
                                            * 8.0
                                })
                            },
                        )
                })
    } else if is_supported_pattern_boundary_catalogue(&attribution.catalogue_id) {
        context.direction.as_deref() == Some(signal.direction.as_str())
            && matches!(signal.direction.as_str(), "bullish" | "bearish")
            && context.structure_geometry.is_none()
            && context
                .structure_pattern_geometry
                .as_ref()
                .is_some_and(|geometry| {
                    geometry.detector_id == format!("{}:v1", attribution.catalogue_id)
                        && geometry.harmonic_geometry.is_none()
                        && geometry.invalidated_at_ms.is_none()
                        && geometry.expired_at_ms.is_none()
                        && geometry.observed_at_ms.is_some_and(|observed| {
                            observed >= signal.timestamp
                                && observed <= now_ms
                                && geometry
                                    .expiry_at_ms
                                    .is_some_and(|expiry| observed <= expiry && now_ms <= expiry)
                        })
                        && geometry.confirmed_at_ms == context.confirmed_at_ms
                        && context.level == geometry.invalidation_level
                        && context.target_level == geometry.target_level
                        && pattern_boundary_anchor_prices(
                            geometry,
                            &attribution.catalogue_id,
                            &signal.direction,
                            entry_reference_price,
                        )
                        .is_some()
                })
    } else {
        context
            .level
            .is_some_and(|value| value.is_finite() && value > 0.0)
            && context
                .sweep_extreme
                .is_some_and(|value| value.is_finite() && value > 0.0)
            && context
                .atr_at_sweep
                .is_some_and(|value| value.is_finite() && value > 0.0)
            && context
                .penetration_atr
                .is_some_and(|value| value.is_finite() && value >= 0.0)
            && context.confirmation_bars.is_some_and(|bars| bars > 0)
    };
    if source_event_id.is_none()
        || !attribution.has_verified_parameters()
        || !source_fields_valid
        || context.occurred_at_ms.is_none()
        || context.detected_at_ms.is_none()
        || context
            .occurred_at_ms
            .zip(context.detected_at_ms)
            .zip(context.confirmed_at_ms)
            .is_none_or(|((occurred, detected), confirmed)| {
                occurred > detected || detected > confirmed
            })
        || !time_is_confirmation_close
    {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_stale_or_incomplete_source",
                "source_event_geometry_or_confirmation_timestamp_is_missing_stale_or_mismatched",
            ),
        };
    }
    let Some(action) = policy.action.as_ref() else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_rejected_policy",
                "publishable_structure_policy_has_no_action",
            ),
        };
    };
    if explicit_stop || explicit_target || has_validated_exit_policy || has_contextual_stop {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_protection_precedence",
                "configured_or_validated_protection_has_precedence",
            ),
        };
    }
    if !immediate_entry_execution {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unsupported_entry_execution",
                "confirmation_close_policy_requires_an_immediate_entry_order",
            ),
        };
    }
    let expected_stop_anchor = if attribution.catalogue_id == "REV-123" {
        "point1_invalidation"
    } else if attribution.catalogue_id == "CLASS-RECTANGLE"
        || is_supported_pattern_boundary_catalogue(&attribution.catalogue_id)
    {
        "pattern_invalidation"
    } else {
        "sweep_extreme_plus_atr_buffer"
    };
    let action_supported = if attribution.catalogue_id == "CLASS-RECTANGLE"
        || is_supported_pattern_boundary_catalogue(&attribution.catalogue_id)
    {
        action.pattern_boundary.as_ref().is_some_and(|selector| {
            selector.is_valid() && selector.pattern_id == attribution.catalogue_id
        }) && action.target_anchor == "pattern_target"
            && action.stop_buffer_atr == 0.0
    } else {
        action.pattern_boundary.is_none() && action.target_anchor == "confirmed_opposing_swing"
    };
    if action.entry_timing != "confirmation_close"
        || action.entry_buffer_atr.is_some_and(|buffer| buffer != 0.0)
        || action.stop_anchor != expected_stop_anchor
        || (attribution.catalogue_id != "REV-SFP" && action.stop_buffer_atr != 0.0)
        || !action_supported
        || action.trailing_activation_percent.is_some()
        || action.trailing_distance_percent.is_some()
    {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unsupported_action",
                "entry_or_exit_action_is_not_supported_by_existing_execution_protection_path",
            ),
        };
    }
    let Some(strategy) = strategy else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unsupported_strategy",
                "structure_policy_strategy_is_not_supported",
            ),
        };
    };
    let anchors = if attribution.catalogue_id == "CLASS-RECTANGLE" {
        context
            .structure_pattern_geometry
            .as_ref()
            .and_then(|geometry| rectangle_pattern_anchor_prices(geometry, &signal.direction))
            .and_then(|(stop_price, target_price)| {
                let directionally_valid = match signal.direction.as_str() {
                    "bullish" => {
                        stop_price < entry_reference_price && target_price > entry_reference_price
                    }
                    "bearish" => {
                        stop_price > entry_reference_price && target_price < entry_reference_price
                    }
                    _ => false,
                };
                if !directionally_valid {
                    return None;
                }
                let stop_percent =
                    (entry_reference_price - stop_price).abs() / entry_reference_price * 100.0;
                let target_percent =
                    (target_price - entry_reference_price).abs() / entry_reference_price * 100.0;
                (stop_percent.is_finite()
                    && stop_percent > 0.0
                    && target_percent.is_finite()
                    && target_percent > 0.0)
                    .then_some((stop_price, target_price, stop_percent, target_percent))
            })
    } else if is_supported_pattern_boundary_catalogue(&attribution.catalogue_id) {
        context
            .structure_pattern_geometry
            .as_ref()
            .and_then(|geometry| {
                pattern_boundary_anchor_prices(
                    geometry,
                    &attribution.catalogue_id,
                    &signal.direction,
                    entry_reference_price,
                )
            })
            .and_then(|(stop_price, target_price)| {
                let stop_percent =
                    (entry_reference_price - stop_price).abs() / entry_reference_price * 100.0;
                let target_percent =
                    (target_price - entry_reference_price).abs() / entry_reference_price * 100.0;
                (stop_percent.is_finite()
                    && stop_percent > 0.0
                    && target_percent.is_finite()
                    && target_percent > 0.0)
                    .then_some((stop_price, target_price, stop_percent, target_percent))
            })
    } else {
        rev_sfp_anchor_exit_percents(
            &signal.direction,
            entry_reference_price,
            &attribution,
            action,
        )
    };
    let Some((stop_price, target_price, stop_loss_percent, take_profit_percent)) = anchors else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unsupported_geometry",
                "source_anchors_do_not_form_a_valid_directional_stop_target_pair",
            ),
        };
    };
    let parameter_specs = strategy.parameter_specs();
    let Some(stop_spec) = parameter_specs
        .iter()
        .find(|spec| spec.key.as_str() == "stop_loss_percent")
    else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unsupported_strategy",
                "strategy_has_no_supported_stop_parameter",
            ),
        };
    };
    let Some(target_spec) = parameter_specs
        .iter()
        .find(|spec| spec.key.as_str() == "take_profit_percent")
    else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unsupported_strategy",
                "strategy_has_no_supported_target_parameter",
            ),
        };
    };
    let anchor_stop_loss_percent = stop_loss_percent;
    let Some(stop_loss_percent) = round_stop_risk_budget_up(stop_loss_percent, &stop_spec) else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unsupported_geometry",
                "anchor_derived_stop_risk_budget_cannot_be_rounded_up_within_strategy_bounds",
            ),
        };
    };
    let exact_anchor_take_profit_percent = take_profit_percent;
    let Some(take_profit_percent) =
        round_parameter_to_nearest_step(take_profit_percent, &target_spec)
    else {
        return RevSfpPolicyResolution {
            overlay: None,
            audit: rev_sfp_policy_reference_audit(
                Some(&reference),
                "baseline_unsupported_geometry",
                "anchor_derived_target_percent_is_outside_strategy_parameter_bounds",
            ),
        };
    };
    let action_sha256 = policy.action_sha256.clone();
    // Serialize the deep typed contracts before constructing the shallow
    // audit object. This keeps serde_json's `json!` macro expansion bounded
    // without changing the persisted audit shape.
    let policy_reference_value =
        serde_json::to_value(&reference).unwrap_or(serde_json::Value::Null);
    let selected_policy_action_value =
        serde_json::to_value(&action).unwrap_or(serde_json::Value::Null);
    let policy_identity_value =
        serde_json::to_value(&policy.identity).unwrap_or(serde_json::Value::Null);
    let source_structure_geometry_value = context
        .structure_geometry
        .as_ref()
        .and_then(|geometry| serde_json::to_value(geometry).ok());
    let source_pattern_geometry_value = context
        .structure_pattern_geometry
        .as_ref()
        .and_then(|geometry| serde_json::to_value(geometry).ok());
    // Keep each macro input shallow: serde_json::json! recursively expands
    // every object field, so a single wide object can exceed the crate limit.
    let mut audit = serde_json::Map::new();
    audit.extend(
        serde_json::json!({
            "schema_version": 1,
            "status": "applied",
            "reason": "validated_confirmation_close_and_static_anchor_protection_applied",
            "baseline_preserved": false,
            "policy_reference": policy_reference_value,
            "action_sha256": action_sha256,
            "selected_policy_action": selected_policy_action_value,
            "policy_identity": policy_identity_value,
            "policy_as_of_ms": policy.as_of_ms,
            "source_insight_event_id": source_event_id,
            "opportunity_cluster_id": attribution.opportunity_cluster_id,
            "catalogue_id": attribution.catalogue_id,
            "detector_id": attribution.detector_id,
        })
        .as_object()
        .expect("JSON audit group is an object")
        .clone(),
    );
    audit.extend(
        serde_json::json!({
            "detector_version": attribution.detector_version,
            "variant_id": attribution.variant_id,
            "parameters_sha256": attribution.parameters_sha256,
            "profile_id": policy.profile_id,
            "profile_version": policy.profile_version,
            "source_evidence_run_id": policy.source_evidence_run_id,
            "source_certificate_id": policy.source_certificate_id,
            "source_certificate_hash": policy.source_certificate_hash,
            "decision_timestamp_ms": signal.timestamp,
            "confirmed_at_ms": context.confirmed_at_ms,
            "expiry_at_ms": context.expiry_at_ms,
            "entry_timing": action.entry_timing,
            "stop_anchor": action.stop_anchor,
        })
        .as_object()
        .expect("JSON audit group is an object")
        .clone(),
    );
    audit.extend(
        serde_json::json!({
            "stop_buffer_atr": action.stop_buffer_atr,
            "target_anchor": action.target_anchor,
            "source_level": context.level,
            "source_sweep_extreme": context.sweep_extreme,
            "source_atr_at_sweep": context.atr_at_sweep,
            "source_target_level": context.target_level,
            "source_structure_geometry": source_structure_geometry_value,
            "source_pattern_geometry": source_pattern_geometry_value,
            "entry_reference_price": entry_reference_price,
            "selected_stop_price": stop_price,
            "selected_target_price": target_price,
            "selected_stop_loss_percent": stop_loss_percent,
            "exact_anchor_stop_loss_percent": anchor_stop_loss_percent,
        })
        .as_object()
        .expect("JSON audit group is an object")
        .clone(),
    );
    audit.extend(
        serde_json::json!({
            "stop_risk_budget_rounding": "up_to_strategy_step",
            "exact_anchor_take_profit_percent": exact_anchor_take_profit_percent,
            "take_profit_percent_rounding": "nearest_strategy_step_for_reported_parameter",
            "selected_take_profit_percent": take_profit_percent,
            "risk_bound": "existing_stop_risk_bounded_notional",
        })
        .as_object()
        .expect("JSON audit group is an object")
        .clone(),
    );
    let audit = serde_json::Value::Object(audit);
    RevSfpPolicyResolution {
        overlay: Some(RevSfpEntryOverlay {
            stop_loss_percent,
            take_profit_percent,
            stop_price,
            target_price,
            audit: audit.clone(),
        }),
        audit,
    }
}

fn selected_exit_percent(
    configured_value: f64,
    policy_value: Option<f64>,
    configured_override: bool,
) -> f64 {
    if configured_override {
        configured_value
    } else {
        policy_value.unwrap_or(configured_value)
    }
}

fn execution_parameter_profile(
    context: &str,
    kind: AutoOrderType,
    signal: &Signal,
    learning: &BTreeMap<String, ExecutionLearningStats>,
    exploratory: bool,
) -> usize {
    if !matches!(
        kind,
        AutoOrderType::Limit
            | AutoOrderType::Gtd
            | AutoOrderType::StopMarket
            | AutoOrderType::StopLimit
            | AutoOrderType::TrailingStop
            | AutoOrderType::Barrier
            | AutoOrderType::Vwap
            | AutoOrderType::Twap
    ) {
        return 0;
    }
    // The current feedback aggregates fills and execution cost, but does not
    // establish net opportunity outcomes. Keep strict entries on baseline;
    // use only the deterministic exploratory cohort to balance observations.
    if !(exploratory || should_explore_execution_profile(signal, kind)) {
        return 0;
    }

    let suffix = format!(":exec:{kind:?}");
    (0..PARAMETER_PROFILE_COUNT)
        .map(|profile| {
            let prefix = format!("{context}:P{profile}:");
            let stats = aggregate_execution_quality(learning, &prefix, &suffix);
            (profile, stats.samples)
        })
        .min_by_key(|(profile, samples)| (*samples, *profile))
        .map(|(profile, _)| profile)
        .unwrap_or(0)
}

fn execution_learning_decision(
    context: &str,
    baseline: AutoOrderType,
    signal: &Signal,
    _risk_appetite: f64,
    exploratory: bool,
    learning: &BTreeMap<String, ExecutionLearningStats>,
    pushed_learning: &BTreeMap<String, strategy::ExecutionLearningStat>,
) -> strategy::ExecutionLearningResponse {
    let mut learning = learning.clone();
    for (key, stats) in pushed_learning {
        if learning
            .get(key)
            .is_none_or(|existing| existing.updated_at_ms < stats.updated_at_ms)
        {
            learning.insert(
                key.clone(),
                ExecutionLearningStats {
                    samples: stats.samples,
                    filled_samples: stats.filled_samples,
                    fill_rate_total: stats.fill_rate_total,
                    cost_notional: stats.cost_notional,
                    all_in_cost_notional_bps: stats.all_in_cost_notional_bps,
                    updated_at_ms: stats.updated_at_ms,
                },
            );
        }
    }
    // Aggregate fill and cost evidence is not validated net opportunity
    // evidence. Keep order-type choice on the configured baseline until the
    // authoritative per-opportunity contract is available.
    let learned_order_type = learned_execution_order_type(context, baseline, &learning, false);
    let (schedule_depth_threshold, schedule_threshold_samples) =
        learned_schedule_depth_threshold(&learning, context);
    let parameter_profiles = ALL_ORDER_TYPES
        .iter()
        .map(|kind| {
            let name = serde_json::to_value(kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default();
            (
                name,
                execution_parameter_profile(context, *kind, signal, &learning, exploratory),
            )
        })
        .collect();
    strategy::ExecutionLearningResponse {
        learned_order_type,
        schedule_depth_threshold,
        schedule_threshold_samples,
        parameter_profiles,
        execution_outcome_cohorts: BTreeMap::new(),
        execution_outcome_cohorts_overflowed: false,
    }
}

async fn prepare_signal_execution_plan(
    state: &AutoTraderState,
    settings: impl EntryDecisionSettings,
    signal: &Signal,
    dashboard: &Dashboard,
    market: &serde_json::Value,
    mid: f64,
    bid: f64,
    ask: f64,
    now_ms: u64,
    quote_rate: f64,
    exploratory: bool,
    force_ioc_fallback: bool,
    counterfactual_stop_loss_percent: f64,
    counterfactual_take_profit_percent: f64,
) -> Result<SignalExecutionPlan, String> {
    let settings = settings.entry_settings();
    let strategy = signal.strategy.as_deref().and_then(Strategy::from_name);
    let paper_learning_exploration = paper_learning_exploration_active(&settings, now_ms)
        && strategy.is_some_and(|kind| {
            kind.is_live_insight() && !has_accepted_live_worker_entry(signal, kind, now_ms / 1_000)
        });
    let mut exploratory = exploratory || paper_learning_exploration;
    // Stale walk-forward data cannot justify a full-size strict entry, but it
    // should not veto a currently selected signal outright. Treat it as a
    // bounded exploration so the strategy can keep trading while fresh
    // outcomes are collected.
    let stale_walk_forward_reason = (!exploratory)
        .then(|| {
            strategy
                .filter(|kind| !kind.is_dated_carry())
                .and_then(|kind| validated_strategy_entry_edge_at(signal, kind, now_ms).err())
                .filter(|reason| reason.starts_with("walk_forward_stale:"))
        })
        .flatten();
    if let Some(reason) = stale_walk_forward_reason.as_deref() {
        exploratory = true;
        crate::service_log!(
            "WARN",
            "Stale walk-forward evidence downgraded selected signal to bounded exploration: symbol={} strategy={} reason={}",
            signal.symbol,
            strategy.map(Strategy::as_str).unwrap_or("unknown"),
            reason,
        );
    }
    let baseline_type = if force_ioc_fallback {
        AutoOrderType::Ioc
    } else if exploratory {
        AutoOrderType::PostOnlyLimit
    } else {
        choose_order_type(&signal, settings.risk_appetite)
    };
    let strategy_profile = strategy
        .map(|strategy| learned_strategy_parameter_profile(&settings, &signal.symbol, strategy));
    let is_portfolio_rebalance = is_portfolio_rebalance_signal(signal, strategy);
    // An explicitly selected exploratory entry is bounded by the exploration
    // notional cap and its own evidence/context checks below. Do not let a
    // learned-pause walk-forward freshness check veto that capped probe after
    // candidate selection has already authorized it.
    strategy_entry_walk_forward_gate(
        &settings,
        signal,
        strategy,
        is_portfolio_rebalance,
        paper_learning_exploration,
        exploratory,
        now_ms,
    )?;
    let strategy_order_size_multiplier = if is_portfolio_rebalance {
        1.0
    } else {
        signal_strategy_order_size_multiplier(strategy, signal.strategy_decision.as_ref())?
    };
    let agreement_size_multiplier =
        signal_agreement_size_multiplier(strategy, signal.strategy_decision.as_ref())?;
    let stop_parameter = strategy_profile
        .as_ref()
        .and_then(|profile| strategy_profile_value(profile, "stop_loss_percent"));
    let target_parameter = strategy_profile
        .as_ref()
        .and_then(|profile| strategy_profile_value(profile, "take_profit_percent"));
    let explicit_stop = strategy.is_some_and(|kind| {
        settings
            .strategy_parameter_overrides
            .contains_key(&strategy_parameter_key(
                &signal.symbol,
                kind,
                "stop_loss_percent",
            ))
    });
    let explicit_target = strategy.is_some_and(|kind| {
        settings
            .strategy_parameter_overrides
            .contains_key(&strategy_parameter_key(
                &signal.symbol,
                kind,
                "take_profit_percent",
            ))
    });
    let baseline_stop = stop_parameter.unwrap_or(counterfactual_stop_loss_percent);
    let baseline_target = target_parameter.unwrap_or(counterfactual_take_profit_percent);
    // Generic signal walk-forward is no longer an exit-policy source. Stop and
    // target values come from the selected strategy profile or configured
    // defaults, with Learning-owned post-exit feedback applied below.
    let configured_stop = baseline_stop;
    let configured_target = baseline_target;
    let active_policy = strategy.and_then(|kind| {
        let (selected_profile_id, selected_profile_version) = selected_exit_policy_profile_identity(
            strategy_profile.as_ref(),
            signal.strategy_decision.as_ref(),
        );
        active_exit_protection_policy(
            &settings,
            &signal.symbol,
            kind.as_str(),
            selected_profile_id,
            selected_profile_version,
        )
    });
    let learned_exit_policy = active_policy.is_some();
    let contextual_stop = (!explicit_stop && !learned_exit_policy)
        .then(|| {
            let kind = strategy?;
            let parameters = signal_strategy_parameters(signal);
            let profile_id = strategy::profile_id(&signal.symbol, kind.as_str(), &parameters);
            settings
                .contextual_stop_loss_percents
                .get(&format!("{profile_id}|{}", market_context(signal)))
                .copied()
                .filter(|value| value.is_finite())
                .filter(|value| {
                    kind.parameter_specs()
                        .iter()
                        .find(|spec| spec.key.as_str() == "stop_loss_percent")
                        .is_some_and(|spec| *value >= spec.min && *value <= spec.max)
                })
        })
        .flatten();
    // Structural protection risk is measured from the executable entry side,
    // not the quote midpoint. This keeps the rounded stop budget sufficient
    // when a long enters at ask or a short enters at bid.
    let structure_entry_reference_price = match signal.direction.as_str() {
        "bullish" => ask,
        "bearish" => bid,
        _ => mid,
    };
    let structure_policy_resolution = resolve_rev_sfp_entry_policy(
        &settings,
        signal,
        strategy_profile.as_ref(),
        strategy,
        structure_entry_reference_price,
        matches!(
            baseline_type,
            AutoOrderType::Market | AutoOrderType::Ioc | AutoOrderType::Fok
        ),
        now_ms,
        explicit_stop,
        explicit_target,
        learned_exit_policy,
        contextual_stop.is_some(),
    );
    let scout_exploratory_overlay = scout_exploratory_structural_overlay(
        signal,
        strategy,
        mid,
        if signal.direction == "bullish" {
            ask
        } else {
            bid
        },
        now_ms,
    )?;
    let selected_stop_loss_percent = scout_exploratory_overlay
        .as_ref()
        .map(|overlay| overlay.stop_loss_percent)
        .or_else(|| {
            structure_policy_resolution
                .overlay
                .as_ref()
                .map(|overlay| overlay.stop_loss_percent)
        })
        .unwrap_or_else(|| {
            contextual_stop.unwrap_or_else(|| {
                selected_exit_percent(
                    configured_stop,
                    active_policy.and_then(|policy| policy.stop_loss_percent),
                    explicit_stop,
                )
            })
        });
    let effective_stop_loss_percent = effective_entry_stop(
        strategy,
        selected_stop_loss_percent,
        signal.components.volatility_1m_percent,
    );
    let risk_size_scale = risk_size_scale(settings.risk_appetite);
    let strategy_size_learning = strategy.filter(|kind| kind.is_dated_carry()).map(|kind| {
        settings
            .learned_profiles
            .get(&format!("{}:{}", signal.symbol, kind.as_str()))
            .map(|profile| LearningStats {
                samples: profile.learning_samples,
                positive: profile.positive_samples,
                realized_pnl: profile.realized_pnl,
                ..LearningStats::default()
            })
            .unwrap_or_default()
    });
    let learned_size_multiplier = if exploratory {
        progressive_exploration_size_multiplier(&signal, &settings, now_ms)
    } else {
        if strategy.is_some_and(|kind| !kind.is_dated_carry()) {
            // Daily and intraday strategies apply pooled learning to their
            // strategy-specific budget caps below.
            1.0
        } else {
            strategy_size_learning
                .as_ref()
                .map(learned_strategy_size_multiplier)
                .unwrap_or(1.0)
        }
    };
    let normal_order_cap = if strategy.is_some() && !exploratory {
        settings.max_order_notional * STRATEGY_BASE_ORDER_FRACTION
    } else {
        settings.max_order_notional
    };
    let exploration_cap = if exploratory {
        exploratory_notional_cap(&settings, risk_size_scale)
    } else {
        normal_order_cap
    };
    let rebalance_delta = strategy
        .filter(|kind| *kind == Strategy::RiskAdjustedTrendPortfolio)
        .and_then(|_| signal.strategy_decision.as_ref())
        .and_then(|decision| decision.get("portfolio_rebalance_delta_usd"))
        .and_then(serde_json::Value::as_f64)
        .filter(|delta| delta.is_finite() && *delta > 0.0);
    let exploration_risk_adjustment = if exploratory {
        contextual_exploration_risk_adjustment(signal, &settings, now_ms)
    } else {
        ExplorationRiskAdjustment::neutral()
    };
    let loss_cluster_scale = if !(is_portfolio_rebalance && signal.direction == "bearish")
        && has_recent_profile_loss_cluster(signal, &settings, now_ms)
    {
        LOSS_CLUSTER_SIZE_MULTIPLIER
    } else {
        1.0
    };
    let entry_risk_scale = exploration_risk_adjustment.scale.min(loss_cluster_scale);
    let risk_order_cap = (risk_bounded_order_cap(&settings, exploration_cap)
        * signal_confidence_size_multiplier(&signal)
        * learned_size_multiplier
        * entry_risk_scale
        * strategy_order_size_multiplier
        * if rebalance_delta.is_some() {
            1.0
        } else {
            agreement_size_multiplier
        })
    .min(rebalance_delta.unwrap_or(f64::INFINITY))
    .min(settings.max_order_notional);
    let stop_headroom_multiplier = if strategy.is_some_and(|kind| !kind.uses_protective_stops()) {
        1.0
    } else if matches!(baseline_type, AutoOrderType::Vwap | AutoOrderType::Twap) {
        2.0
    } else {
        1.0
    };
    let total_allocated = allocated_notional(&settings);
    let strategy_remaining_budget = if rebalance_delta.is_some() {
        f64::INFINITY
    } else {
        if let Some(key) = configured_candidate_allocation_key(&signal) {
            signal_candidate_budget(
                state,
                &settings,
                dashboard,
                None,
                &signal,
                exploratory,
                now_ms,
            ) - allocated_notional_for_candidate(&settings, &key.0, &signal.symbol)
        } else {
            signal
                .strategy
                .as_deref()
                .and_then(Strategy::from_name)
                .map(|kind| {
                    if kind.is_dated_carry() {
                        f64::INFINITY
                    } else {
                        signal_candidate_budget(
                            state,
                            &settings,
                            dashboard,
                            Some(kind),
                            &signal,
                            exploratory,
                            now_ms,
                        ) - allocated_notional_for_candidate(
                            &settings,
                            kind.as_str(),
                            &signal.symbol,
                        )
                    }
                })
                .unwrap_or(f64::INFINITY)
        }
    };
    let remaining_budget = if rebalance_delta.is_some() && signal.direction == "bearish" {
        f64::INFINITY
    } else {
        (settings.daily_notional_limit - total_allocated)
            .min(strategy_remaining_budget)
            .max(0.0)
    };
    let mut notional = risk_order_cap.min(remaining_budget / stop_headroom_multiplier);
    // The pre-overlay stop establishes the per-entry monetary-risk allowance.
    // A selected profile can widen its stop without increasing that allowance;
    // a tighter stop never raises notional above the existing capital/risk cap.
    if strategy.is_some_and(|kind| kind.uses_protective_stops()) {
        let exact_structural_overlay_widens_stop = scout_exploratory_overlay.is_none()
            && structure_policy_resolution.overlay.is_some()
            && effective_stop_loss_percent > counterfactual_stop_loss_percent;
        // No source-backed pre-trade stop-trigger/gap reserve is currently
        // carried by the AutoTrader signal contract. Do not infer one from
        // entry aggressor cost or retrospective fill slippage.
        let adverse_stop_reserve_bps =
            structural_stop_adverse_reserve_bps(exact_structural_overlay_widens_stop, None)?;
        let round_trip_cost_bps = 2.0 * configured_taker_fee_rate() * 10_000.0
            + signal
                .components
                .aggressor_cost_bps
                .filter(|cost| cost.is_finite() && *cost > 0.0)
                .unwrap_or(0.0);
        notional = stop_risk_bounded_notional(
            notional,
            counterfactual_stop_loss_percent,
            effective_stop_loss_percent + adverse_stop_reserve_bps / 100.0,
            round_trip_cost_bps,
        );
    }
    if notional <= 0.0 {
        return Err("Strategy category or total notional capacity is fully allocated".into());
    }
    let baseline_params = ExecutionParameters {
        post_only_timeout_minutes: signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(|parameters| parameters.get("post_only_timeout_minutes"))
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && (1.0..=15.0).contains(value))
            .or_else(|| {
                strategy_profile.as_ref().and_then(|profile| {
                    strategy_profile_value(profile, "post_only_timeout_minutes")
                })
            })
            .unwrap_or(5.0) as u64,
        vwap_duration_minutes: settings.vwap_duration_minutes,
        vwap_participation_rate: settings.vwap_participation_percent / 100.0,
        limit_offset_bps: settings.limit_offset_bps,
        trigger_offset_bps: settings.trigger_offset_bps,
        trailing_distance_percent: settings.trailing_distance_percent,
    };
    // Cold-start paper probes are intentionally smaller than normal entries.
    // Let their actual capped notional define the minimum; otherwise the
    // $10 deep-book floor rejects a $2.50–$5 exploratory order before the
    // slippage and cost gates can evaluate it.
    let minimum_book_order = minimum_book_order_for_entry(exploratory, notional);
    let deep_book_started = Instant::now();
    let deep_book = assess_deep_book(
        market,
        &signal.symbol,
        signal.direction == "bullish",
        notional * quote_rate,
        minimum_book_order * quote_rate,
    );
    let deep_book_ms = deep_book_started.elapsed().as_secs_f64() * 1000.0;
    let horizon_take_profit_percent = None;
    let effective_take_profit_percent = if let Some(overlay) = scout_exploratory_overlay.as_ref() {
        overlay.take_profit_percent
    } else if let Some(overlay) = structure_policy_resolution.overlay.as_ref() {
        overlay.take_profit_percent
    } else if learned_exit_policy {
        selected_exit_percent(
            configured_target,
            active_policy.and_then(|policy| policy.take_profit_percent),
            explicit_target,
        )
    } else {
        confidence_adjusted_take_profit_percent(
            &closed_trade_learning_returns(&settings),
            configured_target,
            effective_stop_loss_percent,
        )
    };
    let mut exit_parameter_provenance = exit_parameter_provenance(
        &settings,
        signal,
        strategy_profile.as_ref(),
        strategy,
        active_policy,
        contextual_stop,
        selected_stop_loss_percent,
        effective_stop_loss_percent,
        configured_target,
        effective_take_profit_percent,
    );
    exit_parameter_provenance["structure_policy_application"] =
        structure_policy_resolution.audit.clone();
    if let Some(overlay) = scout_exploratory_overlay.as_ref() {
        exit_parameter_provenance["scout_exploratory_arm_application"] = overlay.audit.clone();
        exit_parameter_provenance["stop_loss"]["source"] =
            serde_json::json!("exploratory_scout_structural_arm");
        exit_parameter_provenance["stop_loss"]["absolute_anchor_price"] =
            serde_json::json!(overlay.stop_price);
        exit_parameter_provenance["take_profit"]["source"] =
            serde_json::json!("exploratory_scout_structural_arm");
        exit_parameter_provenance["take_profit"]["absolute_anchor_price"] =
            serde_json::json!(overlay.target_price);
    } else if let Some(overlay) = structure_policy_resolution.overlay.as_ref() {
        let source = match structure_policy_resolution.audit["catalogue_id"].as_str() {
            Some("REV-123") => "validated_rev_123_structure_policy",
            Some("CLASS-RECTANGLE") => "validated_class_rectangle_structure_policy",
            Some(catalogue_id) if is_supported_pattern_boundary_catalogue(catalogue_id) => {
                "validated_classical_pattern_structure_policy"
            }
            _ => "validated_rev_sfp_structure_policy",
        };
        exit_parameter_provenance["stop_loss"]["source"] = serde_json::json!(source);
        exit_parameter_provenance["stop_loss"]["absolute_anchor_price"] =
            serde_json::json!(overlay.stop_price);
        exit_parameter_provenance["take_profit"]["source"] = serde_json::json!(source);
        exit_parameter_provenance["take_profit"]["absolute_anchor_price"] =
            serde_json::json!(overlay.target_price);
    }
    let context = market_context(&signal);
    let execution_learning_started = Instant::now();
    let execution_learning = execution_learning_decision(
        &context,
        baseline_type,
        signal,
        settings.risk_appetite,
        exploratory,
        &settings.execution_learning,
        &settings.learned_execution_stats,
    );
    let imported_execution_learning = false;
    let execution_learning_ms = execution_learning_started.elapsed().as_secs_f64() * 1_000.0;
    let learned_type = execution_learning
        .learned_order_type
        .as_deref()
        .and_then(|name| serde_json::from_value::<AutoOrderType>(serde_json::json!(name)).ok())
        .unwrap_or(baseline_type);
    let side_depth = deep_book
        .map(|assessment| {
            if signal.direction == "bullish" {
                assessment.ask_depth_10bps
            } else {
                assessment.bid_depth_10bps
            }
        })
        .unwrap_or(0.0);
    let depth_ratio = if side_depth > 0.0 {
        notional * quote_rate / side_depth
    } else {
        0.0
    };
    let schedule_depth_threshold = execution_learning.schedule_depth_threshold;
    let schedule_threshold_samples = execution_learning.schedule_threshold_samples;
    let depth_ratio_bucket = schedule_depth_ratio_bucket(depth_ratio);
    let learned_order_type = if force_ioc_fallback {
        AutoOrderType::Ioc
    } else if exploratory {
        // Exploratory entries stay passive unless a stronger selected signal
        // supersedes its own still-unfilled maker order through IOC fallback.
        AutoOrderType::PostOnlyLimit
    } else {
        score_execution_order_type(
            signal,
            settings.risk_appetite,
            notional * quote_rate,
            baseline_type,
            learned_type,
            deep_book,
            schedule_depth_threshold,
        )
    };
    let order_type = learned_order_type;
    let order_type_name = serde_json::to_value(order_type)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let profile = execution_learning
        .parameter_profiles
        .get(&order_type_name)
        .copied()
        .unwrap_or(0);
    let execution_params = parameter_profile(baseline_params, profile);
    *state.latest_execution_parameters.lock().await = Some(LatestExecutionParameters {
        timestamp: now_ms,
        symbol: signal.symbol.clone(),
        context: context.clone(),
        baseline_order_type: format!("{baseline_type:?}"),
        selected_order_type: format!("{order_type:?}"),
        profile,
        vwap_duration_minutes: execution_params.vwap_duration_minutes,
        vwap_participation_percent: execution_params.vwap_participation_rate * 100.0,
        schedule_depth_threshold,
        proposed_depth_ratio: depth_ratio,
        schedule_threshold_samples,
        limit_offset_bps: execution_params.limit_offset_bps,
        trigger_offset_bps: execution_params.trigger_offset_bps,
        trailing_distance_percent: execution_params.trailing_distance_percent,
    });
    let learning_context = format!("{context}:P{profile}:depth:{depth_ratio_bucket}");
    drop(settings);
    let side = if signal.direction == "bullish" {
        "buy"
    } else {
        "sell"
    };
    Ok(SignalExecutionPlan {
        exploratory,
        effective_stop_loss_percent,
        effective_take_profit_percent,
        exit_parameter_provenance,
        horizon_take_profit_percent,
        notional,
        minimum_book_order,
        stop_headroom_multiplier,
        deep_book,
        deep_book_ms,
        side,
        order_type,
        profile,
        execution_params,
        learning_context,
        execution_learning_ms,
        imported_execution_learning,
        exploration_risk_adjustment: ExplorationRiskAdjustment {
            scale: entry_risk_scale,
            ..exploration_risk_adjustment
        },
    })
}

#[cfg(test)]
mod captured_maximum_hold_specification_tests {
    use super::*;

    #[test]
    fn entry_provenance_captures_registered_hold_days_bounds_only() {
        let specification =
            captured_maximum_hold_days_specification(Some(Strategy::Rsi2OversoldRebound));
        let captured = &specification["maximum_hold_days"];
        let registered = Strategy::Rsi2OversoldRebound
            .parameter_specs()
            .into_iter()
            .find(|spec| spec.key == StrategyParameterKey::MaximumHoldDays)
            .unwrap();
        assert_eq!(specification["schema_version"], 1);
        assert_eq!(captured["key"], "maximum_hold_days");
        assert_eq!(captured["unit"], "days");
        assert_eq!(captured["default"], registered.default);
        assert_eq!(captured["min"], registered.min);
        assert_eq!(captured["max"], registered.max);
        assert_eq!(captured["step"], registered.step);
        assert_eq!(
            captured_maximum_hold_days_specification(None)["maximum_hold_days"],
            serde_json::Value::Null
        );
    }
}

#[cfg(test)]
mod risk_adjusted_monthly_momentum_sizing_tests {
    use super::*;

    #[test]
    fn strategy_uses_volatility_multiplier_and_fails_closed_when_missing() {
        let strategy = Some(Strategy::RiskAdjustedMonthlyMomentum);
        assert_eq!(
            signal_strategy_order_size_multiplier(
                strategy,
                Some(&serde_json::json!({
                    "strategy_order_size_multiplier": 0.4
                }))
            )
            .unwrap(),
            0.4
        );
        assert!(signal_strategy_order_size_multiplier(strategy, None).is_err());
        assert!(signal_strategy_order_size_multiplier(
            strategy,
            Some(&serde_json::json!({
                "strategy_order_size_multiplier": 2.0
            }))
        )
        .is_err());
        assert_eq!(
            signal_strategy_order_size_multiplier(Some(Strategy::Donchian55Btc200), None).unwrap(),
            1.0
        );
    }

    #[test]
    fn recent_strategy_learning_includes_scout_outcomes_across_symbols() {
        let strategy = Strategy::Donchian55Btc200;
        let mut settings = Settings::default();
        for (symbol, samples, positive, realized_pnl) in [
            ("BTC-USDT", 1, 1, 2.0),
            ("ETH-USDT", 1, 0, -1.0),
            ("SOL-USDT", 1, 1, 0.5),
        ] {
            let parameters = BTreeMap::new();
            let profile_id = strategy::profile_id(symbol, strategy.as_str(), &parameters);
            settings.learned_profiles.insert(
                format!("{symbol}:{}", strategy.as_str()),
                strategy::StrategyProfile {
                    profile_id,
                    version: 1,
                    symbol: symbol.to_owned(),
                    strategy: strategy.as_str().to_owned(),
                    parameters,
                    learning_samples: samples,
                    positive_samples: positive,
                    realized_pnl,
                },
            );
        }

        let stats = strategy_learning_stats_across_symbols(&settings, strategy);
        assert_eq!(stats.samples, 3);
        assert_eq!(stats.positive, 2);
        assert_eq!(stats.realized_pnl, 1.5);
    }
}

#[cfg(test)]
mod signal_execution_budget_tests {
    use super::*;

    fn exploration_signal(timestamp: u64, walk_forward: Option<serde_json::Value>) -> Signal {
        let strategy = Strategy::Donchian20Btc200;
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .filter(|spec| {
                matches!(
                    spec.key,
                    StrategyParameterKey::ScoutMinimumWalkForwardSamples
                        | StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds
                )
            })
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let mut signal = signal(strategy.as_str(), 1.0, timestamp);
        let mut decision = serde_json::json!({"strategy_parameters": parameters});
        if let Some(evidence) = walk_forward {
            decision["strategy_walk_forward"] = evidence;
        }
        signal.strategy_decision = Some(decision);
        signal
    }

    #[test]
    fn selected_exploration_bypasses_absent_or_stale_evidence_but_strict_entry_does_not() {
        let now_ms = current_time_ms();
        let mut settings = Settings::default();
        settings
            .learned_strategy_size_multipliers
            .insert(Strategy::Donchian20Btc200.as_str().to_owned(), 0.0);
        let stale_evidence = serde_json::json!({
            "sampleCount": 100,
            "lastSampleTimestampMs": 1,
            "effectiveSampleSize": 100.0,
            "expectancyCiLowPercent": -1.0,
        });

        for evidence in [None, Some(stale_evidence)] {
            let signal = exploration_signal(now_ms, evidence);
            assert_eq!(
                strategy_entry_walk_forward_gate(
                    &settings,
                    &signal,
                    Some(Strategy::Donchian20Btc200),
                    false,
                    false,
                    true,
                    now_ms,
                ),
                Ok(()),
                "selected exploration remains available to collect fresh evidence"
            );
        }

        let strict_signal = exploration_signal(now_ms, None);
        let strict = strategy_entry_walk_forward_gate(
            &settings,
            &strict_signal,
            Some(Strategy::Donchian20Btc200),
            false,
            false,
            false,
            now_ms,
        );
        let context = EntryDecisionContext::from_settings(&settings, 1);
        let context_strict = strategy_entry_walk_forward_gate(
            &context,
            &strict_signal,
            Some(Strategy::Donchian20Btc200),
            false,
            false,
            false,
            now_ms,
        );
        assert!(strict.is_err());
        assert_eq!(strict, context_strict);
        assert!(strict.unwrap_err().contains("walk_forward_missing"));
    }

    #[test]
    fn exploratory_notional_stays_risk_capped_and_deep_book_floor_tracks_small_probe() {
        let mut settings = Settings::default();
        settings.max_order_notional = 1_000.0;
        settings.risk_limited_sizing = true;
        settings.exploration_percent = 50.0;
        let exploration_cap = exploratory_notional_cap(&settings, 1.0);
        assert_eq!(exploration_cap, 500.0);
        assert_eq!(risk_bounded_order_cap(&settings, exploration_cap), 250.0);
        for (initial_cap, expected) in [(249.99, 249.99), (250.0, 250.0), (250.01, 250.0)] {
            assert_eq!(
                risk_bounded_order_cap(&settings, initial_cap),
                expected,
                "risk cap at {initial_cap} with 25% of a 1000.00 notional maximum"
            );
        }

        settings.exploration_percent = 0.5;
        let small_probe =
            risk_bounded_order_cap(&settings, exploratory_notional_cap(&settings, 1.0));
        assert_eq!(small_probe, 5.0);
        assert_eq!(minimum_book_order_for_entry(true, small_probe), 5.0);
        assert_eq!(minimum_book_order_for_entry(false, small_probe), 10.0);
        for (notional, exploratory_minimum) in [(9.99, 9.99), (10.0, 10.0), (10.01, 10.0)] {
            assert_eq!(
                minimum_book_order_for_entry(true, notional),
                exploratory_minimum,
                "exploratory deep-book requirement at notional {notional}"
            );
            assert_eq!(minimum_book_order_for_entry(false, notional), 10.0);
        }
    }

    #[test]
    fn selected_stop_preserves_pre_overlay_monetary_risk_and_existing_caps() {
        let base_notional = 400.0;
        let reference_stop = 0.50;
        // The combined estimate includes the existing round-trip fee and
        // execution-cost reserve supplied by the caller.
        let round_trip_fee_and_cost_bps = 20.0;
        let reference_risk = base_notional * (reference_stop + 0.20) / 100.0;

        let wider_stop_notional = stop_risk_bounded_notional(
            base_notional,
            reference_stop,
            1.00,
            round_trip_fee_and_cost_bps,
        );
        assert!((wider_stop_notional - 400.0 * 0.70 / 1.20).abs() < 1e-9);
        assert!((wider_stop_notional * (1.00 + 0.20) / 100.0 - reference_risk).abs() < 1e-9);

        let mut previous_width_notional = base_notional;
        for stop_width_percent in [0.60, 0.75, 1.00, 1.50, 2.00] {
            let notional = stop_risk_bounded_notional(
                base_notional,
                reference_stop,
                stop_width_percent,
                round_trip_fee_and_cost_bps,
            );
            assert!(notional <= previous_width_notional);
            assert!(
                notional * (stop_width_percent + 0.20) / 100.0 <= reference_risk + 1e-9,
                "stop width {stop_width_percent}% exceeded the pre-overlay risk allowance"
            );
            previous_width_notional = notional;
        }

        // A partial fill realizes the same bounded risk in proportion to the
        // filled notional; it cannot consume the unfilled order's allowance.
        for fill_fraction in [0.10, 0.50, 1.0] {
            let partial_notional = wider_stop_notional * fill_fraction;
            let partial_loss = partial_notional * (1.00 + 0.20) / 100.0;
            assert!(partial_loss <= reference_risk * fill_fraction + 1e-9);
        }

        // Higher sourced fee/slippage estimates are part of the same
        // per-notional loss basis; sizing remains capped by the unchanged
        // initial notional budget and invalid costs still fail closed.
        let with_execution_cost = stop_risk_bounded_notional(
            base_notional,
            reference_stop,
            1.00,
            round_trip_fee_and_cost_bps + 15.0,
        );
        assert!(with_execution_cost <= base_notional);
        let higher_cost_risk =
            with_execution_cost * (1.00 + (round_trip_fee_and_cost_bps + 15.0) / 100.0) / 100.0;
        let higher_cost_reference =
            base_notional * (reference_stop + (round_trip_fee_and_cost_bps + 15.0) / 100.0) / 100.0;
        assert!(higher_cost_risk <= higher_cost_reference + 1e-9);

        // A narrower profile may reduce risk, but cannot increase the existing
        // order/capital cap to spend the unused allowance.
        let tighter_notional = stop_risk_bounded_notional(
            base_notional,
            reference_stop,
            0.25,
            round_trip_fee_and_cost_bps,
        );
        assert_eq!(tighter_notional, base_notional);
        assert!(tighter_notional * (0.25 + 0.20) / 100.0 < reference_risk);

        // The actual available-capital reservation remains a separate hard
        // cap before stop sizing, and the helper cannot exceed it.
        let available_capital = 75.0;
        let capital_capped = stop_risk_bounded_notional(
            base_notional.min(available_capital),
            reference_stop,
            1.00,
            round_trip_fee_and_cost_bps,
        );
        assert!(capital_capped <= available_capital);
        assert!(capital_capped < available_capital);

        assert_eq!(
            stop_risk_bounded_notional(base_notional, reference_stop, 0.0, 20.0),
            0.0,
            "a missing or invalid selected protective stop must fail closed"
        );
        for (selected_stop, expected) in [(-0.001, 0.0), (0.0, 0.0), (0.001, base_notional)] {
            assert_eq!(
                stop_risk_bounded_notional(base_notional, reference_stop, selected_stop, 0.0,),
                expected,
                "selected stop {selected_stop} at the positive-stop validity boundary"
            );
        }
        assert_eq!(
            stop_risk_bounded_notional(base_notional, reference_stop, 1.0, f64::NAN),
            0.0,
            "invalid cost evidence must fail closed"
        );
    }

    #[test]
    fn structural_stop_requires_sourced_finite_nonnegative_adverse_reserve_only_when_wider() {
        assert_eq!(structural_stop_adverse_reserve_bps(false, None), Ok(0.0));
        assert_eq!(
            structural_stop_adverse_reserve_bps(true, None),
            Err("structural_stop_adverse_gap_reserve_unavailable_or_invalid")
        );
        for invalid in [f64::NAN, f64::INFINITY, -f64::EPSILON] {
            assert_eq!(
                structural_stop_adverse_reserve_bps(true, Some(invalid)),
                Err("structural_stop_adverse_gap_reserve_unavailable_or_invalid")
            );
        }
        assert_eq!(
            structural_stop_adverse_reserve_bps(true, Some(0.0)),
            Ok(0.0)
        );
        assert_eq!(
            structural_stop_adverse_reserve_bps(true, Some(12.5)),
            Ok(12.5)
        );
    }

    fn signal(strategy: &str, strength: f64, timestamp: u64) -> Signal {
        Signal {
            range_location: None,
            symbol: "ETH-USDT".into(),
            direction: "bullish".into(),
            strength,
            timestamp,
            stale: false,
            score: strength,
            ranging_probability: None,
            components: SignalComponents::default(),
            strategy_candidate: true,
            strategy: Some(strategy.into()),
            strategy_decision: None,
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: Some(serde_json::json!({"selection_mode":"exploratory"})),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        }
    }

    #[test]
    fn execution_parameter_selection_fails_closed_and_exploration_balances_profiles() {
        let now = current_time_ms();
        let candidate = (now..now + 100)
            .map(|timestamp| signal(Strategy::Donchian20Btc200.as_str(), 0.8, timestamp))
            .find(|candidate| !should_explore_execution_profile(candidate, AutoOrderType::Limit))
            .expect("bounded search finds a signal outside the 1-in-10 exploration cohort");

        let context = "long:trend:ETH-USDT";
        let mut learning = BTreeMap::new();
        for (profile, samples, fills, cost) in
            [(0, 20, 20, 10.0), (1, 20, 20, -10.0), (2, 20, 20, -20.0)]
        {
            learning.insert(
                format!("{context}:P{profile}:ETH-USDT:exec:Limit"),
                ExecutionLearningStats {
                    samples,
                    filled_samples: fills,
                    fill_rate_total: fills as f64,
                    cost_notional: 1_000.0,
                    all_in_cost_notional_bps: cost,
                    updated_at_ms: now,
                },
            );
        }

        assert_eq!(
            execution_parameter_profile(
                context,
                AutoOrderType::Limit,
                &candidate,
                &learning,
                false,
            ),
            0,
            "fill and cost aggregates cannot promote a learned profile"
        );
        assert_eq!(
            execution_parameter_profile(context, AutoOrderType::Ioc, &candidate, &learning, true,),
            0,
            "profile exploration cannot alter IOC or emergency execution priority"
        );

        learning.insert(
            format!("{context}:P0:ETH-USDT:exec:Limit"),
            ExecutionLearningStats {
                samples: 30,
                ..learning[&format!("{context}:P0:ETH-USDT:exec:Limit")].clone()
            },
        );
        assert_eq!(
            execution_parameter_profile(context, AutoOrderType::Limit, &candidate, &learning, true,),
            1,
            "bounded exploration deterministically assigns the least-observed profile"
        );
        assert_eq!(
            execution_parameter_profile(context, AutoOrderType::Limit, &candidate, &learning, true,),
            1,
            "retries preserve the same assignment for the same evidence snapshot"
        );
    }

    #[test]
    fn execution_learning_decision_keeps_order_type_baseline_without_net_outcomes() {
        let now = current_time_ms();
        let context = "long:trend:ETH-USDT";
        let candidate = (now..now + 100)
            .map(|timestamp| signal(Strategy::Donchian20Btc200.as_str(), 0.8, timestamp))
            .find(|candidate| !should_explore_execution_profile(candidate, AutoOrderType::Limit))
            .expect("bounded search finds a signal outside the 1-in-10 exploration cohort");
        let mut learning = BTreeMap::new();
        for (kind, cost_bps) in [(AutoOrderType::Limit, 100.0), (AutoOrderType::Market, -1.0)] {
            for profile in 0..PARAMETER_PROFILE_COUNT {
                learning.insert(
                    format!("{context}:P{profile}:ETH-USDT:exec:{kind:?}"),
                    ExecutionLearningStats {
                        samples: 100,
                        filled_samples: 100,
                        fill_rate_total: 100.0,
                        cost_notional: 10_000.0,
                        all_in_cost_notional_bps: cost_bps * 10_000.0,
                        updated_at_ms: now,
                    },
                );
            }
        }

        assert_eq!(
            learned_execution_order_type(context, AutoOrderType::Limit, &learning, true),
            Some("Market".to_owned()),
            "the synthetic aggregate evidence would otherwise promote the cheaper order type"
        );
        let decision = execution_learning_decision(
            context,
            AutoOrderType::Limit,
            &candidate,
            0.5,
            false,
            &learning,
            &BTreeMap::new(),
        );
        assert_eq!(
            decision.learned_order_type,
            Some("Limit".to_owned()),
            "production learning decision must stay at baseline without net opportunity outcomes"
        );
    }

    fn signal_with_edge(
        strategy: &str,
        strength: f64,
        timestamp: u64,
        lower_bound_percent: Option<serde_json::Value>,
        sample_timestamp_ms: u64,
    ) -> Signal {
        let mut signal = signal(strategy, strength, timestamp);
        let mut decision = serde_json::json!({
            "strategy_parameters": {
                "scout_minimum_walk_forward_samples": 3.0,
                "scout_maximum_evidence_age_seconds": 86400.0
            }
        });
        if let Some(lower_bound) = lower_bound_percent {
            signal.entry_gate = Some(serde_json::json!({"selection_mode":"strict"}));
            decision["strategy_walk_forward"] = serde_json::json!({
                "sampleCount": 3,
                "effectiveSampleSize": 3.0,
                "expectancyCiLowPercent": lower_bound,
                "lastSampleTimestampMs": sample_timestamp_ms
            });
        }
        signal.strategy_decision = Some(decision);
        signal
    }

    fn strict_walk_forward_signal(now_ms: u64, sample_count: usize, sample_age_ms: u64) -> Signal {
        let strategy = Strategy::Donchian20Btc200;
        let mut candidate = signal(strategy.as_str(), 0.8, now_ms);
        candidate.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": {
                "scout_minimum_walk_forward_samples": 3.0,
                "scout_maximum_evidence_age_seconds": 86400.0
            },
            "strategy_walk_forward": {
                "sampleCount": sample_count,
                "effectiveSampleSize": sample_count as f64,
                "expectancyCiLowPercent": 1.0,
                "lastSampleTimestampMs": now_ms - sample_age_ms
            }
        }));
        candidate
    }

    #[test]
    fn strict_walk_forward_count_and_freshness_boundaries_fail_closed_in_order() {
        let now_ms = 2_000_000_000_000;
        for (sample_count, expected_reason) in [
            (2, "walk_forward_insufficient_samples"),
            (3, "walk_forward_history_coverage_incomplete_or_unknown"),
            (4, "walk_forward_history_coverage_incomplete_or_unknown"),
        ] {
            let candidate = strict_walk_forward_signal(now_ms, sample_count, 1_000);
            let error =
                validated_strategy_entry_edge_at(&candidate, Strategy::Donchian20Btc200, now_ms)
                    .unwrap_err();
            assert!(
                error.contains(expected_reason),
                "{sample_count} samples: {error}"
            );
        }

        let maximum_age_ms = 86_400_000;
        for (sample_age_ms, expected_reason) in [
            (
                maximum_age_ms - 1,
                "walk_forward_history_coverage_incomplete_or_unknown",
            ),
            (
                maximum_age_ms,
                "walk_forward_history_coverage_incomplete_or_unknown",
            ),
            (maximum_age_ms + 1, "walk_forward_stale"),
        ] {
            let candidate = strict_walk_forward_signal(now_ms, 3, sample_age_ms);
            let error =
                validated_strategy_entry_edge_at(&candidate, Strategy::Donchian20Btc200, now_ms)
                    .unwrap_err();
            assert!(
                error.contains(expected_reason),
                "sample age {sample_age_ms}ms: {error}"
            );
        }
    }

    #[test]
    fn effective_profile_adapter_keeps_strict_candidates_fail_closed_across_supported_directions() {
        let now_ms = 2_000_000_000_000;
        for strategy in Strategy::all() {
            if strategy.is_dated_carry() || strategy.is_legacy_composite() {
                continue;
            }
            let directions: &[&str] = if strategy.is_live_insight() {
                &["bullish", "bearish"]
            } else {
                &["bullish"]
            };
            for direction in directions {
                let learned_parameters = strategy
                    .parameter_specs()
                    .into_iter()
                    .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                    .collect::<BTreeMap<_, _>>();
                let profile_symbol = "ETH-USDT";
                let parameters = strategy::effective_parameter_values(
                    strategy,
                    profile_symbol,
                    &learned_parameters,
                    &BTreeMap::new(),
                    None,
                );
                let profile_id =
                    strategy::profile_id(profile_symbol, strategy.as_str(), &parameters);
                let profile_version: u64 = 4;
                let mut settings = Settings::default();
                settings.learned_profiles.insert(
                    format!("{profile_symbol}:{}", strategy.as_str()),
                    strategy::StrategyProfile {
                        profile_id: profile_id.clone(),
                        version: profile_version,
                        symbol: profile_symbol.to_owned(),
                        strategy: strategy.as_str().to_owned(),
                        parameters: learned_parameters,
                        learning_samples: 20,
                        positive_samples: 12,
                        realized_pnl: 1.0,
                    },
                );

                let mut candidate = signal(strategy.as_str(), 0.8, now_ms);
                candidate.symbol = profile_symbol.to_owned();
                candidate.direction = (*direction).to_owned();
                candidate.score = if *direction == "bullish" { 0.8 } else { -0.8 };
                candidate.strategy_decision = Some(serde_json::json!({
                    "strategy_parameters": {}
                }));
                inject_learned_parameters(&settings, &mut candidate);

                let effective = signal_strategy_parameters(&candidate);
                assert_eq!(effective, parameters);
                assert_eq!(
                    candidate.strategy_decision.as_ref().unwrap()["learning_profile_id"],
                    profile_id
                );
                assert_eq!(
                    candidate.strategy_decision.as_ref().unwrap()["learning_profile_version"],
                    profile_version
                );
                let min_samples = effective["scout_minimum_walk_forward_samples"] as usize;
                let decision = candidate.strategy_decision.as_mut().unwrap();
                decision["strategy_walk_forward"] = serde_json::json!({
                    "sampleCount": min_samples,
                    "effectiveSampleSize": min_samples as f64,
                    "expectancyCiLowPercent": 0.1,
                    "lastSampleTimestampMs": now_ms - 1_000,
                    "historyCoverage": "partial"
                });
                assert_eq!(
                    validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
                    "walk_forward_history_coverage_incomplete_or_unknown",
                    "{} {direction} at effective profile {} v{}",
                    strategy.as_str(),
                    profile_id,
                    profile_version
                );
            }
        }
    }

    #[test]
    fn legacy_metrics_select_only_bounded_exploration_without_full_certificate() {
        let now_ms = 2_000_000_000_000;
        let strategy = Strategy::LiveTradeFlow;
        let mut candidate = signal(strategy.as_str(), 0.8, now_ms);
        candidate.entry_gate = Some(serde_json::json!({"selection_mode":"strict"}));
        let parameters = BTreeMap::from([
            ("scout_minimum_walk_forward_samples".to_owned(), 3.0),
            ("scout_maximum_evidence_age_seconds".to_owned(), 86400.0),
        ]);
        candidate.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": parameters,
            "strategy_walk_forward": {
                "sampleCount": 3,
                "effectiveSampleSize": 3.0,
                "expectancyCiLowPercent": 0.1,
                "lastSampleTimestampMs": now_ms - 1_000
            }
        }));
        let signals = [candidate.clone()];
        let selected = [&signals[0]];
        let dashboard = dashboard(signals.to_vec());
        let thresholds = BTreeMap::new();
        let positions = BTreeMap::new();

        let selection = select_cycle_signal(SignalSelectionInput {
            dashboard: &dashboard,
            signals: &signals,
            fresh_directional: &selected,
            now: now_ms,
            inferred_direction_count: 0,
            neutral_direction_floor: 0.15,
            stale_signal_count: 0,
            stalest_signal_age_seconds: 0,
            stale_symbols: &[],
            non_directional_count: 0,
            position_blocked_count: 0,
            position_block_details: &[],
            learning_thresholds: &thresholds,
            risk_appetite: 1.0,
            open_positions: &positions,
            active_portfolio_revision: None,
            max_entries_per_auto_position: 3,
            exploratory_execution_authorized: true,
        })
        .unwrap_or_else(|_| panic!("legacy metric precheck considers this signal eligible"));
        assert!(selection.exploratory);
        assert_eq!(
            selection.signal.strategy.as_deref(),
            Some(strategy.as_str())
        );

        assert_eq!(
            validated_strategy_entry_edge_at(selection.signal, strategy, now_ms).unwrap_err(),
            "walk_forward_history_coverage_incomplete_or_unknown"
        );
        assert!(strategy_entry_walk_forward_gate(
            &Settings::default(),
            selection.signal,
            Some(strategy),
            false,
            false,
            selection.exploratory,
            now_ms,
        )
        .is_ok());

        let mut settings = Settings::default();
        settings.strategies = vec![strategy];
        settings.daily_notional_limit = 500.0;
        let allocations = shared_candidate_allocations(
            &settings,
            &dashboard,
            now_ms,
            Some((selection.signal, selection.exploratory)),
        );
        let allocation = allocations
            .get(&(
                strategy.as_str().to_owned(),
                selection.signal.symbol.clone(),
                "intraday".to_owned(),
            ))
            .expect("the selected signal receives bounded exploratory allocation");
        assert_eq!(allocation.state, "exploratory");
        assert_eq!(allocation.effective_allocation, 2.0);
    }

    #[test]
    fn authorized_qepr_candidates_compete_for_one_shared_strict_pool() {
        let now_ms = 2_000_000_000_000;
        let identity = strategy::CandidateConfigurationIdentity {
            candidate_id: "DAY001".into(),
            configuration_version: 3,
            content_hash: format!("sha256:{}", "a".repeat(64)),
        };
        let mut candidate = Signal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 1.0,
            score: 1.0,
            timestamp: now_ms,
            stale: false,
            strategy_candidate: true,
            strategy: Some("qepr_candidate".into()),
            strategy_decision: Some(serde_json::json!({
                "candidate_configuration_identity": identity,
                "configured_candidate_evaluation": {
                    "timeframe":"1d",
                    "evaluated_at_ms":now_ms,
                    "signal_close_time_ms":now_ms,
                    "entry_conditions_met":true,
                    "regime_conditions_met":true
                },
                "qepr_strict_entry_evidence": {
                    "schema_version":1,
                    "selection_mode":"strict_paper",
                    "portfolio_revision_id":"portfolio-r3-test",
                    "candidate_configuration_identity": {
                        "candidateId":"DAY001",
                        "configurationVersion":3,
                        "contentHash":format!("sha256:{}", "a".repeat(64))
                    },
                    "source_candle_identity":"epoch:source-record",
                    "paper_parity_gate_enabled":true,
                    "completed_candle":true
                }
            })),
            ..Signal::default()
        };
        let mut settings = Settings::default();
        settings.daily_notional_limit = 500.0;
        settings.dated_carry_reserved_usd = 125.0;
        let candidate_dashboard = dashboard(vec![candidate.clone()]);

        let allocations = shared_candidate_allocations(
            &settings,
            &candidate_dashboard,
            now_ms,
            Some((&candidate, false)),
        );
        let key = configured_candidate_allocation_key(&candidate).unwrap();
        let allocation = allocations
            .get(&key)
            .expect("authorized QEPR identity participates in the shared strict pool");
        assert_eq!(allocation.state, "qepr_shared_strict");
        assert_eq!(allocation.effective_allocation, 375.0);
        assert!(allocation.reason.contains("single shared pool"));

        let mut observation_only = candidate.clone();
        observation_only.strategy_decision.as_mut().unwrap()["qepr_strict_entry_evidence"]
            ["paper_parity_gate_enabled"] = serde_json::Value::Bool(false);
        let observation_dashboard = dashboard(vec![observation_only.clone()]);
        let observation_allocations = shared_candidate_allocations(
            &settings,
            &observation_dashboard,
            now_ms,
            Some((&observation_only, true)),
        );
        assert!(observation_allocations.is_empty());

        candidate.strategy_decision.as_mut().unwrap()["candidate_configuration_identity"] = serde_json::json!({
        "candidateId":"DAY009",
        "configurationVersion":3,
        "contentHash":format!("sha256:{}", "b".repeat(64))
        });
        assert_ne!(configured_candidate_allocation_key(&candidate), Some(key));
    }

    #[test]
    fn malformed_selected_qepr_identity_cannot_authorize_another_candidate() {
        let now_ms = 2_000_000_000_000;
        let identity = strategy::CandidateConfigurationIdentity {
            candidate_id: "DAY001".into(),
            configuration_version: 3,
            content_hash: format!("sha256:{}", "a".repeat(64)),
        };
        let valid = Signal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 1.0,
            score: 1.0,
            timestamp: now_ms,
            stale: false,
            strategy_candidate: true,
            strategy: Some("qepr_candidate".into()),
            strategy_decision: Some(serde_json::json!({
                "candidate_configuration_identity": identity,
                "configured_candidate_evaluation": {"timeframe":"1d"}
            })),
            ..Signal::default()
        };
        let selected_without_identity = Signal {
            symbol: valid.symbol.clone(),
            direction: "bullish".into(),
            strength: 1.0,
            score: 1.0,
            timestamp: now_ms,
            stale: false,
            strategy_candidate: true,
            strategy: Some("qepr_candidate".into()),
            ..Signal::default()
        };
        let settings = Settings::default();
        let dashboard = dashboard(vec![valid.clone()]);

        assert!(shared_candidate_allocations(
            &settings,
            &dashboard,
            now_ms,
            Some((&selected_without_identity, true)),
        )
        .is_empty());
    }

    fn context_return_key(signal: &Signal) -> String {
        let strategy = signal.strategy.as_deref().unwrap();
        let profile = strategy::profile_id(
            &signal.symbol,
            strategy,
            &signal_strategy_parameters(signal),
        );
        format!("{profile}|{}", market_context(signal))
    }

    #[test]
    fn progressive_paper_sizing_rewards_profitable_net_evidence_and_reduces_losses() {
        let now = 1_800_000_000_000_u64;
        let mut signal = exploration_signal(now, None);
        signal.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
        let key = context_return_key(&signal);
        let samples = |values: &[f64]| {
            values
                .iter()
                .enumerate()
                .map(|(index, value)| (now - (values.len() - index) as u64 * 86_400_000, *value))
                .collect::<Vec<_>>()
        };
        let mut settings = Settings::default();
        settings.strategies = vec![Strategy::Donchian20Btc200];
        settings.daily_notional_limit = 500.0;
        let allocation = |settings: &Settings| {
            shared_candidate_allocations(settings, &dashboard(vec![signal.clone()]), now, None)
                .values()
                .map(|candidate| candidate.effective_allocation)
                .sum::<f64>()
        };
        let cold_start = progressive_exploration_size_multiplier(&signal, &settings, now);
        let cold_start_allocation = allocation(&settings);
        settings
            .recent_profile_context_returns
            .insert(key.clone(), samples(&[0.005, 0.005]));
        let early_profit = progressive_exploration_size_multiplier(&signal, &settings, now);
        let early_profit_allocation = allocation(&settings);
        settings.recent_profile_context_returns.insert(
            key.clone(),
            samples(&[0.005, 0.005, 0.005, 0.005, 0.005, 0.005]),
        );
        let accumulated_profit = progressive_exploration_size_multiplier(&signal, &settings, now);
        assert!(early_profit > cold_start);
        assert!(accumulated_profit > early_profit);
        assert!(early_profit_allocation > cold_start_allocation);
        assert!(allocation(&settings) > early_profit_allocation);

        // A high hit rate with a loss-heavy tail has negative net expectancy;
        // a lower hit-rate strategy with positive payoff has more allocation.
        settings
            .recent_profile_context_returns
            .insert(key.clone(), samples(&[1.0, 1.0, 1.0, 1.0, -8.0]));
        let high_win_rate_loser = progressive_exploration_size_multiplier(&signal, &settings, now);
        let losing_profile_allocation = allocation(&settings);
        settings
            .recent_profile_context_returns
            .insert(key.clone(), samples(&[-0.5, -0.5, -0.5, 2.0, 2.0]));
        let lower_win_rate_profitable =
            progressive_exploration_size_multiplier(&signal, &settings, now);
        assert!(lower_win_rate_profitable > high_win_rate_loser);
        assert!(losing_profile_allocation < early_profit_allocation);

        settings.learned_execution_stats.insert(
            format!("{}:exec:PostOnlyLimit", market_context(&signal)),
            strategy::ExecutionLearningStat {
                samples: 10,
                filled_samples: 0,
                fill_rate_total: 0.0,
                cost_notional: 1_000.0,
                all_in_cost_notional_bps: 500.0,
                updated_at_ms: now,
            },
        );
        let poor_execution = progressive_exploration_size_multiplier(&signal, &settings, now);
        assert!(poor_execution < lower_win_rate_profitable);

        let persisted = serde_json::to_vec(&settings).unwrap();
        let recovered: Settings = serde_json::from_slice(&persisted).unwrap();
        assert_eq!(
            progressive_exploration_size_multiplier(&signal, &recovered, now),
            poor_execution,
            "restart must retain evidence and allocation confidence"
        );
        let mut after_downtime = signal.clone();
        after_downtime.timestamp = now + 30 * 86_400_000;
        let after_downtime_size = progressive_exploration_size_multiplier(
            &after_downtime,
            &recovered,
            after_downtime.timestamp,
        );
        assert!(
            after_downtime_size <= poor_execution,
            "downtime without new observations cannot grow allocation"
        );
    }

    #[test]
    fn zero_daily_returns_are_excluded_from_win_and_loss_partitions() {
        let (wins, losses) = partition_daily_returns(&[-0.5, 0.0, 0.75]);
        assert_eq!(wins, vec![&0.75]);
        assert_eq!(losses, vec![&-0.5]);
    }

    #[test]
    fn progressive_sizing_counts_observation_days_not_calendar_uptime_and_rejects_bad_evidence() {
        let now = 1_800_000_000_000_u64;
        let signal = exploration_signal(now, None);
        let key = context_return_key(&signal);
        let mut settings = Settings::default();
        settings.recent_profile_context_returns.insert(
            key.clone(),
            vec![(now - 4 * 86_400_000, 0.5), (now - 86_400_000, 0.5)],
        );
        let two_observation_days = progressive_exploration_size_multiplier(&signal, &settings, now);
        settings.recent_profile_context_returns.insert(
            key,
            vec![
                (now - 4 * 86_400_000, 0.5),
                (now - 4 * 86_400_000 + 1, 0.5),
                (now - 86_400_000, 0.5),
            ],
        );
        assert_eq!(
            progressive_exploration_size_multiplier(&signal, &settings, now),
            two_observation_days,
            "missing calendar days do not fabricate observations"
        );

        let invalid = serde_json::json!({
            "evidenceContractVersion": 3,
            "historyCoverage":"complete",
            "costCoverage":"partial",
            "searchFamilyCoverage":"complete",
            "sampleCount": 100,
            "positiveNetRate": 1.0,
            "averageNetReturnPercent": 1.0,
            "effectiveSampleSize": 100.0,
            "windowCount": 100,
            "expectancyCiLowPercent": 0.9,
            "expectancyCiHighPercent": 1.1,
            "lastSampleTimestampMs": now - 1,
            "evidenceScope":"exact_profile_unconditioned"
        });
        let invalid_signal = exploration_signal(now, Some(invalid));
        let baseline =
            progressive_exploration_size_multiplier(&invalid_signal, &Settings::default(), now);
        assert_eq!(baseline, MIN_SIGNAL_STRENGTH_SIZE_MULTIPLIER);
        assert!(!strict_strategy_entry_is_valid(
            &invalid_signal,
            now / 1_000
        ));
    }

    #[test]
    fn shared_exploration_pool_uses_correlated_return_risk_and_worst_case_for_sparse_pairs() {
        let now = 1_800_000_000_000_u64;
        let first = Strategy::Donchian20Btc200;
        let second = Strategy::Donchian55Btc200;
        let mut settings = Settings::default();
        settings.strategies = vec![first, second];
        settings.daily_notional_limit = 1_000.0;
        settings.exploration_percent = 20.0;
        let mut left = signal(first.as_str(), 1.0, now);
        let mut right = signal(second.as_str(), 1.0, now);
        left.symbol = "ETH-USDT".to_owned();
        right.symbol = "BTC-USDT".to_owned();
        let left_key = context_return_key(&left);
        let right_key = context_return_key(&right);
        let day = 86_400_000_u64;
        let returns = |inverse: bool| {
            (0..12)
                .map(|index| {
                    let positive = index % 2 == 0;
                    let value = if positive ^ inverse { 0.6 } else { -0.4 };
                    (now - (12 - index) * day, value)
                })
                .collect::<Vec<_>>()
        };
        settings
            .recent_profile_context_returns
            .insert(left_key.clone(), returns(false));
        settings
            .recent_profile_context_returns
            .insert(right_key.clone(), returns(false));
        let left_id = (
            first.as_str().to_owned(),
            left.symbol.clone(),
            "daily".into(),
        );
        let right_id = (
            second.as_str().to_owned(),
            right.symbol.clone(),
            "daily".into(),
        );
        let weights = BTreeMap::from([
            (left_id.clone(), (1.0, false)),
            (right_id.clone(), (1.0, false)),
        ]);
        let candidates = BTreeMap::from([(left_id.clone(), &left), (right_id.clone(), &right)]);
        let correlated =
            shared_allocation_correlation_factor(&weights, &candidates, &settings, now);

        settings
            .recent_profile_context_returns
            .insert(right_key, returns(true));
        let diversified =
            shared_allocation_correlation_factor(&weights, &candidates, &settings, now);
        assert!(diversified > correlated);

        settings.recent_profile_context_returns.remove(&left_key);
        let sparse = shared_allocation_correlation_factor(&weights, &candidates, &settings, now);
        assert!(sparse > 0.0);
        assert!(
            sparse < diversified,
            "unknown covariance uses a conservative bound"
        );
    }

    #[test]
    fn case_confidence_scales_size_and_respects_score_direction() {
        let weak = signal("live-momentum", 0.2, 1);
        let moderate = signal("live-momentum", 0.6, 1);
        let strong = signal("live-momentum", 1.0, 1);

        let weak_size = signal_confidence_size_multiplier(&weak);
        let moderate_size = signal_confidence_size_multiplier(&moderate);
        let strong_size = signal_confidence_size_multiplier(&strong);
        assert!(weak_size < moderate_size && moderate_size < strong_size);
        assert_eq!(strong_size, 1.0);

        let mut contradictory = strong;
        contradictory.score = -1.0;
        assert_eq!(signal_confidence_size_multiplier(&contradictory), 0.25);
    }

    #[test]
    fn confidence_sizing_score_sign_boundary_is_directional_and_not_an_entry_gate() {
        for (direction, side) in [("bullish", 1.0), ("bearish", -1.0)] {
            let mut opposite = signal("live-momentum", 1.0, 1);
            opposite.direction = direction.to_owned();
            opposite.score = -side * 0.001;
            let mut neutral = opposite.clone();
            neutral.score = 0.0;
            let mut aligned = opposite.clone();
            aligned.score = side * 0.001;

            assert_eq!(signal_confidence_size_multiplier(&opposite), 0.25);
            assert_eq!(signal_confidence_size_multiplier(&neutral), 0.25);
            assert!(signal_confidence_size_multiplier(&aligned) > 0.25);
        }
    }

    fn dashboard(best: Vec<Signal>) -> Dashboard {
        Dashboard {
            best,
            markets: Arc::new(BTreeMap::new()),
            queued_at: None,
            queue_wait_ms: None,
        }
    }

    #[test]
    fn recent_net_edge_and_learned_size_multiplier_handle_empty_profitable_and_losing_samples() {
        assert_eq!(recent_net_pnl_edge(&LearningStats::default()), None);
        let zero = LearningStats {
            recent_trade_pnls: vec![(current_time_ms(), 0.0)],
            ..LearningStats::default()
        };
        assert_eq!(recent_net_pnl_edge(&zero), Some(0.0));
        let wins = LearningStats {
            samples: 10,
            positive: 8,
            recent_trade_pnls: vec![(current_time_ms(), 5.0), (current_time_ms(), 3.0)],
            ..LearningStats::default()
        };
        let losses = LearningStats {
            samples: 10,
            positive: 2,
            recent_trade_pnls: vec![(current_time_ms(), -8.0), (current_time_ms(), 1.0)],
            ..LearningStats::default()
        };
        assert!(recent_net_pnl_edge(&wins).unwrap() > 0.0);
        assert!(learned_strategy_size_multiplier(&wins) > 1.0);
        assert!(recent_net_pnl_edge(&losses).unwrap() < 0.0);
        assert!(learned_strategy_size_multiplier(&losses) < 1.0);
        assert_eq!(
            learned_strategy_size_multiplier(&LearningStats::default()),
            1.0
        );
        assert_eq!(
            learned_strategy_size_multiplier(&LearningStats {
                samples: 2,
                positive: 3,
                ..LearningStats::default()
            }),
            1.0
        );
    }

    #[test]
    fn signal_weighted_daily_budget_leaves_unproven_variable_share_unused() {
        let mut settings = Settings::default();
        settings.strategies = vec![Strategy::Donchian20Btc200, Strategy::Donchian55Btc200];
        settings.daily_notional_limit = 500.0;
        settings.daily_strategy_notional_limit = 500.0;
        let no_signals = dashboard(Vec::new());
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &no_signals,
                Strategy::Donchian20Btc200,
                StrategyCategory::Daily,
                100_000
            ),
            0.0
        );
        let signals = dashboard(vec![
            signal("donchian-20-btc200", 1.0, 100_000),
            signal("donchian-20-btc200", 1.0, 100_000),
        ]);
        let favored = signal_weighted_strategy_budget(
            &settings,
            &signals,
            Strategy::Donchian20Btc200,
            StrategyCategory::Daily,
            100_000,
        );
        let other = signal_weighted_strategy_budget(
            &settings,
            &signals,
            Strategy::Donchian55Btc200,
            StrategyCategory::Daily,
            100_000,
        );
        assert!(favored > other);
        assert_eq!(other, 0.0);
        assert_eq!(favored, 2.5);
        assert!(favored + other < 500.0);

        let stale = dashboard(vec![signal("donchian-20-btc200", 1.0, 1)]);
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &stale,
                Strategy::Donchian20Btc200,
                StrategyCategory::Daily,
                100_000_000
            ),
            0.0
        );
    }

    #[test]
    fn selected_exploration_signal_age_includes_exact_daily_maximum() {
        let strategy = Strategy::Donchian20Btc200;
        let mut settings = Settings::default();
        settings.strategies = vec![strategy];
        settings.daily_notional_limit = 500.0;
        let now_ms = 2_000_000_000_000;
        let probe = signal(strategy.as_str(), 0.8, now_ms);
        let maximum_age_ms = signal_max_age_seconds(&probe) * 1_000;

        for (age_ms, expected) in [
            (maximum_age_ms - 1, true),
            (maximum_age_ms, true),
            (maximum_age_ms + 1, false),
        ] {
            let candidate = signal(strategy.as_str(), 0.8, now_ms - age_ms);
            let allocations = shared_candidate_allocations(
                &settings,
                &dashboard(Vec::new()),
                now_ms,
                Some((&candidate, true)),
            );
            assert_eq!(
                allocations.contains_key(&(
                    strategy.as_str().to_owned(),
                    candidate.symbol.clone(),
                    "daily".to_owned(),
                )),
                expected,
                "signal age {age_ms}ms at maximum {maximum_age_ms}ms"
            );
        }
    }

    #[test]
    fn shared_candidate_pool_requires_positive_unallocated_capital() {
        let strategy = Strategy::Donchian20Btc200;
        let now_ms = 100_000;
        let candidate = signal(strategy.as_str(), 0.8, now_ms);
        let dashboard = dashboard(Vec::new());
        for (reserved, expected_positive_allocation) in
            [(499.99, true), (500.0, false), (500.01, false)]
        {
            let mut settings = Settings::default();
            settings.strategies = vec![strategy];
            settings.daily_notional_limit = 500.0;
            settings.dated_carry_reserved_usd = reserved;
            let allocations = shared_candidate_allocations(
                &settings,
                &dashboard,
                now_ms,
                Some((&candidate, true)),
            );
            let allocation = allocations.get(&(
                strategy.as_str().to_owned(),
                candidate.symbol.clone(),
                "daily".to_owned(),
            ));
            assert_eq!(
                allocation.is_some_and(|snapshot| snapshot.effective_allocation > 0.0),
                expected_positive_allocation,
                "reserved capital {reserved} of 500.0"
            );
        }
    }

    #[test]
    fn candidates_without_validated_edge_receive_only_confidence_scaled_exploration() {
        let mut settings = Settings::default();
        settings.strategies = vec![Strategy::Donchian20Btc200, Strategy::Donchian55Btc200];
        settings.daily_notional_limit = 500.0;
        settings.daily_strategy_notional_limit = 500.0;
        let mut zero_weight = signal("donchian-55-btc200", 0.0, 100_000);
        zero_weight.direction = "bearish".into();
        let candidates = dashboard(vec![
            signal("donchian-20-btc200", 1.0, 100_000),
            zero_weight,
        ]);
        let positive = signal_weighted_strategy_budget(
            &settings,
            &candidates,
            Strategy::Donchian20Btc200,
            StrategyCategory::Daily,
            100_000,
        );
        let zero = signal_weighted_strategy_budget(
            &settings,
            &candidates,
            Strategy::Donchian55Btc200,
            StrategyCategory::Daily,
            100_000,
        );
        assert_eq!(zero, 0.0);
        assert!(positive > 0.0);
        assert!(positive < 125.0);
    }

    #[test]
    fn incomplete_legacy_edge_payload_does_not_grant_strict_variable_budget() {
        let now_ms = 100_000;
        let first = Strategy::Donchian20Btc200;
        let second = Strategy::Donchian55Btc200;
        let mut settings = Settings::default();
        settings.strategies = vec![first, second];
        settings.daily_notional_limit = 600.0;
        settings.daily_strategy_notional_limit = 600.0;
        settings
            .learned_strategy_size_multipliers
            .insert(first.as_str().into(), 1.2);

        let long = signal_with_edge(
            first.as_str(),
            1.0,
            now_ms,
            Some(serde_json::json!(1.0)),
            now_ms - 1_000,
        );
        let mut short = signal_with_edge(
            second.as_str(),
            0.25,
            now_ms,
            Some(serde_json::json!(2.0)),
            now_ms - 1_000,
        );
        short.direction = "bearish".into();
        short.score = -0.25;

        let candidates = dashboard(vec![long.clone(), short.clone()]);
        assert_eq!(
            validated_strategy_entry_edge_at(&long, first, now_ms).unwrap_err(),
            "walk_forward_history_coverage_incomplete_or_unknown"
        );
        assert_eq!(
            validated_strategy_entry_edge_at(&short, second, now_ms).unwrap_err(),
            "walk_forward_history_coverage_incomplete_or_unknown"
        );
        let first_budget = signal_weighted_strategy_budget(
            &settings,
            &candidates,
            first,
            StrategyCategory::Daily,
            now_ms,
        );
        let second_budget = signal_weighted_strategy_budget(
            &settings,
            &candidates,
            second,
            StrategyCategory::Daily,
            now_ms,
        );
        assert_eq!(first_budget, 0.0);
        assert_eq!(second_budget, 0.0);
        assert!(
            shared_candidate_allocations(&settings, &candidates, now_ms, None).is_empty(),
            "legacy edge fields without v3 coverage and lineage cannot allocate strict budget"
        );

        let mut contradictory = short;
        contradictory.score = 0.25;
        let mixed = dashboard(vec![long, contradictory]);
        let first_with_mixed = signal_weighted_strategy_budget(
            &settings,
            &mixed,
            first,
            StrategyCategory::Daily,
            now_ms,
        );
        let second_with_mixed = signal_weighted_strategy_budget(
            &settings,
            &mixed,
            second,
            StrategyCategory::Daily,
            now_ms,
        );
        assert_eq!(second_with_mixed, 0.0);
        assert_eq!(first_with_mixed, 0.0);
    }

    #[test]
    fn exploratory_floor_does_not_depend_on_unvalidated_edge_or_confidence_values() {
        let now_ms = 100_000;
        let first = Strategy::Donchian20Btc200;
        let second = Strategy::Donchian55Btc200;
        let mut settings = Settings::default();
        settings.strategies = vec![first, second];
        settings.daily_notional_limit = 600.0;
        settings.daily_strategy_notional_limit = 600.0;

        let mut lower_edge = signal_with_edge(
            first.as_str(),
            0.5,
            now_ms,
            Some(serde_json::json!(1.0)),
            now_ms - 1_000,
        );
        let mut higher_edge = signal_with_edge(
            second.as_str(),
            0.5,
            now_ms,
            Some(serde_json::json!(2.0)),
            now_ms - 1_000,
        );
        lower_edge.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
        higher_edge.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
        let edge_dashboard = dashboard(vec![lower_edge, higher_edge]);
        let lower_edge_budget = signal_weighted_strategy_budget(
            &settings,
            &edge_dashboard,
            first,
            StrategyCategory::Daily,
            now_ms,
        );
        let higher_edge_budget = signal_weighted_strategy_budget(
            &settings,
            &edge_dashboard,
            second,
            StrategyCategory::Daily,
            now_ms,
        );
        assert!((lower_edge_budget - 0.75 / 2.0_f64.sqrt()).abs() < 1e-9);
        assert_eq!(lower_edge_budget, higher_edge_budget);

        let mut lower_confidence = signal_with_edge(
            first.as_str(),
            0.25,
            now_ms,
            Some(serde_json::json!(1.0)),
            now_ms - 1_000,
        );
        let mut higher_confidence = signal_with_edge(
            second.as_str(),
            1.0,
            now_ms,
            Some(serde_json::json!(1.0)),
            now_ms - 1_000,
        );
        lower_confidence.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
        higher_confidence.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
        let confidence_dashboard = dashboard(vec![lower_confidence, higher_confidence]);
        let lower_confidence_budget = signal_weighted_strategy_budget(
            &settings,
            &confidence_dashboard,
            first,
            StrategyCategory::Daily,
            now_ms,
        );
        let higher_confidence_budget = signal_weighted_strategy_budget(
            &settings,
            &confidence_dashboard,
            second,
            StrategyCategory::Daily,
            now_ms,
        );
        assert!(lower_confidence_budget < higher_confidence_budget);
        assert!(lower_confidence_budget > 0.0);
        assert!(higher_confidence_budget > lower_confidence_budget);
        assert!(lower_confidence_budget + higher_confidence_budget < 3.0);
    }

    #[test]
    fn missing_stale_future_negative_and_malformed_edges_never_get_variable_share() {
        let now_ms = 200_000_000;
        let first = Strategy::Donchian20Btc200;
        let second = Strategy::Donchian55Btc200;
        let mut settings = Settings::default();
        settings.strategies = vec![first, second];
        settings.daily_notional_limit = 600.0;
        settings.daily_strategy_notional_limit = 600.0;
        let uncertified_strict = signal_with_edge(
            first.as_str(),
            1.0,
            now_ms,
            Some(serde_json::json!(1.0)),
            now_ms - 1_000,
        );
        let unproven = [
            signal_with_edge(second.as_str(), 1.0, now_ms, None, now_ms - 1_000),
            signal_with_edge(
                second.as_str(),
                1.0,
                now_ms,
                Some(serde_json::json!(1.0)),
                now_ms - 86_401_000,
            ),
            signal_with_edge(
                second.as_str(),
                1.0,
                now_ms,
                Some(serde_json::json!(-0.1)),
                now_ms - 1_000,
            ),
            signal_with_edge(
                second.as_str(),
                1.0,
                now_ms,
                Some(serde_json::json!("not-a-number")),
                now_ms - 1_000,
            ),
            signal_with_edge(
                second.as_str(),
                1.0,
                now_ms,
                Some(serde_json::json!(1.0)),
                now_ms + 1,
            ),
        ];
        for mut candidate in unproven {
            // These candidates have no validated strict edge. They receive
            // only the exploration floor when explicitly selected as probes.
            candidate.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
            let candidates = dashboard(vec![uncertified_strict.clone(), candidate]);
            let first_budget = signal_weighted_strategy_budget(
                &settings,
                &candidates,
                first,
                StrategyCategory::Daily,
                now_ms,
            );
            let second_budget = signal_weighted_strategy_budget(
                &settings,
                &candidates,
                second,
                StrategyCategory::Daily,
                now_ms,
            );
            assert_eq!(second_budget, 3.0);
            assert_eq!(first_budget, 0.0);
            assert_eq!(first_budget + second_budget, 3.0);
        }

        let mut future_signal = signal_with_edge(
            second.as_str(),
            1.0,
            now_ms + 1,
            Some(serde_json::json!(2.0)),
            now_ms - 1_000,
        );
        future_signal.score = 1.0;
        let future_candidates = dashboard(vec![uncertified_strict.clone(), future_signal]);
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &future_candidates,
                second,
                StrategyCategory::Daily,
                now_ms,
            ),
            0.0
        );

        let no_edge = dashboard(vec![
            signal_with_edge(first.as_str(), 1.0, now_ms, None, now_ms - 1_000),
            signal_with_edge(second.as_str(), 1.0, now_ms, None, now_ms - 1_000),
        ]);
        let no_edge_total = [first, second]
            .into_iter()
            .map(|kind| {
                signal_weighted_strategy_budget(
                    &settings,
                    &no_edge,
                    kind,
                    StrategyCategory::Daily,
                    now_ms,
                )
            })
            .sum::<f64>();
        assert!((no_edge_total - 3.0 / 2.0_f64.sqrt()).abs() < 1e-9);
    }

    #[test]
    fn incomplete_legacy_strict_edge_remains_ineligible_with_duplicate_signals() {
        let now_ms = 100_000;
        let first = Strategy::Donchian20Btc200;
        let second = Strategy::Donchian55Btc200;
        let mut settings = Settings::default();
        settings.strategies = vec![first, second];
        settings.daily_notional_limit = 600.0;
        settings.daily_strategy_notional_limit = 600.0;
        let candidate = signal_with_edge(
            first.as_str(),
            0.8,
            now_ms,
            Some(serde_json::json!(1.0)),
            now_ms - 1_000,
        );
        let other = signal_with_edge(
            second.as_str(),
            0.5,
            now_ms,
            Some(serde_json::json!(1.0)),
            now_ms - 1_000,
        );
        let one_signal = dashboard(vec![candidate.clone(), other.clone()]);
        let multiple_signals = dashboard(vec![candidate.clone(), candidate, other]);
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &one_signal,
                first,
                StrategyCategory::Daily,
                now_ms,
            ),
            0.0
        );
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &multiple_signals,
                first,
                StrategyCategory::Daily,
                now_ms,
            ),
            0.0
        );
    }

    #[test]
    fn stale_wrong_direction_and_non_candidate_signals_do_not_activate_shares() {
        let mut settings = Settings::default();
        settings.strategies = vec![Strategy::Donchian20Btc200, Strategy::Donchian55Btc200];
        settings.daily_notional_limit = 500.0;
        settings.daily_strategy_notional_limit = 500.0;
        let mut wrong_direction = signal("donchian-55-btc200", 1.0, 100_000);
        wrong_direction.direction = "flat".into();
        let mut non_candidate = signal("donchian-55-btc200", 1.0, 100_000);
        non_candidate.strategy_candidate = false;
        let candidates = dashboard(vec![
            signal("donchian-20-btc200", 1.0, 1),
            wrong_direction,
            non_candidate,
        ]);
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &candidates,
                Strategy::Donchian20Btc200,
                StrategyCategory::Daily,
                100_000_000,
            ),
            0.0
        );
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &candidates,
                Strategy::Donchian55Btc200,
                StrategyCategory::Daily,
                100_000_000,
            ),
            0.0
        );
    }

    #[test]
    fn legacy_budget_maps_do_not_override_the_shared_candidate_split() {
        let mut settings = Settings::default();
        settings.strategies = vec![Strategy::Donchian20Btc200, Strategy::Donchian55Btc200];
        settings
            .daily_strategy_budgets
            .insert("donchian-20-btc200".into(), 0.0);
        settings
            .daily_strategy_budgets
            .insert("donchian-55-btc200".into(), 900.0);
        settings.daily_strategy_notional_limit = 0.0;
        let signals = dashboard(vec![signal("donchian-55-btc200", 1.0, 100_000)]);
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &signals,
                Strategy::Donchian20Btc200,
                StrategyCategory::Daily,
                100_000
            ),
            0.0
        );
        assert_eq!(daily_shared_pool_ceiling(&settings, "live-momentum"), 0.0);
        assert_eq!(
            intraday_shared_pool_ceiling(&settings, "donchian-20-btc200", 0),
            0.0
        );

        let strategy = Some(Strategy::RiskAdjustedMonthlyMomentum);
        assert_eq!(
            signal_strategy_order_size_multiplier(
                strategy,
                Some(&serde_json::json!({"strategy_order_size_multiplier":0.5}))
            )
            .unwrap(),
            0.5
        );
        assert!(signal_strategy_order_size_multiplier(
            strategy,
            Some(&serde_json::json!({"strategy_order_size_multiplier":0.0}))
        )
        .is_err());
        assert_eq!(
            signal_strategy_order_size_multiplier(None, None).unwrap(),
            1.0
        );
        assert_eq!(
            signal_agreement_size_multiplier(Some(Strategy::Donchian20Btc200), None).unwrap(),
            1.0
        );
        assert_eq!(
            signal_agreement_size_multiplier(
                Some(Strategy::Donchian20Btc200),
                Some(&serde_json::json!({"strategy_agreement_size_multiplier":1.1}))
            )
            .unwrap(),
            1.1
        );
        assert!(signal_agreement_size_multiplier(
            Some(Strategy::Donchian20Btc200),
            Some(&serde_json::json!({"strategy_agreement_size_multiplier":1.3}))
        )
        .is_err());
    }

    #[test]
    fn legacy_allocations_do_not_partition_global_pool_across_symbols_and_horizons() {
        let now_ms = 100_000;
        let daily_a = Strategy::Donchian20Btc200;
        let daily_b = Strategy::Donchian55Btc200;
        let intraday = Strategy::LiveMomentum;
        let mut settings = Settings::default();
        settings.strategies = vec![daily_a, daily_b, intraday];
        settings.daily_notional_limit = 600.0;
        settings.daily_strategy_notional_limit = 0.0;
        settings.intraday_notional_limit = 0.0;
        let mut first = signal_with_edge(
            daily_a.as_str(),
            1.0,
            now_ms,
            Some(serde_json::json!(0.5)),
            now_ms - 1_000,
        );
        first.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
        let mut second = signal(daily_b.as_str(), 0.5, now_ms);
        second.symbol = "BTC-USDT".to_owned();
        second.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
        let mut third = signal(intraday.as_str(), 0.5, now_ms);
        third.symbol = "SOL-USDT".to_owned();
        third.entry_gate = Some(serde_json::json!({"selection_mode":"exploratory"}));
        let dashboard = dashboard(vec![first, second, third]);
        let baseline = shared_candidate_allocations(&settings, &dashboard, now_ms, None);
        let baseline_total = baseline
            .values()
            .map(|allocation| allocation.effective_allocation)
            .sum::<f64>();
        assert_eq!(baseline.len(), 3);
        assert!(baseline_total > 0.0 && baseline_total < 300.0);
        assert!(baseline.contains_key(&(
            daily_a.as_str().to_owned(),
            "ETH-USDT".to_owned(),
            "daily".to_owned()
        )));
        assert!(baseline.contains_key(&(
            intraday.as_str().to_owned(),
            "SOL-USDT".to_owned(),
            "intraday".to_owned()
        )));

        settings
            .daily_strategy_budgets
            .insert(daily_a.as_str().to_owned(), 0.0);
        settings
            .daily_strategy_budgets
            .insert(daily_b.as_str().to_owned(), 900.0);
        settings
            .intraday_strategy_budgets
            .insert(intraday.as_str().to_owned(), 0.0);
        settings.daily_strategy_notional_limit = 1.0;
        settings.intraday_notional_limit = 1.0;
        let with_legacy = shared_candidate_allocations(&settings, &dashboard, now_ms, None);
        assert_eq!(
            with_legacy
                .values()
                .map(|allocation| allocation.effective_allocation)
                .sum::<f64>(),
            baseline_total
        );
        assert!(with_legacy
            .values()
            .all(|allocation| allocation.effective_allocation > 0.0));
    }

    #[test]
    fn strict_candidate_without_validated_edge_requires_explicit_exploration_authorization() {
        let now_ms = 100_000;
        let strategy = Strategy::Donchian20Btc200;
        let mut settings = Settings::default();
        settings.strategies = vec![strategy];
        settings.daily_notional_limit = 500.0;
        let mut candidate = signal(strategy.as_str(), 0.8, now_ms);
        candidate.entry_gate = Some(serde_json::json!({"selection_mode":"strict"}));
        let dashboard = dashboard(vec![candidate.clone()]);
        assert!(shared_candidate_allocations(&settings, &dashboard, now_ms, None).is_empty());
        assert!(shared_candidate_allocations(
            &settings,
            &dashboard,
            now_ms,
            Some((&candidate, false)),
        )
        .is_empty());

        let authorized =
            shared_candidate_allocations(&settings, &dashboard, now_ms, Some((&candidate, true)));
        let allocation = authorized
            .get(&(
                strategy.as_str().to_owned(),
                candidate.symbol.clone(),
                "daily".to_owned(),
            ))
            .expect("explicitly exploratory selection receives a bounded pool floor");
        assert_eq!(allocation.evidence_eligible, Some(false));
        assert_eq!(allocation.state, "exploratory");
        assert_eq!(allocation.effective_allocation, 2.0);
    }

    #[test]
    fn paused_strategy_has_no_entry_budget_and_can_reduce_a_portfolio_position() {
        let mut settings = Settings::default();
        let strategy = Strategy::RiskAdjustedTrendPortfolio;
        settings.strategies = vec![strategy, Strategy::Donchian20Btc200];
        settings.daily_strategy_notional_limit = 500.0;
        settings
            .learned_strategy_size_multipliers
            .insert(strategy.as_str().into(), 0.0);
        let signals = dashboard(vec![signal(strategy.as_str(), 1.0, 100_000)]);
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &signals,
                strategy,
                StrategyCategory::Daily,
                100_000
            ),
            0.0
        );
        assert_eq!(
            portfolio_reduction_quantity(&settings, "ETH-USDT", strategy.as_str()),
            0.0
        );
        settings
            .strategy_positions
            .entry("ETH-USDT".into())
            .or_default()
            .insert(
                strategy.as_str().into(),
                TraderPosition {
                    quantity: 2.0,
                    ..TraderPosition::default()
                },
            );
        assert_eq!(
            portfolio_reduction_quantity(&settings, "ETH-USDT", strategy.as_str()),
            2.0
        );
        assert!(learned_pause_block_reason(
            &settings,
            Some(strategy),
            &signal(strategy.as_str(), 1.0, 0),
            true,
            "bullish",
            0
        )
        .is_some());
        assert!(learned_pause_block_reason(
            &settings,
            Some(strategy),
            &signal(strategy.as_str(), 1.0, 0),
            false,
            "bearish",
            0
        )
        .is_some());
        assert!(learned_pause_block_reason(
            &settings,
            Some(strategy),
            &signal(strategy.as_str(), 1.0, 0),
            true,
            "bearish",
            0
        )
        .is_none());
        settings
            .daily_strategy_budgets
            .insert(strategy.as_str().into(), 200.0);
        assert_eq!(
            signal_weighted_strategy_budget(
                &settings,
                &signals,
                strategy,
                StrategyCategory::Daily,
                100_000
            ),
            0.0
        );
    }

    #[test]
    fn live_strategy_ignores_legacy_zero_outside_recovery_window() {
        let strategy = Strategy::LiveTradeFlow;
        let mut settings = Settings::default();
        settings
            .learned_strategy_size_multipliers
            .insert(strategy.as_str().to_owned(), 0.0);
        settings.paper_learning_exploration_until_ms = 10_000;

        assert_eq!(
            intraday_strategy_size_multiplier(&settings, strategy, 9_999),
            0.20
        );
        assert_eq!(
            intraday_strategy_size_multiplier(&settings, strategy, 10_000),
            1.0
        );
        assert_eq!(
            intraday_strategy_size_multiplier(&settings, strategy, 10_001),
            1.0
        );
        assert!(!learned_strategy_entry_paused(&settings, strategy, 10_000));
        assert!(!learned_strategy_entry_paused(&settings, strategy, 9_999));
    }

    #[test]
    fn live_entry_does_not_use_strategy_wide_pause() {
        let strategy = Strategy::LiveTradeFlow;
        let mut settings = Settings::default();
        settings
            .learned_strategy_size_multipliers
            .insert(strategy.as_str().to_owned(), 0.0);
        settings.paper_learning_exploration_until_ms = 10_000;
        let candidate = signal(strategy.as_str(), 0.8, 100_000);

        assert!(learned_pause_block_reason(
            &settings,
            Some(strategy),
            &candidate,
            false,
            "bullish",
            10_000,
        )
        .is_none());
        assert!(learned_pause_block_reason(
            &settings,
            Some(strategy),
            &candidate,
            false,
            "bullish",
            9_999,
        )
        .is_none());
    }

    #[test]
    fn strict_entry_fails_closed_without_validated_walk_forward_certificate() {
        let strategy = Strategy::LiveTradeFlow;
        let now_ms = current_time_ms();
        let mut candidate = signal(strategy.as_str(), 0.8, now_ms);
        let mut decision = serde_json::json!({
            "strategy_parameters": {
                "scout_minimum_walk_forward_samples": 3.0,
                "scout_maximum_evidence_age_seconds": 86400.0
            }
        });
        candidate.strategy_decision = Some(decision.clone());
        assert!(validated_strategy_entry_edge_at(&candidate, strategy, now_ms).is_err());
        decision["strategy_walk_forward"] = serde_json::json!({
            "sampleCount": 3, "effectiveSampleSize": 3.0,
            "positiveNetRate": 0.99, "averageNetReturnPercent": 0.5,
            "expectancyCiLowPercent": -0.01,
            "lastSampleTimestampMs": now_ms - 1_000
        });
        candidate.strategy_decision = Some(decision.clone());
        assert!(validated_strategy_entry_edge_at(&candidate, strategy, now_ms).is_err());
        decision["strategy_walk_forward"]["expectancyCiLowPercent"] = serde_json::json!(0.1);
        candidate.strategy_decision = Some(decision.clone());
        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
            "walk_forward_history_coverage_incomplete_or_unknown"
        );
        decision["strategy_walk_forward"]["historyCoverage"] = serde_json::json!("complete");
        candidate.strategy_decision = Some(decision.clone());
        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
            "walk_forward_cost_coverage_incomplete_or_unknown"
        );
        decision["strategy_walk_forward"]["costCoverage"] = serde_json::json!("complete");
        candidate.strategy_decision = Some(decision.clone());
        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
            "walk_forward_search_family_coverage_incomplete_or_unknown"
        );
        decision["strategy_walk_forward"]["searchFamilyCoverage"] = serde_json::json!("complete");
        candidate.strategy_decision = Some(decision.clone());
        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
            "walk_forward_final_holdout_not_validated"
        );
        decision["strategy_walk_forward"]["finalHoldoutStatus"] = serde_json::json!("validated");
        candidate.strategy_decision = Some(decision.clone());
        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
            "walk_forward_estimator_not_approved"
        );
        decision["strategy_walk_forward"]["estimator"] =
            serde_json::json!("rolling_origin_portfolio");
        candidate.strategy_decision = Some(decision.clone());
        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
            "walk_forward_oos_folds_unavailable"
        );
        decision["strategy_walk_forward"]["oosFoldCount"] = serde_json::json!(1);
        candidate.strategy_decision = Some(decision.clone());
        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
            "walk_forward_cutoff_unavailable"
        );
        decision["strategy_walk_forward"]["pointInTimeCutoffTimestampMs"] =
            serde_json::json!(now_ms - 500);
        candidate.strategy_decision = Some(decision.clone());
        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap_err(),
            "walk_forward_final_holdout_lineage_missing"
        );
    }

    #[test]
    fn strict_certificate_requires_prior_cutoff_and_nonoverlapping_holdout_lineage() {
        let now_ms = current_time_ms();
        let mut evidence = strategy::StrategyWalkForwardEvidence {
            estimator: strategy::StrategyWalkForwardEstimator::RollingOriginPortfolio,
            oos_fold_count: 1,
            point_in_time_cutoff_timestamp_ms: Some(now_ms),
            last_sample_timestamp_ms: now_ms - 1,
            ..Default::default()
        };
        assert_eq!(
            validate_walk_forward_validation_lineage(&evidence, now_ms).unwrap_err(),
            "walk_forward_cutoff_not_point_in_time"
        );

        evidence.point_in_time_cutoff_timestamp_ms = Some(now_ms - 1);
        assert_eq!(
            validate_walk_forward_validation_lineage(&evidence, now_ms).unwrap_err(),
            "walk_forward_sample_outside_cutoff"
        );

        evidence.last_sample_timestamp_ms = now_ms - 2;
        assert_eq!(
            validate_walk_forward_validation_lineage(&evidence, now_ms).unwrap_err(),
            "walk_forward_final_holdout_lineage_missing"
        );

        evidence.validation_lineage = Some(strategy::StrategyWalkForwardValidationLineage {
            schema_version: 3,
            profile_id: Some("profile-1".into()),
            profile_version: Some(1),
            cost_evidence_class: Some("source_backed_modeled_counterfactual_spot".into()),
            market_regime: Some("trend".into()),
            direction: Some("long".into()),
            horizon_seconds: None,
            horizon_scope: Some("strategy_exit_unconditioned".into()),
            source_certificate_id: Some("certificate-1".into()),
            source_epoch: Some("epoch-1".into()),
            source_cursor_start: Some("cursor-start".into()),
            source_cursor_end: Some("cursor-end".into()),
            source_lineage_sha256: Some(format!("sha256:{}", "5".repeat(64))),
            oos_fold_count: 1,
            oos_source_event_count: 1,
            oos_source_event_ids_sha256: Some(format!("sha256:{}", "1".repeat(64))),
            oos_fold_ranges_sha256: Some(format!("sha256:{}", "2".repeat(64))),
            oos_start_timestamp_ms: now_ms - 4,
            oos_end_timestamp_ms: now_ms - 3,
            final_holdout_source_event_count: 1,
            final_holdout_source_event_ids_sha256: Some(format!("sha256:{}", "3".repeat(64))),
            final_holdout_start_timestamp_ms: now_ms - 2,
            final_holdout_end_timestamp_ms: now_ms - 2,
            oos_holdout_intersection_count: 1,
            oos_holdout_intersection_ids_sha256: Some(format!("sha256:{}", "4".repeat(64))),
        });
        assert_eq!(
            validate_walk_forward_validation_lineage(&evidence, now_ms).unwrap_err(),
            "walk_forward_validation_lineage_invalid_or_overlapping"
        );
        {
            let lineage = evidence.validation_lineage.as_mut().unwrap();
            lineage.oos_holdout_intersection_count = 0;
            lineage.oos_holdout_intersection_ids_sha256 = Some(
                "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
            );
            lineage.final_holdout_start_timestamp_ms = now_ms - 3;
        }
        assert_eq!(
            validate_walk_forward_validation_lineage(&evidence, now_ms).unwrap_err(),
            "walk_forward_validation_lineage_invalid_or_overlapping"
        );
        {
            let lineage = evidence.validation_lineage.as_mut().unwrap();
            lineage.source_cursor_end = None;
        }
        assert_eq!(
            validate_walk_forward_validation_lineage(&evidence, now_ms).unwrap_err(),
            "walk_forward_validation_lineage_incomplete"
        );
        {
            let lineage = evidence.validation_lineage.as_mut().unwrap();
            lineage.source_cursor_end = Some("cursor-end".into());
            lineage.source_certificate_id = Some("c".repeat(129));
        }
        assert_eq!(
            validate_walk_forward_validation_lineage(&evidence, now_ms).unwrap_err(),
            "walk_forward_validation_lineage_incomplete"
        );
    }

    #[test]
    fn strict_certificate_profile_binding_rejects_missing_or_mismatched_identity() {
        let evidence = strategy::StrategyWalkForwardEvidence {
            validation_lineage: Some(strategy::StrategyWalkForwardValidationLineage {
                schema_version: 3,
                profile_id: Some("profile-a".into()),
                profile_version: Some(7),
                ..Default::default()
            }),
            ..Default::default()
        };

        let mut missing_id = evidence.clone();
        missing_id.validation_lineage.as_mut().unwrap().profile_id = None;
        assert_eq!(
            validate_walk_forward_profile_binding(&missing_id, "profile-a", 7).unwrap_err(),
            "walk_forward_certificate_profile_id_missing"
        );

        assert_eq!(
            validate_walk_forward_profile_binding(&evidence, "profile-b", 7).unwrap_err(),
            "walk_forward_certificate_profile_id_mismatch"
        );

        let mut missing_version = evidence.clone();
        missing_version
            .validation_lineage
            .as_mut()
            .unwrap()
            .profile_version = None;
        assert_eq!(
            validate_walk_forward_profile_binding(&missing_version, "profile-a", 7).unwrap_err(),
            "walk_forward_certificate_profile_version_missing"
        );

        assert_eq!(
            validate_walk_forward_profile_binding(&evidence, "profile-a", 8).unwrap_err(),
            "walk_forward_certificate_profile_version_mismatch"
        );
    }

    #[test]
    fn exact_profile_walk_forward_certificate_receives_strict_allocation() {
        let strategy = Strategy::LiveTradeFlow;
        let now_ms = current_time_ms();
        let mut candidate = signal(strategy.as_str(), 0.9, now_ms - 1_000);
        candidate.market_regime = Some("trend".into());
        candidate.entry_gate = Some(serde_json::json!({"selection_mode":"strict"}));
        candidate.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": {
                "scout_minimum_walk_forward_samples": 3.0,
                "scout_maximum_evidence_age_seconds": 86400.0
            },
            "learning_profile_version": 7
        }));
        let parameters = signal_strategy_parameters(&candidate);
        let profile_id = strategy::profile_id(&candidate.symbol, strategy.as_str(), &parameters);
        let evidence = strategy::StrategyWalkForwardEvidence {
            evidence_contract_version: 3,
            estimator: strategy::StrategyWalkForwardEstimator::RollingOriginPortfolio,
            history_coverage: strategy::StrategyWalkForwardCoverage::Complete,
            cost_coverage: strategy::StrategyWalkForwardCoverage::Complete,
            search_family_coverage: strategy::StrategyWalkForwardCoverage::Complete,
            point_in_time_cutoff_timestamp_ms: Some(now_ms - 2_000),
            final_holdout_status: strategy::StrategyWalkForwardValidationStatus::Validated,
            validation_lineage: Some(strategy::StrategyWalkForwardValidationLineage {
                schema_version: 3,
                profile_id: Some(profile_id.clone()),
                profile_version: Some(7),
                cost_evidence_class: Some("source_backed_modeled_counterfactual_spot".into()),
                market_regime: Some("trend".into()),
                direction: Some("long".into()),
                horizon_seconds: None,
                horizon_scope: Some("strategy_exit_unconditioned".into()),
                source_certificate_id: Some("offline-certificate-1".into()),
                source_epoch: Some("worker-epoch-1".into()),
                source_cursor_start: Some("1".into()),
                source_cursor_end: Some("24".into()),
                source_lineage_sha256: Some(format!("sha256:{}", "5".repeat(64))),
                oos_fold_count: 2,
                oos_source_event_count: 8,
                oos_source_event_ids_sha256: Some(format!("sha256:{}", "1".repeat(64))),
                oos_fold_ranges_sha256: Some(format!("sha256:{}", "2".repeat(64))),
                oos_start_timestamp_ms: now_ms - 20_000,
                oos_end_timestamp_ms: now_ms - 12_000,
                final_holdout_source_event_count: 4,
                final_holdout_source_event_ids_sha256: Some(format!("sha256:{}", "3".repeat(64))),
                final_holdout_start_timestamp_ms: now_ms - 10_000,
                final_holdout_end_timestamp_ms: now_ms - 8_000,
                oos_holdout_intersection_count: 0,
                oos_holdout_intersection_ids_sha256: Some(
                    "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                        .into(),
                ),
            }),
            independence_status: strategy::StrategyWalkForwardValidationStatus::Validated,
            oos_fold_count: 2,
            sample_count: 8,
            positive_net_rate: Some(0.75),
            average_net_return_percent: Some(0.35),
            last_sample_timestamp_ms: now_ms - 6_000,
            expectancy_ci_low_percent: Some(0.08),
            effective_sample_size: Some(7.5),
            evidence_scope: strategy::StrategyWalkForwardEvidenceScope::ExactProfileRegime,
            ..Default::default()
        };
        let mut decision = candidate.strategy_decision.take().unwrap();
        decision["learning_profile_id"] = serde_json::json!(profile_id);
        decision["strategy_walk_forward"] = serde_json::to_value(evidence).unwrap();
        candidate.strategy_decision = Some(decision);

        assert_eq!(
            validated_strategy_entry_edge_at(&candidate, strategy, now_ms).unwrap(),
            0.08
        );
        let dashboard = Dashboard {
            best: Vec::new(),
            markets: Arc::default(),
            queued_at: None,
            queue_wait_ms: None,
        };
        let mut settings = Settings::default();
        settings.strategies = vec![strategy];
        settings.daily_notional_limit = 1_000.0;
        let allocations =
            shared_candidate_allocations(&settings, &dashboard, now_ms, Some((&candidate, false)));
        let allocation = allocations
            .get(&(
                strategy.as_str().to_owned(),
                candidate.symbol.clone(),
                allocation_horizon(strategy).to_owned(),
            ))
            .expect("exact producer certificate should reach production allocation");
        assert_eq!(allocation.state, "strict");
        assert_eq!(allocation.evidence_eligible, Some(true));
        assert!(allocation.effective_allocation > 0.0);

        let mut wrong_regime = candidate;
        wrong_regime.market_regime = Some("volatile".into());
        assert_eq!(
            validated_strategy_entry_edge_at(&wrong_regime, strategy, now_ms).unwrap_err(),
            "walk_forward_certificate_regime_mismatch"
        );
    }

    #[test]
    fn synthetic_test_only_walk_forward_certificates_reach_every_supported_strict_direction() {
        const TEST_CAPABILITY: &str = "TEST_ONLY_SYNTHETIC_WALK_FORWARD_MECHANISM_V1";
        let now_ms = 2_000_000_000_000_u64;
        let mut covered = 0usize;

        for strategy in Strategy::all() {
            if strategy.is_dated_carry() || strategy.is_legacy_composite() {
                continue;
            }
            let parameter_specs = strategy.parameter_specs();
            if !parameter_specs
                .iter()
                .any(|spec| spec.key == StrategyParameterKey::ScoutMinimumWalkForwardSamples)
            {
                continue;
            }
            let directions: &[&str] = if strategy.is_live_insight() {
                &["bullish", "bearish"]
            } else {
                &["bullish"]
            };
            for direction in directions {
                let learned_parameters = parameter_specs
                    .iter()
                    .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                    .collect::<BTreeMap<_, _>>();
                let parameters = strategy::effective_parameter_values(
                    strategy,
                    "ETH-USDT",
                    &learned_parameters,
                    &BTreeMap::new(),
                    None,
                );
                let (minimum_samples, _) = strategy_scout_entry_limits(&parameters, strategy)
                    .unwrap_or_else(|error| {
                        panic!(
                            "{} has no bounded strict entry limits: {error}",
                            strategy.as_str()
                        )
                    });
                let profile_id = strategy::profile_id("ETH-USDT", strategy.as_str(), &parameters);
                let profile_version = 7_u64;
                let mut candidate = signal(strategy.as_str(), 0.9, now_ms - 1_000);
                candidate.direction = (*direction).to_owned();
                candidate.score = if *direction == "bullish" { 0.9 } else { -0.9 };
                candidate.market_regime = Some("trend".into());
                candidate.entry_gate = Some(serde_json::json!({"selection_mode":"strict"}));
                candidate.strategy_decision = Some(serde_json::json!({
                    "strategy_parameters": parameters,
                    "learning_profile_id": profile_id,
                    "learning_profile_version": profile_version,
                    "strategy_walk_forward": serde_json::to_value(
                        strategy::StrategyWalkForwardEvidence {
                            evidence_contract_version: 3,
                            estimator: strategy::StrategyWalkForwardEstimator::RollingOriginPortfolio,
                            history_coverage: strategy::StrategyWalkForwardCoverage::Complete,
                            cost_coverage: strategy::StrategyWalkForwardCoverage::Complete,
                            search_family_coverage: strategy::StrategyWalkForwardCoverage::Complete,
                            point_in_time_cutoff_timestamp_ms: Some(now_ms - 3_000),
                            final_holdout_status: strategy::StrategyWalkForwardValidationStatus::Validated,
                            validation_lineage: Some(strategy::StrategyWalkForwardValidationLineage {
                                schema_version: 3,
                                profile_id: Some(profile_id.clone()),
                                profile_version: Some(profile_version),
                                cost_evidence_class: Some("source_backed_modeled_counterfactual_spot".into()),
                                market_regime: Some("trend".into()),
                                direction: Some(if *direction == "bullish" { "long" } else { "short" }.into()),
                                horizon_seconds: None,
                                horizon_scope: Some("strategy_exit_unconditioned".into()),
                                source_certificate_id: Some(format!(
                                    "{}matrix-{}-{direction}",
                                    learning::test_support::TEST_ONLY_SYNTHETIC_WALK_FORWARD_CERTIFICATE_PREFIX
                                    , strategy.as_str()
                                )),
                                source_epoch: Some("offline-test-epoch".into()),
                                source_cursor_start: Some("1".into()),
                                source_cursor_end: Some("24".into()),
                                source_lineage_sha256: Some(format!("sha256:{}", "5".repeat(64))),
                                oos_fold_count: 2,
                                oos_source_event_count: 8,
                                oos_source_event_ids_sha256: Some(format!("sha256:{}", "1".repeat(64))),
                                oos_fold_ranges_sha256: Some(format!("sha256:{}", "2".repeat(64))),
                                oos_start_timestamp_ms: now_ms - 30_000,
                                oos_end_timestamp_ms: now_ms - 25_000,
                                final_holdout_source_event_count: 4,
                                final_holdout_source_event_ids_sha256: Some(format!("sha256:{}", "3".repeat(64))),
                                final_holdout_start_timestamp_ms: now_ms - 20_000,
                                final_holdout_end_timestamp_ms: now_ms - 15_000,
                                oos_holdout_intersection_count: 0,
                                oos_holdout_intersection_ids_sha256: Some(
                                    "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into()
                                ),
                            }),
                            independence_status: strategy::StrategyWalkForwardValidationStatus::Validated,
                            oos_fold_count: 2,
                            sample_count: minimum_samples,
                            positive_net_rate: Some(0.7),
                            average_net_return_percent: Some(0.3),
                            last_sample_timestamp_ms: now_ms - 4_000,
                            expectancy_ci_low_percent: Some(0.05),
                            effective_sample_size: Some(minimum_samples as f64),
                            evidence_scope: strategy::StrategyWalkForwardEvidenceScope::ExactProfileRegime,
                            ..Default::default()
                        }
                    ).unwrap()
                }));

                let mut settings = Settings::default();
                settings.test_only_synthetic_walk_forward_token = Some(TEST_CAPABILITY.into());
                let mut marked_evidence = serde_json::from_value::<
                    strategy::StrategyWalkForwardEvidence,
                >(
                    candidate.strategy_decision.as_ref().unwrap()["strategy_walk_forward"].clone(),
                )
                .unwrap();
                assert!(
                    !authorize_synthetic_walk_forward_for_test(
                        &Settings::default(),
                        &mut marked_evidence.clone()
                    ),
                    "{} {direction}: operational selection must reject the marked certificate",
                    strategy.as_str()
                );
                assert!(authorize_synthetic_walk_forward_for_test(
                    &settings,
                    &mut marked_evidence
                ));
                candidate.strategy_decision.as_mut().unwrap()["strategy_walk_forward"] =
                    serde_json::to_value(marked_evidence).unwrap();

                assert_eq!(
                    validated_strategy_entry_edge_at(&candidate, strategy, now_ms),
                    Ok(0.05),
                    "{} {direction} did not reach unchanged strict evidence gates",
                    strategy.as_str()
                );
                let signals = [candidate.clone()];
                let fresh_directional = [&signals[0]];
                let dashboard = dashboard(signals.to_vec());
                let thresholds = BTreeMap::new();
                let positions = BTreeMap::new();
                let selection = select_cycle_signal(SignalSelectionInput {
                    dashboard: &dashboard,
                    signals: &signals,
                    fresh_directional: &fresh_directional,
                    now: now_ms / 1_000,
                    inferred_direction_count: 0,
                    neutral_direction_floor: 0.15,
                    stale_signal_count: 0,
                    stalest_signal_age_seconds: 0,
                    stale_symbols: &[],
                    non_directional_count: 0,
                    position_blocked_count: 0,
                    position_block_details: &[],
                    learning_thresholds: &thresholds,
                    risk_appetite: 1.0,
                    open_positions: &positions,
                    active_portfolio_revision: None,
                    max_entries_per_auto_position: 3,
                    exploratory_execution_authorized: true,
                })
                .unwrap_or_else(|_| {
                    panic!(
                        "{} {direction} was not selected strictly",
                        strategy.as_str()
                    )
                });
                assert!(
                    !selection.exploratory,
                    "strict certificate fell back to exploration"
                );

                settings.strategies = vec![strategy];
                settings.daily_notional_limit = 1_000.0;
                let allocations = shared_candidate_allocations(
                    &settings,
                    &dashboard,
                    now_ms,
                    Some((selection.signal, selection.exploratory)),
                );
                let allocation = allocations
                    .get(&(
                        strategy.as_str().to_owned(),
                        candidate.symbol.clone(),
                        allocation_horizon(strategy).to_owned(),
                    ))
                    .unwrap_or_else(|| {
                        panic!(
                            "{} {direction} has no production allocation",
                            strategy.as_str()
                        )
                    });
                assert_eq!(
                    allocation.state,
                    "strict",
                    "{} {direction}",
                    strategy.as_str()
                );
                assert_eq!(allocation.evidence_eligible, Some(true));
                covered += 1;
            }
        }
        assert_eq!(
            covered, 23,
            "strict strategy/direction coverage changed; update the evidence map, not the gates"
        );
    }

    #[test]
    fn signal_profile_identity_uses_effective_symbol_parameters_and_explicit_version() {
        let strategy = Strategy::LiveTradeFlow;
        let mut candidate = signal(strategy.as_str(), 0.8, 100_000);
        candidate.strategy_decision = Some(serde_json::json!({
            "strategy_parameters": { "minimum_flow_imbalance": 0.20 },
            "learning_profile_symbol": "XRP-USDT"
        }));
        let parameters = signal_strategy_parameters(&candidate);
        let expected_id = strategy::profile_id("XRP-USDT", strategy.as_str(), &parameters);

        assert_eq!(
            expected_walk_forward_profile_identity(&candidate, strategy, &parameters).unwrap_err(),
            "walk_forward_signal_profile_id_missing"
        );
        candidate.strategy_decision.as_mut().unwrap()["learning_profile_id"] =
            serde_json::json!("profile-from-another-parameter-set");
        assert_eq!(
            expected_walk_forward_profile_identity(&candidate, strategy, &parameters).unwrap_err(),
            "walk_forward_signal_profile_id_mismatch"
        );

        candidate.strategy_decision.as_mut().unwrap()["learning_profile_id"] =
            serde_json::json!(expected_id);
        assert_eq!(
            expected_walk_forward_profile_identity(&candidate, strategy, &parameters).unwrap_err(),
            "walk_forward_signal_profile_version_missing"
        );
        candidate.strategy_decision.as_mut().unwrap()["live_worker_profile_version"] =
            serde_json::json!(7);
        assert_eq!(
            expected_walk_forward_profile_identity(&candidate, strategy, &parameters).unwrap(),
            (expected_id, 7)
        );
    }

    #[test]
    fn loss_cluster_is_scoped_to_profile_and_market_context_and_expires() {
        let mut settings = Settings::default();
        let mut candidate = signal("live-trade-flow", 0.8, 100_000);
        candidate.strategy_decision =
            Some(serde_json::json!({"strategy_parameters":{"minimum_flow_imbalance":0.2}}));
        let profile = strategy::profile_id(
            &candidate.symbol,
            "live-trade-flow",
            &signal_strategy_parameters(&candidate),
        );
        let key = format!("{profile}|{}", market_context(&candidate));
        settings.recent_profile_context_returns.insert(
            key.clone(),
            vec![(99_999, -0.1), (99_998, -0.2), (99_997, -0.1)],
        );
        settings
            .recent_profile_context_returns
            .insert(key.clone(), vec![(99_999, -0.1), (99_998, -0.2)]);
        assert!(!has_recent_profile_loss_cluster(
            &candidate, &settings, 100_000
        ));
        settings.recent_profile_context_returns.insert(
            key.clone(),
            vec![(99_999, -0.1), (99_998, -0.2), (99_997, -0.1)],
        );
        assert!(has_recent_profile_loss_cluster(
            &candidate, &settings, 100_000
        ));
        settings
            .recent_profile_context_returns
            .insert(key.clone(), vec![(100_000, -0.1); 3]);
        assert!(has_recent_profile_loss_cluster(
            &candidate,
            &settings,
            100_000 + LOSS_CLUSTER_WINDOW_MS
        ));
        settings
            .recent_profile_context_returns
            .insert(key.clone(), vec![(99_999, -0.1); 3]);
        assert!(!has_recent_profile_loss_cluster(
            &candidate,
            &settings,
            100_000 + LOSS_CLUSTER_WINDOW_MS
        ));
        settings.recent_profile_context_returns.insert(
            key.clone(),
            vec![(99_999, -0.1), (99_998, -0.2), (99_997, -0.1)],
        );
        candidate.direction = "bearish".into();
        assert!(!has_recent_profile_loss_cluster(
            &candidate, &settings, 100_000
        ));
        candidate.direction = "bullish".into();
        candidate.strategy_decision.as_mut().unwrap()["strategy_parameters"]
            ["minimum_flow_imbalance"] = serde_json::json!(0.3);
        assert!(!has_recent_profile_loss_cluster(
            &candidate, &settings, 100_000
        ));
        settings
            .recent_profile_context_returns
            .get_mut(&key)
            .unwrap()[1]
            .1 = 0.1;
        candidate.strategy_decision.as_mut().unwrap()["strategy_parameters"]
            ["minimum_flow_imbalance"] = serde_json::json!(0.2);
        assert!(!has_recent_profile_loss_cluster(
            &candidate, &settings, 100_000
        ));
    }

    #[test]
    fn live_strategy_stop_scales_to_entry_volatility_but_other_profiles_are_unchanged() {
        assert!(effective_entry_stop(Some(Strategy::LiveTradeFlow), 0.5, Some(0.5)) > 0.5);
        assert_eq!(
            effective_entry_stop(Some(Strategy::Trend50200), 0.5, Some(0.5)),
            0.5
        );
        assert!(effective_entry_stop(None, 0.5, Some(0.5)) > 0.5);
    }
}

#[cfg(test)]
pub(super) mod rev_sfp_entry_policy_consumer_tests {
    use super::*;

    fn source_attribution() -> strategy::StructureAttribution {
        let parameters = BTreeMap::from([("minimum_penetration_atr".to_owned(), 0.1)]);
        strategy::StructureAttribution {
            schema_version: strategy::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "REV-SFP:v1".into(),
            detector_version: "REV-SFP:v1".into(),
            variant_id: "reclaim-close".into(),
            parameters_sha256: strategy::StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "op1-00000000000000000000000000000001".into(),
            arm_role: "context".into(),
            context: Some(strategy::StructureAttributionContext {
                timeframe: Some("1m".into()),
                direction: Some("bullish".into()),
                market_regime: Some("range".into()),
                horizon_seconds: Some(60),
                level: Some(100.0),
                sweep_extreme: Some(99.0),
                target_level: Some(105.0),
                structure_geometry: None,
                structure_pattern_geometry: None,
                atr_at_sweep: Some(2.0),
                atr_at_structure: None,
                penetration_atr: Some(0.2),
                retest_tolerance_atr: None,
                occurred_at_ms: Some(10),
                detected_at_ms: Some(20),
                confirmed_at_ms: Some(100),
                expiry_at_ms: Some(200),
                confirmation_bars: Some(1),
                attempt_number: None,
                trend_swing_occurrence_at_ms: None,
                trend_swing_confirmation_at_ms: None,
                countertrend_close_at_ms: None,
                scout_arm_evidence: None,
                cup_geometry: None,
            }),
        }
    }

    fn reference() -> strategy::StructurePolicyReference {
        strategy::StructurePolicyReference {
            policy_id: "rev-sfp-policy-1".into(),
            policy_version: 2,
            policy_hash: format!("sha256:{}", "b".repeat(64)),
            profile_id: "profile-btc-v4".into(),
            profile_version: 4,
        }
    }

    fn policy(as_of_ms: u64) -> strategy::LearnedStructurePolicy {
        let attribution = source_attribution();
        strategy::LearnedStructurePolicy {
            policy_id: "rev-sfp-policy-1".into(),
            policy_version: 2,
            policy_hash: reference().policy_hash,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "profile-btc-v4".into(),
            profile_version: 4,
            direction: Some("bullish".into()),
            market_regime: Some("range".into()),
            timeframe: Some("1m".into()),
            horizon_seconds: Some(60),
            identity: strategy::StructurePolicyIdentity {
                schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
                catalogue_id: attribution.catalogue_id,
                detector_id: attribution.detector_id,
                detector_version: attribution.detector_version,
                variant_id: attribution.variant_id,
                parameters_sha256: attribution.parameters_sha256,
                parameters: attribution.parameters,
                context: attribution.context.map(|context| context.policy_scope()),
            },
            action: None,
            action_sha256: None,
            source_evidence_run_id: None,
            source_certificate_id: String::new(),
            source_certificate_hash: String::new(),
            synthetic_evidence: false,
            test_only_token: None,
            source_event_ids: Vec::new(),
            publication_eligible: false,
            blockers: vec!["fixture_is_not_a_qualified_policy".into()],
            as_of_ms,
        }
    }

    fn source_signal(with_reference: bool) -> Signal {
        let mut signal = Signal {
            symbol: "BTC-USDT".into(),
            strategy: Some("live-momentum".into()),
            direction: "bullish".into(),
            market_regime: Some("range".into()),
            timestamp: 100,
            ..Signal::default()
        };
        let mut decision = serde_json::json!({
            "learning_profile_id":"profile-btc-v4",
            "learning_profile_version":4,
            "source_insight_event_id":"insights-event:rev-sfp-consumer-1",
            "structure_attribution":source_attribution()
        });
        if with_reference {
            decision["structure_policy_reference"] = serde_json::to_value(reference()).unwrap();
        }
        signal.strategy_decision = Some(decision);
        signal
    }

    pub(super) fn rev123_case(now_ms: u64) -> (Signal, Settings, String) {
        let parameters = BTreeMap::from([("swing_lookback_bars".to_owned(), 4.0)]);
        let parameters_sha256 = strategy::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .expect("canonical SHA-256 prefix")
            .to_owned();
        let projection = strategy::StructureReversalProjection {
            detector_id: "REV-123:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            level: Some(100.0),
            target_level: Some(103.0),
            occurred_at_ms: Some(1_000),
            detected_at_ms: Some(3_000),
            confirmed_at_ms: Some(now_ms),
            expiry_at_ms: Some(now_ms + 30_000),
            geometry: Some(strategy::StructureReversalGeometry {
                point1: Some((1_000, 99.0)),
                point2: Some((2_000, 100.0)),
                point3: Some((3_000, 99.5)),
                invalidation_level: Some(99.0),
                pivots: None,
            }),
            opportunity_cluster_id: Some("op1-00000000000000000000000000000001".into()),
            catalogue_id: Some("REV-123".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("REV-123:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(parameters_sha256),
            parameters: Some(parameters),
            ..Default::default()
        };
        let source = projection
            .source_attribution(Some("range"), Some(60))
            .expect("complete source-issued REV-123 projection is attributable");
        let mut signal = Signal {
            symbol: "BTC-USDT".into(),
            strategy: Some("live-momentum".into()),
            direction: "bullish".into(),
            market_regime: Some("range".into()),
            timestamp: now_ms,
            candle_reversals: vec![projection],
            ..Signal::default()
        };

        let mut envelope = learning::test_support::test_only_structure_policy_mechanism_fixture(
            now_ms,
            "profile-btc-v4",
            4,
            "range",
        )
        .qualification;
        let action = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "point1_invalidation".into(),
            stop_buffer_atr: 0.0,
            target_anchor: "confirmed_opposing_swing".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: None,
        };
        let identity = strategy::StructurePolicyIdentity {
            schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
            catalogue_id: source.catalogue_id.clone(),
            detector_id: source.detector_id.clone(),
            detector_version: source.detector_version.clone(),
            variant_id: source.variant_id.clone(),
            parameters_sha256: source.parameters_sha256.clone(),
            parameters: source.parameters.clone(),
            context: source
                .context
                .as_ref()
                .map(|context| context.policy_scope()),
        };
        envelope.qualification.action = action;
        envelope.qualification.identity = identity;
        envelope.qualification.attribution = source.clone();
        envelope.qualification.timeframe = "60000ms".into();
        envelope.qualification.horizon_seconds = 60;
        let fixture =
            learning::test_support::test_only_publish_structure_policy_mechanism(envelope)
                .expect("test-only mechanism fixture is constructed but not persisted");
        let reference = strategy::StructurePolicyReference {
            policy_id: fixture.policy.policy_id.clone(),
            policy_version: fixture.policy.policy_version,
            policy_hash: fixture.policy.policy_hash.clone(),
            profile_id: fixture.policy.profile_id.clone(),
            profile_version: fixture.policy.profile_version,
        };
        signal.strategy_decision = Some(serde_json::json!({
            "learning_profile_id":"profile-btc-v4",
            "learning_profile_version":4,
            "source_insight_event_id":"insights-event:rev-123-policy-consumer",
            "structure_attribution":source,
            "structure_policy_reference":reference,
        }));
        let mut settings = Settings::default();
        settings.test_only_structure_policy_token = Some(fixture.capability_token.clone());
        settings.learned_structure_policies = apply_test_only_structure_policies(
            vec![fixture.policy],
            now_ms,
            &fixture.capability_token,
        );
        (signal, settings, fixture.capability_token)
    }

    fn rectangle_case(now_ms: u64) -> (Signal, Settings) {
        let parameters = BTreeMap::from([
            ("shared_confirmed_channel_lines".to_owned(), 1.0),
            (
                "confirmed_alternating_boundary_interactions".to_owned(),
                4.0,
            ),
            ("minimum_formation_bars".to_owned(), 10.0),
            ("maximum_formation_bars".to_owned(), 100.0),
            ("maximum_boundary_drift_atr".to_owned(), 0.25),
            ("minimum_width_atr".to_owned(), 0.5),
            ("maximum_width_atr".to_owned(), 8.0),
            ("strict_closed_bar_breakout".to_owned(), 1.0),
            ("invalidation_close_reclaims_rectangle".to_owned(), 1.0),
            ("expiry_bars_after_line_confirmation".to_owned(), 20.0),
        ]);
        let parameters_sha256 = strategy::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .expect("canonical SHA-256 prefix")
            .to_owned();
        let geometry = strategy::StructurePatternGeometry {
            detector_id: "CLASS-RECTANGLE:v1".into(),
            harmonic_geometry: None,
            observed_at_ms: Some(now_ms),
            pivots: Some(vec![
                (now_ms - 400, 101.0),
                (now_ms - 300, 100.0),
                (now_ms - 200, 101.1),
                (now_ms - 100, 100.1),
            ]),
            pivot_detection_at_ms: Some(vec![
                now_ms - 390,
                now_ms - 290,
                now_ms - 190,
                now_ms - 90,
            ]),
            pivot_confirmation_at_ms: Some(vec![
                now_ms - 380,
                now_ms - 280,
                now_ms - 180,
                now_ms - 80,
            ]),
            invalidation_anchor_index: Some(3),
            invalidation_level: Some(100.1),
            target_level: Some(102.25),
            occurred_at_ms: Some(now_ms - 400),
            detected_at_ms: Some(now_ms - 90),
            confirmed_at_ms: Some(now_ms),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: Some(now_ms + 2_000),
        };
        let projection = strategy::StructureReversalProjection {
            detector_id: "CLASS-RECTANGLE:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            level: Some(100.1),
            target_level: Some(102.25),
            occurred_at_ms: Some(now_ms - 400),
            detected_at_ms: Some(now_ms - 90),
            confirmed_at_ms: Some(now_ms),
            expiry_at_ms: Some(now_ms + 2_000),
            pattern_geometry: Some(geometry),
            opportunity_cluster_id: Some("op1-00000000000000000000000000000001".into()),
            catalogue_id: Some("CLASS-RECTANGLE".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("CLASS-RECTANGLE:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(parameters_sha256),
            parameters: Some(parameters),
            ..Default::default()
        };
        let source = projection
            .source_attribution(Some("range"), Some(60))
            .expect("complete exact CLASS-RECTANGLE projection yields typed source attribution");
        assert!(source.is_valid());
        let mut signal = Signal {
            symbol: "BTC-USDT".into(),
            strategy: Some("live-momentum".into()),
            direction: "bullish".into(),
            market_regime: Some("range".into()),
            timestamp: now_ms,
            strength: 0.8,
            score: 0.8,
            strategy_candidate: true,
            candle_reversals: vec![projection],
            ..Signal::default()
        };
        let mut envelope = learning::test_support::test_only_structure_policy_mechanism_fixture(
            now_ms,
            "profile-btc-v4",
            4,
            "range",
        )
        .qualification;
        let action = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "pattern_invalidation".into(),
            stop_buffer_atr: 0.0,
            target_anchor: "pattern_target".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: Some(strategy::core::feedback::StructurePatternBoundarySelector {
                pattern_id: "CLASS-RECTANGLE".into(),
                stop_anchor: "pattern_invalidation".into(),
                target_anchor: "pattern_target".into(),
            }),
        };
        envelope.qualification.action = action;
        envelope.qualification.identity = strategy::StructurePolicyIdentity {
            schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
            catalogue_id: source.catalogue_id.clone(),
            detector_id: source.detector_id.clone(),
            detector_version: source.detector_version.clone(),
            variant_id: source.variant_id.clone(),
            parameters_sha256: source.parameters_sha256.clone(),
            parameters: source.parameters.clone(),
            context: source
                .context
                .as_ref()
                .map(|context| context.policy_scope()),
        };
        envelope.qualification.attribution = source.clone();
        envelope.qualification.timeframe = "60000ms".into();
        envelope.qualification.horizon_seconds = 60;
        let fixture =
            learning::test_support::test_only_publish_structure_policy_mechanism(envelope)
                .expect("exact test-only rectangle action is publishable for isolated consumption");
        let reference = strategy::StructurePolicyReference {
            policy_id: fixture.policy.policy_id.clone(),
            policy_version: fixture.policy.policy_version,
            policy_hash: fixture.policy.policy_hash.clone(),
            profile_id: fixture.policy.profile_id.clone(),
            profile_version: fixture.policy.profile_version,
        };
        signal.strategy_decision = Some(serde_json::json!({
            "learning_profile_id":"profile-btc-v4",
            "learning_profile_version":4,
            "source_insight_event_id":"insights-event:rectangle-exit-test",
            "structure_attribution":source,
            "structure_policy_reference":reference,
            "strategy_parameters":{
                "scout_minimum_walk_forward_samples":1.0,
                "scout_maximum_evidence_age_seconds":604800.0
            }
        }));
        let mut settings = Settings::default();
        settings.test_only_structure_policy_token = Some(fixture.capability_token.clone());
        settings.learned_structure_policies = apply_test_only_structure_policies(
            vec![fixture.policy],
            now_ms,
            &fixture.capability_token,
        );
        settings.strategies = vec![Strategy::LiveMomentum];
        // Keep the deterministic policy application inside the supported
        // baseline risk envelope; widened-stop abstention is tested separately.
        settings.stop_loss_percent = 1.5;
        (signal, settings)
    }

    fn classical_pattern_case(
        now_ms: u64,
        catalogue_id: &str,
        direction: &str,
    ) -> (Signal, Settings) {
        let (shape, pivots) = match (catalogue_id, direction) {
            ("CLASS-ASCENDING-TRIANGLE", _) => (
                1.0,
                vec![(100, 110.0), (200, 90.0), (300, 112.0), (400, 95.0)],
            ),
            ("CLASS-DESCENDING-TRIANGLE", _) => (
                2.0,
                vec![(100, 120.0), (200, 90.0), (300, 115.0), (400, 95.0)],
            ),
            ("CLASS-SYMMETRIC-TRIANGLE", "bearish") => (
                3.0,
                vec![(100, 90.0), (200, 120.0), (300, 100.0), (400, 110.0)],
            ),
            ("CLASS-SYMMETRIC-TRIANGLE", _) => (
                3.0,
                vec![(100, 120.0), (200, 90.0), (300, 110.0), (400, 100.0)],
            ),
            ("CLASS-RISING-WEDGE", _) => (
                1.0,
                vec![(100, 110.0), (200, 95.0), (300, 112.0), (400, 99.0)],
            ),
            ("CLASS-FALLING-WEDGE", _) => (
                2.0,
                vec![(100, 110.0), (200, 95.0), (300, 105.5), (400, 93.0)],
            ),
            _ => panic!("unsupported pattern fixture {catalogue_id}"),
        };
        let high_first = pivots[0].1 > pivots[1].1;
        let (highs, lows) = if high_first {
            ([0, 2], [1, 3])
        } else {
            ([1, 3], [0, 2])
        };
        let invalidation_index = if direction == "bullish" {
            lows[1]
        } else {
            highs[1]
        };
        let detector_id = format!("{catalogue_id}:v1");
        let parameters = if catalogue_id.ends_with("WEDGE") {
            BTreeMap::from([
                ("confirmed_pivots".to_owned(), 4.0),
                ("wedge_shape".to_owned(), shape),
                ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_initial_width_atr".to_owned(), 0.5),
                ("maximum_initial_width_atr".to_owned(), 8.0),
                ("minimum_width_reduction_fraction".to_owned(), 0.10),
                ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
                ("expiry_bars_after_breakout".to_owned(), 10.0),
                ("pivot_left".to_owned(), 2.0),
                ("pivot_right".to_owned(), 2.0),
            ])
        } else {
            BTreeMap::from([
                ("confirmed_shared_high_low_trendlines".to_owned(), 1.0),
                ("confirmed_pivots".to_owned(), 4.0),
                ("triangle_shape".to_owned(), shape),
                ("maximum_flat_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_initial_width_atr".to_owned(), 0.5),
                ("maximum_initial_width_atr".to_owned(), 8.0),
                ("minimum_width_reduction_fraction".to_owned(), 0.10),
                ("strict_closed_bar_breakout".to_owned(), 1.0),
                ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
                ("expiry_bars_after_breakout".to_owned(), 10.0),
                ("pivot_left".to_owned(), 2.0),
                ("pivot_right".to_owned(), 2.0),
            ])
        };
        let parameter_hash = strategy::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .expect("canonical parameter hash")
            .to_owned();
        let base = now_ms - 500;
        let bullish = direction == "bullish";
        let invalidation = if bullish { 99.0 } else { 101.0 };
        let target = if bullish { 102.0 } else { 98.0 };
        let geometry = strategy::StructurePatternGeometry {
            detector_id: detector_id.clone(),
            harmonic_geometry: None,
            observed_at_ms: Some(now_ms),
            pivots: Some(pivots.iter().map(|(t, p)| (base + t, *p)).collect()),
            pivot_detection_at_ms: Some(vec![base + 110, base + 210, base + 310, base + 410]),
            pivot_confirmation_at_ms: Some(vec![base + 150, base + 250, base + 350, base + 450]),
            invalidation_anchor_index: Some(invalidation_index),
            invalidation_level: Some(invalidation),
            target_level: Some(target),
            occurred_at_ms: Some(base + 100),
            detected_at_ms: Some(base + 410),
            confirmed_at_ms: Some(base + 460),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: Some(base + 1_000),
        };
        let projection = strategy::StructureReversalProjection {
            detector_id: detector_id.clone(),
            result: "match".into(),
            direction: Some(direction.into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            level: Some(invalidation),
            target_level: Some(target),
            occurred_at_ms: Some(base + 100),
            detected_at_ms: Some(base + 410),
            confirmed_at_ms: Some(base + 460),
            expiry_at_ms: Some(base + 1_000),
            pattern_geometry: Some(geometry),
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some(catalogue_id.into()),
            opportunity_identity_version: Some(1),
            detector_version: Some(detector_id.clone()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(parameter_hash),
            parameters: Some(parameters),
            ..Default::default()
        };
        let source = projection
            .source_attribution(Some("trend"), Some(60))
            .expect("complete detector projection creates exact typed attribution");
        assert!(
            source.is_valid(),
            "fixture source must satisfy Strategy contract"
        );
        let mut signal = Signal {
            symbol: "BTC-USDT".into(),
            strategy: Some("live-momentum".into()),
            direction: direction.into(),
            market_regime: Some("trend".into()),
            timestamp: base + 460,
            strength: 0.8,
            score: if direction == "bullish" { 0.8 } else { -0.8 },
            strategy_candidate: true,
            candle_reversals: vec![projection],
            ..Signal::default()
        };
        let mut envelope = learning::test_support::test_only_structure_policy_mechanism_fixture(
            now_ms,
            "profile-btc-v4",
            4,
            "trend",
        )
        .qualification;
        envelope.qualification.action = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "pattern_invalidation".into(),
            stop_buffer_atr: 0.0,
            target_anchor: "pattern_target".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: Some(strategy::core::feedback::StructurePatternBoundarySelector {
                pattern_id: catalogue_id.into(),
                stop_anchor: "pattern_invalidation".into(),
                target_anchor: "pattern_target".into(),
            }),
        };
        envelope.qualification.direction = direction.to_owned();
        envelope.qualification.identity = strategy::StructurePolicyIdentity {
            schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
            catalogue_id: source.catalogue_id.clone(),
            detector_id: source.detector_id.clone(),
            detector_version: source.detector_version.clone(),
            variant_id: source.variant_id.clone(),
            parameters_sha256: source.parameters_sha256.clone(),
            parameters: source.parameters.clone(),
            context: source
                .context
                .as_ref()
                .map(|context| context.policy_scope()),
        };
        envelope.qualification.attribution = source.clone();
        envelope.qualification.timeframe = "60000ms".into();
        envelope.qualification.horizon_seconds = 60;
        let fixture =
            learning::test_support::test_only_publish_structure_policy_mechanism(envelope)
                .expect("isolated test-only pattern policy is internally consistent");
        let reference = strategy::StructurePolicyReference {
            policy_id: fixture.policy.policy_id.clone(),
            policy_version: fixture.policy.policy_version,
            policy_hash: fixture.policy.policy_hash.clone(),
            profile_id: fixture.policy.profile_id.clone(),
            profile_version: fixture.policy.profile_version,
        };
        signal.strategy_decision = Some(serde_json::json!({
            "learning_profile_id":"profile-btc-v4",
            "learning_profile_version":4,
            "source_insight_event_id":format!("insights-event:pattern-{catalogue_id}-{direction}"),
            "structure_attribution":source,
            "structure_policy_reference":reference,
        }));
        let mut settings = Settings::default();
        settings.strategies = vec![Strategy::LiveMomentum];
        settings.test_only_structure_policy_token = Some(fixture.capability_token.clone());
        settings.learned_structure_policies = apply_test_only_structure_policies(
            vec![fixture.policy],
            now_ms,
            &fixture.capability_token,
        );
        // All fixture pattern stops are <=1% from entry. Use the valid 1.5%
        // baseline so this matrix exercises exact non-widening application;
        // the separate allocator test covers widened-stop abstention.
        settings.stop_loss_percent = 1.5;
        (signal, settings)
    }

    fn assert_decision_plan_parity(
        full_settings: &SignalExecutionPlan,
        decision_context: &SignalExecutionPlan,
    ) {
        assert_eq!(full_settings.exploratory, decision_context.exploratory);
        assert_eq!(
            full_settings.effective_stop_loss_percent,
            decision_context.effective_stop_loss_percent
        );
        assert_eq!(
            full_settings.effective_take_profit_percent,
            decision_context.effective_take_profit_percent
        );
        let normalize_selection_timestamp = |provenance: &serde_json::Value| {
            let mut normalized = provenance.clone();
            let selected_at_ms = normalized
                .as_object_mut()
                .and_then(|object| object.remove("selected_at_ms"))
                .and_then(|timestamp| timestamp.as_u64())
                .expect("exit provenance must retain a valid selection timestamp");
            (normalized, selected_at_ms)
        };
        let (full_provenance, full_selected_at_ms) =
            normalize_selection_timestamp(&full_settings.exit_parameter_provenance);
        let (context_provenance, context_selected_at_ms) =
            normalize_selection_timestamp(&decision_context.exit_parameter_provenance);
        assert_eq!(
            full_provenance, context_provenance,
            "Settings and decision-context provenance must match apart from independently generated selection timestamps"
        );
        assert!(
            full_selected_at_ms.abs_diff(context_selected_at_ms) <= 5_000,
            "parity plans must have near-contemporaneous generated timestamps"
        );
        assert_eq!(
            full_settings.horizon_take_profit_percent,
            decision_context.horizon_take_profit_percent
        );
        assert_eq!(full_settings.notional, decision_context.notional);
        assert_eq!(
            full_settings.minimum_book_order,
            decision_context.minimum_book_order
        );
        assert_eq!(
            full_settings.stop_headroom_multiplier,
            decision_context.stop_headroom_multiplier
        );
        let book = |assessment: Option<DeepBookAssessment>| {
            assessment.map(|assessment| {
                (
                    assessment.available_within_band,
                    assessment.notional_cap,
                    assessment.impact_bps,
                    assessment.bid_depth_10bps,
                    assessment.ask_depth_10bps,
                    assessment.depth_imbalance_10bps,
                )
            })
        };
        assert_eq!(
            book(full_settings.deep_book),
            book(decision_context.deep_book)
        );
        assert_eq!(full_settings.side, decision_context.side);
        assert_eq!(
            format!("{:?}", full_settings.order_type),
            format!("{:?}", decision_context.order_type)
        );
        assert_eq!(full_settings.profile, decision_context.profile);
        let execution_parameters = |parameters: ExecutionParameters| {
            (
                parameters.post_only_timeout_minutes,
                parameters.vwap_duration_minutes,
                parameters.vwap_participation_rate,
                parameters.limit_offset_bps,
                parameters.trigger_offset_bps,
                parameters.trailing_distance_percent,
            )
        };
        assert_eq!(
            execution_parameters(full_settings.execution_params),
            execution_parameters(decision_context.execution_params)
        );
        assert_eq!(
            full_settings.learning_context,
            decision_context.learning_context
        );
        assert_eq!(
            full_settings.imported_execution_learning,
            decision_context.imported_execution_learning
        );
        let risk_adjustment = |adjustment: ExplorationRiskAdjustment| {
            (
                adjustment.scale,
                adjustment.sample_count,
                adjustment.weighted_net_return_percent,
                adjustment.weighted_net_return_lcb_percent,
                adjustment.regime_scoped,
            )
        };
        assert_eq!(
            risk_adjustment(full_settings.exploration_risk_adjustment),
            risk_adjustment(decision_context.exploration_risk_adjustment)
        );
        // These fields are elapsed-time measurements and are expected to differ
        // between sequential parity executions; they do not affect the plan.
    }

    #[test]
    fn learned_structure_stop_budget_rounds_up_without_understating_anchor_risk() {
        let stop_spec = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .find(|spec| spec.key.as_str() == "stop_loss_percent")
            .unwrap();
        let target_spec = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .find(|spec| spec.key.as_str() == "take_profit_percent")
            .unwrap();
        assert!((round_stop_risk_budget_up(1.2, &stop_spec).unwrap() - 1.2).abs() < 1e-9);
        assert!((round_stop_risk_budget_up(1.200_001, &stop_spec).unwrap() - 1.25).abs() < 1e-9);
        assert!(round_stop_risk_budget_up(stop_spec.max + stop_spec.step, &stop_spec).is_none());
        assert_eq!(
            round_parameter_to_nearest_step(2.979, &target_spec),
            Some(3.0)
        );
        assert!(round_parameter_to_nearest_step(target_spec.max + 0.01, &target_spec).is_none());
    }

    #[test]
    fn rev123_applies_only_from_exact_complete_source_geometry_and_uses_point1_invalidation() {
        let now_ms = 1_800_000_000_000;
        let (signal, settings, _) = rev123_case(now_ms);
        assert_eq!(settings.learned_structure_policies.len(), 1);
        let resolution = resolve_rev_sfp_entry_policy(
            &settings,
            &signal,
            None,
            Some(Strategy::LiveMomentum),
            100.5,
            true,
            now_ms,
            false,
            false,
            false,
            false,
        );
        let overlay = resolution
            .overlay
            .expect("complete exact REV-123 source geometry applies the validated action");
        assert_eq!(overlay.stop_price, 99.0);
        assert_eq!(overlay.target_price, 103.0);
        assert_eq!(resolution.audit["catalogue_id"], "REV-123");
        assert_eq!(resolution.audit["stop_anchor"], "point1_invalidation");
        assert_eq!(resolution.audit["baseline_preserved"], false);
    }

    #[tokio::test]
    async fn supported_classical_pattern_policies_apply_exact_anchors_in_production_planner() {
        let now_ms = 1_800_000_000_000;
        let catalogues = [
            "CLASS-ASCENDING-TRIANGLE",
            "CLASS-DESCENDING-TRIANGLE",
            "CLASS-SYMMETRIC-TRIANGLE",
            "CLASS-RISING-WEDGE",
            "CLASS-FALLING-WEDGE",
        ];
        for (index, (catalogue_id, direction)) in catalogues
            .into_iter()
            .flat_map(|catalogue_id| {
                ["bullish", "bearish"].map(|direction| (catalogue_id, direction))
            })
            .enumerate()
        {
            let (mut signal, mut settings) =
                classical_pattern_case(now_ms, catalogue_id, direction);
            settings.orders.push(
                serde_json::from_value(serde_json::json!({
                    "timestamp": now_ms - 1,
                    "symbol": "ETH-USDT",
                    "side": "buy",
                    "order_type": "Ioc",
                    "purpose": "signal",
                    "strategy": "live-momentum",
                    "quantity": 2.0,
                    "filled_quantity": 0.0,
                    "average_price": 100.0,
                    "reserved_notional": 200.0,
                    "status": "accepted",
                    "realized_pnl": 0.0
                }))
                .expect("bounded active-order projection fixture is a valid persisted order"),
            );
            settings.orders.push(
                serde_json::from_value(serde_json::json!({
                    "timestamp": now_ms - 2,
                    "symbol": "ETH-USDT",
                    "side": "buy",
                    "order_type": "Ioc",
                    "purpose": "signal",
                    "strategy": "live-momentum",
                    "quantity": 2.0,
                    "filled_quantity": 2.0,
                    "average_price": 100.0,
                    "status": "filled",
                    "realized_pnl": 0.0
                }))
                .expect("historical-order exclusion fixture is a valid persisted order"),
            );
            let bounded_scout_limits = Strategy::LiveMomentum
                .parameter_specs()
                .into_iter()
                .filter(|spec| {
                    matches!(
                        spec.key,
                        StrategyParameterKey::ScoutMinimumWalkForwardSamples
                            | StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds
                    )
                })
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            signal.strategy_decision.as_mut().unwrap()["strategy_parameters"] =
                serde_json::json!(bounded_scout_limits);
            let context = EntryDecisionContext::from_settings(&settings, 1);
            assert_eq!(context.orders.len(), 1);
            assert_eq!(
                context.learned_structure_policies, settings.learned_structure_policies,
                "decision context must retain exact validated structure policies"
            );
            assert_eq!(
                context.test_only_structure_policy_token, settings.test_only_structure_policy_token,
                "decision context must preserve the test-only structure-policy capability"
            );
            let policy_reference = signal
                .strategy_decision
                .as_ref()
                .and_then(|decision| decision.get("structure_policy_reference"))
                .expect("fixture carries an exact structure-policy reference");
            let policy_key = format!(
                "{}:v{}",
                policy_reference["policy_id"].as_str().unwrap(),
                policy_reference["policy_version"].as_u64().unwrap()
            );
            assert_eq!(
                context.learned_structure_policies.get(&policy_key),
                settings.learned_structure_policies.get(&policy_key),
                "decision context must carry the referenced policy under its canonical key"
            );
            assert!(context.learned_structure_policies.contains_key(&policy_key));
            let state = benchmark_fixture_state(settings.clone(), "classical-pattern-entry", index);
            let dashboard = Dashboard {
                best: vec![signal.clone()],
                markets: Arc::new(BTreeMap::new()),
                queued_at: None,
                queue_wait_ms: None,
            };
            let market = benchmark_local_market(now_ms);
            let plan = prepare_signal_execution_plan(
                &state,
                settings.clone(),
                &signal,
                &dashboard,
                &market,
                100.0,
                99.99,
                100.01,
                now_ms,
                1.0,
                true,
                true,
                settings.stop_loss_percent,
                settings.take_profit_percent,
            )
            .await
            .unwrap_or_else(|error| panic!("{catalogue_id} {direction}: {error}"));
            let context_plan = prepare_signal_execution_plan(
                &state,
                context,
                &signal,
                &dashboard,
                &market,
                100.0,
                99.99,
                100.01,
                now_ms,
                1.0,
                true,
                true,
                settings.stop_loss_percent,
                settings.take_profit_percent,
            )
            .await
            .unwrap_or_else(|error| panic!("{catalogue_id} {direction} context: {error}"));
            assert_decision_plan_parity(&plan, &context_plan);
            let application = &plan.exit_parameter_provenance["structure_policy_application"];
            assert_eq!(
                application["status"], "applied",
                "{catalogue_id} {direction}"
            );
            assert_eq!(application["catalogue_id"], catalogue_id);
            assert_eq!(application["detector_id"], format!("{catalogue_id}:v1"));
            assert_eq!(application["entry_timing"], "confirmation_close");
            assert_eq!(application["decision_timestamp_ms"], now_ms - 40);
            assert_eq!(application["confirmed_at_ms"], now_ms - 40);
            assert_eq!(
                application["source_pattern_geometry"]["harmonic_geometry"],
                serde_json::Value::Null
            );
            let (expected_stop, expected_target) = if direction == "bullish" {
                (99.0, 102.0)
            } else {
                (101.0, 98.0)
            };
            assert_eq!(application["selected_stop_price"], expected_stop);
            assert_eq!(application["selected_target_price"], expected_target);
            assert_eq!(
                plan.exit_parameter_provenance["stop_loss"]["source"],
                "validated_classical_pattern_structure_policy"
            );
            assert_eq!(
                plan.exit_parameter_provenance["stop_loss"]["absolute_anchor_price"],
                expected_stop
            );
            assert_eq!(
                plan.exit_parameter_provenance["take_profit"]["absolute_anchor_price"],
                expected_target
            );
            assert!(plan.effective_stop_loss_percent > 0.0);
            assert!(plan.effective_take_profit_percent > 0.0);
            cleanup_benchmark_fixture_files("classical-pattern-entry", index + 1);
            settings.learned_structure_policies.clear();
        }
    }

    #[tokio::test]
    async fn classical_pattern_consumer_rejects_harmonic_geometry_and_opportunity_mismatch() {
        let now_ms = 1_800_000_000_000;
        let (signal, settings) =
            classical_pattern_case(now_ms, "CLASS-ASCENDING-TRIANGLE", "bullish");
        let resolve = |signal: &Signal, settings: &Settings| {
            resolve_rev_sfp_entry_policy(
                settings,
                signal,
                None,
                Some(Strategy::LiveMomentum),
                100.0,
                true,
                now_ms,
                false,
                false,
                false,
                false,
            )
        };
        let mut harmonic = signal.clone();
        harmonic.candle_reversals[0]
            .pattern_geometry
            .as_mut()
            .unwrap()
            .harmonic_geometry = Some(strategy::StructureHarmonicGeometry::default());
        let harmonic_resolution = resolve(&harmonic, &settings);
        assert!(harmonic_resolution.overlay.is_none());

        let mut mismatched = signal.clone();
        mismatched.candle_reversals[0].opportunity_cluster_id =
            Some("op1-ffffffffffffffffffffffffffffffff".into());
        let mismatch_resolution = resolve(&mismatched, &settings);
        assert!(mismatch_resolution.overlay.is_none());
        assert_ne!(mismatch_resolution.audit["status"], "applied");

        for (mutation, mutate) in [
            ("expired geometry", 0_u8),
            ("invalidated geometry", 1_u8),
            ("incomplete geometry", 2_u8),
            ("mutated geometry", 3_u8),
        ] {
            let mut candidate = signal.clone();
            match mutate {
                0 => {
                    let projection = &mut candidate.candle_reversals[0];
                    projection.expiry_at_ms = Some(now_ms - 1);
                    projection.pattern_geometry.as_mut().unwrap().expiry_at_ms = Some(now_ms - 1);
                }
                1 => {
                    candidate.candle_reversals[0]
                        .pattern_geometry
                        .as_mut()
                        .unwrap()
                        .invalidated_at_ms = Some(now_ms - 1);
                }
                2 => candidate.candle_reversals[0].pattern_geometry = None,
                3 => {
                    candidate.candle_reversals[0]
                        .pattern_geometry
                        .as_mut()
                        .unwrap()
                        .target_level = Some(103.0);
                }
                _ => unreachable!(),
            }
            assert!(
                resolve(&candidate, &settings).overlay.is_none(),
                "{mutation} must preserve the baseline"
            );
        }

        let mut unsupported_action_settings = settings.clone();
        let policy = unsupported_action_settings
            .learned_structure_policies
            .values_mut()
            .next()
            .expect("isolated test policy exists");
        policy
            .action
            .as_mut()
            .unwrap()
            .pattern_boundary
            .as_mut()
            .unwrap()
            .pattern_id = "HARM-ABCD".into();
        assert!(
            resolve(&signal, &unsupported_action_settings)
                .overlay
                .is_none(),
            "unsupported policy actions must preserve the baseline"
        );
    }

    #[tokio::test]
    async fn rev123_widened_stop_without_adverse_reserve_abstains_in_production_entry_plan() {
        let now_ms = 1_800_000_000_000;
        let (mut signal, mut settings, _) = rev123_case(now_ms);
        // The real planner allocates only selected strategy candidates with a
        // nonzero directional confidence; keep the source event identical
        // while supplying the minimal deterministic selection context.
        signal.strategy_candidate = true;
        signal.strength = 0.8;
        signal.score = 0.8;
        settings.strategies = vec![Strategy::LiveMomentum];
        let bounded_scout_limits = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .filter(|spec| {
                matches!(
                    spec.key,
                    StrategyParameterKey::ScoutMinimumWalkForwardSamples
                        | StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds
                )
            })
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        signal.strategy_decision.as_mut().unwrap()["strategy_parameters"] =
            serde_json::json!(bounded_scout_limits);
        async fn execute_plan(
            signal: &Signal,
            settings: Settings,
            now_ms: u64,
            index: usize,
        ) -> Result<SignalExecutionPlan, String> {
            let state = benchmark_fixture_state(settings.clone(), "rev123-entry-consumer", index);
            let dashboard = Dashboard {
                best: vec![signal.clone()],
                markets: Arc::new(BTreeMap::new()),
                queued_at: None,
                queue_wait_ms: None,
            };
            let market = benchmark_local_market(now_ms);
            let context = EntryDecisionContext::from_settings(&settings, 1);
            assert_eq!(
                context.learned_structure_policies, settings.learned_structure_policies,
                "decision context must retain exact validated structure policies"
            );
            assert_eq!(
                context.test_only_structure_policy_token, settings.test_only_structure_policy_token,
                "decision context must preserve the test-only structure-policy capability"
            );
            if let Some(reference) = signal
                .strategy_decision
                .as_ref()
                .and_then(|decision| decision.get("structure_policy_reference"))
            {
                let policy_key = format!(
                    "{}:v{}",
                    reference["policy_id"].as_str().unwrap(),
                    reference["policy_version"].as_u64().unwrap()
                );
                assert_eq!(
                    context.learned_structure_policies.get(&policy_key),
                    settings.learned_structure_policies.get(&policy_key)
                );
                assert_eq!(
                    context.learned_structure_policies.contains_key(&policy_key),
                    settings
                        .learned_structure_policies
                        .contains_key(&policy_key),
                    "decision context must preserve either exact policy presence or its fail-closed absence"
                );
            }
            let full_settings_plan = prepare_signal_execution_plan(
                &state,
                settings.clone(),
                signal,
                &dashboard,
                &market,
                100.0,
                99.99,
                100.01,
                now_ms,
                1.0,
                true,
                true,
                settings.stop_loss_percent,
                settings.take_profit_percent,
            )
            .await;
            let context_plan = prepare_signal_execution_plan(
                &state,
                context,
                signal,
                &dashboard,
                &market,
                100.0,
                99.99,
                100.01,
                now_ms,
                1.0,
                true,
                true,
                settings.stop_loss_percent,
                settings.take_profit_percent,
            )
            .await;
            match (&full_settings_plan, &context_plan) {
                (Ok(full), Ok(context)) => assert_decision_plan_parity(full, context),
                (Err(full), Err(context)) => assert_eq!(full, context),
                (Ok(_), Err(error)) => panic!("context unexpectedly rejected plan: {error}"),
                (Err(error), Ok(_)) => panic!("context unexpectedly accepted plan: {error}"),
            }
            cleanup_benchmark_fixture_files("rev123-entry-consumer", index + 1);
            full_settings_plan
        }

        let unavailable_reserve = match execute_plan(&signal, settings.clone(), now_ms, 0).await {
            Err(error) => error,
            Ok(_) => panic!("an exact widened structural stop must fail closed without a reserve"),
        };
        assert_eq!(
            unavailable_reserve,
            "structural_stop_adverse_gap_reserve_unavailable_or_invalid"
        );

        let mut mismatched = signal.clone();
        let geometry = mismatched.candle_reversals[0].geometry.as_mut().unwrap();
        geometry.point1 = Some((1_000, 98.0));
        geometry.invalidation_level = Some(98.0);
        let mismatch_plan = execute_plan(&mismatched, settings.clone(), now_ms, 1)
            .await
            .expect("mismatched source geometry preserves the ordinary entry plan");
        assert_ne!(
            mismatch_plan.exit_parameter_provenance["structure_policy_application"]["status"],
            "applied"
        );
        assert_ne!(
            mismatch_plan.exit_parameter_provenance["stop_loss"]["source"],
            "validated_rev_123_structure_policy"
        );

        let mut unavailable = settings.clone();
        unavailable.learned_structure_policies.clear();
        let unavailable_plan = execute_plan(&signal, unavailable, now_ms, 2)
            .await
            .expect("an unavailable referenced policy falls back to the ordinary entry plan");
        assert_eq!(
            unavailable_plan.exit_parameter_provenance["structure_policy_application"]["status"],
            "baseline_unknown_policy"
        );
        assert_ne!(
            unavailable_plan.exit_parameter_provenance["stop_loss"]["source"],
            "validated_rev_123_structure_policy"
        );

        let mut stale = settings.clone();
        stale
            .learned_structure_policies
            .values_mut()
            .next()
            .unwrap()
            .as_of_ms = now_ms.saturating_sub(MAX_STRUCTURE_POLICY_AGE_MS + 1);
        let stale_plan = execute_plan(&signal, stale, now_ms, 3)
            .await
            .expect("a stale policy retains the ordinary entry plan");
        assert_eq!(
            stale_plan.exit_parameter_provenance["structure_policy_application"]["status"],
            "baseline_stale_policy"
        );

        let mut unsupported = settings.clone();
        unsupported
            .learned_structure_policies
            .values_mut()
            .next()
            .unwrap()
            .action
            .as_mut()
            .unwrap()
            .stop_anchor = "unsupported_anchor".into();
        let unsupported_plan = execute_plan(&signal, unsupported, now_ms, 4)
            .await
            .expect("an unsupported action retains the ordinary entry plan");
        assert_ne!(
            unsupported_plan.exit_parameter_provenance["structure_policy_application"]["status"],
            "applied"
        );

        let mut missing_reference = signal.clone();
        missing_reference
            .strategy_decision
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("structure_policy_reference");
        let missing_reference_plan = execute_plan(&missing_reference, settings.clone(), now_ms, 5)
            .await
            .expect("a missing exact policy reference retains the ordinary entry plan");
        assert_eq!(
            missing_reference_plan.exit_parameter_provenance["structure_policy_application"]
                ["status"],
            "baseline_no_policy_reference"
        );

        for fallback in [&stale_plan, &unsupported_plan, &missing_reference_plan] {
            assert_ne!(
                fallback.exit_parameter_provenance["stop_loss"]["source"],
                "validated_rev_123_structure_policy"
            );
            assert_eq!(
                fallback.effective_stop_loss_percent,
                unavailable_plan.effective_stop_loss_percent
            );
            assert_eq!(
                fallback.effective_take_profit_percent,
                unavailable_plan.effective_take_profit_percent
            );
        }
        assert_eq!(
            mismatch_plan.effective_stop_loss_percent, unavailable_plan.effective_stop_loss_percent,
            "mismatched source geometry must preserve the ordinary stop"
        );
        assert_eq!(
            mismatch_plan.effective_take_profit_percent,
            unavailable_plan.effective_take_profit_percent,
            "mismatched source geometry must preserve the ordinary target"
        );
    }

    #[tokio::test]
    async fn rectangle_entry_plan_snapshot_reaches_protective_maintenance_with_exact_fill_risk() {
        let now_ms = 1_800_000_000_500;
        let (mut signal, mut settings) = rectangle_case(now_ms);
        let bounded_scout_limits = Strategy::LiveMomentum
            .parameter_specs()
            .into_iter()
            .filter(|spec| {
                matches!(
                    spec.key,
                    StrategyParameterKey::ScoutMinimumWalkForwardSamples
                        | StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds
                )
            })
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        signal.strategy_decision.as_mut().unwrap()["strategy_parameters"] =
            serde_json::json!(bounded_scout_limits);
        let state = benchmark_fixture_state(settings.clone(), "rectangle-pm-consumer", 0);
        let dashboard = Dashboard {
            best: vec![signal.clone()],
            markets: Arc::new(BTreeMap::new()),
            queued_at: None,
            queue_wait_ms: None,
        };
        let market = benchmark_local_market(now_ms);
        let plan = prepare_signal_execution_plan(
            &state,
            settings.clone(),
            &signal,
            &dashboard,
            &market,
            101.2,
            101.19,
            101.21,
            now_ms,
            1.0,
            true,
            true,
            settings.stop_loss_percent,
            settings.take_profit_percent,
        )
        .await
        .expect("the actual entry planner accepts the exact test-only rectangle policy");
        cleanup_benchmark_fixture_files("rectangle-pm-consumer", 1);

        let application = &plan.exit_parameter_provenance["structure_policy_application"];
        assert_eq!(application["status"], "applied");
        assert_eq!(application["catalogue_id"], "CLASS-RECTANGLE");
        assert_eq!(application["detector_id"], "CLASS-RECTANGLE:v1");
        assert_eq!(application["variant_id"], "default");
        assert_eq!(application["stop_anchor"], "pattern_invalidation");
        assert_eq!(application["target_anchor"], "pattern_target");
        assert_eq!(application["selected_stop_price"], 100.1);
        assert_eq!(application["selected_target_price"], 102.25);
        assert_eq!(
            plan.exit_parameter_provenance["stop_loss"]["source"],
            "validated_class_rectangle_structure_policy"
        );
        assert_eq!(
            plan.exit_parameter_provenance["take_profit"]["source"],
            "validated_class_rectangle_structure_policy"
        );

        // Selected-order lifecycle freezes the exact source attribution and
        // policy reference from the entry decision alongside the plan audit.
        let decision = signal.strategy_decision.as_ref().unwrap();
        let attribution: strategy::StructureAttribution =
            serde_json::from_value(decision["structure_attribution"].clone()).unwrap();
        let reference: strategy::StructurePolicyReference =
            serde_json::from_value(decision["structure_policy_reference"].clone()).unwrap();
        let mut position = TraderPosition {
            quantity: 1.0,
            average_entry_price: 101.21,
            entry_timestamp_ms: now_ms,
            stop_loss_percent: Some(plan.effective_stop_loss_percent),
            exit_parameter_provenance: Some(plan.exit_parameter_provenance.clone()),
            ..TraderPosition::default()
        };
        position.lifecycle_identity = Some(CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: attribution.opportunity_cluster_id.clone(),
            episode_id: "rectangle-entry-episode".into(),
            trade_id: "rectangle-entry-trade".into(),
            profile_id: Some(reference.profile_id.clone()),
            profile_hash: None,
            profile_version: Some(reference.profile_version),
            structure_attribution: Some(attribution.clone()),
            structure_policy_reference: Some(reference.clone()),
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            source: "auto_trader_entry_reservation".into(),
        });
        let fill_request = serde_json::json!({
            "client_order_id":"rectangle-entry-order",
            "symbol":"BTC-USDT",
            "side":"buy"
        });
        let fill_response = serde_json::json!({
            "filled_quantity":1.0,
            "fill_evidence":[{
                "fill_id":"pm-fill:v1:rectangle-test:1",
                "parent_order_id":"rectangle-entry-order",
                "client_order_id":"rectangle-entry-order",
                "symbol":"BTC-USDT",
                "side":"buy",
                "quantity":1.0,
                "execution_price":101.21
            }]
        });
        super::update_initial_risk_reference(
            &mut position,
            &fill_response,
            &fill_request,
            plan.effective_stop_loss_percent,
        );
        position.entry_fill_ids = vec!["pm-fill:v1:rectangle-test:1".into()];
        assert_eq!(
            position.initial_risk_reference.as_ref().unwrap().status,
            "complete",
            "PM-linked fill evidence establishes the stop-risk budget used by protection"
        );
        assert_eq!(
            super::validated_structure_policy_anchor(&position, "stop_loss", now_ms),
            Some(100.1)
        );
        assert_eq!(
            super::validated_structure_policy_anchor(&position, "take_profit", now_ms),
            Some(102.25)
        );
        let trigger = super::profile_trigger_override_at(
            &position,
            super::ProfileProtectionTarget {
                net_return_percent: -0.5,
                reason: "initial-stop-floor",
            },
            now_ms,
        )
        .expect("production PM protection selection consumes the entry-plan source snapshot");
        assert_eq!(trigger.trigger_price, 100.1);
        assert_eq!(
            trigger.policy_source,
            "validated_class_rectangle_structure_policy_absolute_stop_anchor"
        );

        let mut expired = position.clone();
        assert_eq!(
            super::validated_structure_policy_anchor(&expired, "stop_loss", now_ms + 2_001),
            None,
            "the PM consumer must preserve its fallback after source expiry"
        );
        expired
            .initial_risk_reference
            .as_mut()
            .unwrap()
            .quote_amount = Some(0.01);
        assert_eq!(
            super::validated_structure_policy_anchor(&expired, "stop_loss", now_ms),
            None,
            "the PM consumer must preserve its fallback when filled-risk evidence is insufficient"
        );
    }

    #[test]
    fn rev123_missing_mismatched_variant_geometry_and_expired_source_preserve_baseline() {
        let now_ms = 1_800_000_000_000;
        for mutate in [0_u8, 1, 2, 3, 4, 5, 6, 7] {
            let (mut signal, settings, _) = rev123_case(now_ms);
            let mut decision_time = now_ms;
            match mutate {
                0 => signal.candle_reversals[0].geometry = None,
                1 => {
                    signal.candle_reversals[0].geometry.as_mut().unwrap().point1 =
                        Some((1_000, 98.0));
                    signal.candle_reversals[0]
                        .geometry
                        .as_mut()
                        .unwrap()
                        .invalidation_level = Some(98.0);
                }
                2 => signal.candle_reversals[0].variant_id = Some("unregistered".into()),
                3 => {
                    let expiry = signal.candle_reversals[0].expiry_at_ms.unwrap();
                    signal.timestamp = expiry + 1;
                }
                4 => {
                    signal.candle_reversals[0].opportunity_cluster_id =
                        Some("op1-00000000000000000000000000000002".into());
                }
                5 => {
                    signal.candle_reversals[0].detector_id = "REV-123:forged".into();
                }
                6 => {
                    signal.timestamp = signal.candle_reversals[0]
                        .confirmed_at_ms
                        .unwrap()
                        .saturating_sub(1);
                }
                7 => {
                    decision_time = signal.candle_reversals[0]
                        .expiry_at_ms
                        .unwrap()
                        .saturating_add(1);
                }
                _ => unreachable!(),
            }
            let decision_time = signal.timestamp.max(decision_time);
            let resolution = resolve_rev_sfp_entry_policy(
                &settings,
                &signal,
                None,
                Some(Strategy::LiveMomentum),
                100.5,
                true,
                decision_time,
                false,
                false,
                false,
                false,
            );
            assert!(
                resolution.overlay.is_none(),
                "mutation {mutate} must fail closed"
            );
            assert_eq!(resolution.audit["baseline_preserved"], true);
        }
    }

    #[test]
    fn rev123_missing_stale_or_unsupported_policy_and_event_lineage_preserve_baseline() {
        let now_ms = 1_800_000_000_000;
        for mutate in 0_u8..4 {
            let (mut signal, mut settings, _) = rev123_case(now_ms);
            match mutate {
                0 => {
                    signal
                        .strategy_decision
                        .as_mut()
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .remove("structure_policy_reference");
                }
                1 => {
                    let policy = settings
                        .learned_structure_policies
                        .values_mut()
                        .next()
                        .unwrap();
                    policy.as_of_ms = now_ms.saturating_sub(MAX_STRUCTURE_POLICY_AGE_MS + 1);
                }
                2 => {
                    let policy = settings
                        .learned_structure_policies
                        .values_mut()
                        .next()
                        .unwrap();
                    policy.action.as_mut().unwrap().stop_anchor = "unsupported_anchor".into();
                }
                3 => {
                    signal.strategy_decision.as_mut().unwrap()["source_insight_event_id"] =
                        serde_json::json!("insights-event:\ninvalid");
                    assert_eq!(
                        rev_sfp_source_event_id(signal.strategy_decision.as_ref()),
                        None,
                        "an explicit invalid direct event id must not fall back to worker lineage"
                    );
                }
                _ => unreachable!(),
            }
            let resolution = resolve_rev_sfp_entry_policy(
                &settings,
                &signal,
                None,
                Some(Strategy::LiveMomentum),
                100.5,
                true,
                now_ms,
                false,
                false,
                false,
                false,
            );
            assert!(
                resolution.overlay.is_none(),
                "mutation {mutate} must abstain"
            );
            assert_eq!(resolution.audit["baseline_preserved"], true);
        }
    }

    #[test]
    fn rev123_policy_does_not_override_explicit_or_validated_protection() {
        let now_ms = 1_800_000_000_000;
        for (explicit_stop, explicit_target, validated_policy, contextual_stop) in [
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
        ] {
            let (signal, settings, _) = rev123_case(now_ms);
            let resolution = resolve_rev_sfp_entry_policy(
                &settings,
                &signal,
                None,
                Some(Strategy::LiveMomentum),
                100.5,
                true,
                now_ms,
                explicit_stop,
                explicit_target,
                validated_policy,
                contextual_stop,
            );
            assert!(resolution.overlay.is_none());
            assert_eq!(resolution.audit["status"], "baseline_protection_precedence");
            assert_eq!(resolution.audit["baseline_preserved"], true);
        }
    }

    #[test]
    fn resolver_rejects_mismatched_detector_identity_in_isolated_test_mode() {
        let now_ms = 1_800_000_000_000;
        let fixture = learning::test_support::test_only_structure_policy_mechanism_fixture(
            now_ms,
            "profile-btc-v4",
            4,
            "range",
        );
        assert!(fixture.synthetic && fixture.mechanism_only);
        let policy = fixture.policy.clone();
        let reference = strategy::StructurePolicyReference {
            policy_id: policy.policy_id.clone(),
            policy_version: policy.policy_version,
            policy_hash: policy.policy_hash.clone(),
            profile_id: policy.profile_id.clone(),
            profile_version: policy.profile_version,
        };
        let mut settings = Settings::default();
        settings.test_only_structure_policy_token = Some(fixture.capability_token.clone());
        settings.learned_structure_policies =
            apply_test_only_structure_policies(vec![policy], now_ms, &fixture.capability_token);
        assert_eq!(settings.learned_structure_policies.len(), 1);
        let mut signal = source_signal(true);
        signal.timestamp = now_ms;
        let mut mismatched_attribution = fixture.attribution;
        mismatched_attribution.variant_id = "different-test-only-variant".into();
        let decision = signal.strategy_decision.as_mut().unwrap();
        decision["structure_attribution"] = serde_json::to_value(mismatched_attribution).unwrap();
        decision["structure_policy_reference"] = serde_json::to_value(reference).unwrap();

        let resolution = resolve_rev_sfp_entry_policy(
            &settings,
            &signal,
            None,
            Some(Strategy::LiveMomentum),
            100.01,
            true,
            now_ms,
            false,
            false,
            false,
            false,
        );
        assert!(resolution.overlay.is_none());
        assert_eq!(resolution.audit["status"], "baseline_rejected_policy");
        assert_eq!(resolution.audit["baseline_preserved"], true);
    }

    #[test]
    fn rev_sfp_missing_unknown_stale_and_unpublishable_policies_preserve_baseline() {
        let signal = source_signal(false);
        let mut settings = Settings::default();
        let no_reference = resolve_rev_sfp_entry_policy(
            &settings,
            &signal,
            None,
            Some(Strategy::LiveMomentum),
            100.5,
            false,
            100,
            false,
            false,
            false,
            false,
        );
        assert!(no_reference.overlay.is_none());
        assert_eq!(no_reference.audit["status"], "baseline_no_policy_reference");
        assert_eq!(no_reference.audit["baseline_preserved"], true);

        let with_reference = source_signal(true);
        let unknown = resolve_rev_sfp_entry_policy(
            &settings,
            &with_reference,
            None,
            Some(Strategy::LiveMomentum),
            100.5,
            false,
            100,
            false,
            false,
            false,
            false,
        );
        assert!(unknown.overlay.is_none());
        assert_eq!(unknown.audit["status"], "baseline_unknown_policy");

        let reference = reference();
        let key = format!("{}:v{}", reference.policy_id, reference.policy_version);
        settings
            .learned_structure_policies
            .insert(key.clone(), policy(100));
        let stale_now_ms = MAX_STRUCTURE_POLICY_AGE_MS + 1_000;
        let stale = resolve_rev_sfp_entry_policy(
            &settings,
            &with_reference,
            None,
            Some(Strategy::LiveMomentum),
            100.5,
            false,
            stale_now_ms,
            false,
            false,
            false,
            false,
        );
        assert!(stale.overlay.is_none());
        assert_eq!(stale.audit["status"], "baseline_stale_policy");

        settings
            .learned_structure_policies
            .insert(key, policy(stale_now_ms));
        let rejected = resolve_rev_sfp_entry_policy(
            &settings,
            &with_reference,
            None,
            Some(Strategy::LiveMomentum),
            100.5,
            false,
            stale_now_ms,
            false,
            false,
            false,
            false,
        );
        assert!(rejected.overlay.is_none());
        assert_eq!(rejected.audit["status"], "baseline_rejected_policy");
    }

    #[test]
    fn rev_sfp_anchor_geometry_and_stop_risk_preserve_reference_allowance() {
        let attribution = source_attribution();
        let action = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.1,
            target_anchor: "confirmed_opposing_swing".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: None,
        };
        let long = rev_sfp_anchor_exit_percents("bullish", 100.5, &attribution, &action).unwrap();
        assert!((long.0 - 98.8).abs() < 1e-12);
        assert!((long.1 - 105.0).abs() < 1e-12);
        assert!(long.2.is_finite() && long.2 > 0.0);
        assert!(long.3.is_finite() && long.3 > 0.0);

        let mut short_attribution = attribution;
        let context = short_attribution.context.as_mut().unwrap();
        context.direction = Some("bearish".into());
        context.level = Some(100.0);
        context.sweep_extreme = Some(101.0);
        context.target_level = Some(95.0);
        let short =
            rev_sfp_anchor_exit_percents("bearish", 99.5, &short_attribution, &action).unwrap();
        assert!((short.0 - 101.2).abs() < 1e-12);
        assert!((short.1 - 95.0).abs() < 1e-12);
        assert!(
            rev_sfp_anchor_exit_percents("bullish", 100.5, &short_attribution, &action).is_none()
        );

        let risk_cap = 100.0;
        let round_trip_cost_bps = 8.0;
        assert_eq!(
            structural_stop_adverse_reserve_bps(true, None),
            Err("structural_stop_adverse_gap_reserve_unavailable_or_invalid"),
            "the exact widened structural overlay cannot size without a sourced stop/gap reserve"
        );
        let adverse_stop_reserve_bps =
            structural_stop_adverse_reserve_bps(true, Some(12.5)).unwrap();
        let bounded = stop_risk_bounded_notional(risk_cap, 0.5, long.2, round_trip_cost_bps);
        assert!(bounded <= risk_cap);
        let baseline_loss = risk_cap * (0.5 + round_trip_cost_bps / 100.0) / 100.0;
        let selected_loss = bounded * (long.2 + round_trip_cost_bps / 100.0) / 100.0;
        assert!(selected_loss <= baseline_loss + 1e-9);

        let with_sourced_adverse_reserve = stop_risk_bounded_notional(
            risk_cap,
            0.5,
            long.2 + adverse_stop_reserve_bps / 100.0,
            round_trip_cost_bps,
        );
        assert!(with_sourced_adverse_reserve < bounded);
        let reserved_loss = with_sourced_adverse_reserve
            * (long.2 + adverse_stop_reserve_bps / 100.0 + round_trip_cost_bps / 100.0)
            / 100.0;
        let reserved_reference_loss = risk_cap * (0.5 + round_trip_cost_bps / 100.0) / 100.0;
        assert!(reserved_loss <= reserved_reference_loss + 1e-9);
    }

    #[test]
    fn unsupported_retest_or_trailing_action_has_no_geometry_overlay() {
        let attribution = source_attribution();
        let mut action = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.1,
            target_anchor: "confirmed_opposing_swing".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: None,
        };
        action.entry_timing = "first_reclaim_retest".into();
        assert!(rev_sfp_anchor_exit_percents("bullish", 100.5, &attribution, &action).is_none());

        action.entry_timing = "confirmation_close".into();
        action.trailing_activation_percent = Some(0.5);
        action.trailing_distance_percent = Some(0.2);
        assert!(rev_sfp_anchor_exit_percents("bullish", 100.5, &attribution, &action).is_none());
    }
}
