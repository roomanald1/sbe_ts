//! Learning service and profile update engine. It is intentionally independent
//! of the trader's decision and order-execution state.

use axum::{
    Json, Router,
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(test)]
use strategy::StrategyThresholdObservation;
use strategy::{
    ContextLearningStat, ContextThresholdInput, ContextThresholdRequest, ContextThresholdResponse,
    ContextThresholds, ExecutionLearningRequest, ExecutionLearningResponse, ExecutionLearningStat,
    ExecutionOutcomeEvent, FeedbackEvent, LearnedProfileSnapshot, ParameterSpec,
    ScoutComparisonMetadata, StrategyProfile, StrategyProfileRegistration, TradeReplayContext,
};
use tokio::sync::Mutex;

mod candidate_proposals;
mod context;
mod execution;
mod exit_policy;
mod exit_timing;
mod feedback;
mod market_history;
mod profiles;
mod retention;
mod scout_coordinator;
mod scout_replay;
mod scout_replay_config;
#[cfg(feature = "test-support")]
pub mod test_support;
mod thresholds;
pub(crate) mod walk_forward_coverage;
mod walk_forward_statistics;

pub use exit_policy::ProfitProtectionParameters;

use context::*;
use execution::*;
use feedback::*;
use profiles::*;
pub use scout_coordinator::{
    ScoutCoordinator, aggregate_scout_decision_funnel_partitions,
    aggregate_scout_outcomes_partitions,
};
pub use scout_replay_config::{
    ScoutReplayBootstrapMethod, ScoutReplaySelectionObjective, ScoutReplayTrainingWindow,
    ScoutWalkForwardReplayConfig,
};
use thresholds::*;
use walk_forward_statistics::*;

#[derive(Clone, Serialize, Deserialize)]
struct RegisteredProfile {
    profile: StrategyProfile,
    specs: Vec<ParameterSpec>,
    samples: usize,
    positive: usize,
    realized_pnl: f64,
    #[serde(default)]
    outcomes: Vec<LearningOutcome>,
}

#[derive(Clone, Serialize, Deserialize)]
struct LearningOutcome {
    observed_at_ms: u64,
    /// Original Learning feedback event accepted at this point in the profile
    /// history. Legacy outcomes remain readable without this lineage.
    #[serde(default)]
    source_event_id: Option<String>,
    /// Insights event that produced a live Scout outcome, when available.
    /// Kept separately from the Learning feedback event ID above.
    #[serde(default)]
    source_insight_event_id: Option<String>,
    /// Active Learning profile identity/version that sourced a Scout markout.
    #[serde(default)]
    source_profile_id: Option<String>,
    #[serde(default)]
    source_profile_version: Option<u64>,
    net_return_percent: f64,
    #[serde(default)]
    evidence_group_id: Option<String>,
    /// UTC 4-hour clustering block assigned at outcome ingestion. It groups
    /// correlated observations; it is not a claim that adjacent blocks are
    /// statistically independent. Inference uses a serial-dependence-aware
    /// stationary bootstrap over these clusters.
    #[serde(default)]
    independence_block_id: Option<u64>,
    /// Stable baseline-profile plus tested-parameter family identity.
    #[serde(default)]
    candidate_family_id: Option<String>,
    /// Number of candidate combinations in the bounded parameter grid. The
    /// value is fixed for the family so online alpha spending remains valid
    /// as additional candidates are observed.
    #[serde(default)]
    candidate_family_size: Option<usize>,
    #[serde(default)]
    learning_context: Option<String>,
    #[serde(default)]
    market_regime: Option<String>,
    #[serde(default)]
    horizon_seconds: Option<u64>,
    source: LearningOutcomeSource,
    #[serde(default)]
    realized_pnl_usd: Option<f64>,
    #[serde(default)]
    paired_comparison: bool,
    #[serde(default)]
    tested_parameter_keys: Vec<String>,
    #[serde(default)]
    baseline_parameters: BTreeMap<String, f64>,
    /// Authoritative execution lineage for real exploratory trade outcomes.
    /// Legacy rows remain readable with no lineage.
    #[serde(default, serialize_with = "serialize_path_free_lineage")]
    lineage: Option<strategy::TradeOutcomeLineage>,
    #[serde(default)]
    structure_attribution: Option<strategy::StructureAttribution>,
    /// Generic source-backed Scout arm evidence is retained even when an arm
    /// was an explicit abstention and therefore has no trade lineage.
    #[serde(default, serialize_with = "serialize_path_free_arm_evidence")]
    executable_arm_evidence: Option<strategy::ExecutableAlternativeEvidence>,
    /// Durable path-free assignment and reconciliation receipt. Unlike the
    /// executable-price evidence above, this survives restart without quotes.
    #[serde(default)]
    assignment_receipt: Option<PathFreeAssignmentReceipt>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct PathFreeAssignmentReceipt {
    schema_version: u16,
    outcome_event_id: String,
    observed_at_ms: u64,
    strategy_source_event_id: Option<String>,
    source_insight_event_id: Option<String>,
    request_id: Option<String>,
    opportunity_id: Option<String>,
    trade_id: Option<String>,
    symbol: String,
    profile_id: Option<String>,
    profile_version: Option<u64>,
    comparison_id: Option<String>,
    opportunity_cluster_id: Option<String>,
    paired_action_sha256: Option<String>,
    arm_id: Option<String>,
    arm_role: Option<String>,
    assignment: serde_json::Value,
    reconciliation_status: String,
    reconciliation_source: Option<String>,
    evidence_epoch_id: Option<String>,
    fees_complete: bool,
    execution_costs_complete: bool,
    source_lineage_complete: bool,
    synthetic: bool,
    net_return_percent: Option<f64>,
    realized_pnl_usd: Option<f64>,
}

fn serialize_path_free_lineage<S>(
    lineage: &Option<strategy::TradeOutcomeLineage>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    let mut lineage = lineage.clone();
    if let Some(evidence) = lineage
        .as_mut()
        .and_then(|lineage| lineage.executable_arm_evidence.as_mut())
    {
        evidence.quote_path_evidence = serde_json::Value::Null;
    }
    lineage.serialize(serializer)
}

fn serialize_path_free_arm_evidence<S>(
    evidence: &Option<strategy::ExecutableAlternativeEvidence>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    let mut evidence = evidence.clone();
    if let Some(evidence) = evidence.as_mut() {
        evidence.quote_path_evidence = serde_json::Value::Null;
    }
    evidence.serialize(serializer)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum LearningOutcomeSource {
    Scout,
    Trade,
}

#[derive(Clone, Serialize, Deserialize)]
struct ThresholdTrainingSample {
    symbol: String,
    strategy: String,
    parameter_key: String,
    observed_at_ms: u64,
    threshold: f64,
    feature_value: f64,
    net_return_percent: f64,
}

#[derive(Serialize)]
struct StrategySummary {
    strategy: String,
    learning_samples: usize,
    positive_rate: Option<f64>,
    average_net_return_percent: Option<f64>,
    scout_outcome_samples: usize,
    scout_positive_rate: Option<f64>,
    scout_average_net_return_percent: Option<f64>,
    active_profile_trade_samples: usize,
    active_profile_trade_positive_rate: Option<f64>,
    active_profile_average_net_return_percent: Option<f64>,
    other_profile_trade_samples: usize,
    other_profile_trade_positive_rate: Option<f64>,
    other_profile_average_net_return_percent: Option<f64>,
    paired_scout_samples: usize,
    paired_scout_positive_rate: Option<f64>,
    average_paired_scout_lift_percent: Option<f64>,
    evidence_funnel: ScoutEvidenceFunnel,
}

/// Read-only counts over retained Learning outcome rows. These fields do not
/// claim that grouped observations are independent or promotion eligible.
#[derive(Serialize)]
struct ScoutEvidenceFunnel {
    retained_rows_definition: &'static str,
    group_definition: &'static str,
    four_hour_cluster_definition: &'static str,
    window_start_ms: u64,
    retained_scout_outcome_rows: usize,
    retained_paired_scout_rows: usize,
    rows_with_explicit_evidence_group_id: usize,
    rows_without_explicit_evidence_group_id: usize,
    distinct_evidence_groups_by_symbol_strategy: usize,
    distinct_paired_evidence_groups_by_symbol_strategy: usize,
    groups_with_multiple_retained_rows: usize,
    rows_in_groups_with_multiple_retained_rows: usize,
    additional_rows_after_first_per_group: usize,
    paired_rows_with_candidate_family_id: usize,
    paired_rows_with_four_hour_cluster_id: usize,
    distinct_symbol_four_hour_cluster_buckets: usize,
    distinct_candidate_families: usize,
    registered_variant_profile_attributed_rows: usize,
    matching_exit_timing_observation_rows: usize,
    trade_learning_outcome_rows: usize,
    /// The retained outcome store has already accepted and bounded rows; it
    /// does not retain rejected ingress events or stable source event IDs.
    unique_source_event_rows: Option<usize>,
    excluded_ingress_rows: Option<usize>,
    /// Scout markouts do not contain an executable position lifecycle.
    complete_executable_path_rows: Option<usize>,
    cost_complete_executable_path_rows: Option<usize>,
    exact_decision_profile_attributed_rows: Option<usize>,
    training_rows: Option<usize>,
    holdout_rows: Option<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
struct LearningState {
    #[serde(default = "default_live_scout_parameter_samples")]
    minimum_live_scout_parameter_samples: usize,
    variants: BTreeMap<String, RegisteredProfile>,
    active_profiles: BTreeMap<String, StrategyProfile>,
    #[serde(default)]
    context_learning: BTreeMap<String, ContextLearningStat>,
    #[serde(default)]
    execution_learning: BTreeMap<String, ExecutionLearningStat>,
    /// Per exact strategy/execution profile outcome coverage. Legacy state
    /// starts empty; incomplete fee or outcome rows never become returns.
    #[serde(default)]
    execution_outcome_cohorts: BTreeMap<String, execution::ExecutionOutcomeCohortState>,
    #[serde(default)]
    execution_outcome_cohorts_overflowed: bool,
    #[serde(default)]
    threshold_samples: Vec<ThresholdTrainingSample>,
    #[serde(default)]
    seen_execution_event_ids: BTreeSet<String>,
    #[serde(default)]
    exit_timing_observations: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    strategy_replay_jobs: BTreeMap<String, StrategyReplayJob>,
    #[serde(default)]
    scout_replay_runs: BTreeMap<String, serde_json::Value>,
    /// Durable online-look ledger for paired Scout promotion. Overflow fails
    /// closed rather than dropping older look or candidate-family counts.
    #[serde(default)]
    scout_promotion_look_history: BTreeMap<String, ScoutPromotionLookHistory>,
    #[serde(default)]
    scout_promotion_look_history_overflowed: bool,
    #[serde(default)]
    evidence_requests: BTreeMap<String, EvidenceRequest>,
    /// Bounded, restart-safe exploration evidence accounting. These records
    /// are telemetry only and are never read by selection or promotion.
    #[serde(default)]
    evidence_gain_records: BTreeMap<String, EvidenceGainRecord>,
    #[serde(default)]
    evidence_gain_records_overflowed: bool,
    seen_event_ids: BTreeSet<String>,
    accepted_events: u64,
    #[serde(default)]
    scout_feedback_ingress: ScoutFeedbackIngressCounts,
    #[serde(skip)]
    outcome_history_truncated: bool,
    #[serde(skip)]
    seen_event_ids_overflowed: bool,
    #[serde(skip)]
    seen_execution_event_ids_overflowed: bool,
    #[serde(skip)]
    state_updates: Option<Arc<tokio::sync::Notify>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
struct ScoutFeedbackIngressCounts {
    accepted_unique_events: u64,
    rejected_validation_attempts: u64,
    rejected_bad_request_attempts: u64,
    rejected_payload_too_large_attempts: u64,
    rejected_unprocessable_attempts: u64,
    coverage_started_at_ms: Option<u64>,
}

#[derive(Serialize)]
struct ScoutFeedbackIngressResponse {
    schema_version: u16,
    coverage_status: &'static str,
    coverage_started_at_ms: Option<u64>,
    accepted_unique_events: u64,
    rejected_validation_attempts: u64,
    rejected_bad_request_attempts: u64,
    rejected_payload_too_large_attempts: u64,
    rejected_unprocessable_attempts: u64,
    accepted_unique_events_definition: &'static str,
    rejected_validation_attempts_definition: &'static str,
    excludes_pre_handler_rejections: bool,
}

impl ScoutFeedbackIngressCounts {
    fn observe_acceptance(&mut self, now_ms: u64) {
        self.accepted_unique_events = self.accepted_unique_events.saturating_add(1);
        self.coverage_started_at_ms.get_or_insert(now_ms);
    }

    fn observe_validation_rejection(&mut self, status: u16, now_ms: u64) -> bool {
        let specific = match status {
            400 => &mut self.rejected_bad_request_attempts,
            413 => &mut self.rejected_payload_too_large_attempts,
            422 => &mut self.rejected_unprocessable_attempts,
            _ => return false,
        };
        *specific = specific.saturating_add(1);
        self.rejected_validation_attempts = self.rejected_validation_attempts.saturating_add(1);
        self.coverage_started_at_ms.get_or_insert(now_ms);
        true
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct ScoutPromotionLookHistory {
    look_count: u64,
    candidate_hypotheses: BTreeSet<String>,
    family_hypothesis_count: Option<usize>,
    last_look_block_id: Option<u64>,
    last_look_id: Option<String>,
    overflowed: bool,
}

const MAX_SCOUT_PROMOTION_FAMILIES: usize = 1_024;
const MAX_SCOUT_PROMOTION_HYPOTHESES_PER_FAMILY: usize = 256;

fn default_live_scout_parameter_samples() -> usize {
    MINIMUM_SCOUT_PARAMETER_SAMPLES
}

#[cfg(test)]
mod scout_sample_defaults_tests {
    use super::*;

    #[test]
    fn scout_sample_default_uses_the_enforced_minimum() {
        assert_eq!(default_live_scout_parameter_samples(), 10);
        assert_eq!(
            LearningState::default().minimum_live_scout_parameter_samples,
            10
        );
    }
}

#[cfg(test)]
mod evidence_request_tests {
    use super::*;

    #[test]
    fn evidence_request_direction_scope_is_optional_and_part_of_identity() {
        let mut state = LearningState::default();
        let long_id = schedule_evidence_request_with_direction(
            &mut state,
            "BTC-USDT",
            "live-momentum",
            "profile-1",
            "trend",
            "5m",
            Some("long"),
            "missing",
            1_000,
        )
        .unwrap();
        let short_id = schedule_evidence_request_with_direction(
            &mut state,
            "BTC-USDT",
            "live-momentum",
            "profile-1",
            "trend",
            "5m",
            Some("short"),
            "missing",
            1_000,
        )
        .unwrap();
        assert_ne!(long_id, short_id);
        assert_eq!(
            state.evidence_requests[&long_id].direction_scope.as_deref(),
            Some("long")
        );
        assert_eq!(
            state.evidence_requests[&short_id]
                .direction_scope
                .as_deref(),
            Some("short")
        );
        assert!(start_evidence_request(&mut state, &long_id, 1_000));
        assert!(
            schedule_evidence_request_with_direction(
                &mut state,
                "BTC-USDT",
                "live-momentum",
                "profile-1",
                "trend",
                "5m",
                Some("long"),
                "stale",
                1_001,
            )
            .is_none()
        );
        assert!(
            schedule_evidence_request_with_direction(
                &mut state,
                "BTC-USDT",
                "live-momentum",
                "profile-1",
                "trend",
                "5m",
                Some("long"),
                "fresh",
                1_002,
            )
            .is_none()
        );
        assert_eq!(
            state.evidence_requests[&long_id].status,
            EvidenceRequestStatus::Completed
        );
        assert_eq!(
            state.evidence_requests[&short_id].status,
            EvidenceRequestStatus::Pending
        );

        let unscoped =
            evidence_request_key("BTC-USDT", "live-momentum", "profile-1", "trend", "5m");
        assert_eq!(
            unscoped,
            "8:BTC-USDT|13:live-momentum|9:profile-1|5:trend|2:5m"
        );
        let unscoped_id = schedule_evidence_request(
            &mut state,
            "BTC-USDT",
            "live-momentum",
            "profile-1",
            "trend",
            "5m",
            "missing",
            1_000,
        )
        .unwrap();
        assert_eq!(unscoped_id, unscoped);
        assert_eq!(state.evidence_requests[&unscoped_id].direction_scope, None);
        let mut old_record = serde_json::to_value(&state.evidence_requests[&unscoped_id]).unwrap();
        old_record
            .as_object_mut()
            .unwrap()
            .remove("direction_scope");
        let recovered: EvidenceRequest = serde_json::from_value(old_record).unwrap();
        assert_eq!(recovered.direction_scope, None);
    }

    #[test]
    fn equivalent_gaps_deduplicate_and_freshness_completes_them() {
        let mut state = LearningState::default();
        assert!(
            schedule_evidence_request(
                &mut state,
                "BTC-USDT",
                "live-momentum",
                "profile-1",
                "trend",
                "5m",
                "fresh",
                999,
            )
            .is_none()
        );
        assert!(state.evidence_requests.is_empty());
        let first = schedule_evidence_request(
            &mut state,
            "BTC-USDT",
            "live-momentum",
            "profile-1",
            "trend",
            "5m",
            "missing",
            1_000,
        )
        .unwrap();
        assert_eq!(
            schedule_evidence_request(
                &mut state,
                "BTC-USDT",
                "live-momentum",
                "profile-1",
                "trend",
                "5m",
                "stale",
                1_001,
            ),
            Some(first.clone())
        );
        assert!(start_evidence_request(&mut state, &first, 1_001));
        assert!(
            schedule_evidence_request(
                &mut state,
                "BTC-USDT",
                "live-momentum",
                "profile-1",
                "trend",
                "5m",
                "stale",
                1_002,
            )
            .is_none()
        );
        assert!(
            schedule_evidence_request(
                &mut state,
                "BTC-USDT",
                "live-momentum",
                "profile-1",
                "range",
                "5m",
                "missing",
                1_002,
            )
            .is_some()
        );
        finish_evidence_request(&mut state, &first, 1_004, Ok(()));
        assert!(
            schedule_evidence_request(
                &mut state,
                "BTC-USDT",
                "live-momentum",
                "profile-1",
                "trend",
                "5m",
                "fresh",
                1_005,
            )
            .is_none()
        );
        assert_eq!(
            state.evidence_requests[&first].status,
            EvidenceRequestStatus::Completed
        );
    }

    #[test]
    fn evidence_request_retry_is_backed_off_and_capped() {
        let mut state = LearningState::default();
        let id = schedule_evidence_request(
            &mut state,
            "ETH-USDT",
            "live-momentum",
            "profile-2",
            "unknown",
            "default",
            "stale",
            10_000,
        )
        .unwrap();
        assert!(start_evidence_request(&mut state, &id, 10_000));
        finish_evidence_request(&mut state, &id, 10_001, Err("history unavailable".into()));
        assert!(
            schedule_evidence_request(
                &mut state,
                "ETH-USDT",
                "live-momentum",
                "profile-2",
                "unknown",
                "default",
                "stale",
                15_000,
            )
            .is_none()
        );
        assert!(
            schedule_evidence_request(
                &mut state,
                "ETH-USDT",
                "live-momentum",
                "profile-2",
                "unknown",
                "default",
                "stale",
                15_001,
            )
            .is_some()
        );
        assert_eq!(evidence_request_retry_delay_ms(1), 5_000);
        assert_eq!(evidence_request_retry_delay_ms(2), 10_000);
        assert_eq!(
            evidence_request_retry_delay_ms(100),
            EVIDENCE_REQUEST_RETRY_MAX_MS
        );
    }

    #[tokio::test]
    async fn evidence_requests_survive_learning_restart_and_running_work_is_requeued() {
        let path = std::env::temp_dir().join(format!(
            "learning-evidence-requests-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let mut state = LearningState::default();
        state.active_profiles.insert(
            "BTC-USDT:live-momentum".into(),
            StrategyProfile {
                profile_id: "profile-1".into(),
                version: 1,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters: BTreeMap::from([("minimum_momentum".into(), 0.002)]),
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            },
        );
        let id = schedule_evidence_request_for_profile_with_direction(
            &mut state,
            "BTC-USDT",
            "live-momentum",
            "profile-1",
            Some(1),
            Some("insights-event:restart-source"),
            "trend",
            "300",
            Some("long"),
            "missing",
            123,
        )
        .unwrap();
        assert!(start_evidence_request(&mut state, &id, 124));
        let connection = open_state_db(&path).unwrap();
        persist_normalized(&connection, &state).unwrap();
        drop(connection);

        let recovered = service_state(path.clone()).unwrap();
        let recovered_state = recovered.state.lock().await;
        assert_eq!(
            recovered_state.evidence_requests[&id].status,
            EvidenceRequestStatus::Pending
        );
        assert_eq!(recovered_state.evidence_requests[&id].attempts, 1);
        assert!(
            recovered_state.evidence_requests[&id].next_attempt_at_ms
                >= recovered_state.evidence_requests[&id].updated_at_ms + 5_000
        );
        assert_eq!(
            recovered_state.evidence_requests[&id].reason.as_deref(),
            Some("resumed after Learning restarted")
        );
        assert_eq!(
            recovered_state.evidence_requests[&id]
                .source_insight_event_id
                .as_deref(),
            Some("insights-event:restart-source")
        );
        drop(recovered_state);
        {
            let mut recovered_state = recovered.state.lock().await;
            let recovered_request = &recovered_state.evidence_requests[&id];
            let identity = (
                recovered_request.symbol.clone(),
                recovered_request.strategy.clone(),
                recovered_request.profile_id.clone(),
                recovered_request.profile_version,
                recovered_request.source_insight_event_id.clone(),
                recovered_request.regime.clone(),
                recovered_request.horizon.clone(),
                recovered_request.direction_scope.clone(),
            );
            let recovery_deadline = recovered_request.next_attempt_at_ms;
            assert!(
                schedule_evidence_request_for_profile_with_direction(
                    &mut recovered_state,
                    "BTC-USDT",
                    "live-momentum",
                    "profile-1",
                    Some(1),
                    Some("insights-event:restart-source"),
                    "trend",
                    "300",
                    Some("long"),
                    "missing",
                    recovery_deadline - 1,
                )
                .is_none()
            );
            let retry_at_ms = recovery_deadline;
            let retry_id = schedule_evidence_request_for_profile_with_direction(
                &mut recovered_state,
                "BTC-USDT",
                "live-momentum",
                "profile-1",
                Some(1),
                Some("insights-event:restart-source"),
                "trend",
                "300",
                Some("long"),
                "missing",
                retry_at_ms,
            );
            assert_eq!(retry_id.as_deref(), Some(id.as_str()));
            let recovered_request = &recovered_state.evidence_requests[&id];
            assert_eq!(
                (
                    recovered_request.symbol.clone(),
                    recovered_request.strategy.clone(),
                    recovered_request.profile_id.clone(),
                    recovered_request.profile_version,
                    recovered_request.source_insight_event_id.clone(),
                    recovered_request.regime.clone(),
                    recovered_request.horizon.clone(),
                    recovered_request.direction_scope.clone(),
                ),
                identity
            );
            assert!(start_evidence_request(
                &mut recovered_state,
                &id,
                retry_at_ms
            ));
            assert_eq!(
                recovered_state.evidence_requests[&id].status,
                EvidenceRequestStatus::Running
            );
            assert_eq!(recovered_state.evidence_requests[&id].attempts, 2);
        }
        let telemetry = get_evidence_requests(
            axum::extract::State(recovered),
            Query(EvidenceRequestsQuery::default()),
        )
        .await
        .0;
        assert_eq!(telemetry.requests.len(), 1);
        assert_eq!(telemetry.total_count, 1);
        assert_eq!(telemetry.omitted_count, 0);
        assert_eq!(telemetry.status_counts.pending, 0);
        assert_eq!(telemetry.status_counts.running, 1);
        assert_eq!(
            telemetry.requests[0].request.status,
            EvidenceRequestStatus::Running
        );
        assert_eq!(
            telemetry.requests[0].coverage_status.as_deref(),
            Some("missing")
        );
        assert_eq!(telemetry.requests[0].sample_count, Some(0));
        assert_eq!(telemetry.requests[0].effective_sample_size, Some(0.0));
        assert_eq!(telemetry.requests[0].last_sample_timestamp_ms, None);
        assert_eq!(telemetry.requests[0].regime_horizon_coverage, "measured");
        assert_eq!(telemetry.total_coverage_cohorts, 2);
        assert_eq!(telemetry.omitted_coverage_cohorts, 0);
        assert_eq!(telemetry.coverage_cohorts[0].symbol, "BTC-USDT");
        assert_eq!(telemetry.coverage_cohorts[0].profile_id, "profile-1");
        assert_eq!(
            telemetry.coverage_cohorts[0].coverage_status.as_deref(),
            Some("missing")
        );
        assert_eq!(telemetry.coverage_cohorts[0].sample_count, Some(0));
        assert_eq!(telemetry.coverage_cohorts[0].last_sample_timestamp_ms, None);
        std::fs::remove_file(&path).unwrap();
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn abandoned_running_recovery_is_idempotent_and_respects_attempt_limit() {
        let mut state = LearningState::default();
        let retry_id = schedule_evidence_request(
            &mut state, "BTC-USDT", "strategy", "profile", "trend", "300", "missing", 10,
        )
        .unwrap();
        assert!(start_evidence_request(&mut state, &retry_id, 10));
        let capped_id = schedule_evidence_request(
            &mut state, "ETH-USDT", "strategy", "profile", "trend", "300", "missing", 10,
        )
        .unwrap();
        assert!(start_evidence_request(&mut state, &capped_id, 10));
        state
            .evidence_requests
            .get_mut(&capped_id)
            .unwrap()
            .attempts = EVIDENCE_REQUEST_MAX_ATTEMPTS;

        recover_abandoned_evidence_requests(&mut state, 20_000);
        let first_recovery = state.evidence_requests.clone();
        recover_abandoned_evidence_requests(&mut state, 30_000);
        assert_eq!(state.evidence_requests, first_recovery);
        assert_eq!(
            state.evidence_requests[&retry_id].status,
            EvidenceRequestStatus::Pending
        );
        assert_eq!(
            state.evidence_requests[&retry_id].next_attempt_at_ms,
            25_000
        );
        assert_eq!(state.evidence_requests[&retry_id].attempts, 1);
        assert_eq!(
            state.evidence_requests[&capped_id].status,
            EvidenceRequestStatus::Failed
        );
        assert_eq!(
            state.evidence_requests[&capped_id].attempts,
            EVIDENCE_REQUEST_MAX_ATTEMPTS
        );
    }

    #[test]
    fn restart_fails_running_request_from_stale_profile_version() {
        let path = std::env::temp_dir().join(format!(
            "learning-stale-request-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let mut state = LearningState::default();
        state.active_profiles.insert(
            key("BTC-USDT", "live-momentum"),
            StrategyProfile {
                profile_id: "profile-v2".into(),
                version: 2,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters: BTreeMap::new(),
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            },
        );
        let request_id = schedule_evidence_request_for_profile_with_direction(
            &mut state,
            "BTC-USDT",
            "live-momentum",
            "profile-v2",
            Some(1),
            Some("insights-event:stale-profile"),
            "trend",
            "300",
            Some("long"),
            "missing",
            10,
        )
        .unwrap();
        assert!(start_evidence_request(&mut state, &request_id, 10));
        persist(&path, &state).unwrap();

        let recovered = service_state(path.clone()).unwrap();
        let state = recovered.state.blocking_lock();
        let request = &state.evidence_requests[&request_id];
        assert_eq!(request.status, EvidenceRequestStatus::Failed);
        assert_eq!(request.profile_id, "profile-v2");
        assert_eq!(request.profile_version, Some(1));
        assert_eq!(request.attempts, 1);
        assert!(request.attempt_started_at_ms.is_none());
        assert_eq!(
            request.reason.as_deref(),
            Some("profile changed while Learning was restarted")
        );
        drop(state);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn stale_worker_completion_cannot_overwrite_recovered_or_dispatched_request() {
        let mut state = LearningState::default();
        let id = schedule_evidence_request(
            &mut state, "BTC-USDT", "strategy", "profile", "trend", "300", "missing", 10,
        )
        .unwrap();
        assert!(start_evidence_request(&mut state, &id, 10));
        recover_abandoned_evidence_requests(&mut state, 20_000);
        finish_evidence_request(&mut state, &id, 20_001, Ok(()));
        assert_eq!(
            state.evidence_requests[&id].status,
            EvidenceRequestStatus::Pending
        );
        assert!(start_evidence_request(&mut state, &id, 25_000));
        finish_evidence_request(&mut state, &id, 25_001, Ok(()));
        let dispatched = state.evidence_requests[&id].clone();
        finish_evidence_request(&mut state, &id, 25_002, Err("late duplicate".into()));
        assert_eq!(
            state.evidence_requests[&id].status,
            EvidenceRequestStatus::Dispatched
        );
        assert_eq!(state.evidence_requests[&id].reason, dispatched.reason);
    }

    #[test]
    fn scout_outcome_completes_only_its_dispatched_profile_version_request() {
        let mut state = LearningState::default();
        let source_event = "insights-event:request-300";
        let request_id = schedule_evidence_request_for_profile_with_direction(
            &mut state,
            "BTC-USDT",
            "live-momentum",
            "active-profile-v4",
            Some(4),
            Some(source_event),
            "trend",
            "300",
            Some("long"),
            "missing",
            1_000,
        )
        .unwrap();
        assert!(start_evidence_request(&mut state, &request_id, 1_001));
        finish_evidence_request(&mut state, &request_id, 1_002, Ok(()));
        assert_eq!(
            state.evidence_requests[&request_id].status,
            EvidenceRequestStatus::Dispatched
        );

        let event = FeedbackEvent::ScoutOutcome {
            event_id: "scout:decision-300:horizon-300".into(),
            observed_at_ms: 1_300,
            source_insight_event_id: Some(source_event.into()),
            learning_context: Some("scout:v1:long:trend:BTC-USDT:live-momentum:trade".into()),
            market_regime: Some("trend".into()),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: Some("active-profile-v4".into()),
            source_profile_version: Some(4),
            horizon_seconds: Some(300),
            executable_arm_evidence: None,
            profile_id: "variant-profile".into(),
            parameters: BTreeMap::from([("minimum_momentum".into(), 0.6)]),
            baseline_parameters: BTreeMap::from([("minimum_momentum".into(), 0.5)]),
            comparison: ScoutComparisonMetadata::Paired {
                group_id: "comparison-300".into(),
                horizon_seconds: Some(300),
            },
            specs: Vec::new(),
            net_return_percent: 0.2,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let mut wrong_source = event.clone();
        if let FeedbackEvent::ScoutOutcome {
            source_insight_event_id,
            ..
        } = &mut wrong_source
        {
            *source_insight_event_id = Some("insights-event:other".into());
        }
        assert!(!complete_scout_evidence_request(
            &mut state,
            &wrong_source,
            1_301
        ));
        let mut wrong_version = event.clone();
        if let FeedbackEvent::ScoutOutcome {
            source_profile_version,
            ..
        } = &mut wrong_version
        {
            *source_profile_version = Some(5);
        }
        assert!(!complete_scout_evidence_request(
            &mut state,
            &wrong_version,
            1_302
        ));
        let mut wrong_horizon = event.clone();
        if let FeedbackEvent::ScoutOutcome {
            horizon_seconds, ..
        } = &mut wrong_horizon
        {
            *horizon_seconds = Some(900);
        }
        assert!(!complete_scout_evidence_request(
            &mut state,
            &wrong_horizon,
            1_303
        ));
        assert_eq!(
            state.evidence_requests[&request_id].status,
            EvidenceRequestStatus::Dispatched
        );

        assert!(complete_scout_evidence_request(&mut state, &event, 1_304));
        assert_eq!(
            state.evidence_requests[&request_id].status,
            EvidenceRequestStatus::Completed
        );
        assert_eq!(
            state.evidence_requests[&request_id].reason.as_deref(),
            Some("exact Scout outcome received")
        );
    }

    #[test]
    fn evidence_request_filters_match_exact_cohort_identity() {
        let query = EvidenceRequestsQuery {
            symbol: Some("LINK-USDT".into()),
            strategy: Some("live-momentum".into()),
            profile_id: Some("613b1dd805b86ec1".into()),
        };
        assert!(query.matches("LINK-USDT", "live-momentum", "613b1dd805b86ec1"));
        assert!(!query.matches("LINK-USDT", "live-trade-flow", "613b1dd805b86ec1"));
        assert!(!query.matches("LINK-USDT", "live-momentum", "other-profile"));
    }

    #[tokio::test]
    async fn evidence_request_status_totals_include_rows_omitted_from_first_page() {
        let statuses = std::iter::repeat(EvidenceRequestStatus::Pending)
            .take(102)
            .chain(std::iter::repeat(EvidenceRequestStatus::Running).take(3))
            .chain(std::iter::repeat(EvidenceRequestStatus::Dispatched).take(2))
            .chain(std::iter::repeat(EvidenceRequestStatus::Completed).take(4))
            .chain(std::iter::once(EvidenceRequestStatus::Failed))
            .collect::<Vec<_>>();
        let mut state = LearningState::default();
        for (index, status) in statuses.into_iter().enumerate() {
            state.evidence_requests.insert(
                format!("request-{index}"),
                EvidenceRequest {
                    symbol: "BTC-USDT".into(),
                    strategy: "live-momentum".into(),
                    profile_id: "profile-1".into(),
                    profile_version: None,
                    source_insight_event_id: None,
                    regime: "trend".into(),
                    horizon: "300".into(),
                    direction_scope: None,
                    status,
                    attempts: 0,
                    attempt_started_at_ms: None,
                    created_at_ms: index as u64,
                    updated_at_ms: index as u64,
                    next_attempt_at_ms: 0,
                    reason: None,
                    coverage_before_status: None,
                    completion_source_event_id: None,
                    completion_trade_id: None,
                    completion_episode_id: None,
                },
            );
        }
        let service = ServiceState {
            state: Arc::new(Mutex::new(state)),
            path: std::env::temp_dir().join("evidence-request-status-counts-no-write.sqlite"),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        };
        let telemetry =
            get_evidence_requests(State(service), Query(EvidenceRequestsQuery::default()))
                .await
                .0;

        assert_eq!(telemetry.total_count, 112);
        assert_eq!(telemetry.omitted_count, 12);
        assert_eq!(telemetry.requests.len(), 100);
        assert_eq!(
            telemetry.status_counts,
            EvidenceRequestStatusCounts {
                pending: 102,
                running: 3,
                dispatched: 2,
                completed: 4,
                failed: 1,
            }
        );
    }

    #[tokio::test]
    async fn evidence_request_status_totals_survive_restart_and_respect_filters_before_cap() {
        let path = std::env::temp_dir().join(format!(
            "learning-evidence-request-filtered-statuses-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let mut state = LearningState::default();
        let make_request = |symbol: &str,
                            strategy: &str,
                            profile_id: &str,
                            status: EvidenceRequestStatus,
                            updated_at_ms: u64| EvidenceRequest {
            symbol: symbol.into(),
            strategy: strategy.into(),
            profile_id: profile_id.into(),
            profile_version: None,
            source_insight_event_id: None,
            regime: "trend".into(),
            horizon: "300".into(),
            direction_scope: None,
            status,
            attempts: 0,
            attempt_started_at_ms: None,
            created_at_ms: updated_at_ms,
            updated_at_ms,
            next_attempt_at_ms: 0,
            reason: None,
            coverage_before_status: None,
            completion_source_event_id: None,
            completion_trade_id: None,
            completion_episode_id: None,
        };
        let filtered_statuses = std::iter::repeat(EvidenceRequestStatus::Pending)
            .take(101)
            .chain(std::iter::repeat(EvidenceRequestStatus::Dispatched).take(2))
            .chain(std::iter::once(EvidenceRequestStatus::Completed))
            .chain(std::iter::once(EvidenceRequestStatus::Failed))
            .collect::<Vec<_>>();
        for (index, status) in filtered_statuses.into_iter().enumerate() {
            state.evidence_requests.insert(
                format!("filtered-{index}"),
                make_request(
                    "ETH-USDT",
                    "live-trade-flow",
                    "profile-eth",
                    status,
                    index as u64 + 1,
                ),
            );
        }
        for (index, status) in [
            EvidenceRequestStatus::Pending,
            EvidenceRequestStatus::Completed,
            EvidenceRequestStatus::Failed,
        ]
        .into_iter()
        .enumerate()
        {
            state.evidence_requests.insert(
                format!("unrelated-{index}"),
                make_request(
                    "BTC-USDT",
                    "live-momentum",
                    "profile-btc",
                    status,
                    1_000 + index as u64,
                ),
            );
        }

        let connection = open_state_db(&path).unwrap();
        persist_normalized(&connection, &state).unwrap();
        drop(connection);
        let service = service_state(path.clone()).unwrap();

        let global = get_evidence_requests(
            State(service.clone()),
            Query(EvidenceRequestsQuery::default()),
        )
        .await
        .0;
        assert_eq!(global.total_count, 108);
        assert_eq!(global.omitted_count, 8);
        assert_eq!(global.requests.len(), 100);
        assert_eq!(
            global.status_counts,
            EvidenceRequestStatusCounts {
                pending: 102,
                running: 0,
                dispatched: 2,
                completed: 2,
                failed: 2,
            }
        );

        let filtered = get_evidence_requests(
            State(service),
            Query(EvidenceRequestsQuery {
                symbol: Some("ETH-USDT".into()),
                strategy: Some("live-trade-flow".into()),
                profile_id: Some("profile-eth".into()),
            }),
        )
        .await
        .0;
        assert_eq!(filtered.total_count, 105);
        assert_eq!(filtered.omitted_count, 5);
        assert_eq!(filtered.requests.len(), 100);
        assert!(filtered.requests.iter().all(|view| {
            view.request.symbol == "ETH-USDT"
                && view.request.strategy == "live-trade-flow"
                && view.request.profile_id == "profile-eth"
        }));
        assert!(
            filtered.requests.windows(2).all(|window| {
                window[0].request.updated_at_ms >= window[1].request.updated_at_ms
            })
        );
        assert_eq!(
            filtered.status_counts,
            EvidenceRequestStatusCounts {
                pending: 101,
                running: 0,
                dispatched: 2,
                completed: 1,
                failed: 1,
            }
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn scout_feedback_ingress_counts_only_forward_observed_permanent_rejections() {
        let mut counts = ScoutFeedbackIngressCounts::default();
        assert!(!counts.observe_validation_rejection(503, 100));
        assert!(counts.observe_validation_rejection(400, 101));
        assert!(counts.observe_validation_rejection(413, 102));
        assert!(counts.observe_validation_rejection(422, 103));
        assert_eq!(counts.rejected_validation_attempts, 3);
        assert_eq!(counts.rejected_bad_request_attempts, 1);
        assert_eq!(counts.rejected_payload_too_large_attempts, 1);
        assert_eq!(counts.rejected_unprocessable_attempts, 1);
        assert_eq!(counts.coverage_started_at_ms, Some(101));

        let path = std::env::temp_dir().join(format!(
            "learning-scout-feedback-ingress-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let connection = open_state_db(&path).unwrap();
        persist_normalized(&connection, &LearningState::default()).unwrap();
        drop(connection);
        persist_scout_feedback_ingress_counts(&path, &counts).unwrap();
        let recovered = load_state(&path).unwrap();
        assert_eq!(recovered.scout_feedback_ingress, counts);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}

impl Default for LearningState {
    fn default() -> Self {
        Self {
            minimum_live_scout_parameter_samples: default_live_scout_parameter_samples(),
            variants: BTreeMap::new(),
            active_profiles: BTreeMap::new(),
            context_learning: BTreeMap::new(),
            execution_learning: BTreeMap::new(),
            execution_outcome_cohorts: BTreeMap::new(),
            execution_outcome_cohorts_overflowed: false,
            threshold_samples: Vec::new(),
            seen_execution_event_ids: BTreeSet::new(),
            exit_timing_observations: BTreeMap::new(),
            strategy_replay_jobs: BTreeMap::new(),
            scout_replay_runs: BTreeMap::new(),
            scout_promotion_look_history: BTreeMap::new(),
            scout_promotion_look_history_overflowed: false,
            evidence_requests: BTreeMap::new(),
            evidence_gain_records: BTreeMap::new(),
            evidence_gain_records_overflowed: false,
            seen_event_ids: BTreeSet::new(),
            accepted_events: 0,
            scout_feedback_ingress: ScoutFeedbackIngressCounts::default(),
            outcome_history_truncated: false,
            seen_event_ids_overflowed: false,
            seen_execution_event_ids_overflowed: false,
            state_updates: None,
        }
    }
}

const MAX_EVIDENCE_REQUESTS: usize = 10_000;
const MAX_EVIDENCE_GAIN_RECORDS: usize = 10_000;
const EVIDENCE_REQUEST_MAX_ATTEMPTS: u32 = 5;
const EVIDENCE_REQUEST_RETRY_BASE_MS: u64 = 5_000;
const EVIDENCE_REQUEST_RETRY_MAX_MS: u64 = 60 * 60 * 1_000;
const EVIDENCE_REQUEST_DISPATCH_TIMEOUT_MS: u64 = 6 * 60 * 60 * 1_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct EvidenceRequest {
    symbol: String,
    strategy: String,
    profile_id: String,
    #[serde(default)]
    profile_version: Option<u64>,
    #[serde(default)]
    source_insight_event_id: Option<String>,
    regime: String,
    horizon: String,
    /// Optional trading-side scope. Missing on legacy durable requests, which
    /// remain explicitly unscoped and keep their original identity key.
    #[serde(default)]
    direction_scope: Option<String>,
    status: EvidenceRequestStatus,
    attempts: u32,
    /// Controlled-clock start of the current dispatch attempt. Legacy rows
    /// remain unknown and cannot be joined to a closed trade.
    #[serde(default)]
    attempt_started_at_ms: Option<u64>,
    created_at_ms: u64,
    updated_at_ms: u64,
    next_attempt_at_ms: u64,
    reason: Option<String>,
    /// Freshness observed before this acquisition attempt. Legacy requests
    /// remain unknown until a new attempt records it.
    #[serde(default)]
    coverage_before_status: Option<String>,
    /// Exact source linked when this request closes after observed fresh
    /// coverage. Missing values remain missing rather than inferred.
    #[serde(default)]
    completion_source_event_id: Option<String>,
    #[serde(default)]
    completion_trade_id: Option<String>,
    #[serde(default)]
    completion_episode_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct EvidenceGainRecord {
    schema_version: u16,
    record_id: String,
    outcome_event_id: String,
    /// Event that supplied the exact request-scoped Scout coverage transition.
    #[serde(default)]
    coverage_event_id: Option<String>,
    #[serde(default)]
    coverage_source_event_id: Option<String>,
    #[serde(default)]
    coverage_profile_id: Option<String>,
    #[serde(default)]
    coverage_source_profile_id: Option<String>,
    #[serde(default)]
    coverage_source_profile_version: Option<u64>,
    #[serde(default)]
    coverage_attempt_started_at_ms: Option<u64>,
    #[serde(default)]
    coverage_observed_at_ms: Option<u64>,
    /// Separately reconciled executable trade provenance, joined only after
    /// exact request/source/profile identity checks.
    #[serde(default)]
    reconciliation_event_id: Option<String>,
    #[serde(default)]
    reconciliation_source_event_id: Option<String>,
    #[serde(default)]
    reconciliation_profile_id: Option<String>,
    #[serde(default)]
    reconciliation_opportunity_id: Option<String>,
    #[serde(default)]
    reconciliation_observed_at_ms: Option<u64>,
    #[serde(default)]
    reconciliation_match_ledger_epoch: Option<String>,
    #[serde(default)]
    reconciliation_financial_evidence_epoch: Option<String>,
    #[serde(default)]
    reconciliation_observed_max_cursor: Option<u64>,
    #[serde(default)]
    coverage_blocked_reasons: Vec<String>,
    #[serde(default)]
    reconciliation_blocked_reasons: Vec<String>,
    source_event_id: Option<String>,
    trade_id: Option<String>,
    episode_id: Option<String>,
    profile_id: Option<String>,
    profile_hash: Option<String>,
    profile_version: Option<u64>,
    execution_mode: Option<String>,
    evidence_cohort_id: Option<String>,
    evidence_request_id: Option<String>,
    evidence_request_attempt: Option<u32>,
    observed_at_ms: u64,
    coverage_before_status: String,
    coverage_after_status: String,
    sample_count_before: Option<usize>,
    sample_count_after: Option<usize>,
    /// Point-in-time weighted effective samples; absent on legacy rows or
    /// when coverage did not carry this measure.
    #[serde(default)]
    effective_sample_size_before: Option<f64>,
    #[serde(default)]
    effective_sample_size_after: Option<f64>,
    last_sample_before_ms: Option<u64>,
    last_sample_after_ms: Option<u64>,
    new_coverage_observed: bool,
    request_closed_at_ms: Option<u64>,
    cost_status: String,
    reconciliation_status: String,
    eligibility_status: String,
    blocked_reasons: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EvidenceRequestStatus {
    Pending,
    Running,
    Dispatched,
    Completed,
    Failed,
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
struct EvidenceRequestStatusCounts {
    pending: usize,
    running: usize,
    dispatched: usize,
    completed: usize,
    failed: usize,
}

impl EvidenceRequestStatusCounts {
    fn include(&mut self, status: EvidenceRequestStatus) {
        match status {
            EvidenceRequestStatus::Pending => self.pending += 1,
            EvidenceRequestStatus::Running => self.running += 1,
            EvidenceRequestStatus::Dispatched => self.dispatched += 1,
            EvidenceRequestStatus::Completed => self.completed += 1,
            EvidenceRequestStatus::Failed => self.failed += 1,
        }
    }
}

fn evidence_request_status_counts(
    statuses: impl IntoIterator<Item = EvidenceRequestStatus>,
) -> EvidenceRequestStatusCounts {
    let mut counts = EvidenceRequestStatusCounts::default();
    for status in statuses {
        counts.include(status);
    }
    counts
}

#[cfg(test)]
fn evidence_request_key(
    symbol: &str,
    strategy: &str,
    profile_id: &str,
    regime: &str,
    horizon: &str,
) -> String {
    evidence_request_key_with_direction(symbol, strategy, profile_id, regime, horizon, None)
}

fn evidence_request_key_with_direction(
    symbol: &str,
    strategy: &str,
    profile_id: &str,
    regime: &str,
    horizon: &str,
    direction_scope: Option<&str>,
) -> String {
    let base = [symbol, strategy, profile_id, regime, horizon]
        .iter()
        .map(|part| format!("{}:{part}", part.len()))
        .collect::<Vec<_>>()
        .join("|");
    match direction_scope {
        Some(direction) => format!("{base}|direction:{}:{direction}", direction.len()),
        None => base,
    }
}

fn evidence_request_key_for_profile_with_direction(
    symbol: &str,
    strategy: &str,
    profile_id: &str,
    profile_version: u64,
    regime: &str,
    horizon: &str,
    direction_scope: Option<&str>,
) -> String {
    format!(
        "{}|profile-version:{profile_version}",
        evidence_request_key_with_direction(
            symbol,
            strategy,
            profile_id,
            regime,
            horizon,
            direction_scope,
        )
    )
}

fn evidence_request_retry_delay_ms(attempts: u32) -> u64 {
    EVIDENCE_REQUEST_RETRY_BASE_MS
        .saturating_mul(1_u64 << attempts.saturating_sub(1).min(20))
        .min(EVIDENCE_REQUEST_RETRY_MAX_MS)
}

fn recover_abandoned_evidence_requests(state: &mut LearningState, now_ms: u64) {
    for request in state.evidence_requests.values_mut() {
        if request.status != EvidenceRequestStatus::Running {
            continue;
        }
        request.updated_at_ms = now_ms;
        request.attempt_started_at_ms = None;
        let profile_key = key(&request.symbol, &request.strategy);
        let stale_profile = state
            .active_profiles
            .get(&profile_key)
            .is_some_and(|active| {
                active.profile_id != request.profile_id
                    || request
                        .profile_version
                        .is_some_and(|version| active.version != version)
            });
        if stale_profile {
            request.status = EvidenceRequestStatus::Failed;
            request.next_attempt_at_ms = now_ms;
            request.reason = Some("profile changed while Learning was restarted".into());
        } else if request.attempts >= EVIDENCE_REQUEST_MAX_ATTEMPTS {
            request.status = EvidenceRequestStatus::Failed;
            request.next_attempt_at_ms = now_ms;
            request.reason = Some("attempt limit reached after Learning restarted".into());
        } else {
            request.status = EvidenceRequestStatus::Pending;
            request.next_attempt_at_ms =
                now_ms.saturating_add(evidence_request_retry_delay_ms(request.attempts.max(1)));
            request.reason = Some("resumed after Learning restarted".into());
        }
    }
}

#[cfg(test)]
fn schedule_evidence_request(
    state: &mut LearningState,
    symbol: &str,
    strategy: &str,
    profile_id: &str,
    regime: &str,
    horizon: &str,
    freshness: &str,
    now_ms: u64,
) -> Option<String> {
    schedule_evidence_request_with_direction(
        state, symbol, strategy, profile_id, regime, horizon, None, freshness, now_ms,
    )
}

fn schedule_evidence_request_with_direction(
    state: &mut LearningState,
    symbol: &str,
    strategy: &str,
    profile_id: &str,
    regime: &str,
    horizon: &str,
    direction_scope: Option<&str>,
    freshness: &str,
    now_ms: u64,
) -> Option<String> {
    schedule_evidence_request_for_profile_with_direction(
        state,
        symbol,
        strategy,
        profile_id,
        None,
        None,
        regime,
        horizon,
        direction_scope,
        freshness,
        now_ms,
    )
}

fn schedule_evidence_request_for_profile_with_direction(
    state: &mut LearningState,
    symbol: &str,
    strategy: &str,
    profile_id: &str,
    profile_version: Option<u64>,
    source_insight_event_id: Option<&str>,
    regime: &str,
    horizon: &str,
    direction_scope: Option<&str>,
    freshness: &str,
    now_ms: u64,
) -> Option<String> {
    let id = profile_version.map_or_else(
        || {
            evidence_request_key_with_direction(
                symbol,
                strategy,
                profile_id,
                regime,
                horizon,
                direction_scope,
            )
        },
        |version| {
            evidence_request_key_for_profile_with_direction(
                symbol,
                strategy,
                profile_id,
                version,
                regime,
                horizon,
                direction_scope,
            )
        },
    );
    let gap = matches!(freshness, "missing" | "stale");
    if !gap {
        if let Some(request) = state.evidence_requests.get_mut(&id)
            && request.status != EvidenceRequestStatus::Completed
        {
            request.status = EvidenceRequestStatus::Completed;
            request.updated_at_ms = now_ms;
            request.reason = Some("coverage is fresh".into());
        }
        return None;
    }
    if let Some(request) = state.evidence_requests.get_mut(&id) {
        if request.status == EvidenceRequestStatus::Running {
            return None;
        }
        if request.status == EvidenceRequestStatus::Pending {
            if now_ms < request.next_attempt_at_ms {
                return None;
            }
            request.profile_version = profile_version;
            request.source_insight_event_id = source_insight_event_id.map(str::to_owned);
            request.coverage_before_status = Some(freshness.to_owned());
            request.updated_at_ms = now_ms;
            request.reason = None;
            return Some(id);
        }
        if request.status == EvidenceRequestStatus::Dispatched {
            if now_ms < request.next_attempt_at_ms {
                return None;
            }
            request.status = EvidenceRequestStatus::Failed;
            request.updated_at_ms = now_ms;
            request.next_attempt_at_ms =
                now_ms.saturating_add(evidence_request_retry_delay_ms(request.attempts.max(1)));
            request.reason = Some("no fresh Scout outcome before dispatch timeout".into());
            return None;
        }
        if request.status == EvidenceRequestStatus::Completed {
            request.attempts = 0;
            request.attempt_started_at_ms = None;
            request.next_attempt_at_ms = now_ms;
            request.coverage_before_status = Some(freshness.to_owned());
            request.completion_source_event_id = None;
            request.completion_trade_id = None;
            request.completion_episode_id = None;
        } else if request.attempts >= EVIDENCE_REQUEST_MAX_ATTEMPTS
            || now_ms < request.next_attempt_at_ms
        {
            return None;
        } else {
            request.attempt_started_at_ms = None;
            request.coverage_before_status = Some(freshness.to_owned());
        }
        request.profile_version = profile_version;
        request.source_insight_event_id = source_insight_event_id.map(str::to_owned);
        request.status = EvidenceRequestStatus::Pending;
        request.updated_at_ms = now_ms;
        request.reason = None;
        return Some(id);
    }
    if state.evidence_requests.len() >= MAX_EVIDENCE_REQUESTS {
        let evict = state
            .evidence_requests
            .iter()
            .filter(|(_, request)| {
                matches!(
                    request.status,
                    EvidenceRequestStatus::Completed | EvidenceRequestStatus::Failed
                )
            })
            .min_by_key(|(_, request)| request.updated_at_ms)
            .map(|(id, _)| id.clone())?;
        state.evidence_requests.remove(&evict);
    }
    state.evidence_requests.insert(
        id.clone(),
        EvidenceRequest {
            symbol: symbol.into(),
            strategy: strategy.into(),
            profile_id: profile_id.into(),
            profile_version,
            source_insight_event_id: source_insight_event_id.map(str::to_owned),
            regime: regime.into(),
            horizon: horizon.into(),
            direction_scope: direction_scope.map(str::to_owned),
            status: EvidenceRequestStatus::Pending,
            attempts: 0,
            attempt_started_at_ms: None,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            next_attempt_at_ms: now_ms,
            reason: None,
            coverage_before_status: Some(freshness.to_owned()),
            completion_source_event_id: None,
            completion_trade_id: None,
            completion_episode_id: None,
        },
    );
    Some(id)
}

fn start_evidence_request(state: &mut LearningState, id: &str, now_ms: u64) -> bool {
    let Some(request) = state.evidence_requests.get_mut(id) else {
        return false;
    };
    if request.status != EvidenceRequestStatus::Pending
        || request.attempts >= EVIDENCE_REQUEST_MAX_ATTEMPTS
        || now_ms < request.next_attempt_at_ms
    {
        return false;
    }
    request.status = EvidenceRequestStatus::Running;
    request.attempts = request.attempts.saturating_add(1);
    request.attempt_started_at_ms = Some(now_ms);
    request.updated_at_ms = now_ms;
    true
}

fn finish_evidence_request(
    state: &mut LearningState,
    id: &str,
    now_ms: u64,
    result: Result<(), String>,
) {
    let Some(request) = state.evidence_requests.get_mut(id) else {
        return;
    };
    if request.status != EvidenceRequestStatus::Running {
        return;
    }
    request.updated_at_ms = now_ms;
    match result {
        Ok(()) => {
            request.status = EvidenceRequestStatus::Dispatched;
            request.next_attempt_at_ms =
                now_ms.saturating_add(EVIDENCE_REQUEST_DISPATCH_TIMEOUT_MS);
            request.reason = Some("awaiting Scout outcome feedback".into());
        }
        Err(reason) => {
            request.status = EvidenceRequestStatus::Failed;
            request.next_attempt_at_ms =
                now_ms.saturating_add(evidence_request_retry_delay_ms(request.attempts.max(1)));
            request.reason = Some(reason);
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum StrategyReplayStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Unsupported,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct StrategyReplayJob {
    event_id: String,
    /// Optional identity and provenance copied from versioned TradeOutcome
    /// feedback. Older stored jobs deserialize without invented attribution.
    #[serde(default)]
    schema_version: Option<u16>,
    #[serde(default)]
    trade_id: Option<String>,
    #[serde(default)]
    opportunity_id: Option<String>,
    #[serde(default)]
    episode_id: Option<String>,
    /// Profile captured at entry; kept distinct from the replay/training key.
    #[serde(default)]
    entry_profile_id: Option<String>,
    #[serde(default)]
    profile_hash: Option<String>,
    #[serde(default)]
    profile_version: Option<u64>,
    #[serde(default)]
    execution_mode: Option<String>,
    #[serde(default)]
    entry_policy: Option<String>,
    #[serde(default)]
    source: Option<String>,
    /// Exact selected structure policy copied from immutable AutoTrader
    /// trade-outcome lineage. This is separate from the parameter profile
    /// recorded below and remains absent for legacy or baseline trades.
    #[serde(default)]
    structure_policy_reference: Option<strategy::StructurePolicyReference>,
    symbol: String,
    strategy: String,
    profile_id: String,
    parameters: BTreeMap<String, f64>,
    context: Option<TradeReplayContext>,
    status: StrategyReplayStatus,
    attempts: u32,
    created_at_ms: u64,
    updated_at_ms: u64,
    reason: Option<String>,
    result: Option<StrategyReplayResult>,
    #[serde(default)]
    history_cursor: Option<String>,
    #[serde(default = "default_replay_history_status")]
    history_status: String,
    #[serde(default)]
    pages_scanned: usize,
    #[serde(default)]
    records_scanned: usize,
    #[serde(default)]
    signals_scanned: usize,
    #[serde(default)]
    coverage_start_ms: Option<u64>,
    #[serde(default)]
    coverage_through_ms: Option<u64>,
    #[serde(default)]
    last_signal_timestamp_ms: Option<u64>,
    #[serde(default)]
    cadence_gap_detected: bool,
    #[serde(default)]
    cadence_gap_at_ms: Option<u64>,
    #[serde(default)]
    counterfactual_entry_found: bool,
    #[serde(default)]
    counterfactual_position_open: bool,
    #[serde(default)]
    counterfactual_exit_timestamp_ms: Option<u64>,
    #[serde(default)]
    counterfactual_exit_mark_price: Option<f64>,
    #[serde(default)]
    mark_at_actual_exit: Option<f64>,
    #[serde(default)]
    mark_at_observation_end: Option<f64>,
    #[serde(default)]
    archived_days_unscanned: usize,
    #[serde(default)]
    archived_days_unavailable: usize,
    #[serde(default)]
    corrupt_history_records: usize,
    #[serde(default)]
    horizon_mark_prices: BTreeMap<u64, f64>,
    #[serde(default)]
    horizon_mark_timestamps: BTreeMap<u64, u64>,
    #[serde(default)]
    horizons_ms: Vec<u64>,
}

fn default_replay_history_status() -> String {
    "pending".into()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct StrategyReplayResult {
    classification: String,
    input_count: usize,
    evaluated_count: usize,
    first_exit_timestamp_ms: Option<u64>,
    estimated_mark_return_percent: Option<f64>,
    execution_costs_complete: bool,
    reason: Option<String>,
    horizons: Vec<StrategyReplayHorizonResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct StrategyReplayHorizonResult {
    horizon_ms: u64,
    classification: String,
    counterfactual_exit_timestamp_ms: Option<u64>,
    estimated_mark_return_percent: Option<f64>,
    complete: bool,
}

#[derive(Clone)]
struct ServiceState {
    state: Arc<Mutex<LearningState>>,
    path: PathBuf,
    state_updates: Arc<tokio::sync::Notify>,
}

#[derive(Deserialize, Serialize)]
struct FeedbackResult {
    accepted: bool,
    duplicate: bool,
    profile: Option<StrategyProfile>,
}

async fn get_scout_feedback_ingress(
    State(service): State<ServiceState>,
) -> Json<ScoutFeedbackIngressResponse> {
    let state = service.state.lock().await;
    let counts = &state.scout_feedback_ingress;
    Json(ScoutFeedbackIngressResponse {
        schema_version: 1,
        coverage_status: if counts.coverage_started_at_ms.is_some() {
            "forward_only"
        } else {
            "not_started"
        },
        coverage_started_at_ms: counts.coverage_started_at_ms,
        accepted_unique_events: counts.accepted_unique_events,
        rejected_validation_attempts: counts.rejected_validation_attempts,
        rejected_bad_request_attempts: counts.rejected_bad_request_attempts,
        rejected_payload_too_large_attempts: counts.rejected_payload_too_large_attempts,
        rejected_unprocessable_attempts: counts.rejected_unprocessable_attempts,
        accepted_unique_events_definition: "ScoutOutcome feedback events durably accepted by Learning after deduplication; forward-only",
        rejected_validation_attempts_definition: "Typed ScoutOutcome feedback attempts rejected by Learning with HTTP 400, 413, or 422; attempts may repeat",
        excludes_pre_handler_rejections: true,
    })
}

async fn record_scout_feedback_validation_rejection(
    service: &ServiceState,
    status: StatusCode,
) -> Result<(), (StatusCode, String)> {
    let mut state = service.state.lock().await;
    let before = state.scout_feedback_ingress.clone();
    if !state
        .scout_feedback_ingress
        .observe_validation_rejection(status.as_u16(), now_ms())
    {
        return Ok(());
    }
    if let Err(error) =
        persist_scout_feedback_ingress_counts(&service.path, &state.scout_feedback_ingress)
    {
        state.scout_feedback_ingress = before;
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not durably record Scout feedback rejection: {error}"),
        ));
    }
    Ok(())
}

async fn accept_learning_feedback(
    State(service): State<ServiceState>,
    Json(event): Json<FeedbackEvent>,
) -> Result<Json<FeedbackResult>, (StatusCode, String)> {
    let scout_outcome = matches!(&event, FeedbackEvent::ScoutOutcome { .. });
    let scout_event = scout_outcome.then(|| event.clone());
    let accepted = feedback::accept_feedback(State(service.clone()), Json(event)).await;
    if let Err((status, _)) = &accepted {
        if scout_outcome && matches!(status.as_u16(), 400 | 413 | 422) {
            record_scout_feedback_validation_rejection(&service, *status).await?;
        }
    }
    let result = accepted?;
    if let Some(event) = scout_event {
        let mut state = service.state.lock().await;
        if complete_scout_evidence_request(&mut state, &event, now_ms()) {
            persist(&service.path, &state)?;
        }
    }
    Ok(result)
}

fn complete_scout_evidence_request(
    state: &mut LearningState,
    event: &FeedbackEvent,
    now_ms: u64,
) -> bool {
    let FeedbackEvent::ScoutOutcome {
        source_insight_event_id: Some(source_event_id),
        structure_attribution: None,
        source_profile_id: Some(profile_id),
        source_profile_version: Some(profile_version),
        market_regime: Some(regime),
        horizon_seconds: Some(horizon_seconds),
        learning_context: Some(context),
        symbol,
        strategy,
        ..
    } = event
    else {
        return false;
    };
    if !strategy::core::feedback::valid_source_insight_event_id(source_event_id)
        || !matches!(regime.as_str(), "range" | "trend" | "volatile" | "mixed")
        || !matches!(*horizon_seconds, 60 | 300 | 900 | 3_600)
    {
        return false;
    }
    let Some(direction) = profiles::scout_context_direction(context, symbol, strategy, regime)
    else {
        return false;
    };
    let horizon = horizon_seconds.to_string();
    let request_id = evidence_request_key_for_profile_with_direction(
        symbol,
        strategy,
        profile_id,
        *profile_version,
        regime,
        &horizon,
        Some(direction),
    );
    let status_changed = {
        let Some(request) = state.evidence_requests.get_mut(&request_id) else {
            return false;
        };
        if request.profile_id != *profile_id
            || request.profile_version != Some(*profile_version)
            || request.source_insight_event_id.as_deref() != Some(source_event_id.as_str())
            || request.regime != *regime
            || request.horizon != horizon
            || request.direction_scope.as_deref() != Some(direction)
            || !matches!(
                request.status,
                EvidenceRequestStatus::Dispatched | EvidenceRequestStatus::Completed
            )
        {
            return false;
        }
        if request.status == EvidenceRequestStatus::Completed {
            false
        } else {
            request.status = EvidenceRequestStatus::Completed;
            request.updated_at_ms = now_ms;
            request.reason = Some("exact Scout outcome received".into());
            true
        }
    };
    profiles::record_evidence_gain_request_completion(state, &request_id, now_ms) || status_changed
}

fn key(symbol: &str, strategy: &str) -> String {
    format!("{symbol}:{strategy}")
}

fn variant_key(profile: &StrategyProfile) -> String {
    format!(
        "{}:{}:{}:{:?}",
        profile.symbol, profile.strategy, profile.profile_id, profile.parameters
    )
}

fn event_parts(event: &FeedbackEvent) -> (&str, &str, &str, &BTreeMap<String, f64>, String) {
    match event {
        FeedbackEvent::ScoutOutcome {
            event_id,
            symbol,
            strategy,
            profile_id,
            parameters,
            ..
        } => (event_id, symbol, strategy, parameters, profile_id.clone()),
        FeedbackEvent::TradeOutcome {
            event_id,
            symbol,
            strategy,
            profile_id,
            parameters,
            ..
        } => (event_id, symbol, strategy, parameters, profile_id.clone()),
    }
}

pub fn router(path: PathBuf) -> Result<Router, String> {
    let service = service_state(path)?;
    Ok(service_router(service))
}

pub fn router_with_scout_coordinator(
    path: PathBuf,
    worker_endpoints: &str,
) -> Result<(Router, ScoutCoordinator), String> {
    let service = service_state(path)?;
    let app = service_router(service.clone());
    let coordinator = ScoutCoordinator::new(service, worker_endpoints, app.clone())?;
    Ok((app, coordinator))
}

fn service_state(path: PathBuf) -> Result<ServiceState, String> {
    let mut stored = load_state(&path)?;
    ensure_evidence_gain_read_index(&path)?;
    let state_updates = Arc::new(tokio::sync::Notify::new());
    stored.state_updates = Some(Arc::clone(&state_updates));
    for job in stored.strategy_replay_jobs.values_mut() {
        if job.status == StrategyReplayStatus::Running {
            job.status = StrategyReplayStatus::Pending;
            job.updated_at_ms = now_ms();
            job.reason =
                Some("resumed from its durable history cursor after Learning restarted".into());
        }
    }
    let runtime_control = load_runtime_control(&path)?;
    if runtime_control.learning_enabled
        && !runtime_control.observation_only
        && runtime_control.promotion_approval_mode == "automatic"
    {
        feedback::reconcile_scout_profiles(&mut stored);
    }
    recover_abandoned_evidence_requests(&mut stored, now_ms());
    if !stored.outcome_history_truncated {
        rebuild_trade_profile_metrics(&mut stored, now_ms());
    }
    feedback::persist(&path, &stored).map_err(|(_, error)| error)?;
    Ok(ServiceState {
        state: Arc::new(Mutex::new(stored)),
        path,
        state_updates,
    })
}

fn service_router(service: ServiceState) -> Router {
    Router::new()
        .route(
            "/runtime-control",
            get(get_runtime_control).put(put_runtime_control),
        )
        .route("/profiles", get(get_profiles).post(register_profile))
        .route(
            "/configuration-proposals",
            post(candidate_proposals::propose),
        )
        .route(
            "/configuration-proposals/{candidate_id}/{version}",
            get(candidate_proposals::get),
        )
        .route(
            "/configuration-proposals/{candidate_id}/{version}/approve",
            post(candidate_proposals::approve),
        )
        .route(
            "/configuration-proposals/{candidate_id}/{version}/publish",
            post(candidate_proposals::publish),
        )
        .route(
            "/configuration-proposals/{candidate_id}/{version}/rollback",
            post(candidate_proposals::rollback),
        )
        .route("/decision-snapshot", get(get_decision_snapshot))
        .route("/summary", get(get_summary))
        .route("/feedback", post(accept_learning_feedback))
        .route("/scout-feedback-ingress", get(get_scout_feedback_ingress))
        .route("/exit-timing", post(accept_exit_timing_observation))
        .route(
            "/closed-position-post-exit-excursion",
            post(analyze_closed_position_post_exit_excursion),
        )
        .route("/strategy-replays", get(get_strategy_replays))
        .route("/evidence-requests", get(get_evidence_requests))
        .route("/evidence-gains", get(get_evidence_gains))
        .route("/strategy-replays/{event_id}", get(get_strategy_replay))
        .route(
            "/strategy-replays/{event_id}/retry",
            post(retry_strategy_replay),
        )
        .route(
            "/config/scout-parameter-samples",
            axum::routing::put(update_scout_parameter_samples),
        )
        .route("/context-thresholds", post(context_thresholds))
        .route("/execution-decision", post(execution_decision))
        .route("/execution-outcomes", post(execution_outcome))
        .with_state(service)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct LearningRuntimeControl {
    pub(crate) learning_enabled: bool,
    pub(crate) observation_only: bool,
    pub(crate) promotion_approval_mode: String,
    #[serde(default)]
    pub(crate) generation: u64,
    #[serde(default)]
    pub(crate) updated_at_ms: u64,
}

impl Default for LearningRuntimeControl {
    fn default() -> Self {
        Self {
            learning_enabled: false,
            observation_only: strategy::learning_observation_only_enabled(),
            promotion_approval_mode: "manual".into(),
            generation: 0,
            updated_at_ms: 0,
        }
    }
}

pub(crate) fn load_runtime_control(path: &Path) -> Result<LearningRuntimeControl, String> {
    let connection = open_state_db(path)?;
    let read = |key: &str| -> Result<Option<i64>, String> {
        connection
            .query_row(
                "SELECT value FROM learning_config WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| format!("could not read Learning runtime control: {error}"))
    };
    let mut control = LearningRuntimeControl::default();
    if let Some(value) = read("runtime_learning_enabled")? {
        control.learning_enabled = value == 1;
    }
    if let Some(value) = read("runtime_observation_only")? {
        control.observation_only = value == 1;
    }
    if let Some(value) = read("runtime_promotion_approval_mode")? {
        control.promotion_approval_mode = if value == 1 { "automatic" } else { "manual" }.into();
    }
    control.generation = read("runtime_control_generation")?
        .unwrap_or_default()
        .max(0) as u64;
    control.updated_at_ms = read("runtime_control_updated_at_ms")?
        .unwrap_or_default()
        .max(0) as u64;
    Ok(control)
}

async fn get_runtime_control(
    State(service): State<ServiceState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let control = load_runtime_control(&service.path)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let connection =
        open_state_db(&service.path).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let mut statement = connection.prepare(
        "SELECT generation, updated_at_ms, learning_enabled, observation_only, promotion_approval_mode FROM learning_runtime_control_audit ORDER BY generation DESC LIMIT 128",
    ).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let audit = statement
        .query_map([], |row| {
            Ok(serde_json::json!({
                "generation": row.get::<_, i64>(0)?,
                "updated_at_ms": row.get::<_, i64>(1)?,
                "learning_enabled": row.get::<_, i64>(2)? != 0,
                "observation_only": row.get::<_, i64>(3)? != 0,
                "promotion_approval_mode": row.get::<_, String>(4)?,
            }))
        })
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    Ok(Json(serde_json::json!({
        "learning_enabled": control.learning_enabled,
        "observation_only": control.observation_only,
        "promotion_approval_mode": control.promotion_approval_mode,
        "generation": control.generation,
        "updated_at_ms": control.updated_at_ms,
        "audit": audit,
    })))
}

async fn put_runtime_control(
    State(service): State<ServiceState>,
    Json(mut incoming): Json<LearningRuntimeControl>,
) -> Result<Json<LearningRuntimeControl>, (StatusCode, String)> {
    if !matches!(
        incoming.promotion_approval_mode.as_str(),
        "manual" | "automatic"
    ) {
        return Err((
            StatusCode::BAD_REQUEST,
            "promotion_approval_mode must be manual or automatic".into(),
        ));
    }
    // Serialize transitions with feedback processing. Feedback holds this same
    // state lock from its final control check through durable commit, so work
    // admitted under an older generation cannot activate after a transition.
    let _state = service.state.lock().await;
    let mut connection =
        open_state_db(&service.path).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let transaction = connection
        .transaction()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let current_generation: i64 = transaction
        .query_row(
            "SELECT value FROM learning_config WHERE key = 'runtime_control_generation'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
        .unwrap_or(0);
    incoming.generation = (current_generation.max(0) as u64).saturating_add(1);
    incoming.updated_at_ms = now_ms();
    for (key, value) in [
        ("runtime_learning_enabled", incoming.learning_enabled as i64),
        ("runtime_observation_only", incoming.observation_only as i64),
        (
            "runtime_promotion_approval_mode",
            (incoming.promotion_approval_mode == "automatic") as i64,
        ),
        (
            "runtime_control_generation",
            i64::try_from(incoming.generation).unwrap_or(i64::MAX),
        ),
        (
            "runtime_control_updated_at_ms",
            i64::try_from(incoming.updated_at_ms).unwrap_or(i64::MAX),
        ),
    ] {
        transaction.execute("INSERT INTO learning_config(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", rusqlite::params![key, value]).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    transaction.execute(
        "INSERT INTO learning_runtime_control_audit(generation, updated_at_ms, learning_enabled, observation_only, promotion_approval_mode) VALUES(?1,?2,?3,?4,?5)",
        rusqlite::params![
            i64::try_from(incoming.generation).unwrap_or(i64::MAX),
            i64::try_from(incoming.updated_at_ms).unwrap_or(i64::MAX),
            incoming.learning_enabled as i64,
            incoming.observation_only as i64,
            incoming.promotion_approval_mode,
        ],
    ).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    transaction
        .commit()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    service.state_updates.notify_one();
    Ok(Json(incoming))
}

#[cfg(test)]
pub(crate) async fn configure_runtime_control_for_test(
    service: &ServiceState,
    observation_only: bool,
    promotion_approval_mode: &str,
) {
    put_runtime_control(
        State(service.clone()),
        Json(LearningRuntimeControl {
            learning_enabled: true,
            observation_only,
            promotion_approval_mode: promotion_approval_mode.to_owned(),
            generation: 0,
            updated_at_ms: 0,
        }),
    )
    .await
    .expect("isolated Learning fixture explicitly configures runtime control");
}

/// Operations-only HTTP surface. Domain requests are served through the
/// Learning RSocket coordinator.
pub fn operational_router() -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/process-cpu-seconds", get(process_cpu_seconds))
        .route("/process-memory-bytes", get(process_memory_bytes))
}

async fn process_cpu_seconds() -> String {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return "0".to_owned();
    }
    let usage = unsafe { usage.assume_init() };
    let user = usage.ru_utime.tv_sec as f64 + usage.ru_utime.tv_usec as f64 / 1_000_000.0;
    let system = usage.ru_stime.tv_sec as f64 + usage.ru_stime.tv_usec as f64 / 1_000_000.0;
    (user + system).to_string()
}

async fn process_memory_bytes() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        })
        .map(|kilobytes| (kilobytes * 1024).to_string())
        .unwrap_or_else(|| "0".to_owned())
}

fn open_state_db(path: &Path) -> Result<rusqlite::Connection, String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "could not create learning state directory {}: {error}",
                parent.display()
            )
        })?;
    }
    let connection = rusqlite::Connection::open(path).map_err(|error| {
        format!(
            "could not open learning database {}: {error}",
            path.display()
        )
    })?;
    //TODO - do we really need to do then whenever we open the db
    connection
        .execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS learning_metadata (id INTEGER PRIMARY KEY CHECK (id = 1), accepted_events INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_config (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_runtime_control_audit (
                 generation INTEGER PRIMARY KEY,
                 updated_at_ms INTEGER NOT NULL,
                 learning_enabled INTEGER NOT NULL,
                 observation_only INTEGER NOT NULL,
                 promotion_approval_mode TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS learning_variants (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_variant_recency (id TEXT PRIMARY KEY, last_seen_ms INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS learning_variant_recency_latest ON learning_variant_recency(last_seen_ms DESC, id DESC);
             CREATE TABLE IF NOT EXISTS learning_active_profiles (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_context_stats (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_execution_stats (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_execution_outcome_cohorts (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_threshold_samples (id INTEGER PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_seen_event_ids (id TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS learning_seen_execution_event_ids (id TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS learning_exit_timing_observations (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_strategy_replay_jobs (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_scout_replay_runs (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_evidence_requests (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS learning_evidence_gain_records (id TEXT PRIMARY KEY, payload TEXT NOT NULL);",
        )
        .map_err(|error| {
            format!(
                "could not initialize learning database {}: {error}",
                path.display()
            )
        })?;
    Ok(connection)
}

fn ensure_evidence_gain_read_index(path: &Path) -> Result<(), String> {
    let connection = open_state_db(path)?;
    connection
        .execute_batch(
            "CREATE INDEX IF NOT EXISTS learning_evidence_gain_records_observed ON learning_evidence_gain_records (CAST(json_extract(payload, '$.observed_at_ms') AS INTEGER) DESC, id DESC);",
        )
        .map_err(|error| format!("could not ensure Learning evidence-gain read index: {error}"))
}

fn durable_event_id_exists(path: &Path, table: &str, event_id: &str) -> Result<bool, String> {
    let table = match table {
        "learning_seen_event_ids" | "learning_seen_execution_event_ids" => table,
        _ => return Err(format!("unsupported Learning event-ID table {table}")),
    };
    let connection = open_state_db(path)?;
    connection
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE id = ?1)"),
            [event_id],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|error| format!("could not check durable Learning event ID: {error}"))
}

fn durable_exit_timing_observation_payload(
    path: &Path,
    event_id: &str,
) -> Result<Option<String>, String> {
    let connection = open_state_db(path)?;
    connection
        .query_row(
            "SELECT payload FROM learning_exit_timing_observations WHERE id = ?1",
            [event_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| format!("could not load durable exit-timing event: {error}"))
}

fn backfill_variant_recency(connection: &rusqlite::Connection) -> Result<(), String> {
    connection
        .execute(
            "INSERT OR IGNORE INTO learning_variant_recency (id, last_seen_ms)
             SELECT v.id, COALESCE((
                 SELECT MAX(CAST(json_extract(outcome.value, '$.observed_at_ms') AS INTEGER))
                 FROM json_each(v.payload, '$.outcomes') AS outcome
             ), 0)
             FROM learning_variants AS v
             WHERE NOT EXISTS (
                 SELECT 1 FROM learning_variant_recency AS r WHERE r.id = v.id
             )",
            [],
        )
        .map_err(|error| format!("could not backfill Learning variant recency: {error}"))?;
    Ok(())
}

fn load_recent_map<T: for<'de> Deserialize<'de>>(
    connection: &rusqlite::Connection,
    table: &str,
    limit: usize,
    target: &mut BTreeMap<String, T>,
) -> Result<(), String> {
    let updated_at = match table {
        "learning_context_stats" | "learning_execution_stats" => "$.updated_at_ms",
        "learning_exit_timing_observations" | "learning_evidence_gain_records" => {
            "$.observed_at_ms"
        }
        _ => return Err(format!("unsupported bounded Learning table {table}")),
    };
    let mut statement = connection
        .prepare(&format!(
            "SELECT id, payload FROM {table}
             ORDER BY CAST(json_extract(payload, '{updated_at}') AS INTEGER) DESC, id DESC
             LIMIT ?1"
        ))
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| error.to_string())?;
    for row in rows {
        let (id, payload) = row.map_err(|error| error.to_string())?;
        target.insert(
            id,
            serde_json::from_str(&payload).map_err(|error| error.to_string())?,
        );
    }
    Ok(())
}

fn load_recent_rows<T: for<'de> Deserialize<'de>>(
    connection: &rusqlite::Connection,
    table: &str,
    limit: usize,
) -> Result<Vec<T>, String> {
    let mut statement = connection
        .prepare(&format!(
            "SELECT payload FROM {table} ORDER BY id DESC LIMIT ?1"
        ))
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query_map([limit as i64], |row| row.get::<_, String>(0))
        .map_err(|error| error.to_string())?
        .map(|row| {
            let payload = row.map_err(|error| error.to_string())?;
            serde_json::from_str(&payload).map_err(|error| error.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    rows.reverse();
    Ok(rows)
}

fn load_recent_variants(
    connection: &rusqlite::Connection,
    limit: usize,
    target: &mut BTreeMap<String, RegisteredProfile>,
) -> Result<bool, String> {
    let available = limit.saturating_sub(target.len());
    if available == 0 {
        return Ok(false);
    }
    let mut statement = connection
        .prepare(
            "SELECT v.id, v.payload FROM learning_variants AS v
             LEFT JOIN learning_variant_recency AS r ON r.id = v.id
             ORDER BY COALESCE(r.last_seen_ms, 0) DESC, v.id DESC LIMIT ?1",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([available as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| error.to_string())?;
    let mut loaded = 0usize;
    let mut truncated = false;
    for row in rows {
        let (id, payload) = row.map_err(|error| error.to_string())?;
        let mut variant: RegisteredProfile =
            serde_json::from_str(&payload).map_err(|error| error.to_string())?;
        truncated |= retention::compact_variant_outcomes(&mut variant, now_ms());
        target.entry(id).or_insert(variant);
        loaded += 1;
        if loaded % 100 == 0 {
            truncated |= retention::compact_outcome_working_set(target);
        }
    }
    truncated |= retention::compact_outcome_working_set(target);
    Ok(truncated)
}

fn load_one_variant_entry(
    connection: &rusqlite::Connection,
    id: &str,
    target: &mut BTreeMap<String, RegisteredProfile>,
) -> Result<bool, String> {
    use rusqlite::OptionalExtension;
    let payload = connection
        .query_row(
            "SELECT payload FROM learning_variants WHERE id = ?1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    if let Some(payload) = payload {
        let mut variant: RegisteredProfile =
            serde_json::from_str(&payload).map_err(|error| error.to_string())?;
        let mut truncated = retention::compact_variant_outcomes(&mut variant, now_ms());
        target.insert(id.to_owned(), variant);
        if target.len() % 100 == 0 {
            truncated |= retention::compact_outcome_working_set(target);
        }
        return Ok(truncated);
    }
    Ok(false)
}

async fn accept_exit_timing_observation(
    State(service): State<ServiceState>,
    Json(mut observation): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let event_id = observation["event_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let valid_number = |key: &str| observation[key].as_f64().is_some_and(f64::is_finite);
    if event_id.is_empty()
        || event_id.len() > 256 //TODO remove hardcoding
        || observation["symbol"].as_str().is_none()
        || observation["strategy"].as_str().is_none()
        || !valid_number("exit_return_percent")
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid exit-timing observation".into(),
        ));
    }
    if !strategy::is_autotrader_symbol_allowed(observation["symbol"].as_str().unwrap_or_default()) {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "symbol is outside the AutoTrader allowlist".into(),
        ));
    }
    let existing_payload = durable_exit_timing_observation_payload(&service.path, &event_id)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let incoming_revision = observation["observation_revision"].as_u64().unwrap_or(1);
    if let Some(existing_payload) = existing_payload.as_deref() {
        let existing: serde_json::Value =
            serde_json::from_str(existing_payload).map_err(|error| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("stored exit-timing event is invalid: {error}"),
                )
            })?;
        let existing_revision = existing["observation_revision"].as_u64().unwrap_or(1);
        if incoming_revision <= existing_revision {
            return Ok(Json(serde_json::json!({
                "accepted":true,
                "duplicate":true,
                "candle_history_evidence":existing["candle_history_evidence"]
            })));
        }
        if incoming_revision != existing_revision.saturating_add(1)
            || observation["trade_id"] != existing["trade_id"]
            || observation["exit_timestamp_ms"] != existing["exit_timestamp_ms"]
            || observation["canonical_lifecycle_identity"]
                != existing["canonical_lifecycle_identity"]
            || observation["horizon_ms"].as_u64().unwrap_or_default()
                <= existing["horizon_ms"].as_u64().unwrap_or_default()
        {
            return Err((
                StatusCode::CONFLICT,
                "exit-timing update is not the next monotonic horizon revision".into(),
            ));
        }
    } else if !matches!(incoming_revision, 1 | 2) {
        return Err((
            StatusCode::CONFLICT,
            "unsupported exit-timing observation revision".into(),
        ));
    }
    if serde_json::to_vec(&observation).map_or(true, |encoded| encoded.len() > 16 * 1024) {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "exit-timing source observation exceeds the 16 KiB limit".into(),
        ));
    }
    exit_timing::capture_candle_evidence(&mut observation).await?;
    if serde_json::to_vec(&observation).map_or(true, |encoded| encoded.len() > 16 * 1024 * 1024) {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "hydrated exit-timing observation exceeds the 16 MiB limit".into(),
        ));
    }
    let duplicate = if let Some(previous_payload) = existing_payload.as_deref() {
        let previous_revision = serde_json::from_str::<serde_json::Value>(previous_payload)
            .ok()
            .and_then(|payload| payload["observation_revision"].as_u64())
            .unwrap_or(1);
        let revision_duplicate = persist_exit_timing_observation_revision(
            &service.path,
            &event_id,
            &observation,
            previous_revision,
        )?;
        revision_duplicate
    } else {
        persist_exit_timing_observation(&service.path, &event_id, &observation)?
    };
    let mut state = service.state.lock().await;
    if !duplicate {
        state
            .exit_timing_observations
            .insert(event_id.clone(), observation.clone());
        while state.exit_timing_observations.len() > 10_000 {
            if let Some(oldest) = state
                .exit_timing_observations
                .iter()
                .min_by_key(|(id, value)| {
                    (
                        value["observed_at_ms"].as_u64().unwrap_or_default(),
                        id.as_str(),
                    )
                })
                .map(|(id, _)| id.clone())
            {
                state.exit_timing_observations.remove(&oldest);
            }
        }
        if let Some(updates) = &state.state_updates {
            updates.notify_one();
        }
    }
    Ok(Json(serde_json::json!({
        "accepted": true,
        "duplicate": duplicate,
        "candle_history_evidence": observation["candle_history_evidence"]
    })))
}

async fn analyze_closed_position_post_exit_excursion(
    Json(request): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if serde_json::to_vec(&request).map_or(true, |encoded| encoded.len() > 4 * 1024) {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "closed-position candle request exceeds the 4 KiB limit".into(),
        ));
    }
    let evidence = exit_timing::capture_closed_position_post_exit_evidence(&request).await?;
    Ok(Json(serde_json::json!({
        "accepted": true,
        "candle_history_evidence": evidence
    })))
}

fn persist_exit_timing_observation(
    path: &Path,
    event_id: &str,
    observation: &serde_json::Value,
) -> Result<bool, (StatusCode, String)> {
    let connection =
        open_state_db(path).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let payload = serde_json::to_string(observation)
        .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?;
    let inserted = transaction
        .execute(
            "INSERT OR IGNORE INTO learning_exit_timing_observations (id, payload) VALUES (?1, ?2)",
            rusqlite::params![event_id, payload],
        )
        .map_err(|error| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("could not durably accept exit-timing observation: {error}"),
            )
        })?;
    transaction.commit().map_err(|error| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not commit exit-timing observation: {error}"),
        )
    })?;
    Ok(inserted == 0)
}

fn persist_exit_timing_observation_revision(
    path: &Path,
    event_id: &str,
    observation: &serde_json::Value,
    expected_previous_revision: u64,
) -> Result<bool, (StatusCode, String)> {
    let mut connection =
        open_state_db(path).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let transaction = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let current_payload: String = transaction
        .query_row(
            "SELECT payload FROM learning_exit_timing_observations WHERE id=?1",
            [event_id],
            |row| row.get(0),
        )
        .map_err(|error| (StatusCode::CONFLICT, error.to_string()))?;
    let current_revision = serde_json::from_str::<serde_json::Value>(&current_payload)
        .ok()
        .and_then(|payload| payload["observation_revision"].as_u64())
        .unwrap_or(1);
    let incoming_revision = observation["observation_revision"].as_u64().unwrap_or(1);
    if current_revision >= incoming_revision {
        transaction
            .commit()
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        return Ok(true);
    }
    if current_revision != expected_previous_revision {
        return Err((
            StatusCode::CONFLICT,
            format!(
                "exit-timing observation revision changed: expected {expected_previous_revision}, found {current_revision}"
            ),
        ));
    }
    let payload = serde_json::to_string(observation)
        .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?;
    let updated = transaction
        .execute(
            "UPDATE learning_exit_timing_observations SET payload=?1 WHERE id=?2",
            rusqlite::params![payload, event_id],
        )
        .map_err(|error| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("could not durably update exit-timing observation revision: {error}"),
            )
        })?;
    if updated != 1 {
        return Err((
            StatusCode::CONFLICT,
            format!("exit-timing revision update affected {updated} durable row(s)"),
        ));
    }
    transaction.commit().map_err(|error| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not commit exit-timing observation revision: {error}"),
        )
    })?;
    Ok(false)
}

async fn get_strategy_replays(State(service): State<ServiceState>) -> Json<Vec<StrategyReplayJob>> {
    let state = service.state.lock().await;
    let mut jobs = state
        .strategy_replay_jobs
        .values()
        .cloned()
        .collect::<Vec<_>>();
    jobs.sort_by_key(|job| std::cmp::Reverse(job.updated_at_ms));
    jobs.truncate(100);
    Json(jobs)
}

#[derive(Serialize)]
struct EvidenceRequestCoverageView {
    request: EvidenceRequest,
    as_of_ms: u64,
    coverage_scope: &'static str,
    coverage_status: Option<String>,
    gap_reason: Option<String>,
    sample_count: Option<usize>,
    effective_sample_size: Option<f64>,
    last_sample_timestamp_ms: Option<u64>,
    last_sample_source_event_id: Option<String>,
    last_sample_age_ms: Option<u64>,
    regime_horizon_coverage: &'static str,
}

#[derive(Serialize)]
struct EvidenceRequestsResponse {
    as_of_ms: u64,
    total_count: usize,
    omitted_count: usize,
    status_counts: EvidenceRequestStatusCounts,
    requests: Vec<EvidenceRequestCoverageView>,
    total_coverage_cohorts: usize,
    omitted_coverage_cohorts: usize,
    coverage_cohorts: Vec<EvidenceCoverageCohortView>,
}

/// Optional exact identity filters let operators inspect a bounded cohort
/// without losing it behind the global first-page limit.
#[derive(Default, Deserialize)]
struct EvidenceRequestsQuery {
    symbol: Option<String>,
    strategy: Option<String>,
    profile_id: Option<String>,
}

impl EvidenceRequestsQuery {
    fn matches(&self, symbol: &str, strategy: &str, profile_id: &str) -> bool {
        self.symbol.as_deref().is_none_or(|value| value == symbol)
            && self
                .strategy
                .as_deref()
                .is_none_or(|value| value == strategy)
            && self
                .profile_id
                .as_deref()
                .is_none_or(|value| value == profile_id)
    }
}

#[derive(Default, Deserialize)]
pub struct EvidenceGainPageQuery {
    pub limit: Option<usize>,
    pub since_ms: Option<u64>,
    pub before_observed_at_ms: Option<u64>,
    pub before_record_id: Option<String>,
}

#[derive(Serialize)]
struct EvidenceGainSummary {
    observed_fresh_coverage_transitions: usize,
    effective_sample_delta_known_records: usize,
    observed_positive_effective_sample_gain_records: usize,
    observed_positive_effective_sample_delta: Option<f64>,
    independently_accepted_gain_records: usize,
    independently_accepted_effective_sample_delta: Option<f64>,
    blocked_or_unreconciled_records: usize,
}

#[derive(Serialize)]
struct EvidenceGainsResponse {
    schema_version: u16,
    as_of_ms: u64,
    total_count: usize,
    returned_count: usize,
    omitted_count: usize,
    summary_record_count: usize,
    retained_window_summary_complete: bool,
    retained_window_summary_status: &'static str,
    retained_window_summary_scope: &'static str,
    retention_limit: usize,
    retention_overflowed: bool,
    next_before_observed_at_ms: Option<u64>,
    next_before_record_id: Option<String>,
    summary: EvidenceGainSummary,
    retained_window_summary: EvidenceGainSummary,
    records: Vec<EvidenceGainRecord>,
}

#[derive(Serialize)]
struct EvidenceCoverageCohortView {
    symbol: String,
    strategy: String,
    profile_id: String,
    regime: Option<String>,
    horizon: Option<String>,
    coverage_scope: &'static str,
    coverage_status: Option<String>,
    gap_reason: Option<String>,
    sample_count: Option<usize>,
    effective_sample_size: Option<f64>,
    last_sample_timestamp_ms: Option<u64>,
    last_sample_source_event_id: Option<String>,
    last_sample_age_ms: Option<u64>,
    regime_horizon_coverage: &'static str,
}

async fn get_evidence_requests(
    State(service): State<ServiceState>,
    Query(query): Query<EvidenceRequestsQuery>,
) -> Json<EvidenceRequestsResponse> {
    const RESPONSE_LIMIT: usize = 100;
    const COVERAGE_COHORT_LIMIT: usize = 500;
    let as_of_ms = now_ms();
    let state = service.state.lock().await;
    let priority_snapshot = walk_forward_priority_snapshot(&state, as_of_ms);
    let mut requests = state
        .evidence_requests
        .values()
        .cloned()
        .filter(|request| query.matches(&request.symbol, &request.strategy, &request.profile_id))
        .map(|request| {
            let key = format!(
                "{}|{}|profile:{}|regime:{}|horizon:{}",
                request.symbol,
                request.strategy,
                request.profile_id,
                request.regime,
                request.horizon
            );
            let coverage = priority_snapshot.get(&key);
            let coverage_status = coverage
                .and_then(|coverage| coverage["freshnessStatus"].as_str())
                .map(str::to_owned)
                .or_else(|| Some("missing".to_owned()));
            let sample_count = coverage
                .and_then(|coverage| coverage["sampleCount"].as_u64())
                .and_then(|count| usize::try_from(count).ok())
                .or_else(|| Some(0));
            let effective_sample_size = coverage
                .and_then(|coverage| coverage["effectiveSampleSize"].as_f64())
                .or_else(|| Some(0.0));
            let last_sample_timestamp_ms = coverage
                .and_then(|coverage| coverage["lastSampleTimestampMs"].as_u64())
                .filter(|timestamp| *timestamp > 0);
            let last_sample_source_event_id = coverage
                .and_then(|coverage| coverage["lastSampleSourceEventId"].as_str())
                .map(str::to_owned);
            let gap_reason = match coverage_status.as_deref() {
                Some("missing") => Some("No eligible Scout outcomes are recorded.".to_owned()),
                Some("stale") => Some("The latest eligible Scout outcome is stale.".to_owned()),
                Some("fresh") => Some("Fresh aggregate Scout coverage is available.".to_owned()),
                _ => None,
            };
            EvidenceRequestCoverageView {
                request,
                as_of_ms,
                coverage_scope: "symbol_strategy_profile_regime_horizon",
                coverage_status,
                gap_reason,
                sample_count,
                effective_sample_size,
                last_sample_timestamp_ms,
                last_sample_source_event_id,
                last_sample_age_ms: last_sample_timestamp_ms
                    .map(|timestamp| as_of_ms.saturating_sub(timestamp)),
                regime_horizon_coverage: "measured",
            }
        })
        .collect::<Vec<_>>();
    let status_counts =
        evidence_request_status_counts(requests.iter().map(|view| view.request.status));
    requests.sort_by_key(|view| std::cmp::Reverse(view.request.updated_at_ms));
    let total_count = requests.len();
    requests.truncate(RESPONSE_LIMIT);
    let mut coverage_cohorts = priority_snapshot
        .iter()
        .filter_map(|(key, coverage)| {
            let (symbol_strategy, context) = key.split_once("|profile:")?;
            let (symbol, strategy) = symbol_strategy.split_once('|')?;
            let mut segments = context.split('|');
            let profile_id = segments.next()?;
            if !query.matches(symbol, strategy, profile_id) {
                return None;
            }
            let mut regime = None;
            let mut horizon = None;
            for segment in segments {
                if let Some(value) = segment.strip_prefix("regime:") {
                    regime = Some(value.to_owned());
                } else if let Some(value) = segment.strip_prefix("horizon:") {
                    horizon = Some(value.to_owned());
                }
            }
            let coverage_scope = match (regime.is_some(), horizon.is_some()) {
                (true, true) => "symbol_strategy_profile_regime_horizon",
                (false, false) => "symbol_strategy_profile_aggregate",
                _ => "symbol_strategy_profile_context",
            };
            let coverage_status = coverage
                .get("freshnessStatus")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let sample_count = coverage
                .get("sampleCount")
                .and_then(serde_json::Value::as_u64)
                .and_then(|count| usize::try_from(count).ok());
            let effective_sample_size = coverage
                .get("effectiveSampleSize")
                .and_then(serde_json::Value::as_f64);
            let last_sample_timestamp_ms = coverage
                .get("lastSampleTimestampMs")
                .and_then(serde_json::Value::as_u64)
                .filter(|timestamp| *timestamp > 0);
            let last_sample_source_event_id = coverage
                .get("lastSampleSourceEventId")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let gap_reason = match coverage_status.as_deref() {
                Some("missing") => Some("No eligible Scout outcomes are recorded.".to_owned()),
                Some("stale") => Some("The latest eligible Scout outcome is stale.".to_owned()),
                Some("fresh") => Some("Fresh aggregate Scout coverage is available.".to_owned()),
                _ => None,
            };
            Some(EvidenceCoverageCohortView {
                symbol: symbol.to_owned(),
                strategy: strategy.to_owned(),
                profile_id: profile_id.to_owned(),
                regime,
                horizon,
                coverage_scope,
                coverage_status,
                gap_reason,
                sample_count,
                effective_sample_size,
                last_sample_timestamp_ms,
                last_sample_source_event_id,
                last_sample_age_ms: last_sample_timestamp_ms
                    .map(|timestamp| as_of_ms.saturating_sub(timestamp)),
                regime_horizon_coverage: if coverage_scope
                    == "symbol_strategy_profile_regime_horizon"
                {
                    "measured"
                } else {
                    "unavailable"
                },
            })
        })
        .collect::<Vec<_>>();
    coverage_cohorts.sort_by(|left, right| {
        let freshness_priority = |status: Option<&str>| match status {
            Some("missing") => 0,
            Some("stale") => 1,
            Some("fresh") => 2,
            _ => 3,
        };
        freshness_priority(left.coverage_status.as_deref())
            .cmp(&freshness_priority(right.coverage_status.as_deref()))
            .then_with(|| {
                left.effective_sample_size
                    .unwrap_or(f64::INFINITY)
                    .total_cmp(&right.effective_sample_size.unwrap_or(f64::INFINITY))
            })
            .then_with(|| left.symbol.cmp(&right.symbol))
            .then_with(|| left.strategy.cmp(&right.strategy))
            .then_with(|| left.profile_id.cmp(&right.profile_id))
            .then_with(|| left.regime.cmp(&right.regime))
            .then_with(|| left.horizon.cmp(&right.horizon))
    });
    let total_coverage_cohorts = coverage_cohorts.len();
    coverage_cohorts.truncate(COVERAGE_COHORT_LIMIT);
    Json(EvidenceRequestsResponse {
        as_of_ms,
        total_count,
        omitted_count: total_count.saturating_sub(requests.len()),
        status_counts,
        requests,
        total_coverage_cohorts,
        omitted_coverage_cohorts: total_coverage_cohorts.saturating_sub(coverage_cohorts.len()),
        coverage_cohorts,
    })
}

fn evidence_gain_effective_delta(record: &EvidenceGainRecord) -> Option<f64> {
    let delta = record.effective_sample_size_after? - record.effective_sample_size_before?;
    delta.is_finite().then_some(delta)
}

fn evidence_gain_is_independently_accepted(record: &EvidenceGainRecord) -> bool {
    let nonempty = |value: &str| !value.trim().is_empty();
    let (
        Some(coverage_event_id),
        Some(coverage_source_event_id),
        Some(coverage_profile_id),
        Some(coverage_source_profile_id),
        Some(coverage_source_profile_version),
        Some(coverage_attempt_started_at_ms),
        Some(coverage_observed_at_ms),
        Some(reconciliation_event_id),
        Some(reconciliation_source_event_id),
        Some(reconciliation_profile_id),
        Some(reconciliation_opportunity_id),
        Some(reconciliation_observed_at_ms),
        Some(match_ledger_epoch),
        Some(financial_evidence_epoch),
        Some(observed_max_cursor),
        Some(profile_id),
        Some(profile_version),
        Some(source_event_id),
        Some(trade_id),
        Some(episode_id),
        Some(cohort_id),
        Some(request_id),
        Some(request_attempt),
    ) = (
        record.coverage_event_id.as_deref(),
        record.coverage_source_event_id.as_deref(),
        record.coverage_profile_id.as_deref(),
        record.coverage_source_profile_id.as_deref(),
        record.coverage_source_profile_version,
        record.coverage_attempt_started_at_ms,
        record.coverage_observed_at_ms,
        record.reconciliation_event_id.as_deref(),
        record.reconciliation_source_event_id.as_deref(),
        record.reconciliation_profile_id.as_deref(),
        record.reconciliation_opportunity_id.as_deref(),
        record.reconciliation_observed_at_ms,
        record.reconciliation_match_ledger_epoch.as_deref(),
        record.reconciliation_financial_evidence_epoch.as_deref(),
        record.reconciliation_observed_max_cursor,
        record.profile_id.as_deref(),
        record.profile_version,
        record.source_event_id.as_deref(),
        record.trade_id.as_deref(),
        record.episode_id.as_deref(),
        record.evidence_cohort_id.as_deref(),
        record.evidence_request_id.as_deref(),
        record.evidence_request_attempt,
    )
    else {
        return false;
    };
    record.schema_version == 3
        && record.eligibility_status == "accepted"
        && record.new_coverage_observed
        && record.coverage_after_status == "fresh"
        && record.cost_status == "complete"
        && record.reconciliation_status == "reconciled"
        && evidence_gain_effective_delta(record).is_some_and(|delta| delta > 0.0)
        && nonempty(coverage_event_id)
        && nonempty(coverage_source_event_id)
        && nonempty(reconciliation_event_id)
        && nonempty(reconciliation_source_event_id)
        && coverage_event_id != reconciliation_event_id
        && nonempty(coverage_profile_id)
        && coverage_profile_id == coverage_source_profile_id
        && coverage_profile_id == profile_id
        && profile_version == coverage_source_profile_version
        && reconciliation_profile_id == coverage_profile_id
        && nonempty(cohort_id)
        && nonempty(request_id)
        && request_attempt > 0
        && nonempty(trade_id)
        && nonempty(episode_id)
        && nonempty(reconciliation_opportunity_id)
        && source_event_id == coverage_source_event_id
        && strategy::LiveStrategyEventIdentity::from_source_event_id(coverage_source_event_id)
            .event_id
            == reconciliation_source_event_id
        && coverage_attempt_started_at_ms <= coverage_observed_at_ms
        && coverage_observed_at_ms > 0
        && reconciliation_observed_at_ms > 0
        && nonempty(match_ledger_epoch)
        && nonempty(financial_evidence_epoch)
        && observed_max_cursor > 0
}

fn project_evidence_gain_record(mut record: EvidenceGainRecord) -> EvidenceGainRecord {
    if record.eligibility_status == "accepted" && !evidence_gain_is_independently_accepted(&record)
    {
        record.eligibility_status = "blocked".into();
        let reason = if record.schema_version < 3
            || record.coverage_event_id.is_none()
            || record.reconciliation_event_id.is_none()
        {
            "legacy_unlinked_accepted_record"
        } else {
            "invalid_independent_acceptance_provenance"
        };
        if !record
            .blocked_reasons
            .iter()
            .any(|existing| existing == reason)
        {
            record.blocked_reasons.push(reason.into());
        }
    }
    record
}

fn evidence_gain_summary<'a>(
    records: impl IntoIterator<Item = &'a EvidenceGainRecord>,
) -> EvidenceGainSummary {
    let mut observed_positive_effective_sample_delta = 0.0;
    let mut observed_positive_effective_sample_gain_records = 0;
    let mut independently_accepted_effective_sample_delta = 0.0;
    let mut independently_accepted_gain_records = 0;
    let mut effective_sample_delta_known_records = 0;
    let mut observed_fresh_coverage_transitions = 0;
    let mut blocked_or_unreconciled_records = 0;
    for record in records {
        let delta = evidence_gain_effective_delta(record);
        if delta.is_some() {
            effective_sample_delta_known_records += 1;
        }
        if record.new_coverage_observed {
            observed_fresh_coverage_transitions += 1;
        }
        if record.new_coverage_observed && delta.is_some_and(|value| value > 0.0) {
            observed_positive_effective_sample_gain_records += 1;
            observed_positive_effective_sample_delta += delta.unwrap_or_default();
        }
        let independently_accepted = evidence_gain_is_independently_accepted(record);
        if independently_accepted {
            independently_accepted_gain_records += 1;
            independently_accepted_effective_sample_delta += delta.unwrap_or_default();
        } else {
            blocked_or_unreconciled_records += 1;
        }
    }
    EvidenceGainSummary {
        observed_fresh_coverage_transitions,
        effective_sample_delta_known_records,
        observed_positive_effective_sample_gain_records,
        observed_positive_effective_sample_delta: (observed_positive_effective_sample_gain_records
            > 0)
        .then_some(observed_positive_effective_sample_delta),
        independently_accepted_gain_records,
        independently_accepted_effective_sample_delta: (independently_accepted_gain_records > 0)
            .then_some(independently_accepted_effective_sample_delta),
        blocked_or_unreconciled_records,
    }
}

async fn get_evidence_gains(
    State(service): State<ServiceState>,
    Query(query): Query<EvidenceGainPageQuery>,
) -> Result<Json<EvidenceGainsResponse>, StatusCode> {
    if query.before_observed_at_ms.is_some() != query.before_record_id.is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let as_of_ms = now_ms();
    let state = service.state.lock().await;
    let retained_records = state
        .evidence_gain_records
        .values()
        .filter(|record| {
            query
                .since_ms
                .is_none_or(|since| record.observed_at_ms >= since)
        })
        .cloned()
        .collect::<Vec<_>>();
    Ok(Json(evidence_gains_response(
        retained_records,
        &query,
        state.evidence_gain_records_overflowed,
        as_of_ms,
    )))
}

fn evidence_gains_response(
    mut retained_records: Vec<EvidenceGainRecord>,
    query: &EvidenceGainPageQuery,
    retention_overflowed: bool,
    as_of_ms: u64,
) -> EvidenceGainsResponse {
    retained_records.sort_by(|left, right| {
        right
            .observed_at_ms
            .cmp(&left.observed_at_ms)
            .then_with(|| right.record_id.cmp(&left.record_id))
    });
    let summary_record_count = retained_records.len();
    let retained_window_summary = evidence_gain_summary(&retained_records);
    let matching = retained_records
        .into_iter()
        .filter(|record| {
            match (
                query.before_observed_at_ms,
                query.before_record_id.as_deref(),
            ) {
                (Some(before_ms), Some(before_id)) => {
                    record.observed_at_ms < before_ms
                        || (record.observed_at_ms == before_ms
                            && record.record_id.as_str() < before_id)
                }
                _ => true,
            }
        })
        .collect::<Vec<_>>();
    let total_count = matching.len();
    let records = matching
        .into_iter()
        .take(query.limit.unwrap_or(100).clamp(1, 500))
        .collect::<Vec<_>>();
    let omitted_count = total_count.saturating_sub(records.len());
    let (next_before_observed_at_ms, next_before_record_id) = if omitted_count > 0 {
        records.last().map_or((None, None), |record| {
            (Some(record.observed_at_ms), Some(record.record_id.clone()))
        })
    } else {
        (None, None)
    };
    let summary = evidence_gain_summary(&records);
    let records = records
        .into_iter()
        .map(project_evidence_gain_record)
        .collect::<Vec<_>>();
    EvidenceGainsResponse {
        schema_version: 1,
        as_of_ms,
        total_count,
        returned_count: records.len(),
        omitted_count,
        summary_record_count,
        retained_window_summary_complete: !retention_overflowed,
        retained_window_summary_status: if retention_overflowed {
            "retention_overflowed"
        } else {
            "complete"
        },
        retained_window_summary_scope: "all currently retained evidence-gain records matching since_ms, independent of page cursor; not all ScoutOutcome events",
        retention_limit: MAX_EVIDENCE_GAIN_RECORDS,
        retention_overflowed,
        next_before_observed_at_ms,
        next_before_record_id,
        summary,
        retained_window_summary,
        records,
    }
}

const LEARNING_EVIDENCE_GAIN_READ_MAX_ROWS: usize = MAX_EVIDENCE_GAIN_RECORDS;
const LEARNING_EVIDENCE_GAIN_READ_MAX_BYTES: usize = 64 * 1024 * 1024;
const LEARNING_EVIDENCE_GAIN_READ_MAX_ROW_BYTES: usize = 2 * 1024 * 1024;

/// Build the dashboard evidence-gain response from the canonical persisted
/// Learning records. This is called by the independent UI Read Service; it
/// never opens a writable Learning connection.
pub fn read_persisted_evidence_gains(
    path: &Path,
    query: EvidenceGainPageQuery,
) -> Result<serde_json::Value, String> {
    use rusqlite::OpenFlags;

    if query.before_observed_at_ms.is_some() != query.before_record_id.is_some() {
        return Err("before_observed_at_ms and before_record_id must be supplied together".into());
    }
    if query
        .before_record_id
        .as_ref()
        .is_some_and(|record_id| record_id.len() > 512)
    {
        return Err("before_record_id exceeds 512 bytes".into());
    }
    if !path.exists() {
        return Err("persisted Learning source is unavailable".into());
    }
    let mut connection =
        rusqlite::Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(
            |error| format!("could not open persisted Learning source read-only: {error}"),
        )?;
    connection
        .busy_timeout(Duration::from_millis(250))
        .map_err(|error| error.to_string())?;
    connection
        .execute_batch(
            "PRAGMA query_only=ON; PRAGMA cache_size=-512; PRAGMA mmap_size=0; PRAGMA temp_store=FILE;",
        )
        .map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(3);
    connection
        .progress_handler(10_000, Some(move || Instant::now() >= deadline))
        .map_err(|error| error.to_string())?;
    let index_exists: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='learning_evidence_gain_records_observed')",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    let indexed_table = if index_exists {
        "learning_evidence_gain_records INDEXED BY learning_evidence_gain_records_observed"
    } else {
        "learning_evidence_gain_records"
    };
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| format!("could not start Learning read snapshot: {error}"))?;

    let sql = if query.since_ms.is_some_and(|value| value > i64::MAX as u64) {
        None
    } else if query.since_ms.is_some() {
        Some(format!(
            "SELECT id,payload FROM {indexed_table} WHERE CAST(json_extract(payload, '$.observed_at_ms') AS INTEGER)>=?1 ORDER BY CAST(json_extract(payload, '$.observed_at_ms') AS INTEGER) DESC,id DESC LIMIT ?2"
        ))
    } else {
        Some(format!(
            "SELECT id,payload FROM {indexed_table} ORDER BY CAST(json_extract(payload, '$.observed_at_ms') AS INTEGER) DESC,id DESC LIMIT ?1"
        ))
    };
    let mut retained_records = Vec::new();
    let mut payload_bytes = 0usize;
    if let Some(sql) = sql {
        let mut statement = transaction
            .prepare(&sql)
            .map_err(|error| format!("could not prepare bounded evidence-gain query: {error}"))?;
        let mut rows = if let Some(since_ms) = query.since_ms {
            statement
                .query(rusqlite::params![
                    since_ms as i64,
                    (LEARNING_EVIDENCE_GAIN_READ_MAX_ROWS + 1) as i64
                ])
                .map_err(|error| error.to_string())?
        } else {
            statement
                .query([(LEARNING_EVIDENCE_GAIN_READ_MAX_ROWS + 1) as i64])
                .map_err(|error| error.to_string())?
        };
        while let Some(row) = rows.next().map_err(|error| error.to_string())? {
            let record_id: String = row.get(0).map_err(|error| error.to_string())?;
            let payload: String = row.get(1).map_err(|error| error.to_string())?;
            payload_bytes = payload_bytes.saturating_add(payload.len());
            if payload.len() > LEARNING_EVIDENCE_GAIN_READ_MAX_ROW_BYTES
                || payload_bytes > LEARNING_EVIDENCE_GAIN_READ_MAX_BYTES
            {
                return Err("persisted Learning evidence-gain payload budget exceeded".into());
            }
            let record: EvidenceGainRecord = serde_json::from_str(&payload)
                .map_err(|error| format!("invalid persisted evidence-gain record: {error}"))?;
            if record.record_id != record_id {
                return Err(
                    "persisted evidence-gain identity does not match its database key".into(),
                );
            }
            retained_records.push(record);
        }
    }
    if retained_records.len() > LEARNING_EVIDENCE_GAIN_READ_MAX_ROWS {
        return Err(
            "persisted Learning evidence-gain retention exceeds its configured bound".into(),
        );
    }
    let retention_overflowed = transaction
        .query_row(
            "SELECT value FROM learning_config WHERE key='evidence_gain_records_overflowed'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|error| error.to_string())?
        .unwrap_or_default()
        != 0;
    let latest_persisted_event_ms = retained_records
        .iter()
        .map(|record| record.observed_at_ms)
        .max();
    let response =
        evidence_gains_response(retained_records, &query, retention_overflowed, now_ms());
    transaction
        .commit()
        .map_err(|error| format!("could not finish Learning read snapshot: {error}"))?;
    let mut value = serde_json::to_value(response).map_err(|error| error.to_string())?;
    value["provenance"] = serde_json::json!({
        "source":"learning_evidence_gain_records",
        "databaseMode":"read_only",
        "retrievedAtMs":now_ms(),
        "latestPersistedWindowEventAtMs":latest_persisted_event_ms,
        "windowStartMs":query.since_ms,
        "retentionCap":LEARNING_EVIDENCE_GAIN_READ_MAX_ROWS,
        "queryTimeoutMs":3000,
        "payloadBudgetBytes":LEARNING_EVIDENCE_GAIN_READ_MAX_BYTES,
        "queryMode":if index_exists {"indexed"} else {"legacy_bounded_scan"}
    });
    Ok(value)
}

#[cfg(test)]
mod evidence_gain_api_tests {
    use super::*;

    fn record(
        record_id: &str,
        observed_at_ms: u64,
        before: Option<f64>,
        after: Option<f64>,
        new_coverage: bool,
        cost_status: &str,
        reconciliation_status: &str,
        eligibility_status: &str,
    ) -> EvidenceGainRecord {
        let accepted = eligibility_status == "accepted";
        let source_event_id = format!("source-{record_id}");
        let trade_id = format!("trade-{record_id}");
        let episode_id = format!("episode-{record_id}");
        EvidenceGainRecord {
            schema_version: if accepted { 3 } else { 2 },
            record_id: record_id.to_owned(),
            outcome_event_id: format!("event-{record_id}"),
            coverage_event_id: Some(format!("scout-{record_id}")),
            coverage_source_event_id: Some(source_event_id.clone()),
            coverage_profile_id: Some("profile-1".to_owned()),
            coverage_source_profile_id: Some("profile-1".to_owned()),
            coverage_source_profile_version: Some(1),
            coverage_attempt_started_at_ms: Some(observed_at_ms - 1),
            coverage_observed_at_ms: Some(observed_at_ms),
            reconciliation_event_id: accepted.then(|| format!("closed-{record_id}")),
            reconciliation_source_event_id: accepted.then(|| {
                strategy::LiveStrategyEventIdentity::from_source_event_id(&source_event_id).event_id
            }),
            reconciliation_profile_id: accepted.then(|| "profile-1".to_owned()),
            reconciliation_opportunity_id: accepted.then(|| format!("opportunity-{record_id}")),
            reconciliation_observed_at_ms: accepted.then_some(observed_at_ms + 1),
            reconciliation_match_ledger_epoch: accepted.then(|| "match-epoch".to_owned()),
            reconciliation_financial_evidence_epoch: accepted.then(|| "financial-epoch".to_owned()),
            reconciliation_observed_max_cursor: accepted.then_some(10),
            coverage_blocked_reasons: vec![],
            reconciliation_blocked_reasons: vec![],
            source_event_id: Some(source_event_id),
            trade_id: accepted.then_some(trade_id),
            episode_id: Some(episode_id),
            profile_id: Some("profile-1".to_owned()),
            profile_hash: Some("hash-1".to_owned()),
            profile_version: Some(1),
            execution_mode: Some("paper".to_owned()),
            evidence_cohort_id: Some("BTC-USDT|live-momentum|profile:profile-1".to_owned()),
            evidence_request_id: Some("request-1".to_owned()),
            evidence_request_attempt: Some(1),
            observed_at_ms,
            coverage_before_status: "stale".to_owned(),
            coverage_after_status: "fresh".to_owned(),
            sample_count_before: Some(4),
            sample_count_after: Some(5),
            effective_sample_size_before: before,
            effective_sample_size_after: after,
            last_sample_before_ms: Some(observed_at_ms.saturating_sub(100)),
            last_sample_after_ms: Some(observed_at_ms),
            new_coverage_observed: new_coverage,
            request_closed_at_ms: None,
            cost_status: cost_status.to_owned(),
            reconciliation_status: reconciliation_status.to_owned(),
            eligibility_status: eligibility_status.to_owned(),
            blocked_reasons: if accepted {
                Vec::new()
            } else {
                vec!["reconciliation_unknown".to_owned()]
            },
        }
    }

    fn service(records: Vec<EvidenceGainRecord>, retention_overflowed: bool) -> ServiceState {
        let mut state = LearningState::default();
        state.evidence_gain_records_overflowed = retention_overflowed;
        for record in records {
            state
                .evidence_gain_records
                .insert(record.record_id.clone(), record);
        }
        ServiceState {
            state: Arc::new(Mutex::new(state)),
            path: PathBuf::new(),
            state_updates: Arc::new(tokio::sync::Notify::new()),
        }
    }

    #[tokio::test]
    async fn read_api_paginates_stably_and_separates_observed_from_accepted_effective_gain() {
        let service = service(
            vec![
                record(
                    "a",
                    100,
                    Some(0.4),
                    Some(1.1),
                    true,
                    "complete",
                    "unknown",
                    "blocked",
                ),
                record(
                    "b",
                    100,
                    Some(0.8),
                    Some(1.2),
                    true,
                    "complete",
                    "reconciled",
                    "accepted",
                ),
                record("c", 90, None, None, false, "unknown", "unknown", "blocked"),
                record(
                    "older",
                    80,
                    Some(1.0),
                    Some(5.0),
                    true,
                    "complete",
                    "reconciled",
                    "accepted",
                ),
            ],
            true,
        );
        let first = get_evidence_gains(
            State(service.clone()),
            Query(EvidenceGainPageQuery {
                since_ms: Some(90),
                limit: Some(2),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(first.schema_version, 1);
        assert_eq!(first.total_count, 3);
        assert_eq!(first.returned_count, 2);
        assert_eq!(first.omitted_count, 1);
        assert!(first.retention_overflowed);
        assert_eq!(first.summary_record_count, 3);
        assert!(!first.retained_window_summary_complete);
        assert_eq!(first.retained_window_summary_status, "retention_overflowed");
        assert!(
            first
                .retained_window_summary_scope
                .contains("independent of page cursor")
        );
        assert_eq!(first.retention_limit, MAX_EVIDENCE_GAIN_RECORDS);
        assert_eq!(first.records[0].record_id, "b");
        assert_eq!(first.records[1].record_id, "a");
        assert_eq!(first.next_before_observed_at_ms, Some(100));
        assert_eq!(first.next_before_record_id.as_deref(), Some("a"));
        assert_eq!(first.summary.observed_fresh_coverage_transitions, 2);
        assert_eq!(first.summary.effective_sample_delta_known_records, 2);
        assert_eq!(
            first
                .summary
                .observed_positive_effective_sample_gain_records,
            2
        );
        assert!(
            (first
                .summary
                .observed_positive_effective_sample_delta
                .unwrap()
                - 1.1)
                .abs()
                < 1e-9
        );
        assert_eq!(first.summary.independently_accepted_gain_records, 1);
        assert!(
            (first
                .summary
                .independently_accepted_effective_sample_delta
                .unwrap()
                - 0.4)
                .abs()
                < 1e-9
        );
        assert_eq!(first.summary.blocked_or_unreconciled_records, 1);
        assert_eq!(
            first
                .retained_window_summary
                .observed_fresh_coverage_transitions,
            2
        );
        assert_eq!(
            first
                .retained_window_summary
                .blocked_or_unreconciled_records,
            2
        );
        assert_eq!(
            first
                .retained_window_summary
                .independently_accepted_gain_records,
            1
        );

        let second = get_evidence_gains(
            State(service.clone()),
            Query(EvidenceGainPageQuery {
                since_ms: Some(90),
                before_observed_at_ms: Some(100),
                before_record_id: Some("a".to_owned()),
                ..Default::default()
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(second.total_count, 1);
        assert_eq!(second.records[0].record_id, "c");
        assert_eq!(second.summary_record_count, 3);
        assert_eq!(
            second
                .retained_window_summary
                .observed_fresh_coverage_transitions,
            2
        );
        assert_eq!(
            second
                .retained_window_summary
                .blocked_or_unreconciled_records,
            2
        );
        assert!(!second.retained_window_summary_complete);
        assert_eq!(second.summary.effective_sample_delta_known_records, 0);
        assert_eq!(
            second.summary.observed_positive_effective_sample_delta,
            None
        );
        assert_eq!(second.summary.independently_accepted_gain_records, 0);
        assert_eq!(second.next_before_record_id, None);

        let invalid_cursor = get_evidence_gains(
            State(service),
            Query(EvidenceGainPageQuery {
                before_record_id: Some("a".to_owned()),
                ..Default::default()
            }),
        )
        .await;
        assert!(matches!(invalid_cursor, Err(StatusCode::BAD_REQUEST)));
    }

    #[tokio::test]
    async fn retained_window_evidence_gain_summary_is_complete_without_retention_overflow() {
        let service = service(
            vec![record(
                "accepted",
                100,
                Some(0.8),
                Some(1.2),
                true,
                "complete",
                "reconciled",
                "accepted",
            )],
            false,
        );
        let response = get_evidence_gains(State(service), Query(EvidenceGainPageQuery::default()))
            .await
            .unwrap()
            .0;

        assert_eq!(response.summary_record_count, 1);
        assert!(response.retained_window_summary_complete);
        assert_eq!(response.retained_window_summary_status, "complete");
        assert!(
            response
                .retained_window_summary_scope
                .contains("not all ScoutOutcome events")
        );
        assert_eq!(
            response
                .retained_window_summary
                .independently_accepted_gain_records,
            1
        );
        assert!(!response.retention_overflowed);
    }

    #[tokio::test]
    async fn legacy_accepted_shaped_record_is_reblocked_in_detail_and_excluded_from_summaries() {
        let mut serialized = serde_json::to_value(record(
            "legacy-accepted",
            100,
            Some(0.8),
            Some(1.2),
            true,
            "complete",
            "reconciled",
            "accepted",
        ))
        .unwrap();
        serialized["schema_version"] = serde_json::json!(2);
        for field in [
            "coverage_event_id",
            "coverage_source_event_id",
            "coverage_profile_id",
            "coverage_source_profile_id",
            "coverage_source_profile_version",
            "coverage_attempt_started_at_ms",
            "coverage_observed_at_ms",
            "reconciliation_event_id",
            "reconciliation_source_event_id",
            "reconciliation_profile_id",
            "reconciliation_opportunity_id",
            "reconciliation_observed_at_ms",
            "reconciliation_match_ledger_epoch",
            "reconciliation_financial_evidence_epoch",
            "reconciliation_observed_max_cursor",
            "coverage_blocked_reasons",
            "reconciliation_blocked_reasons",
        ] {
            serialized.as_object_mut().unwrap().remove(field);
        }
        let legacy: EvidenceGainRecord = serde_json::from_value(serialized).unwrap();
        assert_eq!(legacy.schema_version, 2);
        assert_eq!(legacy.eligibility_status, "accepted");

        let service = service(vec![legacy], false);
        let response = get_evidence_gains(
            State(service.clone()),
            Query(EvidenceGainPageQuery::default()),
        )
        .await
        .unwrap()
        .0;

        assert_eq!(response.total_count, 1, "legacy history remains retained");
        assert_eq!(response.records.len(), 1);
        assert_eq!(response.records[0].eligibility_status, "blocked");
        assert!(
            response.records[0]
                .blocked_reasons
                .contains(&"legacy_unlinked_accepted_record".to_owned())
        );
        assert_eq!(response.summary.independently_accepted_gain_records, 0);
        assert_eq!(
            response
                .retained_window_summary
                .independently_accepted_gain_records,
            0
        );
        assert_eq!(response.summary.blocked_or_unreconciled_records, 1);
        let state = service.state.lock().await;
        assert_eq!(
            state.evidence_gain_records["legacy-accepted"].eligibility_status, "accepted",
            "projection must preserve the original retained row"
        );
    }

    #[test]
    fn persisted_read_is_bounded_read_only_and_keeps_stable_cursor_semantics() {
        let path = std::env::temp_dir().join(format!(
            "learning-evidence-read-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let connection = open_state_db(&path).unwrap();
        ensure_evidence_gain_read_index(&path).unwrap();
        let older = record(
            "older",
            100,
            Some(0.4),
            Some(0.8),
            true,
            "complete",
            "unknown",
            "blocked",
        );
        let newer = record(
            "newer",
            200,
            Some(0.8),
            Some(1.2),
            true,
            "complete",
            "reconciled",
            "accepted",
        );
        for value in [&older, &newer] {
            connection
                .execute(
                    "INSERT INTO learning_evidence_gain_records(id,payload) VALUES(?1,?2)",
                    rusqlite::params![value.record_id, serde_json::to_string(value).unwrap()],
                )
                .unwrap();
        }
        connection
            .execute(
                "INSERT INTO learning_config(key,value) VALUES('evidence_gain_records_overflowed',0)",
                [],
            )
            .unwrap();
        drop(connection);

        let first = read_persisted_evidence_gains(
            &path,
            EvidenceGainPageQuery {
                limit: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(first["records"][0]["record_id"], "newer");
        assert_eq!(first["total_count"], 2);
        assert_eq!(first["summary_record_count"], 2);
        assert_eq!(first["next_before_observed_at_ms"], 200);
        assert_eq!(first["next_before_record_id"], "newer");
        assert_eq!(
            first["retained_window_summary"]["independently_accepted_gain_records"],
            1
        );
        assert_eq!(first["provenance"]["databaseMode"], "read_only");

        let second = read_persisted_evidence_gains(
            &path,
            EvidenceGainPageQuery {
                limit: Some(1),
                before_observed_at_ms: Some(200),
                before_record_id: Some("newer".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(second["records"][0]["record_id"], "older");
        assert_eq!(second["next_before_record_id"], serde_json::Value::Null);

        assert!(
            read_persisted_evidence_gains(
                &path,
                EvidenceGainPageQuery {
                    before_record_id: Some("newer".into()),
                    ..Default::default()
                },
            )
            .is_err()
        );
        let connection = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT COUNT(*) FROM learning_evidence_gain_records",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            2
        );
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn persisted_read_can_access_legacy_database_when_learning_is_stopped() {
        let path = std::env::temp_dir().join(format!(
            "learning-evidence-legacy-read-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE learning_evidence_gain_records(id TEXT PRIMARY KEY,payload TEXT NOT NULL);
                 CREATE TABLE learning_config(key TEXT PRIMARY KEY,value INTEGER NOT NULL);",
            )
            .unwrap();
        drop(connection);

        let response =
            read_persisted_evidence_gains(&path, EvidenceGainPageQuery::default()).unwrap();
        assert_eq!(response["total_count"], 0);
        assert_eq!(response["provenance"]["queryMode"], "legacy_bounded_scan");
        assert_eq!(response["provenance"]["databaseMode"], "read_only");
        std::fs::remove_file(path).unwrap();
    }
}

async fn get_strategy_replay(
    State(service): State<ServiceState>,
    AxumPath(event_id): AxumPath<String>,
) -> Result<Json<StrategyReplayJob>, StatusCode> {
    service
        .state
        .lock()
        .await
        .strategy_replay_jobs
        .get(&event_id)
        .cloned()
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn retry_strategy_replay(
    State(service): State<ServiceState>,
    AxumPath(event_id): AxumPath<String>,
) -> Result<Json<StrategyReplayJob>, (StatusCode, String)> {
    let mut state = service.state.lock().await;
    let job = state.strategy_replay_jobs.get_mut(&event_id).ok_or((
        StatusCode::NOT_FOUND,
        "strategy replay job not found".into(),
    ))?;
    if job.status != StrategyReplayStatus::Failed || job.attempts >= 5 {
        return Err((
            StatusCode::CONFLICT,
            "only failed jobs with fewer than five attempts can be retried".into(),
        ));
    }
    job.status = StrategyReplayStatus::Pending;
    job.reason = None;
    job.updated_at_ms = now_ms();
    let result = job.clone();
    persist(&service.path, &state)?;
    Ok(Json(result))
}

fn load_state(path: &Path) -> Result<LearningState, String> {
    use rusqlite::OptionalExtension;

    let connection = open_state_db(path)?;
    if let Some(accepted_events) = connection
        .query_row(
            "SELECT accepted_events FROM learning_metadata WHERE id = 1",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|error| format!("could not read learning metadata: {error}"))?
    {
        let mut state = LearningState {
            accepted_events: accepted_events.max(0) as u64,
            ..LearningState::default()
        };
        //TODO we need to remove direct DB queries in the code. Should be behind a set of helper functions. Dont like it in the code like this
        state.minimum_live_scout_parameter_samples = connection.query_row(
            "SELECT value FROM learning_config WHERE key = 'minimum_live_scout_parameter_samples'",
            [], |row| row.get::<_, i64>(0),
        ).optional().map_err(|error| format!("could not read learning configuration: {error}"))?
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| {
                (MINIMUM_SCOUT_PARAMETER_SAMPLES..=MAXIMUM_SCOUT_PARAMETER_SAMPLES)
                    .contains(value)
            })
            .unwrap_or_else(default_live_scout_parameter_samples);
        state.outcome_history_truncated = connection
            .query_row(
                "SELECT value FROM learning_config WHERE key = 'outcome_history_truncated'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| format!("could not read Learning retention marker: {error}"))?
            .unwrap_or_default()
            != 0;
        state.seen_event_ids_overflowed = connection
            .query_row(
                "SELECT value FROM learning_config WHERE key = 'seen_event_ids_overflowed'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| format!("could not read Learning event-ID retention marker: {error}"))?
            .unwrap_or_default()
            != 0;
        state.seen_execution_event_ids_overflowed = connection
            .query_row(
                "SELECT value FROM learning_config WHERE key = 'seen_execution_event_ids_overflowed'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| format!("could not read Learning execution event-ID retention marker: {error}"))?
            .unwrap_or_default()
            != 0;
        state.evidence_gain_records_overflowed = connection
            .query_row(
                "SELECT value FROM learning_config WHERE key = 'evidence_gain_records_overflowed'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| {
                format!("could not read Learning evidence-gain overflow marker: {error}")
            })?
            .unwrap_or_default()
            != 0;
        let read_ingress_counter = |key: &str| -> Result<u64, String> {
            connection
                .query_row(
                    "SELECT value FROM learning_config WHERE key = ?1",
                    [key],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(|error| format!("could not read Scout feedback ingress counter: {error}"))
                .map(|value| value.unwrap_or_default().max(0) as u64)
        };
        let coverage_started_at_ms =
            read_ingress_counter("scout_feedback_ingress_coverage_started_at_ms")?;
        state.scout_feedback_ingress = ScoutFeedbackIngressCounts {
            accepted_unique_events: read_ingress_counter("scout_feedback_accepted_unique_events")?,
            rejected_validation_attempts: read_ingress_counter(
                "scout_feedback_rejected_validation_attempts",
            )?,
            rejected_bad_request_attempts: read_ingress_counter(
                "scout_feedback_rejected_bad_request_attempts",
            )?,
            rejected_payload_too_large_attempts: read_ingress_counter(
                "scout_feedback_rejected_payload_too_large_attempts",
            )?,
            rejected_unprocessable_attempts: read_ingress_counter(
                "scout_feedback_rejected_unprocessable_attempts",
            )?,
            coverage_started_at_ms: (coverage_started_at_ms > 0).then_some(coverage_started_at_ms),
        };
        let active_profile_rows: i64 = connection
            .query_row("SELECT COUNT(*) FROM learning_active_profiles", [], |row| {
                row.get(0)
            })
            .map_err(|error| format!("could not count Learning active profiles: {error}"))?;
        if active_profile_rows as usize > retention::MAX_ACTIVE_PROFILES {
            return Err(format!(
                "Learning database has {active_profile_rows} active profiles; in-memory limit is {}",
                retention::MAX_ACTIVE_PROFILES
            ));
        }
        load_map(
            &connection,
            "learning_active_profiles",
            &mut state.active_profiles,
        )?;
        load_recent_map(
            &connection,
            "learning_context_stats",
            retention::MAX_CONTEXT_STATS,
            &mut state.context_learning,
        )?;
        load_recent_map(
            &connection,
            "learning_execution_stats",
            retention::MAX_EXECUTION_STATS,
            &mut state.execution_learning,
        )?;
        load_map(
            &connection,
            "learning_execution_outcome_cohorts",
            &mut state.execution_outcome_cohorts,
        )?;
        state.execution_outcome_cohorts_overflowed |= connection
            .query_row(
                "SELECT value FROM learning_config WHERE key = 'execution_outcome_cohorts_overflowed'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| format!("could not read execution-outcome cohort overflow flag: {error}"))?
            .unwrap_or_default()
            != 0;
        state.threshold_samples =
            load_recent_rows(&connection, "learning_threshold_samples", 100_000)?;
        state.seen_event_ids = load_ids(&connection, "learning_seen_event_ids")?;
        state.seen_execution_event_ids =
            load_ids(&connection, "learning_seen_execution_event_ids")?;
        state.seen_event_ids_overflowed |= connection
            .query_row("SELECT COUNT(*) FROM learning_seen_event_ids", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|error| format!("could not count Learning feedback IDs: {error}"))?
            as usize
            > 100_000;
        state.seen_execution_event_ids_overflowed |= connection
            .query_row(
                "SELECT COUNT(*) FROM learning_seen_execution_event_ids",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| format!("could not count Learning execution IDs: {error}"))?
            as usize
            > 100_000;
        load_recent_map(
            &connection,
            "learning_exit_timing_observations",
            10_000,
            &mut state.exit_timing_observations,
        )?;
        load_map(
            &connection,
            "learning_strategy_replay_jobs",
            &mut state.strategy_replay_jobs,
        )?;
        load_map(
            &connection,
            "learning_scout_replay_runs",
            &mut state.scout_replay_runs,
        )?;
        load_map(
            &connection,
            "learning_evidence_requests",
            &mut state.evidence_requests,
        )?;
        load_recent_map(
            &connection,
            "learning_evidence_gain_records",
            MAX_EVIDENCE_GAIN_RECORDS,
            &mut state.evidence_gain_records,
        )?;
        backfill_variant_recency(&connection)?;
        let mut variant_history_truncated = false;
        for id in state.active_profiles.values().map(variant_key) {
            variant_history_truncated |=
                load_one_variant_entry(&connection, &id, &mut state.variants)?;
        }
        variant_history_truncated |= load_recent_variants(
            &connection,
            retention::MAX_VARIANTS_IN_MEMORY,
            &mut state.variants,
        )?;
        variant_history_truncated |= retention::compact_variants(&mut state);
        let database_variant_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM learning_variants", [], |row| {
                row.get(0)
            })
            .map_err(|error| format!("could not count Learning variants: {error}"))?;
        state.outcome_history_truncated |=
            variant_history_truncated || database_variant_count as usize > state.variants.len();
        // Compact legacy high-volume outcome histories before they become the
        // live working set. Replay jobs and idempotency keys are intentionally
        // retained unchanged because they are durable workflow state.
        for variant in state.variants.values_mut() {
            state.outcome_history_truncated |=
                retention::compact_variant_outcomes(variant, now_ms());
        }
        return Ok(state);
    }
    Ok(LearningState::default())
}

fn load_map<T: for<'de> Deserialize<'de>>(
    connection: &rusqlite::Connection,
    table: &str,
    target: &mut BTreeMap<String, T>,
) -> Result<(), String> {
    let mut statement = connection
        .prepare(&format!("SELECT id, payload FROM {table}"))
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| error.to_string())?;
    for row in rows {
        let (id, payload) = row.map_err(|error| error.to_string())?;
        target.insert(
            id,
            serde_json::from_str(&payload).map_err(|error| error.to_string())?,
        );
    }
    Ok(())
}

fn load_ids(connection: &rusqlite::Connection, table: &str) -> Result<BTreeSet<String>, String> {
    let mut statement = connection
        .prepare(&format!(
            "SELECT id FROM {table} ORDER BY rowid DESC LIMIT 100000"
        ))
        .map_err(|error| error.to_string())?;
    statement
        .query_map([], |row| row.get(0))
        .map_err(|error| error.to_string())?
        .map(|row| row.map_err(|error| error.to_string()))
        .collect()
}

fn persist_scout_feedback_ingress_config(
    connection: &rusqlite::Connection,
    counts: &ScoutFeedbackIngressCounts,
) -> rusqlite::Result<()> {
    const VALUES: [(&str, fn(&ScoutFeedbackIngressCounts) -> u64); 5] = [
        ("scout_feedback_accepted_unique_events", |counts| {
            counts.accepted_unique_events
        }),
        ("scout_feedback_rejected_validation_attempts", |counts| {
            counts.rejected_validation_attempts
        }),
        ("scout_feedback_rejected_bad_request_attempts", |counts| {
            counts.rejected_bad_request_attempts
        }),
        (
            "scout_feedback_rejected_payload_too_large_attempts",
            |counts| counts.rejected_payload_too_large_attempts,
        ),
        ("scout_feedback_rejected_unprocessable_attempts", |counts| {
            counts.rejected_unprocessable_attempts
        }),
    ];
    for (key, value) in VALUES {
        connection.execute(
            "INSERT INTO learning_config (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value
             WHERE value != excluded.value",
            rusqlite::params![key, value(counts).min(i64::MAX as u64) as i64],
        )?;
    }
    connection.execute(
        "INSERT INTO learning_config (key, value) VALUES ('scout_feedback_ingress_coverage_started_at_ms', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value
         WHERE value != excluded.value",
        [counts
            .coverage_started_at_ms
            .unwrap_or_default()
            .min(i64::MAX as u64) as i64],
    )?;
    Ok(())
}

fn persist_scout_feedback_ingress_counts(
    path: &Path,
    counts: &ScoutFeedbackIngressCounts,
) -> Result<(), String> {
    let connection = open_state_db(path)?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    persist_scout_feedback_ingress_config(&transaction, counts)
        .map_err(|error| error.to_string())?;
    transaction.commit().map_err(|error| error.to_string())
}

pub(crate) fn persist_normalized(
    connection: &rusqlite::Connection,
    state: &LearningState,
) -> rusqlite::Result<()> {
    persist_normalized_with_variant_recency(connection, state, None)
}

pub(crate) fn persist_normalized_with_variant_recency(
    connection: &rusqlite::Connection,
    state: &LearningState,
    recently_observed_variant_id: Option<&str>,
) -> rusqlite::Result<()> {
    let transaction = connection.unchecked_transaction()?;
    transaction.execute(
        "INSERT INTO learning_metadata (id, accepted_events) VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET accepted_events = excluded.accepted_events
         WHERE accepted_events != excluded.accepted_events",
        [state.accepted_events.min(i64::MAX as u64) as i64],
    )?;
    transaction.execute(
        "INSERT INTO learning_config (key, value) VALUES ('minimum_live_scout_parameter_samples', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [state.minimum_live_scout_parameter_samples as i64],
    )?;
    transaction.execute(
        "INSERT INTO learning_config (key, value) VALUES ('outcome_history_truncated', ?1)
         ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
        [if state.outcome_history_truncated {
            1_i64
        } else {
            0_i64
        }],
    )?;
    transaction.execute(
        "INSERT INTO learning_config (key, value) VALUES ('seen_event_ids_overflowed', ?1)
         ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
        [if state.seen_event_ids_overflowed {
            1_i64
        } else {
            0_i64
        }],
    )?;
    transaction.execute(
        "INSERT INTO learning_config (key, value) VALUES ('seen_execution_event_ids_overflowed', ?1)
         ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
        [if state.seen_execution_event_ids_overflowed { 1_i64 } else { 0_i64 }],
    )?;
    transaction.execute(
        "INSERT INTO learning_config (key, value) VALUES ('execution_outcome_cohorts_overflowed', ?1)
         ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
        [if state.execution_outcome_cohorts_overflowed {
            1_i64
        } else {
            0_i64
        }],
    )?;
    transaction.execute(
        "INSERT INTO learning_config (key, value) VALUES ('evidence_gain_records_overflowed', ?1)
         ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
        [if state.evidence_gain_records_overflowed {
            1_i64
        } else {
            0_i64
        }],
    )?;
    persist_scout_feedback_ingress_config(&transaction, &state.scout_feedback_ingress)?;
    write_map_preserving_history(&transaction, "learning_variants", &state.variants)?;
    if let Some(variant_id) = recently_observed_variant_id {
        let last_seen_ms = now_ms() as i64;
        let mut statement = transaction.prepare_cached(
            "INSERT INTO learning_variant_recency (id, last_seen_ms) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET last_seen_ms = MAX(last_seen_ms, excluded.last_seen_ms)",
        )?;
        statement.execute(rusqlite::params![variant_id, last_seen_ms])?;
    }
    write_map(
        &transaction,
        "learning_active_profiles",
        &state.active_profiles,
    )?;
    write_map_preserving_history(
        &transaction,
        "learning_context_stats",
        &state.context_learning,
    )?;
    write_map_preserving_history(
        &transaction,
        "learning_execution_stats",
        &state.execution_learning,
    )?;
    write_map_preserving_history(
        &transaction,
        "learning_execution_outcome_cohorts",
        &state.execution_outcome_cohorts,
    )?;
    {
        let rows = state
            .threshold_samples
            .iter()
            .enumerate()
            .map(|(id, value)| (id as i64, value))
            .collect::<Vec<_>>();
        sync_rows(&transaction, "learning_threshold_samples", &rows)?;
    }
    sync_ids_preserving_history(
        &transaction,
        "learning_seen_event_ids",
        &state.seen_event_ids,
    )?;
    write_map_preserving_history(
        &transaction,
        "learning_exit_timing_observations",
        &state.exit_timing_observations,
    )?;
    write_map(
        &transaction,
        "learning_strategy_replay_jobs",
        &state.strategy_replay_jobs,
    )?;
    write_map(
        &transaction,
        "learning_scout_replay_runs",
        &state.scout_replay_runs,
    )?;
    write_map(
        &transaction,
        "learning_evidence_requests",
        &state.evidence_requests,
    )?;
    write_map(
        &transaction,
        "learning_evidence_gain_records",
        &state.evidence_gain_records,
    )?;
    sync_ids_preserving_history(
        &transaction,
        "learning_seen_execution_event_ids",
        &state.seen_execution_event_ids,
    )?;
    transaction.commit()
}

fn persist_scout_outcome_delta(
    path: &Path,
    state: &LearningState,
    event: &FeedbackEvent,
) -> Result<(), (StatusCode, String)> {
    let FeedbackEvent::ScoutOutcome {
        event_id,
        symbol,
        strategy,
        profile_id,
        parameters,
        ..
    } = event
    else {
        return Err((
            StatusCode::BAD_REQUEST,
            "incremental persistence requires a ScoutOutcome".into(),
        ));
    };
    let profile = StrategyProfile {
        profile_id: profile_id.clone(),
        version: 0,
        symbol: symbol.clone(),
        strategy: strategy.clone(),
        parameters: parameters.clone(),
        learning_samples: 0,
        positive_samples: 0,
        realized_pnl: 0.0,
    };
    let variant_id = variant_key(&profile);
    let variant = state.variants.get(&variant_id).ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Scout feedback variant {variant_id} is missing from Learning state"),
        )
    })?;

    let connection =
        open_state_db(path).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    transaction
        .execute(
            "INSERT INTO learning_metadata (id, accepted_events) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET accepted_events = excluded.accepted_events
             WHERE accepted_events != excluded.accepted_events",
            [state.accepted_events.min(i64::MAX as u64) as i64],
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if state.outcome_history_truncated {
        transaction
            .execute(
                "INSERT INTO learning_config (key, value) VALUES ('outcome_history_truncated', 1)
                 ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
                [],
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    if state.seen_event_ids_overflowed {
        transaction
            .execute(
                "INSERT INTO learning_config (key, value) VALUES ('seen_event_ids_overflowed', 1)
                 ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
                [],
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }

    write_map_preserving_history(
        &transaction,
        "learning_variants",
        &BTreeMap::from([(variant_id.clone(), variant.clone())]),
    )
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    transaction
        .execute(
            "INSERT INTO learning_variant_recency (id, last_seen_ms) VALUES (?1, ?2)
             ON CONFLICT(id) DO UPDATE SET last_seen_ms = MAX(last_seen_ms, excluded.last_seen_ms)",
            rusqlite::params![variant_id, now_ms() as i64],
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;

    let active_profile_key = key(symbol, strategy);
    if let Some(active_profile) = state.active_profiles.get(&active_profile_key) {
        write_map_preserving_history(
            &transaction,
            "learning_active_profiles",
            &BTreeMap::from([(active_profile_key, active_profile.clone())]),
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    if let Some(context_key) = event_context(event) {
        if let Some(context_stat) = state.context_learning.get(&context_key) {
            write_map_preserving_history(
                &transaction,
                "learning_context_stats",
                &BTreeMap::from([(context_key, context_stat.clone())]),
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        }
    }
    transaction
        .execute(
            "INSERT OR IGNORE INTO learning_seen_event_ids (id) VALUES (?1)",
            [event_id],
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    persist_scout_feedback_ingress_config(&transaction, &state.scout_feedback_ingress)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    transaction
        .commit()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if let Some(updates) = &state.state_updates {
        updates.notify_one();
    }
    Ok(())
}

fn write_map<T: Serialize>(
    connection: &rusqlite::Connection,
    table: &str,
    values: &BTreeMap<String, T>,
) -> rusqlite::Result<()> {
    let mut statement = connection.prepare_cached(&format!(
        "INSERT INTO {table} (id, payload) VALUES (?1, ?2)
         ON CONFLICT(id) DO UPDATE SET payload = excluded.payload
         WHERE payload != excluded.payload"
    ))?;
    for (id, value) in values {
        statement.execute(rusqlite::params![
            id,
            serde_json::to_string(value)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?
        ])?;
    }
    drop(statement);
    let existing = {
        let mut statement = connection.prepare_cached(&format!("SELECT id FROM {table}"))?;
        statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut delete = connection.prepare_cached(&format!("DELETE FROM {table} WHERE id = ?1"))?;
    for id in existing {
        if !values.contains_key(&id) {
            delete.execute([id])?;
        }
    }
    Ok(())
}

fn write_map_preserving_history<T: Serialize>(
    connection: &rusqlite::Connection,
    table: &str,
    values: &BTreeMap<String, T>,
) -> rusqlite::Result<()> {
    let mut statement = connection.prepare_cached(&format!(
        "INSERT INTO {table} (id, payload) VALUES (?1, ?2)
         ON CONFLICT(id) DO UPDATE SET payload = excluded.payload
         WHERE payload != excluded.payload"
    ))?;
    for (id, value) in values {
        statement.execute(rusqlite::params![
            id,
            serde_json::to_string(value).unwrap_or_default()
        ])?;
    }
    Ok(())
}

fn sync_rows<T: Serialize>(
    connection: &rusqlite::Connection,
    table: &str,
    values: &[(i64, &T)],
) -> rusqlite::Result<()> {
    let mut statement = connection.prepare_cached(&format!(
        "INSERT INTO {table} (id, payload) VALUES (?1, ?2)
         ON CONFLICT(id) DO UPDATE SET payload = excluded.payload
         WHERE payload != excluded.payload"
    ))?;
    for (id, value) in values {
        statement.execute(rusqlite::params![
            id,
            serde_json::to_string(value)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?
        ])?;
    }
    drop(statement);
    let expected_len = values.len() as i64;
    connection.execute(
        &format!("DELETE FROM {table} WHERE id >= ?1"),
        [expected_len],
    )?;
    Ok(())
}

fn sync_ids_preserving_history(
    connection: &rusqlite::Connection,
    table: &str,
    values: &BTreeSet<String>,
) -> rusqlite::Result<()> {
    let mut statement =
        connection.prepare_cached(&format!("INSERT OR IGNORE INTO {table} (id) VALUES (?1)"))?;
    for id in values {
        statement.execute([id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[test]
    fn variant_loader_hydrates_only_recent_sqlite_rows() {
        let path = std::env::temp_dir().join(format!(
            "learning-recent-variant-loader-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let connection = open_state_db(&path).unwrap();
        for index in 0..3 {
            let profile = StrategyProfile {
                profile_id: format!("profile-{index}"),
                version: 0,
                symbol: "BTC-USDT".into(),
                strategy: "live-example".into(),
                parameters: BTreeMap::from([("x".into(), index as f64)]),
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            };
            let id = variant_key(&profile);
            let variant = RegisteredProfile {
                profile,
                specs: Vec::new(),
                samples: 0,
                positive: 0,
                realized_pnl: 0.0,
                outcomes: Vec::new(),
            };
            connection
                .execute(
                    "INSERT INTO learning_variants (id, payload) VALUES (?1, ?2)",
                    rusqlite::params![id, serde_json::to_string(&variant).unwrap()],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO learning_variant_recency (id, last_seen_ms) VALUES (?1, ?2)",
                    rusqlite::params![id, index],
                )
                .unwrap();
        }
        let mut loaded = BTreeMap::new();
        load_recent_variants(&connection, 2, &mut loaded).unwrap();
        let profile_ids = loaded
            .values()
            .map(|variant| variant.profile.profile_id.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(loaded.len(), 2);
        assert!(profile_ids.contains("profile-1"));
        assert!(profile_ids.contains("profile-2"));
        drop(connection);
        let _ = std::fs::remove_file(path);
    }

    async fn json_request(
        app: Router,
        method: &str,
        uri: &str,
        body: Option<Vec<u8>>,
    ) -> axum::response::Response {
        let mut builder = axum::http::Request::builder().method(method).uri(uri);
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        app.oneshot(builder.body(Body::from(body.unwrap_or_default())).unwrap())
            .await
            .unwrap()
    }

    async fn configure_learning_for_test(
        app: &Router,
        observation_only: bool,
        promotion_approval_mode: &str,
    ) {
        let response = json_request(
            app.clone(),
            "PUT",
            "/runtime-control",
            Some(
                serde_json::to_vec(&serde_json::json!({
                    "learning_enabled": true,
                    "observation_only": observation_only,
                    "promotion_approval_mode": promotion_approval_mode,
                }))
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "feedback tests must explicitly configure the test-local Learning runtime"
        );
    }

    #[tokio::test]
    async fn runtime_control_defaults_off_and_persists_manual_observation_policy_and_audit() {
        let path = std::env::temp_dir().join(format!(
            "learning-runtime-control-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let app = router(path.clone()).unwrap();
        let default = json_request(app.clone(), "GET", "/runtime-control", None).await;
        assert_eq!(default.status(), StatusCode::OK);
        let default_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(default.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(default_body["learning_enabled"], false);
        assert_eq!(default_body["promotion_approval_mode"], "manual");

        let request = serde_json::json!({
            "learning_enabled": true,
            "observation_only": true,
            "promotion_approval_mode": "manual"
        });
        let updated = json_request(
            app,
            "PUT",
            "/runtime-control",
            Some(serde_json::to_vec(&request).unwrap()),
        )
        .await;
        assert_eq!(updated.status(), StatusCode::OK);
        let restarted = router(path.clone()).unwrap();
        let current = json_request(restarted, "GET", "/runtime-control", None).await;
        assert_eq!(current.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(current.into_body(), 16 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["learning_enabled"], true);
        assert_eq!(body["observation_only"], true);
        assert_eq!(body["promotion_approval_mode"], "manual");
        assert_eq!(body["generation"], 1);
        assert_eq!(body["audit"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn scout_feedback_ingress_endpoint_counts_durable_unique_accepts_and_validation_rejections()
     {
        let path = std::env::temp_dir().join(format!(
            "learning-scout-ingress-route-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let app = router(path.clone()).unwrap();
        configure_learning_for_test(&app, true, "manual").await;
        let event = FeedbackEvent::ScoutOutcome {
            event_id: "scout-ingress-accepted".into(),
            observed_at_ms: now_ms(),
            source_insight_event_id: None,
            learning_context: Some("scout:v1:long:trend:BTC-USDT:live-momentum:trade".into()),
            market_regime: Some("trend".into()),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            executable_arm_evidence: None,
            profile_id: "ingress-profile".into(),
            parameters: BTreeMap::new(),
            baseline_parameters: BTreeMap::new(),
            comparison: ScoutComparisonMetadata::Independent,
            specs: Vec::new(),
            net_return_percent: 0.1,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let accepted = json_request(
            app.clone(),
            "POST",
            "/feedback",
            Some(serde_json::to_vec(&event).unwrap()),
        )
        .await;
        assert_eq!(accepted.status(), StatusCode::OK);

        let duplicate = json_request(
            app.clone(),
            "POST",
            "/feedback",
            Some(serde_json::to_vec(&event).unwrap()),
        )
        .await;
        assert_eq!(duplicate.status(), StatusCode::OK);
        let duplicate_result: FeedbackResult =
            serde_json::from_slice(&duplicate.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert!(duplicate_result.duplicate);

        let rejected_event = FeedbackEvent::ScoutOutcome {
            event_id: "scout-ingress-rejected".into(),
            observed_at_ms: now_ms(),
            source_insight_event_id: None,
            learning_context: Some("scout:v1:long:trend:BTC-USDT:live-momentum:trade".into()),
            market_regime: Some("trend".into()),
            symbol: "NOT-ALLOWED".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            executable_arm_evidence: None,
            profile_id: "ingress-profile".into(),
            parameters: BTreeMap::new(),
            baseline_parameters: BTreeMap::new(),
            comparison: ScoutComparisonMetadata::Independent,
            specs: Vec::new(),
            net_return_percent: 0.1,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let rejected = json_request(
            app.clone(),
            "POST",
            "/feedback",
            Some(serde_json::to_vec(&rejected_event).unwrap()),
        )
        .await;
        assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let ingress = json_request(app, "GET", "/scout-feedback-ingress", None).await;
        assert_eq!(ingress.status(), StatusCode::OK);
        let counts: serde_json::Value =
            serde_json::from_slice(&ingress.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(counts["coverage_status"], "forward_only");
        assert_eq!(counts["accepted_unique_events"], 1);
        assert_eq!(counts["rejected_validation_attempts"], 1);
        assert_eq!(counts["rejected_unprocessable_attempts"], 1);
        assert_eq!(counts["excludes_pre_handler_rejections"], true);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn exit_timing_persistence_is_idempotent_and_restart_bounded() {
        let path = std::env::temp_dir().join(format!(
            "learning-exit-timing-durable-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let event_id = "exit-timing-durable-retry-event";
        let observation = serde_json::json!({
            "event_id": event_id,
            "observation_revision": 1,
            "horizon_ms": 60 * 60 * 1_000,
            "symbol": "BTC-USDT",
            "strategy": "live-momentum",
            "exit_return_percent": 0.2,
            "post_exit_return_percent": 0.1,
            "missed_return_percent": 0.1,
            "observed_at_ms": now_ms()
        });
        let connection = open_state_db(&path).unwrap();
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER reject_exit_timing_insert BEFORE INSERT ON learning_exit_timing_observations
                 WHEN NEW.id = '{event_id}' BEGIN SELECT RAISE(ABORT, 'injected persistence failure'); END;"
            ))
            .unwrap();
        drop(connection);

        let failed = persist_exit_timing_observation(&path, event_id, &observation);
        assert_eq!(failed.unwrap_err().0, StatusCode::INTERNAL_SERVER_ERROR);
        let connection = open_state_db(&path).unwrap();
        let missing_after_failure = connection
            .query_row(
                "SELECT COUNT(*) FROM learning_exit_timing_observations WHERE id=?1",
                [event_id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(missing_after_failure, 0);
        connection
            .execute_batch("DROP TRIGGER reject_exit_timing_insert")
            .unwrap();

        assert!(!persist_exit_timing_observation(&path, event_id, &observation).unwrap());

        let mut longer_horizon_revision = observation.clone();
        longer_horizon_revision["observation_revision"] = serde_json::json!(2);
        longer_horizon_revision["horizon_ms"] = serde_json::json!(2 * 86_400_000_u64);
        persist_exit_timing_observation_revision(&path, event_id, &longer_horizon_revision, 1)
            .unwrap();
        let connection = open_state_db(&path).unwrap();
        let (row_count, persisted_revision): (i64, i64) = connection
            .query_row(
                "SELECT COUNT(*),MAX(CAST(json_extract(payload,'$.observation_revision') AS INTEGER)) FROM learning_exit_timing_observations WHERE id=?1",
                [event_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            row_count, 1,
            "horizon revisions retain one effective event ID"
        );
        assert_eq!(persisted_revision, 2);

        let old_id = "older-exit-timing-event-outside-working-set";
        let connection = open_state_db(&path).unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        transaction
            .execute(
                "INSERT INTO learning_exit_timing_observations (id, payload) VALUES (?1, ?2)",
                rusqlite::params![
                    old_id,
                    serde_json::to_string(&serde_json::json!({
                        "event_id": old_id,
                        "symbol": "BTC-USDT",
                        "strategy": "live-momentum",
                        "exit_return_percent": 0.0,
                        "post_exit_return_percent": 0.0,
                        "missed_return_percent": 0.0,
                        "observed_at_ms": 1
                    }))
                    .unwrap()
                ],
            )
            .unwrap();
        for index in 2..=10_001 {
            let id = format!("exit-timing-history-{index:05}");
            let payload = serde_json::json!({
                "event_id": id,
                "symbol": "BTC-USDT",
                "strategy": "live-momentum",
                "exit_return_percent": 0.0,
                "post_exit_return_percent": 0.0,
                "missed_return_percent": 0.0,
                "observed_at_ms": index
            });
            transaction
                .execute(
                    "INSERT INTO learning_exit_timing_observations (id, payload) VALUES (?1, ?2)",
                    rusqlite::params![id, serde_json::to_string(&payload).unwrap()],
                )
                .unwrap();
        }
        transaction.commit().unwrap();
        let state = LearningState::default();
        persist_normalized(&connection, &state).unwrap();
        let retained = connection
            .query_row(
                "SELECT COUNT(*) FROM learning_exit_timing_observations WHERE id=?1",
                [old_id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(retained, 1);
        drop(connection);

        let restarted_service = service_state(path.clone()).unwrap();
        assert!(
            !restarted_service
                .state
                .lock()
                .await
                .exit_timing_observations
                .contains_key(old_id)
        );
        let restarted = service_router(restarted_service);
        for duplicate_event in [
            observation.clone(),
            serde_json::json!({
                "event_id":old_id,
                "symbol":"BTC-USDT",
                "strategy":"live-momentum",
                "exit_return_percent":0.0,
                "post_exit_return_percent":0.0,
                "missed_return_percent":0.0,
                "observed_at_ms":1
            }),
        ] {
            let response = json_request(
                restarted.clone(),
                "POST",
                "/exit-timing",
                Some(serde_json::to_vec(&duplicate_event).unwrap()),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let result: serde_json::Value =
                serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert_eq!(result["accepted"], true);
            assert_eq!(result["duplicate"], true);
        }
        drop(restarted);
        assert!(persist_exit_timing_observation(&path, event_id, &observation).unwrap());
        assert!(
            persist_exit_timing_observation(&path, old_id, &serde_json::json!({"event_id":old_id}))
                .unwrap()
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn exit_timing_without_canonical_path_reference_is_not_persisted() {
        let path = std::env::temp_dir().join(format!(
            "learning-exit-timing-missing-path-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let event_id = "exit-timing-missing-path-reference";
        let app = router(path.clone()).unwrap();
        let response = json_request(
            app,
            "POST",
            "/exit-timing",
            Some(
                serde_json::to_vec(&serde_json::json!({
                    "event_id":event_id,
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "exit_return_percent":0.2,
                    "post_exit_return_percent":0.1,
                    "missed_return_percent":0.1
                }))
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let connection = open_state_db(&path).unwrap();
        let persisted = connection
            .query_row(
                "SELECT COUNT(*) FROM learning_exit_timing_observations WHERE id=?1",
                [event_id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(persisted, 0);
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn scout_outcome_delta_is_durable_and_deduplicated_after_restart() {
        let path = std::env::temp_dir().join(format!(
            "learning-scout-delta-restart-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ));
        let event = FeedbackEvent::ScoutOutcome {
            event_id: "scout-delta-restart-event".into(),
            observed_at_ms: now_ms(),
            source_insight_event_id: None,
            learning_context: Some("long:trend:BTC-USDT:live-momentum".into()),
            market_regime: Some("trend".into()),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            executable_arm_evidence: None,
            profile_id: "scout-delta-profile".into(),
            parameters: BTreeMap::from([("threshold".into(), 0.5)]),
            baseline_parameters: BTreeMap::new(),
            comparison: ScoutComparisonMetadata::Independent,
            specs: Vec::new(),
            net_return_percent: -0.25,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };

        let first_app = router(path.clone()).unwrap();
        configure_learning_for_test(&first_app, true, "manual").await;
        let first = json_request(
            first_app,
            "POST",
            "/feedback",
            Some(serde_json::to_vec(&event).unwrap()),
        )
        .await;
        assert_eq!(first.status(), StatusCode::OK);
        let first_result: FeedbackResult =
            serde_json::from_slice(&first.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert!(first_result.accepted);
        assert!(!first_result.duplicate);

        let app_after_restart = router(path.clone()).unwrap();
        let duplicate = json_request(
            app_after_restart,
            "POST",
            "/feedback",
            Some(serde_json::to_vec(&event).unwrap()),
        )
        .await;
        assert_eq!(duplicate.status(), StatusCode::OK);
        let duplicate_result: FeedbackResult =
            serde_json::from_slice(&duplicate.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert!(duplicate_result.accepted);
        assert!(duplicate_result.duplicate);

        let connection = open_state_db(&path).unwrap();
        let accepted_events = connection
            .query_row(
                "SELECT accepted_events FROM learning_metadata WHERE id=1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        let event_rows = connection
            .query_row(
                "SELECT COUNT(*) FROM learning_seen_event_ids WHERE id=?1",
                ["scout-delta-restart-event"],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(accepted_events, 1);
        assert_eq!(event_rows, 1);

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn scout_outcome_delta_updates_large_history_without_losing_unchanged_records() {
        let suffix = format!("{}-{}", std::process::id(), now_ms());
        let delta_path = std::env::temp_dir().join(format!("learning-scout-delta-{suffix}.sqlite"));
        let mut baseline = LearningState {
            accepted_events: 100_000,
            seen_event_ids_overflowed: true,
            ..LearningState::default()
        };
        for index in 0..5_000 {
            let profile = StrategyProfile {
                profile_id: format!("historical-profile-{index}"),
                version: 0,
                symbol: format!("TEST-{index}-USDT"),
                strategy: "live-momentum".into(),
                parameters: BTreeMap::from([("threshold".into(), index as f64)]),
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            };
            let id = variant_key(&profile);
            baseline.variants.insert(
                id,
                RegisteredProfile {
                    profile,
                    specs: Vec::new(),
                    samples: 0,
                    positive: 0,
                    realized_pnl: 0.0,
                    outcomes: Vec::new(),
                },
            );
        }
        baseline.seen_event_ids = (0..100_000)
            .map(|index| format!("historical-event-{index:06}"))
            .collect();

        let context = "long:trend:BTC-USDT:live-momentum".to_owned();
        let profile = StrategyProfile {
            profile_id: "scout-delta-profile".into(),
            version: 0,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([("threshold".into(), 0.5)]),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let variant_id = variant_key(&profile);
        baseline.variants.insert(
            variant_id.clone(),
            RegisteredProfile {
                profile: profile.clone(),
                specs: Vec::new(),
                samples: 0,
                positive: 0,
                realized_pnl: 0.0,
                outcomes: Vec::new(),
            },
        );
        baseline
            .active_profiles
            .insert(key("BTC-USDT", "live-momentum"), profile);

        let event = FeedbackEvent::ScoutOutcome {
            event_id: "scout-delta-large-state-event".into(),
            observed_at_ms: now_ms(),
            source_insight_event_id: Some("insights-event:delta-source".into()),
            learning_context: Some(context.clone()),
            market_regime: Some("trend".into()),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            executable_arm_evidence: None,
            profile_id: "scout-delta-profile".into(),
            parameters: BTreeMap::from([("threshold".into(), 0.5)]),
            baseline_parameters: BTreeMap::new(),
            comparison: ScoutComparisonMetadata::Independent,
            specs: Vec::new(),
            net_return_percent: -0.25,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let mut updated = baseline.clone();
        updated.accepted_events += 1;
        updated.scout_feedback_ingress.observe_acceptance(now_ms());
        updated
            .seen_event_ids
            .insert("scout-delta-large-state-event".into());
        updated.context_learning.insert(
            context.clone(),
            ContextLearningStat {
                samples: 1,
                positive: 0,
                realized_pnl: -0.25,
                updated_at_ms: now_ms(),
            },
        );
        updated
            .variants
            .get_mut(&variant_id)
            .unwrap()
            .outcomes
            .push(LearningOutcome {
                observed_at_ms: event_observed_at(&event),
                source_event_id: None,
                source_insight_event_id: Some("insights-event:delta-source".into()),
                source_profile_id: None,
                source_profile_version: None,
                net_return_percent: event_net_return_percent(&event),
                evidence_group_id: None,
                independence_block_id: None,
                candidate_family_id: None,
                candidate_family_size: None,
                learning_context: None,
                market_regime: Some("trend".into()),
                horizon_seconds: Some(300),
                source: LearningOutcomeSource::Scout,
                realized_pnl_usd: None,
                paired_comparison: false,
                tested_parameter_keys: Vec::new(),
                baseline_parameters: BTreeMap::new(),
                structure_attribution: None,
                executable_arm_evidence: None,
                lineage: None,
                assignment_receipt: None,
            });

        let delta_connection = open_state_db(&delta_path).unwrap();
        persist_normalized(&delta_connection, &baseline).unwrap();
        let baseline_variant_count: i64 = delta_connection
            .query_row("SELECT COUNT(*) FROM learning_variants", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(baseline_variant_count, 5_001);
        let writes_before_fallback = delta_connection.total_changes();
        persist_normalized_with_variant_recency(&delta_connection, &baseline, Some(&variant_id))
            .unwrap();
        let fallback_writes = delta_connection.total_changes() - writes_before_fallback;
        let recency_rows: i64 = delta_connection
            .query_row("SELECT COUNT(*) FROM learning_variant_recency", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            recency_rows, 1,
            "a full feedback fallback should refresh recency only for its incoming variant"
        );
        assert!(
            fallback_writes <= 10,
            "one feedback event should not rewrite thousands of variant recency rows: {fallback_writes}"
        );
        drop(delta_connection);
        persist_scout_outcome_delta(&delta_path, &updated, &event).unwrap();

        let delta_connection = open_state_db(&delta_path).unwrap();
        let delta_variant: String = delta_connection
            .query_row(
                "SELECT payload FROM learning_variants WHERE id=?1",
                [&variant_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            delta_variant,
            serde_json::to_string(updated.variants.get(&variant_id).unwrap()).unwrap()
        );
        assert!(delta_variant.contains("insights-event:delta-source"));
        let delta_context: String = delta_connection
            .query_row(
                "SELECT payload FROM learning_context_stats WHERE id=?1",
                [&context],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            delta_context,
            serde_json::to_string(updated.context_learning.get(&context).unwrap()).unwrap()
        );
        let variant_count: i64 = delta_connection
            .query_row("SELECT COUNT(*) FROM learning_variants", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(variant_count, 5_001);
        let event_count: i64 = delta_connection
            .query_row("SELECT COUNT(*) FROM learning_seen_event_ids", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(event_count, 100_001);
        let accepted_scout_events: i64 = delta_connection
            .query_row(
                "SELECT value FROM learning_config WHERE key='scout_feedback_accepted_unique_events'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(accepted_scout_events, 1);
        let historical_profile = StrategyProfile {
            profile_id: "historical-profile-0".into(),
            version: 0,
            symbol: "TEST-0-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([("threshold".into(), 0.0)]),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let historical_id = variant_key(&historical_profile);
        let historical_payload: String = delta_connection
            .query_row(
                "SELECT payload FROM learning_variants WHERE id=?1",
                [&historical_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            historical_payload,
            serde_json::to_string(baseline.variants.get(&historical_id).unwrap()).unwrap()
        );
        let delta_event_exists: bool = delta_connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM learning_seen_event_ids WHERE id=?1)",
                ["scout-delta-large-state-event"],
                |row| row.get(0),
            )
            .unwrap();
        assert!(delta_event_exists);

        drop(delta_connection);
        for path in [&delta_path] {
            let _ = std::fs::remove_file(path);
            let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
            let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
        }
    }

    #[tokio::test]
    async fn service_persists_profiles_deduplicates_feedback_and_publishes_bounded_updates() {
        let path =
            std::env::temp_dir().join(format!("learning-test-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let app = router(path.clone()).unwrap();
        configure_learning_for_test(&app, false, "automatic").await;
        let profile = StrategyProfile {
            profile_id: "profile-a".into(),
            version: 0,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([
                ("threshold".into(), 0.5),
                ("take_profit_percent".into(), 0.8),
            ]),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let spec = ParameterSpec {
            key: "threshold".into(),
            label: "Threshold".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            unit: "ratio".into(),
            learning_direction: 1.0,
        };
        let unrelated_spec = ParameterSpec {
            key: "take_profit_percent".into(),
            label: "Take profit".into(),
            default: 0.8,
            min: 0.1,
            max: 1.5,
            step: 0.1,
            unit: "%".into(),
            learning_direction: 1.0,
        };
        let response = json_request(
            app.clone(),
            "POST",
            "/profiles",
            Some(
                serde_json::to_vec(&StrategyProfileRegistration {
                    profile: profile.clone(),
                    specs: vec![spec.clone(), unrelated_spec],
                })
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        for index in 0..5 {
            let event = FeedbackEvent::TradeOutcome {
                event_id: format!("trade-{index}"),
                schema_version: None,
                trade_id: None,
                opportunity_id: None,
                episode_id: None,
                profile_hash: None,
                profile_version: None,
                execution_mode: None,
                entry_policy: None,
                source: None,
                entry_profile_id: None,
                observed_at_ms: now_ms(),
                learning_context: None,
                symbol: profile.symbol.clone(),
                strategy: profile.strategy.clone(),
                profile_id: profile.profile_id.clone(),
                parameters: profile.parameters.clone(),
                specs: vec![spec.clone()],
                scout: false,
                realized_pnl_usd: 1.0,
                net_return_percent: 1.0,
                threshold_observations: Vec::new(),
                replay_context: None,
            };
            let response = json_request(
                app.clone(),
                "POST",
                "/feedback",
                Some(serde_json::to_vec(&event).unwrap()),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let duplicate = FeedbackEvent::TradeOutcome {
            event_id: "trade-4".into(),
            schema_version: None,
            trade_id: None,
            opportunity_id: None,
            episode_id: None,
            profile_hash: None,
            profile_version: None,
            execution_mode: None,
            entry_policy: None,
            source: None,
            entry_profile_id: None,
            observed_at_ms: now_ms(),
            learning_context: None,
            symbol: profile.symbol.clone(),
            strategy: profile.strategy.clone(),
            profile_id: profile.profile_id.clone(),
            parameters: profile.parameters.clone(),
            specs: vec![spec],
            scout: false,
            realized_pnl_usd: 1.0,
            net_return_percent: 1.0,
            threshold_observations: Vec::new(),
            replay_context: None,
        };
        let response = json_request(
            app.clone(),
            "POST",
            "/feedback",
            Some(serde_json::to_vec(&duplicate).unwrap()),
        )
        .await;
        let result: FeedbackResult =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert!(result.duplicate);

        let response = json_request(app.clone(), "GET", "/profiles", None).await;
        let profiles: Vec<StrategyProfile> =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].parameters["threshold"], 0.5);
        assert_eq!(profiles[0].parameters["take_profit_percent"], 0.8);
        assert_eq!(profiles[0].learning_samples, 5);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn paired_scout_promotion_requires_symbol_specific_evidence() {
        let path = std::env::temp_dir().join(format!(
            "learning-paired-test-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let app = router(path.clone()).unwrap();
        configure_learning_for_test(&app, false, "automatic").await;
        let spec = ParameterSpec {
            key: "threshold".into(),
            label: "Threshold".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            unit: "ratio".into(),
            learning_direction: 1.0,
        };
        for symbol in ["BTC-USDT", "ETH-USDT"] {
            let baseline = StrategyProfile {
                profile_id: format!("{symbol}-baseline"),
                version: 0,
                symbol: symbol.into(),
                strategy: "live-momentum".into(),
                parameters: BTreeMap::from([("threshold".into(), 0.5)]),
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            };
            let response = json_request(
                app.clone(),
                "POST",
                "/profiles",
                Some(
                    serde_json::to_vec(&StrategyProfileRegistration {
                        profile: baseline,
                        specs: vec![spec.clone()],
                    })
                    .unwrap(),
                ),
            )
            .await;
            assert_eq!(response.status(), StatusCode::ACCEPTED);
        }

        let response = json_request(
            app.clone(),
            "PUT",
            "/config/scout-parameter-samples",
            Some(br#"{"minimum_samples":9}"#.to_vec()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = json_request(
            app.clone(),
            "PUT",
            "/config/scout-parameter-samples",
            Some(br#"{"minimum_samples":10}"#.to_vec()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let promotion_start_ms = now_ms().saturating_sub(9 * 4 * 60 * 60 * 1_000);
        for (symbol_index, symbol) in ["BTC-USDT", "ETH-USDT"].into_iter().enumerate() {
            let parameters = BTreeMap::from([("threshold".into(), 0.4)]);
            let profile_id = format!("{symbol}-candidate");
            for sample in 0..9 {
                for horizon in [60, 300, 900, 3_600] {
                    let event = FeedbackEvent::ScoutOutcome {
                        event_id: format!("fixture-event-{symbol}-{sample}-{horizon}"),
                        observed_at_ms: promotion_start_ms
                            + sample * 4 * 60 * 60 * 1_000
                            + symbol_index as u64,
                        source_insight_event_id: None,
                        learning_context: None,
                        market_regime: Some(
                            if symbol_index == 0 { "trend" } else { "range" }.into(),
                        ),
                        symbol: symbol.into(),
                        strategy: "live-momentum".into(),
                        structure_attribution: None,
                        source_profile_id: None,
                        source_profile_version: None,
                        horizon_seconds: None,
                        executable_arm_evidence: None,
                        profile_id: profile_id.clone(),
                        parameters: parameters.clone(),
                        baseline_parameters: BTreeMap::from([("threshold".into(), 0.5)]),
                        comparison: ScoutComparisonMetadata::Paired {
                            group_id: format!("{symbol}-{sample}"),
                            horizon_seconds: Some(horizon),
                        },
                        specs: vec![spec.clone()],
                        net_return_percent: 0.02,
                        structure_policy_reference: None,
                        structure_evidence_disposition: None,
                        structure_observation: None,
                        structure_observation_disposition: None,
                    };
                    let response = json_request(
                        app.clone(),
                        "POST",
                        "/feedback",
                        Some(serde_json::to_vec(&event).unwrap()),
                    )
                    .await;
                    assert_eq!(response.status(), StatusCode::OK);
                }
                if symbol_index == 0 {
                    let response = json_request(app.clone(), "GET", "/profiles", None).await;
                    let profiles: Vec<StrategyProfile> = serde_json::from_slice(
                        &response.into_body().collect().await.unwrap().to_bytes(),
                    )
                    .unwrap();
                    assert!(
                        profiles
                            .iter()
                            .all(|profile| profile.parameters["threshold"] == 0.5)
                    );
                }
            }
        }

        let response = json_request(app.clone(), "GET", "/profiles", None).await;
        let profiles: Vec<StrategyProfile> =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(profiles.len(), 2);
        assert!(
            profiles
                .iter()
                .all(|profile| profile.parameters["threshold"] == 0.5)
        );

        // BTC now reaches the ten-sample minimum on its own. ETH's samples must
        // not contribute to BTC's promotion decision or be changed with it.
        for sample in 9..10 {
            let event = FeedbackEvent::ScoutOutcome {
                event_id: format!("fixture-event-BTC-USDT-extra-{sample}"),
                observed_at_ms: promotion_start_ms + sample * 4 * 60 * 60 * 1_000,
                source_insight_event_id: None,
                learning_context: None,
                market_regime: Some("trend".into()),
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                structure_attribution: None,
                source_profile_id: None,
                source_profile_version: None,
                horizon_seconds: None,
                executable_arm_evidence: None,
                profile_id: "BTC-USDT-candidate".into(),
                parameters: BTreeMap::from([("threshold".into(), 0.4)]),
                baseline_parameters: BTreeMap::from([("threshold".into(), 0.5)]),
                comparison: ScoutComparisonMetadata::Paired {
                    group_id: format!("BTC-USDT-extra-{sample}"),
                    horizon_seconds: None,
                },
                specs: vec![spec.clone()],
                net_return_percent: 0.02,
                structure_policy_reference: None,
                structure_evidence_disposition: None,
                structure_observation: None,
                structure_observation_disposition: None,
            };
            let response = json_request(
                app.clone(),
                "POST",
                "/feedback",
                Some(serde_json::to_vec(&event).unwrap()),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
        }

        let response = json_request(app.clone(), "GET", "/profiles", None).await;
        let profiles: Vec<StrategyProfile> =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(profiles.len(), 2);
        assert!((profiles[0].parameters["threshold"] - 0.4).abs() < 1e-6);
        assert_eq!(profiles[1].parameters["threshold"], 0.5);

        let response = json_request(app.clone(), "GET", "/decision-snapshot", None).await;
        let snapshot: LearnedProfileSnapshot =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert!(
            snapshot
                .walk_forward_evidence
                .contains_key("BTC-USDT|live-momentum")
        );
        assert!(
            snapshot
                .walk_forward_evidence
                .contains_key("ETH-USDT|live-momentum")
        );
        assert!(!snapshot.walk_forward_evidence.contains_key("live-momentum"));
        assert!(snapshot.walk_forward_evidence["BTC-USDT|live-momentum"].sample_count > 0);
        assert!(snapshot.walk_forward_evidence["ETH-USDT|live-momentum"].sample_count > 0);
        assert!(
            snapshot
                .walk_forward_evidence
                .contains_key("BTC-USDT|live-momentum|regime:trend")
        );
        assert!(
            snapshot
                .walk_forward_evidence
                .contains_key("ETH-USDT|live-momentum|regime:range")
        );
        assert!(
            !snapshot
                .walk_forward_evidence
                .contains_key("BTC-USDT|live-momentum|regime:range")
        );
        assert!(
            snapshot
                .walk_forward_evidence
                .contains_key("BTC-USDT-candidate|regime:trend")
        );
        assert_eq!(snapshot.scout_parameter_variants.len(), 2);
        let btc = snapshot
            .scout_parameter_variants
            .iter()
            .find(|variant| variant.symbol == "BTC-USDT")
            .unwrap();
        assert_eq!(btc.sample_count, 10);
        assert!(btc.promoted);
        assert_eq!(btc.paired_baseline_decrease_samples, 10);
        assert_eq!(btc.paired_baseline_delta_samples, 10);
        assert!((btc.lower_90_one_sided_improvement_percent.unwrap() - 0.02).abs() < 1e-10);
        let eth = snapshot
            .scout_parameter_variants
            .iter()
            .find(|variant| variant.symbol == "ETH-USDT")
            .unwrap();
        assert_eq!(eth.sample_count, 9);
        assert!(!eth.promoted);
        assert_eq!(eth.paired_baseline_decrease_samples, 9);
        assert_eq!(eth.paired_baseline_delta_samples, 9);
        assert_eq!(eth.lower_90_one_sided_improvement_percent, None);
        for index in 0..5 {
            let event = FeedbackEvent::TradeOutcome {
                event_id: format!("old-profile-close-{index}"),
                schema_version: None,
                trade_id: None,
                opportunity_id: None,
                episode_id: None,
                profile_hash: None,
                profile_version: None,
                execution_mode: None,
                entry_policy: None,
                source: None,
                entry_profile_id: None,
                observed_at_ms: now_ms(),
                learning_context: None,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                profile_id: "BTC-USDT-baseline".into(),
                parameters: BTreeMap::from([("threshold".into(), 0.5)]),
                specs: vec![],
                scout: false,
                realized_pnl_usd: -1.0,
                net_return_percent: -0.1,
                threshold_observations: vec![],
                replay_context: None,
            };
            let response = json_request(
                app.clone(),
                "POST",
                "/feedback",
                Some(serde_json::to_vec(&event).unwrap()),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let response = json_request(app.clone(), "GET", "/profiles", None).await;
        let profiles: Vec<StrategyProfile> =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert!(
            (profiles
                .iter()
                .find(|profile| profile.symbol == "BTC-USDT")
                .unwrap()
                .parameters["threshold"]
                - 0.4)
                .abs()
                < 1e-6
        );
        let response = json_request(
            app.clone(),
            "PUT",
            "/config/scout-parameter-samples",
            Some(br#"{"minimum_samples":10}"#.to_vec()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let restarted_app = router(path.clone()).unwrap();
        let response = json_request(restarted_app, "GET", "/decision-snapshot", None).await;
        let restarted_snapshot: LearnedProfileSnapshot =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let btc = restarted_snapshot
            .scout_parameter_variants
            .iter()
            .find(|variant| variant.symbol == "BTC-USDT")
            .unwrap();
        assert_eq!(btc.minimum_samples, 10);
        assert_eq!(btc.paired_baseline_decrease_samples, 10);
        let eth = restarted_snapshot
            .scout_parameter_variants
            .iter()
            .find(|variant| variant.symbol == "ETH-USDT")
            .unwrap();
        assert_eq!(eth.minimum_samples, 10);
        assert_eq!(eth.paired_baseline_decrease_samples, 9);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn trade_threshold_observations_train_and_validate_threshold_in_learning_service() {
        let path = std::env::temp_dir().join(format!(
            "learning-threshold-test-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let app = router(path.clone()).unwrap();
        configure_learning_for_test(&app, false, "automatic").await;
        let spec = ParameterSpec {
            key: "minimum_flow_imbalance".into(),
            label: "Minimum flow".into(),
            default: 0.02,
            min: 0.02,
            max: 0.8,
            step: 0.01,
            unit: "ratio".into(),
            learning_direction: -1.0,
        };
        let parameters = BTreeMap::from([(spec.key.clone(), 0.02)]);
        let profile = StrategyProfile {
            profile_id: "flow-profile".into(),
            version: 0,
            symbol: "BTC-USDT".into(),
            strategy: "live-trade-flow".into(),
            parameters: parameters.clone(),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let response = json_request(
            app.clone(),
            "POST",
            "/profiles",
            Some(
                serde_json::to_vec(&StrategyProfileRegistration {
                    profile,
                    specs: vec![spec.clone()],
                })
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);

        // Spread events over independent four-hour intervals: a burst of
        // trades in one interval is one effective sample window, not 150.
        let interval_ms = 4 * 60 * 60 * 1_000;
        let first_observed_at_ms = now_ms().saturating_sub(150 * interval_ms);
        for index in 0..150_u64 {
            let (feature_value, net_return_percent) = if index % 2 == 0 {
                (0.025, -0.2)
            } else {
                (0.075, 1.0)
            };
            let event = FeedbackEvent::TradeOutcome {
                event_id: format!("threshold-trade-{index}"),
                schema_version: None,
                trade_id: None,
                opportunity_id: None,
                episode_id: None,
                profile_hash: None,
                profile_version: None,
                execution_mode: None,
                entry_policy: None,
                source: None,
                entry_profile_id: None,
                observed_at_ms: first_observed_at_ms + index * interval_ms,
                learning_context: None,
                symbol: "BTC-USDT".into(),
                strategy: "live-trade-flow".into(),
                profile_id: "flow-profile".into(),
                parameters: parameters.clone(),
                specs: Vec::new(),
                scout: false,
                realized_pnl_usd: net_return_percent,
                net_return_percent,
                threshold_observations: vec![StrategyThresholdObservation {
                    parameter_key: spec.key.clone(),
                    threshold: 0.02,
                    feature_value,
                }],
                replay_context: None,
            };
            let response = json_request(
                app.clone(),
                "POST",
                "/feedback",
                Some(serde_json::to_vec(&event).unwrap()),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
        }

        let response = json_request(app, "GET", "/profiles", None).await;
        let profiles: Vec<StrategyProfile> =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(profiles[0].parameters[&spec.key], 0.03);
        let _ = std::fs::remove_file(path);
    }

    fn profile() -> StrategyProfile {
        StrategyProfile {
            profile_id: "p1".into(),
            version: 3,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::from([("threshold".into(), 0.9)]),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        }
    }

    #[test]
    fn feedback_updates_are_variant_scoped_and_bounded() {
        let profile = profile();
        let spec = ParameterSpec {
            key: "threshold".into(),
            label: "Threshold".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.2,
            unit: "ratio".into(),
            learning_direction: 1.0,
        };
        let event = FeedbackEvent::ScoutOutcome {
            event_id: "e1".into(),
            observed_at_ms: 1,
            source_insight_event_id: None,
            learning_context: None,
            market_regime: None,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            structure_attribution: None,
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            executable_arm_evidence: None,
            profile_id: "p1".into(),
            parameters: profile.parameters.clone(),
            baseline_parameters: BTreeMap::new(),
            comparison: ScoutComparisonMetadata::Independent,
            specs: vec![spec.clone()],
            net_return_percent: 2.0,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let updated = update_profile(&profile, &[spec.clone()], &event).unwrap();
        assert_eq!(updated.parameters["threshold"], 0.9);
        assert_eq!(updated.version, 4);
        let FeedbackEvent::ScoutOutcome { parameters, .. } = event else {
            unreachable!()
        };
        let mut wrong = profile;
        wrong.parameters = parameters.into_iter().map(|(key, _)| (key, 0.1)).collect();
        assert!(
            update_profile(
                &wrong,
                &[],
                &FeedbackEvent::TradeOutcome {
                    event_id: "e2".into(),
                    schema_version: None,
                    trade_id: None,
                    opportunity_id: None,
                    episode_id: None,
                    profile_hash: None,
                    profile_version: None,
                    execution_mode: None,
                    entry_policy: None,
                    source: None,
                    entry_profile_id: None,
                    observed_at_ms: 2,
                    learning_context: None,
                    symbol: "BTC-USDT".into(),
                    strategy: "live-momentum".into(),
                    profile_id: "p1".into(),
                    parameters: BTreeMap::from([("threshold".into(), 0.9)]),
                    specs: vec![spec],
                    scout: false,
                    realized_pnl_usd: 1.0,
                    net_return_percent: 1.0,
                    threshold_observations: Vec::new(),
                    replay_context: None,
                }
            )
            .is_none()
        );
    }

    #[test]
    fn scout_feedback_keeps_the_exact_tested_candidate_value() {
        let mut profile = profile();
        profile.parameters.insert("take_profit_percent".into(), 0.8);
        let spec = ParameterSpec {
            key: "threshold".into(),
            label: "Threshold".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.2,
            unit: "ratio".into(),
            learning_direction: 1.0,
        };
        let event = FeedbackEvent::ScoutOutcome {
            event_id: "scout-probe-loss".into(),
            observed_at_ms: 1,
            source_insight_event_id: None,
            learning_context: None,
            market_regime: None,
            symbol: profile.symbol.clone(),
            strategy: profile.strategy.clone(),
            structure_attribution: None,
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            executable_arm_evidence: None,
            profile_id: profile.profile_id.clone(),
            parameters: profile.parameters.clone(),
            baseline_parameters: BTreeMap::new(),
            comparison: ScoutComparisonMetadata::Independent,
            specs: vec![spec.clone()],
            net_return_percent: -1.0,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };

        let updated = update_profile(&profile, &[spec], &event).unwrap();
        assert_eq!(updated.parameters["threshold"], 0.9);
        assert_eq!(updated.parameters["take_profit_percent"], 0.8);
    }

    #[test]
    fn trade_profile_statistics_publish_after_minimum_trade_samples_even_when_losing() {
        assert!(!should_publish_trade_profile(5, 2, f64::NAN));
        assert!(!should_publish_trade_profile(5, 6, -1.0));
        assert!(should_publish_trade_profile(5, 0, -1.0));
        assert!(should_publish_trade_profile(5, 3, 0.1));
        assert!(!should_publish_trade_profile(4, 4, 1.0));
    }

    #[test]
    fn profile_keys_include_identity_and_parameter_variant() {
        let first = profile();
        assert_eq!(key("BTC-USDT", "live-momentum"), "BTC-USDT:live-momentum");
        assert!(variant_key(&first).contains("BTC-USDT:live-momentum:p1:"));
        let mut second = first.clone();
        second.parameters.insert("threshold".into(), 0.8);
        assert_ne!(variant_key(&first), variant_key(&second));
    }

    #[test]
    fn event_parts_extract_the_shared_feedback_identity_for_both_event_kinds() {
        let scout = FeedbackEvent::ScoutOutcome {
            event_id: "scout-id".into(),
            observed_at_ms: 1,
            source_insight_event_id: None,
            learning_context: None,
            market_regime: None,
            symbol: "BTC-USDT".into(),
            strategy: "momentum".into(),
            structure_attribution: None,
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            executable_arm_evidence: None,
            profile_id: "p1".into(),
            parameters: BTreeMap::from([("threshold".into(), 0.5)]),
            baseline_parameters: BTreeMap::new(),
            comparison: ScoutComparisonMetadata::Independent,
            specs: vec![],
            net_return_percent: 1.0,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
        };
        let parts = event_parts(&scout);
        assert_eq!(
            (&parts.0, parts.1, parts.2, parts.4.as_str()),
            (&"scout-id", "BTC-USDT", "momentum", "p1")
        );
        assert_eq!(parts.3["threshold"], 0.5);
        let trade = FeedbackEvent::TradeOutcome {
            event_id: "trade-id".into(),
            schema_version: None,
            trade_id: None,
            opportunity_id: None,
            episode_id: None,
            profile_hash: None,
            profile_version: None,
            execution_mode: None,
            entry_policy: None,
            source: None,
            entry_profile_id: None,
            observed_at_ms: 2,
            learning_context: None,
            symbol: "ETH-USDT".into(),
            strategy: "carry".into(),
            profile_id: "p2".into(),
            parameters: BTreeMap::new(),
            specs: vec![],
            scout: false,
            realized_pnl_usd: 1.0,
            net_return_percent: 0.5,
            threshold_observations: Vec::new(),
            replay_context: None,
        };
        let parts = event_parts(&trade);
        assert_eq!(parts.0, "trade-id");
        assert_eq!(parts.1, "ETH-USDT");
        assert_eq!(parts.2, "carry");
        assert_eq!(parts.4, "p2");
    }

    #[tokio::test]
    async fn actual_trade_feedback_reaches_the_profile_context_snapshot() {
        let path = std::env::temp_dir().join(format!(
            "learning-risk-feedback-{}.sqlite",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let app = router(path.clone()).unwrap();
        configure_learning_for_test(&app, true, "manual").await;
        let timestamp = now_ms().saturating_sub(100);
        for index in 0..3 {
            let event = FeedbackEvent::TradeOutcome {
                event_id: format!("risk-trade-{index}"),
                schema_version: None,
                trade_id: None,
                opportunity_id: None,
                episode_id: None,
                profile_hash: None,
                profile_version: None,
                execution_mode: None,
                entry_policy: None,
                source: None,
                entry_profile_id: None,
                observed_at_ms: timestamp + index,
                learning_context: Some("long:mixed:BTC-USDT:live-momentum:P0:depth:lt05".into()),
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                profile_id: "profile-risk".into(),
                parameters: BTreeMap::new(),
                specs: vec![],
                scout: false,
                realized_pnl_usd: -1.0,
                net_return_percent: -0.2,
                threshold_observations: vec![],
                replay_context: None,
            };
            let response = json_request(
                app.clone(),
                "POST",
                "/feedback",
                Some(serde_json::to_vec(&event).unwrap()),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let response = json_request(app, "GET", "/decision-snapshot", None).await;
        let snapshot: LearnedProfileSnapshot =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let values = &snapshot.recent_profile_context_returns["profile-risk|long:mixed:BTC-USDT:live-momentum"];
        assert_eq!(values.len(), 3);
        assert!(values.iter().all(|sample| sample.1 == -0.2));
        let _ = std::fs::remove_file(path);
    }
}
