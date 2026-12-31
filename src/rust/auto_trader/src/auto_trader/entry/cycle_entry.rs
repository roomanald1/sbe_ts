static NEXT_ENTRY_CYCLE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const MAX_CANDIDATE_DETAILS_PER_CYCLE: usize = 128;
const MAX_CONFIGURED_CANDIDATE_OBSERVATIONS: usize = 8_192;

fn configured_condition_timeframes(
    expression: &strategy::ConditionExpression,
    timeframes: &mut BTreeSet<String>,
) {
    match expression {
        strategy::ConditionExpression::All(conditions)
        | strategy::ConditionExpression::Any(conditions) => {
            for condition in conditions {
                configured_condition_timeframes(condition, timeframes);
            }
        }
        strategy::ConditionExpression::Not(condition)
        | strategy::ConditionExpression::RisingEdge(condition) => {
            configured_condition_timeframes(condition, timeframes);
        }
        strategy::ConditionExpression::Component(component) => {
            if component.component == strategy::StrategyComponent::HigherTimeframeTrend {
                if let Some(strategy::ComponentParameter::Text(timeframe)) =
                    component.parameters.get("timeframe")
                {
                    timeframes.insert(timeframe.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod configured_candidate_timeframe_tests {
    use super::configured_condition_timeframes;
    use std::collections::{BTreeMap, BTreeSet};
    use strategy::{
        ComponentConfiguration, ComponentParameter, ComponentPredicate, ConditionExpression,
        StrategyComponent,
    };

    #[test]
    fn discovers_nested_higher_timeframe_inputs_without_reordering_or_substitution() {
        let condition = ConditionExpression::All(vec![
            ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::Sma,
                version: 1,
                predicate: ComponentPredicate::PriceAbove,
                parameters: BTreeMap::new(),
                direction: None,
            }),
            ConditionExpression::Not(Box::new(ConditionExpression::Component(
                ComponentConfiguration {
                    component: StrategyComponent::HigherTimeframeTrend,
                    version: 1,
                    predicate: ComponentPredicate::BullTrend,
                    parameters: BTreeMap::from([(
                        "timeframe".to_owned(),
                        ComponentParameter::Text("1d".to_owned()),
                    )]),
                    direction: None,
                },
            ))),
            ConditionExpression::RisingEdge(Box::new(ConditionExpression::Component(
                ComponentConfiguration {
                    component: StrategyComponent::HigherTimeframeTrend,
                    version: 1,
                    predicate: ComponentPredicate::BearTrend,
                    parameters: BTreeMap::from([(
                        "timeframe".to_owned(),
                        ComponentParameter::Text("12h".to_owned()),
                    )]),
                    direction: None,
                },
            ))),
        ]);
        let mut timeframes = BTreeSet::new();

        configured_condition_timeframes(&condition, &mut timeframes);

        assert_eq!(
            timeframes,
            BTreeSet::from(["1d".to_owned(), "12h".to_owned()])
        );
    }
}

async fn evaluate_loaded_configured_candidates(
    state: &AutoTraderState,
    evaluation_time_ms: u64,
) -> Vec<Signal> {
    let candidates = {
        let settings = state.settings.lock().await;
        settings
            .approved_candidate_configurations
            .values()
            .filter_map(|candidate| {
                loaded_candidate_identity(candidate)
                    .ok()
                    .map(|identity| (identity, candidate.configuration.clone()))
            })
            .collect::<Vec<_>>()
    };
    if candidates.is_empty() {
        return Vec::new();
    }
    // Research configurations retain their exact source spelling (for example
    // BTCUSDT). QEPR candle data has its own frozen 16-symbol market-data
    // contract, which must not be narrowed to the generic 11-symbol execution
    // allowlist. Historical candidates continue to use that existing runtime
    // allowlist. Alias returned evidence back to the exact configured spelling
    // for evaluation and identity-linked observations.
    let mut symbols_by_timeframe = BTreeMap::<String, BTreeMap<String, BTreeSet<String>>>::new();
    for (_, configuration) in &candidates {
        let configured_symbols = configuration
            .market
            .symbols
            .iter()
            .chain(configuration.market.reference_markets.iter())
            .filter_map(|symbol| {
                let canonical = match configuration.source {
                    strategy::CandidateSource::QeprFrozen => {
                        strategy::canonical_qepr_candle_symbol(symbol)
                    }
                    _ => strategy::canonical_autotrader_symbol(symbol),
                };
                canonical.map(|canonical| (canonical.to_owned(), symbol.clone()))
            })
            .collect::<Vec<_>>();
        let mut required_timeframes =
            BTreeSet::from([configuration.market.signal_timeframe.clone()]);
        configured_condition_timeframes(&configuration.entry, &mut required_timeframes);
        if let Some(regime) = &configuration.regime {
            configured_condition_timeframes(regime, &mut required_timeframes);
        }
        for timeframe in required_timeframes {
            let aliases = symbols_by_timeframe.entry(timeframe).or_default();
            for (canonical, configured) in &configured_symbols {
                aliases
                    .entry(canonical.clone())
                    .or_default()
                    .insert(configured.clone());
            }
        }
    }
    let mut market_data = strategy::CandidateMarketData::default();
    let mut source_series_by_timeframe = BTreeMap::new();
    for (timeframe, symbol_aliases) in symbols_by_timeframe {
        if symbol_aliases.is_empty() {
            continue;
        }
        let symbols = symbol_aliases.keys().cloned().collect::<Vec<_>>();
        let series = match crate::service_rpc::configured_candidate_candle_series(
            &symbols,
            &timeframe,
            1_000,
            evaluation_time_ms,
        )
        .await
        {
            Ok(series) => series,
            Err(error) => {
                crate::service_log!(
                    "WARN",
                    "Configured candidate candle fetch failed timeframe={} symbols={} cause={}",
                    timeframe,
                    symbols.join(","),
                    error
                        .chain()
                        .take(6)
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(": ")
                );
                continue;
            }
        };
        let mut configured_series = Vec::new();
        for item in &series {
            let Some(aliases) = symbol_aliases.get(&item.symbol) else {
                crate::service_log!(
                    "WARN",
                    "Configured candidate candle response skipped timeframe={} symbol={} reason=unexpected_symbol",
                    timeframe,
                    item.symbol
                );
                continue;
            };
            for alias in aliases {
                market_data.insert(alias.clone(), item.timeframe.clone(), item.candles.clone());
                let mut aliased_item = item.clone();
                aliased_item.symbol.clone_from(alias);
                configured_series.push(aliased_item);
            }
        }
        source_series_by_timeframe.insert(timeframe.clone(), configured_series);
    }

    let (
        gate_snapshot,
        previous_observations,
        previous_execution_evaluations,
        portfolio_revision_id,
    ) = {
        let settings = state.settings.lock().await;
        let gates = candidates
            .iter()
            .map(|(identity, configuration)| {
                let frozen_selected = configuration.source != strategy::CandidateSource::QeprFrozen
                    || (frozen_qepr_candidate_is_registered(&settings, identity)
                        && qepr_identity_enabled_in_active_portfolio(&settings, identity));
                (
                    candidate_configuration_registry_key(identity),
                    frozen_selected && candidate_paper_parity_gate_enabled(&settings, identity),
                )
            })
            .collect::<BTreeMap<_, _>>();
        (
            gates,
            settings.configured_candidate_observations.clone(),
            settings.configured_candidate_execution_evaluations.clone(),
            settings
                .active_portfolio_revision
                .as_ref()
                .map(|revision| revision.revision_id.clone())
                .unwrap_or_default(),
        )
    };
    let mut observations = Vec::new();
    let mut execution_evaluations = Vec::new();
    let mut signals = Vec::new();
    for (identity, configuration) in candidates {
        let Some(series) = source_series_by_timeframe.get(&configuration.market.signal_timeframe)
        else {
            crate::service_log!(
                "WARN",
                "Configured candidate evaluation skipped candidate={} version={} timeframe={} reason=source_series_missing",
                identity.candidate_id,
                identity.configuration_version,
                configuration.market.signal_timeframe
            );
            continue;
        };
        let gate_enabled = gate_snapshot
            .get(&candidate_configuration_registry_key(&identity))
            .copied()
            .unwrap_or(false);
        for symbol in &configuration.market.symbols {
            let Some(source_series) = series.iter().find(|item| &item.symbol == symbol) else {
                crate::service_log!(
                    "WARN",
                    "Configured candidate evaluation skipped candidate={} version={} timeframe={} symbol={} reason=symbol_series_missing",
                    identity.candidate_id,
                    identity.configuration_version,
                    configuration.market.signal_timeframe,
                    symbol
                );
                continue;
            };
            let (Some(latest_candle), Some(latest_record_id)) = (
                source_series.candles.last(),
                source_series.source_record_ids.last(),
            ) else {
                crate::service_log!(
                    "WARN",
                    "Configured candidate evaluation skipped candidate={} version={} timeframe={} symbol={} reason=empty_candle_series",
                    identity.candidate_id,
                    identity.configuration_version,
                    configuration.market.signal_timeframe,
                    symbol
                );
                continue;
            };
            let source_identity = format!("{}:{latest_record_id}", source_series.source_epoch);
            let execution_key = configured_candidate_execution_evaluation_key(
                &identity,
                symbol,
                &configuration.market.signal_timeframe,
                &portfolio_revision_id,
                &source_identity,
            );
            if gate_snapshot
                .get(&candidate_configuration_registry_key(&identity))
                .copied()
                .unwrap_or(false)
                && previous_execution_evaluations
                    .get(&execution_key)
                    .is_some_and(|previous| {
                        previous.candidate_configuration_identity == identity
                            && previous.portfolio_revision_id == portfolio_revision_id
                            && previous.source_candle_identity == source_identity
                    })
            {
                continue;
            }
            let evaluation = match strategy::evaluate_candidate_entry(
                &configuration,
                symbol,
                &market_data,
                evaluation_time_ms,
            ) {
                Ok(evaluation) => evaluation,
                Err(error) => {
                    crate::service_log!(
                        "WARN",
                        "Configured candidate evaluation unavailable candidate={} version={} timeframe={} symbol={} cause={}",
                        identity.candidate_id,
                        identity.configuration_version,
                        configuration.market.signal_timeframe,
                        symbol,
                        format!("{error:?}")
                    );
                    continue;
                }
            };
            let references_causally_aligned =
                configuration
                    .market
                    .reference_markets
                    .iter()
                    .all(|reference_symbol| {
                        series
                            .iter()
                            .find(|item| &item.symbol == reference_symbol)
                            .and_then(|item| item.candles.last())
                            .is_some_and(|reference_candle| {
                                reference_candle.close_time_ms == evaluation.signal_close_time_ms
                                    && reference_candle.close_time_ms <= evaluation_time_ms
                            })
                    });
            if !references_causally_aligned {
                crate::service_log!(
                    "WARN",
                    "Configured candidate evaluation skipped candidate={} version={} timeframe={} symbol={} reason=reference_candle_not_causally_aligned",
                    identity.candidate_id,
                    identity.configuration_version,
                    configuration.market.signal_timeframe,
                    symbol
                );
                continue;
            }
            let observation_key = configured_candidate_observation_key(
                &identity,
                symbol,
                &configuration.market.signal_timeframe,
            );
            let previous = previous_observations.get(&observation_key);
            if previous.is_some_and(|previous| {
                previous.signal_close_time_ms > evaluation.signal_close_time_ms
            }) {
                continue;
            }
            // Observation persistence is deduplicated by source candle and
            // gate state, but the same completed candle may first be seen
            // before its next-open execution boundary. Do not let that
            // read-only observation consume the later executable signal;
            // AutoTrader's canonical opportunity/reservation identity remains
            // the idempotency boundary for actual order admission.
            let observation_already_recorded = previous.is_some_and(|previous| {
                previous.source_candle_identity == source_identity
                    && previous.paper_parity_gate_enabled == gate_enabled
            });
            let observation = ConfiguredCandidateObservation {
                candidate_configuration_identity: identity.clone(),
                symbol: symbol.clone(),
                timeframe: configuration.market.signal_timeframe.clone(),
                evaluated_at_ms: evaluation.evaluated_at_ms,
                signal_close_time_ms: evaluation.signal_close_time_ms,
                entry_conditions_met: evaluation.entry_conditions_met,
                regime_conditions_met: evaluation.regime_conditions_met,
                eligible: evaluation.eligible,
                paper_parity_gate_enabled: gate_enabled,
                source_candle_identity: source_identity.clone(),
            };
            if latest_candle.close_time_ms != evaluation.signal_close_time_ms {
                crate::service_log!(
                    "WARN",
                    "Configured candidate evaluation skipped candidate={} version={} timeframe={} symbol={} reason=latest_candle_not_evaluated evaluated_close_ms={} latest_close_ms={}",
                    identity.candidate_id,
                    identity.configuration_version,
                    configuration.market.signal_timeframe,
                    symbol,
                    evaluation.signal_close_time_ms,
                    latest_candle.close_time_ms
                );
                continue;
            }
            if !observation_already_recorded {
                observations.push((observation_key, observation));
            }
            let executable_signal = if gate_enabled {
                match configured_candidate_entry_signal(
                    &evaluation,
                    &source_identity,
                    &portfolio_revision_id,
                    gate_enabled,
                )
                {
                    Ok(signal) => signal,
                    Err(error) => {
                        crate::service_log!(
                            "WARN",
                            "Configured candidate executable signal rejected candidate={} timeframe={} symbol={} reason={}",
                            identity.candidate_id,
                            configuration.market.signal_timeframe,
                            symbol,
                            error
                        );
                        None
                    }
                }
            } else {
                None
            };
            if gate_enabled {
                execution_evaluations.push((
                    execution_key,
                    ConfiguredCandidateExecutionEvaluation {
                        candidate_configuration_identity: identity.clone(),
                        portfolio_revision_id: portfolio_revision_id.clone(),
                        symbol: symbol.clone(),
                        timeframe: configuration.market.signal_timeframe.clone(),
                        evaluated_at_ms: evaluation.evaluated_at_ms,
                        signal_close_time_ms: evaluation.signal_close_time_ms,
                        entry_conditions_met: evaluation.entry_conditions_met,
                        regime_conditions_met: evaluation.regime_conditions_met,
                        eligible: evaluation.eligible,
                        eligible_signal_emitted: executable_signal.is_some(),
                        predicate_evidence: serde_json::to_value(&evaluation.predicate_evidence)
                            .unwrap_or(serde_json::Value::Null),
                        source_candle_identity: source_identity,
                    },
                ));
            }
            if let Some(signal) = executable_signal {
                signals.push(signal);
            }
        }
    }
    if observations.is_empty() && execution_evaluations.is_empty() {
        return signals;
    }
    let mut settings = state.settings.lock().await;
    let mut changed = false;
    for (key, observation) in observations {
        let still_loaded = resolve_loaded_candidate_configuration(
            &settings,
            &observation.candidate_configuration_identity,
        )
        .is_some();
        if !still_loaded {
            continue;
        }
        if settings
            .configured_candidate_observations
            .get(&key)
            .is_some_and(|previous| {
                (previous.source_candle_identity == observation.source_candle_identity
                    && previous.paper_parity_gate_enabled == observation.paper_parity_gate_enabled)
                    || previous.signal_close_time_ms > observation.signal_close_time_ms
            })
        {
            continue;
        }
        settings
            .configured_candidate_observations
            .insert(key, observation);
        changed = true;
    }
    for (key, evaluation) in execution_evaluations {
        let still_loaded = resolve_loaded_candidate_configuration(
            &settings,
            &evaluation.candidate_configuration_identity,
        )
        .is_some();
        if !still_loaded {
            continue;
        }
        if settings
            .configured_candidate_execution_evaluations
            .get(&key)
            .is_some_and(|previous| {
                previous.candidate_configuration_identity
                    == evaluation.candidate_configuration_identity
                    && previous.portfolio_revision_id == evaluation.portfolio_revision_id
                    && previous.source_candle_identity == evaluation.source_candle_identity
            })
        {
            continue;
        }
        settings
            .configured_candidate_execution_evaluations
            .insert(key, evaluation);
        changed = true;
    }
    if changed {
        while settings.configured_candidate_observations.len()
            > MAX_CONFIGURED_CANDIDATE_OBSERVATIONS
        {
            let Some(oldest_key) = settings
                .configured_candidate_observations
                .iter()
                .min_by_key(|(_, observation)| observation.evaluated_at_ms)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            settings
                .configured_candidate_observations
                .remove(&oldest_key);
        }
        while settings.configured_candidate_execution_evaluations.len()
            > MAX_CONFIGURED_CANDIDATE_OBSERVATIONS
        {
            let Some(oldest_key) = settings
                .configured_candidate_execution_evaluations
                .iter()
                .min_by_key(|(_, evaluation)| evaluation.evaluated_at_ms)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            settings
                .configured_candidate_execution_evaluations
                .remove(&oldest_key);
        }
        if request_settings_persist(state).is_ok() {
            drop(settings);
            if let Err(error) = persist_settings_snapshot_durable(state).await {
                crate::service_log!(
                    "ERROR",
                    "Failed to persist configured candidate observations: {error:?}"
                );
            }
        }
    }
    signals
}

fn candidate_diagnostic_coverage(observed: usize, retained: usize) -> CandidateDiagnosticCoverage {
    let truncated = observed > retained;
    CandidateDiagnosticCoverage {
        state: if truncated {
            CandidateDiagnosticCoverageState::Bounded
        } else {
            CandidateDiagnosticCoverageState::Complete
        },
        retained,
        observed: Some(observed),
        truncated,
    }
}

fn strategy_entry_rejection_reason(
    signal: &Signal,
    strategy: Strategy,
    parameters: &BTreeMap<String, f64>,
) -> String {
    if strategy.is_live_insight() {
        let input = StrategySignal::entry(signal, parameters);
        if let Some(reason) = strategy.entry_rejection_reason(&input) {
            return reason;
        }
        return "Live strategy entry conditions were not met; the evaluator supplied no detail"
            .to_owned();
    }
    let Some(details) = signal.strategy_decision.as_ref() else {
        return format!(
            "{} rejected {}: no strategy rule metrics were attached to the signal",
            strategy.as_str(),
            signal.symbol
        );
    };
    if !signal.strategy_candidate {
        return format!(
            "{} rejected {}: the signal was not marked as a strategy candidate",
            strategy.as_str(),
            signal.symbol
        );
    }
    let btc_gate_failed = details
        .get("btc_gate_passed")
        .and_then(serde_json::Value::as_bool)
        == Some(false)
        || matches!(
            (
                details.get("btc_close").and_then(serde_json::Value::as_f64),
                details.get("btc_sma").and_then(serde_json::Value::as_f64),
            ),
            (Some(close), Some(sma)) if close.is_finite() && sma.is_finite() && close <= sma
        );
    if details
        .get("btc_gate_required")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
        && btc_gate_failed
    {
        let window = details
            .get("btc_window_days")
            .and_then(serde_json::Value::as_u64)
            .map(|days| format!("SMA{days}"))
            .unwrap_or_else(|| "trend average".to_owned());
        return match (
            details.get("btc_close").and_then(serde_json::Value::as_f64),
            details.get("btc_sma").and_then(serde_json::Value::as_f64),
        ) {
            (Some(close), Some(sma)) => {
                format!("BTC trend gate not passed: close {close:.2} vs {window} {sma:.2}")
            }
            _ => format!("BTC trend gate not passed ({window})"),
        };
    }
    if details
        .get("primary_passed")
        .and_then(serde_json::Value::as_bool)
        == Some(false)
    {
        let rule = details
            .get("primary_rule")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("primary strategy rule");
        let unit = details
            .get("primary_metric_unit")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let observed = details
            .get("primary_metric_value")
            .and_then(serde_json::Value::as_f64)
            .map(|value| format!("{value:.2} {unit}"))
            .unwrap_or_else(|| "unavailable".to_owned());
        let threshold = details
            .get("primary_level")
            .and_then(serde_json::Value::as_f64)
            .map(|value| format!("{value:.2} {unit}"))
            .unwrap_or_else(|| "unavailable".to_owned());
        return format!("{rule} not met: observed {observed}, threshold {threshold}");
    }
    if details
        .get("secondary_passed")
        .and_then(serde_json::Value::as_bool)
        == Some(false)
    {
        let rule = details
            .get("secondary_rule")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("secondary strategy rule");
        let distance = details
            .get("secondary_distance_percent")
            .and_then(serde_json::Value::as_f64)
            .map(|value| format!(" (distance {value:.2}%)"))
            .unwrap_or_default();
        return format!("{rule} not met{distance}");
    }
    if matches!(
        strategy,
        Strategy::Donchian10Btc200
            | Strategy::Donchian20Btc200
            | Strategy::Donchian20Btc200Hold3
            | Strategy::Donchian20Sma200
            | Strategy::Donchian55Btc200
    ) {
        if let (Some(close), Some(level)) = (
            details
                .get("observed_close")
                .and_then(serde_json::Value::as_f64),
            details
                .get("primary_level")
                .and_then(serde_json::Value::as_f64),
        ) {
            if close.is_finite() && close > 0.0 && level.is_finite() && level > 0.0 {
                let distance_percent = (close / level - 1.0) * 100.0;
                let allowed_distance_percent = parameters
                    .get("breakout_entry_distance_percent")
                    .copied()
                    .unwrap_or_default();
                if distance_percent < -allowed_distance_percent {
                    return format!(
                        "{} Donchian breakout entry rule not met: close {close:.2} is {distance_percent:.2}% from breakout level {level:.2}; allowed distance is {allowed_distance_percent:.2}%",
                        strategy.as_str()
                    );
                }
            }
        }
    }
    if let Some(reason) =
        strategy.entry_rejection_reason(&StrategySignal::entry(signal, parameters))
    {
        return reason;
    }
    format!(
        "{} rejected {}: its entry conditions were not met",
        strategy.as_str(),
        signal.symbol
    )
}

fn update_latest_strategy_blocker(
    state: &AutoTraderState,
    strategy: &str,
    timestamp_ms: u64,
    blocker: Option<StrategyBlocker>,
) {
    let mut blockers = state
        .latest_strategy_blockers
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if blockers
        .get(strategy)
        .is_some_and(|existing| existing.timestamp_ms > timestamp_ms)
    {
        return;
    }
    if let Some(blocker) = blocker {
        blockers.insert(strategy.to_owned(), blocker);
    } else {
        blockers.remove(strategy);
    }
}

fn candidate_selection_blocker_reason(
    signal: &Signal,
    dashboard: &Dashboard,
    learning_thresholds: &BTreeMap<String, strategy::ContextThresholds>,
    risk_appetite: f64,
    now: u64,
    fallback_reason: &str,
) -> String {
    if candidate_configuration_identity_for_signal(signal).is_err() {
        return "Candidate configuration identity is invalid".to_owned();
    }
    if !signal_is_fresh(signal, now) {
        return "Signal is stale".to_owned();
    }
    if !matches!(signal.direction.as_str(), "bullish" | "bearish") {
        return format!("Signal direction is {}", signal.direction);
    }
    if !passes_pullback_confirmation(signal) {
        return "Awaiting 10s pullback confirmation".to_owned();
    }
    let audit = candidate_entry_audit_value(
        signal,
        dashboard,
        learning_thresholds,
        risk_appetite,
        "rejected",
        now.saturating_mul(1_000),
    );
    let failures = audit
        .get("rejection_reasons")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .collect::<Vec<_>>();
    if failures.is_empty() {
        format!("Not selected this cycle: {fallback_reason}")
    } else {
        format!("Entry gates blocked this signal: {}", failures.join(", "))
    }
}

fn candidate_configuration_identity_for_signal(
    signal: &Signal,
) -> Result<Option<strategy::CandidateConfigurationIdentity>, ()> {
    let Some(value) = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("candidate_configuration_identity"))
    else {
        return Ok(None);
    };
    let identity: strategy::CandidateConfigurationIdentity =
        serde_json::from_value(value.clone()).map_err(|_| ())?;
    let valid_hash = identity
        .content_hash
        .strip_prefix("sha256:")
        .is_some_and(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        });
    if identity.candidate_id.trim().is_empty()
        || identity.candidate_id.len() > 128
        || identity.candidate_id.chars().any(char::is_control)
        || identity.configuration_version == 0
        || !valid_hash
    {
        return Err(());
    }
    Ok(Some(identity))
}

fn candidate_attributed_strategy_key(
    strategy_key: &str,
    identity: Option<&strategy::CandidateConfigurationIdentity>,
) -> String {
    let Some(identity) = identity else {
        return strategy_key.to_owned();
    };
    format!(
        "{strategy_key}::qepr:{}:v{}:{}",
        identity.candidate_id, identity.configuration_version, identity.content_hash
    )
}

fn configured_candidate_entry_signal(
    evaluation: &strategy::CandidateEntryEvaluation,
    source_candle_identity: &str,
    portfolio_revision_id: &str,
    paper_parity_gate_enabled: bool,
) -> Result<Option<Signal>, &'static str> {
    if evaluation.symbol.trim().is_empty()
        || evaluation.timeframe.trim().is_empty()
        || evaluation.signal_close_time_ms == 0
        || evaluation.signal_close_time_ms > evaluation.evaluated_at_ms
        || evaluation.identity.candidate_id.trim().is_empty()
        || evaluation.identity.configuration_version == 0
        || source_candle_identity.trim().is_empty()
        || source_candle_identity.len() > 512
        || source_candle_identity.chars().any(char::is_control)
        || portfolio_revision_id.trim().is_empty()
        || portfolio_revision_id.len() > 256
        || portfolio_revision_id.chars().any(char::is_control)
        || !paper_parity_gate_enabled
        || evaluation.eligible
            != (evaluation.entry_conditions_met && evaluation.regime_conditions_met)
    {
        return Err("invalid_configured_candidate_evaluation");
    }
    if !evaluation.eligible {
        return Ok(None);
    }
    let runtime_symbol = strategy::canonical_autotrader_symbol(&evaluation.symbol)
        .ok_or("configured_candidate_symbol_not_allowed")?;
    let direction = match evaluation.direction {
        strategy::TradeDirection::Long => "bullish",
        strategy::TradeDirection::Short => "bearish",
    };
    let signal = Signal {
        // Keep the frozen config symbol in the bound evidence below, but use
        // AutoTrader's canonical symbol for all execution-path allowlists and
        // portfolio/symbol exposure checks.
        symbol: runtime_symbol.to_owned(),
        direction: direction.to_owned(),
        strength: 1.0,
        timestamp: evaluation.signal_close_time_ms,
        stale: false,
        score: 1.0,
        strategy_candidate: true,
        strategy: Some("qepr_candidate".to_owned()),
        strategy_decision: Some(serde_json::json!({
            "candidate_configuration_identity": evaluation.identity,
            "configured_candidate_evaluation": {
                "timeframe": evaluation.timeframe,
                "configured_symbol": evaluation.symbol,
                "evaluated_at_ms": evaluation.evaluated_at_ms,
                "signal_close_time_ms": evaluation.signal_close_time_ms,
                "entry_conditions_met": evaluation.entry_conditions_met,
                "regime_conditions_met": evaluation.regime_conditions_met,
            },
            "qepr_strict_entry_evidence": {
                "schema_version": 1,
                "selection_mode": "strict_paper",
                "candidate_configuration_identity": evaluation.identity,
                "portfolio_revision_id": portfolio_revision_id,
                "source_candle_identity": source_candle_identity,
                "paper_parity_gate_enabled": paper_parity_gate_enabled,
                "completed_candle": true
            },
        })),
        ..Signal::default()
    };
    Ok(Some(signal))
}

fn record_cycle_candidate_blockers(
    state: &AutoTraderState,
    signals: &[Signal],
    active_live_strategies: &[Strategy],
    selected: Option<&Signal>,
    dashboard: &Dashboard,
    learning_thresholds: &BTreeMap<String, strategy::ContextThresholds>,
    risk_appetite: f64,
    now: u64,
    fallback_reason: &str,
) {
    let timestamp_ms = now.saturating_mul(1_000);
    let mut candidates_by_strategy = BTreeMap::<String, Vec<&Signal>>::new();
    for signal in signals {
        let Some(strategy) = signal.strategy.as_deref() else {
            continue;
        };
        candidates_by_strategy
            .entry(strategy.to_owned())
            .or_default()
            .push(signal);
    }
    for (strategy, candidates) in candidates_by_strategy {
        if selected
            .and_then(|signal| signal.strategy.as_deref())
            .is_some_and(|selected_strategy| selected_strategy == strategy)
        {
            update_latest_strategy_blocker(state, &strategy, timestamp_ms, None);
            continue;
        }
        let mut candidates = candidates;
        candidates.sort_by(|left, right| right.strength.total_cmp(&left.strength));
        candidates.dedup_by(|left, right| {
            left.symbol == right.symbol
                && left.direction == right.direction
                && left.strategy_decision == right.strategy_decision
        });
        let reasons = candidates
            .iter()
            .map(|candidate| {
                let detail = candidate_selection_blocker_reason(
                    candidate,
                    dashboard,
                    learning_thresholds,
                    risk_appetite,
                    now,
                    fallback_reason,
                );
                format!("{} {}: {}", candidate.symbol, candidate.direction, detail)
            })
            .collect::<Vec<_>>();
        let reason = format!(
            "{} candidate(s) evaluated: {}",
            reasons.len(),
            reasons.join("; ")
        );
        let symbol = if candidates.len() == 1 {
            candidates[0].symbol.clone()
        } else {
            "MULTIPLE".to_owned()
        };
        update_latest_strategy_blocker(
            state,
            &strategy,
            timestamp_ms,
            Some(StrategyBlocker {
                strategy: strategy.clone(),
                symbol,
                reason,
                timestamp_ms,
            }),
        );
    }
    for strategy in active_live_strategies {
        let strategy_name = strategy.as_str();
        if selected
            .and_then(|signal| signal.strategy.as_deref())
            .is_some_and(|selected_strategy| selected_strategy == strategy_name)
        {
            update_latest_strategy_blocker(state, strategy_name, timestamp_ms, None);
            continue;
        }
        let has_current_blocker = state
            .latest_strategy_blockers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(strategy_name)
            .is_some_and(|blocker| blocker.timestamp_ms >= timestamp_ms);
        if has_current_blocker {
            continue;
        }
        let reason = if selected.is_some() {
            "No candidate from this strategy reached selection; another strategy was selected"
                .to_owned()
        } else {
            format!("No candidate from this strategy reached selection: {fallback_reason}")
        };
        update_latest_strategy_blocker(
            state,
            strategy_name,
            timestamp_ms,
            Some(StrategyBlocker {
                strategy: strategy_name.to_owned(),
                symbol: "MARKET".to_owned(),
                reason,
                timestamp_ms,
            }),
        );
    }
}

async fn submit_cycle_signal(
    state: &AutoTraderState,
    dashboard: &Dashboard,
    signal: &Signal,
    exploratory: bool,
    counterfactual_stop_loss_percent: f64,
    counterfactual_take_profit_percent: f64,
    signal_selection_ms: f64,
    context_threshold_refresh_ms: f64,
    cycle_started_at: Instant,
    now: u64,
    now_ms: u64,
) -> Result<CycleResult, (StatusCode, String)> {
    let long_only_blocker = {
        let settings = state.settings.lock().await;
        portfolio_direction_blocker(signal, settings.active_portfolio_revision.as_ref())
    };
    if let Some(reason) = long_only_blocker {
        return Ok(skipped_for_signal(signal, reason));
    }
    let daily_rule_checks = daily_cold_start_exploration_checks(signal);
    let daily_strategy_classification = signal
        .strategy
        .as_deref()
        .and_then(Strategy::from_name)
        .is_some_and(|kind| !kind.is_live_insight() && !kind.is_dated_carry());
    // Daily candidates with an eligible strategy rule but no walk-forward
    // sample are the bounded paper cold-start path. Keep this contract explicit
    // at the execution handoff, even if the signal entered the cycle through a
    // different upstream selection path.
    let daily_cold_start = daily_strategy_classification
        && daily_rule_checks.0
        && daily_rule_checks.1
        && !daily_rule_checks.2
        || is_daily_cold_start_exploration_candidate(signal);
    let daily_cold_start = !exploratory && daily_cold_start;
    if signal
        .strategy
        .as_deref()
        .is_some_and(|strategy| strategy.contains("monthly"))
    {
        let (rule_evidence_available, rule_evidence_eligible, walk_forward_present) =
            daily_cold_start_exploration_checks(signal);
        let decision = signal.strategy_decision.as_ref();
        let walk_forward_samples = decision
            .and_then(|decision| decision.get("strategy_walk_forward"))
            .and_then(|evidence| evidence.get("sampleCount"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default();
        let required_samples = decision
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(|parameters| parameters.get("scout_minimum_walk_forward_samples"))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.0);
        crate::service_log!(
            "INFO",
            "Daily cold-start trace: strategy_candidate={} parameter_probe={} rule_evidence_available={} rule_evidence_eligible={} walk_forward_present={} walk_forward_samples={} required_samples={} exploratory_input={} cold_start={}",
            signal.strategy_candidate,
            is_daily_parameter_exploration_probe(signal),
            rule_evidence_available,
            rule_evidence_eligible,
            walk_forward_present,
            walk_forward_samples,
            required_samples,
            exploratory,
            daily_cold_start,
        );
    }
    let mut selected_signal = signal.clone();
    if daily_cold_start {
        let gate = selected_signal
            .entry_gate
            .get_or_insert_with(|| serde_json::json!({}));
        if let Some(gate) = gate.as_object_mut() {
            gate.insert(
                "selection_mode".into(),
                serde_json::json!("daily_strategy_cold_start_exploration"),
            );
            gate.insert("exploratory".into(), serde_json::json!(true));
            let checks = gate
                .entry("checks")
                .or_insert_with(|| serde_json::json!({}));
            if let Some(checks) = checks.as_object_mut() {
                checks.insert(
                    "cold_start_exploration_pass".into(),
                    serde_json::json!(true),
                );
            }
        }
    }
    if daily_strategy_classification {
        let (rule_evidence_available, rule_evidence_eligible, walk_forward_present) =
            daily_cold_start_exploration_checks(signal);
        let gate = selected_signal
            .entry_gate
            .get_or_insert_with(|| serde_json::json!({}));
        if let Some(gate) = gate.as_object_mut() {
            let checks = gate
                .entry("checks")
                .or_insert_with(|| serde_json::json!({}));
            if let Some(checks) = checks.as_object_mut() {
                checks.insert(
                    "daily_rule_evidence_available".into(),
                    serde_json::json!(rule_evidence_available),
                );
                checks.insert(
                    "daily_rule_evidence_eligible".into(),
                    serde_json::json!(rule_evidence_eligible),
                );
                checks.insert(
                    "strategy_walk_forward_evidence_present".into(),
                    serde_json::json!(walk_forward_present),
                );
                checks.insert(
                    "cold_start_exploration_pass".into(),
                    serde_json::json!(daily_cold_start),
                );
                checks.insert(
                    "daily_strategy_classification_pass".into(),
                    serde_json::json!(daily_strategy_classification),
                );
                checks.insert(
                    "strategy_candidate_flag".into(),
                    serde_json::json!(signal.strategy_candidate),
                );
                checks.insert(
                    "daily_parameter_probe".into(),
                    serde_json::json!(is_daily_parameter_exploration_probe(signal)),
                );
            }
        }
    }
    let signal = &selected_signal;
    let exploratory = exploratory || daily_cold_start;
    if state.audit_health.load(Ordering::Relaxed) != 3
        || state.audit_failure_latched.load(Ordering::Relaxed)
    {
        return Ok(skipped_for_signal(
            signal,
            "Audit persistence unavailable; new entries paused until AutoTrader restart",
        ));
    }
    let selected_payload = signal_audit_payload(
        signal,
        "decision",
        now_ms,
        "selected",
        Some(if exploratory {
            "exploratory candidate selected for a capped paper entry"
        } else {
            "strategy candidate selected"
        }),
        Some(exploratory),
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
    );
    queue_auto_trader_audit(state, selected_payload);
    if !signal
        .symbol
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Ok(skipped_for_signal(
            signal,
            "Selected insight has an invalid instrument symbol",
        ));
    }
    let SignalMarketSnapshot {
        market,
        bid,
        ask,
        mid,
        market_cache_lookup_ms,
        market_http_fetch_ms,
    } = match load_signal_market_snapshot(state, dashboard, now, signal, false).await {
        Ok(snapshot) => snapshot,
        Err(result) => return Ok(result),
    };
    // Market snapshot retrieval above is read-only and can be slow. The selected
    // order path locks through the in-memory reservation, then releases before HTTP.
    submit_selected_signal(SelectedSignalOrderRequest {
        state,
        dashboard,
        signal,
        exploratory,
        scout_assignment: None,
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
        signal_selection_ms,
        context_threshold_refresh_ms,
        cycle_started_at,
        now,
        now_ms,
        market,
        bid,
        ask,
        mid,
        market_cache_lookup_ms,
        market_http_fetch_ms,
    })
    .await
}

fn selected_signal_outcome_audit_payload(
    signal: &Signal,
    result: &CycleResult,
    exploratory: bool,
    timestamp_ms: u64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
) -> serde_json::Value {
    let reason = result
        .reason
        .as_deref()
        .unwrap_or("No order submitted; no reason was provided");
    let strategy = signal.strategy.as_deref().unwrap_or("generic_signal");
    let gate_id = final_entry_gate_id(reason);
    let mut payload = strategy_rejection_audit_payload(
        signal,
        strategy,
        reason,
        timestamp_ms,
        stop_loss_percent,
        take_profit_percent,
        "final_entry",
    );
    payload["exploratory"] = serde_json::json!(exploratory);
    payload["status"] = serde_json::json!(result.status);
    if let Some(selection_gate) = signal.entry_gate.clone() {
        payload["entry_gate"] = selection_gate.clone();
        payload["gate_path"] = serde_json::json!([
            {
                "stage": "candidate_selection",
                "status": "selected",
                "selection_mode": selection_gate.get("selection_mode"),
                "gate": selection_gate,
            },
            {
                "stage": "execution",
                "status": "blocked",
                "gate_id": gate_id,
                "reason": reason,
                "evaluated": true,
                "short_circuited": true,
                "subsequent_checks": "not_evaluated_after_block",
            }
        ]);
    }
    payload["execution_gate"] = serde_json::json!({
        "gate_id": gate_id,
        "stage": "post_selection_execution",
        "status": "blocked",
        "result_status": result.status,
        "reason": reason,
        "evaluated": true,
        "order_submitted": false,
        "short_circuited": true,
        "subsequent_checks": "not_evaluated_after_block",
    });
    payload
}

fn final_entry_gate_id(reason: &str) -> &'static str {
    let reason = reason.to_ascii_lowercase();
    if reason.contains("estimated spread, sweep, and fee cost") {
        "execution_cost_vs_edge"
    } else if reason.contains("walk_forward") {
        "walk_forward_evidence"
    } else if reason.contains("cannot estimate execution slippage") {
        "order_book_unavailable"
    } else if reason.contains("deep book") || reason.contains("deep-book") {
        "deep_book_liquidity"
    } else if reason.contains("strategy entry paused") {
        "learned_strategy_pause"
    } else if reason.contains("daily") || reason.contains("notional") || reason.contains("budget") {
        "notional_budget"
    } else if reason.contains("position") || reason.contains("open order") {
        "position_or_order_limit"
    } else if reason.contains("stop") || reason.contains("loss") {
        "protective_risk_limit"
    } else {
        "execution_or_risk_gate"
    }
}

async fn evaluate_daily_strategy_signals(
    signals: &[Signal],
    enabled_strategies: &[Strategy],
) -> Vec<Result<StrategyDecision, String>> {
    signals
        .iter()
        .map(|signal| {
            let strategy = signal.strategy.as_deref().and_then(Strategy::from_name);
            if !strategy.is_some_and(|strategy| enabled_strategies.contains(&strategy)) {
                return Err("Daily strategy is not enabled".to_owned());
            }
            if !live_worker_pre_evaluated(signal) {
                return Err("Daily strategy decision is missing its worker result".to_owned());
            }
            Ok(
                if signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("live_worker_decision"))
                    .and_then(serde_json::Value::as_str)
                    == Some("enter")
                {
                    StrategyDecision::Enter
                } else {
                    StrategyDecision::Reject
                },
            )
        })
        .collect()
}

fn record_daily_strategy_evaluation_gate(
    signal: &mut Signal,
    strategy: Strategy,
    decision: Result<StrategyDecision, &str>,
    timestamp_ms: u64,
) {
    use strategy::{GateEvaluationOutcome as Outcome, GateEvaluationRecord};
    let decision_id = signal_decision_id(signal);

    let (outcome, observed, reason_code, terminal) = match decision {
        Ok(StrategyDecision::Enter) => (Outcome::Passed, "enter", None, false),
        Ok(StrategyDecision::Reject) => {
            (Outcome::Failed, "reject", Some("strategy_rejected"), true)
        }
        Ok(StrategyDecision::Hold) => (Outcome::NotApplicable, "hold", None, false),
        Ok(StrategyDecision::Exit) => (Outcome::NotApplicable, "exit", None, false),
        Ok(StrategyDecision::Rebalance) => (Outcome::NotApplicable, "rebalance", None, false),
        Ok(StrategyDecision::Scout) => (Outcome::NotApplicable, "scout", None, false),
        Err(_) => (
            Outcome::Deferred,
            "evaluation_error",
            Some("strategy_evaluation_error"),
            true,
        ),
    };
    let opportunity_id = signal
        .strategy_decision
        .as_ref()
        .and_then(|metadata| {
            metadata
                .get("canonical_opportunity_id")
                .or_else(|| metadata.get("opportunity_id"))
        })
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 256)
        .map(str::to_owned);
    let metadata = signal
        .strategy_decision
        .get_or_insert_with(|| serde_json::json!({}));
    let Some(object) = metadata.as_object_mut() else {
        return;
    };
    let configuration_version = object
        .get("learning_profile_version")
        .and_then(serde_json::Value::as_u64);
    let configuration_hash = object
        .get("learning_profile_id")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let record = GateEvaluationRecord {
        schema_version: 1,
        opportunity_id,
        decision_id: decision_id.clone(),
        attempt_id: decision_id,
        strategy_id: strategy.as_str().to_owned(),
        configuration_version,
        configuration_hash,
        gate_id: format!("daily_worker_result:{}", strategy.as_str()),
        gate_label: format!("{} daily worker result", strategy.as_str()),
        parent_stage: "candidate_eligibility".to_owned(),
        sequence: 0,
        outcome,
        observed_value: Some(serde_json::Value::String(observed.to_owned())),
        threshold: None,
        reason_code: reason_code.map(str::to_owned),
        event_timestamp_ms: timestamp_ms,
        terminal,
    };
    object.insert(
        "canonical_gate_evaluations".to_owned(),
        serde_json::to_value([record]).unwrap_or_else(|_| serde_json::json!([])),
    );
}

async fn attach_strategy_walk_forward_evidence(
    state: &AutoTraderState,
    signals: &mut [Signal],
    now: u64,
) {
    let settings = state.settings.lock().await;
    let mut evidence_by_profile = settings.learned_walk_forward_evidence.clone();
    evidence_by_profile
        .retain(|_, evidence| authorize_synthetic_walk_forward_for_test(&settings, evidence));
    drop(settings);
    for signal in signals {
        if !signal_is_fresh(signal, now) || live_worker_pre_evaluated(signal) {
            continue;
        }
        let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
            continue;
        };
        let parameters = signal_strategy_parameters(signal);
        let profile_id = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("learning_profile_id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                strategy::profile_id(&signal.symbol, strategy.as_str(), &parameters)
            });
        let profile_symbol = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("learning_profile_symbol"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&signal.symbol);
        let regime = strategy::market_regime(signal).unwrap_or("mixed");
        let direction = match signal.direction.as_str() {
            "bullish" | "long" => "long",
            "bearish" | "short" => "short",
            _ => continue,
        };
        let exact_context_key = format!(
            "{profile_id}|regime:{regime}|direction:{direction}|horizon:strategy_exit_unconditioned"
        );
        let evidence = evidence_by_profile
            .get(&exact_context_key)
            .filter(|evidence| {
                evidence.validation_lineage.as_ref().is_some_and(|lineage| {
                    lineage.profile_id.as_deref() == Some(profile_id.as_str())
                        && lineage.profile_version
                            == signal
                                .strategy_decision
                                .as_ref()
                                .and_then(|decision| decision.get("learning_profile_version"))
                                .and_then(serde_json::Value::as_u64)
                        && lineage.market_regime.as_deref() == Some(regime)
                        && lineage.direction.as_deref() == Some(direction)
                        && lineage.horizon_scope.as_deref() == Some("strategy_exit_unconditioned")
                        && lineage.horizon_seconds.is_none()
                })
            })
            .or_else(|| {
                evidence_by_profile
                    .get(&format!("{profile_id}|regime:{}", regime))
                    .or_else(|| {
                        evidence_by_profile.get(&format!(
                            "{profile_symbol}|{}|regime:{}",
                            strategy.as_str(),
                            regime
                        ))
                    })
                    .or_else(|| evidence_by_profile.get(&profile_id))
                    .or_else(|| {
                        evidence_by_profile.get(&format!("{profile_symbol}|{}", strategy.as_str()))
                    })
            });
        let Some(evidence) = evidence else {
            continue;
        };
        let Some(decision) = signal
            .strategy_decision
            .as_mut()
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        decision.insert(
            "strategy_walk_forward".into(),
            serde_json::to_value(evidence).unwrap_or_default(),
        );
    }
}

fn daily_candidate_priority(settings: &Settings, signal: &Signal) -> (u8, f64, f64) {
    let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
        return (0, 0.0, 0.0);
    };
    let multiplier = settings
        .learned_strategy_size_multipliers
        .get(strategy.as_str())
        .copied()
        .unwrap_or(1.0);
    let is_probe = is_daily_parameter_exploration_probe(signal);
    let probe_value = signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("scout_parameter_value"))
        .and_then(serde_json::Value::as_f64)
        .unwrap_or_default();
    // Prefer a normal rule pass; when only probe candidates qualify, choose
    // the least permissive threshold that reaches this observation.
    (
        u8::from(is_probe),
        multiplier - 1.0,
        if is_probe { -probe_value } else { 0.0 },
    )
}

fn daily_strategy_candidates<'a>(signals: &[&'a Signal], settings: &Settings) -> Vec<&'a Signal> {
    let mut candidates = signals
        .iter()
        .copied()
        .filter(|signal| daily_signal_candidate(signal))
        .collect::<Vec<_>>();
    candidates.sort_by(|left, right| {
        let left_priority = daily_candidate_priority(settings, left);
        let right_priority = daily_candidate_priority(settings, right);
        left_priority
            .0
            .cmp(&right_priority.0)
            .then_with(|| right_priority.1.total_cmp(&left_priority.1))
            .then_with(|| right_priority.2.total_cmp(&left_priority.2))
            .then_with(|| left.strategy.cmp(&right.strategy))
    });
    let mut selected_symbols = BTreeSet::new();
    candidates.retain(|signal| selected_symbols.insert(signal.symbol.as_str()));
    candidates
}

async fn prefetch_daily_candidate_market_books(
    state: &AutoTraderState,
    dashboard: &Dashboard,
    candidates: &[&Signal],
    now: u64,
) -> Dashboard {
    let now_ms = now.saturating_mul(1_000);
    let stale_symbols = candidates
        .iter()
        .map(|signal| signal.symbol.as_str())
        .filter(|symbol| {
            !dashboard.markets.get(*symbol).is_some_and(|market| {
                let updated_at = market
                    .get("updated_at_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default();
                updated_at > 0 && now_ms.saturating_sub(updated_at) <= 5_000
            })
        })
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    if stale_symbols.is_empty() {
        return dashboard.clone();
    }

    // Daily strategy orders are still reserved and submitted in candidate
    // priority order below. Only the independent market-book waits are
    // parallelized so a slow symbol cannot add its polling timeout to every
    // candidate behind it.
    let mut tasks = JoinSet::new();
    for symbol in stale_symbols {
        let state = state.clone();
        tasks.spawn(async move {
            let market = fresh_subscribed_market_book(&state, &symbol).await;
            (symbol, market)
        });
    }
    let mut markets = (*dashboard.markets).clone();
    while let Some(result) = tasks.join_next().await {
        if let Ok((symbol, market)) = result {
            if let Some(market) = market {
                markets.insert(symbol, market);
            } else {
                // Record this cycle's failed fetch as fresh-but-empty, so the
                // ordered submission pass skips it instead of retrying the
                // same bounded polling loop serially for each strategy.
                markets.insert(symbol, serde_json::json!({"updated_at_ms": now_ms}));
            }
        }
    }
    let mut prefetched = dashboard.clone();
    prefetched.markets = Arc::new(markets);
    prefetched
}

fn daily_agreement_size_multiplier(signal: &Signal, candidates: &[&Signal]) -> f64 {
    let agreeing_strategies = candidates
        .iter()
        .filter(|candidate| {
            candidate.symbol == signal.symbol && candidate.direction == signal.direction
        })
        .filter_map(|candidate| candidate.strategy.as_deref())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    (1.0 + agreeing_strategies.saturating_sub(1).min(2) as f64 * 0.1).min(1.2)
}

fn rebalance_trend_portfolio_candidate(
    signal: &Signal,
    dashboard: &Dashboard,
    settings: &Settings,
) -> Option<Signal> {
    if signal.strategy.as_deref() != Some("risk-adjusted-trend-portfolio") {
        return Some(signal.clone());
    }
    let weight = signal
        .strategy_decision
        .as_ref()?
        .get("strategy_order_size_multiplier")?
        .as_f64()?;
    let position = settings
        .strategy_positions
        .get(&signal.symbol)
        .and_then(|lots| lots.get("risk-adjusted-trend-portfolio"))
        .or_else(|| {
            settings.positions.get(&signal.symbol).filter(|position| {
                settings.strategy_positions.is_empty()
                    && position.strategy.as_deref() == Some("risk-adjusted-trend-portfolio")
            })
        });
    let usd_rate = quote_usd_rate(settings, &signal.symbol);
    let current_value =
        if let Some(position) = position.filter(|position| position.quantity.abs() > 1e-12) {
            let book = dashboard.markets.get(&signal.symbol)?;
            let bid = book
                .get("bids")?
                .as_array()?
                .first()?
                .get("price")?
                .as_f64()?;
            let ask = book
                .get("asks")?
                .as_array()?
                .first()?
                .get("price")?
                .as_f64()?;
            let mid = (bid + ask) * 0.5;
            if !mid.is_finite() || mid <= 0.0 {
                return None;
            }
            position.quantity.abs() * mid * usd_rate
        } else {
            0.0
        };
    let target_value =
        daily_shared_pool_ceiling(settings, "risk-adjusted-trend-portfolio") * weight;
    let delta = target_value - current_value;
    let rebalance_band = (target_value * 0.05).max(MIN_DEEP_BOOK_ORDER_NOTIONAL * usd_rate);
    if !delta.is_finite() || delta.abs() < rebalance_band {
        return None;
    }
    let mut adjusted = signal.clone();
    adjusted.direction = if delta > 0.0 { "bullish" } else { "bearish" }.into();
    let decision = adjusted
        .strategy_decision
        .get_or_insert_with(|| serde_json::json!({}));
    if let Some(object) = decision.as_object_mut() {
        object.insert(
            "portfolio_rebalance_delta_usd".into(),
            serde_json::json!(delta.abs()),
        );
        object.insert(
            "portfolio_rebalance_target_usd".into(),
            serde_json::json!(target_value),
        );
        object.insert(
            "portfolio_rebalance_current_usd".into(),
            serde_json::json!(current_value),
        );
    }
    Some(adjusted)
}

fn daily_strategy_batch_result(
    last_order: Option<CycleResult>,
    evaluated: usize,
    submitted: usize,
    details: &[String],
) -> CycleResult {
    let summary = if details.is_empty() {
        format!(
            "Daily strategy batch: {submitted}/{evaluated} orders queued; shared limits respected"
        )
    } else {
        format!(
            "Daily strategy batch: {submitted}/{evaluated} orders queued; {}",
            details.join("; ")
        )
    };
    if let Some(mut result) = last_order {
        result.reason = Some(summary);
        return result;
    }
    CycleResult {
        status: "skipped",
        reason: Some(summary),
        symbol: None,
        side: None,
        quantity: None,
        order_type: None,
        order_response: None,
        filled_quantity: None,
        entry_diagnostic: None,
    }
}

async fn request_learning_context_thresholds(
    state: &AutoTraderState,
    signals: &[Signal],
) -> BTreeMap<String, strategy::ContextThresholds> {
    let contexts = signals.iter().map(market_context).collect::<BTreeSet<_>>();
    let settings = state.settings.lock().await;
    contexts
        .into_iter()
        .filter_map(|context| {
            settings
                .learned_context_thresholds
                .get(&context)
                .cloned()
                .map(|thresholds| (context, thresholds))
        })
        .collect()
}

fn candidate_cycle_blocker(
    raw_signal_count: usize,
    candidate_count: usize,
    fresh_candidate_count: usize,
    strategy_rejected_count: usize,
) -> (EntryCycleOutcome, &'static str) {
    if raw_signal_count == 0 {
        (EntryCycleOutcome::NoSignals, "signal_source")
    } else if strategy_rejected_count > 0 {
        (EntryCycleOutcome::CandidatesRejected, "strategy_entry_gate")
    } else if candidate_count == 0 {
        (EntryCycleOutcome::NoEligibleCandidates, "candidate_filter")
    } else if fresh_candidate_count == 0 {
        (
            EntryCycleOutcome::NoFreshCandidates,
            "signal_freshness_or_direction",
        )
    } else {
        (
            EntryCycleOutcome::CandidatesRejected,
            "candidate_selection_gates",
        )
    }
}

/// A live strategy rejection is a completed entry evaluation, even though it
/// does not enter `run_cycle_inner`. Preserve the worker's actual event and
/// signal evidence so the operator funnel does not silently omit it.
fn strategy_rejection_entry_diagnostic(
    report: &strategy::LiveStrategyDecisionReport,
    reason: &str,
) -> LatestEntryDiagnostic {
    let signal = &report.signal;
    let decision_id = format!(
        "{}|{}|{}|{}",
        report.event_id,
        report.symbol,
        report.strategy.as_str(),
        report.profile_id
    );
    let directional = matches!(signal.direction.as_str(), "bullish" | "bearish");
    let strategy_candidate = signal.strategy_candidate || signal.strategy.is_some();
    let details = signal.strategy_decision.as_ref();
    let is_btc_trend_gate = reason.contains("BTC trend gate not passed");
    let gate_id = if is_btc_trend_gate {
        "btc_trend_gate"
    } else {
        "strategy_entry_gate"
    };
    let btc_close = details
        .and_then(|decision| decision.get("btc_close"))
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite());
    let btc_sma = details
        .and_then(|decision| decision.get("btc_sma"))
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite());
    let btc_window = details
        .and_then(|decision| decision.get("btc_window_days"))
        .and_then(serde_json::Value::as_u64);
    let measurements = if is_btc_trend_gate {
        match (btc_close, btc_sma) {
            (Some(observed), Some(required)) => vec![EntryGateMeasurement {
                gate_id: gate_id.to_owned(),
                observed: Some(observed),
                operator: Some(">".to_owned()),
                required: Some(required),
                unit: Some("USD".to_owned()),
                status: "failed".to_owned(),
                detail: format!(
                    "BTC close {observed:.2} did not exceed SMA{} {required:.2}",
                    btc_window.map_or_else(|| "trend".to_owned(), |days| days.to_string())
                ),
            }],
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let mut observed = serde_json::json!({
        "score": signal.score,
        "strength": signal.strength,
        "direction": signal.direction,
    });
    let mut required = serde_json::json!({});
    let mut checks = serde_json::json!({
        "strategy_decision": "reject",
        "directional": directional,
    });
    if let Some(details) = details {
        for key in ["btc_close", "primary_metric_value"] {
            if let Some(value) = details.get(key) {
                observed[key] = value.clone();
            }
        }
        for key in [
            "btc_sma",
            "btc_window_days",
            "primary_rule",
            "primary_level",
        ] {
            if let Some(value) = details.get(key) {
                required[key] = value.clone();
            }
        }
        for key in ["btc_gate_required", "btc_gate_passed", "primary_passed"] {
            if let Some(value) = details.get(key) {
                checks[key] = value.clone();
            }
        }
    }
    LatestEntryDiagnostic {
        cycle_id: format!("strategy-worker-{}", report.event_id),
        timestamp_ms: report.event_time_ms,
        timestamp_basis: EntryDiagnosticTimestampBasis::WorkerEventTime,
        worker_event_ids: vec![report.event_id.clone()],
        candidate_decision_ids: vec![decision_id.clone()],
        gate_counts: vec![GateHit {
            gate: gate_id.to_owned(),
            count: 1,
        }],
        candidate_gate_counts: vec![EntryGateCandidateCount {
            gate_id: gate_id.to_owned(),
            symbol: signal.symbol.clone(),
            strategy: Some(report.strategy.as_str().to_owned()),
            count: 1,
        }],
        candidate_coverage: CandidateDiagnosticCoverage {
            // This is one actual worker report, not an AutoTrader-prepared
            // candidate population. Do not present it as complete cycle
            // coverage or derive eligibility denominators from it.
            state: CandidateDiagnosticCoverageState::Unavailable,
            retained: 1,
            observed: None,
            truncated: false,
        },
        candidate_details: vec![EntryCandidateDiagnostic {
            decision_id,
            worker_event_id: Some(report.event_id.clone()),
            worker_event_timestamp_ms: Some(report.event_time_ms),
            profile_id: Some(report.profile_id.clone()),
            symbol: report.symbol.clone(),
            strategy: Some(report.strategy.as_str().to_owned()),
            stage: "strategy_rejected".to_owned(),
            selection_mode: None,
            strict_eligibility: None,
            exploratory_eligibility: None,
            observed,
            required,
            checks,
            evidence_contract: report
                .walk_forward_evidence
                .as_ref()
                .map(|evidence| serde_json::to_value(evidence).unwrap_or(serde_json::Value::Null))
                .unwrap_or(serde_json::Value::Null),
            measurements,
            reasons: vec![reason.to_owned()],
        }],
        outcome: EntryCycleOutcome::CandidatesRejected,
        raw_signal_count: 1,
        allowed_signal_count: 1,
        strategy_candidate_count: usize::from(strategy_candidate),
        fresh_directional_candidate_count: usize::from(directional),
        stale_candidate_count: 0,
        non_directional_candidate_count: usize::from(!directional),
        position_blocked_candidate_count: 0,
        strategy_rejected_candidate_count: 1,
        evidence_present_candidate_count: usize::from(
            details.is_some_and(|decision| decision.get("strategy_walk_forward").is_some()),
        ),
        eligible_candidate_count: Some(0),
        rejected_candidate_count: 1,
        selected_candidate_count: 0,
        order_attempt_count: 0,
        submitted_order_count: 0,
        fill_confirmed: false,
        primary_gate_id: Some(gate_id.to_owned()),
        primary_blocker: Some(reason.to_owned()),
        detail: format!(
            "Single live-strategy worker rejection; AutoTrader candidate selection did not run. {reason}"
        ),
    }
}

fn update_entry_candidate_diagnostic(
    diagnostic: &mut LatestEntryDiagnostic,
    signal: &Signal,
    stage: &str,
    reason: Option<&str>,
) {
    let decision_id = signal_decision_id(signal);
    let candidate_index = diagnostic
        .candidate_details
        .iter()
        .position(|candidate| candidate.decision_id == decision_id)
        .unwrap_or_else(|| {
            if diagnostic.candidate_details.len() >= MAX_CANDIDATE_DETAILS_PER_CYCLE {
                diagnostic.candidate_coverage.truncated = true;
                diagnostic.candidate_coverage.state = CandidateDiagnosticCoverageState::Bounded;
                if diagnostic
                    .candidate_coverage
                    .observed
                    .is_none_or(|observed| observed <= diagnostic.candidate_details.len())
                {
                    diagnostic.candidate_coverage.observed = None;
                }
                return usize::MAX;
            }
            diagnostic.candidate_details.push(EntryCandidateDiagnostic {
                decision_id: decision_id.clone(),
                worker_event_id: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("live_worker_event_id"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                worker_event_timestamp_ms: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("live_worker_event_id"))
                    .and_then(serde_json::Value::as_str)
                    .map(|_| signal.timestamp),
                profile_id: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| {
                        decision
                            .get("learning_profile_id")
                            .or_else(|| decision.get("scout_parameter_profile_id"))
                    })
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                symbol: signal.symbol.clone(),
                strategy: signal.strategy.clone(),
                stage: stage.to_owned(),
                selection_mode: None,
                strict_eligibility: None,
                exploratory_eligibility: None,
                observed: serde_json::json!({
                    "score": signal.score,
                    "strength": signal.strength,
                    "direction": signal.direction,
                }),
                required: serde_json::json!({}),
                checks: serde_json::json!({}),
                evidence_contract: serde_json::Value::Null,
                measurements: Vec::new(),
                reasons: Vec::new(),
            });
            diagnostic.candidate_coverage.retained = diagnostic.candidate_details.len();
            diagnostic.candidate_details.len() - 1
        });
    if candidate_index == usize::MAX {
        return;
    }
    let candidate = &mut diagnostic.candidate_details[candidate_index];
    candidate.stage = stage.to_owned();
    if let Some(reason) = reason.filter(|reason| !reason.trim().is_empty()) {
        if !candidate.reasons.iter().any(|existing| existing == reason) {
            candidate.reasons.push(reason.to_owned());
        }
        candidate
            .measurements
            .extend(parse_reported_gate_measurements(stage, reason));
    }
    recompute_entry_candidate_gate_counts(diagnostic);
}

fn set_candidate_selection_classification(
    diagnostic: &mut LatestEntryDiagnostic,
    signal: &Signal,
    selection_mode: &str,
    strict_eligibility: bool,
    exploratory_eligibility: bool,
) {
    if let Some(candidate) = diagnostic
        .candidate_details
        .iter_mut()
        .find(|candidate| candidate.decision_id == signal_decision_id(signal))
    {
        candidate.selection_mode = Some(selection_mode.to_owned());
        candidate.strict_eligibility = Some(strict_eligibility);
        candidate.exploratory_eligibility = Some(exploratory_eligibility);
    }
}

fn parse_reported_gate_measurements(gate_id: &str, detail: &str) -> Vec<EntryGateMeasurement> {
    fn parse_number(token: &str) -> Option<f64> {
        let numeric = token.trim_matches(|character: char| {
            !character.is_ascii_digit() && character != '.' && character != '-'
        });
        let value = numeric.parse::<f64>().ok()?;
        value.is_finite().then_some(value)
    }

    let normalized = detail.replace(" and ", ";");
    normalized
        .split([';', '|', '·', ',', '/'])
        .filter_map(|segment| {
            [">=", "<=", ">", "<"].into_iter().find_map(|operator| {
                let (left, right) = segment.split_once(operator)?;
                let observed = left.split_whitespace().rev().find_map(parse_number)?;
                let required_token = right
                    .split_whitespace()
                    .find(|token| token.chars().any(|character| character.is_ascii_digit()))?;
                let required = parse_number(required_token)?;
                let numeric_end = required_token
                    .find(|character: char| {
                        !character.is_ascii_digit() && character != '.' && character != '-'
                    })
                    .unwrap_or(required_token.len());
                let unit = if numeric_end < required_token.len() {
                    Some(required_token[numeric_end..].to_owned())
                } else {
                    right
                        .split_whitespace()
                        .skip_while(|token| *token != required_token)
                        .nth(1)
                        .filter(|unit| {
                            unit.chars().any(|character| {
                                character.is_ascii_alphabetic() || character == '%'
                            })
                        })
                        .map(|unit| {
                            unit.trim_matches(|character: char| {
                                !character.is_ascii_alphabetic() && character != '%'
                            })
                            .to_owned()
                        })
                };
                Some(EntryGateMeasurement {
                    gate_id: gate_id.to_owned(),
                    observed: Some(observed),
                    operator: Some(operator.to_owned()),
                    required: Some(required),
                    unit,
                    status: "reported_comparison".into(),
                    detail: segment.trim().to_owned(),
                })
            })
        })
        .collect()
}

fn candidate_threshold_measurements(audit: &serde_json::Value) -> Vec<EntryGateMeasurement> {
    [
        (
            "strength_floor",
            "strength",
            "strength_floor",
            "strength_pass",
        ),
        (
            "raw_score_floor",
            "absolute_score",
            "exploration_score_absolute_floor",
            "exploration_score_pass",
        ),
    ]
    .into_iter()
    .filter_map(|(gate_id, observed_key, required_key, check_key)| {
        let observed = audit["observed"][observed_key].as_f64()?;
        let required = audit["thresholds"][required_key].as_f64()?;
        let passed = audit["checks"][check_key].as_bool()?;
        Some(EntryGateMeasurement {
            gate_id: gate_id.into(),
            observed: Some(observed),
            operator: Some(">=".into()),
            required: Some(required),
            unit: None,
            status: if passed { "passed" } else { "failed" }.into(),
            detail: format!("observed {observed:.6}; required at least {required:.6}"),
        })
    })
    .collect()
}

fn recompute_entry_candidate_gate_counts(diagnostic: &mut LatestEntryDiagnostic) {
    let mut counts = BTreeMap::<(String, String, Option<String>), u64>::new();
    for candidate in &diagnostic.candidate_details {
        let mut gates = BTreeSet::new();
        if candidate.checks["strength_pass"] == false {
            gates.insert("strength_floor");
        }
        if candidate.checks["exploration_score_pass"] == false {
            gates.insert("raw_score_floor");
        }
        if candidate.checks["exploration_context_pass"] == false {
            gates.insert("exploration_context");
        }
        match candidate.stage.as_str() {
            "selection_rejected" => {
                gates.insert("candidate_selection_gates");
            }
            "execution_failed" | "execution_blocked" => {
                gates.insert("execution_or_risk_gate");
            }
            _ => {}
        }
        for gate_id in gates {
            *counts
                .entry((
                    gate_id.to_owned(),
                    candidate.symbol.clone(),
                    candidate.strategy.clone(),
                ))
                .or_default() += 1;
        }
    }
    diagnostic.candidate_gate_counts = counts
        .into_iter()
        .map(
            |((gate_id, symbol, strategy), count)| EntryGateCandidateCount {
                gate_id,
                symbol,
                strategy,
                count,
            },
        )
        .collect();
}

async fn run_cycle_inner(
    state: &AutoTraderState,
    mut dashboard: Dashboard,
) -> Result<CycleResult, (StatusCode, String)> {
    let configured_candidate_signals =
        evaluate_loaded_configured_candidates(state, state.now_ms()).await;
    dashboard.best.extend(configured_candidate_signals);
    let raw_signal_count = dashboard.best.len();
    dashboard
        .best
        .retain(|signal| strategy::is_autotrader_symbol_allowed(&signal.symbol));
    let allowed_signal_count = dashboard.best.len();
    let strategy_candidate_count = dashboard
        .best
        .iter()
        .filter(|signal| signal.strategy_candidate || signal.strategy.is_some())
        .count();
    let cycle_started_at = Instant::now();
    {
        let mut settings = state.settings.lock().await;
        settings.last_risk_note.clear();
        if settings.risk_limited_sizing {
            settings.risk_limited_sizing = false;
            settings.advance_entry_decision_revision();
        }
    }
    let timestamp_ms = state.now_ms();
    let now = timestamp_ms / 1_000;
    let cycle_id = format!(
        "autotrader-{timestamp_ms}-{}",
        NEXT_ENTRY_CYCLE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let mut entry_diagnostic = LatestEntryDiagnostic {
        cycle_id,
        timestamp_ms,
        timestamp_basis: EntryDiagnosticTimestampBasis::AutoTraderObservedAt,
        worker_event_ids: dashboard
            .best
            .iter()
            .filter_map(|signal| {
                signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("live_worker_event_id"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect(),
        candidate_decision_ids: Vec::new(),
        gate_counts: Vec::new(),
        candidate_gate_counts: Vec::new(),
        candidate_coverage: CandidateDiagnosticCoverage {
            state: CandidateDiagnosticCoverageState::Unavailable,
            retained: 0,
            observed: None,
            truncated: false,
        },
        candidate_details: Vec::new(),
        outcome: if raw_signal_count == 0 {
            EntryCycleOutcome::NoSignals
        } else {
            EntryCycleOutcome::NoEligibleCandidates
        },
        raw_signal_count,
        allowed_signal_count,
        strategy_candidate_count,
        fresh_directional_candidate_count: 0,
        stale_candidate_count: 0,
        non_directional_candidate_count: 0,
        position_blocked_candidate_count: 0,
        strategy_rejected_candidate_count: 0,
        evidence_present_candidate_count: 0,
        eligible_candidate_count: None,
        rejected_candidate_count: 0,
        selected_candidate_count: 0,
        order_attempt_count: 0,
        submitted_order_count: 0,
        fill_confirmed: false,
        primary_gate_id: None,
        primary_blocker: None,
        detail: String::new(),
    };
    for signal in &mut dashboard.best {
        let decision = signal
            .strategy_decision
            .get_or_insert_with(|| serde_json::json!({}));
        if let Some(decision) = decision.as_object_mut() {
            decision.insert(
                "entry_cycle_id".into(),
                serde_json::json!(entry_diagnostic.cycle_id.clone()),
            );
        }
    }
    entry_diagnostic.candidate_decision_ids =
        dashboard.best.iter().map(signal_decision_id).collect();
    if let Some(result) = enforce_daily_realized_loss_limit(state).await? {
        entry_diagnostic.outcome = EntryCycleOutcome::GlobalRiskBlock;
        entry_diagnostic.primary_gate_id = Some("daily_realized_loss_limit".to_owned());
        entry_diagnostic.primary_blocker = result.reason.clone();
        entry_diagnostic.detail = result
            .reason
            .clone()
            .unwrap_or_else(|| result.status.into());
        return Ok(with_entry_diagnostic(result, entry_diagnostic));
    }
    let (live_strategies, strategies_enabled, strategy_settings) = {
        let settings = state.settings.lock().await;
        let enabled_strategies = settings
            .active_portfolio_revision
            .as_ref()
            .into_iter()
            .flat_map(|revision| revision.entries.values())
            .filter(|entry| entry.status == strategy::PortfolioEntryStatus::Enabled)
            .filter_map(|entry| Strategy::from_name(&entry.strategy_id))
            .collect::<Vec<_>>();
        let enabled_live = enabled_strategies
            .iter()
            .copied()
            .filter(|strategy| strategy.is_live_insight() && !strategy.is_legacy_composite())
            .collect::<Vec<_>>();
        let mut strategy_settings = settings.clone();
        strategy_settings.strategies.clone_from(&enabled_strategies);
        (
            enabled_live,
            enabled_strategies
                .iter()
                .any(|strategy| !strategy.is_live_insight() && !strategy.is_dated_carry()),
            strategy_settings,
        )
    };
    let (risk_appetite, counterfactual_stop_loss_percent, counterfactual_take_profit_percent) = {
        let settings = state.settings.lock().await;
        (
            settings.risk_appetite,
            settings.stop_loss_percent,
            settings.take_profit_percent,
        )
    };
    let daily_signal_strategies = dashboard
        .best
        .iter()
        .filter(|signal| daily_signal_candidate(signal))
        .filter_map(|signal| signal.strategy.as_deref())
        .collect::<BTreeSet<_>>();
    for strategy in strategy_settings
        .strategies
        .iter()
        .filter(|strategy| !strategy.is_live_insight() && !strategy.is_dated_carry())
    {
        if !daily_signal_strategies.contains(strategy.as_str()) {
            let strategy_name = strategy.as_str();
            let timestamp_ms = now.saturating_mul(1_000);
            update_latest_strategy_blocker(
                state,
                strategy_name,
                timestamp_ms,
                Some(StrategyBlocker {
                    strategy: strategy_name.to_owned(),
                    symbol: "MARKET".to_owned(),
                    reason: "No current daily strategy candidate received from Insights".to_owned(),
                    timestamp_ms,
                }),
            );
        }
    }
    let mut stale_live_source_signals = Vec::new();
    let mut live_source_signals = Vec::new();
    let mut has_live_source_signals = false;
    let mut first_live_source_symbol = None;
    for signal in live_strategy_source_signals(&dashboard.best) {
        has_live_source_signals = true;
        first_live_source_symbol.get_or_insert_with(|| signal.symbol.clone());
        if signal_is_fresh(signal, now) {
            live_source_signals.push(Signal::clone(signal));
        } else {
            stale_live_source_signals.push(Signal::clone(signal));
        }
    }
    for signal in &mut live_source_signals {
        inject_learned_parameters(&strategy_settings, signal);
    }
    live_source_signals.retain(|signal| {
        !signal
            .strategy_decision
            .as_ref()
            .is_some_and(|decision| decision.get("portfolio_configuration_error").is_some())
    });
    for signal in &mut dashboard.best {
        if daily_signal_candidate(signal) {
            inject_learned_parameters(&strategy_settings, signal);
            normalize_rsi_entry_parameter_probe(signal);
            normalize_donchian_breakout_parameter_probe(signal);
        }
    }
    let has_daily_strategy_signals = dashboard.best.iter().any(|signal| {
        signal.strategy_candidate
            && signal
                .strategy
                .as_deref()
                .and_then(Strategy::from_name)
                .is_some_and(|strategy| !strategy.is_live_insight() && !strategy.is_dated_carry())
    });
    if has_daily_strategy_signals {
        attach_strategy_walk_forward_evidence(state, &mut dashboard.best, now).await;
    }
    let has_live_signal_strategies = !live_strategies.is_empty() && has_live_source_signals;
    if !live_strategies.is_empty() && live_source_signals.is_empty() {
        let symbol = first_live_source_symbol.as_deref().unwrap_or("MARKET");
        let reason = if stale_live_source_signals.is_empty() {
            "No live insight signal is available"
        } else {
            "No fresh live insight signal is available"
        };
        for strategy in &live_strategies {
            let strategy_name = strategy.as_str();
            let timestamp_ms = now.saturating_mul(1000);
            update_latest_strategy_blocker(
                state,
                strategy_name,
                timestamp_ms,
                Some(StrategyBlocker {
                    strategy: strategy_name.to_owned(),
                    symbol: symbol.to_owned(),
                    reason: reason.to_owned(),
                    timestamp_ms,
                }),
            );
        }
    }
    let mut strategy_filter_details = Vec::new();
    let mut strategy_rejected_count = 0_usize;
    if has_daily_strategy_signals {
        let daily_decisions =
            evaluate_daily_strategy_signals(&dashboard.best, &strategy_settings.strategies).await;
        let mut retained = Vec::with_capacity(dashboard.best.len());
        for (index, mut signal) in std::mem::take(&mut dashboard.best).into_iter().enumerate() {
            if !signal.strategy_candidate {
                continue;
            }
            let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
                continue;
            };
            if !strategy_enabled_in_active_portfolio(&strategy_settings, strategy.as_str()) {
                continue;
            }
            if signal
                .strategy_decision
                .as_ref()
                .is_some_and(|decision| decision.get("portfolio_configuration_error").is_some())
            {
                update_latest_strategy_blocker(
                    state,
                    strategy.as_str(),
                    now.saturating_mul(1_000),
                    Some(StrategyBlocker {
                        strategy: strategy.as_str().to_owned(),
                        symbol: signal.symbol.clone(),
                        reason: signal
                            .strategy_decision
                            .as_ref()
                            .and_then(|decision| decision.get("portfolio_configuration_error"))
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("strategy configuration does not match active portfolio")
                            .to_owned(),
                        timestamp_ms: now.saturating_mul(1_000),
                    }),
                );
                continue;
            }
            let is_scout_probe = signal
                .strategy_decision
                .as_ref()
                .and_then(|decision| decision.get("scout_parameter_probe"))
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if is_scout_probe {
                continue;
            }
            let evaluated = daily_decisions.get(index).cloned().unwrap_or_else(|| {
                Err("Daily strategy evaluation response was missing".to_owned())
            });
            match evaluated.clone() {
                Ok(StrategyDecision::Enter) => {
                    record_daily_strategy_evaluation_gate(
                        &mut signal,
                        strategy,
                        Ok(StrategyDecision::Enter),
                        now.saturating_mul(1000),
                    );
                    retained.push(signal);
                }
                Ok(_) => {
                    let decision = evaluated
                        .clone()
                        .expect("matched successful daily decision");
                    record_daily_strategy_evaluation_gate(
                        &mut signal,
                        strategy,
                        Ok(decision),
                        now.saturating_mul(1000),
                    );
                    strategy_rejected_count = strategy_rejected_count.saturating_add(1);
                    let timestamp_ms = now.saturating_mul(1000);
                    let reason = strategy_entry_rejection_reason(
                        &signal,
                        strategy,
                        &signal_strategy_parameters(&signal),
                    );
                    let blocker = StrategyBlocker {
                        strategy: strategy.as_str().to_owned(),
                        symbol: signal.symbol.clone(),
                        reason: reason.clone(),
                        timestamp_ms,
                    };
                    update_latest_strategy_blocker(
                        state,
                        strategy.as_str(),
                        timestamp_ms,
                        Some(blocker),
                    );
                    if strategy_filter_details.len() < 20 {
                        strategy_filter_details.push(format!(
                            "{} {} [{}] · {}",
                            signal.symbol,
                            signal.direction,
                            strategy.as_str(),
                            reason
                        ));
                    }
                    queue_strategy_rejection_audit(
                        state,
                        &signal,
                        &strategy.as_str(),
                        &reason,
                        timestamp_ms,
                        counterfactual_stop_loss_percent,
                        counterfactual_take_profit_percent,
                        "daily_evaluator",
                    );
                }
                Err(error) => {
                    record_daily_strategy_evaluation_gate(
                        &mut signal,
                        strategy,
                        Err(error.as_str()),
                        now.saturating_mul(1000),
                    );
                    strategy_rejected_count = strategy_rejected_count.saturating_add(1);
                    let timestamp_ms = now.saturating_mul(1000);
                    let reason = format!("Strategy evaluation error: {error}");
                    let blocker = StrategyBlocker {
                        strategy: strategy.as_str().to_owned(),
                        symbol: signal.symbol.clone(),
                        reason: reason.clone(),
                        timestamp_ms,
                    };
                    update_latest_strategy_blocker(
                        state,
                        strategy.as_str(),
                        timestamp_ms,
                        Some(blocker),
                    );
                    if strategy_filter_details.len() < 20 {
                        strategy_filter_details.push(format!(
                            "{} {} [{}] · Strategy evaluation error: {}",
                            signal.symbol,
                            signal.direction,
                            strategy.as_str(),
                            error
                        ));
                    }
                    queue_strategy_rejection_audit(
                        state,
                        &signal,
                        &strategy.as_str(),
                        &reason,
                        timestamp_ms,
                        counterfactual_stop_loss_percent,
                        counterfactual_take_profit_percent,
                        "daily_evaluator_error",
                    );
                }
            }
        }
        dashboard.best = retained;
    }
    let mut live_strategy_candidates = Vec::new();
    if has_live_signal_strategies {
        for source_signal in &live_source_signals {
            if !live_worker_pre_evaluated(source_signal) {
                continue;
            }
            let Some(strategy) = source_signal
                .strategy
                .as_deref()
                .and_then(Strategy::from_name)
            else {
                continue;
            };
            if live_strategies.contains(&strategy) {
                live_strategy_candidates.push(source_signal.clone());
            }
        }
        attach_strategy_walk_forward_evidence(state, &mut live_strategy_candidates, now).await;
    }
    let mut live_strategy_signals = Vec::new();
    for signal in &live_strategy_candidates {
        let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) else {
            continue;
        };
        if signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("live_worker_decision"))
            .and_then(serde_json::Value::as_str)
            == Some("enter")
        {
            update_latest_strategy_blocker(
                state,
                strategy.as_str(),
                now.saturating_mul(1000),
                None,
            );
            live_strategy_signals.push(signal.clone());
        } else {
            strategy_rejected_count = strategy_rejected_count.saturating_add(1);
            let timestamp_ms = now.saturating_mul(1000);
            let parameters = signal_strategy_parameters(signal);
            let reason = strategy_entry_rejection_reason(signal, strategy, &parameters);
            update_latest_strategy_blocker(
                state,
                strategy.as_str(),
                timestamp_ms,
                Some(StrategyBlocker {
                    strategy: strategy.as_str().to_owned(),
                    symbol: signal.symbol.clone(),
                    reason: reason.clone(),
                    timestamp_ms,
                }),
            );
            if strategy_filter_details.len() < 20 {
                strategy_filter_details.push(format!(
                    "{} {} [{}] · {}",
                    signal.symbol,
                    signal.direction,
                    strategy.as_str(),
                    reason
                ));
            }
            queue_strategy_rejection_audit(
                state,
                signal,
                strategy.as_str(),
                &reason,
                timestamp_ms,
                counterfactual_stop_loss_percent,
                counterfactual_take_profit_percent,
                "live_worker",
            );
        }
    }
    let active_position_keys = {
        let settings = state.settings.lock().await;
        settings
            .strategy_positions
            .iter()
            .flat_map(|(symbol, lots)| {
                lots.iter()
                    .filter(|(_, position)| {
                        position.quantity.abs() > 1e-12 && !position.scout_entry
                    })
                    .map(|(strategy, _)| (symbol.clone(), strategy.clone()))
            })
            .collect::<BTreeSet<_>>()
    };
    {
        let mut latest = state.latest_live_strategy_signals.lock().await;
        let refreshed = live_source_signals
            .iter()
            .flat_map(|signal| {
                live_strategies
                    .iter()
                    .map(move |strategy| (signal.symbol.clone(), strategy.as_str().to_owned()))
            })
            .collect::<BTreeSet<_>>();
        for key in refreshed {
            latest.remove(&key);
        }
        for signal in &live_strategy_signals {
            let Some(strategy) = signal.strategy.as_deref() else {
                continue;
            };
            let key = (signal.symbol.clone(), strategy.to_owned());
            if !active_position_keys.contains(&key) {
                continue;
            }
            latest.entry(key).or_default().push(signal.clone());
        }
        bound_latest_strategy_signals(&mut latest, &active_position_keys, state.now_ms());
    }

    let configured_candidate_signals = dashboard
        .best
        .iter()
        .filter(|signal| {
            candidate_configuration_identity_for_signal(signal)
                .ok()
                .flatten()
                .is_some()
        })
        .cloned()
        .collect::<Vec<_>>();
    if has_daily_strategy_signals {
        dashboard.best.extend(live_strategy_signals);
        dashboard.best.append(&mut stale_live_source_signals);
    } else if has_live_signal_strategies {
        // Once live strategies are available, do not fall back to the raw
        // generic directional signal when every strategy evaluator rejects
        // the cycle. A generic signal has no strategy/profile ownership and
        // creates an unattributed position that cannot enter the learning
        // feedback loop.
        dashboard.best = live_strategy_signals;
        dashboard
            .best
            .extend(configured_candidate_signals.iter().cloned());
        dashboard.best.append(&mut stale_live_source_signals);
    } else if strategies_enabled && configured_candidate_signals.is_empty() {
        entry_diagnostic.outcome = EntryCycleOutcome::WaitingForStrategySignals;
        entry_diagnostic.primary_gate_id = Some("insights_strategy_feed".to_owned());
        entry_diagnostic.primary_blocker =
            Some("Waiting for Insights daily strategy signals".into());
        entry_diagnostic.detail = "No daily strategy signal arrived in the latest cycle".into();
        return Ok(with_entry_diagnostic(
            CycleResult {
                status: "skipped",
                reason: Some("Waiting for Insights daily strategy signals".into()),
                symbol: None,
                side: None,
                quantity: None,
                order_type: None,
                order_response: None,
                filled_quantity: None,
                entry_diagnostic: None,
            },
            entry_diagnostic,
        ));
    }
    let selection_started = Instant::now();
    let PreparedSignals {
        signals,
        inferred_direction_count,
        neutral_direction_floor,
    } = prepare_directional_signal_candidates(
        state,
        &dashboard,
        now,
        risk_appetite,
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
    );
    let learning_signals = signals
        .iter()
        .filter(|signal| signal_is_fresh(signal, now))
        .cloned()
        .collect::<Vec<_>>();
    let threshold_refresh_started = Instant::now();
    let learning_thresholds = request_learning_context_thresholds(state, &learning_signals).await;
    let exploratory_execution_authorized =
        state.settings.lock().await.exploratory_execution_authorized;
    let observed_candidate_detail_count = learning_signals.len();
    entry_diagnostic.candidate_details = learning_signals
        .iter()
        .take(MAX_CANDIDATE_DETAILS_PER_CYCLE)
        .map(|signal| {
            let audit = candidate_entry_audit_value(
                signal,
                &dashboard,
                &learning_thresholds,
                risk_appetite,
                "audit",
                timestamp_ms,
            );
            EntryCandidateDiagnostic {
                decision_id: signal_decision_id(signal),
                worker_event_id: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("live_worker_event_id"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                worker_event_timestamp_ms: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision.get("live_worker_event_id"))
                    .and_then(serde_json::Value::as_str)
                    .map(|_| signal.timestamp),
                profile_id: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| {
                        decision
                            .get("learning_profile_id")
                            .or_else(|| decision.get("scout_parameter_profile_id"))
                    })
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                symbol: signal.symbol.clone(),
                strategy: signal.strategy.clone(),
                stage: "prepared_candidate".into(),
                selection_mode: None,
                strict_eligibility: None,
                exploratory_eligibility: None,
                observed: audit["observed"].clone(),
                required: audit["thresholds"].clone(),
                checks: audit["checks"].clone(),
                evidence_contract: audit["evidence_contract"].clone(),
                measurements: candidate_threshold_measurements(&audit),
                reasons: audit["rejection_reasons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            }
        })
        .collect();
    let retained_candidate_detail_count = entry_diagnostic.candidate_details.len();
    entry_diagnostic.candidate_coverage = candidate_diagnostic_coverage(
        observed_candidate_detail_count,
        retained_candidate_detail_count,
    );
    recompute_entry_candidate_gate_counts(&mut entry_diagnostic);
    let context_threshold_refresh_ms = threshold_refresh_started.elapsed().as_secs_f64() * 1_000.0;
    let (open_positions, strategy_positions, max_entries_per_auto_position) = {
        let settings = state.settings.lock().await;
        let open_positions = settings
            .positions
            .iter()
            .filter(|(_, position)| position.quantity.abs() > 1e-12 && !position.scout_entry)
            .map(|(symbol, position)| (symbol.clone(), position.clone()))
            .collect::<BTreeMap<_, _>>();
        let strategy_positions = settings
            .strategy_positions
            .iter()
            .filter_map(|(symbol, lots)| {
                let real_lots = lots
                    .iter()
                    .filter(|(_, position)| {
                        position.quantity.abs() > 1e-12 && !position.scout_entry
                    })
                    .map(|(strategy, position)| (strategy.clone(), position.clone()))
                    .collect::<BTreeMap<_, _>>();
                (!real_lots.is_empty()).then(|| (symbol.clone(), real_lots))
            })
            .collect();
        (
            open_positions,
            strategy_positions,
            settings.max_entries_per_auto_position,
        )
    };
    // Walk-forward and learned-threshold calls can take hundreds of
    // milliseconds. Recheck the input age after those calls before allowing
    // any signal to proceed toward entry.
    let now_ms = state.now_ms();
    let now = now_ms / 1_000;
    let FreshSignalCandidates {
        mut fresh_directional,
        fresh_directional_count,
        stale_signal_count,
        stalest_signal_age_seconds,
        stale_symbols,
        non_directional_count,
        position_blocked_count,
        position_block_details,
    } = collect_signal_candidates(
        &signals,
        now,
        &open_positions,
        &strategy_positions,
        max_entries_per_auto_position,
    );
    let before_identity_filter = fresh_directional.len();
    fresh_directional.retain(|signal| candidate_configuration_identity_for_signal(signal).is_ok());
    let invalid_candidate_identity_count = before_identity_filter - fresh_directional.len();
    entry_diagnostic.fresh_directional_candidate_count =
        fresh_directional_count.saturating_sub(invalid_candidate_identity_count);
    entry_diagnostic.stale_candidate_count = stale_signal_count;
    entry_diagnostic.non_directional_candidate_count = non_directional_count;
    entry_diagnostic.position_blocked_candidate_count = position_blocked_count;
    entry_diagnostic.strategy_rejected_candidate_count =
        strategy_rejected_count + invalid_candidate_identity_count;
    entry_diagnostic.evidence_present_candidate_count = entry_diagnostic
        .candidate_details
        .iter()
        .filter(|candidate| candidate.checks["strategy_walk_forward_evidence_present"] == true)
        .count();
    // A fresh directional signal is not necessarily strict or exploratory
    // eligible. Keep this unknown until an entry-selection gate measures it.
    entry_diagnostic.rejected_candidate_count =
        strategy_rejected_count + invalid_candidate_identity_count;
    if stale_signal_count > 0 {
        state
            .stale_signal_candidates_total
            .fetch_add(stale_signal_count as u64, Ordering::Relaxed);
        state
            .stale_signal_cycles_total
            .fetch_add(1, Ordering::Relaxed);
    }
    let signal_selection_ms = selection_started.elapsed().as_secs_f64() * 1000.0;
    let mut daily_batch_result = None;
    if has_daily_strategy_signals {
        let evaluated = fresh_directional
            .iter()
            .filter(|signal| daily_signal_candidate(signal))
            .count();
        let candidates = daily_strategy_candidates(&fresh_directional, &strategy_settings);
        if candidates.is_empty() {
            let reason = format!(
                "No daily strategy candidate passed entry checks; {} blocked by existing positions; {} stale",
                position_blocked_count, stale_signal_count,
            );
            entry_diagnostic.outcome = if evaluated == 0 {
                EntryCycleOutcome::NoEligibleCandidates
            } else {
                EntryCycleOutcome::CandidatesRejected
            };
            entry_diagnostic.rejected_candidate_count = entry_diagnostic
                .rejected_candidate_count
                .saturating_add(evaluated);
            entry_diagnostic.primary_gate_id = Some("daily_strategy_entry_gates".into());
            entry_diagnostic.primary_blocker = Some(reason.clone());
            entry_diagnostic.detail = reason.clone();
            daily_batch_result = Some(skipped(&reason));
        } else {
            let candidate_dashboard =
                prefetch_daily_candidate_market_books(state, &dashboard, &candidates, now).await;
            let mut submitted = 0;
            let mut last_order = None;
            let mut details = Vec::new();
            let rebalance_candidates = {
                let settings = state.settings.lock().await;
                candidates
                    .iter()
                    .filter_map(|signal| {
                        rebalance_trend_portfolio_candidate(signal, &candidate_dashboard, &settings)
                    })
                    .collect::<Vec<_>>()
            };
            for signal in &rebalance_candidates {
                let strategy_name = signal.strategy.as_deref().unwrap_or("unknown-strategy");
                update_entry_candidate_diagnostic(
                    &mut entry_diagnostic,
                    signal,
                    "selected_for_rebalance",
                    None,
                );
                let mut sized_signal = signal.clone();
                let decision = sized_signal
                    .strategy_decision
                    .get_or_insert_with(|| serde_json::json!({}));
                if let Some(decision) = decision.as_object_mut() {
                    decision.insert(
                        "strategy_agreement_size_multiplier".into(),
                        serde_json::json!(if signal.strategy.as_deref()
                            == Some("risk-adjusted-trend-portfolio")
                            && decision.get("portfolio_rebalance_delta_usd").is_some()
                        {
                            1.0
                        } else {
                            daily_agreement_size_multiplier(signal, &fresh_directional)
                        }),
                    );
                }
                let daily_parameter_probe = is_daily_parameter_exploration_probe(signal);
                let daily_cold_start = is_daily_cold_start_exploration_candidate(signal);
                let (
                    daily_rule_evidence_available,
                    daily_rule_evidence_eligible,
                    daily_walk_forward_present,
                ) = daily_cold_start_exploration_checks(signal);
                let exploratory = daily_parameter_probe || daily_cold_start;
                let daily_selection_mode = if daily_parameter_probe {
                    "daily_strategy_parameter_exploration"
                } else if daily_cold_start {
                    "daily_strategy_cold_start_exploration"
                } else {
                    "daily_strategy"
                };
                set_candidate_selection_classification(
                    &mut entry_diagnostic,
                    signal,
                    daily_selection_mode,
                    !exploratory,
                    exploratory,
                );
                sized_signal.entry_gate = Some(serde_json::json!({
                    "selection_mode": daily_selection_mode,
                    "exploratory": exploratory,
                    "checks": {
                        "daily_rule_evidence_available": daily_rule_evidence_available,
                        "daily_rule_evidence_eligible": daily_rule_evidence_eligible,
                        "strategy_walk_forward_evidence_present": daily_walk_forward_present,
                        "daily_parameter_probe": daily_parameter_probe,
                        "cold_start_exploration_pass": daily_cold_start,
                    },
                    "strategy": strategy_name,
                    "strategy_decision": sized_signal.strategy_decision.clone(),
                }));
                let result = match submit_cycle_signal(
                    state,
                    &candidate_dashboard,
                    &sized_signal,
                    exploratory,
                    counterfactual_stop_loss_percent,
                    counterfactual_take_profit_percent,
                    signal_selection_ms,
                    context_threshold_refresh_ms,
                    cycle_started_at,
                    now,
                    now_ms,
                )
                .await
                {
                    Ok(result) => result,
                    Err((status, error)) => {
                        let reason = format!("Execution request failed ({status}): {error}");
                        update_entry_candidate_diagnostic(
                            &mut entry_diagnostic,
                            signal,
                            "execution_failed",
                            Some(&reason),
                        );
                        entry_diagnostic.order_attempt_count =
                            entry_diagnostic.order_attempt_count.saturating_add(1);
                        entry_diagnostic.rejected_candidate_count =
                            entry_diagnostic.rejected_candidate_count.saturating_add(1);
                        details.push(format!("{strategy_name}: request error {status}: {error}"));
                        queue_auto_trader_audit(
                            state,
                            daily_execution_blocker_audit_payload(
                                &sized_signal,
                                strategy_name,
                                &reason,
                                "request_failed",
                                now.saturating_mul(1_000),
                                counterfactual_stop_loss_percent,
                                counterfactual_take_profit_percent,
                                exploratory,
                            ),
                        );
                        continue;
                    }
                };
                entry_diagnostic.order_attempt_count =
                    entry_diagnostic.order_attempt_count.saturating_add(1);
                if result.status == "order_submitting" {
                    update_entry_candidate_diagnostic(
                        &mut entry_diagnostic,
                        signal,
                        "order_queued",
                        None,
                    );
                    submitted += 1;
                    entry_diagnostic.submitted_order_count =
                        entry_diagnostic.submitted_order_count.saturating_add(1);
                    last_order = Some(result);
                } else {
                    update_entry_candidate_diagnostic(
                        &mut entry_diagnostic,
                        signal,
                        "execution_blocked",
                        result.reason.as_deref(),
                    );
                    entry_diagnostic.rejected_candidate_count =
                        entry_diagnostic.rejected_candidate_count.saturating_add(1);
                    let reason = result.reason.as_deref().unwrap_or(result.status);
                    details.push(format!("{strategy_name}: {reason}"));
                    queue_auto_trader_audit(
                        state,
                        daily_execution_blocker_audit_payload(
                            &sized_signal,
                            strategy_name,
                            reason,
                            result.status,
                            now.saturating_mul(1_000),
                            counterfactual_stop_loss_percent,
                            counterfactual_take_profit_percent,
                            exploratory,
                        ),
                    );
                }
            }
            daily_batch_result = Some(daily_strategy_batch_result(
                last_order, evaluated, submitted, &details,
            ));
            if submitted > 0 {
                entry_diagnostic.outcome = EntryCycleOutcome::OrderQueued;
                entry_diagnostic.selected_candidate_count = submitted;
            } else if !details.is_empty() {
                entry_diagnostic.outcome = EntryCycleOutcome::ExecutionBlocked;
                entry_diagnostic.primary_gate_id = Some("daily_strategy_execution".into());
                entry_diagnostic.primary_blocker = details.first().cloned();
                entry_diagnostic.detail = details.join("; ");
            } else if rebalance_candidates.is_empty() {
                entry_diagnostic.outcome = EntryCycleOutcome::ExecutionBlocked;
                entry_diagnostic.primary_gate_id = Some("portfolio_rebalance_threshold".into());
                entry_diagnostic.primary_blocker =
                    Some("Portfolio candidate did not cross its rebalance band".into());
                entry_diagnostic.detail = entry_diagnostic.primary_blocker.clone().unwrap();
            }
        }
    }
    let live_signals = if has_daily_strategy_signals {
        signals
            .iter()
            .filter(|signal| is_fallback_signal_candidate(signal))
            .cloned()
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let live_fresh_directional = if has_daily_strategy_signals {
        fresh_directional
            .iter()
            .copied()
            .filter(|signal| is_fallback_signal_candidate(signal))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let selection_signals = if has_daily_strategy_signals {
        &live_signals
    } else {
        &signals
    };
    let selection_fresh_directional = if has_daily_strategy_signals {
        &live_fresh_directional
    } else {
        &fresh_directional
    };
    let selection_result = select_cycle_signal(SignalSelectionInput {
        dashboard: &dashboard,
        signals: selection_signals,
        fresh_directional: selection_fresh_directional,
        now,
        inferred_direction_count,
        neutral_direction_floor,
        stale_signal_count,
        stalest_signal_age_seconds,
        stale_symbols: &stale_symbols,
        non_directional_count,
        position_blocked_count,
        position_block_details: &position_block_details,
        learning_thresholds: &learning_thresholds,
        risk_appetite,
        open_positions: &open_positions,
        active_portfolio_revision: strategy_settings.active_portfolio_revision.as_ref(),
        max_entries_per_auto_position,
        exploratory_execution_authorized,
    });
    let (mut signal, mut exploratory, eligible_candidate_count) = match selection_result {
        Ok(selection) => (
            selection.signal.clone(),
            selection.exploratory,
            selection.eligible_candidate_count,
        ),
        Err(result) => {
            entry_diagnostic.eligible_candidate_count = Some(0);
            let audit_timestamp = now.saturating_mul(1000);
            let cycle_reason = result
                .reason
                .clone()
                .unwrap_or_else(|| result.status.to_owned());
            for candidate in selection_signals
                .iter()
                .filter(|candidate| candidate.strategy_candidate || candidate.strategy.is_some())
            {
                let mut audited_candidate = candidate.clone();
                audited_candidate.entry_gate = Some(candidate_entry_audit_value(
                    candidate,
                    &dashboard,
                    &learning_thresholds,
                    risk_appetite,
                    "rejected",
                    audit_timestamp,
                ));
                let rejection_details = audited_candidate
                    .entry_gate
                    .as_ref()
                    .and_then(|audit| audit.get("rejection_reasons"))
                    .and_then(serde_json::Value::as_array)
                    .map(|reasons| {
                        reasons
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .filter(|details| !details.is_empty());
                let reason = rejection_details.map_or_else(
                    || cycle_reason.clone(),
                    |details| format!("{cycle_reason}; candidate checks: {details}"),
                );
                update_entry_candidate_diagnostic(
                    &mut entry_diagnostic,
                    &audited_candidate,
                    "selection_rejected",
                    Some(&reason),
                );
                let strategy = audited_candidate
                    .strategy
                    .as_deref()
                    .unwrap_or("generic_signal");
                let payload = strategy_rejection_audit_payload(
                    &audited_candidate,
                    strategy,
                    &reason,
                    audit_timestamp,
                    counterfactual_stop_loss_percent,
                    counterfactual_take_profit_percent,
                    "cycle_selection",
                );
                queue_auto_trader_audit(state, payload);
            }
            record_cycle_candidate_blockers(
                state,
                selection_signals,
                &live_strategies,
                None,
                &dashboard,
                &learning_thresholds,
                risk_appetite,
                now,
                &cycle_reason,
            );
            if entry_diagnostic.primary_gate_id.is_none()
                && entry_diagnostic.submitted_order_count == 0
            {
                let candidate_count = selection_signals
                    .iter()
                    .filter(|candidate| {
                        candidate.strategy_candidate || candidate.strategy.is_some()
                    })
                    .count();
                let (outcome, gate_id) = candidate_cycle_blocker(
                    entry_diagnostic.raw_signal_count,
                    candidate_count,
                    selection_fresh_directional.len(),
                    strategy_rejected_count,
                );
                entry_diagnostic.outcome = outcome;
                entry_diagnostic.primary_gate_id = Some(gate_id.into());
                entry_diagnostic.primary_blocker = strategy_filter_details
                    .first()
                    .cloned()
                    .or_else(|| Some(cycle_reason.clone()));
                entry_diagnostic.detail = if strategy_filter_details.is_empty() {
                    cycle_reason
                } else {
                    format!("{} · {}", strategy_filter_details.join("; "), cycle_reason)
                };
                entry_diagnostic.rejected_candidate_count =
                    entry_diagnostic.rejected_candidate_count.saturating_add(
                        selection_signals
                            .iter()
                            .filter(|candidate| {
                                candidate.strategy_candidate || candidate.strategy.is_some()
                            })
                            .count(),
                    );
            }
            let result = daily_batch_result.unwrap_or(result);
            return Ok(with_entry_diagnostic(result, entry_diagnostic));
        }
    };
    let signal_selection_ms = selection_started.elapsed().as_secs_f64() * 1000.0;
    update_entry_candidate_diagnostic(&mut entry_diagnostic, &signal, "selected", None);
    set_candidate_selection_classification(
        &mut entry_diagnostic,
        &signal,
        if exploratory { "exploratory" } else { "strict" },
        !exploratory,
        exploratory,
    );
    let mut audited_signal = signal.clone();
    audited_signal.entry_gate = Some(candidate_entry_audit_value(
        &signal,
        &dashboard,
        &learning_thresholds,
        risk_appetite,
        if exploratory { "exploratory" } else { "strict" },
        now.saturating_mul(1000),
    ));
    let mut submission_error = false;
    let mut signal_result = match submit_cycle_signal(
        state,
        &dashboard,
        &audited_signal,
        exploratory,
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
        signal_selection_ms,
        context_threshold_refresh_ms,
        cycle_started_at,
        now,
        now_ms,
    )
    .await
    {
        Ok(result) => result,
        Err((status, error)) => {
            submission_error = true;
            let reason = format!("Execution request failed ({status}): {error}");
            queue_strategy_rejection_audit(
                state,
                &audited_signal,
                audited_signal
                    .strategy
                    .as_deref()
                    .unwrap_or("unknown-strategy"),
                &reason,
                now.saturating_mul(1_000),
                counterfactual_stop_loss_percent,
                counterfactual_take_profit_percent,
                "final_entry",
            );
            skipped_for_signal(&audited_signal, &reason)
        }
    };
    entry_diagnostic.eligible_candidate_count = Some(eligible_candidate_count);
    let mut attempted_ids = BTreeSet::from([signal_decision_id(&signal)]);
    // A deterministic rejection before reservation should not consume the
    // opportunity when another eligible candidate is already available.
    while !submission_error && signal_result.status == "skipped" && attempted_ids.len() < 3 {
        let remaining_fresh = selection_fresh_directional
            .iter()
            .copied()
            .filter(|candidate| !attempted_ids.contains(&signal_decision_id(candidate)))
            .collect::<Vec<_>>();
        let Ok(next_selection) = select_cycle_signal(SignalSelectionInput {
            dashboard: &dashboard,
            signals: selection_signals,
            fresh_directional: &remaining_fresh,
            now,
            inferred_direction_count,
            neutral_direction_floor,
            stale_signal_count,
            stalest_signal_age_seconds,
            stale_symbols: &stale_symbols,
            non_directional_count,
            position_blocked_count,
            position_block_details: &position_block_details,
            learning_thresholds: &learning_thresholds,
            risk_appetite,
            open_positions: &open_positions,
            active_portfolio_revision: strategy_settings.active_portfolio_revision.as_ref(),
            max_entries_per_auto_position,
            exploratory_execution_authorized,
        }) else {
            break;
        };
        let next_signal = next_selection.signal.clone();
        update_entry_candidate_diagnostic(
            &mut entry_diagnostic,
            &signal,
            "execution_blocked",
            signal_result.reason.as_deref(),
        );
        entry_diagnostic.selected_candidate_count += 1;
        entry_diagnostic.order_attempt_count += 1;
        entry_diagnostic.rejected_candidate_count += 1;
        queue_auto_trader_audit(
            state,
            selected_signal_outcome_audit_payload(
                &audited_signal,
                &signal_result,
                exploratory,
                now.saturating_mul(1_000),
                counterfactual_stop_loss_percent,
                counterfactual_take_profit_percent,
            ),
        );
        if let Some(strategy) = audited_signal.strategy.as_deref() {
            update_latest_strategy_blocker(
                state,
                strategy,
                now.saturating_mul(1_000),
                Some(StrategyBlocker {
                    strategy: strategy.to_owned(),
                    symbol: audited_signal.symbol.clone(),
                    reason: signal_result
                        .reason
                        .clone()
                        .unwrap_or_else(|| signal_result.status.to_owned()),
                    timestamp_ms: now.saturating_mul(1_000),
                }),
            );
        }
        signal = next_signal;
        exploratory = next_selection.exploratory;
        attempted_ids.insert(signal_decision_id(&signal));
        update_entry_candidate_diagnostic(&mut entry_diagnostic, &signal, "selected", None);
        set_candidate_selection_classification(
            &mut entry_diagnostic,
            &signal,
            if exploratory { "exploratory" } else { "strict" },
            !exploratory,
            exploratory,
        );
        audited_signal = signal.clone();
        audited_signal.entry_gate = Some(candidate_entry_audit_value(
            &signal,
            &dashboard,
            &learning_thresholds,
            risk_appetite,
            if exploratory { "exploratory" } else { "strict" },
            now.saturating_mul(1_000),
        ));
        signal_result = match submit_cycle_signal(
            state,
            &dashboard,
            &audited_signal,
            exploratory,
            counterfactual_stop_loss_percent,
            counterfactual_take_profit_percent,
            signal_selection_ms,
            context_threshold_refresh_ms,
            cycle_started_at,
            now,
            now_ms,
        )
        .await
        {
            Ok(result) => result,
            Err((status, error)) => {
                submission_error = true;
                skipped_for_signal(
                    &audited_signal,
                    &format!("Execution request failed ({status}): {error}"),
                )
            }
        };
    }
    let remaining_for_audit = selection_signals
        .iter()
        .filter(|candidate| {
            let id = signal_decision_id(candidate);
            !attempted_ids.contains(&id) || id == signal_decision_id(&signal)
        })
        .cloned()
        .collect::<Vec<_>>();
    record_cycle_candidate_blockers(
        state,
        &remaining_for_audit,
        &live_strategies,
        Some(&signal),
        &dashboard,
        &learning_thresholds,
        risk_appetite,
        now,
        "another candidate ranked higher",
    );
    for candidate in remaining_for_audit.iter().filter(|candidate| {
        candidate
            .strategy
            .as_deref()
            .and_then(Strategy::from_name)
            .is_some_and(|kind| kind.is_live_insight())
            && signal_decision_id(candidate) != signal_decision_id(&signal)
    }) {
        let strategy = candidate.strategy.as_deref().unwrap_or("unknown-strategy");
        let reason = "Not selected this cycle; another candidate ranked higher";
        update_entry_candidate_diagnostic(
            &mut entry_diagnostic,
            candidate,
            "not_selected",
            Some(reason),
        );
        queue_strategy_rejection_audit(
            state,
            candidate,
            strategy,
            reason,
            now.saturating_mul(1_000),
            counterfactual_stop_loss_percent,
            counterfactual_take_profit_percent,
            "auto_trader_selection",
        );
    }
    update_entry_candidate_diagnostic(
        &mut entry_diagnostic,
        &signal,
        if signal_result.status == "order_submitting" {
            "order_queued"
        } else {
            "execution_blocked"
        },
        signal_result.reason.as_deref(),
    );
    entry_diagnostic.selected_candidate_count =
        entry_diagnostic.selected_candidate_count.saturating_add(1);
    entry_diagnostic.order_attempt_count = entry_diagnostic.order_attempt_count.saturating_add(1);
    if signal_result.status == "order_submitting" {
        entry_diagnostic.submitted_order_count =
            entry_diagnostic.submitted_order_count.saturating_add(1);
        entry_diagnostic.outcome = EntryCycleOutcome::OrderQueued;
        entry_diagnostic.primary_gate_id = None;
        entry_diagnostic.primary_blocker = None;
        entry_diagnostic.detail = "Candidate passed selection and was queued for execution".into();
    } else if entry_diagnostic.submitted_order_count == 0 {
        entry_diagnostic.outcome = EntryCycleOutcome::ExecutionBlocked;
        entry_diagnostic.primary_gate_id = Some("execution_or_risk_gate".into());
        entry_diagnostic.primary_blocker = signal_result.reason.clone();
        entry_diagnostic.detail = signal_result
            .reason
            .clone()
            .unwrap_or_else(|| signal_result.status.to_owned());
        entry_diagnostic.rejected_candidate_count =
            entry_diagnostic.rejected_candidate_count.saturating_add(1);
    }
    if signal_result.status != "order_submitting" {
        queue_auto_trader_audit(
            state,
            selected_signal_outcome_audit_payload(
                &audited_signal,
                &signal_result,
                exploratory,
                now.saturating_mul(1_000),
                counterfactual_stop_loss_percent,
                counterfactual_take_profit_percent,
            ),
        );
        if let Some(strategy) = audited_signal.strategy.as_deref() {
            let timestamp_ms = now.saturating_mul(1_000);
            let reason = signal_result
                .reason
                .clone()
                .unwrap_or_else(|| format!("No order submitted (status {})", signal_result.status));
            update_latest_strategy_blocker(
                state,
                strategy,
                timestamp_ms,
                Some(StrategyBlocker {
                    strategy: strategy.to_owned(),
                    symbol: audited_signal.symbol.clone(),
                    reason,
                    timestamp_ms,
                }),
            );
        }
    }
    let result = if signal_result.status == "order_submitting" || daily_batch_result.is_none() {
        signal_result
    } else {
        daily_batch_result.unwrap()
    };
    Ok(with_entry_diagnostic(result, entry_diagnostic))
}

#[cfg(test)]
mod parallel_daily_cycle_tests {
    use super::*;

    #[test]
    fn configured_candidate_evaluation_converts_to_candidate_attributed_signal() {
        let signal_timeframe = "1d";
        let bar_ms = 86_400_000;
        let entry = strategy::ConditionExpression::Component(strategy::ComponentConfiguration {
            component: strategy::StrategyComponent::Sma,
            version: 1,
            predicate: strategy::ComponentPredicate::PriceAbove,
            parameters: [
                ("lookback".into(), strategy::ComponentParameter::Integer(50)),
                (
                    "price_field".into(),
                    strategy::ComponentParameter::Text("close".into()),
                ),
            ]
            .into_iter()
            .collect(),
            direction: Some(strategy::TradeDirection::Long),
        });
        let configuration = strategy::StrategyConfiguration {
            schema_version: strategy::STRATEGY_CONFIGURATION_SCHEMA_VERSION,
            candidate_id: "DAY001".into(),
            configuration_version: 1,
            parent: None,
            source: strategy::CandidateSource::QeprFrozen,
            signal_timing: strategy::SignalTiming::CompletedCandle,
            market: strategy::MarketDefinition {
                symbols: vec!["BTCUSDT".into()],
                universe: None,
                signal_timeframe: signal_timeframe.into(),
                direction: strategy::TradeDirection::Long,
                reference_markets: vec![],
                minimum_warmup_bars: 50,
            },
            entry: entry.clone(),
            // DAY001's source labels the same BTC_SMA50 mask as its gate;
            // represent that explicit gate rather than inventing BTC-SMA200.
            regime: Some(entry),
            exits: strategy::ExitPolicy {
                ordered_rules: vec![strategy::ExitRule {
                    component: strategy::ExitComponent::SignalInvalidation,
                    parameters: Default::default(),
                }],
                simultaneous_resolution: strategy::SimultaneousExitResolution::FirstInOrder,
                signal_invalidation_condition: None,
            },
            // Test-only values satisfy the shared envelope; portfolio research
            // does not define position sizing or hard execution risk limits.
            risk: strategy::CandidateRiskSettings {
                allocation_fraction: 0.1,
                maximum_position_notional_usd: 1_000.0,
                maximum_stop_risk_usd: 50.0,
            },
            provenance: None,
        };
        let configuration: strategy::StrategyConfiguration =
            serde_json::from_value(serde_json::to_value(configuration).unwrap()).unwrap();
        let mut market_data = strategy::CandidateMarketData::default();
        market_data.insert(
            "BTCUSDT",
            signal_timeframe,
            (0..51)
                .map(|index| strategy::ConfiguredCandle {
                    open_time_ms: index * bar_ms,
                    close_time_ms: (index + 1) * bar_ms,
                    open: 100.0,
                    high: if index == 50 { 102.0 } else { 100.0 },
                    low: 100.0,
                    close: if index == 50 { 101.0 } else { 100.0 },
                    volume: 1.0,
                })
                .collect(),
        );
        let evaluation = strategy::evaluate_candidate_entry(
            &configuration,
            "BTCUSDT",
            &market_data,
            51 * bar_ms,
        )
        .unwrap();
        assert!(evaluation.eligible);
        assert_eq!(evaluation.identity.candidate_id, "DAY001");
        assert_eq!(evaluation.timeframe, "1d");
        let mut signal =
            configured_candidate_entry_signal(
                &evaluation,
                "epoch:source-record",
                "portfolio-r3-test",
                true,
            )
                .unwrap()
                .unwrap();
        assert_eq!(signal.symbol, "BTC-USDT");
        assert_eq!(signal.direction, "bullish");
        assert_eq!(signal.timestamp, 51 * bar_ms);
        assert_eq!(
            signal.strategy_decision.as_ref().unwrap()["configured_candidate_evaluation"]["configured_symbol"],
            "BTCUSDT",
            "the exact research spelling stays in evidence while execution uses the runtime canonical symbol"
        );
        let source_bound_decision_id = signal_decision_id(&signal);
        signal.strategy_decision.as_mut().unwrap()["entry_cycle_id"] =
            serde_json::json!("later-autotrader-cycle");
        assert_eq!(
            signal_decision_id(&signal),
            source_bound_decision_id,
            "same frozen candidate and source candle retain one idempotent decision across cycles"
        );
        let mut refreshed_source_record = signal.clone();
        refreshed_source_record.strategy_decision.as_mut().unwrap()
            ["qepr_strict_entry_evidence"]["source_candle_identity"] =
            serde_json::json!("epoch:refreshed-record-for-same-completed-candle");
        assert_eq!(
            signal_decision_id(&refreshed_source_record),
            source_bound_decision_id,
            "a refreshed source record for the same completed candle must not create a second order identity"
        );
        let mut next_candle = signal.clone();
        next_candle.timestamp += bar_ms;
        next_candle.strategy_decision.as_mut().unwrap()
            ["configured_candidate_evaluation"]["signal_close_time_ms"] =
            serde_json::json!(next_candle.timestamp);
        assert_ne!(signal_decision_id(&next_candle), source_bound_decision_id);
        let mut next_revision = signal.clone();
        next_revision.strategy_decision.as_mut().unwrap()
            ["qepr_strict_entry_evidence"]["portfolio_revision_id"] =
            serde_json::json!("portfolio-r4-test");
        assert_ne!(signal_decision_id(&next_revision), source_bound_decision_id);
        assert_eq!(
            signal.strategy_decision.as_ref().unwrap()["candidate_configuration_identity"]["candidateId"],
            "DAY001"
        );
        assert_eq!(
            candidate_attributed_strategy_key(
                "qepr_candidate",
                candidate_configuration_identity_for_signal(&signal)
                    .unwrap()
                    .as_ref(),
            ),
            format!(
                "qepr_candidate::qepr:DAY001:v1:{}",
                evaluation.identity.content_hash
            )
        );

        let mut exit_market_data = strategy::CandidateMarketData::default();
        exit_market_data.insert(
            "BTCUSDT",
            signal_timeframe,
            (0..52)
                .map(|index| strategy::ConfiguredCandle {
                    open_time_ms: index * bar_ms,
                    close_time_ms: (index + 1) * bar_ms,
                    open: 100.0,
                    high: if index == 50 { 102.0 } else { 100.0 },
                    low: if index == 51 { 89.0 } else { 100.0 },
                    close: match index {
                        50 => 101.0,
                        51 => 90.0,
                        _ => 100.0,
                    },
                    volume: 1.0,
                })
                .collect(),
        );
        let exit = strategy::evaluate_candidate_exit(
            &configuration,
            &exit_market_data,
            &strategy::CandidatePositionSnapshot {
                identity: evaluation.identity.clone(),
                symbol: "BTCUSDT".into(),
                direction: strategy::TradeDirection::Long,
                // Test-only deterministic fill price; frozen research exits at
                // the next open after this completed-candle invalidation.
                entry_price: 100.0,
                entry_time_ms: 51 * bar_ms,
                entry_atr: None,
                held_bars: 1,
            },
            52 * bar_ms,
        )
        .unwrap()
        .unwrap();
        assert_eq!(exit.identity, evaluation.identity);
        assert_eq!(exit.component, strategy::ExitComponent::SignalInvalidation);
        assert_eq!(exit.reason, "signal_invalidated");
        assert_eq!(exit.trigger_price, 90.0);
    }

    #[test]
    fn configured_candidate_evaluation_rejects_inconsistent_eligibility() {
        let evaluation = strategy::CandidateEntryEvaluation {
            identity: strategy::CandidateConfigurationIdentity {
                candidate_id: "QEPR00270".into(),
                configuration_version: 3,
                content_hash: format!("sha256:{}", "a".repeat(64)),
            },
            symbol: "BTCUSDT".into(),
            timeframe: "1h".into(),
            direction: strategy::TradeDirection::Long,
            evaluated_at_ms: 7_300_000,
            signal_close_time_ms: 7_200_000,
            entry_conditions_met: false,
            regime_conditions_met: true,
            eligible: true,
            predicate_evidence: Vec::new(),
        };
        assert_eq!(
            configured_candidate_entry_signal(
                &evaluation,
                "epoch:source-record",
                "portfolio-r3-test",
                true,
            ),
            Err("invalid_configured_candidate_evaluation")
        );
    }

    fn test_signal(timestamp: u64) -> Signal {
        serde_json::from_value(serde_json::json!({
            "symbol": "BTC-USDT",
            "direction": "bullish",
            "strength": 0.8,
            "score": 0.7,
            "timestamp": timestamp,
            "stale": false,
            "strategy_candidate": true,
            "strategy": "live-momentum"
        }))
        .unwrap()
    }

    fn test_diagnostic(observed: usize) -> LatestEntryDiagnostic {
        LatestEntryDiagnostic {
            cycle_id: "diagnostic-test".into(),
            timestamp_ms: 1,
            timestamp_basis: EntryDiagnosticTimestampBasis::AutoTraderObservedAt,
            worker_event_ids: Vec::new(),
            candidate_decision_ids: Vec::new(),
            gate_counts: Vec::new(),
            candidate_gate_counts: Vec::new(),
            candidate_coverage: candidate_diagnostic_coverage(observed, 0),
            candidate_details: Vec::new(),
            outcome: EntryCycleOutcome::NoEligibleCandidates,
            raw_signal_count: observed,
            allowed_signal_count: observed,
            strategy_candidate_count: observed,
            fresh_directional_candidate_count: observed,
            stale_candidate_count: 0,
            non_directional_candidate_count: 0,
            position_blocked_candidate_count: 0,
            strategy_rejected_candidate_count: 0,
            evidence_present_candidate_count: 0,
            eligible_candidate_count: Some(observed),
            rejected_candidate_count: 0,
            selected_candidate_count: 0,
            order_attempt_count: 0,
            submitted_order_count: 0,
            fill_confirmed: false,
            primary_gate_id: None,
            primary_blocker: None,
            detail: String::new(),
        }
    }

    #[test]
    fn eligible_population_is_not_inferred_from_fresh_directional_count() {
        let mut diagnostic = test_diagnostic(1);
        diagnostic.eligible_candidate_count = None;

        let payload = serde_json::to_value(diagnostic).unwrap();
        assert_eq!(payload["freshDirectionalCandidateCount"], 1);
        assert!(payload["eligibleCandidateCount"].is_null());
        assert_eq!(payload["timestampBasis"], "auto_trader_observed_at");
    }

    #[test]
    fn entry_diagnostic_distinguishes_missing_candidates_from_gate_rejections() {
        assert!(matches!(
            candidate_cycle_blocker(0, 0, 0, 0),
            (EntryCycleOutcome::NoSignals, "signal_source")
        ));
        assert!(matches!(
            candidate_cycle_blocker(8, 0, 0, 0),
            (EntryCycleOutcome::NoEligibleCandidates, "candidate_filter")
        ));
        assert!(matches!(
            candidate_cycle_blocker(8, 2, 0, 0),
            (
                EntryCycleOutcome::NoFreshCandidates,
                "signal_freshness_or_direction"
            )
        ));
        assert!(matches!(
            candidate_cycle_blocker(8, 2, 2, 0),
            (
                EntryCycleOutcome::CandidatesRejected,
                "candidate_selection_gates"
            )
        ));
        assert!(matches!(
            candidate_cycle_blocker(8, 2, 0, 2),
            (EntryCycleOutcome::CandidatesRejected, "strategy_entry_gate")
        ));
    }

    #[test]
    fn gate_measurement_parser_preserves_observed_required_values_and_units() {
        let measurements = parse_reported_gate_measurements(
            "execution_blocked",
            "estimated impact 20 bps > 10 bps; lower 95% bound -0.120% requires > 0.000%",
        );
        assert_eq!(measurements.len(), 2);
        assert_eq!(measurements[0].observed, Some(20.0));
        assert_eq!(measurements[0].required, Some(10.0));
        assert_eq!(measurements[0].unit.as_deref(), Some("bps"));
        assert_eq!(measurements[1].observed, Some(-0.12));
        assert_eq!(measurements[1].required, Some(0.0));
        assert_eq!(measurements[1].unit.as_deref(), Some("%"));
    }

    #[test]
    fn strategy_rejection_report_emits_bounded_source_derived_funnel_diagnostic() {
        let mut signal = test_signal(1_000);
        signal.strategy_decision = Some(serde_json::json!({
            "live_worker_event_id": "worker-event-1",
            "learning_profile_id": "profile-1",
            "btc_gate_required": true,
            "btc_gate_passed": false,
            "btc_close": 60_458.01,
            "btc_sma": 72_088.27,
            "btc_window_days": 200,
            "strategy_walk_forward": {"sample_count": 16}
        }));
        let report = strategy::LiveStrategyDecisionReport {
            contract_version: strategy::LIVE_EVALUATION_CONTRACT_VERSION,
            event_id: "worker-event-1".into(),
            event_identity_version: 1,
            episode_id: "episode-1".into(),
            strategy: Strategy::LiveMomentum,
            symbol: signal.symbol.clone(),
            profile_id: "profile-1".into(),
            profile_version: 2,
            parameter_hash: "profile-1".into(),
            event_time_ms: 1_000,
            decision: strategy::LiveStrategyDecision::Reject,
            reason: None,
            walk_forward_evidence: None,
            structure_evidence: None,
            signal,
            dated_carry_scan: None,
            dated_carry_candidate: None,
            dated_carry_settlement: None,
        };

        let reason = "BTC trend gate not passed: close 60458.01 vs SMA200 72088.27";
        let diagnostic = strategy_rejection_entry_diagnostic(&report, reason);
        let payload = serde_json::to_value(diagnostic).unwrap();

        assert_eq!(payload["cycleId"], "strategy-worker-worker-event-1");
        assert_eq!(payload["timestampBasis"], "worker_event_time");
        assert_eq!(payload["outcome"], "candidates_rejected");
        assert_eq!(payload["primaryGateId"], "btc_trend_gate");
        assert_eq!(payload["rawSignalCount"], 1);
        assert_eq!(payload["allowedSignalCount"], 1);
        assert_eq!(payload["strategyRejectedCandidateCount"], 1);
        assert_eq!(payload["eligibleCandidateCount"], 0);
        assert_eq!(payload["candidateCoverage"]["state"], "unavailable");
        assert_eq!(
            payload["candidateCoverage"]["observed"],
            serde_json::Value::Null
        );
        assert_eq!(
            payload["candidateDetails"][0]["workerEventId"],
            "worker-event-1"
        );
        assert_eq!(
            payload["candidateDetails"][0]["workerEventTimestampMs"],
            1_000
        );
        assert_eq!(payload["candidateDetails"][0]["profileId"], "profile-1");
        assert_eq!(
            payload["candidateDetails"][0]["strictEligibility"],
            serde_json::Value::Null
        );
        assert_eq!(
            payload["candidateDetails"][0]["exploratoryEligibility"],
            serde_json::Value::Null
        );
        assert_eq!(
            payload["candidateDetails"][0]["observed"]["btc_close"],
            60_458.01
        );
        assert_eq!(
            payload["candidateDetails"][0]["required"]["btc_sma"],
            72_088.27
        );
        assert_eq!(
            payload["candidateDetails"][0]["measurements"][0]["status"],
            "failed"
        );
    }

    fn signal(strategy: &str) -> Signal {
        Signal {
            range_location: None,
            symbol: "ETH-USDT".into(),
            direction: "bullish".into(),
            strength: 1.0,
            timestamp: 10,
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

    #[test]
    fn exploratory_selection_records_the_downstream_skip_with_gate_context() {
        let mut candidate = signal("live-order-book");
        candidate.entry_gate = Some(serde_json::json!({
            "selection_mode": "exploratory",
            "checks": { "strength_pass": false }
        }));
        let result = skipped_for_signal(
            &candidate,
            "Waiting for a fresh subscribed local order book",
        );
        let audit =
            selected_signal_outcome_audit_payload(&candidate, &result, true, 11_000, 0.5, 0.8);

        assert_eq!(audit["stage"], "strategy_rejection");
        assert_eq!(audit["status"], "skipped");
        assert_eq!(
            audit["reason"],
            "Waiting for a fresh subscribed local order book"
        );
        assert_eq!(audit["exploratory"], true);
        assert_eq!(audit["entry_gate"]["checks"]["strength_pass"], false);
        assert_eq!(
            audit["decision_id"],
            "10|ETH-USDT|bullish|strategy:live-order-book|phase:final_entry|audit:11000"
        );
    }

    #[test]
    fn daily_execution_blocker_audit_preserves_selection_and_actual_order_path() {
        let mut candidate = signal("live-momentum");
        candidate.entry_gate = Some(serde_json::json!({
            "selection_mode": "daily_strategy",
            "exploratory": false,
            "checks": {
                "strategy_walk_forward_evidence_present": false,
                "cold_start_exploration_pass": false
            }
        }));
        let reason = "walk_forward_evidence unavailable during daily execution";

        let audit = daily_execution_blocker_audit_payload(
            &candidate,
            "live-momentum",
            reason,
            "skipped",
            11_000,
            0.5,
            0.8,
            false,
        );

        assert_eq!(audit["stage"], "strategy_rejection");
        assert_eq!(audit["status"], "rejected");
        assert_eq!(audit["exploratory"], false);
        assert_eq!(audit["actual_order_path_status"], "skipped");
        assert_eq!(
            audit["decision_id"],
            "10|ETH-USDT|bullish|strategy:live-momentum|phase:daily_execution|audit:11000"
        );
        assert_eq!(audit["entry_gate"]["selection_mode"], "daily_strategy");
        assert_eq!(audit["entry_gate"]["execution_result_status"], "skipped");
        assert_eq!(audit["entry_gate"]["rejection_reasons"][0], reason);
        assert_eq!(
            audit["execution_gate"]["gate_id"],
            "daily_strategy_execution"
        );
        assert_eq!(audit["execution_gate"]["result_status"], "skipped");
        assert_eq!(audit["execution_gate"]["order_submitted"], false);
        assert_eq!(audit["gate_path"][0]["stage"], "candidate_selection");
        assert_eq!(audit["gate_path"][0]["selection_mode"], "daily_strategy");
        assert_eq!(audit["gate_path"][0]["status"], "selected");
        assert_eq!(audit["gate_path"][1]["stage"], "execution");
        assert_eq!(audit["gate_path"][1]["status"], "blocked");
        assert_eq!(audit["gate_path"][1]["result_status"], "skipped");
        assert_eq!(audit["gate_path"][1]["reason"], reason);
    }

    #[test]
    fn strategy_rejection_audit_preserves_the_strategy_and_gate_reason() {
        let first = signal("live-order-book");
        let second = signal("live-trade-flow");
        let first_audit = strategy_rejection_audit_payload(
            &first,
            "live-order-book",
            "Strength 0.12 < 0.30",
            11_000,
            0.5,
            0.8,
            "live_worker",
        );
        let second_audit = strategy_rejection_audit_payload(
            &second,
            "live-trade-flow",
            "Directional flow imbalance was below threshold",
            11_000,
            0.5,
            0.8,
            "live_worker",
        );

        assert_eq!(first_audit["stage"], "strategy_rejection");
        assert_eq!(first_audit["status"], "rejected");
        assert_eq!(first_audit["reason"], "Strength 0.12 < 0.30");
        assert_eq!(
            first_audit["entry_gate"]["selection_mode"],
            "strategy_rejection"
        );
        assert_ne!(first_audit["decision_id"], second_audit["decision_id"]);
    }

    #[tokio::test]
    async fn rejected_strategy_candidate_reaches_the_persistence_queue() {
        let candidate = signal("live-order-book");
        let queue = AuditQueue::new(8, 64 * 1024);
        let result = enqueue_strategy_rejection_audit(
            &queue,
            &candidate,
            "live-order-book",
            "Directional order-book imbalance 0.12; requires at least 0.16",
            11_000,
            0.5,
            0.8,
            "live_worker",
        );

        assert_eq!(result, AuditEnqueueResult::Queued);
        let persisted = queue.recv().await;
        assert_eq!(persisted["stage"], "strategy_rejection");
        assert_eq!(persisted["status"], "rejected");
        assert_eq!(
            persisted["reason"],
            "Directional order-book imbalance 0.12; requires at least 0.16"
        );
        assert_eq!(queue.depth(), 0);
    }

    #[test]
    fn candidate_selection_blocker_reports_downstream_entry_gates() {
        let mut candidate = signal("trend-50-200");
        candidate.score = 0.28;
        candidate.strength = 0.16;
        let dashboard: Dashboard =
            serde_json::from_value(serde_json::json!({ "best": [] })).unwrap();
        let reason = candidate_selection_blocker_reason(
            &candidate,
            &dashboard,
            &BTreeMap::new(),
            0.5,
            10,
            "No tradeable bias",
        );
        assert!(reason.contains("strength"), "{reason}");
        assert!(reason.contains("score"), "{reason}");
    }

    #[test]
    fn daily_strategy_blocker_reports_the_failed_primary_rule() {
        let mut candidate = signal("trend-50-200");
        candidate.strategy_decision = Some(serde_json::json!({
            "observed_close": 90.0,
            "primary_level": 100.0,
            "secondary_level": 100.0,
            "primary_passed": false,
            "btc_gate_required": false,
            "btc_gate_passed": true
        }));
        let reason =
            strategy_entry_rejection_reason(&candidate, Strategy::Trend50200, &BTreeMap::new());
        assert!(reason.contains("primary strategy rule not met"), "{reason}");
    }

    #[test]
    fn batch_selects_one_highest_priority_strategy_candidate_per_symbol() {
        let signals = vec![
            signal("trend-50-200"),
            signal("donchian-55-btc200"),
            signal("live-momentum"),
        ];
        let candidates =
            daily_strategy_candidates(&signals.iter().collect::<Vec<_>>(), &Settings::default());
        let names = candidates
            .iter()
            .map(|item| item.strategy.as_deref().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["donchian-55-btc200"]);
    }

    #[test]
    fn rejected_and_unannotated_candidates_keep_selection_eligibility_unavailable() {
        let signal = test_signal(10);
        let mut diagnostic = test_diagnostic(1);
        diagnostic.eligible_candidate_count = None;
        update_entry_candidate_diagnostic(
            &mut diagnostic,
            &signal,
            "selection_rejected",
            Some("walk-forward evidence was insufficient"),
        );
        let candidate = serde_json::to_value(&diagnostic).unwrap()["candidateDetails"][0].clone();
        assert_eq!(candidate["selectionMode"], serde_json::Value::Null);
        assert_eq!(candidate["strictEligibility"], serde_json::Value::Null);
        assert_eq!(candidate["exploratoryEligibility"], serde_json::Value::Null);
        assert_eq!(diagnostic.eligible_candidate_count, None);
        assert_eq!(candidate["stage"], "selection_rejected");
    }

    #[test]
    fn production_selection_classifies_strict_and_explicit_exploration() {
        let strict_signal = test_signal(20);
        let mut strict = test_diagnostic(1);
        update_entry_candidate_diagnostic(&mut strict, &strict_signal, "selected", None);
        set_candidate_selection_classification(&mut strict, &strict_signal, "strict", true, false);
        let strict_candidate =
            serde_json::to_value(&strict).unwrap()["candidateDetails"][0].clone();
        assert_eq!(strict_candidate["selectionMode"], "strict");
        assert_eq!(strict_candidate["strictEligibility"], true);
        assert_eq!(strict_candidate["exploratoryEligibility"], false);

        // The signal has no walk-forward annotation. Its explicit production
        // selection result still classifies mode without implying evidence.
        let exploratory_signal = test_signal(21);
        let mut exploratory = test_diagnostic(1);
        update_entry_candidate_diagnostic(&mut exploratory, &exploratory_signal, "selected", None);
        set_candidate_selection_classification(
            &mut exploratory,
            &exploratory_signal,
            "exploratory",
            false,
            true,
        );
        let exploratory_candidate =
            serde_json::to_value(&exploratory).unwrap()["candidateDetails"][0].clone();
        assert_eq!(exploratory_candidate["selectionMode"], "exploratory");
        assert_eq!(exploratory_candidate["strictEligibility"], false);
        assert_eq!(exploratory_candidate["exploratoryEligibility"], true);
        assert_eq!(
            exploratory_candidate["evidenceContract"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn candidate_coverage_distinguishes_complete_bounded_and_unavailable() {
        let complete = candidate_diagnostic_coverage(0, 0);
        assert!(matches!(
            complete.state,
            CandidateDiagnosticCoverageState::Complete
        ));
        assert_eq!(complete.observed, Some(0));
        assert!(!complete.truncated);

        let bounded = candidate_diagnostic_coverage(129, 128);
        assert!(matches!(
            bounded.state,
            CandidateDiagnosticCoverageState::Bounded
        ));
        assert_eq!(bounded.retained, 128);
        assert_eq!(bounded.observed, Some(129));
        assert!(bounded.truncated);

        let unavailable = CandidateDiagnosticCoverage {
            state: CandidateDiagnosticCoverageState::Unavailable,
            retained: 0,
            observed: None,
            truncated: false,
        };
        let serialized = serde_json::to_value(unavailable).unwrap();
        assert_eq!(serialized["state"], "unavailable");
        assert!(serialized.get("observed").is_none());
    }

    #[test]
    fn candidate_details_retain_at_most_the_bounded_cycle_limit() {
        let mut diagnostic = test_diagnostic(MAX_CANDIDATE_DETAILS_PER_CYCLE + 1);
        for timestamp in 0..=MAX_CANDIDATE_DETAILS_PER_CYCLE as u64 {
            update_entry_candidate_diagnostic(
                &mut diagnostic,
                &test_signal(timestamp),
                "prepared_candidate",
                None,
            );
        }
        assert_eq!(
            diagnostic.candidate_details.len(),
            MAX_CANDIDATE_DETAILS_PER_CYCLE
        );
        assert_eq!(
            diagnostic.candidate_coverage.retained,
            MAX_CANDIDATE_DETAILS_PER_CYCLE
        );
        assert_eq!(
            diagnostic.candidate_coverage.observed,
            Some(MAX_CANDIDATE_DETAILS_PER_CYCLE + 1)
        );
        assert!(diagnostic.candidate_coverage.truncated);
        assert!(matches!(
            diagnostic.candidate_coverage.state,
            CandidateDiagnosticCoverageState::Bounded
        ));
    }
}
