//! Canonical, versioned strategy candidate configuration shared by Learning,
//! Strategy, AutoTrader and Position Management.
//!
//! This module defines the wire contract and fail-closed structural validator.
//! Runtime evaluators remain owned by Strategy and execution/risk enforcement
//! remains owned by AutoTrader and Position Management.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const STRATEGY_CONFIGURATION_SCHEMA_VERSION: u16 = 1;
const MAX_CONDITION_DEPTH: usize = 16;
const MAX_CONDITION_NODES: usize = 256;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateSource {
    Manual,
    QeprFrozen,
    Learning,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TradeDirection {
    Long,
    Short,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConfigurationReference {
    pub candidate_id: String,
    pub configuration_version: u64,
    pub content_hash: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CandidateConfigurationIdentity {
    pub candidate_id: String,
    pub configuration_version: u64,
    pub content_hash: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ResearchProvenance {
    pub reference: String,
    #[serde(default)]
    pub artifact_hashes: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct MarketDefinition {
    /// Candidate-specific symbols. Shared component implementations may be
    /// reused across candidates without sharing this selection.
    pub symbols: Vec<String>,
    /// Optional named universe, retained alongside an explicit symbol list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub universe: Option<String>,
    pub signal_timeframe: String,
    pub direction: TradeDirection,
    #[serde(default)]
    pub reference_markets: Vec<String>,
    pub minimum_warmup_bars: u32,
}

/// Typed values accepted by reusable component parameter maps. Component
/// contracts below constrain which keys and value types are valid.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ComponentParameter {
    Integer(i64),
    Number(f64),
    Boolean(bool),
    Text(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyComponent {
    Sma,
    SmaCrossover,
    Ema,
    DonchianBreakout,
    Momentum,
    MomentumAcceleration,
    /// Difference between consecutive one-bar returns. Kept distinct from
    /// the fast-versus-slow multi-lookback MomentumAcceleration component.
    OneBarReturnAcceleration,
    Rsi,
    VwapDeviation,
    CandleDirection,
    CandleAbsorption,
    SynchronizedUniverseEligibility,
    RangeReversal,
    RelativeStrengthRanking,
    StructuralPattern,
    BtcTrend,
    AssetTrend,
    HigherTimeframeTrend,
    MarketBreadth,
    VolatilityExpansion,
    /// Rolling absolute-return volatility divided by its longer rolling
    /// baseline; distinct from the ATR-based `VolatilityExpansion` contract.
    ReturnVolatilityExpansion,
    /// Rolling absolute-return volatility below its longer rolling baseline.
    ReturnVolatilityContraction,
    /// A source-classified middle band of rolling return volatility.
    ReturnVolatilityBand,
    VolatilityContraction,
    EfficientTrend,
    Range,
    Sideways,
    RelativeMomentum,
    CrossSectionalRotation,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentPredicate {
    PriceAbove,
    PriceBelow,
    CrossAbove,
    CrossBelow,
    Rising,
    Falling,
    BreakoutUp,
    BreakoutDown,
    Positive,
    Negative,
    Oversold,
    Overbought,
    WithinBand,
    Bullish,
    Bearish,
    PatternMatch,
    Eligible,
    TopRank,
    BottomRank,
    FewerThanOutperformers,
    FewerThanUnderperformers,
    BullTrend,
    BearTrend,
    Expansion,
    Contraction,
    Efficient,
    Ranging,
    Sideways,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ComponentConfiguration {
    pub component: StrategyComponent,
    pub version: u16,
    pub predicate: ComponentPredicate,
    #[serde(default)]
    pub parameters: BTreeMap<String, ComponentParameter>,
    /// When supplied, the component's directional interpretation must agree
    /// with the enclosing candidate direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<TradeDirection>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "operator", content = "conditions", rename_all = "snake_case")]
pub enum ConditionExpression {
    All(Vec<ConditionExpression>),
    Any(Vec<ConditionExpression>),
    Not(Box<ConditionExpression>),
    /// True only when the wrapped condition transitions false -> true on this
    /// completed signal-timeframe candle.
    RisingEdge(Box<ConditionExpression>),
    Component(ComponentConfiguration),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitComponent {
    FixedHoldingPeriod,
    SignalInvalidation,
    SignalReversal,
    AtrStopLoss,
    AtrTrailingStop,
    /// ATR trail updated from completed close prices, matching source replay
    /// policies that activate the updated stop on the following bar.
    AtrCloseTrailingStop,
    /// ATR-at-entry stop plus a directional ATR reward target.
    AtrBracketStopTarget,
    BracketStopLossTakeProfit,
    PercentageRiskReward,
    MaximumHoldingPeriod,
    ProtectiveExit,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExitRule {
    pub component: ExitComponent,
    #[serde(default)]
    pub parameters: BTreeMap<String, ComponentParameter>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SimultaneousExitResolution {
    FirstInOrder,
    MostProtective,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExitPolicy {
    /// Ordered rules define deterministic precedence. When more than one rule
    /// triggers on a candle, `simultaneous_resolution` is applied explicitly.
    pub ordered_rules: Vec<ExitRule>,
    /// Positive condition that must remain true while a position is open for
    /// a `signal_invalidation` rule. When absent, the entry condition is used
    /// for backwards compatibility. This supports source strategies whose
    /// entry is a one-time breakout but whose holding state continues under a
    /// distinct trailing/maintenance condition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_invalidation_condition: Option<ConditionExpression>,
    pub simultaneous_resolution: SimultaneousExitResolution,
}

/// Optional candidate-side upper bounds. The default all-zero value means
/// "no candidate-specific cap": AutoTrader's shared paper-allocation policy
/// and platform hard controls remain the sizing authority. These values never
/// allocate capital or replace those controls.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CandidateRiskSettings {
    pub allocation_fraction: f64,
    pub maximum_position_notional_usd: f64,
    pub maximum_stop_risk_usd: f64,
}

impl CandidateRiskSettings {
    pub fn is_unset(&self) -> bool {
        self.allocation_fraction == 0.0
            && self.maximum_position_notional_usd == 0.0
            && self.maximum_stop_risk_usd == 0.0
    }
}

impl Default for CandidateRiskSettings {
    fn default() -> Self {
        Self {
            allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        }
    }
}

/// Immutable strategy content. Mutable approval, validation and activation
/// state is deliberately carried by `ConfiguredCandidate` instead.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StrategyConfiguration {
    pub schema_version: u16,
    pub candidate_id: String,
    pub configuration_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ConfigurationReference>,
    pub source: CandidateSource,
    pub signal_timing: SignalTiming,
    pub market: MarketDefinition,
    pub entry: ConditionExpression,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regime: Option<ConditionExpression>,
    pub exits: ExitPolicy,
    #[serde(default, skip_serializing_if = "CandidateRiskSettings::is_unset")]
    pub risk: CandidateRiskSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<ResearchProvenance>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalTiming {
    CompletedCandle,
}

impl StrategyConfiguration {
    /// SHA-256 over the deterministic serde representation. Ordered maps make
    /// component parameter and provenance serialization stable.
    pub fn content_hash(&self) -> Result<String, serde_json::Error> {
        let serialized = serde_json::to_vec(self)?;
        let digest = Sha256::digest(serialized);
        Ok(format!("sha256:{digest:x}"))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigurationValidationState {
    Unvalidated,
    SchemaValid,
    ExecutionReady,
    Rejected,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigurationValidationMode {
    /// Confirms the canonical shape and manual-review eligibility only.
    SchemaOnly,
    /// Confirms that the receiving runtime advertises every required evaluator
    /// and execution capability for activation.
    Execution,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionState {
    Draft,
    Proposed,
    PendingApproval,
    Approved,
    Active,
    RolledBack,
    Rejected,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConfigurationApproval {
    pub approver_id: String,
    pub approved_content_hash: String,
    pub approved_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConfigurationActivation {
    pub activated_content_hash: String,
    pub activated_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConfigurationRollback {
    pub rolled_back_at_ms: u64,
    pub reason: String,
}

/// Deployment wrapper shared by manual and Learning-authored candidates.
/// New instances are disabled and never opt into automatic promotion.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConfiguredCandidate {
    pub configuration: StrategyConfiguration,
    pub content_hash: String,
    pub validation_state: ConfigurationValidationState,
    pub promotion_state: PromotionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<ConfigurationApproval>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<ConfigurationActivation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback: Option<ConfigurationRollback>,
    pub enabled: bool,
    pub automatic_promotion: bool,
}

impl ConfiguredCandidate {
    pub fn new(configuration: StrategyConfiguration) -> Result<Self, serde_json::Error> {
        let content_hash = configuration.content_hash()?;
        Ok(Self {
            configuration,
            content_hash,
            validation_state: ConfigurationValidationState::Unvalidated,
            promotion_state: PromotionState::Draft,
            approval: None,
            activation: None,
            rollback: None,
            enabled: false,
            automatic_promotion: false,
        })
    }

    pub fn identity(&self) -> CandidateConfigurationIdentity {
        CandidateConfigurationIdentity {
            candidate_id: self.configuration.candidate_id.clone(),
            configuration_version: self.configuration.configuration_version,
            content_hash: self.content_hash.clone(),
        }
    }

    pub fn submit_for_approval(
        &mut self,
        context: &ConfigurationValidationContext,
    ) -> Result<(), Vec<ConfigurationValidationIssue>> {
        if !matches!(
            self.promotion_state,
            PromotionState::Draft | PromotionState::Proposed
        ) {
            return Err(vec![issue(
                "promotionState",
                "only draft or proposed candidates can be submitted",
            )]);
        }
        self.promotion_state = PromotionState::PendingApproval;
        let issues = validate_candidate(self, context);
        if !issues.is_empty() {
            self.promotion_state = PromotionState::Draft;
            return Err(issues);
        }
        self.validation_state = match context.validation_mode {
            ConfigurationValidationMode::SchemaOnly => ConfigurationValidationState::SchemaValid,
            ConfigurationValidationMode::Execution => ConfigurationValidationState::ExecutionReady,
        };
        Ok(())
    }

    pub fn approve(
        &mut self,
        approval: ConfigurationApproval,
    ) -> Result<(), ConfigurationValidationIssue> {
        if self.promotion_state == PromotionState::Approved
            && self.approval.as_ref() == Some(&approval)
        {
            return Ok(());
        }
        if self.promotion_state != PromotionState::PendingApproval {
            return Err(issue("promotionState", "candidate is not pending approval"));
        }
        if approval.approver_id.trim().is_empty() || approval.approved_at_ms == 0 {
            return Err(issue(
                "approval",
                "manual approver and approval timestamp are required",
            ));
        }
        if approval.approved_content_hash != self.content_hash
            || self.content_hash != self.configuration.content_hash().unwrap_or_default()
        {
            return Err(issue(
                "approval.approvedContentHash",
                "approval must bind the exact current configuration hash",
            ));
        }
        self.approval = Some(approval);
        self.promotion_state = PromotionState::Approved;
        Ok(())
    }

    /// Activate only after validating the same content hash that a human
    /// approved. Persistence callers should atomically store the returned state.
    pub fn activate(
        &mut self,
        context: &ConfigurationValidationContext,
        expected_content_hash: &str,
        activated_at_ms: u64,
    ) -> Result<(), Vec<ConfigurationValidationIssue>> {
        if context.validation_mode != ConfigurationValidationMode::Execution {
            return Err(vec![issue(
                "validationMode",
                "schema-only validation cannot activate an executable candidate",
            )]);
        }
        if self.promotion_state == PromotionState::Active
            && self.enabled
            && self.content_hash == expected_content_hash
            && self.activation.as_ref().is_some_and(|activation| {
                activation.activated_content_hash == expected_content_hash
            })
        {
            return Ok(());
        }
        let Some(approval) = &self.approval else {
            return Err(vec![issue(
                "approval",
                "manual approval is required before activation",
            )]);
        };
        if self.promotion_state != PromotionState::Approved
            || approval.approved_content_hash != expected_content_hash
            || self.content_hash != expected_content_hash
        {
            return Err(vec![issue(
                "contentHash",
                "activation hash does not match the approved configuration",
            )]);
        }
        if activated_at_ms == 0 {
            return Err(vec![issue(
                "activation.activatedAtMs",
                "activation timestamp must be positive",
            )]);
        }

        let mut activated = self.clone();
        activated.validation_state = ConfigurationValidationState::ExecutionReady;
        activated.promotion_state = PromotionState::Active;
        activated.activation = Some(ConfigurationActivation {
            activated_content_hash: expected_content_hash.to_owned(),
            activated_at_ms,
        });
        activated.enabled = true;
        let issues = validate_candidate(&activated, context);
        if !issues.is_empty() {
            return Err(issues);
        }
        *self = activated;
        Ok(())
    }

    pub fn rollback(
        &mut self,
        rolled_back_at_ms: u64,
        reason: impl Into<String>,
    ) -> Result<(), ConfigurationValidationIssue> {
        if self.promotion_state == PromotionState::RolledBack && !self.enabled {
            return Ok(());
        }
        if self.promotion_state != PromotionState::Active || !self.enabled {
            return Err(issue(
                "promotionState",
                "only an active candidate can be rolled back",
            ));
        }
        let reason = reason.into();
        if rolled_back_at_ms == 0 || reason.trim().is_empty() {
            return Err(issue(
                "rollback",
                "rollback timestamp and reason are required",
            ));
        }
        self.enabled = false;
        self.promotion_state = PromotionState::RolledBack;
        self.rollback = Some(ConfigurationRollback {
            rolled_back_at_ms,
            reason,
        });
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConfigurationValidationIssue {
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct ConfigurationValidationContext {
    pub validation_mode: ConfigurationValidationMode,
    pub supported_symbols: BTreeSet<String>,
    pub supported_timeframes: BTreeSet<String>,
    /// Component versions that have an evaluator in this Strategy build.
    pub supported_components: BTreeMap<StrategyComponent, BTreeSet<u16>>,
    pub supported_exit_components: BTreeSet<ExitComponent>,
    /// Exact structural detector references, formatted as `ID:vN`.
    pub supported_patterns: BTreeSet<String>,
    pub supports_short_execution: bool,
    pub allows_automatic_promotion: bool,
    pub maximum_allocation_fraction: f64,
    pub maximum_position_notional_usd: f64,
    pub maximum_stop_risk_usd: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct ConfigurationHardLimits {
    pub supports_short_execution: bool,
    pub maximum_allocation_fraction: f64,
    pub maximum_position_notional_usd: f64,
    pub maximum_stop_risk_usd: f64,
}

impl ConfigurationValidationContext {
    /// Empty capabilities are intentionally fail-closed; production callers
    /// must supply the concrete strategy, symbol, timeframe and risk catalog.
    pub fn fail_closed() -> Self {
        Self {
            validation_mode: ConfigurationValidationMode::Execution,
            supported_symbols: BTreeSet::new(),
            supported_timeframes: BTreeSet::new(),
            supported_components: BTreeMap::new(),
            supported_exit_components: BTreeSet::new(),
            supported_patterns: BTreeSet::new(),
            supports_short_execution: false,
            allows_automatic_promotion: false,
            maximum_allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        }
    }

    /// Build a schema/review context from trusted host policy. This includes
    /// known component parameter schemas, not a claim that those components
    /// have executable evaluators in this runtime. Activation must use an
    /// Execution context populated by the receiving AutoTrader runtime.
    pub fn for_schema_proposals(
        supported_symbols: BTreeSet<String>,
        supported_timeframes: BTreeSet<String>,
        supported_patterns: BTreeSet<String>,
        hard_limits: ConfigurationHardLimits,
    ) -> Self {
        Self {
            validation_mode: ConfigurationValidationMode::SchemaOnly,
            supported_symbols,
            supported_timeframes,
            supported_components: all_component_schemas(),
            supported_exit_components: all_exit_component_schemas(),
            supported_patterns,
            supports_short_execution: hard_limits.supports_short_execution,
            allows_automatic_promotion: false,
            maximum_allocation_fraction: hard_limits.maximum_allocation_fraction,
            maximum_position_notional_usd: hard_limits.maximum_position_notional_usd,
            maximum_stop_risk_usd: hard_limits.maximum_stop_risk_usd,
        }
    }

    /// Build an execution context that advertises only evaluator components
    /// and exit rules implemented by Strategy's configured evaluator. The
    /// receiving runtime supplies its own trusted market/timeframe/risk
    /// catalogs; Learning must not manufacture these capabilities.
    pub fn for_execution(
        supported_symbols: BTreeSet<String>,
        supported_timeframes: BTreeSet<String>,
        supported_patterns: BTreeSet<String>,
        hard_limits: ConfigurationHardLimits,
    ) -> Self {
        Self {
            validation_mode: ConfigurationValidationMode::Execution,
            supported_symbols,
            supported_timeframes,
            supported_components: executable_component_schemas(),
            supported_exit_components: executable_exit_components(),
            supported_patterns,
            supports_short_execution: hard_limits.supports_short_execution,
            allows_automatic_promotion: false,
            maximum_allocation_fraction: hard_limits.maximum_allocation_fraction,
            maximum_position_notional_usd: hard_limits.maximum_position_notional_usd,
            maximum_stop_risk_usd: hard_limits.maximum_stop_risk_usd,
        }
    }
}

fn executable_component_schemas() -> BTreeMap<StrategyComponent, BTreeSet<u16>> {
    [
        StrategyComponent::Sma,
        StrategyComponent::SmaCrossover,
        StrategyComponent::Ema,
        StrategyComponent::DonchianBreakout,
        StrategyComponent::Momentum,
        StrategyComponent::MomentumAcceleration,
        StrategyComponent::OneBarReturnAcceleration,
        StrategyComponent::Rsi,
        StrategyComponent::VwapDeviation,
        StrategyComponent::CandleDirection,
        StrategyComponent::CandleAbsorption,
        StrategyComponent::SynchronizedUniverseEligibility,
        StrategyComponent::MarketBreadth,
        StrategyComponent::BtcTrend,
        StrategyComponent::AssetTrend,
        StrategyComponent::HigherTimeframeTrend,
        StrategyComponent::RelativeStrengthRanking,
        StrategyComponent::VolatilityExpansion,
        StrategyComponent::ReturnVolatilityExpansion,
        StrategyComponent::ReturnVolatilityContraction,
        StrategyComponent::ReturnVolatilityBand,
        StrategyComponent::VolatilityContraction,
        StrategyComponent::EfficientTrend,
        StrategyComponent::Range,
        StrategyComponent::RangeReversal,
        StrategyComponent::Sideways,
    ]
    .into_iter()
    .map(|component| (component, [1].into_iter().collect()))
    .collect()
}

fn executable_exit_components() -> BTreeSet<ExitComponent> {
    [
        ExitComponent::FixedHoldingPeriod,
        ExitComponent::SignalInvalidation,
        ExitComponent::AtrStopLoss,
        ExitComponent::AtrTrailingStop,
        ExitComponent::AtrCloseTrailingStop,
        ExitComponent::AtrBracketStopTarget,
        ExitComponent::BracketStopLossTakeProfit,
        ExitComponent::PercentageRiskReward,
        ExitComponent::MaximumHoldingPeriod,
    ]
    .into_iter()
    .collect()
}

fn all_component_schemas() -> BTreeMap<StrategyComponent, BTreeSet<u16>> {
    [
        StrategyComponent::Sma,
        StrategyComponent::SmaCrossover,
        StrategyComponent::Ema,
        StrategyComponent::DonchianBreakout,
        StrategyComponent::Momentum,
        StrategyComponent::MomentumAcceleration,
        StrategyComponent::OneBarReturnAcceleration,
        StrategyComponent::Rsi,
        StrategyComponent::VwapDeviation,
        StrategyComponent::CandleDirection,
        StrategyComponent::CandleAbsorption,
        StrategyComponent::SynchronizedUniverseEligibility,
        StrategyComponent::RangeReversal,
        StrategyComponent::RelativeStrengthRanking,
        StrategyComponent::StructuralPattern,
        StrategyComponent::BtcTrend,
        StrategyComponent::AssetTrend,
        StrategyComponent::HigherTimeframeTrend,
        StrategyComponent::MarketBreadth,
        StrategyComponent::VolatilityExpansion,
        StrategyComponent::ReturnVolatilityExpansion,
        StrategyComponent::ReturnVolatilityContraction,
        StrategyComponent::ReturnVolatilityBand,
        StrategyComponent::VolatilityContraction,
        StrategyComponent::EfficientTrend,
        StrategyComponent::Range,
        StrategyComponent::Sideways,
        StrategyComponent::RelativeMomentum,
        StrategyComponent::CrossSectionalRotation,
    ]
    .into_iter()
    .map(|component| (component, [1].into_iter().collect()))
    .collect()
}

fn all_exit_component_schemas() -> BTreeSet<ExitComponent> {
    [
        ExitComponent::FixedHoldingPeriod,
        ExitComponent::SignalInvalidation,
        ExitComponent::SignalReversal,
        ExitComponent::AtrStopLoss,
        ExitComponent::AtrTrailingStop,
        ExitComponent::AtrCloseTrailingStop,
        ExitComponent::AtrBracketStopTarget,
        ExitComponent::BracketStopLossTakeProfit,
        ExitComponent::PercentageRiskReward,
        ExitComponent::MaximumHoldingPeriod,
        ExitComponent::ProtectiveExit,
    ]
    .into_iter()
    .collect()
}

pub fn validate_candidate(
    candidate: &ConfiguredCandidate,
    context: &ConfigurationValidationContext,
) -> Vec<ConfigurationValidationIssue> {
    let config = &candidate.configuration;
    let mut issues = Vec::new();
    macro_rules! add {
        ($path:expr, $message:expr) => {
            issues.push(ConfigurationValidationIssue {
                path: $path.to_owned(),
                message: $message.to_owned(),
            })
        };
    }

    if config.schema_version != STRATEGY_CONFIGURATION_SCHEMA_VERSION {
        add!("configuration.schemaVersion", "unsupported schema version");
    }
    if config.candidate_id.trim().is_empty() {
        add!(
            "configuration.candidateId",
            "candidate ID must not be empty"
        );
    }
    if config.configuration_version == 0 {
        add!(
            "configuration.configurationVersion",
            "version must be positive"
        );
    }
    if config.source == CandidateSource::Learning && config.parent.is_none() {
        add!(
            "configuration.parent",
            "Learning variants must reference a parent configuration"
        );
    }
    if let Some(parent) = &config.parent {
        if parent.candidate_id.trim().is_empty() || parent.configuration_version == 0 {
            add!(
                "configuration.parent",
                "parent identity and version must be valid"
            );
        }
        if !is_sha256_hash(&parent.content_hash) {
            add!(
                "configuration.parent.contentHash",
                "parent hash must be a SHA-256 hex digest"
            );
        }
    }
    if candidate.content_hash != config.content_hash().unwrap_or_default() {
        add!(
            "contentHash",
            "content hash does not match immutable configuration content"
        );
    }
    if candidate.automatic_promotion && !context.allows_automatic_promotion {
        add!(
            "automaticPromotion",
            "automatic promotion is disabled by the operating policy"
        );
    }
    if candidate.enabled
        && (candidate.promotion_state != PromotionState::Active
            || candidate.validation_state != ConfigurationValidationState::ExecutionReady
            || context.validation_mode != ConfigurationValidationMode::Execution)
    {
        add!(
            "enabled",
            "candidate activation requires valid and approved active state"
        );
    }
    if matches!(
        candidate.promotion_state,
        PromotionState::Approved | PromotionState::Active | PromotionState::RolledBack
    ) {
        match &candidate.approval {
            Some(approval)
                if !approval.approver_id.trim().is_empty()
                    && approval.approved_at_ms > 0
                    && approval.approved_content_hash == candidate.content_hash => {}
            _ => add!(
                "approval",
                "approved state must retain a human approval bound to this content hash"
            ),
        }
    }
    if candidate.promotion_state == PromotionState::Active {
        match &candidate.activation {
            Some(activation)
                if activation.activated_at_ms > 0
                    && activation.activated_content_hash == candidate.content_hash => {}
            _ => add!(
                "activation",
                "active state must retain an activation record bound to this content hash"
            ),
        }
    }
    if candidate.promotion_state == PromotionState::RolledBack
        && candidate.rollback.as_ref().is_none_or(|rollback| {
            rollback.rolled_back_at_ms == 0 || rollback.reason.trim().is_empty()
        })
    {
        add!(
            "rollback",
            "rolled-back state must retain its timestamp and reason"
        );
    }

    let market = &config.market;
    if market.symbols.is_empty() {
        add!(
            "configuration.market.symbols",
            "at least one symbol is required"
        );
    }
    let mut unique_symbols = BTreeSet::new();
    for (index, symbol) in market.symbols.iter().enumerate() {
        if symbol.trim().is_empty() || symbol != &symbol.trim().to_ascii_uppercase() {
            add!(
                &format!("configuration.market.symbols[{index}]"),
                "symbol must be non-empty uppercase canonical form"
            );
        }
        if !unique_symbols.insert(symbol) {
            add!(
                &format!("configuration.market.symbols[{index}]"),
                "duplicate symbol"
            );
        }
        if !context.supported_symbols.contains(symbol) {
            add!(
                &format!("configuration.market.symbols[{index}]"),
                "unsupported symbol"
            );
        }
    }
    let timeframe_supported = match context.validation_mode {
        ConfigurationValidationMode::SchemaOnly => {
            timeframe_has_valid_syntax(&market.signal_timeframe)
        }
        ConfigurationValidationMode::Execution => context
            .supported_timeframes
            .contains(&market.signal_timeframe),
    };
    if !timeframe_supported {
        add!(
            "configuration.market.signalTimeframe",
            "unsupported signal timeframe"
        );
    }
    if market.minimum_warmup_bars == 0 {
        add!(
            "configuration.market.minimumWarmupBars",
            "warm-up requirement must be positive"
        );
    }
    if context.validation_mode == ConfigurationValidationMode::Execution
        && market.direction == TradeDirection::Short
        && !context.supports_short_execution
    {
        add!(
            "configuration.market.direction",
            "short execution is not supported by this runtime"
        );
    }
    for (index, symbol) in market.reference_markets.iter().enumerate() {
        if !context.supported_symbols.contains(symbol) {
            add!(
                &format!("configuration.market.referenceMarkets[{index}]"),
                "unsupported reference market"
            );
        }
    }

    validate_condition(
        &config.entry,
        "configuration.entry",
        market.direction,
        &market.reference_markets,
        context,
        &mut issues,
    );
    if let Some(regime) = &config.regime {
        validate_condition(
            regime,
            "configuration.regime",
            market.direction,
            &market.reference_markets,
            context,
            &mut issues,
        );
    }
    if let Some(invalidation_condition) = &config.exits.signal_invalidation_condition {
        if !config
            .exits
            .ordered_rules
            .iter()
            .any(|rule| rule.component == ExitComponent::SignalInvalidation)
        {
            add!(
                "configuration.exits.signalInvalidationCondition",
                "a signal invalidation condition requires a signal_invalidation exit rule"
            );
        }
        validate_condition(
            invalidation_condition,
            "configuration.exits.signalInvalidationCondition",
            market.direction,
            &market.reference_markets,
            context,
            &mut issues,
        );
    }
    validate_exit_policy(&config.exits, context, &mut issues);

    let risk = &config.risk;
    if !risk.is_unset() {
        let allocation_invalid = !risk.allocation_fraction.is_finite()
            || risk.allocation_fraction <= 0.0
            || match context.validation_mode {
                ConfigurationValidationMode::SchemaOnly => risk.allocation_fraction > 1.0,
                ConfigurationValidationMode::Execution => {
                    risk.allocation_fraction > context.maximum_allocation_fraction
                }
            };
        if allocation_invalid {
            add!(
                "configuration.risk.allocationFraction",
                "allocation is outside the hard runtime limit"
            );
        }
        match context.validation_mode {
            ConfigurationValidationMode::SchemaOnly => {
                for (value, path) in [
                    (
                        risk.maximum_position_notional_usd,
                        "configuration.risk.maximumPositionNotionalUsd",
                    ),
                    (
                        risk.maximum_stop_risk_usd,
                        "configuration.risk.maximumStopRiskUsd",
                    ),
                ] {
                    if !value.is_finite() || value <= 0.0 {
                        add!(path, "risk amount must be finite and positive");
                    }
                }
            }
            ConfigurationValidationMode::Execution => {
                validate_positive_bounded(
                    risk.maximum_position_notional_usd,
                    context.maximum_position_notional_usd,
                    "configuration.risk.maximumPositionNotionalUsd",
                    &mut issues,
                );
                validate_positive_bounded(
                    risk.maximum_stop_risk_usd,
                    context.maximum_stop_risk_usd,
                    "configuration.risk.maximumStopRiskUsd",
                    &mut issues,
                );
            }
        }
    }

    issues
}

fn timeframe_has_valid_syntax(value: &str) -> bool {
    ["m", "h", "d", "w"].iter().any(|suffix| {
        value
            .strip_suffix(suffix)
            .and_then(|amount| amount.parse::<u64>().ok())
            .is_some_and(|amount| amount > 0)
    })
}

pub fn validate_unique_candidate_versions<'a>(
    candidates: impl IntoIterator<Item = &'a ConfiguredCandidate>,
) -> Vec<ConfigurationValidationIssue> {
    let mut seen = BTreeSet::new();
    let mut issues = Vec::new();
    for candidate in candidates {
        let identity = (
            candidate.configuration.candidate_id.as_str(),
            candidate.configuration.configuration_version,
        );
        if !seen.insert(identity) {
            issues.push(ConfigurationValidationIssue {
                path: format!("{}.version", identity.0),
                message: "duplicate candidate/version identity".to_owned(),
            });
        }
    }
    issues
}

fn validate_condition(
    expression: &ConditionExpression,
    path: &str,
    direction: TradeDirection,
    reference_markets: &[String],
    context: &ConfigurationValidationContext,
    issues: &mut Vec<ConfigurationValidationIssue>,
) {
    let mut node_count = 0;
    validate_condition_node(
        expression,
        path,
        1,
        &mut node_count,
        direction,
        reference_markets,
        context,
        issues,
    );
}

fn validate_condition_node(
    expression: &ConditionExpression,
    path: &str,
    depth: usize,
    node_count: &mut usize,
    direction: TradeDirection,
    reference_markets: &[String],
    context: &ConfigurationValidationContext,
    issues: &mut Vec<ConfigurationValidationIssue>,
) {
    *node_count += 1;
    if depth > MAX_CONDITION_DEPTH {
        issues.push(issue(path, "condition tree exceeds maximum depth"));
        return;
    }
    if *node_count > MAX_CONDITION_NODES {
        issues.push(issue(path, "condition tree exceeds maximum node count"));
        return;
    }
    match expression {
        ConditionExpression::All(children) | ConditionExpression::Any(children) => {
            if children.is_empty() {
                issues.push(issue(
                    path,
                    "AND/OR groups must contain at least one condition",
                ));
            }
            for (index, child) in children.iter().enumerate() {
                validate_condition_node(
                    child,
                    &format!("{path}.conditions[{index}]"),
                    depth + 1,
                    node_count,
                    direction,
                    reference_markets,
                    context,
                    issues,
                );
            }
        }
        ConditionExpression::Not(child) => validate_condition_node(
            child,
            &format!("{path}.not"),
            depth + 1,
            node_count,
            direction,
            reference_markets,
            context,
            issues,
        ),
        ConditionExpression::RisingEdge(child) => validate_condition_node(
            child,
            &format!("{path}.risingEdge"),
            depth + 1,
            node_count,
            direction,
            reference_markets,
            context,
            issues,
        ),
        ConditionExpression::Component(component) => {
            if let Some(ComponentParameter::Text(reference_symbol)) =
                component.parameters.get("reference_symbol")
                && !reference_markets
                    .iter()
                    .any(|symbol| symbol == reference_symbol)
            {
                issues.push(issue(
                    &format!("{path}.parameters.reference_symbol"),
                    "reference symbol must be declared in market.referenceMarkets",
                ));
            }
            if component.version == 0
                || !context
                    .supported_components
                    .get(&component.component)
                    .is_some_and(|versions| versions.contains(&component.version))
            {
                issues.push(issue(path, "unsupported component or component version"));
            }
            if component
                .direction
                .is_some_and(|required| required != direction)
            {
                issues.push(issue(
                    path,
                    "component direction contradicts candidate direction",
                ));
            }
            if !supports_predicate(component.component, component.predicate) {
                issues.push(issue(
                    &format!("{path}.predicate"),
                    "predicate is incompatible with this component",
                ));
            }
            validate_component_parameters(component, path, context, issues);
        }
    }
}

fn supports_predicate(component: StrategyComponent, predicate: ComponentPredicate) -> bool {
    use ComponentPredicate as P;
    match component {
        StrategyComponent::Sma | StrategyComponent::Ema => matches!(
            predicate,
            P::PriceAbove | P::PriceBelow | P::CrossAbove | P::CrossBelow | P::Rising | P::Falling
        ),
        StrategyComponent::SmaCrossover => {
            matches!(
                predicate,
                P::CrossAbove | P::CrossBelow | P::Positive | P::Negative
            )
        }
        StrategyComponent::DonchianBreakout => {
            matches!(predicate, P::BreakoutUp | P::BreakoutDown)
        }
        StrategyComponent::Momentum
        | StrategyComponent::MomentumAcceleration
        | StrategyComponent::OneBarReturnAcceleration
        | StrategyComponent::RelativeMomentum => matches!(
            predicate,
            P::Positive | P::Negative | P::Rising | P::Falling
        ),
        StrategyComponent::Rsi => matches!(
            predicate,
            P::Oversold | P::Overbought | P::CrossAbove | P::CrossBelow
        ),
        StrategyComponent::VwapDeviation => {
            matches!(predicate, P::PriceAbove | P::PriceBelow | P::WithinBand)
        }
        StrategyComponent::SynchronizedUniverseEligibility => predicate == P::Eligible,
        StrategyComponent::CandleAbsorption | StrategyComponent::RangeReversal => {
            matches!(predicate, P::Bullish | P::Bearish)
        }
        StrategyComponent::CandleDirection => matches!(predicate, P::Bullish | P::Bearish),
        StrategyComponent::RelativeStrengthRanking | StrategyComponent::CrossSectionalRotation => {
            matches!(
                predicate,
                P::TopRank
                    | P::BottomRank
                    | P::FewerThanOutperformers
                    | P::FewerThanUnderperformers
            )
        }
        StrategyComponent::StructuralPattern => {
            matches!(predicate, P::PatternMatch | P::Bullish | P::Bearish)
        }
        StrategyComponent::BtcTrend
        | StrategyComponent::AssetTrend
        | StrategyComponent::HigherTimeframeTrend => {
            matches!(predicate, P::BullTrend | P::BearTrend)
                || (component == StrategyComponent::AssetTrend && predicate == P::Sideways)
        }
        StrategyComponent::MarketBreadth => matches!(predicate, P::Bullish | P::Bearish),
        StrategyComponent::VolatilityExpansion => predicate == P::Expansion,
        StrategyComponent::ReturnVolatilityExpansion => predicate == P::Expansion,
        StrategyComponent::ReturnVolatilityContraction => predicate == P::Contraction,
        StrategyComponent::ReturnVolatilityBand => predicate == P::WithinBand,
        StrategyComponent::VolatilityContraction => predicate == P::Contraction,
        StrategyComponent::EfficientTrend => predicate == P::Efficient,
        StrategyComponent::Range => predicate == P::Ranging,
        StrategyComponent::Sideways => predicate == P::Sideways,
    }
}

fn validate_component_parameters(
    component: &ComponentConfiguration,
    path: &str,
    context: &ConfigurationValidationContext,
    issues: &mut Vec<ConfigurationValidationIssue>,
) {
    let (required, allowed): (&[&str], &[&str]) = match component.component {
        StrategyComponent::Sma | StrategyComponent::Ema => {
            (&["lookback", "price_field"], &["lookback", "price_field"])
        }
        StrategyComponent::SmaCrossover => (
            &["fast_lookback", "slow_lookback"],
            &["fast_lookback", "slow_lookback"],
        ),
        StrategyComponent::DonchianBreakout => (&["lookback"], &["lookback"]),
        StrategyComponent::Momentum | StrategyComponent::RelativeMomentum => (
            &["lookback", "threshold_bps"],
            &["lookback", "threshold_bps"],
        ),
        StrategyComponent::MomentumAcceleration => (
            &["fast_lookback", "slow_lookback", "threshold_bps"],
            &["fast_lookback", "slow_lookback", "threshold_bps"],
        ),
        StrategyComponent::OneBarReturnAcceleration => (&[], &[]),
        StrategyComponent::Rsi => (
            &["lookback", "oversold", "overbought"],
            &["lookback", "oversold", "overbought"],
        ),
        StrategyComponent::VwapDeviation => match component.predicate {
            ComponentPredicate::WithinBand => (
                &["lookback", "minimum_bps", "maximum_bps"],
                &["lookback", "minimum_bps", "maximum_bps"],
            ),
            ComponentPredicate::PriceAbove | ComponentPredicate::PriceBelow => (
                &["lookback", "threshold_bps"],
                &["lookback", "threshold_bps"],
            ),
            _ => (&["lookback"], &["lookback"]),
        },
        StrategyComponent::CandleDirection => (&[], &[]),
        StrategyComponent::CandleAbsorption => (
            &["lookback", "minimum_ratio"],
            &["lookback", "minimum_ratio"],
        ),
        StrategyComponent::SynchronizedUniverseEligibility => (
            &[
                "minimum_symbols",
                "warmup_bars",
                "require_btc",
                "require_primary_warmup",
            ],
            &[
                "minimum_symbols",
                "warmup_bars",
                "require_btc",
                "require_primary_warmup",
            ],
        ),
        StrategyComponent::RangeReversal => (
            &["lookback", "range_fraction"],
            &["lookback", "range_fraction"],
        ),
        StrategyComponent::RelativeStrengthRanking | StrategyComponent::CrossSectionalRotation => (
            &["lookback", "top_n"],
            &[
                "lookback",
                "top_n",
                "universe",
                "eligible_asset_trend_lookback",
                "allow_partial_universe",
                "rank_minimum_warmup_bars",
            ],
        ),
        StrategyComponent::StructuralPattern => {
            (&["pattern_id"], &["pattern_id", "detector_version"])
        }
        StrategyComponent::BtcTrend => (
            &["lookback", "reference_symbol"],
            &["lookback", "reference_symbol"],
        ),
        StrategyComponent::AssetTrend => match component.predicate {
            ComponentPredicate::Sideways => (
                &["lookback", "threshold_bps"],
                &["lookback", "threshold_bps", "timeframe"],
            ),
            _ => (&["lookback"], &["lookback", "timeframe"]),
        },
        StrategyComponent::HigherTimeframeTrend => {
            (&["lookback", "timeframe"], &["lookback", "timeframe"])
        }
        StrategyComponent::MarketBreadth => (
            &["minimum_assets", "threshold"],
            &["minimum_assets", "threshold"],
        ),
        StrategyComponent::VolatilityExpansion | StrategyComponent::VolatilityContraction => (
            &["lookback", "ratio_threshold"],
            &["lookback", "ratio_threshold"],
        ),
        StrategyComponent::ReturnVolatilityExpansion => (
            &["lookback", "baseline_lookback", "ratio_threshold"],
            &["lookback", "baseline_lookback", "ratio_threshold"],
        ),
        StrategyComponent::ReturnVolatilityContraction => (
            &["lookback", "baseline_lookback", "ratio_threshold"],
            &["lookback", "baseline_lookback", "ratio_threshold"],
        ),
        StrategyComponent::ReturnVolatilityBand => (
            &[
                "lookback",
                "baseline_lookback",
                "minimum_ratio",
                "maximum_ratio",
            ],
            &[
                "lookback",
                "baseline_lookback",
                "minimum_ratio",
                "maximum_ratio",
            ],
        ),
        StrategyComponent::EfficientTrend => (
            &["lookback", "minimum_efficiency"],
            &["lookback", "minimum_efficiency"],
        ),
        StrategyComponent::Range => (
            &["lookback", "maximum_range_bps"],
            &["lookback", "maximum_range_bps"],
        ),
        StrategyComponent::Sideways => (
            &["lookback", "maximum_efficiency"],
            &["lookback", "maximum_efficiency"],
        ),
    };

    for key in required {
        if !component.parameters.contains_key(*key) {
            issues.push(issue(
                &format!("{path}.parameters.{key}"),
                "required parameter is missing",
            ));
        }
    }
    for (key, value) in &component.parameters {
        if !allowed.contains(&key.as_str()) && key != "reference_symbol" {
            issues.push(issue(
                &format!("{path}.parameters.{key}"),
                "unsupported parameter",
            ));
            continue;
        }
        let valid_type = match key.as_str() {
            "lookback"
            | "fast_lookback"
            | "slow_lookback"
            | "top_n"
            | "minimum_assets"
            | "minimum_symbols"
            | "warmup_bars"
            | "baseline_lookback"
            | "detector_version"
            | "eligible_asset_trend_lookback"
            | "rank_minimum_warmup_bars" => {
                matches!(value, ComponentParameter::Integer(_))
            }
            "require_btc" | "require_primary_warmup" | "allow_partial_universe" => {
                matches!(value, ComponentParameter::Boolean(_))
            }
            "universe" | "pattern_id" | "price_field" | "timeframe" | "reference_symbol" => {
                matches!(value, ComponentParameter::Text(_))
            }
            _ => matches!(value, ComponentParameter::Number(_)),
        };
        if !valid_type {
            issues.push(issue(
                &format!("{path}.parameters.{key}"),
                "parameter has the wrong value type",
            ));
            continue;
        }
        if let ComponentParameter::Integer(value) = value {
            if *value <= 0 {
                issues.push(issue(
                    &format!("{path}.parameters.{key}"),
                    "integer parameter must be positive",
                ));
            }
        }
        if let ComponentParameter::Number(value) = value {
            if !value.is_finite() {
                issues.push(issue(
                    &format!("{path}.parameters.{key}"),
                    "numeric parameter must be finite",
                ));
            }
        }
        if let ComponentParameter::Text(value) = value {
            if value.trim().is_empty() {
                issues.push(issue(
                    &format!("{path}.parameters.{key}"),
                    "text parameter must not be empty",
                ));
            }
        }
    }

    let number = |key: &str| match component.parameters.get(key) {
        Some(ComponentParameter::Number(value)) => Some(*value),
        _ => None,
    };
    let integer = |key: &str| match component.parameters.get(key) {
        Some(ComponentParameter::Integer(value)) => Some(*value),
        _ => None,
    };
    let mut bounded_number = |key: &str, minimum: f64, maximum: f64| {
        if let Some(value) = number(key)
            && (value < minimum || value > maximum)
        {
            issues.push(issue(
                &format!("{path}.parameters.{key}"),
                "numeric parameter is outside its supported range",
            ));
        }
    };
    match component.component {
        StrategyComponent::SmaCrossover => {
            if let (Some(fast), Some(slow)) = (integer("fast_lookback"), integer("slow_lookback"))
                && fast >= slow
            {
                issues.push(issue(path, "fast lookback must be less than slow lookback"));
            }
        }
        StrategyComponent::MomentumAcceleration => {
            if let (Some(fast), Some(slow)) = (integer("fast_lookback"), integer("slow_lookback"))
                && fast >= slow
            {
                issues.push(issue(path, "fast lookback must be less than slow lookback"));
            }
        }
        StrategyComponent::OneBarReturnAcceleration => {}
        StrategyComponent::Rsi => {
            bounded_number("oversold", 0.0, 100.0);
            bounded_number("overbought", 0.0, 100.0);
            if let (Some(oversold), Some(overbought)) = (number("oversold"), number("overbought"))
                && oversold >= overbought
            {
                issues.push(issue(
                    path,
                    "RSI oversold threshold must be below overbought threshold",
                ));
            }
        }
        StrategyComponent::VwapDeviation
            if component.predicate == ComponentPredicate::WithinBand =>
        {
            if let (Some(minimum), Some(maximum)) = (number("minimum_bps"), number("maximum_bps"))
                && minimum >= maximum
            {
                issues.push(issue(
                    path,
                    "minimum VWAP deviation must be below maximum deviation",
                ));
            }
        }
        StrategyComponent::VwapDeviation => {
            if number("threshold_bps").is_some_and(|value| value < 0.0) {
                issues.push(issue(path, "VWAP deviation threshold must not be negative"));
            }
        }
        StrategyComponent::AssetTrend if component.predicate == ComponentPredicate::Sideways => {
            if number("threshold_bps").is_some_and(|value| value < 0.0) {
                issues.push(issue(
                    path,
                    "asset-trend band threshold must not be negative",
                ));
            }
        }
        StrategyComponent::CandleAbsorption => {
            if number("minimum_ratio").is_some_and(|value| value <= 0.0) {
                issues.push(issue(path, "absorption ratio must be positive"));
            }
        }
        StrategyComponent::RangeReversal => bounded_number("range_fraction", 0.0, 0.5),
        StrategyComponent::MarketBreadth => bounded_number("threshold", 0.0, 1.0),
        StrategyComponent::EfficientTrend => bounded_number("minimum_efficiency", 0.0, 1.0),
        StrategyComponent::Sideways => bounded_number("maximum_efficiency", 0.0, 1.0),
        StrategyComponent::Momentum | StrategyComponent::RelativeMomentum => {
            if number("threshold_bps").is_some_and(|value| value < 0.0) {
                issues.push(issue(path, "basis-point threshold must not be negative"));
            }
        }
        StrategyComponent::VolatilityExpansion | StrategyComponent::VolatilityContraction => {
            if number("ratio_threshold").is_some_and(|value| value <= 0.0) {
                issues.push(issue(path, "volatility ratio threshold must be positive"));
            }
        }
        StrategyComponent::ReturnVolatilityExpansion => {
            if number("ratio_threshold").is_some_and(|value| value <= 0.0) {
                issues.push(issue(
                    path,
                    "return-volatility ratio threshold must be positive",
                ));
            }
            if integer("baseline_lookback").is_some_and(|value| value <= 0) {
                issues.push(issue(path, "return-volatility baseline must be positive"));
            }
        }
        StrategyComponent::ReturnVolatilityContraction => {
            if number("ratio_threshold").is_some_and(|value| value <= 0.0) {
                issues.push(issue(
                    path,
                    "return-volatility contraction ratio threshold must be positive",
                ));
            }
            if integer("baseline_lookback").is_some_and(|value| value <= 0) {
                issues.push(issue(path, "return-volatility baseline must be positive"));
            }
        }
        StrategyComponent::ReturnVolatilityBand => {
            if number("minimum_ratio").is_some_and(|value| value < 0.0)
                || number("maximum_ratio").is_some_and(|value| value <= 0.0)
            {
                issues.push(issue(path, "return-volatility band ratios are invalid"));
            }
            if let (Some(minimum), Some(maximum)) =
                (number("minimum_ratio"), number("maximum_ratio"))
                && minimum >= maximum
            {
                issues.push(issue(
                    path,
                    "return-volatility band minimum must be below maximum",
                ));
            }
            if integer("baseline_lookback").is_some_and(|value| value <= 0) {
                issues.push(issue(path, "return-volatility baseline must be positive"));
            }
        }
        StrategyComponent::Range => {
            if number("maximum_range_bps").is_some_and(|value| value <= 0.0) {
                issues.push(issue(path, "maximum range must be positive"));
            }
        }
        StrategyComponent::Sma
        | StrategyComponent::Ema
        | StrategyComponent::DonchianBreakout
        | StrategyComponent::CandleDirection
        | StrategyComponent::RelativeStrengthRanking
        | StrategyComponent::StructuralPattern
        | StrategyComponent::BtcTrend
        | StrategyComponent::AssetTrend
        | StrategyComponent::HigherTimeframeTrend
        | StrategyComponent::CrossSectionalRotation
        | StrategyComponent::SynchronizedUniverseEligibility => {}
    }

    if component.component == StrategyComponent::StructuralPattern {
        let reference = match component.parameters.get("pattern_id") {
            Some(ComponentParameter::Text(id)) => Some(id.clone()),
            _ => None,
        };
        let version = match component.parameters.get("detector_version") {
            Some(ComponentParameter::Integer(version)) => Some(*version),
            _ => None,
        };
        if context.validation_mode == ConfigurationValidationMode::SchemaOnly {
            if reference.is_none() || version.is_none_or(|version| version <= 0) {
                issues.push(issue(
                    path,
                    "structural patterns require a detector ID and exact version",
                ));
            }
        } else if let (Some(id), Some(version)) = (reference, version) {
            let key = format!("{id}:v{version}");
            if !context.supported_patterns.contains(&key) {
                issues.push(issue(
                    path,
                    "structural detector/version is not in the supported catalogue",
                ));
            }
        } else {
            issues.push(issue(
                path,
                "structural patterns require a detector ID and exact version",
            ));
        }
    }
}

fn validate_exit_policy(
    policy: &ExitPolicy,
    context: &ConfigurationValidationContext,
    issues: &mut Vec<ConfigurationValidationIssue>,
) {
    if policy.ordered_rules.is_empty() {
        issues.push(issue(
            "configuration.exits.orderedRules",
            "at least one exit rule is required",
        ));
    }
    let mut seen = BTreeSet::new();
    for (index, rule) in policy.ordered_rules.iter().enumerate() {
        let path = format!("configuration.exits.orderedRules[{index}]");
        if !seen.insert(rule.component) {
            issues.push(issue(&path, "duplicate exit component"));
        }
        if !context.supported_exit_components.contains(&rule.component) {
            issues.push(issue(&path, "unsupported exit component"));
        }
        validate_exit_rule(rule, &path, issues);
    }
}

fn validate_exit_rule(rule: &ExitRule, path: &str, issues: &mut Vec<ConfigurationValidationIssue>) {
    let (required, allowed): (&[&str], &[&str]) = match rule.component {
        ExitComponent::FixedHoldingPeriod | ExitComponent::MaximumHoldingPeriod => {
            (&["bars"], &["bars"])
        }
        ExitComponent::AtrStopLoss
        | ExitComponent::AtrTrailingStop
        | ExitComponent::AtrCloseTrailingStop => {
            (&["atr_period", "multiplier"], &["atr_period", "multiplier"])
        }
        ExitComponent::AtrBracketStopTarget => (
            &["atr_period", "stop_multiplier", "reward_multiple"],
            &["atr_period", "stop_multiplier", "reward_multiple"],
        ),
        ExitComponent::BracketStopLossTakeProfit => (
            &["stop_loss_fraction", "take_profit_fraction"],
            &["stop_loss_fraction", "take_profit_fraction"],
        ),
        ExitComponent::PercentageRiskReward => (
            &["stop_loss_fraction", "reward_multiple"],
            &["stop_loss_fraction", "reward_multiple"],
        ),
        ExitComponent::SignalInvalidation
        | ExitComponent::SignalReversal
        | ExitComponent::ProtectiveExit => (&[], &[]),
    };
    for key in required {
        if !rule.parameters.contains_key(*key) {
            issues.push(issue(
                &format!("{path}.parameters.{key}"),
                "required exit parameter is missing",
            ));
        }
    }
    for (key, value) in &rule.parameters {
        if !allowed.contains(&key.as_str()) {
            issues.push(issue(
                &format!("{path}.parameters.{key}"),
                "unsupported exit parameter",
            ));
            continue;
        }
        let expected_type = match key.as_str() {
            "bars" | "atr_period" => matches!(value, ComponentParameter::Integer(_)),
            _ => matches!(value, ComponentParameter::Number(_)),
        };
        if !expected_type {
            issues.push(issue(
                &format!("{path}.parameters.{key}"),
                "exit parameter has the wrong value type",
            ));
            continue;
        }
        match value {
            ComponentParameter::Integer(number) if *number <= 0 => issues.push(issue(
                &format!("{path}.parameters.{key}"),
                "integer parameter must be positive",
            )),
            ComponentParameter::Number(number)
                if !number.is_finite()
                    || *number <= 0.0
                    || (key == "stop_loss_fraction" && *number >= 1.0) =>
            {
                issues.push(issue(
                    &format!("{path}.parameters.{key}"),
                    "numeric parameter is outside its valid range",
                ));
            }
            _ => {}
        }
    }
}

fn validate_positive_bounded(
    value: f64,
    maximum: f64,
    path: &str,
    issues: &mut Vec<ConfigurationValidationIssue>,
) {
    if !value.is_finite() || value <= 0.0 || value > maximum {
        issues.push(issue(path, "value is outside the hard runtime limit"));
    }
}

fn is_sha256_hash(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn issue(path: &str, message: &str) -> ConfigurationValidationIssue {
    ConfigurationValidationIssue {
        path: path.to_owned(),
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supported_context() -> ConfigurationValidationContext {
        ConfigurationValidationContext {
            validation_mode: ConfigurationValidationMode::Execution,
            supported_symbols: ["BTCUSDT", "ETHUSDT"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            supported_timeframes: ["15m", "1h", "4h", "1d"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            supported_components: [
                (StrategyComponent::Sma, [1].into_iter().collect()),
                (StrategyComponent::Momentum, [1].into_iter().collect()),
                (
                    StrategyComponent::StructuralPattern,
                    [1].into_iter().collect(),
                ),
            ]
            .into_iter()
            .collect(),
            supported_exit_components: [
                ExitComponent::MaximumHoldingPeriod,
                ExitComponent::AtrStopLoss,
            ]
            .into_iter()
            .collect(),
            supported_patterns: ["REV-SFP:v1".to_owned()].into_iter().collect(),
            supports_short_execution: true,
            allows_automatic_promotion: false,
            maximum_allocation_fraction: 0.25,
            maximum_position_notional_usd: 2_500.0,
            maximum_stop_risk_usd: 250.0,
        }
    }

    fn valid_candidate() -> ConfiguredCandidate {
        let configuration = StrategyConfiguration {
            schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
            candidate_id: "qepr-test".to_owned(),
            configuration_version: 1,
            parent: None,
            source: CandidateSource::QeprFrozen,
            signal_timing: SignalTiming::CompletedCandle,
            market: MarketDefinition {
                symbols: vec!["BTCUSDT".to_owned()],
                universe: None,
                signal_timeframe: "1h".to_owned(),
                direction: TradeDirection::Long,
                reference_markets: vec![],
                minimum_warmup_bars: 50,
            },
            entry: ConditionExpression::All(vec![
                ConditionExpression::Component(ComponentConfiguration {
                    component: StrategyComponent::Sma,
                    version: 1,
                    predicate: ComponentPredicate::PriceAbove,
                    parameters: [
                        ("lookback".to_owned(), ComponentParameter::Integer(50)),
                        (
                            "price_field".to_owned(),
                            ComponentParameter::Text("close".to_owned()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                    direction: Some(TradeDirection::Long),
                }),
                ConditionExpression::Any(vec![ConditionExpression::Component(
                    ComponentConfiguration {
                        component: StrategyComponent::Momentum,
                        version: 1,
                        predicate: ComponentPredicate::Positive,
                        parameters: [
                            ("lookback".to_owned(), ComponentParameter::Integer(10)),
                            ("threshold_bps".to_owned(), ComponentParameter::Number(25.0)),
                        ]
                        .into_iter()
                        .collect(),
                        direction: None,
                    },
                )]),
            ]),
            regime: None,
            exits: ExitPolicy {
                ordered_rules: vec![ExitRule {
                    component: ExitComponent::MaximumHoldingPeriod,
                    parameters: [("bars".to_owned(), ComponentParameter::Integer(16))]
                        .into_iter()
                        .collect(),
                }],
                signal_invalidation_condition: None,
                simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
            },
            risk: CandidateRiskSettings {
                allocation_fraction: 0.1,
                maximum_position_notional_usd: 1_000.0,
                maximum_stop_risk_usd: 100.0,
            },
            provenance: None,
        };
        ConfiguredCandidate::new(configuration).unwrap()
    }

    #[test]
    fn candidate_hash_is_stable_and_round_trips() {
        let candidate = valid_candidate();
        let json = serde_json::to_string(&candidate).unwrap();
        let decoded: ConfiguredCandidate = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, candidate);
        assert_eq!(
            candidate.content_hash,
            candidate.configuration.content_hash().unwrap()
        );
        assert!(candidate.content_hash.starts_with("sha256:"));
    }

    #[test]
    fn valid_configuration_is_disabled_until_approved_and_activated() {
        let candidate = valid_candidate();
        assert!(!candidate.enabled);
        assert!(!candidate.automatic_promotion);
        assert!(validate_candidate(&candidate, &supported_context()).is_empty());
    }

    #[test]
    fn omitted_candidate_caps_leave_sizing_to_runtime_allocation_and_hard_limits() {
        let mut configuration = valid_candidate().configuration;
        configuration.risk = CandidateRiskSettings::default();
        let candidate = ConfiguredCandidate::new(configuration).unwrap();
        let mut context = supported_context();
        context.maximum_allocation_fraction = 0.0;
        context.maximum_position_notional_usd = 0.0;
        context.maximum_stop_risk_usd = 0.0;

        assert!(validate_candidate(&candidate, &context).is_empty());
        let json = serde_json::to_value(&candidate).unwrap();
        assert!(json["configuration"].get("risk").is_none());
        let decoded: ConfiguredCandidate = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, candidate);
    }

    #[test]
    fn reference_symbol_binding_must_be_declared_and_is_hash_bound() {
        let mut candidate = valid_candidate();
        candidate.configuration.market.reference_markets = vec!["ETHUSDT".to_owned()];
        candidate.configuration.regime =
            Some(ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::Sma,
                version: 1,
                predicate: ComponentPredicate::PriceAbove,
                parameters: [
                    ("lookback".to_owned(), ComponentParameter::Integer(50)),
                    (
                        "price_field".to_owned(),
                        ComponentParameter::Text("close".to_owned()),
                    ),
                    (
                        "reference_symbol".to_owned(),
                        ComponentParameter::Text("ETHUSDT".to_owned()),
                    ),
                ]
                .into_iter()
                .collect(),
                direction: None,
            }));
        candidate.content_hash = candidate.configuration.content_hash().unwrap();
        assert!(validate_candidate(&candidate, &supported_context()).is_empty());

        if let Some(ConditionExpression::Component(component)) =
            candidate.configuration.regime.as_mut()
        {
            component.parameters.insert(
                "reference_symbol".to_owned(),
                ComponentParameter::Text("SOLUSDT".to_owned()),
            );
        }
        candidate.content_hash = candidate.configuration.content_hash().unwrap();
        assert!(
            validate_candidate(&candidate, &supported_context())
                .iter()
                .any(|issue| issue.path == "configuration.regime.parameters.reference_symbol")
        );
    }

    #[test]
    fn rejects_invalid_composition_short_mismatch_and_hash_drift() {
        let mut candidate = valid_candidate();
        candidate.configuration.entry = ConditionExpression::All(vec![
            ConditionExpression::Any(vec![]),
            ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::Sma,
                version: 1,
                predicate: ComponentPredicate::PriceAbove,
                parameters: [
                    ("lookback".to_owned(), ComponentParameter::Integer(50)),
                    (
                        "price_field".to_owned(),
                        ComponentParameter::Text("close".to_owned()),
                    ),
                ]
                .into_iter()
                .collect(),
                direction: Some(TradeDirection::Long),
            }),
        ]);
        candidate.configuration.market.direction = TradeDirection::Short;
        candidate.content_hash = "sha256:bad".to_owned();
        let issues = validate_candidate(&candidate, &supported_context());
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("AND/OR groups"))
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("direction contradicts"))
        );
        assert!(issues.iter().any(|issue| issue.path == "contentHash"));
    }

    #[test]
    fn rejects_unsupported_components_and_duplicate_candidate_versions() {
        let mut candidate = valid_candidate();
        candidate.configuration.entry = ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::VwapDeviation,
            version: 1,
            predicate: ComponentPredicate::WithinBand,
            parameters: BTreeMap::new(),
            direction: None,
        });
        let issues = validate_candidate(&candidate, &supported_context());
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.contains("unsupported component"))
        );

        let duplicate_issues = validate_unique_candidate_versions([&candidate, &candidate]);
        assert_eq!(duplicate_issues.len(), 1);
    }

    #[test]
    fn learning_variants_require_a_hashed_parent_and_auto_promotion_stays_off() {
        let mut candidate = valid_candidate();
        candidate.configuration.source = CandidateSource::Learning;
        candidate.content_hash = candidate.configuration.content_hash().unwrap();
        assert!(
            validate_candidate(&candidate, &supported_context())
                .iter()
                .any(|issue| issue.path == "configuration.parent")
        );

        candidate.configuration.parent = Some(ConfigurationReference {
            candidate_id: "qepr-test".to_owned(),
            configuration_version: 1,
            content_hash: format!("sha256:{}", "a".repeat(64)),
        });
        candidate.automatic_promotion = true;
        candidate.content_hash = candidate.configuration.content_hash().unwrap();
        assert!(
            validate_candidate(&candidate, &supported_context())
                .iter()
                .any(|issue| issue.path == "automaticPromotion")
        );
    }

    #[test]
    fn manual_approval_activation_and_rollback_bind_the_same_hash() {
        let context = supported_context();
        let mut candidate = valid_candidate();
        let hash = candidate.content_hash.clone();

        candidate.submit_for_approval(&context).unwrap();
        assert_eq!(candidate.promotion_state, PromotionState::PendingApproval);
        assert!(!candidate.enabled);
        candidate
            .approve(ConfigurationApproval {
                approver_id: "operator-1".to_owned(),
                approved_content_hash: hash.clone(),
                approved_at_ms: 10,
            })
            .unwrap();
        candidate
            .approve(candidate.approval.clone().unwrap())
            .unwrap();
        assert_eq!(candidate.promotion_state, PromotionState::Approved);
        assert!(!candidate.enabled);

        candidate.activate(&context, &hash, 20).unwrap();
        candidate.activate(&context, &hash, 21).unwrap();
        assert!(candidate.enabled);
        assert_eq!(
            candidate
                .activation
                .as_ref()
                .unwrap()
                .activated_content_hash,
            hash
        );

        candidate
            .rollback(30, "paper observation complete")
            .unwrap();
        candidate.rollback(31, "idempotent repeat").unwrap();
        assert!(!candidate.enabled);
        assert_eq!(candidate.promotion_state, PromotionState::RolledBack);
        assert!(validate_candidate(&candidate, &context).is_empty());
    }

    #[test]
    fn approval_cannot_activate_stale_content_or_an_unapproved_candidate() {
        let context = supported_context();
        let mut candidate = valid_candidate();
        let hash = candidate.content_hash.clone();
        assert!(candidate.activate(&context, &hash, 20).is_err());

        candidate.submit_for_approval(&context).unwrap();
        assert!(
            candidate
                .approve(ConfigurationApproval {
                    approver_id: "operator-1".to_owned(),
                    approved_content_hash: "sha256:stale".to_owned(),
                    approved_at_ms: 10,
                })
                .is_err()
        );
        candidate
            .approve(ConfigurationApproval {
                approver_id: "operator-1".to_owned(),
                approved_content_hash: hash.clone(),
                approved_at_ms: 10,
            })
            .unwrap();

        let stale_hash = format!("sha256:{}", "0".repeat(64));
        assert!(candidate.activate(&context, &stale_hash, 20).is_err());
        assert_eq!(candidate.promotion_state, PromotionState::Approved);
        assert!(!candidate.enabled);
    }

    #[test]
    fn schema_proposal_context_never_confers_execution_readiness() {
        let context = ConfigurationValidationContext::for_schema_proposals(
            ["BTCUSDT".to_owned()].into_iter().collect(),
            ["1h".to_owned()].into_iter().collect(),
            BTreeSet::new(),
            ConfigurationHardLimits {
                supports_short_execution: true,
                maximum_allocation_fraction: 0.25,
                maximum_position_notional_usd: 2_500.0,
                maximum_stop_risk_usd: 250.0,
            },
        );
        let mut candidate = valid_candidate();
        let hash = candidate.content_hash.clone();
        candidate.submit_for_approval(&context).unwrap();
        assert_eq!(
            candidate.validation_state,
            ConfigurationValidationState::SchemaValid
        );
        candidate
            .approve(ConfigurationApproval {
                approver_id: "operator-1".to_owned(),
                approved_content_hash: hash.clone(),
                approved_at_ms: 10,
            })
            .unwrap();
        assert!(candidate.activate(&context, &hash, 20).is_err());
        assert!(!candidate.enabled);
        assert_eq!(candidate.promotion_state, PromotionState::Approved);
    }

    #[test]
    fn schema_only_accepts_non_executable_drafts_but_execution_context_is_evaluator_gated() {
        let schema_context = ConfigurationValidationContext::for_schema_proposals(
            ["BTCUSDT".to_owned()].into_iter().collect(),
            BTreeSet::new(),
            BTreeSet::new(),
            ConfigurationHardLimits {
                supports_short_execution: false,
                maximum_allocation_fraction: 0.0,
                maximum_position_notional_usd: 0.0,
                maximum_stop_risk_usd: 0.0,
            },
        );
        let mut draft = valid_candidate();
        draft.submit_for_approval(&schema_context).unwrap();
        assert_eq!(
            draft.validation_state,
            ConfigurationValidationState::SchemaValid
        );

        let execution_context = ConfigurationValidationContext::for_execution(
            ["BTCUSDT".to_owned()].into_iter().collect(),
            ["1h".to_owned()].into_iter().collect(),
            BTreeSet::new(),
            ConfigurationHardLimits {
                supports_short_execution: true,
                maximum_allocation_fraction: 0.25,
                maximum_position_notional_usd: 2_500.0,
                maximum_stop_risk_usd: 250.0,
            },
        );
        let mut executable = valid_candidate();
        executable.submit_for_approval(&execution_context).unwrap();
        assert_eq!(
            executable.validation_state,
            ConfigurationValidationState::ExecutionReady
        );
        assert!(
            execution_context
                .supported_components
                .contains_key(&StrategyComponent::Sma)
        );
        assert!(
            !execution_context
                .supported_components
                .contains_key(&StrategyComponent::CrossSectionalRotation)
        );
        assert!(
            !execution_context
                .supported_exit_components
                .contains(&ExitComponent::SignalReversal)
        );
    }
}
