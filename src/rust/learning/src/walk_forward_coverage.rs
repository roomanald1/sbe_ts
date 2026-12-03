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
    source_cost_rows: BTreeMap<SourceOutcomeKey, bool>,
    complete_cost_source_ids: BTreeSet<String>,
    learning_event_ids: BTreeSet<String>,
    source_scope_valid: bool,
    identity_overflowed: bool,
    paired_rows: Vec<(String, Option<usize>, Option<String>, Option<String>)>,
    invalid_horizon_scope_rows: usize,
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

    let outcomes_history_complete = complete_history_response(outcomes);
    let searches_history_complete = complete_history_response(searches);
    let outcomes_lineage_complete = complete_source_history_lineage(outcomes);
    let searches_lineage_complete = complete_source_history_lineage(searches);
    let source_history_complete = replay["coverage"]["sourceHistoryComplete"] == true
        && outcomes_history_complete
        && searches_history_complete
        && outcomes_lineage_complete
        && searches_lineage_complete;
    let search_history_complete = searches_history_complete && searches_lineage_complete;
    let source_history_start_ms = replay["coverage"]["sourceHistoryStartAtMs"].as_u64();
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
        if source_history_start_ms.is_some_and(|start| {
            row["signal_timestamp_ms"]
                .as_u64()
                .is_none_or(|timestamp| timestamp < start)
                || row["evaluated_timestamp_ms"]
                    .as_u64()
                    .is_none_or(|timestamp| timestamp < start)
        }) {
            continue;
        }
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
        let valid_horizon_scope = match cohort.horizon_seconds {
            Some(horizon) => {
                row["horizon_seconds"].as_u64() == Some(horizon)
                    && row["exit_scenario"] == format!("horizon-{horizon}")
            }
            None => row["exit_scenario"] == "strategy" && row["horizon_seconds"].is_null(),
        };
        let rows = cohorts.entry(cohort).or_default();
        if !valid_horizon_scope {
            rows.invalid_horizon_scope_rows = rows.invalid_horizon_scope_rows.saturating_add(1);
        }
        let key = SourceOutcomeKey {
            source_insight_event_id: source_insight_event_id.to_owned(),
            observed_at_ms,
            evidence_group_id: source_evidence_group_id(row),
        };
        if !add_bounded_count(&mut rows.source_rows, key.clone(), 8_192) {
            rows.identity_overflowed = true;
            unresolved_profile_rows.insert(profile_id.to_owned());
        }
        let cost_complete = complete_modeled_scout_cost(row);
        rows.source_cost_rows
            .entry(key)
            .and_modify(|complete| *complete &= cost_complete)
            .or_insert(cost_complete);
        if cost_complete {
            for source_id in modeled_cost_source_ids(row) {
                if rows.complete_cost_source_ids.len() >= 8_192
                    && !rows.complete_cost_source_ids.contains(&source_id)
                {
                    rows.identity_overflowed = true;
                    unresolved_profile_rows.insert(profile_id.to_owned());
                } else {
                    rows.complete_cost_source_ids.insert(source_id);
                }
            }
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
            if source_history_start_ms.is_some_and(|start| outcome.observed_at_ms < start) {
                continue;
            }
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

    let selected_profiles = selected_search_profiles(searches, source_history_start_ms);
    let mut rows = cohorts
        .into_iter()
        .map(|(cohort, rows)| {
            let exact_source_join = rows.source_scope_valid
                && !rows.identity_overflowed
                && !rows.learning_rows.is_empty()
                && !rows.source_rows.is_empty()
                && rows.learning_rows == rows.source_rows
                && rows.source_rows.values().all(|count| *count == 1);
            let exact_horizon_scope = !rows.source_rows.is_empty()
                && rows.invalid_horizon_scope_rows == 0;
            let exact_scope = cohort.source_profile_id.is_some()
                && cohort.source_profile_version.is_some()
                && cohort.market_regime.is_some()
                && cohort.direction.is_some()
                && exact_horizon_scope;
            let profile_unresolved = unresolved_profile_rows.contains(&cohort.profile_id);
            let history_complete = source_history_complete
                && exact_scope
                && exact_source_join
                && !profile_unresolved;
            let mut search_complete = search_history_complete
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
            let search_evidence = selected_search_evidence(
                searches,
                &cohort,
                &rows,
                source_history_start_ms,
                &selected_profiles,
            );
            search_complete &= search_evidence["status"] == "complete";
            let complete_cost_rows = rows
                .source_cost_rows
                .values()
                .filter(|complete| **complete)
                .count();
            let cost_status = if rows.source_rows.is_empty() {
                "unknown"
            } else if rows.source_cost_rows.len() == rows.source_rows.len()
                && complete_cost_rows == rows.source_rows.len()
            {
                "complete"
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
                "horizonScope": if cohort.horizon_seconds.is_some() { "fixed_seconds" } else if exact_horizon_scope { "strategy_exit_unconditioned" } else { "unknown" },
                "historyStartAtMs": source_history_start_ms,
                "learningOutcomeCount": rows.learning_rows.values().sum::<usize>(),
                "sourceOutcomeCount": rows.source_rows.values().sum::<usize>(),
                "sourceIdentityTruncated": rows.identity_overflowed,
                "sourceOutcomeIds": rows.source_outcome_ids.iter().cloned().collect::<Vec<_>>(),
                "sourceOutcomeIdsSha256": canonical_digest(&rows.source_outcome_ids),
                "completeCostSourceEventCount": complete_cost_rows,
                "costEvidenceSourceIds": rows.complete_cost_source_ids.iter().cloned().collect::<Vec<_>>(),
                "costEvidenceSourceIdsSha256": canonical_digest(&rows.complete_cost_source_ids),
                "costEvidenceIdentityCount": rows.complete_cost_source_ids.len(),
                "searchEvidence": search_evidence["entries"],
                "searchEvidenceRecordCount": search_evidence["recordCount"],
                "searchEvidenceSourceIdsSha256": search_evidence["sourceIdsSha256"],
                "searchEvidenceSourceEpochs": search_evidence["sourceEpochs"],
                "learningEventIdsSha256": canonical_digest(&rows.learning_event_ids),
                "learningEventIds": rows.learning_event_ids.iter().cloned().collect::<Vec<_>>(),
                "historyCoverage": if history_complete { "complete" } else if rows.source_rows.is_empty() { "unknown" } else { "partial" },
                "costCoverage": cost_status,
                "searchFamilyCoverage": if search_complete { "complete" } else if rows.paired_rows.is_empty() { "unknown" } else { "partial" },
                "blockers": {
                    "sourceHistory": (!history_complete).then_some(if !outcomes_history_complete || !searches_history_complete || replay["coverage"]["sourceHistoryComplete"] != true { "worker_history_incomplete_or_unreported" } else if !outcomes_lineage_complete || !searches_lineage_complete { "source_epoch_cursor_archive_lineage_unavailable" } else if profile_unresolved { "profile_source_identity_incomplete" } else { "learning_and_source_outcomes_do_not_join_exactly" }),
                    "executionCosts": if rows.source_rows.is_empty() { Some("scout_outcomes_missing") } else if cost_status == "complete" { None } else { Some("itemized_source_fee_fx_or_spot_cost_applicability_incomplete") },
                    "searchFamily": (!search_complete).then_some(if !searches_history_complete { "search_history_incomplete_or_unreported" } else if !searches_lineage_complete { "source_epoch_cursor_archive_lineage_unavailable" } else { "candidate_group_or_family_census_incomplete" }),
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
    let mut coverage = json!({
        "schemaVersion": 1,
        "sourceRunId": replay["runId"],
        "sourceDatasetHash": replay["datasetHash"],
        "workerHistoryComplete": source_history_complete,
        "searchHistoryComplete": search_history_complete,
        "sourceEpochCursorArchiveLineageComplete": outcomes_lineage_complete && searches_lineage_complete,
        "censusTruncated": truncated,
        "cohorts": rows,
    });
    let source_lineage_bundle = json!({
        "outcomes": outcomes["coverage"]["sourceLineage"],
        "searches": searches["coverage"]["sourceLineage"],
        "instances": replay["scoutPortfolioSourceInstances"]["coverage"]["sourceLineage"],
    });
    let source_lineage_bytes = serde_json::to_vec(&source_lineage_bundle).unwrap_or_default();
    coverage["sourceLineage"] = source_lineage_bundle;
    coverage["sourceLineageSha256"] = json!(format!(
        "sha256:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(&source_lineage_bytes)
    ));
    coverage["armScopedPortfolioEvidence"] =
        super::scout_replay::build_scout_arm_portfolio_evidence(
            replay,
            &replay["scoutPortfolioSourceInstances"],
            &coverage,
        );
    coverage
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

fn complete_source_history_lineage(response: &Value) -> bool {
    let lineage = &response["coverage"]["sourceLineage"];
    let source_epoch = lineage["sourceEpoch"]
        .as_str()
        .filter(|value| !value.trim().is_empty());
    let workers_complete = lineage["workers"].as_array().is_some_and(|workers| {
        !workers.is_empty()
            && workers.iter().all(|worker| {
                let worker_lineage = &worker["sourceLineage"];
                complete_source_lineage_record(worker_lineage)
            })
            && workers
                .iter()
                .filter_map(|worker| worker["strategy"].as_str())
                .collect::<BTreeSet<_>>()
                .len()
                == workers.len()
    });
    let cursor_range = lineage["sourceCursorStart"]
        .as_u64()
        .zip(lineage["sourceCursorEnd"].as_u64());
    let source_count_complete = lineage["sourceEventCount"]
        .as_u64()
        .zip(lineage["sourceRecordCount"].as_u64())
        .is_some_and(|(events, records)| {
            events == records
                && response["coverage"]["totalDurableRecords"].as_u64() == Some(records)
        });
    source_epoch.is_some()
        && lineage["historyStartAtMs"]
            .as_u64()
            .is_some_and(|timestamp| timestamp > 0)
        && lineage["archiveCoverageComplete"] == true
        && lineage["archivedRecordsUnscanned"].as_u64() == Some(0)
        && lineage["archivedRecordsUnavailable"].as_u64() == Some(0)
        && source_count_complete
        && (workers_complete || cursor_range.is_some_and(|(start, end)| start <= end))
}

fn complete_source_lineage_record(lineage: &Value) -> bool {
    lineage["sourceEpoch"]
        .as_str()
        .is_some_and(|value| !value.trim().is_empty())
        && lineage["sourceCursorStart"]
            .as_u64()
            .zip(lineage["sourceCursorEnd"].as_u64())
            .is_some_and(|(start, end)| start <= end)
        && lineage["historyStartAtMs"]
            .as_u64()
            .is_some_and(|timestamp| timestamp > 0)
        && lineage["archiveCoverageComplete"] == true
        && lineage["archivedRecordsUnscanned"].as_u64() == Some(0)
        && lineage["archivedRecordsUnavailable"].as_u64() == Some(0)
        && lineage["sourceEventCount"]
            .as_u64()
            .zip(lineage["sourceRecordCount"].as_u64())
            .is_some_and(|(events, records)| events == records)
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

fn exact_source_quote_path(path: &Value, expected_symbol: &str) -> bool {
    let entry = &path["entryQuote"];
    let exit = &path["exitQuote"];
    let events = path["sourceEvents"].as_array();
    let exact_quote = |quote: &Value| {
        quote["sourceSystem"] == "paper_exchange.market_mark_evidence"
            && quote["sourceEpoch"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && quote["sourceCursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > 0)
            && quote["sourceRecordId"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && quote["timestampMs"].as_u64().is_some()
            && quote["bid"]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 0.0)
            && quote["ask"].as_f64().is_some_and(|value| {
                value.is_finite() && value >= quote["bid"].as_f64().unwrap_or_default()
            })
    };
    let source_events_complete = events.is_some_and(|events| {
        let exact_events = events.iter().all(|event| {
            event["sourceSystem"] == "paper_exchange.market_mark_evidence"
                && event["sourceEpoch"] == entry["sourceEpoch"]
                && event["sourceCursor"]
                    .as_u64()
                    .is_some_and(|cursor| cursor > 0)
                && event["sourceRecordId"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty())
                && event["timestampMs"].as_u64().is_some()
                && event["bid"]
                    .as_f64()
                    .is_some_and(|bid| bid.is_finite() && bid > 0.0)
                && event["ask"].as_f64().is_some_and(|ask| {
                    ask.is_finite() && ask >= event["bid"].as_f64().unwrap_or_default()
                })
        });
        let ordered = events.windows(2).all(|pair| {
            pair[0]["sourceCursor"]
                .as_u64()
                .zip(pair[1]["sourceCursor"].as_u64())
                .is_some_and(|(left, right)| left < right)
                && pair[0]["timestampMs"]
                    .as_u64()
                    .zip(pair[1]["timestampMs"].as_u64())
                    .is_some_and(|(left, right)| left < right)
        });
        let record_ids = events
            .iter()
            .filter_map(|event| event["sourceRecordId"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        let maximum_gap_ms = events
            .windows(2)
            .filter_map(|pair| {
                pair[0]["timestampMs"]
                    .as_u64()
                    .zip(pair[1]["timestampMs"].as_u64())
                    .map(|(left, right)| right.saturating_sub(left))
            })
            .max()
            .unwrap_or_default();
        let digest = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                serde_json::to_vec(&record_ids).unwrap_or_default()
            )
        );
        exact_events
            && ordered
            && record_ids.len() == events.len()
            && record_ids.iter().collect::<BTreeSet<_>>().len() == record_ids.len()
            && events.len() == path["coverage"]["eventCount"].as_u64().unwrap_or_default() as usize
            && events
                .first()
                .is_some_and(|event| path["coverage"]["sourceCursorStart"] == event["sourceCursor"])
            && events
                .last()
                .is_some_and(|event| path["coverage"]["sourceCursorEnd"] == event["sourceCursor"])
            && path["coverage"]["maximumGapMs"].as_u64() == Some(maximum_gap_ms)
            && events.first().is_some_and(|event| {
                event["sourceRecordId"] == entry["sourceRecordId"]
                    && event["timestampMs"] == entry["timestampMs"]
                    && event["sourceCursor"] == entry["sourceCursor"]
            })
            && events.last().is_some_and(|event| {
                event["sourceRecordId"] == exit["sourceRecordId"]
                    && event["timestampMs"] == exit["timestampMs"]
                    && event["sourceCursor"] == exit["sourceCursor"]
            })
            && path["coverage"]["sourceEventIdsSha256"].as_str() == Some(digest.as_str())
    });
    path["schemaVersion"] == 1
        && path["status"] == "complete"
        && path["sourceSystem"] == "paper_exchange.market_mark_evidence"
        && path["symbol"].as_str() == Some(expected_symbol)
        && exact_quote(entry)
        && exact_quote(exit)
        && entry["sourceEpoch"] == exit["sourceEpoch"]
        && entry["timestampMs"]
            .as_u64()
            .zip(exit["timestampMs"].as_u64())
            .is_some_and(|(entry, exit)| entry <= exit)
        && path["coverage"]["sourceEpoch"] == entry["sourceEpoch"]
        && path["coverage"]["sourceCursorStart"]
            .as_u64()
            .zip(path["coverage"]["sourceCursorEnd"].as_u64())
            .is_some_and(|(start, end)| start <= end)
        && path["coverage"]["eventCount"]
            .as_u64()
            .is_some_and(|count| count > 0)
        && path["coverage"]["sourceEpochSetSize"] == 1
        && path["coverage"]["pagesComplete"] == true
        && source_events_complete
        && path["coverage"]["maximumGapMs"]
            .as_u64()
            .zip(
                path["coverage"]["sampleIntervalMs"]
                    .as_u64()
                    .zip(path["coverage"]["freshnessMaxAgeMs"].as_u64()),
            )
            .is_some_and(|(gap, (interval, freshness))| gap <= interval.saturating_add(freshness))
        && path["coverage"]["sourceEventIdsSha256"]
            .as_str()
            .is_some_and(|digest| digest.starts_with("sha256:") && digest.len() == 71)
}

fn exact_fee_schedule(evidence: &Value, expected_symbol: &str) -> bool {
    let schedule = &evidence["schedule"];
    let snapshot = &evidence["snapshot"];
    let requested_at = evidence["requestedAtUtcMs"].as_u64();
    let source_cursor = schedule["source_cursor"].as_u64();
    let snapshot_matches = snapshot["schema_version"].as_str().is_some()
        && requested_at.is_some()
        && snapshot["captured_at_utc_ms"].as_u64() == requested_at
        && snapshot["ledger_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && snapshot["observed_max_cursor"]
            .as_u64()
            .zip(source_cursor)
            .is_some_and(|(maximum, cursor)| cursor > 0 && cursor <= maximum)
        && snapshot["ledger_epoch"] == schedule["source_epoch"]
        && snapshot["schedules"].as_array().is_some_and(|schedules| {
            schedules.iter().any(|row| {
                row["symbol"] == schedule["symbol"]
                    && row["fee_schedule_id"] == schedule["fee_schedule_id"]
                    && row["fee_schedule_version"] == schedule["fee_schedule_version"]
                    && row["source_record_id"] == schedule["source_record_id"]
                    && row["source_cursor"] == schedule["source_cursor"]
            })
        });
    evidence["status"] == "matched"
        && schedule["status"] == "matched"
        && schedule["symbol"].as_str() == Some(expected_symbol)
        && schedule["instrument_class"] == "spot"
        && schedule["fee_currency_convention"] == "quote"
        && schedule["fee_schedule_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && schedule["fee_schedule_version"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && schedule["source_record_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && schedule["source_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && source_cursor.is_some()
        && schedule["taker_rate"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && value >= 0.0)
        && requested_at.is_some_and(|at| {
            schedule["source_timestamp_utc_ms"]
                .as_u64()
                .is_some_and(|time| time <= at)
                && schedule["effective_from_utc_ms"]
                    .as_u64()
                    .is_some_and(|time| time <= at)
                && schedule
                    .get("effective_to_utc_ms")
                    .is_some_and(|end| end.is_null() || end.as_u64().is_some_and(|end| at < end))
        })
        && snapshot_matches
}

pub(super) fn complete_modeled_scout_cost(row: &Value) -> bool {
    let cost = &row["cost_breakdown"];
    let symbol = row["symbol"].as_str();
    let quote_currency = cost["feeCurrency"].as_str();
    let Some(symbol) = symbol else { return false };
    let Some(quote_currency) = quote_currency else {
        return false;
    };
    let Some((_, symbol_quote)) = symbol.split_once('-') else {
        return false;
    };
    let fx_complete = if symbol_quote == "USD" {
        cost["quoteCurrencyFxEvidence"]["status"] == "not_required"
            && cost["quoteCurrencyFxEvidence"]["currency"] == "USD"
    } else {
        quote_currency == symbol_quote
            && exact_source_quote_path(
                &cost["quoteCurrencyFxEvidence"],
                &format!("{symbol_quote}-USD"),
            )
    };
    cost["includesAllExecutionCosts"] == true
        && cost["costModel"] == "paper_exchange_spot_taker_quote_path_v1"
        && cost["returnCurrency"] == "USD"
        && quote_currency == symbol_quote
        && cost["entryFeePercent"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && value >= 0.0)
        && cost["exitFeePercent"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && value >= 0.0)
        && cost["modeledNetReturnPercent"]
            .as_f64()
            .is_some_and(|value| value.is_finite())
        && exact_source_quote_path(&cost["sourceQuotePathEvidence"], symbol)
        && exact_fee_schedule(&cost["entryFeeScheduleEvidence"], symbol)
        && exact_fee_schedule(&cost["exitFeeScheduleEvidence"], symbol)
        && fx_complete
}

fn modeled_cost_source_ids(row: &Value) -> BTreeSet<String> {
    let cost = &row["cost_breakdown"];
    let mut ids = BTreeSet::new();
    for id in [
        row["source_event_id"].as_str(),
        cost["entryFeeScheduleEvidence"]["schedule"]["source_record_id"].as_str(),
        cost["exitFeeScheduleEvidence"]["schedule"]["source_record_id"].as_str(),
    ]
    .into_iter()
    .flatten()
    .filter(|value| !value.trim().is_empty())
    {
        ids.insert(id.to_owned());
    }
    for path in [
        &cost["sourceQuotePathEvidence"],
        &cost["quoteCurrencyFxEvidence"],
    ] {
        for event in path["sourceEvents"].as_array().into_iter().flatten() {
            if let Some(id) = event["sourceRecordId"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
            {
                ids.insert(id.to_owned());
            }
        }
    }
    ids
}

fn selected_search_profiles(
    searches: &Value,
    source_history_start_ms: Option<u64>,
) -> BTreeSet<(String, String)> {
    searches["searches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|search| {
            source_history_start_ms.is_none_or(|start| {
                search["as_of_timestamp_ms"]
                    .as_u64()
                    .is_some_and(|timestamp| timestamp >= start)
            })
        })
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

fn selected_search_evidence(
    searches: &Value,
    cohort: &ProfileCohort,
    rows: &CohortRows,
    source_history_start_ms: Option<u64>,
    selected_profiles: &BTreeSet<(String, String)>,
) -> Value {
    let expected_groups = rows
        .paired_rows
        .iter()
        .filter_map(|(group, _, _, _)| {
            (!group.is_empty()
                && selected_profiles.contains(&(group.clone(), cohort.profile_id.clone())))
            .then(|| group.clone())
        })
        .collect::<BTreeSet<_>>();
    if expected_groups.is_empty() {
        return json!({
            "status":"partial",
            "entries":[],
            "recordCount":0,
            "sourceIdsSha256":canonical_digest(&BTreeSet::new()),
            "sourceEpochs":[],
        });
    }
    let mut entries = Vec::new();
    let mut observed_groups = BTreeSet::new();
    let mut source_ids = BTreeSet::new();
    let mut epochs = BTreeSet::new();
    let mut complete = searches["coverage"]["sourceLineage"].is_object();
    for search in searches["searches"].as_array().into_iter().flatten() {
        if source_history_start_ms.is_some_and(|start| {
            search["as_of_timestamp_ms"]
                .as_u64()
                .is_none_or(|timestamp| timestamp < start)
        }) {
            continue;
        }
        let Some(search_id) = search["search_id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
        else {
            continue;
        };
        let Some(source_cursor) = search["source_cursor"].as_u64() else {
            continue;
        };
        let Some(source_event_id) = search["source_event_id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
        else {
            continue;
        };
        let source_parts = source_event_id.split('|').collect::<Vec<_>>();
        let (Some(source_worker), Some(source_epoch), Some(event_cursor)) = (
            source_parts
                .first()
                .copied()
                .filter(|value| !value.trim().is_empty()),
            source_parts
                .get(1)
                .copied()
                .filter(|value| !value.trim().is_empty()),
            source_parts
                .get(2)
                .and_then(|value| value.parse::<u64>().ok()),
        ) else {
            complete = false;
            continue;
        };
        if source_parts.len() != 3 || event_cursor != source_cursor {
            complete = false;
            continue;
        }
        let Some(as_of_timestamp_ms) = search["as_of_timestamp_ms"].as_u64() else {
            continue;
        };
        for candidate in search["candidates"].as_array().into_iter().flatten() {
            let Some(group) = candidate["sample_group_id"]
                .as_str()
                .filter(|group| expected_groups.contains(*group))
            else {
                continue;
            };
            if candidate["stage"] != "expanded"
                || candidate["selection_result"] != "selected"
                || !selected_profiles.contains(&(group.to_owned(), cohort.profile_id.clone()))
            {
                continue;
            }
            if !observed_groups.insert(group.to_owned()) {
                complete = false;
                continue;
            }
            epochs.insert(source_epoch.to_owned());
            source_ids.insert(format!(
                "{source_event_id}|{search_id}|{group}|{}",
                cohort.profile_id
            ));
            entries.push(json!({
                "searchId":search_id,
                "sourceEventId":source_event_id,
                "sourceWorker":source_worker,
                "sourceEpoch":source_epoch,
                "sourceCursor":source_cursor,
                "asOfTimestampMs":as_of_timestamp_ms,
                "sampleGroupId":group,
                "profileId":cohort.profile_id,
            }));
        }
    }
    entries.sort_by(|left, right| {
        left["sourceCursor"]
            .as_u64()
            .cmp(&right["sourceCursor"].as_u64())
            .then_with(|| left["searchId"].as_str().cmp(&right["searchId"].as_str()))
            .then_with(|| {
                left["sampleGroupId"]
                    .as_str()
                    .cmp(&right["sampleGroupId"].as_str())
            })
    });
    complete &= observed_groups == expected_groups;
    json!({
        "status":if complete { "complete" } else { "partial" },
        "entries":entries,
        "recordCount":source_ids.len(),
        "sourceIdsSha256":canonical_digest(&source_ids),
        "sourceEpochs":epochs,
    })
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
                structure_attribution: None,
                executable_arm_evidence: None,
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
    fn source_census_keeps_complete_pages_partial_without_epoch_cursor_archive_lineage() {
        let (state, replay, outcomes, searches, candidate_profile_id) = fixture();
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
        assert_eq!(census["sourceEpochCursorArchiveLineageComplete"], false);
        assert_eq!(
            candidate["blockers"]["sourceHistory"],
            "source_epoch_cursor_archive_lineage_unavailable"
        );
        assert_eq!(
            candidate["blockers"]["searchFamily"],
            "source_epoch_cursor_archive_lineage_unavailable"
        );
        assert!(
            candidate["sourceOutcomeIdsSha256"]
                .as_str()
                .is_some_and(|digest| digest.starts_with("sha256:"))
        );
        assert_eq!(
            candidate["blockers"]["executionCosts"],
            "itemized_source_fee_fx_or_spot_cost_applicability_incomplete"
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
    fn source_lineage_requires_epoch_ordered_cursors_and_complete_archive_coverage() {
        let complete_shape = json!({
            "coverage": {
                "totalDurableRecords": 1,
                "sourceLineage": {
                    "sourceEpoch": "epoch-1",
                    "sourceCursorStart": 10,
                    "sourceCursorEnd": 20,
                    "historyStartAtMs": 1,
                    "archiveCoverageComplete": true,
                    "archivedRecordsUnscanned": 0,
                    "archivedRecordsUnavailable": 0,
                    "sourceEventCount": 1,
                    "sourceRecordCount": 1
                }
            }
        });
        assert!(complete_source_history_lineage(&complete_shape));

        for lineage in [
            json!({
                "sourceCursorStart": 10,
                "sourceCursorEnd": 20,
                "historyStartAtMs": 1,
                "archiveCoverageComplete": true,
                "archivedRecordsUnscanned": 0,
                "archivedRecordsUnavailable": 0,
                "sourceEventCount": 1,
                "sourceRecordCount": 1
            }),
            json!({
                "sourceEpoch": "epoch-1",
                "sourceCursorStart": 10,
                "historyStartAtMs": 1,
                "archiveCoverageComplete": true,
                "archivedRecordsUnscanned": 0,
                "archivedRecordsUnavailable": 0,
                "sourceEventCount": 1,
                "sourceRecordCount": 1
            }),
            json!({
                "sourceEpoch": "epoch-1",
                "sourceCursorStart": 20,
                "sourceCursorEnd": 10,
                "historyStartAtMs": 1,
                "archiveCoverageComplete": true,
                "archivedRecordsUnscanned": 0,
                "archivedRecordsUnavailable": 0,
                "sourceEventCount": 1,
                "sourceRecordCount": 1
            }),
            json!({
                "sourceEpoch": "epoch-1",
                "sourceCursorStart": 10,
                "sourceCursorEnd": 20,
                "historyStartAtMs": 1,
                "archiveCoverageComplete": false,
                "archivedRecordsUnscanned": 0,
                "archivedRecordsUnavailable": 0,
                "sourceEventCount": 1,
                "sourceRecordCount": 1
            }),
            json!({
                "sourceEpoch": "epoch-1",
                "sourceCursorStart": 10,
                "sourceCursorEnd": 20,
                "historyStartAtMs": 1,
                "archiveCoverageComplete": true,
                "archivedRecordsUnscanned": 1,
                "archivedRecordsUnavailable": 0,
                "sourceEventCount": 1,
                "sourceRecordCount": 1
            }),
            json!({
                "sourceEpoch": "epoch-1",
                "sourceCursorStart": 10,
                "sourceCursorEnd": 20,
                "historyStartAtMs": 1,
                "archiveCoverageComplete": true,
                "archivedRecordsUnscanned": 0,
                "archivedRecordsUnavailable": 1,
                "sourceEventCount": 1,
                "sourceRecordCount": 1
            }),
        ] {
            assert!(
                !complete_source_history_lineage(
                    &json!({"coverage":{"totalDurableRecords":1,"sourceLineage":lineage}})
                ),
                "lineage cannot establish a complete retained source snapshot"
            );
        }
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
            "itemized_source_fee_fx_or_spot_cost_applicability_incomplete"
        );
    }

    #[test]
    fn modeled_scout_cost_requires_resolvable_fee_quote_and_fx_sources() {
        let fee_evidence = |cursor: u64, at: u64| {
            let schedule = json!({
                "symbol":"BTC-USDT",
                "status":"matched",
                "instrument_class":"spot",
                "fee_currency_convention":"quote",
                "fee_schedule_id":"spot-fees",
                "fee_schedule_version":"v1",
                "effective_from_utc_ms":1,
                "effective_to_utc_ms":null,
                "taker_rate":0.001,
                "source_epoch":"fee-epoch",
                "source_cursor":cursor,
                "source_record_id":format!("fee-schedule:{cursor}"),
                "source_timestamp_utc_ms":at.saturating_sub(1)
            });
            json!({
                "status":"matched",
                "requestedAtUtcMs":at,
                "snapshot": {
                    "schema_version":"v1",
                    "captured_at_utc_ms":at,
                    "ledger_epoch":"fee-epoch",
                    "observed_max_cursor":cursor,
                    "schedules":[schedule]
                },
                "schedule":schedule
            })
        };
        let quote = |symbol: &str, epoch: &str, cursor: u64, timestamp: u64, bid: f64, ask: f64| {
            json!({
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "sourceEpoch":epoch,
                "sourceCursor":cursor,
                "sourceRecordId":format!("paper-book:v1:{epoch}:{symbol}:{cursor}"),
                "timestampMs":timestamp,
                "bid":bid,
                "ask":ask
            })
        };
        let quote_path = |symbol: &str, epoch: &str, left: u64, right: u64| {
            let entry = quote(symbol, epoch, left, 100, 100.0, 100.2);
            let middle = quote(symbol, epoch, left + 5, 150, 100.6, 100.8);
            let exit = quote(symbol, epoch, right, 200, 101.2, 101.4);
            let event_ids = vec![
                entry["sourceRecordId"].as_str().unwrap().to_owned(),
                middle["sourceRecordId"].as_str().unwrap().to_owned(),
                exit["sourceRecordId"].as_str().unwrap().to_owned(),
            ];
            let event_digest = format!(
                "sha256:{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&event_ids).unwrap())
            );
            json!({
                "schemaVersion":1,
                "status":"complete",
                "symbol":symbol,
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "entryQuote":entry,
                "exitQuote":exit,
                "sourceEvents":[entry,middle,exit],
                "coverage": {
                    "sourceEpoch":epoch,
                    "sourceCursorStart":left,
                    "sourceCursorEnd":right,
                    "eventCount":3,
                    "sourceEventIdsSha256":event_digest,
                    "sourceEpochSetSize":1,
                    "pagesComplete":true,
                    "maximumGapMs":50,
                    "sampleIntervalMs":100,
                    "freshnessMaxAgeMs":10
                }
            })
        };
        let row = json!({
            "source_event_id":"scout-worker|epoch-1|7",
            "symbol":"BTC-USDT",
            "cost_breakdown": {
                "includesAllExecutionCosts":true,
                "costModel":"paper_exchange_spot_taker_quote_path_v1",
                "returnCurrency":"USD",
                "feeCurrency":"USDT",
                "entryFeePercent":0.1,
                "exitFeePercent":0.1009,
                "modeledNetReturnPercent":0.8,
                "sourceQuotePathEvidence":quote_path("BTC-USDT","market-epoch",10,20),
                "quoteCurrencyFxEvidence":quote_path("USDT-USD","fx-epoch",30,40),
                "entryFeeScheduleEvidence":fee_evidence(1,100),
                "exitFeeScheduleEvidence":fee_evidence(2,200)
            }
        });
        assert!(complete_modeled_scout_cost(&row));
        let source_ids = modeled_cost_source_ids(&row);
        assert_eq!(source_ids.len(), 9);
        assert!(source_ids.contains("scout-worker|epoch-1|7"));
        assert!(source_ids.contains("fee-schedule:1"));

        let mut missing_fx_identity = row.clone();
        missing_fx_identity["cost_breakdown"]["quoteCurrencyFxEvidence"]["entryQuote"]["sourceRecordId"] =
            Value::Null;
        assert!(!complete_modeled_scout_cost(&missing_fx_identity));

        let mut mismatched_fee_snapshot = row.clone();
        mismatched_fee_snapshot["cost_breakdown"]["entryFeeScheduleEvidence"]["snapshot"]["schedules"]
            [0]["source_record_id"] = json!("different-fee-event");
        assert!(!complete_modeled_scout_cost(&mismatched_fee_snapshot));

        let mut mutated_mark = row.clone();
        mutated_mark["cost_breakdown"]["sourceQuotePathEvidence"]["sourceEvents"][1]["bid"] =
            json!(0.0);
        assert!(!complete_modeled_scout_cost(&mutated_mark));

        let mut reordered_path = row;
        reordered_path["cost_breakdown"]["quoteCurrencyFxEvidence"]["sourceEvents"]
            .as_array_mut()
            .unwrap()
            .swap(0, 1);
        assert!(!complete_modeled_scout_cost(&reordered_path));
    }

    #[test]
    fn complete_source_census_builds_conserved_arm_portfolios_from_exact_quote_fee_and_fx_rows() {
        let (mut state, _, mut outcomes, mut searches, candidate_profile_id) = fixture();
        let source_profile_id = state.variants.values().next().unwrap().outcomes[0]
            .source_profile_id
            .clone()
            .unwrap();
        let family_id = state
            .scout_promotion_look_history
            .keys()
            .next()
            .unwrap()
            .clone();
        let source_profile = state.variants[&source_profile_id]
            .profile
            .parameters
            .clone();
        let candidate_profile = state.variants[&candidate_profile_id]
            .profile
            .parameters
            .clone();
        let parameters_for_profile = |profile_id: &str| {
            if profile_id == candidate_profile_id {
                candidate_profile.clone()
            } else {
                source_profile.clone()
            }
        };
        for (index, row) in outcomes["outcomes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            let profile_id = row["profile_id"].as_str().unwrap().to_owned();
            let parameters = parameters_for_profile(&profile_id);
            let profile_version = if profile_id == candidate_profile_id {
                1
            } else {
                0
            };
            row["decision_id"] = json!(format!("decision-{profile_version}"));
            row["source_event_id"] = json!(format!("live-momentum|outcome-epoch|{}", index + 1));
            row["source_insight_event_id"] = json!("insights-event-1");
            row["source_profile_id"] = json!(source_profile_id);
            row["source_profile_version"] = json!(4);
            row["profile_version"] = json!(profile_version);
            row["strategy_parameters"] = json!(parameters);
            row["candidate_family_id"] = json!(family_id);
            row["candidate_family_size"] = json!(2);
            row["signal_timestamp_ms"] = json!(1_000);
            row["evaluated_timestamp_ms"] = json!(1_060);
            row["horizon_seconds"] = json!(60);
            row["exit_scenario"] = json!("horizon-60");
            row["net_return_percent"] = json!(0.0);
            row["notional_usd"] = json!(100.0);
            row["sample_group_id"] = json!("opportunity-1");
            row["evidence_group_id"] = json!("opportunity-1");
            if let Some(variant) = state.variants.get_mut(&profile_id) {
                variant.outcomes[0].observed_at_ms = 1_060;
                variant.outcomes[0].horizon_seconds = Some(60);
                variant.outcomes[0].net_return_percent = 0.0;
            }
        }
        let quote = |symbol: &str, epoch: &str, cursor: u64, timestamp: u64, bid: f64, ask: f64| {
            json!({
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "sourceEpoch":epoch,
                "sourceCursor":cursor,
                "sourceRecordId":format!("paper-book:v1:{epoch}:{symbol}:{cursor}"),
                "timestampMs":timestamp,
                "bid":bid,
                "ask":ask
            })
        };
        let quote_path = |symbol: &str,
                          epoch: &str,
                          first_cursor: u64,
                          bid0: f64,
                          ask0: f64,
                          bid1: f64,
                          ask1: f64| {
            let entry = quote(symbol, epoch, first_cursor, 1_000, bid0, ask0);
            let exit = quote(symbol, epoch, first_cursor + 1, 1_060, bid1, ask1);
            let event_ids = vec![
                entry["sourceRecordId"].as_str().unwrap().to_owned(),
                exit["sourceRecordId"].as_str().unwrap().to_owned(),
            ];
            let digest = format!(
                "sha256:{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&event_ids).unwrap())
            );
            json!({
                "schemaVersion":1, "status":"complete", "symbol":symbol,
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "entryQuote":entry, "exitQuote":exit, "sourceEvents":[entry,exit],
                "coverage":{
                    "sourceEpoch":epoch, "sourceCursorStart":first_cursor,
                    "sourceCursorEnd":first_cursor + 1, "eventCount":2,
                    "sourceEventIdsSha256":digest, "sourceEpochSetSize":1,
                    "pagesComplete":true, "maximumGapMs":60,
                    "sampleIntervalMs":60, "freshnessMaxAgeMs":10
                }
            })
        };
        let fee_evidence = |cursor: u64, at: u64| {
            let schedule = json!({
                "symbol":"BTC-USDT", "status":"matched",
                "instrument_class":"spot", "fee_currency_convention":"quote",
                "fee_schedule_id":"spot-fees", "fee_schedule_version":"v1",
                "effective_from_utc_ms":1, "effective_to_utc_ms":null,
                "taker_rate":0.001, "source_epoch":"fee-epoch",
                "source_cursor":cursor, "source_record_id":format!("fee:{cursor}"),
                "source_timestamp_utc_ms":at - 1
            });
            json!({
                "status":"matched", "requestedAtUtcMs":at,
                "snapshot":{
                    "schema_version":"v1", "captured_at_utc_ms":at,
                    "ledger_epoch":"fee-epoch", "observed_max_cursor":cursor,
                    "schedules":[schedule]
                },
                "schedule":schedule
            })
        };
        let cost = || {
            let market_path =
                quote_path("BTC-USDT", "market-epoch", 10, 100.0, 100.2, 101.2, 101.4);
            let fx_path = quote_path("USDT-USD", "fx-epoch", 20, 0.9999, 1.0001, 0.9998, 1.0000);
            let gross = (101.2_f64 * 0.9998_f64 / (100.2_f64 * 1.0001_f64) - 1.0) * 100.0;
            let entry_fee = 0.1;
            let exit_fee = 0.001 * 101.2 * 0.9998 / (100.2 * 1.0001) * 100.0;
            json!({
                "coverageStatus":"complete_modeled_spot_long_execution_costs",
                "includesAllExecutionCosts":true,
                "costModel":"paper_exchange_spot_taker_quote_path_v1",
                "returnCurrency":"USD", "feeCurrency":"USDT",
                "entryFeePercent":entry_fee, "exitFeePercent":exit_fee,
                "grossReturnPercent":gross,
                "modeledNetReturnPercent":gross - entry_fee - exit_fee,
                "sourceQuotePathEvidence":market_path,
                "quoteCurrencyFxEvidence":fx_path,
                "entryFeeScheduleEvidence":fee_evidence(1, 1_000),
                "exitFeeScheduleEvidence":fee_evidence(2, 1_060)
            })
        };
        for row in outcomes["outcomes"].as_array_mut().unwrap() {
            let cost = cost();
            row["cost_breakdown"] = cost.clone();
            row["net_return_percent"] = cost["modeledNetReturnPercent"].clone();
        }
        for variant in state.variants.values_mut() {
            variant.outcomes[0].net_return_percent = 0.0;
        }
        let outcome_lineage = json!({
            "schemaVersion":1, "status":"complete", "sourceEpoch":"outcome-workers-epoch",
            "sourceCursorStart":null, "sourceCursorEnd":null,
            "historyStartAtMs":100, "archiveCoverageComplete":true,
            "archivedRecordsUnscanned":0, "archivedRecordsUnavailable":0,
            "sourceEventCount":2, "sourceRecordCount":2,
            "workers":[{"strategy":"live-momentum","sourceLineage":{
                "sourceEpoch":"outcome-epoch",
                "sourceCursorStart":1, "sourceCursorEnd":2,
                "historyStartAtMs":100, "archiveCoverageComplete":true,
                "archivedRecordsUnscanned":0, "archivedRecordsUnavailable":0,
                "sourceEventCount":2, "sourceRecordCount":2,"sourceInsertCount":2,
                "sourceDeletes":0
            }}]
        });
        outcomes["coverage"]["sourceLineage"] = outcome_lineage;
        let search_lineage = json!({
            "schemaVersion":1, "status":"complete", "sourceEpoch":"search-workers-epoch",
            "sourceCursorStart":null, "sourceCursorEnd":null,
            "historyStartAtMs":100, "archiveCoverageComplete":true,
            "archivedRecordsUnscanned":0, "archivedRecordsUnavailable":0,
            "sourceEventCount":1, "sourceRecordCount":1,
            "workers":[{"strategy":"live-momentum","sourceLineage":{
                "sourceEpoch":"search-epoch",
                "sourceCursorStart":1, "sourceCursorEnd":1,
                "historyStartAtMs":100, "archiveCoverageComplete":true,
                "archivedRecordsUnscanned":0, "archivedRecordsUnavailable":0,
                "sourceEventCount":1, "sourceRecordCount":1,"sourceInsertCount":1,
                "sourceDeletes":0
            }}]
        });
        searches["coverage"]["sourceLineage"] = search_lineage;
        searches["searches"][0]["as_of_timestamp_ms"] = json!(1_060);
        searches["searches"][0]["search_id"] = json!("search-record-1");
        searches["searches"][0]["source_cursor"] = json!(1);
        searches["searches"][0]["source_event_id"] = json!("live-momentum|search-epoch|1");
        searches["searches"][0]["candidates"][0]["profile_id"] = json!(candidate_profile_id);
        searches["searches"][0]["candidates"][0]["stage"] = json!("expanded");
        searches["searches"][0]["candidates"][0]["selection_result"] = json!("selected");
        searches["searches"][0]["candidates"][0]["parameter_map"] = json!(candidate_profile);
        let mut config = json!({
            "strategies":["live-momentum"],
            "max_active_samples":100,
            "max_active_positions":2,
            "max_sample_notional":500.0,
            "stop_loss_percent":1.0,
            "take_profit_percent":2.0
        });
        let config_hash = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&config).unwrap())
        );
        let configuration = json!({
            "schemaVersion":1, "status":"complete",
            "capitalModel":"max_active_positions_x_max_sample_notional_usd_v1",
            "capitalUsd":1_000.0, "maxActivePositions":2,
            "maxSampleNotionalUsd":500.0, "configHash":config_hash,
            "configuration":config
        });
        let instances = [
            ("decision-0", 30, source_profile.clone()),
            ("decision-1", 31, candidate_profile.clone()),
        ]
        .into_iter()
        .map(|(decision_id, cursor, parameters)| {
            json!({
                "decision_id":decision_id,
                "source_event_id":format!("live-momentum|instance-epoch|{cursor}"),
                "source_epoch":"instance-epoch", "source_cursor":cursor,
                "source_insight_event_id":"insights-event-1",
                "source_learning_profile_id":source_profile_id,
                "source_learning_profile_version":4,
                "symbol":"BTC-USDT", "strategy":"live-momentum",
                "market_regime":"trend", "direction":"bullish",
                "signal_timestamp":1_000,
                "strategy_parameters":parameters,
                "scout_notional_usd":100.0,
                "scout_portfolio_configuration":configuration
            })
        })
        .collect::<Vec<_>>();
        let replay = crate::scout_replay::build_paired_return_stream(&outcomes, &searches);
        let mut replay = replay;
        replay["scoutPortfolioSourceInstances"] = json!({
            "coverage":{
                "complete":true,"status":"complete", "totalDurableRecords":2,
                "returnedRecords":2,"malformedRecords":0,
                "sourceLineage":{
                    "sourceEpoch":"instance-epoch",
                    "sourceCursorStart":30,"sourceCursorEnd":31,
                    "sourceEventCount":2,"sourceRecordCount":2,"sourceInsertCount":2,
                    "sourceDeletes":0,
                    "archiveCoverageComplete":true,
                    "archivedRecordsUnscanned":0,"archivedRecordsUnavailable":0,
                    "historyStartAtMs":100
                }
            },
            "instances":instances
        });
        let census = derive_walk_forward_source_coverage(&state, &replay, &outcomes, &searches);
        assert_eq!(
            census["sourceLineage"]["outcomes"],
            outcomes["coverage"]["sourceLineage"]
        );
        assert_eq!(
            census["sourceLineage"]["searches"],
            searches["coverage"]["sourceLineage"]
        );
        let lineage_digest = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                serde_json::to_vec(&census["sourceLineage"]).unwrap()
            )
        );
        assert_eq!(census["sourceLineageSha256"], lineage_digest);
        let scope = census["armScopedPortfolioEvidence"]["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|scope| scope["profileId"] == candidate_profile_id)
            .unwrap();
        assert_eq!(scope["status"], "complete", "{scope:#}");
        assert_eq!(scope["candidate"]["status"], "complete", "{scope:#}");
        assert_eq!(scope["baseline"]["status"], "complete", "{scope:#}");
        assert_eq!(scope["candidate"]["sourceOutcomeCount"], 1);
        assert_eq!(
            scope["baseline"]["cashPeriodEvidenceManifest"]["profileId"],
            source_profile_id
        );
        assert_eq!(
            scope["baseline"]["cashPeriodEvidenceManifest"]["searchProfileId"],
            candidate_profile_id
        );
        assert_eq!(
            scope["candidate"]["positionPeriods"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(scope["candidate"]["cashConserved"], true);
        assert!(scope["candidate"]["equityCurve"].as_array().unwrap().len() >= 2);

        let mut mismatched_version = replay;
        mismatched_version["scoutPortfolioSourceInstances"]["instances"][1]["source_learning_profile_version"] =
            json!(5);
        let blocked =
            derive_walk_forward_source_coverage(&state, &mismatched_version, &outcomes, &searches);
        let candidate = blocked["armScopedPortfolioEvidence"]["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|scope| scope["profileId"] == candidate_profile_id)
            .unwrap();
        assert_eq!(candidate["status"], "partial");
    }
}
