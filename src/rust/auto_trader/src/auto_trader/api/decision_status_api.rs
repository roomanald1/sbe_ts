async fn get_status(State(state): State<AutoTraderState>) -> Json<StatusResponse> {
    let lock_wait_started = std::time::Instant::now();
    let mut settings = state.settings.lock().await;
    let lock_acquired = std::time::Instant::now();
    reset_daily_budget(&mut settings);
    let response = status(&state, &settings);
    drop(settings);
    eprintln!(
        "autotrader_settings_lock route=status wait_ms={:.1} hold_ms={:.1}",
        lock_acquired.duration_since(lock_wait_started).as_secs_f64() * 1_000.0,
        lock_acquired.elapsed().as_secs_f64() * 1_000.0,
    );
    Json(response)
}

async fn get_strategy_open_position_counts(
    State(state): State<AutoTraderState>,
) -> Json<BTreeMap<String, usize>> {
    Json(
        strategy_open_position_counts_from_locks(
            state.settings.as_ref(),
            state.dated_carry.as_ref(),
        )
        .await,
    )
}

async fn strategy_open_position_counts_from_locks(
    settings: &tokio::sync::Mutex<Settings>,
    dated_carry: &tokio::sync::Mutex<DatedCarryBook>,
) -> BTreeMap<String, usize> {
    // Dated-carry signal handling acquires these locks in the opposite order
    // while deciding whether an entry is allowed. Never await the carry lock
    // while holding Settings or the two paths can deadlock and stall every
    // AutoTrader route that reads Settings, including activity refresh.
    let settings_lock_started = std::time::Instant::now();
    let mut counts = {
        let settings = settings.lock().await;
        let settings_lock_acquired = std::time::Instant::now();
        let counts = strategy_open_position_counts(&settings, 0);
        eprintln!(
            "autotrader_settings_lock route=open_position_counts wait_ms={:.1} hold_ms={:.1}",
            settings_lock_acquired
                .duration_since(settings_lock_started)
                .as_secs_f64()
                * 1_000.0,
            settings_lock_acquired.elapsed().as_secs_f64() * 1_000.0,
        );
        counts
    };
    let carry_lock_started = std::time::Instant::now();
    let open_carry_count = {
        let carry_positions = dated_carry.lock().await;
        let carry_lock_acquired = std::time::Instant::now();
        eprintln!(
            "autotrader_carry_lock route=open_position_counts wait_ms={:.1}",
            carry_lock_acquired
                .duration_since(carry_lock_started)
                .as_secs_f64()
                * 1_000.0,
        );
        carry_positions
            .positions
            .iter()
            .filter(|position| position.status.eq_ignore_ascii_case("open"))
            .count()
    };
    *counts.entry("dated-futures-carry".to_owned()).or_default() += open_carry_count;
    counts
}

fn strategy_open_position_counts(
    settings: &Settings,
    open_carry_count: usize,
) -> BTreeMap<String, usize> {
    let mut counts = settings
        .strategies
        .iter()
        .map(|strategy| (strategy.as_str().to_owned(), 0usize))
        .collect::<BTreeMap<_, _>>();
    for strategies in settings.strategy_positions.values() {
        for (name, position) in strategies {
            if position.quantity.abs() > 1e-12 {
                *counts.entry(name.clone()).or_default() += 1;
            }
        }
    }
    *counts.entry("dated-futures-carry".to_owned()).or_default() += open_carry_count;
    counts
}

#[cfg(test)]
mod strategy_open_position_count_tests {
    use super::*;

    #[tokio::test]
    async fn count_snapshot_does_not_hold_settings_while_waiting_for_carry() {
        let settings = std::sync::Arc::new(tokio::sync::Mutex::new(Settings::default()));
        let carry = std::sync::Arc::new(tokio::sync::Mutex::new(DatedCarryBook::default()));
        let carry_guard = carry.lock().await;
        let task = {
            let settings = std::sync::Arc::clone(&settings);
            let carry = std::sync::Arc::clone(&carry);
            tokio::spawn(async move {
                strategy_open_position_counts_from_locks(settings.as_ref(), carry.as_ref()).await
            })
        };
        tokio::task::yield_now().await;

        // A dated-carry signal may hold the carry lock while waiting for
        // Settings. The count reader must release Settings before it waits
        // for carry, so the opposite side can still make progress.
        let settings_guard = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            settings.lock(),
        )
        .await
        .expect("count reader must not retain Settings while waiting for carry");
        drop(settings_guard);
        drop(carry_guard);
        assert!(task.await.unwrap().contains_key("dated-futures-carry"));
    }

    #[test]
    fn counts_only_nonzero_authoritative_strategy_positions_and_carry() {
        let mut settings = Settings::default();
        settings.strategy_positions.insert(
            "BTC-USDT".to_owned(),
            BTreeMap::from([
                (
                    "live-momentum".to_owned(),
                    TraderPosition {
                        quantity: 0.5,
                        ..Default::default()
                    },
                ),
                (
                    "live-trade-flow".to_owned(),
                    TraderPosition {
                        quantity: 0.0,
                        ..Default::default()
                    },
                ),
            ]),
        );
        settings.strategy_positions.insert(
            "ETH-USDT".to_owned(),
            BTreeMap::from([
                (
                    "live-momentum".to_owned(),
                    TraderPosition {
                        quantity: -0.25,
                        ..Default::default()
                    },
                ),
                (
                    "retired-strategy".to_owned(),
                    TraderPosition {
                        quantity: 1.0,
                        ..Default::default()
                    },
                ),
            ]),
        );

        let counts = strategy_open_position_counts(&settings, 2);

        assert_eq!(counts.get("live-momentum"), Some(&2));
        assert_eq!(counts.get("live-trade-flow"), Some(&0));
        assert_eq!(counts.get("retired-strategy"), Some(&1));
        assert_eq!(counts.get("dated-futures-carry"), Some(&2));
    }
}

async fn update_daily_strategy_diagnostics(
    State(state): State<AutoTraderState>,
    Json(update): Json<DailyStrategyDiagnosticsUpdate>,
) -> StatusCode {
    let now_ms = current_time_ms();
    if update.as_of_ms == 0
        || update.as_of_ms > now_ms.saturating_add(60_000)
        || now_ms.saturating_sub(update.as_of_ms) > 36 * 60 * 60 * 1_000
    {
        return StatusCode::BAD_REQUEST;
    }
    let enabled_strategies = {
        let settings = state.settings.lock().await;
        settings
            .strategies
            .iter()
            .map(|strategy| strategy.as_str().to_owned())
            .collect::<BTreeSet<_>>()
    };
    let mut diagnostics = update
        .diagnostics
        .into_iter()
        .filter(|diagnostic| {
            diagnostic.as_of_ms > 0
                && diagnostic.as_of_ms <= now_ms.saturating_add(60_000)
                && now_ms.saturating_sub(diagnostic.as_of_ms) <= 36 * 60 * 60 * 1_000
                && enabled_strategies.contains(&diagnostic.strategy)
                && Strategy::from_name(&diagnostic.strategy).is_some_and(|strategy| {
                    !strategy.is_live_insight() && !strategy.is_dated_carry()
                })
        })
        .collect::<Vec<_>>();
    for diagnostic in &mut diagnostics {
        diagnostic
            .symbols
            .retain(|symbol| strategy::is_autotrader_symbol_allowed(&symbol.symbol));
    }
    let mut current = state
        .strategy_diagnostic
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let latest_current_timestamp = current
        .iter()
        .map(|diagnostic| diagnostic.as_of_ms)
        .max()
        .unwrap_or_default();
    if update.as_of_ms >= latest_current_timestamp {
        *current = diagnostics;
    }
    StatusCode::NO_CONTENT
}

fn live_profile_from_api(
    settings: &Settings,
    profile: StrategyParameterProfile,
    strategy: Strategy,
) -> strategy::LiveStrategyProfile {
    let parameters = profile
        .parameters
        .into_iter()
        .map(|parameter| (parameter.key, parameter.value))
        .collect::<BTreeMap<_, _>>();
    let version = settings
        .learned_profiles
        .get(&format!("{}:{}", profile.symbol, strategy.as_str()))
        .map_or(0, |profile| profile.version);
    let profile_id = strategy::profile_id(&profile.symbol, strategy.as_str(), &parameters);
    strategy::LiveStrategyProfile {
        profile_id: profile_id.clone(),
        walk_forward_evidence: walk_forward_evidence_for_profile(
            settings,
            &profile_id,
            &profile.symbol,
            strategy,
        ),
        market_regime: None,
        market_state_key: None,
        walk_forward_evidence_by_regime: walk_forward_evidence_by_regime_for_profile(
            settings,
            &profile_id,
            version,
        ),
        profile_symbol: profile.symbol,
        version,
        parameters,
    }
}

fn walk_forward_evidence_for_profile(
    settings: &Settings,
    profile_id: &str,
    profile_symbol: &str,
    strategy: Strategy,
) -> Option<strategy::StrategyWalkForwardEvidence> {
    if let Some(mut evidence) = settings
        .learned_walk_forward_evidence
        .get(profile_id)
        .cloned()
    {
        if !authorize_synthetic_walk_forward_for_test(settings, &mut evidence) {
            return None;
        }
        evidence.evidence_scope =
            strategy::StrategyWalkForwardEvidenceScope::ExactProfileUnconditioned;
        return Some(evidence);
    }
    let mut evidence = settings
        .learned_walk_forward_evidence
        .get(&format!("{profile_symbol}|{}", strategy.as_str()))
        .cloned()?;
    if !authorize_synthetic_walk_forward_for_test(settings, &mut evidence) {
        return None;
    }
    evidence.evidence_scope =
        strategy::StrategyWalkForwardEvidenceScope::SymbolStrategyUnconditionedFallback;
    Some(evidence)
}

fn authorize_synthetic_walk_forward_for_test(
    settings: &Settings,
    evidence: &mut strategy::StrategyWalkForwardEvidence,
) -> bool {
    let Some(lineage) = evidence.validation_lineage.as_mut() else {
        return true;
    };
    let Some(certificate_id) = lineage.source_certificate_id.as_deref() else {
        return true;
    };
    let Some(production_id) = certificate_id.strip_prefix("test-only-synthetic-walk-forward:")
    else {
        return true;
    };
    #[cfg(test)]
    if settings.test_only_synthetic_walk_forward_token.as_deref()
        == Some("TEST_ONLY_SYNTHETIC_WALK_FORWARD_MECHANISM_V1")
    {
        lineage.source_certificate_id = Some(production_id.to_owned());
        return true;
    }
    #[cfg(not(test))]
    let _ = (settings, production_id);
    false
}

fn walk_forward_evidence_by_regime_for_profile(
    settings: &Settings,
    profile_id: &str,
    profile_version: u64,
) -> BTreeMap<String, strategy::StrategyWalkForwardEvidence> {
    const REGIMES: [&str; 4] = ["range", "trend", "volatile", "mixed"];
    const DIRECTIONS: [&str; 2] = ["long", "short"];
    const HORIZON_SCOPES: [&str; 5] = [
        "strategy_exit_unconditioned",
        "fixed_seconds:60",
        "fixed_seconds:300",
        "fixed_seconds:900",
        "fixed_seconds:3600",
    ];
    let mut evidence_by_context = BTreeMap::new();
    for regime in REGIMES {
        for direction in DIRECTIONS {
            for horizon_scope in HORIZON_SCOPES {
                let source_key = format!(
                    "{profile_id}|regime:{regime}|direction:{direction}|horizon:{horizon_scope}"
                );
                let Some(mut evidence) = settings
                    .learned_walk_forward_evidence
                    .get(&source_key)
                    .cloned()
                else {
                    continue;
                };
                if !authorize_synthetic_walk_forward_for_test(settings, &mut evidence) {
                    continue;
                }
                let Some(lineage) = evidence.validation_lineage.as_ref() else {
                    continue;
                };
                let valid_source_lineage_digest = lineage
                    .source_lineage_sha256
                    .as_deref()
                    .is_some_and(|digest| {
                        digest.len() == 71
                            && digest.starts_with("sha256:")
                            && digest[7..]
                                .bytes()
                                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    });
                if evidence.evidence_contract_version < 3
                    || lineage.schema_version != 3
                    || lineage.profile_id.as_deref() != Some(profile_id)
                    || lineage.profile_version != Some(profile_version)
                    || lineage.cost_evidence_class.as_deref()
                        != Some("source_backed_modeled_counterfactual_spot")
                    || lineage
                        .source_certificate_id
                        .as_deref()
                        .is_none_or(str::is_empty)
                    || !valid_source_lineage_digest
                    || lineage.market_regime.as_deref() != Some(regime)
                    || lineage.direction.as_deref() != Some(direction)
                    || lineage.horizon_scope.as_deref() != Some(horizon_scope)
                    || (horizon_scope == "strategy_exit_unconditioned"
                        && lineage.horizon_seconds.is_some())
                    || (horizon_scope.starts_with("fixed_seconds:")
                        && lineage.horizon_seconds
                            != horizon_scope
                                .strip_prefix("fixed_seconds:")
                                .and_then(|seconds| seconds.parse::<u64>().ok()))
                    || evidence.history_coverage != strategy::StrategyWalkForwardCoverage::Complete
                    || evidence.cost_coverage != strategy::StrategyWalkForwardCoverage::Complete
                    || evidence.search_family_coverage
                        != strategy::StrategyWalkForwardCoverage::Complete
                    || evidence.final_holdout_status
                        != strategy::StrategyWalkForwardValidationStatus::Validated
                    || evidence.independence_status
                        != strategy::StrategyWalkForwardValidationStatus::Validated
                {
                    continue;
                }
                evidence.evidence_scope =
                    strategy::StrategyWalkForwardEvidenceScope::ExactProfileRegime;
                evidence_by_context.insert(
                    format!("{regime}|direction:{direction}|horizon:{horizon_scope}"),
                    evidence,
                );
            }
        }
    }
    evidence_by_context
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvidenceCoverageReadiness {
    subject_type: String,
    subject_id: String,
    evidence_present: bool,
    sample_count: Option<usize>,
    required_samples: Option<usize>,
    effective_samples: Option<f64>,
    age_ms: Option<u64>,
    stale: Option<bool>,
    history_coverage: Option<strategy::StrategyWalkForwardCoverage>,
    cost_coverage: Option<strategy::StrategyWalkForwardCoverage>,
    search_family_coverage: Option<strategy::StrategyWalkForwardCoverage>,
    queued_work: Option<usize>,
    completed_work: Option<usize>,
    promotion_blockers: Vec<String>,
}

fn profile_evidence_readiness(
    symbol: &str,
    strategy: Strategy,
    parameters: &BTreeMap<String, f64>,
    evidence: Option<&strategy::StrategyWalkForwardEvidence>,
    now_ms: u64,
) -> EvidenceCoverageReadiness {
    let specs = strategy.parameter_specs();
    let bounded_parameter = |key: &str| -> Option<f64> {
        let spec = specs.iter().find(|spec| spec.key.as_str() == key)?;
        let value = *parameters.get(key)?;
        let step_position = (value - spec.min) / spec.step;
        (value.is_finite()
            && value >= spec.min
            && value <= spec.max
            && spec.step > 0.0
            && (step_position - step_position.round()).abs() <= 1e-6)
            .then_some(value)
    };
    let required_samples =
        bounded_parameter("scout_minimum_walk_forward_samples").map(|value| value.round() as usize);
    let max_age_ms = bounded_parameter("scout_maximum_evidence_age_seconds")
        .map(|value| (value as u64).saturating_mul(1_000));
    let mut blockers = Vec::new();
    let age_ms = evidence.map(|value| now_ms.saturating_sub(value.last_sample_timestamp_ms));
    let stale = age_ms.zip(max_age_ms).map(|(age, max)| age > max);
    if evidence.is_none() {
        blockers.push("evidence_missing".to_owned());
    }
    if required_samples.is_none() {
        blockers.push("required_sample_threshold_unavailable".to_owned());
    }
    if max_age_ms.is_none() {
        blockers.push("maximum_evidence_age_unavailable".to_owned());
    }
    if let Some(value) = evidence {
        if required_samples.is_some_and(|required| value.sample_count < required) {
            blockers.push("insufficient_samples".to_owned());
        }
        if value.estimator != strategy::StrategyWalkForwardEstimator::RollingOriginPortfolio {
            blockers.push("oos_estimator_not_approved".to_owned());
        }
        if value.oos_fold_count == 0 {
            blockers.push("oos_folds_unavailable".to_owned());
        }
        if validate_walk_forward_validation_lineage(value, now_ms).is_err() {
            blockers.push("oos_validation_lineage_incomplete_or_invalid".to_owned());
        }
        let effective = value
            .effective_sample_size
            .unwrap_or(value.sample_count as f64);
        if !effective.is_finite()
            || required_samples.is_some_and(|required| effective < required as f64)
        {
            blockers.push("insufficient_effective_samples".to_owned());
        }
        if stale == Some(true) {
            blockers.push("evidence_stale".to_owned());
        }
        if value.history_coverage != strategy::StrategyWalkForwardCoverage::Complete {
            blockers.push("history_coverage_incomplete_or_unknown".to_owned());
        }
        if value.cost_coverage != strategy::StrategyWalkForwardCoverage::Complete {
            blockers.push("cost_coverage_incomplete_or_unknown".to_owned());
        }
        if value.search_family_coverage != strategy::StrategyWalkForwardCoverage::Complete {
            blockers.push("search_family_coverage_incomplete_or_unknown".to_owned());
        }
        if value.final_holdout_status != strategy::StrategyWalkForwardValidationStatus::Validated {
            blockers.push("final_holdout_not_validated".to_owned());
        }
        if value.independence_status != strategy::StrategyWalkForwardValidationStatus::Validated {
            blockers.push("independence_not_validated".to_owned());
        }
        if value.evidence_contract_version < 3 {
            blockers.push("independence_contract_unsupported".to_owned());
        }
        if !value
            .expectancy_ci_low_percent
            .is_some_and(|lower| lower.is_finite() && lower > 0.0)
        {
            blockers.push("positive_expectancy_not_proven".to_owned());
        }
        if !matches!(
            value.evidence_scope,
            strategy::StrategyWalkForwardEvidenceScope::ExactProfileUnconditioned
                | strategy::StrategyWalkForwardEvidenceScope::ExactProfileRegime
        ) {
            blockers.push("evidence_not_exact_profile".to_owned());
        }
    }
    EvidenceCoverageReadiness {
        subject_type: "profile".to_owned(),
        subject_id: format!("{symbol}:{}", strategy.as_str()),
        evidence_present: evidence.is_some(),
        sample_count: evidence.map(|value| value.sample_count),
        required_samples,
        effective_samples: evidence.map(|value| {
            value
                .effective_sample_size
                .unwrap_or(value.sample_count as f64)
        }),
        age_ms,
        stale,
        history_coverage: evidence.map(|value| value.history_coverage),
        cost_coverage: evidence.map(|value| value.cost_coverage),
        search_family_coverage: evidence.map(|value| value.search_family_coverage),
        // AutoTrader receives no per-profile work queue or completed-work totals.
        queued_work: None,
        completed_work: None,
        promotion_blockers: blockers,
    }
}

fn live_profile_for_symbol(
    settings: &Settings,
    symbol: &str,
    strategy: Strategy,
) -> strategy::LiveStrategyProfile {
    live_profile_from_api(
        settings,
        learned_strategy_parameter_profile(settings, symbol, strategy),
        strategy,
    )
}

const LIVE_STRUCTURE_POLICY_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1_000;
const LIVE_STRUCTURE_POLICY_CLOCK_SKEW_MS: u64 = 5 * 60 * 1_000;
const MAX_LIVE_STRUCTURE_POLICIES: usize = 2_048;

fn structure_policies_for_live_profiles(
    settings: &Settings,
    profiles: &[strategy::LiveStrategyProfile],
    strategy: Strategy,
    now_ms: u64,
) -> Vec<strategy::LearnedStructurePolicy> {
    let mut policies = settings
        .learned_structure_policies
        .values()
        .filter(|policy| {
            let age_valid = policy.as_of_ms
                <= now_ms.saturating_add(LIVE_STRUCTURE_POLICY_CLOCK_SKEW_MS)
                && now_ms.saturating_sub(policy.as_of_ms) <= LIVE_STRUCTURE_POLICY_MAX_AGE_MS;
            age_valid
                && policy.is_publishable()
                && policy.strategy == strategy.as_str()
                && profiles.iter().any(|profile| {
                    policy.symbol == profile.profile_symbol
                        && policy.profile_id == profile.profile_id
                        && policy.profile_version == profile.version
                })
        })
        .cloned()
        .collect::<Vec<_>>();
    policies.sort_by(|left, right| {
        (
            &left.symbol,
            &left.profile_id,
            left.profile_version,
            &left.policy_id,
            left.policy_version,
        )
            .cmp(&(
                &right.symbol,
                &right.profile_id,
                right.profile_version,
                &right.policy_id,
                right.policy_version,
            ))
    });
    policies.truncate(MAX_LIVE_STRUCTURE_POLICIES);
    policies
}

fn build_live_strategy_profile_set(
    settings: &Settings,
    trader_enabled: bool,
    strategy: Strategy,
) -> strategy::LiveStrategyProfileSet {
    let mut profiles = if let Some(revision) = settings.active_portfolio_revision.as_ref() {
        // Persisted operator/legacy profile lists are not configuration
        // authorities once a portfolio revision exists. Publish only values
        // resolved from that revision; open-position profiles are appended
        // below from their immutable entry-time snapshots.
        let active_entry = revision.entries.get(strategy.as_str());
        if active_entry.is_some_and(|entry| {
            entry.status == strategy::PortfolioEntryStatus::Enabled
        }) {
            let symbols = active_entry
                .filter(|entry| !entry.symbols.is_empty())
                .map(|entry| entry.symbols.iter().cloned().collect())
                .unwrap_or_else(|| strategy_profile_symbols(settings));
            strategy_parameter_profiles_for(settings, symbols, vec![strategy])
                .into_iter()
                .map(|profile| live_profile_from_api(settings, profile, strategy))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    } else if let Some(configured) = settings
        .active_live_strategy_profiles
        .get(strategy.as_str())
    {
        // Compatibility for pre-migration/test snapshots only. Production
        // startup initializes the durable portfolio before profile publish.
        configured.clone()
    } else {
        strategy_parameter_profiles_for(
            settings,
            strategy_profile_symbols(settings),
            vec![strategy],
        )
        .into_iter()
        .map(|profile| live_profile_from_api(settings, profile, strategy))
        .collect::<Vec<_>>()
    };
    profiles.retain(|profile| strategy::is_autotrader_symbol_allowed(&profile.profile_symbol));
    for profile in &mut profiles {
        profile.walk_forward_evidence = walk_forward_evidence_for_profile(
            settings,
            &profile.profile_id,
            &profile.profile_symbol,
            strategy,
        );
        profile.walk_forward_evidence_by_regime = walk_forward_evidence_by_regime_for_profile(
            settings,
            &profile.profile_id,
            profile.version,
        );
    }
    let open_positions = settings
        .strategy_positions
        .iter()
        .filter_map(|(symbol, strategies)| {
            let position = strategies
                .get(strategy.as_str())
                .filter(|position| position.quantity.abs() > 1e-12)?;
            let decision = position.strategy_decision.as_ref();
            let parameters = position_strategy_parameters(position);
            let profile_symbol = decision
                .and_then(|value| {
                    value
                        .get("learning_profile_symbol")
                        .or_else(|| value.get("scout_parameter_profile_symbol"))
                })
                .and_then(serde_json::Value::as_str)
                .unwrap_or(symbol);
            if !strategy::is_autotrader_symbol_allowed(symbol)
                || !strategy::is_autotrader_symbol_allowed(profile_symbol)
            {
                return None;
            }
            let profile_id = decision
                .and_then(|value| {
                    value
                        .get("learning_profile_id")
                        .or_else(|| value.get("profile_id"))
                })
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    strategy::profile_id(profile_symbol, strategy.as_str(), &parameters)
                });
            if !profiles
                .iter()
                .any(|profile| profile.profile_id == profile_id)
            {
                profiles.push(strategy::LiveStrategyProfile {
                    profile_id: profile_id.clone(),
                    profile_symbol: profile_symbol.to_owned(),
                    version: decision
                        .and_then(|value| value.get("learning_profile_version"))
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or_default(),
                    parameters,
                    walk_forward_evidence: walk_forward_evidence_for_profile(
                        settings,
                        &profile_id,
                        profile_symbol,
                        strategy,
                    ),
                    market_regime: None,
                    market_state_key: None,
                    walk_forward_evidence_by_regime: walk_forward_evidence_by_regime_for_profile(
                        settings,
                        &profile_id,
                        decision
                            .and_then(|value| value.get("learning_profile_version"))
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or_default(),
                    ),
                });
            }
            Some(strategy::LiveStrategyOpenPosition {
                symbol: symbol.clone(),
                profile_id,
                profile_symbol: profile_symbol.to_owned(),
            })
        })
        .collect::<Vec<_>>();
    let mut episode_reset_generations = settings
        .strategy_episode_reset_generations
        .values()
        .filter(|reset| {
            reset.strategy == strategy.as_str()
                && reset.generation > 0
                && profiles
                    .iter()
                    .any(|profile| profile.profile_id == reset.profile_id)
        })
        .map(|reset| strategy::LiveStrategyEpisodeResetGeneration {
            symbol: reset.symbol.clone(),
            profile_id: reset.profile_id.clone(),
            generation: reset.generation,
        })
        .collect::<Vec<_>>();
    episode_reset_generations.sort_by(|left, right| {
        (&left.symbol, &left.profile_id).cmp(&(&right.symbol, &right.profile_id))
    });
    let structure_policies =
        structure_policies_for_live_profiles(settings, &profiles, strategy, current_time_ms());
    let enabled = trader_enabled
        && (strategy_enabled_in_active_portfolio(settings, strategy.as_str())
            || !open_positions.is_empty());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    use std::hash::{Hash, Hasher};
    enabled.hash(&mut hasher);
    for profile in &profiles {
        profile.profile_id.hash(&mut hasher);
        profile.version.hash(&mut hasher);
        if let Some(evidence) = &profile.walk_forward_evidence {
            evidence.sample_count.hash(&mut hasher);
            evidence.last_sample_timestamp_ms.hash(&mut hasher);
            evidence
                .positive_net_rate
                .map(f64::to_bits)
                .hash(&mut hasher);
            evidence
                .average_net_return_percent
                .map(f64::to_bits)
                .hash(&mut hasher);
        }
        for (regime, evidence) in &profile.walk_forward_evidence_by_regime {
            regime.hash(&mut hasher);
            evidence.sample_count.hash(&mut hasher);
            evidence.last_sample_timestamp_ms.hash(&mut hasher);
            evidence
                .positive_net_rate
                .map(f64::to_bits)
                .hash(&mut hasher);
            evidence
                .average_net_return_percent
                .map(f64::to_bits)
                .hash(&mut hasher);
        }
    }
    for position in &open_positions {
        position.symbol.hash(&mut hasher);
        position.profile_id.hash(&mut hasher);
    }
    for reset in &episode_reset_generations {
        reset.symbol.hash(&mut hasher);
        reset.profile_id.hash(&mut hasher);
        reset.generation.hash(&mut hasher);
    }
    for policy in &structure_policies {
        policy.policy_id.hash(&mut hasher);
        policy.policy_version.hash(&mut hasher);
        policy.policy_hash.hash(&mut hasher);
        policy.profile_id.hash(&mut hasher);
        policy.profile_version.hash(&mut hasher);
    }
    strategy::LiveStrategyProfileSet {
        contract_version: strategy::LIVE_EVALUATION_CONTRACT_VERSION,
        set_version: hasher.finish(),
        strategy,
        enabled,
        profiles,
        structure_policies,
        open_positions,
        episode_reset_generations,
    }
}

#[cfg(test)]
mod episode_reset_profile_set_tests {
    use super::*;

    #[test]
    fn live_profile_set_publishes_durable_reset_generation_and_versions_the_push() {
        let strategy_kind = Strategy::LiveMomentum;
        let parameters = strategy_kind
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile_id = strategy::profile_id("BTC-USDT", strategy_kind.as_str(), &parameters);
        let profile = strategy::LiveStrategyProfile {
            profile_id: profile_id.clone(),
            profile_symbol: "BTC-USDT".into(),
            version: 1,
            market_regime: None,
            market_state_key: None,
            parameters,
            walk_forward_evidence: None,
            walk_forward_evidence_by_regime: BTreeMap::new(),
        };
        let mut settings = Settings::default();
        settings.strategies.push(strategy_kind);
        settings
            .active_live_strategy_profiles
            .insert(strategy_kind.as_str().to_owned(), vec![profile]);
        settings.strategy_episode_reset_generations.insert(
            format!("BTC-USDT|{}|{profile_id}", strategy_kind.as_str()),
            StrategyEpisodeResetState {
                symbol: "BTC-USDT".into(),
                strategy: strategy_kind.as_str().into(),
                profile_id: profile_id.clone(),
                generation: 1,
                last_reset_episode_id: Some("stopped-episode".into()),
            },
        );

        let first = build_live_strategy_profile_set(&settings, true, strategy_kind);
        assert_eq!(first.episode_reset_generation("BTC-USDT", &profile_id), 1);
        settings
            .strategy_episode_reset_generations
            .values_mut()
            .next()
            .unwrap()
            .generation = 2;
        let second = build_live_strategy_profile_set(&settings, true, strategy_kind);
        assert_eq!(second.episode_reset_generation("BTC-USDT", &profile_id), 2);
        assert_ne!(first.set_version, second.set_version);
    }
}

impl AutoTraderSocketApi {
    #[cfg(test)]
    fn for_test_state(state: AutoTraderState) -> Self {
        Self { state }
    }

    pub fn subscribe_live_profile_updates(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.state.live_profile_updates.subscribe()
    }

    pub async fn live_profile_sets(&self) -> Vec<strategy::LiveStrategyProfileSet> {
        let settings = self.state.settings.lock().await;
        Strategy::all()
            .filter(|strategy| !strategy.is_legacy_composite())
            .map(|strategy| {
                build_live_strategy_profile_set(
                    &settings,
                    self.state.enabled.load(Ordering::Relaxed),
                    strategy,
                )
            })
            .collect()
    }

    pub async fn report_decision(
        &self,
        report: strategy::LiveStrategyDecisionReport,
    ) -> Result<u16, (u16, String)> {
        receive_strategy_decision(State(self.state.clone()), Json(report))
            .await
            .map(|status| status.as_u16())
            .map_err(|(status, message)| (status.as_u16(), message))
    }

    pub async fn report_worker_diagnostic(
        &self,
        diagnostic: strategy::LiveStrategyWorkerDiagnostic,
    ) -> Result<u16, (u16, String)> {
        receive_strategy_worker_diagnostic(State(self.state.clone()), Json(diagnostic))
            .await
            .map(|status| status.as_u16())
            .map_err(|(status, message)| (status.as_u16(), message))
    }

    pub async fn apply_learning_snapshot(&self, snapshot: strategy::LearnedProfileSnapshot) {
        apply_learning_snapshot(&self.state, snapshot).await;
    }
}

async fn get_decision_parameters(
    State(state): State<AutoTraderState>,
) -> Json<DecisionParametersWithReadinessResponse> {
    let (
        max_entries_per_auto_position,
        risk_appetite,
        thresholds,
        strategy_profiles,
        exit_policy_assessments,
        exit_protection_policies,
    ) = {
        let settings = state.settings.lock().await;
        let mut strategy_profiles = strategy_parameter_profiles(&settings);
        for profile in &mut strategy_profiles {
            let profile_strategy = Strategy::from_name(&profile.strategy).unwrap_or_default();
            let parameters = profile
                .parameters
                .iter()
                .map(|parameter| (parameter.key.clone(), parameter.value))
                .collect::<BTreeMap<_, _>>();
            let profile_id =
                strategy::profile_id(&profile.symbol, profile_strategy.as_str(), &parameters);
            profile.walk_forward_evidence = walk_forward_evidence_for_profile(
                &settings,
                &profile_id,
                &profile.symbol,
                profile_strategy,
            );
            profile.walk_forward_evidence_by_regime = walk_forward_evidence_by_regime_for_profile(
                &settings,
                &profile_id,
                profile.profile_version.unwrap_or_default(),
            );
        }
        (
            settings.max_entries_per_auto_position,
            settings.risk_appetite,
            settings.learned_context_thresholds.clone(),
            strategy_profiles,
            settings
                .learned_exit_policy_assessments
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            settings
                .learned_exit_protection_policies
                .values()
                .cloned()
                .collect::<Vec<_>>(),
        )
    };
    let floor_scale = risk_floor_scale(risk_appetite);
    let contexts: Vec<ContextDecisionParameters> = thresholds
        .into_iter()
        .map(|(context, thresholds)| ContextDecisionParameters {
            exploration_allowed: !is_mixed_market_context(&context),
            context,
            learning_samples: thresholds.learning_samples,
            positive_rate: thresholds.positive_rate,
            scout_learning_samples: thresholds.scout_outcome_samples,
            scout_positive_rate: thresholds.scout_outcome_positive_rate,
            strength_floor: (thresholds.strength_floor * floor_scale)
                .clamp(0.0, 1.0),
            exploration_score_floor: (thresholds.exploration_score_floor * floor_scale)
                .max(0.0),
        })
        .collect();
    let thresholds = build_decision_thresholds(risk_appetite, max_entries_per_auto_position);
    let latest_execution = state.latest_execution_parameters.lock().await.clone();
    let refreshed_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut evidence_readiness = strategy_profiles
        .iter()
        .map(|profile| {
            let profile_strategy = Strategy::from_name(&profile.strategy).unwrap_or_default();
            let parameters = profile
                .parameters
                .iter()
                .map(|parameter| (parameter.key.clone(), parameter.value))
                .collect::<BTreeMap<_, _>>();
            profile_evidence_readiness(
                &profile.symbol,
                profile_strategy,
                &parameters,
                profile.walk_forward_evidence.as_ref(),
                refreshed_at,
            )
        })
        .collect::<Vec<_>>();
    evidence_readiness.extend(contexts.iter().map(|context| EvidenceCoverageReadiness {
        subject_type: "context".to_owned(),
        subject_id: context.context.clone(),
        evidence_present: context.scout_learning_samples > 0,
        sample_count: Some(context.scout_learning_samples),
        required_samples: None,
        effective_samples: None,
        age_ms: None,
        stale: None,
        history_coverage: None,
        cost_coverage: None,
        search_family_coverage: None,
        queued_work: None,
        completed_work: None,
        promotion_blockers: vec!["walk_forward_evidence_unavailable_for_context".to_owned()],
    }));
    Json(DecisionParametersWithReadinessResponse {
        refreshed_at,
        thresholds,
        contexts,
        latest_execution,
        strategy_profiles,
        evidence_readiness,
        exit_policy_assessments,
        exit_protection_policies,
    })
}

#[derive(Serialize)]
struct DecisionParametersWithReadinessResponse {
    refreshed_at: u64,
    thresholds: Vec<DecisionParameter>,
    contexts: Vec<ContextDecisionParameters>,
    latest_execution: Option<LatestExecutionParameters>,
    strategy_profiles: Vec<StrategyParameterProfile>,
    evidence_readiness: Vec<EvidenceCoverageReadiness>,
    exit_policy_assessments: Vec<strategy::LearnedExitPolicyAssessment>,
    exit_protection_policies: Vec<strategy::LearnedExitProtectionPolicy>,
}

#[derive(Serialize)]
struct ParameterCatalogEntry {
    key: String,
    label: String,
    default_value: f64,
    min: f64,
    max: f64,
    step: f64,
    unit: String,
}

#[derive(Serialize)]
struct CompactParameterValue {
    value: f64,
    learned_value: f64,
    configured_value: Option<f64>,
    overridden: bool,
}

#[derive(Serialize)]
struct CompactStrategyProfile {
    symbol: String,
    strategy: String,
    learning_samples: usize,
    positive_rate: Option<f64>,
    realized_pnl: f64,
    walk_forward_evidence: Option<strategy::StrategyWalkForwardEvidence>,
    walk_forward_evidence_by_regime: BTreeMap<String, strategy::StrategyWalkForwardEvidence>,
    evidence_readiness: EvidenceCoverageReadiness,
    parameters: BTreeMap<String, CompactParameterValue>,
}

#[derive(Serialize)]
struct CompactDecisionParametersResponse {
    version: u8,
    refreshed_at: u64,
    thresholds: Vec<DecisionParameter>,
    contexts: Vec<ContextDecisionParameters>,
    latest_execution: Option<LatestExecutionParameters>,
    catalog: BTreeMap<String, Vec<ParameterCatalogEntry>>,
    strategy_profiles: Vec<CompactStrategyProfile>,
    evidence_readiness: Vec<EvidenceCoverageReadiness>,
    exit_policy_assessments: Vec<strategy::LearnedExitPolicyAssessment>,
    exit_protection_policies: Vec<strategy::LearnedExitProtectionPolicy>,
}

async fn get_compact_decision_parameters(
    State(state): State<AutoTraderState>,
) -> Json<CompactDecisionParametersResponse> {
    let (
        max_entries,
        risk_appetite,
        thresholds,
        catalog,
        strategy_profiles,
        exit_policy_assessments,
        exit_protection_policies,
    ) = {
        let settings = state.settings.lock().await;
        let symbols = strategy_profile_symbols(&settings);
        let strategies = Strategy::all()
            .filter(|strategy| !strategy.is_legacy_composite())
            .collect::<Vec<_>>();
        let schemas = strategies
            .iter()
            .map(|strategy| {
                (
                    strategy.as_str().to_owned(),
                    strategy
                        .parameter_specs()
                        .iter()
                        .map(|spec| ParameterCatalogEntry {
                            key: spec.key.as_str().to_owned(),
                            label: spec.label.to_owned(),
                            default_value: spec.default,
                            min: spec.min,
                            max: spec.max,
                            step: spec.step,
                            unit: spec.unit.to_owned(),
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let mut profiles = Vec::new();
        for symbol in symbols {
            for strategy in &strategies {
                let learned = settings
                    .learned_profiles
                    .get(&format!("{symbol}:{}", strategy.as_str()));
                let parameters: BTreeMap<String, CompactParameterValue> = strategy
                    .parameter_specs()
                    .iter()
                    .map(|spec| {
                        let key = strategy_parameter_key(&symbol, *strategy, spec.key.as_str());
                        let configured = settings
                            .strategy_parameter_overrides
                            .get(&key)
                            .copied()
                            .or_else(|| {
                                legacy_strategy_parameter_name(spec.key.as_str()).and_then(|name| {
                                    settings
                                        .strategy_parameter_overrides
                                        .get(&strategy_parameter_key(&symbol, *strategy, name))
                                        .copied()
                                })
                            })
                            .filter(|value| {
                                value.is_finite() && *value >= spec.min && *value <= spec.max
                            });
                        let learned_value = learned
                            .and_then(|profile| profile.parameters.get(spec.key.as_str()).copied())
                            .filter(|value| {
                                value.is_finite() && *value >= spec.min && *value <= spec.max
                            })
                            .unwrap_or(spec.default);
                        let value = configured.unwrap_or(learned_value);
                        (
                            spec.key.as_str().to_owned(),
                            CompactParameterValue {
                                value,
                                learned_value,
                                configured_value: configured,
                                overridden: configured.is_some(),
                            },
                        )
                    })
                    .collect();
                let readiness_parameters = parameters
                    .iter()
                    .map(|(key, value)| (key.clone(), value.value))
                    .collect::<BTreeMap<_, _>>();
                profiles.push(CompactStrategyProfile {
                    symbol: symbol.clone(),
                    strategy: strategy.as_str().to_owned(),
                    learning_samples: learned.map_or(0, |profile| profile.learning_samples),
                    positive_rate: learned.and_then(|profile| {
                        (profile.learning_samples > 0).then_some(
                            profile.positive_samples as f64 / profile.learning_samples as f64,
                        )
                    }),
                    realized_pnl: learned.map_or(0.0, |profile| profile.realized_pnl),
                    walk_forward_evidence: walk_forward_evidence_for_profile(
                        &settings, &symbol, &symbol, *strategy,
                    ),
                    walk_forward_evidence_by_regime: walk_forward_evidence_by_regime_for_profile(
                        &settings,
                        &symbol,
                        learned.map_or(0, |profile| profile.version),
                    ),
                    evidence_readiness: profile_evidence_readiness(
                        &symbol,
                        *strategy,
                        &readiness_parameters,
                        walk_forward_evidence_for_profile(&settings, &symbol, &symbol, *strategy)
                            .as_ref(),
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64,
                    ),
                    parameters,
                });
            }
        }
        (
            settings.max_entries_per_auto_position,
            settings.risk_appetite,
            settings.learned_context_thresholds.clone(),
            schemas,
            profiles,
            settings
                .learned_exit_policy_assessments
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            settings
                .learned_exit_protection_policies
                .values()
                .cloned()
                .collect::<Vec<_>>(),
        )
    };
    let floor_scale = risk_floor_scale(risk_appetite);
    let contexts: Vec<ContextDecisionParameters> = thresholds
        .into_iter()
        .map(|(context, thresholds)| ContextDecisionParameters {
            exploration_allowed: !is_mixed_market_context(&context),
            context,
            learning_samples: thresholds.learning_samples,
            positive_rate: thresholds.positive_rate,
            scout_learning_samples: thresholds.scout_outcome_samples,
            scout_positive_rate: thresholds.scout_outcome_positive_rate,
            strength_floor: (thresholds.strength_floor * floor_scale)
                .clamp(0.0, 1.0),
            exploration_score_floor: (thresholds.exploration_score_floor * floor_scale)
                .max(0.0),
        })
        .collect();
    let thresholds = build_decision_thresholds(risk_appetite, max_entries);
    let latest_execution = state.latest_execution_parameters.lock().await.clone();
    let refreshed_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut evidence_readiness = strategy_profiles
        .iter()
        .map(|profile| {
            let profile_strategy = Strategy::from_name(&profile.strategy).unwrap_or_default();
            let parameters = profile
                .parameters
                .iter()
                .map(|(key, value)| (key.clone(), value.value))
                .collect::<BTreeMap<_, _>>();
            profile_evidence_readiness(
                &profile.symbol,
                profile_strategy,
                &parameters,
                profile.walk_forward_evidence.as_ref(),
                refreshed_at,
            )
        })
        .collect::<Vec<_>>();
    evidence_readiness.extend(contexts.iter().map(|context| EvidenceCoverageReadiness {
        subject_type: "context".to_owned(),
        subject_id: context.context.clone(),
        evidence_present: context.scout_learning_samples > 0,
        sample_count: Some(context.scout_learning_samples),
        required_samples: None,
        effective_samples: None,
        age_ms: None,
        stale: None,
        history_coverage: None,
        cost_coverage: None,
        search_family_coverage: None,
        queued_work: None,
        completed_work: None,
        promotion_blockers: vec!["walk_forward_evidence_unavailable_for_context".to_owned()],
    }));
    Json(CompactDecisionParametersResponse {
        version: 1,
        refreshed_at,
        thresholds,
        contexts,
        latest_execution,
        catalog,
        strategy_profiles,
        evidence_readiness,
        exit_policy_assessments,
        exit_protection_policies,
    })
}

#[derive(Serialize)]
struct ScoutVariantsResponse {
    scout_variants: BTreeMap<String, Vec<strategy::StrategyParameterScoutVariant>>,
}

async fn get_scout_parameter_variants(
    State(state): State<AutoTraderState>,
) -> Json<ScoutVariantsResponse> {
    let settings = state.settings.lock().await;
    let symbols = strategy_profile_symbols(&settings);
    let strategies = Strategy::all()
        .filter(|strategy| !strategy.is_legacy_composite())
        .collect::<Vec<_>>();
    let mut variants = BTreeMap::new();
    for profile in strategy_parameter_profiles_for(&settings, symbols, strategies) {
        for parameter in profile.parameters {
            if !parameter.scout_variants.is_empty() {
                variants.insert(
                    format!("{}:{}:{}", profile.symbol, profile.strategy, parameter.key),
                    parameter.scout_variants,
                );
            }
        }
    }
    Json(ScoutVariantsResponse {
        scout_variants: variants,
    })
}

#[derive(Serialize)]
struct DailyStrategyParametersResponse {
    strategy_profiles: Vec<StrategyParameterProfile>,
}

async fn get_daily_strategy_parameters(
    State(state): State<AutoTraderState>,
) -> Json<DailyStrategyParametersResponse> {
    let lock_wait_started = std::time::Instant::now();
    let settings = state.settings.lock().await;
    let lock_acquired = std::time::Instant::now();
    let mut strategy_profiles = daily_strategy_parameter_profiles(&settings);
    for profile in &mut strategy_profiles {
        let profile_strategy = Strategy::from_name(&profile.strategy).unwrap_or_default();
        profile.walk_forward_evidence = walk_forward_evidence_for_profile(
            &settings,
            &profile.symbol,
            &profile.symbol,
            profile_strategy,
        );
        profile.walk_forward_evidence_by_regime = walk_forward_evidence_by_regime_for_profile(
            &settings,
            &profile.symbol,
            profile.profile_version.unwrap_or_default(),
        );
    }
    let profile_count = strategy_profiles.len();
    drop(settings);
    eprintln!(
        "autotrader_settings_lock route=daily_scan_parameters wait_ms={:.1} hold_ms={:.1} profiles={}",
        lock_acquired.duration_since(lock_wait_started).as_secs_f64() * 1_000.0,
        lock_acquired.elapsed().as_secs_f64() * 1_000.0,
        profile_count,
    );
    Json(DailyStrategyParametersResponse { strategy_profiles })
}

#[cfg(test)]
fn build_context_decision_parameters(
    learning: &BTreeMap<String, LearningStats>,
    risk_appetite: f64,
) -> Vec<ContextDecisionParameters> {
    let floor_scale = risk_floor_scale(risk_appetite);
    let contexts = learning
        .keys()
        .filter_map(|key| learning_context_prefix(key))
        .collect::<BTreeSet<_>>();
    contexts
        .into_iter()
        .map(|context| {
            let stats = context_learning_stats(learning, &context);
            let scout_stats = context_learning_stats(learning, &format!("scout:{context}"));
            let positive_rate =
                (stats.samples > 0).then_some(stats.positive as f64 / stats.samples as f64);
            let scout_positive_rate = (scout_stats.samples > 0)
                .then_some(scout_stats.positive as f64 / scout_stats.samples as f64);
            let strength_floor =
                (adaptive_strength_floor(learning, &context) * floor_scale).clamp(0.0, 1.0);
            let exploration_score_floor =
                (adaptive_exploration_score_floor(learning, &context) * floor_scale).max(0.0);
            ContextDecisionParameters {
                exploration_allowed: !is_mixed_market_context(&context),
                context,
                learning_samples: stats.samples,
                positive_rate,
                scout_learning_samples: scout_stats.samples,
                scout_positive_rate,
                strength_floor,
                exploration_score_floor,
            }
        })
        .collect()
}

#[cfg(test)]
fn learning_context_prefix(key: &str) -> Option<String> {
    let context = key.split(":P").next()?;
    let parts = context.split(':').collect::<Vec<_>>();
    let offset = usize::from(parts.first() == Some(&"scout"));
    if parts.len() < offset + 3 || !matches!(parts[offset], "long" | "short") {
        return None;
    }
    // Preserve the dimensions used by market_context: side, regime, symbol,
    // and (when present) strategy. This makes the UI reflect actual profiles.
    let dimensions = (offset + 3).min(parts.len());
    let dimensions = if parts.len() > offset + 3 {
        offset + 4
    } else {
        dimensions
    };
    let prefix = parts[offset..dimensions].join(":");
    Some(prefix)
}

fn build_decision_thresholds(
    risk_appetite: f64,
    max_entries_per_auto_position: u32,
) -> Vec<DecisionParameter> {
    let mut thresholds = Vec::new();
    thresholds.extend(signal_qualification_thresholds(risk_appetite));
    thresholds.extend(counterfactual_relaxation_thresholds());
    thresholds.extend(order_selection_thresholds(risk_appetite));
    thresholds.extend(market_context_thresholds());
    thresholds.extend(learning_thresholds());
    thresholds.extend(risk_and_hedging_thresholds());
    thresholds.extend(risk_and_re_entry_thresholds(max_entries_per_auto_position));
    thresholds.extend(exit_policy_thresholds());
    thresholds
}

fn strategy_parameter_profiles(settings: &Settings) -> Vec<StrategyParameterProfile> {
    let strategies = settings
        .strategies
        .iter()
        .copied()
        .filter(|strategy| !strategy.is_legacy_composite())
        .collect::<Vec<_>>();
    strategy_parameter_profiles_for(settings, strategy_profile_symbols(settings), strategies)
}

fn strategy_profile_symbols(_settings: &Settings) -> BTreeSet<String> {
    let mut symbols = strategy::autotrader_allowed_symbols()
        .iter()
        .copied()
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    // Include symbols with actual profile/outcome state so the audit can show
    // what the strategy used for long-tail assets and non-USDT quote pairs.
    // The snapshot contract only includes symbols accepted by AutoTrader.
    symbols.retain(|symbol| strategy::is_autotrader_symbol_allowed(symbol));
    symbols
}

fn daily_strategy_parameter_profiles(settings: &Settings) -> Vec<StrategyParameterProfile> {
    let allowed_symbols = strategy::autotrader_allowed_symbols()
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let daily_symbols = [
        "BTC-USDT",
        "ETH-USDT",
        "BNB-USDT",
        "XRP-USDT",
        "SOL-USDT",
        "ADA-USDT",
        "DOGE-USDT",
    ];
    let portfolio_symbols = [
        "BTC-USDT",
        "ETH-USDT",
        "BNB-USDT",
        "XRP-USDT",
        "ADA-USDT",
        "SOL-USDT",
        "DOGE-USDT",
        "LTC-USDT",
        "TRX-USDT",
        "LINK-USDT",
        "AVAX-USDT",
    ];
    const NON_PORTFOLIO_STRATEGIES: [&str; 10] = [
        "donchian-55-btc200",
        "donchian-20-sma200",
        "donchian-20-btc200",
        "donchian-10-btc200",
        "donchian-20-btc200-hold3",
        "trend-sleeves-btc200",
        "trend-50-200",
        "relative-strength-90-sma200",
        "risk-adjusted-monthly-momentum",
        "rsi2-oversold-rebound",
    ];
    let symbols = allowed_symbols
        .iter()
        .map(|symbol| (*symbol).to_owned())
        .collect::<BTreeSet<_>>();
    let strategies = [
        Strategy::Donchian55Btc200,
        Strategy::Donchian20Sma200,
        Strategy::Donchian20Btc200,
        Strategy::Donchian10Btc200,
        Strategy::Donchian20Btc200Hold3,
        Strategy::RiskAdjustedTrendPortfolio,
        Strategy::TrendSleevesBtc200,
        Strategy::Trend50200,
        Strategy::RelativeStrength90Sma200,
        Strategy::RiskAdjustedMonthlyMomentum,
        Strategy::Rsi2OversoldRebound,
    ]
    .into_iter()
    .collect::<Vec<_>>();
    strategy_parameter_profiles_for(settings, symbols, strategies)
        .into_iter()
        .filter(|profile| {
            if profile.strategy == "risk-adjusted-trend-portfolio" {
                portfolio_symbols.contains(&profile.symbol.as_str())
            } else {
                daily_symbols.contains(&profile.symbol.as_str())
                    && NON_PORTFOLIO_STRATEGIES.contains(&profile.strategy.as_str())
            }
        })
        .collect()
}

fn strategy_parameter_profiles_for(
    settings: &Settings,
    symbols: BTreeSet<String>,
    strategies: Vec<Strategy>,
) -> Vec<StrategyParameterProfile> {
    let strategy_names = strategies
        .iter()
        .map(|strategy| strategy.as_str())
        .collect::<BTreeSet<_>>();
    let mut variants_by_profile = BTreeMap::new();
    for variant in &settings.learned_scout_parameter_variants {
        if !symbols.contains(&variant.symbol) || !strategy_names.contains(variant.strategy.as_str())
        {
            continue;
        }
        variants_by_profile
            .entry((variant.symbol.clone(), variant.strategy.clone()))
            .or_insert_with(Vec::new)
            .push(variant);
    }
    let variants_by_profile = &variants_by_profile;
    symbols
        .into_iter()
        .flat_map(|symbol| {
            strategies.iter().copied().map(move |strategy| {
                let variants = variants_by_profile
                    .get(&(symbol.clone(), strategy.as_str().to_owned()))
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                learned_strategy_parameter_profile_with_variants(
                    settings, &symbol, strategy, variants,
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod decision_profile_tests {
    use super::*;

    fn evidence(samples: usize) -> strategy::StrategyWalkForwardEvidence {
        strategy::StrategyWalkForwardEvidence {
            sample_count: samples,
            positive_net_rate: Some(0.5),
            average_net_return_percent: Some(0.1),
            last_sample_timestamp_ms: 10,
            ..Default::default()
        }
    }

    #[test]
    fn active_portfolio_parameters_override_persisted_live_profile_variants() {
        let mut settings = Settings::default();
        initialize_active_portfolio_revision(&mut settings, 111).unwrap();
        let strategy_kind = Strategy::LiveMomentum;
        let entry = settings
            .active_portfolio_revision
            .as_mut()
            .unwrap()
            .entries
            .get_mut(strategy_kind.as_str())
            .unwrap();
        entry.status = strategy::PortfolioEntryStatus::Enabled;
        entry.execution_mode = strategy::PortfolioExecutionMode::Paper;
        entry.execution_destination = Some("paper_exchange".into());

        let independently_configured = strategy_kind
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.max))
            .collect::<BTreeMap<_, _>>();
        settings.active_live_strategy_profiles.insert(
            strategy_kind.as_str().into(),
            vec![strategy::LiveStrategyProfile {
                profile_id: strategy::profile_id(
                    "BTC-USDT",
                    strategy_kind.as_str(),
                    &independently_configured,
                ),
                profile_symbol: "BTC-USDT".into(),
                version: 999,
                parameters: independently_configured,
                walk_forward_evidence: None,
                market_regime: None,
                market_state_key: None,
                walk_forward_evidence_by_regime: BTreeMap::new(),
            }],
        );

        let profile_set = build_live_strategy_profile_set(&settings, true, strategy_kind);
        let profile = profile_set
            .profiles
            .iter()
            .find(|profile| profile.profile_symbol == "BTC-USDT")
            .expect("active portfolio publishes its canonical evaluator profile");
        for spec in strategy_kind.parameter_specs() {
            assert_eq!(profile.parameters[spec.key.as_str()], spec.default);
        }
        assert_ne!(profile.version, 999, "stored profile cannot override portfolio revision");
    }

    fn exact_context_certificate(
        profile_id: &str,
        profile_version: u64,
        regime: &str,
        direction: &str,
        horizon_scope: &str,
        samples: usize,
    ) -> strategy::StrategyWalkForwardEvidence {
        let horizon_seconds = horizon_scope
            .strip_prefix("fixed_seconds:")
            .and_then(|seconds| seconds.parse::<u64>().ok());
        let mut evidence = evidence(samples);
        evidence.evidence_contract_version = 3;
        evidence.history_coverage = strategy::StrategyWalkForwardCoverage::Complete;
        evidence.cost_coverage = strategy::StrategyWalkForwardCoverage::Complete;
        evidence.search_family_coverage = strategy::StrategyWalkForwardCoverage::Complete;
        evidence.final_holdout_status = strategy::StrategyWalkForwardValidationStatus::Validated;
        evidence.independence_status = strategy::StrategyWalkForwardValidationStatus::Validated;
        evidence.point_in_time_cutoff_timestamp_ms = Some(9);
        evidence.validation_lineage = Some(strategy::StrategyWalkForwardValidationLineage {
            schema_version: 3,
            profile_id: Some(profile_id.to_owned()),
            profile_version: Some(profile_version),
            cost_evidence_class: Some("source_backed_modeled_counterfactual_spot".into()),
            market_regime: Some(regime.to_owned()),
            direction: Some(direction.to_owned()),
            horizon_seconds,
            horizon_scope: Some(horizon_scope.to_owned()),
            source_certificate_id: Some("certificate-1".into()),
            source_lineage_sha256: Some(format!("sha256:{}", "4".repeat(64))),
            ..Default::default()
        });
        evidence
    }

    fn readiness_parameters() -> BTreeMap<String, f64> {
        Strategy::LiveMomentum
            .parameter_specs()
            .iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect()
    }

    #[test]
    fn evidence_readiness_distinguishes_missing_zero_stale_incomplete_and_ready() {
        let now = 100_000_000;
        let parameters = readiness_parameters();
        let missing =
            profile_evidence_readiness("BTC-USDT", Strategy::LiveMomentum, &parameters, None, now);
        assert!(!missing.evidence_present);
        assert_eq!(missing.sample_count, None);
        assert!(
            missing
                .promotion_blockers
                .iter()
                .any(|blocker| blocker == "evidence_missing")
        );

        let zero = strategy::StrategyWalkForwardEvidence {
            last_sample_timestamp_ms: now,
            ..evidence(0)
        };
        let zero_view = profile_evidence_readiness(
            "BTC-USDT",
            Strategy::LiveMomentum,
            &parameters,
            Some(&zero),
            now,
        );
        assert!(zero_view.evidence_present);
        assert_eq!(zero_view.sample_count, Some(0));
        assert!(
            zero_view
                .promotion_blockers
                .iter()
                .any(|blocker| blocker == "insufficient_samples")
        );

        let mut stale = evidence(100);
        stale.last_sample_timestamp_ms = 1;
        let stale_view = profile_evidence_readiness(
            "BTC-USDT",
            Strategy::LiveMomentum,
            &parameters,
            Some(&stale),
            now,
        );
        assert_eq!(stale_view.stale, Some(true));
        assert!(
            stale_view
                .promotion_blockers
                .iter()
                .any(|blocker| blocker == "evidence_stale")
        );

        let mut partial = evidence(100);
        partial.last_sample_timestamp_ms = now;
        partial.history_coverage = strategy::StrategyWalkForwardCoverage::Partial;
        let partial_view = profile_evidence_readiness(
            "BTC-USDT",
            Strategy::LiveMomentum,
            &parameters,
            Some(&partial),
            now,
        );
        assert_eq!(
            partial_view.history_coverage,
            Some(strategy::StrategyWalkForwardCoverage::Partial)
        );
        assert!(
            partial_view
                .promotion_blockers
                .iter()
                .any(|blocker| blocker == "history_coverage_incomplete_or_unknown")
        );

        let mut ready = evidence(100);
        ready.last_sample_timestamp_ms = now;
        ready.effective_sample_size = Some(100.0);
        ready.history_coverage = strategy::StrategyWalkForwardCoverage::Complete;
        ready.cost_coverage = strategy::StrategyWalkForwardCoverage::Complete;
        ready.search_family_coverage = strategy::StrategyWalkForwardCoverage::Complete;
        ready.final_holdout_status = strategy::StrategyWalkForwardValidationStatus::Validated;
        ready.expectancy_ci_low_percent = Some(0.01);
        ready.evidence_scope =
            strategy::StrategyWalkForwardEvidenceScope::ExactProfileUnconditioned;
        let ready_view = profile_evidence_readiness(
            "BTC-USDT",
            Strategy::LiveMomentum,
            &parameters,
            Some(&ready),
            now,
        );
        assert!(
            ready_view
                .promotion_blockers
                .iter()
                .any(|blocker| blocker == "independence_not_validated")
        );
        for blocker in [
            "oos_estimator_not_approved",
            "oos_folds_unavailable",
            "oos_validation_lineage_incomplete_or_invalid",
        ] {
            assert!(
                ready_view
                    .promotion_blockers
                    .iter()
                    .any(|value| value == blocker)
            );
        }
        assert_eq!(ready_view.effective_samples, Some(100.0));
    }

    #[test]
    fn live_profile_evidence_uses_exact_then_symbol_and_never_strategy_wide() {
        let profile_id = strategy::profile_id(
            "MON-USDT",
            Strategy::LiveMomentum.as_str(),
            &BTreeMap::new(),
        );
        let mut settings = Settings::default();
        assert_eq!(
            walk_forward_evidence_for_profile(
                &settings,
                &profile_id,
                "MON-USDT",
                Strategy::LiveMomentum,
            ),
            None
        );

        settings
            .learned_walk_forward_evidence
            .insert("MON-USDT|live-momentum".to_owned(), evidence(20));
        assert_eq!(
            walk_forward_evidence_for_profile(
                &settings,
                &profile_id,
                "MON-USDT",
                Strategy::LiveMomentum,
            )
            .unwrap()
            .sample_count,
            20
        );

        settings
            .learned_walk_forward_evidence
            .insert(profile_id.clone(), evidence(10));
        assert_eq!(
            walk_forward_evidence_for_profile(
                &settings,
                &profile_id,
                "MON-USDT",
                Strategy::LiveMomentum,
            )
            .unwrap()
            .sample_count,
            10
        );

        settings
            .learned_walk_forward_evidence
            .insert(Strategy::LiveMomentum.as_str().to_owned(), evidence(30));
        assert_eq!(
            walk_forward_evidence_for_profile(
                &settings,
                "another-profile",
                "OTHER-USDT",
                Strategy::LiveMomentum,
            ),
            None
        );
    }

    #[test]
    fn live_profile_context_evidence_requires_exact_profile_regime_direction_and_horizon() {
        let profile_id = strategy::profile_id(
            "BTC-USDT",
            Strategy::LiveMomentum.as_str(),
            &BTreeMap::new(),
        );
        let mut settings = Settings::default();
        settings
            .learned_walk_forward_evidence
            .insert(
                "BTC-USDT|live-momentum|regime:trend|direction:long|horizon:strategy_exit_unconditioned"
                    .into(),
                exact_context_certificate(
                    &profile_id,
                    7,
                    "trend",
                    "long",
                    "strategy_exit_unconditioned",
                    7,
                ),
            );
        settings.learned_walk_forward_evidence.insert(
            format!("{profile_id}|regime:trend|direction:long|horizon:strategy_exit_unconditioned"),
            exact_context_certificate(
                &profile_id,
                6,
                "trend",
                "long",
                "strategy_exit_unconditioned",
                11,
            ),
        );
        assert!(walk_forward_evidence_by_regime_for_profile(&settings, &profile_id, 7).is_empty());

        settings.learned_walk_forward_evidence.insert(
            format!("{profile_id}|regime:trend|direction:long|horizon:strategy_exit_unconditioned"),
            exact_context_certificate(
                &profile_id,
                7,
                "trend",
                "long",
                "strategy_exit_unconditioned",
                11,
            ),
        );
        let context_key = "trend|direction:long|horizon:strategy_exit_unconditioned";
        let by_context = walk_forward_evidence_by_regime_for_profile(&settings, &profile_id, 7);
        assert_eq!(by_context[context_key].sample_count, 11);
        assert_eq!(
            by_context[context_key].evidence_scope,
            strategy::StrategyWalkForwardEvidenceScope::ExactProfileRegime
        );
        assert!(!by_context.contains_key("trend"));
        assert!(
            !by_context.contains_key("trend|direction:short|horizon:strategy_exit_unconditioned")
        );

        settings
            .learned_walk_forward_evidence
            .insert("BTC-USDT|live-momentum".into(), evidence(4));
        let fallback = walk_forward_evidence_for_profile(
            &settings,
            &profile_id,
            "BTC-USDT",
            Strategy::LiveMomentum,
        )
        .unwrap();
        assert_eq!(
            fallback.evidence_scope,
            strategy::StrategyWalkForwardEvidenceScope::SymbolStrategyUnconditionedFallback
        );
        settings
            .learned_walk_forward_evidence
            .insert(profile_id.clone(), evidence(12));
        let exact = walk_forward_evidence_for_profile(
            &settings,
            &profile_id,
            "BTC-USDT",
            Strategy::LiveMomentum,
        )
        .unwrap();
        assert_eq!(
            exact.evidence_scope,
            strategy::StrategyWalkForwardEvidenceScope::ExactProfileUnconditioned
        );
    }

    #[test]
    fn live_profile_refresh_builds_only_the_requested_strategy_profiles() {
        let settings = Settings::default();
        let profiles = strategy_parameter_profiles_for(
            &settings,
            BTreeSet::from(["BTC-USDT".to_owned(), "ETH-USDT".to_owned()]),
            vec![Strategy::LiveMomentum],
        );

        assert_eq!(profiles.len(), 2);
        assert!(
            profiles
                .iter()
                .all(|profile| profile.strategy == Strategy::LiveMomentum.as_str())
        );
    }

    #[test]
    fn profiles_include_only_symbols_allowed_by_autotrader() {
        let mut settings = Settings::default();
        let parameters = BTreeMap::new();
        settings.learned_profiles.insert(
            "BTC-USDT:live-momentum".into(),
            strategy::StrategyProfile {
                profile_id: strategy::profile_id("BTC-USDT", "live-momentum", &parameters),
                version: 1,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters,
                learning_samples: 3,
                positive_samples: 1,
                realized_pnl: -0.2,
            },
        );

        let profiles = strategy_parameter_profiles(&settings);
        let profile = profiles
            .iter()
            .find(|profile| profile.symbol == "BTC-USDT" && profile.strategy == "live-momentum")
            .expect("allowed symbol profile");
        assert_eq!(profile.learning_samples, 3);
        assert_eq!(profile.positive_rate, Some(1.0 / 3.0));
    }

    #[test]
    fn walk_forward_profiles_include_only_allowed_symbols_and_configured_strategies() {
        let mut settings = Settings::default();
        settings.strategies = vec![Strategy::LiveMomentum];
        settings
            .learned_walk_forward_evidence
            .insert("XMSTR-USDT|live-momentum".into(), evidence(99));
        settings
            .learned_walk_forward_evidence
            .insert("BTC-USDT|unknown-strategy".into(), evidence(99));

        let profiles = strategy_parameter_profiles(&settings);
        assert!(!profiles.is_empty());
        assert!(profiles.iter().all(|profile| {
            strategy::is_autotrader_symbol_allowed(&profile.symbol)
                && profile.strategy == Strategy::LiveMomentum.as_str()
        }));
    }

    #[test]
    fn decision_profiles_include_paired_scout_variants_from_learning_snapshot() {
        let mut settings = Settings::default();
        let spec = Strategy::LiveMomentum.parameter_specs()[0];
        settings
            .learned_scout_parameter_variants
            .push(strategy::ScoutParameterVariant {
                symbol: "BTC-USDT".into(),
                strategy: Strategy::LiveMomentum.as_str().into(),
                market_regime: None,
                baseline_profile_id: String::new(),
                parameter: spec.key.as_str().into(),
                candidate_value: spec.default,
                sample_count: 3,
                minimum_samples: 6,
                average_net_improvement_percent: 0.12,
                lower_90_one_sided_improvement_percent: None,
                upper_90_one_sided_improvement_percent: None,
                paired_baseline_increase_samples: 0,
                paired_baseline_decrease_samples: 2,
                paired_baseline_same_samples: 0,
                paired_baseline_unknown_samples: 0,
                paired_baseline_delta_mean: Some(-0.1),
                paired_baseline_delta_samples: 3,
                promoted: false,
                rejected: false,
            });

        let profiles = strategy_parameter_profiles(&settings);
        let profile = profiles
            .iter()
            .find(|profile| {
                profile.symbol == "BTC-USDT" && profile.strategy == Strategy::LiveMomentum.as_str()
            })
            .expect("live momentum profile");
        let parameter = profile
            .parameters
            .iter()
            .find(|parameter| parameter.key == spec.key.as_str())
            .expect("tested parameter");
        assert_eq!(parameter.scout_variants.len(), 1);
        assert_eq!(parameter.scout_variants[0].sample_count, 3);
        assert_eq!(
            parameter.scout_variants[0].paired_baseline_decrease_samples,
            2
        );
        assert_eq!(
            parameter.scout_variants[0].paired_baseline_delta_mean,
            Some(-0.1)
        );
    }

    #[test]
    fn scout_and_trade_history_share_the_live_context_row() {
        assert_eq!(
            learning_context_prefix("scout:long:range:XRP-USDC:live-momentum:trade"),
            Some("long:range:XRP-USDC:live-momentum".into())
        );
    }
}
