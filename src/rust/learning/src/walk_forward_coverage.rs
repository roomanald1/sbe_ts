use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ProfileCohort {
    profile_id: String,
    profile_version: u64,
    symbol: String,
    strategy: String,
    source_profile_id: Option<String>,
    source_profile_version: Option<u64>,
    market_regime: Option<String>,
    direction: Option<String>,
    horizon_seconds: Option<u64>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct SourceOutcomeKey {
    source_insight_event_id: String,
    observed_at_ms: u64,
    evidence_group_id: Option<String>,
}

#[derive(Default)]
struct CohortRows {
    learning_rows: BTreeMap<SourceOutcomeKey, usize>,
    source_rows: BTreeMap<SourceOutcomeKey, usize>,
    source_outcome_ids: BTreeSet<String>,
    learning_event_ids: BTreeSet<String>,
    source_scope_valid: bool,
    identity_overflowed: bool,
    paired_rows: Vec<(String, Option<usize>, Option<String>, Option<String>)>,
}

/// Derive a bounded coverage census from the complete retained Scout source
/// responses and Learning's durable outcome/family ledgers. This is a
/// provenance report only; it does not upgrade walk-forward evidence or
/// enable selection. Cost coverage remains unavailable until Scout outcomes
/// carry exact itemized fee currency/schedule lineage.
pub(super) fn derive_walk_forward_source_coverage(
    state: &super::LearningState,
    replay: &Value,
    outcomes: &Value,
    searches: &Value,
) -> Value {
    const MAX_SCOPES: usize = 512;

    let source_history_complete = replay["coverage"]["sourceHistoryComplete"] == true
        && complete_history_response(outcomes)
        && complete_history_response(searches);
    let search_history_complete = complete_history_response(searches);
    let mut cohorts = BTreeMap::<ProfileCohort, CohortRows>::new();
    let mut unresolved_profile_rows = BTreeSet::<String>::new();
    let versions_by_profile = state
        .variants
        .values()
        .map(|variant| {
            (
                variant.profile.profile_id.clone(),
                (
                    variant.profile.version,
                    variant.profile.symbol.clone(),
                    variant.profile.strategy.clone(),
                ),
            )
        })
        .collect::<BTreeMap<_, _>>();

    for row in outcomes["outcomes"].as_array().into_iter().flatten() {
        let Some(profile_id) = row["profile_id"].as_str() else {
            continue;
        };
        let Some((profile_version, symbol, strategy_name)) = versions_by_profile.get(profile_id)
        else {
            continue;
        };
        if row["strategy"].as_str() != Some(strategy_name) || row["symbol"].as_str() != Some(symbol)
        {
            unresolved_profile_rows.insert(profile_id.to_owned());
            continue;
        }
        let Some(cohort) =
            source_cohort_from_row(row, profile_id, *profile_version, symbol, strategy_name)
        else {
            unresolved_profile_rows.insert(profile_id.to_owned());
            continue;
        };
        let Some(source_insight_event_id) = row["source_insight_event_id"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
        else {
            unresolved_profile_rows.insert(profile_id.to_owned());
            cohorts.entry(cohort).or_default();
            continue;
        };
        let Some(observed_at_ms) = row["evaluated_timestamp_ms"].as_u64() else {
            unresolved_profile_rows.insert(profile_id.to_owned());
            cohorts.entry(cohort).or_default();
            continue;
        };
        let rows = cohorts.entry(cohort).or_default();
        let key = SourceOutcomeKey {
            source_insight_event_id: source_insight_event_id.to_owned(),
            observed_at_ms,
            evidence_group_id: source_evidence_group_id(row),
        };
        if !add_bounded_count(&mut rows.source_rows, key, 8_192) {
            rows.identity_overflowed = true;
            unresolved_profile_rows.insert(profile_id.to_owned());
        }
        if let Some(outcome_id) = row["outcome_id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
        {
            if rows.source_outcome_ids.len() >= 8_192
                && !rows.source_outcome_ids.contains(outcome_id)
            {
                rows.identity_overflowed = true;
                unresolved_profile_rows.insert(profile_id.to_owned());
            } else {
                rows.source_outcome_ids.insert(outcome_id.to_owned());
            }
        } else {
            unresolved_profile_rows.insert(profile_id.to_owned());
        }
    }

    for variant in state.variants.values() {
        for outcome in variant
            .outcomes
            .iter()
            .filter(|outcome| outcome.source == super::LearningOutcomeSource::Scout)
        {
            let profile_id = &variant.profile.profile_id;
            let Some(cohort) = source_cohort_from_learning(variant, outcome) else {
                unresolved_profile_rows.insert(profile_id.clone());
                continue;
            };
            let rows = cohorts.entry(cohort).or_default();
            rows.source_scope_valid = true;
            let Some(source_insight_event_id) = outcome
                .source_insight_event_id
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            else {
                unresolved_profile_rows.insert(profile_id.clone());
                continue;
            };
            let key = SourceOutcomeKey {
                source_insight_event_id: source_insight_event_id.to_owned(),
                observed_at_ms: outcome.observed_at_ms,
                evidence_group_id: outcome.evidence_group_id.clone(),
            };
            if !add_bounded_count(&mut rows.learning_rows, key, 8_192) {
                rows.identity_overflowed = true;
                unresolved_profile_rows.insert(profile_id.clone());
            }
            if let Some(event_id) = outcome.source_event_id.as_deref() {
                if rows.learning_event_ids.len() >= 8_192
                    && !rows.learning_event_ids.contains(event_id)
                {
                    rows.identity_overflowed = true;
                    unresolved_profile_rows.insert(profile_id.clone());
                } else {
                    rows.learning_event_ids.insert(event_id.to_owned());
                }
            } else {
                unresolved_profile_rows.insert(profile_id.clone());
            }
            if outcome.paired_comparison && rows.paired_rows.len() < 8_192 {
                rows.paired_rows.push((
                    outcome.evidence_group_id.clone().unwrap_or_default(),
                    outcome.candidate_family_size,
                    outcome.candidate_family_id.clone(),
                    outcome.source_profile_id.clone(),
                ));
            } else if outcome.paired_comparison {
                rows.identity_overflowed = true;
                unresolved_profile_rows.insert(profile_id.clone());
            }
        }
    }

    let selected_profiles = selected_search_profiles(searches);
    let mut rows = cohorts
        .into_iter()
        .map(|(cohort, rows)| {
            let exact_source_join = rows.source_scope_valid
                && !rows.identity_overflowed
                && !rows.learning_rows.is_empty()
                && !rows.source_rows.is_empty()
                && rows.learning_rows == rows.source_rows
                && rows.source_rows.values().all(|count| *count == 1);
            let exact_scope = cohort.source_profile_id.is_some()
                && cohort.source_profile_version.is_some()
                && cohort.market_regime.is_some()
                && cohort.direction.is_some()
                && cohort.horizon_seconds.is_some();
            let profile_unresolved = unresolved_profile_rows.contains(&cohort.profile_id);
            let history_complete = source_history_complete
                && exact_scope
                && exact_source_join
                && !profile_unresolved;
            let search_complete = search_history_complete
                && exact_scope
                && !profile_unresolved
                && !rows.identity_overflowed
                && !rows.paired_rows.is_empty()
                && rows.paired_rows.iter().all(|(group, family_size, family_id, _)| {
                    !group.is_empty()
                        && selected_profiles.contains(&(group.clone(), cohort.profile_id.clone()))
                        && family_id.as_deref().zip(*family_size).is_some_and(
                            |(family_id, family_size)| {
                                family_census_complete(
                                    state,
                                    family_id,
                                    family_size,
                                    &cohort.profile_id,
                                )
                            },
                        )
                });
            // Scout markout records currently carry only gross/net marks and a
            // taker rate. They explicitly omit itemized realized fee currency,
            // schedule, and other execution costs, so they cannot certify a
            // complete cost population even when a summary flag is present.
            let cost_status = if rows.source_rows.is_empty() {
                "unknown"
            } else {
                "partial"
            };
            json!({
                "profileId": cohort.profile_id,
                "profileVersion": cohort.profile_version,
                "symbol": cohort.symbol,
                "strategy": cohort.strategy,
                "sourceProfileId": cohort.source_profile_id,
                "sourceProfileVersion": cohort.source_profile_version,
                "marketRegime": cohort.market_regime,
                "direction": cohort.direction,
                "horizonSeconds": cohort.horizon_seconds,
                "learningOutcomeCount": rows.learning_rows.values().sum::<usize>(),
                "sourceOutcomeCount": rows.source_rows.values().sum::<usize>(),
                "sourceIdentityTruncated": rows.identity_overflowed,
                "sourceOutcomeIdsSha256": canonical_digest(&rows.source_outcome_ids),
                "learningEventIdsSha256": canonical_digest(&rows.learning_event_ids),
                "historyCoverage": if history_complete { "complete" } else if rows.source_rows.is_empty() { "unknown" } else { "partial" },
                "costCoverage": cost_status,
                "searchFamilyCoverage": if search_complete { "complete" } else if rows.paired_rows.is_empty() { "unknown" } else { "partial" },
                "blockers": {
                    "sourceHistory": (!history_complete).then_some(if !source_history_complete { "worker_history_incomplete_or_unreported" } else if profile_unresolved { "profile_source_identity_incomplete" } else { "learning_and_source_outcomes_do_not_join_exactly" }),
                    "executionCosts": if rows.source_rows.is_empty() { Some("scout_outcomes_missing") } else { Some("itemized_fee_currency_schedule_and_execution_cost_lineage_unavailable") },
                    "searchFamily": (!search_complete).then_some(if !search_history_complete { "search_history_incomplete_or_unreported" } else { "candidate_group_or_family_census_incomplete" }),
                }
            })
        })
        .collect::<Vec<_>>();
    rows.sort_by(|left, right| {
        left["profileId"]
            .as_str()
            .cmp(&right["profileId"].as_str())
            .then_with(|| {
                left["marketRegime"]
                    .as_str()
                    .cmp(&right["marketRegime"].as_str())
            })
            .then_with(|| left["direction"].as_str().cmp(&right["direction"].as_str()))
            .then_with(|| {
                left["horizonSeconds"]
                    .as_u64()
                    .cmp(&right["horizonSeconds"].as_u64())
            })
    });
    let truncated = rows.len() > MAX_SCOPES;
    rows.truncate(MAX_SCOPES);
    json!({
        "schemaVersion": 1,
        "sourceRunId": replay["runId"],
        "sourceDatasetHash": replay["datasetHash"],
        "workerHistoryComplete": source_history_complete,
        "searchHistoryComplete": search_history_complete,
        "censusTruncated": truncated,
        "cohorts": rows,
    })
}

fn add_bounded_count(
    counts: &mut BTreeMap<SourceOutcomeKey, usize>,
    key: SourceOutcomeKey,
    maximum: usize,
) -> bool {
    if let Some(count) = counts.get_mut(&key) {
        *count = count.saturating_add(1);
        return true;
    }
    if counts.len() >= maximum {
        return false;
    }
    counts.insert(key, 1);
    true
}

fn complete_history_response(response: &Value) -> bool {
    let coverage = &response["coverage"];
    let returned = coverage["returnedRecords"].as_u64();
    let total = coverage["totalDurableRecords"].as_u64();
    let malformed = coverage["malformedRecords"].as_u64();
    coverage["complete"] == true
        && coverage["status"] == "complete"
        && !coverage["hasMore"].as_bool().unwrap_or(false)
        && returned
            .zip(total)
            .is_some_and(|(returned, total)| returned == total)
        && malformed == Some(0)
}

fn source_cohort_from_row(
    row: &Value,
    profile_id: &str,
    profile_version: u64,
    symbol: &str,
    strategy: &str,
) -> Option<ProfileCohort> {
    Some(ProfileCohort {
        profile_id: profile_id.to_owned(),
        profile_version,
        symbol: symbol.to_owned(),
        strategy: strategy.to_owned(),
        source_profile_id: row["source_profile_id"].as_str().map(str::to_owned),
        source_profile_version: row["source_profile_version"].as_u64(),
        market_regime: canonical_regime(row["market_regime"].as_str()),
        direction: exact_direction(
            row["learning_context"].as_str(),
            symbol,
            strategy,
            canonical_regime(row["market_regime"].as_str()).as_deref(),
        ),
        horizon_seconds: exact_horizon(row),
    })
}

fn source_cohort_from_learning(
    variant: &super::RegisteredProfile,
    outcome: &super::LearningOutcome,
) -> Option<ProfileCohort> {
    Some(ProfileCohort {
        profile_id: variant.profile.profile_id.clone(),
        profile_version: variant.profile.version,
        symbol: variant.profile.symbol.clone(),
        strategy: variant.profile.strategy.clone(),
        source_profile_id: outcome.source_profile_id.clone(),
        source_profile_version: outcome.source_profile_version,
        market_regime: canonical_regime(outcome.market_regime.as_deref()),
        direction: exact_direction(
            outcome.learning_context.as_deref(),
            &variant.profile.symbol,
            &variant.profile.strategy,
            canonical_regime(outcome.market_regime.as_deref()).as_deref(),
        ),
        horizon_seconds: outcome.horizon_seconds,
    })
}

fn canonical_regime(value: Option<&str>) -> Option<String> {
    value
        .filter(|value| matches!(*value, "range" | "trend" | "volatile" | "mixed"))
        .map(str::to_owned)
}

fn exact_direction(
    context: Option<&str>,
    symbol: &str,
    strategy: &str,
    regime: Option<&str>,
) -> Option<String> {
    context
        .zip(regime)
        .and_then(|(context, regime)| {
            super::profiles::scout_context_direction(context, symbol, strategy, regime)
        })
        .map(str::to_owned)
}

fn exact_horizon(row: &Value) -> Option<u64> {
    row["horizon_seconds"].as_u64().or_else(|| {
        row["exit_scenario"]
            .as_str()?
            .strip_prefix("horizon-")?
            .parse::<u64>()
            .ok()
    })
}

fn source_evidence_group_id(row: &Value) -> Option<String> {
    if row["evidence_group_source"] == "decision_id_fallback" {
        return None;
    }
    row["evidence_group_id"]
        .as_str()
        .or_else(|| row["sample_group_id"].as_str())
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

fn selected_search_profiles(searches: &Value) -> BTreeSet<(String, String)> {
    searches["searches"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|search| search["candidates"].as_array().into_iter().flatten())
        .filter(|candidate| {
            candidate["stage"] == "expanded" && candidate["selection_result"] == "selected"
        })
        .filter_map(|candidate| {
            let group = candidate["sample_group_id"]
                .as_str()
                .filter(|group| !group.trim().is_empty())?;
            let parameter_map = candidate["parameter_map"].as_object()?;
            let parameters = parameter_map
                .iter()
                .map(|(key, value)| Some((key.clone(), value.as_f64()?)))
                .collect::<Option<BTreeMap<_, _>>>()?;
            if parameters.is_empty() || parameters.values().any(|value| !value.is_finite()) {
                return None;
            }
            let mut dimensions = BTreeSet::<(String, String)>::new();
            collect_search_candidate_dimensions(&candidate["candidate"], &mut dimensions);
            if dimensions.len() != 1 {
                return None;
            }
            let (symbol, strategy_name) = dimensions.into_iter().next()?;
            let profile_id = strategy::profile_id(&symbol, &strategy_name, &parameters);
            Some((group.to_owned(), profile_id))
        })
        .collect()
}

fn collect_search_candidate_dimensions(
    candidate: &Value,
    dimensions: &mut BTreeSet<(String, String)>,
) {
    let mut add = |row: &Value| {
        if let (Some(symbol), Some(strategy_name)) = (
            row["symbol"]
                .as_str()
                .filter(|value| !value.trim().is_empty()),
            row["strategy"]
                .as_str()
                .filter(|value| !value.trim().is_empty()),
        ) {
            dimensions.insert((symbol.to_owned(), strategy_name.to_owned()));
        }
    };
    add(candidate);
    for audit in candidate["audit_plans"].as_array().into_iter().flatten() {
        add(audit);
    }
    for template in candidate["audit_templates"]
        .as_array()
        .into_iter()
        .flatten()
    {
        add(&template["base_audit"]);
    }
}

fn family_census_complete(
    state: &super::LearningState,
    family_id: &str,
    candidate_family_size: usize,
    profile_id: &str,
) -> bool {
    if candidate_family_size == 0 {
        return false;
    }
    let Some(history) = state.scout_promotion_look_history.get(family_id) else {
        return false;
    };
    if history.overflowed
        || history.family_hypothesis_count != Some(candidate_family_size)
        || history.candidate_hypotheses.len() != candidate_family_size
    {
        return false;
    }
    state.variants.values().any(|variant| {
        variant.profile.profile_id == profile_id
            && variant.outcomes.iter().any(|outcome| {
                outcome.candidate_family_id.as_deref() == Some(family_id)
                    && outcome.candidate_family_size == Some(candidate_family_size)
                    && outcome.paired_comparison
                    && !outcome.baseline_parameters.is_empty()
                    && !outcome.tested_parameter_keys.is_empty()
                    && serde_json::to_string(&(
                        &variant.profile.parameters,
                        &outcome.baseline_parameters,
                        &outcome.tested_parameter_keys,
                    ))
                    .ok()
                    .is_some_and(|signature| history.candidate_hypotheses.contains(&signature))
            })
    })
}

fn canonical_digest(values: &BTreeSet<String>) -> String {
    use sha2::Digest;
    let canonical = values.iter().cloned().collect::<Vec<_>>().join("\n");
    let digest = sha2::Sha256::digest(canonical.as_bytes());
    let encoded = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("sha256:{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (super::super::LearningState, Value, Value, Value, String) {
        let symbol = "BTC-USDT";
        let strategy = "live-momentum";
        let source_profile = BTreeMap::from([("minimum_momentum".to_owned(), 0.0)]);
        let candidate_profile = BTreeMap::from([("minimum_momentum".to_owned(), 0.001)]);
        let source_profile_id = strategy::profile_id(symbol, strategy, &source_profile);
        let source_profile_version = 4;
        let baseline_profile_id = source_profile_id.clone();
        let candidate_profile_id = strategy::profile_id(symbol, strategy, &candidate_profile);
        let family_id = format!("scout-promotion-family:v1:{source_profile_id}:minimum_momentum");
        let tested_keys = vec!["minimum_momentum".to_owned()];
        let baseline_signature =
            serde_json::to_string(&(&source_profile, &source_profile, &tested_keys)).unwrap();
        let candidate_signature =
            serde_json::to_string(&(&candidate_profile, &source_profile, &tested_keys)).unwrap();
        let mut state = super::super::LearningState::default();
        let parameter_spec = strategy::ParameterSpec {
            key: "minimum_momentum".into(),
            label: "Minimum momentum".into(),
            default: 0.0,
            min: 0.0,
            max: 0.001,
            step: 0.001,
            unit: "percent".into(),
            learning_direction: 1.0,
        };
        for (profile_id, profile_version, parameters) in [
            (baseline_profile_id.clone(), 0, source_profile.clone()),
            (candidate_profile_id.clone(), 1, candidate_profile.clone()),
        ] {
            let signature = if profile_id == baseline_profile_id {
                baseline_signature.clone()
            } else {
                candidate_signature.clone()
            };
            let outcome = super::super::LearningOutcome {
                observed_at_ms: 10_000,
                source_event_id: Some(format!("scout-feedback-{profile_version}")),
                source_insight_event_id: Some("insights-event-1".into()),
                source_profile_id: Some(source_profile_id.clone()),
                source_profile_version: Some(source_profile_version),
                net_return_percent: 0.25,
                evidence_group_id: Some("opportunity-1".into()),
                independence_block_id: Some(0),
                candidate_family_id: Some(family_id.clone()),
                candidate_family_size: Some(2),
                learning_context: Some("scout:v1:long:trend:BTC-USDT:live-momentum:trade".into()),
                market_regime: Some("trend".into()),
                horizon_seconds: Some(3_600),
                source: super::super::LearningOutcomeSource::Scout,
                realized_pnl_usd: None,
                paired_comparison: true,
                tested_parameter_keys: tested_keys.clone(),
                baseline_parameters: source_profile.clone(),
                lineage: None,
            };
            state.variants.insert(
                profile_id.clone(),
                super::super::RegisteredProfile {
                    profile: strategy::StrategyProfile {
                        profile_id,
                        version: profile_version,
                        symbol: symbol.into(),
                        strategy: strategy.into(),
                        parameters,
                        learning_samples: 0,
                        positive_samples: 0,
                        realized_pnl: 0.0,
                    },
                    specs: vec![parameter_spec.clone()],
                    samples: 1,
                    positive: 1,
                    realized_pnl: 0.0,
                    outcomes: vec![outcome],
                },
            );
            assert!(signature == baseline_signature || signature == candidate_signature);
        }
        state.scout_promotion_look_history.insert(
            family_id,
            super::super::ScoutPromotionLookHistory {
                look_count: 1,
                candidate_hypotheses: BTreeSet::from([baseline_signature, candidate_signature]),
                family_hypothesis_count: Some(2),
                last_look_block_id: Some(0),
                last_look_id: Some("look-1".into()),
                overflowed: false,
            },
        );

        let source_row = |role: &str, id: &str, profile_id: &str, comparison_role| {
            json!({
                "outcome_id": id,
                "decision_id": id,
                "source_insight_event_id": "insights-event-1",
                "source_profile_id": source_profile_id,
                "source_profile_version": source_profile_version,
                "scout_comparison_role": comparison_role,
                "scout_comparison_id": "comparison-1",
                "scout_comparison_ids": if comparison_role == "baseline" { json!(["comparison-1"]) } else { json!([]) },
                "symbol": symbol,
                "strategy": strategy,
                "profile_id": profile_id,
                "market_regime": "trend",
                "learning_context": "scout:v1:long:trend:BTC-USDT:live-momentum:trade",
                "horizon_seconds": 3_600,
                "exit_scenario": "horizon-3600",
                "signal_timestamp_ms": 1_000,
                "evaluated_timestamp_ms": 10_000,
                "sample_group_id": "opportunity-1",
                "evidence_group_id": "opportunity-1",
                "evidence_group_source": "sample_group_id",
                "net_return_percent": 0.25,
                "notional_usd": 100.0,
                "portfolio_weight": 1.0,
                "scout_parameter_family_id": "family-1",
                "scout_parameter_family_size": 2,
                "cost_breakdown": {
                    "coverageStatus": "partial",
                    "includesAllExecutionCosts": false,
                    "missingCostComponents": ["itemized_entry_fee", "itemized_exit_fee"]
                },
                "scout_parameter_key": "minimum_momentum",
                "scout_parameter_value": if comparison_role == "variant" { 0.001 } else { 0.0 },
                "scout_parameter_profile_symbol": symbol,
                "strategy_parameter_specs": [
                    {"key":"minimum_momentum", "label":"Minimum momentum", "default":0.0,"min":0.0,"max":0.001,"step":0.001,"unit":"percent","learning_direction":1.0}
                ],
                "role": role
            })
        };
        let outcomes = json!({
            "coverage": {"complete":true,"hasMore":false,"status":"complete","malformedRecords":0,"returnedRecords":2,"totalDurableRecords":2},
            "outcomes": [
                source_row("baseline", "baseline-outcome-1", &baseline_profile_id, "baseline"),
                source_row("variant", "candidate-outcome-1", &candidate_profile_id, "variant")
            ]
        });
        let searches = json!({
            "coverage": {"complete":true,"hasMore":false,"status":"complete","malformedRecords":0,"returnedRecords":1,"totalDurableRecords":1},
            "searches": [{"search_id":"search-1","candidates":[{
                "stage":"expanded", "selection_result":"selected", "sample_group_id":"opportunity-1",
                "parameter_map":{"minimum_momentum":0.001},
                "candidate":{"audit_plans":[{"symbol":symbol,"strategy":strategy}]}
            }]}]
        });
        let replay = crate::scout_replay::build_paired_return_stream(&outcomes, &searches);
        (state, replay, outcomes, searches, candidate_profile_id)
    }

    #[test]
    fn source_census_derives_history_and_search_from_exact_retained_lineage_only() {
        let (state, replay, outcomes, searches, candidate_profile_id) = fixture();
        let census = derive_walk_forward_source_coverage(&state, &replay, &outcomes, &searches);
        let candidate = census["cohorts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["profileId"] == candidate_profile_id)
            .unwrap();
        assert_eq!(candidate["historyCoverage"], "complete");
        assert_eq!(candidate["searchFamilyCoverage"], "complete");
        assert_eq!(candidate["costCoverage"], "partial");
        assert!(
            candidate["sourceOutcomeIdsSha256"]
                .as_str()
                .is_some_and(|digest| digest.starts_with("sha256:"))
        );
        assert_eq!(
            candidate["blockers"]["executionCosts"],
            "itemized_fee_currency_schedule_and_execution_cost_lineage_unavailable"
        );
    }

    #[test]
    fn source_census_keeps_incomplete_history_and_family_search_partial() {
        let (mut state, mut replay, mut outcomes, mut searches, candidate_profile_id) = fixture();
        outcomes["coverage"]["hasMore"] = json!(true);
        replay["coverage"]["sourceHistoryComplete"] = json!(false);
        searches["searches"][0]["candidates"] = json!([]);
        state
            .scout_promotion_look_history
            .values_mut()
            .for_each(|history| history.overflowed = true);

        let census = derive_walk_forward_source_coverage(&state, &replay, &outcomes, &searches);
        let candidate = census["cohorts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["profileId"] == candidate_profile_id)
            .unwrap();
        assert_eq!(candidate["historyCoverage"], "partial");
        assert_eq!(candidate["searchFamilyCoverage"], "partial");
        assert_eq!(candidate["costCoverage"], "partial");
    }

    #[test]
    fn source_insight_mismatch_blocks_complete_history_join() {
        let (state, _, mut outcomes, searches, candidate_profile_id) = fixture();
        outcomes["outcomes"][1]["source_insight_event_id"] = json!("different-insights-event");
        let replay = crate::scout_replay::build_paired_return_stream(&outcomes, &searches);
        let census = derive_walk_forward_source_coverage(&state, &replay, &outcomes, &searches);
        let candidate = census["cohorts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["profileId"] == candidate_profile_id)
            .unwrap();
        assert_eq!(candidate["historyCoverage"], "partial");
    }

    #[test]
    fn selected_search_group_for_another_profile_does_not_complete_search_coverage() {
        let (state, _, outcomes, mut searches, candidate_profile_id) = fixture();
        searches["searches"][0]["candidates"][0]["parameter_map"]["minimum_momentum"] = json!(0.0);
        let replay = crate::scout_replay::build_paired_return_stream(&outcomes, &searches);
        let census = derive_walk_forward_source_coverage(&state, &replay, &outcomes, &searches);
        let candidate = census["cohorts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["profileId"] == candidate_profile_id)
            .unwrap();
        assert_eq!(candidate["searchFamilyCoverage"], "partial");
    }

    #[test]
    fn missing_durable_record_counts_do_not_claim_complete_history() {
        let (state, replay, mut outcomes, searches, candidate_profile_id) = fixture();
        outcomes["coverage"]
            .as_object_mut()
            .unwrap()
            .remove("totalDurableRecords");
        let census = derive_walk_forward_source_coverage(&state, &replay, &outcomes, &searches);
        let candidate = census["cohorts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["profileId"] == candidate_profile_id)
            .unwrap();
        assert_eq!(candidate["historyCoverage"], "partial");
    }

    #[test]
    fn summary_cost_complete_flag_does_not_replace_fee_currency_schedule_lineage() {
        let (state, replay, mut outcomes, searches, candidate_profile_id) = fixture();
        for row in outcomes["outcomes"].as_array_mut().unwrap() {
            row["cost_breakdown"]["includesAllExecutionCosts"] = json!(true);
        }
        let census = derive_walk_forward_source_coverage(&state, &replay, &outcomes, &searches);
        let candidate = census["cohorts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["profileId"] == candidate_profile_id)
            .unwrap();
        assert_eq!(candidate["costCoverage"], "partial");
        assert_eq!(
            candidate["blockers"]["executionCosts"],
            "itemized_fee_currency_schedule_and_execution_cost_lineage_unavailable"
        );
    }
}
