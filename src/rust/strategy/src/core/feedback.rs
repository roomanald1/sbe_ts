use super::{
    ContextLearningStat, ContextMissedOpportunityBand, ExecutionLearningStat, ParameterSpec,
    StrategyProfile,
};
use crate::StrategyWalkForwardEvidence;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Stable event IDs are persisted as Scout lineage and therefore have a
/// deliberately small, control-free contract.
pub fn valid_source_insight_event_id(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod source_insight_event_id_tests {
    use super::valid_source_insight_event_id;

    #[test]
    fn source_event_identity_is_bounded_and_control_free() {
        assert!(valid_source_insight_event_id("insights:event-1"));
        assert!(!valid_source_insight_event_id("  "));
        assert!(!valid_source_insight_event_id("insights:\nevent"));
        assert!(!valid_source_insight_event_id(&"x".repeat(513)));
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LearnedProfileSnapshot {
    pub profiles: Vec<StrategyProfile>,
    /// Scout-only walk-forward evidence pushed with the profile state so live
    /// workers never need to fetch Learning evidence while evaluating signals.
    #[serde(default)]
    pub walk_forward_evidence: BTreeMap<String, StrategyWalkForwardEvidence>,
    /// Exact parameter-profile variants currently registered with Learning.
    /// Active profiles can diverge from their originally registered variant
    /// after learning changes parameters, so profile presence is not an ack.
    #[serde(default)]
    pub registered_profile_ids: BTreeSet<String>,
    pub strategy_size_multipliers: BTreeMap<String, f64>,
    #[serde(default)]
    pub recent_profile_context_returns: BTreeMap<String, Vec<(u64, f64)>>,
    /// Stop distances selected from executable post-exit replays. Keys are the
    /// exact entering profile id and the signal's market context.
    #[serde(default)]
    pub contextual_stop_loss_percents: BTreeMap<String, f64>,
    #[serde(default)]
    pub context_learning: BTreeMap<String, ContextLearningStat>,
    /// Precomputed context thresholds pushed to AutoTrader with Learning state.
    #[serde(default)]
    pub context_thresholds: BTreeMap<String, crate::ContextThresholds>,
    #[serde(default)]
    pub missed_opportunity_bands: Vec<ContextMissedOpportunityBand>,
    #[serde(default)]
    pub execution_learning: BTreeMap<String, ExecutionLearningStat>,
    #[serde(default)]
    pub scout_parameter_variants: Vec<ScoutParameterVariant>,
    /// Exit-protection parameters selected by chronological post-exit replay.
    /// Empty means Learning lacks enough evidence and consumers must keep the
    /// current profile/defaults.
    #[serde(default)]
    pub exit_protection_policies: Vec<LearnedExitProtectionPolicy>,
    /// Read-only candidate evaluations, including explicit blockers. Only
    /// candidates listed in `exit_protection_policies` are eligible for use.
    #[serde(default)]
    pub exit_policy_assessments: Vec<LearnedExitPolicyAssessment>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LearnedExitPolicyAssessment {
    pub symbol: String,
    pub strategy: String,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub profile_version: Option<u64>,
    /// Candidate parameters are absent when input evidence was insufficient
    /// to generate a candidate; they are never filled from a global default.
    #[serde(default)]
    pub stop_loss_percent: Option<f64>,
    #[serde(default)]
    pub take_profit_percent: Option<f64>,
    #[serde(default)]
    pub activation_percent: Option<f64>,
    #[serde(default)]
    pub giveback_percent: Option<f64>,
    #[serde(default)]
    pub minimum_lock_percent: Option<f64>,
    /// Profile-scoped candidate values evaluated from executable paths.
    /// Missing values mean that evidence could not support a candidate.
    #[serde(default)]
    pub trailing_activation_percent: Option<f64>,
    #[serde(default)]
    pub trailing_distance_percent: Option<f64>,
    #[serde(default)]
    pub breakeven_activation_percent: Option<f64>,
    /// Evaluated candidate only. This is not active unless an approved
    /// profile-promotion path applies it to maximum_hold_days.
    #[serde(default)]
    pub maximum_holding_duration_ms: Option<u64>,
    pub sample_count: usize,
    pub training_count: usize,
    pub validation_count: usize,
    pub as_of_ms: u64,
    pub status: String,
    pub metrics: ExitPolicyMetricReport,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LearnedExitProtectionPolicy {
    pub symbol: String,
    pub strategy: String,
    /// The exact profile version whose replay evidence produced this policy.
    /// Consumers must match both fields before applying it.
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub profile_version: Option<u64>,
    #[serde(default)]
    pub stop_loss_percent: Option<f64>,
    #[serde(default)]
    pub take_profit_percent: Option<f64>,
    /// Maximum duration to propagate into new entry profile parameters. Open
    /// positions retain the duration captured in their entry decision.
    #[serde(default)]
    pub maximum_holding_duration_ms: Option<u64>,
    /// Net-return threshold that activates the sampled trailing stop.
    #[serde(default)]
    pub trailing_activation_percent: Option<f64>,
    /// Peak-to-current net-return giveback that triggers the trailing stop.
    #[serde(default)]
    pub trailing_distance_percent: Option<f64>,
    /// Net-return peak required before a return-to-flat protection activates.
    #[serde(default)]
    pub breakeven_activation_percent: Option<f64>,
    pub activation_percent: f64,
    pub giveback_percent: f64,
    pub minimum_lock_percent: f64,
    pub sample_count: usize,
    pub training_count: usize,
    pub validation_count: usize,
    pub baseline_validation_mean_percent: f64,
    pub selected_validation_mean_percent: f64,
    pub validation_gain_percent: f64,
    pub validation_positive_rate: f64,
    pub validation_negative_difference_rate: f64,
    pub validation_tenth_percentile_difference_percent: f64,
    pub validation_worst_difference_percent: f64,
    pub as_of_ms: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct ExitPolicyMetricReport {
    /// Computed values with units encoded in each key. Missing values are
    /// never represented as zero.
    #[serde(default)]
    pub values: BTreeMap<String, f64>,
    /// Coverage and provenance for computed and unavailable metrics.
    #[serde(default)]
    pub coverage: BTreeMap<String, ExitPolicyMetricCoverage>,
    #[serde(default)]
    pub promotion_eligible: bool,
    #[serde(default)]
    pub promotion_blockers: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitPolicyMetricCoverageStatus {
    Complete,
    Partial,
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ExitPolicyMetricCoverage {
    pub status: ExitPolicyMetricCoverageStatus,
    pub sample_count: usize,
    #[serde(default)]
    pub source_fields: Vec<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutParameterVariant {
    pub symbol: String,
    pub strategy: String,
    #[serde(default)]
    pub market_regime: Option<String>,
    #[serde(default)]
    pub baseline_profile_id: String,
    pub parameter: String,
    pub candidate_value: f64,
    pub sample_count: usize,
    pub minimum_samples: usize,
    pub average_net_improvement_percent: f64,
    pub lower_90_one_sided_improvement_percent: Option<f64>,
    #[serde(default)]
    pub upper_90_one_sided_improvement_percent: Option<f64>,
    #[serde(default)]
    pub paired_baseline_increase_samples: usize,
    #[serde(default)]
    pub paired_baseline_decrease_samples: usize,
    #[serde(default)]
    pub paired_baseline_same_samples: usize,
    #[serde(default)]
    pub paired_baseline_unknown_samples: usize,
    #[serde(default)]
    pub paired_baseline_delta_mean: Option<f64>,
    #[serde(default)]
    pub paired_baseline_delta_samples: usize,
    pub promoted: bool,
    #[serde(default)]
    pub rejected: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct StrategyThresholdObservation {
    pub parameter_key: String,
    pub threshold: f64,
    pub feature_value: f64,
}

/// Explicit attribution for a Scout outcome that is one arm of a comparison.
/// The group identifies the shared opportunity; horizon is present only for
/// horizon-based markout comparisons.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ScoutComparisonMetadata {
    Independent,
    Paired {
        group_id: String,
        horizon_seconds: Option<u64>,
    },
}

/// Feedback event envelope; event IDs make retries safe to deduplicate.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FeedbackEvent {
    MissedOpportunityCandidate {
        event_id: String,
        observed_at_ms: u64,
        symbol: String,
        strategy: String,
        profile_id: String,
        parameters: BTreeMap<String, f64>,
        direction: String,
        strength: f64,
        score: f64,
        learning_context: String,
    },
    ScoutOutcome {
        event_id: String,
        observed_at_ms: u64,
        /// Insights event that produced this live Scout signal, when known.
        /// This is separate from `event_id`, which deduplicates the outcome.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_insight_event_id: Option<String>,
        #[serde(default)]
        learning_context: Option<String>,
        /// Canonical market regime at the Scout signal timestamp, when known.
        #[serde(default)]
        market_regime: Option<String>,
        symbol: String,
        strategy: String,
        /// Active Learning profile that sourced the Scout candidate. This is
        /// distinct from `profile_id`, which identifies the tested parameter
        /// map (and may therefore be a variant profile).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_profile_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_profile_version: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        horizon_seconds: Option<u64>,
        profile_id: String,
        parameters: BTreeMap<String, f64>,
        #[serde(default)]
        baseline_parameters: BTreeMap<String, f64>,
        comparison: ScoutComparisonMetadata,
        specs: Vec<ParameterSpec>,
        net_return_percent: f64,
    },
    TradeOutcome {
        event_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        schema_version: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trade_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opportunity_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        episode_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile_hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile_version: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry_policy: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        observed_at_ms: u64,
        #[serde(default)]
        learning_context: Option<String>,
        symbol: String,
        strategy: String,
        profile_id: String,
        /// Profile identity supplied at entry, distinct from the training key
        /// reconstructed from the captured parameter values.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry_profile_id: Option<String>,
        parameters: BTreeMap<String, f64>,
        specs: Vec<ParameterSpec>,
        scout: bool,
        realized_pnl_usd: f64,
        #[serde(default)]
        net_return_percent: f64,
        #[serde(default)]
        threshold_observations: Vec<StrategyThresholdObservation>,
        /// Exact close and entry facts captured by AutoTrader. Learning must
        /// report replay as unsupported if the historical strategy inputs or
        /// execution-cost evidence needed for a comparison are unavailable.
        #[serde(default)]
        replay_context: Option<TradeReplayContext>,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TradeReplayContext {
    pub market_symbol: String,
    pub entry_timestamp_ms: u64,
    pub exit_timestamp_ms: u64,
    pub side: String,
    pub entry_price: f64,
    pub exit_price: f64,
    pub quantity: f64,
    pub entry_fees: f64,
    pub exit_fees: f64,
    #[serde(default)]
    pub entry_walk_forward_evidence: Option<StrategyWalkForwardEvidence>,
    /// Whether both sides have measured execution costs, rather than estimates.
    #[serde(default)]
    pub execution_costs_complete: bool,
    /// Immutable reservation and ledger attribution copied into Learning's
    /// durable outcome history. Empty or absent legacy values are never
    /// reconstructed from market timestamps or payload contents.
    #[serde(default)]
    pub lineage: Option<TradeOutcomeLineage>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TradeOutcomeLineage {
    #[serde(default)]
    pub outcome_event_id: String,
    #[serde(default)]
    pub source_event_id: Option<String>,
    #[serde(default)]
    pub episode_id: Option<String>,
    #[serde(default)]
    pub opportunity_id: Option<String>,
    #[serde(default)]
    pub trade_id: Option<String>,
    #[serde(default)]
    pub profile_hash: Option<String>,
    #[serde(default)]
    pub profile_version: Option<u64>,
    #[serde(default)]
    pub execution_mode: Option<String>,
    #[serde(default)]
    pub entry_policy: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub entry_fill_ids: Vec<String>,
    #[serde(default)]
    pub exit_fill_ids: Vec<String>,
    #[serde(default)]
    pub fee_currency: Option<String>,
    #[serde(default)]
    pub fees_complete: bool,
    #[serde(default)]
    pub evidence_gain_correlation: Option<String>,
    /// Independent closed-trade reconciliation against execution and fee
    /// ledgers. Missing and non-reconciled receipts remain ineligible.
    #[serde(default)]
    pub independent_reconciliation: Option<IndependentClosedTradeReconciliation>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndependentClosedTradeReconciliationStatus {
    Reconciled,
    Partial,
    Mismatch,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciledExecutionRole {
    Entry,
    Exit,
}

/// One PM fill matched to the exact settled Paper Exchange execution and fee
/// schedule used to independently reconcile a closed trade.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ReconciledExecution {
    pub role: ReconciledExecutionRole,
    pub pm_fill_id: String,
    pub pm_row_id: String,
    pub pm_fill_timestamp_ms: u64,
    pub pm_order_id: String,
    pub pm_client_order_id: String,
    pub paper_exchange_execution_id: String,
    pub paper_exchange_order_id: String,
    pub paper_exchange_client_order_id: String,
    pub pm_symbol: String,
    pub paper_exchange_symbol: String,
    pub pm_side: String,
    pub paper_exchange_side: String,
    pub pm_quantity: f64,
    pub paper_exchange_quantity: f64,
    pub pm_execution_price: f64,
    pub paper_exchange_execution_price: f64,
    pub pm_fee_amount: f64,
    pub pm_fee_currency: String,
    pub paper_exchange_fee_amount: f64,
    pub paper_exchange_fee_currency: String,
    pub fee_schedule_id: String,
    pub fee_schedule_version: String,
    pub fee_order_class: String,
    pub match_fill_cursor: u64,
    pub settlement_local_cursor: u64,
    pub settlement_provider_cursor: u64,
    pub settlement_source_epoch: String,
    pub settlement_source_system: String,
    pub settlement_source_record_id: String,
    pub settlement_source_event_id: String,
    pub settlement_source_timestamp_utc_ms: u64,
    pub settlement_event: serde_json::Value,
    pub fee_schedule_source_system: String,
    pub fee_schedule_source_epoch: String,
    pub fee_schedule_source_record_id: String,
    pub fee_schedule_source_event_id: String,
    pub fee_schedule_provider_cursor: u64,
    pub fee_schedule_local_cursor: u64,
    pub fee_schedule_timestamp_utc_ms: u64,
    pub fee_schedule_effective_at_ms: u64,
    pub fee_schedule_event: serde_json::Value,
}

/// Versioned independent reconciliation receipt for one closed lifecycle.
/// Producer omissions and all non-reconciled statuses are deliberately
/// preserved as ineligible evidence.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct IndependentClosedTradeReconciliation {
    pub schema_version: u16,
    pub status: IndependentClosedTradeReconciliationStatus,
    pub source: String,
    pub match_ledger_epoch: String,
    pub financial_evidence_epoch: String,
    pub observed_max_cursor: u64,
    pub reconciled_at_ms: u64,
    pub canonical_trade_id: String,
    pub episode_id: String,
    pub opportunity_id: String,
    pub entry_fill_ids: Vec<String>,
    pub exit_fill_ids: Vec<String>,
    /// Deterministic entry-then-exit order.
    pub fills: Vec<ReconciledExecution>,
}
