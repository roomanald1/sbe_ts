use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ExecutionLearningStat {
    pub samples: usize,
    pub filled_samples: usize,
    pub fill_rate_total: f64,
    pub cost_notional: f64,
    pub all_in_cost_notional_bps: f64,
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ExecutionOutcomeEvent {
    pub event_id: String,
    pub observed_at_ms: u64,
    pub context: String,
    pub order_type: String,
    pub filled: bool,
    pub fill_rate: f64,
    pub cost_notional: f64,
    pub all_in_cost_notional_bps: f64,
    /// Exact producer lineage is absent for legacy rows and must not be guessed.
    #[serde(default)]
    pub opportunity_id: Option<String>,
    /// Exact market instrument and durable AutoTrader order identity.
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default)]
    pub execution_order_id: Option<String>,
    #[serde(default)]
    pub strategy_profile_id: Option<String>,
    #[serde(default)]
    pub strategy_profile_version: Option<u64>,
    #[serde(default)]
    pub execution_profile_id: Option<String>,
    #[serde(default)]
    pub execution_profile_version: Option<u64>,
    /// Source quote identity is optional until the order path retains it durably.
    #[serde(default)]
    pub source_quote_id: Option<String>,
    #[serde(default)]
    pub source_quote_timestamp_ms: Option<u64>,
    /// `None` means fee completeness was not authoritatively recorded.
    #[serde(default)]
    pub fee_data_complete: Option<bool>,
    /// `None` means complete selected-metric cost evidence was not authoritatively recorded.
    #[serde(default)]
    pub cost_data_complete: Option<bool>,
    #[serde(default)]
    pub requested_quantity: Option<f64>,
    #[serde(default)]
    pub filled_quantity: Option<f64>,
    #[serde(default)]
    pub side: Option<String>,
    /// Filled quantity signed from the decision's execution side.
    #[serde(default)]
    pub signed_filled_quantity: Option<f64>,
    #[serde(default)]
    pub terminal_status: Option<ExecutionTerminalStatus>,
    /// Declared delay from the exact persisted decision mark to its outcome mark.
    /// The current Paper Exchange source supports 5s with a 4s sampling interval.
    #[serde(default)]
    pub horizon_ms: Option<u64>,
    #[serde(default)]
    pub horizon_status: Option<ExecutionOutcomeHorizonStatus>,
    #[serde(default)]
    pub decision_mark: Option<ExecutionMarketMark>,
    #[serde(default)]
    pub outcome_mark: Option<ExecutionMarketMark>,
    /// Whether the filled and counterfactual 5s outcomes can be reported net
    /// of authoritative execution costs. Missing legacy values remain pending.
    #[serde(default)]
    pub after_cost_status: Option<ExecutionAfterCostStatus>,
    /// Durable source rows used to establish execution fees. Rows are kept
    /// per fill so aggregation cannot lose the PEx receipt or fee schedule
    /// identity. Empty on legacy events.
    #[serde(default)]
    pub per_fill_fee_evidence: Vec<serde_json::Value>,
    /// Generic per-arm quote, modeled eligibility, and actual execution
    /// lineage. Missing legacy payloads remain unqualified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_arm_evidence: Option<super::feedback::ExecutableAlternativeEvidence>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionAfterCostStatus {
    Pending,
    UnknownHorizon,
    UnknownFeeEvidence,
    UnknownCostEvidence,
    UnknownOutcomeMetric,
    Complete,
}

/// Exact strategy/execution profile cohort coverage. Only complete after-cost
/// observations contribute to effective_n; incomplete records are coverage,
/// not returns.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct ExecutionOutcomeCohortSummary {
    pub opportunities: u64,
    pub horizon_complete: u64,
    pub horizon_unavailable: u64,
    pub fee_complete: u64,
    pub cost_complete: u64,
    pub unknown_fee_evidence: u64,
    pub unknown_cost_evidence: u64,
    pub unknown_outcome_metric: u64,
    pub complete_after_cost: u64,
    /// Samples are `filled_5s_mark_to_executable_side_after_entry_costs_quote`;
    /// no close fee or closed-trade P&L is inferred.
    pub markout_metric_label: String,
    pub mean_after_entry_cost_markout_quote: Option<f64>,
    pub variance_after_entry_cost_markout_quote: Option<f64>,
    pub mean_filled_gross_markout_quote: Option<f64>,
    pub filled_gross_samples: u64,
    pub mean_unfilled_counterfactual_gross_quote: Option<f64>,
    pub mean_avoided_loss_quote: Option<f64>,
    pub counterfactual_samples: u64,
    pub sample_cap_reached: bool,
    pub filled_opportunities: u64,
    pub unfilled_opportunities: u64,
    /// Nominal unique-opportunity count. It is not dependence-adjusted and
    /// must not be used for promotion or recommendations on its own.
    pub effective_n: f64,
    pub standard_error_quote: Option<f64>,
    pub confidence_interval_95_quote: Option<[f64; 2]>,
    pub uncertainty_status: String,
}

/// Exact executable quote provenance. These are source quotes, not inferred fills.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ExecutionMarketMark {
    pub symbol: String,
    pub quote_timestamp_ms: u64,
    pub bid: f64,
    pub ask: f64,
    pub source_system: String,
    pub source_epoch: String,
    pub source_cursor: u64,
    pub source_record_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionOutcomeHorizonStatus {
    Pending,
    Complete,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionTerminalStatus {
    Filled,
    PartiallyFilled,
    NoFill,
    Unknown,
}

#[cfg(test)]
mod execution_outcome_tests {
    use super::{ExecutionOutcomeEvent, ExecutionTerminalStatus};

    #[test]
    fn legacy_event_rows_deserialize_with_new_lineage_unknown() {
        let legacy = serde_json::json!({
            "event_id": "old-order",
            "observed_at_ms": 1,
            "context": "old-context",
            "order_type": "Limit",
            "filled": false,
            "fill_rate": 0.0,
            "cost_notional": 0.0,
            "all_in_cost_notional_bps": 0.0
        });
        let decoded: ExecutionOutcomeEvent = serde_json::from_value(legacy).unwrap();
        assert!(decoded.opportunity_id.is_none());
        assert!(decoded.execution_profile_id.is_none());
        assert!(decoded.fee_data_complete.is_none());
        assert!(decoded.cost_data_complete.is_none());
        assert!(decoded.terminal_status.is_none());
        assert!(decoded.horizon_ms.is_none());
        assert!(decoded.decision_mark.is_none());
        assert!(decoded.outcome_mark.is_none());
        assert!(decoded.after_cost_status.is_none());
    }

    #[test]
    fn terminal_status_serializes_as_stable_snake_case() {
        assert_eq!(
            serde_json::to_string(&ExecutionTerminalStatus::PartiallyFilled).unwrap(),
            "\"partially_filled\""
        );
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ExecutionLearningRequest {
    pub context: String,
    pub baseline_order_type: String,
    pub order_types: Vec<String>,
    pub profile_count: usize,
    pub risk_appetite: f64,
    pub allow_order_type_adaptation: bool,
    pub explore_profile_order_types: Vec<String>,
    pub learning: BTreeMap<String, ExecutionLearningStat>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ExecutionLearningResponse {
    pub learned_order_type: Option<String>,
    pub schedule_depth_threshold: f64,
    pub schedule_threshold_samples: usize,
    pub parameter_profiles: BTreeMap<String, usize>,
    #[serde(default)]
    pub execution_outcome_cohorts: BTreeMap<String, ExecutionOutcomeCohortSummary>,
    #[serde(default)]
    pub execution_outcome_cohorts_overflowed: bool,
}
