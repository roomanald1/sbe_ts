use crate::Strategy;
use crate::core::{
    StrategyDecision, StrategyParameterKey, StructureAttribution, StructureAttributionContext,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignalDirection {
    Long,
    Short,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, serde::Serialize)]
#[serde(default)]
pub struct StrategyMarketSignal {
    pub symbol: String,
    /// Canonical execution side: bullish/long maps to buy and bearish/short to
    /// sell. Registered daily trend strategies only publish bullish entries.
    pub direction: String,
    pub strength: f64,
    pub timestamp: u64,
    pub stale: bool,
    pub score: f64,
    pub ranging_probability: Option<f64>,
    #[serde(default)]
    pub range_location: Option<f64>,
    pub components: SignalComponents,
    #[serde(alias = "research_strategy_candidate")]
    pub strategy_candidate: bool,
    #[serde(alias = "research_strategy")]
    pub strategy: Option<String>,
    pub strategy_decision: Option<serde_json::Value>,
    pub market_regime: Option<String>,
    #[serde(default)]
    pub market_state: Option<LiveMarketStateClassification>,
    pub news_attribution: Option<serde_json::Value>,
    pub entry_gate: Option<serde_json::Value>,
    /// Read-only closed-bar reversal assessments forwarded by Insights.
    /// These remain market evidence and do not imply trade attribution.
    #[serde(default)]
    pub candle_reversals: Vec<StructureReversalProjection>,
    #[serde(default)]
    pub continuations: Vec<StructureContinuationProjection>,
}

/// Causal reversal projection carried with the market signal into Scout input.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct StructureReversalProjection {
    pub detector_id: String,
    pub result: String,
    pub direction: Option<String>,
    pub timeframe_ms: u64,
    pub availability: String,
    pub market_stream_status: String,
    pub volume_status: String,
    pub gap_count: u64,
    pub rejected_out_of_order: u64,
    pub restart_generation: u64,
    pub observed_at_ms: Option<u64>,
    pub level: Option<f64>,
    pub sweep_extreme: Option<f64>,
    pub target_level: Option<f64>,
    pub atr_at_sweep: Option<f64>,
    pub penetration_atr: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
    pub expired_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
    pub confirmation_bars: Option<u8>,
    pub geometry: Option<StructureReversalGeometry>,
    /// Additive typed lifecycle geometry for classical multi-swing patterns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern_geometry: Option<StructurePatternGeometry>,
    /// These fields are set only by the source detector's durable occurrence
    /// lifecycle. Missing legacy identity remains unknown and is never derived.
    pub opportunity_cluster_id: Option<String>,
    pub catalogue_id: Option<String>,
    pub opportunity_identity_version: Option<u16>,
    pub detector_version: Option<String>,
    pub variant_id: Option<String>,
    pub parameters_sha256: Option<String>,
    pub parameters: Option<BTreeMap<String, f64>>,
    /// Durable terminal lifecycle event. Informational only; never attribution.
    #[serde(default)]
    pub terminal_disposition: Option<TerminalStructureDisposition>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct StructureReversalGeometry {
    pub point1: Option<(u64, f64)>,
    pub point2: Option<(u64, f64)>,
    pub point3: Option<(u64, f64)>,
    pub invalidation_level: Option<f64>,
    /// Exact ordered occurrence-time/price pivots from multi-swing source detectors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivots: Option<Vec<(u64, f64)>>,
}

/// Exact ordered swing provenance for multi-pivot classical patterns. Kept
/// separate from the legacy five-pivot reversal contract.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct StructurePatternGeometry {
    pub detector_id: String,
    pub observed_at_ms: Option<u64>,
    pub pivots: Option<Vec<(u64, f64)>>,
    pub pivot_detection_at_ms: Option<Vec<u64>>,
    pub pivot_confirmation_at_ms: Option<Vec<u64>>,
    pub invalidation_anchor_index: Option<usize>,
    pub invalidation_level: Option<f64>,
    pub target_level: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
    pub expired_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
    /// Exact measured HARM-ABCD ratios and the source-projected completion
    /// zone. Present only for the HARM-ABCD:v1 detector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harmonic_geometry: Option<StructureHarmonicGeometry>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct StructureHarmonicGeometry {
    pub measured_ratios: BTreeMap<String, f64>,
    pub ratio_residuals: BTreeMap<String, f64>,
    pub completion_zone_lower: Option<f64>,
    pub completion_zone_upper: Option<f64>,
    pub completion_zone_atr: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStructureReason {
    Invalidated,
    Expired,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalStructureDisposition {
    pub detector_id: String,
    pub reason: TerminalStructureReason,
    pub opportunity_cluster_id: String,
    pub source_time_ms: u64,
    pub event_epoch: u64,
    pub cursor: u64,
}

/// Causal continuation projection carried with the market signal into Scout input.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct StructureContinuationProjection {
    pub detector_id: String,
    pub result: String,
    pub direction: Option<String>,
    pub timeframe_ms: u64,
    pub availability: String,
    pub market_stream_status: String,
    pub volume_status: String,
    pub gap_count: u64,
    pub rejected_out_of_order: u64,
    pub restart_generation: u64,
    pub observed_at_ms: Option<u64>,
    #[serde(default)]
    pub boundary_level: Option<f64>,
    #[serde(default)]
    pub breakout_at_ms: Option<u64>,
    #[serde(default)]
    pub retest_at_ms: Option<u64>,
    #[serde(default)]
    pub atr_at_breakout: Option<f64>,
    #[serde(default)]
    pub retest_tolerance_atr: Option<f64>,
    #[serde(default)]
    pub expiry_at_ms: Option<u64>,
    #[serde(default)]
    pub attempt_number: Option<u8>,
    #[serde(default)]
    pub trend_swing_occurrence_at_ms: Option<[u64; 4]>,
    #[serde(default)]
    pub trend_swing_confirmation_at_ms: Option<[u64; 4]>,
    #[serde(default)]
    pub countertrend_close_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cup_geometry: Option<StructureCupGeometry>,
    /// These fields are set only by the source detector's durable occurrence
    /// lifecycle. Missing legacy identity remains unknown and is never derived.
    pub opportunity_cluster_id: Option<String>,
    pub catalogue_id: Option<String>,
    pub opportunity_identity_version: Option<u16>,
    pub detector_version: Option<String>,
    pub variant_id: Option<String>,
    pub parameters_sha256: Option<String>,
    pub parameters: Option<BTreeMap<String, f64>>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct StructureCupGeometry {
    /// Ordered occurrence-time/price observations from the shared swing model.
    pub pivots: Option<Vec<(u64, f64)>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot_detection_at_ms: Option<Vec<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot_confirmation_at_ms: Option<Vec<u64>>,
    pub rim_level: Option<f64>,
    pub base_level: Option<f64>,
    pub invalidation_level: Option<f64>,
    pub target_level: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalidated_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
}

impl StructureReversalProjection {
    /// Convert only a complete source-issued detector occurrence into typed
    /// attribution. Legacy or unverified projections remain unknown.
    pub fn source_attribution(
        &self,
        market_regime: Option<&str>,
        horizon_seconds: Option<u64>,
    ) -> Option<StructureAttribution> {
        source_structure_attribution(
            &self.detector_id,
            &self.result,
            &self.availability,
            &self.market_stream_status,
            self.opportunity_cluster_id.as_deref(),
            self.catalogue_id.as_deref(),
            self.opportunity_identity_version,
            self.detector_version.as_deref(),
            self.variant_id.as_deref(),
            self.parameters_sha256.as_deref(),
            self.parameters.as_ref(),
            StructureAttributionContext {
                timeframe: Some(format!("{}ms", self.timeframe_ms)),
                direction: self
                    .direction
                    .as_deref()
                    .filter(|value| matches!(*value, "bullish" | "bearish"))
                    .map(str::to_owned),
                structure_geometry: self.geometry.clone(),
                structure_pattern_geometry: self.pattern_geometry.clone(),
                cup_geometry: None,
                market_regime: market_regime
                    .filter(|value| matches!(*value, "range" | "trend" | "volatile" | "mixed"))
                    .map(str::to_owned),
                horizon_seconds,
                // Classical pattern projections carry their protective
                // structural boundary in typed geometry rather than the
                // legacy reversal `level` field. Reuse that boundary for
                // the shared directional target validation.
                level: self.level.or_else(|| {
                    self.pattern_geometry
                        .as_ref()
                        .and_then(|geometry| geometry.invalidation_level)
                }),
                sweep_extreme: self.sweep_extreme,
                target_level: self.target_level.or_else(|| {
                    self.pattern_geometry
                        .as_ref()
                        .and_then(|geometry| geometry.target_level)
                }),
                atr_at_sweep: self.atr_at_sweep,
                atr_at_structure: None,
                penetration_atr: self.penetration_atr,
                retest_tolerance_atr: None,
                occurred_at_ms: self.occurred_at_ms,
                detected_at_ms: self.detected_at_ms,
                confirmed_at_ms: self.confirmed_at_ms,
                expiry_at_ms: self.expiry_at_ms,
                confirmation_bars: self.confirmation_bars,
                attempt_number: None,
                trend_swing_occurrence_at_ms: None,
                trend_swing_confirmation_at_ms: None,
                countertrend_close_at_ms: None,
                scout_arm_evidence: None,
            },
        )
    }
}

impl StructureContinuationProjection {
    /// Continuation equivalent of `StructureReversalProjection::source_attribution`.
    pub fn source_attribution(
        &self,
        market_regime: Option<&str>,
        horizon_seconds: Option<u64>,
    ) -> Option<StructureAttribution> {
        if self.detector_id == "CONT-FAKEY:v1" {
            let (Some(boundary), Some(breakout), Some(reentry), Some(observed), Some(expiry)) = (
                self.boundary_level,
                self.breakout_at_ms,
                self.retest_at_ms,
                self.observed_at_ms,
                self.expiry_at_ms,
            ) else {
                return None;
            };
            if self.result != "match"
                || self.lifecycle_state.as_deref() != Some("confirmed")
                || !boundary.is_finite()
                || boundary <= 0.0
                || self
                    .direction
                    .as_deref()
                    .is_none_or(|direction| !matches!(direction, "bullish" | "bearish"))
                || breakout == 0
                || breakout >= reentry
                || reentry > observed
                || observed >= expiry
                || self.atr_at_breakout.is_some()
                || self.retest_tolerance_atr.is_some()
            {
                return None;
            }
        }
        let cup = (self.detector_id == "CLASS-CUP:v1")
            .then_some(self.cup_geometry.as_ref())
            .flatten();
        source_structure_attribution(
            &self.detector_id,
            &self.result,
            &self.availability,
            &self.market_stream_status,
            self.opportunity_cluster_id.as_deref(),
            self.catalogue_id.as_deref(),
            self.opportunity_identity_version,
            self.detector_version.as_deref(),
            self.variant_id.as_deref(),
            self.parameters_sha256.as_deref(),
            self.parameters.as_ref(),
            StructureAttributionContext {
                timeframe: Some(format!("{}ms", self.timeframe_ms)),
                direction: self
                    .direction
                    .as_deref()
                    .filter(|value| matches!(*value, "bullish" | "bearish"))
                    .map(str::to_owned),
                market_regime: market_regime
                    .filter(|value| matches!(*value, "range" | "trend" | "volatile" | "mixed"))
                    .map(str::to_owned),
                horizon_seconds,
                level: cup
                    .and_then(|geometry| geometry.rim_level)
                    .or(self.boundary_level),
                target_level: cup.and_then(|geometry| geometry.target_level),
                atr_at_structure: self.atr_at_breakout,
                retest_tolerance_atr: self.retest_tolerance_atr,
                occurred_at_ms: cup
                    .and_then(|geometry| geometry.occurred_at_ms)
                    .or(self.breakout_at_ms),
                detected_at_ms: cup
                    .and_then(|geometry| geometry.detected_at_ms)
                    .or(self.retest_at_ms)
                    .or(self.observed_at_ms),
                confirmed_at_ms: cup
                    .and_then(|geometry| geometry.confirmed_at_ms)
                    .or(self.retest_at_ms),
                expiry_at_ms: cup
                    .and_then(|geometry| geometry.expiry_at_ms)
                    .or(self.expiry_at_ms),
                attempt_number: self.attempt_number,
                trend_swing_occurrence_at_ms: self.trend_swing_occurrence_at_ms,
                trend_swing_confirmation_at_ms: self.trend_swing_confirmation_at_ms,
                countertrend_close_at_ms: self.countertrend_close_at_ms,
                cup_geometry: cup.cloned(),
                ..Default::default()
            },
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn source_structure_attribution(
    detector_id: &str,
    result: &str,
    availability: &str,
    market_stream_status: &str,
    opportunity_cluster_id: Option<&str>,
    catalogue_id: Option<&str>,
    identity_version: Option<u16>,
    detector_version: Option<&str>,
    variant_id: Option<&str>,
    parameters_sha256: Option<&str>,
    parameters: Option<&BTreeMap<String, f64>>,
    context: StructureAttributionContext,
) -> Option<StructureAttribution> {
    let (
        Some(opportunity_cluster_id),
        Some(catalogue_id),
        Some(detector_version),
        Some(variant_id),
        Some(parameters_sha256),
        Some(parameters),
    ) = (
        opportunity_cluster_id,
        catalogue_id,
        detector_version,
        variant_id,
        parameters_sha256,
        parameters,
    )
    else {
        return None;
    };
    let rejected = result != "match"
        || availability != "available"
        || market_stream_status != "continuous"
        || identity_version != Some(1)
        || detector_id != detector_version
        || crate::structure_catalogue::structure_catalogue_id_for_detector(detector_version)
            != Some(catalogue_id)
        || crate::structure_catalogue::structure_catalogue_capability(catalogue_id)
            != Some(crate::structure_catalogue::StructureCatalogueCapability::Supported)
        || crate::structure_catalogue::structure_catalogue_variant_for_detector(detector_version)
            .is_some_and(|canonical| canonical != variant_id)
        || !StructureAttribution::is_valid_opportunity_cluster_id(opportunity_cluster_id)
        || variant_id.trim().is_empty()
        || variant_id.len() > 128
        || context.timeframe.as_deref().is_none_or(str::is_empty)
        || context.timeframe.as_deref() == Some("0ms")
        || !matches!(context.direction.as_deref(), Some("bullish" | "bearish"))
        || parameters.is_empty()
        || parameters.len() > 64
        || parameters
            .iter()
            .any(|(key, value)| key.trim().is_empty() || key.len() > 128 || !value.is_finite())
        || parameters_sha256.len() != 64
        || !parameters_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || StructureAttribution::parameters_sha256_for(parameters).strip_prefix("sha256:")
            != Some(parameters_sha256);
    if rejected {
        return None;
    }
    if !context.is_valid() {
        return None;
    }
    let attribution = StructureAttribution {
        schema_version: StructureAttribution::SCHEMA_VERSION.to_owned(),
        catalogue_id: catalogue_id.to_owned(),
        detector_id: detector_id.to_owned(),
        detector_version: detector_version.to_owned(),
        variant_id: variant_id.to_owned(),
        parameters_sha256: format!("sha256:{parameters_sha256}"),
        parameters: Some(parameters.clone()),
        opportunity_cluster_id: opportunity_cluster_id.to_owned(),
        arm_role: "context".to_owned(),
        context: Some(context),
    };
    attribution.is_valid().then_some(attribution)
}

/// Return the canonical regime attached to a signal, deriving it from the
/// shared market features when the producer did not provide one.
pub fn market_regime(signal: &StrategyMarketSignal) -> Option<&'static str> {
    if let Some(regime) = signal.market_regime.as_deref() {
        match regime {
            "range" => return Some("range"),
            "trend" => return Some("trend"),
            "volatile" => return Some("volatile"),
            "mixed" => return Some("mixed"),
            _ => {}
        }
    }
    if signal
        .ranging_probability
        .is_some_and(|probability| probability.is_finite() && probability >= 0.65)
    {
        return Some("range");
    }
    if signal
        .components
        .trend_5m_volatility_units
        .is_some_and(|value| value.is_finite() && value.abs() >= 1.5)
    {
        return Some("trend");
    }
    if signal
        .components
        .volatility_1m_percent
        .is_some_and(|value| value.is_finite() && value.abs() >= 1.0)
    {
        return Some("volatile");
    }
    let has_regime_features = signal.ranging_probability.is_some()
        || signal.components.trend_5m_volatility_units.is_some()
        || signal.components.volatility_1m_percent.is_some();
    has_regime_features.then_some("mixed")
}

/// Versioned live classifier. Confidence describes separation from the
/// decision boundary; missing or non-finite features remain uncertain.
pub const LIVE_MARKET_STATE_VERSION: u16 = 2;

#[derive(Clone, Debug, Deserialize, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveMarketStateClassification {
    pub version: u16,
    /// Direction and structure combined: trend_up, trend_down, range or mixed.
    pub structure: String,
    /// Independent volatility dimension: low, normal, high or unknown.
    pub volatility_overlay: String,
    /// Legacy coarse label retained for existing Learning evidence attribution.
    pub evidence_regime: String,
    pub profile_key: String,
    pub confidence: f64,
    pub observed_at_ms: u64,
}

impl LiveMarketStateClassification {
    pub fn key_is_supported(key: &str) -> bool {
        let Some((version, dimensions)) = key.split_once(':') else {
            return false;
        };
        if version != "v2" {
            return false;
        }
        matches!(
            dimensions,
            "trend_up:low"
                | "trend_up:normal"
                | "trend_up:high"
                | "trend_up:unknown"
                | "trend_down:low"
                | "trend_down:normal"
                | "trend_down:high"
                | "trend_down:unknown"
                | "range:low"
                | "range:normal"
                | "range:high"
                | "range:unknown"
                | "mixed:low"
                | "mixed:normal"
                | "mixed:high"
                | "mixed:unknown"
        )
    }
}

pub fn classify_live_market_state(
    signal: &StrategyMarketSignal,
) -> Option<LiveMarketStateClassification> {
    let range_probability = signal.ranging_probability.filter(|value| value.is_finite());
    let trend = signal
        .components
        .trend_5m_volatility_units
        .filter(|value| value.is_finite());
    let volatility = signal
        .components
        .volatility_1m_percent
        .filter(|value| value.is_finite())
        .map(f64::abs);

    let (structure, evidence_regime, structural_confidence) =
        if let Some(probability) = range_probability.filter(|value| *value >= 0.65) {
            (
                "range",
                "range",
                ((probability - 0.5) * 2.0).clamp(0.0, 1.0),
            )
        } else if let Some(trend) = trend.filter(|value| value.abs() >= 1.5) {
            if trend.is_sign_positive() {
                (
                    "trend_up",
                    "trend",
                    ((trend.abs() - 1.0) / 1.0).clamp(0.0, 1.0),
                )
            } else {
                (
                    "trend_down",
                    "trend",
                    ((trend.abs() - 1.0) / 1.0).clamp(0.0, 1.0),
                )
            }
        } else if range_probability.is_some() || trend.is_some() || volatility.is_some() {
            let legacy = market_regime(signal);
            let direction = match signal.direction.to_ascii_lowercase().as_str() {
                "bullish" | "long" => "trend_up",
                "bearish" | "short" => "trend_down",
                _ => "mixed",
            };
            match legacy {
                Some("range") => ("range", "range", 0.5),
                Some("trend") if direction != "mixed" => (direction, "trend", 0.5),
                Some("trend") => ("mixed", "trend", 0.5),
                Some("volatile") | Some("mixed") | None => ("mixed", "mixed", 0.5),
                _ => ("mixed", "mixed", 0.5),
            }
        } else {
            return None;
        };
    let volatility_overlay = match volatility {
        Some(value) if value >= 1.0 => "high",
        Some(value) if value <= 0.2 => "low",
        Some(_) => "normal",
        None => "unknown",
    };
    let evidence_regime =
        if volatility.is_some_and(|value| value >= 1.0) && evidence_regime == "mixed" {
            "volatile"
        } else {
            evidence_regime
        };
    let completeness = if volatility.is_some() { 1.0 } else { 0.85 };
    Some(LiveMarketStateClassification {
        version: LIVE_MARKET_STATE_VERSION,
        evidence_regime: evidence_regime.to_owned(),
        profile_key: format!("v2:{structure}:{volatility_overlay}"),
        structure: structure.to_owned(),
        volatility_overlay: volatility_overlay.to_owned(),
        confidence: (structural_confidence * completeness).clamp(0.0, 1.0),
        observed_at_ms: signal.timestamp,
    })
}

/// Select strategy-specific inputs from one shared Insights snapshot.
/// This adapter belongs to Strategy so coordinators do not interpret features.
pub fn prepare_live_strategy_signal(
    signal: &StrategyMarketSignal,
    strategy: Strategy,
    parameters: &BTreeMap<String, f64>,
) -> Result<StrategyMarketSignal, String> {
    let parameter = |key: StrategyParameterKey| {
        parameters
            .get(key.as_str())
            .copied()
            .ok_or_else(|| format!("Configured parameter '{}' is unavailable", key.as_str()))
    };
    let mut configured = signal.clone();
    match strategy {
        Strategy::LiveMomentum => {
            let momentum_window = parameter(StrategyParameterKey::MomentumLookbackSeconds)? as u16;
            let trend_window = parameter(StrategyParameterKey::TrendLookbackSeconds)? as u16;
            configured.components.momentum_10s_percent = Some(
                signal
                    .components
                    .momentum_by_window
                    .iter()
                    .find(|feature| feature.window_seconds == momentum_window)
                    .and_then(|feature| feature.value)
                    .unwrap_or(0.0),
            );
            configured.components.trend_5m_volatility_units = Some(
                signal
                    .components
                    .trend_volatility_units_by_window
                    .iter()
                    .find(|feature| feature.window_seconds == trend_window)
                    .and_then(|feature| feature.value)
                    .unwrap_or(0.0),
            );
        }
        Strategy::LiveTradeFlow => {
            let configured_window = parameter(StrategyParameterKey::TradeFlowWindowSeconds)?;
            // Learned values can be fractional while Insights exposes discrete
            // windows; use the nearest supported feature instead of skipping the symbol.
            configured.components.trade_flow_imbalance = signal
                .components
                .trade_flow_by_window
                .iter()
                .min_by(|left, right| {
                    (f64::from(left.window_seconds) - configured_window)
                        .abs()
                        .total_cmp(&(f64::from(right.window_seconds) - configured_window).abs())
                })
                .ok_or_else(|| "Insights supplied no trade-flow windows".to_owned())?
                .value;
        }
        Strategy::LiveOrderBook => {
            let depth = parameter(StrategyParameterKey::BookDepthLevels)? as u8;
            let momentum_window = parameter(StrategyParameterKey::MomentumLookbackSeconds)? as u16;
            configured.components.book_imbalance = signal
                .components
                .book_imbalance_by_depth
                .iter()
                .find(|feature| feature.depth_levels == depth)
                .ok_or_else(|| format!("Order-book feature at depth {depth} is missing"))?
                .value;
            configured.components.momentum_10s_percent = signal
                .components
                .momentum_by_window
                .iter()
                .find(|feature| feature.window_seconds == momentum_window)
                .ok_or_else(|| format!("Momentum feature window {momentum_window}s is missing"))?
                .value;
        }
        Strategy::LiveVwapDislocation => {
            let window = parameter(StrategyParameterKey::VwapLookbackSeconds)? as u16;
            let momentum_window = parameter(StrategyParameterKey::MomentumLookbackSeconds)? as u16;
            let minimum_count = parameter(StrategyParameterKey::VwapMinimumTradeCount)? as u16;
            let minimum_span_ms =
                (parameter(StrategyParameterKey::VwapMinimumTradeSpanSeconds)? * 1_000.0) as u32;
            configured.components.momentum_10s_percent = signal
                .components
                .momentum_by_window
                .iter()
                .find(|feature| feature.window_seconds == momentum_window)
                .ok_or_else(|| format!("Momentum feature window {momentum_window}s is missing"))?
                .value;
            let feature = signal
                .components
                .vwap_dislocation_by_window
                .iter()
                .find(|feature| feature.window_seconds == window)
                .ok_or_else(|| format!("VWAP-dislocation feature window {window}s is missing"))?;
            configured.components.mispricing_vs_vwap_bps = (feature.sample_count >= minimum_count
                && feature.span_ms >= minimum_span_ms)
                .then_some(feature.value)
                .flatten();
        }
        Strategy::LiveAbsorptionPressure => {
            let window = parameter(StrategyParameterKey::AbsorptionLookbackSeconds)? as u16;
            let replenishment_ms =
                (parameter(StrategyParameterKey::AbsorptionReplenishmentSeconds)? * 1_000.0) as u32;
            let tolerance = parameter(StrategyParameterKey::AbsorptionTouchToleranceBps)?;
            let maximum_move = parameter(StrategyParameterKey::AbsorptionMaximumPriceMovePercent)?;
            let momentum_window = parameter(StrategyParameterKey::MomentumLookbackSeconds)? as u16;
            let movement = signal
                .components
                .momentum_by_window
                .iter()
                .find(|feature| feature.window_seconds == momentum_window)
                .ok_or_else(|| format!("Momentum feature window {momentum_window}s is missing"))?
                .value
                .ok_or_else(|| {
                    format!("Momentum feature window {momentum_window}s has no value yet")
                })?;
            configured.components.momentum_10s_percent = Some(movement);
            if movement.abs() > maximum_move {
                return Err(format!(
                    "Price movement {movement:.4}% exceeds the configured maximum {maximum_move:.4}%"
                ));
            }
            let pressure = signal
                .components
                .absorption_pressure_by_window
                .iter()
                .find(|feature| {
                    feature.window_seconds == window
                        && feature.replenishment_window_ms == replenishment_ms
                        && (feature.touch_tolerance_bps - tolerance).abs() < 1e-6
                })
                .and_then(|feature| feature.value);
            let flow_window = parameter(StrategyParameterKey::TradeFlowWindowSeconds)?;
            let minimum_flow = parameter(StrategyParameterKey::AbsorptionMinimumFlowImbalance)?;
            let flow_fallback = signal
                .components
                .trade_flow_by_window
                .iter()
                .min_by(|left, right| {
                    (f64::from(left.window_seconds) - flow_window)
                        .abs()
                        .total_cmp(&(f64::from(right.window_seconds) - flow_window).abs())
                })
                .and_then(|feature| feature.value)
                .filter(|flow| flow.abs() >= minimum_flow)
                .map(|flow| -flow);
            configured.components.pressure_without_price_move = pressure.or(flow_fallback);
        }
        Strategy::LiveRangeMeanReversion => {
            let direction = if signal
                .ranging_probability
                .is_some_and(|probability| probability.is_finite() && probability >= 0.70)
            {
                signal.range_location.and_then(|value| {
                    if !value.is_finite() {
                        None
                    } else if value <= 0.12 {
                        Some("bullish")
                    } else if value >= 0.88 {
                        Some("bearish")
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            configured.direction = direction.unwrap_or("ranging").to_owned();
        }
        _ => {
            return Err(format!(
                "Strategy '{}' has no live-feature adapter",
                strategy.as_str()
            ));
        }
    }
    configured.strategy = Some(strategy.as_str().to_owned());
    configured.components.momentum_by_window.clear();
    configured
        .components
        .trend_volatility_units_by_window
        .clear();
    configured.components.trade_flow_by_window.clear();
    configured.components.book_imbalance_by_depth.clear();
    configured.components.vwap_dislocation_by_window.clear();
    configured.components.absorption_pressure_by_window.clear();
    Ok(configured)
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, serde::Serialize)]
#[serde(default)]
pub struct SignalComponents {
    pub momentum_10s_percent: Option<f64>,
    pub trend_5m_volatility_units: Option<f64>,
    pub trade_flow_imbalance: Option<f64>,
    pub book_imbalance: Option<f64>,
    pub volatility_1m_percent: Option<f64>,
    pub mispricing_vs_vwap_bps: Option<f64>,
    pub pressure_without_price_move: Option<f64>,
    pub aggressor_cost_bps: Option<f64>,
    pub momentum_by_window: Vec<WindowedSignalValue>,
    pub trend_volatility_units_by_window: Vec<WindowedSignalValue>,
    pub trade_flow_by_window: Vec<WindowedSignalValue>,
    pub book_imbalance_by_depth: Vec<DepthSignalValue>,
    pub vwap_dislocation_by_window: Vec<WindowedSignalValue>,
    pub absorption_pressure_by_window: Vec<AbsorptionPressureValue>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, serde::Serialize)]
pub struct WindowedSignalValue {
    pub window_seconds: u16,
    pub value: Option<f64>,
    pub sample_count: u16,
    pub span_ms: u32,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, serde::Serialize)]
pub struct DepthSignalValue {
    pub depth_levels: u8,
    pub value: Option<f64>,
}
#[derive(Clone, Debug, Default, Deserialize, PartialEq, serde::Serialize)]
pub struct AbsorptionPressureValue {
    pub window_seconds: u16,
    pub replenishment_window_ms: u32,
    pub touch_tolerance_bps: f64,
    pub value: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, serde::Serialize)]
#[serde(default)]
pub struct DailyStrategySignalFeatures {
    pub observed_close: Option<f64>,
    pub primary_level: Option<f64>,
    pub secondary_level: Option<f64>,
    pub btc_gate_required: bool,
    pub btc_close: Option<f64>,
    pub btc_sma: Option<f64>,
    pub primary_metric_value: Option<f64>,
    pub strategy_order_size_multiplier: Option<f64>,
    pub monthly_anchor_close_time_ms: Option<u64>,
    pub cross_sectional_metric_value: Option<f64>,
    pub cross_sectional_threshold: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyWalkForwardEvidenceScope {
    ExactProfileRegime,
    ExactProfileUnconditioned,
    SymbolStrategyRegimeFallback,
    SymbolStrategyUnconditionedFallback,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyWalkForwardEstimator {
    /// Legacy bootstrap over completed outcomes, not an OOS portfolio stream.
    CompletedOutcomeClusters,
    RollingOriginPortfolio,
    #[default]
    Unspecified,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyWalkForwardCoverage {
    Partial,
    Complete,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StrategyWalkForwardValidationStatus {
    Validated,
    Failed,
    #[default]
    NotValidated,
}

/// Source lineage for rolling-origin out-of-sample folds and the untouched
/// final holdout. This bounded summary points to a durable Learning
/// certificate that resolves the exact event IDs, fold membership, cursors,
/// and cost evidence for an independent audit. Schema version 3 binds that
/// certificate to the effective parameter profile, version, regime, direction,
/// and optional strategy decision horizon. Digests
/// use SHA-256 over sorted unique UTF-8 event IDs joined by newline; fold
/// ranges use a canonical serialized ordered range list. The intersection
/// digest is the digest of the empty set only when the OOS and final-holdout
/// ID sets are disjoint.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, serde::Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StrategyWalkForwardValidationLineage {
    pub schema_version: u16,
    /// Exact effective Strategy profile ID that produced the validation set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    /// Exact version of `profile_id` used to validate this evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_version: Option<u64>,
    /// Canonical market regime of the exact source cohort.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market_regime: Option<String>,
    /// Canonical direction (`long` or `short`) of the exact source cohort.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    /// Present only when the strategy decision is explicitly horizon scoped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub horizon_seconds: Option<u64>,
    /// Explicit accounting basis; Scout counterfactual fees are modeled from
    /// source quotes and versioned schedules, never represented as settlement.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_evidence_class: Option<String>,
    /// `fixed_seconds` when `horizonSeconds` is present, or
    /// `strategy_exit_unconditioned` only when every source outcome is an
    /// exact strategy-exit row with no markout horizon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub horizon_scope: Option<String>,
    pub source_certificate_id: Option<String>,
    pub source_epoch: Option<String>,
    /// Digest of the canonical ordered per-worker source epoch/cursor bundle.
    /// Scalar cursors may be omitted for multi-worker sources only when this
    /// digest resolves through the durable certificate.
    pub source_lineage_sha256: Option<String>,
    pub source_cursor_start: Option<String>,
    pub source_cursor_end: Option<String>,
    pub oos_fold_count: usize,
    pub oos_source_event_count: usize,
    pub oos_source_event_ids_sha256: Option<String>,
    pub oos_fold_ranges_sha256: Option<String>,
    pub oos_start_timestamp_ms: u64,
    pub oos_end_timestamp_ms: u64,
    pub final_holdout_source_event_count: usize,
    pub final_holdout_source_event_ids_sha256: Option<String>,
    pub final_holdout_start_timestamp_ms: u64,
    pub final_holdout_end_timestamp_ms: u64,
    pub oos_holdout_intersection_count: usize,
    pub oos_holdout_intersection_ids_sha256: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, serde::Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StrategyWalkForwardEvidence {
    /// Contract version carried with Learning snapshots, AutoTrader profiles,
    /// and Strategy decisions. Version zero identifies pre-contract payloads.
    pub evidence_contract_version: u16,
    pub estimator: StrategyWalkForwardEstimator,
    pub history_coverage: StrategyWalkForwardCoverage,
    pub cost_coverage: StrategyWalkForwardCoverage,
    pub search_family_coverage: StrategyWalkForwardCoverage,
    pub point_in_time_cutoff_timestamp_ms: Option<u64>,
    pub final_holdout_status: StrategyWalkForwardValidationStatus,
    /// Absent on legacy and currently unvalidated Learning evidence.
    pub validation_lineage: Option<StrategyWalkForwardValidationLineage>,
    /// Explicit source-backed dependence/independence validation. Clustered
    /// intervals alone do not establish independent observations.
    pub independence_status: StrategyWalkForwardValidationStatus,
    pub oos_fold_count: usize,
    pub spa_p_value: Option<f64>,
    pub sample_count: usize,
    pub positive_net_rate: Option<f64>,
    pub average_net_return_percent: Option<f64>,
    pub last_sample_timestamp_ms: u64,
    /// Cluster-robust 95% interval around net expectancy, in percent.
    pub expectancy_ci_low_percent: Option<f64>,
    pub expectancy_ci_high_percent: Option<f64>,
    /// Kish effective sample size after outcome-age weighting.
    pub effective_sample_size: Option<f64>,
    /// Number of distinct UTC outcome-date windows represented.
    pub window_count: usize,
    /// Peak-to-trough drawdown of chronological compounded net returns.
    pub max_drawdown_percent: Option<f64>,
    /// Mean loss magnitude across negative net outcomes.
    pub downside_loss_percent: Option<f64>,
    /// Identifies exact-profile evidence versus a broader symbol/strategy fallback.
    pub evidence_scope: StrategyWalkForwardEvidenceScope,
}
impl DailyStrategySignalFeatures {
    pub fn close_above(&self, level: Option<f64>) -> bool {
        self.observed_close
            .zip(level)
            .is_some_and(|(c, l)| c.is_finite() && l.is_finite() && c > l)
    }
    pub fn btc_gate_passes(&self) -> bool {
        !self.btc_gate_required
            || self
                .btc_close
                .zip(self.btc_sma)
                .is_some_and(|(c, s)| c.is_finite() && s.is_finite() && c > s)
    }
    pub fn cross_sectional_leader(&self) -> bool {
        self.cross_sectional_metric_value
            .zip(self.cross_sectional_threshold)
            .is_some_and(|(v, t)| v.is_finite() && t.is_finite() && v >= t)
    }
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct DatedCarryCandidate {
    pub spot_symbol: String,
    pub future_symbol: String,
    pub expiry_ms: u64,
    pub days_to_expiry: f64,
    pub quantity: f64,
    pub spot_ask: f64,
    pub future_bid: f64,
    #[serde(default)]
    pub spot_bid: f64,
    #[serde(default)]
    pub future_ask: f64,
    pub basis_percent: f64,
    pub net_after_budget_percent: f64,
    pub eligible: bool,
    pub reason: String,
}
#[derive(Clone, Copy, Debug, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DatedCarrySettlementSource {
    Official,
    #[serde(rename = "index_1m_estimate")]
    Index1mEstimate,
}
impl DatedCarrySettlementSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::Index1mEstimate => "index_1m_estimate",
        }
    }
}
#[derive(Clone, Debug)]
pub enum StrategySpecificSignal {
    DatedCarryEntry {
        emitted_at_ms: u64,
        evaluated_at_ms: u64,
        candidate: DatedCarryCandidate,
    },
    DatedCarrySettlement {
        emitted_at_ms: u64,
        evaluated_at_ms: u64,
        spot_symbol: String,
        future_symbol: String,
        expiry_ms: u64,
        spot_exit_twap: f64,
        settlement_price: f64,
        settlement_source: Option<DatedCarrySettlementSource>,
    },
}

/// Typed binding passed to an evaluator only after the live worker revalidates
/// the active policy, exact profile and current source opportunity.
#[derive(Clone, Debug)]
pub(crate) struct ValidatedStructurePolicyInput {
    pub(crate) reference: crate::StructurePolicyReference,
    pub(crate) action: crate::StructurePolicyAction,
    pub(crate) opportunity: crate::StructureAttribution,
}

/// Typed strategy-only input shared by AutoTrader and Scouts. Market calculations and
/// lifecycle context are prepared by the caller; evaluators do not read feeds.
#[derive(Clone, Debug)]
pub struct StrategyInput {
    pub signal: Option<StrategyMarketSignal>,
    pub specific_signal: Option<StrategySpecificSignal>,
    pub daily_features: Option<DailyStrategySignalFeatures>,
    pub walk_forward_evidence: Option<StrategyWalkForwardEvidence>,
    pub(crate) structure_policy: Option<ValidatedStructurePolicyInput>,
    pub direction: Option<SignalDirection>,
    pub strategy: Option<crate::Strategy>,
    pub parameters: BTreeMap<String, f64>,
    pub position_open: bool,
    pub strategy_enabled: bool,
    pub signal_active: Option<bool>,
    pub rebalance_required: bool,
}
impl StrategyInput {
    /// Build the same typed evaluator input from a serialized signal candidate.
    /// The candidate contract is the `Signal` JSON published by Insights.
    pub fn from_candidate_json(
        candidate: serde_json::Value,
        parameters: BTreeMap<String, f64>,
    ) -> Result<Self, String> {
        let signal: StrategyMarketSignal = serde_json::from_value(candidate)
            .map_err(|error| format!("invalid strategy candidate: {error}"))?;
        Ok(Self::entry(&signal, &parameters))
    }
    pub fn entry(signal: &StrategyMarketSignal, parameters: &BTreeMap<String, f64>) -> Self {
        let daily_features = signal
            .strategy_decision
            .clone()
            .and_then(|value| serde_json::from_value(value).ok());
        let walk_forward_evidence = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_walk_forward"))
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok());
        let strategy = signal
            .strategy
            .as_deref()
            .and_then(crate::Strategy::from_name);
        Self {
            signal: Some(signal.clone()),
            specific_signal: None,
            daily_features,
            walk_forward_evidence,
            structure_policy: None,
            direction: SignalDirection::from_wire(&signal.direction),
            strategy,
            parameters: parameters.clone(),
            position_open: false,
            strategy_enabled: true,
            signal_active: None,
            rebalance_required: false,
        }
    }
    pub fn position(
        parameters: &BTreeMap<String, f64>,
        strategy_enabled: bool,
        signal_active: Option<bool>,
        rebalance_required: bool,
    ) -> Self {
        Self {
            signal: None,
            specific_signal: None,
            daily_features: None,
            walk_forward_evidence: None,
            structure_policy: None,
            direction: None,
            strategy: None,
            parameters: parameters.clone(),
            position_open: true,
            strategy_enabled,
            signal_active,
            rebalance_required,
        }
    }
    pub fn dated_carry_entry(
        candidate: &DatedCarryCandidate,
        emitted_at_ms: u64,
        evaluated_at_ms: u64,
        parameters: &BTreeMap<String, f64>,
    ) -> Self {
        Self {
            signal: None,
            specific_signal: Some(StrategySpecificSignal::DatedCarryEntry {
                emitted_at_ms,
                evaluated_at_ms,
                candidate: candidate.clone(),
            }),
            daily_features: None,
            walk_forward_evidence: None,
            structure_policy: None,
            direction: None,
            strategy: Some(crate::Strategy::DatedCarry),
            parameters: parameters.clone(),
            position_open: false,
            strategy_enabled: true,
            signal_active: None,
            rebalance_required: false,
        }
    }
    pub fn dated_carry_settlement(
        emitted_at_ms: u64,
        evaluated_at_ms: u64,
        spot_symbol: &str,
        future_symbol: &str,
        expiry_ms: u64,
        spot_exit_twap: f64,
        settlement_price: f64,
        settlement_source: Option<DatedCarrySettlementSource>,
        parameters: &BTreeMap<String, f64>,
    ) -> Self {
        Self {
            signal: None,
            specific_signal: Some(StrategySpecificSignal::DatedCarrySettlement {
                emitted_at_ms,
                evaluated_at_ms,
                spot_symbol: spot_symbol.into(),
                future_symbol: future_symbol.into(),
                expiry_ms,
                spot_exit_twap,
                settlement_price,
                settlement_source,
            }),
            daily_features: None,
            walk_forward_evidence: None,
            structure_policy: None,
            direction: None,
            strategy: Some(crate::Strategy::DatedCarry),
            parameters: parameters.clone(),
            position_open: true,
            strategy_enabled: true,
            signal_active: None,
            rebalance_required: false,
        }
    }
}

impl SignalDirection {
    pub fn from_wire(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "UP" | "LONG" | "BULLISH" => Some(Self::Long),
            "DOWN" | "SHORT" | "BEARISH" => Some(Self::Short),
            _ => None,
        }
    }

    pub fn non_directional_reason(value: &str) -> String {
        let value = value.trim();
        if value.eq_ignore_ascii_case("neutral") {
            "Signal direction is neutral".to_owned()
        } else if value.is_empty() {
            "Signal direction is unavailable (missing or empty)".to_owned()
        } else {
            format!("Signal direction '{value}' is unsupported")
        }
    }
}

#[cfg(test)]
mod signal_direction_tests {
    use super::SignalDirection;

    #[test]
    fn explains_neutral_missing_and_unsupported_directions_separately() {
        assert_eq!(
            SignalDirection::non_directional_reason("neutral"),
            "Signal direction is neutral"
        );
        assert_eq!(
            SignalDirection::non_directional_reason("  "),
            "Signal direction is unavailable (missing or empty)"
        );
        assert_eq!(
            SignalDirection::non_directional_reason("ranging"),
            "Signal direction 'ranging' is unsupported"
        );
    }
}

#[cfg(test)]
mod market_regime_tests {
    use super::{
        LiveMarketStateClassification, StrategyMarketSignal, classify_live_market_state,
        market_regime,
    };

    #[test]
    fn uses_canonical_regime_then_derives_it_from_market_features() {
        let explicit = StrategyMarketSignal {
            market_regime: Some("range".into()),
            ranging_probability: Some(0.1),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        assert_eq!(market_regime(&explicit), Some("range"));

        let volatile = StrategyMarketSignal {
            components: super::SignalComponents {
                volatility_1m_percent: Some(1.2),
                ..Default::default()
            },
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        assert_eq!(market_regime(&volatile), Some("volatile"));
        assert_eq!(market_regime(&StrategyMarketSignal::default()), None);
    }

    #[test]
    fn live_market_state_reports_confidence_and_uncertainty() {
        let range = StrategyMarketSignal {
            ranging_probability: Some(0.9),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        let state = classify_live_market_state(&range).unwrap();
        assert_eq!(state.version, 2);
        assert_eq!(state.structure, "range");
        assert_eq!(state.volatility_overlay, "unknown");
        assert_eq!(state.evidence_regime, "range");
        assert_eq!(state.profile_key, "v2:range:unknown");
        assert_eq!(state.confidence, 0.68);
        assert_eq!(state.observed_at_ms, 0);
        let missing = StrategyMarketSignal::default();
        assert!(classify_live_market_state(&missing).is_none());
    }

    #[test]
    fn live_market_state_keeps_direction_and_volatility_as_orthogonal_dimensions() {
        let bullish = StrategyMarketSignal {
            timestamp: 123,
            components: super::SignalComponents {
                trend_5m_volatility_units: Some(2.0),
                volatility_1m_percent: Some(1.2),
                ..Default::default()
            },
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        let state = classify_live_market_state(&bullish).unwrap();
        assert_eq!(state.structure, "trend_up");
        assert_eq!(state.volatility_overlay, "high");
        assert_eq!(state.evidence_regime, "trend");
        assert_eq!(state.profile_key, "v2:trend_up:high");
        assert_eq!(state.observed_at_ms, 123);

        let bearish = StrategyMarketSignal {
            components: super::SignalComponents {
                trend_5m_volatility_units: Some(-2.0),
                volatility_1m_percent: Some(0.1),
                ..Default::default()
            },
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        let state = classify_live_market_state(&bearish).unwrap();
        assert_eq!(state.structure, "trend_down");
        assert_eq!(state.volatility_overlay, "low");
        assert_eq!(state.profile_key, "v2:trend_down:low");
        assert!(LiveMarketStateClassification::key_is_supported(
            &state.profile_key
        ));
        assert!(!LiveMarketStateClassification::key_is_supported(
            "v3:trend_down:low"
        ));
    }
}

#[cfg(test)]
mod walk_forward_evidence_contract_tests {
    use super::*;

    #[test]
    fn evidence_contract_is_versioned_and_legacy_payloads_are_unvalidated() {
        let legacy: StrategyWalkForwardEvidence = serde_json::from_value(serde_json::json!({
            "sampleCount": 40,
            "expectancyCiLowPercent": 0.1
        }))
        .unwrap();
        assert_eq!(legacy.evidence_contract_version, 0);
        assert_eq!(legacy.estimator, StrategyWalkForwardEstimator::Unspecified);
        assert_eq!(
            legacy.final_holdout_status,
            StrategyWalkForwardValidationStatus::NotValidated
        );
        assert_eq!(
            legacy.independence_status,
            StrategyWalkForwardValidationStatus::NotValidated
        );
        assert!(legacy.validation_lineage.is_none());

        let legacy_lineage: StrategyWalkForwardValidationLineage =
            serde_json::from_value(serde_json::json!({
                "schemaVersion": 1,
                "sourceCertificateId": "legacy-certificate"
            }))
            .unwrap();
        assert_eq!(legacy_lineage.schema_version, 1);
        assert!(legacy_lineage.profile_id.is_none());
        assert!(legacy_lineage.profile_version.is_none());

        let profile_bound_lineage = StrategyWalkForwardValidationLineage {
            schema_version: 3,
            profile_id: Some("profile-exact".into()),
            profile_version: Some(7),
            market_regime: Some("trend".into()),
            direction: Some("long".into()),
            horizon_seconds: Some(300),
            cost_evidence_class: Some("source_backed_modeled_counterfactual_spot".into()),
            horizon_scope: Some("fixed_seconds".into()),
            source_lineage_sha256: Some(format!("sha256:{}", "a".repeat(64))),
            ..Default::default()
        };
        let payload = serde_json::to_value(profile_bound_lineage).unwrap();
        assert_eq!(payload["schemaVersion"], 3);
        assert_eq!(payload["profileId"], "profile-exact");
        assert_eq!(payload["profileVersion"], 7);
        assert_eq!(payload["marketRegime"], "trend");
        assert_eq!(payload["direction"], "long");
        assert_eq!(payload["horizonSeconds"], 300);
        assert_eq!(
            payload["costEvidenceClass"],
            "source_backed_modeled_counterfactual_spot"
        );
        assert_eq!(payload["horizonScope"], "fixed_seconds");
        assert_eq!(
            payload["sourceLineageSha256"],
            format!("sha256:{}", "a".repeat(64))
        );

        let versioned = StrategyWalkForwardEvidence {
            evidence_contract_version: 3,
            estimator: StrategyWalkForwardEstimator::RollingOriginPortfolio,
            history_coverage: StrategyWalkForwardCoverage::Complete,
            cost_coverage: StrategyWalkForwardCoverage::Complete,
            search_family_coverage: StrategyWalkForwardCoverage::Complete,
            point_in_time_cutoff_timestamp_ms: Some(123),
            final_holdout_status: StrategyWalkForwardValidationStatus::Validated,
            independence_status: StrategyWalkForwardValidationStatus::NotValidated,
            validation_lineage: None,
            oos_fold_count: 8,
            spa_p_value: Some(0.02),
            ..Default::default()
        };
        let payload = serde_json::to_value(versioned).unwrap();
        assert_eq!(payload["evidenceContractVersion"], 3);
        assert_eq!(payload["estimator"], "rolling_origin_portfolio");
        assert_eq!(payload["pointInTimeCutoffTimestampMs"], 123);
        assert_eq!(payload["finalHoldoutStatus"], "validated");
        assert_eq!(payload["independenceStatus"], "not_validated");
        assert!(payload["validationLineage"].is_null());
        assert_eq!(payload["spaPValue"], 0.02);
    }
}

#[cfg(test)]
mod structure_projection_contract_tests {
    use super::{
        StrategyInput, StrategyMarketSignal, StructureAttribution, StructureContinuationProjection,
        StructureCupGeometry, StructureReversalGeometry, StructureReversalProjection,
    };
    use std::collections::BTreeMap;

    #[test]
    fn legacy_signal_defaults_structure_projection_to_empty() {
        let legacy: StrategyMarketSignal = serde_json::from_value(serde_json::json!({
            "symbol": "BTC-USDT",
            "direction": "bullish",
            "timestamp": 1_800_000_000_000_u64
        }))
        .unwrap();
        assert!(legacy.candle_reversals.is_empty());
        assert!(legacy.continuations.is_empty());
    }

    #[test]
    fn structure_projection_survives_serialized_scout_signal_path() {
        let signal: StrategyMarketSignal = serde_json::from_value(serde_json::json!({
            "symbol": "BTC-USDT",
            "direction": "bullish",
            "timestamp": 1_800_000_000_000_u64,
            "candle_reversals": [{
                "detector_id": "REV-SFP:v1",
                "result": "match",
                "direction": "bearish",
                "timeframe_ms": 60_000,
                "availability": "available",
                "market_stream_status": "continuous",
                "volume_status": "complete",
                "gap_count": 2,
                "rejected_out_of_order": 1,
                "restart_generation": 3,
                "observed_at_ms": 1_800_000_000_123_u64,
                "level": 100.0,
                "sweep_extreme": 101.0,
                "target_level": 90.0,
                "atr_at_sweep": 2.0,
                "penetration_atr": 0.2,
                "occurred_at_ms": 1_800_000_000_000_u64,
                "detected_at_ms": 1_800_000_000_020_u64,
                "confirmed_at_ms": 1_800_000_000_100_u64,
                "expiry_at_ms": 1_800_000_000_700_u64,
                "confirmation_bars": 2,
                "opportunity_cluster_id": "op1-test-fixture-01",
                "catalogue_id": "REV-SFP",
                "opportunity_identity_version": 1,
                "detector_version": "REV-SFP:v1",
                "variant_id": "default",
                "parameters_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "parameters": {"lookback_bars": 20.0, "penetration_atr_max": 0.25}
            }, {
                "detector_id": "REV-2BAR:v1",
                "result": "no_match",
                "direction": null,
                "timeframe_ms": 60_000,
                "availability": "available",
                "market_stream_status": "continuous",
                "volume_status": "complete",
                "gap_count": 0,
                "rejected_out_of_order": 0,
                "restart_generation": 0,
                "observed_at_ms": 1_800_000_000_123_u64
            }],
            "continuations": [{
                "detector_id": "trend_pullback_v1",
                "result": "watch",
                "direction": "bearish",
                "timeframe_ms": 300_000,
                "availability": "warming_up",
                "market_stream_status": "restarted",
                "volume_status": "partial",
                "gap_count": 4,
                "rejected_out_of_order": 2,
                "restart_generation": 5,
                "observed_at_ms": null
            }]
        }))
        .unwrap();

        let serialized = serde_json::to_value(&signal).unwrap();
        let scout_candidate = StrategyInput::from_candidate_json(
            serialized.clone(),
            std::collections::BTreeMap::new(),
        )
        .unwrap();
        let scout_candidate_signal = scout_candidate.signal.unwrap();
        assert_eq!(scout_candidate_signal, signal);
        assert_eq!(
            serialized["candle_reversals"][0]["detector_id"],
            "REV-SFP:v1"
        );
        assert_eq!(
            serialized["candle_reversals"][0]["observed_at_ms"],
            1_800_000_000_123_u64
        );
        assert_eq!(serialized["candle_reversals"][0]["level"], 100.0);
        assert_eq!(serialized["candle_reversals"][0]["sweep_extreme"], 101.0);
        assert_eq!(serialized["candle_reversals"][0]["target_level"], 90.0);
        assert_eq!(serialized["candle_reversals"][0]["atr_at_sweep"], 2.0);
        assert_eq!(serialized["candle_reversals"][0]["penetration_atr"], 0.2);
        assert_eq!(
            scout_candidate_signal.candle_reversals[0].target_level,
            Some(90.0)
        );
        assert_eq!(
            serialized["candle_reversals"][0]["occurred_at_ms"],
            1_800_000_000_000_u64
        );
        assert_eq!(
            serialized["candle_reversals"][0]["detected_at_ms"],
            1_800_000_000_020_u64
        );
        assert_eq!(
            serialized["candle_reversals"][0]["confirmed_at_ms"],
            1_800_000_000_100_u64
        );
        assert_eq!(
            serialized["candle_reversals"][0]["expiry_at_ms"],
            1_800_000_000_700_u64
        );
        assert_eq!(serialized["candle_reversals"][0]["confirmation_bars"], 2);
        // Synthetic contract fixture only; production IDs and metadata must
        // be issued by the durable Insights detector lifecycle.
        assert_eq!(
            serialized["candle_reversals"][0]["opportunity_cluster_id"],
            "op1-test-fixture-01"
        );
        assert_eq!(serialized["candle_reversals"][0]["catalogue_id"], "REV-SFP");
        assert_eq!(
            serialized["candle_reversals"][0]["opportunity_identity_version"],
            1
        );
        assert_eq!(
            serialized["candle_reversals"][0]["detector_version"],
            "REV-SFP:v1"
        );
        assert_eq!(serialized["candle_reversals"][0]["variant_id"], "default");
        assert_eq!(
            serialized["candle_reversals"][0]["parameters_sha256"],
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(
            serialized["candle_reversals"][0]["parameters"]["lookback_bars"],
            20.0
        );
        assert!(serialized["candle_reversals"][1]["opportunity_cluster_id"].is_null());
        assert!(serialized["candle_reversals"][1]["level"].is_null());
        assert!(serialized["candle_reversals"][1]["penetration_atr"].is_null());
        assert_eq!(serialized["continuations"][0]["availability"], "warming_up");
        assert_eq!(
            serialized["continuations"][0]["market_stream_status"],
            "restarted"
        );
        assert_eq!(
            serialized["continuations"][0]["observed_at_ms"],
            serde_json::Value::Null
        );
        assert!(serialized.get("structure_attribution").is_none());
        assert!(serialized.get("opportunity_cluster").is_none());
    }

    #[test]
    fn breakout_pullback_projection_preserves_verified_boundary_and_retest_lineage() {
        let parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("minimum_breakout_clearance_atr".to_owned(), 0.05),
            ("maximum_retest_tolerance_atr".to_owned(), 0.25),
            ("maximum_retest_bars".to_owned(), 10.0),
        ]);
        let projection = StructureContinuationProjection {
            detector_id: "CONT-BP:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            volume_status: "complete".into(),
            gap_count: 0,
            rejected_out_of_order: 0,
            restart_generation: 1,
            observed_at_ms: Some(1_020),
            boundary_level: Some(100.0),
            breakout_at_ms: Some(1_000),
            retest_at_ms: Some(1_020),
            atr_at_breakout: Some(2.0),
            retest_tolerance_atr: Some(0.25),
            expiry_at_ms: Some(1_600),
            attempt_number: None,
            trend_swing_occurrence_at_ms: None,
            trend_swing_confirmation_at_ms: None,
            countertrend_close_at_ms: None,
            lifecycle_state: None,
            cup_geometry: None,
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some("CONT-BP".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("CONT-BP:v1".into()),
            variant_id: Some("breakout-retest".into()),
            parameters_sha256: Some(
                StructureAttribution::parameters_sha256_for(&parameters)
                    .strip_prefix("sha256:")
                    .unwrap()
                    .to_owned(),
            ),
            parameters: Some(parameters),
        };
        let attribution = projection
            .source_attribution(Some("range"), Some(300))
            .expect("supported source-issued breakout-pullback identity becomes attribution");
        assert_eq!(attribution.catalogue_id, "CONT-BP");
        assert_eq!(attribution.detector_version, "CONT-BP:v1");
        assert!(attribution.has_verified_parameters());
        let context = attribution.context.unwrap();
        assert_eq!(context.level, Some(100.0));
        assert_eq!(context.atr_at_structure, Some(2.0));
        assert_eq!(context.retest_tolerance_atr, Some(0.25));
        assert_eq!(context.occurred_at_ms, Some(1_000));
        assert_eq!(context.detected_at_ms, Some(1_020));
        assert_eq!(context.confirmed_at_ms, Some(1_020));
        assert_eq!(context.expiry_at_ms, Some(1_600));
    }

    fn fakey_projection() -> StructureContinuationProjection {
        let parameters = BTreeMap::from([
            ("bars_required".to_owned(), 3.0),
            ("inside_bar_containment_inclusive".to_owned(), 1.0),
            ("single_boundary_break_only".to_owned(), 1.0),
            ("breakout_close_strictly_beyond_boundary".to_owned(), 1.0),
            ("reentry_close_inclusive_inside_range".to_owned(), 1.0),
            ("maximum_reentry_bars".to_owned(), 5.0),
            (
                "invalidation_close_beyond_failed_break_extreme".to_owned(),
                1.0,
            ),
            ("expiry_bars_after_breakout".to_owned(), 5.0),
        ]);
        StructureContinuationProjection {
            detector_id: "CONT-FAKEY:v1".into(),
            result: "match".into(),
            direction: Some("bearish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            gap_count: 0,
            rejected_out_of_order: 0,
            restart_generation: 1,
            observed_at_ms: Some(239_999),
            boundary_level: Some(102.0),
            breakout_at_ms: Some(179_999),
            retest_at_ms: Some(239_999),
            expiry_at_ms: Some(480_000),
            lifecycle_state: Some("confirmed".into()),
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some("CONT-FAKEY".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("CONT-FAKEY:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(
                StructureAttribution::parameters_sha256_for(&parameters)
                    .strip_prefix("sha256:")
                    .unwrap()
                    .to_owned(),
            ),
            parameters: Some(parameters),
            ..Default::default()
        }
    }

    #[test]
    fn fakey_projection_becomes_exact_typed_source_attribution() {
        let projection = fakey_projection();
        let attribution = projection
            .source_attribution(Some("range"), Some(300))
            .expect("confirmed source-issued FAKey identity is attributable");
        assert_eq!(attribution.catalogue_id, "CONT-FAKEY");
        assert_eq!(attribution.detector_id, "CONT-FAKEY:v1");
        assert_eq!(attribution.detector_version, "CONT-FAKEY:v1");
        assert!(attribution.has_verified_parameters());
        assert!(attribution.is_valid());
        let context = attribution.context.unwrap();
        assert_eq!(context.direction.as_deref(), Some("bearish"));
        assert_eq!(context.level, Some(102.0));
        assert_eq!(context.occurred_at_ms, Some(179_999));
        assert_eq!(context.detected_at_ms, Some(239_999));
        assert_eq!(context.confirmed_at_ms, Some(239_999));
        assert_eq!(context.expiry_at_ms, Some(480_000));
        assert_eq!(context.atr_at_structure, None);
        assert_eq!(context.retest_tolerance_atr, None);
    }

    #[test]
    fn confirmed_fakey_consumes_exact_producer_owned_canonical_root() {
        let mut projection = fakey_projection();
        let causal_id = format!("inside-bar-attempt:v1:{}", "b".repeat(64));
        projection.opportunity_cluster_id = Some(format!(
            "producer-opportunity:v1:14:feed.okx.trade:10:session-17:{}:{causal_id}",
            causal_id.len()
        ));
        let attribution = projection
            .source_attribution(Some("trend"), Some(60))
            .expect("confirmed FAKEY must preserve the exact producer-issued canonical root");
        assert_eq!(
            attribution.opportunity_cluster_id,
            projection.opportunity_cluster_id.unwrap()
        );
    }

    #[test]
    fn fakey_projection_fails_closed_on_lifecycle_identity_and_geometry_mismatch() {
        let mut malformed = fakey_projection();
        malformed.lifecycle_state = Some("developing".into());
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.result = "terminal_invalidated".into();
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.direction = Some("sideways".into());
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.boundary_level = Some(f64::NAN);
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.retest_at_ms = malformed.breakout_at_ms;
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.expiry_at_ms = malformed.observed_at_ms;
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.catalogue_id = Some("CONT-BP".into());
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.detector_version = Some("CONT-FAKEY:v2".into());
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.opportunity_cluster_id = Some("timestamp-derived".into());
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.availability = "stale".into();
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed.market_stream_status = "gap".into();
        assert!(malformed.source_attribution(None, None).is_none());

        let mut malformed = fakey_projection();
        malformed
            .parameters
            .as_mut()
            .unwrap()
            .insert("unrecognized_parameter".into(), 1.0);
        let parameters = malformed.parameters.as_ref().unwrap();
        malformed.parameters_sha256 = Some(
            StructureAttribution::parameters_sha256_for(parameters)
                .strip_prefix("sha256:")
                .unwrap()
                .to_owned(),
        );
        assert!(malformed.source_attribution(None, None).is_none());
    }

    #[test]
    fn rev123_source_geometry_becomes_exact_typed_attribution_context() {
        let parameters = BTreeMap::from([
            ("confirmed_pivots".to_owned(), 3.0),
            ("point1_class_requires_trend_extreme".to_owned(), 1.0),
            ("point3_class_requires_failed_continuation".to_owned(), 1.0),
            ("confirmation_close_strictly_beyond_point2".to_owned(), 1.0),
            ("invalidation_close_beyond_point1".to_owned(), 1.0),
            ("expiry_bars_after_point3_confirmation".to_owned(), 20.0),
            ("pivot_left".to_owned(), 2.0),
            ("pivot_right".to_owned(), 2.0),
        ]);
        let geometry = StructureReversalGeometry {
            point1: Some((120_000, 90.0)),
            point2: Some((240_000, 105.0)),
            point3: Some((360_000, 96.0)),
            invalidation_level: Some(90.0),
            pivots: None,
        };
        let projection = StructureReversalProjection {
            detector_id: "REV-123:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            observed_at_ms: Some(600_000),
            level: Some(105.0),
            target_level: Some(110.0),
            occurred_at_ms: Some(120_000),
            detected_at_ms: Some(360_000),
            confirmed_at_ms: Some(599_999),
            expiry_at_ms: Some(1_560_000),
            geometry: Some(geometry),
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some("REV-123".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("REV-123:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(
                StructureAttribution::parameters_sha256_for(&parameters)
                    .strip_prefix("sha256:")
                    .unwrap()
                    .to_owned(),
            ),
            parameters: Some(parameters),
            ..Default::default()
        };
        let attribution = projection
            .source_attribution(Some("trend"), Some(300))
            .expect("registered REV-123 source carries typed geometry and exact identity");
        let context = attribution.context.unwrap();
        assert_eq!(context.level, Some(105.0));
        let geometry = context.structure_geometry.unwrap();
        assert_eq!(geometry.point1, Some((120_000, 90.0)));
        assert_eq!(geometry.point2, Some((240_000, 105.0)));
        assert_eq!(geometry.point3, Some((360_000, 96.0)));
        assert_eq!(geometry.invalidation_level, Some(90.0));
    }

    #[test]
    fn rev3drive_five_pivots_survive_scout_input_and_source_attribution() {
        let pivots = vec![
            (10, 100.0),
            (20, 110.0),
            (30, 98.0),
            (40, 108.0),
            (50, 96.0),
        ];
        let parameters = BTreeMap::from([
            ("confirmed_pivots".to_owned(), 5.0),
            ("strictly_progressive_drive_extremes".to_owned(), 1.0),
            ("strictly_progressive_reaction_pivots".to_owned(), 1.0),
            ("confirmation_close_beyond_final_reaction".to_owned(), 1.0),
            (
                "expiry_bars_after_final_pivot_confirmation".to_owned(),
                20.0,
            ),
            ("pivot_left".to_owned(), 2.0),
            ("pivot_right".to_owned(), 2.0),
        ]);
        let geometry = StructureReversalGeometry {
            point1: Some(pivots[0]),
            point2: Some(pivots[2]),
            point3: Some(pivots[4]),
            invalidation_level: Some(96.0),
            pivots: Some(pivots.clone()),
        };
        let projection = StructureReversalProjection {
            detector_id: "REV-3DRIVE:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            level: Some(98.0),
            target_level: Some(108.0),
            occurred_at_ms: Some(50),
            detected_at_ms: Some(60),
            confirmed_at_ms: Some(60),
            expiry_at_ms: Some(100),
            geometry: Some(geometry),
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some("REV-3DRIVE".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("REV-3DRIVE:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(
                StructureAttribution::parameters_sha256_for(&parameters)
                    .strip_prefix("sha256:")
                    .unwrap()
                    .to_owned(),
            ),
            parameters: Some(parameters),
            ..Default::default()
        };
        let signal = StrategyMarketSignal {
            candle_reversals: vec![projection],
            ..Default::default()
        };
        let wire = serde_json::to_value(&signal).unwrap();
        let scout_input = StrategyInput::from_candidate_json(wire, BTreeMap::new()).unwrap();
        let scout_signal = scout_input.signal.unwrap();
        let scout_projection = &scout_signal.candle_reversals[0];
        assert_eq!(
            scout_projection.geometry.as_ref().unwrap().pivots.as_ref(),
            Some(&pivots)
        );
        let attribution = scout_projection
            .source_attribution(None, None)
            .expect("complete source-issued REV-3DRIVE attribution");
        assert_eq!(
            attribution
                .context
                .unwrap()
                .structure_geometry
                .unwrap()
                .pivots,
            Some(pivots)
        );
    }

    #[test]
    fn class_cup_nine_pivot_source_geometry_survives_typed_attribution() {
        let parameters = BTreeMap::from([
            ("confirmed_pivots".into(), 9.0),
            ("left_right_rim_tolerance_depth".into(), 0.15),
            ("minimum_cup_depth_fraction".into(), 0.05),
            ("maximum_cup_depth_fraction".into(), 0.35),
            ("minimum_cup_duration_bars".into(), 6.0),
            ("maximum_cup_duration_bars".into(), 200.0),
            ("maximum_inner_pivot_asymmetry_depth".into(), 0.75),
            ("maximum_handle_retrace_depth".into(), 0.50),
            ("minimum_prior_advance_depth".into(), 0.50),
            ("maximum_cup_midpoint_offset_fraction".into(), 0.30),
            ("expiry_bars_after_handle_confirmation".into(), 30.0),
            ("confirmation_close_strictly_above_rim".into(), 1.0),
            ("invalidation_low_strictly_below_handle".into(), 1.0),
            ("target_rim_height_projection".into(), 1.0),
            ("pivot_left".into(), 2.0),
            ("pivot_right".into(), 2.0),
        ]);
        let at = [
            60_000, 120_000, 180_000, 240_000, 300_000, 360_000, 420_000, 480_000, 540_000,
        ];
        let geometry = StructureCupGeometry {
            pivots: Some(vec![
                (at[0], 90.0),
                (at[1], 100.0),
                (at[2], 88.0),
                (at[3], 84.0),
                (at[4], 80.0),
                (at[5], 84.0),
                (at[6], 88.0),
                (at[7], 100.0),
                (at[8], 92.0),
            ]),
            pivot_detection_at_ms: Some(at.to_vec()),
            pivot_confirmation_at_ms: Some(at.to_vec()),
            rim_level: Some(100.0),
            base_level: Some(80.0),
            invalidation_level: Some(92.0),
            target_level: Some(120.0),
            occurred_at_ms: Some(at[7]),
            detected_at_ms: Some(at[8]),
            confirmed_at_ms: Some(659_999),
            expiry_at_ms: Some(2_340_000),
            ..Default::default()
        };
        let projection = StructureContinuationProjection {
            detector_id: "CLASS-CUP:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            observed_at_ms: Some(659_999),
            boundary_level: Some(100.0),
            breakout_at_ms: Some(659_999),
            expiry_at_ms: Some(2_340_000),
            cup_geometry: Some(geometry.clone()),
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some("CLASS-CUP".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("CLASS-CUP:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(
                StructureAttribution::parameters_sha256_for(&parameters)
                    .strip_prefix("sha256:")
                    .unwrap()
                    .to_owned(),
            ),
            parameters: Some(parameters),
            ..Default::default()
        };
        let attribution = projection
            .source_attribution(Some("trend"), Some(60))
            .expect("source-issued CLASS-CUP identity with complete geometry becomes attribution");
        assert!(attribution.is_valid());
        assert_eq!(
            attribution.context.as_ref().unwrap().cup_geometry,
            Some(geometry.clone())
        );
        let wire = serde_json::to_value(&attribution).unwrap();
        let decoded: StructureAttribution = serde_json::from_value(wire).unwrap();
        assert_eq!(decoded.context.unwrap().cup_geometry, Some(geometry));
    }
}
pub type Signal = StrategyMarketSignal;
/// Evaluator-facing borrowed view. AutoTrader can pass its published signal and learned
/// profile directly without cloning the signal's component vectors or parameter map.
#[derive(Clone, Debug)]
pub struct StrategySignal<'a> {
    pub signal: Option<&'a StrategyMarketSignal>,
    pub specific_signal: Option<StrategySpecificSignal>,
    pub daily_features: Option<DailyStrategySignalFeatures>,
    pub walk_forward_evidence: Option<StrategyWalkForwardEvidence>,
    pub(crate) structure_policy: Option<&'a ValidatedStructurePolicyInput>,
    pub direction: Option<SignalDirection>,
    pub strategy: Option<crate::Strategy>,
    pub parameters: &'a BTreeMap<String, f64>,
    pub position_open: bool,
    pub strategy_enabled: bool,
    pub signal_active: Option<bool>,
    pub rebalance_required: bool,
}
impl<'a> StrategySignal<'a> {
    pub fn from_candidate_json(
        candidate: serde_json::Value,
        parameters: BTreeMap<String, f64>,
    ) -> Result<StrategyInput, String> {
        StrategyInput::from_candidate_json(candidate, parameters)
    }
    pub fn entry(signal: &'a StrategyMarketSignal, parameters: &'a BTreeMap<String, f64>) -> Self {
        let daily_features = signal
            .strategy_decision
            .clone()
            .and_then(|value| serde_json::from_value(value).ok());
        let walk_forward_evidence = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_walk_forward"))
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok());
        Self {
            signal: Some(signal),
            specific_signal: None,
            daily_features,
            walk_forward_evidence,
            structure_policy: None,
            direction: SignalDirection::from_wire(&signal.direction),
            strategy: signal
                .strategy
                .as_deref()
                .and_then(crate::Strategy::from_name),
            parameters,
            position_open: false,
            strategy_enabled: true,
            signal_active: None,
            rebalance_required: false,
        }
    }
    pub fn position(
        parameters: &'a BTreeMap<String, f64>,
        strategy_enabled: bool,
        signal_active: Option<bool>,
        rebalance_required: bool,
    ) -> Self {
        Self {
            signal: None,
            specific_signal: None,
            daily_features: None,
            walk_forward_evidence: None,
            structure_policy: None,
            direction: None,
            strategy: None,
            parameters,
            position_open: true,
            strategy_enabled,
            signal_active,
            rebalance_required,
        }
    }
    pub fn dated_carry_entry(
        candidate: &DatedCarryCandidate,
        emitted_at_ms: u64,
        evaluated_at_ms: u64,
        parameters: &'a BTreeMap<String, f64>,
    ) -> Self {
        Self {
            signal: None,
            specific_signal: Some(StrategySpecificSignal::DatedCarryEntry {
                emitted_at_ms,
                evaluated_at_ms,
                candidate: candidate.clone(),
            }),
            daily_features: None,
            walk_forward_evidence: None,
            structure_policy: None,
            direction: None,
            strategy: Some(crate::Strategy::DatedCarry),
            parameters,
            position_open: false,
            strategy_enabled: true,
            signal_active: None,
            rebalance_required: false,
        }
    }
    pub fn dated_carry_settlement(
        emitted_at_ms: u64,
        evaluated_at_ms: u64,
        spot_symbol: &str,
        future_symbol: &str,
        expiry_ms: u64,
        spot_exit_twap: f64,
        settlement_price: f64,
        settlement_source: Option<DatedCarrySettlementSource>,
        parameters: &'a BTreeMap<String, f64>,
    ) -> Self {
        Self {
            signal: None,
            specific_signal: Some(StrategySpecificSignal::DatedCarrySettlement {
                emitted_at_ms,
                evaluated_at_ms,
                spot_symbol: spot_symbol.into(),
                future_symbol: future_symbol.into(),
                expiry_ms,
                spot_exit_twap,
                settlement_price,
                settlement_source,
            }),
            daily_features: None,
            walk_forward_evidence: None,
            structure_policy: None,
            direction: None,
            strategy: Some(crate::Strategy::DatedCarry),
            parameters,
            position_open: true,
            strategy_enabled: true,
            signal_active: None,
            rebalance_required: false,
        }
    }
    pub fn position_decision(
        &self,
        exit_when_disabled: bool,
        exit_when_signal_inactive: bool,
    ) -> Option<StrategyDecision> {
        if !self.position_open {
            return None;
        }
        if !self.strategy_enabled && exit_when_disabled {
            return Some(StrategyDecision::Exit);
        }
        if exit_when_signal_inactive {
            return Some(StrategyDecision::Exit);
        }
        if self.rebalance_required {
            return Some(StrategyDecision::Rebalance);
        }
        Some(StrategyDecision::Hold)
    }
    pub fn scout_breakout_distance_percent(&self) -> Option<f64> {
        self.daily_features.and_then(|f| {
            f.observed_close.zip(f.primary_level).and_then(|(c, l)| {
                (c.is_finite() && c > 0.0 && l.is_finite() && l > 0.0)
                    .then_some((c / l - 1.0) * 100.0)
            })
        })
    }
    pub fn within_learned_breakout_entry_distance(&self, d: f64) -> bool {
        self.daily_features.is_some_and(|f| {
            f.close_above(f.primary_level)
                || (d > 0.0
                    && f.observed_close
                        .zip(f.primary_level)
                        .is_some_and(|(c, l)| (c / l - 1.0) * 100.0 >= -d))
        })
    }
    pub fn within_scout_breakout_buffer(&self) -> bool {
        let Some(buffer) = strategy_parameter_value(
            self.parameters,
            StrategyParameterKey::ScoutBreakoutBufferPercent,
        ) else {
            return false;
        };
        self.scout_breakout_distance_percent()
            .is_some_and(|d| (-buffer..=0.0).contains(&d))
    }
}

/// Adapter hook for downstream services with owned candidate payloads.
pub trait StrategyInputLike {
    fn with_strategy_signal<R>(&self, evaluate: impl FnOnce(&StrategySignal<'_>) -> R) -> R;
}
impl StrategyInputLike for StrategyInput {
    #[inline]
    fn with_strategy_signal<R>(&self, evaluate: impl FnOnce(&StrategySignal<'_>) -> R) -> R {
        let input = StrategySignal {
            signal: self.signal.as_ref(),
            specific_signal: self.specific_signal.clone(),
            daily_features: self.daily_features,
            walk_forward_evidence: self.walk_forward_evidence.clone(),
            structure_policy: self.structure_policy.as_ref(),
            direction: self.direction,
            strategy: self.strategy,
            parameters: &self.parameters,
            position_open: self.position_open,
            strategy_enabled: self.strategy_enabled,
            signal_active: self.signal_active,
            rebalance_required: self.rebalance_required,
        };
        evaluate(&input)
    }
}
impl StrategyInputLike for StrategySignal<'_> {
    #[inline]
    fn with_strategy_signal<R>(&self, evaluate: impl FnOnce(&StrategySignal<'_>) -> R) -> R {
        evaluate(self)
    }
}

pub fn strategy_parameter_value(
    parameters: &BTreeMap<String, f64>,
    key: StrategyParameterKey,
) -> Option<f64> {
    parameters
        .get(key.as_str())
        .copied()
        .filter(|v| v.is_finite())
}

pub fn regime_conditioned_parameter_value(
    signal: &StrategyMarketSignal,
    parameters: &BTreeMap<String, f64>,
    key: StrategyParameterKey,
) -> Option<f64> {
    signal
        .market_regime
        .as_deref()
        .and_then(|regime| key.regime_threshold(regime))
        .and_then(|regime_key| strategy_parameter_value(parameters, regime_key))
        .or_else(|| strategy_parameter_value(parameters, key))
}
