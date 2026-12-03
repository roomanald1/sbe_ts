//! Paired, fee-aware candidate/baseline observations for Scout replay.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
pub(crate) fn build_paired_return_stream(outcomes: &Value, searches: &Value) -> Value {
    let unavailable_intervals = json!({
        "schema_version": 1,
        "coverage": "not_requested",
        "truncated": false,
        "intervals": [],
    });
    build_paired_return_stream_with_portfolio_intervals(outcomes, searches, &unavailable_intervals)
}

pub(crate) fn build_paired_return_stream_with_portfolio_intervals(
    outcomes: &Value,
    searches: &Value,
    portfolio_intervals_response: &Value,
) -> Value {
    let source_history_start_ms = outcomes["coverage"]["sourceLineage"]["historyStartAtMs"]
        .as_u64()
        .zip(searches["coverage"]["sourceLineage"]["historyStartAtMs"].as_u64())
        .map(|(outcomes_start, searches_start)| outcomes_start.max(searches_start));
    let all_outcome_rows = outcomes["outcomes"].as_array().cloned().unwrap_or_default();
    let outcome_rows = all_outcome_rows
        .iter()
        .filter(|row| {
            source_history_start_ms.is_none_or(|start| {
                row["signal_timestamp_ms"]
                    .as_u64()
                    .is_some_and(|timestamp| timestamp >= start)
                    && row["evaluated_timestamp_ms"]
                        .as_u64()
                        .is_some_and(|timestamp| timestamp >= start)
            })
        })
        .map(|row| {
            let mut row = row.clone();
            // Durable Learning outcomes now carry the generic arm contract
            // directly. Project it into the replay's established cost slot;
            // only source-complete actual execution can mark costs complete.
            if let Some(evidence) = row["executable_arm_evidence"].as_object() {
                let evidence = Value::Object(evidence.clone());
                let eligible = serde_json::from_value::<
                    strategy::ExecutableAlternativeEvidence,
                >(evidence.clone())
                .is_ok_and(|evidence| evidence.is_certification_eligible());
                row["scout_comparison_id"] = evidence["comparison_id"].clone();
                row["scout_comparison_role"] = evidence["arm_role"].clone();
                row["cost_breakdown"]["executable_arm_evidence"] = evidence;
                row["cost_breakdown"]["includesAllExecutionCosts"] = json!(eligible);
                if row["signal_timestamp_ms"].as_u64().is_none() {
                    row["signal_timestamp_ms"] = row["cost_breakdown"]
                        ["executable_arm_evidence"]["signal_timestamp_ms"]
                        .clone();
                }
                if row["evaluated_timestamp_ms"].as_u64().is_none() {
                    row["evaluated_timestamp_ms"] = row["cost_breakdown"]
                        ["executable_arm_evidence"]["evaluated_timestamp_ms"]
                        .clone();
                }
            }
            row
        })
        .collect::<Vec<_>>();
    let outcomes_before_source_history_start =
        all_outcome_rows.len().saturating_sub(outcome_rows.len());
    let baseline_rows = outcome_rows
        .iter()
        .filter(|row| row["scout_comparison_role"].as_str() == Some("baseline"))
        .collect::<Vec<_>>();
    let variant_rows = outcome_rows
        .iter()
        .filter(|row| {
            matches!(
                row["scout_comparison_role"].as_str(),
                Some("variant" | "candidate" | "context" | "abstention")
            )
        })
        .collect::<Vec<_>>();
    let mut paired_variants = BTreeSet::new();
    let mut pair_identity = BTreeSet::new();
    let mut duplicate_pairs_suppressed = 0usize;
    let mut ambiguous_variant_matches = 0usize;
    let mut pairs = Vec::new();
    for variant in &variant_rows {
        let Some(comparison_id) = variant["scout_comparison_id"].as_str() else {
            continue;
        };
        let matches = baseline_rows
            .iter()
            .filter(|baseline| {
                let baseline_has_comparison = baseline["scout_comparison_id"].as_str()
                    == Some(comparison_id)
                    || baseline["scout_comparison_ids"]
                        .as_array()
                        .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(comparison_id)));
                let has_exact_profile_identity = baseline["profile_id"].as_str().is_some()
                    && variant["profile_id"].as_str().is_some();
                let baseline_evidence = &baseline["executable_arm_evidence"];
                let variant_evidence = &variant["executable_arm_evidence"];
                let exact_structure_pair = !(baseline_evidence.is_object()
                    && variant_evidence.is_object())
                    || (baseline_evidence["comparison_id"]
                        .as_str()
                        .zip(variant_evidence["comparison_id"].as_str())
                        .is_some_and(|(left, right)| left == right && left == comparison_id)
                        && baseline_evidence["opportunity_cluster_id"]
                            .as_str()
                            .zip(variant_evidence["opportunity_cluster_id"].as_str())
                            .is_some_and(|(left, right)| !left.is_empty() && left == right)
                        && baseline["source_insight_event_id"].as_str().is_some()
                        && baseline["source_insight_event_id"]
                            == variant["source_insight_event_id"]);
                let same_opportunity = has_exact_profile_identity
                    && baseline["symbol"] == variant["symbol"]
                    && baseline["strategy"] == variant["strategy"]
                    && baseline["market_regime"] == variant["market_regime"]
                    && baseline["learning_context"] == variant["learning_context"]
                    && baseline["exit_scenario"] == variant["exit_scenario"]
                    && outcome_identity(baseline, "opportunity_id")
                        == outcome_identity(variant, "opportunity_id")
                    && outcome_identity(baseline, "episode_id")
                        == outcome_identity(variant, "episode_id")
                    && baseline["signal_timestamp_ms"]
                        .as_u64()
                        .zip(variant["signal_timestamp_ms"].as_u64())
                        .is_some_and(|(left, right)| left.abs_diff(right) <= 10_000)
                    && exact_structure_pair;
                baseline_has_comparison && same_opportunity
            })
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            if matches.len() > 1 {
                ambiguous_variant_matches += 1;
            }
            continue;
        }
        let baseline = matches[0];
        let baseline_id = baseline["outcome_id"].as_str().unwrap_or_default();
        let variant_id = variant["outcome_id"].as_str().unwrap_or_default();
        let identity = (
            comparison_id,
            baseline_id,
            variant_id,
            variant["exit_scenario"].as_str().unwrap_or_default(),
        );
        if !pair_identity.insert(identity) {
            duplicate_pairs_suppressed = duplicate_pairs_suppressed.saturating_add(1);
            continue;
        }
        let baseline_return = baseline["net_return_percent"].as_f64();
        let candidate_return = variant["net_return_percent"].as_f64();
        let baseline_evaluated_at_ms = baseline["evaluated_timestamp_ms"].as_u64();
        let candidate_evaluated_at_ms = variant["evaluated_timestamp_ms"].as_u64();
        let label_window_end_timestamp_ms = baseline_evaluated_at_ms
            .zip(candidate_evaluated_at_ms)
            .map(|(baseline_end, candidate_end)| baseline_end.max(candidate_end));
        let signal_timestamp_ms = variant["signal_timestamp_ms"].as_u64();
        let sample_group_id = variant["sample_group_id"].as_str().unwrap_or_default();
        let candidate_search_found =
            selected_search_contains_group(searches, sample_group_id, source_history_start_ms);
        let baseline_cost_complete =
            baseline["cost_breakdown"]["includesAllExecutionCosts"].as_bool() == Some(true);
        let candidate_cost_complete =
            variant["cost_breakdown"]["includesAllExecutionCosts"].as_bool() == Some(true);
        let both_cost_breakdowns_present =
            baseline["cost_breakdown"].is_object() && variant["cost_breakdown"].is_object();
        let baseline_path = executable_path_comparison(&baseline["cost_breakdown"]);
        let candidate_path = executable_path_comparison(&variant["cost_breakdown"]);
        let paired_path_eligible =
            paired_executable_path_comparison_eligible(&baseline_path, &candidate_path);
        let actual_execution_evidence_eligible = [
            &baseline["cost_breakdown"]["executable_arm_evidence"],
            &variant["cost_breakdown"]["executable_arm_evidence"],
        ]
        .into_iter()
        .all(|value| {
            serde_json::from_value::<strategy::ExecutableAlternativeEvidence>(value.clone())
                .is_ok_and(|evidence| evidence.is_certification_eligible())
        });
        let scout_parameter_key = variant["scout_parameter_key"].as_str();
        let scout_parameter_spec = variant["strategy_parameter_specs"]
            .as_array()
            .and_then(|specs| {
                specs
                    .iter()
                    .find(|spec| spec["key"].as_str() == scout_parameter_key)
            })
            .cloned()
            .unwrap_or(Value::Null);
        let mut baseline_leg = json!({"outcome_id": baseline_id});
        let mut candidate_leg = json!({
            "outcome_id": variant_id,
            "scoutParameter": {
                "key": variant["scout_parameter_key"],
                "value": variant["scout_parameter_value"],
                "profileSymbol": variant["scout_parameter_profile_symbol"],
                "profileId": variant["profile_id"],
                "authoritativeSpec": scout_parameter_spec,
            }
        });
        for (leg, row, net_return) in [
            (&mut baseline_leg, baseline, baseline_return),
            (&mut candidate_leg, variant, candidate_return),
        ] {
            for (target, source) in [
                ("source_event_id", "source_event_id"),
                ("source_insight_event_id", "source_insight_event_id"),
                ("evidence_group_id", "evidence_group_id"),
                ("evidence_group_source", "evidence_group_source"),
                ("decision_id", "decision_id"),
                ("opportunity_id", "opportunity_id"),
                ("episode_id", "episode_id"),
                ("trade_id", "trade_id"),
                ("profile_id", "profile_id"),
                ("profile_version", "profile_version"),
                ("source_profile_id", "source_profile_id"),
                ("source_profile_version", "source_profile_version"),
                ("strategy_parameters", "strategy_parameters"),
                ("learning_context", "learning_context"),
                ("evaluated_timestamp_ms", "evaluated_timestamp_ms"),
                ("notional_usd", "notional_usd"),
                ("portfolio_weight", "portfolio_weight"),
                ("cost_breakdown", "cost_breakdown"),
                ("actual_net_return_percent", "actual_net_return_percent"),
                (
                    "scout_portfolio_configuration",
                    "scout_portfolio_configuration",
                ),
            ] {
                leg[target] = row[source].clone();
            }
            leg["net_return_percent"] = json!(net_return);
        }
        let mut pair = json!({
            "pair_id": format!("{comparison_id}|{}|{baseline_id}|{variant_id}", variant["exit_scenario"].as_str().unwrap_or_default()),
            "comparison_id": comparison_id,
            "evidence_group_id": variant["structure_attribution"]["opportunity_cluster_id"]
                .as_str()
                .filter(|value| !value.is_empty())
                .unwrap_or(if sample_group_id.is_empty() {
                    comparison_id
                } else {
                    sample_group_id
                }),
            "sample_group_id": if sample_group_id.is_empty() { Value::Null } else { json!(sample_group_id) },
            "signal_timestamp_ms": signal_timestamp_ms,
            "evaluated_timestamp_ms": variant["evaluated_timestamp_ms"],
            "label_window_start_timestamp_ms": variant["signal_timestamp_ms"],
            "label_window_end_timestamp_ms": label_window_end_timestamp_ms,
            "label_window_status": if label_window_end_timestamp_ms.is_some() { "observed_for_both_arms" } else { "missing_for_one_or_both_arms" },
            "utc_day": signal_timestamp_ms.map(|timestamp| timestamp / 86_400_000),
            "symbol": variant["symbol"],
            "strategy": variant["strategy"],
            "market_regime": variant["market_regime"],
            "exit_scenario": variant["exit_scenario"],
            "candidate_search_found": candidate_search_found,
            "baseline": baseline_leg,
            "candidate": candidate_leg,
            "executablePathEvidence": {
                "baseline": baseline_path,
                "candidate": candidate_path,
                "comparisonEligible": paired_path_eligible,
            },
            "net_return_delta_percent": (paired_path_eligible && baseline_cost_complete && candidate_cost_complete)
                .then(|| candidate_return.zip(baseline_return).map(|(candidate, baseline)| candidate - baseline))
                .flatten(),
            "cost_status": if baseline_cost_complete && candidate_cost_complete { "complete_for_both_arms" } else if both_cost_breakdowns_present { "partial_for_both_arms" } else { "one_or_both_arms_missing_cost_breakdown" },
            "actual_execution_evidence_eligible": actual_execution_evidence_eligible,
        });
        if baseline["structure_attribution"].is_object() {
            pair["baseline"]["structure_attribution"] = baseline["structure_attribution"].clone();
        }
        if let Some(disposition) = baseline["structure_evidence_disposition"].as_str() {
            pair["baseline"]["structure_evidence_disposition"] = json!(disposition);
        }
        if variant["structure_attribution"].is_object() {
            pair["candidate"]["structure_attribution"] = variant["structure_attribution"].clone();
        }
        if let Some(disposition) = variant["structure_evidence_disposition"].as_str() {
            pair["candidate"]["structure_evidence_disposition"] = json!(disposition);
        }
        if variant["structure_policy_reference"].is_object() {
            pair["candidate"]["structure_policy_reference"] =
                variant["structure_policy_reference"].clone();
            pair["structure_policy_reference"] = variant["structure_policy_reference"].clone();
        }
        pair["structure_attribution"] = variant["structure_attribution"].clone();
        pair["structure_evidence_disposition"] = json!(
            variant["structure_evidence_disposition"]
                .as_str()
                .unwrap_or("untested")
        );
        pair["sourceEventIds"] = json!([baseline["source_event_id"], variant["source_event_id"]]);
        pair["baselineSourceEventId"] = baseline["source_event_id"].clone();
        pair["candidateSourceEventId"] = variant["source_event_id"].clone();
        pair["direction"] = json!(replay_direction(variant["learning_context"].as_str()));
        pair["horizon_seconds"] = variant["horizon_seconds"]
            .as_u64()
            .or_else(|| {
                variant["exit_scenario"]
                    .as_str()
                    .and_then(|scenario| scenario.strip_prefix("horizon-"))
                    .and_then(|horizon| horizon.parse::<u64>().ok())
            })
            .into();
        pairs.push(pair);
        paired_variants.insert(variant_id.to_owned());
    }
    pairs.sort_by(|left, right| {
        left["signal_timestamp_ms"]
            .as_u64()
            .cmp(&right["signal_timestamp_ms"].as_u64())
            .then_with(|| {
                left["evidence_group_id"]
                    .as_str()
                    .cmp(&right["evidence_group_id"].as_str())
            })
            .then_with(|| left["pair_id"].as_str().cmp(&right["pair_id"].as_str()))
    });
    let cost_complete_pairs = pairs
        .iter()
        .filter(|pair| pair["cost_status"] == "complete_for_both_arms")
        .count();
    let outcomes_history_complete = source_history_complete(outcomes);
    let searches_history_complete = source_history_complete(searches);
    let period_rows =
        build_observed_period_rows(&pairs, outcomes_history_complete, searches_history_complete);
    let portfolio_interval_rows = portfolio_intervals_response["intervals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let (flat_cash_periods, portfolio_interval_annotations) =
        build_pm_portfolio_cash_periods(portfolio_intervals_response, &portfolio_interval_rows);
    let cash_period_status = if !flat_cash_periods.is_empty() {
        "pm_internal_complete_flat_intervals_only"
    } else if portfolio_intervals_response["coverage"] == "not_requested" {
        "portfolio_interval_endpoint_not_requested"
    } else {
        "no_pm_internal_complete_flat_intervals"
    };
    let pairs_missing_search_selection = pairs
        .iter()
        .filter(|pair| pair["candidate_search_found"] != true)
        .count();
    let pairs_missing_complete_costs = pairs.len().saturating_sub(cost_complete_pairs);
    let pairs_missing_utc_day = pairs
        .iter()
        .filter(|pair| pair["utc_day"].as_u64().is_none())
        .count();
    let pairs_missing_arm_returns = pairs
        .iter()
        .filter(|pair| {
            pair["baseline"]["net_return_percent"].as_f64().is_none()
                || pair["candidate"]["net_return_percent"].as_f64().is_none()
        })
        .count();
    let pairs_missing_allocation_metadata = pairs
        .iter()
        .filter(|pair| {
            pair["baseline"]["notional_usd"].as_f64().is_none()
                || pair["baseline"]["portfolio_weight"].as_f64().is_none()
                || pair["candidate"]["notional_usd"].as_f64().is_none()
                || pair["candidate"]["portfolio_weight"].as_f64().is_none()
        })
        .count();
    let pairs_with_complete_executable_path = pairs
        .iter()
        .filter(|pair| pair["executablePathEvidence"]["comparisonEligible"] == true)
        .count();
    let pairs_with_unknown_executable_path = pairs
        .iter()
        .filter(|pair| {
            pair["executablePathEvidence"]["baseline"]["evidence"]["status"] == "unknown"
                || pair["executablePathEvidence"]["candidate"]["evidence"]["status"] == "unknown"
        })
        .count();
    let config = crate::ScoutWalkForwardReplayConfig::default();
    let dataset_hash = replay_dataset_hash(outcomes, searches, &config.config_hash());
    let run_id = format!("scout-replay-v{}-{dataset_hash}", config.config_version);
    let rolling_origin = build_rolling_origin_folds(&pairs, &config);
    let out_of_sample_inference = crate::walk_forward_statistics::summarize_oos_candidate(
        &[],
        "",
        false,
        false,
        config.bootstrap_replicates,
        config.expected_block_length_days,
    );
    let spa_inference = crate::walk_forward_statistics::stationary_bootstrap_spa(
        &[],
        false,
        false,
        config.bootstrap_replicates,
        config.expected_block_length_days,
        config.spa_minimum_day_clusters,
    );
    let coverage = json!({
        "outcomesRead": outcomes["coverage"]["returnedRecords"],
        "searchesRead": searches["coverage"]["returnedRecords"],
        "outcomesHistoryStatus": if outcomes_history_complete { "complete" } else { "incomplete_or_unreported" },
        "searchesHistoryStatus": if searches_history_complete { "complete" } else { "incomplete_or_unreported" },
        "sourceHistoryComplete": outcomes_history_complete && searches_history_complete,
        "matchedPairs": pairs.len(),
        "duplicatePairedObservationsSuppressed": duplicate_pairs_suppressed,
        "unpairedVariantOutcomes": variant_rows.len().saturating_sub(paired_variants.len()),
        "ambiguousVariantMatches": ambiguous_variant_matches,
        "pairsWithCostBreakdowns": cost_complete_pairs,
        "pairsMissingCompleteCostBreakdowns": pairs_missing_complete_costs,
        "pairsMissingSelectedSearchEvidence": pairs_missing_search_selection,
        "pairsMissingUtcDay": pairs_missing_utc_day,
        "pairsMissingArmReturns": pairs_missing_arm_returns,
        "pairsMissingAllocationMetadata": pairs_missing_allocation_metadata,
        "pairsWithCompleteExecutablePathEvidence": pairs_with_complete_executable_path,
        "pairsMissingExecutableMarkPathEvidence": pairs.len().saturating_sub(pairs_with_complete_executable_path),
        "pairsWithUnknownExecutablePathEvidence": pairs_with_unknown_executable_path,
        "pairsWithPartialCostBreakdowns": pairs
            .iter()
            .filter(|pair| pair["cost_status"] == "partial_for_both_arms")
            .count(),
        "cashPeriodStatus": cash_period_status,
        "cashPeriodsEmitted": flat_cash_periods.len(),
        "portfolioEvidenceIntervalsRead": portfolio_interval_rows.len(),
        "portfolioEvidenceIntervalCoverage": portfolio_intervals_response["coverage"].as_str().unwrap_or("unknown"),
        "portfolioEvidenceIntervalsEndpointTruncated": portfolio_intervals_response["truncated"].as_bool().unwrap_or(true),
        "portfolioEvidenceIntervalsInternallyComplete": portfolio_interval_rows.iter().filter(|interval| interval["complete"] == true).count(),
        "portfolioEvidenceIntervalsWithGaps": portfolio_interval_annotations.iter().filter(|row| row["stream_gap_reason"].is_string()).count(),
        "independentExecutionLedgerReconciled": false,
        "portfolioReturnEstimatesAvailable": false,
        "portfolioReturnEstimatesBlockedReason": "complete_candidate_baseline_portfolio_timeline_not_established",
        "quantitativeEligibility": "blocked_pending_independent_reconciliation",
        "utcPeriodsObserved": period_rows.len(),
        "utcPeriodStatus": if outcomes_history_complete && searches_history_complete && pairs_missing_utc_day == 0 { "observed_pairs_only_missing_periods_unresolved" } else { "incomplete_or_unreported_source_period_coverage" },
        "noPositionEvidenceRecords": 0,
    });
    let dependence_aware_inference = json!({
        "status": "unavailable_until_complete_portfolio_timeline",
        "bootstrapMethod": config.bootstrap_method,
        "bootstrapReplicates": config.bootstrap_replicates,
        "expectedBlockLengthDays": config.expected_block_length_days,
        "spaMinimumDayClusters": config.spa_minimum_day_clusters,
        "selectedCandidate": out_of_sample_inference,
        "searchedFamilySpa": spa_inference,
    });
    let pm_portfolio_evidence_intervals = json!({
        "schemaVersion": portfolio_intervals_response["schema_version"],
        "coverage": portfolio_intervals_response["coverage"],
        "truncated": portfolio_intervals_response["truncated"],
        "nextAfterMs": portfolio_intervals_response["next_after_ms"],
        "quantitativeEligibility": "blocked_pending_independent_reconciliation",
        "independentExecutionLedgerReconciled": false,
        "intervals": portfolio_interval_annotations,
    });
    let structure_catalogue_coverage = structure_catalogue_coverage(&pairs);
    let mut replay = json!({
        "runId": run_id,
        "datasetHash": dataset_hash,
        "datasetVersion": 1,
        "configVersion": config.config_version,
        "configHash": config.config_hash(),
        "status": "incomplete",
        "selectionAvailable": false,
        "selectionUnavailableReason": "complete time-aligned portfolio streams and observed flat periods are required before candidate selection",
        "coverage": coverage,
        "dependenceAwareInference": dependence_aware_inference,
        "rollingOrigin": rolling_origin,
        "alignedUtcPeriodRows": period_rows,
        "pmPortfolioEvidenceIntervals": pm_portfolio_evidence_intervals,
        "actionScopedPortfolioEvidence": portfolio_intervals_response
            ["action_scoped_portfolio_evidence"].clone(),
        "pmPortfolioCashPeriods": flat_cash_periods,
        "pairedObservations": pairs,
    });
    replay["coverage"]["sourceHistoryStartAtMs"] = json!(source_history_start_ms);
    replay["coverage"]["outcomesBeforeSourceHistoryStart"] =
        json!(outcomes_before_source_history_start);
    replay["structureCatalogueCoverage"] = structure_catalogue_coverage;
    let (structure_assessments, structure_assessments_truncated) =
        structure_policy_assessments(&pairs, &run_id);
    replay["structurePolicyAssessments"] = structure_assessments;
    replay["structurePolicyAssessmentsTruncated"] = json!(structure_assessments_truncated);
    replay
}

/// Compact descriptive assessments keyed by exact profile, detector and
/// context. These summaries never publish or select a structure policy.
fn structure_policy_assessments(pairs: &[Value], run_id: &str) -> (Value, bool) {
    const MAX_ASSESSMENTS: usize = 2_048;
    let mut grouped = BTreeMap::<
        String,
        (
            Value,
            BTreeMap<String, (bool, Option<f64>)>,
            BTreeSet<String>,
            u64,
            BTreeMap<String, strategy::StructureScoutArmEvidence>,
            BTreeMap<String, Value>,
        ),
    >::new();
    for pair in pairs {
        let attribution = pair["candidate"]["structure_attribution"]
            .as_object()
            .map(|_| &pair["candidate"]["structure_attribution"])
            .unwrap_or(&pair["structure_attribution"]);
        let Some(cluster) = attribution["opportunity_cluster_id"].as_str() else {
            continue;
        };
        let (
            Some(catalogue_id),
            Some(detector_id),
            Some(detector_version),
            Some(variant_id),
            Some(parameters_hash),
        ) = (
            attribution["catalogue_id"].as_str(),
            attribution["detector_id"].as_str(),
            attribution["detector_version"].as_str(),
            attribution["variant_id"].as_str(),
            attribution["parameters_sha256"].as_str(),
        )
        else {
            continue;
        };
        let profile_id = pair["candidate"]["profile_id"].as_str().unwrap_or_default();
        let profile_version = pair["candidate"]["profile_version"]
            .as_u64()
            .unwrap_or_default();
        if profile_id.is_empty() || profile_version == 0 {
            continue;
        }
        let Ok(parameters) = serde_json::from_value::<Option<BTreeMap<String, f64>>>(
            attribution["parameters"].clone(),
        ) else {
            continue;
        };
        let Ok(context) = serde_json::from_value::<Option<strategy::StructureAttributionContext>>(
            attribution["context"].clone(),
        ) else {
            continue;
        };
        let arm_evidence = context
            .as_ref()
            .and_then(|context| context.scout_arm_evidence.clone())
            .filter(strategy::StructureScoutArmEvidence::is_valid);
        // Exact geometry remains on paired opportunity outcomes; policy
        // grouping uses only reusable timeframe/direction/regime/horizon.
        let context = context.map(|context| context.policy_scope());
        let identity_value = strategy::StructurePolicyIdentity {
            schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
            catalogue_id: catalogue_id.to_owned(),
            detector_id: detector_id.to_owned(),
            detector_version: detector_version.to_owned(),
            variant_id: variant_id.to_owned(),
            parameters_sha256: parameters_hash.to_owned(),
            parameters,
            context,
        };
        if !identity_value.is_valid()
            || (identity_value.parameters.is_some() && !identity_value.has_verified_parameters())
        {
            continue;
        }
        let identity = serde_json::to_value(identity_value).unwrap_or(Value::Null);
        let context = identity["context"].clone();
        let key_value = json!({
            "symbol":pair["symbol"], "strategy":pair["strategy"],
            "profile_id":profile_id, "profile_version":profile_version,
            "direction":pair["direction"], "market_regime":pair["market_regime"],
            "timeframe":context["timeframe"], "horizon_seconds":pair["horizon_seconds"],
            "policy_reference":pair["candidate"]["structure_policy_reference"],
            "action_sha256":pair["candidate"]["cost_breakdown"]["executable_arm_evidence"]
                ["actual_fill_disposition"]["evidence"]["scout_execution_assignment"]["action"]["action_sha256"],
            "policy_action":pair["candidate"]["cost_breakdown"]["executable_arm_evidence"]
                ["actual_fill_disposition"]["evidence"]["scout_execution_assignment"]["action"],
            "identity":identity,
        });
        let key = serde_json::to_string(&key_value).unwrap_or_default();
        let entry = grouped.entry(key).or_insert_with(|| {
            (
                key_value,
                BTreeMap::new(),
                BTreeSet::new(),
                0,
                BTreeMap::new(),
                BTreeMap::new(),
            )
        });
        if let Some(arm_evidence) = arm_evidence {
            entry
                .4
                .entry(arm_evidence.arm_id.clone())
                .or_insert(arm_evidence);
        }
        for leg_name in ["baseline", "candidate"] {
            let leg = &pair[leg_name];
            let Some(raw_evidence) = leg["cost_breakdown"]["executable_arm_evidence"].as_object()
            else {
                continue;
            };
            let raw_evidence = Value::Object(raw_evidence.clone());
            let contract = serde_json::from_value::<strategy::ExecutableAlternativeEvidence>(
                raw_evidence.clone(),
            );
            let source_complete = contract
                .as_ref()
                .is_ok_and(|contract| contract.is_source_lineage_complete());
            let abstention = contract.as_ref().is_ok_and(|contract| {
                contract.disposition == strategy::ExecutableEvidenceDisposition::Abstention
            });
            let exact_profile = leg["profile_id"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
                && leg["profile_version"]
                    .as_u64()
                    .is_some_and(|value| value > 0);
            let exact_opportunity = leg["opportunity_id"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty());
            let exact_trade = leg["trade_id"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty());
            let expected_role_matches = match leg_name {
                "baseline" => raw_evidence["arm_role"] == "baseline",
                _ => matches!(
                    raw_evidence["arm_role"].as_str(),
                    Some("candidate" | "variant" | "context")
                ),
            };
            let exact_comparison = pair["comparison_id"].as_str().is_some_and(|comparison| {
                raw_evidence["comparison_id"].as_str() == Some(comparison)
            });
            let exact_symbol = raw_evidence["symbol"] == pair["symbol"];
            let contract_eligible = contract
                .as_ref()
                .is_ok_and(|contract| contract.is_certification_eligible());
            let eligible = exact_profile
                && exact_opportunity
                && exact_trade
                && expected_role_matches
                && exact_comparison
                && exact_symbol
                && contract_eligible;
            let identity = json!({
                "comparison_id":raw_evidence["comparison_id"],
                "arm_id":raw_evidence["arm_id"],
                "arm_role":raw_evidence["arm_role"],
                "symbol":raw_evidence["symbol"],
                "profile_id":leg["profile_id"],
                "profile_version":leg["profile_version"],
                "opportunity_id":leg["opportunity_id"],
                "trade_id":leg["trade_id"],
                "source_event_id":leg["source_event_id"],
            });
            let key = serde_json::to_string(&identity).unwrap_or_default();
            let blockers = [
                if abstention && source_complete {
                    Some("explicit_no_order_has_no_realized_trade_return")
                } else if !contract_eligible {
                    Some("actual_arm_contract_incomplete_synthetic_or_stale")
                } else {
                    None
                },
                if !exact_comparison {
                    Some("comparison_id_mismatch_or_missing")
                } else {
                    None
                },
                if !expected_role_matches {
                    Some("arm_role_mismatch")
                } else {
                    None
                },
                if !exact_profile {
                    Some("exact_profile_identity_missing")
                } else {
                    None
                },
                if !exact_opportunity {
                    Some("exact_opportunity_identity_missing")
                } else {
                    None
                },
                if !exact_trade {
                    Some("exact_trade_identity_missing")
                } else {
                    None
                },
                if !exact_symbol {
                    Some("symbol_mismatch")
                } else {
                    None
                },
                if eligible && !leg["actual_net_return_percent"].is_number() {
                    Some("actual_net_return_missing")
                } else {
                    None
                },
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
            entry.5.entry(key).or_insert_with(|| json!({
                "identity":identity,
                "evidence":raw_evidence,
                "evidence_disposition":if eligible { "complete" } else if abstention && source_complete { "abstention_no_order" } else { "ineligible" },
                "eligible_for_actual_outcome_pair":eligible,
                "net_return_percent":if eligible { leg["actual_net_return_percent"].clone() } else { Value::Null },
                "blockers":blockers,
            }));
        }
        for decision in pair["abstentionDecisionEvidence"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let evidence = &decision["evidence"];
            let receipt = &evidence["actual_fill_disposition"]["evidence"];
            let identity = json!({
                "comparison_id":evidence["comparison_id"],
                "arm_id":evidence["arm_id"],
                "arm_role":"abstention",
                "symbol":evidence["symbol"],
                "profile_id":receipt["profile_id"],
                "profile_version":receipt["profile_version"],
                "opportunity_cluster_id":evidence["opportunity_cluster_id"],
                "source_event_id":receipt["source_insight_event_id"],
            });
            let key = serde_json::to_string(&identity).unwrap_or_default();
            entry.5.entry(key).or_insert_with(|| json!({
                "identity":identity,
                "evidence":evidence,
                "evidence_disposition":"abstention_no_order",
                "eligible_for_actual_outcome_pair":false,
                "net_return_percent":null,
                "realized_pnl_usd":null,
                "candidate_vs_abstention_after_cost_delta_percent":decision["candidate_vs_abstention_after_cost_delta_percent"],
                "candidate_vs_abstention_status":decision["candidate_vs_abstention_status"],
                "blockers":["explicit_no_order_has_no_realized_trade_return"]
            }));
        }
        // A cluster contributes once; incomplete cost evidence cannot be
        // counted as a complete observation for uncertainty calculations.
        let delta = pair["net_return_delta_percent"].as_f64();
        let complete_observation = pair["cost_status"] == "complete_for_both_arms"
            && pair["actual_execution_evidence_eligible"] == true
            && delta.is_some();
        let cluster_observation = entry.1.entry(cluster.to_owned()).or_insert((false, None));
        if complete_observation && !cluster_observation.0 {
            *cluster_observation = (true, delta);
        }
        for source_event_id in pair["sourceEventIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if entry.2.len() < 256 {
                entry.2.insert(source_event_id.to_owned());
            }
        }
        entry.3 = entry
            .3
            .max(pair["evaluated_timestamp_ms"].as_u64().unwrap_or_default());
    }
    let truncated = grouped.len() > MAX_ASSESSMENTS;
    let assessments = grouped.into_values().take(MAX_ASSESSMENTS).map(|(key, clusters, source_event_ids, as_of_ms, arm_evidence, actual_execution_evidence)| {
        let values = clusters.values().filter_map(|(complete, delta)| (*complete).then_some(*delta).flatten()).collect::<Vec<_>>();
        let mean = (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64);
        let variance = (values.len() > 1).then(|| {
            let mean = mean.unwrap_or_default();
            values.iter().map(|value| (value - mean).powi(2)).sum::<f64>() / (values.len() - 1) as f64
        });
        let identity = key["identity"].clone();
        let is_rev_sfp = identity["catalogue_id"] == "REV-SFP";
        let disposition = if values.len() < 2 { "incomplete" } else if mean.unwrap_or_default() > 0.0 { "positive" } else if mean.unwrap_or_default() < 0.0 { "negative" } else { "incomplete" };
        let mut blockers = vec!["not_independently_certified".to_owned()];
        if is_rev_sfp {
            // Paired Scout replay supplies descriptive net-cost observations,
            // not the independent verifier result or the entry/exit
            // alternatives required to publish a policy. Keep baseline active
            // until those source contracts are present.
            blockers.push("independent_strict_validator_reference_missing".into());
            blockers.push("strict_certificate_source_lineage_missing".into());
            blockers.push("action_specific_independent_certificate_missing".into());
            blockers.push("generic_profile_walk_forward_certificate_not_action_qualified".into());
            blockers.push("paired_entry_timing_alternative_evidence_missing".into());
            blockers.push("stop_target_trailing_alternative_evidence_missing".into());
            blockers.push("candidate_policy_not_selected_baseline_preserved".into());
            blockers.push("policy_rejected_not_selected".into());
        }
        if clusters.values().any(|(complete, _)| !complete) { blockers.push("incomplete_cost_clusters_present".into()); }
        if identity["parameters"].is_null() { blockers.push("detector_parameters_unverified_hash_only".into()); }
        if source_event_ids.len() == 256 { blockers.push("source_event_ids_may_be_truncated".into()); }
        if arm_evidence.values().any(|arm| arm.status == "untested") {
            blockers.push("structural_alternative_arm_unscored".into());
        }
        let mut assessment = json!({
            "symbol":key["symbol"], "strategy":key["strategy"],
            "profile_id":key["profile_id"], "profile_version":key["profile_version"],
            "direction":key["direction"], "market_regime":key["market_regime"],
            "timeframe":key["timeframe"], "horizon_seconds":key["horizon_seconds"],
            "identity":identity, "disposition":disposition,
            "action_sha256":key["action_sha256"],
            "policy_action":key["policy_action"],
            "sample_count":clusters.len(), "opportunity_cluster_count":clusters.len(),
            "policy_reference":key["policy_reference"],
            "complete_cost_clusters":values.len(), "incomplete_cost_clusters":clusters.len()-values.len(),
            "paired_net_delta_mean_percent":mean,
            "paired_net_delta_sample_variance_percent2":variance,
            "uncertainty_status":if variance.is_some(){"nominal_independent_unadjusted"}else{"insufficient_complete_clusters"},
            "evidence_run_id":run_id, "source_certificate_id":null,
            "source_certificate_hash":null, "source_event_ids":source_event_ids,
            "alternative_arm_evidence":arm_evidence.into_values().take(64).collect::<Vec<_>>(),
            "actual_execution_evidence":actual_execution_evidence.into_values().take(128).collect::<Vec<_>>(),
            "blockers":blockers, "as_of_ms":as_of_ms
        });
        if is_rev_sfp {
            assessment["policy_status"] = json!("rejected_not_selected");
            assessment["publication_eligible"] = json!(false);
            assessment["selected"] = json!(false);
            assessment["baseline_preserved"] = json!(true);
            assessment["qualified_policy_reference"] = Value::Null;
        }
        assessment
    }).collect::<Vec<_>>();
    (json!(assessments), truncated)
}

pub(crate) fn refresh_structure_policy_assessments(replay: &mut Value) {
    let run_id = replay["structureReplayId"]
        .as_str()
        .or_else(|| replay["runId"].as_str())
        .unwrap_or_default();
    let pairs = replay["pairedObservations"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let (assessments, truncated) = structure_policy_assessments(pairs, run_id);
    let action_portfolio_complete = action_scoped_portfolio_evidence_is_complete(
        &replay["actionScopedPortfolioEvidence"],
    );
    let mut assessments = assessments;
    if !action_portfolio_complete {
        for assessment in assessments.as_array_mut().into_iter().flatten() {
            if assessment["identity"]["catalogue_id"] == "REV-SFP" {
                let blockers = assessment["blockers"].as_array_mut();
                if let Some(blockers) = blockers {
                    if !blockers.iter().any(|blocker| {
                        blocker == "action_scoped_portfolio_cash_period_lineage_missing"
                    }) {
                        blockers.push(json!("action_scoped_portfolio_cash_period_lineage_missing"));
                    }
                }
            }
        }
        replay["actionScopedPortfolioEvidenceStatus"] =
            json!("incomplete_action_scoped_cash_period_evidence");
    } else {
        replay["actionScopedPortfolioEvidenceStatus"] = json!("complete");
    }
    replay["structurePolicyAssessments"] = assessments;
    replay["structurePolicyAssessmentsTruncated"] = json!(truncated);
}

/// A producer status string is not a certificate input. Re-check the bounded
/// PM projection before allowing the Learning action validator to consume it.
/// In particular, complete account-level periods cannot stand in for an exact
/// action portfolio, and a missing arm/flat day must remain incomplete.
fn action_scoped_portfolio_evidence_is_complete(evidence: &Value) -> bool {
    let nonempty = |value: &Value| value.as_str().is_some_and(|text| !text.trim().is_empty());
    if evidence["schema_version"].as_u64() != Some(1)
        || evidence["status"] != "complete"
        || !nonempty(&evidence["source_epoch"])
        || evidence["source_cursor_end"].as_u64().is_none_or(|cursor| cursor == 0)
        || evidence["source_record_ids"]
            .as_array()
            .is_none_or(|ids| ids.is_empty() || ids.iter().any(|id| !nonempty(id)))
        || evidence["blockers"]
            .as_array()
            .is_none_or(|blockers| !blockers.is_empty())
    {
        return false;
    }
    let Some(comparisons) = evidence["comparisons"].as_array() else {
        return false;
    };
    !comparisons.is_empty()
        && comparisons.iter().all(|comparison| {
            let Some(source_events) = comparison["source_event_ids"].as_array() else {
                return false;
            };
            let Some(insight_events) = comparison["source_insight_event_ids"].as_array() else {
                return false;
            };
            let Some(clusters) = comparison["opportunity_cluster_ids"].as_array() else {
                return false;
            };
            let Some(baseline_days) = comparison["baseline_daily_portfolio_returns"].as_array()
            else {
                return false;
            };
            let Some(candidate_days) = comparison["candidate_daily_portfolio_returns"].as_array()
            else {
                return false;
            };
            let arms_are_complete = |arms: &Value, expected_role: &str| {
                arms.as_array().is_some_and(|arms| {
                    !arms.is_empty()
                        && arms.iter().all(|arm| {
                            arm["arm_role"] == expected_role
                                && nonempty(&arm["arm_id"])
                                && nonempty(&arm["action_sha256"])
                                && arm["complete"] == true
                                && arm["synthetic"] == false
                                && arm["fill_count"].as_u64().is_some_and(|count| count > 0)
                                && arm["reconciled_fill_count"] == arm["fill_count"]
                                && arm["known_fee_count"] == arm["fill_count"]
                                && arm["paper_exchange_fee_match_count"] == arm["fill_count"]
                                && arm["opening_cash_usd"].as_f64().is_some_and(f64::is_finite)
                                && arm["closing_cash_usd"].as_f64().is_some_and(f64::is_finite)
                                && arm["source_epoch"].as_str().is_some_and(|epoch| !epoch.is_empty())
                                && arm["source_cursor_start"].as_u64().is_some()
                                && arm["source_cursor_end"].as_u64().is_some_and(|cursor| cursor > 0)
                                && arm["source_record_ids"].as_array().is_some_and(|ids| {
                                    !ids.is_empty() && ids.iter().all(|id| nonempty(id))
                                })
                                && arm["flat_days_utc"].as_array().is_some()
                                && arm["daily_portfolio_returns"].as_array().is_some_and(|days| {
                                    !days.is_empty()
                                        && days.iter().all(|day| {
                                            day["complete"] == true
                                                && day["blockers"].as_array().is_some_and(Vec::is_empty)
                                                && day["source_record_ids"].as_array().is_some_and(|ids| {
                                                    !ids.is_empty() && ids.iter().all(|id| nonempty(id))
                                                })
                                                && day["baseline_return_pct"].as_f64().is_some_and(f64::is_finite)
                                                && day["candidate_return_pct"].as_f64().is_some_and(f64::is_finite)
                                        })
                                })
                                && arm["blockers"].as_array().is_some_and(Vec::is_empty)
                        })
                })
            };
            !source_events.is_empty()
                && source_events.iter().all(|id| nonempty(id))
                && !insight_events.is_empty()
                && insight_events.iter().all(|id| nonempty(id))
                && !clusters.is_empty()
                && clusters.iter().all(|id| nonempty(id))
                && comparison["blockers"].as_array().is_some_and(Vec::is_empty)
                && !baseline_days.is_empty()
                && baseline_days == candidate_days
                && arms_are_complete(&comparison["baseline_arms"], "baseline")
                && arms_are_complete(&comparison["candidate_arms"], "candidate")
        })
}

/// Attach source-backed no-order decisions to the exact paired opportunity.
/// These records inform comparison against abstention but never contribute a
/// realized return or an execution certificate.
pub(crate) fn attach_scout_abstention_decisions(
    replay: &mut Value,
    abstentions: &[Value],
) {
    let Some(pairs) = replay["pairedObservations"].as_array_mut() else {
        return;
    };
    for pair in pairs {
        let comparison_id = pair["comparison_id"].as_str();
        let cluster_id = pair["candidate"]["structure_attribution"]["opportunity_cluster_id"]
            .as_str()
            .or_else(|| pair["structure_attribution"]["opportunity_cluster_id"].as_str());
        let symbol = pair["symbol"].as_str();
        let source_events = pair["sourceEventIds"].as_array();
        let mut matched = Vec::new();
        for evidence in abstentions {
            let receipt = &evidence["actual_fill_disposition"]["evidence"];
            let receipt_profile = receipt["profile_id"].as_str();
            let receipt_version = receipt["profile_version"].as_u64();
            let pair_profile_matches = ["baseline", "candidate"].into_iter().any(|leg| {
                pair[leg]["source_profile_id"].as_str() == receipt_profile
                    && pair[leg]["source_profile_version"].as_u64() == receipt_version
                    || pair[leg]["profile_id"].as_str() == receipt_profile
                        && pair[leg]["profile_version"].as_u64() == receipt_version
            });
            let source_event_id = receipt["source_insight_event_id"].as_str();
            let source_event_matches = source_event_id.is_some_and(|event_id| {
                ["baseline", "candidate"].into_iter().any(|leg| {
                    pair[leg]["source_insight_event_id"].as_str() == Some(event_id)
                }) || source_events.is_some_and(|events| {
                    events.iter().any(|event| event.as_str() == Some(event_id))
                })
            });
            if evidence["arm_role"] == "abstention"
                && evidence["symbol"].as_str() == symbol
                && evidence["comparison_id"].as_str() == comparison_id
                && evidence["opportunity_cluster_id"].as_str() == cluster_id
                && pair_profile_matches
                && source_event_matches
                && serde_json::from_value::<strategy::ExecutableAlternativeEvidence>(
                    evidence.clone(),
                )
                .is_ok_and(|evidence| {
                    evidence.disposition == strategy::ExecutableEvidenceDisposition::Abstention
                        && evidence.is_source_lineage_complete()
                        && !evidence.is_certification_eligible()
                })
            {
                matched.push(evidence.clone());
            }
        }
        if !matched.is_empty() {
            let mut pair_decisions = Vec::with_capacity(matched.len());
            for evidence in matched {
                let candidate = &pair["candidate"];
                let candidate_evidence = serde_json::from_value::<
                    strategy::ExecutableAlternativeEvidence,
                >(candidate["cost_breakdown"]["executable_arm_evidence"].clone());
                let candidate_actual_return = candidate["actual_net_return_percent"].as_f64();
                let comparable_candidate = candidate_evidence.as_ref().is_ok_and(|evidence| {
                    evidence.is_certification_eligible()
                        && evidence.arm_role != "abstention"
                });
                pair_decisions.push(json!({
                    "evidence":evidence,
                    "status":"source_backed_no_order",
                    "realized_return_percent":null,
                    "realized_pnl_usd":null,
                    "comparison_return_semantics":"no_order_zero_exposure_not_realized_pnl",
                    "candidate_vs_abstention_after_cost_delta_percent":if comparable_candidate { candidate_actual_return } else { None },
                    "candidate_vs_abstention_status":if comparable_candidate && candidate_actual_return.is_some() { "available_candidate_actual_vs_no_order_zero_exposure" } else { "candidate_actual_after_cost_return_unavailable" },
                    "certification_eligible":false
                }));
            }
            pair["abstentionDecisionEvidence"] = json!(pair_decisions);
        }
    }
}

fn structure_catalogue_coverage(pairs: &[Value]) -> Value {
    const DISPOSITIONS: [&str; 7] = [
        "positive",
        "negative",
        "incomplete",
        "stale",
        "mismatched",
        "unsupported",
        "untested",
    ];
    let mut counts = strategy::structure_catalogue::STRUCTURE_CATALOGUE
        .iter()
        .map(|entry| {
            (
                entry.id,
                DISPOSITIONS
                    .into_iter()
                    .map(|disposition| (disposition, 0_u64))
                    .collect::<BTreeMap<_, _>>(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut unregistered_attributions = 0_u64;
    for pair in pairs {
        let attribution = pair["candidate"]["structure_attribution"]
            .as_object()
            .map(|_| &pair["candidate"]["structure_attribution"])
            .unwrap_or(&pair["structure_attribution"]);
        let Some(catalogue_id) = attribution["catalogue_id"].as_str() else {
            continue;
        };
        let Some(disposition_counts) = counts.get_mut(catalogue_id) else {
            unregistered_attributions = unregistered_attributions.saturating_add(1);
            continue;
        };
        let raw_disposition = pair["candidate"]["structure_evidence_disposition"]
            .as_str()
            .or_else(|| pair["structure_evidence_disposition"].as_str())
            .unwrap_or("untested");
        let disposition = match raw_disposition {
            "positive" => "positive",
            "negative" => "negative",
            "incomplete" => "incomplete",
            "stale" => "stale",
            "mismatched" => "mismatched",
            "unsupported" => "unsupported",
            "untested" => "untested",
            _ => "unsupported",
        };
        let count = disposition_counts.entry(disposition).or_default();
        *count = count.saturating_add(1);
    }
    let catalogue = strategy::structure_catalogue::STRUCTURE_CATALOGUE
        .iter()
        .map(|entry| {
            let disposition_counts = &counts[entry.id];
            let observed = disposition_counts
                .iter()
                .filter(|(_, count)| **count > 0)
                .map(|(disposition, _)| *disposition)
                .collect::<Vec<_>>();
            let pair_count = disposition_counts.values().copied().sum::<u64>();
            let capability =
                strategy::structure_catalogue::structure_catalogue_capability(entry.id);
            let current_disposition = if observed.is_empty() {
                match capability {
                    Some(
                        strategy::structure_catalogue::StructureCatalogueCapability::Unsupported,
                    ) => "unsupported",
                    Some(
                        strategy::structure_catalogue::StructureCatalogueCapability::Supported,
                    )
                    | None => "untested",
                }
            } else if observed.len() == 1 {
                observed[0]
            } else {
                "mixed"
            };
            let capability_label = match capability {
                Some(strategy::structure_catalogue::StructureCatalogueCapability::Supported) => {
                    "supported"
                }
                Some(strategy::structure_catalogue::StructureCatalogueCapability::Unsupported) => {
                    "unsupported"
                }
                None => "unknown",
            };
            let gap_reason = (pair_count == 0).then_some(match capability {
                Some(strategy::structure_catalogue::StructureCatalogueCapability::Unsupported) => {
                    "detector_not_implemented"
                }
                Some(strategy::structure_catalogue::StructureCatalogueCapability::Supported)
                | None => "no_attributed_structure_pair_observed",
            });
            json!({
                "catalogue_id":entry.id,
                "family":format!("{:?}", entry.family).to_lowercase(),
                "acquisition_capability":capability_label,
                "pair_count":pair_count,
                "disposition":current_disposition,
                "observed_dispositions":observed,
                "disposition_counts":disposition_counts,
                "acquisition_gap_reason":gap_reason
            })
        })
        .collect::<Vec<_>>();
    json!({
        "schema_version":1,
        "registry_count":catalogue.len(),
        "unregistered_attributions":unregistered_attributions,
        "catalogue":catalogue
    })
}

fn outcome_identity<'a>(row: &'a Value, field: &str) -> Option<&'a str> {
    row[field]
        .as_str()
        .or_else(|| row["lineage"][field].as_str())
}

fn replay_direction(context: Option<&str>) -> Option<&str> {
    let context = context?.strip_prefix("scout:")?.strip_suffix(":trade")?;
    let mut parts = context.split(':');
    let first = parts.next()?;
    let direction = if first == "v1" { parts.next()? } else { first };
    matches!(direction, "long" | "short").then_some(direction)
}

#[derive(Clone)]
struct ScoutPortfolioPosition {
    source_event_id: String,
    evidence_group_id: String,
    decision_id: String,
    opened_at_ms: u64,
    closed_at_ms: u64,
    notional_usd: f64,
    gross_return_percent: f64,
    entry_fee_percent: f64,
    exit_fee_percent: f64,
    net_return_percent: f64,
    source_quote_path: Value,
    fx_quote_path: Value,
    entry_fee_schedule_id: String,
    exit_fee_schedule_id: String,
    entry_fee_source_record_id: String,
    exit_fee_source_record_id: String,
}

/// Build arm scoped paper portfolios only when complete source rows resolve to
/// exact simulated decisions, quote/FX marks, costs, and configured capital.
/// This never reads PM account cash or promotes certificate status.
pub(super) fn build_scout_arm_portfolio_evidence(
    replay: &Value,
    source_instances: &Value,
    source_coverage: &Value,
) -> Value {
    let pairs = replay["pairedObservations"].as_array();
    let instances = source_instances["instances"].as_array();
    let source_instances_complete = source_instances["coverage"]["complete"] == true
        && source_instances["coverage"]["status"] == "complete"
        && source_instances["coverage"]["returnedRecords"].as_u64()
            == source_instances["coverage"]["totalDurableRecords"].as_u64()
        && source_instances["coverage"]["malformedRecords"] == 0
        && source_instances["coverage"]["sourceLineage"]["archiveCoverageComplete"] == true
        && source_instances["coverage"]["sourceLineage"]["historyStartAtMs"]
            == replay["coverage"]["sourceHistoryStartAtMs"];
    let mut scopes = Vec::new();
    for cohort in source_coverage["cohorts"].as_array().into_iter().flatten() {
        if cohort["profileId"] == cohort["sourceProfileId"] {
            // The source profile is the comparison baseline, not a candidate
            // search arm. It is simulated only alongside an exact candidate.
            continue;
        }
        let exact_history = cohort["historyCoverage"] == "complete";
        let exact_costs = cohort["costCoverage"] == "complete";
        let exact_search = cohort["searchFamilyCoverage"] == "complete";
        let Some(pair_rows) = pairs else { continue };
        let candidate_pairs = pair_rows
            .iter()
            .filter(|pair| pair_matches_cohort(pair, &pair["candidate"], cohort))
            .collect::<Vec<_>>();
        let expected_rows = cohort["sourceOutcomeCount"].as_u64();
        let pair_census_complete =
            expected_rows == Some(candidate_pairs.len() as u64) && !candidate_pairs.is_empty();
        let candidate = build_scout_arm_account(
            &candidate_pairs,
            "candidate",
            cohort,
            instances,
            source_instances_complete,
            source_coverage,
        );
        let baseline_profile_id = candidate_pairs
            .first()
            .and_then(|pair| pair["baseline"]["profile_id"].as_str());
        let baseline_cohort = source_coverage["cohorts"].as_array().and_then(|cohorts| {
            cohorts.iter().find(|candidate| {
                candidate["profileId"].as_str() == baseline_profile_id
                    && candidate["symbol"] == cohort["symbol"]
                    && candidate["strategy"] == cohort["strategy"]
                    && candidate["sourceProfileId"] == cohort["sourceProfileId"]
                    && candidate["sourceProfileVersion"] == cohort["sourceProfileVersion"]
                    && candidate["marketRegime"] == cohort["marketRegime"]
                    && candidate["direction"] == cohort["direction"]
                    && candidate["horizonSeconds"] == cohort["horizonSeconds"]
            })
        });
        let baseline_pairs = baseline_cohort.map_or_else(Vec::new, |base_cohort| {
            pair_rows
                .iter()
                .filter(|pair| pair_matches_cohort(pair, &pair["baseline"], base_cohort))
                .collect::<Vec<_>>()
        });
        let baseline_pair_opportunities_complete = exact_pair_opportunity_groups(&candidate_pairs)
            .zip(exact_pair_opportunity_groups(&baseline_pairs))
            .is_some_and(|(candidate_groups, baseline_groups)| candidate_groups == baseline_groups);
        let baseline_pair_census_complete = baseline_cohort.is_some_and(|base_cohort| {
            base_cohort["historyCoverage"] == "complete"
                && base_cohort["costCoverage"] == "complete"
                && base_cohort["sourceOutcomeCount"].as_u64() == Some(baseline_pairs.len() as u64)
        });
        let baseline = baseline_cohort.map_or_else(
            || json!({"status":"partial","reason":"exact_baseline_cohort_missing"}),
            |base_cohort| {
                if !baseline_pair_opportunities_complete {
                    return json!({
                        "status":"partial",
                        "reason":"baseline_pair_opportunity_census_mismatch",
                    });
                }
                // The baseline is the control for the candidate's selected
                // opportunity cohort. Bind its cash intervals to that exact
                // search evidence while retaining baseline outcome identity.
                let mut aligned_base_cohort = base_cohort.clone();
                aligned_base_cohort["searchFamilyCoverage"] =
                    cohort["searchFamilyCoverage"].clone();
                aligned_base_cohort["searchEvidenceRecordCount"] =
                    cohort["searchEvidenceRecordCount"].clone();
                aligned_base_cohort["searchEvidenceSourceIdsSha256"] =
                    cohort["searchEvidenceSourceIdsSha256"].clone();
                aligned_base_cohort["searchEvidenceProfileId"] = cohort["profileId"].clone();
                aligned_base_cohort["searchEvidenceProfileVersion"] =
                    cohort["profileVersion"].clone();
                build_scout_arm_account(
                    &baseline_pairs,
                    "baseline",
                    &aligned_base_cohort,
                    instances,
                    source_instances_complete,
                    source_coverage,
                )
            },
        );
        let complete = exact_history
            && exact_costs
            && exact_search
            && pair_census_complete
            && baseline_pair_opportunities_complete
            && baseline_pair_census_complete
            && candidate["status"] == "complete"
            && baseline["status"] == "complete";
        scopes.push(json!({
            "profileId": cohort["profileId"],
            "profileVersion": cohort["profileVersion"],
            "symbol": cohort["symbol"],
            "strategy": cohort["strategy"],
            "sourceProfileId": cohort["sourceProfileId"],
            "sourceProfileVersion": cohort["sourceProfileVersion"],
            "marketRegime": cohort["marketRegime"],
            "direction": cohort["direction"],
            "horizonSeconds": cohort["horizonSeconds"],
            "horizonScope": cohort["horizonScope"],
            "status": if complete { "complete" } else { "partial" },
            "sourceOutcomeCount": expected_rows,
            "pairedSourceOutcomeCount": candidate_pairs.len(),
            "candidate": candidate,
            "baseline": baseline,
            "blockers": {
                "sourceInstances": (!source_instances_complete).then_some("instance_source_history_incomplete"),
                "history": (!exact_history).then_some("source_history_incomplete"),
                "cost": (!exact_costs).then_some("source_cost_incomplete"),
                "search": (!exact_search).then_some("search_census_incomplete"),
                "pairCensus": (!pair_census_complete).then_some("paired_outcomes_do_not_cover_exact_source_census"),
            }
        }));
    }
    let complete = !scopes.is_empty() && scopes.iter().all(|scope| scope["status"] == "complete");
    json!({
        "schemaVersion": 1,
        "status": if complete { "complete" } else { "partial" },
        "capitalSource": "scout_configuration_max_positions_x_max_sample_notional_usd",
        "cashSource": "arm_scoped_modeled_cash_ledger",
        "scopes": scopes,
    })
}

fn exact_pair_opportunity_groups(pairs: &[&Value]) -> Option<BTreeSet<String>> {
    let groups = pairs
        .iter()
        .map(|pair| {
            pair["evidence_group_id"]
                .as_str()
                .filter(|group| !group.trim().is_empty())
                .map(str::to_owned)
        })
        .collect::<Option<BTreeSet<_>>>()?;
    (groups.len() == pairs.len() && !groups.is_empty()).then_some(groups)
}

fn pair_matches_cohort(pair: &Value, leg: &Value, cohort: &Value) -> bool {
    pair["symbol"] == cohort["symbol"]
        && pair["strategy"] == cohort["strategy"]
        && pair["market_regime"] == cohort["marketRegime"]
        && pair["direction"] == cohort["direction"]
        && pair["horizon_seconds"] == cohort["horizonSeconds"]
        && leg["profile_id"] == cohort["profileId"]
        && leg["source_profile_id"] == cohort["sourceProfileId"]
        && leg["source_profile_version"] == cohort["sourceProfileVersion"]
}

fn build_scout_arm_account(
    pairs: &[&Value],
    arm_name: &str,
    cohort: &Value,
    instances: Option<&Vec<Value>>,
    source_instances_complete: bool,
    source_coverage: &Value,
) -> Value {
    let Some(instances) = instances else {
        return json!({"status":"partial","reason":"instance_source_history_unavailable"});
    };
    if pairs.is_empty() || !source_instances_complete {
        return json!({"status":"partial","reason":"source_census_or_arm_outcomes_incomplete"});
    }
    let profile_id = cohort["profileId"].as_str().unwrap_or_default();
    let profile_version = cohort["profileVersion"].as_u64();
    let symbol = cohort["symbol"].as_str().unwrap_or_default();
    let strategy_name = cohort["strategy"].as_str().unwrap_or_default();
    let mut positions = Vec::with_capacity(pairs.len());
    let mut seen_decisions = BTreeSet::new();
    let mut seen_source_events = BTreeSet::new();
    let mut capital_configuration = None;
    for pair in pairs {
        let leg = &pair[arm_name];
        let Some(decision_id) = leg["decision_id"].as_str().filter(|id| !id.is_empty()) else {
            return json!({"status":"partial","reason":"arm_decision_identity_missing"});
        };
        let Some(outcome_source_id) = leg["source_event_id"].as_str().filter(|id| !id.is_empty())
        else {
            return json!({"status":"partial","reason":"arm_outcome_source_id_missing"});
        };
        if !seen_decisions.insert(decision_id.to_owned())
            || !seen_source_events.insert(outcome_source_id.to_owned())
        {
            return json!({"status":"partial","reason":"duplicate_arm_decision_or_outcome"});
        }
        let matches = instances
            .iter()
            .filter(|instance| {
                instance["decision_id"].as_str() == Some(decision_id)
                    && instance["symbol"].as_str() == Some(symbol)
                    && instance["strategy"].as_str() == Some(strategy_name)
                    && instance["source_insight_event_id"] == leg["source_insight_event_id"]
                    && instance["source_learning_profile_id"] == cohort["sourceProfileId"]
                    && instance["source_learning_profile_version"] == cohort["sourceProfileVersion"]
            })
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            return json!({"status":"partial","reason":"arm_outcome_does_not_join_one_exact_source_instance"});
        }
        let instance = matches[0];
        let Some(configuration) =
            exact_scout_capital_configuration(&instance["scout_portfolio_configuration"])
        else {
            return json!({"status":"partial","reason":"modeled_capital_configuration_missing_or_drifted"});
        };
        if capital_configuration
            .as_ref()
            .is_some_and(|existing: &Value| existing["configHash"] != configuration["configHash"])
        {
            return json!({"status":"partial","reason":"scout_capital_configuration_drift"});
        }
        capital_configuration = Some(configuration.clone());
        let expected_profile_id = leg["strategy_parameters"]
            .as_object()
            .and_then(|parameters| {
                serde_json::from_value::<BTreeMap<String, f64>>(Value::Object(parameters.clone()))
                    .ok()
            })
            .map(|parameters| strategy::profile_id(symbol, strategy_name, &parameters));
        if expected_profile_id.as_deref() != leg["profile_id"].as_str()
            || leg["profile_id"] != profile_id
            || profile_version.is_none()
            || leg["profile_version"].as_u64() != profile_version
            || pair["direction"] != "long"
        {
            return json!({"status":"partial","reason":"arm_profile_or_instrument_identity_mismatch"});
        }
        let cost_row = json!({"symbol":pair["symbol"],"cost_breakdown":leg["cost_breakdown"]});
        if !crate::walk_forward_coverage::complete_modeled_scout_cost(&cost_row) {
            return json!({"status":"partial","reason":"arm_execution_fee_fx_or_quote_path_incomplete"});
        }
        let cost = &leg["cost_breakdown"];
        let source_path = &cost["sourceQuotePathEvidence"];
        let fx_path = &cost["quoteCurrencyFxEvidence"];
        let Some(start_ms) = pair["signal_timestamp_ms"].as_u64() else {
            return json!({"status":"partial","reason":"arm_signal_timestamp_missing"});
        };
        let Some(closed_at_ms) = source_path["exitQuote"]["timestampMs"].as_u64() else {
            return json!({"status":"partial","reason":"arm_exit_mark_timestamp_missing"});
        };
        let quote_is_usd = cost["feeCurrency"] == "USD";
        let (entry_fx, exit_fx) = if quote_is_usd {
            (Some(1.0), Some(1.0))
        } else {
            (
                fx_path["entryQuote"]["ask"].as_f64(),
                fx_path["exitQuote"]["bid"].as_f64(),
            )
        };
        let entry_price = source_path["entryQuote"]["ask"].as_f64();
        let exit_price = source_path["exitQuote"]["bid"].as_f64();
        let entry_fee_rate = cost["entryFeeScheduleEvidence"]["schedule"]["taker_rate"].as_f64();
        let exit_fee_rate = cost["exitFeeScheduleEvidence"]["schedule"]["taker_rate"].as_f64();
        let source_gross_return = entry_price.zip(exit_price).zip(entry_fx.zip(exit_fx)).map(
            |((entry, exit), (entry_fx, exit_fx))| {
                (exit * exit_fx / (entry * entry_fx) - 1.0) * 100.0
            },
        );
        let source_entry_fee = entry_fee_rate.map(|rate| rate * 100.0);
        let source_exit_fee = exit_fee_rate
            .zip(entry_price.zip(exit_price))
            .zip(entry_fx.zip(exit_fx))
            .map(|((rate, (entry, exit)), (entry_fx, exit_fx))| {
                rate * exit * exit_fx / (entry * entry_fx) * 100.0
            });
        let (
            Some(notional_usd),
            Some(gross_return_percent),
            Some(entry_fee_percent),
            Some(exit_fee_percent),
            Some(net_return_percent),
        ) = (
            leg["notional_usd"].as_f64(),
            cost["grossReturnPercent"].as_f64(),
            cost["entryFeePercent"].as_f64(),
            cost["exitFeePercent"].as_f64(),
            cost["modeledNetReturnPercent"].as_f64(),
        )
        else {
            return json!({"status":"partial","reason":"arm_return_notional_or_itemized_cost_missing"});
        };
        let maximum_notional = configuration["maxSampleNotionalUsd"]
            .as_f64()
            .unwrap_or_default();
        let arithmetic_net = gross_return_percent - entry_fee_percent - exit_fee_percent;
        if !notional_usd.is_finite()
            || notional_usd <= 0.0
            || notional_usd > maximum_notional
            || start_ms >= closed_at_ms
            || !source_gross_return
                .is_some_and(|value| (gross_return_percent - value).abs() <= 1e-9)
            || !source_entry_fee.is_some_and(|value| (entry_fee_percent - value).abs() <= 1e-9)
            || !source_exit_fee.is_some_and(|value| (exit_fee_percent - value).abs() <= 1e-9)
            || (arithmetic_net - net_return_percent).abs() > 1e-9
            || (net_return_percent - leg["net_return_percent"].as_f64().unwrap_or(f64::NAN)).abs()
                > 1e-9
            || net_return_percent <= -100.0
        {
            return json!({"status":"partial","reason":"arm_cap_or_return_reconciliation_failed"});
        }
        let entry_quote = &source_path["entryQuote"];
        let entry_fx = entry_fx.unwrap_or(f64::NAN);
        let entry_price = entry_quote["ask"].as_f64().unwrap_or(f64::NAN);
        if !entry_price.is_finite()
            || entry_price <= 0.0
            || !entry_fx.is_finite()
            || entry_fx <= 0.0
        {
            return json!({"status":"partial","reason":"arm_entry_usd_conversion_missing"});
        }
        positions.push(ScoutPortfolioPosition {
            source_event_id: outcome_source_id.to_owned(),
            evidence_group_id: pair["evidence_group_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            decision_id: decision_id.to_owned(),
            opened_at_ms: start_ms,
            closed_at_ms,
            notional_usd,
            gross_return_percent,
            entry_fee_percent,
            exit_fee_percent,
            net_return_percent,
            source_quote_path: source_path.clone(),
            fx_quote_path: fx_path.clone(),
            entry_fee_schedule_id: cost["entryFeeScheduleEvidence"]["schedule"]["fee_schedule_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            exit_fee_schedule_id: cost["exitFeeScheduleEvidence"]["schedule"]["fee_schedule_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            entry_fee_source_record_id:
                cost["entryFeeScheduleEvidence"]["schedule"]["source_record_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            exit_fee_source_record_id:
                cost["exitFeeScheduleEvidence"]["schedule"]["source_record_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
        });
    }
    let Some(expected_parameters) = pairs
        .first()
        .and_then(|pair| pair[arm_name]["strategy_parameters"].as_object())
    else {
        return json!({"status":"partial","reason":"arm_parameter_identity_missing"});
    };
    let expected_direction = match cohort["direction"].as_str() {
        Some("long") => "bullish",
        Some("short") => "bearish",
        _ => return json!({"status":"partial","reason":"arm_direction_scope_invalid"}),
    };
    let source_start = cohort["historyStartAtMs"].as_u64();
    let mut relevant_instance_decisions = BTreeSet::new();
    for instance in instances.iter().filter(|instance| {
        instance["symbol"].as_str() == Some(symbol)
            && instance["strategy"].as_str() == Some(strategy_name)
            && instance["source_learning_profile_id"] == cohort["sourceProfileId"]
            && instance["source_learning_profile_version"] == cohort["sourceProfileVersion"]
            && instance["direction"].as_str() == Some(expected_direction)
            && instance["market_regime"] == cohort["marketRegime"]
            && instance["strategy_parameters"].as_object() == Some(expected_parameters)
    }) {
        let Some(timestamp) = instance["signal_timestamp"].as_u64() else {
            return json!({"status":"partial","reason":"source_instance_signal_time_missing"});
        };
        if source_start.is_some_and(|start| timestamp < start) {
            continue;
        }
        let Some(decision_id) = instance["decision_id"].as_str() else {
            return json!({"status":"partial","reason":"source_instance_decision_id_missing"});
        };
        if !relevant_instance_decisions.insert(decision_id.to_owned()) {
            return json!({"status":"partial","reason":"duplicate_exact_profile_source_instance"});
        }
    }
    if relevant_instance_decisions != seen_decisions {
        return json!({"status":"partial","reason":"current_source_instance_census_does_not_match_arm_outcomes"});
    }
    let Some(source_start) = cohort["historyStartAtMs"].as_u64() else {
        return json!({"status":"partial","reason":"source_history_start_missing"});
    };
    let ledger = simulate_scout_cash_ledger(
        positions,
        capital_configuration.clone().unwrap_or_default(),
        source_start,
    );
    if ledger["status"] != "complete" {
        let mut partial = ledger;
        partial["cashPeriods"] = json!([]);
        return partial;
    }
    let Some(identity_pair) = pairs.first() else {
        return json!({"status":"partial","reason":"arm_cash_profile_identity_missing","cashPeriods":[]});
    };
    let identity_leg = &identity_pair[arm_name];
    let Some(identity_profile_id) = identity_leg["profile_id"].as_str() else {
        return json!({"status":"partial","reason":"arm_cash_profile_identity_missing","cashPeriods":[]});
    };
    let Some(identity_profile_version) = identity_leg["profile_version"].as_u64() else {
        return json!({"status":"partial","reason":"arm_cash_profile_identity_missing","cashPeriods":[]});
    };
    let Some(identity) = scout_arm_cash_period_identity(
        source_coverage,
        cohort,
        arm_name,
        capital_configuration.as_ref().unwrap(),
        identity_profile_id,
        identity_profile_version,
    ) else {
        return json!({
            "status":"partial",
            "reason":"arm_cash_source_history_identity_incomplete",
            "cashPeriods":[],
        });
    };
    let mut ledger = ledger;
    if !bind_scout_cash_periods(&mut ledger, &identity) {
        return json!({
            "status":"partial",
            "reason":"arm_cash_interval_bounds_or_scope_incomplete",
            "cashPeriods":[],
        });
    }
    ledger["cashPeriodEvidenceManifest"] = identity;
    ledger
}

fn scout_arm_cash_period_identity(
    source_coverage: &Value,
    cohort: &Value,
    arm_name: &str,
    capital_configuration: &Value,
    resolved_profile_id: &str,
    resolved_profile_version: u64,
) -> Option<Value> {
    let arm_profile_matches = matches!(arm_name, "candidate" | "baseline")
        && cohort["profileId"].as_str() == Some(resolved_profile_id)
        && cohort["profileVersion"].as_u64() == Some(resolved_profile_version);
    if !arm_profile_matches
        || source_coverage["workerHistoryComplete"] != true
        || source_coverage["searchHistoryComplete"] != true
        || source_coverage["sourceEpochCursorArchiveLineageComplete"] != true
        || source_coverage["censusTruncated"] != false
        || source_coverage["sourceRunId"]
            .as_str()
            .is_none_or(str::is_empty)
        || source_coverage["sourceDatasetHash"]
            .as_str()
            .is_none_or(str::is_empty)
        || cohort["historyCoverage"] != "complete"
        || cohort["costCoverage"] != "complete"
        || cohort["searchFamilyCoverage"] != "complete"
        || cohort["sourceProfileId"].as_str().is_none_or(str::is_empty)
        || cohort["sourceProfileVersion"].as_u64().is_none()
        || cohort["symbol"].as_str().is_none_or(str::is_empty)
        || cohort["strategy"].as_str().is_none_or(str::is_empty)
        || cohort["marketRegime"].as_str().is_none_or(str::is_empty)
        || !matches!(cohort["direction"].as_str(), Some("long" | "short"))
        || cohort["horizonScope"].as_str().is_none_or(str::is_empty)
        || cohort["sourceOutcomeCount"]
            .as_u64()
            .is_none_or(|count| count == 0)
        || cohort["sourceOutcomeIdsSha256"]
            .as_str()
            .is_none_or(|digest| !digest.starts_with("sha256:"))
        || cohort["searchEvidenceRecordCount"]
            .as_u64()
            .is_none_or(|count| count == 0)
        || cohort["searchEvidenceSourceIdsSha256"]
            .as_str()
            .is_none_or(|digest| !digest.starts_with("sha256:"))
    {
        return None;
    }
    exact_scout_capital_configuration(capital_configuration)?;
    let source_lineage = &source_coverage["sourceLineage"];
    let source_lineage_sha256 = source_coverage["sourceLineageSha256"].as_str()?;
    let calculated_lineage_sha256 = format!(
        "sha256:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(source_lineage).ok()?)
    );
    if source_lineage_sha256 != calculated_lineage_sha256 {
        return None;
    }

    let strategy_name = cohort["strategy"].as_str()?;
    let source_history_start = cohort["historyStartAtMs"].as_u64()?;
    let search_profile_id = cohort["searchEvidenceProfileId"]
        .as_str()
        .or_else(|| cohort["profileId"].as_str())?;
    let search_profile_version = cohort["searchEvidenceProfileVersion"]
        .as_u64()
        .or_else(|| cohort["profileVersion"].as_u64())?;
    let mut source_cursor_ranges = Vec::new();
    for source_name in ["outcomes", "searches", "instances"] {
        let aggregate_instance_lineage = source_name == "instances"
            && source_lineage[source_name]["workers"].as_array().is_none();
        let lineage = if aggregate_instance_lineage {
            // The Learning instance endpoint exposes one append-only source
            // census, not one lineage record per strategy worker. The arm
            // account below independently joins every included decision to
            // that complete instance snapshot before this aggregate identity
            // can be used for modeled cash periods.
            &source_lineage[source_name]
        } else {
            let workers = source_lineage[source_name]["workers"].as_array()?;
            let mut matching = workers
                .iter()
                .filter(|worker| worker["strategy"].as_str() == Some(strategy_name));
            let worker = matching.next()?;
            if matching.next().is_some() {
                return None;
            }
            &worker["sourceLineage"]
        };
        let source_epoch = lineage["sourceEpoch"].as_str()?.trim();
        let cursor_start = lineage["sourceCursorStart"].as_u64()?;
        let cursor_end = lineage["sourceCursorEnd"].as_u64()?;
        let source_event_count = lineage["sourceEventCount"].as_u64()?;
        let source_record_count = lineage["sourceRecordCount"].as_u64()?;
        let source_insert_count = lineage["sourceInsertCount"].as_u64()?;
        let history_start_at_ms = lineage["historyStartAtMs"].as_u64()?;
        if source_epoch.is_empty()
            || cursor_start > cursor_end
            || source_event_count == 0
            || source_event_count != source_record_count
            || source_insert_count != source_record_count
            || lineage["sourceDeletes"].as_u64() != Some(0)
            || lineage["archiveCoverageComplete"] != true
            || lineage["archivedRecordsUnscanned"].as_u64() != Some(0)
            || lineage["archivedRecordsUnavailable"].as_u64() != Some(0)
            || history_start_at_ms == 0
            || history_start_at_ms != source_history_start
        {
            return None;
        }
        source_cursor_ranges.push(json!({
            "source":source_name,
            "worker":if aggregate_instance_lineage { "aggregate_instance_census" } else { strategy_name },
            "lineageScope":if aggregate_instance_lineage { "durable_instance_census" } else { "strategy_worker" },
            "sourceEpoch":source_epoch,
            "sourceCursorStart":cursor_start,
            "sourceCursorEnd":cursor_end,
            "sourceEventCount":source_event_count,
            "sourceRecordCount":source_record_count,
            "historyStartAtMs":history_start_at_ms,
        }));
    }
    let mut identity = json!({
        "schemaVersion":1,
        "status":"complete",
        "source":"learning_scout_replay_modeled_arm_cash_ledger_v1",
        "sourceRunId":source_coverage["sourceRunId"],
        "sourceDatasetHash":source_coverage["sourceDatasetHash"],
        "sourceHistoryStartAtMs":source_history_start,
        "sourceLineageSha256":source_lineage_sha256,
        "sourceCursorRanges":source_cursor_ranges,
        "sourceOutcomeCount":cohort["sourceOutcomeCount"],
        "sourceOutcomeIdsSha256":cohort["sourceOutcomeIdsSha256"],
        "searchEvidenceRecordCount":cohort["searchEvidenceRecordCount"],
        "searchEvidenceSourceIdsSha256":cohort["searchEvidenceSourceIdsSha256"],
        "searchProfileId":search_profile_id,
        "searchProfileVersion":search_profile_version,
        "arm":arm_name,
        "profileId":cohort["profileId"],
        "profileVersion":cohort["profileVersion"],
        "sourceProfileId":cohort["sourceProfileId"],
        "sourceProfileVersion":cohort["sourceProfileVersion"],
        "symbol":cohort["symbol"],
        "strategy":cohort["strategy"],
        "marketRegime":cohort["marketRegime"],
        "direction":cohort["direction"],
        "horizonSeconds":cohort["horizonSeconds"],
        "horizonScope":cohort["horizonScope"],
        "capitalConfigurationHash":capital_configuration["configHash"],
        "sourceLineage":source_lineage,
    });
    let scope_id = format!(
        "sha256:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&identity).ok()?)
    );
    identity["portfolioScopeId"] = json!(scope_id);
    Some(identity)
}

fn bind_scout_cash_periods(ledger: &mut Value, identity: &Value) -> bool {
    const DAY_MS: u64 = 86_400_000;
    if ledger["status"] != "complete"
        || identity["status"] != "complete"
        || identity["source"] != "learning_scout_replay_modeled_arm_cash_ledger_v1"
        || !matches!(identity["arm"].as_str(), Some("candidate" | "baseline"))
        || identity["portfolioScopeId"]
            .as_str()
            .is_none_or(str::is_empty)
        || identity["sourceLineageSha256"]
            .as_str()
            .is_none_or(str::is_empty)
        || identity["sourceCursorRanges"]
            .as_array()
            .is_none_or(|ranges| {
                ranges.is_empty()
                    || ranges.iter().any(|range| {
                        range["sourceEpoch"].as_str().is_none_or(str::is_empty)
                            || !range["sourceCursorStart"]
                                .as_u64()
                                .zip(range["sourceCursorEnd"].as_u64())
                                .is_some_and(|(start, end)| start <= end)
                            || range["sourceEventCount"]
                                .as_u64()
                                .is_none_or(|count| count == 0)
                            || range["sourceEventCount"].as_u64()
                                != range["sourceRecordCount"].as_u64()
                            || range["historyStartAtMs"]
                                .as_u64()
                                .is_none_or(|start| start == 0)
                    })
            })
        || identity["sourceRunId"].as_str().is_none_or(str::is_empty)
        || identity["sourceDatasetHash"]
            .as_str()
            .is_none_or(str::is_empty)
        || identity["profileId"].as_str().is_none_or(str::is_empty)
        || identity["profileVersion"].as_u64().is_none()
        || identity["sourceHistoryStartAtMs"]
            .as_u64()
            .is_none_or(|start| start == 0)
        || identity["capitalConfigurationHash"]
            .as_str()
            .is_none_or(str::is_empty)
    {
        ledger["cashPeriods"] = json!([]);
        return false;
    }
    let Some(source_periods) = ledger["cashPeriods"].as_array().cloned() else {
        ledger["cashPeriods"] = json!([]);
        return false;
    };
    let mut periods = Vec::new();
    let mut previous_end = None;
    for source_period in &source_periods {
        let Some(start) = source_period["startTimestampMs"].as_u64() else {
            ledger["cashPeriods"] = json!([]);
            return false;
        };
        let Some(end) = source_period["endTimestampMs"].as_u64() else {
            ledger["cashPeriods"] = json!([]);
            return false;
        };
        let Some(cash) = source_period["cashUsd"]
            .as_f64()
            .filter(|cash| cash.is_finite())
        else {
            ledger["cashPeriods"] = json!([]);
            return false;
        };
        if start >= end || previous_end.is_some_and(|prior| start < prior) {
            ledger["cashPeriods"] = json!([]);
            return false;
        }
        let mut period_start = start;
        while period_start < end {
            let next_utc_day = period_start
                .checked_div(DAY_MS)
                .unwrap_or_default()
                .saturating_add(1)
                .saturating_mul(DAY_MS);
            let period_end = end.min(next_utc_day);
            if period_end <= period_start {
                ledger["cashPeriods"] = json!([]);
                return false;
            }
            let mut period = json!({
                    "source":identity["source"],
                    "periodKind":"simulated_arm_no_position_cash",
                    "intervalSemantics":"[periodStartAtMs,periodEndAtMs)",
                    "periodStartAtMs":period_start,
                    "periodEndAtMs":period_end,
                    "utcDay":period_start / DAY_MS,
                    "cashUsd":cash,
                    "activePositionCount":0,
                    "sourceCoverage":"complete_replayed_arm_entry_exit_census",
                    "portfolioScopeId":identity["portfolioScopeId"],
                    "sourceHistoryLineageSha256":identity["sourceLineageSha256"],
            "sourceHistoryStartAtMs":identity["sourceHistoryStartAtMs"],
                    "sourceCursorRanges":identity["sourceCursorRanges"],
                    "sourceOutcomeCount":identity["sourceOutcomeCount"],
                    "sourceOutcomeIdsSha256":identity["sourceOutcomeIdsSha256"],
                    "searchEvidenceRecordCount":identity["searchEvidenceRecordCount"],
                    "searchEvidenceSourceIdsSha256":identity["searchEvidenceSourceIdsSha256"],
                    "sourceRunId":identity["sourceRunId"],
                    "sourceDatasetHash":identity["sourceDatasetHash"],
                    "arm":identity["arm"],
                    "profileId":identity["profileId"],
                    "profileVersion":identity["profileVersion"],
                    "sourceProfileId":identity["sourceProfileId"],
                    "sourceProfileVersion":identity["sourceProfileVersion"],
                    "symbol":identity["symbol"],
                    "strategy":identity["strategy"],
                    "marketRegime":identity["marketRegime"],
                    "direction":identity["direction"],
                    "horizonSeconds":identity["horizonSeconds"],
            "horizonScope":identity["horizonScope"],
                    "capitalConfigurationHash":identity["capitalConfigurationHash"],
                    "noPositionEvidence":"modeled_account_state_has_no_active_positions",
                });
            let evidence_id = format!(
                "sha256:{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(
                    serde_json::to_vec(&period).unwrap_or_default()
                )
            );
            period["evidenceId"] = json!(evidence_id);
            periods.push(period);
            period_start = period_end;
        }
        previous_end = Some(end);
    }
    let interval_count = periods.len();
    ledger["cashPeriods"] = json!(periods);
    ledger["cashPeriodCoverage"] = json!({
        "status":"complete",
        "semantics":"utc_half_open_daily_clipped",
        "intervalCount":interval_count,
        "portfolioScopeId":identity["portfolioScopeId"],
        "sourceHistoryLineageSha256":identity["sourceLineageSha256"],
    });
    true
}

fn exact_scout_capital_configuration(configuration: &Value) -> Option<Value> {
    let capital_usd = configuration["capitalUsd"].as_f64()?;
    let max_positions = configuration["maxActivePositions"].as_u64()?;
    let max_sample_notional = configuration["maxSampleNotionalUsd"].as_f64()?;
    let config = &configuration["configuration"];
    let expected_hash = format!(
        "sha256:{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(config).ok()?)
    );
    (configuration["schemaVersion"] == 1
        && configuration["status"] == "complete"
        && configuration["capitalModel"] == "max_active_positions_x_max_sample_notional_usd_v1"
        && configuration["configHash"].as_str() == Some(expected_hash.as_str())
        && max_positions > 0
        && max_sample_notional.is_finite()
        && max_sample_notional > 0.0
        && capital_usd == max_positions as f64 * max_sample_notional
        && config["max_active_positions"].as_u64() == Some(max_positions)
        && config["max_sample_notional"].as_f64() == Some(max_sample_notional))
    .then(|| configuration.clone())
}

fn simulate_scout_cash_ledger(
    mut positions: Vec<ScoutPortfolioPosition>,
    capital_configuration: Value,
    source_start_ms: u64,
) -> Value {
    let capital = capital_configuration["capitalUsd"]
        .as_f64()
        .unwrap_or(f64::NAN);
    let maximum_positions = capital_configuration["maxActivePositions"]
        .as_u64()
        .unwrap_or_default() as usize;
    if !capital.is_finite() || capital <= 0.0 || maximum_positions == 0 {
        return json!({"status":"partial","reason":"modeled_capital_unavailable"});
    }
    positions.sort_by(|left, right| {
        left.opened_at_ms
            .cmp(&right.opened_at_ms)
            .then_with(|| left.decision_id.cmp(&right.decision_id))
            .then_with(|| left.source_event_id.cmp(&right.source_event_id))
    });
    if source_start_ms >= positions[0].opened_at_ms {
        return json!({"status":"partial","reason":"source_history_start_does_not_precede_first_arm_entry"});
    }
    let source_end_ms = positions
        .iter()
        .map(|position| position.closed_at_ms)
        .max()
        .unwrap_or_default();
    if source_end_ms <= source_start_ms {
        return json!({"status":"partial","reason":"arm_source_time_range_invalid"});
    }
    const DAY_MS: u64 = 86_400_000;
    let mut timeline = BTreeSet::new();
    timeline.insert(source_start_ms);
    let mut day_boundary = source_start_ms
        .checked_div(DAY_MS)
        .unwrap_or_default()
        .saturating_add(1)
        .saturating_mul(DAY_MS);
    let mut daily_boundary_count = 0_u64;
    while day_boundary < source_end_ms {
        timeline.insert(day_boundary);
        daily_boundary_count += 1;
        if daily_boundary_count > 2_000 {
            return json!({"status":"partial","reason":"arm_daily_valuation_bound_exceeded"});
        }
        day_boundary = day_boundary.saturating_add(DAY_MS);
    }
    for position in &positions {
        timeline.insert(position.opened_at_ms);
        timeline.insert(position.closed_at_ms);
        for path in [&position.source_quote_path, &position.fx_quote_path] {
            for event in path["sourceEvents"].as_array().into_iter().flatten() {
                if let Some(timestamp) = event["timestampMs"].as_u64()
                    && timestamp >= position.opened_at_ms
                    && timestamp <= position.closed_at_ms
                {
                    timeline.insert(timestamp);
                }
            }
        }
    }
    let mut cash = capital;
    let mut active = BTreeSet::<usize>::new();
    let mut started = BTreeSet::<usize>::new();
    let mut closed = BTreeSet::<usize>::new();
    let mut realized_pnl = 0.0_f64;
    let mut capacity_skips = Vec::new();
    let mut position_valuations = Vec::new();
    let mut executed_positions = Vec::new();
    let mut cash_periods = Vec::new();
    let mut cash_ticks = Vec::<(u64, f64, Vec<String>)>::new();
    let mut equity_curve = Vec::new();
    let mut previous_cash_period_at = None;
    for timestamp in timeline {
        let closing = active
            .iter()
            .copied()
            .filter(|index| positions[*index].closed_at_ms <= timestamp)
            .collect::<Vec<_>>();
        for index in closing {
            let position = &positions[index];
            let gross_proceeds =
                position.notional_usd * (1.0 + position.gross_return_percent / 100.0);
            let exit_fee = position.notional_usd * position.exit_fee_percent / 100.0;
            let net_pnl = position.notional_usd * position.net_return_percent / 100.0;
            cash += gross_proceeds - exit_fee;
            realized_pnl += net_pnl;
            active.remove(&index);
            closed.insert(index);
            if !cash.is_finite() || cash < -1e-8 {
                return json!({"status":"partial","reason":"simulated_cash_became_negative"});
            }
        }
        let cash_before_opening = cash;
        for index in 0..positions.len() {
            if positions[index].opened_at_ms != timestamp || started.contains(&index) {
                continue;
            }
            let position = &positions[index];
            if active.len() >= maximum_positions {
                capacity_skips.push(json!({
                    "decisionId": position.decision_id,
                    "sourceEventId": position.source_event_id,
                    "timestampMs": timestamp,
                    "reason": "configured_position_capacity_reached",
                }));
                started.insert(index);
                closed.insert(index);
                continue;
            }
            let entry_fee = position.notional_usd * position.entry_fee_percent / 100.0;
            let required_cash = position.notional_usd + entry_fee;
            if cash + 1e-8 < required_cash {
                capacity_skips.push(json!({
                    "decisionId": position.decision_id,
                    "sourceEventId": position.source_event_id,
                    "timestampMs": timestamp,
                    "reason": "available_arm_cash_below_notional_and_entry_fee",
                }));
                started.insert(index);
                closed.insert(index);
                continue;
            }
            cash -= required_cash;
            started.insert(index);
            active.insert(index);
            executed_positions.push(index);
        }
        let mut position_values = Vec::new();
        let mut active_source_ids = Vec::new();
        for index in &active {
            let position = &positions[*index];
            let Some(market_mark) = latest_source_mark(&position.source_quote_path, timestamp)
            else {
                return json!({"status":"partial","reason":"open_arm_position_mark_unavailable"});
            };
            let mark_age =
                timestamp.saturating_sub(market_mark["timestampMs"].as_u64().unwrap_or_default());
            let market_freshness = position.source_quote_path["coverage"]["freshnessMaxAgeMs"]
                .as_u64()
                .unwrap_or_default();
            if mark_age > market_freshness {
                return json!({"status":"partial","reason":"open_arm_position_mark_stale"});
            }
            let entry_price = position.source_quote_path["entryQuote"]["ask"]
                .as_f64()
                .unwrap_or(f64::NAN);
            let quote_currency = position.source_quote_path["symbol"]
                .as_str()
                .and_then(|symbol| symbol.split_once('-').map(|(_, quote)| quote));
            let (entry_fx, mark_fx, fx_id) = if quote_currency == Some("USD") {
                (1.0, 1.0, "not_required".to_owned())
            } else {
                let Some(fx_entry) = position.fx_quote_path["entryQuote"]["ask"].as_f64() else {
                    return json!({"status":"partial","reason":"open_arm_position_entry_fx_missing"});
                };
                let Some(fx_mark) = latest_source_mark(&position.fx_quote_path, timestamp) else {
                    return json!({"status":"partial","reason":"open_arm_position_fx_mark_missing"});
                };
                let fx_age =
                    timestamp.saturating_sub(fx_mark["timestampMs"].as_u64().unwrap_or_default());
                let fx_freshness = position.fx_quote_path["coverage"]["freshnessMaxAgeMs"]
                    .as_u64()
                    .unwrap_or_default();
                if fx_age > fx_freshness {
                    return json!({"status":"partial","reason":"open_arm_position_fx_mark_stale"});
                }
                (
                    fx_entry,
                    fx_mark["bid"].as_f64().unwrap_or(f64::NAN),
                    fx_mark["sourceRecordId"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            };
            let bid = market_mark["bid"].as_f64().unwrap_or(f64::NAN);
            let units = position.notional_usd / (entry_price * entry_fx);
            let value_usd = units * bid * mark_fx;
            if !value_usd.is_finite() || value_usd <= 0.0 {
                return json!({"status":"partial","reason":"open_arm_position_usd_mark_invalid"});
            }
            position_values.push(json!({
                "decisionId": position.decision_id,
                "outcomeSourceEventId": position.source_event_id,
                "markSourceEventId": market_mark["sourceRecordId"],
                "fxSourceEventId": fx_id,
                "timestampMs": timestamp,
                "positionValueUsd": value_usd,
            }));
            active_source_ids.push(position.source_event_id.clone());
        }
        let total_position_value = position_values
            .iter()
            .filter_map(|position| position["positionValueUsd"].as_f64())
            .sum::<f64>();
        let equity_usd = cash + total_position_value;
        if !equity_usd.is_finite() || equity_usd < 0.0 {
            return json!({"status":"partial","reason":"simulated_equity_invalid"});
        }
        equity_curve.push(json!({
            "timestampMs": timestamp,
            "cashUsd": cash,
            "positionValueUsd": total_position_value,
            "equityUsd": equity_usd,
            "activePositionCount": active.len(),
            "activeOutcomeSourceEventIds": active_source_ids,
            "activeEvidenceGroupIds": active.iter().map(|index| positions[*index].evidence_group_id.clone()).collect::<BTreeSet<_>>(),
        }));
        if active.is_empty() {
            cash_ticks.push((timestamp, cash, Vec::new()));
            if previous_cash_period_at.is_none() {
                previous_cash_period_at = Some(timestamp);
            }
        } else if let Some(period_start) = previous_cash_period_at.take() {
            cash_periods.push(json!({
                "startTimestampMs": period_start,
                "endTimestampMs": timestamp,
                "cashUsd": cash_before_opening,
                "sourceCoverage": "complete_replayed_arm_entry_exit_census",
            }));
        }
        position_valuations.push(json!({
            "timestampMs": timestamp,
            "positions": position_values,
        }));
    }
    if let Some(period_start) = previous_cash_period_at {
        if let Some((end, period_cash, _)) = cash_ticks.last() {
            if *end > period_start {
                cash_periods.push(json!({
                    "startTimestampMs": period_start,
                    "endTimestampMs": end,
                    "cashUsd": period_cash,
                    "sourceCoverage": "complete_replayed_arm_entry_exit_census",
                }));
            }
        }
    }
    let daily_returns = daily_portfolio_returns(&equity_curve, capital);
    let conservation_delta = cash - (capital + realized_pnl);
    let complete = active.is_empty()
        && started.len() == positions.len()
        && closed.len() == positions.len()
        && conservation_delta.is_finite()
        && conservation_delta.abs() <= capital.abs().max(1.0) * 1e-9;
    json!({
        "status": if complete { "complete" } else { "partial" },
        "capitalConfiguration": capital_configuration,
        "startingCashUsd": capital,
        "endingCashUsd": cash,
        "realizedNetPnlUsd": realized_pnl,
        "capitalConservationDeltaUsd": conservation_delta,
        "cashConserved": complete,
        "positionCapacitySkips": capacity_skips,
        "positionPeriods": executed_positions.iter().map(|index| {
            let position = &positions[*index];
            json!({
                "decisionId": position.decision_id,
                "outcomeSourceEventId": position.source_event_id,
                "evidenceGroupId": position.evidence_group_id,
                "openedAtMs": position.opened_at_ms,
                "closedAtMs": position.closed_at_ms,
                "notionalUsd": position.notional_usd,
                "entryFeePercent": position.entry_fee_percent,
                "entryFeeScheduleId": position.entry_fee_schedule_id,
                "entryFeeSourceRecordId": position.entry_fee_source_record_id,
                "exitFeePercent": position.exit_fee_percent,
                "exitFeeScheduleId": position.exit_fee_schedule_id,
                "exitFeeSourceRecordId": position.exit_fee_source_record_id,
                "grossReturnPercent": position.gross_return_percent,
                "netReturnPercent": position.net_return_percent,
                "entryQuoteSourceRecordId": position.source_quote_path["entryQuote"]["sourceRecordId"],
                "exitQuoteSourceRecordId": position.source_quote_path["exitQuote"]["sourceRecordId"],
                "quotePathDigest": position.source_quote_path["coverage"]["sourceEventIdsSha256"],
                "fxEntrySourceRecordId": position.fx_quote_path["entryQuote"]["sourceRecordId"],
                "fxExitSourceRecordId": position.fx_quote_path["exitQuote"]["sourceRecordId"],
                "fxPathDigest": position.fx_quote_path["coverage"]["sourceEventIdsSha256"],
            })
        }).collect::<Vec<_>>(),
        "cashPeriods": cash_periods,
        "positionValuations": position_valuations,
        "equityCurve": equity_curve,
        "dailyPortfolioReturns": daily_returns,
        "sourceOutcomeCount": positions.len(),
        "openedOrCapacityResolvedCount": started.len(),
    })
}

fn latest_source_mark(path: &Value, timestamp_ms: u64) -> Option<&Value> {
    path["sourceEvents"]
        .as_array()?
        .iter()
        .filter(|event| {
            event["timestampMs"]
                .as_u64()
                .is_some_and(|at| at <= timestamp_ms)
        })
        .max_by_key(|event| event["timestampMs"].as_u64().unwrap_or_default())
}

fn daily_portfolio_returns(equity_curve: &[Value], starting_capital_usd: f64) -> Vec<Value> {
    const DAY_MS: u64 = 86_400_000;
    let mut previous: Option<(u64, f64)> = None;
    let mut daily = Vec::new();
    for point in equity_curve.iter().filter(|point| {
        point["timestampMs"]
            .as_u64()
            .is_some_and(|timestamp| timestamp % DAY_MS == 0)
    }) {
        let Some(timestamp) = point["timestampMs"].as_u64() else {
            continue;
        };
        let Some(equity) = point["equityUsd"].as_f64() else {
            continue;
        };
        if let Some((previous_timestamp, previous_equity)) = previous {
            if timestamp.saturating_sub(previous_timestamp) == DAY_MS
                && previous_equity.is_finite()
                && previous_equity > 0.0
            {
                let return_percent = (equity / previous_equity - 1.0) * 100.0;
                if !return_percent.is_finite() {
                    return Vec::new();
                }
                daily.push(json!({
                    "utcDay": timestamp / DAY_MS - 1,
                    "periodStartAtMs": previous_timestamp,
                    "periodEndAtMs": timestamp,
                    "portfolioReturnPercent": return_percent,
                    "endingEquityUsd": equity,
                    "activeOutcomeSourceEventIds": point["activeOutcomeSourceEventIds"],
                    "activeEvidenceGroupIds": point["activeEvidenceGroupIds"],
                }));
            }
        } else if (equity - starting_capital_usd).abs()
            <= starting_capital_usd.abs().max(1.0) * 1e-9
        {
            // First full UTC boundary is the observed initial cash baseline.
        }
        previous = Some((timestamp, equity));
    }
    daily
}

fn executable_path_comparison(cost_breakdown: &Value) -> Value {
    let source_quote_path = cost_breakdown.get("sourceQuotePathEvidence");
    let evidence = source_quote_path
        .filter(|value| value.is_object())
        .or_else(|| cost_breakdown.get("scoutPathEvidence"))
        .cloned()
        .unwrap_or_else(|| {
            json!({
                "schema_version": 1,
                "status": "unknown",
                "reason": "legacy_markout_missing_path_evidence",
                "maximum_favorable_excursion_percent": null,
                "maximum_adverse_excursion_percent": null,
            })
        });
    let quote_path_complete = (evidence["schemaVersion"] == 1
        && evidence["status"] == "complete"
        && evidence["coverage"]["eventCount"]
            .as_u64()
            .is_some_and(|count| count > 0))
        || (evidence["schema_version"] == 1
            && evidence["status"] == "complete"
            && evidence["complete"] == true);
    let arm_evidence = cost_breakdown.get("executable_arm_evidence");
    let arm_evidence_valid = arm_evidence
        .cloned()
        .and_then(|value| {
            serde_json::from_value::<strategy::ExecutableAlternativeEvidence>(value).ok()
        })
        .is_some_and(|contract| {
            contract.is_certification_eligible()
                && cost_breakdown["opportunity_cluster_id"].as_str()
                    == Some(contract.opportunity_cluster_id.as_str())
        });
    // Quote paths remain valid for counterfactual replay. Strict policy
    // assessment separately requires the complete actual per-arm contract.
    let complete = quote_path_complete;
    let disposition = arm_evidence
        .and_then(|value| value["disposition"].as_str())
        .unwrap_or("missing");
    json!({
        "comparisonEligible": complete,
        "quotePathComplete": quote_path_complete,
        "armEvidenceDisposition": disposition,
        "armEvidenceContractValid": arm_evidence_valid,
        "quotePathIneligibilityReason": if !quote_path_complete { "complete_executable_quote_path_missing" } else { "" },
        "armEvidenceIneligibilityReason": if !arm_evidence_valid { "executable_arm_evidence_missing_malformed_synthetic_incomplete_or_cluster_mismatched" } else { "" },
        "evidence": evidence,
        "maximumFavorableExcursionPercent": if complete { evidence["maximum_favorable_excursion_percent"].as_f64() } else { None },
        "maximumAdverseExcursionPercent": if complete { evidence["maximum_adverse_excursion_percent"].as_f64() } else { None },
    })
}

fn build_pm_portfolio_cash_periods(
    response: &Value,
    intervals: &[Value],
) -> (Vec<Value>, Vec<Value>) {
    let mut cash_periods = Vec::new();
    let mut annotated_intervals = Vec::with_capacity(intervals.len());
    let mut previous: Option<&Value> = None;
    for interval in intervals {
        let stream_gap_reason = previous.and_then(|prior| {
            let start = interval["interval_start_utc_ms"].as_u64()?;
            let end = interval["interval_end_utc_ms"].as_u64()?;
            let prior_end = prior["interval_end_utc_ms"].as_u64()?;
            if interval["ledger_epoch"] != prior["ledger_epoch"] {
                Some("ledger_epoch_changed_between_returned_intervals")
            } else if interval["portfolio_id"] != prior["portfolio_id"] {
                Some("portfolio_scope_changed_between_returned_intervals")
            } else if interval["execution_mode"] != prior["execution_mode"] {
                Some("execution_mode_changed_between_returned_intervals")
            } else if interval["completeness_scope"] != prior["completeness_scope"] {
                Some("completeness_scope_changed_between_returned_intervals")
            } else if start > prior_end {
                Some("interval_start_after_previous_end")
            } else if start < prior_end {
                Some("interval_overlaps_previous_interval")
            } else if interval["fill_cursor_start"].as_u64() != prior["fill_cursor_end"].as_u64() {
                Some("fill_cursor_discontinuity")
            } else if interval["topup_cursor_start"].as_u64() != prior["topup_cursor_end"].as_u64()
            {
                Some("topup_cursor_discontinuity")
            } else if end <= start {
                Some("non_positive_interval_duration")
            } else {
                None
            }
        });
        let eligibility_reason =
            pm_flat_cash_interval_ineligibility(interval).or(stream_gap_reason);
        let cash_period_emitted = eligibility_reason.is_none();
        let next_after_ms = previous.and_then(|prior| prior["interval_end_utc_ms"].as_u64());
        annotated_intervals.push(json!({
            "evidence_id": interval["evidence_id"],
            "interval_start_utc_ms": interval["interval_start_utc_ms"],
            "interval_end_utc_ms": interval["interval_end_utc_ms"],
            "stream_gap_reason": stream_gap_reason,
            "cash_period_emitted": cash_period_emitted,
            "cash_period_eligibility_reason": eligibility_reason,
            "next_after_ms": next_after_ms,
            "raw_interval": interval,
        }));
        if cash_period_emitted {
            let start = interval["interval_start_utc_ms"].as_u64().unwrap();
            let end = interval["interval_end_utc_ms"].as_u64().unwrap();
            let mut cash_period = json!({
                "source": "position_management_portfolio_evidence_intervals_v1",
                "evidence_id": interval["evidence_id"],
                "portfolio_id": interval["portfolio_id"],
                "execution_mode": interval["execution_mode"],
                "interval_start_utc_ms": start,
                "interval_end_utc_ms": end,
                "interval_semantics": "[interval_start_utc_ms, interval_end_utc_ms)",
                "period_kind": "pm_internal_complete_flat_cash_interval",
                "ledger_epoch": interval["ledger_epoch"],
                "fill_cursor_start": interval["fill_cursor_start"],
                "fill_cursor_end": interval["fill_cursor_end"],
                "trade_row_cursor_end": interval["trade_row_cursor_end"],
                "topup_cursor_start": interval["topup_cursor_start"],
                "topup_cursor_end": interval["topup_cursor_end"],
                "baseline_evidence_id": interval["baseline_evidence_id"],
                "baseline_source": interval["baseline_source"],
                "opening_cash_amount": interval["opening_cash_amount"],
                "opening_cash_currency": interval["opening_cash_currency"],
                "known_symbols": interval["known_symbols"],
                "explicit_flat_symbols": interval["explicit_flat_symbols"],
                "known_fee_fills": interval["known_fee_fills"],
                "unknown_fee_fills": interval["unknown_fee_fills"],
                "unknown_cashflow_fills": interval["unknown_cashflow_fills"],
                "completeness_reasons": interval["completeness_reasons"],
                "provenance": interval["provenance"],
                "completeness_scope": interval["completeness_scope"],
                "source_interval_complete": true,
                "independent_execution_ledger_reconciled": false,
                "quantitative_eligibility": "blocked_pending_independent_reconciliation",
                "return_percent": null,
                "return_value_status": "not_computed_by_learning_pm_source_values_unreconciled",
            });
            let source_financial_evidence = json!({
                "opening_cash_balances_by_currency": interval["opening_cash_balances_by_currency"],
                "opening_cash_value_usd_by_currency": interval["opening_cash_value_usd_by_currency"],
                "opening_cash_total_usd": interval["opening_cash_total_usd"],
                "opening_fx_rates_usd_by_currency": interval["opening_fx_rates_usd_by_currency"],
                "opening_fx_rates_updated_at_by_currency": interval["opening_fx_rates_updated_at_by_currency"],
                "symbol_coverage_scope": interval["symbol_coverage_scope"],
                "all_symbols_covered": interval["all_symbols_covered"],
                "cash_balances_by_currency": interval["cash_balances_by_currency"],
                "cash_movements_by_currency": interval["cash_movements_by_currency"],
                "cashflow_since_origin_by_currency": interval["cashflow_since_origin_by_currency"],
                "external_contributions_by_currency": interval["external_contributions_by_currency"],
                "external_contribution_events": interval["external_contribution_events"],
                "closing_cash_value_usd_by_currency": interval["closing_cash_value_usd_by_currency"],
                "closing_fx_rates_usd_by_currency": interval["closing_fx_rates_usd_by_currency"],
                "closing_fx_rates_updated_at_by_currency": interval["closing_fx_rates_updated_at_by_currency"],
                "closing_cash_total_usd": interval["closing_cash_total_usd"],
                "portfolio_return_complete": interval["portfolio_return_complete"],
                "portfolio_return_completeness_reasons": interval["portfolio_return_completeness_reasons"],
                "portfolio_return_scope": interval["portfolio_return_scope"],
                "pm_reported_flat_cash_period_net_pnl_usd": interval["flat_cash_period_net_pnl_usd"],
                "pm_reported_flat_cash_period_return_pct": interval["flat_cash_period_return_pct"],
            });
            cash_period
                .as_object_mut()
                .unwrap()
                .extend(source_financial_evidence.as_object().unwrap().clone());
            cash_period["raw_interval"] = interval.clone();
            cash_periods.push(cash_period);
        }
        previous = Some(interval);
    }

    // The endpoint envelope gates consumption as a source. Individual PM
    // intervals remain visible even if pagination or the global history is
    // incomplete; no missing interval is filled or inferred here.
    let source_complete = response["schema_version"] == 1
        && response["coverage"] == "pm_internal_complete"
        && response["truncated"] == false
        && response["intervals"].as_array().is_some()
        && intervals
            .iter()
            .all(|interval| interval["complete"] == true)
        && response["next_cursor"].is_number();
    if !source_complete {
        cash_periods.clear();
        for annotation in &mut annotated_intervals {
            annotation["cash_period_emitted"] = json!(false);
            annotation["cash_period_eligibility_reason"] =
                json!("portfolio_interval_source_not_complete");
        }
    }
    if response["schema_version"] != 1
        || response["intervals"].as_array().is_none()
        || response["truncated"].as_bool().is_none()
    {
        cash_periods.clear();
        for annotation in &mut annotated_intervals {
            annotation["cash_period_emitted"] = json!(false);
            annotation["cash_period_eligibility_reason"] =
                json!("invalid_portfolio_interval_response_envelope");
        }
    }
    (cash_periods, annotated_intervals)
}

fn pm_flat_cash_interval_ineligibility(interval: &Value) -> Option<&'static str> {
    if interval["schema_version"] != 1 {
        return Some("unsupported_interval_schema_version");
    }
    if interval["is_baseline"] == true {
        return Some("baseline_is_not_a_cash_period");
    }
    let Some(start) = interval["interval_start_utc_ms"].as_u64() else {
        return Some("interval_start_missing");
    };
    let Some(end) = interval["interval_end_utc_ms"].as_u64() else {
        return Some("interval_end_missing");
    };
    if end <= start {
        return Some("invalid_half_open_interval_bounds");
    }
    if interval["complete"] != true {
        return Some("pm_internal_interval_incomplete");
    }
    if interval["valuation_status"] != "flat_cash_only"
        || interval["all_symbols_covered"] != true
        || interval["coverage_gap"] == true
        || interval["heartbeat_gap"] == true
        || interval["gap_before_baseline"] == true
        || interval["ledger_epoch_changed"] == true
        || interval["truncated"] == true
    {
        return Some("flat_or_interval_coverage_not_explicit");
    }
    let Some(_epoch) = interval["ledger_epoch"]
        .as_str()
        .filter(|epoch| !epoch.is_empty())
    else {
        return Some("ledger_epoch_missing");
    };
    let fill_cursors = interval["fill_cursor_start"]
        .as_u64()
        .zip(interval["fill_cursor_end"].as_u64());
    let topup_cursors = interval["topup_cursor_start"]
        .as_u64()
        .zip(interval["topup_cursor_end"].as_u64());
    if fill_cursors.is_none_or(|(start, end)| start > end)
        || topup_cursors.is_none_or(|(start, end)| start > end)
    {
        return Some("allocator_or_topup_cursor_missing_or_inverted");
    }
    if interval["baseline_evidence_id"].as_str().is_none()
        || interval["baseline_source"].as_str().is_none()
    {
        return Some("complete_baseline_provenance_missing");
    }
    if interval["unknown_fee_fills"].as_u64() != Some(0)
        || interval["unknown_cashflow_fills"].as_u64() != Some(0)
        || interval["completeness_reasons"]
            .as_array()
            .is_none_or(|reasons| !reasons.is_empty())
    {
        return Some("fee_cashflow_or_internal_completeness_reason_present");
    }
    if !pm_explicitly_flat_symbols(interval) {
        return Some("position_flatness_not_explicit_for_known_symbols");
    }
    for field in [
        "cash_balances_by_currency",
        "cash_movements_by_currency",
        "cashflow_since_origin_by_currency",
    ] {
        let Some(values) = interval[field].as_object() else {
            return Some("currency_cash_evidence_missing");
        };
        if values
            .values()
            .any(|value| value.as_f64().is_none_or(|n| !n.is_finite()))
        {
            return Some("invalid_currency_cash_evidence");
        }
    }
    if interval["provenance"]
        .as_array()
        .is_none_or(|values| values.is_empty())
    {
        return Some("interval_source_provenance_missing");
    }
    None
}

fn pm_explicitly_flat_symbols(interval: &Value) -> bool {
    let Some(known_symbols) = interval["known_symbols"].as_array() else {
        return false;
    };
    let Some(flat_symbols) = interval["explicit_flat_symbols"].as_array() else {
        return false;
    };
    let Some(positions) = interval["positions"].as_array() else {
        return false;
    };
    let positions_flat = positions.iter().all(|position| {
        if position["status"].as_str().is_some() {
            position["status"]
                .as_str()
                .is_some_and(|status| status.starts_with("closed"))
                && position["closed_at_ms"].as_u64().is_some()
        } else {
            position["quantity"]
                .as_f64()
                .is_some_and(|quantity| quantity.abs() <= 1e-12)
        }
    });
    positions_flat
        && known_symbols.iter().all(|symbol| {
            let Some(symbol) = symbol.as_str() else {
                return false;
            };
            flat_symbols.iter().any(|flat| {
                flat.as_str()
                    .is_some_and(|flat| flat == symbol || flat == format!("carry:{symbol}"))
            })
        })
}

fn paired_executable_path_comparison_eligible(baseline: &Value, candidate: &Value) -> bool {
    baseline["comparisonEligible"] == true
        && candidate["comparisonEligible"] == true
        && baseline["evidence"]["observation_only"].as_bool().is_some()
        && baseline["evidence"]["observation_only"] == candidate["evidence"]["observation_only"]
}

/// Build observed-only UTC-period containers. Each arm stream preserves unique
/// source legs at opportunity-group granularity. It never treats sampled
/// outcomes as portfolio contributions or fills unobserved periods with zero.
fn build_observed_period_rows(
    pairs: &[Value],
    outcomes_history_complete: bool,
    searches_history_complete: bool,
) -> Vec<Value> {
    let mut periods = BTreeMap::<u64, BTreeMap<String, Vec<&Value>>>::new();
    for pair in pairs {
        let Some(day) = pair["utc_day"].as_u64() else {
            continue;
        };
        let group = pair["evidence_group_id"]
            .as_str()
            .filter(|group| !group.is_empty())
            .unwrap_or("missing-opportunity-group");
        periods
            .entry(day)
            .or_default()
            .entry(group.to_owned())
            .or_default()
            .push(pair);
    }

    periods
        .into_iter()
        .map(|(day, groups)| {
            let opportunity_groups = groups
                .into_iter()
                .map(|(group_id, observations)| {
                    let pair_ids = observations
                        .iter()
                        .map(|pair| pair["pair_id"].clone())
                        .collect::<Vec<_>>();
                    let mut seen_baseline_legs = BTreeSet::new();
                    let baseline_legs = observations
                        .iter()
                        .filter_map(|pair| {
                            let leg = &pair["baseline"];
                            let key = leg["outcome_id"]
                                .as_str()
                                .filter(|id| !id.is_empty())
                                .or_else(|| pair["pair_id"].as_str())?;
                            seen_baseline_legs
                                .insert(key.to_owned())
                                .then(|| leg.clone())
                        })
                        .collect::<Vec<_>>();
                    let mut seen_candidate_legs = BTreeSet::new();
                    let candidate_legs = observations
                        .iter()
                        .filter_map(|pair| {
                            let leg = &pair["candidate"];
                            let key = leg["outcome_id"]
                                .as_str()
                                .filter(|id| !id.is_empty())
                                .or_else(|| pair["pair_id"].as_str())?;
                            seen_candidate_legs
                                .insert(key.to_owned())
                                .then(|| leg.clone())
                        })
                        .collect::<Vec<_>>();
                    let baseline_return_rows = build_arm_return_rows(
                        &baseline_legs,
                        &observations,
                        "baseline",
                        day,
                        outcomes_history_complete,
                        searches_history_complete,
                    );
                    let candidate_return_rows = build_arm_return_rows(
                        &candidate_legs,
                        &observations,
                        "candidate",
                        day,
                        outcomes_history_complete,
                        searches_history_complete,
                    );
                    let all_costs_complete = observations
                        .iter()
                        .all(|pair| pair["cost_status"] == "complete_for_both_arms");
                    json!({
                        "evidenceGroupId": group_id,
                        "pairedObservationCount": observations.len(),
                        "pairIds": pair_ids,
                        "baselineLegCount": baseline_legs.len(),
                        "baselineLegs": baseline_legs,
                        "baselineReturnRows": baseline_return_rows,
                        "candidateLegCount": candidate_legs.len(),
                        "candidateLegs": candidate_legs,
                        "candidateReturnRows": candidate_return_rows,
                        "sharedLegsDeduplicatedByOutcomeId": true,
                        "costStatus": if all_costs_complete { "complete_for_all_observed_legs" } else { "incomplete_for_one_or_more_observed_legs" },
                        "aggregationStatus": "grouped_and_deduplicated_shared_legs_raw_values_preserved_no_return_aggregation",
                    })
                })
                .collect::<Vec<_>>();
            let observation_count = opportunity_groups
                .iter()
                .map(|group| group["pairedObservationCount"].as_u64().unwrap_or_default())
                .sum::<u64>();
            let groups_with_complete_costs = opportunity_groups
                .iter()
                .filter(|group| group["costStatus"] == "complete_for_all_observed_legs")
                .count();
            json!({
                "utcDay": day,
                "periodStartTimestampMs": day.saturating_mul(86_400_000),
                "periodEndTimestampMs": day.saturating_add(1).saturating_mul(86_400_000),
                "status": "observed_paired_outcomes_only",
                "cashStatus": "not_emitted_without_explicit_no_position_evidence",
                "pairedObservationCount": observation_count,
                "opportunityGroupCount": opportunity_groups.len(),
                "groupsWithCompleteCosts": groups_with_complete_costs,
                "groupsWithIncompleteCosts": opportunity_groups.len().saturating_sub(groups_with_complete_costs),
                "opportunityGroups": opportunity_groups,
            })
        })
        .collect()
}

fn build_arm_return_rows(
    legs: &[Value],
    observations: &[&Value],
    arm: &str,
    utc_day: u64,
    outcomes_history_complete: bool,
    searches_history_complete: bool,
) -> Vec<Value> {
    const DAY_MS: u64 = 86_400_000;
    legs.iter()
        .filter_map(|leg| {
            let outcome_id = leg["outcome_id"].as_str();
            let linked_pairs = observations
                .iter()
                .filter(|pair| {
                    outcome_id.map_or(pair[arm] == *leg, |id| {
                        pair[arm]["outcome_id"].as_str() == Some(id)
                    })
                })
                .copied()
                .collect::<Vec<_>>();
            let representative = *linked_pairs.first()?;
            let conflicting_duplicate = linked_pairs.iter().any(|pair| pair[arm] != *leg);
            let observed_return = leg["net_return_percent"]
                .as_f64()
                .filter(|value| value.is_finite());
            let cost_complete = leg["cost_breakdown"]["includesAllExecutionCosts"] == true;
            let mark_complete = linked_pairs.iter().all(|pair| {
                pair["executablePathEvidence"]["comparisonEligible"] == true
            });
            let search_complete_for_leg = linked_pairs
                .iter()
                .all(|pair| pair["candidate_search_found"] == true);
            let mut blockers = Vec::new();
            if outcome_id.is_none() {
                blockers.push("outcome_identity_missing");
            }
            if conflicting_duplicate {
                blockers.push("duplicate_outcome_id_with_conflicting_payload");
            }
            if observed_return.is_none() {
                blockers.push("observed_net_return_missing");
            }
            if !mark_complete {
                blockers.push("complete_executable_mark_path_missing");
            }
            if !cost_complete {
                blockers.push("complete_execution_costs_missing");
            }
            if !search_complete_for_leg || !searches_history_complete {
                blockers.push("selected_search_history_incomplete_or_missing");
            }
            if !outcomes_history_complete {
                blockers.push("outcome_history_incomplete");
            }
            // These are opportunity outcomes, not a complete allocated
            // candidate/baseline portfolio timeline. Keep the source value
            // visible while refusing to emit a portfolio-return contribution.
            blockers.push("complete_portfolio_timeline_not_established");
            Some(json!({
                "utcDay": utc_day,
                "periodStartTimestampMs": utc_day.saturating_mul(DAY_MS),
                "periodEndTimestampMs": utc_day.saturating_add(1).saturating_mul(DAY_MS),
                "evidenceGroupId": representative["evidence_group_id"],
                "pairIds": linked_pairs.iter().map(|pair| pair["pair_id"].clone()).collect::<Vec<_>>(),
                "comparisonIds": linked_pairs.iter().map(|pair| pair["comparison_id"].clone()).collect::<Vec<_>>(),
                "outcomeId": outcome_id,
                "conflictingDuplicateOutcomePayload": conflicting_duplicate,
                "arm": arm,
                "symbol": representative["symbol"],
                "strategy": representative["strategy"],
                "profileId": leg["profile_id"],
                "marketRegime": representative["market_regime"],
                "exitScenario": representative["exit_scenario"],
                "signalTimestampMs": representative["signal_timestamp_ms"],
                "evaluatedTimestampMs": representative["evaluated_timestamp_ms"],
                "notionalUsd": leg["notional_usd"],
                "portfolioWeight": leg["portfolio_weight"],
                "observedNetReturnPercent": observed_return,
                "markCoverageStatus": if mark_complete { "complete_executable_path" } else { "missing_or_incomplete_executable_path" },
                "costCoverageStatus": if cost_complete { "all_execution_costs_declared" } else { "incomplete_or_unreported_execution_costs" },
                "searchCoverageStatus": if search_complete_for_leg && searches_history_complete { "selected_search_history_complete" } else { "selected_search_history_incomplete_or_missing" },
                "outcomeHistoryStatus": if outcomes_history_complete { "complete" } else { "incomplete_or_unreported" },
                "portfolioReturnContributionPercent": Value::Null,
                "returnEstimateStatus": "not_estimated_without_complete_portfolio_timeline",
                "blockingReasons": blockers,
            }))
        })
        .collect()
}

fn source_history_complete(source: &Value) -> bool {
    source["coverage"]["complete"].as_bool() == Some(true)
        && !source["coverage"]["hasMore"].as_bool().unwrap_or(false)
        && source["coverage"]["status"].as_str() == Some("complete")
}

fn replay_dataset_hash(outcomes: &Value, searches: &Value, config_hash: &str) -> String {
    let bytes = serde_json::to_vec(&json!({
        "outcomes": outcomes,
        "searches": searches,
        "configHash": config_hash,
    }))
    .expect("Scout replay inputs are serializable");
    let hash = bytes
        .into_iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    format!("fnv1a64:{hash:016x}")
}

/// Assign durable matched observations to chronological training, evaluation,
/// and final-holdout windows. This is an audit assignment only: candidate
/// selection remains disabled until the source proves the complete portfolio
/// timeline, including established flat periods.
fn build_rolling_origin_folds(
    pairs: &[Value],
    config: &crate::ScoutWalkForwardReplayConfig,
) -> Value {
    build_rolling_origin_folds_with_days(pairs, config, None)
}

/// Production fold boundaries come from the exact aligned candidate and
/// baseline portfolio streams. Pair timestamps remain useful for assigning
/// their source events to folds, but cannot establish calendar coverage.
pub(super) fn build_portfolio_rolling_origin_folds(
    replay: &Value,
    portfolio_evidence: &Value,
    config: &crate::ScoutWalkForwardReplayConfig,
) -> Value {
    let unavailable = |reason: &str| {
        json!({
            "status":"incomplete",
            "configVersion":config.config_version,
            "configHash":config.config_hash(),
            "reason":reason,
            "boundarySource":"aligned_fee_aware_daily_portfolio_returns",
            "folds":[],
            "finalHoldout":Value::Null,
            "finalHoldoutUsedForSelection":false,
            "selectionAvailable":false,
        })
    };
    let Some(scopes) = portfolio_evidence["scopes"].as_array() else {
        return unavailable("portfolio_scopes_missing");
    };
    if scopes.is_empty() {
        return unavailable("portfolio_scopes_empty");
    }
    let mut expected_days: Option<Vec<u64>> = None;
    for scope in scopes {
        if scope["status"] != "complete" {
            return unavailable("portfolio_scope_incomplete");
        }
        let (Some(candidate_rows), Some(baseline_rows)) = (
            scope["candidate"]["dailyPortfolioReturns"].as_array(),
            scope["baseline"]["dailyPortfolioReturns"].as_array(),
        ) else {
            return unavailable("portfolio_daily_returns_missing");
        };
        let candidate = daily_return_map(candidate_rows);
        let baseline = daily_return_map(baseline_rows);
        if candidate.len() != candidate_rows.len()
            || baseline.len() != baseline_rows.len()
            || candidate.is_empty()
            || candidate.keys().ne(baseline.keys())
        {
            return unavailable("portfolio_daily_returns_malformed_or_unaligned");
        }
        let days = candidate.keys().copied().collect::<Vec<_>>();
        if expected_days
            .as_ref()
            .is_some_and(|expected| expected != &days)
        {
            return unavailable("portfolio_scope_days_not_aligned");
        }
        expected_days.get_or_insert(days);
    }
    let days = expected_days.expect("nonempty scopes establish portfolio days");
    if days
        .windows(2)
        .any(|pair| pair[1] != pair[0].saturating_add(1))
    {
        return unavailable("portfolio_daily_returns_gapped");
    }
    let mut folds = build_rolling_origin_folds_with_days(
        replay["pairedObservations"]
            .as_array()
            .map_or(&[], Vec::as_slice),
        config,
        Some(days),
    );
    folds["boundarySource"] = json!("aligned_fee_aware_daily_portfolio_returns");
    folds["cashPeriodStatus"] = json!("included_in_daily_portfolio_returns");
    folds
}

fn build_rolling_origin_folds_with_days(
    pairs: &[Value],
    config: &crate::ScoutWalkForwardReplayConfig,
    portfolio_days: Option<Vec<u64>>,
) -> Value {
    const DAY_MS: u64 = 86_400_000;
    let mut days = portfolio_days.unwrap_or_else(|| {
        pairs
            .iter()
            .filter_map(|pair| pair["utc_day"].as_u64())
            .collect::<Vec<_>>()
    });
    days.sort_unstable();
    days.dedup();
    let Some(first_day) = days.first().copied() else {
        return json!({
            "status": "incomplete",
            "configVersion": config.config_version,
            "configHash": config.config_hash(),
            "reason": "no_matched_observations",
            "folds": [],
            "finalHoldout": Value::Null,
        });
    };
    let Some(last_day) = days.last().copied() else {
        unreachable!();
    };
    let holdout_start_day = last_day.saturating_sub(config.final_holdout_days.saturating_sub(1));
    let first_origin_day = first_day
        // The evaluated timestamp's UTC day must be strictly before origin;
        // reserve one additional day because an observation signalled on day N
        // can only complete on day N+1 or later.
        .saturating_add(config.minimum_history_day_clusters as u64)
        .saturating_add(1)
        .max(first_day.saturating_add(config.origin_cadence_days));
    let mut folds = Vec::new();
    let mut origin_day = first_origin_day;
    while origin_day.saturating_add(config.evaluation_window_days) <= holdout_start_day {
        let origin_at_ms = origin_day.saturating_mul(DAY_MS);
        let evaluation_end_ms = origin_day
            .saturating_add(config.evaluation_window_days)
            .saturating_mul(DAY_MS);
        let training = pairs
            .iter()
            .filter(|pair| {
                pair["evaluated_timestamp_ms"]
                    .as_u64()
                    .is_some_and(|at| at < origin_at_ms)
                    && pair["label_window_end_timestamp_ms"]
                        .as_u64()
                        .is_some_and(|end| end < origin_at_ms)
            })
            .collect::<Vec<_>>();
        let training_candidates = pairs
            .iter()
            .filter(|pair| {
                pair["evaluated_timestamp_ms"]
                    .as_u64()
                    .is_some_and(|at| at < origin_at_ms)
            })
            .count();
        let training_days = training
            .iter()
            .filter_map(|pair| pair["evaluated_timestamp_ms"].as_u64())
            .map(|timestamp| timestamp / DAY_MS)
            .collect::<BTreeSet<_>>();
        let evaluation = pairs
            .iter()
            .filter(|pair| {
                pair["signal_timestamp_ms"]
                    .as_u64()
                    .is_some_and(|at| at >= origin_at_ms && at < evaluation_end_ms)
            })
            .collect::<Vec<_>>();
        let evaluation_matured_after_window = evaluation
            .iter()
            .filter(|pair| {
                pair["evaluated_timestamp_ms"]
                    .as_u64()
                    .is_some_and(|at| at >= evaluation_end_ms)
            })
            .count();
        folds.push(json!({
            "foldIndex": folds.len(),
            "originAtMs": origin_at_ms,
            "evaluationStartAtMs": origin_at_ms,
            "evaluationEndAtMs": evaluation_end_ms,
            "trainingObservationCount": training.len(),
            "purgedOrUnverifiableTrainingObservationCount": training_candidates.saturating_sub(training.len()),
            "trainingDayClusters": training_days.len(),
            "trainingEffectiveDayClusterCount": training_days.len(),
            "historyMeetsMinimumDayClusters": training_days.len() >= config.minimum_history_day_clusters,
            "historyMeetsMinimumEffectiveSampleSize": (training_days.len() as f64) >= config.minimum_effective_sample_size,
            "strictlyBeforeOrigin": training.iter().all(|pair| pair["evaluated_timestamp_ms"].as_u64().is_some_and(|at| at < origin_at_ms)),
            "evaluationObservationCount": evaluation.len(),
            "evaluationOutcomesMaturedAfterWindowCount": evaluation_matured_after_window,
            "selectedCandidateProfileId": Value::Null,
            "selectionStatus": "unavailable_until_portfolio_timeline_complete",
            "trainingPairIds": training.iter().map(|pair| pair["pair_id"].clone()).collect::<Vec<_>>(),
            "trainingSourceEventIds": training.iter().flat_map(|pair| pair["sourceEventIds"].as_array().into_iter().flatten().cloned()).collect::<Vec<_>>(),
            "evaluationPairIds": evaluation.iter().map(|pair| pair["pair_id"].clone()).collect::<Vec<_>>(),
            "evaluationSourceEventIds": evaluation.iter().flat_map(|pair| pair["sourceEventIds"].as_array().into_iter().flatten().cloned()).collect::<Vec<_>>(),
        }));
        origin_day = origin_day.saturating_add(config.origin_cadence_days);
    }
    let holdout_start_ms = holdout_start_day.saturating_mul(DAY_MS);
    let holdout_end_ms = last_day.saturating_add(1).saturating_mul(DAY_MS);
    let holdout = pairs
        .iter()
        .filter(|pair| {
            pair["signal_timestamp_ms"]
                .as_u64()
                .is_some_and(|at| at >= holdout_start_ms && at < holdout_end_ms)
        })
        .collect::<Vec<_>>();
    json!({
        "status": "incomplete",
        "configVersion": config.config_version,
        "configHash": config.config_hash(),
        "trainingWindow": "expanding",
        "originCadenceDays": config.origin_cadence_days,
        "evaluationWindowDays": config.evaluation_window_days,
        "finalHoldoutDays": config.final_holdout_days,
        "holdoutStartAtMs": holdout_start_ms,
        "holdoutEndAtMs": holdout_end_ms,
        "finalHoldoutAssignmentCount": holdout.len(),
        "finalHoldoutUsedForSelection": false,
        "cashPeriodStatus": "not_established",
        "selectionAvailable": false,
        "folds": folds,
        "finalHoldoutPairIds": holdout.iter().map(|pair| pair["pair_id"].clone()).collect::<Vec<_>>(),
        "finalHoldoutSourceEventIds": holdout.iter().flat_map(|pair| pair["sourceEventIds"].as_array().into_iter().flatten().cloned()).collect::<Vec<_>>(),
    })
}

/// Produce exact-context candidate selections without reading evaluation or
/// holdout returns. Incomplete account streams remain unselected.
pub(super) fn select_rolling_origin_candidate_families(replay: &Value) -> Value {
    const DAY_MS: u64 = 86_400_000;
    let config = crate::ScoutWalkForwardReplayConfig::default();
    let mut families = BTreeMap::<String, Vec<&Value>>::new();
    for scope in replay["armScopedPortfolioEvidence"]["scopes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let key = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            scope["sourceProfileId"].as_str().unwrap_or_default(),
            scope["symbol"].as_str().unwrap_or_default(),
            scope["strategy"].as_str().unwrap_or_default(),
            scope["marketRegime"].as_str().unwrap_or_default(),
            scope["direction"].as_str().unwrap_or_default(),
            scope["horizonScope"].as_str().unwrap_or("unknown"),
            scope["horizonSeconds"].as_u64().unwrap_or_default(),
        );
        families.entry(key).or_default().push(scope);
    }
    let mut result = Vec::new();
    for (family_key, scopes) in families {
        if scopes.is_empty() || scopes.iter().any(|scope| scope["status"] != "complete") {
            result.push(json!({"familyKey":family_key,"status":"incomplete_arm_source_coverage","folds":[]}));
            continue;
        }
        let mut candidates = BTreeMap::<String, BTreeMap<u64, f64>>::new();
        let mut baseline: Option<BTreeMap<u64, f64>> = None;
        let mut complete = true;
        for scope in &scopes {
            let Some(profile_id) = scope["profileId"].as_str() else {
                complete = false;
                break;
            };
            let Some(candidate_rows) = scope["candidate"]["dailyPortfolioReturns"].as_array()
            else {
                complete = false;
                break;
            };
            let Some(baseline_rows) = scope["baseline"]["dailyPortfolioReturns"].as_array() else {
                complete = false;
                break;
            };
            let candidate = daily_return_map(candidate_rows);
            let current_baseline = daily_return_map(baseline_rows);
            if candidate.len() != candidate_rows.len()
                || current_baseline.len() != baseline_rows.len()
                || candidate.is_empty()
                || current_baseline.is_empty()
                || baseline
                    .as_ref()
                    .is_some_and(|prior| prior != &current_baseline)
            {
                complete = false;
                break;
            }
            candidates.insert(profile_id.to_owned(), candidate);
            baseline.get_or_insert(current_baseline);
        }
        let Some(baseline) = baseline else {
            result.push(
                json!({"familyKey":family_key,"status":"incomplete_arm_daily_streams","folds":[]}),
            );
            continue;
        };
        if !complete || candidates.is_empty() {
            result.push(
                json!({"familyKey":family_key,"status":"incomplete_arm_daily_streams","folds":[]}),
            );
            continue;
        }
        let days = baseline
            .keys()
            .copied()
            .filter(|day| {
                candidates
                    .values()
                    .all(|candidate| candidate.contains_key(day))
            })
            .collect::<Vec<_>>();
        if days.is_empty()
            || days
                .windows(2)
                .any(|pair| pair[1] != pair[0].saturating_add(1))
        {
            result.push(json!({"familyKey":family_key,"status":"unaligned_or_gapped_daily_streams","folds":[]}));
            continue;
        }
        let rows = days
            .iter()
            .map(
                |day| crate::walk_forward_statistics::DailyPortfolioReturns {
                    utc_day: *day,
                    baseline_return_percent: baseline[day],
                    candidate_returns_percent: candidates
                        .iter()
                        .map(|(profile_id, returns)| (profile_id.clone(), returns[day]))
                        .collect(),
                },
            )
            .collect::<Vec<_>>();
        let mut folds = Vec::new();
        for (fold_index, fold) in replay["rollingOrigin"]["folds"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(origin_at_ms) = fold["originAtMs"].as_u64() else {
                folds.push(json!({"foldIndex":fold_index,"status":"origin_missing"}));
                continue;
            };
            let evaluation_start_ms = fold["evaluationStartAtMs"].as_u64();
            let evaluation_end_ms = fold["evaluationEndAtMs"].as_u64();
            let training_rows = rows
                .iter()
                .filter(|row| row.utc_day.saturating_add(1).saturating_mul(DAY_MS) < origin_at_ms)
                .cloned()
                .collect::<Vec<_>>();
            let inference = crate::walk_forward_statistics::stationary_bootstrap_spa(
                &training_rows,
                true,
                true,
                config.bootstrap_replicates,
                config.expected_block_length_days,
                config.spa_minimum_day_clusters,
            );
            let selected = (inference.status == "available")
                .then(|| inference.best_mean_delta_candidate_id.clone())
                .flatten();
            let candidate_ids = candidates
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
            let family_scope = scopes[0];
            let training_ids = replay["pairedObservations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|pair| {
                    candidate_ids
                        .contains(pair["candidate"]["profile_id"].as_str().unwrap_or_default())
                        && pair["market_regime"] == family_scope["marketRegime"]
                        && pair["direction"] == family_scope["direction"]
                        && pair["horizon_seconds"] == family_scope["horizonSeconds"]
                        && pair["evaluated_timestamp_ms"]
                            .as_u64()
                            .is_some_and(|at| at < origin_at_ms)
                        && pair["label_window_end_timestamp_ms"]
                            .as_u64()
                            .is_some_and(|end| end < origin_at_ms)
                })
                .flat_map(|pair| {
                    pair["sourceEventIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                })
                .collect::<BTreeSet<_>>();
            let evaluation_ids = replay["pairedObservations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|pair| {
                    selected.as_deref().is_some_and(|selected| {
                        pair["candidate"]["profile_id"].as_str() == Some(selected)
                    }) && pair["market_regime"] == family_scope["marketRegime"]
                        && pair["direction"] == family_scope["direction"]
                        && pair["horizon_seconds"] == family_scope["horizonSeconds"]
                        && evaluation_start_ms
                            .zip(evaluation_end_ms)
                            .zip(pair["signal_timestamp_ms"].as_u64())
                            .is_some_and(|((start, end), at)| at >= start && at < end)
                })
                .flat_map(|pair| {
                    pair["sourceEventIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                })
                .collect::<BTreeSet<_>>();
            folds.push(json!({
                "foldIndex":fold_index,
                "originAtMs":origin_at_ms,
                "trainingOutcomesStrictlyBeforeOrigin":true,
                "evaluationStartAtMs":evaluation_start_ms,
                "evaluationEndAtMs":evaluation_end_ms,
                "trainingDayCount":training_rows.len(),
                "trainingSourceEventIds":training_ids,
                "selectedCandidateProfileId":selected,
                "evaluationSourceEventIds":evaluation_ids,
                "status":if selected.is_some(){"selected_from_training_only"}else{"not_validated"},
                "selectionStatus":if selected.is_some(){"training_only_stationary_spa_max_mean_delta"}else{"not_validated"},
                "trainingFamilySpa":inference,
            }));
        }
        result.push(json!({
            "familyKey":family_key,
            "status":"evaluated",
            "selectionObjective":"maximize_training_only_net_portfolio_expectancy_vs_baseline",
            "candidateProfileIds":candidates.keys().collect::<Vec<_>>(),
            "folds":folds,
        }));
    }
    json!(result)
}

fn daily_return_map(rows: &[Value]) -> BTreeMap<u64, f64> {
    rows.iter()
        .filter_map(|row| {
            Some((
                row["utcDay"].as_u64()?,
                row["portfolioReturnPercent"]
                    .as_f64()
                    .filter(|value| value.is_finite())?,
            ))
        })
        .collect()
}

pub(super) fn build_rolling_origin_certificates(
    replay: &Value,
    exact_coverage: &Value,
    active_profiles: &[strategy::StrategyProfile],
) -> Vec<Value> {
    const DAY_MS: u64 = 86_400_000;
    let config = crate::ScoutWalkForwardReplayConfig::default();
    let Some(scopes) = replay["armScopedPortfolioEvidence"]["scopes"].as_array() else {
        return Vec::new();
    };
    let mut certificates = Vec::new();
    for active in active_profiles {
        let Some(active_scope) = scopes.iter().find(|scope| {
            scope["profileId"].as_str() == Some(active.profile_id.as_str())
                && scope["profileVersion"].as_u64() == Some(active.version)
                && scope["symbol"].as_str() == Some(active.symbol.as_str())
                && scope["strategy"].as_str() == Some(active.strategy.as_str())
        }) else {
            continue;
        };
        if active_scope["status"] != "complete" {
            continue;
        }
        let Some(active_cohort) = exact_coverage["cohorts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|cohort| {
                cohort["profileId"].as_str() == Some(active.profile_id.as_str())
                    && cohort["profileVersion"].as_u64() == Some(active.version)
                    && cohort["symbol"].as_str() == Some(active.symbol.as_str())
                    && cohort["strategy"].as_str() == Some(active.strategy.as_str())
                    && cohort["marketRegime"] == active_scope["marketRegime"]
                    && cohort["direction"] == active_scope["direction"]
                    && cohort["horizonSeconds"] == active_scope["horizonSeconds"]
            })
        else {
            continue;
        };
        if active_cohort["historyCoverage"] != "complete"
            || active_cohort["costCoverage"] != "complete"
            || active_cohort["searchFamilyCoverage"] != "complete"
            || active_cohort["searchEvidence"]
                .as_array()
                .is_none_or(Vec::is_empty)
            || active_cohort["searchEvidenceRecordCount"]
                .as_u64()
                .unwrap_or_default()
                == 0
        {
            continue;
        }
        let (Some(regime), Some(direction), Some(horizon_scope), Some(source_profile_id)) = (
            active_scope["marketRegime"].as_str(),
            active_scope["direction"].as_str(),
            active_scope["horizonScope"].as_str(),
            active_scope["sourceProfileId"].as_str(),
        ) else {
            continue;
        };
        if !matches!(regime, "range" | "trend" | "volatile" | "mixed")
            || !matches!(direction, "long" | "short")
            || !matches!(
                horizon_scope,
                "strategy_exit_unconditioned" | "fixed_seconds"
            )
            || (horizon_scope == "strategy_exit_unconditioned"
                && !active_scope["horizonSeconds"].is_null())
            || (horizon_scope == "fixed_seconds"
                && active_scope["horizonSeconds"].as_u64().is_none())
        {
            continue;
        }
        let family_key = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            source_profile_id,
            active.symbol,
            active.strategy,
            regime,
            direction,
            horizon_scope,
            active_scope["horizonSeconds"].as_u64().unwrap_or_default(),
        );
        let Some(family_selection) = replay["rollingOrigin"]["exactProfileSelections"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|family| family["familyKey"].as_str() == Some(family_key.as_str()))
        else {
            continue;
        };
        if family_selection["status"] != "evaluated" {
            continue;
        }
        let family_scopes = scopes
            .iter()
            .filter(|scope| {
                scope["sourceProfileId"].as_str() == Some(source_profile_id)
                    && scope["symbol"].as_str() == Some(active.symbol.as_str())
                    && scope["strategy"].as_str() == Some(active.strategy.as_str())
                    && scope["marketRegime"].as_str() == Some(regime)
                    && scope["direction"].as_str() == Some(direction)
                    && scope["horizonScope"].as_str() == Some(horizon_scope)
                    && scope["horizonSeconds"] == active_scope["horizonSeconds"]
            })
            .collect::<Vec<_>>();
        if family_scopes.is_empty()
            || family_scopes
                .iter()
                .any(|scope| scope["status"] != "complete")
        {
            continue;
        }
        let mut candidates = BTreeMap::<String, BTreeMap<u64, f64>>::new();
        let mut baseline: Option<BTreeMap<u64, f64>> = None;
        let mut family_complete = true;
        for scope in &family_scopes {
            let Some(candidate_id) = scope["profileId"].as_str() else {
                family_complete = false;
                break;
            };
            let (Some(candidate_rows), Some(baseline_rows)) = (
                scope["candidate"]["dailyPortfolioReturns"].as_array(),
                scope["baseline"]["dailyPortfolioReturns"].as_array(),
            ) else {
                family_complete = false;
                break;
            };
            let candidate = daily_return_map(candidate_rows);
            let current_baseline = daily_return_map(baseline_rows);
            if candidate.is_empty()
                || baseline
                    .as_ref()
                    .is_some_and(|prior| prior != &current_baseline)
                || candidate.len() != candidate_rows.len()
                || current_baseline.len() != baseline_rows.len()
            {
                family_complete = false;
                break;
            }
            baseline.get_or_insert(current_baseline);
            candidates.insert(candidate_id.to_owned(), candidate);
        }
        let Some(baseline) = baseline else {
            continue;
        };
        if !family_complete || !candidates.contains_key(&active.profile_id) {
            continue;
        }
        let common_days = baseline
            .keys()
            .copied()
            .filter(|day| {
                candidates
                    .values()
                    .all(|candidate| candidate.contains_key(day))
            })
            .collect::<Vec<_>>();
        if common_days.is_empty()
            || common_days
                .windows(2)
                .any(|pair| pair[1] != pair[0].saturating_add(1))
        {
            continue;
        }
        let family_rows = common_days
            .iter()
            .map(
                |day| crate::walk_forward_statistics::DailyPortfolioReturns {
                    utc_day: *day,
                    baseline_return_percent: baseline[day],
                    candidate_returns_percent: candidates
                        .iter()
                        .map(|(id, returns)| (id.clone(), returns[day]))
                        .collect(),
                },
            )
            .collect::<Vec<_>>();
        let folds = family_selection["folds"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let expected_fold_count = replay["rollingOrigin"]["folds"]
            .as_array()
            .map_or(0, Vec::len);
        if folds.len() != expected_fold_count
            || folds.is_empty()
            || folds.iter().any(|fold| {
                fold["status"] != "selected_from_training_only"
                    || fold["selectedCandidateProfileId"].as_str()
                        != Some(active.profile_id.as_str())
                    || fold["trainingOutcomesStrictlyBeforeOrigin"] != true
                    || fold["trainingSourceEventIds"]
                        .as_array()
                        .is_none_or(Vec::is_empty)
                    || fold["evaluationSourceEventIds"]
                        .as_array()
                        .is_none_or(Vec::is_empty)
                    || fold["trainingSourceEventIds"]
                        .as_array()
                        .is_some_and(|training| {
                            fold["evaluationSourceEventIds"]
                                .as_array()
                                .is_some_and(|evaluation| {
                                    training.iter().any(|id| evaluation.contains(id))
                                })
                        })
            })
        {
            continue;
        }
        let mut oos_ranges = Vec::<(u64, u64)>::new();
        let mut oos_rows = Vec::new();
        for fold in &folds {
            let (Some(start_ms), Some(end_ms)) = (
                fold["evaluationStartAtMs"].as_u64(),
                fold["evaluationEndAtMs"].as_u64(),
            ) else {
                oos_ranges.clear();
                break;
            };
            if start_ms >= end_ms || fold["originAtMs"].as_u64() != Some(start_ms) {
                oos_ranges.clear();
                break;
            }
            let start_day = start_ms / DAY_MS;
            let end_day = end_ms / DAY_MS;
            let selected_rows = family_rows
                .iter()
                .filter(|row| row.utc_day >= start_day && row.utc_day < end_day)
                .cloned()
                .collect::<Vec<_>>();
            if selected_rows.len() != config.evaluation_window_days as usize {
                oos_ranges.clear();
                break;
            }
            oos_ranges.push((start_day, end_day));
            oos_rows.extend(selected_rows);
        }
        if oos_ranges.len() != folds.len() {
            continue;
        }
        oos_rows.sort_by_key(|row| row.utc_day);
        let active_oos_rows = oos_rows
            .iter()
            .map(
                |row| crate::walk_forward_statistics::DailyPortfolioReturns {
                    utc_day: row.utc_day,
                    baseline_return_percent: row.baseline_return_percent,
                    candidate_returns_percent: BTreeMap::from([(
                        active.profile_id.clone(),
                        row.candidate_returns_percent[&active.profile_id],
                    )]),
                },
            )
            .collect::<Vec<_>>();
        let oos_inference = crate::walk_forward_statistics::summarize_oos_candidate(
            &active_oos_rows,
            &active.profile_id,
            true,
            true,
            config.bootstrap_replicates,
            config.expected_block_length_days,
        );
        let oos_spa = crate::walk_forward_statistics::stationary_bootstrap_spa(
            &oos_rows,
            true,
            true,
            config.bootstrap_replicates,
            config.expected_block_length_days,
            config.spa_minimum_day_clusters,
        );
        let (Some(holdout_start_ms), Some(holdout_end_ms)) = (
            replay["rollingOrigin"]["holdoutStartAtMs"].as_u64(),
            replay["rollingOrigin"]["holdoutEndAtMs"].as_u64(),
        ) else {
            continue;
        };
        let holdout_start_day = holdout_start_ms / DAY_MS;
        let holdout_end_day = holdout_end_ms / DAY_MS;
        if holdout_end_day.saturating_sub(holdout_start_day) != config.final_holdout_days
            || oos_ranges.iter().any(|(_, end)| *end > holdout_start_day)
        {
            continue;
        }
        let holdout_rows = family_rows
            .iter()
            .filter(|row| row.utc_day >= holdout_start_day && row.utc_day < holdout_end_day)
            .map(
                |row| crate::walk_forward_statistics::DailyPortfolioReturns {
                    utc_day: row.utc_day,
                    baseline_return_percent: row.baseline_return_percent,
                    candidate_returns_percent: BTreeMap::from([(
                        active.profile_id.clone(),
                        row.candidate_returns_percent[&active.profile_id],
                    )]),
                },
            )
            .collect::<Vec<_>>();
        if holdout_rows.len() != config.final_holdout_days as usize {
            continue;
        }
        let holdout_inference = crate::walk_forward_statistics::summarize_oos_candidate(
            &holdout_rows,
            &active.profile_id,
            true,
            true,
            config.bootstrap_replicates,
            config.expected_block_length_days,
        );
        let oos_groups = paired_evidence_groups(replay, &active.profile_id, &oos_ranges, DAY_MS);
        let holdout_groups = paired_evidence_groups(
            replay,
            &active.profile_id,
            &[(holdout_start_day, holdout_end_day)],
            DAY_MS,
        );
        let mut oos_ids = BTreeSet::new();
        let mut holdout_ids = BTreeSet::new();
        for pair in replay["pairedObservations"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if pair["candidate"]["profile_id"].as_str() != Some(active.profile_id.as_str()) {
                continue;
            }
            let Some(day) = pair["signal_timestamp_ms"].as_u64().map(|at| at / DAY_MS) else {
                continue;
            };
            let target = if oos_ranges
                .iter()
                .any(|(start, end)| day >= *start && day < *end)
            {
                Some(&mut oos_ids)
            } else if day >= holdout_start_day && day < holdout_end_day {
                Some(&mut holdout_ids)
            } else {
                None
            };
            if let Some(target) = target {
                target.extend(
                    pair["sourceEventIds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
            }
        }
        let mut fold_training_ids = BTreeSet::new();
        let mut fold_evaluation_ids = BTreeSet::new();
        for fold in &folds {
            fold_training_ids.extend(
                fold["trainingSourceEventIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
            fold_evaluation_ids.extend(
                fold["evaluationSourceEventIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
        }
        let canonical_ids_digest = |ids: &BTreeSet<String>| {
            format!(
                "sha256:{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(
                    ids.iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n")
                        .as_bytes()
                )
            )
        };
        let source_lineage = exact_coverage["sourceLineage"].clone();
        let source_lineage_sha256 = exact_coverage["sourceLineageSha256"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let calculated_lineage_hash = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                serde_json::to_vec(&source_lineage).unwrap_or_default()
            )
        );
        if source_lineage_sha256.is_empty() || source_lineage_sha256 != calculated_lineage_hash {
            continue;
        }
        let oos_holdout_intersection = oos_ids
            .intersection(&holdout_ids)
            .cloned()
            .collect::<BTreeSet<_>>();
        let validated = oos_inference.status == "available"
            && holdout_inference.status == "available"
            && oos_spa.status == "available"
            && oos_spa.p_value.is_some_and(|p| p <= 0.05)
            && oos_inference
                .expectancy_lcb_95_percent
                .is_some_and(|value| value > 0.0)
            && holdout_inference
                .expectancy_lcb_95_percent
                .is_some_and(|value| value > 0.0)
            && oos_groups.len() as f64 >= config.minimum_effective_sample_size
            && holdout_groups.len() as f64 >= config.minimum_effective_sample_size
            && !oos_ids.is_empty()
            && !holdout_ids.is_empty()
            && oos_holdout_intersection.is_empty()
            && fold_evaluation_ids == oos_ids
            && fold_training_ids.is_disjoint(&holdout_ids)
            && exact_coverage["workerHistoryComplete"] == true
            && active_cohort["historyCoverage"] == "complete"
            && active_cohort["costCoverage"] == "complete"
            && active_cohort["searchFamilyCoverage"] == "complete";
        if !validated {
            continue;
        }
        let fold_ranges = folds
            .iter()
            .map(|fold| {
                json!({
                    "originAtMs":fold["originAtMs"],
                    "evaluationStartAtMs":fold["evaluationStartAtMs"],
                    "evaluationEndAtMs":fold["evaluationEndAtMs"],
                })
            })
            .collect::<Vec<_>>();
        let oos_ids_digest = canonical_ids_digest(&oos_ids);
        let holdout_ids_digest = canonical_ids_digest(&holdout_ids);
        let intersection_digest = canonical_ids_digest(&oos_holdout_intersection);
        let lineage = json!({
            "schemaVersion":3,
            "profileId":active.profile_id,
            "profileVersion":active.version,
            "marketRegime":regime,
            "direction":direction,
            "horizonSeconds":active_scope["horizonSeconds"],
            "horizonScope":horizon_scope,
            "costEvidenceClass":"source_backed_modeled_counterfactual_spot",
            "sourceEpoch":format!("composite:{source_lineage_sha256}"),
            "sourceCursorStart":null,
            "sourceCursorEnd":null,
            "sourceLineageSha256":source_lineage_sha256,
            "oosFoldCount":folds.len(),
            "oosSourceEventCount":oos_ids.len(),
            "oosSourceEventIdsSha256":oos_ids_digest,
            "oosFoldRangesSha256":format!("sha256:{:x}",<sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&fold_ranges).unwrap_or_default())),
            "oosStartTimestampMs":oos_ranges.first().map(|(start,_)| start.saturating_mul(DAY_MS)),
            // Persist the final included OOS millisecond. The next UTC day is
            // an exclusive boundary, and may equal the holdout start without
            // any temporal overlap.
            "oosEndTimestampMs":oos_ranges.last().map(|(_,end)| end.saturating_mul(DAY_MS).saturating_sub(1)),
            "finalHoldoutSourceEventCount":holdout_ids.len(),
            "finalHoldoutSourceEventIdsSha256":holdout_ids_digest,
            "finalHoldoutStartTimestampMs":holdout_start_ms,
            "finalHoldoutEndTimestampMs":holdout_end_ms,
            "oosHoldoutIntersectionCount":oos_holdout_intersection.len(),
            "oosHoldoutIntersectionIdsSha256":intersection_digest,
        });
        let parameter_digest = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                serde_json::to_vec(&active.parameters).unwrap_or_default()
            )
        );
        let mut certificate = json!({
            "schemaVersion":3,
            "status":"validated",
            "profileId":active.profile_id,
            "profileVersion":active.version,
            "symbol":active.symbol,
            "strategy":active.strategy,
            "marketRegime":regime,
            "direction":direction,
            "horizonSeconds":active_scope["horizonSeconds"],
            "horizonScope":horizon_scope,
            "pointInTimeCutoffTimestampMs":holdout_end_ms.saturating_add(1),
            "sourceRunId":replay["runId"],
            "sourceDatasetHash":replay["datasetHash"],
            "replayConfigVersion":config.config_version,
            "replayConfigHash":config.config_hash(),
            "activeProfileParameterDigest":parameter_digest,
            "lineage":lineage,
        });
        let exact_source_coverage = json!({
            "historyCoverage":active_cohort["historyCoverage"],
            "costCoverage":active_cohort["costCoverage"],
            "costEvidenceClass":"source_backed_modeled_counterfactual_spot",
            "sourceOutcomeCount":active_cohort["sourceOutcomeCount"],
            "sourceOutcomeIds":active_cohort["sourceOutcomeIds"],
            "sourceOutcomeIdsSha256":active_cohort["sourceOutcomeIdsSha256"],
            "costEvidenceSourceEventCount":active_cohort["completeCostSourceEventCount"],
            "costEvidenceIdentityCount":active_cohort["costEvidenceIdentityCount"],
            "costEvidenceSourceIds":active_cohort["costEvidenceSourceIds"],
            "costEvidenceSourceIdsSha256":active_cohort["costEvidenceSourceIdsSha256"],
            "learningEventIds":active_cohort["learningEventIds"],
            "learningEventIdsSha256":active_cohort["learningEventIdsSha256"],
            "searchFamilyCoverage":active_cohort["searchFamilyCoverage"],
            "searchEvidence":active_cohort["searchEvidence"],
            "searchEvidenceRecordCount":active_cohort["searchEvidenceRecordCount"],
            "searchEvidenceSourceIdsSha256":active_cohort["searchEvidenceSourceIdsSha256"],
            "searchEvidenceSourceEpochs":active_cohort["searchEvidenceSourceEpochs"],
        });
        let statistical_results = json!({
            "selectionProcedure":"expanding_training_only_stationary_spa_max_mean_delta_v1",
            "candidateProfileIds":candidates.keys().collect::<Vec<_>>(),
            "foldSelections":folds,
            "oosInference":oos_inference,
            "oosFamilySpa":oos_spa,
            "oosDistinctEvidenceGroups":oos_groups.len(),
            "holdoutInference":holdout_inference,
            "holdoutDistinctEvidenceGroups":holdout_groups.len(),
            "finalHoldoutUsedForSelection":false,
        });
        let source_membership = json!({
            "oosSourceEventIds":oos_ids,
            "finalHoldoutSourceEventIds":holdout_ids,
            "sourceLineage":source_lineage,
            "sourceLineageSha256":source_lineage_sha256,
        });
        for section in [
            exact_source_coverage,
            statistical_results,
            source_membership,
        ] {
            certificate
                .as_object_mut()
                .expect("certificate JSON object")
                .extend(
                    section
                        .as_object()
                        .expect("certificate section object")
                        .clone(),
                );
        }
        let certificate_id = format!(
            "scout-wf-v3:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                serde_json::to_vec(&certificate).unwrap_or_default()
            )
        );
        certificate["certificateId"] = json!(certificate_id);
        certificate["lineage"]["sourceCertificateId"] = json!(certificate_id);
        certificates.push(certificate);
    }
    certificates
}

fn paired_evidence_groups(
    replay: &Value,
    profile_id: &str,
    ranges: &[(u64, u64)],
    day_ms: u64,
) -> BTreeSet<String> {
    replay["pairedObservations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|pair| {
            pair["candidate"]["profile_id"].as_str() == Some(profile_id)
                && pair["evidence_group_id"]
                    .as_str()
                    .is_some_and(|group| !group.is_empty())
                && pair["evidence_group_id"] == pair["candidate"]["evidence_group_id"]
                && pair["evidence_group_id"] == pair["baseline"]["evidence_group_id"]
                && matches!(
                    pair["candidate"]["evidence_group_source"].as_str(),
                    Some("sample_group_id" | "comparison_id")
                )
                && matches!(
                    pair["baseline"]["evidence_group_source"].as_str(),
                    Some("sample_group_id" | "comparison_id")
                )
                && pair["candidateSourceEventId"] == pair["candidate"]["source_event_id"]
                && pair["baselineSourceEventId"] == pair["baseline"]["source_event_id"]
                && pair["sourceEventIds"].as_array().is_some_and(|ids| {
                    ids.len() == 2
                        && ids.iter().any(|id| id == &pair["candidateSourceEventId"])
                        && ids.iter().any(|id| id == &pair["baselineSourceEventId"])
                })
        })
        .filter_map(|pair| {
            let day = pair["signal_timestamp_ms"].as_u64()? / day_ms;
            ranges
                .iter()
                .any(|(start, end)| day >= *start && day < *end)
                .then(|| pair["evidence_group_id"].as_str().map(str::to_owned))
                .flatten()
        })
        .collect()
}

fn selected_search_contains_group(
    searches: &Value,
    sample_group_id: &str,
    source_history_start_ms: Option<u64>,
) -> bool {
    !sample_group_id.is_empty()
        && searches["searches"].as_array().is_some_and(|rows| {
            rows.iter().any(|search| {
                source_history_start_ms.is_none_or(|start| {
                    search["as_of_timestamp_ms"]
                        .as_u64()
                        .is_some_and(|timestamp| timestamp >= start)
                }) && search["candidates"].as_array().is_some_and(|candidates| {
                    candidates.iter().any(|candidate| {
                        candidate["stage"] == "expanded"
                            && candidate["selection_result"] == "selected"
                            && candidate["sample_group_id"].as_str() == Some(sample_group_id)
                    })
                })
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structure_catalogue_coverage_lists_every_id_and_explicit_gaps() {
        let coverage = structure_catalogue_coverage(&[
            json!({
                "candidate": {
                    "structure_attribution":{"catalogue_id":"REV-SFP"},
                    "structure_evidence_disposition":"negative"
                }
            }),
            json!({
                "candidate": {
                    "structure_attribution":{"catalogue_id":"HARM-GARTLEY"},
                    "structure_evidence_disposition":"unsupported"
                }
            }),
            json!({
                "candidate": {
                    "structure_attribution":{"catalogue_id":"UNREGISTERED-COMPOSITION"},
                    "structure_evidence_disposition":"positive"
                }
            }),
            json!({
                "candidate": {
                    "structure_attribution":{"catalogue_id":"REV-SFP"},
                    "structure_evidence_disposition":"stale"
                }
            }),
            json!({
                "candidate": {
                    "structure_attribution":{"catalogue_id":"REV-SFP"},
                    "structure_evidence_disposition":"mismatched"
                }
            }),
            json!({
                "candidate": {
                    "structure_attribution":{"catalogue_id":"REV-SFP"},
                    "structure_evidence_disposition":"untested"
                }
            }),
        ]);
        let catalogue = coverage["catalogue"].as_array().unwrap();
        assert_eq!(coverage["registry_count"], 52);
        assert_eq!(catalogue.len(), 52);
        let find = |id: &str| {
            catalogue
                .iter()
                .find(|entry| entry["catalogue_id"] == id)
                .unwrap()
        };
        assert_eq!(find("REV-SFP")["disposition"], "mixed");
        assert_eq!(find("REV-SFP")["disposition_counts"]["stale"], 1);
        assert_eq!(find("REV-SFP")["disposition_counts"]["mismatched"], 1);
        assert_eq!(find("REV-SFP")["disposition_counts"]["untested"], 1);
        assert_eq!(find("REV-SFP")["acquisition_capability"], "supported");
        assert_eq!(find("HARM-GARTLEY")["disposition"], "unsupported");
        assert_eq!(
            find("HARM-GARTLEY")["acquisition_capability"],
            "unsupported"
        );
        assert_eq!(
            find("HARM-BAT")["acquisition_gap_reason"],
            "detector_not_implemented"
        );
        assert_eq!(find("QUANT-ZREV")["disposition"], "unsupported");
        assert_eq!(find("QUANT-ZREV")["acquisition_capability"], "unsupported");
        assert_eq!(
            find("QUANT-ZREV")["acquisition_gap_reason"],
            "detector_not_implemented"
        );
        assert_eq!(coverage["unregistered_attributions"], 1);
    }

    #[test]
    fn structure_policy_assessments_use_unique_complete_cost_clusters() {
        let attribution = |cluster: &str| {
            json!({
                "schema_version":"structure_attribution:v1", "catalogue_id":"REV-SFP",
                "detector_id":"sfp", "detector_version":"1", "variant_id":"default",
                "parameters_sha256":"sha256:fa33c6d5a4642c823229277068012ffa8a572e887153942876f06d33b9a0527c",
                "parameters":{"lookback":3.0}, "opportunity_cluster_id":cluster,
                "arm_role":"candidate", "context":{"timeframe":"5m",
                    "scout_arm_evidence":{
                        "schema_version":1,"request_id":"rev-sfp-trial:v1:request-1",
                        "signal_timestamp_ms":10,"evaluated_timestamp_ms":20,
                        "comparison_id":"rev-sfp-comparison:v1:comparison-1",
                        "arm_id":"rev-sfp-arm:stop-buffer-005","arm_role":"context",
                        "hypothesis":"sweep_extreme_plus_0_05_atr_stop",
                        "status":"untested","stop_anchor":"sweep_extreme",
                        "stop_price":99.0,"stop_buffer_atr":0.05,
                        "target_anchor":"confirmed_opposing_swing","target_price":105.0,
                        "source_quote_path_digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "quote_fx_path_digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                        "modeled_cost_status":"per_arm_exit_fee_schedule_unavailable",
                        "counterfactual_path":{
                            "status":"no_trigger","observation_window_complete":true,
                            "fallback":"unchanged_baseline","trigger_kind":null,
                            "executable_side":null,"trigger_timestamp_ms":null,
                            "trigger_quote_price":null,"source_record_id":null,
                            "observation_end_timestamp_ms":1200,"reason":"no trigger in sourced window"
                        },
                        "blockers":["market_depth_and_fill_evidence_unavailable"]
                    }}
            })
        };
        let pair = |cluster: &str, delta: f64, event_time| {
            json!({
                "comparison_id":"cmp-1",
                "candidate":{
                    "structure_attribution":attribution(cluster),"profile_id":"p1","profile_version":2,
                    "opportunity_id":format!("opportunity-{cluster}"),"trade_id":format!("trade-{cluster}"),
                    "source_event_id":format!("event-{cluster}"),
                    "cost_breakdown":{"executable_arm_evidence":{
                        "schema_version":1,"symbol":"BTC-USDT","comparison_id":"cmp-1",
                        "arm_id":"arm-candidate","arm_role":"candidate","disposition":"complete",
                        "certification_eligible":true,"synthetic":true,
                        "quote_path_evidence":{},"depth_evidence":{},"modeled_fill_eligibility":{},
                        "actual_fill_disposition":{},"fee_evidence":{},"slippage_evidence":{},
                        "fx_evidence":{},"exit_trigger_execution":{},"exit_cost_evidence":{},"blockers":[]
                    }},
                    "actual_net_return_percent":0.25
                },
                "symbol":"BTC-USDT","strategy":"momentum","direction":"long",
                "market_regime":"trend","horizon_seconds":300,"net_return_delta_percent":delta,
                "cost_status":"complete_for_both_arms","evaluated_timestamp_ms":event_time,
                "sourceEventIds":[format!("candidate-{cluster}"),format!("baseline-{cluster}")]
            })
        };
        let mut second_geometry = pair("cluster-2", 0.1, 12);
        second_geometry["candidate"]["structure_attribution"]["context"]["level"] = json!(104.2);
        second_geometry["candidate"]["structure_attribution"]["context"]["sweep_extreme"] =
            json!(105.0);
        let (assessments, truncated) = structure_policy_assessments(
            &[
                pair("cluster-1", 0.3, 10),
                pair("cluster-1", 0.3, 11),
                second_geometry,
                json!({
                    "candidate":{"structure_attribution":attribution("cluster-3"),"profile_id":"p1","profile_version":2},
                    "symbol":"BTC-USDT","strategy":"momentum","direction":"long",
                    "market_regime":"trend","horizon_seconds":300,
                    "cost_status":"one_or_both_arms_missing_cost_breakdown","evaluated_timestamp_ms":13
                }),
            ],
            "run-1",
        );
        assert!(!truncated);
        assert_eq!(assessments.as_array().unwrap().len(), 1);
        let assessment = &assessments[0];
        assert_eq!(assessment["opportunity_cluster_count"], 3);
        assert_eq!(assessment["complete_cost_clusters"], 0);
        assert_eq!(assessment["incomplete_cost_clusters"], 3);
        let actual_evidence = assessment["actual_execution_evidence"].as_array().unwrap();
        assert_eq!(actual_evidence.len(), 2);
        assert!(actual_evidence.iter().all(|row| {
            row["evidence"]["synthetic"] == true
                && row["eligible_for_actual_outcome_pair"] == false
                && row["net_return_percent"].is_null()
        }));
        assert!(assessment["paired_net_delta_mean_percent"].is_null());
        assert_eq!(assessment["disposition"], "incomplete");
        assert_eq!(assessment["source_certificate_id"], Value::Null);
        assert_eq!(assessment["source_certificate_hash"], Value::Null);
        assert_eq!(assessment["policy_status"], "rejected_not_selected");
        assert_eq!(assessment["publication_eligible"], false);
        assert_eq!(assessment["selected"], false);
        assert_eq!(assessment["baseline_preserved"], true);
        assert_eq!(assessment["qualified_policy_reference"], Value::Null);
        assert_eq!(
            assessment["alternative_arm_evidence"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            assessment["alternative_arm_evidence"][0]["status"],
            "untested"
        );
        assert_eq!(
            assessment["alternative_arm_evidence"][0]["stop_buffer_atr"],
            0.05
        );
        assert_eq!(
            assessment["alternative_arm_evidence"][0]["counterfactual_path"]["status"],
            "no_trigger"
        );
        assert_eq!(assessment["evidence_run_id"], "run-1");
        assert_eq!(assessment["source_event_ids"].as_array().unwrap().len(), 4);
        let blockers = assessment["blockers"].as_array().unwrap();
        assert!(blockers.iter().any(|b| b == "not_independently_certified"));
        assert!(
            blockers
                .iter()
                .any(|b| b == "independent_strict_validator_reference_missing")
        );
        assert!(
            blockers
                .iter()
                .any(|b| b == "strict_certificate_source_lineage_missing")
        );
        assert!(blockers
            .iter()
            .any(|b| b == "action_specific_independent_certificate_missing"));
        assert!(blockers
            .iter()
            .any(|b| b == "generic_profile_walk_forward_certificate_not_action_qualified"));
        assert!(
            blockers
                .iter()
                .any(|b| b == "paired_entry_timing_alternative_evidence_missing")
        );
        assert!(
            blockers
                .iter()
                .any(|b| b == "stop_target_trailing_alternative_evidence_missing")
        );
        assert!(
            blockers
                .iter()
                .any(|b| b == "candidate_policy_not_selected_baseline_preserved")
        );
        assert!(blockers.iter().any(|b| b == "policy_rejected_not_selected"));
        assert!(
            blockers
                .iter()
                .any(|b| b == "structural_alternative_arm_unscored")
        );
    }

    #[test]
    fn action_scoped_portfolio_status_rejects_synthetic_or_unlined_daily_returns() {
        let day = json!({
            "utc_day":"2026-01-01",
            "baseline_return_pct":0.0,
            "candidate_return_pct":0.0,
            "source_record_ids":["fixture-period"],
            "complete":true,
            "blockers":[]
        });
        let arm = |role: &str, synthetic: bool| json!({
            "arm_role":role,
            "arm_id":format!("{role}-arm"),
            "action_sha256":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "complete":true,
            "synthetic":synthetic,
            "fill_count":1,
            "reconciled_fill_count":1,
            "known_fee_count":1,
            "paper_exchange_fee_match_count":1,
            "opening_cash_usd":100.0,
            "closing_cash_usd":100.0,
            "source_epoch":"fixture-epoch",
            "source_cursor_start":1,
            "source_cursor_end":2,
            "source_record_ids":["fixture-fill","fixture-period"],
            "flat_days_utc":["2026-01-01"],
            "daily_portfolio_returns":[day],
            "blockers":[]
        });
        let evidence = json!({
            "schema_version":1,
            "status":"complete",
            "source_epoch":"fixture-epoch",
            "source_cursor_start":1,
            "source_cursor_end":2,
            "source_record_ids":["fixture-fill","fixture-period"],
            "blockers":[],
            "comparisons":[{
                "source_event_ids":["fixture-insight"],
                "source_insight_event_ids":["fixture-insight"],
                "opportunity_cluster_ids":["fixture-cluster"],
                "baseline_daily_portfolio_returns":[day],
                "candidate_daily_portfolio_returns":[day],
                "baseline_arms":[arm("baseline", false)],
                "candidate_arms":[arm("candidate", true)],
                "blockers":[]
            }]
        });
        assert!(!action_scoped_portfolio_evidence_is_complete(&evidence));

        let mut non_synthetic_but_unlined = evidence;
        non_synthetic_but_unlined["comparisons"][0]["candidate_arms"][0]["synthetic"] =
            json!(false);
        non_synthetic_but_unlined["comparisons"][0]["candidate_arms"][0]["daily_portfolio_returns"][0]["source_record_ids"] =
            json!([]);
        assert!(!action_scoped_portfolio_evidence_is_complete(&non_synthetic_but_unlined));
    }

    #[test]
    fn rev_sfp_negative_candidate_keeps_baseline_and_is_not_selected() {
        let attribution = |cluster: &str| {
            json!({
                "schema_version":"structure_attribution:v1", "catalogue_id":"REV-SFP",
                "detector_id":"sfp", "detector_version":"1", "variant_id":"default",
                "parameters_sha256":"sha256:fa33c6d5a4642c823229277068012ffa8a572e887153942876f06d33b9a0527c",
                "parameters":{"lookback":3.0}, "opportunity_cluster_id":cluster,
                "arm_role":"candidate", "context":{"timeframe":"5m"}
            })
        };
        let pair = |cluster: &str, delta: f64| {
            json!({
                "candidate":{"structure_attribution":attribution(cluster),"profile_id":"p1","profile_version":2},
                "symbol":"BTC-USDT","strategy":"momentum","direction":"long",
                "market_regime":"trend","horizon_seconds":300,"net_return_delta_percent":delta,
                "cost_status":"complete_for_both_arms","sourceEventIds":[format!("candidate-{cluster}"),format!("baseline-{cluster}")]
            })
        };
        let (assessments, _) = structure_policy_assessments(
            &[pair("cluster-1", -0.2), pair("cluster-2", -0.1)],
            "run-negative",
        );
        let assessment = &assessments[0];
        assert_eq!(assessment["disposition"], "incomplete");
        assert_eq!(assessment["policy_status"], "rejected_not_selected");
        assert_eq!(assessment["selected"], false);
        assert_eq!(assessment["baseline_preserved"], true);
        assert!(
            assessment["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b == "policy_rejected_not_selected")
        );
    }

    fn scout_cash_identity_fixture() -> (Value, Value, Value) {
        let source_lineage = json!({
            "outcomes":{"workers":[{"strategy":"live-momentum","sourceLineage":{
                "sourceEpoch":"outcomes-epoch","sourceCursorStart":10,"sourceCursorEnd":12,
                "sourceEventCount":3,"sourceRecordCount":3,"sourceInsertCount":3,"sourceDeletes":0,
                "archiveCoverageComplete":true,"archivedRecordsUnscanned":0,
                "archivedRecordsUnavailable":0,"historyStartAtMs":100
            }}]},
            "searches":{"workers":[{"strategy":"live-momentum","sourceLineage":{
                "sourceEpoch":"searches-epoch","sourceCursorStart":20,"sourceCursorEnd":22,
                "sourceEventCount":3,"sourceRecordCount":3,"sourceInsertCount":3,"sourceDeletes":0,
                "archiveCoverageComplete":true,"archivedRecordsUnscanned":0,
                "archivedRecordsUnavailable":0,"historyStartAtMs":100
            }}]},
            "instances":{"workers":[{"strategy":"live-momentum","sourceLineage":{
                "sourceEpoch":"instances-epoch","sourceCursorStart":30,"sourceCursorEnd":32,
                "sourceEventCount":3,"sourceRecordCount":3,"sourceInsertCount":3,"sourceDeletes":0,
                "archiveCoverageComplete":true,"archivedRecordsUnscanned":0,
                "archivedRecordsUnavailable":0,"historyStartAtMs":100
            }}]}
        });
        let source_lineage_sha256 = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&source_lineage).unwrap())
        );
        let source_coverage = json!({
            "sourceRunId":"run-1","sourceDatasetHash":"dataset-1",
            "workerHistoryComplete":true,"searchHistoryComplete":true,
            "sourceEpochCursorArchiveLineageComplete":true,"censusTruncated":false,
            "sourceLineage":source_lineage,"sourceLineageSha256":source_lineage_sha256
        });
        let cohort = json!({
            "historyCoverage":"complete","costCoverage":"complete","searchFamilyCoverage":"complete",
            "profileId":"candidate-profile","profileVersion":2,
            "sourceProfileId":"baseline-profile","sourceProfileVersion":1,
            "sourceOutcomeCount":3,"sourceOutcomeIdsSha256":"sha256:outcomes",
            "searchEvidenceRecordCount":3,"searchEvidenceSourceIdsSha256":"sha256:searches",
            "strategy":"live-momentum","symbol":"BTC-USDT","marketRegime":"trend",
            "direction":"long","horizonSeconds":null,"horizonScope":"strategy_exit_unconditioned",
            "historyStartAtMs":100
        });
        let configuration = json!({
            "max_active_positions":2,"max_sample_notional":500.0,
            "order_type":"limit"
        });
        let config_hash = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(serde_json::to_vec(&configuration).unwrap())
        );
        let capital_configuration = json!({
            "schemaVersion":1,"status":"complete",
            "capitalModel":"max_active_positions_x_max_sample_notional_usd_v1",
            "capitalUsd":1_000.0,"maxActivePositions":2,"maxSampleNotionalUsd":500.0,
            "configHash":config_hash,"configuration":configuration
        });
        (source_coverage, cohort, capital_configuration)
    }

    fn refresh_scout_cash_lineage_digest(source_coverage: &mut Value) {
        let digest = format!(
            "sha256:{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(
                serde_json::to_vec(&source_coverage["sourceLineage"]).unwrap()
            )
        );
        source_coverage["sourceLineageSha256"] = json!(digest);
    }

    #[test]
    fn exact_candidate_selection_uses_only_training_daily_portfolio_rows() {
        const DAY_MS: u64 = 86_400_000;
        let daily_rows = |return_percent: f64, amplitude: f64| {
            (0..39)
                .map(|day| {
                    let variation = ((day % 5) as f64 - 2.0) * amplitude;
                    json!({
                        "utcDay":day,
                        "periodStartAtMs":day * DAY_MS,
                        "periodEndAtMs":(day + 1) * DAY_MS,
                        "portfolioReturnPercent":return_percent + variation,
                    })
                })
                .collect::<Vec<_>>()
        };
        let scope = |profile_id: &str, return_percent: f64| {
            json!({
                "profileId":profile_id,
                "sourceProfileId":"baseline",
                "symbol":"BTC-USDT",
                "strategy":"live-momentum",
                "marketRegime":"trend",
                "direction":"long",
                "horizonScope":"strategy_exit_unconditioned",
                "horizonSeconds":null,
                "status":"complete",
                "candidate":{"dailyPortfolioReturns":daily_rows(return_percent,0.02)},
                "baseline":{"dailyPortfolioReturns":daily_rows(0.0,0.01)},
            })
        };
        let mut replay = json!({
            "armScopedPortfolioEvidence":{"scopes":[
                scope("candidate-best",0.5),
                scope("candidate-worse",0.1),
            ]},
            "rollingOrigin":{"folds":[{
                "originAtMs":31 * DAY_MS,
                "evaluationStartAtMs":31 * DAY_MS,
                "evaluationEndAtMs":38 * DAY_MS,
            }]},
        });
        let selected = select_rolling_origin_candidate_families(&replay);
        assert_eq!(selected.as_array().unwrap().len(), 1);
        assert_eq!(selected[0]["status"], "evaluated");
        assert_eq!(
            selected[0]["folds"][0]["selectedCandidateProfileId"],
            "candidate-best"
        );
        assert_eq!(selected[0]["folds"][0]["trainingDayCount"], 30);
        assert_eq!(
            selected[0]["folds"][0]["trainingOutcomesStrictlyBeforeOrigin"],
            true
        );

        // Changing every candidate return in the evaluation window cannot
        // affect the training-only selection.
        for row in
            replay["armScopedPortfolioEvidence"]["scopes"][1]["candidate"]["dailyPortfolioReturns"]
                .as_array_mut()
                .unwrap()
        {
            if row["utcDay"]
                .as_u64()
                .is_some_and(|day| (31..38).contains(&day))
            {
                row["portfolioReturnPercent"] = json!(900.0);
            }
        }
        let evaluation_changed = select_rolling_origin_candidate_families(&replay);
        assert_eq!(
            evaluation_changed[0]["folds"][0]["selectedCandidateProfileId"],
            "candidate-best"
        );

        replay["armScopedPortfolioEvidence"]["scopes"][1]["status"] = json!("partial");
        replay["armScopedPortfolioEvidence"]["scopes"][1]["candidate"]["status"] = json!("partial");
        replay["armScopedPortfolioEvidence"]["scopes"][1]["candidate"]["cashPeriods"] = json!([]);
        replay["armScopedPortfolioEvidence"]["scopes"][1]["candidate"]["dailyPortfolioReturns"] =
            json!([]);
        let incomplete = select_rolling_origin_candidate_families(&replay);
        assert_eq!(incomplete[0]["status"], "incomplete_arm_source_coverage");
        assert!(incomplete[0]["folds"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    #[cfg(feature = "test-support")]
    async fn validated_certificate_uses_training_folds_and_untouched_active_profile_holdout() {
        let active_profile = strategy::StrategyProfile {
            profile_id: "active-profile".into(),
            version: 1,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([("lookback".into(), 20.0)]),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let handoff =
            crate::test_support::persisted_certificate_handoff(active_profile, crate::now_ms())
                .await;
        assert_eq!(handoff.certificate["status"], "validated");
        assert_eq!(handoff.certificate["oosDistinctEvidenceGroups"], 42);
        assert_eq!(handoff.certificate["holdoutDistinctEvidenceGroups"], 28);
        let published = handoff
            .snapshot
            .walk_forward_evidence
            .values()
            .next()
            .expect("public Learning snapshot exposes the generated certificate");
        assert_eq!(published.evidence_contract_version, 3);
        assert_eq!(
            published
                .validation_lineage
                .as_ref()
                .and_then(|lineage| lineage.source_certificate_id.as_deref()),
            handoff.certificate["certificateId"].as_str()
        );
        assert_eq!(
            handoff.strategy_snapshot["walk_forward_evidence"]
                .as_object()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn scout_arm_cash_ledger_reconciles_modeled_capital_and_position_marks() {
        let source_quote_path = json!({
            "status":"complete", "symbol":"BTC-USD",
            "entryQuote":{"ask":100.0},
            "coverage":{"freshnessMaxAgeMs":10},
            "sourceEvents":[
                {"sourceRecordId":"mark-entry","timestampMs":100,"bid":100.0,"ask":100.0},
                {"sourceRecordId":"mark-exit","timestampMs":200,"bid":102.0,"ask":102.0}
            ]
        });
        let position = ScoutPortfolioPosition {
            source_event_id: "worker|epoch|outcome-1".into(),
            evidence_group_id: "opportunity-1".into(),
            decision_id: "decision-1".into(),
            opened_at_ms: 100,
            closed_at_ms: 200,
            notional_usd: 100.0,
            gross_return_percent: 2.0,
            entry_fee_percent: 0.1,
            exit_fee_percent: 0.1,
            net_return_percent: 1.8,
            source_quote_path,
            fx_quote_path: json!({"status":"not_required","currency":"USD"}),
            entry_fee_schedule_id: "fees-v1".into(),
            exit_fee_schedule_id: "fees-v1".into(),
            entry_fee_source_record_id: "fee-source-entry".into(),
            exit_fee_source_record_id: "fee-source-exit".into(),
        };
        let ledger = simulate_scout_cash_ledger(
            vec![position],
            json!({
                "capitalUsd":1000.0,
                "maxActivePositions":2,
                "maxSampleNotionalUsd":500.0,
                "configHash":"sha256:fixture"
            }),
            0,
        );
        assert_eq!(ledger["status"], "complete");
        assert_eq!(ledger["startingCashUsd"], 1000.0);
        assert!((ledger["endingCashUsd"].as_f64().unwrap() - 1001.8).abs() < 1e-9);
        assert!((ledger["realizedNetPnlUsd"].as_f64().unwrap() - 1.8).abs() < 1e-9);
        assert!(ledger["cashConserved"].as_bool().unwrap());
        assert_eq!(ledger["equityCurve"][1]["activePositionCount"], 1);
        assert_eq!(
            ledger["equityCurve"][1]["activeOutcomeSourceEventIds"][0],
            "worker|epoch|outcome-1"
        );
        assert_eq!(ledger["positionPeriods"].as_array().unwrap().len(), 1);
        assert_eq!(
            ledger["positionPeriods"][0]["entryFeeSourceRecordId"],
            "fee-source-entry"
        );
    }

    #[test]
    fn scout_cash_identity_rejects_missing_incomplete_and_ambiguous_source_lineage() {
        for source_name in ["outcomes", "searches", "instances"] {
            for failure in ["missing", "incomplete", "ambiguous"] {
                let (mut source_coverage, cohort, configuration) = scout_cash_identity_fixture();
                let workers = source_coverage["sourceLineage"][source_name]["workers"]
                    .as_array_mut()
                    .unwrap();
                match failure {
                    "missing" => workers.clear(),
                    "incomplete" => {
                        workers[0]["sourceLineage"]["archiveCoverageComplete"] = json!(false);
                    }
                    "ambiguous" => {
                        let duplicate = workers[0].clone();
                        workers.push(duplicate);
                    }
                    _ => unreachable!(),
                }
                refresh_scout_cash_lineage_digest(&mut source_coverage);

                assert!(
                    scout_arm_cash_period_identity(
                        &source_coverage,
                        &cohort,
                        "candidate",
                        &configuration,
                        "candidate-profile",
                        2,
                    )
                    .is_none(),
                    "{source_name} lineage must reject {failure} worker source coverage"
                );
            }
        }
    }

    #[test]
    fn scout_cash_identity_rejects_incomplete_outcome_search_and_scope_identity() {
        let (source_coverage, cohort, configuration) = scout_cash_identity_fixture();
        let valid = scout_arm_cash_period_identity(
            &source_coverage,
            &cohort,
            "candidate",
            &configuration,
            "candidate-profile",
            2,
        );
        assert!(valid.is_some());

        for (field, value) in [
            ("historyCoverage", json!("partial")),
            ("sourceOutcomeCount", json!(0)),
            ("sourceOutcomeIdsSha256", Value::Null),
            ("searchFamilyCoverage", json!("partial")),
            ("searchEvidenceRecordCount", json!(0)),
            ("searchEvidenceSourceIdsSha256", Value::Null),
        ] {
            let mut invalid_cohort = cohort.clone();
            invalid_cohort[field] = value;
            assert!(
                scout_arm_cash_period_identity(
                    &source_coverage,
                    &invalid_cohort,
                    "candidate",
                    &configuration,
                    "candidate-profile",
                    2,
                )
                .is_none(),
                "{field} must block cash identity"
            );
        }

        assert!(
            scout_arm_cash_period_identity(
                &source_coverage,
                &cohort,
                "candidate",
                &configuration,
                "different-profile",
                2,
            )
            .is_none()
        );
        assert!(
            scout_arm_cash_period_identity(
                &source_coverage,
                &cohort,
                "candidate",
                &configuration,
                "candidate-profile",
                3,
            )
            .is_none()
        );
        let mut invalid_configuration = configuration.clone();
        invalid_configuration["configHash"] = json!("sha256:wrong-config");
        assert!(
            scout_arm_cash_period_identity(
                &source_coverage,
                &cohort,
                "candidate",
                &invalid_configuration,
                "candidate-profile",
                2,
            )
            .is_none()
        );
    }

    #[test]
    fn partial_scout_cash_state_suppresses_intervals_and_selection() {
        let (source_coverage, cohort, configuration) = scout_cash_identity_fixture();
        let identity = scout_arm_cash_period_identity(
            &source_coverage,
            &cohort,
            "candidate",
            &configuration,
            "candidate-profile",
            2,
        )
        .unwrap();
        let mut partial_ledger = json!({
            "status":"partial",
            "cashPeriods":[{"startTimestampMs":1,"endTimestampMs":10,"cashUsd":100.0}]
        });
        assert!(!bind_scout_cash_periods(&mut partial_ledger, &identity));
        assert!(partial_ledger["cashPeriods"].as_array().unwrap().is_empty());
    }

    #[test]
    fn scout_cash_periods_are_bound_to_arm_lineage_and_split_at_utc_day_boundaries() {
        const DAY_MS: u64 = 86_400_000;
        let (source_coverage, cohort, configuration) = scout_cash_identity_fixture();
        let identity = scout_arm_cash_period_identity(
            &source_coverage,
            &cohort,
            "candidate",
            &configuration,
            "candidate-profile",
            2,
        )
        .unwrap();
        let mut ledger = json!({
            "status":"complete",
            "cashPeriods":[{
                "startTimestampMs":DAY_MS - 5,
                "endTimestampMs":DAY_MS + 5,
                "cashUsd":1_000.0,
                "sourceCoverage":"complete_replayed_arm_entry_exit_census"
            }]
        });

        assert!(bind_scout_cash_periods(&mut ledger, &identity));
        let periods = ledger["cashPeriods"].as_array().unwrap();
        assert_eq!(periods.len(), 2);
        assert_eq!(periods[0]["periodStartAtMs"], DAY_MS - 5);
        assert_eq!(periods[0]["periodEndAtMs"], DAY_MS);
        assert_eq!(periods[1]["periodStartAtMs"], DAY_MS);
        assert_eq!(periods[1]["periodEndAtMs"], DAY_MS + 5);
        assert_eq!(
            periods[0]["intervalSemantics"],
            "[periodStartAtMs,periodEndAtMs)"
        );
        assert!(periods[0]["portfolioScopeId"].is_string());
        assert_eq!(
            periods[0]["sourceCursorRanges"][0]["sourceEpoch"],
            "outcomes-epoch"
        );
        assert_eq!(periods[0]["sourceCursorRanges"][0]["sourceCursorEnd"], 12);
        assert_eq!(periods[0]["sourceOutcomeCount"], 3);
        assert_eq!(periods[0]["arm"], "candidate");
        assert_eq!(periods[0]["activePositionCount"], 0);
        assert!(
            periods
                .iter()
                .all(|period| period["evidenceId"].is_string())
        );
        assert_eq!(ledger["cashPeriodCoverage"]["status"], "complete");
    }

    #[test]
    fn scout_cash_periods_reject_overlapping_or_nonpositive_ranges() {
        let (source_coverage, cohort, configuration) = scout_cash_identity_fixture();
        let identity = scout_arm_cash_period_identity(
            &source_coverage,
            &cohort,
            "candidate",
            &configuration,
            "candidate-profile",
            2,
        )
        .unwrap();
        let mut ledger = json!({
            "status":"complete",
            "cashPeriods":[
                {"startTimestampMs":1,"endTimestampMs":10,"cashUsd":100.0},
                {"startTimestampMs":9,"endTimestampMs":20,"cashUsd":100.0}
            ]
        });

        assert!(!bind_scout_cash_periods(&mut ledger, &identity));
        assert!(ledger["cashPeriods"].as_array().unwrap().is_empty());
        assert_eq!(
            bind_scout_cash_periods(
                &mut json!({"status":"complete","cashPeriods":[{"startTimestampMs":2,"endTimestampMs":2,"cashUsd":100.0}]}),
                &identity,
            ),
            false
        );
    }

    fn pm_interval(
        evidence_id: &str,
        start_ms: u64,
        end_ms: u64,
        fill_start: u64,
        fill_end: u64,
        topup_start: u64,
        topup_end: u64,
        baseline: bool,
    ) -> Value {
        let mut interval = json!({
            "schema_version": 1,
            "evidence_id": evidence_id,
            "portfolio_id": "paper-default",
            "execution_mode": "paper",
            "interval_start_utc_ms": start_ms,
            "interval_end_utc_ms": end_ms,
            "ledger_epoch": "epoch-1",
            "fill_cursor_start": fill_start,
            "fill_cursor_end": fill_end,
            "trade_row_cursor_end": fill_end,
            "topup_cursor_start": topup_start,
            "topup_cursor_end": topup_end,
            "baseline_source": "position_manager_account_fill_topup_ledger_v1",
            "baseline_evidence_id": "baseline-0",
            "is_baseline": baseline,
            "opening_cash_amount": 10_000.0,
            "opening_cash_currency": "USD",
            "opening_cash_balances_by_currency": {"USD": 10_000.0, "USDT": 1.0},
            "opening_cash_value_usd_by_currency": {"USD": 10_000.0, "USDT": 1.0},
            "opening_cash_total_usd": 10_001.0,
            "opening_fx_rates_usd_by_currency": {"USD": 1.0, "USDT": 1.0},
            "opening_fx_rates_updated_at_by_currency": {"USD": start_ms, "USDT": start_ms},
            "known_symbols": ["BTC-USDT"],
            "positions": [{"symbol":"BTC-USDT","quantity":0.0}],
            "explicit_flat_symbols": ["BTC-USDT"],
            "all_symbols_covered": true,
        });
        let coverage = json!({
            "symbol_coverage_scope": "all_position_symbols_in_position_manager_ledger",
            "cashflow_since_origin_by_currency": {"USD": 25.0, "USDT": -0.1},
            "cash_balances_by_currency": {"USD": 10_025.0, "USDT": 0.9},
            "cash_movements_by_currency": {"USD": 25.0, "USDT": -0.1},
            "external_contributions_by_currency": {"USD": 25.0},
            "external_contribution_events": [{"contribution_id":"pm-topup:v1:0","source":"position_manager_account_topup_ledger","source_cursor":0,"timestamp_utc_ms":end_ms,"currency":"USD","amount":25.0,"value_usd":25.0}],
            "closing_cash_value_usd_by_currency": {"USD": 10_025.0, "USDT": 0.9},
            "closing_fx_rates_usd_by_currency": {"USD": 1.0, "USDT": 1.0},
            "closing_fx_rates_updated_at_by_currency": {"USD": end_ms, "USDT": end_ms},
            "closing_cash_total_usd": 10_025.9,
            "portfolio_return_complete": true,
            "portfolio_return_completeness_reasons": [],
            "flat_cash_period_net_pnl_usd": -0.1,
            "flat_cash_period_return_pct": -0.000999900009999,
            "portfolio_return_scope": "pm_internal_flat_cash_only",
            "unknown_cashflow_fills": 0,
            "known_fee_fills": 2,
            "unknown_fee_fills": 0,
            "legacy_fill_rows_without_allocator_identity": 0,
            "provenance": ["position_manager_sqlite_fill_ledger", "position_manager_account_api_usd_cash_baseline"],
            "heartbeat_at_utc_ms": end_ms,
            "heartbeat_source": "position_manager_ledger_persistence_only",
            "heartbeat_gap": false,
            "gap_before_baseline": false,
            "ledger_epoch_changed": false,
            "valuation_status": "flat_cash_only",
            "market_mark_at_utc_ms": null,
            "coverage_gap": false,
            "truncated": false,
            "complete": true,
            "completeness_scope": "position_manager_internal_source",
            "independent_execution_ledger_reconciled": false,
            "quantitative_eligibility": "blocked_pending_independent_reconciliation",
            "completeness_reasons": []
        });
        interval
            .as_object_mut()
            .unwrap()
            .extend(coverage.as_object().unwrap().clone());
        interval
    }

    #[test]
    fn executable_path_replay_exposes_mfe_mae_only_for_complete_v1_coverage() {
        let source_slot = |mut evidence: Value| {
            evidence["source_lineage"] = json!({
                "source_epoch":"epoch-1","source_cursor":10,"source_record_id":"source-10"
            });
            json!({
                "status":"available",
                "source_system":"paper_exchange.test_source",
                "evidence":evidence
            })
        };
        let executable_arm_evidence = json!({
            "schema_version":1,
            "symbol":"BTC-USD",
            "opportunity_cluster_id":"cluster-1",
            "comparison_id":"comparison-1",
            "arm_id":"arm-1",
            "arm_role":"candidate",
            "signal_timestamp_ms":100,
            "decision_timestamp_ms":125,
            "evaluated_timestamp_ms":200,
            "disposition":"complete",
            "certification_eligible":true,
            "synthetic":true,
            "entry_quote":{
                "source_system":"paper_exchange.market_mark_evidence",
                "source_epoch":"epoch-1","source_cursor":10,"source_record_id":"quote-10",
                "timestamp_ms":120,"bid":99.0,"ask":100.0
            },
            "exit_quote":{
                "source_system":"paper_exchange.market_mark_evidence",
                "source_epoch":"epoch-1","source_cursor":11,"source_record_id":"quote-11",
                "timestamp_ms":200,"bid":101.0,"ask":102.0
            },
            "quote_path_evidence":{
                "schemaVersion":1,"status":"complete",
                "symbol":"BTC-USD",
                "sourceSystem":"paper_exchange.market_mark_evidence","sourceEpoch":"epoch-1",
                "entryQuote":{"sourceSystem":"paper_exchange.market_mark_evidence","sourceEpoch":"epoch-1","sourceCursor":10,"sourceRecordId":"quote-10","timestampMs":120,"bid":99.0,"ask":100.0},
                "exitQuote":{"sourceSystem":"paper_exchange.market_mark_evidence","sourceEpoch":"epoch-1","sourceCursor":11,"sourceRecordId":"quote-11","timestampMs":200,"bid":101.0,"ask":102.0},
                "sourceEvents":[
                    {"sourceSystem":"paper_exchange.market_mark_evidence","sourceEpoch":"epoch-1","sourceCursor":10,"sourceRecordId":"quote-10","timestampMs":120,"bid":99.0,"ask":100.0},
                    {"sourceSystem":"paper_exchange.market_mark_evidence","sourceEpoch":"epoch-1","sourceCursor":11,"sourceRecordId":"quote-11","timestampMs":200,"bid":101.0,"ask":102.0}
                ],
                "coverage":{"sourceEpoch":"epoch-1","eventCount":2,"sourceCursorStart":10,"sourceCursorEnd":11,"maximumGapMs":80,"sampleIntervalMs":100,"freshnessMaxAgeMs":100,"sourceEventIdsSha256":format!("sha256:{}", "a".repeat(64))}
            },
            "depth_evidence":source_slot(json!({
                "status":"complete","source_epoch":"epoch-1","source_cursor":10,
                "source_record_id":"depth-10"
            })),
            "modeled_fill_eligibility":source_slot(json!({
                "eligibility":"eligible","model_id":"fill-model-v1","source_lineage":{"source_epoch":"epoch-1","source_cursor":10,"source_record_id":"depth-10"}
            })),
            "actual_fill_disposition":source_slot(json!({
                "execution_kind":"actual","disposition":"partially_filled","source_order_id":"order-1",
                "source_lineage":{"source_epoch":"epoch-1","source_cursor":10,"source_record_id":"fill-10"}
            })),
            "fee_evidence":source_slot(json!({"fee_schedule_id":"fees-1"})),
            "slippage_evidence":source_slot(json!({"execution_id":"execution-1"})),
            "fx_evidence":{"status":"not_required","reason":"quote_currency_is_usd"},
            "exit_trigger_execution":source_slot(json!({
                "trigger_kind":"target","trigger_timestamp_ms":200,"source_record_id":"exit-1",
                "source_lineage":{"source_epoch":"epoch-1","source_cursor":11,"source_record_id":"exit-1"}
            })),
            "exit_cost_evidence":source_slot(json!({"fee_schedule_id":"fees-1"})),
            "blockers":[]
        });
        let typed_fixture: strategy::ExecutableAlternativeEvidence =
            serde_json::from_value(executable_arm_evidence.clone()).unwrap();
        assert!(typed_fixture.is_source_lineage_complete());
        assert!(!typed_fixture.is_certification_eligible());

        let mut missing_comparison_id = typed_fixture.clone();
        missing_comparison_id.comparison_id.clear();
        assert!(!missing_comparison_id.is_source_lineage_complete());
        let mut missing_arm_id = typed_fixture.clone();
        missing_arm_id.arm_id.clear();
        assert!(!missing_arm_id.is_source_lineage_complete());
        let mut missing_cluster_id = typed_fixture.clone();
        missing_cluster_id.opportunity_cluster_id.clear();
        assert!(!missing_cluster_id.is_source_lineage_complete());
        let mut signal_time_used_as_entry_deadline = typed_fixture.clone();
        signal_time_used_as_entry_deadline.decision_timestamp_ms =
            signal_time_used_as_entry_deadline.signal_timestamp_ms;
        assert!(!signal_time_used_as_entry_deadline.is_source_lineage_complete());
        assert!(
            typed_fixture.entry_quote.as_ref().unwrap().timestamp_ms
                > typed_fixture.signal_timestamp_ms
        );
        assert!(
            typed_fixture.entry_quote.as_ref().unwrap().timestamp_ms
                <= typed_fixture.decision_timestamp_ms
        );
        let mut future_exit_trigger = typed_fixture.clone();
        future_exit_trigger
            .exit_trigger_execution
            .evidence
            .as_mut()
            .unwrap()["trigger_timestamp_ms"] =
            json!(future_exit_trigger.evaluated_timestamp_ms + 1);
        assert!(!future_exit_trigger.is_source_lineage_complete());
        let mut predecision_exit_trigger = typed_fixture.clone();
        predecision_exit_trigger
            .exit_trigger_execution
            .evidence
            .as_mut()
            .unwrap()["trigger_timestamp_ms"] =
            json!(predecision_exit_trigger.decision_timestamp_ms - 1);
        assert!(!predecision_exit_trigger.is_source_lineage_complete());

        let complete = executable_path_comparison(&json!({
            "executable_arm_evidence":executable_arm_evidence,
            "opportunity_cluster_id":"cluster-1",
            "scoutPathEvidence": {
                "schema_version": 1,
                "status": "complete",
                "complete": true,
                "maximum_favorable_excursion_percent": 0.8,
                "maximum_adverse_excursion_percent": -0.3,
                "observation_only": true
            }
        }));
        assert_eq!(complete["comparisonEligible"], true);
        assert_eq!(complete["armEvidenceContractValid"], false);
        assert_eq!(complete["maximumFavorableExcursionPercent"], 0.8);
        assert_eq!(complete["maximumAdverseExcursionPercent"], -0.3);

        let missing_lineage = executable_path_comparison(&json!({
            "scoutPathEvidence":{"schema_version":1,"status":"complete","complete":true}
        }));
        assert_eq!(missing_lineage["comparisonEligible"], true);
        assert_eq!(missing_lineage["armEvidenceContractValid"], false);

        let mut synthetic_fixture = executable_arm_evidence.clone();
        synthetic_fixture["synthetic"] = json!(true);
        let synthetic = executable_path_comparison(&json!({
            "executable_arm_evidence":synthetic_fixture,
            "scoutPathEvidence":{"schema_version":1,"status":"complete","complete":true}
        }));
        assert_eq!(synthetic["comparisonEligible"], true);
        assert_eq!(synthetic["armEvidenceContractValid"], false);

        let mut malformed_lineage = executable_arm_evidence.clone();
        malformed_lineage["entry_quote"]["source_cursor"] = json!(0);
        let malformed = executable_path_comparison(&json!({
            "executable_arm_evidence":malformed_lineage,
            "scoutPathEvidence":{"schema_version":1,"status":"complete","complete":true}
        }));
        assert_eq!(malformed["comparisonEligible"], true);

        let mut complete_no_trigger = executable_arm_evidence.clone();
        complete_no_trigger["exit_trigger_execution"]["evidence"]["trigger_kind"] = json!("none");
        complete_no_trigger["exit_trigger_execution"]["evidence"]["trigger_timestamp_ms"] =
            Value::Null;
        complete_no_trigger["exit_trigger_execution"]["evidence"]["observation_window_complete"] =
            json!(true);
        complete_no_trigger["exit_trigger_execution"]["evidence"]["path_status"] =
            json!("complete");
        let no_trigger = executable_path_comparison(&json!({
            "executable_arm_evidence":complete_no_trigger,
            "scoutPathEvidence":{"schema_version":1,"status":"complete","complete":true}
        }));
        assert_eq!(no_trigger["comparisonEligible"], true);

        let not_required =
            json!({"status":"not_required","reason":"source_confirms_no_execution_cost"});
        let mut confirmed_nonfill = executable_arm_evidence;
        confirmed_nonfill["actual_fill_disposition"]["evidence"]["disposition"] = json!("nonfill");
        confirmed_nonfill["exit_trigger_execution"] = not_required.clone();
        confirmed_nonfill["fee_evidence"] = not_required.clone();
        confirmed_nonfill["slippage_evidence"] = not_required.clone();
        confirmed_nonfill["exit_cost_evidence"] = not_required;
        let nonfill = executable_path_comparison(&json!({
            "executable_arm_evidence":confirmed_nonfill,
            "scoutPathEvidence":{"schema_version":1,"status":"complete","complete":true}
        }));
        assert_eq!(nonfill["comparisonEligible"], true);

        let incomplete = executable_path_comparison(&json!({
            "scoutPathEvidence": {
                "schema_version": 1,
                "status": "incomplete",
                "complete": false,
                "maximum_favorable_excursion_percent": 2.0,
                "maximum_adverse_excursion_percent": -1.0
            }
        }));
        assert_eq!(incomplete["comparisonEligible"], false);
        assert_eq!(incomplete["maximumFavorableExcursionPercent"], Value::Null);
        assert_eq!(incomplete["maximumAdverseExcursionPercent"], Value::Null);

        let unknown = executable_path_comparison(&json!({}));
        assert_eq!(unknown["evidence"]["status"], "unknown");
        assert_eq!(unknown["maximumFavorableExcursionPercent"], Value::Null);

        let executable = executable_path_comparison(&json!({
            "scoutPathEvidence": {
                "schema_version": 1,
                "status": "complete",
                "complete": true,
                "observation_only": false
            }
        }));
        assert!(!paired_executable_path_comparison_eligible(
            &complete,
            &executable
        ));

        let missing_observation_mode = executable_path_comparison(&json!({
            "scoutPathEvidence": {
                "schema_version": 1,
                "status": "complete",
                "complete": true
            }
        }));
        assert!(!paired_executable_path_comparison_eligible(
            &missing_observation_mode,
            &missing_observation_mode
        ));
    }

    #[test]
    fn pm_bridge_emits_only_complete_explicitly_flat_half_open_cash_intervals() {
        let outcomes = json!({"coverage":{"status":"incomplete","complete":false,"returnedRecords":0},"outcomes":[]});
        let searches = json!({"coverage":{"status":"incomplete","complete":false,"returnedRecords":0},"searches":[]});
        let intervals = json!({
            "schema_version":1,
            "coverage":"pm_internal_complete",
            "quantitative_eligibility":"blocked_pending_independent_reconciliation",
            "truncated":false,
            "next_cursor":2,
            "intervals":[
                pm_interval("baseline-0", 1_000, 1_000, 0, 0, 0, 0, true),
                pm_interval("interval-1", 1_000, 2_000, 0, 0, 0, 0, false)
            ]
        });

        let stream =
            build_paired_return_stream_with_portfolio_intervals(&outcomes, &searches, &intervals);
        assert_eq!(
            stream["pmPortfolioCashPeriods"].as_array().unwrap().len(),
            1
        );
        let cash_period = &stream["pmPortfolioCashPeriods"][0];
        assert_eq!(cash_period["interval_start_utc_ms"], 1_000);
        assert_eq!(cash_period["interval_end_utc_ms"], 2_000);
        assert_eq!(
            cash_period["interval_semantics"],
            "[interval_start_utc_ms, interval_end_utc_ms)"
        );
        assert_eq!(cash_period["cash_movements_by_currency"]["USD"], 25.0);
        assert_eq!(cash_period["cash_movements_by_currency"]["USDT"], -0.1);
        assert_eq!(
            cash_period["opening_cash_balances_by_currency"]["USDT"],
            1.0
        );
        assert_eq!(
            cash_period["opening_cash_value_usd_by_currency"]["USDT"],
            1.0
        );
        assert_eq!(cash_period["opening_cash_total_usd"], 10_001.0);
        assert_eq!(cash_period["opening_fx_rates_usd_by_currency"]["USDT"], 1.0);
        assert_eq!(
            cash_period["opening_fx_rates_updated_at_by_currency"]["USDT"],
            1_000
        );
        assert_eq!(
            cash_period["external_contributions_by_currency"]["USD"],
            25.0
        );
        assert_eq!(
            cash_period["external_contribution_events"][0]["contribution_id"],
            "pm-topup:v1:0"
        );
        assert_eq!(
            cash_period["closing_cash_value_usd_by_currency"]["USDT"],
            0.9
        );
        assert_eq!(
            cash_period["closing_fx_rates_updated_at_by_currency"]["USDT"],
            2_000
        );
        assert_eq!(cash_period["closing_cash_total_usd"], 10_025.9);
        assert_eq!(cash_period["portfolio_return_complete"], true);
        assert_eq!(
            cash_period["portfolio_return_completeness_reasons"],
            json!([])
        );
        assert_eq!(
            cash_period["portfolio_return_scope"],
            "pm_internal_flat_cash_only"
        );
        assert_eq!(
            cash_period["pm_reported_flat_cash_period_net_pnl_usd"],
            -0.1
        );
        assert_eq!(
            cash_period["pm_reported_flat_cash_period_return_pct"],
            -0.000999900009999
        );
        assert_eq!(cash_period["ledger_epoch"], "epoch-1");
        assert_eq!(cash_period["fill_cursor_start"], 0);
        assert_eq!(cash_period["fill_cursor_end"], 0);
        assert_eq!(cash_period["topup_cursor_start"], 0);
        assert_eq!(cash_period["topup_cursor_end"], 0);
        assert_eq!(cash_period["known_fee_fills"], 2);
        assert_eq!(cash_period["provenance"].as_array().unwrap().len(), 2);
        assert_eq!(cash_period["return_percent"], Value::Null);
        assert_eq!(
            cash_period["return_value_status"],
            "not_computed_by_learning_pm_source_values_unreconciled"
        );
        assert_eq!(
            cash_period["independent_execution_ledger_reconciled"],
            false
        );
        assert_eq!(stream["selectionAvailable"], false);
        assert_eq!(
            stream["dependenceAwareInference"]["status"],
            "unavailable_until_complete_portfolio_timeline"
        );
        assert_eq!(stream["coverage"]["portfolioEvidenceIntervalsRead"], 2);
    }

    #[test]
    fn pm_bridge_preserves_gaps_and_rejects_incomplete_or_nonflat_periods() {
        let complete = pm_interval("period-1", 1_000, 2_000, 0, 1, 0, 1, false);
        let mut gap = pm_interval("period-gap", 3_000, 4_000, 1, 1, 1, 1, false);
        gap["cash_movements_by_currency"] = json!({"USD":99.0});
        let mut incomplete = pm_interval("period-incomplete", 4_000, 5_000, 1, 1, 1, 1, false);
        incomplete["complete"] = json!(false);
        incomplete["coverage_gap"] = json!(true);
        incomplete["completeness_reasons"] =
            json!(["persistence_checkpoint_gap_exceeds_60_seconds"]);
        let mut nonflat = pm_interval("period-nonflat", 5_000, 6_000, 1, 1, 1, 1, false);
        nonflat["valuation_status"] = json!("unavailable_for_open_positions");
        nonflat["all_symbols_covered"] = json!(false);
        nonflat["explicit_flat_symbols"] = json!([]);
        nonflat["positions"] = json!([{"symbol":"BTC-USDT","quantity":1.0}]);
        let response = json!({
            "schema_version":1,"coverage":"pm_internal_complete","truncated":false,"next_cursor":4,
            "intervals":[complete,gap,incomplete,nonflat]
        });
        let (periods, annotations) =
            build_pm_portfolio_cash_periods(&response, response["intervals"].as_array().unwrap());
        assert!(
            periods.is_empty(),
            "an incomplete source history must not emit aligned cash periods"
        );
        assert_eq!(
            annotations[1]["stream_gap_reason"],
            "interval_start_after_previous_end"
        );
        assert_eq!(annotations[1]["cash_period_emitted"], false);
        assert_eq!(annotations[2]["cash_period_emitted"], false);
        assert_eq!(annotations[3]["cash_period_emitted"], false);
        assert_eq!(
            annotations[2]["raw_interval"]["completeness_reasons"][0],
            "persistence_checkpoint_gap_exceeds_60_seconds"
        );
        assert_eq!(
            annotations[1]["raw_interval"]["cash_movements_by_currency"]["USD"],
            99.0
        );
    }

    #[test]
    fn pm_bridge_suppresses_periods_when_source_history_is_incomplete_or_truncated() {
        let interval = pm_interval("period-1", 1_000, 2_000, 0, 0, 0, 0, false);
        for (coverage, truncated) in [("incomplete_or_unknown", false), ("truncated", true)] {
            let response = json!({
                "schema_version":1,"coverage":coverage,"truncated":truncated,
                "next_cursor":1,"intervals":[interval.clone()]
            });
            let (periods, annotations) = build_pm_portfolio_cash_periods(
                &response,
                response["intervals"].as_array().unwrap(),
            );
            assert!(periods.is_empty());
            assert_eq!(annotations[0]["cash_period_emitted"], false);
            assert_eq!(
                annotations[0]["cash_period_eligibility_reason"],
                "portfolio_interval_source_not_complete"
            );
        }
    }

    #[test]
    fn pm_bridge_preserves_return_completeness_reasons_without_computing_returns() {
        let mut interval = pm_interval("period-no-fx", 1_000, 2_000, 0, 1, 0, 1, false);
        interval["portfolio_return_complete"] = json!(false);
        interval["portfolio_return_completeness_reasons"] =
            json!(["closing_timestamp_aligned_fx_valuation_incomplete"]);
        interval["closing_cash_value_usd_by_currency"] = Value::Null;
        interval["closing_cash_total_usd"] = Value::Null;
        interval["flat_cash_period_net_pnl_usd"] = Value::Null;
        interval["flat_cash_period_return_pct"] = Value::Null;
        let response = json!({
            "schema_version":1,
            "coverage":"pm_internal_complete",
            "truncated":false,
            "next_cursor":1,
            "intervals":[interval]
        });

        let (periods, _) =
            build_pm_portfolio_cash_periods(&response, response["intervals"].as_array().unwrap());

        assert_eq!(periods.len(), 1);
        assert_eq!(periods[0]["portfolio_return_complete"], false);
        assert_eq!(
            periods[0]["portfolio_return_completeness_reasons"][0],
            "closing_timestamp_aligned_fx_valuation_incomplete"
        );
        assert_eq!(
            periods[0]["pm_reported_flat_cash_period_net_pnl_usd"],
            Value::Null
        );
        assert_eq!(
            periods[0]["pm_reported_flat_cash_period_return_pct"],
            Value::Null
        );
        assert_eq!(periods[0]["return_percent"], Value::Null);
        assert_eq!(
            periods[0]["return_value_status"],
            "not_computed_by_learning_pm_source_values_unreconciled"
        );
    }

    #[test]
    fn paired_returns_require_comparable_arms_and_never_invent_cash_periods() {
        let outcomes = json!({
            "coverage": {"returnedRecords": 2},
            "outcomes": [
                {
                    "outcome_id":"baseline-1",
                    "scout_comparison_role":"baseline",
                    "scout_comparison_ids":["pair-1"],
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "profile_id":"baseline-profile",
                    "market_regime":"trend",
                    "learning_context":"scout:trend",
                    "exit_scenario":"strategy",
                    "signal_timestamp_ms":1000,
                    "evaluated_timestamp_ms":2000,
                    "sample_group_id":"group-1",
                    "opportunity_id":"opportunity-1",
                    "episode_id":"episode-1",
                    "net_return_percent":0.2,
                    "notional_usd":100.0,
                    "portfolio_weight":1.0,
                    "cost_breakdown":{"executionCostPercent":0.1}
                },
                {
                    "outcome_id":"variant-1",
                    "scout_comparison_role":"variant",
                    "scout_comparison_id":"pair-1",
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "profile_id":"variant-profile",
                    "market_regime":"trend",
                    "learning_context":"scout:trend",
                    "exit_scenario":"strategy",
                    "signal_timestamp_ms":1001,
                    "evaluated_timestamp_ms":2100,
                    "sample_group_id":"group-1",
                    "opportunity_id":"opportunity-1",
                    "episode_id":"episode-1",
                    "structure_attribution":{
                        "schema_version":"structure_attribution:v1",
                        "catalogue_id":"REV-SFP",
                        "detector_id":"sfp",
                        "detector_version":"v1",
                        "variant_id":"reclaim-close",
                        "parameters_sha256":"sha256:abc",
                        "opportunity_cluster_id":"cluster-1",
                        "arm_role":"context"
                    },
                    "structure_evidence_disposition":"incomplete",
                    "net_return_percent":0.5,
                    "notional_usd":100.0,
                    "portfolio_weight":1.0,
                    "cost_breakdown":{"executionCostPercent":0.1}
                }
            ]
        });
        let searches = json!({
            "coverage":{"returnedRecords":1},
            "searches":[{"candidates":[{
                "stage":"expanded",
                "selection_result":"selected",
                "sample_group_id":"group-1"
            }]}]
        });

        let stream = build_paired_return_stream(&outcomes, &searches);
        let repeated = build_paired_return_stream(&outcomes, &searches);
        assert_eq!(stream["runId"], repeated["runId"]);
        assert_eq!(stream["datasetHash"], repeated["datasetHash"]);
        assert_eq!(stream["pairedObservations"].as_array().unwrap().len(), 1);
        let pair = &stream["pairedObservations"][0];
        assert_eq!(pair["structure_attribution"]["catalogue_id"], "REV-SFP");
        assert_eq!(pair["structure_evidence_disposition"], "incomplete");
        assert_eq!(pair["candidate"]["opportunity_id"], "opportunity-1");
        assert!(stream["pairedObservations"][0]["net_return_delta_percent"].is_null());
        assert_eq!(
            stream["pairedObservations"][0]["candidate_search_found"],
            true
        );
        assert_eq!(
            stream["pairedObservations"][0]["cost_status"],
            "partial_for_both_arms"
        );
        assert_eq!(stream["coverage"]["pairsWithCostBreakdowns"], 0);
        assert_eq!(stream["coverage"]["pairsWithPartialCostBreakdowns"], 1);
        let mut duplicated = outcomes.clone();
        duplicated["outcomes"]
            .as_array_mut()
            .unwrap()
            .push(outcomes["outcomes"][1].clone());
        let deduped = build_paired_return_stream(&duplicated, &searches);
        assert_eq!(deduped["coverage"]["matchedPairs"], 1);
        assert_eq!(
            deduped["coverage"]["duplicatePairedObservationsSuppressed"],
            1
        );
        let mut mismatched_opportunity = outcomes.clone();
        mismatched_opportunity["outcomes"][1]["opportunity_id"] = json!("opportunity-2");
        let rejected_pair = build_paired_return_stream(&mismatched_opportunity, &searches);
        assert_eq!(rejected_pair["coverage"]["matchedPairs"], 0);
        assert_eq!(
            rejected_pair["pairedObservations"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let candidate_row =
            &stream["alignedUtcPeriodRows"][0]["opportunityGroups"][0]["candidateReturnRows"][0];
        assert_eq!(
            candidate_row["costCoverageStatus"],
            "incomplete_or_unreported_execution_costs"
        );
        assert!(
            candidate_row["blockingReasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "complete_execution_costs_missing")
        );
        assert_eq!(
            stream["dependenceAwareInference"]["status"],
            "unavailable_until_complete_portfolio_timeline"
        );
        assert_eq!(
            stream["dependenceAwareInference"]["searchedFamilySpa"]["status"],
            "source_history_incomplete"
        );
        assert_eq!(stream["coverage"]["cashPeriodsEmitted"], 0);
        assert_eq!(stream["coverage"]["utcPeriodsObserved"], 1);
        assert_eq!(
            stream["coverage"]["outcomesHistoryStatus"],
            "incomplete_or_unreported"
        );
        assert_eq!(
            stream["alignedUtcPeriodRows"][0]["cashStatus"],
            "not_emitted_without_explicit_no_position_evidence"
        );
        assert_eq!(stream["status"], "incomplete");
        assert_eq!(stream["selectionAvailable"], false);
    }

    #[test]
    fn source_backed_abstention_attaches_to_exact_pair_without_realized_return() {
        let evidence = json!({
            "schema_version":1,"symbol":"BTC-USDT","opportunity_cluster_id":"cluster-1",
            "comparison_id":"comparison-1","arm_id":"arm-abstain","arm_role":"abstention",
            "signal_timestamp_ms":100,"decision_timestamp_ms":110,"evaluated_timestamp_ms":120,
            "disposition":"abstention","certification_eligible":false,"synthetic":false,
            "entry_quote":null,"exit_quote":null,"quote_path_evidence":{},
            "depth_evidence":{"status":"not_required","reason":"explicit_no_order_no_depth_consumed"},
            "modeled_fill_eligibility":{"status":"not_required","reason":"explicit_no_order_no_fill_model_run"},
            "actual_fill_disposition":{"status":"available","source_system":"autotrader_scout_assignment",
                "evidence":{"execution_kind":"assignment","disposition":"no_order","request_id":"request-1",
                    "assignment_hash":format!("sha256:{}", "a".repeat(64)),
                    "source_insight_event_id":"insights:event-1","profile_id":"profile-1","profile_version":1,
                    "opportunity_cluster_id":"cluster-1","comparison_id":"comparison-1","arm_id":"arm-abstain",
                    "arm_role":"abstention","decision_time_ms":110,"pair_notional_budget_usd":100.0,
                    "pair_stop_risk_budget_usd":1.0,"reserved_notional_usd":0.0,"reserved_stop_risk_usd":0.0}},
            "fee_evidence":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "slippage_evidence":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "fx_evidence":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "exit_trigger_execution":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "exit_cost_evidence":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "blockers":[]
        });
        let mut replay = json!({"pairedObservations":[{
            "comparison_id":"comparison-1","symbol":"BTC-USDT","sourceEventIds":["insights:event-1"],
            "candidate":{
                "profile_id":"candidate-profile","profile_version":2,
                "source_profile_id":"profile-1","source_profile_version":1,
                "source_insight_event_id":"insights:event-1",
                "structure_attribution":{"opportunity_cluster_id":"cluster-1"},
                "actual_net_return_percent":0.25,
                "cost_breakdown":{"executable_arm_evidence":{}}
            }
        }]});
        attach_scout_abstention_decisions(&mut replay, std::slice::from_ref(&evidence));
        let decision = &replay["pairedObservations"][0]["abstentionDecisionEvidence"][0];
        assert_eq!(decision["status"], "source_backed_no_order");
        assert_eq!(decision["realized_return_percent"], Value::Null);
        assert_eq!(decision["realized_pnl_usd"], Value::Null);

        let mut mismatched = evidence;
        mismatched["actual_fill_disposition"]["evidence"]["source_insight_event_id"] =
            json!("insights:event-other");
        attach_scout_abstention_decisions(&mut replay, &[mismatched]);
        assert_eq!(replay["pairedObservations"][0]["abstentionDecisionEvidence"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn bounded_entry_threshold_candidate_survives_pairing_and_walk_forward_assignment() {
        const DAY_MS: u64 = 86_400_000;
        let strategy = strategy::Strategy::from_name("live-momentum").unwrap();
        let specs = strategy::scout_parameter_specs(strategy);
        let threshold_spec = specs
            .iter()
            .find(|spec| spec.key == "minimum_signal_strength")
            .unwrap();
        let baseline_parameters = BTreeMap::from([("minimum_signal_strength".into(), 0.3)]);
        let generated = strategy::single_parameter_variants(&baseline_parameters, &specs, 0)
            .unwrap()
            .into_iter()
            .find(|candidate| {
                candidate
                    .get("minimum_signal_strength")
                    .is_some_and(|value| (*value - 0.35).abs() < 1e-12)
            })
            .expect("authoritative threshold step should generate the adjacent candidate");
        let candidate_value = generated["minimum_signal_strength"];
        assert!(candidate_value >= threshold_spec.min && candidate_value <= threshold_spec.max);
        let step_index = (candidate_value - threshold_spec.min) / threshold_spec.step;
        assert!((step_index - step_index.round()).abs() < 1e-9);

        let mut candidate_parameters = baseline_parameters.clone();
        candidate_parameters.extend(generated);
        let baseline_profile_id =
            strategy::profile_id("BTC-USDT", strategy.as_str(), &baseline_parameters);
        let candidate_profile_id =
            strategy::profile_id("BTC-USDT", strategy.as_str(), &candidate_parameters);
        let strategy_parameter_specs = serde_json::to_value(&specs).unwrap();
        let mut outcomes = Vec::new();
        let mut search_candidates = Vec::new();
        for day in 0..100_u64 {
            let group_id = format!("threshold-signal-{day}");
            let comparison_id = format!("threshold-comparison-{day}");
            let signal_at = day * DAY_MS + 1;
            let evaluated_at = (day + 1) * DAY_MS;
            let shared = json!({
                "symbol": "BTC-USDT",
                "strategy": "live-momentum",
                "market_regime": "trend",
                "learning_context": "scout:trend",
                "exit_scenario": "strategy",
                "signal_timestamp_ms": signal_at,
                "evaluated_timestamp_ms": evaluated_at,
                "sample_group_id": group_id,
                "net_return_percent": 0.2,
                "notional_usd": 100.0,
                "portfolio_weight": 1.0,
                "cost_breakdown": {"includesAllExecutionCosts": true},
            });
            let mut baseline = shared.clone();
            baseline["outcome_id"] = json!(format!("baseline-{day}"));
            baseline["source_event_id"] = json!(format!("worker|epoch|baseline-{day}"));
            baseline["scout_comparison_role"] = json!("baseline");
            baseline["scout_comparison_ids"] = json!([comparison_id]);
            baseline["profile_id"] = json!(baseline_profile_id);
            baseline["strategy_parameters"] = json!(baseline_parameters);
            outcomes.push(baseline);

            let mut variant = shared;
            variant["outcome_id"] = json!(format!("variant-{day}"));
            variant["source_event_id"] = json!(format!("worker|epoch|variant-{day}"));
            variant["scout_comparison_role"] = json!("variant");
            variant["scout_comparison_id"] = json!(comparison_id);
            variant["profile_id"] = json!(candidate_profile_id);
            variant["strategy_parameters"] = json!(candidate_parameters);
            variant["scout_parameter_key"] = json!(threshold_spec.key);
            variant["scout_parameter_value"] = json!(candidate_value);
            variant["scout_parameter_profile_symbol"] = json!("BTC-USDT");
            variant["strategy_parameter_specs"] = strategy_parameter_specs.clone();
            outcomes.push(variant);

            search_candidates.push(json!({
                "stage": "expanded",
                "selection_result": "selected",
                "sample_group_id": group_id,
                "profile_id": candidate_profile_id,
                "parameter_key": threshold_spec.key,
                "parameter_value": candidate_value,
            }));
        }
        let outcomes = json!({
            "coverage": {"complete": true, "hasMore": false, "status": "complete", "returnedRecords": outcomes.len()},
            "outcomes": outcomes,
        });
        let searches = json!({
            "coverage": {"complete": true, "hasMore": false, "status": "complete", "returnedRecords": 1},
            "searches": [{"candidates": search_candidates}],
        });

        let replay = build_paired_return_stream(&outcomes, &searches);
        let pairs = replay["pairedObservations"].as_array().unwrap();
        assert_eq!(pairs.len(), 100);
        for pair in pairs {
            assert_eq!(pair["candidate_search_found"], true);
            assert_eq!(pair["candidate"]["profile_id"], candidate_profile_id);
            assert_eq!(
                pair["candidate"]["scoutParameter"]["profileId"],
                candidate_profile_id
            );
            assert_eq!(
                pair["candidate"]["scoutParameter"]["key"],
                threshold_spec.key
            );
            assert_eq!(
                pair["candidate"]["scoutParameter"]["value"],
                candidate_value
            );
            assert_eq!(
                pair["candidate"]["scoutParameter"]["authoritativeSpec"]["min"],
                threshold_spec.min
            );
            assert_eq!(
                pair["candidate"]["scoutParameter"]["authoritativeSpec"]["max"],
                threshold_spec.max
            );
            assert_eq!(
                pair["candidate"]["scoutParameter"]["authoritativeSpec"]["step"],
                threshold_spec.step
            );
            let group_id = pair["sample_group_id"].as_str().unwrap();
            assert_eq!(pair["evidence_group_id"], group_id);
            assert_eq!(
                pair["signal_timestamp_ms"],
                pair["label_window_start_timestamp_ms"]
            );
            assert_eq!(pair["sourceEventIds"].as_array().unwrap().len(), 2);
        }

        let folds = replay["rollingOrigin"]["folds"].as_array().unwrap();
        assert!(!folds.is_empty());
        let evaluation_pair_ids = folds
            .iter()
            .flat_map(|fold| fold["evaluationPairIds"].as_array().unwrap())
            .collect::<Vec<_>>();
        assert!(
            evaluation_pair_ids
                .iter()
                .any(|id| *id == &pairs[31]["pair_id"])
        );
        assert!(folds.iter().all(|fold| {
            fold["historyMeetsMinimumDayClusters"] == true
                && fold["historyMeetsMinimumEffectiveSampleSize"] == true
                && fold["strictlyBeforeOrigin"] == true
                && fold["selectionStatus"] == "unavailable_until_portfolio_timeline_complete"
        }));
        assert!(folds.iter().any(|fold| {
            fold["evaluationPairIds"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == &pairs[31]["pair_id"]))
                && fold["evaluationSourceEventIds"]
                    .as_array()
                    .is_some_and(|ids| {
                        ids.iter().any(|id| id == "worker|epoch|baseline-31")
                            && ids.iter().any(|id| id == "worker|epoch|variant-31")
                    })
        }));
        assert!(
            replay["rollingOrigin"]["finalHoldoutSourceEventIds"]
                .as_array()
                .is_some_and(|ids| {
                    ids.iter().any(|id| id == "worker|epoch|baseline-99")
                        && ids.iter().any(|id| id == "worker|epoch|variant-99")
                })
        );
        assert_eq!(
            replay["rollingOrigin"]["finalHoldoutUsedForSelection"],
            false
        );
        assert_eq!(replay["selectionAvailable"], false);
    }

    #[test]
    fn observed_utc_periods_group_shared_opportunity_legs_without_aggregating_returns() {
        let outcomes = json!({
            "coverage": {"status":"incomplete", "complete":false, "returnedRecords":4},
            "outcomes": [
                {"outcome_id":"b1", "scout_comparison_role":"baseline", "scout_comparison_ids":["c1", "c2"], "symbol":"BTC-USDT", "strategy":"live-momentum", "profile_id":"base", "market_regime":"trend", "learning_context":"ctx", "exit_scenario":"strategy", "signal_timestamp_ms":1000, "evaluated_timestamp_ms":2000, "sample_group_id":"shared", "net_return_percent":1.25, "notional_usd":100.0, "portfolio_weight":0.5, "cost_breakdown":{"includesAllExecutionCosts":true}},
                {"outcome_id":"v1", "scout_comparison_role":"variant", "scout_comparison_id":"c1", "symbol":"BTC-USDT", "strategy":"live-momentum", "profile_id":"candidate-1", "market_regime":"trend", "learning_context":"ctx", "exit_scenario":"strategy", "signal_timestamp_ms":1001, "evaluated_timestamp_ms":2100, "sample_group_id":"shared", "net_return_percent":1.5, "notional_usd":100.0, "portfolio_weight":0.5, "cost_breakdown":{"includesAllExecutionCosts":true}},
                {"outcome_id":"v2", "scout_comparison_role":"variant", "scout_comparison_id":"c2", "symbol":"BTC-USDT", "strategy":"live-momentum", "profile_id":"candidate-2", "market_regime":"trend", "learning_context":"ctx", "exit_scenario":"strategy", "signal_timestamp_ms":1101, "evaluated_timestamp_ms":2300, "sample_group_id":"shared", "net_return_percent":-0.5, "notional_usd":100.0, "portfolio_weight":0.5, "cost_breakdown":{"includesAllExecutionCosts":true}}
            ]
        });
        let searches = json!({
            "coverage": {"status":"incomplete", "complete":false, "returnedRecords":0},
            "searches": []
        });

        let stream = build_paired_return_stream(&outcomes, &searches);
        let day = &stream["alignedUtcPeriodRows"][0];
        assert_eq!(stream["coverage"]["sourceHistoryComplete"], false);
        assert_eq!(stream["coverage"]["cashPeriodsEmitted"], 0);
        assert_eq!(stream["coverage"]["pairsMissingCompleteCostBreakdowns"], 0);
        assert_eq!(day["opportunityGroupCount"], 1);
        assert_eq!(day["pairedObservationCount"], 2);
        assert_eq!(day["opportunityGroups"][0]["pairedObservationCount"], 2);
        assert_eq!(day["opportunityGroups"][0]["baselineLegCount"], 1);
        assert_eq!(
            day["opportunityGroups"][0]["baselineLegs"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "a baseline outcome shared by two candidate comparisons is one leg"
        );
        assert_eq!(
            day["opportunityGroups"][0]["baselineReturnRows"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "shared baseline return history is emitted once per UTC opportunity group"
        );
        assert_eq!(
            day["opportunityGroups"][0]["baselineReturnRows"][0]["pairIds"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            day["opportunityGroups"][0]["baselineReturnRows"][0]["portfolioReturnContributionPercent"],
            Value::Null
        );
        assert!(
            day["opportunityGroups"][0]["baselineReturnRows"][0]["blockingReasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "complete_executable_mark_path_missing")
        );
        assert_eq!(
            day["opportunityGroups"][0]["candidateReturnRows"][0]["costCoverageStatus"],
            "all_execution_costs_declared"
        );
        assert!(
            !day["opportunityGroups"][0]["candidateReturnRows"][0]["blockingReasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "complete_execution_costs_missing")
        );
        assert!(
            day["opportunityGroups"][0]["candidateReturnRows"][0]["blockingReasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "selected_search_history_incomplete_or_missing")
        );
        assert_eq!(day["opportunityGroups"][0]["candidateLegCount"], 2);
        assert_eq!(
            day["opportunityGroups"][0]["candidateLegs"][0]["net_return_percent"],
            1.5
        );
        assert_eq!(
            day["opportunityGroups"][0]["candidateLegs"][1]["net_return_percent"],
            -0.5
        );
        assert_eq!(
            day["opportunityGroups"][0]["aggregationStatus"],
            "grouped_and_deduplicated_shared_legs_raw_values_preserved_no_return_aggregation"
        );
        assert_eq!(stream["selectionAvailable"], false);
    }

    #[test]
    fn complete_paired_legs_emit_aligned_observed_rows_but_not_portfolio_estimates() {
        let path_evidence = json!({
            "schema_version": 1,
            "status": "complete",
            "complete": true,
            "observation_only": true,
            "maximum_favorable_excursion_percent": 0.8,
            "maximum_adverse_excursion_percent": -0.2
        });
        let cost_breakdown = |return_percent| {
            json!({
                "includesAllExecutionCosts": true,
                "scoutPathEvidence": path_evidence.clone(),
                "outcomeNetReturnPercent": return_percent
            })
        };
        let outcomes = json!({
            "coverage": {"status":"complete", "complete":true, "hasMore":false, "returnedRecords":2},
            "outcomes": [
                {"outcome_id":"baseline-1", "scout_comparison_role":"baseline", "scout_comparison_ids":["comparison-1"], "symbol":"BTC-USDT", "strategy":"live-momentum", "profile_id":"baseline-profile", "market_regime":"trend", "learning_context":"scout:trend", "exit_scenario":"strategy", "signal_timestamp_ms":1_000, "evaluated_timestamp_ms":2_000, "sample_group_id":"opportunity-1", "net_return_percent":0.2, "notional_usd":100.0, "portfolio_weight":1.0, "cost_breakdown":cost_breakdown(0.2)},
                {"outcome_id":"candidate-1", "scout_comparison_role":"variant", "scout_comparison_id":"comparison-1", "symbol":"BTC-USDT", "strategy":"live-momentum", "profile_id":"candidate-profile", "market_regime":"trend", "learning_context":"scout:trend", "exit_scenario":"strategy", "signal_timestamp_ms":1_001, "evaluated_timestamp_ms":2_100, "sample_group_id":"opportunity-1", "net_return_percent":0.4, "notional_usd":100.0, "portfolio_weight":1.0, "cost_breakdown":cost_breakdown(0.4)}
            ]
        });
        let searches = json!({
            "coverage": {"status":"complete", "complete":true, "hasMore":false, "returnedRecords":1},
            "searches": [{"candidates":[{"stage":"expanded", "selection_result":"selected", "sample_group_id":"opportunity-1"}]}]
        });

        let stream = build_paired_return_stream(&outcomes, &searches);
        let group = &stream["alignedUtcPeriodRows"][0]["opportunityGroups"][0];
        let baseline = &group["baselineReturnRows"][0];
        let candidate = &group["candidateReturnRows"][0];

        assert_eq!(baseline["utcDay"], candidate["utcDay"]);
        assert_eq!(baseline["periodStartTimestampMs"], 0);
        assert_eq!(baseline["periodEndTimestampMs"], 86_400_000);
        assert_eq!(baseline["outcomeId"], "baseline-1");
        assert_eq!(baseline["profileId"], "baseline-profile");
        assert_eq!(candidate["outcomeId"], "candidate-1");
        assert_eq!(candidate["profileId"], "candidate-profile");
        assert_eq!(candidate["marketRegime"], "trend");
        assert_eq!(baseline["observedNetReturnPercent"], 0.2);
        assert_eq!(candidate["observedNetReturnPercent"], 0.4);
        assert_eq!(baseline["markCoverageStatus"], "complete_executable_path");
        assert_eq!(
            candidate["costCoverageStatus"],
            "all_execution_costs_declared"
        );
        assert_eq!(
            candidate["searchCoverageStatus"],
            "selected_search_history_complete"
        );
        assert_eq!(candidate["outcomeHistoryStatus"], "complete");
        assert_eq!(candidate["portfolioReturnContributionPercent"], Value::Null);
        assert_eq!(
            candidate["returnEstimateStatus"],
            "not_estimated_without_complete_portfolio_timeline"
        );
        assert!(
            candidate["blockingReasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "complete_portfolio_timeline_not_established")
        );
        assert_eq!(stream["selectionAvailable"], false);
    }

    #[test]
    fn rolling_origin_assignments_use_strict_cutoff_and_reserve_holdout() {
        let day_ms = 86_400_000_u64;
        let rows = (0..100_u64)
            .map(|day| {
                json!({
                    "pair_id": format!("pair-{day}"),
                    "utc_day": day,
                    "signal_timestamp_ms": day * day_ms + 1,
                    "evaluated_timestamp_ms": (day + 1) * day_ms,
                    "label_window_end_timestamp_ms": (day + 1) * day_ms,
                })
            })
            .collect::<Vec<_>>();
        let config = crate::ScoutWalkForwardReplayConfig::default();
        let replay = build_rolling_origin_folds(&rows, &config);
        assert_eq!(replay["configHash"], config.config_hash());
        assert_eq!(replay["finalHoldoutUsedForSelection"], false);
        assert_eq!(replay["finalHoldoutAssignmentCount"], 28);
        let folds = replay["folds"].as_array().unwrap();
        assert!(!folds.is_empty());
        assert_eq!(folds[0]["strictlyBeforeOrigin"], true);
        assert_eq!(folds[0]["trainingDayClusters"], 30);
        assert_eq!(folds[0]["historyMeetsMinimumDayClusters"], true);
        assert_eq!(folds[0]["evaluationObservationCount"], 7);
        assert_eq!(folds[0]["evaluationOutcomesMaturedAfterWindowCount"], 1);
        assert_eq!(
            folds[0]["selectionStatus"],
            "unavailable_until_portfolio_timeline_complete"
        );

        let mut evaluated_pair_ids = BTreeSet::new();
        for fold in folds {
            let origin = fold["originAtMs"].as_u64().unwrap();
            let evaluation_start = fold["evaluationStartAtMs"].as_u64().unwrap();
            let evaluation_end = fold["evaluationEndAtMs"].as_u64().unwrap();
            assert_eq!(evaluation_start, origin);
            let training_ids = fold["trainingPairIds"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect::<BTreeSet<_>>();
            let evaluation_ids = fold["evaluationPairIds"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect::<BTreeSet<_>>();
            assert!(training_ids.is_disjoint(&evaluation_ids));
            assert!(evaluation_ids.is_disjoint(&evaluated_pair_ids));
            for pair in &rows {
                let id = pair["pair_id"].as_str().unwrap();
                if training_ids.contains(id) {
                    assert!(pair["evaluated_timestamp_ms"].as_u64().unwrap() < origin);
                    assert!(pair["label_window_end_timestamp_ms"].as_u64().unwrap() < origin);
                }
                if evaluation_ids.contains(id) {
                    let signal_at = pair["signal_timestamp_ms"].as_u64().unwrap();
                    assert!(signal_at >= evaluation_start && signal_at < evaluation_end);
                }
            }
            evaluated_pair_ids.extend(evaluation_ids);
        }
        let holdout_ids = replay["finalHoldoutPairIds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect::<BTreeSet<_>>();
        assert!(holdout_ids.is_disjoint(&evaluated_pair_ids));
        assert!(folds.iter().all(|fold| {
            fold["trainingPairIds"]
                .as_array()
                .unwrap()
                .iter()
                .all(|id| !holdout_ids.contains(id.as_str().unwrap()))
        }));
    }

    #[test]
    fn production_rolling_origin_boundaries_require_complete_aligned_portfolio_days() {
        const DAY_MS: u64 = 86_400_000;
        let daily = (0..80_u64)
            .map(|day| {
                json!({
                    "utcDay":day,
                    "portfolioReturnPercent":0.01,
                })
            })
            .collect::<Vec<_>>();
        let pairs = (30..80_u64)
            .map(|day| {
                json!({
                    "pair_id":format!("pair-{day}"),
                    "utc_day":day,
                    "signal_timestamp_ms":day * DAY_MS + 1,
                    "evaluated_timestamp_ms":(day + 1) * DAY_MS,
                    "label_window_end_timestamp_ms":(day + 1) * DAY_MS,
                })
            })
            .collect::<Vec<_>>();
        let portfolio = json!({
            "status":"complete",
            "scopes":[{
                "status":"complete",
                "candidate":{"dailyPortfolioReturns":daily},
                "baseline":{"dailyPortfolioReturns":daily},
            }],
        });
        let replay = json!({"pairedObservations":pairs});
        let config = crate::ScoutWalkForwardReplayConfig::default();
        let folds = build_portfolio_rolling_origin_folds(&replay, &portfolio, &config);
        assert_eq!(
            folds["boundarySource"],
            "aligned_fee_aware_daily_portfolio_returns"
        );
        assert_eq!(folds["holdoutStartAtMs"], 52 * DAY_MS);
        assert_eq!(folds["folds"][0]["originAtMs"], 31 * DAY_MS);
        assert_eq!(
            folds["cashPeriodStatus"],
            "included_in_daily_portfolio_returns"
        );

        let mut gapped = portfolio.clone();
        for arm in ["candidate", "baseline"] {
            gapped["scopes"][0][arm]["dailyPortfolioReturns"]
                .as_array_mut()
                .unwrap()
                .retain(|row| row["utcDay"] != 10);
        }
        let unavailable = build_portfolio_rolling_origin_folds(&replay, &gapped, &config);
        assert_eq!(unavailable["reason"], "portfolio_daily_returns_gapped");
        assert_eq!(unavailable["selectionAvailable"], false);
        assert!(unavailable["folds"].as_array().unwrap().is_empty());
    }
}
