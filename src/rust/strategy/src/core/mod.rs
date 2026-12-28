//! Shared strategy contracts and runtime learning DTOs.
//!
//! This module preserves the public API formerly provided by the strategy_core crate.

pub mod configuration;
pub mod context;
pub mod contracts;
pub mod dated_carry;
pub mod execution;
pub mod feedback;
pub mod profiles;
pub mod portfolio;

pub use portfolio::{
    PortfolioEntry, PortfolioEntryStatus, PortfolioExecutionMode, PortfolioProposalStatus,
    PortfolioRevision, PortfolioRevisionProposal, PortfolioValidationError,
};

pub use configuration::{
    CandidateConfigurationIdentity, CandidateRiskSettings, CandidateSource, ComponentConfiguration,
    ComponentParameter, ComponentPredicate, ConditionExpression, ConfigurationActivation,
    ConfigurationApproval, ConfigurationHardLimits, ConfigurationReference, ConfigurationRollback,
    ConfigurationValidationContext, ConfigurationValidationIssue, ConfigurationValidationMode,
    ConfigurationValidationState, ConfiguredCandidate, ExitComponent, ExitPolicy, ExitRule,
    MarketDefinition, PromotionState, ResearchProvenance, STRATEGY_CONFIGURATION_SCHEMA_VERSION,
    SignalTiming, SimultaneousExitResolution, StrategyComponent, StrategyConfiguration,
    TradeDirection, validate_candidate, validate_unique_candidate_versions,
};
pub use context::{
    ContextLearningStat, ContextThresholdInput, ContextThresholdRequest, ContextThresholdResponse,
    ContextThresholds,
};
pub use contracts::{StrategyContract, StrategyDecision, StrategyId, StrategyParameterKey};
pub use dated_carry::{
    DATED_CARRY_COST_BUDGET_PERCENT, DATED_CARRY_FUTURE_SIGNAL_TOLERANCE_MS,
    DatedCarryEntryCandidate, dated_carry_entry_is_eligible,
};
pub use execution::{
    ExecutionAfterCostStatus, ExecutionLearningRequest, ExecutionLearningResponse,
    ExecutionLearningStat, ExecutionMarketMark, ExecutionOutcomeCohortSummary,
    ExecutionOutcomeEvent, ExecutionOutcomeHorizonStatus, ExecutionTerminalStatus,
};
pub use feedback::{
    ExecutableAlternativeEvidence, ExecutableEvidenceDisposition, ExecutableEvidenceQuote,
    ExecutableEvidenceSlot, ExecutableEvidenceSlotStatus, ExitPolicyMetricCoverage,
    ExitPolicyMetricCoverageStatus, ExitPolicyMetricReport, FeedbackEvent,
    IndependentClosedTradeReconciliation, IndependentClosedTradeReconciliationStatus,
    LearnedExitPolicyAssessment, LearnedExitProtectionPolicy, LearnedProfileSnapshot,
    LearnedStructurePolicy, LearnedStructurePolicyAssessment, ReconciledExecution,
    ReconciledExecutionRole, ScoutComparisonMetadata, ScoutParameterVariant,
    StrategyThresholdObservation, StructureAttribution, StructureAttributionContext,
    StructurePolicyAction, StructurePolicyIdentity, StructurePolicyReference,
    StructureScoutArmEvidence, TradeOutcomeLineage, TradeReplayContext,
};
pub use profiles::{ParameterSpec, StrategyProfile, StrategyProfileRegistration, profile_id};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn explicit_abstention_evidence() -> ExecutableAlternativeEvidence {
        serde_json::from_value(serde_json::json!({
            "schema_version":1,
            "symbol":"BTC-USDT",
            "opportunity_cluster_id":"cluster-1",
            "comparison_id":"comparison-1",
            "arm_id":"arm-abstain",
            "arm_role":"abstention",
            "signal_timestamp_ms":100,
            "decision_timestamp_ms":110,
            "evaluated_timestamp_ms":120,
            "disposition":"abstention",
            "certification_eligible":false,
            "synthetic":false,
            "entry_quote":null,
            "exit_quote":null,
            "quote_path_evidence":{},
            "depth_evidence":{"status":"not_required","reason":"explicit_no_order_no_depth_consumed"},
            "modeled_fill_eligibility":{"status":"not_required","reason":"explicit_no_order_no_fill_model_run"},
            "actual_fill_disposition":{
                "status":"available",
                "source_system":"autotrader_scout_assignment",
                "evidence":{
                    "execution_kind":"assignment",
                    "disposition":"no_order",
                    "request_id":"request-1",
                    "assignment_hash":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "source_insight_event_id":"insights:event-1",
                    "profile_id":"profile-1",
                    "profile_version":1,
                    "opportunity_cluster_id":"cluster-1",
                    "comparison_id":"comparison-1",
                    "arm_id":"arm-abstain",
                    "arm_role":"abstention",
                    "decision_time_ms":110,
                    "pair_notional_budget_usd":100.0,
                    "pair_stop_risk_budget_usd":1.0,
                    "reserved_notional_usd":0.0,
                    "reserved_stop_risk_usd":0.0
                }
            },
            "fee_evidence":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "slippage_evidence":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "fx_evidence":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "exit_trigger_execution":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "exit_cost_evidence":{"status":"not_required","reason":"explicit_no_order_no_execution_cost"},
            "blockers":[]
        }))
        .unwrap()
    }

    #[test]
    fn explicit_no_order_is_durable_decision_evidence_but_never_certifiable() {
        let evidence = explicit_abstention_evidence();
        assert!(evidence.is_source_lineage_complete());
        assert!(!evidence.is_certification_eligible());

        let mut mislabeled = evidence.clone();
        mislabeled.arm_role = "candidate".into();
        assert!(!mislabeled.is_source_lineage_complete());

        let mut submitted = evidence;
        submitted.actual_fill_disposition.evidence.as_mut().unwrap()["disposition"] =
            serde_json::json!("filled");
        assert!(!submitted.is_source_lineage_complete());
    }

    #[test]
    fn strategy_wire_names_round_trip() {
        let profile = StrategyProfile {
            profile_id: "p1".into(),
            version: 1,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            parameters: BTreeMap::new(),
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let encoded = serde_json::to_string(&profile).unwrap();
        let decoded: StrategyProfile = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, profile);
    }

    #[test]
    fn parameter_keys_keep_the_persisted_snake_case_name() {
        assert_eq!(
            serde_json::to_string(&StrategyParameterKey::MinimumMomentum).unwrap(),
            "\"minimum_momentum\""
        );
        assert_eq!(
            StrategyParameterKey::MinimumMomentum.as_str(),
            "minimum_momentum"
        );
    }
}
