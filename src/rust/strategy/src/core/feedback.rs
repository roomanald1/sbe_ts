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
    /// Structure policies are separate from strategy parameter profiles and
    /// remain empty until independent evidence validates a policy.
    #[serde(default)]
    pub structure_policies: Vec<LearnedStructurePolicy>,
    #[serde(default)]
    pub structure_policy_assessments: Vec<LearnedStructurePolicyAssessment>,
    #[serde(default)]
    pub structure_policy_assessments_truncated: bool,
}

/// Versioned provenance for a structure or pattern Scout arm.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StructureAttribution {
    pub schema_version: String,
    pub catalogue_id: String,
    pub detector_id: String,
    pub detector_version: String,
    pub variant_id: String,
    pub parameters_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<BTreeMap<String, f64>>,
    pub opportunity_cluster_id: String,
    pub arm_role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<StructureAttributionContext>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct StructureAttributionContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeframe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_regime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizon_seconds: Option<u64>,
    /// Decision-time geometry copied from the source detector, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep_extreme: Option<f64>,
    /// Nearest confirmed opposing swing known at the opportunity decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_level: Option<f64>,
    /// Typed source geometry for reversal detectors that publish a point
    /// sequence and invalidation level. This is occurrence-specific evidence
    /// and is intentionally excluded from `policy_scope`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_geometry: Option<crate::StructureReversalGeometry>,
    /// Exact causal geometry for classical multi-pivot source patterns.
    /// Validated independently from the legacy REV-3DRIVE point contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_pattern_geometry: Option<crate::StructurePatternGeometry>,
    /// Exact source-issued CLASS-CUP geometry. Kept separate from generic
    /// pattern geometry so all nine pivots and Cup-specific levels survive
    /// durable attribution and replay grouping without reconstruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cup_geometry: Option<crate::StructureCupGeometry>,
    /// Causal ATR price unit used to compute the sweep penetration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atr_at_sweep: Option<f64>,
    /// Causal ATR price unit used by non-sweep structural detectors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atr_at_structure: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub penetration_atr: Option<f64>,
    /// Normalized tolerance used by a confirmed structural retest, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retest_tolerance_atr: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation_bars: Option<u8>,
    /// Number of the source-defined H1/H2 or L1/L2 continuation attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_number: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trend_swing_occurrence_at_ms: Option<[u64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trend_swing_confirmation_at_ms: Option<[u64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub countertrend_close_at_ms: Option<u64>,
    /// Compact per-arm Scout lineage carried into Learning. Raw executable
    /// paths remain in the durable Scout observation store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scout_arm_evidence: Option<StructureScoutArmEvidence>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StructureScoutArmEvidence {
    pub schema_version: u16,
    pub request_id: String,
    pub comparison_id: String,
    pub arm_id: String,
    pub arm_role: String,
    pub signal_timestamp_ms: u64,
    pub evaluated_timestamp_ms: u64,
    pub hypothesis: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_anchor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_price: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_buffer_atr: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_anchor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_price: Option<f64>,
    pub source_quote_path_digest: Option<String>,
    pub quote_fx_path_digest: Option<String>,
    pub modeled_cost_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterfactual_path: Option<StructureScoutCounterfactualPath>,
    pub blockers: Vec<String>,
}

/// Catalogue-agnostic executable evidence attached to one baseline, candidate,
/// or abstention arm. Modeled eligibility and actual order disposition remain
/// distinct fields and cannot substitute for each other.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ExecutableAlternativeEvidence {
    pub schema_version: u16,
    pub symbol: String,
    pub opportunity_cluster_id: String,
    pub comparison_id: String,
    pub arm_id: String,
    pub arm_role: String,
    pub signal_timestamp_ms: u64,
    pub decision_timestamp_ms: u64,
    pub evaluated_timestamp_ms: u64,
    pub disposition: ExecutableEvidenceDisposition,
    pub certification_eligible: bool,
    pub synthetic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_quote: Option<ExecutableEvidenceQuote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_quote: Option<ExecutableEvidenceQuote>,
    pub quote_path_evidence: serde_json::Value,
    pub depth_evidence: ExecutableEvidenceSlot,
    pub modeled_fill_eligibility: ExecutableEvidenceSlot,
    pub actual_fill_disposition: ExecutableEvidenceSlot,
    pub fee_evidence: ExecutableEvidenceSlot,
    pub slippage_evidence: ExecutableEvidenceSlot,
    pub fx_evidence: ExecutableEvidenceSlot,
    pub exit_trigger_execution: ExecutableEvidenceSlot,
    pub exit_cost_evidence: ExecutableEvidenceSlot,
    pub blockers: Vec<String>,
}

impl ExecutableAlternativeEvidence {
    /// Trust the payload for certification only when every required slot has
    /// source-backed evidence. Synthetic fixtures are always rejected.
    pub fn is_certification_eligible(&self) -> bool {
        self.certification_eligible && !self.synthetic && self.is_source_lineage_complete()
    }

    /// Validate source shape independently of whether evidence came from a
    /// production source or a synthetic test fixture.
    pub fn is_source_lineage_complete(&self) -> bool {
        if self.disposition == ExecutableEvidenceDisposition::Abstention {
            return self.is_explicit_no_order_complete();
        }
        self.schema_version == 1
            && self.disposition == ExecutableEvidenceDisposition::Complete
            && bounded_identity(&self.symbol)
            && bounded_identity(&self.opportunity_cluster_id)
            && self.quote_path_evidence["symbol"].as_str() == Some(self.symbol.as_str())
            && bounded_identity(&self.comparison_id)
            && bounded_identity(&self.arm_id)
            && matches!(
                self.arm_role.as_str(),
                "baseline" | "candidate" | "variant" | "context"
            )
            && self.signal_timestamp_ms <= self.evaluated_timestamp_ms
            && self.signal_timestamp_ms <= self.decision_timestamp_ms
            && self.decision_timestamp_ms <= self.evaluated_timestamp_ms
            && self
                .entry_quote
                .as_ref()
                .is_some_and(ExecutableEvidenceQuote::is_valid)
            && self
                .exit_quote
                .as_ref()
                .is_some_and(ExecutableEvidenceQuote::is_valid)
            && self
                .entry_quote
                .as_ref()
                .zip(self.exit_quote.as_ref())
                .is_some_and(|(entry, exit)| {
                    entry.source_epoch == exit.source_epoch
                        && entry.timestamp_ms <= exit.timestamp_ms
                        && entry.timestamp_ms <= self.decision_timestamp_ms
                        && self.decision_timestamp_ms <= exit.timestamp_ms
                        && exit.timestamp_ms <= self.evaluated_timestamp_ms
                })
            && self
                .entry_quote
                .as_ref()
                .zip(self.exit_quote.as_ref())
                .is_some_and(|(entry, exit)| {
                    executable_quote_path_is_valid(&self.quote_path_evidence, entry, exit)
                })
            && [
                &self.depth_evidence,
                &self.modeled_fill_eligibility,
                &self.actual_fill_disposition,
                &self.fee_evidence,
                &self.slippage_evidence,
                &self.fx_evidence,
                &self.exit_cost_evidence,
            ]
            .into_iter()
            .all(ExecutableEvidenceSlot::is_source_backed)
            && self
                .depth_evidence
                .evidence
                .as_ref()
                .is_some_and(|evidence| {
                    evidence["status"] == "complete" && has_source_lineage(evidence)
                })
            && self
                .modeled_fill_eligibility
                .evidence
                .as_ref()
                .is_some_and(|evidence| {
                    matches!(
                        evidence["eligibility"].as_str(),
                        Some("eligible" | "ineligible")
                    ) && evidence["model_id"]
                        .as_str()
                        .is_some_and(|value| !value.is_empty())
                        && has_source_lineage(&evidence["source_lineage"])
                })
            && self
                .actual_fill_disposition
                .evidence
                .as_ref()
                .is_some_and(|evidence| {
                    evidence["execution_kind"] == "actual"
                        && matches!(
                            evidence["disposition"].as_str(),
                            Some("filled" | "partially_filled" | "nonfill" | "rejected")
                        )
                        && (bounded_identity(
                            evidence["source_order_id"].as_str().unwrap_or_default(),
                        ) || bounded_identity(
                            evidence["source_execution_id"].as_str().unwrap_or_default(),
                        ))
                        && has_source_lineage(evidence)
                })
            && actual_execution_has_exit_path(self)
            && self.blockers.is_empty()
    }

    /// An abstention is a completed decision record, never an execution or a
    /// promotable return. Its durable assignment receipt proves that no order
    /// was submitted; execution-only cost and exit slots must say why they do
    /// not apply instead of claiming zero fills or fabricated costs.
    fn is_explicit_no_order_complete(&self) -> bool {
        let receipt = self.actual_fill_disposition.evidence.as_ref();
        self.schema_version == 1
            && !self.synthetic
            && !self.certification_eligible
            && bounded_identity(&self.symbol)
            && bounded_identity(&self.opportunity_cluster_id)
            && bounded_identity(&self.comparison_id)
            && bounded_identity(&self.arm_id)
            && self.arm_role == "abstention"
            && self.signal_timestamp_ms <= self.decision_timestamp_ms
            && self.decision_timestamp_ms <= self.evaluated_timestamp_ms
            && self.blockers.is_empty()
            && receipt.is_some_and(|receipt| {
                receipt["execution_kind"] == "assignment"
                    && receipt["disposition"] == "no_order"
                    && self.actual_fill_disposition.source_system.as_deref()
                        == Some("autotrader_scout_assignment")
                    && receipt["request_id"].as_str().is_some_and(bounded_identity)
                    && receipt["assignment_hash"]
                        .as_str()
                        .is_some_and(|hash| hash.starts_with("sha256:") && hash.len() == 71)
                    && receipt["source_insight_event_id"]
                        .as_str()
                        .is_some_and(|event_id| valid_source_insight_event_id(event_id))
                    && receipt["profile_id"].as_str().is_some_and(bounded_identity)
                    && receipt["profile_version"]
                        .as_u64()
                        .is_some_and(|version| version > 0)
                    && receipt["opportunity_cluster_id"].as_str()
                        == Some(self.opportunity_cluster_id.as_str())
                    && receipt["comparison_id"].as_str() == Some(self.comparison_id.as_str())
                    && receipt["arm_id"].as_str() == Some(self.arm_id.as_str())
                    && receipt["arm_role"] == "abstention"
                    && receipt["decision_time_ms"].as_u64() == Some(self.decision_timestamp_ms)
                    && receipt["reserved_notional_usd"].as_f64() == Some(0.0)
                    && receipt["reserved_stop_risk_usd"].as_f64() == Some(0.0)
                    && receipt["pair_notional_budget_usd"]
                        .as_f64()
                        .is_some_and(|budget| budget.is_finite() && budget >= 0.0)
                    && receipt["pair_stop_risk_budget_usd"]
                        .as_f64()
                        .is_some_and(|budget| budget.is_finite() && budget >= 0.0)
            })
            && matches!(
                self.depth_evidence.status,
                ExecutableEvidenceSlotStatus::NotRequired
            )
            && self
                .depth_evidence
                .reason
                .as_deref()
                .is_some_and(|reason| reason == "explicit_no_order_no_depth_consumed")
            && matches!(
                self.modeled_fill_eligibility.status,
                ExecutableEvidenceSlotStatus::NotRequired
            )
            && self
                .modeled_fill_eligibility
                .reason
                .as_deref()
                .is_some_and(|reason| reason == "explicit_no_order_no_fill_model_run")
            && matches!(
                self.actual_fill_disposition.status,
                ExecutableEvidenceSlotStatus::Available
            )
            && [
                &self.fee_evidence,
                &self.slippage_evidence,
                &self.fx_evidence,
                &self.exit_trigger_execution,
                &self.exit_cost_evidence,
            ]
            .into_iter()
            .all(|slot| {
                matches!(slot.status, ExecutableEvidenceSlotStatus::NotRequired)
                    && slot
                        .reason
                        .as_deref()
                        .is_some_and(|reason| reason == "explicit_no_order_no_execution_cost")
            })
    }

    pub fn matches_opportunity_cluster(&self, expected_cluster_id: &str) -> bool {
        bounded_identity(expected_cluster_id) && self.opportunity_cluster_id == expected_cluster_id
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutableEvidenceDisposition {
    Complete,
    Incomplete,
    Stale,
    Rejected,
    Baseline,
    Abstention,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ExecutableEvidenceQuote {
    pub source_system: String,
    pub source_epoch: String,
    pub source_cursor: u64,
    pub source_record_id: String,
    pub timestamp_ms: u64,
    pub bid: f64,
    pub ask: f64,
}

impl ExecutableEvidenceQuote {
    fn is_valid(&self) -> bool {
        !self.source_system.trim().is_empty()
            && !self.source_epoch.trim().is_empty()
            && self.source_cursor > 0
            && !self.source_record_id.trim().is_empty()
            && self.bid.is_finite()
            && self.bid > 0.0
            && self.ask.is_finite()
            && self.ask >= self.bid
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ExecutableEvidenceSlot {
    pub status: ExecutableEvidenceSlotStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_system: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ExecutableEvidenceSlot {
    fn is_source_backed(&self) -> bool {
        match self.status {
            ExecutableEvidenceSlotStatus::Available => {
                self.source_system
                    .as_deref()
                    .is_some_and(|source| !source.trim().is_empty())
                    && self.evidence.as_ref().is_some_and(has_source_lineage)
            }
            ExecutableEvidenceSlotStatus::NotRequired => self
                .reason
                .as_deref()
                .is_some_and(|reason| !reason.trim().is_empty()),
            _ => false,
        }
    }
}

fn bounded_identity(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

fn has_source_lineage(value: &serde_json::Value) -> bool {
    if !value.is_object() {
        return false;
    }
    let epoch = value
        .get("source_epoch")
        .or_else(|| value.get("sourceEpoch"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|item| !item.trim().is_empty());
    let cursor = value
        .get("source_cursor")
        .or_else(|| value.get("sourceCursor"))
        .and_then(serde_json::Value::as_u64)
        .is_some_and(|item| item > 0);
    let record = value
        .get("source_record_id")
        .or_else(|| value.get("sourceRecordId"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|item| !item.trim().is_empty());
    if epoch && cursor && record {
        return true;
    }
    value.as_object().is_some_and(|fields| {
        fields
            .values()
            .any(|child| child.is_object() && has_source_lineage(child))
    })
}

fn executable_quote_path_is_valid(
    path: &serde_json::Value,
    entry: &ExecutableEvidenceQuote,
    exit: &ExecutableEvidenceQuote,
) -> bool {
    let Some(events) = path["sourceEvents"].as_array() else {
        return false;
    };
    let actual_maximum_gap_ms = events
        .windows(2)
        .filter_map(|pair| {
            pair[0]["timestampMs"]
                .as_u64()
                .zip(pair[1]["timestampMs"].as_u64())
                .map(|(left, right)| right.saturating_sub(left))
        })
        .max()
        .unwrap_or_default();
    let valid_event = |event: &serde_json::Value| {
        event["sourceSystem"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
            && event["sourceEpoch"].as_str() == Some(entry.source_epoch.as_str())
            && event["sourceCursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > 0)
            && event["sourceRecordId"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && event["timestampMs"]
                .as_u64()
                .is_some_and(|time| time >= entry.timestamp_ms && time <= exit.timestamp_ms)
            && event["bid"]
                .as_f64()
                .is_some_and(|price| price.is_finite() && price > 0.0)
            && event["ask"].as_f64().is_some_and(|price| {
                price.is_finite() && price >= event["bid"].as_f64().unwrap_or_default()
            })
    };
    path["schemaVersion"] == 1
        && path["status"] == "complete"
        && path["sourceSystem"].as_str() == Some(entry.source_system.as_str())
        && path["sourceEpoch"].as_str() == Some(entry.source_epoch.as_str())
        && path["entryQuote"]["sourceRecordId"].as_str() == Some(entry.source_record_id.as_str())
        && path["exitQuote"]["sourceRecordId"].as_str() == Some(exit.source_record_id.as_str())
        && evidence_quote_matches(&path["entryQuote"], entry)
        && evidence_quote_matches(&path["exitQuote"], exit)
        && path["coverage"]["sourceEpoch"].as_str() == Some(entry.source_epoch.as_str())
        && path["coverage"]["eventCount"].as_u64() == Some(events.len() as u64)
        && path["coverage"]["sourceCursorStart"]
            .as_u64()
            .is_some_and(|value| value > 0)
        && path["coverage"]["sourceCursorEnd"]
            .as_u64()
            .is_some_and(|value| {
                value
                    >= path["coverage"]["sourceCursorStart"]
                        .as_u64()
                        .unwrap_or_default()
            })
        && path["coverage"]["sourceCursorStart"].as_u64()
            == events
                .first()
                .and_then(|event| event["sourceCursor"].as_u64())
        && path["coverage"]["sourceCursorEnd"].as_u64()
            == events
                .last()
                .and_then(|event| event["sourceCursor"].as_u64())
        && path["coverage"]["maximumGapMs"]
            .as_u64()
            .zip(
                path["coverage"]["sampleIntervalMs"]
                    .as_u64()
                    .zip(path["coverage"]["freshnessMaxAgeMs"].as_u64()),
            )
            .is_some_and(|(gap, (sample, freshness))| {
                actual_maximum_gap_ms <= gap && gap <= sample.saturating_add(freshness)
            })
        && !events.is_empty()
        && path["symbol"].as_str().is_some_and(bounded_identity)
        && events.first().is_some_and(valid_event)
        && events.last().is_some_and(valid_event)
        && events.iter().all(valid_event)
        && events.windows(2).all(|pair| {
            pair[0]["timestampMs"]
                .as_u64()
                .zip(pair[1]["timestampMs"].as_u64())
                .is_some_and(|(left, right)| right >= left)
                && pair[0]["sourceCursor"]
                    .as_u64()
                    .zip(pair[1]["sourceCursor"].as_u64())
                    .is_some_and(|(left, right)| right >= left)
        })
        && path["coverage"]["sourceEventIdsSha256"]
            .as_str()
            .is_some_and(|digest| digest.starts_with("sha256:") && digest.len() == 71)
}

fn evidence_quote_matches(value: &serde_json::Value, quote: &ExecutableEvidenceQuote) -> bool {
    value["sourceSystem"].as_str() == Some(quote.source_system.as_str())
        && value["sourceEpoch"].as_str() == Some(quote.source_epoch.as_str())
        && value["sourceCursor"].as_u64() == Some(quote.source_cursor)
        && value["sourceRecordId"].as_str() == Some(quote.source_record_id.as_str())
        && value["timestampMs"].as_u64() == Some(quote.timestamp_ms)
        && value["bid"].as_f64() == Some(quote.bid)
        && value["ask"].as_f64() == Some(quote.ask)
}

fn actual_execution_has_exit_path(evidence: &ExecutableAlternativeEvidence) -> bool {
    let Some(fill) = evidence.actual_fill_disposition.evidence.as_ref() else {
        return false;
    };
    let Some(disposition) = fill["disposition"].as_str() else {
        return false;
    };
    match disposition {
        "nonfill" | "rejected" => {
            evidence.exit_trigger_execution.status == ExecutableEvidenceSlotStatus::NotRequired
        }
        "filled" | "partially_filled" => {
            let slot = &evidence.exit_trigger_execution;
            slot.is_source_backed()
                && slot.evidence.as_ref().is_some_and(|path| {
                    let triggered = path["trigger_kind"]
                        .as_str()
                        .is_some_and(|value| !value.is_empty())
                        && path["trigger_timestamp_ms"]
                            .as_u64()
                            .is_some_and(|timestamp| {
                                timestamp >= evidence.decision_timestamp_ms
                                    && timestamp <= evidence.evaluated_timestamp_ms
                            })
                        && path["source_record_id"]
                            .as_str()
                            .is_some_and(|value| !value.is_empty());
                    let no_trigger = path["observation_window_complete"] == true
                        && path["trigger_kind"] == "none"
                        && path["path_status"] == "complete"
                        && has_source_lineage(path);
                    triggered || no_trigger
                })
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutableEvidenceSlotStatus {
    Available,
    Missing,
    Stale,
    Rejected,
    NotRequired,
}

/// Quote-trigger evidence projected from a Scout arm. It does not represent
/// an executable order, fill, or realized return.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StructureScoutCounterfactualPath {
    pub status: String,
    pub observation_window_complete: bool,
    pub fallback: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_side: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_timestamp_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_quote_price: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_record_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_end_timestamp_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl StructureScoutArmEvidence {
    pub fn is_valid(&self) -> bool {
        let bounded_text = |value: &str| !value.trim().is_empty() && value.len() <= 256;
        self.schema_version == 1
            && [
                self.request_id.as_str(),
                self.comparison_id.as_str(),
                self.arm_id.as_str(),
                self.hypothesis.as_str(),
                self.status.as_str(),
                self.modeled_cost_status.as_str(),
            ]
            .into_iter()
            .all(|value| !value.trim().is_empty() && value.len() <= 256)
            && matches!(self.arm_role.as_str(), "baseline" | "context")
            && matches!(self.status.as_str(), "incomplete" | "stale" | "untested")
            && self
                .stop_price
                .is_none_or(|value| value.is_finite() && value > 0.0)
            && self
                .stop_buffer_atr
                .is_none_or(|value| value.is_finite() && (0.05..=1.0).contains(&value))
            && self
                .target_price
                .is_none_or(|value| value.is_finite() && value > 0.0)
            && self
                .source_quote_path_digest
                .as_deref()
                .is_none_or(is_sha256)
            && self.quote_fx_path_digest.as_deref().is_none_or(is_sha256)
            && self.counterfactual_path.as_ref().is_none_or(|path| {
                let side_is_valid = path.executable_side.as_deref().is_none_or(|value| {
                    matches!(
                        value,
                        "bid" | "ask" | "sell_bid_for_long" | "buy_ask_for_short"
                    )
                });
                let trigger_is_valid = path.trigger_timestamp_ms.is_none_or(|trigger| {
                    path.observation_end_timestamp_ms
                        .is_none_or(|end| trigger <= end)
                });
                let trigger_fields_are_valid = path
                    .trigger_kind
                    .as_deref()
                    .is_some_and(|value| matches!(value, "stop" | "target"))
                    && side_is_valid
                    && path.trigger_timestamp_ms.is_some()
                    && path
                        .trigger_quote_price
                        .is_some_and(|value| value.is_finite() && value > 0.0)
                    && path.source_record_id.as_deref().is_some_and(bounded_text)
                    && path.observation_end_timestamp_ms.is_some()
                    && trigger_is_valid;
                matches!(path.fallback.as_str(), "unchanged_baseline" | "none")
                    && path.reason.as_deref().is_none_or(bounded_text)
                    && match path.status.as_str() {
                        "triggered" => trigger_fields_are_valid,
                        "no_trigger" => {
                            side_is_valid
                                && path.trigger_kind.is_none()
                                && path.trigger_timestamp_ms.is_none()
                                && path.trigger_quote_price.is_none()
                                && path.source_record_id.is_none()
                                && path.observation_end_timestamp_ms.is_some()
                                && path.reason.as_deref().is_some_and(bounded_text)
                        }
                        "incomplete" | "stale" | "unavailable" => true,
                        _ => false,
                    }
            })
            && self.blockers.len() <= 64
            && self
                .blockers
                .iter()
                .all(|blocker| !blocker.trim().is_empty() && blocker.len() <= 256)
    }
}

impl StructureAttributionContext {
    /// Drop occurrence-specific geometry when grouping repeated opportunities
    /// into a reusable policy identity. Full geometry stays on attribution.
    pub fn policy_scope(&self) -> Self {
        Self {
            timeframe: self.timeframe.clone(),
            direction: self.direction.clone(),
            market_regime: self.market_regime.clone(),
            horizon_seconds: self.horizon_seconds,
            ..Self::default()
        }
    }

    pub fn is_valid(&self) -> bool {
        let nonempty = |value: &str| !value.trim().is_empty() && value.len() <= 256;
        self.timeframe.as_deref().is_none_or(nonempty)
            && self.direction.as_deref().is_none_or(|value| {
                matches!(value, "long" | "short" | "bullish" | "bearish" | "neutral")
            })
            && self
                .market_regime
                .as_deref()
                .is_none_or(|value| matches!(value, "range" | "trend" | "volatile" | "mixed"))
            && self.horizon_seconds.is_none_or(|value| value > 0)
            && self
                .level
                .is_none_or(|value| value.is_finite() && value > 0.0)
            && self
                .sweep_extreme
                .is_none_or(|value| value.is_finite() && value > 0.0)
            && self
                .target_level
                .is_none_or(|value| value.is_finite() && value > 0.0)
            && self.structure_geometry.as_ref().is_none_or(|geometry| {
                let (Some((t1, p1)), Some((t2, p2)), Some((t3, p3)), Some(invalidation)) = (
                    geometry.point1,
                    geometry.point2,
                    geometry.point3,
                    geometry.invalidation_level,
                ) else {
                    return false;
                };
                let pivots_valid = geometry.pivots.as_ref().is_none_or(|pivots| {
                    pivots.len() == 5
                        && pivots
                            .windows(2)
                            .all(|pair| pair[0].0 > 0 && pair[0].0 < pair[1].0)
                        && geometry.point1 == Some(pivots[0])
                        && geometry.point2 == Some(pivots[2])
                        && geometry.point3 == Some(pivots[4])
                        && pivots.last().is_some_and(|(_, price)| {
                            (invalidation - price).abs()
                                <= f64::EPSILON * invalidation.abs().max(price.abs()).max(1.0) * 8.0
                        })
                        && pivots
                            .iter()
                            .all(|(_, price)| price.is_finite() && *price > 0.0)
                });
                t1 > 0
                    && t1 < t2
                    && t2 < t3
                    && [p1, p2, p3, invalidation]
                        .into_iter()
                        .all(|value| value.is_finite() && value > 0.0)
                    && (geometry.pivots.is_some()
                        || (invalidation - p1).abs()
                            <= f64::EPSILON * invalidation.abs().max(p1.abs()).max(1.0) * 8.0)
                    && pivots_valid
            })
            && self
                .structure_pattern_geometry
                .as_ref()
                .is_none_or(|geometry| {
                    let Some((pivots, detected, confirmed, observed, anchor, invalidation)) =
                        geometry
                            .pivots
                            .as_ref()
                            .zip(geometry.pivot_detection_at_ms.as_ref())
                            .zip(geometry.pivot_confirmation_at_ms.as_ref())
                            .and_then(|((pivots, detected), confirmed)| {
                                Some((
                                    pivots,
                                    detected,
                                    confirmed,
                                    geometry.observed_at_ms?,
                                    geometry.invalidation_anchor_index?,
                                    geometry.invalidation_level?,
                                ))
                            })
                    else {
                        return false;
                    };
                    let expected_count = match geometry.detector_id.as_str() {
                        "CLASS-DOUBLE:v1" => 4,
                        "CLASS-HS:v1" => 5,
                        "CLASS-TRIPLE:v1" => 6,
                        "CLASS-CHANNEL:v1" => 4,
                        "CLASS-RECTANGLE:v1" => 4,
                        "CLASS-ASCENDING-TRIANGLE:v1"
                        | "CLASS-DESCENDING-TRIANGLE:v1"
                        | "CLASS-SYMMETRIC-TRIANGLE:v1"
                        | "CLASS-RISING-WEDGE:v1"
                        | "CLASS-FALLING-WEDGE:v1" => 4,
                        "HARM-ABCD:v1" => 4,
                        _ => return false,
                    };
                    if pivots.len() != expected_count
                        || detected.len() != expected_count
                        || confirmed.len() != expected_count
                    {
                        return false;
                    }
                    let lifecycle = geometry
                        .occurred_at_ms
                        .zip(geometry.detected_at_ms)
                        .zip(geometry.confirmed_at_ms)
                        .zip(geometry.expiry_at_ms)
                        .is_some_and(|(((occurred, detected_at), confirmed_at), expiry)| {
                            occurred > 0
                                && occurred <= detected_at
                                && detected_at <= confirmed_at
                                && confirmed_at <= observed
                                && expiry >= confirmed_at
                                && geometry
                                    .invalidated_at_ms
                                    .is_none_or(|at| confirmed_at <= at && at <= observed)
                                && geometry
                                    .expired_at_ms
                                    .is_none_or(|at| expiry < at && at <= observed)
                                && !(geometry.invalidated_at_ms.is_some()
                                    && geometry.expired_at_ms.is_some())
                        });
                    let anchor_valid = if geometry.detector_id.contains("-TRIANGLE:v1")
                        || matches!(
                            geometry.detector_id.as_str(),
                            "CLASS-RISING-WEDGE:v1" | "CLASS-FALLING-WEDGE:v1"
                        ) {
                        matches!(anchor, 2 | 3)
                    } else if geometry.detector_id == "CLASS-CHANNEL:v1" {
                        anchor < expected_count
                    } else if geometry.detector_id == "CLASS-RECTANGLE:v1" {
                        matches!(anchor, 2 | 3)
                    } else if geometry.detector_id == "HARM-ABCD:v1" {
                        anchor == 3
                    } else if geometry.detector_id == "CLASS-TRIPLE:v1" {
                        matches!(anchor, 1 | 3 | 5)
                    } else if expected_count == 4 {
                        matches!(anchor, 1 | 3)
                    } else {
                        anchor == 2
                    };
                    let same_price = |left: f64, right: f64| {
                        (left - right).abs()
                            <= f64::EPSILON * left.abs().max(right.abs()).max(1.0) * 8.0
                    };
                    let triangle = geometry.detector_id.contains("-TRIANGLE:v1");
                    let wedge = matches!(
                        geometry.detector_id.as_str(),
                        "CLASS-RISING-WEDGE:v1" | "CLASS-FALLING-WEDGE:v1"
                    );
                    let harmonic = geometry.detector_id == "HARM-ABCD:v1";
                    let converging_provenance_valid = if triangle || wedge {
                        let highs = if pivots[0].1 > pivots[1].1 {
                            [pivots[0], pivots[2]]
                        } else {
                            [pivots[1], pivots[3]]
                        };
                        let lows = if pivots[0].1 < pivots[1].1 {
                            [pivots[0], pivots[2]]
                        } else {
                            [pivots[1], pivots[3]]
                        };
                        let (Some(occurred), Some(detected_at), Some(confirmed_at)) = (
                            geometry.occurred_at_ms,
                            geometry.detected_at_ms,
                            geometry.confirmed_at_ms,
                        ) else {
                            return false;
                        };
                        let latest_pivot_confirmation = confirmed.iter().copied().max();
                        let latest_pivot_detection = detected.iter().copied().max();
                        let upper_boundary_remains_above_lower = highs
                            .iter()
                            .all(|high| lows.iter().all(|low| high.1 > low.1));
                        let shape_valid = match geometry.detector_id.as_str() {
                            "CLASS-ASCENDING-TRIANGLE:v1" => lows[1].1 > lows[0].1,
                            "CLASS-DESCENDING-TRIANGLE:v1" => highs[1].1 < highs[0].1,
                            "CLASS-SYMMETRIC-TRIANGLE:v1" => {
                                highs[1].1 < highs[0].1 && lows[1].1 > lows[0].1
                            }
                            "CLASS-RISING-WEDGE:v1" | "CLASS-FALLING-WEDGE:v1" => {
                                let high_slope =
                                    (highs[1].1 - highs[0].1) / (highs[1].0 - highs[0].0) as f64;
                                let low_slope =
                                    (lows[1].1 - lows[0].1) / (lows[1].0 - lows[0].0) as f64;
                                let slopes_converge = high_slope < low_slope;
                                let direction_valid =
                                    if geometry.detector_id == "CLASS-RISING-WEDGE:v1" {
                                        high_slope > 0.0 && low_slope > 0.0
                                    } else {
                                        high_slope < 0.0 && low_slope < 0.0
                                    };
                                direction_valid && slopes_converge
                            }
                            _ => false,
                        };
                        occurred == pivots[0].0
                            && Some(detected_at) == latest_pivot_detection
                            && latest_pivot_confirmation.is_some_and(|latest| {
                                confirmed_at > latest && confirmed_at <= observed
                            })
                            && upper_boundary_remains_above_lower
                            && shape_valid
                    } else {
                        true
                    };
                    let pattern_valid =
                        match (geometry.detector_id.as_str(), self.direction.as_deref()) {
                            ("CLASS-DOUBLE:v1", Some("bearish")) => {
                                pivots[0].1 < pivots[1].1
                                    && pivots[2].1 < pivots[1].1
                                    && pivots[2].1 < pivots[3].1
                                    && same_price(invalidation, pivots[1].1.max(pivots[3].1))
                                    && geometry
                                        .target_level
                                        .is_none_or(|target| target < pivots[2].1)
                            }
                            ("CLASS-DOUBLE:v1", Some("bullish")) => {
                                pivots[0].1 > pivots[1].1
                                    && pivots[2].1 > pivots[1].1
                                    && pivots[2].1 > pivots[3].1
                                    && same_price(invalidation, pivots[1].1.min(pivots[3].1))
                                    && geometry
                                        .target_level
                                        .is_none_or(|target| target > pivots[2].1)
                            }
                            ("CLASS-HS:v1", Some("bearish")) => {
                                pivots[0].1 < pivots[2].1
                                    && pivots[4].1 < pivots[2].1
                                    && same_price(invalidation, pivots[2].1)
                                    && geometry
                                        .target_level
                                        .is_none_or(|target| target < pivots[3].1)
                            }
                            ("CLASS-HS:v1", Some("bullish")) => {
                                pivots[0].1 > pivots[2].1
                                    && pivots[4].1 > pivots[2].1
                                    && same_price(invalidation, pivots[2].1)
                                    && geometry
                                        .target_level
                                        .is_none_or(|target| target > pivots[3].1)
                            }
                            ("CLASS-TRIPLE:v1", Some("bearish")) => {
                                class_triple_pattern_geometry_is_valid(geometry, "bearish")
                            }
                            ("CLASS-TRIPLE:v1", Some("bullish")) => {
                                class_triple_pattern_geometry_is_valid(geometry, "bullish")
                            }
                            ("CLASS-CHANNEL:v1", Some("bullish")) => {
                                let high_first =
                                    pivots[0].1 > pivots[1].1 && pivots[2].1 > pivots[3].1;
                                let low_first =
                                    pivots[0].1 < pivots[1].1 && pivots[2].1 < pivots[3].1;
                                (high_first
                                    && pivots[2].1 > pivots[0].1
                                    && pivots[3].1 > pivots[1].1
                                    && anchor == 3
                                    && same_price(invalidation, pivots[3].1))
                                    || (low_first
                                        && pivots[2].1 > pivots[0].1
                                        && pivots[3].1 > pivots[1].1
                                        && anchor == 2
                                        && same_price(invalidation, pivots[2].1))
                            }
                            ("CLASS-CHANNEL:v1", Some("bearish")) => {
                                let high_first =
                                    pivots[0].1 > pivots[1].1 && pivots[2].1 > pivots[3].1;
                                let low_first =
                                    pivots[0].1 < pivots[1].1 && pivots[2].1 < pivots[3].1;
                                (high_first
                                    && pivots[2].1 < pivots[0].1
                                    && pivots[3].1 < pivots[1].1
                                    && anchor == 2
                                    && same_price(invalidation, pivots[2].1))
                                    || (low_first
                                        && pivots[2].1 < pivots[0].1
                                        && pivots[3].1 < pivots[1].1
                                        && anchor == 3
                                        && same_price(invalidation, pivots[3].1))
                            }
                            ("CLASS-RECTANGLE:v1", Some("bullish" | "bearish")) => {
                                class_rectangle_pattern_geometry_is_valid(
                                    geometry,
                                    self.direction.as_deref().unwrap_or_default(),
                                )
                            }
                            ("CLASS-ASCENDING-TRIANGLE:v1", Some("bullish")) => {
                                let lower_to = if pivots[1].1 < pivots[0].1 { 3 } else { 2 };
                                anchor == lower_to
                                    && geometry.target_level.is_some_and(|target| {
                                        target.is_finite() && target > invalidation
                                    })
                            }
                            ("CLASS-ASCENDING-TRIANGLE:v1", Some("bearish")) => {
                                let upper_to = if pivots[1].1 > pivots[0].1 { 3 } else { 2 };
                                anchor == upper_to
                                    && geometry.target_level.is_some_and(|target| {
                                        target.is_finite() && target < invalidation
                                    })
                            }
                            ("CLASS-DESCENDING-TRIANGLE:v1", Some("bullish")) => {
                                let lower_to = if pivots[1].1 < pivots[0].1 { 3 } else { 2 };
                                anchor == lower_to
                                    && geometry.target_level.is_some_and(|target| {
                                        target.is_finite() && target > invalidation
                                    })
                            }
                            ("CLASS-DESCENDING-TRIANGLE:v1", Some("bearish")) => {
                                let upper_to = if pivots[1].1 > pivots[0].1 { 3 } else { 2 };
                                anchor == upper_to
                                    && geometry.target_level.is_some_and(|target| {
                                        target.is_finite() && target < invalidation
                                    })
                            }
                            ("CLASS-SYMMETRIC-TRIANGLE:v1", Some("bullish")) => {
                                let lower_to = if pivots[1].1 < pivots[0].1 { 3 } else { 2 };
                                anchor == lower_to
                                    && geometry.target_level.is_some_and(|target| {
                                        target.is_finite() && target > invalidation
                                    })
                            }
                            ("CLASS-SYMMETRIC-TRIANGLE:v1", Some("bearish")) => {
                                let upper_to = if pivots[1].1 > pivots[0].1 { 3 } else { 2 };
                                anchor == upper_to
                                    && geometry.target_level.is_some_and(|target| {
                                        target.is_finite() && target < invalidation
                                    })
                            }
                            ("CLASS-RISING-WEDGE:v1", Some("bullish"))
                            | ("CLASS-FALLING-WEDGE:v1", Some("bullish")) => {
                                let lower_to = if pivots[1].1 < pivots[0].1 { 3 } else { 2 };
                                anchor == lower_to
                                    && geometry.target_level.is_some_and(|target| {
                                        target.is_finite() && target > invalidation
                                    })
                            }
                            ("CLASS-RISING-WEDGE:v1", Some("bearish"))
                            | ("CLASS-FALLING-WEDGE:v1", Some("bearish")) => {
                                let upper_to = if pivots[1].1 > pivots[0].1 { 3 } else { 2 };
                                anchor == upper_to
                                    && geometry.target_level.is_some_and(|target| {
                                        target.is_finite() && target < invalidation
                                    })
                            }
                            ("HARM-ABCD:v1", Some("bullish" | "bearish")) => {
                                harmonic_abcd_pattern_geometry_is_valid(
                                    geometry,
                                    self.direction.as_deref().unwrap_or_default(),
                                )
                            }
                            _ => false,
                        };
                    observed > 0
                        && pivots.len() == expected_count
                        && detected.len() == expected_count
                        && confirmed.len() == expected_count
                        && pivots
                            .windows(2)
                            .all(|pair| pair[0].0 > 0 && pair[0].0 < pair[1].0)
                        && pivots
                            .iter()
                            .all(|(at, price)| *at <= observed && price.is_finite() && *price > 0.0)
                        && detected
                            .iter()
                            .zip(pivots)
                            .all(|(at, (pivot_at, _))| *at >= *pivot_at && *at <= observed)
                        && confirmed
                            .iter()
                            .zip(detected)
                            .all(|(confirmed_at, detected_at)| {
                                *confirmed_at >= *detected_at && *confirmed_at <= observed
                            })
                        && anchor_valid
                        && converging_provenance_valid
                        && pattern_valid
                        && geometry.harmonic_geometry.is_some() == harmonic
                        && (!wedge
                            || (geometry.invalidated_at_ms.is_none()
                                && geometry.expired_at_ms.is_none()))
                        && invalidation.is_finite()
                        && invalidation > 0.0
                        && geometry
                            .target_level
                            .is_none_or(|target| target.is_finite() && target > 0.0)
                        && lifecycle
                })
            && self.cup_geometry.as_ref().is_none_or(|geometry| {
                let (
                    Some(pivots),
                    Some(detected),
                    Some(confirmed),
                    Some(rim),
                    Some(base),
                    Some(invalidation),
                    Some(target),
                    Some(occurred),
                    Some(detected_at),
                    Some(confirmed_at),
                    Some(expiry),
                ) = (
                    geometry.pivots.as_ref(),
                    geometry.pivot_detection_at_ms.as_ref(),
                    geometry.pivot_confirmation_at_ms.as_ref(),
                    geometry.rim_level,
                    geometry.base_level,
                    geometry.invalidation_level,
                    geometry.target_level,
                    geometry.occurred_at_ms,
                    geometry.detected_at_ms,
                    geometry.confirmed_at_ms,
                    geometry.expiry_at_ms,
                )
                else {
                    return false;
                };
                let latest_detection = detected.iter().copied().max();
                let latest_confirmation = confirmed.iter().copied().max();
                pivots.len() == 9
                    && detected.len() == 9
                    && confirmed.len() == 9
                    && pivots
                        .windows(2)
                        .all(|pair| pair[0].0 > 0 && pair[0].0 < pair[1].0)
                    && pivots
                        .iter()
                        .all(|(at, price)| *at > 0 && price.is_finite() && *price > 0.0)
                    && detected
                        .iter()
                        .zip(pivots)
                        .all(|(at, (pivot_at, _))| *at >= *pivot_at)
                    && confirmed
                        .iter()
                        .zip(detected)
                        .all(|(confirmed_at, detected_at)| confirmed_at >= detected_at)
                    && [rim, base, invalidation, target]
                        .into_iter()
                        .all(|value| value.is_finite() && value > 0.0)
                    && pivots[1].1 == rim
                    && pivots[4].1 == base
                    && pivots[7].1 == rim
                    && rim > base
                    && invalidation < rim
                    && target > rim
                    && occurred > 0
                    && occurred <= detected_at
                    && detected_at <= confirmed_at
                    && latest_detection == Some(detected_at)
                    && latest_confirmation.is_some_and(|latest| latest < confirmed_at)
                    && self.level == Some(rim)
                    && self.target_level == Some(target)
                    && self.occurred_at_ms == Some(occurred)
                    && self.detected_at_ms == Some(detected_at)
                    && self.confirmed_at_ms == Some(confirmed_at)
                    && self.expiry_at_ms == Some(expiry)
                    && expiry >= confirmed_at
                    && geometry
                        .invalidated_at_ms
                        .is_none_or(|at| confirmed_at <= at && at <= expiry)
                    && geometry.expired_at_ms.is_none_or(|at| expiry < at)
                    && !(geometry.invalidated_at_ms.is_some() && geometry.expired_at_ms.is_some())
            })
            && self.target_level.is_none_or(|target| {
                self.level
                    .zip(self.direction.as_deref())
                    .is_some_and(|(level, direction)| match direction {
                        "bullish" | "long" => target > level,
                        "bearish" | "short" => target < level,
                        _ => false,
                    })
            })
            && self
                .atr_at_sweep
                .is_none_or(|value| value.is_finite() && value > 0.0)
            && self
                .atr_at_structure
                .is_none_or(|value| value.is_finite() && value > 0.0)
            && self
                .retest_tolerance_atr
                .is_none_or(|value| value.is_finite() && (0.0..=1.0).contains(&value))
            && self
                .scout_arm_evidence
                .as_ref()
                .is_none_or(StructureScoutArmEvidence::is_valid)
            && self
                .penetration_atr
                .is_none_or(|value| value.is_finite() && value >= 0.0)
            && self.confirmation_bars.is_none_or(|value| value > 0)
            && match self.attempt_number {
                None => {
                    self.trend_swing_occurrence_at_ms.is_none()
                        && self.trend_swing_confirmation_at_ms.is_none()
                        && self.countertrend_close_at_ms.is_none()
                }
                Some(1..=2) => {
                    self.level.is_some()
                        && self.occurred_at_ms.is_some()
                        && self.direction.as_deref().is_some_and(|direction| {
                            matches!(direction, "bullish" | "bearish" | "long" | "short")
                        })
                        && self
                            .trend_swing_occurrence_at_ms
                            .zip(self.trend_swing_confirmation_at_ms)
                            .zip(self.countertrend_close_at_ms.zip(self.occurred_at_ms))
                            .is_some_and(
                                |((occurrences, confirmations), (countertrend, signal))| {
                                    occurrences.windows(2).all(|pair| pair[0] < pair[1])
                                        && confirmations.windows(2).all(|pair| pair[0] < pair[1])
                                        && occurrences
                                            .iter()
                                            .zip(confirmations.iter())
                                            .all(|(occurred, confirmed)| occurred <= confirmed)
                                        && confirmations[3] <= countertrend
                                        && countertrend < signal
                                },
                            )
                }
                Some(_) => false,
            }
            && self
                .detected_at_ms
                .zip(self.occurred_at_ms)
                .is_none_or(|(detected, occurred)| detected >= occurred)
            && self
                .confirmed_at_ms
                .zip(self.detected_at_ms)
                .is_none_or(|(confirmed, detected)| confirmed >= detected)
            && self
                .expiry_at_ms
                .zip(self.confirmed_at_ms)
                .is_none_or(|(expiry, confirmed)| expiry >= confirmed)
    }
}

/// Validates the complete six-pivot causal geometry emitted by CLASS-TRIPLE.
/// The first pivot establishes the prior move; the remaining five alternate
/// three extrema and two reactions. ATR-bounded equality is authenticated by
/// the exact source detector/parameter identity and cannot be recomputed from
/// the projected geometry alone.
fn class_triple_pattern_geometry_is_valid(
    geometry: &crate::StructurePatternGeometry,
    direction: &str,
) -> bool {
    if geometry.detector_id != "CLASS-TRIPLE:v1"
        || !matches!(direction, "bullish" | "bearish")
        || geometry.invalidated_at_ms.is_some()
        || geometry.expired_at_ms.is_some()
    {
        return false;
    }
    let (
        Some(pivots),
        Some(detected),
        Some(confirmed),
        Some(observed),
        Some(anchor),
        Some(invalidation),
        Some(target),
        Some(occurred),
        Some(detected_at),
        Some(confirmed_at),
        Some(expiry),
    ) = (
        geometry.pivots.as_ref(),
        geometry.pivot_detection_at_ms.as_ref(),
        geometry.pivot_confirmation_at_ms.as_ref(),
        geometry.observed_at_ms,
        geometry.invalidation_anchor_index,
        geometry.invalidation_level,
        geometry.target_level,
        geometry.occurred_at_ms,
        geometry.detected_at_ms,
        geometry.confirmed_at_ms,
        geometry.expiry_at_ms,
    )
    else {
        return false;
    };
    if pivots.len() != 6 || detected.len() != 6 || confirmed.len() != 6 {
        return false;
    }
    let (prior, first, reaction_one, second, reaction_two, third) = (
        pivots[0], pivots[1], pivots[2], pivots[3], pivots[4], pivots[5],
    );
    let highs = [first.1, second.1, third.1];
    let same_price = |left: f64, right: f64| {
        (left - right).abs() <= f64::EPSILON * left.abs().max(right.abs()).max(1.0) * 8.0
    };
    let causal = pivots
        .iter()
        .all(|(at, price)| *at > 0 && *at <= observed && price.is_finite() && *price > 0.0)
        && pivots.windows(2).all(|pair| pair[0].0 < pair[1].0)
        && detected
            .iter()
            .zip(pivots)
            .all(|(at, (pivot_at, _))| *at >= *pivot_at && *at <= observed)
        && confirmed
            .iter()
            .zip(detected)
            .all(|(at, detected_at)| *at >= *detected_at && *at <= observed)
        && occurred == prior.0
        && detected_at == *detected.iter().max().unwrap_or(&0)
        && confirmed_at > *confirmed.iter().max().unwrap_or(&0)
        && confirmed_at <= observed
        && expiry >= confirmed_at;
    if !causal {
        return false;
    }
    match direction {
        "bearish" => {
            let edge = highs.into_iter().fold(f64::NEG_INFINITY, f64::max);
            let neckline_span = reaction_two.0.saturating_sub(reaction_one.0);
            let neckline = reaction_one.1
                + (reaction_two.1 - reaction_one.1)
                    * confirmed_at.saturating_sub(reaction_one.0) as f64
                    / neckline_span.max(1) as f64;
            let height =
                (first.1 + second.1 + third.1) / 3.0 - (reaction_one.1 + reaction_two.1) / 2.0;
            let expected_target = neckline - height;
            prior.1 < first.1
                && reaction_one.1 < first.1.max(second.1)
                && reaction_two.1 < second.1.max(third.1)
                && second.1 > reaction_one.1
                && second.1 > reaction_two.1
                && anchor
                    == [1, 3, 5][highs
                        .iter()
                        .position(|price| same_price(*price, edge))
                        .unwrap_or(0)]
                && same_price(invalidation, edge)
                && height > 0.0
                && expected_target.is_finite()
                && expected_target > 0.0
                && same_price(target, expected_target)
        }
        "bullish" => {
            let lows = [first.1, second.1, third.1];
            let edge = lows.into_iter().fold(f64::INFINITY, f64::min);
            let neckline_span = reaction_two.0.saturating_sub(reaction_one.0);
            let neckline = reaction_one.1
                + (reaction_two.1 - reaction_one.1)
                    * confirmed_at.saturating_sub(reaction_one.0) as f64
                    / neckline_span.max(1) as f64;
            let height =
                (reaction_one.1 + reaction_two.1) / 2.0 - (first.1 + second.1 + third.1) / 3.0;
            let expected_target = neckline + height;
            prior.1 > first.1
                && reaction_one.1 > first.1.min(second.1)
                && reaction_two.1 > second.1.min(third.1)
                && second.1 < reaction_one.1
                && second.1 < reaction_two.1
                && anchor
                    == [1, 3, 5][lows
                        .iter()
                        .position(|price| same_price(*price, edge))
                        .unwrap_or(0)]
                && same_price(invalidation, edge)
                && height > 0.0
                && expected_target.is_finite()
                && expected_target > 0.0
                && same_price(target, expected_target)
        }
        _ => false,
    }
}

/// Validates the complete causal geometry currently emitted by the
/// CLASS-RECTANGLE source detector. The source supplies four chronological
/// alternating swings and uses the opposite confirmed boundary as
/// invalidation; the measured-width target is projected from the same two
/// source lines at the breakout close.
fn class_rectangle_pattern_geometry_is_valid(
    geometry: &crate::StructurePatternGeometry,
    direction: &str,
) -> bool {
    if geometry.detector_id != "CLASS-RECTANGLE:v1"
        || !matches!(direction, "bullish" | "bearish")
        || geometry.invalidated_at_ms.is_some()
        || geometry.expired_at_ms.is_some()
    {
        return false;
    }
    let (
        Some(pivots),
        Some(detected),
        Some(confirmed),
        Some(observed),
        Some(anchor),
        Some(invalidation),
        Some(target),
        Some(occurred),
        Some(detected_at),
        Some(confirmed_at),
        Some(expiry),
    ) = (
        geometry.pivots.as_ref(),
        geometry.pivot_detection_at_ms.as_ref(),
        geometry.pivot_confirmation_at_ms.as_ref(),
        geometry.observed_at_ms,
        geometry.invalidation_anchor_index,
        geometry.invalidation_level,
        geometry.target_level,
        geometry.occurred_at_ms,
        geometry.detected_at_ms,
        geometry.confirmed_at_ms,
        geometry.expiry_at_ms,
    )
    else {
        return false;
    };
    if pivots.len() != 4 || detected.len() != 4 || confirmed.len() != 4 {
        return false;
    }
    let same_price = |left: f64, right: f64| {
        (left - right).abs() <= f64::EPSILON * left.abs().max(right.abs()).max(1.0) * 8.0
    };
    let prices_valid = pivots
        .iter()
        .all(|(_, price)| price.is_finite() && *price > 0.0);
    let times_valid = pivots
        .windows(2)
        .all(|pair| pair[0].0 > 0 && pair[0].0 < pair[1].0)
        && pivots.iter().all(|(at, _)| *at <= observed)
        && detected
            .iter()
            .zip(pivots)
            .all(|(detected_at, (pivot_at, _))| {
                *detected_at >= *pivot_at && *detected_at <= observed
            })
        && confirmed
            .iter()
            .zip(detected)
            .all(|(confirmed_at, detected_at)| {
                *confirmed_at >= *detected_at && *confirmed_at <= observed
            });
    let first_orientation = pivots[0].1 > pivots[1].1
        && pivots[0].1 > pivots[3].1
        && pivots[2].1 > pivots[1].1
        && pivots[2].1 > pivots[3].1;
    let mirrored_orientation = pivots[1].1 > pivots[0].1
        && pivots[1].1 > pivots[2].1
        && pivots[3].1 > pivots[0].1
        && pivots[3].1 > pivots[2].1;
    if !prices_valid
        || !times_valid
        || first_orientation == mirrored_orientation
        || occurred != pivots[0].0
        || detected_at != *detected.iter().max().unwrap_or(&0)
        || confirmed_at <= *confirmed.iter().max().unwrap_or(&u64::MAX)
        || confirmed_at > observed
        || expiry < confirmed_at
        || observed > expiry
        || !invalidation.is_finite()
        || invalidation <= 0.0
        || !target.is_finite()
        || target <= 0.0
    {
        return false;
    }

    let (high_indices, low_indices) = if first_orientation {
        ([0, 2], [1, 3])
    } else {
        ([1, 3], [0, 2])
    };
    let upper = [pivots[high_indices[0]], pivots[high_indices[1]]];
    let lower = [pivots[low_indices[0]], pivots[low_indices[1]]];
    let (expected_anchor, expected_invalidation) = if direction == "bullish" {
        let index = low_indices[1];
        (index, pivots[index].1)
    } else {
        let index = high_indices[1];
        (index, pivots[index].1)
    };
    if anchor != expected_anchor || !same_price(invalidation, expected_invalidation) {
        return false;
    }

    let line_value_at = |line: [(u64, f64); 2]| -> Option<f64> {
        let duration = line[1].0.checked_sub(line[0].0)?;
        if duration == 0 || confirmed_at < line[0].0 {
            return None;
        }
        let value = line[0].1
            + (line[1].1 - line[0].1) / duration as f64
                * confirmed_at.saturating_sub(line[0].0) as f64;
        (value.is_finite() && value > 0.0).then_some(value)
    };
    let (Some(upper_at_breakout), Some(lower_at_breakout)) =
        (line_value_at(upper), line_value_at(lower))
    else {
        return false;
    };
    let width = upper_at_breakout - lower_at_breakout;
    if !width.is_finite() || width <= 0.0 {
        return false;
    }
    let expected_target = if direction == "bullish" {
        upper_at_breakout + width
    } else {
        lower_at_breakout - width
    };
    expected_target.is_finite() && expected_target > 0.0 && same_price(target, expected_target)
}

fn harmonic_abcd_pattern_geometry_is_valid(
    geometry: &crate::StructurePatternGeometry,
    direction: &str,
) -> bool {
    if geometry.detector_id != "HARM-ABCD:v1"
        || geometry.invalidated_at_ms.is_some()
        || geometry.expired_at_ms.is_some()
        || !matches!(direction, "bullish" | "bearish")
    {
        return false;
    }
    let (Some(pivots), Some(detected), Some(confirmed), Some(observed), Some(harmonic)) = (
        geometry.pivots.as_ref(),
        geometry.pivot_detection_at_ms.as_ref(),
        geometry.pivot_confirmation_at_ms.as_ref(),
        geometry.observed_at_ms,
        geometry.harmonic_geometry.as_ref(),
    ) else {
        return false;
    };
    if pivots.len() != 4 || detected.len() != 4 || confirmed.len() != 4 {
        return false;
    }
    let same_price = |left: f64, right: f64| {
        (left - right).abs() <= f64::EPSILON * left.abs().max(right.abs()).max(1.0) * 8.0
    };
    let is_bullish = direction == "bullish";
    let orientation = if is_bullish {
        pivots[0].1 > pivots[1].1 && pivots[2].1 > pivots[1].1 && pivots[2].1 > pivots[3].1
    } else {
        pivots[0].1 < pivots[1].1 && pivots[2].1 < pivots[1].1 && pivots[2].1 < pivots[3].1
    };
    let ab = (pivots[1].1 - pivots[0].1).abs();
    let bc = (pivots[2].1 - pivots[1].1).abs();
    let cd = (pivots[3].1 - pivots[2].1).abs();
    if !orientation || !ab.is_finite() || ab <= f64::EPSILON || bc <= f64::EPSILON {
        return false;
    }
    let bc_ab = bc / ab;
    let cd_ab = cd / ab;
    let cd_bc = cd / bc;
    let exact_map = |map: &BTreeMap<String, f64>, expected: &[(&str, f64)]| {
        map.len() == expected.len()
            && expected.iter().all(|(key, value)| {
                map.get(*key)
                    .is_some_and(|actual| actual.is_finite() && same_price(*actual, *value))
            })
    };
    let residual_equal_leg = (cd_ab - 1.0).abs();
    let residual_reciprocal = (cd_bc - 1.0 / bc_ab).abs();
    let (Some(zone_lower), Some(zone_upper), Some(zone_atr)) = (
        harmonic.completion_zone_lower,
        harmonic.completion_zone_upper,
        harmonic.completion_zone_atr,
    ) else {
        return false;
    };
    let projected_d = if is_bullish {
        pivots[2].1 - ab
    } else {
        pivots[2].1 + ab
    };
    let half_width = zone_atr * 0.25;
    let expected_lower = projected_d - half_width;
    let expected_upper = projected_d + half_width;
    let target = geometry.target_level.unwrap_or(f64::NAN);
    let invalidation = geometry.invalidation_level.unwrap_or(f64::NAN);
    let expected_invalidation = if is_bullish { zone_lower } else { zone_upper };
    bc_ab.is_finite()
        && (0.382..=0.886).contains(&bc_ab)
        && cd_ab.is_finite()
        && (0.90..=1.10).contains(&cd_ab)
        && cd_bc.is_finite()
        && exact_map(
            &harmonic.measured_ratios,
            &[("bc_ab", bc_ab), ("cd_ab", cd_ab), ("cd_bc", cd_bc)],
        )
        && exact_map(
            &harmonic.ratio_residuals,
            &[
                ("cd_ab_to_equal_leg", residual_equal_leg),
                ("cd_bc_to_reciprocal_bc_ab", residual_reciprocal),
            ],
        )
        && residual_equal_leg <= 0.10
        && residual_reciprocal <= 0.10 / bc_ab
        && zone_atr.is_finite()
        && zone_atr > 0.0
        && zone_lower.is_finite()
        && zone_upper.is_finite()
        && zone_lower > 0.0
        && zone_upper > zone_lower
        && same_price(zone_upper - zone_lower, zone_atr * 0.50)
        && same_price(zone_lower, expected_lower)
        && same_price(zone_upper, expected_upper)
        && pivots[3].1 >= zone_lower
        && pivots[3].1 <= zone_upper
        && geometry.invalidation_anchor_index == Some(3)
        && same_price(invalidation, expected_invalidation)
        && same_price(target, pivots[2].1)
        && if is_bullish {
            target > invalidation
        } else {
            target < invalidation
        }
        && geometry.occurred_at_ms == Some(pivots[0].0)
        && geometry.detected_at_ms == detected.iter().copied().max()
        && confirmed
            .iter()
            .zip(detected)
            .all(|(confirmed_at, detected_at)| {
                *confirmed_at >= *detected_at && *confirmed_at <= observed
            })
        && geometry.confirmed_at_ms.is_some_and(|at| {
            at > confirmed.iter().copied().max().unwrap_or(u64::MAX) && at <= observed
        })
}

/// Pattern/detector identity for policy aggregates spanning many opportunities.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StructurePolicyIdentity {
    pub schema_version: String,
    pub catalogue_id: String,
    pub detector_id: String,
    pub detector_version: String,
    pub variant_id: String,
    pub parameters_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<BTreeMap<String, f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<StructureAttributionContext>,
}

impl StructurePolicyIdentity {
    pub const SCHEMA_VERSION: &'static str = "structure_policy_identity:v1";

    pub fn is_valid(&self) -> bool {
        let nonempty = |value: &str| !value.trim().is_empty() && value.len() <= 256;
        self.schema_version == Self::SCHEMA_VERSION
            && [
                self.catalogue_id.as_str(),
                self.detector_id.as_str(),
                self.detector_version.as_str(),
                self.variant_id.as_str(),
            ]
            .into_iter()
            .all(nonempty)
            && is_sha256(&self.parameters_sha256)
            && self.parameters.as_ref().is_none_or(|parameters| {
                parameters.len() <= 64
                    && parameters.iter().all(|(key, value)| {
                        !key.trim().is_empty() && key.len() <= 128 && value.is_finite()
                    })
                    && StructureAttribution::parameters_sha256_for(parameters)
                        == self.parameters_sha256
            })
            && self
                .context
                .as_ref()
                .is_none_or(StructureAttributionContext::is_valid)
    }

    pub fn has_verified_parameters(&self) -> bool {
        self.parameters.as_ref().is_some_and(|parameters| {
            parameters.len() <= 64
                && parameters.iter().all(|(key, value)| {
                    !key.trim().is_empty() && key.len() <= 128 && value.is_finite()
                })
                && StructureAttribution::parameters_sha256_for(parameters) == self.parameters_sha256
        })
    }
}

impl StructureAttribution {
    pub const SCHEMA_VERSION: &'static str = "structure_attribution:v1";

    /// Validate either a legacy detector occurrence ID or the exact
    /// length-delimited producer-owned canonical root emitted by Insights.
    /// The producer root is preserved verbatim; it is not reduced to an alias.
    pub fn is_valid_opportunity_cluster_id(value: &str) -> bool {
        if value.len() > 256 {
            return false;
        }
        fn valid_component(value: &str) -> bool {
            !value.is_empty()
                && value.len() <= 128
                && value.is_ascii()
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        }

        if value.len() == 36
            && value.starts_with("op1-")
            && value[4..]
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return true;
        }

        let Some(mut remaining) = value.strip_prefix("producer-opportunity:v1:") else {
            return false;
        };
        for index in 0..3 {
            let Some((encoded_length, after_length)) = remaining.split_once(':') else {
                return false;
            };
            let Ok(length) = encoded_length.parse::<usize>() else {
                return false;
            };
            if length == 0 || length > 128 || encoded_length != length.to_string() {
                return false;
            }
            let Some(component) = after_length.get(..length) else {
                return false;
            };
            if !valid_component(component) {
                return false;
            }
            remaining = &after_length[length..];
            if index < 2 {
                let Some(after_separator) = remaining.strip_prefix(':') else {
                    return false;
                };
                remaining = after_separator;
            }
        }
        remaining.is_empty()
    }

    /// Hashes the bounded numeric detector parameters using canonical
    /// BTreeMap JSON encoding, shared by producers and ingress validation.
    pub fn parameters_sha256_for(parameters: &BTreeMap<String, f64>) -> String {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(parameters).unwrap_or_default();
        format!("sha256:{:x}", Sha256::digest(bytes))
    }

    fn canonical_triangle_contract(&self) -> bool {
        let (catalogue_id, shape) = match self.detector_id.as_str() {
            "CLASS-ASCENDING-TRIANGLE:v1" => ("CLASS-ASCENDING-TRIANGLE", 1.0),
            "CLASS-DESCENDING-TRIANGLE:v1" => ("CLASS-DESCENDING-TRIANGLE", 2.0),
            "CLASS-SYMMETRIC-TRIANGLE:v1" => ("CLASS-SYMMETRIC-TRIANGLE", 3.0),
            _ => return true,
        };
        let expected = BTreeMap::from([
            ("confirmed_shared_high_low_trendlines", 1.0),
            ("confirmed_pivots", 4.0),
            ("triangle_shape", shape),
            ("maximum_flat_boundary_slope_atr", 0.25),
            ("minimum_converging_boundary_slope_atr", 0.25),
            ("minimum_initial_width_atr", 0.5),
            ("maximum_initial_width_atr", 8.0),
            ("minimum_width_reduction_fraction", 0.10),
            ("strict_closed_bar_breakout", 1.0),
            ("expiry_bars_after_line_confirmation", 10.0),
            ("expiry_bars_after_breakout", 10.0),
            ("pivot_left", 2.0),
            ("pivot_right", 2.0),
        ]);
        self.catalogue_id == catalogue_id
            && self.variant_id == "default"
            && self.parameters.as_ref().is_some_and(|parameters| {
                parameters.len() == expected.len()
                    && expected.iter().all(|(key, value)| {
                        parameters.get(*key).is_some_and(|actual| actual == value)
                    })
            })
    }

    fn canonical_wedge_contract(&self) -> bool {
        let (catalogue_id, shape) = match self.detector_id.as_str() {
            "CLASS-RISING-WEDGE:v1" => ("CLASS-RISING-WEDGE", 1.0),
            "CLASS-FALLING-WEDGE:v1" => ("CLASS-FALLING-WEDGE", 2.0),
            _ => return true,
        };
        let expected = BTreeMap::from([
            ("confirmed_pivots", 4.0),
            ("wedge_shape", shape),
            ("minimum_converging_boundary_slope_atr", 0.25),
            ("minimum_initial_width_atr", 0.5),
            ("maximum_initial_width_atr", 8.0),
            ("minimum_width_reduction_fraction", 0.10),
            ("expiry_bars_after_line_confirmation", 10.0),
            ("expiry_bars_after_breakout", 10.0),
            ("pivot_left", 2.0),
            ("pivot_right", 2.0),
        ]);
        self.catalogue_id == catalogue_id
            && self.variant_id == "default"
            && self.parameters.as_ref().is_some_and(|parameters| {
                parameters.len() == expected.len()
                    && expected.iter().all(|(key, value)| {
                        parameters.get(*key).is_some_and(|actual| actual == value)
                    })
            })
    }

    fn canonical_triple_contract(&self) -> bool {
        if self.detector_id != "CLASS-TRIPLE:v1" {
            return true;
        }
        let expected = BTreeMap::from([
            ("confirmed_pivots", 6.0),
            ("maximum_extreme_difference_atr", 0.25),
            ("minimum_reaction_depth_atr", 0.75),
            ("minimum_prior_extension_atr", 0.75),
            ("minimum_reaction_separation_bars", 2.0),
            ("maximum_formation_bars", 100.0),
            ("confirmation_close_strictly_beyond_projected_neckline", 1.0),
            ("invalidation_strictly_beyond_outer_extreme", 1.0),
            ("expiry_bars_after_third_extreme_confirmation", 20.0),
            ("pivot_left", 2.0),
            ("pivot_right", 2.0),
        ]);
        self.catalogue_id == "CLASS-TRIPLE"
            && self.detector_version == "CLASS-TRIPLE:v1"
            && self.variant_id == "default"
            && self.parameters.as_ref().is_some_and(|parameters| {
                parameters.len() == expected.len()
                    && expected.iter().all(|(key, value)| {
                        parameters.get(*key).is_some_and(|actual| actual == value)
                    })
            })
    }

    fn canonical_harmonic_contract(&self) -> bool {
        if self.detector_id != "HARM-ABCD:v1" {
            return true;
        }
        let expected = BTreeMap::from([
            ("confirmed_pivots", 4.0),
            ("bc_ab_min", 0.382),
            ("bc_ab_max", 0.886),
            ("cd_ab_target", 1.0),
            ("cd_ab_tolerance", 0.10),
            ("completion_zone_width_atr", 0.50),
            ("expiry_bars_after_completion", 10.0),
            ("pivot_left", 2.0),
            ("pivot_right", 2.0),
        ]);
        self.catalogue_id == "HARM-ABCD"
            && self.detector_version == "HARM-ABCD:v1"
            && self.variant_id == "default"
            && self.parameters.as_ref().is_some_and(|parameters| {
                parameters.len() == expected.len()
                    && expected.iter().all(|(key, value)| {
                        parameters.get(*key).is_some_and(|actual| actual == value)
                    })
            })
    }

    fn canonical_fakey_contract(&self) -> bool {
        if self.detector_id != "CONT-FAKEY:v1" {
            return true;
        }
        let expected = BTreeMap::from([
            ("bars_required", 3.0),
            ("inside_bar_containment_inclusive", 1.0),
            ("single_boundary_break_only", 1.0),
            ("breakout_close_strictly_beyond_boundary", 1.0),
            ("reentry_close_inclusive_inside_range", 1.0),
            ("maximum_reentry_bars", 5.0),
            ("invalidation_close_beyond_failed_break_extreme", 1.0),
            ("expiry_bars_after_breakout", 5.0),
        ]);
        let Some(context) = self.context.as_ref() else {
            return false;
        };
        let Some((occurred, detected, confirmed, expiry)) = context
            .occurred_at_ms
            .zip(context.detected_at_ms)
            .zip(context.confirmed_at_ms)
            .zip(context.expiry_at_ms)
            .map(|(((occurred, detected), confirmed), expiry)| {
                (occurred, detected, confirmed, expiry)
            })
        else {
            return false;
        };
        self.catalogue_id == "CONT-FAKEY"
            && self.detector_version == "CONT-FAKEY:v1"
            && self.variant_id == "default"
            && self.parameters.as_ref().is_some_and(|parameters| {
                parameters.len() == expected.len()
                    && expected.iter().all(|(key, value)| {
                        parameters.get(*key).is_some_and(|actual| actual == value)
                    })
            })
            && context.timeframe.as_deref() == Some("60000ms")
            && context
                .direction
                .as_deref()
                .is_some_and(|direction| matches!(direction, "bullish" | "bearish"))
            && context
                .level
                .is_some_and(|level| level.is_finite() && level > 0.0)
            && occurred > 0
            && occurred < detected
            && detected == confirmed
            && confirmed < expiry
            && context.sweep_extreme.is_none()
            && context.target_level.is_none()
            && context.structure_geometry.is_none()
            && context.structure_pattern_geometry.is_none()
            && context.cup_geometry.is_none()
            && context.atr_at_sweep.is_none()
            && context.atr_at_structure.is_none()
            && context.penetration_atr.is_none()
            && context.retest_tolerance_atr.is_none()
            && context.confirmation_bars.is_none()
            && context.attempt_number.is_none()
            && context.trend_swing_occurrence_at_ms.is_none()
            && context.trend_swing_confirmation_at_ms.is_none()
            && context.countertrend_close_at_ms.is_none()
    }

    pub fn is_valid(&self) -> bool {
        let nonempty = |value: &str| !value.trim().is_empty() && value.len() <= 256;
        self.schema_version == Self::SCHEMA_VERSION
            && [
                self.catalogue_id.as_str(),
                self.detector_id.as_str(),
                self.detector_version.as_str(),
                self.variant_id.as_str(),
            ]
            .into_iter()
            .all(nonempty)
            // Persisted detector-specific attributions historically accepted
            // bounded opaque occurrence IDs. Keep that contract unchanged;
            // the stricter producer-root validator is applied at live
            // producer-projection ingress instead.
            && nonempty(&self.opportunity_cluster_id)
            && self.parameters_sha256.starts_with("sha256:")
            && self.parameters_sha256.len() == 71
            && self.parameters_sha256[7..]
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            && self.parameters.as_ref().is_none_or(|parameters| {
                parameters.len() <= 64
                    && parameters
                        .iter()
                        .all(|(key, value)| nonempty(key) && key.len() <= 128 && value.is_finite())
                    && Self::parameters_sha256_for(parameters) == self.parameters_sha256
            })
            && matches!(
                self.arm_role.as_str(),
                "baseline" | "context" | "confirmation" | "abstain"
            )
            && self
                .context
                .as_ref()
                .is_none_or(StructureAttributionContext::is_valid)
            && self.context.as_ref().is_none_or(|context| {
                context
                    .structure_pattern_geometry
                    .as_ref()
                    .is_none_or(|geometry| {
                        geometry.detector_id == self.detector_id
                            && geometry.harmonic_geometry.is_some()
                                == (self.detector_id == "HARM-ABCD:v1")
                    })
                    && context.cup_geometry.is_some() == (self.detector_id == "CLASS-CUP:v1")
            })
            && (self.detector_id != "CLASS-CUP:v1"
                || self
                    .context
                    .as_ref()
                    .is_some_and(|context| context.cup_geometry.is_some()))
            && (self.detector_id != "HARM-ABCD:v1"
                || self.context.as_ref().is_some_and(|context| {
                    context
                        .structure_pattern_geometry
                        .as_ref()
                        .is_some_and(|geometry| geometry.harmonic_geometry.is_some())
                }))
            && self.canonical_triangle_contract()
            && self.canonical_wedge_contract()
            && self.canonical_triple_contract()
            && self.canonical_harmonic_contract()
            && self.canonical_fakey_contract()
    }

    pub fn has_verified_parameters(&self) -> bool {
        self.parameters.as_ref().is_some_and(|parameters| {
            parameters.len() <= 64
                && parameters.iter().all(|(key, value)| {
                    !key.trim().is_empty() && key.len() <= 128 && value.is_finite()
                })
                && Self::parameters_sha256_for(parameters) == self.parameters_sha256
        })
    }
}

impl StructurePolicyReference {
    pub fn matches_profile(&self, profile_id: &str, profile_version: u64) -> bool {
        !self.policy_id.trim().is_empty()
            && self.policy_id.len() <= 256
            && self.policy_version > 0
            && is_sha256(&self.policy_hash)
            && !self.profile_id.trim().is_empty()
            && self.profile_version > 0
            && self.profile_id == profile_id
            && self.profile_version == profile_version
    }
}

#[cfg(test)]
mod structure_attribution_tests {
    use super::*;

    #[test]
    fn accepts_exact_producer_owned_root_without_aliasing_and_rejects_malformed_roots() {
        let causal_id = format!("inside-bar-attempt:v1:{}", "a".repeat(64));
        let root = format!(
            "producer-opportunity:v1:14:feed.okx.trade:10:session-17:{}:{causal_id}",
            causal_id.len()
        );
        assert!(StructureAttribution::is_valid_opportunity_cluster_id(
            "op1-0123456789abcdef0123456789abcdef"
        ));
        assert!(StructureAttribution::is_valid_opportunity_cluster_id(&root));

        let mut attributed = attribution();
        attributed.opportunity_cluster_id = root.clone();
        assert!(attributed.is_valid());
        assert_eq!(attributed.opportunity_cluster_id, root);

        assert!(!StructureAttribution::is_valid_opportunity_cluster_id(
            "producer-opportunity:v1:014:feed.okx.trade:10:session-17:86:inside-bar-attempt:v1:root"
        ));
        assert!(!StructureAttribution::is_valid_opportunity_cluster_id(
            "producer-opportunity:v1:14:feed.okx.trade:10:session-17:86:inside-bar-attempt:v1:root:extra"
        ));
        assert!(!StructureAttribution::is_valid_opportunity_cluster_id(
            "producer-opportunity:v1:4:feed space:10:session-17:86:inside-bar-attempt:v1:root"
        ));
        let oversized_causal_id = format!("episode:{}", "d".repeat(128));
        let oversized_root = format!(
            "producer-opportunity:v1:14:feed.okx.trade:10:session-17:{}:{oversized_causal_id}",
            oversized_causal_id.len()
        );
        assert!(!StructureAttribution::is_valid_opportunity_cluster_id(
            &oversized_root
        ));
    }

    fn attribution() -> StructureAttribution {
        let parameters = BTreeMap::from([("penetration_atr".into(), 0.1)]);
        StructureAttribution {
            schema_version: StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "sfp".into(),
            detector_version: "v1".into(),
            variant_id: "reclaim-close".into(),
            parameters_sha256: StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "cluster-1".into(),
            arm_role: "context".into(),
            context: None,
        }
    }

    fn fakey_attribution() -> StructureAttribution {
        let parameters = BTreeMap::from([
            ("bars_required".into(), 3.0),
            ("inside_bar_containment_inclusive".into(), 1.0),
            ("single_boundary_break_only".into(), 1.0),
            ("breakout_close_strictly_beyond_boundary".into(), 1.0),
            ("reentry_close_inclusive_inside_range".into(), 1.0),
            ("maximum_reentry_bars".into(), 5.0),
            ("invalidation_close_beyond_failed_break_extreme".into(), 1.0),
            ("expiry_bars_after_breakout".into(), 5.0),
        ]);
        StructureAttribution {
            schema_version: StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "CONT-FAKEY".into(),
            detector_id: "CONT-FAKEY:v1".into(),
            detector_version: "CONT-FAKEY:v1".into(),
            variant_id: "default".into(),
            parameters_sha256: StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "op1-0123456789abcdef0123456789abcdef".into(),
            arm_role: "context".into(),
            context: Some(StructureAttributionContext {
                timeframe: Some("60000ms".into()),
                direction: Some("bearish".into()),
                level: Some(102.0),
                occurred_at_ms: Some(179_999),
                detected_at_ms: Some(239_999),
                confirmed_at_ms: Some(239_999),
                expiry_at_ms: Some(480_000),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn fakey_attribution_is_exact_source_lineage_and_rejects_malformed_contracts() {
        let valid = fakey_attribution();
        assert!(valid.is_valid());
        assert!(valid.has_verified_parameters());

        let mut malformed = valid.clone();
        malformed.catalogue_id = "CONT-BP".into();
        assert!(!malformed.is_valid());

        let mut malformed = valid.clone();
        malformed.detector_version = "CONT-FAKEY:v2".into();
        assert!(!malformed.is_valid());

        let mut malformed = valid.clone();
        malformed.variant_id = "breakout-retest".into();
        assert!(!malformed.is_valid());

        let mut malformed = valid.clone();
        malformed
            .parameters
            .as_mut()
            .unwrap()
            .insert("unrecognized".into(), 1.0);
        malformed.parameters_sha256 =
            StructureAttribution::parameters_sha256_for(malformed.parameters.as_ref().unwrap());
        assert!(!malformed.is_valid());

        let mut malformed = valid.clone();
        malformed.context.as_mut().unwrap().direction = Some("sideways".into());
        assert!(!malformed.is_valid());

        let mut malformed = valid.clone();
        malformed.context.as_mut().unwrap().level = Some(f64::NAN);
        assert!(!malformed.is_valid());

        let mut malformed = valid.clone();
        malformed.context.as_mut().unwrap().detected_at_ms = Some(179_999);
        assert!(!malformed.is_valid());

        let mut malformed = valid.clone();
        malformed.context.as_mut().unwrap().expiry_at_ms = Some(239_999);
        assert!(!malformed.is_valid());

        let mut malformed = valid;
        malformed.context.as_mut().unwrap().atr_at_structure = Some(2.0);
        assert!(!malformed.is_valid());

        let mut malformed = fakey_attribution();
        malformed.context.as_mut().unwrap().timeframe = Some("300000ms".into());
        assert!(!malformed.is_valid());

        let mut malformed = fakey_attribution();
        malformed.context.as_mut().unwrap().attempt_number = Some(1);
        assert!(!malformed.is_valid());
    }

    fn class_cup_attribution() -> StructureAttribution {
        let parameters = BTreeMap::from([("confirmed_pivots".into(), 9.0)]);
        let pivots = vec![
            (60_000, 90.0),
            (120_000, 100.0),
            (180_000, 88.0),
            (240_000, 84.0),
            (300_000, 80.0),
            (360_000, 84.0),
            (420_000, 88.0),
            (480_000, 100.0),
            (540_000, 92.0),
        ];
        let geometry = crate::StructureCupGeometry {
            pivots: Some(pivots),
            pivot_detection_at_ms: Some(vec![
                60_000, 120_000, 180_000, 240_000, 300_000, 360_000, 420_000, 480_000, 540_000,
            ]),
            pivot_confirmation_at_ms: Some(vec![
                60_000, 120_000, 180_000, 240_000, 300_000, 360_000, 420_000, 480_000, 540_000,
            ]),
            rim_level: Some(100.0),
            base_level: Some(80.0),
            invalidation_level: Some(92.0),
            target_level: Some(120.0),
            occurred_at_ms: Some(480_000),
            detected_at_ms: Some(540_000),
            confirmed_at_ms: Some(659_999),
            expiry_at_ms: Some(2_340_000),
            ..Default::default()
        };
        StructureAttribution {
            schema_version: StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "CLASS-CUP".into(),
            detector_id: "CLASS-CUP:v1".into(),
            detector_version: "CLASS-CUP:v1".into(),
            variant_id: "default".into(),
            parameters_sha256: StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "op1-0123456789abcdef0123456789abcdef".into(),
            arm_role: "context".into(),
            context: Some(StructureAttributionContext {
                direction: Some("bullish".into()),
                level: Some(100.0),
                target_level: Some(120.0),
                occurred_at_ms: Some(480_000),
                detected_at_ms: Some(540_000),
                confirmed_at_ms: Some(659_999),
                expiry_at_ms: Some(2_340_000),
                cup_geometry: Some(geometry),
                ..Default::default()
            }),
        }
    }

    fn harmonic_attribution(bullish: bool) -> StructureAttribution {
        let parameters = BTreeMap::from([
            ("confirmed_pivots".into(), 4.0),
            ("bc_ab_min".into(), 0.382),
            ("bc_ab_max".into(), 0.886),
            ("cd_ab_target".into(), 1.0),
            ("cd_ab_tolerance".into(), 0.10),
            ("completion_zone_width_atr".into(), 0.50),
            ("expiry_bars_after_completion".into(), 10.0),
            ("pivot_left".into(), 2.0),
            ("pivot_right".into(), 2.0),
        ]);
        let pivots = if bullish {
            vec![(100, 100.0), (200, 90.0), (300, 95.0), (400, 85.0)]
        } else {
            vec![(100, 90.0), (200, 100.0), (300, 95.0), (400, 105.0)]
        };
        let (zone_lower, zone_upper, invalidation) = if bullish {
            (84.5, 85.5, 84.5)
        } else {
            (104.5, 105.5, 105.5)
        };
        let direction = if bullish { "bullish" } else { "bearish" };
        let geometry = crate::StructurePatternGeometry {
            detector_id: "HARM-ABCD:v1".into(),
            observed_at_ms: Some(600),
            pivots: Some(pivots),
            pivot_detection_at_ms: Some(vec![110, 210, 310, 410]),
            pivot_confirmation_at_ms: Some(vec![120, 220, 320, 420]),
            invalidation_anchor_index: Some(3),
            invalidation_level: Some(invalidation),
            target_level: Some(95.0),
            occurred_at_ms: Some(100),
            detected_at_ms: Some(410),
            confirmed_at_ms: Some(500),
            expiry_at_ms: Some(1_100),
            harmonic_geometry: Some(crate::StructureHarmonicGeometry {
                measured_ratios: BTreeMap::from([
                    ("bc_ab".into(), 0.5),
                    ("cd_ab".into(), 1.0),
                    ("cd_bc".into(), 2.0),
                ]),
                ratio_residuals: BTreeMap::from([
                    ("cd_ab_to_equal_leg".into(), 0.0),
                    ("cd_bc_to_reciprocal_bc_ab".into(), 0.0),
                ]),
                completion_zone_lower: Some(zone_lower),
                completion_zone_upper: Some(zone_upper),
                completion_zone_atr: Some(2.0),
            }),
            ..Default::default()
        };
        StructureAttribution {
            schema_version: StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "HARM-ABCD".into(),
            detector_id: "HARM-ABCD:v1".into(),
            detector_version: "HARM-ABCD:v1".into(),
            variant_id: "default".into(),
            parameters_sha256: StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "op1-0123456789abcdef0123456789abcdef".into(),
            arm_role: "context".into(),
            context: Some(StructureAttributionContext {
                direction: Some(direction.into()),
                level: Some(invalidation),
                target_level: Some(95.0),
                occurred_at_ms: Some(100),
                detected_at_ms: Some(410),
                confirmed_at_ms: Some(500),
                expiry_at_ms: Some(1_100),
                structure_pattern_geometry: Some(geometry),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn structure_attribution_is_versioned_and_validates_identity() {
        let valid = attribution();
        assert!(valid.is_valid());
        assert!(valid.has_verified_parameters());
        let encoded = serde_json::to_string(&valid).unwrap();
        let decoded: StructureAttribution = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, valid);

        let mut mismatched = valid;
        mismatched.arm_role = "policy".into();
        assert!(!mismatched.is_valid());
        let mut changed_parameters = attribution();
        changed_parameters
            .parameters
            .as_mut()
            .unwrap()
            .insert("penetration_atr".into(), 0.2);
        assert!(!changed_parameters.is_valid());
        let mut hash_only = attribution();
        hash_only.parameters = None;
        assert!(hash_only.is_valid());
        assert!(!hash_only.has_verified_parameters());
    }

    #[test]
    fn class_cup_attribution_requires_and_retains_exact_nine_pivot_geometry() {
        let source = class_cup_attribution();
        assert!(source.is_valid());
        let encoded = serde_json::to_value(&source).unwrap();
        let decoded: StructureAttribution = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(decoded, source);
        assert!(
            decoded
                .context
                .as_ref()
                .unwrap()
                .policy_scope()
                .cup_geometry
                .is_none()
        );

        let mut missing = encoded.clone();
        missing["context"]["cup_geometry"] = serde_json::Value::Null;
        assert!(
            !serde_json::from_value::<StructureAttribution>(missing)
                .unwrap()
                .is_valid()
        );

        let mut mismatched = encoded;
        mismatched["context"]["cup_geometry"]["pivot_confirmation_at_ms"][8] = 1_000_000.into();
        assert!(
            !serde_json::from_value::<StructureAttribution>(mismatched)
                .unwrap()
                .is_valid()
        );
    }

    #[test]
    fn harm_abcd_attribution_retains_mirrored_canonical_geometry_and_rejects_mismatch() {
        for bullish in [true, false] {
            let source = harmonic_attribution(bullish);
            assert!(source.is_valid());
            assert!(source.has_verified_parameters());
            let encoded = serde_json::to_value(&source).unwrap();
            let decoded: StructureAttribution = serde_json::from_value(encoded.clone()).unwrap();
            assert_eq!(decoded, source);
            assert!(
                decoded
                    .context
                    .as_ref()
                    .unwrap()
                    .structure_pattern_geometry
                    .as_ref()
                    .unwrap()
                    .harmonic_geometry
                    .is_some()
            );
            assert!(
                decoded
                    .context
                    .as_ref()
                    .unwrap()
                    .policy_scope()
                    .structure_pattern_geometry
                    .is_none()
            );

            let mut missing = source.clone();
            missing
                .context
                .as_mut()
                .unwrap()
                .structure_pattern_geometry
                .as_mut()
                .unwrap()
                .harmonic_geometry = None;
            assert!(!missing.is_valid());

            let mut mismatched_ratio = source.clone();
            mismatched_ratio
                .context
                .as_mut()
                .unwrap()
                .structure_pattern_geometry
                .as_mut()
                .unwrap()
                .harmonic_geometry
                .as_mut()
                .unwrap()
                .measured_ratios
                .insert("cd_ab".into(), 1.05);
            assert!(!mismatched_ratio.is_valid());

            let mut extra_ratio = source.clone();
            extra_ratio
                .context
                .as_mut()
                .unwrap()
                .structure_pattern_geometry
                .as_mut()
                .unwrap()
                .harmonic_geometry
                .as_mut()
                .unwrap()
                .ratio_residuals
                .insert("unregistered".into(), 0.0);
            assert!(!extra_ratio.is_valid());

            let mut future_pivot = source.clone();
            future_pivot
                .context
                .as_mut()
                .unwrap()
                .structure_pattern_geometry
                .as_mut()
                .unwrap()
                .pivot_confirmation_at_ms
                .as_mut()
                .unwrap()[3] = 700;
            assert!(!future_pivot.is_valid());
        }

        let mut wrong_variant = harmonic_attribution(true);
        wrong_variant.variant_id = "extended".into();
        assert!(!wrong_variant.is_valid());
    }

    #[test]
    fn legacy_profile_snapshot_defaults_structure_policy_lists() {
        let snapshot: LearnedProfileSnapshot = serde_json::from_value(serde_json::json!({
            "profiles":[],
            "strategy_size_multipliers":{}
        }))
        .unwrap();
        assert!(snapshot.structure_policies.is_empty());
        assert!(snapshot.structure_policy_assessments.is_empty());
        assert!(!snapshot.structure_policy_assessments_truncated);
    }

    #[test]
    fn structure_policy_readiness_round_trips_and_legacy_defaults_to_baseline() {
        let source = attribution();
        let assessment = LearnedStructurePolicyAssessment {
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "profile-btc-v4".into(),
            profile_version: 4,
            direction: Some("bearish".into()),
            market_regime: Some("trend".into()),
            timeframe: Some("60000ms".into()),
            horizon_seconds: Some(60),
            identity: StructurePolicyIdentity {
                schema_version: StructurePolicyIdentity::SCHEMA_VERSION.into(),
                catalogue_id: source.catalogue_id,
                detector_id: source.detector_id,
                detector_version: source.detector_version,
                variant_id: source.variant_id,
                parameters_sha256: source.parameters_sha256,
                parameters: source.parameters,
                context: None,
            },
            action_sha256: None,
            policy_action: None,
            disposition: "positive".into(),
            policy_status: Some("rejected_not_selected".into()),
            publication_eligible: false,
            selected: false,
            baseline_preserved: true,
            qualified_policy_reference: None,
            sample_count: 2,
            opportunity_cluster_count: 2,
            policy_reference: None,
            complete_cost_clusters: 2,
            incomplete_cost_clusters: 0,
            paired_net_delta_mean_percent: Some(0.2),
            paired_net_delta_sample_variance_percent2: Some(0.01),
            uncertainty_status: "nominal_independent_unadjusted".into(),
            evidence_run_id: Some("run-sfp-1".into()),
            source_certificate_id: None,
            source_certificate_hash: None,
            action_certificate: None,
            source_event_ids: vec!["insights:event-1".into()],
            alternative_arm_evidence: Vec::new(),
            blockers: vec!["not_independently_certified".into()],
            as_of_ms: 1_800_000_000_000,
        };
        let encoded = serde_json::to_value(&assessment).unwrap();
        let decoded: LearnedStructurePolicyAssessment =
            serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(decoded, assessment);
        assert_eq!(encoded["policy_status"], "rejected_not_selected");
        assert_eq!(encoded["selected"], false);
        assert_eq!(encoded["baseline_preserved"], true);

        let mut legacy = encoded;
        legacy.as_object_mut().unwrap().remove("policy_status");
        legacy
            .as_object_mut()
            .unwrap()
            .remove("publication_eligible");
        legacy.as_object_mut().unwrap().remove("selected");
        legacy.as_object_mut().unwrap().remove("baseline_preserved");
        legacy
            .as_object_mut()
            .unwrap()
            .remove("qualified_policy_reference");
        let restored: LearnedStructurePolicyAssessment = serde_json::from_value(legacy).unwrap();
        assert_eq!(restored.policy_status, None);
        assert!(!restored.publication_eligible);
        assert!(!restored.selected);
        assert!(restored.baseline_preserved);
        assert!(restored.qualified_policy_reference.is_none());
    }

    #[test]
    fn structure_policy_reference_keeps_profile_identity_separate() {
        let reference = StructurePolicyReference {
            policy_id: "structure-policy-7".into(),
            policy_version: 2,
            policy_hash: format!("sha256:{}", "b".repeat(64)),
            profile_id: "profile-btc-v4".into(),
            profile_version: 4,
        };
        assert!(reference.matches_profile("profile-btc-v4", 4));
        assert!(!reference.matches_profile("profile-btc-v5", 4));

        let legacy: TradeOutcomeLineage = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(legacy.structure_attribution.is_none());
        assert!(legacy.structure_policy_reference.is_none());
    }

    fn rectangle_policy_identity() -> StructurePolicyIdentity {
        let parameters = BTreeMap::from([
            ("shared_confirmed_channel_lines".into(), 1.0),
            ("confirmed_alternating_boundary_interactions".into(), 4.0),
            ("minimum_formation_bars".into(), 10.0),
            ("maximum_formation_bars".into(), 100.0),
            ("maximum_boundary_drift_atr".into(), 0.25),
            ("minimum_width_atr".into(), 0.5),
            ("maximum_width_atr".into(), 8.0),
            ("strict_closed_bar_breakout".into(), 1.0),
            ("invalidation_close_reclaims_rectangle".into(), 1.0),
            ("expiry_bars_after_line_confirmation".into(), 20.0),
        ]);
        StructurePolicyIdentity {
            schema_version: StructurePolicyIdentity::SCHEMA_VERSION.into(),
            catalogue_id: "CLASS-RECTANGLE".into(),
            detector_id: "CLASS-RECTANGLE:v1".into(),
            detector_version: "CLASS-RECTANGLE:v1".into(),
            variant_id: "default".into(),
            parameters_sha256: StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            context: None,
        }
    }

    fn pattern_boundary_policy_identity(pattern_id: &str) -> StructurePolicyIdentity {
        let parameters = match pattern_id {
            "CLASS-TRIPLE" => BTreeMap::from([
                ("confirmed_pivots".into(), 6.0),
                ("maximum_extreme_difference_atr".into(), 0.25),
                ("minimum_reaction_depth_atr".into(), 0.75),
                ("minimum_prior_extension_atr".into(), 0.75),
                ("minimum_reaction_separation_bars".into(), 2.0),
                ("maximum_formation_bars".into(), 100.0),
                (
                    "confirmation_close_strictly_beyond_projected_neckline".into(),
                    1.0,
                ),
                ("invalidation_strictly_beyond_outer_extreme".into(), 1.0),
                ("expiry_bars_after_third_extreme_confirmation".into(), 20.0),
                ("pivot_left".into(), 2.0),
                ("pivot_right".into(), 2.0),
            ]),
            "CLASS-ASCENDING-TRIANGLE"
            | "CLASS-DESCENDING-TRIANGLE"
            | "CLASS-SYMMETRIC-TRIANGLE" => {
                let shape = match pattern_id {
                    "CLASS-ASCENDING-TRIANGLE" => 1.0,
                    "CLASS-DESCENDING-TRIANGLE" => 2.0,
                    _ => 3.0,
                };
                BTreeMap::from([
                    ("confirmed_shared_high_low_trendlines".into(), 1.0),
                    ("confirmed_pivots".into(), 4.0),
                    ("triangle_shape".into(), shape),
                    ("maximum_flat_boundary_slope_atr".into(), 0.25),
                    ("minimum_converging_boundary_slope_atr".into(), 0.25),
                    ("minimum_initial_width_atr".into(), 0.5),
                    ("maximum_initial_width_atr".into(), 8.0),
                    ("minimum_width_reduction_fraction".into(), 0.10),
                    ("strict_closed_bar_breakout".into(), 1.0),
                    ("expiry_bars_after_line_confirmation".into(), 10.0),
                    ("expiry_bars_after_breakout".into(), 10.0),
                    ("pivot_left".into(), 2.0),
                    ("pivot_right".into(), 2.0),
                ])
            }
            "CLASS-RISING-WEDGE" | "CLASS-FALLING-WEDGE" => {
                let shape = if pattern_id == "CLASS-RISING-WEDGE" {
                    1.0
                } else {
                    2.0
                };
                BTreeMap::from([
                    ("confirmed_pivots".into(), 4.0),
                    ("wedge_shape".into(), shape),
                    ("minimum_converging_boundary_slope_atr".into(), 0.25),
                    ("minimum_initial_width_atr".into(), 0.5),
                    ("maximum_initial_width_atr".into(), 8.0),
                    ("minimum_width_reduction_fraction".into(), 0.10),
                    ("expiry_bars_after_line_confirmation".into(), 10.0),
                    ("expiry_bars_after_breakout".into(), 10.0),
                    ("pivot_left".into(), 2.0),
                    ("pivot_right".into(), 2.0),
                ])
            }
            _ => panic!("unsupported boundary test identity"),
        };
        StructurePolicyIdentity {
            schema_version: StructurePolicyIdentity::SCHEMA_VERSION.into(),
            catalogue_id: pattern_id.into(),
            detector_id: format!("{pattern_id}:v1"),
            detector_version: format!("{pattern_id}:v1"),
            variant_id: "default".into(),
            parameters_sha256: StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            context: None,
        }
    }

    #[test]
    fn structure_policy_action_rejects_unsupported_or_unbounded_choices() {
        let action = StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: Some(0.05),
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.05,
            target_anchor: "confirmed_opposing_swing".into(),
            pattern_boundary: None,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
        };
        assert!(action.is_valid());
        assert!(is_sha256(&action.sha256()));

        let mut unsupported_entry = action.clone();
        unsupported_entry.entry_timing = "intrabar_prediction".into();
        assert!(!unsupported_entry.is_valid());
        let mut excessive_buffer = action.clone();
        excessive_buffer.stop_buffer_atr = 1.01;
        assert!(!excessive_buffer.is_valid());
        let mut missing_trailing_pair = action;
        missing_trailing_pair.trailing_distance_percent = Some(0.1);
        assert!(!missing_trailing_pair.is_valid());
    }

    #[test]
    fn pattern_boundary_selector_is_exact_identity_bound_and_legacy_compatible() {
        let mut action = StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "pattern_invalidation".into(),
            stop_buffer_atr: 0.0,
            target_anchor: "pattern_target".into(),
            pattern_boundary: Some(StructurePatternBoundarySelector {
                pattern_id: "CLASS-RECTANGLE".into(),
                stop_anchor: "pattern_invalidation".into(),
                target_anchor: "pattern_target".into(),
            }),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
        };
        assert!(action.is_valid());
        let identity = rectangle_policy_identity();
        assert!(identity.is_valid());
        assert!(identity.has_verified_parameters());
        assert_eq!(
            identity.parameters_sha256,
            "sha256:d5feafecb74cf44fdac1a9be8868e3938e9893280d278162a3212adb09717898"
        );
        assert!(action.matches_identity(&identity));

        let mut wrong_detector_version = identity.clone();
        wrong_detector_version.detector_version = "v1".into();
        assert!(!action.matches_identity(&wrong_detector_version));
        let mut mismatched = identity.clone();
        mismatched.variant_id = "other".into();
        assert!(!action.matches_identity(&mismatched));

        let mut altered_parameters = identity.clone();
        altered_parameters
            .parameters
            .as_mut()
            .unwrap()
            .insert("minimum_formation_bars".into(), 11.0);
        altered_parameters.parameters_sha256 = StructureAttribution::parameters_sha256_for(
            altered_parameters.parameters.as_ref().unwrap(),
        );
        assert!(!action.matches_identity(&altered_parameters));

        let mut mismatched_hash = identity.clone();
        mismatched_hash.parameters_sha256 = format!("sha256:{}", "a".repeat(64));
        assert!(!action.matches_identity(&mismatched_hash));

        let legacy = StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.05,
            target_anchor: "confirmed_opposing_swing".into(),
            pattern_boundary: None,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
        };
        let mut legacy_json = serde_json::to_value(&legacy).unwrap();
        legacy_json
            .as_object_mut()
            .unwrap()
            .remove("pattern_boundary");
        let restored: StructurePolicyAction = serde_json::from_value(legacy_json).unwrap();
        assert!(restored.pattern_boundary.is_none());
        assert!(restored.is_valid());
        assert!(!restored.matches_identity(&identity));

        action.pattern_boundary.as_mut().unwrap().target_anchor = "arbitrary_level".into();
        assert!(!action.is_valid());

        let mut hybrid = action.clone();
        hybrid.pattern_boundary = Some(StructurePatternBoundarySelector {
            pattern_id: "CLASS-RECTANGLE".into(),
            stop_anchor: "pattern_invalidation".into(),
            target_anchor: "pattern_target".into(),
        });
        hybrid.stop_anchor = "sweep_extreme".into();
        assert!(!hybrid.is_valid());

        let mut unselected_pattern_anchor = action;
        unselected_pattern_anchor.pattern_boundary = None;
        assert!(!unselected_pattern_anchor.is_valid());
    }

    #[test]
    fn pattern_boundary_selector_accepts_only_exact_triangle_wedge_and_triple_contracts() {
        for pattern_id in [
            "CLASS-TRIPLE",
            "CLASS-ASCENDING-TRIANGLE",
            "CLASS-DESCENDING-TRIANGLE",
            "CLASS-SYMMETRIC-TRIANGLE",
            "CLASS-RISING-WEDGE",
            "CLASS-FALLING-WEDGE",
        ] {
            let action = StructurePolicyAction {
                schema_version: 1,
                entry_timing: "confirmation_close".into(),
                entry_buffer_atr: None,
                stop_anchor: "pattern_invalidation".into(),
                stop_buffer_atr: 0.0,
                target_anchor: "pattern_target".into(),
                pattern_boundary: Some(StructurePatternBoundarySelector {
                    pattern_id: pattern_id.into(),
                    stop_anchor: "pattern_invalidation".into(),
                    target_anchor: "pattern_target".into(),
                }),
                trailing_activation_percent: None,
                trailing_distance_percent: None,
            };
            let identity = pattern_boundary_policy_identity(pattern_id);
            assert!(action.is_valid(), "{pattern_id}");
            assert!(identity.is_valid(), "{pattern_id}");
            assert!(action.matches_identity(&identity), "{pattern_id}");

            let mut altered = identity;
            altered.parameters.as_mut().unwrap().insert(
                if pattern_id.contains("TRIANGLE") {
                    "triangle_shape".into()
                } else if pattern_id == "CLASS-TRIPLE" {
                    "maximum_extreme_difference_atr".into()
                } else {
                    "wedge_shape".into()
                },
                99.0,
            );
            altered.parameters_sha256 =
                StructureAttribution::parameters_sha256_for(altered.parameters.as_ref().unwrap());
            assert!(!action.matches_identity(&altered), "{pattern_id}");
        }

        let unsupported = StructurePatternBoundarySelector {
            pattern_id: "HARM-ABCD".into(),
            stop_anchor: "pattern_invalidation".into(),
            target_anchor: "pattern_target".into(),
        };
        assert!(!unsupported.is_valid());
    }

    #[test]
    fn legacy_structure_policy_action_anchors_match_only_rev_sfp_and_rev123_identity() {
        let mut action = StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.05,
            target_anchor: "confirmed_opposing_swing".into(),
            pattern_boundary: None,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
        };
        assert!(action.is_valid());

        let mut identity = rectangle_policy_identity();
        identity.catalogue_id = "REV-SFP".into();
        identity.detector_id = "REV-SFP:v1".into();
        identity.detector_version = "REV-SFP:v1".into();
        identity.parameters = Some(BTreeMap::from([("penetration_atr".into(), 0.1)]));
        identity.parameters_sha256 =
            StructureAttribution::parameters_sha256_for(identity.parameters.as_ref().unwrap());
        assert!(action.matches_identity(&identity));

        identity.catalogue_id = "REV-123".into();
        identity.detector_id = "REV-123:v1".into();
        identity.detector_version = "REV-123:v1".into();
        identity.parameters = Some(BTreeMap::from([("point1".into(), 1.0)]));
        identity.parameters_sha256 =
            StructureAttribution::parameters_sha256_for(identity.parameters.as_ref().unwrap());
        assert!(!action.matches_identity(&identity));

        action.stop_anchor = "point1_invalidation".into();
        action.stop_buffer_atr = 0.0;
        assert!(action.is_valid());
        assert!(action.matches_identity(&identity));

        identity.catalogue_id = "REV-SFP".into();
        identity.detector_id = "REV-SFP:v1".into();
        identity.detector_version = "REV-SFP:v1".into();
        assert!(!action.matches_identity(&identity));

        identity = rectangle_policy_identity();
        action.stop_anchor = "sweep_extreme_plus_atr_buffer".into();
        action.stop_buffer_atr = 0.05;
        assert!(action.is_valid());
        assert!(!action.matches_identity(&identity));

        action.stop_anchor = "point1_invalidation".into();
        action.stop_buffer_atr = 0.0;
        assert!(action.is_valid());
        assert!(!action.matches_identity(&identity));
    }

    #[test]
    fn policy_identity_is_cluster_and_arm_agnostic_but_parameter_exact() {
        let source = attribution();
        let identity = StructurePolicyIdentity {
            schema_version: StructurePolicyIdentity::SCHEMA_VERSION.into(),
            catalogue_id: source.catalogue_id,
            detector_id: source.detector_id,
            detector_version: source.detector_version,
            variant_id: source.variant_id,
            parameters_sha256: source.parameters_sha256,
            parameters: source.parameters,
            context: source.context,
        };
        assert!(identity.is_valid());
        assert!(identity.has_verified_parameters());
    }

    #[test]
    fn source_geometry_is_validated_per_opportunity_and_removed_from_policy_scope() {
        let context = StructureAttributionContext {
            timeframe: Some("60000ms".into()),
            direction: Some("bearish".into()),
            market_regime: Some("trend".into()),
            horizon_seconds: Some(60),
            level: Some(100.0),
            sweep_extreme: Some(101.0),
            target_level: Some(95.0),
            structure_geometry: None,
            structure_pattern_geometry: None,
            cup_geometry: None,
            atr_at_sweep: Some(2.0),
            atr_at_structure: None,
            penetration_atr: Some(0.2),
            retest_tolerance_atr: None,
            occurred_at_ms: Some(1_000),
            detected_at_ms: Some(1_020),
            confirmed_at_ms: Some(1_100),
            expiry_at_ms: Some(1_700),
            confirmation_bars: Some(2),
            attempt_number: None,
            trend_swing_occurrence_at_ms: None,
            trend_swing_confirmation_at_ms: None,
            countertrend_close_at_ms: None,
            scout_arm_evidence: None,
        };
        assert!(context.is_valid());
        let policy_scope = context.policy_scope();
        assert_eq!(policy_scope.timeframe, context.timeframe);
        assert_eq!(policy_scope.direction, context.direction);
        assert_eq!(policy_scope.market_regime, context.market_regime);
        assert_eq!(policy_scope.horizon_seconds, context.horizon_seconds);
        assert_eq!(policy_scope.level, None);
        assert_eq!(policy_scope.sweep_extreme, None);
        assert_eq!(policy_scope.occurred_at_ms, None);

        let mut invalid = context;
        invalid.confirmed_at_ms = Some(1_010);
        assert!(!invalid.is_valid());

        let mut wrong_side_target = StructureAttributionContext {
            direction: Some("bearish".into()),
            level: Some(100.0),
            target_level: Some(101.0),
            ..Default::default()
        };
        assert!(!wrong_side_target.is_valid());
        wrong_side_target.target_level = Some(99.0);
        assert!(wrong_side_target.is_valid());

        let attempt = StructureAttributionContext {
            direction: Some("bearish".into()),
            level: Some(100.0),
            occurred_at_ms: Some(2_000),
            attempt_number: Some(2),
            trend_swing_occurrence_at_ms: Some([100, 200, 300, 400]),
            trend_swing_confirmation_at_ms: Some([150, 250, 350, 450]),
            countertrend_close_at_ms: Some(1_500),
            expiry_at_ms: Some(5_000),
            ..Default::default()
        };
        assert!(attempt.is_valid());
        assert_eq!(attempt.policy_scope().attempt_number, None);

        let mut malformed_attempt = attempt;
        malformed_attempt.trend_swing_occurrence_at_ms = Some([100, 200, 200, 400]);
        assert!(!malformed_attempt.is_valid());
    }

    #[test]
    fn wedge_attribution_requires_exact_non_triangle_source_contract() {
        let triangle_parameters = BTreeMap::from([
            ("confirmed_shared_high_low_trendlines".into(), 1.0),
            ("confirmed_pivots".into(), 4.0),
            ("triangle_shape".into(), 1.0),
            ("maximum_flat_boundary_slope_atr".into(), 0.25),
            ("minimum_converging_boundary_slope_atr".into(), 0.25),
            ("minimum_initial_width_atr".into(), 0.5),
            ("maximum_initial_width_atr".into(), 8.0),
            ("minimum_width_reduction_fraction".into(), 0.10),
            ("strict_closed_bar_breakout".into(), 1.0),
            ("expiry_bars_after_line_confirmation".into(), 10.0),
            ("expiry_bars_after_breakout".into(), 10.0),
            ("pivot_left".into(), 2.0),
            ("pivot_right".into(), 2.0),
        ]);
        let mut triangle = attribution();
        triangle.catalogue_id = "CLASS-ASCENDING-TRIANGLE".into();
        triangle.detector_id = "CLASS-ASCENDING-TRIANGLE:v1".into();
        triangle.detector_version = "CLASS-ASCENDING-TRIANGLE:v1".into();
        triangle.variant_id = "default".into();
        triangle.parameters_sha256 =
            StructureAttribution::parameters_sha256_for(&triangle_parameters);
        triangle.parameters = Some(triangle_parameters);
        assert!(
            triangle.is_valid(),
            "existing triangle schema remains accepted"
        );
        assert_eq!(
            triangle.parameters_sha256,
            "sha256:9a507a3166f9e1d287b2fcdb817f6de95a146c0a778db23540b40d025d193f3b"
        );

        for (detector, catalogue, shape) in [
            ("CLASS-RISING-WEDGE:v1", "CLASS-RISING-WEDGE", 1.0),
            ("CLASS-FALLING-WEDGE:v1", "CLASS-FALLING-WEDGE", 2.0),
        ] {
            let parameters = BTreeMap::from([
                ("confirmed_pivots".into(), 4.0),
                ("wedge_shape".into(), shape),
                ("minimum_converging_boundary_slope_atr".into(), 0.25),
                ("minimum_initial_width_atr".into(), 0.5),
                ("maximum_initial_width_atr".into(), 8.0),
                ("minimum_width_reduction_fraction".into(), 0.10),
                ("expiry_bars_after_line_confirmation".into(), 10.0),
                ("expiry_bars_after_breakout".into(), 10.0),
                ("pivot_left".into(), 2.0),
                ("pivot_right".into(), 2.0),
            ]);
            let mut source = attribution();
            source.catalogue_id = catalogue.into();
            source.detector_id = detector.into();
            source.detector_version = detector.into();
            source.variant_id = "default".into();
            source.parameters_sha256 = StructureAttribution::parameters_sha256_for(&parameters);
            source.parameters = Some(parameters.clone());
            assert!(source.is_valid(), "{detector}");
            assert_eq!(
                source.parameters_sha256,
                if shape == 1.0 {
                    "sha256:d6a7379ceaf3ca2efcec8086009f62a792509df46059e6f8b5785dafd6e953c1"
                } else {
                    "sha256:dc5434cc17eaed6dc8dcb2b03e3dbc3adba9e9eecf46b4d3fe54b35c1e794ceb"
                }
            );

            let mut wrong_shape = source.clone();
            wrong_shape
                .parameters
                .as_mut()
                .unwrap()
                .insert("wedge_shape".into(), if shape == 1.0 { 2.0 } else { 1.0 });
            wrong_shape.parameters_sha256 = StructureAttribution::parameters_sha256_for(
                wrong_shape.parameters.as_ref().unwrap(),
            );
            assert!(!wrong_shape.is_valid(), "{detector} shape mismatch");

            let mut triangle_schema = source;
            triangle_schema
                .parameters
                .as_mut()
                .unwrap()
                .insert("triangle_shape".into(), shape);
            triangle_schema.parameters_sha256 = StructureAttribution::parameters_sha256_for(
                triangle_schema.parameters.as_ref().unwrap(),
            );
            assert!(
                !triangle_schema.is_valid(),
                "{detector} triangle schema rejected"
            );
        }
    }

    #[test]
    fn typed_reversal_geometry_requires_complete_chronological_point_identity() {
        let mut context = StructureAttributionContext {
            structure_geometry: Some(crate::StructureReversalGeometry {
                point1: Some((1_000, 90.0)),
                point2: Some((2_000, 110.0)),
                point3: Some((3_000, 100.0)),
                invalidation_level: Some(90.0),
                pivots: None,
            }),
            ..Default::default()
        };
        assert!(context.is_valid());
        assert_eq!(context.policy_scope().structure_geometry, None);
        context.structure_geometry.as_mut().unwrap().point3 = Some((2_000, 100.0));
        assert!(!context.is_valid());
        context.structure_geometry.as_mut().unwrap().point3 = Some((3_000, 100.0));
        context
            .structure_geometry
            .as_mut()
            .unwrap()
            .invalidation_level = Some(91.0);
        assert!(!context.is_valid());
    }

    #[test]
    fn rectangle_pattern_geometry_accepts_exact_causal_mirrored_boundaries() {
        let geometry_for = |direction: &str, mirrored: bool| {
            let pivots = if mirrored {
                vec![(100, 100.0), (200, 110.0), (300, 99.0), (400, 111.0)]
            } else {
                vec![(100, 110.0), (200, 100.0), (300, 111.0), (400, 99.0)]
            };
            let (highs, lows) = if mirrored {
                ([1, 3], [0, 2])
            } else {
                ([0, 2], [1, 3])
            };
            let upper = [pivots[highs[0]], pivots[highs[1]]];
            let lower = [pivots[lows[0]], pivots[lows[1]]];
            let value_at_500 = |line: [(u64, f64); 2]| {
                line[0].1
                    + (line[1].1 - line[0].1) / (line[1].0 - line[0].0) as f64
                        * (500 - line[0].0) as f64
            };
            let upper_at_breakout = value_at_500(upper);
            let lower_at_breakout = value_at_500(lower);
            let width = upper_at_breakout - lower_at_breakout;
            let anchor = if direction == "bullish" {
                lows[1]
            } else {
                highs[1]
            };
            crate::StructurePatternGeometry {
                detector_id: "CLASS-RECTANGLE:v1".into(),
                observed_at_ms: Some(500),
                pivots: Some(pivots.clone()),
                pivot_detection_at_ms: Some(vec![110, 210, 310, 410]),
                pivot_confirmation_at_ms: Some(vec![120, 220, 320, 420]),
                invalidation_anchor_index: Some(anchor),
                invalidation_level: Some(pivots[anchor].1),
                target_level: Some(if direction == "bullish" {
                    upper_at_breakout + width
                } else {
                    lower_at_breakout - width
                }),
                occurred_at_ms: Some(pivots[0].0),
                detected_at_ms: Some(410),
                confirmed_at_ms: Some(500),
                expiry_at_ms: Some(2_500),
                ..Default::default()
            }
        };

        for (direction, mirrored) in [
            ("bullish", false),
            ("bearish", false),
            ("bullish", true),
            ("bearish", true),
        ] {
            let geometry = geometry_for(direction, mirrored);
            let context = StructureAttributionContext {
                direction: Some(direction.into()),
                level: geometry.invalidation_level,
                target_level: geometry.target_level,
                structure_pattern_geometry: Some(geometry),
                ..Default::default()
            };
            assert!(context.is_valid(), "{direction}, mirrored={mirrored}");

            let mut source = attribution();
            source.catalogue_id = "CLASS-RECTANGLE".into();
            source.detector_id = "CLASS-RECTANGLE:v1".into();
            source.detector_version = "CLASS-RECTANGLE:v1".into();
            source.variant_id = "default".into();
            source.parameters = rectangle_policy_identity().parameters;
            source.parameters_sha256 =
                StructureAttribution::parameters_sha256_for(source.parameters.as_ref().unwrap());
            source.context = Some(context);
            assert!(
                source.is_valid(),
                "attribution: {direction}, mirrored={mirrored}"
            );
        }
    }

    #[test]
    fn rectangle_pattern_geometry_rejects_terminal_stale_future_and_mismatched_source() {
        let valid = {
            let mut geometry = crate::StructurePatternGeometry {
                detector_id: "CLASS-RECTANGLE:v1".into(),
                observed_at_ms: Some(500),
                pivots: Some(vec![(100, 110.0), (200, 100.0), (300, 111.0), (400, 99.0)]),
                pivot_detection_at_ms: Some(vec![110, 210, 310, 410]),
                pivot_confirmation_at_ms: Some(vec![120, 220, 320, 420]),
                invalidation_anchor_index: Some(3),
                invalidation_level: Some(99.0),
                target_level: Some(125.5),
                occurred_at_ms: Some(100),
                detected_at_ms: Some(410),
                confirmed_at_ms: Some(500),
                expiry_at_ms: Some(2_500),
                ..Default::default()
            };
            geometry.observed_at_ms = Some(500);
            geometry
        };
        let context_for = |geometry: crate::StructurePatternGeometry| StructureAttributionContext {
            direction: Some("bullish".into()),
            level: geometry.invalidation_level,
            target_level: geometry.target_level,
            structure_pattern_geometry: Some(geometry),
            ..Default::default()
        };
        assert!(context_for(valid.clone()).is_valid());

        let mut invalidated = valid.clone();
        invalidated.invalidated_at_ms = Some(480);
        assert!(
            !context_for(invalidated).is_valid(),
            "terminal invalidation"
        );

        let mut expired = valid.clone();
        expired.observed_at_ms = Some(2_501);
        expired.expired_at_ms = Some(2_501);
        assert!(!context_for(expired).is_valid(), "expired source");

        let mut stale = valid.clone();
        stale.observed_at_ms = Some(2_501);
        assert!(!context_for(stale).is_valid(), "observation after expiry");

        let mut future = valid.clone();
        future.confirmed_at_ms = Some(501);
        assert!(
            !context_for(future).is_valid(),
            "future breakout confirmation"
        );

        let mut future_pivot = valid.clone();
        future_pivot.pivot_confirmation_at_ms.as_mut().unwrap()[3] = 501;
        assert!(
            !context_for(future_pivot).is_valid(),
            "future pivot confirmation"
        );

        let mut wrong_detector = valid.clone();
        wrong_detector.detector_id = "CLASS-UNSUPPORTED:v1".into();
        assert!(
            !context_for(wrong_detector).is_valid(),
            "mismatched detector"
        );

        let mut wrong_anchor = valid.clone();
        wrong_anchor.invalidation_anchor_index = Some(2);
        assert!(!context_for(wrong_anchor).is_valid(), "wrong boundary side");

        let mut wrong_invalidation = valid.clone();
        wrong_invalidation.invalidation_level = Some(98.0);
        assert!(
            !context_for(wrong_invalidation).is_valid(),
            "wrong anchor price"
        );

        let mut wrong_target = valid.clone();
        wrong_target.target_level = Some(125.0);
        assert!(
            !context_for(wrong_target).is_valid(),
            "target not source projection"
        );

        let mut wrong_direction = context_for(valid.clone());
        wrong_direction.direction = Some("bearish".into());
        assert!(!wrong_direction.is_valid(), "mismatched breakout direction");

        let mut malformed_pivots = valid.clone();
        malformed_pivots.pivots.as_mut().unwrap()[2].0 = 250;
        assert!(
            !context_for(malformed_pivots).is_valid(),
            "unordered pivots"
        );
    }

    #[test]
    fn classical_pattern_geometry_requires_exact_aligned_causal_pivots() {
        let valid = crate::StructurePatternGeometry {
            detector_id: "CLASS-DOUBLE:v1".into(),
            observed_at_ms: Some(500),
            pivots: Some(vec![(100, 90.0), (200, 110.0), (300, 95.0), (400, 109.0)]),
            pivot_detection_at_ms: Some(vec![110, 210, 310, 410]),
            pivot_confirmation_at_ms: Some(vec![150, 250, 350, 450]),
            invalidation_anchor_index: Some(1),
            invalidation_level: Some(110.0),
            target_level: Some(80.0),
            occurred_at_ms: Some(300),
            detected_at_ms: Some(410),
            confirmed_at_ms: Some(460),
            expiry_at_ms: Some(1_000),
            ..Default::default()
        };
        let mut context = StructureAttributionContext {
            direction: Some("bearish".into()),
            structure_pattern_geometry: Some(valid.clone()),
            ..Default::default()
        };
        assert!(context.is_valid());
        assert_eq!(context.policy_scope().structure_pattern_geometry, None);

        for (detector, direction, pivots, anchor, invalidation, target) in [
            (
                "CLASS-RISING-WEDGE:v1",
                "bullish",
                vec![(100, 110.0), (200, 95.0), (300, 112.0), (400, 99.0)],
                3,
                99.0,
                130.0,
            ),
            (
                "CLASS-RISING-WEDGE:v1",
                "bearish",
                vec![(100, 110.0), (200, 95.0), (300, 112.0), (400, 99.0)],
                2,
                112.0,
                80.0,
            ),
            (
                "CLASS-FALLING-WEDGE:v1",
                "bullish",
                vec![(100, 110.0), (200, 95.0), (300, 105.5), (400, 93.0)],
                3,
                93.0,
                130.0,
            ),
            (
                "CLASS-FALLING-WEDGE:v1",
                "bearish",
                vec![(100, 110.0), (200, 95.0), (300, 105.5), (400, 93.0)],
                2,
                105.5,
                80.0,
            ),
        ] {
            let geometry = crate::StructurePatternGeometry {
                detector_id: detector.into(),
                observed_at_ms: Some(1_500),
                pivots: Some(pivots.clone()),
                pivot_detection_at_ms: Some(vec![110, 210, 310, 410]),
                pivot_confirmation_at_ms: Some(vec![150, 250, 350, 450]),
                invalidation_anchor_index: Some(anchor),
                invalidation_level: Some(invalidation),
                target_level: Some(target),
                occurred_at_ms: Some(100),
                detected_at_ms: Some(410),
                confirmed_at_ms: Some(460),
                expiry_at_ms: Some(1_500),
                ..Default::default()
            };
            context.direction = Some(direction.into());
            context.structure_pattern_geometry = Some(geometry.clone());
            assert!(context.is_valid(), "{detector} {direction}");

            let mut pre_breakout = geometry.clone();
            pre_breakout.confirmed_at_ms = Some(450);
            context.structure_pattern_geometry = Some(pre_breakout);
            assert!(
                !context.is_valid(),
                "breakout must follow pivot confirmation"
            );

            let mut future = geometry.clone();
            future.observed_at_ms = Some(459);
            context.structure_pattern_geometry = Some(future);
            assert!(!context.is_valid(), "future breakout must fail closed");

            let mut invalidated = geometry.clone();
            invalidated.invalidated_at_ms = Some(470);
            context.structure_pattern_geometry = Some(invalidated);
            assert!(!context.is_valid(), "invalidated wedge must fail closed");

            let mut wrong_orientation = geometry;
            let wrong = if detector == "CLASS-RISING-WEDGE:v1" {
                vec![(100, 110.0), (200, 95.0), (300, 105.5), (400, 93.0)]
            } else {
                vec![(100, 110.0), (200, 95.0), (300, 112.0), (400, 99.0)]
            };
            wrong_orientation.pivots = Some(wrong);
            context.structure_pattern_geometry = Some(wrong_orientation);
            assert!(
                !context.is_valid(),
                "opposite wedge slope orientation rejected"
            );
        }

        let mut mirrored = valid.clone();
        mirrored.pivots = Some(vec![(100, 110.0), (200, 90.0), (300, 105.0), (400, 91.0)]);
        mirrored.invalidation_level = Some(90.0);
        mirrored.target_level = Some(120.0);
        mirrored.invalidation_anchor_index = Some(1);
        context.direction = Some("bullish".into());
        context.structure_pattern_geometry = Some(mirrored);
        assert!(context.is_valid());

        let mut mismatched_invalidation = valid.clone();
        mismatched_invalidation.invalidation_level = Some(109.5);
        context.direction = Some("bearish".into());
        context.structure_pattern_geometry = Some(mismatched_invalidation);
        assert!(!context.is_valid());

        let mut malformed = valid.clone();
        malformed.pivot_detection_at_ms.as_mut().unwrap().pop();
        context.structure_pattern_geometry = Some(malformed);
        assert!(!context.is_valid());

        let mut future_confirmation = valid.clone();
        future_confirmation
            .pivot_confirmation_at_ms
            .as_mut()
            .unwrap()[2] = 501;
        context.structure_pattern_geometry = Some(future_confirmation);
        assert!(!context.is_valid());

        let mut bad_anchor = valid.clone();
        bad_anchor.invalidation_anchor_index = Some(4);
        context.structure_pattern_geometry = Some(bad_anchor);
        assert!(!context.is_valid());

        let mut hs = valid;
        hs.detector_id = "CLASS-HS:v1".into();
        hs.pivots = Some(vec![
            (100, 100.0),
            (200, 90.0),
            (300, 115.0),
            (400, 91.0),
            (500, 101.0),
        ]);
        hs.pivot_detection_at_ms = Some(vec![110, 210, 310, 410, 510]);
        hs.pivot_confirmation_at_ms = Some(vec![150, 250, 350, 450, 550]);
        hs.observed_at_ms = Some(600);
        hs.invalidation_anchor_index = Some(2);
        hs.invalidation_level = Some(115.0);
        hs.detected_at_ms = Some(510);
        hs.confirmed_at_ms = Some(560);
        hs.expiry_at_ms = Some(1_000);
        context.direction = Some("bearish".into());
        context.structure_pattern_geometry = Some(hs);
        assert!(context.is_valid());

        let mut inverse_hs = crate::StructurePatternGeometry {
            detector_id: "CLASS-HS:v1".into(),
            observed_at_ms: Some(600),
            pivots: Some(vec![
                (100, 100.0),
                (200, 110.0),
                (300, 95.0),
                (400, 109.0),
                (500, 99.0),
            ]),
            pivot_detection_at_ms: Some(vec![110, 210, 310, 410, 510]),
            pivot_confirmation_at_ms: Some(vec![150, 250, 350, 450, 550]),
            invalidation_anchor_index: Some(2),
            invalidation_level: Some(95.0),
            target_level: Some(120.0),
            occurred_at_ms: Some(100),
            detected_at_ms: Some(510),
            confirmed_at_ms: Some(560),
            expiry_at_ms: Some(1_000),
            ..Default::default()
        };
        context.direction = Some("bullish".into());
        context.structure_pattern_geometry = Some(inverse_hs.clone());
        assert!(context.is_valid());
        inverse_hs.invalidation_level = Some(96.0);
        context.structure_pattern_geometry = Some(inverse_hs);
        assert!(!context.is_valid());

        let mut rising_channel = crate::StructurePatternGeometry {
            detector_id: "CLASS-CHANNEL:v1".into(),
            observed_at_ms: Some(600),
            pivots: Some(vec![(100, 110.0), (200, 100.0), (300, 112.0), (400, 102.0)]),
            pivot_detection_at_ms: Some(vec![110, 210, 310, 410]),
            pivot_confirmation_at_ms: Some(vec![150, 250, 350, 450]),
            invalidation_anchor_index: Some(3),
            invalidation_level: Some(102.0),
            occurred_at_ms: Some(100),
            detected_at_ms: Some(450),
            confirmed_at_ms: Some(550),
            expiry_at_ms: Some(1_000),
            ..Default::default()
        };
        context.direction = Some("bullish".into());
        context.structure_pattern_geometry = Some(rising_channel.clone());
        assert!(context.is_valid());
        rising_channel.pivots = Some(vec![(100, 112.0), (200, 102.0), (300, 110.0), (400, 100.0)]);
        rising_channel.invalidation_anchor_index = Some(2);
        rising_channel.invalidation_level = Some(110.0);
        context.direction = Some("bearish".into());
        context.structure_pattern_geometry = Some(rising_channel.clone());
        assert!(context.is_valid());
        rising_channel.invalidation_level = Some(109.0);
        context.structure_pattern_geometry = Some(rising_channel);
        assert!(!context.is_valid());
    }

    #[test]
    fn executable_quote_path_rejects_stale_gaps_and_mismatched_source_epoch() {
        let quote = |cursor, record: &str, timestamp| {
            serde_json::json!({
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "sourceEpoch":"market-epoch",
                "sourceCursor":cursor,
                "sourceRecordId":record,
                "timestampMs":timestamp,
                "bid":100.0,
                "ask":100.1
            })
        };
        let entry = ExecutableEvidenceQuote {
            source_system: "paper_exchange.market_mark_evidence".into(),
            source_epoch: "market-epoch".into(),
            source_cursor: 1,
            source_record_id: "entry".into(),
            timestamp_ms: 100,
            bid: 100.0,
            ask: 100.1,
        };
        let exit = ExecutableEvidenceQuote {
            source_system: "paper_exchange.market_mark_evidence".into(),
            source_epoch: "market-epoch".into(),
            source_cursor: 3,
            source_record_id: "exit".into(),
            timestamp_ms: 220,
            bid: 100.0,
            ask: 100.1,
        };
        let mut path = serde_json::json!({
            "schemaVersion":1,
            "status":"complete",
            "sourceSystem":"paper_exchange.market_mark_evidence",
            "sourceEpoch":"market-epoch",
            "symbol":"BTC-USDT",
            "entryQuote":quote(1,"entry",100),
            "exitQuote":quote(3,"exit",220),
            "sourceEvents":[quote(1,"entry",100),quote(3,"exit",220)],
            "coverage":{
                "sourceEpoch":"market-epoch",
                "eventCount":2,
                "sourceCursorStart":1,
                "sourceCursorEnd":3,
                "maximumGapMs":120,
                "sampleIntervalMs":100,
                "freshnessMaxAgeMs":10,
                "sourceEventIdsSha256":format!("sha256:{}", "a".repeat(64))
            }
        });
        assert!(!executable_quote_path_is_valid(&path, &entry, &exit));

        path["sourceEvents"] = serde_json::json!([
            quote(1, "entry", 100),
            quote(2, "middle", 150),
            quote(3, "exit", 220)
        ]);
        path["coverage"]["eventCount"] = serde_json::json!(3);
        path["coverage"]["maximumGapMs"] = serde_json::json!(70);
        assert!(executable_quote_path_is_valid(&path, &entry, &exit));
        path["sourceEvents"][1]["sourceEpoch"] = serde_json::json!("other-epoch");
        assert!(!executable_quote_path_is_valid(&path, &entry, &exit));
    }
}

/// Exact policy identity, deliberately separate from profile parameters.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StructurePolicyReference {
    pub policy_id: String,
    pub policy_version: u64,
    pub policy_hash: String,
    pub profile_id: String,
    pub profile_version: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LearnedStructurePolicy {
    pub policy_id: String,
    pub policy_version: u64,
    pub policy_hash: String,
    pub symbol: String,
    pub strategy: String,
    pub profile_id: String,
    pub profile_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_regime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeframe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizon_seconds: Option<u64>,
    pub identity: StructurePolicyIdentity,
    /// Executable action selected only after complete, independently
    /// validated structure-arm evidence. Missing action keeps the policy
    /// non-publishable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<StructurePolicyAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_evidence_run_id: Option<String>,
    pub source_certificate_id: String,
    pub source_certificate_hash: String,
    /// True only on an isolated test fixture; operational publication rejects it.
    #[serde(default)]
    pub synthetic_evidence: bool,
    /// Test-only capability token carried into serialized policy consumers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_only_token: Option<String>,
    #[serde(default)]
    pub source_event_ids: Vec<String>,
    #[serde(default)]
    pub publication_eligible: bool,
    #[serde(default)]
    pub blockers: Vec<String>,
    pub as_of_ms: u64,
}

impl LearnedStructurePolicy {
    pub fn is_publishable(&self) -> bool {
        !self.synthetic_evidence
            && self.test_only_token.is_none()
            && self.publication_eligible
            && self.blockers.is_empty()
            && self.has_valid_contract()
    }

    /// Structural DTO validation only; this does not grant publication
    /// eligibility and must not be used to admit test-only policies.
    pub fn has_valid_contract(&self) -> bool {
        !self.policy_id.trim().is_empty()
            && self.policy_version > 0
            && is_sha256(&self.policy_hash)
            && !self.profile_id.trim().is_empty()
            && self.profile_version > 0
            && !self.source_certificate_id.trim().is_empty()
            && is_sha256(&self.source_certificate_hash)
            && !self.source_event_ids.is_empty()
            && self.source_event_ids.len() <= 10_000
            && self
                .source_event_ids
                .iter()
                .all(|event_id| !event_id.trim().is_empty() && event_id.len() <= 512)
            && self.identity.is_valid()
            && self.identity.has_verified_parameters()
            && self
                .action
                .as_ref()
                .is_some_and(StructurePolicyAction::is_valid)
            && self
                .action
                .as_ref()
                .is_some_and(|action| action.matches_identity(&self.identity))
            && self
                .action
                .as_ref()
                .zip(self.action_sha256.as_deref())
                .is_some_and(|(action, digest)| action.sha256() == digest)
    }
}

/// Versioned executable REV-SFP policy choices. They are data only until an
/// independently qualified LearnedStructurePolicy publishes them.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StructurePolicyAction {
    pub schema_version: u16,
    pub entry_timing: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_buffer_atr: Option<f64>,
    pub stop_anchor: String,
    pub stop_buffer_atr: f64,
    pub target_anchor: String,
    /// Optional exact source-pattern boundary selectors. Omitted by legacy
    /// REV-SFP actions; consumers must still validate opportunity-level source
    /// geometry and lineage before execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern_boundary: Option<StructurePatternBoundarySelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailing_activation_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailing_distance_percent: Option<f64>,
}

/// Typed selectors for authoritative pattern-provided boundaries. This is an
/// exact allowlist: patterns without a typed source geometry and canonical
/// identity contract remain non-executable.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct StructurePatternBoundarySelector {
    pub pattern_id: String,
    pub stop_anchor: String,
    pub target_anchor: String,
}

impl StructurePatternBoundarySelector {
    pub fn is_valid(&self) -> bool {
        matches!(
            self.pattern_id.as_str(),
            "CLASS-RECTANGLE"
                | "CLASS-TRIPLE"
                | "CLASS-ASCENDING-TRIANGLE"
                | "CLASS-DESCENDING-TRIANGLE"
                | "CLASS-SYMMETRIC-TRIANGLE"
                | "CLASS-RISING-WEDGE"
                | "CLASS-FALLING-WEDGE"
        ) && self.stop_anchor == "pattern_invalidation"
            && self.target_anchor == "pattern_target"
    }
}

impl StructurePolicyAction {
    pub fn is_valid(&self) -> bool {
        let anchors_are_valid = match self.pattern_boundary.as_ref() {
            Some(selector) => {
                selector.is_valid()
                    && self.stop_anchor == "pattern_invalidation"
                    && self.stop_buffer_atr == 0.0
                    && self.target_anchor == "pattern_target"
            }
            None => {
                matches!(
                    self.stop_anchor.as_str(),
                    "sweep_extreme" | "sweep_extreme_plus_atr_buffer" | "point1_invalidation"
                ) && self.target_anchor == "confirmed_opposing_swing"
                    && if self.stop_anchor == "point1_invalidation" {
                        self.stop_buffer_atr == 0.0
                    } else {
                        (0.05..=1.0).contains(&self.stop_buffer_atr)
                    }
            }
        };
        self.schema_version == 1
            && matches!(
                self.entry_timing.as_str(),
                "confirmation_close" | "first_reclaim_retest"
            )
            && self
                .entry_buffer_atr
                .is_none_or(|value| value.is_finite() && (0.0..=1.0).contains(&value))
            && self.stop_buffer_atr.is_finite()
            && anchors_are_valid
            && self.trailing_activation_percent.is_some()
                == self.trailing_distance_percent.is_some()
            && self
                .trailing_activation_percent
                .is_none_or(|value| value.is_finite() && value > 0.0)
            && self
                .trailing_distance_percent
                .is_none_or(|value| value.is_finite() && value > 0.0)
    }

    pub fn matches_identity(&self, identity: &StructurePolicyIdentity) -> bool {
        if !identity.is_valid() || !identity.has_verified_parameters() {
            return false;
        }
        match self.pattern_boundary.as_ref() {
            None => {
                identity.variant_id == "default"
                    && match identity.catalogue_id.as_str() {
                        "REV-SFP" => {
                            identity.detector_id == "REV-SFP:v1"
                                && identity.detector_version == "REV-SFP:v1"
                                && matches!(
                                    self.stop_anchor.as_str(),
                                    "sweep_extreme" | "sweep_extreme_plus_atr_buffer"
                                )
                        }
                        "REV-123" => {
                            identity.detector_id == "REV-123:v1"
                                && identity.detector_version == "REV-123:v1"
                                && self.stop_anchor == "point1_invalidation"
                                && self.stop_buffer_atr == 0.0
                        }
                        _ => false,
                    }
            }
            Some(selector) => {
                selector.is_valid()
                    && identity.variant_id == "default"
                    && identity.catalogue_id == selector.pattern_id
                    && identity.detector_id == format!("{}:v1", selector.pattern_id)
                    && identity.detector_version == identity.detector_id
                    && Self::canonical_pattern_boundary_parameters(identity)
            }
        }
    }

    fn canonical_pattern_boundary_parameters(identity: &StructurePolicyIdentity) -> bool {
        match identity.catalogue_id.as_str() {
            "CLASS-RECTANGLE" => Self::canonical_rectangle_parameters(identity),
            "CLASS-TRIPLE" => Self::canonical_parameter_map(
                identity,
                BTreeMap::from([
                    ("confirmed_pivots", 6.0),
                    ("maximum_extreme_difference_atr", 0.25),
                    ("minimum_reaction_depth_atr", 0.75),
                    ("minimum_prior_extension_atr", 0.75),
                    ("minimum_reaction_separation_bars", 2.0),
                    ("maximum_formation_bars", 100.0),
                    ("confirmation_close_strictly_beyond_projected_neckline", 1.0),
                    ("invalidation_strictly_beyond_outer_extreme", 1.0),
                    ("expiry_bars_after_third_extreme_confirmation", 20.0),
                    ("pivot_left", 2.0),
                    ("pivot_right", 2.0),
                ]),
            ),
            "CLASS-ASCENDING-TRIANGLE"
            | "CLASS-DESCENDING-TRIANGLE"
            | "CLASS-SYMMETRIC-TRIANGLE" => {
                let shape = match identity.catalogue_id.as_str() {
                    "CLASS-ASCENDING-TRIANGLE" => 1.0,
                    "CLASS-DESCENDING-TRIANGLE" => 2.0,
                    _ => 3.0,
                };
                Self::canonical_parameter_map(
                    identity,
                    BTreeMap::from([
                        ("confirmed_shared_high_low_trendlines", 1.0),
                        ("confirmed_pivots", 4.0),
                        ("triangle_shape", shape),
                        ("maximum_flat_boundary_slope_atr", 0.25),
                        ("minimum_converging_boundary_slope_atr", 0.25),
                        ("minimum_initial_width_atr", 0.5),
                        ("maximum_initial_width_atr", 8.0),
                        ("minimum_width_reduction_fraction", 0.10),
                        ("strict_closed_bar_breakout", 1.0),
                        ("expiry_bars_after_line_confirmation", 10.0),
                        ("expiry_bars_after_breakout", 10.0),
                        ("pivot_left", 2.0),
                        ("pivot_right", 2.0),
                    ]),
                )
            }
            "CLASS-RISING-WEDGE" | "CLASS-FALLING-WEDGE" => {
                let shape = if identity.catalogue_id == "CLASS-RISING-WEDGE" {
                    1.0
                } else {
                    2.0
                };
                Self::canonical_parameter_map(
                    identity,
                    BTreeMap::from([
                        ("confirmed_pivots", 4.0),
                        ("wedge_shape", shape),
                        ("minimum_converging_boundary_slope_atr", 0.25),
                        ("minimum_initial_width_atr", 0.5),
                        ("maximum_initial_width_atr", 8.0),
                        ("minimum_width_reduction_fraction", 0.10),
                        ("expiry_bars_after_line_confirmation", 10.0),
                        ("expiry_bars_after_breakout", 10.0),
                        ("pivot_left", 2.0),
                        ("pivot_right", 2.0),
                    ]),
                )
            }
            _ => false,
        }
    }

    fn canonical_parameter_map(
        identity: &StructurePolicyIdentity,
        expected: BTreeMap<&str, f64>,
    ) -> bool {
        identity.parameters.as_ref().is_some_and(|parameters| {
            parameters.len() == expected.len()
                && expected
                    .iter()
                    .all(|(key, value)| parameters.get(*key).is_some_and(|actual| actual == value))
        })
    }

    fn canonical_rectangle_parameters(identity: &StructurePolicyIdentity) -> bool {
        let expected = BTreeMap::from([
            ("shared_confirmed_channel_lines", 1.0),
            ("confirmed_alternating_boundary_interactions", 4.0),
            ("minimum_formation_bars", 10.0),
            ("maximum_formation_bars", 100.0),
            ("maximum_boundary_drift_atr", 0.25),
            ("minimum_width_atr", 0.5),
            ("maximum_width_atr", 8.0),
            ("strict_closed_bar_breakout", 1.0),
            ("invalidation_close_reclaims_rectangle", 1.0),
            ("expiry_bars_after_line_confirmation", 20.0),
        ]);
        identity.parameters.as_ref().is_some_and(|parameters| {
            parameters.len() == expected.len()
                && expected
                    .iter()
                    .all(|(key, value)| parameters.get(*key).is_some_and(|actual| actual == value))
        })
    }

    pub fn sha256(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        format!("sha256:{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes))
    }
}

fn is_sha256(value: &str) -> bool {
    value.starts_with("sha256:")
        && value.len() == 71
        && value[7..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LearnedStructurePolicyAssessment {
    pub symbol: String,
    pub strategy: String,
    pub profile_id: String,
    pub profile_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_regime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeframe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizon_seconds: Option<u64>,
    pub identity: StructurePolicyIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_action: Option<serde_json::Value>,
    pub disposition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_status: Option<String>,
    #[serde(default)]
    pub publication_eligible: bool,
    #[serde(default)]
    pub selected: bool,
    #[serde(default = "default_true")]
    pub baseline_preserved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualified_policy_reference: Option<StructurePolicyReference>,
    pub sample_count: usize,
    #[serde(default)]
    pub opportunity_cluster_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_reference: Option<StructurePolicyReference>,
    #[serde(default)]
    pub complete_cost_clusters: usize,
    #[serde(default)]
    pub incomplete_cost_clusters: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_net_delta_mean_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_net_delta_sample_variance_percent2: Option<f64>,
    #[serde(default)]
    pub uncertainty_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_certificate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_certificate_hash: Option<String>,
    /// Exact action certificate emitted only after source-backed action
    /// portfolio, assignment-census, walk-forward, SPA and holdout gates pass.
    /// It is retained with the assessment so the snapshot publisher can
    /// revalidate the action hash and independent certificate lineage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_certificate: Option<serde_json::Value>,
    #[serde(default)]
    pub source_event_ids: Vec<String>,
    #[serde(default)]
    pub alternative_arm_evidence: Vec<StructureScoutArmEvidence>,
    #[serde(default)]
    pub blockers: Vec<String>,
    pub as_of_ms: u64,
}

fn default_true() -> bool {
    true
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        structure_attribution: Option<StructureAttribution>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        structure_policy_reference: Option<StructurePolicyReference>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        structure_evidence_disposition: Option<String>,
        /// Source-issued catalogue observation, separate from valid
        /// attribution and its evidence disposition.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        structure_observation: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        structure_observation_disposition: Option<String>,
        /// Source-backed per-arm execution or explicit no-order evidence.
        /// This field is descriptive unless every strict promotion gate passes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        executable_arm_evidence: Option<ExecutableAlternativeEvidence>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_attribution: Option<StructureAttribution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_policy_reference: Option<StructurePolicyReference>,
    /// Independent closed-trade reconciliation against execution and fee
    /// ledgers. Missing and non-reconciled receipts remain ineligible.
    #[serde(default)]
    pub independent_reconciliation: Option<IndependentClosedTradeReconciliation>,
    /// Reusable executable alternative evidence with actual fill and cost
    /// lineage attached to the exact candidate/baseline arm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable_arm_evidence: Option<ExecutableAlternativeEvidence>,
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
