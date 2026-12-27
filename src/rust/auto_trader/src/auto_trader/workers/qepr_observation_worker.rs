#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct QeprObservationRegistration {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    configuration: strategy::core::StrategyConfiguration,
    registered_at_ms: u64,
    research_source: String,
    research_reference_trade_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct QeprObservationRecord {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    symbol: String,
    timeframe: String,
    evaluated_at_ms: u64,
    signal_close_time_ms: u64,
    entry_conditions_met: bool,
    regime_conditions_met: bool,
    eligible: bool,
    source_candle_identity: String,
    #[serde(default)]
    evidence_schema_version: u16,
    #[serde(default)]
    gate_evidence: Vec<QeprGateEvidence>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct QeprGateEvidence {
    gate_id: String,
    configured_expression: serde_json::Value,
    observed_value: Option<serde_json::Value>,
    outcome: String,
    numeric_measurements_recorded: bool,
    predicate_results: Vec<QeprPredicateEvidence>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct QeprPredicateEvidence {
    predicate_id: String,
    component: strategy::core::StrategyComponent,
    predicate: strategy::core::ComponentPredicate,
    configured_parameters: BTreeMap<String, strategy::core::ComponentParameter>,
    observed_value: Option<bool>,
    outcome: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct QeprObservationBlocker {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    stage: String,
    reason_code: String,
    explanation: String,
    observed_at_ms: u64,
}

const QEPR_OBSERVATION_RESEARCH_SOURCE: &str =
    "qepr-final-portfolio-selection-v1; retrospective selection, not paper/live authorization";
const QEPR_REFERENCE_TRADES_SHA256: &str =
    "d44b363e4c1583d88100fbecc992eaaf17b15de4ae5127e9d33d734e3a79fdc6";
const QEPR_GATE_EVIDENCE_MAX_BYTES: usize = 16_384;

/// Only the 20 fixture-backed candidates whose existing parity evidence is
/// complete are registered for read-only observation. DE005/DE008/DE010 and
/// the three native-metadata candidates are intentionally absent.
const QEPR_OBSERVATION_FIXTURES: [(&str, &str); 20] = [
    (
        "DAY001",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/day001.json"),
    ),
    (
        "DAY004",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/day004.json"),
    ),
    (
        "DAY005",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/day005.json"),
    ),
    (
        "DAY009",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/day009.json"),
    ),
    (
        "DAY010",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/day010.json"),
    ),
    (
        "DE001",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/de001.json"),
    ),
    (
        "DE011",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/de011.json"),
    ),
    (
        "DE017",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/de017.json"),
    ),
    (
        "MR001",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mr001.json"),
    ),
    (
        "MR003",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mr003.json"),
    ),
    (
        "MR004",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mr004.json"),
    ),
    (
        "MR010",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mr010.json"),
    ),
    (
        "MR011",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mr011.json"),
    ),
    (
        "MR012",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mr012.json"),
    ),
    (
        "MR021",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mr021.json"),
    ),
    (
        "MR026",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mr026.json"),
    ),
    (
        "MT001",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mt001.json"),
    ),
    (
        "MT002",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mt002.json"),
    ),
    (
        "MT006",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mt006.json"),
    ),
    (
        "MT007",
        include_str!("../../../../strategy/tests/fixtures/qepr_v1/configurations/mt007.json"),
    ),
];

fn qepr_observation_identity_key(identity: &strategy::CandidateConfigurationIdentity) -> String {
    format!(
        "{}:v{}:{}",
        identity.candidate_id, identity.configuration_version, identity.content_hash
    )
}

fn qepr_observation_record_key(
    identity: &strategy::CandidateConfigurationIdentity,
    symbol: &str,
    timeframe: &str,
) -> String {
    format!(
        "{}|{}|{}|{}",
        qepr_observation_identity_key(identity),
        symbol,
        timeframe,
        "latest"
    )
}

fn bounded_error_chain(error: &anyhow::Error) -> String {
    let detail = error
        .chain()
        .take(6)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ");
    detail.chars().take(1_024).collect()
}

fn seed_qepr_observation_registry(
    settings: &mut Settings,
    registered_at_ms: u64,
) -> anyhow::Result<usize> {
    let mut inserted = 0;
    for (expected_id, raw) in QEPR_OBSERVATION_FIXTURES {
        let configuration: strategy::core::StrategyConfiguration = serde_json::from_str(raw)
            .map_err(|error| {
                anyhow::anyhow!("invalid embedded QEPR observation fixture {expected_id}: {error}")
            })?;
        anyhow::ensure!(
            configuration.candidate_id == expected_id && configuration.configuration_version > 0,
            "QEPR observation fixture identity mismatch for {expected_id}"
        );
        let identity = strategy::CandidateConfigurationIdentity {
            candidate_id: configuration.candidate_id.clone(),
            configuration_version: configuration.configuration_version,
            content_hash: configuration.content_hash()?,
        };
        let key = qepr_observation_identity_key(&identity);
        let conflicting_id_exists = settings
            .qepr_observation_registry
            .values()
            .any(|existing| existing.candidate_configuration_identity.candidate_id == expected_id);
        if conflicting_id_exists || settings.qepr_observation_registry.contains_key(&key) {
            continue;
        }
        settings.qepr_observation_registry.insert(
            key,
            QeprObservationRegistration {
                candidate_configuration_identity: identity,
                configuration,
                registered_at_ms,
                research_source: QEPR_OBSERVATION_RESEARCH_SOURCE.to_owned(),
                research_reference_trade_sha256: QEPR_REFERENCE_TRADES_SHA256.to_owned(),
            },
        );
        inserted += 1;
    }
    Ok(inserted)
}

fn start_qepr_observation_worker(state: &AutoTraderState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if let Err(error) = evaluate_qepr_observation_candidates(&state, state.now_ms()).await {
                crate::service_log!(
                    "WARN",
                    "QEPR observation-only evaluation pass did not complete: {error:#}"
                );
            }
        }
    });
}

async fn evaluate_qepr_observation_candidates(
    state: &AutoTraderState,
    evaluation_time_ms: u64,
) -> anyhow::Result<()> {
    let registrations = {
        let settings = state.settings.lock().await;
        settings
            .qepr_observation_registry
            .values()
            .cloned()
            .collect::<Vec<_>>()
    };
    if registrations.is_empty() {
        return Ok(());
    }

    let mut symbols_by_timeframe = BTreeMap::<String, BTreeSet<String>>::new();
    for registration in &registrations {
        for symbol in registration
            .configuration
            .market
            .symbols
            .iter()
            .chain(registration.configuration.market.reference_markets.iter())
        {
            if strategy::canonical_autotrader_symbol(symbol).is_some() {
                symbols_by_timeframe
                    .entry(registration.configuration.market.signal_timeframe.clone())
                    .or_default()
                    .insert(symbol.clone());
            }
        }
        let mut required_timeframes = BTreeSet::new();
        configured_condition_timeframes(
            &registration.configuration.entry,
            &mut required_timeframes,
        );
        if let Some(regime) = &registration.configuration.regime {
            configured_condition_timeframes(regime, &mut required_timeframes);
        }
        for timeframe in required_timeframes {
            for symbol in registration
                .configuration
                .market
                .symbols
                .iter()
                .chain(registration.configuration.market.reference_markets.iter())
            {
                if strategy::canonical_autotrader_symbol(symbol).is_some() {
                    symbols_by_timeframe
                        .entry(timeframe.clone())
                        .or_default()
                        .insert(symbol.clone());
                }
            }
        }
    }

    let mut market_data = strategy::CandidateMarketData::default();
    let mut source_series_by_timeframe = BTreeMap::new();
    let mut fetch_errors = BTreeMap::new();
    for (timeframe, symbols) in symbols_by_timeframe {
        let symbols = symbols.into_iter().collect::<Vec<_>>();
        match crate::service_rpc::insights_configured_candidate_candle_series(
            &symbols,
            &timeframe,
            1_000,
            evaluation_time_ms,
        )
        .await
        {
            Ok(series) => {
                for item in &series {
                    market_data.insert(
                        item.symbol.clone(),
                        item.timeframe.clone(),
                        item.candles.clone(),
                    );
                }
                source_series_by_timeframe.insert(timeframe, series);
            }
            Err(error) => {
                fetch_errors.insert(timeframe, bounded_error_chain(&error));
            }
        }
    }

    let mut new_records = Vec::new();
    let mut blockers = Vec::new();
    for registration in registrations {
        let identity = registration.candidate_configuration_identity;
        let configuration = registration.configuration;
        let identity_key = qepr_observation_identity_key(&identity);
        let content_hash_matches = configuration
            .content_hash()
            .is_ok_and(|hash| hash == identity.content_hash);
        if configuration.candidate_id != identity.candidate_id || !content_hash_matches {
            blockers.push((
                identity_key,
                QeprObservationBlocker {
                    candidate_configuration_identity: identity,
                    stage: "configuration_identity".to_owned(),
                    reason_code: "configuration_hash_mismatch".to_owned(),
                    explanation: "Embedded observation configuration no longer matches its canonical identity hash.".to_owned(),
                    observed_at_ms: evaluation_time_ms,
                },
            ));
            continue;
        }
        let timeframe = configuration.market.signal_timeframe.clone();
        let Some(series) = source_series_by_timeframe.get(&timeframe) else {
            blockers.push((
                identity_key,
                QeprObservationBlocker {
                    candidate_configuration_identity: identity,
                    stage: "insights_market_data".to_owned(),
                    reason_code: "market_data_unavailable".to_owned(),
                    explanation: fetch_errors.get(&timeframe).cloned().unwrap_or_else(|| {
                        format!("Insights supplied no completed-candle response for {timeframe}.")
                    }),
                    observed_at_ms: evaluation_time_ms,
                },
            ));
            continue;
        };
        for symbol in &configuration.market.symbols {
            let Some(source_series) = series.iter().find(|item| item.symbol == *symbol) else {
                blockers.push((
                    identity_key.clone(),
                    QeprObservationBlocker {
                        candidate_configuration_identity: identity.clone(),
                        stage: "insights_market_data".to_owned(),
                        reason_code: "symbol_series_missing".to_owned(),
                        explanation: format!(
                            "Insights omitted the configured {symbol} {timeframe} candle series."
                        ),
                        observed_at_ms: evaluation_time_ms,
                    },
                ));
                continue;
            };
            let (Some(latest_candle), Some(latest_record_id)) = (
                source_series.candles.last(),
                source_series.source_record_ids.last(),
            ) else {
                blockers.push((
                    identity_key.clone(),
                    QeprObservationBlocker {
                        candidate_configuration_identity: identity.clone(),
                        stage: "insights_market_data".to_owned(),
                        reason_code: "completed_candle_missing".to_owned(),
                        explanation: format!(
                            "Insights returned no completed {symbol} {timeframe} candle."
                        ),
                        observed_at_ms: evaluation_time_ms,
                    },
                ));
                continue;
            };
            let evaluation = match strategy::evaluate_candidate_entry(
                &configuration,
                symbol,
                &market_data,
                evaluation_time_ms,
            ) {
                Ok(evaluation) => evaluation,
                Err(error) => {
                    blockers.push((
                        identity_key.clone(),
                        QeprObservationBlocker {
                            candidate_configuration_identity: identity.clone(),
                            stage: "configured_evaluator".to_owned(),
                            reason_code: "evaluation_input_unavailable".to_owned(),
                            explanation: format!(
                                "Configured evaluator did not produce an observation: {error:?}"
                            ),
                            observed_at_ms: evaluation_time_ms,
                        },
                    ));
                    continue;
                }
            };
            if latest_candle.close_time_ms != evaluation.signal_close_time_ms {
                continue;
            }
            let references_causally_aligned =
                configuration
                    .market
                    .reference_markets
                    .iter()
                    .all(|reference_symbol| {
                        series
                            .iter()
                            .find(|item| item.symbol == *reference_symbol)
                            .and_then(|item| item.candles.last())
                            .is_some_and(|reference_candle| {
                                reference_candle.close_time_ms == evaluation.signal_close_time_ms
                                    && reference_candle.close_time_ms <= evaluation_time_ms
                            })
                    });
            if !references_causally_aligned {
                blockers.push((
                    identity_key.clone(),
                    QeprObservationBlocker {
                        candidate_configuration_identity: identity.clone(),
                        stage: "insights_market_data_alignment".to_owned(),
                        reason_code: "reference_candle_not_aligned".to_owned(),
                        explanation: "Configured reference markets do not share the evaluated completed-candle close time.".to_owned(),
                        observed_at_ms: evaluation_time_ms,
                    },
                ));
                continue;
            }
            let source_candle_identity =
                format!("{}:{}", source_series.source_epoch, latest_record_id);
            let entry_expression = serde_json::to_value(&configuration.entry)?;
            let regime_expression = configuration
                .regime
                .as_ref()
                .map(serde_json::to_value)
                .transpose()?
                .unwrap_or(serde_json::Value::Null);
            let evidence_size = serde_json::to_vec(&entry_expression)?.len()
                + serde_json::to_vec(&regime_expression)?.len()
                + serde_json::to_vec(&evaluation.predicate_evidence)?.len();
            if evidence_size > QEPR_GATE_EVIDENCE_MAX_BYTES {
                blockers.push((
                    identity_key.clone(),
                    QeprObservationBlocker {
                        candidate_configuration_identity: identity.clone(),
                        stage: "evidence_persistence".to_owned(),
                        reason_code: "predicate_evidence_limit_exceeded".to_owned(),
                        explanation: format!(
                            "Configured predicate evidence is {evidence_size} bytes, above the {QEPR_GATE_EVIDENCE_MAX_BYTES}-byte observation limit."
                        ),
                        observed_at_ms: evaluation_time_ms,
                    },
                ));
                continue;
            }
            new_records.push((
                qepr_observation_record_key(&identity, symbol, &timeframe),
                identity.clone(),
                QeprObservationRecord {
                    candidate_configuration_identity: identity.clone(),
                    symbol: symbol.clone(),
                    timeframe: timeframe.clone(),
                    evaluated_at_ms: evaluation.evaluated_at_ms,
                    signal_close_time_ms: evaluation.signal_close_time_ms,
                    entry_conditions_met: evaluation.entry_conditions_met,
                    regime_conditions_met: evaluation.regime_conditions_met,
                    eligible: evaluation.eligible,
                    source_candle_identity,
                    evidence_schema_version: 1,
                    gate_evidence: vec![
                        QeprGateEvidence {
                            gate_id: "entry_conditions".to_owned(),
                            configured_expression: entry_expression,
                            observed_value: Some(serde_json::Value::Bool(
                                evaluation.entry_conditions_met,
                            )),
                            outcome: if evaluation.entry_conditions_met {
                                "pass".to_owned()
                            } else {
                                "fail".to_owned()
                            },
                            // The evaluator contract currently exposes the
                            // leaf predicate result and configured parameters,
                            // but not underlying numeric indicator values.
                            // Keep that gap explicit rather than reconstructing
                            // values from a possibly different candle window.
                            numeric_measurements_recorded: false,
                            predicate_results: evaluation
                                .predicate_evidence
                                .iter()
                                .filter(|predicate| predicate.predicate_id.starts_with("entry:"))
                                .map(|predicate| QeprPredicateEvidence {
                                    predicate_id: predicate.predicate_id.clone(),
                                    component: predicate.component,
                                    predicate: predicate.predicate,
                                    configured_parameters: predicate.parameters.clone(),
                                    observed_value: predicate.observed_value,
                                    outcome: predicate.outcome.to_owned(),
                                })
                                .collect(),
                        },
                        QeprGateEvidence {
                            gate_id: "regime_conditions".to_owned(),
                            configured_expression: regime_expression,
                            observed_value: Some(serde_json::Value::Bool(
                                evaluation.regime_conditions_met,
                            )),
                            outcome: if evaluation.regime_conditions_met {
                                "pass".to_owned()
                            } else {
                                "fail".to_owned()
                            },
                            numeric_measurements_recorded: false,
                            predicate_results: evaluation
                                .predicate_evidence
                                .iter()
                                .filter(|predicate| predicate.predicate_id.starts_with("regime:"))
                                .map(|predicate| QeprPredicateEvidence {
                                    predicate_id: predicate.predicate_id.clone(),
                                    component: predicate.component,
                                    predicate: predicate.predicate,
                                    configured_parameters: predicate.parameters.clone(),
                                    observed_value: predicate.observed_value,
                                    outcome: predicate.outcome.to_owned(),
                                })
                                .collect(),
                        },
                    ],
                },
            ));
        }
    }

    let mut settings = state.settings.lock().await;
    let mut changed = false;
    let current_blocked_keys = blockers
        .iter()
        .map(|(key, _)| key.clone())
        .collect::<BTreeSet<_>>();
    for (key, blocker) in blockers {
        if settings.qepr_observation_blockers.get(&key) != Some(&blocker) {
            settings.qepr_observation_blockers.insert(key, blocker);
            changed = true;
        }
    }
    for (key, identity, record) in new_records {
        let identity_key = qepr_observation_identity_key(&identity);
        if !current_blocked_keys.contains(&identity_key)
            && settings
                .qepr_observation_blockers
                .remove(&identity_key)
                .is_some()
        {
            changed = true;
        }
        if settings
            .qepr_observation_records
            .get(&key)
            .is_some_and(|previous| {
                previous.source_candle_identity == record.source_candle_identity
                    || previous.signal_close_time_ms > record.signal_close_time_ms
            })
        {
            continue;
        }
        settings
            .qepr_observation_evaluation_counts
            .entry(identity_key)
            .and_modify(|count| *count = count.saturating_add(1))
            .or_insert(1);
        settings.qepr_observation_records.insert(key, record);
        changed = true;
    }
    if settings.qepr_observation_records.len() > 5_000 {
        let mut records = settings
            .qepr_observation_records
            .iter()
            .map(|(key, record)| (key.clone(), record.evaluated_at_ms))
            .collect::<Vec<_>>();
        records.sort_by_key(|(_, evaluated_at_ms)| *evaluated_at_ms);
        for (key, _) in records
            .into_iter()
            .take(settings.qepr_observation_records.len() - 5_000)
        {
            settings.qepr_observation_records.remove(&key);
        }
        changed = true;
    }
    if changed {
        request_settings_persist(state).map_err(|(_, message)| anyhow::anyhow!(message))?;
        drop(settings);
        persist_settings_snapshot_durable(state)
            .await
            .map_err(|(_, message)| anyhow::anyhow!(message))?;
    }
    Ok(())
}

#[cfg(test)]
mod qepr_observation_registry_tests {
    use super::*;

    #[test]
    fn seeds_only_the_twenty_parity_validated_fixture_identities() {
        let mut settings = Settings::default();
        assert_eq!(
            seed_qepr_observation_registry(&mut settings, 123).unwrap(),
            20
        );
        let ids = settings
            .qepr_observation_registry
            .values()
            .map(|registration| {
                registration
                    .candidate_configuration_identity
                    .candidate_id
                    .clone()
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(ids.len(), 20);
        let unsupported_symbols = settings
            .qepr_observation_registry
            .values()
            .flat_map(|registration| {
                registration
                    .configuration
                    .market
                    .symbols
                    .iter()
                    .filter(|symbol| strategy::canonical_autotrader_symbol(symbol).is_none())
                    .map(move |symbol| {
                        (
                            registration
                                .candidate_configuration_identity
                                .candidate_id
                                .clone(),
                            symbol.clone(),
                        )
                    })
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            unsupported_symbols,
            BTreeSet::from([
                ("DAY010".to_owned(), "BCHUSDT".to_owned()),
                ("DAY010".to_owned(), "DOTUSDT".to_owned()),
                ("DAY010".to_owned(), "ETCUSDT".to_owned()),
                ("DAY010".to_owned(), "FILUSDT".to_owned()),
                ("DAY010".to_owned(), "XLMUSDT".to_owned()),
            ])
        );
        for blocked in [
            "DE005",
            "DE008",
            "DE010",
            "QEPR00270",
            "QEPR00459",
            "QEPR00743",
        ] {
            assert!(!ids.contains(blocked));
        }
        assert_eq!(
            seed_qepr_observation_registry(&mut settings, 456).unwrap(),
            0
        );
    }

    #[test]
    fn observation_registry_identity_hashes_match_embedded_fixtures() {
        let mut settings = Settings::default();
        seed_qepr_observation_registry(&mut settings, 123).unwrap();
        assert!(settings
            .qepr_observation_registry
            .values()
            .all(|registration| {
                registration.configuration.content_hash().is_ok_and(|hash| {
                    hash == registration.candidate_configuration_identity.content_hash
                })
            }));
        let selected = settings
            .qepr_observation_registry
            .values()
            .next()
            .unwrap()
            .candidate_configuration_identity
            .clone();
        assert!(frozen_qepr_candidate_is_registered(&settings, &selected));
        let mut changed_hash = selected;
        changed_hash.content_hash = format!("sha256:{}", "f".repeat(64));
        assert!(!frozen_qepr_candidate_is_registered(
            &settings,
            &changed_hash
        ));
    }
}
