//! Bounded, causal market structure derived from candles already owned by FeedHandlers.
//!
//! The model deliberately accepts candle values rather than acquiring them. Every published
//! structure carries event-time provenance; `known_at_ms` on queries prevents replay from
//! observing facts that were confirmed later.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::signals::SourceRecordIdentity;

const STRUCTURE_EPISODE_LINEAGE_CANDLES: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candle {
    pub open_time_ms: u64,
    pub close_time_ms: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub signed_flow: Option<f64>,
    /// False represents a currently forming higher-timeframe bar.
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Availability {
    WarmingUp,
    Available,
    DevelopingOnly,
    Stale,
    Gap,
    OutOfOrder,
    Restarted,
    InvalidInput,
    MissingRequiredData,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelStatus {
    pub availability: Availability,
    pub observed_at_ms: Option<u64>,
    pub last_closed_at_ms: Option<u64>,
    pub gap_count: u64,
    pub rejected_out_of_order: u64,
    pub restart_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwingKind {
    High,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwingClass {
    HH,
    HL,
    LH,
    LL,
    EqualHigh,
    EqualLow,
    Unclassified,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Swing {
    pub kind: SwingKind,
    pub class: SwingClass,
    pub price: f64,
    pub occurrence_at_ms: u64,
    pub detected_at_ms: u64,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
    pub developing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZoneKind {
    Support,
    Resistance,
    SupplyHypothesis,
    DemandHypothesis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lifecycle {
    Developing,
    Active,
    Broken,
    Reclaimed,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    pub id: u64,
    pub kind: ZoneKind,
    pub lower: f64,
    pub upper: f64,
    pub source_timeframe_ms: u64,
    pub formation_at_ms: u64,
    pub first_observed_at_ms: u64,
    pub last_interaction_at_ms: Option<u64>,
    pub interactions: u32,
    pub rejections: u32,
    pub penetrations: u32,
    pub breaks: u32,
    pub reclaims: u32,
    pub last_break_at_ms: Option<u64>,
    pub last_reclaim_at_ms: Option<u64>,
    pub volume_context: Option<f64>,
    pub flow_context: Option<f64>,
    pub atr_width: Option<f64>,
    pub age_ms: u64,
    pub relevance: f64,
    pub lifecycle: Lifecycle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trendline {
    pub from: (u64, f64),
    pub to: (u64, f64),
    pub kind: SwingKind,
    pub confirmed_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub lower: Trendline,
    pub upper: Trendline,
    pub confirmed_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceRange {
    pub lower: f64,
    pub upper: f64,
    pub from_ms: u64,
    pub through_ms: u64,
    pub interactions: u32,
    pub lifecycle: Lifecycle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StructureEventKind {
    BosUp,
    BosDown,
    ChochUp,
    ChochDown,
    SweepHigh,
    SweepLow,
    ReclaimHigh,
    ReclaimLow,
    FailedBreakUp,
    FailedBreakDown,
    Retest,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StructureEvent {
    pub kind: StructureEventKind,
    pub level: f64,
    pub occurred_at_ms: u64,
    pub detected_at_ms: u64,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LevelPeriod {
    Session,
    Day,
    Week,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeriodLevels {
    pub period: LevelPeriod,
    pub starts_at_ms: u64,
    pub observed_at_ms: u64,
    pub high: f64,
    pub low: f64,
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StructureSnapshot {
    pub status: ModelStatus,
    pub swings: Vec<Swing>,
    pub zones: Vec<Zone>,
    pub trendlines: Vec<Trendline>,
    pub channels: Vec<Channel>,
    pub ranges: Vec<PriceRange>,
    pub events: Vec<StructureEvent>,
    pub period_levels: Vec<PeriodLevels>,
    /// Latest bounded candle-reversal hypotheses, evaluated only from closed bars.
    pub candle_reversals: Vec<CandleReversalAssessment>,
    /// Latest bounded continuation hypotheses, evaluated only from closed bars.
    pub continuations: Vec<ContinuationAssessment>,
    /// Latest bounded REV-SFP causal swing-failure assessments.
    pub swing_failures: Vec<SwingFailureAssessment>,
    /// Latest causal shared-pivot REV-123 hypothesis.
    pub reversal_123: Reversal123Assessment,
    /// Latest causal three-drive reversal hypothesis from confirmed shared swings.
    pub reversal_3drive: Reversal3DriveAssessment,
    /// Latest five-pivot Quasimodo reversal hypothesis from confirmed shared swings.
    pub reversal_qm: Reversal3DriveAssessment,
    /// Latest bounded, closed-bar CLASS-CUP continuation hypothesis.
    pub class_cup: ClassCupAssessment,
    /// Bounded classical swing-pattern hypotheses sourced from confirmed swings.
    pub classical_reversals: Vec<ClassicalReversalAssessment>,
}

/// Internal history representation. Large detector collections are immutable once recorded,
/// so adjacent snapshots can share their backing allocations while public snapshots remain
/// owned and retain the existing API and serialized shape.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SharedStructureSnapshot {
    status: ModelStatus,
    swings: Arc<Vec<Swing>>,
    zones: Arc<Vec<Zone>>,
    trendlines: Arc<Vec<Trendline>>,
    channels: Arc<Vec<Channel>>,
    ranges: Arc<Vec<PriceRange>>,
    events: Arc<Vec<StructureEvent>>,
    period_levels: Arc<Vec<PeriodLevels>>,
    candle_reversals: Vec<CandleReversalAssessment>,
    continuations: Vec<ContinuationAssessment>,
    swing_failures: Vec<SwingFailureAssessment>,
    reversal_123: Reversal123Assessment,
    reversal_3drive: Reversal3DriveAssessment,
    reversal_qm: Reversal3DriveAssessment,
    class_cup: ClassCupAssessment,
    classical_reversals: Vec<ClassicalReversalAssessment>,
}

fn share_unchanged<T: Clone + PartialEq>(
    current: &VecDeque<T>,
    previous: Option<&Arc<Vec<T>>>,
) -> Arc<Vec<T>> {
    if let Some(previous) = previous {
        if current.len() == previous.len() && current.iter().eq(previous.iter()) {
            return Arc::clone(previous);
        }
    }
    Arc::new(current.iter().cloned().collect())
}

impl SharedStructureSnapshot {
    fn to_public(&self) -> StructureSnapshot {
        StructureSnapshot {
            status: self.status.clone(),
            swings: (*self.swings).clone(),
            zones: (*self.zones).clone(),
            trendlines: (*self.trendlines).clone(),
            channels: (*self.channels).clone(),
            ranges: (*self.ranges).clone(),
            events: (*self.events).clone(),
            period_levels: (*self.period_levels).clone(),
            candle_reversals: self.candle_reversals.clone(),
            continuations: self.continuations.clone(),
            swing_failures: self.swing_failures.clone(),
            reversal_123: self.reversal_123.clone(),
            reversal_3drive: self.reversal_3drive.clone(),
            reversal_qm: self.reversal_qm.clone(),
            class_cup: self.class_cup.clone(),
            classical_reversals: self.classical_reversals.clone(),
        }
    }
}

/// Versioned detector output. These are descriptive hypotheses, never trade instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReversalResult {
    Unavailable(Availability),
    NoMatch,
    Match,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReversalDirection {
    Bullish,
    Bearish,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CandleReversalAssessment {
    /// Stable detector ID, including rule version.
    #[serde(serialize_with = "static_detector_id_serde::serialize")]
    pub detector_id: &'static str,
    pub result: ReversalResult,
    pub direction: Option<ReversalDirection>,
    pub observed_at_ms: Option<u64>,
    pub bars_required: usize,
}

#[derive(Deserialize)]
struct CandleReversalAssessmentOwned {
    detector_id: String,
    result: ReversalResult,
    direction: Option<ReversalDirection>,
    observed_at_ms: Option<u64>,
    bars_required: usize,
}

impl TryFrom<CandleReversalAssessmentOwned> for CandleReversalAssessment {
    type Error = String;
    fn try_from(value: CandleReversalAssessmentOwned) -> Result<Self, Self::Error> {
        Ok(Self {
            detector_id: static_detector_id_serde::resolve(&value.detector_id)
                .ok_or_else(|| "unsupported structure detector ID".to_owned())?,
            result: value.result,
            direction: value.direction,
            observed_at_ms: value.observed_at_ms,
            bars_required: value.bars_required,
        })
    }
}

/// Point geometry for a causal 1-2-3 reversal hypothesis. Prices are observations,
/// not selected order levels or profitability claims.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reversal123Assessment {
    #[serde(serialize_with = "static_detector_id_serde::serialize")]
    pub detector_id: &'static str,
    pub result: ReversalResult,
    pub direction: Option<ReversalDirection>,
    pub observed_at_ms: Option<u64>,
    pub point1: Option<(u64, f64)>,
    pub point2: Option<(u64, f64)>,
    pub point3: Option<(u64, f64)>,
    pub invalidation_level: Option<f64>,
    pub target_level: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
}

#[derive(Deserialize)]
struct Reversal123AssessmentOwned {
    detector_id: String,
    result: ReversalResult,
    direction: Option<ReversalDirection>,
    observed_at_ms: Option<u64>,
    point1: Option<(u64, f64)>,
    point2: Option<(u64, f64)>,
    point3: Option<(u64, f64)>,
    invalidation_level: Option<f64>,
    target_level: Option<f64>,
    occurred_at_ms: Option<u64>,
    detected_at_ms: Option<u64>,
    confirmed_at_ms: Option<u64>,
    expiry_at_ms: Option<u64>,
}

impl TryFrom<Reversal123AssessmentOwned> for Reversal123Assessment {
    type Error = String;
    fn try_from(value: Reversal123AssessmentOwned) -> Result<Self, Self::Error> {
        Ok(Self {
            detector_id: static_detector_id_serde::resolve(&value.detector_id)
                .ok_or_else(|| "unsupported structure detector ID".to_owned())?,
            result: value.result,
            direction: value.direction,
            observed_at_ms: value.observed_at_ms,
            point1: value.point1,
            point2: value.point2,
            point3: value.point3,
            invalidation_level: value.invalidation_level,
            target_level: value.target_level,
            occurred_at_ms: value.occurred_at_ms,
            detected_at_ms: value.detected_at_ms,
            confirmed_at_ms: value.confirmed_at_ms,
            expiry_at_ms: value.expiry_at_ms,
        })
    }
}

/// Three alternating directional legs after a directional swing sequence. A match
/// describes pivot geometry only; it is not a trade instruction or divergence claim.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reversal3DriveAssessment {
    #[serde(serialize_with = "static_detector_id_serde::serialize")]
    pub detector_id: &'static str,
    pub result: ReversalResult,
    pub direction: Option<ReversalDirection>,
    pub observed_at_ms: Option<u64>,
    pub pivots: [Option<(u64, f64)>; 5],
    /// Compatibility anchors are the first, third and fifth ordered pivots.
    pub point1: Option<(u64, f64)>,
    pub point2: Option<(u64, f64)>,
    pub point3: Option<(u64, f64)>,
    pub invalidation_level: Option<f64>,
    pub target_level: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
}

#[derive(Deserialize)]
struct Reversal3DriveAssessmentOwned {
    detector_id: String,
    result: ReversalResult,
    direction: Option<ReversalDirection>,
    observed_at_ms: Option<u64>,
    pivots: [Option<(u64, f64)>; 5],
    point1: Option<(u64, f64)>,
    point2: Option<(u64, f64)>,
    point3: Option<(u64, f64)>,
    invalidation_level: Option<f64>,
    target_level: Option<f64>,
    occurred_at_ms: Option<u64>,
    detected_at_ms: Option<u64>,
    confirmed_at_ms: Option<u64>,
    expiry_at_ms: Option<u64>,
}

impl TryFrom<Reversal3DriveAssessmentOwned> for Reversal3DriveAssessment {
    type Error = String;
    fn try_from(value: Reversal3DriveAssessmentOwned) -> Result<Self, Self::Error> {
        Ok(Self {
            detector_id: static_detector_id_serde::resolve(&value.detector_id)
                .ok_or_else(|| "unsupported structure detector ID".to_owned())?,
            result: value.result,
            direction: value.direction,
            observed_at_ms: value.observed_at_ms,
            pivots: value.pivots,
            point1: value.point1,
            point2: value.point2,
            point3: value.point3,
            invalidation_level: value.invalidation_level,
            target_level: value.target_level,
            occurred_at_ms: value.occurred_at_ms,
            detected_at_ms: value.detected_at_ms,
            confirmed_at_ms: value.confirmed_at_ms,
            expiry_at_ms: value.expiry_at_ms,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClassCupLifecycle {
    Unavailable(Availability),
    NoMatch,
    Developing,
    Confirmed,
    Invalidated,
    Expired,
}

/// Ordered closed-source pivot geometry: advance origin, left rim, left bowl,
/// inner-left, base, inner-right, right bowl, right rim, handle low.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ClassCupAssessment {
    #[serde(serialize_with = "static_detector_id_serde::serialize")]
    pub detector_id: &'static str,
    pub lifecycle: ClassCupLifecycle,
    pub observed_at_ms: Option<u64>,
    pub pivots: [Option<(u64, f64)>; 9],
    pub pivot_detection_at_ms: [Option<u64>; 9],
    pub pivot_confirmation_at_ms: [Option<u64>; 9],
    pub rim_level: Option<f64>,
    pub base_level: Option<f64>,
    pub invalidation_level: Option<f64>,
    pub target_level: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
    pub expired_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
}

#[derive(Deserialize)]
struct ClassCupAssessmentOwned {
    detector_id: String,
    lifecycle: ClassCupLifecycle,
    observed_at_ms: Option<u64>,
    pivots: [Option<(u64, f64)>; 9],
    pivot_detection_at_ms: [Option<u64>; 9],
    pivot_confirmation_at_ms: [Option<u64>; 9],
    rim_level: Option<f64>,
    base_level: Option<f64>,
    invalidation_level: Option<f64>,
    target_level: Option<f64>,
    occurred_at_ms: Option<u64>,
    detected_at_ms: Option<u64>,
    confirmed_at_ms: Option<u64>,
    invalidated_at_ms: Option<u64>,
    expired_at_ms: Option<u64>,
    expiry_at_ms: Option<u64>,
}

impl TryFrom<ClassCupAssessmentOwned> for ClassCupAssessment {
    type Error = String;
    fn try_from(value: ClassCupAssessmentOwned) -> Result<Self, Self::Error> {
        Ok(Self {
            detector_id: static_detector_id_serde::resolve(&value.detector_id)
                .ok_or_else(|| "unsupported structure detector ID".to_owned())?,
            lifecycle: value.lifecycle,
            observed_at_ms: value.observed_at_ms,
            pivots: value.pivots,
            pivot_detection_at_ms: value.pivot_detection_at_ms,
            pivot_confirmation_at_ms: value.pivot_confirmation_at_ms,
            rim_level: value.rim_level,
            base_level: value.base_level,
            invalidation_level: value.invalidation_level,
            target_level: value.target_level,
            occurred_at_ms: value.occurred_at_ms,
            detected_at_ms: value.detected_at_ms,
            confirmed_at_ms: value.confirmed_at_ms,
            invalidated_at_ms: value.invalidated_at_ms,
            expired_at_ms: value.expired_at_ms,
            expiry_at_ms: value.expiry_at_ms,
        })
    }
}

/// Shared lifecycle and exact source-pivot geometry for classical multi-swing
/// hypotheses. This remains descriptive evidence, not an order signal.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ClassicalReversalAssessment {
    #[serde(serialize_with = "static_detector_id_serde::serialize")]
    pub detector_id: &'static str,
    pub result: ReversalResult,
    pub direction: Option<ReversalDirection>,
    pub observed_at_ms: Option<u64>,
    pub pivots: Vec<(u64, f64)>,
    pub pivot_detection_at_ms: Vec<u64>,
    pub pivot_confirmation_at_ms: Vec<u64>,
    pub invalidation_anchor_index: Option<usize>,
    pub invalidation_level: Option<f64>,
    pub target_level: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
    pub expired_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
    // This assessment is embedded in bincode model checkpoints; unlike JSON
    // DTO projections, its optional slot must remain positional even when absent.
    #[serde(default)]
    pub harmonic_geometry: Option<StructureHarmonicGeometry>,
}

/// Source-measured HARM-ABCD ratios and completion zone projected from shared
/// confirmed pivots and ATR; descriptive evidence only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StructureHarmonicGeometry {
    pub measured_ratios: BTreeMap<String, f64>,
    pub ratio_residuals: BTreeMap<String, f64>,
    pub completion_zone_lower: Option<f64>,
    pub completion_zone_upper: Option<f64>,
    pub completion_zone_atr: Option<f64>,
}

#[derive(Deserialize)]
struct ClassicalReversalAssessmentOwned {
    detector_id: String,
    result: ReversalResult,
    direction: Option<ReversalDirection>,
    observed_at_ms: Option<u64>,
    pivots: Vec<(u64, f64)>,
    pivot_detection_at_ms: Vec<u64>,
    pivot_confirmation_at_ms: Vec<u64>,
    invalidation_anchor_index: Option<usize>,
    invalidation_level: Option<f64>,
    target_level: Option<f64>,
    occurred_at_ms: Option<u64>,
    detected_at_ms: Option<u64>,
    confirmed_at_ms: Option<u64>,
    invalidated_at_ms: Option<u64>,
    expired_at_ms: Option<u64>,
    expiry_at_ms: Option<u64>,
    #[serde(default)]
    harmonic_geometry: Option<StructureHarmonicGeometry>,
}

impl TryFrom<ClassicalReversalAssessmentOwned> for ClassicalReversalAssessment {
    type Error = String;
    fn try_from(value: ClassicalReversalAssessmentOwned) -> Result<Self, Self::Error> {
        Ok(Self {
            detector_id: static_detector_id_serde::resolve(&value.detector_id)
                .ok_or_else(|| "unsupported structure detector ID".to_owned())?,
            result: value.result,
            direction: value.direction,
            observed_at_ms: value.observed_at_ms,
            pivots: value.pivots,
            pivot_detection_at_ms: value.pivot_detection_at_ms,
            pivot_confirmation_at_ms: value.pivot_confirmation_at_ms,
            invalidation_anchor_index: value.invalidation_anchor_index,
            invalidation_level: value.invalidation_level,
            target_level: value.target_level,
            occurred_at_ms: value.occurred_at_ms,
            detected_at_ms: value.detected_at_ms,
            confirmed_at_ms: value.confirmed_at_ms,
            invalidated_at_ms: value.invalidated_at_ms,
            expired_at_ms: value.expired_at_ms,
            expiry_at_ms: value.expiry_at_ms,
            harmonic_geometry: value.harmonic_geometry,
        })
    }
}

const REVERSAL_123_DETECTOR_ID: &str = "REV-123:v1";
const REVERSAL_3DRIVE_DETECTOR_ID: &str = "REV-3DRIVE:v1";
const REVERSAL_QM_DETECTOR_ID: &str = "REV-QM:v1";
const CLASS_CUP_DETECTOR_ID: &str = "CLASS-CUP:v1";
const CLASS_DOUBLE_DETECTOR_ID: &str = "CLASS-DOUBLE:v1";
const CLASS_HS_DETECTOR_ID: &str = "CLASS-HS:v1";
const CLASS_TRIPLE_DETECTOR_ID: &str = "CLASS-TRIPLE:v1";
const CLASS_CHANNEL_DETECTOR_ID: &str = "CLASS-CHANNEL:v1";
const CLASS_RECTANGLE_DETECTOR_ID: &str = "CLASS-RECTANGLE:v1";
const HARM_ABCD_DETECTOR_ID: &str = "HARM-ABCD:v1";
const CLASS_ASCENDING_TRIANGLE_DETECTOR_ID: &str = "CLASS-ASCENDING-TRIANGLE:v1";
const CLASS_DESCENDING_TRIANGLE_DETECTOR_ID: &str = "CLASS-DESCENDING-TRIANGLE:v1";
const CLASS_SYMMETRIC_TRIANGLE_DETECTOR_ID: &str = "CLASS-SYMMETRIC-TRIANGLE:v1";
const CLASS_RISING_WEDGE_DETECTOR_ID: &str = "CLASS-RISING-WEDGE:v1";
const CLASS_FALLING_WEDGE_DETECTOR_ID: &str = "CLASS-FALLING-WEDGE:v1";
const CLASSICAL_REVERSAL_EXPIRY_BARS: u64 = 20;
const CLASSICAL_CONVERGING_EXPIRY_BARS: u64 = 10;
const CLASSICAL_CONVERGING_FLAT_SLOPE_ATR: f64 = 0.25;
const CLASSICAL_CONVERGING_MIN_SLOPE_ATR: f64 = 0.25;
const CLASSICAL_CONVERGING_MIN_WIDTH_REDUCTION: f64 = 0.10;
const CLASS_DOUBLE_EQUALITY_ATR: f64 = 0.25;
const CLASS_DOUBLE_REACTION_ATR: f64 = 0.75;
const CLASS_HS_SHOULDER_ATR: f64 = 0.50;
const CLASS_HS_HEAD_PROMINENCE_ATR: f64 = 0.50;
const CLASS_CUP_EXPIRY_BARS: u64 = 30;
const CLASS_CUP_RIM_TOLERANCE_DEPTH: f64 = 0.15;
const CLASS_CUP_MAX_HANDLE_RETRACE_DEPTH: f64 = 0.50;
const CLASS_CUP_MIN_DURATION_BARS: u64 = 6;
const CLASS_CUP_MAX_DURATION_BARS: u64 = 200;
const CLASS_RECTANGLE_MIN_FORMATION_BARS: u64 = 10;
const CLASS_RECTANGLE_MAX_FORMATION_BARS: u64 = 100;
const CLASS_RECTANGLE_MAX_BOUNDARY_DRIFT_ATR: f64 = 0.25;
const CLASS_RECTANGLE_MIN_WIDTH_ATR: f64 = 0.5;
const CLASS_RECTANGLE_MAX_WIDTH_ATR: f64 = 8.0;

fn unavailable_reversal_qm(
    status: Availability,
    observed_at_ms: Option<u64>,
) -> Reversal3DriveAssessment {
    Reversal3DriveAssessment {
        detector_id: REVERSAL_QM_DETECTOR_ID,
        result: ReversalResult::Unavailable(status),
        direction: None,
        observed_at_ms,
        pivots: [None; 5],
        point1: None,
        point2: None,
        point3: None,
        invalidation_level: None,
        target_level: None,
        occurred_at_ms: None,
        detected_at_ms: None,
        confirmed_at_ms: None,
        expiry_at_ms: None,
    }
}
const CLASS_CUP_MAX_INNER_ASYMMETRY_DEPTH: f64 = 0.75;

fn unavailable_class_cup(status: Availability, observed_at_ms: Option<u64>) -> ClassCupAssessment {
    ClassCupAssessment {
        detector_id: CLASS_CUP_DETECTOR_ID,
        lifecycle: ClassCupLifecycle::Unavailable(status),
        observed_at_ms,
        pivots: [None; 9],
        pivot_detection_at_ms: [None; 9],
        pivot_confirmation_at_ms: [None; 9],
        rim_level: None,
        base_level: None,
        invalidation_level: None,
        target_level: None,
        occurred_at_ms: None,
        detected_at_ms: None,
        confirmed_at_ms: None,
        invalidated_at_ms: None,
        expired_at_ms: None,
        expiry_at_ms: None,
    }
}

fn unavailable_classical_reversal(
    detector_id: &'static str,
    status: Availability,
    observed_at_ms: Option<u64>,
) -> ClassicalReversalAssessment {
    ClassicalReversalAssessment {
        detector_id,
        result: ReversalResult::Unavailable(status),
        direction: None,
        observed_at_ms,
        pivots: Vec::new(),
        pivot_detection_at_ms: Vec::new(),
        pivot_confirmation_at_ms: Vec::new(),
        invalidation_anchor_index: None,
        invalidation_level: None,
        target_level: None,
        occurred_at_ms: None,
        detected_at_ms: None,
        confirmed_at_ms: None,
        invalidated_at_ms: None,
        expired_at_ms: None,
        expiry_at_ms: None,
        harmonic_geometry: None,
    }
}
const REVERSAL_123_EXPIRY_BARS: u64 = 20;

const REVERSAL_DETECTORS: [(&str, usize); 6] = [
    ("REV-2BAR:v1", 2),
    ("REV-3BAR:v1", 3),
    ("REV-PIN:v1", 2),
    ("REV-OUTSIDE:v1", 2),
    ("REV-TWEEZER:v1", 2),
    ("HYP-ENGULF:v1", 2),
];

/// Versioned continuation output. A match describes completed-bar geometry, not an order signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContinuationResult {
    Unavailable(Availability),
    NoMatch,
    Match,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContinuationDirection {
    Bullish,
    Bearish,
}

/// Source lifecycle for a causal false-break (fakey) occurrence. Unavailable
/// input remains represented by `ContinuationResult::Unavailable`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FakeyLifecycle {
    NoMatch,
    Developing,
    Confirmed,
    Invalidated,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ContinuationAssessment {
    #[serde(serialize_with = "static_detector_id_serde::serialize")]
    pub detector_id: &'static str,
    pub result: ContinuationResult,
    pub direction: Option<ContinuationDirection>,
    pub observed_at_ms: Option<u64>,
    pub bars_required: usize,
    /// Decision-time breakout/retest geometry for detectors that require it.
    pub boundary_level: Option<f64>,
    pub breakout_at_ms: Option<u64>,
    pub retest_at_ms: Option<u64>,
    pub atr_at_breakout: Option<f64>,
    pub retest_tolerance_atr: Option<f64>,
    pub expiry_at_ms: Option<u64>,
    /// H1/H2 or L1/L2 ordinal for the current qualifying trigger.
    pub attempt_number: Option<u8>,
    /// Occurrence and confirmation times for the four source-confirmed trend swings.
    pub trend_swing_occurrence_at_ms: Option<[u64; 4]>,
    pub trend_swing_confirmation_at_ms: Option<[u64; 4]>,
    /// Latest closed countertrend bar separating this trigger from the prior attempt.
    pub countertrend_close_at_ms: Option<u64>,
    /// Present only for `CONT-FAKEY:v1`; lifecycle is derived from completed
    /// source bars, not inferred from projection timestamps.
    pub lifecycle_state: Option<FakeyLifecycle>,
    /// Producer-owned exact inside-bar breakout episode. Present only when
    /// complete source lineage backs all three role-labelled candles.
    #[serde(default)]
    pub producer_episode: Option<FakeyOpportunityEpisode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FakeyOpportunityEpisode {
    pub schema_version: u16,
    pub lifecycle_family: String,
    pub producer_namespace: String,
    pub source_epoch: String,
    pub causal_episode_id: String,
    pub created_at_ms: u64,
    pub source_records: Vec<SourceRecordIdentity>,
    pub source_record_roles: Vec<FakeyEpisodeSourceRole>,
    pub projection_occurrences: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FakeyEpisodeSourceRole {
    pub role: String,
    pub records: Vec<SourceRecordIdentity>,
}

#[derive(Deserialize)]
struct ContinuationAssessmentOwned {
    detector_id: String,
    result: ContinuationResult,
    direction: Option<ContinuationDirection>,
    observed_at_ms: Option<u64>,
    bars_required: usize,
    boundary_level: Option<f64>,
    breakout_at_ms: Option<u64>,
    retest_at_ms: Option<u64>,
    atr_at_breakout: Option<f64>,
    retest_tolerance_atr: Option<f64>,
    expiry_at_ms: Option<u64>,
    attempt_number: Option<u8>,
    trend_swing_occurrence_at_ms: Option<[u64; 4]>,
    trend_swing_confirmation_at_ms: Option<[u64; 4]>,
    countertrend_close_at_ms: Option<u64>,
    lifecycle_state: Option<FakeyLifecycle>,
    #[serde(default)]
    producer_episode: Option<FakeyOpportunityEpisode>,
}

impl TryFrom<ContinuationAssessmentOwned> for ContinuationAssessment {
    type Error = String;
    fn try_from(value: ContinuationAssessmentOwned) -> Result<Self, Self::Error> {
        Ok(Self {
            detector_id: static_detector_id_serde::resolve(&value.detector_id)
                .ok_or_else(|| "unsupported structure detector ID".to_owned())?,
            result: value.result,
            direction: value.direction,
            observed_at_ms: value.observed_at_ms,
            bars_required: value.bars_required,
            boundary_level: value.boundary_level,
            breakout_at_ms: value.breakout_at_ms,
            retest_at_ms: value.retest_at_ms,
            atr_at_breakout: value.atr_at_breakout,
            retest_tolerance_atr: value.retest_tolerance_atr,
            expiry_at_ms: value.expiry_at_ms,
            attempt_number: value.attempt_number,
            trend_swing_occurrence_at_ms: value.trend_swing_occurrence_at_ms,
            trend_swing_confirmation_at_ms: value.trend_swing_confirmation_at_ms,
            countertrend_close_at_ms: value.countertrend_close_at_ms,
            lifecycle_state: value.lifecycle_state,
            producer_episode: value.producer_episode,
        })
    }
}

/// A causal, descriptive REV-SFP assessment over shared swing/sweep/reclaim events.
/// `Match` means only that completed OHLC penetrated and reclaimed a confirmed swing.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SwingFailureAssessment {
    #[serde(serialize_with = "static_detector_id_serde::serialize")]
    pub detector_id: &'static str,
    pub result: ReversalResult,
    pub direction: Option<ReversalDirection>,
    pub observed_at_ms: Option<u64>,
    pub level: Option<f64>,
    pub sweep_extreme: Option<f64>,
    /// Nearest confirmed opposing swing beyond the decision close. This is a
    /// source-derived target candidate, not a selected policy target.
    pub target_level: Option<f64>,
    /// ATR used to measure the sweep penetration, as a source price unit.
    pub atr_at_sweep: Option<f64>,
    pub penetration_atr: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
    pub confirmation_bars: Option<u8>,
}

#[derive(Deserialize)]
struct SwingFailureAssessmentOwned {
    detector_id: String,
    result: ReversalResult,
    direction: Option<ReversalDirection>,
    observed_at_ms: Option<u64>,
    level: Option<f64>,
    sweep_extreme: Option<f64>,
    target_level: Option<f64>,
    atr_at_sweep: Option<f64>,
    penetration_atr: Option<f64>,
    occurred_at_ms: Option<u64>,
    detected_at_ms: Option<u64>,
    confirmed_at_ms: Option<u64>,
    expiry_at_ms: Option<u64>,
    confirmation_bars: Option<u8>,
}

impl TryFrom<SwingFailureAssessmentOwned> for SwingFailureAssessment {
    type Error = String;
    fn try_from(value: SwingFailureAssessmentOwned) -> Result<Self, Self::Error> {
        Ok(Self {
            detector_id: static_detector_id_serde::resolve(&value.detector_id)
                .ok_or_else(|| "unsupported structure detector ID".to_owned())?,
            result: value.result,
            direction: value.direction,
            observed_at_ms: value.observed_at_ms,
            level: value.level,
            sweep_extreme: value.sweep_extreme,
            target_level: value.target_level,
            atr_at_sweep: value.atr_at_sweep,
            penetration_atr: value.penetration_atr,
            occurred_at_ms: value.occurred_at_ms,
            detected_at_ms: value.detected_at_ms,
            confirmed_at_ms: value.confirmed_at_ms,
            expiry_at_ms: value.expiry_at_ms,
            confirmation_bars: value.confirmation_bars,
        })
    }
}

/// Checkpoint deserialization only permits detector IDs compiled into this Insights version.
/// The assessment API retains static IDs without leaking owned strings across restarts.
mod static_detector_id_serde {
    use serde::Serializer;

    pub fn serialize<S>(value: &&'static str, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(value)
    }

    pub fn resolve(value: &str) -> Option<&'static str> {
        match value {
            "REV-2BAR:v1" => Some("REV-2BAR:v1"),
            "REV-3BAR:v1" => Some("REV-3BAR:v1"),
            "REV-PIN:v1" => Some("REV-PIN:v1"),
            "REV-OUTSIDE:v1" => Some("REV-OUTSIDE:v1"),
            "REV-TWEEZER:v1" => Some("REV-TWEEZER:v1"),
            "HYP-ENGULF:v1" => Some("HYP-ENGULF:v1"),
            "REV-123:v1" => Some("REV-123:v1"),
            "REV-3DRIVE:v1" => Some("REV-3DRIVE:v1"),
            "REV-QM:v1" => Some("REV-QM:v1"),
            "CLASS-CUP:v1" => Some("CLASS-CUP:v1"),
            "CLASS-DOUBLE:v1" => Some("CLASS-DOUBLE:v1"),
            "CLASS-HS:v1" => Some("CLASS-HS:v1"),
            "CLASS-TRIPLE:v1" => Some("CLASS-TRIPLE:v1"),
            "CLASS-CHANNEL:v1" => Some("CLASS-CHANNEL:v1"),
            "CLASS-RECTANGLE:v1" => Some("CLASS-RECTANGLE:v1"),
            "HARM-ABCD:v1" => Some("HARM-ABCD:v1"),
            "CLASS-ASCENDING-TRIANGLE:v1" => Some("CLASS-ASCENDING-TRIANGLE:v1"),
            "CLASS-DESCENDING-TRIANGLE:v1" => Some("CLASS-DESCENDING-TRIANGLE:v1"),
            "CLASS-SYMMETRIC-TRIANGLE:v1" => Some("CLASS-SYMMETRIC-TRIANGLE:v1"),
            "CLASS-RISING-WEDGE:v1" => Some("CLASS-RISING-WEDGE:v1"),
            "CLASS-FALLING-WEDGE:v1" => Some("CLASS-FALLING-WEDGE:v1"),
            "CONT-IB:v1" => Some("CONT-IB:v1"),
            super::FAKEY_DETECTOR_ID => Some(super::FAKEY_DETECTOR_ID),
            "CONT-NR4:v1" => Some("CONT-NR4:v1"),
            "NR7:v1" => Some("NR7:v1"),
            "CONT-SQUEEZE:v1" => Some("CONT-SQUEEZE:v1"),
            "CONT-BP:v1" => Some("CONT-BP:v1"),
            "CONT-H1H2-L1L2:v1" => Some("CONT-H1H2-L1L2:v1"),
            "REV-SFP:v1" => Some("REV-SFP:v1"),
            _ => None,
        }
    }
}

macro_rules! impl_owned_detector_assessment_deserialize {
    ($assessment:ty, $owned:ty) => {
        impl<'de> Deserialize<'de> for $assessment {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let owned = <$owned as Deserialize<'de>>::deserialize(deserializer)?;
                <$assessment as TryFrom<$owned>>::try_from(owned).map_err(serde::de::Error::custom)
            }
        }
    };
}

// Keep these generic impls explicit: derived `try_from` can reintroduce an inferred
// `'de: 'static` bound from the destination's compiled detector-ID references.
impl_owned_detector_assessment_deserialize!(
    CandleReversalAssessment,
    CandleReversalAssessmentOwned
);
impl_owned_detector_assessment_deserialize!(Reversal123Assessment, Reversal123AssessmentOwned);
impl_owned_detector_assessment_deserialize!(
    Reversal3DriveAssessment,
    Reversal3DriveAssessmentOwned
);
impl_owned_detector_assessment_deserialize!(ClassCupAssessment, ClassCupAssessmentOwned);
impl_owned_detector_assessment_deserialize!(
    ClassicalReversalAssessment,
    ClassicalReversalAssessmentOwned
);
impl_owned_detector_assessment_deserialize!(ContinuationAssessment, ContinuationAssessmentOwned);
impl_owned_detector_assessment_deserialize!(SwingFailureAssessment, SwingFailureAssessmentOwned);

#[cfg(test)]
mod checkpoint_detector_id_tests {
    use super::*;

    #[test]
    fn owned_checkpoint_assessment_accepts_only_compiled_detector_ids() {
        let assessment = CandleReversalAssessment {
            detector_id: "REV-2BAR:v1",
            result: ReversalResult::NoMatch,
            direction: None,
            observed_at_ms: Some(60_000),
            bars_required: 2,
        };
        let encoded = serde_json::to_string(&assessment).unwrap();
        let decoded: CandleReversalAssessment = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, assessment);
        let unknown = encoded.replace("REV-2BAR:v1", "REV-UNREGISTERED:v1");
        assert!(serde_json::from_str::<CandleReversalAssessment>(&unknown).is_err());

        let fakey = ContinuationAssessment {
            detector_id: FAKEY_DETECTOR_ID,
            result: ContinuationResult::Match,
            direction: Some(ContinuationDirection::Bearish),
            observed_at_ms: Some(239_999),
            bars_required: FAKEY_BARS_REQUIRED,
            boundary_level: Some(102.0),
            breakout_at_ms: Some(179_999),
            retest_at_ms: Some(239_999),
            atr_at_breakout: None,
            retest_tolerance_atr: None,
            expiry_at_ms: Some(480_000),
            attempt_number: None,
            trend_swing_occurrence_at_ms: None,
            trend_swing_confirmation_at_ms: None,
            countertrend_close_at_ms: None,
            lifecycle_state: Some(FakeyLifecycle::Confirmed),
            producer_episode: None,
        };
        let encoded = serde_json::to_string(&fakey).unwrap();
        let decoded: ContinuationAssessment = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, fakey);
        let unknown = encoded.replace(FAKEY_DETECTOR_ID, "CONT-FAKEY:unknown");
        assert!(serde_json::from_str::<ContinuationAssessment>(&unknown).is_err());
    }
}

// REV-SFP:v1 uses a documented 0.10 ATR minimum and 0.50 ATR maximum penetration,
// within the plan's bounded 0.05–0.50 ATR research range. Reclaim must be completed
// within three bars; an unreclaimed opportunity expires after three bars and a
// confirmed assessment's descriptive follow-up window ends after ten bars.
const SFP_MIN_PENETRATION_ATR: f64 = 0.10;
const SFP_MAX_PENETRATION_ATR: f64 = 0.50;
const SFP_RECLAIM_BARS: u64 = 3;
const SFP_POST_CONFIRMATION_BARS: u64 = 10;
const SFP_DETECTOR_ID: &str = "REV-SFP:v1";

// NR v1 requires the current completed true range to be strictly below each of the
// preceding 4/7 completed true ranges (ties do not match), and <=80% of the prior
// 14-completed-bar ATR. The ATR is calculated from true ranges, excluding the current bar.
// CONT-SQUEEZE:v1 is a bounded descriptive hypothesis: five strictly contracting
// pre-break true ranges average <=70% of the prior ATR14; the completed close breaks
// the prior 20-bar high/low; current true range is >=150% of prior ATR14; volume is
// >=2x the median prior-20 volume; signed flow confirms direction at +/-0.30.
// All comparisons exclude the current bar except current expansion/volume/flow.
const SQUEEZE_DETECTOR_ID: &str = "CONT-SQUEEZE:v1";
const SQUEEZE_BARS_REQUIRED: usize = 21;
const BREAKOUT_PULLBACK_DETECTOR_ID: &str = "CONT-BP:v1";
const BREAKOUT_PULLBACK_LOOKBACK_BARS: usize = 20;
const BREAKOUT_PULLBACK_MAX_RETEST_BARS: usize = 10;
const BREAKOUT_PULLBACK_BARS_REQUIRED: usize = BREAKOUT_PULLBACK_LOOKBACK_BARS + 2;
const BREAKOUT_PULLBACK_CLEARANCE_ATR: f64 = 0.05;
const BREAKOUT_PULLBACK_RETEST_TOLERANCE_ATR: f64 = 0.25;
// CONT-FAKEY is based on an exact completed inside bar, a later completed
// close strictly beyond one of its boundaries, and a subsequent completed
// close back within the same range. The re-entry window is five bars.
const FAKEY_DETECTOR_ID: &str = "CONT-FAKEY:v1";
const FAKEY_MAX_REENTRY_BARS: usize = 5;
const FAKEY_BARS_REQUIRED: usize = 3;
// CONT-H1H2-L1L2:v1 requires the latest four confirmed alternating pivots to
// classify as HL/HH/HL/HH (bull) or LH/LL/LH/LL (bear). After the fourth
// confirmation, a closed countertrend-color bar arms an attempt; a later
// closed trend-color bar must close strictly beyond the immediately previous
// bar's high (bull) or low (bear). Each qualifying trigger consumes one arm;
// another countertrend close is required before the next attempt. Only the
// first two triggers are reported, and the sequence expires after 12 closed
// bars from the fourth swing confirmation. Wick-only breaks and equal closes
// do not match. This is descriptive structure, not an order instruction.
const H1H2_L1L2_DETECTOR_ID: &str = "CONT-H1H2-L1L2:v1";
const H1H2_L1L2_BARS_REQUIRED: usize = 6;
const H1H2_L1L2_RECENT_WINDOW_BARS: usize = 12;
const H1H2_L1L2_MAX_ATTEMPTS: u8 = 2;
const ALL_CONTINUATION_DETECTORS: [(&str, usize); 7] = [
    ("CONT-IB:v1", 3),
    (FAKEY_DETECTOR_ID, FAKEY_BARS_REQUIRED),
    ("CONT-NR4:v1", 16),
    ("NR7:v1", 16),
    (SQUEEZE_DETECTOR_ID, SQUEEZE_BARS_REQUIRED),
    (
        BREAKOUT_PULLBACK_DETECTOR_ID,
        BREAKOUT_PULLBACK_BARS_REQUIRED,
    ),
    (H1H2_L1L2_DETECTOR_ID, H1H2_L1L2_BARS_REQUIRED),
];

#[derive(Clone, Copy, Debug)]
struct BreakoutPullbackMatch {
    direction: ContinuationDirection,
    boundary_level: f64,
    breakout_at_ms: u64,
    retest_at_ms: u64,
    atr_at_breakout: f64,
    expiry_at_ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct H1H2L1L2Match {
    direction: ContinuationDirection,
    boundary_level: f64,
    signal_at_ms: u64,
    attempt_number: u8,
    trend_swing_occurrence_at_ms: [u64; 4],
    trend_swing_confirmation_at_ms: [u64; 4],
    countertrend_close_at_ms: u64,
    expiry_at_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub interval_ms: u64,
    pub source_timeframe_ms: u64,
    pub pivot_left: usize,
    pub pivot_right: usize,
    pub max_bars: usize,
    pub max_structures: usize,
    pub stale_after_ms: u64,
    pub equal_tolerance_atr: f64,
    pub zone_width_atr: f64,
    pub session_start_utc_hour: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            interval_ms: 60_000,
            source_timeframe_ms: 60_000,
            pivot_left: 2,
            pivot_right: 2,
            max_bars: 512,
            max_structures: 256,
            stale_after_ms: 180_000,
            equal_tolerance_atr: 0.1,
            zone_width_atr: 0.2,
            session_start_utc_hour: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketStructureModel {
    config: Config,
    bars: VecDeque<Candle>,
    /// Bounded producer lineage aligned exactly with `bars`; never reconstructed
    /// from candle geometry or time.
    source_lineage: VecDeque<CandleSourceLineage>,
    status: ModelStatus,
    swings: VecDeque<Swing>,
    zones: VecDeque<Zone>,
    trendlines: VecDeque<Trendline>,
    channels: VecDeque<Channel>,
    ranges: VecDeque<PriceRange>,
    events: VecDeque<StructureEvent>,
    periods: VecDeque<PeriodLevels>,
    /// Exact bounded as-of views avoid exposing later lifecycle counters in replay queries.
    history: VecDeque<SharedStructureSnapshot>,
    next_id: u64,
    trend: i8,
    pending_sweep: Option<(SwingKind, f64, u64)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CandleSourceLineage {
    complete: bool,
    records: Vec<SourceRecordIdentity>,
}

impl MarketStructureModel {
    /// `new` intentionally starts in Restarted: previous process continuity is unavailable.
    pub fn new(config: Config) -> Self {
        let config = Config {
            max_bars: config.max_bars.max(1),
            max_structures: config.max_structures.max(1),
            pivot_left: config.pivot_left.max(1),
            pivot_right: config.pivot_right.max(1),
            ..config
        };
        Self {
            config,
            bars: VecDeque::new(),
            source_lineage: VecDeque::new(),
            status: ModelStatus {
                availability: Availability::Restarted,
                observed_at_ms: None,
                last_closed_at_ms: None,
                gap_count: 0,
                rejected_out_of_order: 0,
                restart_generation: 1,
            },
            swings: VecDeque::new(),
            zones: VecDeque::new(),
            trendlines: VecDeque::new(),
            channels: VecDeque::new(),
            ranges: VecDeque::new(),
            events: VecDeque::new(),
            periods: VecDeque::new(),
            history: VecDeque::new(),
            next_id: 1,
            trend: 0,
            pending_sweep: None,
        }
    }

    /// Serialize the complete bounded detector state for a versioned Insights checkpoint.
    /// This includes retained candles, derived structures, exact as-of snapshots and ID
    /// allocation state; candle-only replay is not an equivalent restart after retention.
    pub(crate) fn checkpoint_bytes(&self) -> Option<Vec<u8>> {
        use bincode::Options;

        if !self.checkpoint_state_is_valid() {
            return None;
        }
        let bytes = bincode::DefaultOptions::new()
            .with_limit(32 * 1024 * 1024)
            .serialize(self)
            .ok()?;
        (bytes.len() <= 32 * 1024 * 1024).then_some(bytes)
    }

    /// Decode only bounded, production-configured model state. The caller separately verifies
    /// the checkpoint envelope's source identity, cursor, epoch and checksum.
    pub(crate) fn from_checkpoint_bytes(bytes: &[u8]) -> Option<Self> {
        use bincode::Options;

        if bytes.is_empty() || bytes.len() > 32 * 1024 * 1024 {
            return None;
        }
        let model: Self = bincode::DefaultOptions::new()
            .with_limit(32 * 1024 * 1024)
            .reject_trailing_bytes()
            .deserialize(bytes)
            .ok()?;
        model.checkpoint_state_is_valid().then_some(model)
    }

    fn checkpoint_state_is_valid(&self) -> bool {
        let config = &self.config;
        if config.interval_ms != 60_000
            || config.source_timeframe_ms != 60_000
            || config.max_bars != 512
            || config.max_structures != 256
            || config.pivot_left != 2
            || config.pivot_right != 2
            || config.stale_after_ms != 180_000
            || config.equal_tolerance_atr != 0.1
            || config.zone_width_atr != 0.2
            || config.session_start_utc_hour != 0
            || self.bars.is_empty()
            || self.bars.len() > config.max_bars
            || self.source_lineage.len() != self.bars.len().min(STRUCTURE_EPISODE_LINEAGE_CANDLES)
            || self.source_lineage.iter().any(|lineage| {
                lineage.records.len() > crate::signals::LIVE_BAR_SOURCE_RECORD_LIMIT
                    || lineage.records.iter().any(|record| !record.is_valid())
                    || (lineage.complete && lineage.records.is_empty())
            })
            || self.history.len() > config.max_bars
            || self.swings.len() > config.max_structures
            || self.zones.len() > config.max_structures
            || self.trendlines.len() > config.max_structures
            || self.channels.len() > config.max_structures
            || self.ranges.len() > config.max_structures
            || self.events.len() > config.max_structures
            || self.periods.len() > config.max_structures
            || self.next_id == 0
            || self
                .zones
                .iter()
                .map(|zone| zone.id)
                .max()
                .is_some_and(|maximum| self.next_id <= maximum)
        {
            return false;
        }
        if self.bars.iter().any(|candle| !valid(candle))
            || self
                .bars
                .iter()
                .zip(self.bars.iter().skip(1))
                .any(|(left, right)| right.close_time_ms <= left.close_time_ms)
        {
            return false;
        }
        self.status.last_closed_at_ms == self.bars.back().map(|candle| candle.close_time_ms)
            && self.status.observed_at_ms.is_some()
            && self.status.restart_generation > 0
            && self.zones.iter().all(|zone| {
                zone.lower.is_finite()
                    && zone.upper.is_finite()
                    && zone.lower <= zone.upper
                    && zone.relevance.is_finite()
            })
            && self.events.iter().all(|event| event.level.is_finite())
            && self.history.iter().all(|snapshot| {
                snapshot.swings.len() <= config.max_structures
                    && snapshot.zones.len() <= config.max_structures
                    && snapshot.trendlines.len() <= config.max_structures
                    && snapshot.channels.len() <= config.max_structures
                    && snapshot.ranges.len() <= config.max_structures
                    && snapshot.events.len() <= config.max_structures
                    && snapshot.period_levels.len() <= config.max_structures
                    && snapshot.continuations.iter().all(|assessment| {
                        assessment.producer_episode.as_ref().is_none_or(|episode| {
                            fakey_episode_is_valid(episode)
                                && matches!(assessment.detector_id, "CONT-IB:v1" | "CONT-FAKEY:v1")
                                && assessment.breakout_at_ms == Some(episode.created_at_ms)
                                && assessment.observed_at_ms == Some(episode.created_at_ms)
                        })
                    })
            })
    }

    pub fn status(&self) -> &ModelStatus {
        &self.status
    }

    /// Ingest one FeedHandlers candle. A duplicate/out-of-order bar is rejected and visible.
    pub fn update(&mut self, candle: Candle) -> Availability {
        self.update_with_source_lineage(candle, Vec::new(), false)
    }

    /// Ingest a candle with its exact producer-supplied source lineage. Incomplete
    /// lineage still permits independent detector output, but never canonical episodes.
    pub fn update_with_source_lineage(
        &mut self,
        candle: Candle,
        mut source_records: Vec<SourceRecordIdentity>,
        lineage_complete: bool,
    ) -> Availability {
        if !valid(&candle) {
            self.status.availability = Availability::InvalidInput;
            return self.status.availability;
        }
        if self
            .bars
            .back()
            .is_some_and(|last| candle.close_time_ms <= last.close_time_ms)
        {
            self.status.rejected_out_of_order = self.status.rejected_out_of_order.saturating_add(1);
            self.status.availability = Availability::OutOfOrder;
            return self.status.availability;
        }
        let mut found_gap = false;
        if let Some(last) = self.bars.back() {
            if self.config.interval_ms > 0
                && candle.open_time_ms > last.close_time_ms.saturating_add(1)
                && candle.open_time_ms.saturating_sub(last.close_time_ms)
                    > self.config.interval_ms.saturating_mul(2)
            {
                self.status.gap_count = self.status.gap_count.saturating_add(1);
                self.status.availability = Availability::Gap;
                self.bars.clear();
                self.source_lineage.clear();
                self.swings.clear();
                self.zones.clear();
                self.trendlines.clear();
                self.channels.clear();
                self.ranges.clear();
                self.events.clear();
                self.periods.clear();
                self.trend = 0;
                self.pending_sweep = None;
                found_gap = true;
            }
        }
        self.status.observed_at_ms = Some(candle.close_time_ms);
        if candle.closed {
            self.status.last_closed_at_ms = Some(candle.close_time_ms);
        }
        if candle.closed {
            if let Some(last) = self.bars.back().copied() {
                self.observe_bar(&last, &candle);
            }
        }
        if candle.closed {
            self.bars.push_back(candle);
            let records_valid = source_records.len()
                <= crate::signals::LIVE_BAR_SOURCE_RECORD_LIMIT
                && source_records.iter().all(SourceRecordIdentity::is_valid)
                && source_records
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    == source_records.len();
            if records_valid {
                source_records.sort();
            }
            self.source_lineage.push_back(CandleSourceLineage {
                complete: lineage_complete && records_valid && !source_records.is_empty(),
                records: if records_valid {
                    source_records
                } else {
                    Vec::new()
                },
            });
            while self.source_lineage.len()
                > self.config.max_bars.min(STRUCTURE_EPISODE_LINEAGE_CANDLES)
            {
                self.source_lineage.pop_front();
            }
            while self.bars.len() > self.config.max_bars {
                self.bars.pop_front();
            }
            self.confirm_pivots();
        }
        self.update_developing(&candle);
        self.update_period_levels(candle);
        self.refresh_status(candle.close_time_ms, candle.closed);
        if found_gap {
            self.status.availability = Availability::Gap;
        }
        self.record_snapshot();
        self.status.availability
    }

    /// Causal view: structures only appear if their confirmation/observation time is <= query time.
    pub fn snapshot_at(&self, known_at_ms: u64) -> StructureSnapshot {
        let Some(snapshot) = self.history.iter().rev().find(|snapshot| {
            snapshot
                .status
                .observed_at_ms
                .is_some_and(|observed| observed <= known_at_ms)
        }) else {
            let mut empty = self
                .history
                .front()
                .map(SharedStructureSnapshot::to_public)
                .unwrap_or_else(|| self.current_snapshot());
            empty.status.availability = Availability::Restarted;
            empty.status.observed_at_ms = None;
            empty.status.last_closed_at_ms = None;
            empty.swings.clear();
            empty.zones.clear();
            empty.trendlines.clear();
            empty.channels.clear();
            empty.ranges.clear();
            empty.events.clear();
            empty.period_levels.clear();
            for assessment in &mut empty.candle_reversals {
                assessment.result = ReversalResult::Unavailable(Availability::Restarted);
                assessment.direction = None;
                assessment.observed_at_ms = None;
            }
            for assessment in &mut empty.continuations {
                assessment.result = ContinuationResult::Unavailable(Availability::Restarted);
                assessment.direction = None;
                assessment.observed_at_ms = None;
            }
            for assessment in &mut empty.swing_failures {
                assessment.result = ReversalResult::Unavailable(Availability::Restarted);
                assessment.direction = None;
                assessment.observed_at_ms = None;
                assessment.level = None;
                assessment.sweep_extreme = None;
                assessment.target_level = None;
                assessment.atr_at_sweep = None;
                assessment.penetration_atr = None;
                assessment.occurred_at_ms = None;
                assessment.detected_at_ms = None;
                assessment.confirmed_at_ms = None;
                assessment.expiry_at_ms = None;
                assessment.confirmation_bars = None;
            }
            empty.reversal_123 = Reversal123Assessment {
                detector_id: REVERSAL_123_DETECTOR_ID,
                result: ReversalResult::Unavailable(Availability::Restarted),
                direction: None,
                observed_at_ms: None,
                point1: None,
                point2: None,
                point3: None,
                invalidation_level: None,
                target_level: None,
                occurred_at_ms: None,
                detected_at_ms: None,
                confirmed_at_ms: None,
                expiry_at_ms: None,
            };
            empty.reversal_3drive = Reversal3DriveAssessment {
                detector_id: REVERSAL_3DRIVE_DETECTOR_ID,
                result: ReversalResult::Unavailable(Availability::Restarted),
                direction: None,
                observed_at_ms: None,
                pivots: [None; 5],
                point1: None,
                point2: None,
                point3: None,
                invalidation_level: None,
                target_level: None,
                occurred_at_ms: None,
                detected_at_ms: None,
                confirmed_at_ms: None,
                expiry_at_ms: None,
            };
            empty.reversal_qm = unavailable_reversal_qm(Availability::Restarted, None);
            empty.class_cup = unavailable_class_cup(Availability::Restarted, None);
            for assessment in &mut empty.classical_reversals {
                *assessment = unavailable_classical_reversal(
                    assessment.detector_id,
                    Availability::Restarted,
                    None,
                );
            }
            return empty;
        };
        let mut snapshot = snapshot.to_public();
        for zone in &mut snapshot.zones {
            zone.age_ms = known_at_ms.saturating_sub(zone.formation_at_ms);
        }
        if snapshot
            .status
            .last_closed_at_ms
            .is_some_and(|closed| known_at_ms.saturating_sub(closed) > self.config.stale_after_ms)
        {
            snapshot.status.availability = Availability::Stale;
            snapshot.reversal_123.result = ReversalResult::Unavailable(Availability::Stale);
            snapshot.reversal_123.direction = None;
            snapshot.reversal_123.point1 = None;
            snapshot.reversal_123.point2 = None;
            snapshot.reversal_123.point3 = None;
            snapshot.reversal_123.invalidation_level = None;
            snapshot.reversal_123.target_level = None;
            snapshot.reversal_123.occurred_at_ms = None;
            snapshot.reversal_123.detected_at_ms = None;
            snapshot.reversal_123.confirmed_at_ms = None;
            snapshot.reversal_123.expiry_at_ms = None;
            snapshot.class_cup =
                unavailable_class_cup(Availability::Stale, snapshot.status.observed_at_ms);
            snapshot.reversal_qm =
                unavailable_reversal_qm(Availability::Stale, snapshot.status.observed_at_ms);
            for assessment in &mut snapshot.classical_reversals {
                *assessment = unavailable_classical_reversal(
                    assessment.detector_id,
                    Availability::Stale,
                    snapshot.status.observed_at_ms,
                );
            }
            for assessment in &mut snapshot.candle_reversals {
                assessment.result = ReversalResult::Unavailable(Availability::Stale);
                assessment.direction = None;
            }
            for assessment in &mut snapshot.continuations {
                assessment.result = ContinuationResult::Unavailable(Availability::Stale);
                assessment.direction = None;
            }
            for assessment in &mut snapshot.swing_failures {
                assessment.result = ReversalResult::Unavailable(Availability::Stale);
                assessment.direction = None;
                assessment.level = None;
                assessment.sweep_extreme = None;
                assessment.target_level = None;
                assessment.atr_at_sweep = None;
                assessment.penetration_atr = None;
                assessment.occurred_at_ms = None;
                assessment.detected_at_ms = None;
                assessment.confirmed_at_ms = None;
                assessment.expiry_at_ms = None;
                assessment.confirmation_bars = None;
            }
        }
        snapshot
    }

    fn current_snapshot(&self) -> StructureSnapshot {
        StructureSnapshot {
            status: self.status.clone(),
            swings: self.swings.iter().cloned().collect(),
            zones: self.zones.iter().cloned().collect(),
            trendlines: self.trendlines.iter().cloned().collect(),
            channels: self.channels.iter().cloned().collect(),
            ranges: self.ranges.iter().cloned().collect(),
            events: self.events.iter().cloned().collect(),
            period_levels: self.periods.iter().cloned().collect(),
            candle_reversals: self.current_reversal_assessments(),
            continuations: self.current_continuation_assessments(),
            swing_failures: self.current_swing_failure_assessments(),
            reversal_123: self.current_reversal_123_assessment(),
            reversal_3drive: self.current_reversal_3drive_assessment(),
            reversal_qm: self.current_reversal_qm_assessment(),
            class_cup: self.current_class_cup_assessment(),
            classical_reversals: self.current_classical_reversal_assessments(),
        }
    }

    fn current_class_cup_assessment(&self) -> ClassCupAssessment {
        let unavailable = |status| unavailable_class_cup(status, self.status.observed_at_ms);
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let swings: Vec<_> = self
            .swings
            .iter()
            .filter(|swing| !swing.developing && swing.confirmed_at_ms.is_some())
            .collect();
        if swings.len() < 9 {
            return unavailable(Availability::WarmingUp);
        }
        let pivots = &swings[swings.len() - 9..];
        let expected = [
            SwingKind::Low,
            SwingKind::High,
            SwingKind::Low,
            SwingKind::High,
            SwingKind::Low,
            SwingKind::High,
            SwingKind::Low,
            SwingKind::High,
            SwingKind::Low,
        ];
        let no_match = || ClassCupAssessment {
            detector_id: CLASS_CUP_DETECTOR_ID,
            lifecycle: ClassCupLifecycle::NoMatch,
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: [None; 9],
            pivot_detection_at_ms: [None; 9],
            pivot_confirmation_at_ms: [None; 9],
            rim_level: None,
            base_level: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: None,
        };
        if pivots
            .iter()
            .zip(expected)
            .any(|(pivot, kind)| pivot.kind != kind)
        {
            return no_match();
        }
        let (
            advance,
            left_rim,
            bowl_left,
            inner_left,
            base,
            inner_right,
            bowl_right,
            right_rim,
            handle,
        ) = (
            pivots[0], pivots[1], pivots[2], pivots[3], pivots[4], pivots[5], pivots[6], pivots[7],
            pivots[8],
        );
        let rim = (left_rim.price + right_rim.price) / 2.0;
        let depth = rim - base.price;
        if !depth.is_finite() || depth <= 0.0 {
            return no_match();
        }
        let depth_fraction = depth / rim;
        let cup_duration = right_rim
            .occurrence_at_ms
            .saturating_sub(left_rim.occurrence_at_ms);
        let period_ms = self.config.interval_ms.max(1);
        let midpoint_offset = base
            .occurrence_at_ms
            .abs_diff(left_rim.occurrence_at_ms.saturating_add(cup_duration / 2));
        let valid_shape = left_rim.price > advance.price
            && left_rim.price - advance.price >= depth * 0.5
            && (left_rim.price - right_rim.price).abs() <= depth * CLASS_CUP_RIM_TOLERANCE_DEPTH
            && (0.05..=0.35).contains(&depth_fraction)
            && bowl_left.price > base.price
            && bowl_right.price > base.price
            && inner_left.price > bowl_left.price
            && inner_left.price < left_rim.price
            && inner_right.price > bowl_right.price
            && inner_right.price < right_rim.price
            && (inner_left.price - inner_right.price).abs()
                <= depth * CLASS_CUP_MAX_INNER_ASYMMETRY_DEPTH
            && cup_duration >= period_ms.saturating_mul(CLASS_CUP_MIN_DURATION_BARS)
            && cup_duration <= period_ms.saturating_mul(CLASS_CUP_MAX_DURATION_BARS)
            && midpoint_offset <= cup_duration.saturating_mul(3) / 10
            && handle.price < right_rim.price
            && handle.price > bowl_right.price
            && right_rim.price - handle.price <= depth * CLASS_CUP_MAX_HANDLE_RETRACE_DEPTH;
        if !valid_shape {
            return no_match();
        }
        let expiry = handle
            .confirmed_at_ms
            .unwrap_or(handle.detected_at_ms)
            .saturating_add(period_ms.saturating_mul(CLASS_CUP_EXPIRY_BARS));
        let invalidation_level = handle.price;
        let invalidated = last_bar.low < invalidation_level || last_bar.low < base.price;
        let expired = last_bar.close_time_ms > expiry;
        let confirmed = !invalidated && !expired && last_bar.close > rim;
        let lifecycle = if invalidated {
            ClassCupLifecycle::Invalidated
        } else if expired {
            ClassCupLifecycle::Expired
        } else if confirmed {
            ClassCupLifecycle::Confirmed
        } else {
            ClassCupLifecycle::Developing
        };
        ClassCupAssessment {
            detector_id: CLASS_CUP_DETECTOR_ID,
            lifecycle,
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: std::array::from_fn(|i| Some((pivots[i].occurrence_at_ms, pivots[i].price))),
            pivot_detection_at_ms: std::array::from_fn(|i| Some(pivots[i].detected_at_ms)),
            pivot_confirmation_at_ms: std::array::from_fn(|i| pivots[i].confirmed_at_ms),
            rim_level: Some(rim),
            base_level: Some(base.price),
            invalidation_level: Some(invalidation_level),
            target_level: Some(rim + depth),
            occurred_at_ms: Some(handle.occurrence_at_ms),
            detected_at_ms: Some(handle.detected_at_ms),
            confirmed_at_ms: confirmed.then_some(last_bar.close_time_ms),
            invalidated_at_ms: invalidated.then_some(last_bar.close_time_ms),
            expired_at_ms: expired.then_some(last_bar.close_time_ms),
            expiry_at_ms: Some(expiry),
        }
    }

    fn current_classical_reversal_assessments(&self) -> Vec<ClassicalReversalAssessment> {
        vec![
            self.current_class_double_assessment(),
            self.current_class_hs_assessment(),
            self.current_class_triple_assessment(),
            self.current_class_channel_assessment(),
            self.current_class_rectangle_assessment(),
            self.current_harm_abcd_assessment(),
            self.current_class_triangle_assessment(CLASS_ASCENDING_TRIANGLE_DETECTOR_ID),
            self.current_class_triangle_assessment(CLASS_DESCENDING_TRIANGLE_DETECTOR_ID),
            self.current_class_triangle_assessment(CLASS_SYMMETRIC_TRIANGLE_DETECTOR_ID),
            self.current_class_triangle_assessment(CLASS_RISING_WEDGE_DETECTOR_ID),
            self.current_class_triangle_assessment(CLASS_FALLING_WEDGE_DETECTOR_ID),
        ]
    }

    /// Converging-pattern variants share the existing confirmed high/low
    /// trendlines. A structural candidate is directional only after a strict
    /// closed-bar boundary break; no pre-break direction is emitted.
    fn current_class_triangle_assessment(
        &self,
        detector_id: &'static str,
    ) -> ClassicalReversalAssessment {
        let unavailable = |status| {
            unavailable_classical_reversal(detector_id, status, self.status.observed_at_ms)
        };
        let no_match = || ClassicalReversalAssessment {
            detector_id,
            result: ReversalResult::NoMatch,
            direction: None,
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: Vec::new(),
            pivot_detection_at_ms: Vec::new(),
            pivot_confirmation_at_ms: Vec::new(),
            invalidation_anchor_index: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: None,
            harmonic_geometry: None,
        };
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let Some(upper) = self
            .trendlines
            .iter()
            .rev()
            .find(|line| line.kind == SwingKind::High)
        else {
            return unavailable(Availability::WarmingUp);
        };
        let Some(lower) = self
            .trendlines
            .iter()
            .rev()
            .find(|line| line.kind == SwingKind::Low)
        else {
            return unavailable(Availability::WarmingUp);
        };
        let Some(atr) = self.atr().filter(|atr| atr.is_finite() && *atr > 0.0) else {
            return unavailable(Availability::MissingRequiredData);
        };
        let prices = [upper.from.1, upper.to.1, lower.from.1, lower.to.1];
        if upper.from.0 >= upper.to.0
            || lower.from.0 >= lower.to.0
            || upper.confirmed_at_ms > last_bar.close_time_ms
            || lower.confirmed_at_ms > last_bar.close_time_ms
            || !prices
                .into_iter()
                .all(|price| price.is_finite() && price > 0.0)
        {
            return unavailable(Availability::MissingRequiredData);
        }

        let mut pivots = vec![upper.from, lower.from, upper.to, lower.to];
        pivots.sort_by_key(|pivot| pivot.0);
        if pivots.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
            return unavailable(Availability::MissingRequiredData);
        }
        let Some(source_swings) = pivots
            .iter()
            .map(|(at, price)| {
                self.swings.iter().find(|swing| {
                    !swing.developing
                        && swing.confirmed_at_ms.is_some()
                        && swing.occurrence_at_ms == *at
                        && (swing.price - *price).abs() <= f64::EPSILON * price.abs().max(1.0) * 8.0
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            return unavailable(Availability::MissingRequiredData);
        };
        if source_swings
            .windows(2)
            .any(|pair| pair[0].kind == pair[1].kind)
            || source_swings
                .iter()
                .filter(|swing| swing.kind == SwingKind::High)
                .count()
                != 2
            || source_swings
                .iter()
                .filter(|swing| swing.kind == SwingKind::Low)
                .count()
                != 2
        {
            return no_match();
        }

        let start_at = upper.from.0.max(lower.from.0);
        let end_at = last_bar.close_time_ms;
        if start_at >= end_at {
            return unavailable(Availability::MissingRequiredData);
        }
        let line_slope =
            |line: &Trendline| (line.to.1 - line.from.1) / (line.to.0 - line.from.0) as f64;
        let project = |line: &Trendline, at_ms: u64| {
            line.from.1 + line_slope(line) * at_ms.saturating_sub(line.from.0) as f64
        };
        let upper_start = project(upper, start_at);
        let lower_start = project(lower, start_at);
        let upper_observed = project(upper, end_at);
        let lower_observed = project(lower, end_at);
        let start_width = upper_start - lower_start;
        let end_width = upper_observed - lower_observed;
        let start_width_atr = start_width / atr;
        let upper_change_atr = (upper_observed - upper_start) / atr;
        let lower_change_atr = (lower_observed - lower_start) / atr;
        let convergence_fraction = if start_width > 0.0 {
            (start_width - end_width) / start_width
        } else {
            f64::NEG_INFINITY
        };
        let converges = start_width_atr.is_finite()
            && upper_change_atr.is_finite()
            && lower_change_atr.is_finite()
            && (0.5..=8.0).contains(&start_width_atr)
            && end_width.is_finite()
            && end_width > 0.0
            && convergence_fraction >= CLASSICAL_CONVERGING_MIN_WIDTH_REDUCTION;
        let is_shape = match detector_id {
            CLASS_ASCENDING_TRIANGLE_DETECTOR_ID => {
                upper_change_atr.abs() <= CLASSICAL_CONVERGING_FLAT_SLOPE_ATR
                    && lower_change_atr >= CLASSICAL_CONVERGING_MIN_SLOPE_ATR
            }
            CLASS_DESCENDING_TRIANGLE_DETECTOR_ID => {
                lower_change_atr.abs() <= CLASSICAL_CONVERGING_FLAT_SLOPE_ATR
                    && upper_change_atr <= -CLASSICAL_CONVERGING_MIN_SLOPE_ATR
            }
            CLASS_SYMMETRIC_TRIANGLE_DETECTOR_ID => {
                upper_change_atr <= -CLASSICAL_CONVERGING_MIN_SLOPE_ATR
                    && lower_change_atr >= CLASSICAL_CONVERGING_MIN_SLOPE_ATR
            }
            CLASS_RISING_WEDGE_DETECTOR_ID => {
                upper_change_atr >= CLASSICAL_CONVERGING_MIN_SLOPE_ATR
                    && lower_change_atr >= CLASSICAL_CONVERGING_MIN_SLOPE_ATR
                    && upper_change_atr < lower_change_atr
            }
            CLASS_FALLING_WEDGE_DETECTOR_ID => {
                upper_change_atr <= -CLASSICAL_CONVERGING_MIN_SLOPE_ATR
                    && lower_change_atr <= -CLASSICAL_CONVERGING_MIN_SLOPE_ATR
                    && upper_change_atr < lower_change_atr
            }
            _ => return unavailable(Availability::MissingRequiredData),
        };
        if !converges || !is_shape {
            return no_match();
        }

        let line_confirmed_at_ms = upper.confirmed_at_ms.max(lower.confirmed_at_ms).max(
            source_swings
                .iter()
                .filter_map(|swing| swing.confirmed_at_ms)
                .max()
                .unwrap_or(0),
        );
        let period_ms = self.config.interval_ms.max(1);
        let formation_expiry_at_ms = line_confirmed_at_ms
            .saturating_add(period_ms.saturating_mul(CLASSICAL_CONVERGING_EXPIRY_BARS));
        let breakout = self
            .bars
            .iter()
            .filter(|bar| {
                bar.closed
                    && bar.close_time_ms > line_confirmed_at_ms
                    && bar.close_time_ms <= formation_expiry_at_ms
            })
            .find_map(|bar| {
                let upper_at_close = project(upper, bar.close_time_ms);
                let lower_at_close = project(lower, bar.close_time_ms);
                if bar.close > upper_at_close {
                    Some((bar.close_time_ms, true))
                } else if bar.close < lower_at_close {
                    Some((bar.close_time_ms, false))
                } else {
                    None
                }
            });
        let expiry_at_ms = breakout.map_or(formation_expiry_at_ms, |(at_ms, _)| {
            at_ms.saturating_add(period_ms.saturating_mul(CLASSICAL_CONVERGING_EXPIRY_BARS))
        });
        let invalidation = breakout.and_then(|(breakout_at_ms, broke_up)| {
            self.bars
                .iter()
                .filter(|bar| bar.closed && bar.close_time_ms > breakout_at_ms)
                .filter(|bar| bar.close_time_ms <= expiry_at_ms)
                .find_map(|bar| {
                    let opposite_boundary = if broke_up { lower } else { upper };
                    let boundary = project(opposite_boundary, bar.close_time_ms);
                    ((broke_up && bar.close < boundary) || (!broke_up && bar.close > boundary))
                        .then_some(bar.close_time_ms)
                })
        });
        let expired = last_bar.close_time_ms > expiry_at_ms && invalidation.is_none();
        let breakout_direction = breakout.map(|(_, broke_up)| {
            if broke_up {
                ReversalDirection::Bullish
            } else {
                ReversalDirection::Bearish
            }
        });
        let invalidation_boundary =
            breakout.map(|(at_ms, broke_up)| project(if broke_up { lower } else { upper }, at_ms));
        let invalidation_anchor_index = breakout.and_then(|(_, broke_up)| {
            let anchor = if broke_up { lower.to } else { upper.to };
            pivots.iter().position(|pivot| pivot.0 == anchor.0)
        });
        let target_level = breakout.map(|(at_ms, broke_up)| {
            let boundary = project(if broke_up { upper } else { lower }, at_ms);
            if broke_up {
                boundary + start_width
            } else {
                boundary - start_width
            }
        });
        let detected_at_ms = source_swings
            .iter()
            .map(|swing| swing.detected_at_ms)
            .max()
            .unwrap_or(line_confirmed_at_ms);
        let invalidated = invalidation.is_some();
        ClassicalReversalAssessment {
            detector_id,
            result: if invalidated || expired {
                ReversalResult::NoMatch
            } else {
                ReversalResult::Match
            },
            direction: (!invalidated && !expired)
                .then_some(breakout_direction)
                .flatten(),
            observed_at_ms: Some(end_at),
            pivots,
            pivot_detection_at_ms: source_swings
                .iter()
                .map(|swing| swing.detected_at_ms)
                .collect(),
            pivot_confirmation_at_ms: source_swings
                .iter()
                .map(|swing| swing.confirmed_at_ms.unwrap_or(swing.detected_at_ms))
                .collect(),
            invalidation_anchor_index,
            invalidation_level: invalidation_boundary,
            target_level,
            occurred_at_ms: source_swings.first().map(|swing| swing.occurrence_at_ms),
            detected_at_ms: Some(detected_at_ms),
            confirmed_at_ms: breakout.map(|(at_ms, _)| at_ms),
            invalidated_at_ms: invalidation,
            expired_at_ms: expired.then_some(end_at),
            expiry_at_ms: Some(expiry_at_ms),
            harmonic_geometry: None,
        }
    }

    /// CLASS-CHANNEL reuses the latest confirmed upper/lower lines constructed
    /// from the shared swing model. It does not fit a second set of boundaries.
    fn current_class_channel_assessment(&self) -> ClassicalReversalAssessment {
        let unavailable = |status| {
            unavailable_classical_reversal(
                CLASS_CHANNEL_DETECTOR_ID,
                status,
                self.status.observed_at_ms,
            )
        };
        let no_match = || ClassicalReversalAssessment {
            detector_id: CLASS_CHANNEL_DETECTOR_ID,
            result: ReversalResult::NoMatch,
            direction: None,
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: Vec::new(),
            pivot_detection_at_ms: Vec::new(),
            pivot_confirmation_at_ms: Vec::new(),
            invalidation_anchor_index: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: None,
            harmonic_geometry: None,
        };
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let Some(channel) = self.channels.back() else {
            return unavailable(Availability::WarmingUp);
        };
        let Some(atr) = self.atr().filter(|value| value.is_finite() && *value > 0.0) else {
            return unavailable(Availability::MissingRequiredData);
        };
        let upper = &channel.upper;
        let lower = &channel.lower;
        let duration = upper
            .to
            .0
            .max(lower.to.0)
            .saturating_sub(upper.from.0.min(lower.from.0));
        if upper.from.0 >= upper.to.0
            || lower.from.0 >= lower.to.0
            || upper.kind != SwingKind::High
            || lower.kind != SwingKind::Low
            || duration == 0
            || ![upper.from.1, upper.to.1, lower.from.1, lower.to.1]
                .into_iter()
                .all(|price| price.is_finite() && price > 0.0)
        {
            return unavailable(Availability::MissingRequiredData);
        }
        let slope = |line: &Trendline| (line.to.1 - line.from.1) / (line.to.0 - line.from.0) as f64;
        let upper_slope = slope(upper);
        let lower_slope = slope(lower);
        let slope_difference_atr = (upper_slope - lower_slope).abs() * duration as f64 / atr;
        let projected = |line: &Trendline, at: u64| {
            line.from.1 + slope(line) * at.saturating_sub(line.from.0) as f64
        };
        let start_at = upper.from.0.max(lower.from.0);
        let start_width = projected(upper, start_at) - projected(lower, start_at);
        let end_width =
            projected(upper, last_bar.close_time_ms) - projected(lower, last_bar.close_time_ms);
        let valid = slope_difference_atr <= 0.25
            && ((upper_slope > 0.0 && lower_slope > 0.0)
                || (upper_slope < 0.0 && lower_slope < 0.0))
            && start_width >= atr * 0.5
            && start_width <= atr * 8.0
            && end_width > 0.0
            && end_width <= atr * 8.0;
        if !valid {
            return no_match();
        }
        let mut pivots = vec![upper.from, upper.to, lower.from, lower.to];
        pivots.sort_by_key(|pivot| pivot.0);
        if pivots.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
            return unavailable(Availability::MissingRequiredData);
        }
        let Some(source_swings) = pivots
            .iter()
            .map(|(at, price)| {
                self.swings.iter().find(|swing| {
                    !swing.developing
                        && swing.occurrence_at_ms == *at
                        && (swing.price - *price).abs() <= f64::EPSILON * price.abs().max(1.0) * 8.0
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            return unavailable(Availability::MissingRequiredData);
        };
        if source_swings
            .windows(2)
            .any(|pair| pair[0].kind == pair[1].kind)
            || source_swings[0].kind != source_swings[2].kind
            || source_swings[1].kind != source_swings[3].kind
        {
            return no_match();
        }
        let observed = last_bar.close_time_ms;
        let detected = source_swings
            .iter()
            .map(|swing| swing.detected_at_ms)
            .max()
            .unwrap_or(observed);
        let confirmed = channel.confirmed_at_ms.max(
            source_swings
                .iter()
                .filter_map(|swing| swing.confirmed_at_ms)
                .max()
                .unwrap_or(0),
        );
        let period = self.config.interval_ms.max(1);
        let expiry =
            confirmed.saturating_add(period.saturating_mul(CLASSICAL_REVERSAL_EXPIRY_BARS));
        let upper_now = projected(upper, observed);
        let lower_now = projected(lower, observed);
        let invalidated = last_bar.close > upper_now || last_bar.close < lower_now;
        let upper_broken = last_bar.close > upper_now;
        let lower_broken = last_bar.close < lower_now;
        let invalidation_anchor_price = if upper_broken || (!lower_broken && upper_slope < 0.0) {
            upper.to.1
        } else {
            lower.to.1
        };
        let invalidation_level = invalidation_anchor_price;
        let invalidation_anchor_index = pivots.iter().position(|pivot| {
            (pivot.1 - invalidation_anchor_price).abs()
                <= f64::EPSILON * pivot.1.abs().max(1.0) * 8.0
        });
        let expired = observed > expiry && !invalidated;
        let direction = if upper_slope > 0.0 && lower_slope > 0.0 {
            Some(ReversalDirection::Bullish)
        } else if upper_slope < 0.0 && lower_slope < 0.0 {
            Some(ReversalDirection::Bearish)
        } else {
            None
        };
        ClassicalReversalAssessment {
            detector_id: CLASS_CHANNEL_DETECTOR_ID,
            result: if invalidated || expired {
                ReversalResult::NoMatch
            } else {
                ReversalResult::Match
            },
            direction: (!invalidated && !expired).then_some(direction).flatten(),
            observed_at_ms: Some(observed),
            pivots,
            pivot_detection_at_ms: source_swings
                .iter()
                .map(|swing| swing.detected_at_ms)
                .collect(),
            pivot_confirmation_at_ms: source_swings
                .iter()
                .map(|swing| swing.confirmed_at_ms.unwrap_or(swing.detected_at_ms))
                .collect(),
            invalidation_anchor_index,
            invalidation_level: Some(invalidation_level),
            target_level: None,
            occurred_at_ms: source_swings.first().map(|swing| swing.occurrence_at_ms),
            detected_at_ms: Some(detected),
            confirmed_at_ms: Some(confirmed),
            invalidated_at_ms: invalidated.then_some(observed),
            expired_at_ms: expired.then_some(observed),
            expiry_at_ms: Some(expiry),
            harmonic_geometry: None,
        }
    }

    /// CLASS-RECTANGLE reuses the shared confirmed upper/lower channel lines,
    /// but only accepts two separated contacts on each near-horizontal edge.
    /// The formation has no directional bias until a completed close breaks
    /// one boundary; a later close back into the range invalidates that break.
    fn current_class_rectangle_assessment(&self) -> ClassicalReversalAssessment {
        let unavailable = |status| {
            unavailable_classical_reversal(
                CLASS_RECTANGLE_DETECTOR_ID,
                status,
                self.status.observed_at_ms,
            )
        };
        let no_match = || ClassicalReversalAssessment {
            detector_id: CLASS_RECTANGLE_DETECTOR_ID,
            result: ReversalResult::NoMatch,
            direction: None,
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: Vec::new(),
            pivot_detection_at_ms: Vec::new(),
            pivot_confirmation_at_ms: Vec::new(),
            invalidation_anchor_index: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: None,
            harmonic_geometry: None,
        };
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let Some(channel) = self.channels.back() else {
            return unavailable(Availability::WarmingUp);
        };
        let Some(atr) = self.atr().filter(|value| value.is_finite() && *value > 0.0) else {
            return unavailable(Availability::MissingRequiredData);
        };
        let upper = &channel.upper;
        let lower = &channel.lower;
        let mut pivots = vec![upper.from, lower.from, upper.to, lower.to];
        pivots.sort_by_key(|pivot| pivot.0);
        if upper.kind != SwingKind::High
            || lower.kind != SwingKind::Low
            || upper.from.0 >= upper.to.0
            || lower.from.0 >= lower.to.0
            || pivots.windows(2).any(|pair| pair[0].0 >= pair[1].0)
            || ![upper.from.1, upper.to.1, lower.from.1, lower.to.1]
                .into_iter()
                .all(|price| price.is_finite() && price > 0.0)
            || channel.confirmed_at_ms > last_bar.close_time_ms
        {
            return unavailable(Availability::MissingRequiredData);
        }
        let Some(source_swings) = pivots
            .iter()
            .map(|(at, price)| {
                self.swings.iter().find(|swing| {
                    !swing.developing
                        && swing
                            .confirmed_at_ms
                            .is_some_and(|confirmed| confirmed <= last_bar.close_time_ms)
                        && swing.occurrence_at_ms == *at
                        && (swing.price - *price).abs() <= f64::EPSILON * price.abs().max(1.0) * 8.0
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            return unavailable(Availability::MissingRequiredData);
        };
        if source_swings
            .windows(2)
            .any(|pair| pair[0].kind == pair[1].kind)
            || source_swings
                .iter()
                .filter(|swing| swing.kind == SwingKind::High)
                .count()
                != 2
            || source_swings
                .iter()
                .filter(|swing| swing.kind == SwingKind::Low)
                .count()
                != 2
        {
            return no_match();
        }

        let formation_start = pivots.first().map(|pivot| pivot.0).unwrap_or_default();
        let formation_end = pivots.last().map(|pivot| pivot.0).unwrap_or_default();
        let formation_bars = formation_end
            .saturating_sub(formation_start)
            .div_euclid(self.config.interval_ms.max(1));
        if !(CLASS_RECTANGLE_MIN_FORMATION_BARS..=CLASS_RECTANGLE_MAX_FORMATION_BARS)
            .contains(&formation_bars)
        {
            return no_match();
        }
        let project = |line: &Trendline, at_ms: u64| {
            line.from.1
                + (line.to.1 - line.from.1) / (line.to.0 - line.from.0) as f64
                    * at_ms.saturating_sub(line.from.0) as f64
        };
        let upper_drift_atr = (upper.to.1 - upper.from.1).abs() / atr;
        let lower_drift_atr = (lower.to.1 - lower.from.1).abs() / atr;
        let common_start = upper.from.0.max(lower.from.0);
        let formation_width = project(upper, common_start) - project(lower, common_start);
        let current_width =
            project(upper, last_bar.close_time_ms) - project(lower, last_bar.close_time_ms);
        let formation_width_atr = formation_width / atr;
        let current_width_atr = current_width / atr;
        let shape_is_rectangle = upper_drift_atr.is_finite()
            && lower_drift_atr.is_finite()
            && upper_drift_atr <= CLASS_RECTANGLE_MAX_BOUNDARY_DRIFT_ATR
            && lower_drift_atr <= CLASS_RECTANGLE_MAX_BOUNDARY_DRIFT_ATR
            && formation_width_atr.is_finite()
            && current_width_atr.is_finite()
            && (CLASS_RECTANGLE_MIN_WIDTH_ATR..=CLASS_RECTANGLE_MAX_WIDTH_ATR)
                .contains(&formation_width_atr)
            && (CLASS_RECTANGLE_MIN_WIDTH_ATR..=CLASS_RECTANGLE_MAX_WIDTH_ATR)
                .contains(&current_width_atr);
        if !shape_is_rectangle {
            return no_match();
        }

        let formation_confirmed_at_ms = channel.confirmed_at_ms.max(
            source_swings
                .iter()
                .filter_map(|swing| swing.confirmed_at_ms)
                .max()
                .unwrap_or_default(),
        );
        let period_ms = self.config.interval_ms.max(1);
        let expiry_at_ms = formation_confirmed_at_ms
            .saturating_add(period_ms.saturating_mul(CLASSICAL_REVERSAL_EXPIRY_BARS));
        let breakout = self
            .bars
            .iter()
            .filter(|bar| {
                bar.closed
                    && bar.close_time_ms > formation_confirmed_at_ms
                    && bar.close_time_ms <= expiry_at_ms
            })
            .find_map(|bar| {
                let upper_at_close = project(upper, bar.close_time_ms);
                let lower_at_close = project(lower, bar.close_time_ms);
                if bar.close > upper_at_close {
                    Some((bar.close_time_ms, true))
                } else if bar.close < lower_at_close {
                    Some((bar.close_time_ms, false))
                } else {
                    None
                }
            });
        let invalidated_at_ms = breakout.and_then(|(breakout_at, broke_up)| {
            self.bars
                .iter()
                .filter(|bar| bar.closed && bar.close_time_ms > breakout_at)
                .find(|bar| {
                    let upper_at_close = project(upper, bar.close_time_ms);
                    let lower_at_close = project(lower, bar.close_time_ms);
                    if broke_up {
                        bar.close <= upper_at_close
                    } else {
                        bar.close >= lower_at_close
                    }
                })
                .map(|bar| bar.close_time_ms)
        });
        let observed_at_ms = last_bar.close_time_ms;
        let expired = observed_at_ms > expiry_at_ms;
        let terminal = invalidated_at_ms.is_some() || expired;
        let direction = breakout.and_then(|(_, broke_up)| {
            (!terminal).then_some(if broke_up {
                ReversalDirection::Bullish
            } else {
                ReversalDirection::Bearish
            })
        });
        let invalidation_anchor =
            breakout.map(|(_, broke_up)| if broke_up { lower.to } else { upper.to });
        let invalidation_level = invalidation_anchor.map(|(_, price)| price);
        let invalidation_anchor_index = invalidation_anchor
            .and_then(|anchor| pivots.iter().position(|pivot| pivot.0 == anchor.0));
        let target_level = breakout.and_then(|(at_ms, broke_up)| {
            let upper_at_breakout = project(upper, at_ms);
            let lower_at_breakout = project(lower, at_ms);
            let width = upper_at_breakout - lower_at_breakout;
            let target = if broke_up {
                upper_at_breakout + width
            } else {
                lower_at_breakout - width
            };
            (target.is_finite() && target > 0.0).then_some(target)
        });
        ClassicalReversalAssessment {
            detector_id: CLASS_RECTANGLE_DETECTOR_ID,
            result: if terminal {
                ReversalResult::NoMatch
            } else {
                ReversalResult::Match
            },
            direction,
            observed_at_ms: Some(observed_at_ms),
            pivots,
            pivot_detection_at_ms: source_swings
                .iter()
                .map(|swing| swing.detected_at_ms)
                .collect(),
            pivot_confirmation_at_ms: source_swings
                .iter()
                .map(|swing| swing.confirmed_at_ms.unwrap_or(swing.detected_at_ms))
                .collect(),
            invalidation_anchor_index,
            invalidation_level,
            target_level,
            occurred_at_ms: source_swings.first().map(|swing| swing.occurrence_at_ms),
            detected_at_ms: source_swings.iter().map(|swing| swing.detected_at_ms).max(),
            confirmed_at_ms: direction.and_then(|_| breakout.map(|(at_ms, _)| at_ms)),
            invalidated_at_ms,
            expired_at_ms: expired.then_some(observed_at_ms),
            expiry_at_ms: Some(expiry_at_ms),
            harmonic_geometry: None,
        }
    }

    /// HARM-ABCD:v1 uses four alternating, source-confirmed pivots. BC/AB is
    /// constrained to the canonical bounded range and CD is compared to an
    /// equal-leg completion projected into a half-ATR zone. This is geometry
    /// evidence only; no order or profitability claim is implied.
    fn current_harm_abcd_assessment(&self) -> ClassicalReversalAssessment {
        let unavailable = |status| {
            unavailable_classical_reversal(
                HARM_ABCD_DETECTOR_ID,
                status,
                self.status.observed_at_ms,
            )
        };
        let no_match = || ClassicalReversalAssessment {
            detector_id: HARM_ABCD_DETECTOR_ID,
            result: ReversalResult::NoMatch,
            direction: None,
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: Vec::new(),
            pivot_detection_at_ms: Vec::new(),
            pivot_confirmation_at_ms: Vec::new(),
            invalidation_anchor_index: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: None,
            harmonic_geometry: None,
        };
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let Some(atr) = self.atr().filter(|atr| atr.is_finite() && *atr > 0.0) else {
            return unavailable(Availability::MissingRequiredData);
        };
        let swings = self
            .swings
            .iter()
            .filter(|swing| {
                !swing.developing
                    && swing.invalidated_at_ms.is_none()
                    && swing
                        .confirmed_at_ms
                        .is_some_and(|at| at <= last_bar.close_time_ms)
                    && swing.occurrence_at_ms <= last_bar.close_time_ms
            })
            .collect::<Vec<_>>();
        if swings.len() < 4 {
            return unavailable(Availability::WarmingUp);
        }
        let pivots = &swings[swings.len() - 4..];
        if pivots.windows(2).any(|pair| {
            pair[0].kind == pair[1].kind || pair[0].occurrence_at_ms >= pair[1].occurrence_at_ms
        }) || pivots.iter().any(|swing| {
            !swing.price.is_finite()
                || swing.price <= 0.0
                || swing.occurrence_at_ms > swing.detected_at_ms
                || swing.confirmed_at_ms.is_none_or(|confirmed| {
                    swing.detected_at_ms > confirmed || confirmed > last_bar.close_time_ms
                })
        }) {
            return no_match();
        }
        let bullish = pivots[0].kind == SwingKind::High;
        let orientation_valid = if bullish {
            pivots[0].kind == SwingKind::High
                && pivots[1].kind == SwingKind::Low
                && pivots[2].kind == SwingKind::High
                && pivots[3].kind == SwingKind::Low
                && pivots[0].price > pivots[1].price
                && pivots[2].price > pivots[1].price
                && pivots[2].price > pivots[3].price
        } else {
            pivots[0].kind == SwingKind::Low
                && pivots[1].kind == SwingKind::High
                && pivots[2].kind == SwingKind::Low
                && pivots[3].kind == SwingKind::High
                && pivots[0].price < pivots[1].price
                && pivots[2].price < pivots[1].price
                && pivots[2].price < pivots[3].price
        };
        let ab = (pivots[1].price - pivots[0].price).abs();
        let bc = (pivots[2].price - pivots[1].price).abs();
        let cd = (pivots[3].price - pivots[2].price).abs();
        if !orientation_valid || !ab.is_finite() || ab <= f64::EPSILON {
            return no_match();
        }
        let bc_ab = bc / ab;
        let cd_ab = cd / ab;
        let cd_bc = cd / bc;
        if !bc_ab.is_finite()
            || !cd_ab.is_finite()
            || !cd_bc.is_finite()
            || !(0.382..=0.886).contains(&bc_ab)
            || !(0.90..=1.10).contains(&cd_ab)
        {
            return no_match();
        }
        let projected_d = if bullish {
            pivots[2].price - ab
        } else {
            pivots[2].price + ab
        };
        let completion_zone_atr = 0.50;
        let half_width = atr * completion_zone_atr / 2.0;
        let lower = projected_d - half_width;
        let upper = projected_d + half_width;
        if !projected_d.is_finite()
            || !lower.is_finite()
            || !upper.is_finite()
            || lower <= 0.0
            || upper <= lower
            || pivots[3].price < lower
            || pivots[3].price > upper
        {
            return no_match();
        }
        let latest_pivot_confirmation = pivots
            .iter()
            .filter_map(|swing| swing.confirmed_at_ms)
            .max()
            .unwrap_or(u64::MAX);
        if latest_pivot_confirmation >= last_bar.close_time_ms {
            return unavailable(Availability::DevelopingOnly);
        }
        let expiry_at_ms = latest_pivot_confirmation
            .saturating_add(self.config.interval_ms.max(1).saturating_mul(10));
        let invalidation_level = if bullish { lower } else { upper };
        let invalidated_at_ms = self
            .bars
            .iter()
            .filter(|bar| {
                bar.closed
                    && bar.close_time_ms > latest_pivot_confirmation
                    && bar.close_time_ms <= expiry_at_ms
            })
            .find_map(|bar| {
                ((bullish && bar.close < lower) || (!bullish && bar.close > upper))
                    .then_some(bar.close_time_ms)
            });
        let expired = last_bar.close_time_ms > expiry_at_ms && invalidated_at_ms.is_none();
        let terminal = invalidated_at_ms.is_some() || expired;
        let direction = (!terminal).then_some(if bullish {
            ReversalDirection::Bullish
        } else {
            ReversalDirection::Bearish
        });
        let mut measured_ratios = BTreeMap::new();
        measured_ratios.insert("bc_ab".to_owned(), bc_ab);
        measured_ratios.insert("cd_ab".to_owned(), cd_ab);
        measured_ratios.insert("cd_bc".to_owned(), cd_bc);
        let mut ratio_residuals = BTreeMap::new();
        ratio_residuals.insert("cd_ab_to_equal_leg".to_owned(), (cd_ab - 1.0).abs());
        ratio_residuals.insert(
            "cd_bc_to_reciprocal_bc_ab".to_owned(),
            (cd_bc - 1.0 / bc_ab).abs(),
        );
        ClassicalReversalAssessment {
            detector_id: HARM_ABCD_DETECTOR_ID,
            result: if terminal {
                ReversalResult::NoMatch
            } else {
                ReversalResult::Match
            },
            direction,
            observed_at_ms: Some(last_bar.close_time_ms),
            pivots: pivots
                .iter()
                .map(|swing| (swing.occurrence_at_ms, swing.price))
                .collect(),
            pivot_detection_at_ms: pivots.iter().map(|swing| swing.detected_at_ms).collect(),
            pivot_confirmation_at_ms: pivots
                .iter()
                .map(|swing| swing.confirmed_at_ms.unwrap_or(swing.detected_at_ms))
                .collect(),
            invalidation_anchor_index: Some(3),
            invalidation_level: Some(invalidation_level),
            target_level: Some(pivots[2].price),
            occurred_at_ms: Some(pivots[0].occurrence_at_ms),
            detected_at_ms: pivots.iter().map(|swing| swing.detected_at_ms).max(),
            confirmed_at_ms: Some(last_bar.close_time_ms),
            invalidated_at_ms,
            expired_at_ms: expired.then_some(last_bar.close_time_ms),
            expiry_at_ms: Some(expiry_at_ms),
            harmonic_geometry: Some(StructureHarmonicGeometry {
                measured_ratios,
                ratio_residuals,
                completion_zone_lower: Some(lower),
                completion_zone_upper: Some(upper),
                completion_zone_atr: Some(atr),
            }),
        }
    }

    /// CLASS-DOUBLE:v1 uses an established move, an intervening reaction, and
    /// a second equal extreme. It confirms only on a strict close through the
    /// reaction swing; the mirrored bottom follows the same measurements.
    fn current_class_double_assessment(&self) -> ClassicalReversalAssessment {
        self.current_classical_reversal_assessment(CLASS_DOUBLE_DETECTOR_ID, false)
    }

    /// CLASS-HS:v1 requires five alternating confirmed swings, bounded
    /// shoulder symmetry and head prominence. The neckline is interpolated
    /// causally between the two reaction pivots; inverse geometry is mirrored.
    fn current_class_hs_assessment(&self) -> ClassicalReversalAssessment {
        self.current_classical_reversal_assessment(CLASS_HS_DETECTOR_ID, true)
    }

    /// CLASS-TRIPLE:v1 uses a prior move and three equal confirmed extrema,
    /// separated by two confirmed reactions. Breakout is a strict close past
    /// the causally projected reaction neckline; the inverse is mirrored.
    fn current_class_triple_assessment(&self) -> ClassicalReversalAssessment {
        let detector_id = CLASS_TRIPLE_DETECTOR_ID;
        let unavailable = |status| {
            unavailable_classical_reversal(detector_id, status, self.status.observed_at_ms)
        };
        let no_match = || ClassicalReversalAssessment {
            detector_id,
            result: ReversalResult::NoMatch,
            direction: None,
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: Vec::new(),
            pivot_detection_at_ms: Vec::new(),
            pivot_confirmation_at_ms: Vec::new(),
            invalidation_anchor_index: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: None,
            harmonic_geometry: None,
        };
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let swings: Vec<_> = self
            .swings
            .iter()
            .filter(|swing| {
                !swing.developing
                    && swing.confirmed_at_ms.is_some_and(|confirmed_at| {
                        swing.detected_at_ms <= last_bar.close_time_ms
                            && confirmed_at <= last_bar.close_time_ms
                    })
            })
            .collect();
        if swings.len() < 6 {
            return unavailable(Availability::WarmingUp);
        }
        let pivots = &swings[swings.len() - 6..];
        let prior = pivots[0];
        let formation_pivots = &pivots[1..];
        let Some(atr) = self.atr().filter(|atr| atr.is_finite() && *atr > 0.0) else {
            return unavailable(Availability::MissingRequiredData);
        };
        let bearish = prior.kind == SwingKind::Low
            && formation_pivots[0].kind == SwingKind::High
            && formation_pivots[1].kind == SwingKind::Low
            && formation_pivots[2].kind == SwingKind::High
            && formation_pivots[3].kind == SwingKind::Low
            && formation_pivots[4].kind == SwingKind::High;
        let bullish = prior.kind == SwingKind::High
            && formation_pivots[0].kind == SwingKind::Low
            && formation_pivots[1].kind == SwingKind::High
            && formation_pivots[2].kind == SwingKind::Low
            && formation_pivots[3].kind == SwingKind::High
            && formation_pivots[4].kind == SwingKind::Low;
        if !bearish && !bullish {
            return no_match();
        }
        let extrema = [
            formation_pivots[0],
            formation_pivots[2],
            formation_pivots[4],
        ];
        let reactions = [formation_pivots[1], formation_pivots[3]];
        let mean_extreme = extrema.iter().map(|pivot| pivot.price).sum::<f64>() / 3.0;
        let extreme_edge = if bearish {
            extrema
                .iter()
                .map(|pivot| pivot.price)
                .fold(f64::NEG_INFINITY, f64::max)
        } else {
            extrema
                .iter()
                .map(|pivot| pivot.price)
                .fold(f64::INFINITY, f64::min)
        };
        let reaction = (reactions[0].price + reactions[1].price) / 2.0;
        let span = reactions[1]
            .occurrence_at_ms
            .saturating_sub(reactions[0].occurrence_at_ms);
        let elapsed = last_bar
            .close_time_ms
            .saturating_sub(reactions[0].occurrence_at_ms);
        let neckline = reactions[0].price
            + (reactions[1].price - reactions[0].price) * (elapsed as f64 / span.max(1) as f64);
        let height = if bearish {
            mean_extreme - reaction
        } else {
            reaction - mean_extreme
        };
        let formation = formation_pivots[4]
            .occurrence_at_ms
            .saturating_sub(formation_pivots[0].occurrence_at_ms);
        let interval = self.config.interval_ms.max(1);
        let valid = extrema
            .iter()
            .all(|pivot| pivot.price.is_finite() && pivot.price > 0.0)
            && reactions
                .iter()
                .all(|pivot| pivot.price.is_finite() && pivot.price > 0.0)
            && (extrema
                .iter()
                .map(|pivot| pivot.price)
                .fold(f64::NEG_INFINITY, f64::max)
                - extrema
                    .iter()
                    .map(|pivot| pivot.price)
                    .fold(f64::INFINITY, f64::min))
                <= atr * 0.25
            && height >= atr * 0.75
            && reactions[0]
                .occurrence_at_ms
                .abs_diff(reactions[1].occurrence_at_ms)
                >= interval.saturating_mul(2)
            && formation <= interval.saturating_mul(100)
            && if bearish {
                formation_pivots[0].price - prior.price >= atr * 0.75
            } else {
                prior.price - formation_pivots[0].price >= atr * 0.75
            };
        if !valid || span == 0 || !neckline.is_finite() || height <= 0.0 {
            return no_match();
        }
        let invalidated = if bearish {
            last_bar.high > extreme_edge
        } else {
            last_bar.low < extreme_edge
        };
        let confirmed = if bearish {
            last_bar.close < neckline
        } else {
            last_bar.close > neckline
        };
        let terminal = formation_pivots[4];
        let expiry = terminal
            .confirmed_at_ms
            .unwrap_or(terminal.detected_at_ms)
            .saturating_add(interval.saturating_mul(CLASSICAL_REVERSAL_EXPIRY_BARS));
        let expired = last_bar.close_time_ms > expiry;
        let direction = if invalidated || expired || !confirmed {
            None
        } else if bearish {
            Some(ReversalDirection::Bearish)
        } else {
            Some(ReversalDirection::Bullish)
        };
        let anchor = extrema
            .iter()
            .position(|pivot| pivot.price == extreme_edge)
            .map(|i| [1, 3, 5][i]);
        ClassicalReversalAssessment {
            detector_id,
            result: if invalidated || expired || !confirmed {
                ReversalResult::NoMatch
            } else {
                ReversalResult::Match
            },
            direction,
            observed_at_ms: Some(last_bar.close_time_ms),
            pivots: pivots
                .iter()
                .map(|pivot| (pivot.occurrence_at_ms, pivot.price))
                .collect(),
            pivot_detection_at_ms: pivots.iter().map(|pivot| pivot.detected_at_ms).collect(),
            pivot_confirmation_at_ms: pivots
                .iter()
                .map(|pivot| pivot.confirmed_at_ms.unwrap_or(pivot.detected_at_ms))
                .collect(),
            invalidation_anchor_index: anchor,
            invalidation_level: Some(extreme_edge),
            target_level: Some(if bearish {
                neckline - height
            } else {
                neckline + height
            }),
            occurred_at_ms: Some(prior.occurrence_at_ms),
            detected_at_ms: pivots.iter().map(|pivot| pivot.detected_at_ms).max(),
            confirmed_at_ms: (confirmed && !invalidated && !expired)
                .then_some(last_bar.close_time_ms),
            invalidated_at_ms: invalidated.then_some(last_bar.close_time_ms),
            expired_at_ms: expired.then_some(last_bar.close_time_ms),
            expiry_at_ms: Some(expiry),
            harmonic_geometry: None,
        }
    }

    fn current_classical_reversal_assessment(
        &self,
        detector_id: &'static str,
        head_and_shoulders: bool,
    ) -> ClassicalReversalAssessment {
        let unavailable = |status| {
            unavailable_classical_reversal(detector_id, status, self.status.observed_at_ms)
        };
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let swings: Vec<_> = self
            .swings
            .iter()
            .filter(|swing| !swing.developing && swing.confirmed_at_ms.is_some())
            .collect();
        let required = if head_and_shoulders { 6 } else { 4 };
        if swings.len() < required {
            return unavailable(Availability::WarmingUp);
        }
        let pattern_pivots = if head_and_shoulders { 5 } else { 4 };
        let pivots = &swings[swings.len() - pattern_pivots..];
        let prior_swing = head_and_shoulders.then(|| swings[swings.len() - pattern_pivots - 1]);
        let no_match = || ClassicalReversalAssessment {
            detector_id,
            result: ReversalResult::NoMatch,
            direction: None,
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: Vec::new(),
            pivot_detection_at_ms: Vec::new(),
            pivot_confirmation_at_ms: Vec::new(),
            invalidation_anchor_index: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: None,
            harmonic_geometry: None,
        };
        let Some(atr) = self.atr().filter(|atr| atr.is_finite() && *atr > 0.0) else {
            return unavailable(Availability::MissingRequiredData);
        };
        let bullish = match detector_id {
            CLASS_DOUBLE_DETECTOR_ID => {
                pivots[0].kind == SwingKind::High
                    && pivots[1].kind == SwingKind::Low
                    && pivots[2].kind == SwingKind::High
                    && pivots[3].kind == SwingKind::Low
            }
            _ => {
                pivots[0].kind == SwingKind::Low
                    && pivots[1].kind == SwingKind::High
                    && pivots[2].kind == SwingKind::Low
                    && pivots[3].kind == SwingKind::High
                    && pivots[4].kind == SwingKind::Low
            }
        };
        let bearish = match detector_id {
            CLASS_DOUBLE_DETECTOR_ID => {
                pivots[0].kind == SwingKind::Low
                    && pivots[1].kind == SwingKind::High
                    && pivots[2].kind == SwingKind::Low
                    && pivots[3].kind == SwingKind::High
            }
            _ => {
                pivots[0].kind == SwingKind::High
                    && pivots[1].kind == SwingKind::Low
                    && pivots[2].kind == SwingKind::High
                    && pivots[3].kind == SwingKind::Low
                    && pivots[4].kind == SwingKind::High
            }
        };
        if !bullish && !bearish {
            return no_match();
        }

        let (is_match, invalidation, target, terminal_index) = if detector_id
            == CLASS_DOUBLE_DETECTOR_ID
        {
            let (origin, first, reaction, second) = (pivots[0], pivots[1], pivots[2], pivots[3]);
            let height = if bearish {
                (first.price + second.price) / 2.0 - reaction.price
            } else {
                reaction.price - (first.price + second.price) / 2.0
            };
            let separation = first.occurrence_at_ms.abs_diff(second.occurrence_at_ms);
            let duration = origin.occurrence_at_ms.abs_diff(second.occurrence_at_ms);
            let valid = height >= atr * CLASS_DOUBLE_REACTION_ATR
                && (first.price - second.price).abs() <= atr * CLASS_DOUBLE_EQUALITY_ATR
                && (if bearish {
                    first.price - origin.price >= atr * CLASS_DOUBLE_REACTION_ATR
                } else {
                    origin.price - first.price >= atr * CLASS_DOUBLE_REACTION_ATR
                })
                && separation >= self.config.interval_ms.max(1).saturating_mul(2)
                && duration <= self.config.interval_ms.max(1).saturating_mul(100);
            let edge = if bearish {
                first.price.max(second.price)
            } else {
                first.price.min(second.price)
            };
            let invalidated = if bearish {
                last_bar.high > edge
            } else {
                last_bar.low < edge
            };
            let confirmed = if bearish {
                last_bar.close < reaction.price
            } else {
                last_bar.close > reaction.price
            };
            (
                valid,
                edge,
                if bearish {
                    reaction.price - height
                } else {
                    reaction.price + height
                },
                (invalidated, confirmed, second),
            )
        } else {
            let (left, neck_left, head, neck_right, right) =
                (pivots[0], pivots[1], pivots[2], pivots[3], pivots[4]);
            let (shoulder_delta, head_prominence, neckline_delta) = if bearish {
                (
                    (left.price - right.price).abs(),
                    head.price - left.price.max(right.price),
                    (neck_right.price - neck_left.price).abs(),
                )
            } else {
                (
                    (left.price - right.price).abs(),
                    left.price.min(right.price) - head.price,
                    (neck_right.price - neck_left.price).abs(),
                )
            };
            let valid = shoulder_delta <= atr * CLASS_HS_SHOULDER_ATR
                && head_prominence >= atr * CLASS_HS_HEAD_PROMINENCE_ATR
                && neckline_delta <= atr * CLASS_DOUBLE_REACTION_ATR
                && right.occurrence_at_ms.saturating_sub(left.occurrence_at_ms)
                    >= self.config.interval_ms.max(1).saturating_mul(4)
                && right.occurrence_at_ms.saturating_sub(left.occurrence_at_ms)
                    <= self.config.interval_ms.max(1).saturating_mul(100)
                && prior_swing.is_some_and(|prior| {
                    if bearish {
                        prior.kind == SwingKind::Low
                            && left.price - prior.price >= atr * CLASS_DOUBLE_REACTION_ATR
                    } else {
                        prior.kind == SwingKind::High
                            && prior.price - left.price >= atr * CLASS_DOUBLE_REACTION_ATR
                    }
                });
            let elapsed = last_bar
                .close_time_ms
                .saturating_sub(neck_left.occurrence_at_ms);
            let span = neck_right
                .occurrence_at_ms
                .saturating_sub(neck_left.occurrence_at_ms)
                .max(1);
            let projected_neck = neck_left.price
                + (neck_right.price - neck_left.price) * (elapsed as f64 / span as f64);
            let invalidated = if bearish {
                last_bar.high > head.price
            } else {
                last_bar.low < head.price
            };
            let confirmed = if bearish {
                last_bar.close < projected_neck
            } else {
                last_bar.close > projected_neck
            };
            let height = if bearish {
                head.price - projected_neck
            } else {
                projected_neck - head.price
            };
            (
                valid,
                head.price,
                if bearish {
                    projected_neck - height
                } else {
                    projected_neck + height
                },
                (invalidated, confirmed, right),
            )
        };
        if !is_match {
            return no_match();
        }
        let (invalidated, confirmed, terminal) = terminal_index;
        let period = self.config.interval_ms.max(1);
        let expiry = terminal
            .confirmed_at_ms
            .unwrap_or(terminal.detected_at_ms)
            .saturating_add(period.saturating_mul(CLASSICAL_REVERSAL_EXPIRY_BARS));
        let expired = last_bar.close_time_ms > expiry;
        let direction = if bullish {
            ReversalDirection::Bullish
        } else {
            ReversalDirection::Bearish
        };
        ClassicalReversalAssessment {
            detector_id,
            result: if invalidated || expired {
                ReversalResult::NoMatch
            } else {
                ReversalResult::Match
            },
            direction: (!invalidated && !expired).then_some(direction),
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: pivots
                .iter()
                .map(|pivot| (pivot.occurrence_at_ms, pivot.price))
                .collect(),
            pivot_detection_at_ms: pivots.iter().map(|pivot| pivot.detected_at_ms).collect(),
            pivot_confirmation_at_ms: pivots
                .iter()
                .map(|pivot| pivot.confirmed_at_ms.unwrap_or(pivot.detected_at_ms))
                .collect(),
            invalidation_anchor_index: Some(if head_and_shoulders {
                2
            } else if (bearish && pivots[3].price >= pivots[1].price)
                || (bullish && pivots[3].price <= pivots[1].price)
            {
                3
            } else {
                1
            }),
            invalidation_level: Some(invalidation),
            target_level: Some(target),
            occurred_at_ms: Some(terminal.occurrence_at_ms),
            detected_at_ms: Some(terminal.detected_at_ms),
            confirmed_at_ms: (confirmed && !invalidated && !expired)
                .then_some(last_bar.close_time_ms),
            invalidated_at_ms: invalidated.then_some(last_bar.close_time_ms),
            expired_at_ms: expired.then_some(last_bar.close_time_ms),
            expiry_at_ms: Some(expiry),
            harmonic_geometry: None,
        }
    }

    fn current_reversal_3drive_assessment(&self) -> Reversal3DriveAssessment {
        let unavailable = |status| Reversal3DriveAssessment {
            detector_id: REVERSAL_3DRIVE_DETECTOR_ID,
            result: ReversalResult::Unavailable(status),
            direction: None,
            observed_at_ms: self.status.observed_at_ms,
            pivots: [None; 5],
            point1: None,
            point2: None,
            point3: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            expiry_at_ms: None,
        };
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let swings: Vec<_> = self
            .swings
            .iter()
            .filter(|s| !s.developing && s.confirmed_at_ms.is_some())
            .collect();
        if swings.len() < 5 {
            return unavailable(Availability::WarmingUp);
        }
        let pivots = &swings[swings.len() - 5..];
        if pivots.windows(2).any(|w| w[0].kind == w[1].kind) {
            return Reversal3DriveAssessment {
                result: ReversalResult::NoMatch,
                direction: None,
                pivots: [None; 5],
                point1: None,
                point2: None,
                point3: None,
                invalidation_level: None,
                target_level: None,
                occurred_at_ms: None,
                detected_at_ms: None,
                confirmed_at_ms: None,
                expiry_at_ms: None,
                ..unavailable(self.status.availability)
            };
        }
        let bullish = pivots[0].kind == SwingKind::Low
            && [pivots[0].price, pivots[2].price, pivots[4].price]
                .windows(2)
                .all(|w| w[1] < w[0])
            && [pivots[1].price, pivots[3].price]
                .windows(2)
                .all(|w| w[1] < w[0]);
        let bearish = pivots[0].kind == SwingKind::High
            && [pivots[0].price, pivots[2].price, pivots[4].price]
                .windows(2)
                .all(|w| w[1] > w[0])
            && [pivots[1].price, pivots[3].price]
                .windows(2)
                .all(|w| w[1] > w[0]);
        if !bullish && !bearish {
            return Reversal3DriveAssessment {
                result: ReversalResult::NoMatch,
                direction: None,
                pivots: [None; 5],
                point1: None,
                point2: None,
                point3: None,
                invalidation_level: None,
                target_level: None,
                occurred_at_ms: None,
                detected_at_ms: None,
                confirmed_at_ms: None,
                expiry_at_ms: None,
                ..unavailable(self.status.availability)
            };
        }
        let direction = if bullish {
            ReversalDirection::Bullish
        } else {
            ReversalDirection::Bearish
        };
        let terminal = pivots[4].price;
        let invalidated = if bullish {
            last_bar.low < terminal
        } else {
            last_bar.high > terminal
        };
        let confirmed = if bullish {
            last_bar.close > pivots[3].price
        } else {
            last_bar.close < pivots[3].price
        };
        let period = self.config.interval_ms.max(1);
        let confirmed_at_ms = confirmed.then_some(last_bar.close_time_ms);
        let expiry_at_ms = pivots[4]
            .confirmed_at_ms
            .map(|t| t.saturating_add(period.saturating_mul(20)));
        let expired = expiry_at_ms.is_some_and(|t| last_bar.close_time_ms > t);
        Reversal3DriveAssessment {
            detector_id: REVERSAL_3DRIVE_DETECTOR_ID,
            result: if invalidated || expired {
                ReversalResult::NoMatch
            } else {
                ReversalResult::Match
            },
            direction: (!invalidated && !expired).then_some(direction),
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: std::array::from_fn(|i| Some((pivots[i].occurrence_at_ms, pivots[i].price))),
            point1: Some((pivots[0].occurrence_at_ms, pivots[0].price)),
            point2: Some((pivots[2].occurrence_at_ms, pivots[2].price)),
            point3: Some((pivots[4].occurrence_at_ms, pivots[4].price)),
            invalidation_level: Some(terminal),
            target_level: Some(pivots[3].price),
            occurred_at_ms: Some(pivots[4].occurrence_at_ms),
            detected_at_ms: Some(pivots[4].detected_at_ms),
            confirmed_at_ms,
            expiry_at_ms,
        }
    }

    /// Bounded REV-QM:v1 variant: five alternating confirmed pivots. For a
    /// bearish setup, HH/HL/HH/LL/LH is followed by a close strictly below the
    /// break low; bullish is the exact mirror. Geometry is descriptive only.
    fn current_reversal_qm_assessment(&self) -> Reversal3DriveAssessment {
        let unavailable = |status| unavailable_reversal_qm(status, self.status.observed_at_ms);
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let swings: Vec<_> = self
            .swings
            .iter()
            .filter(|s| !s.developing && s.confirmed_at_ms.is_some())
            .collect();
        if swings.len() < 5 {
            return unavailable(Availability::WarmingUp);
        }
        let pivots = &swings[swings.len() - 5..];
        let bearish = pivots.windows(2).all(|w| w[0].kind != w[1].kind)
            && pivots[0].kind == SwingKind::High
            && pivots[2].price > pivots[0].price
            && pivots[1].price > pivots[3].price
            && pivots[4].price < pivots[2].price
            && pivots[4].price > pivots[3].price;
        let bullish = pivots.windows(2).all(|w| w[0].kind != w[1].kind)
            && pivots[0].kind == SwingKind::Low
            && pivots[2].price < pivots[0].price
            && pivots[1].price < pivots[3].price
            && pivots[4].price > pivots[2].price
            && pivots[4].price < pivots[3].price;
        if !bullish && !bearish {
            return Reversal3DriveAssessment {
                detector_id: REVERSAL_QM_DETECTOR_ID,
                result: ReversalResult::NoMatch,
                ..unavailable(self.status.availability)
            };
        }
        let bullish = bullish;
        let direction = if bullish {
            ReversalDirection::Bullish
        } else {
            ReversalDirection::Bearish
        };
        let invalidation_level = pivots[4].price;
        let invalidated = if bullish {
            last_bar.low < invalidation_level
        } else {
            last_bar.high > invalidation_level
        };
        let confirmed = if bullish {
            last_bar.close > pivots[3].price
        } else {
            last_bar.close < pivots[3].price
        };
        let period = self.config.interval_ms.max(1);
        let expiry_at_ms = pivots[4]
            .confirmed_at_ms
            .map(|t| t.saturating_add(period.saturating_mul(20)));
        let expired = expiry_at_ms.is_some_and(|t| last_bar.close_time_ms > t);
        Reversal3DriveAssessment {
            detector_id: REVERSAL_QM_DETECTOR_ID,
            result: if invalidated || expired {
                ReversalResult::NoMatch
            } else {
                ReversalResult::Match
            },
            direction: (!invalidated && !expired).then_some(direction),
            observed_at_ms: self.status.last_closed_at_ms,
            pivots: std::array::from_fn(|i| Some((pivots[i].occurrence_at_ms, pivots[i].price))),
            point1: Some((pivots[0].occurrence_at_ms, pivots[0].price)),
            point2: Some((pivots[2].occurrence_at_ms, pivots[2].price)),
            point3: Some((pivots[4].occurrence_at_ms, pivots[4].price)),
            invalidation_level: Some(invalidation_level),
            target_level: Some(pivots[3].price),
            occurred_at_ms: Some(pivots[4].occurrence_at_ms),
            detected_at_ms: Some(pivots[4].detected_at_ms),
            confirmed_at_ms: confirmed.then_some(last_bar.close_time_ms),
            expiry_at_ms,
        }
    }

    fn current_reversal_123_assessment(&self) -> Reversal123Assessment {
        let unavailable = |status| Reversal123Assessment {
            detector_id: REVERSAL_123_DETECTOR_ID,
            result: ReversalResult::Unavailable(status),
            direction: None,
            observed_at_ms: self.status.observed_at_ms,
            point1: None,
            point2: None,
            point3: None,
            invalidation_level: None,
            target_level: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            expiry_at_ms: None,
        };
        let Some(last_bar) = self.bars.back().filter(|bar| bar.closed) else {
            return unavailable(if self.bars.is_empty() {
                self.status.availability
            } else {
                Availability::DevelopingOnly
            });
        };
        if self.status.availability != Availability::Available {
            return unavailable(self.status.availability);
        }
        let confirmed_swings: Vec<_> = self
            .swings
            .iter()
            .filter(|swing| !swing.developing && swing.confirmed_at_ms.is_some())
            .collect();
        if confirmed_swings.len() < 3 {
            return unavailable(Availability::WarmingUp);
        }
        let (p1, p2, p3) = (
            confirmed_swings[confirmed_swings.len() - 3],
            confirmed_swings[confirmed_swings.len() - 2],
            confirmed_swings[confirmed_swings.len() - 1],
        );
        if p1.kind != p3.kind || p1.kind == p2.kind {
            return unavailable(Availability::WarmingUp);
        }
        let (direction, trend_extreme, retracement, failed_continuation) = match p1.kind {
            SwingKind::Low
                if p1.class == SwingClass::LL
                    && p3.class == SwingClass::HL
                    && p3.price > p1.price =>
            {
                (ReversalDirection::Bullish, p1.price, p2.price, p3.price)
            }
            SwingKind::High
                if p1.class == SwingClass::HH
                    && p3.class == SwingClass::LH
                    && p3.price < p1.price =>
            {
                (ReversalDirection::Bearish, p1.price, p2.price, p3.price)
            }
            _ => {
                return Reversal123Assessment {
                    detector_id: REVERSAL_123_DETECTOR_ID,
                    result: ReversalResult::NoMatch,
                    direction: None,
                    observed_at_ms: self.status.observed_at_ms,
                    point1: None,
                    point2: None,
                    point3: None,
                    invalidation_level: None,
                    target_level: None,
                    occurred_at_ms: None,
                    detected_at_ms: None,
                    confirmed_at_ms: None,
                    expiry_at_ms: None,
                };
            }
        };
        let period = self.config.interval_ms.max(1);
        let expiry = p3
            .confirmed_at_ms
            .unwrap_or(p3.detected_at_ms)
            .saturating_add(period.saturating_mul(REVERSAL_123_EXPIRY_BARS));
        let invalidated = match direction {
            ReversalDirection::Bullish => last_bar.low <= trend_extreme,
            ReversalDirection::Bearish => last_bar.high >= trend_extreme,
        };
        let expired = last_bar.close_time_ms > expiry;
        let confirmed = !invalidated
            && !expired
            && match direction {
                ReversalDirection::Bullish => last_bar.close > retracement,
                ReversalDirection::Bearish => last_bar.close < retracement,
            };
        let opposing_target = confirmed_swings.iter().rev().find(|swing| {
            swing.kind
                == (if direction == ReversalDirection::Bullish {
                    SwingKind::High
                } else {
                    SwingKind::Low
                })
                && match direction {
                    ReversalDirection::Bullish => swing.price > retracement,
                    ReversalDirection::Bearish => swing.price < retracement,
                }
        });
        Reversal123Assessment {
            detector_id: REVERSAL_123_DETECTOR_ID,
            result: if confirmed {
                ReversalResult::Match
            } else {
                ReversalResult::NoMatch
            },
            direction: Some(direction),
            observed_at_ms: self.status.observed_at_ms,
            point1: Some((p1.occurrence_at_ms, p1.price)),
            point2: Some((p2.occurrence_at_ms, p2.price)),
            point3: Some((p3.occurrence_at_ms, failed_continuation)),
            invalidation_level: Some(trend_extreme),
            target_level: opposing_target.map(|swing| swing.price),
            occurred_at_ms: Some(p1.occurrence_at_ms),
            detected_at_ms: Some(p3.detected_at_ms),
            confirmed_at_ms: confirmed.then_some(last_bar.close_time_ms),
            expiry_at_ms: Some(expiry),
        }
    }

    fn current_swing_failure_assessments(&self) -> Vec<SwingFailureAssessment> {
        let mut assessment = SwingFailureAssessment {
            detector_id: SFP_DETECTOR_ID,
            result: ReversalResult::NoMatch,
            direction: None,
            observed_at_ms: self.status.observed_at_ms,
            level: None,
            sweep_extreme: None,
            target_level: None,
            atr_at_sweep: None,
            penetration_atr: None,
            occurred_at_ms: None,
            detected_at_ms: None,
            confirmed_at_ms: None,
            expiry_at_ms: None,
            confirmation_bars: None,
        };

        let latest = self.bars.back();
        let unavailable = match self.status.availability {
            Availability::Restarted
            | Availability::Gap
            | Availability::Stale
            | Availability::DevelopingOnly
            | Availability::OutOfOrder
            | Availability::InvalidInput => Some(self.status.availability),
            Availability::WarmingUp
                if self.bars.len() < self.config.pivot_left + self.config.pivot_right + 1 =>
            {
                Some(Availability::WarmingUp)
            }
            _ if latest.is_none() => Some(Availability::WarmingUp),
            _ if latest.is_some_and(|bar| !bar.closed) => Some(Availability::DevelopingOnly),
            _ => None,
        };
        if let Some(reason) = unavailable {
            assessment.result = ReversalResult::Unavailable(reason);
            return vec![assessment];
        }

        let bars: Vec<_> = self.bars.iter().copied().collect();
        for sweep in self.events.iter().rev().filter(|event| {
            matches!(
                event.kind,
                StructureEventKind::SweepHigh | StructureEventKind::SweepLow
            )
        }) {
            let Some(sweep_index) = bars
                .iter()
                .position(|bar| bar.open_time_ms == sweep.occurred_at_ms)
            else {
                continue;
            };
            let (kind, reclaim_kind, direction, extreme) = match sweep.kind {
                StructureEventKind::SweepHigh => (
                    SwingKind::High,
                    StructureEventKind::ReclaimHigh,
                    ReversalDirection::Bearish,
                    bars[sweep_index].high,
                ),
                StructureEventKind::SweepLow => (
                    SwingKind::Low,
                    StructureEventKind::ReclaimLow,
                    ReversalDirection::Bullish,
                    bars[sweep_index].low,
                ),
                _ => unreachable!(),
            };
            let confirmed_swing = self.swings.iter().any(|swing| {
                swing.kind == kind
                    && swing.price == sweep.level
                    && !swing.developing
                    && swing
                        .confirmed_at_ms
                        .is_some_and(|at| at <= sweep.occurred_at_ms)
                    && swing.occurrence_at_ms < sweep.occurred_at_ms
            });
            if !confirmed_swing {
                continue;
            }
            let atr = atr_of(&bars[..sweep_index]);
            let Some(atr) = atr.filter(|atr| atr.is_finite() && *atr > 0.0) else {
                continue;
            };
            let penetration = match kind {
                SwingKind::High => (extreme - sweep.level).max(0.0) / atr,
                SwingKind::Low => (sweep.level - extreme).max(0.0) / atr,
            };
            let reclaim = self.events.iter().rev().find(|event| {
                event.kind == reclaim_kind
                    && event.level == sweep.level
                    && event.occurred_at_ms >= sweep.occurred_at_ms
                    && event.detected_at_ms >= sweep.detected_at_ms
                    && event.occurred_at_ms
                        <= sweep.occurred_at_ms.saturating_add(
                            self.config.interval_ms.saturating_mul(SFP_RECLAIM_BARS),
                        )
                    && event.confirmed_at_ms.is_some()
            });
            let reclaim_index = reclaim.and_then(|event| {
                bars.iter()
                    .position(|bar| bar.open_time_ms == event.occurred_at_ms)
            });
            let confirmation_bars = reclaim_index
                .map(|index| index.saturating_sub(sweep_index).saturating_add(1) as u64);
            let confirmed_at = reclaim
                .filter(|_| confirmation_bars.is_some_and(|bars| bars <= SFP_RECLAIM_BARS))
                .and_then(|event| event.confirmed_at_ms);
            let sweep_expiry = sweep
                .occurred_at_ms
                .saturating_add(self.config.interval_ms.saturating_mul(SFP_RECLAIM_BARS));
            let expiry = confirmed_at.map_or(sweep_expiry, |at| {
                at.saturating_add(
                    self.config
                        .interval_ms
                        .saturating_mul(SFP_POST_CONFIRMATION_BARS),
                )
            });
            let invalidated_by_close = bars.iter().skip(sweep_index + 1).any(|bar| match kind {
                SwingKind::High => bar.close > extreme,
                SwingKind::Low => bar.close < extreme,
            });
            let matched = confirmed_at.is_some()
                && sfp_penetration_matches(penetration)
                && self.status.observed_at_ms.is_some_and(|at| at < expiry)
                && !invalidated_by_close;
            assessment.result = if matched {
                ReversalResult::Match
            } else {
                ReversalResult::NoMatch
            };
            assessment.direction = matched.then_some(direction);
            assessment.level = Some(sweep.level);
            assessment.sweep_extreme = Some(extreme);
            assessment.atr_at_sweep = Some(atr);
            assessment.target_level = if matched {
                bars.last().zip(self.status.observed_at_ms).and_then(
                    |(decision_bar, observed_at_ms)| {
                        nearest_opposing_swing_target(
                            self.swings.iter(),
                            direction,
                            decision_bar.close,
                            observed_at_ms,
                        )
                    },
                )
            } else {
                None
            };
            assessment.penetration_atr = Some(penetration);
            assessment.occurred_at_ms = Some(sweep.occurred_at_ms);
            assessment.detected_at_ms = Some(sweep.detected_at_ms);
            assessment.confirmed_at_ms = confirmed_at;
            assessment.expiry_at_ms = Some(expiry);
            assessment.confirmation_bars =
                confirmation_bars.map(|bars| bars.min(u8::MAX as u64) as u8);
            break;
        }
        vec![assessment]
    }

    fn current_continuation_assessments(&self) -> Vec<ContinuationAssessment> {
        let latest = self.bars.back().copied();
        let bars: Vec<_> = self.bars.iter().copied().collect();
        let developing_only = self.status.availability == Availability::DevelopingOnly
            || latest.is_some_and(|bar| !bar.closed);
        ALL_CONTINUATION_DETECTORS
            .iter()
            .map(|(detector_id, bars_required)| {
                let fakey = (*detector_id == FAKEY_DETECTOR_ID)
                    .then(|| fakey_assessment(&bars, self.config.interval_ms));
                let producer_episode = if !developing_only
                    && (*detector_id == FAKEY_DETECTOR_ID || *detector_id == "CONT-IB:v1")
                {
                    let candidate_index = if *detector_id == "CONT-IB:v1" {
                        bars.len().checked_sub(1).filter(|index| *index >= 2)
                    } else {
                        fakey.and_then(|assessment| assessment.breakout_index)
                    };
                    candidate_index.and_then(|breakout_index| {
                        // Membership is an episode-start event at breakout,
                        // not something reconstructed when FAKEY confirms later.
                        if breakout_index + 1 != bars.len() {
                            return None;
                        }
                        let parent = bars.get(breakout_index.checked_sub(2)?)?;
                        let inside = bars.get(breakout_index.checked_sub(1)?)?;
                        let breakout = bars.get(breakout_index)?;
                        let strict_one_sided_break = inside.high <= parent.high
                            && inside.low >= parent.low
                            && ((breakout.close > inside.high
                                && breakout.high > inside.high
                                && breakout.low >= inside.low)
                                || (breakout.close < inside.low
                                    && breakout.low < inside.low
                                    && breakout.high <= inside.high));
                        strict_one_sided_break
                            .then(|| {
                                inside_bar_episode(
                                    &self.source_lineage,
                                    bars.len().saturating_sub(self.source_lineage.len()),
                                    breakout_index - 2,
                                    breakout_index - 1,
                                    breakout_index,
                                    breakout.close_time_ms,
                                )
                            })
                            .flatten()
                    })
                } else {
                    None
                };
                let breakout_pullback = (*detector_id == BREAKOUT_PULLBACK_DETECTOR_ID)
                    .then(|| breakout_pullback_match(&bars))
                    .flatten();
                let h1h2_l1l2 = (*detector_id == H1H2_L1L2_DETECTOR_ID)
                    .then(|| h1h2_l1l2_match(&bars, &self.swings, self.config.interval_ms))
                    .flatten();
                let result = if latest.is_none() {
                    ContinuationResult::Unavailable(self.status.availability)
                } else if developing_only {
                    ContinuationResult::Unavailable(Availability::DevelopingOnly)
                } else if self.status.availability == Availability::Gap {
                    ContinuationResult::Unavailable(Availability::Gap)
                } else if self.status.availability == Availability::Stale {
                    ContinuationResult::Unavailable(Availability::Stale)
                } else if self.status.availability == Availability::InvalidInput
                    || self.status.availability == Availability::OutOfOrder
                {
                    ContinuationResult::Unavailable(self.status.availability)
                } else if *detector_id == H1H2_L1L2_DETECTOR_ID
                    && self.status.availability == Availability::WarmingUp
                {
                    ContinuationResult::Unavailable(Availability::WarmingUp)
                } else if self.bars.len() < *bars_required {
                    ContinuationResult::Unavailable(Availability::WarmingUp)
                } else if *detector_id == SQUEEZE_DETECTOR_ID
                    && !squeeze_required_data_available(&bars)
                {
                    ContinuationResult::Unavailable(Availability::MissingRequiredData)
                } else if *detector_id == BREAKOUT_PULLBACK_DETECTOR_ID {
                    if breakout_pullback.is_some() {
                        ContinuationResult::Match
                    } else {
                        ContinuationResult::NoMatch
                    }
                } else if *detector_id == FAKEY_DETECTOR_ID {
                    if fakey
                        .is_some_and(|assessment| assessment.lifecycle == FakeyLifecycle::Confirmed)
                    {
                        ContinuationResult::Match
                    } else {
                        ContinuationResult::NoMatch
                    }
                } else if *detector_id == H1H2_L1L2_DETECTOR_ID {
                    if h1h2_l1l2.is_some() {
                        ContinuationResult::Match
                    } else {
                        ContinuationResult::NoMatch
                    }
                } else if continuation_match(detector_id, &bars) {
                    ContinuationResult::Match
                } else {
                    ContinuationResult::NoMatch
                };
                let matched_geometry = (result == ContinuationResult::Match)
                    .then_some(breakout_pullback)
                    .flatten();
                let matched_h1h2 = (result == ContinuationResult::Match)
                    .then_some(h1h2_l1l2)
                    .flatten();
                let direction = if result == ContinuationResult::Match {
                    matched_geometry
                        .map(|matched| matched.direction)
                        .or_else(|| matched_h1h2.map(|matched| matched.direction))
                        .or_else(|| fakey.and_then(|matched| matched.direction))
                        .or_else(|| continuation_direction(detector_id, &bars))
                } else {
                    None
                };
                ContinuationAssessment {
                    detector_id,
                    result,
                    direction,
                    observed_at_ms: self.status.observed_at_ms,
                    bars_required: *bars_required,
                    boundary_level: matched_geometry
                        .map(|matched| matched.boundary_level)
                        .or_else(|| matched_h1h2.map(|matched| matched.boundary_level))
                        .or_else(|| fakey.and_then(|matched| matched.boundary_level)),
                    breakout_at_ms: matched_geometry
                        .map(|matched| matched.breakout_at_ms)
                        .or_else(|| matched_h1h2.map(|matched| matched.signal_at_ms))
                        .or_else(|| fakey.and_then(|matched| matched.breakout_at_ms))
                        .or_else(|| {
                            producer_episode
                                .as_ref()
                                .map(|episode| episode.created_at_ms)
                        }),
                    retest_at_ms: matched_geometry
                        .map(|matched| matched.retest_at_ms)
                        .or_else(|| fakey.and_then(|matched| matched.retest_at_ms)),
                    atr_at_breakout: matched_geometry.map(|matched| matched.atr_at_breakout),
                    retest_tolerance_atr: (*detector_id == BREAKOUT_PULLBACK_DETECTOR_ID)
                        .then_some(BREAKOUT_PULLBACK_RETEST_TOLERANCE_ATR)
                        .filter(|_| matched_geometry.is_some()),
                    expiry_at_ms: matched_geometry
                        .map(|matched| matched.expiry_at_ms)
                        .or_else(|| matched_h1h2.map(|matched| matched.expiry_at_ms))
                        .or_else(|| fakey.and_then(|matched| matched.expiry_at_ms)),
                    attempt_number: matched_h1h2.map(|matched| matched.attempt_number),
                    trend_swing_occurrence_at_ms: matched_h1h2
                        .map(|matched| matched.trend_swing_occurrence_at_ms),
                    trend_swing_confirmation_at_ms: matched_h1h2
                        .map(|matched| matched.trend_swing_confirmation_at_ms),
                    countertrend_close_at_ms: matched_h1h2
                        .map(|matched| matched.countertrend_close_at_ms),
                    lifecycle_state: fakey.map(|matched| matched.lifecycle),
                    producer_episode,
                }
            })
            .collect()
    }

    fn current_reversal_assessments(&self) -> Vec<CandleReversalAssessment> {
        let latest = self.bars.back().copied();
        let unavailable_without_bar = if latest.is_none() {
            self.status.availability
        } else {
            Availability::DevelopingOnly
        };
        let developing_only = self.status.availability == Availability::DevelopingOnly
            || latest.is_some_and(|bar| !bar.closed);
        REVERSAL_DETECTORS
            .iter()
            .map(|(detector_id, required)| {
                let result = if latest.is_none() {
                    ReversalResult::Unavailable(unavailable_without_bar)
                } else if developing_only {
                    ReversalResult::Unavailable(Availability::DevelopingOnly)
                } else if self.status.availability == Availability::Gap {
                    ReversalResult::Unavailable(Availability::Gap)
                } else if self.bars.len() < *required {
                    ReversalResult::Unavailable(Availability::WarmingUp)
                } else {
                    let bars: Vec<_> = self.bars.iter().rev().take(*required).copied().collect();
                    if reversal_match(detector_id, &bars) {
                        ReversalResult::Match
                    } else {
                        ReversalResult::NoMatch
                    }
                };
                CandleReversalAssessment {
                    detector_id,
                    result,
                    direction: if result == ReversalResult::Match {
                        let bars: Vec<_> =
                            self.bars.iter().rev().take(*required).copied().collect();
                        reversal_direction(detector_id, &bars)
                    } else {
                        None
                    },
                    observed_at_ms: self.status.observed_at_ms,
                    bars_required: *required,
                }
            })
            .collect()
    }

    fn record_snapshot(&mut self) {
        let previous = self.history.back();
        self.history.push_back(SharedStructureSnapshot {
            status: self.status.clone(),
            swings: share_unchanged(&self.swings, previous.map(|item| &item.swings)),
            zones: share_unchanged(&self.zones, previous.map(|item| &item.zones)),
            trendlines: share_unchanged(&self.trendlines, previous.map(|item| &item.trendlines)),
            channels: share_unchanged(&self.channels, previous.map(|item| &item.channels)),
            ranges: share_unchanged(&self.ranges, previous.map(|item| &item.ranges)),
            events: share_unchanged(&self.events, previous.map(|item| &item.events)),
            period_levels: share_unchanged(&self.periods, previous.map(|item| &item.period_levels)),
            candle_reversals: self.current_reversal_assessments(),
            continuations: self.current_continuation_assessments(),
            swing_failures: self.current_swing_failure_assessments(),
            reversal_123: self.current_reversal_123_assessment(),
            reversal_3drive: self.current_reversal_3drive_assessment(),
            reversal_qm: self.current_reversal_qm_assessment(),
            class_cup: self.current_class_cup_assessment(),
            classical_reversals: self.current_classical_reversal_assessments(),
        });
        while self.history.len() > self.config.max_bars {
            self.history.pop_front();
        }
    }

    fn confirm_pivots(&mut self) {
        let n = self.bars.len();
        let need = self.config.pivot_left + self.config.pivot_right + 1;
        if n < need {
            return;
        }
        let idx = n - 1 - self.config.pivot_right;
        let bars: Vec<_> = self.bars.iter().copied().collect();
        let pivot = bars[idx];
        let left = idx - self.config.pivot_left;
        let right = idx + self.config.pivot_right;
        let high = (left..=right).all(|i| i == idx || bars[i].high < pivot.high);
        let low = (left..=right).all(|i| i == idx || bars[i].low > pivot.low);
        let detection = bars[right].close_time_ms;
        if high {
            self.add_swing(SwingKind::High, pivot.high, pivot.close_time_ms, detection);
        }
        if low {
            self.add_swing(SwingKind::Low, pivot.low, pivot.close_time_ms, detection);
        }
    }

    fn add_swing(&mut self, kind: SwingKind, price: f64, occurrence: u64, detected: u64) {
        if self
            .swings
            .iter()
            .any(|s| !s.developing && s.kind == kind && s.occurrence_at_ms == occurrence)
        {
            return;
        }
        let previous = self
            .swings
            .iter()
            .rev()
            .find(|s| !s.developing && s.kind == kind && s.confirmed_at_ms.is_some());
        let atr = self.atr();
        let tolerance = atr.unwrap_or(price * 0.001) * self.config.equal_tolerance_atr;
        let class = if let Some(prev) = previous {
            if (price - prev.price).abs() <= tolerance {
                if kind == SwingKind::High {
                    SwingClass::EqualHigh
                } else {
                    SwingClass::EqualLow
                }
            } else {
                match (kind, price > prev.price) {
                    (SwingKind::High, true) => SwingClass::HH,
                    (SwingKind::High, false) => SwingClass::LH,
                    (SwingKind::Low, true) => SwingClass::HL,
                    (SwingKind::Low, false) => SwingClass::LL,
                }
            }
        } else {
            SwingClass::Unclassified
        };
        let swing = Swing {
            kind,
            class,
            price,
            occurrence_at_ms: occurrence,
            detected_at_ms: detected,
            confirmed_at_ms: Some(detected),
            invalidated_at_ms: None,
            developing: false,
        };
        self.add_zone(kind, price, occurrence, detected);
        self.swings.push_back(swing);
        while self.swings.len() > self.config.max_structures {
            self.swings.pop_front();
        }
        self.make_lines(kind, detected);
    }

    fn add_zone(&mut self, kind: SwingKind, price: f64, occurrence: u64, detected: u64) {
        let width =
            self.atr().unwrap_or(price * 0.001).max(f64::EPSILON) * self.config.zone_width_atr;
        let (lower, upper) = (price - width / 2.0, price + width / 2.0);
        if let Some(z) = self.zones.iter_mut().rev().find(|z| {
            z.kind
                == if kind == SwingKind::High {
                    ZoneKind::Resistance
                } else {
                    ZoneKind::Support
                }
                && z.lower <= upper
                && z.upper >= lower
                && z.lifecycle == Lifecycle::Active
        }) {
            z.lower = z.lower.min(lower);
            z.upper = z.upper.max(upper);
            z.interactions = z.interactions.saturating_add(1);
            z.last_interaction_at_ms = Some(detected);
            z.formation_at_ms = z.formation_at_ms.min(occurrence);
            return;
        }
        let zone = Zone {
            id: self.id(),
            kind: if kind == SwingKind::High {
                ZoneKind::Resistance
            } else {
                ZoneKind::Support
            },
            lower,
            upper,
            source_timeframe_ms: self.config.source_timeframe_ms,
            formation_at_ms: occurrence,
            first_observed_at_ms: detected,
            last_interaction_at_ms: None,
            interactions: 0,
            rejections: 0,
            penetrations: 0,
            breaks: 0,
            reclaims: 0,
            last_break_at_ms: None,
            last_reclaim_at_ms: None,
            volume_context: self.bars.back().map(|b| b.volume),
            flow_context: self.bars.back().and_then(|b| b.signed_flow),
            atr_width: self.atr().map(|a| width / a),
            age_ms: 0,
            relevance: 1.0,
            lifecycle: Lifecycle::Active,
        };
        self.zones.push_back(zone);
        self.trim_structures();
    }

    fn observe_bar(&mut self, prev: &Candle, bar: &Candle) {
        for swing in &mut self.swings {
            let breached = match swing.kind {
                SwingKind::High => bar.close > swing.price,
                SwingKind::Low => bar.close < swing.price,
            };
            if !swing.developing
                && swing.confirmed_at_ms.is_some()
                && swing.invalidated_at_ms.is_none()
                && breached
            {
                swing.invalidated_at_ms = Some(bar.close_time_ms);
            }
        }
        let close = bar.close;
        let mut breaks = Vec::new();
        let mut retests = Vec::new();
        for z in &mut self.zones {
            if bar.high >= z.lower && bar.low <= z.upper {
                z.interactions = z.interactions.saturating_add(1);
                z.last_interaction_at_ms = Some(bar.close_time_ms);
                z.volume_context = Some(bar.volume);
                z.flow_context = bar.signed_flow;
                if close >= z.lower && close <= z.upper {
                    z.penetrations = z.penetrations.saturating_add(1);
                } else {
                    z.rejections = z.rejections.saturating_add(1);
                }
            }
            if z.kind == ZoneKind::Resistance && close > z.upper && z.lifecycle != Lifecycle::Broken
            {
                z.breaks = z.breaks.saturating_add(1);
                z.last_break_at_ms = Some(bar.close_time_ms);
                z.lifecycle = Lifecycle::Broken;
                breaks.push((true, (z.lower + z.upper) / 2.0));
            }
            if z.kind == ZoneKind::Support && close < z.lower && z.lifecycle != Lifecycle::Broken {
                z.breaks = z.breaks.saturating_add(1);
                z.last_break_at_ms = Some(bar.close_time_ms);
                z.lifecycle = Lifecycle::Broken;
                breaks.push((false, (z.lower + z.upper) / 2.0));
            }
            if z.lifecycle == Lifecycle::Broken && z.lower <= close && close <= z.upper {
                z.reclaims = z.reclaims.saturating_add(1);
                z.last_reclaim_at_ms = Some(bar.close_time_ms);
                z.lifecycle = Lifecycle::Reclaimed;
            } else if z.lifecycle == Lifecycle::Broken && bar.high >= z.lower && bar.low <= z.upper
            {
                retests.push((z.lower + z.upper) / 2.0);
            }
        }
        let prior_high = self
            .swings
            .iter()
            .rev()
            .find(|s| {
                s.kind == SwingKind::High
                    && s.confirmed_at_ms.is_some()
                    && s.invalidated_at_ms.is_none()
            })
            .cloned();
        let prior_low = self
            .swings
            .iter()
            .rev()
            .find(|s| {
                s.kind == SwingKind::Low
                    && s.confirmed_at_ms.is_some()
                    && s.invalidated_at_ms.is_none()
            })
            .cloned();
        if let Some(s) = prior_high.filter(|s| prev.close <= s.price && bar.high > s.price) {
            if close <= s.price {
                self.push_event(
                    StructureEventKind::SweepHigh,
                    s.price,
                    bar.open_time_ms,
                    bar.close_time_ms,
                    Some(bar.close_time_ms),
                );
                self.pending_sweep = Some((SwingKind::High, s.price, bar.close_time_ms));
            } else {
                self.emit_break(s.price, true, bar);
            }
        }
        if let Some(s) = prior_low.filter(|s| prev.close >= s.price && bar.low < s.price) {
            if close >= s.price {
                self.push_event(
                    StructureEventKind::SweepLow,
                    s.price,
                    bar.open_time_ms,
                    bar.close_time_ms,
                    Some(bar.close_time_ms),
                );
                self.pending_sweep = Some((SwingKind::Low, s.price, bar.close_time_ms));
            } else {
                self.emit_break(s.price, false, bar);
            }
        }
        if let Some((kind, level, _)) = self.pending_sweep.take() {
            let reclaimed = (kind == SwingKind::High && close < level)
                || (kind == SwingKind::Low && close > level);
            if reclaimed {
                self.push_event(
                    if kind == SwingKind::High {
                        StructureEventKind::ReclaimHigh
                    } else {
                        StructureEventKind::ReclaimLow
                    },
                    level,
                    bar.open_time_ms,
                    bar.close_time_ms,
                    Some(bar.close_time_ms),
                );
            } else if (kind == SwingKind::High && close > level)
                || (kind == SwingKind::Low && close < level)
            {
                self.push_event(
                    if kind == SwingKind::High {
                        StructureEventKind::FailedBreakUp
                    } else {
                        StructureEventKind::FailedBreakDown
                    },
                    level,
                    bar.open_time_ms,
                    bar.close_time_ms,
                    Some(bar.close_time_ms),
                );
            }
        }
        for (up, level) in breaks {
            self.push_event(
                if up {
                    StructureEventKind::BosUp
                } else {
                    StructureEventKind::BosDown
                },
                level,
                bar.open_time_ms,
                bar.close_time_ms,
                Some(bar.close_time_ms),
            );
        }
        for level in retests {
            self.push_event(
                StructureEventKind::Retest,
                level,
                bar.open_time_ms,
                bar.close_time_ms,
                Some(bar.close_time_ms),
            );
        }
        self.update_range(bar);
    }

    fn emit_break(&mut self, level: f64, up: bool, bar: &Candle) {
        let reversal = (up && self.trend < 0) || (!up && self.trend > 0);
        self.push_event(
            match (up, reversal) {
                (true, true) => StructureEventKind::ChochUp,
                (false, true) => StructureEventKind::ChochDown,
                (true, false) => StructureEventKind::BosUp,
                (false, false) => StructureEventKind::BosDown,
            },
            level,
            bar.open_time_ms,
            bar.close_time_ms,
            Some(bar.close_time_ms),
        );
        self.trend = if up { 1 } else { -1 };
    }

    fn make_lines(&mut self, kind: SwingKind, at: u64) {
        let mut pivots = self
            .swings
            .iter()
            .filter(|s| s.kind == kind && s.confirmed_at_ms.is_some());
        let pivots: Vec<_> = pivots.collect();
        if pivots.len() >= 2 {
            let (a, b) = (pivots[pivots.len() - 2], pivots[pivots.len() - 1]);
            let line = Trendline {
                from: (a.occurrence_at_ms, a.price),
                to: (b.occurrence_at_ms, b.price),
                kind,
                confirmed_at_ms: at,
            };
            self.trendlines.push_back(line);
            while self.trendlines.len() > self.config.max_structures {
                self.trendlines.pop_front();
            }
        }
        let highs: Vec<_> = self
            .trendlines
            .iter()
            .rev()
            .filter(|l| l.kind == SwingKind::High)
            .take(1)
            .cloned()
            .collect();
        let lows: Vec<_> = self
            .trendlines
            .iter()
            .rev()
            .filter(|l| l.kind == SwingKind::Low)
            .take(1)
            .cloned()
            .collect();
        if let (Some(upper), Some(lower)) = (highs.first(), lows.first()) {
            self.channels.push_back(Channel {
                lower: lower.clone(),
                upper: upper.clone(),
                confirmed_at_ms: at,
            });
            while self.channels.len() > self.config.max_structures {
                self.channels.pop_front();
            }
        }
    }

    fn update_developing(&mut self, bar: &Candle) {
        if self.bars.is_empty() {
            if bar.high.is_finite() {
                self.swings.push_back(Swing {
                    kind: SwingKind::High,
                    class: SwingClass::Unclassified,
                    price: bar.high,
                    occurrence_at_ms: bar.close_time_ms,
                    detected_at_ms: bar.close_time_ms,
                    confirmed_at_ms: None,
                    invalidated_at_ms: None,
                    developing: true,
                });
            }
            if bar.low.is_finite() {
                self.swings.push_back(Swing {
                    kind: SwingKind::Low,
                    class: SwingClass::Unclassified,
                    price: bar.low,
                    occurrence_at_ms: bar.close_time_ms,
                    detected_at_ms: bar.close_time_ms,
                    confirmed_at_ms: None,
                    invalidated_at_ms: None,
                    developing: true,
                });
            }
            self.trim_structures();
            return;
        }
        let recent = self.bars.iter().rev().take(self.config.pivot_left + 1);
        let max = recent
            .clone()
            .map(|b| b.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let min = recent.map(|b| b.low).fold(f64::INFINITY, f64::min);
        self.swings.retain(|s| !s.developing);
        if bar.high >= max {
            self.swings.push_back(Swing {
                kind: SwingKind::High,
                class: SwingClass::Unclassified,
                price: bar.high,
                occurrence_at_ms: bar.close_time_ms,
                detected_at_ms: bar.close_time_ms,
                confirmed_at_ms: None,
                invalidated_at_ms: None,
                developing: true,
            });
        }
        if bar.low <= min {
            self.swings.push_back(Swing {
                kind: SwingKind::Low,
                class: SwingClass::Unclassified,
                price: bar.low,
                occurrence_at_ms: bar.close_time_ms,
                detected_at_ms: bar.close_time_ms,
                confirmed_at_ms: None,
                invalidated_at_ms: None,
                developing: true,
            });
        }
        self.trim_structures();
    }

    fn update_period_levels(&mut self, bar: Candle) {
        let day = 86_400_000;
        let week = 604_800_000;
        let session_offset = u64::from(self.config.session_start_utc_hour.min(23)) * 3_600_000;
        for (period, width, offset) in [
            (LevelPeriod::Session, day, session_offset),
            (LevelPeriod::Day, day, 0),
            (LevelPeriod::Week, week, 3 * day),
        ] {
            let start = if period == LevelPeriod::Week {
                (bar.open_time_ms.saturating_add(offset).div_euclid(width) * width)
                    .saturating_sub(offset)
            } else {
                bar.open_time_ms.saturating_sub(offset).div_euclid(width) * width + offset
            };
            if let Some(level) = self
                .periods
                .iter_mut()
                .rev()
                .find(|p| p.period == period && p.starts_at_ms == start)
            {
                level.high = level.high.max(bar.high);
                level.low = level.low.min(bar.low);
                level.observed_at_ms = bar.close_time_ms;
                level.closed = bar.closed;
            } else {
                self.periods.push_back(PeriodLevels {
                    period,
                    starts_at_ms: start,
                    observed_at_ms: bar.close_time_ms,
                    high: bar.high,
                    low: bar.low,
                    closed: bar.closed,
                });
            }
        }
        while self.periods.len() > self.config.max_structures * 3 {
            self.periods.pop_front();
        }
    }

    fn update_range(&mut self, bar: &Candle) {
        let window: Vec<_> = self.bars.iter().rev().take(20).collect();
        if window.len() < 5 {
            return;
        }
        let hi = window
            .iter()
            .map(|b| b.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let lo = window.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
        if let Some(r) = self.ranges.back_mut().filter(|r| {
            matches!(r.lifecycle, Lifecycle::Developing | Lifecycle::Active)
                && bar.close_time_ms.saturating_sub(r.through_ms)
                    <= self.config.interval_ms.saturating_mul(2)
        }) {
            r.lower = lo;
            r.upper = hi;
            r.through_ms = bar.close_time_ms;
            r.interactions = r.interactions.saturating_add(1);
            r.lifecycle = Lifecycle::Active;
        } else {
            self.ranges.push_back(PriceRange {
                lower: lo,
                upper: hi,
                from_ms: window.last().unwrap().open_time_ms,
                through_ms: bar.close_time_ms,
                interactions: 1,
                lifecycle: Lifecycle::Developing,
            });
        }
        while self.ranges.len() > self.config.max_structures {
            self.ranges.pop_front();
        }
    }

    fn refresh_status(&mut self, at: u64, closed: bool) {
        if !closed {
            self.status.availability = Availability::DevelopingOnly;
            return;
        }
        if self.bars.len() < self.config.pivot_left + self.config.pivot_right + 1 {
            self.status.availability = Availability::WarmingUp;
        } else {
            self.status.availability = Availability::Available;
        }
        if self
            .status
            .last_closed_at_ms
            .is_some_and(|t| at.saturating_sub(t) > self.config.stale_after_ms)
        {
            self.status.availability = Availability::Stale;
        }
    }
    fn atr(&self) -> Option<f64> {
        let bars: Vec<_> = self.bars.iter().rev().take(14).collect();
        if bars.is_empty() {
            return None;
        }
        Some(
            bars.iter()
                .map(|b| {
                    (b.high - b.low)
                        .max((b.high - b.close).abs())
                        .max((b.low - b.close).abs())
                })
                .sum::<f64>()
                / bars.len() as f64,
        )
    }
    fn push_event(
        &mut self,
        kind: StructureEventKind,
        level: f64,
        occurred: u64,
        detected: u64,
        confirmed: Option<u64>,
    ) {
        self.events.push_back(StructureEvent {
            kind,
            level,
            occurred_at_ms: occurred,
            detected_at_ms: detected,
            confirmed_at_ms: confirmed,
            invalidated_at_ms: None,
        });
        while self.events.len() > self.config.max_structures {
            self.events.pop_front();
        }
    }
    fn id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }
    fn trim_structures(&mut self) {
        while self.swings.len() > self.config.max_structures {
            self.swings.pop_front();
        }
        while self.zones.len() > self.config.max_structures {
            self.zones.pop_front();
        }
    }
}

fn valid(c: &Candle) -> bool {
    c.close_time_ms >= c.open_time_ms
        && [c.open, c.high, c.low, c.close, c.volume]
            .iter()
            .all(|v| v.is_finite())
        && c.low > 0.0
        && c.high >= c.low
        && c.high >= c.open.max(c.close)
        && c.low <= c.open.min(c.close)
        && c.volume >= 0.0
        && c.signed_flow.is_none_or(f64::is_finite)
}

fn atr_of(bars: &[Candle]) -> Option<f64> {
    let start = bars.len().saturating_sub(14);
    let sample = &bars[start..];
    if sample.is_empty() {
        return None;
    }
    let sum = sample
        .iter()
        .enumerate()
        .map(|(offset, bar)| {
            let previous_close = if start + offset == 0 {
                bar.close
            } else {
                bars[start + offset - 1].close
            };
            (bar.high - bar.low)
                .max((bar.high - previous_close).abs())
                .max((bar.low - previous_close).abs())
        })
        .sum::<f64>();
    Some(sum / sample.len() as f64)
}

fn nearest_opposing_swing_target<'a>(
    swings: impl Iterator<Item = &'a Swing>,
    direction: ReversalDirection,
    decision_close: f64,
    observed_at_ms: u64,
) -> Option<f64> {
    if !decision_close.is_finite() || decision_close <= 0.0 {
        return None;
    }
    swings
        .filter(|swing| {
            !swing.developing
                && swing.confirmed_at_ms.is_some_and(|at| at <= observed_at_ms)
                && swing
                    .invalidated_at_ms
                    .is_none_or(|invalidated| invalidated > observed_at_ms)
        })
        .filter(|swing| match direction {
            ReversalDirection::Bullish => {
                swing.kind == SwingKind::High && swing.price > decision_close
            }
            ReversalDirection::Bearish => {
                swing.kind == SwingKind::Low && swing.price < decision_close
            }
        })
        .min_by(|left, right| match direction {
            ReversalDirection::Bullish => left.price.total_cmp(&right.price),
            ReversalDirection::Bearish => right.price.total_cmp(&left.price),
        })
        .map(|swing| swing.price)
}

fn sfp_penetration_matches(penetration_atr: f64) -> bool {
    (SFP_MIN_PENETRATION_ATR..=SFP_MAX_PENETRATION_ATR).contains(&penetration_atr)
}

/// `bars` is newest-first and contains only closed, validated candles.
fn reversal_match(id: &str, bars: &[Candle]) -> bool {
    if bars.len() < 2 {
        return false;
    }
    let now = bars[0];
    let prev = bars[1];
    let now_dir = candle_direction(&now);
    let prev_dir = candle_direction(&prev);
    match id {
        "REV-2BAR:v1" => prev_dir != 0 && now_dir == -prev_dir,
        "REV-3BAR:v1" if bars.len() >= 3 => {
            let first = bars[2];
            let middle = bars[1];
            let first_dir = candle_direction(&first);
            let middle_range = middle.high - middle.low;
            let first_mid = (first.open + first.close) / 2.0;
            let middle_small =
                middle_range > 0.0 && (middle.close - middle.open).abs() <= middle_range * 0.35;
            (first_dir < 0 && middle_small && now_dir > 0 && now.close > first_mid)
                || (first_dir > 0 && middle_small && now_dir < 0 && now.close < first_mid)
        }
        "REV-PIN:v1" => {
            let range = now.high - now.low;
            let body = (now.close - now.open).abs();
            if range <= 0.0 || body <= f64::EPSILON || prev_dir == 0 {
                return false;
            }
            let upper_wick = now.high - now.open.max(now.close);
            let lower_wick = now.open.min(now.close) - now.low;
            (prev_dir < 0
                && lower_wick >= body * 2.0
                && upper_wick <= body
                && now.close >= now.low + range * 0.65)
                || (prev_dir > 0
                    && upper_wick >= body * 2.0
                    && lower_wick <= body
                    && now.close <= now.low + range * 0.35)
        }
        "REV-OUTSIDE:v1" => {
            now.high > prev.high
                && now.low < prev.low
                && ((now_dir > 0 && now.close > prev.close)
                    || (now_dir < 0 && now.close < prev.close))
        }
        "REV-TWEEZER:v1" => {
            let tolerance = (prev.high - prev.low).abs() * 0.05;
            let tolerance = tolerance.max(prev.close.abs() * 1e-8);
            (prev_dir < 0 && now_dir > 0 && (now.low - prev.low).abs() <= tolerance)
                || (prev_dir > 0 && now_dir < 0 && (now.high - prev.high).abs() <= tolerance)
        }
        "HYP-ENGULF:v1" => {
            prev_dir != 0
                && now_dir == -prev_dir
                && now.open.min(now.close) <= prev.open.min(prev.close)
                && now.open.max(now.close) >= prev.open.max(prev.close)
        }
        _ => false,
    }
}

fn reversal_direction(id: &str, bars: &[Candle]) -> Option<ReversalDirection> {
    let newest = bars.first()?;
    let direction = match id {
        "REV-3BAR:v1" => candle_direction(newest),
        _ => candle_direction(newest),
    };
    match direction {
        1 => Some(ReversalDirection::Bullish),
        -1 => Some(ReversalDirection::Bearish),
        _ => None,
    }
}

fn candle_direction(candle: &Candle) -> i8 {
    if candle.close > candle.open {
        1
    } else if candle.close < candle.open {
        -1
    } else {
        0
    }
}

/// `bars` is chronological, contains completed validated candles, and ends at the observation.
fn continuation_match(id: &str, bars: &[Candle]) -> bool {
    let Some(latest) = bars.last() else {
        return false;
    };
    match id {
        SQUEEZE_DETECTOR_ID => squeeze_match(bars),
        BREAKOUT_PULLBACK_DETECTOR_ID => breakout_pullback_match(bars).is_some(),
        "CONT-IB:v1" if bars.len() >= 3 => {
            let parent = bars[bars.len() - 3];
            let inside = bars[bars.len() - 2];
            inside.high <= parent.high
                && inside.low >= parent.low
                && (latest.close > inside.high || latest.close < inside.low)
        }
        "CONT-NR4:v1" => narrow_range_match(bars, 4),
        "NR7:v1" => narrow_range_match(bars, 7),
        _ => false,
    }
}

#[derive(Clone, Copy, Debug)]
struct FakeyAssessment {
    lifecycle: FakeyLifecycle,
    direction: Option<ContinuationDirection>,
    boundary_level: Option<f64>,
    breakout_at_ms: Option<u64>,
    retest_at_ms: Option<u64>,
    expiry_at_ms: Option<u64>,
    breakout_index: Option<usize>,
}

impl Default for FakeyAssessment {
    fn default() -> Self {
        Self {
            lifecycle: FakeyLifecycle::NoMatch,
            direction: None,
            boundary_level: None,
            breakout_at_ms: None,
            retest_at_ms: None,
            expiry_at_ms: None,
            breakout_index: None,
        }
    }
}

/// Find the oldest still-relevant false break so repeated snapshots retain one
/// source occurrence until it confirms, invalidates, or expires. IDs are
/// issued separately by the signal engine and are never derived from this
/// geometry or its timestamps.
fn fakey_assessment(bars: &[Candle], interval_ms: u64) -> FakeyAssessment {
    let Some(latest_index) = bars.len().checked_sub(1) else {
        return FakeyAssessment::default();
    };
    if interval_ms == 0 || latest_index < 2 {
        return FakeyAssessment::default();
    }
    let first_candidate = latest_index
        .saturating_sub(FAKEY_MAX_REENTRY_BARS + 1)
        .max(2);
    for breakout_index in first_candidate..=latest_index {
        let parent = bars[breakout_index - 2];
        let inside = bars[breakout_index - 1];
        let breakout = bars[breakout_index];
        if !parent.closed
            || !inside.closed
            || !breakout.closed
            || inside.high > parent.high
            || inside.low < parent.low
            || inside.high <= inside.low
        {
            continue;
        }
        let upper_breach = breakout.high > inside.high;
        let lower_breach = breakout.low < inside.low;
        let (breakout_side, boundary_level, failed_break_extreme, direction) =
            if breakout.close > inside.high && upper_breach && !lower_breach {
                (
                    1_i8,
                    inside.high,
                    breakout.high,
                    ContinuationDirection::Bearish,
                )
            } else if breakout.close < inside.low && lower_breach && !upper_breach {
                (
                    -1_i8,
                    inside.low,
                    breakout.low,
                    ContinuationDirection::Bullish,
                )
            } else {
                continue;
            };
        // `close_time_ms` is the final millisecond of its bar. One extra
        // millisecond keeps the fifth permitted re-entry close strictly
        // before expiry, while the sixth subsequent bar is expired.
        let expiry_at_ms = breakout
            .close_time_ms
            .saturating_add(interval_ms.saturating_mul(FAKEY_MAX_REENTRY_BARS as u64))
            .saturating_add(1);
        let mut lifecycle = FakeyLifecycle::Developing;
        let mut retest_at_ms = None;
        for (later_index, later) in bars.iter().enumerate().skip(breakout_index + 1) {
            let bar_age = later_index - breakout_index;
            if bar_age > FAKEY_MAX_REENTRY_BARS || later.close_time_ms > expiry_at_ms {
                lifecycle = FakeyLifecycle::Expired;
                break;
            }
            if (breakout_side > 0 && later.close > failed_break_extreme)
                || (breakout_side < 0 && later.close < failed_break_extreme)
            {
                lifecycle = FakeyLifecycle::Invalidated;
                break;
            }
            if later.close >= inside.low && later.close <= inside.high {
                lifecycle = FakeyLifecycle::Confirmed;
                retest_at_ms = Some(later.close_time_ms);
                break;
            }
        }
        if lifecycle == FakeyLifecycle::Developing
            && latest_index - breakout_index > FAKEY_MAX_REENTRY_BARS
        {
            lifecycle = FakeyLifecycle::Expired;
        }
        return FakeyAssessment {
            lifecycle,
            direction: (lifecycle == FakeyLifecycle::Confirmed).then_some(direction),
            boundary_level: Some(boundary_level),
            breakout_at_ms: Some(breakout.close_time_ms),
            retest_at_ms,
            expiry_at_ms: Some(expiry_at_ms),
            breakout_index: Some(breakout_index),
        };
    }
    FakeyAssessment::default()
}

fn inside_bar_episode(
    lineage: &VecDeque<CandleSourceLineage>,
    lineage_offset: usize,
    parent_index: usize,
    inside_index: usize,
    breakout_index: usize,
    created_at_ms: u64,
) -> Option<FakeyOpportunityEpisode> {
    let roles = [parent_index, inside_index, breakout_index];
    let mut records = Vec::new();
    let mut source_record_roles = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut producer = None;
    let mut epoch = None;
    let mut digest = Sha256::new();
    digest.update(b"insights.market_structure/inside-bar-attempt:v1\0");
    for (role, index) in ["parent", "inside", "breakout"].into_iter().zip(roles) {
        let source = lineage.get(index.checked_sub(lineage_offset)?)?;
        if !source.complete || source.records.is_empty() {
            return None;
        }
        digest.update((role.len() as u64).to_be_bytes());
        digest.update(role.as_bytes());
        digest.update((source.records.len() as u64).to_be_bytes());
        let mut role_records = Vec::with_capacity(source.records.len());
        for record in &source.records {
            if !record.is_valid() || !seen.insert(record) {
                return None;
            }
            if producer
                .as_ref()
                .is_some_and(|value| value != &record.producer_namespace)
                || epoch
                    .as_ref()
                    .is_some_and(|value| value != &record.source_epoch)
            {
                return None;
            }
            producer.get_or_insert_with(|| record.producer_namespace.clone());
            epoch.get_or_insert_with(|| record.source_epoch.clone());
            for component in [
                &record.producer_namespace,
                &record.source_epoch,
                &record.record_id,
            ] {
                digest.update((component.len() as u64).to_be_bytes());
                digest.update(component.as_bytes());
            }
            records.push(record.clone());
            role_records.push(record.clone());
        }
        source_record_roles.push(FakeyEpisodeSourceRole {
            role: role.to_owned(),
            records: role_records,
        });
    }
    if records.len() > crate::signals::LIVE_BAR_SOURCE_RECORD_LIMIT {
        return None;
    }
    let hex = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let root = format!("op1-{}", &hex[..32]);
    let occurrence = |detector: &str| {
        let hash = Sha256::digest(format!("{root}\0{detector}").as_bytes());
        format!(
            "op1-{}",
            hash.iter()
                .take(16)
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        )
    };
    Some(FakeyOpportunityEpisode {
        schema_version: 1,
        lifecycle_family: "inside_bar_breakout_attempt:v1".to_owned(),
        producer_namespace: producer?,
        source_epoch: epoch?,
        causal_episode_id: format!("inside-bar-attempt:v1:{hex}"),
        created_at_ms,
        source_records: records,
        source_record_roles,
        projection_occurrences: ["CONT-IB:v1", "CONT-FAKEY:v1"]
            .into_iter()
            .map(|detector| (detector.to_owned(), occurrence(detector)))
            .collect(),
    })
}

fn fakey_episode_is_valid(episode: &FakeyOpportunityEpisode) -> bool {
    if episode.schema_version != 1
        || episode.lifecycle_family != "inside_bar_breakout_attempt:v1"
        || episode.created_at_ms == 0
        || episode.producer_namespace.is_empty()
        || episode.source_epoch.is_empty()
        || episode.causal_episode_id.len() != "inside-bar-attempt:v1:".len() + 64
        || !(1..=crate::signals::LIVE_BAR_SOURCE_RECORD_LIMIT)
            .contains(&episode.source_records.len())
        || episode.source_record_roles.len() != 3
        || episode.projection_occurrences.len() != 2
    {
        return false;
    }
    let mut digest = Sha256::new();
    digest.update(b"insights.market_structure/inside-bar-attempt:v1\0");
    let expected_roles = ["parent", "inside", "breakout"];
    let mut records = Vec::new();
    for (role, expected_role) in episode.source_record_roles.iter().zip(expected_roles) {
        if role.role != expected_role || role.records.is_empty() {
            return false;
        }
        digest.update((role.role.len() as u64).to_be_bytes());
        digest.update(role.role.as_bytes());
        digest.update((role.records.len() as u64).to_be_bytes());
        for record in &role.records {
            if !record.is_valid()
                || record.producer_namespace != episode.producer_namespace
                || record.source_epoch != episode.source_epoch
                || records.contains(record)
            {
                return false;
            }
            for component in [
                &record.producer_namespace,
                &record.source_epoch,
                &record.record_id,
            ] {
                digest.update((component.len() as u64).to_be_bytes());
                digest.update(component.as_bytes());
            }
            records.push(record.clone());
        }
    }
    if records.len() > crate::signals::LIVE_BAR_SOURCE_RECORD_LIMIT
        || records != episode.source_records
    {
        return false;
    }
    let hex = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if episode.causal_episode_id != format!("inside-bar-attempt:v1:{hex}") {
        return false;
    }
    let root = format!("op1-{}", &hex[..32]);
    episode
        .projection_occurrences
        .iter()
        .all(|(detector, occurrence_id)| {
            matches!(detector.as_str(), "CONT-IB:v1" | "CONT-FAKEY:v1")
                && occurrence_id.len() == 36
                && occurrence_id.starts_with("op1-")
                && occurrence_id
                    == &format!(
                        "op1-{}",
                        Sha256::digest(format!("{root}\0{detector}").as_bytes())
                            .iter()
                            .take(16)
                            .map(|byte| format!("{byte:02x}"))
                            .collect::<String>()
                    )
        })
        && episode.projection_occurrences[0].0 != episode.projection_occurrences[1].0
        && episode.projection_occurrences[0].1 != episode.projection_occurrences[1].1
}

fn continuation_direction(id: &str, bars: &[Candle]) -> Option<ContinuationDirection> {
    let latest = bars.last()?;
    let direction = if id == SQUEEZE_DETECTOR_ID {
        squeeze_direction(bars)?
    } else if id == BREAKOUT_PULLBACK_DETECTOR_ID {
        return breakout_pullback_match(bars).map(|matched| matched.direction);
    } else if id == "CONT-IB:v1" {
        let inside = bars.get(bars.len().checked_sub(2)?)?;
        if latest.close > inside.high {
            1
        } else if latest.close < inside.low {
            -1
        } else {
            0
        }
    } else if id == "CONT-NR4:v1" || id == "NR7:v1" {
        // A narrow-range setup has no directional bias until a later boundary break.
        return None;
    } else {
        candle_direction(latest)
    };
    match direction {
        1 => Some(ContinuationDirection::Bullish),
        -1 => Some(ContinuationDirection::Bearish),
        _ => None,
    }
}

/// Match only after a closed 20-bar boundary breakout and a later closed retest
/// that holds the boundary. All geometry is derived from the causal breakout
/// window; a wick-only breach or acceptance back through the level is not a match.
fn breakout_pullback_match(bars: &[Candle]) -> Option<BreakoutPullbackMatch> {
    let latest_index = bars.len().checked_sub(1)?;
    if bars.len() < BREAKOUT_PULLBACK_BARS_REQUIRED {
        return None;
    }
    let first_breakout = latest_index
        .saturating_sub(BREAKOUT_PULLBACK_MAX_RETEST_BARS)
        .max(BREAKOUT_PULLBACK_LOOKBACK_BARS);
    for breakout_index in (first_breakout..latest_index).rev() {
        let retest_age = latest_index.saturating_sub(breakout_index);
        if !(1..=BREAKOUT_PULLBACK_MAX_RETEST_BARS).contains(&retest_age) {
            continue;
        }
        let prior_start = breakout_index.saturating_sub(BREAKOUT_PULLBACK_LOOKBACK_BARS);
        let prior = &bars[prior_start..breakout_index];
        if prior.len() != BREAKOUT_PULLBACK_LOOKBACK_BARS {
            continue;
        }
        let prior_high = prior
            .iter()
            .map(|bar| bar.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let prior_low = prior
            .iter()
            .map(|bar| bar.low)
            .fold(f64::INFINITY, f64::min);
        let atr_start = breakout_index.saturating_sub(14);
        if breakout_index.saturating_sub(atr_start) < 14 {
            continue;
        }
        let atr_at_breakout = (atr_start..breakout_index)
            .map(|index| true_range(bars, index))
            .sum::<f64>()
            / 14.0;
        if !atr_at_breakout.is_finite() || atr_at_breakout <= 0.0 {
            continue;
        }
        let breakout = bars[breakout_index];
        let clearance = atr_at_breakout * BREAKOUT_PULLBACK_CLEARANCE_ATR;
        let (direction, boundary_level) = if breakout.close > prior_high + clearance {
            (ContinuationDirection::Bullish, prior_high)
        } else if breakout.close < prior_low - clearance {
            (ContinuationDirection::Bearish, prior_low)
        } else {
            continue;
        };
        let invalidated_before_retest =
            bars[breakout_index + 1..latest_index]
                .iter()
                .any(|bar| match direction {
                    ContinuationDirection::Bullish => bar.close < boundary_level,
                    ContinuationDirection::Bearish => bar.close > boundary_level,
                });
        if invalidated_before_retest {
            continue;
        }
        let retest = bars[latest_index];
        let tolerance = atr_at_breakout * BREAKOUT_PULLBACK_RETEST_TOLERANCE_ATR;
        let retest_holds = match direction {
            ContinuationDirection::Bullish => {
                retest.low >= boundary_level - tolerance
                    && retest.low <= boundary_level + tolerance
                    && retest.close > boundary_level
                    && retest.close > retest.open
            }
            ContinuationDirection::Bearish => {
                retest.high <= boundary_level + tolerance
                    && retest.high >= boundary_level - tolerance
                    && retest.close < boundary_level
                    && retest.close < retest.open
            }
        };
        if !retest_holds {
            continue;
        }
        return Some(BreakoutPullbackMatch {
            direction,
            boundary_level,
            breakout_at_ms: breakout.close_time_ms,
            retest_at_ms: retest.close_time_ms,
            atr_at_breakout,
            expiry_at_ms: breakout.close_time_ms.saturating_add(
                (BREAKOUT_PULLBACK_MAX_RETEST_BARS as u64).saturating_mul(
                    breakout
                        .close_time_ms
                        .saturating_sub(breakout.open_time_ms)
                        .saturating_add(1),
                ),
            ),
        });
    }
    None
}

/// CONT-H1H2-L1L2:v1 consumes only the latest four confirmed alternating
/// swings. A bull sequence is Low/HL, High/HH, Low/HL, High/HH; the bear mirror
/// is High/LH, Low/LL, High/LH, Low/LL. Starting after the fourth swing's
/// confirmation bar, a countertrend-color closed candle arms an attempt. The
/// next trend-color closed candle whose close is strictly beyond the preceding
/// candle's high/low is H1/L1 (attempt 1). After that trigger, another
/// countertrend close is required before H2/L2 (attempt 2). Only the current
/// latest closed candle can match. The four swings and attempts are bounded
/// to 12 closed bars after the fourth swing confirmation.
fn h1h2_l1l2_match(
    bars: &[Candle],
    swings: &VecDeque<Swing>,
    interval_ms: u64,
) -> Option<H1H2L1L2Match> {
    let latest_index = bars.len().checked_sub(1)?;
    let signal = bars[latest_index];
    if !signal.closed || bars.len() < H1H2_L1L2_BARS_REQUIRED || latest_index == 0 {
        return None;
    }

    let confirmed = swings
        .iter()
        .filter(|swing| {
            !swing.developing
                && swing
                    .confirmed_at_ms
                    .is_some_and(|confirmed_at| confirmed_at < signal.open_time_ms)
                && swing.occurrence_at_ms < signal.open_time_ms
        })
        .collect::<Vec<_>>();
    let sequence = confirmed.get(confirmed.len().checked_sub(4)?..)?;
    if sequence.iter().any(|swing| {
        swing
            .invalidated_at_ms
            .is_some_and(|invalidated_at| invalidated_at <= signal.close_time_ms)
    }) {
        return None;
    }
    let classes = sequence
        .iter()
        .map(|swing| (swing.kind, swing.class))
        .collect::<Vec<_>>();
    let direction = if classes.as_slice()
        == &[
            (SwingKind::Low, SwingClass::HL),
            (SwingKind::High, SwingClass::HH),
            (SwingKind::Low, SwingClass::HL),
            (SwingKind::High, SwingClass::HH),
        ] {
        ContinuationDirection::Bullish
    } else if classes.as_slice()
        == &[
            (SwingKind::High, SwingClass::LH),
            (SwingKind::Low, SwingClass::LL),
            (SwingKind::High, SwingClass::LH),
            (SwingKind::Low, SwingClass::LL),
        ]
    {
        ContinuationDirection::Bearish
    } else {
        return None;
    };
    let swing_occurrences = sequence
        .iter()
        .map(|swing| swing.occurrence_at_ms)
        .collect::<Vec<_>>();
    let swing_confirmations = sequence
        .iter()
        .map(|swing| swing.confirmed_at_ms)
        .collect::<Option<Vec<_>>>()?;
    let latest_confirmation = *swing_confirmations.last()?;
    let confirmation_index = bars
        .iter()
        .position(|bar| bar.close_time_ms == latest_confirmation)?;
    if latest_index <= confirmation_index
        || latest_index - confirmation_index > H1H2_L1L2_RECENT_WINDOW_BARS
    {
        return None;
    }
    let expiry_at_ms = latest_confirmation
        .saturating_add(interval_ms.saturating_mul(H1H2_L1L2_RECENT_WINDOW_BARS as u64));
    if signal.close_time_ms > expiry_at_ms {
        return None;
    }

    let mut pullback_armed = false;
    let mut countertrend_close_at_ms = None;
    let mut attempts = 0_u8;
    let mut current_trigger = None;
    for index in confirmation_index.saturating_add(1)..=latest_index {
        let bar = bars[index];
        if !bar.closed {
            return None;
        }
        let countertrend_close = match direction {
            ContinuationDirection::Bullish => bar.close < bar.open,
            ContinuationDirection::Bearish => bar.close > bar.open,
        };
        if countertrend_close {
            pullback_armed = true;
            countertrend_close_at_ms = Some(bar.close_time_ms);
            continue;
        }
        if !pullback_armed || index == 0 {
            continue;
        }
        let previous = bars[index - 1];
        let boundary_level = match direction {
            ContinuationDirection::Bullish if bar.close > bar.open && bar.close > previous.high => {
                previous.high
            }
            ContinuationDirection::Bearish if bar.close < bar.open && bar.close < previous.low => {
                previous.low
            }
            _ => continue,
        };
        attempts = attempts.saturating_add(1);
        pullback_armed = false;
        if index == latest_index {
            current_trigger = Some((boundary_level, attempts));
        }
    }
    let (boundary_level, attempt_number) = current_trigger?;
    if !(1..=H1H2_L1L2_MAX_ATTEMPTS).contains(&attempt_number) {
        return None;
    }
    Some(H1H2L1L2Match {
        direction,
        boundary_level,
        signal_at_ms: signal.close_time_ms,
        attempt_number,
        trend_swing_occurrence_at_ms: swing_occurrences.try_into().ok()?,
        trend_swing_confirmation_at_ms: swing_confirmations.try_into().ok()?,
        countertrend_close_at_ms: countertrend_close_at_ms?,
        expiry_at_ms,
    })
}

fn true_range(bars: &[Candle], index: usize) -> f64 {
    let bar = bars[index];
    let previous_close = if index == 0 {
        bar.close
    } else {
        bars[index - 1].close
    };
    (bar.high - bar.low)
        .max((bar.high - previous_close).abs())
        .max((bar.low - previous_close).abs())
}

/// `bars` is chronological and contains only closed, validated candles.
fn squeeze_match(bars: &[Candle]) -> bool {
    if bars.len() < SQUEEZE_BARS_REQUIRED {
        return false;
    }
    let last = bars.len() - 1;
    // Twenty prior bars provide the breakout and volume baseline. The oldest
    // prior ATR14 true range also has its preceding close in this same window.
    let prior_start = last - 20;
    let prior_atr_start = last - 14;
    let prior_atr = (prior_atr_start..last)
        .map(|i| true_range(bars, i))
        .sum::<f64>()
        / 14.0;
    if !prior_atr.is_finite() || prior_atr <= 0.0 {
        return false;
    }

    let compression_start = last - 5;
    let compression: Vec<f64> = (compression_start..last)
        .map(|i| true_range(bars, i))
        .collect();
    if compression.windows(2).any(|pair| pair[1] >= pair[0])
        || !squeeze_compression_matches(compression.iter().sum::<f64>() / 5.0, prior_atr)
    {
        return false;
    }

    let previous = &bars[prior_start..last];
    let prior_high = previous
        .iter()
        .map(|bar| bar.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let prior_low = previous
        .iter()
        .map(|bar| bar.low)
        .fold(f64::INFINITY, f64::min);
    let Some(median_volume) = squeeze_median_volume(previous) else {
        return false;
    };
    let current = bars[last];
    let flow = match current.signed_flow {
        Some(flow) if flow.is_finite() => flow,
        _ => return false,
    };
    let breakout_direction = if current.close > prior_high {
        1
    } else if current.close < prior_low {
        -1
    } else {
        0
    };
    let flow_direction = if squeeze_flow_matches(flow, 1) {
        1
    } else if squeeze_flow_matches(flow, -1) {
        -1
    } else {
        0
    };
    breakout_direction != 0
        && breakout_direction == flow_direction
        && squeeze_expansion_matches(true_range(bars, last), prior_atr)
        && squeeze_volume_matches(current.volume, median_volume)
}

fn squeeze_compression_matches(mean_range: f64, prior_atr: f64) -> bool {
    prior_atr.is_finite() && prior_atr > 0.0 && mean_range / prior_atr <= 0.70
}

fn squeeze_expansion_matches(current_range: f64, prior_atr: f64) -> bool {
    prior_atr.is_finite() && prior_atr > 0.0 && current_range / prior_atr >= 1.50
}

fn squeeze_volume_matches(current_volume: f64, median_volume: f64) -> bool {
    current_volume.is_finite()
        && current_volume > 0.0
        && median_volume.is_finite()
        && median_volume > 0.0
        && current_volume >= 2.0 * median_volume
}

fn squeeze_median_volume(previous: &[Candle]) -> Option<f64> {
    if previous.len() != 20 {
        return None;
    }
    let mut volumes: Vec<f64> = previous.iter().map(|bar| bar.volume).collect();
    if volumes.iter().any(|volume| !volume.is_finite()) {
        return None;
    }
    volumes.sort_by(f64::total_cmp);
    let median = (volumes[9] + volumes[10]) / 2.0;
    (median.is_finite() && median > 0.0).then_some(median)
}

fn squeeze_required_data_available(bars: &[Candle]) -> bool {
    let Some(current) = bars.last() else {
        return false;
    };
    current.signed_flow.is_some_and(f64::is_finite)
        && current.volume.is_finite()
        && current.volume > 0.0
        && bars.len() >= SQUEEZE_BARS_REQUIRED
        && squeeze_median_volume(&bars[bars.len() - 21..bars.len() - 1]).is_some()
}

fn squeeze_flow_matches(flow: f64, direction: i8) -> bool {
    flow * direction as f64 >= 0.30
}

fn squeeze_direction(bars: &[Candle]) -> Option<i8> {
    let last = bars.len().checked_sub(1)?;
    let prior = &bars[last - 20..last];
    let current = bars[last];
    let prior_high = prior
        .iter()
        .map(|bar| bar.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let prior_low = prior
        .iter()
        .map(|bar| bar.low)
        .fold(f64::INFINITY, f64::min);
    let direction = if current.close > prior_high {
        1
    } else if current.close < prior_low {
        -1
    } else {
        return None;
    };
    (current.signed_flow? * direction as f64 >= 0.30).then_some(direction)
}

fn narrow_range_match(bars: &[Candle], preceding_bars: usize) -> bool {
    // Fourteen prior true ranges provide the causal contraction reference. The extra
    // oldest close is retained so every true range uses the preceding completed close.
    if bars.len() < 16 || !(4..=7).contains(&preceding_bars) {
        return false;
    }
    let last = bars.len() - 1;
    let range_at = |index: usize| {
        let bar = bars[index];
        let previous_close = bars[index - 1].close;
        (bar.high - bar.low)
            .max((bar.high - previous_close).abs())
            .max((bar.low - previous_close).abs())
    };
    let latest_range = range_at(last);
    let recent_start = last - preceding_bars;
    if (recent_start..last).any(|i| latest_range >= range_at(i)) {
        return false;
    }
    let reference_start = last - 14;
    let baseline = (reference_start..last).map(range_at).sum::<f64>() / 14.0;
    baseline.is_finite() && baseline > 0.0 && latest_range / baseline <= 0.8
}

#[cfg(test)]
mod tests {
    use super::*;
    fn c(i: u64, h: f64, l: f64, closed: bool) -> Candle {
        Candle {
            open_time_ms: i * 60_000,
            close_time_ms: (i + 1) * 60_000 - 1,
            open: (h + l) / 2.0,
            high: h,
            low: l,
            close: (h + l) / 2.0,
            volume: 10.0,
            signed_flow: Some(0.2),
            closed,
        }
    }
    fn model() -> MarketStructureModel {
        MarketStructureModel::new(Config {
            pivot_left: 1,
            pivot_right: 1,
            stale_after_ms: 120_000,
            ..Config::default()
        })
    }

    fn swing(kind: SwingKind, class: SwingClass, price: f64, at: u64) -> Swing {
        Swing {
            kind,
            class,
            price,
            occurrence_at_ms: at,
            detected_at_ms: at + 60_000,
            confirmed_at_ms: Some(at + 60_000),
            invalidated_at_ms: None,
            developing: false,
        }
    }

    fn reversal_123_model(bullish: bool, close: f64, bar_index: u64) -> MarketStructureModel {
        let mut model = model();
        model.status.availability = Availability::Available;
        model.status.observed_at_ms = Some(bar_index * 60_000);
        model.status.last_closed_at_ms = model.status.observed_at_ms;
        model.bars.push_back(candle_ohlc(
            bar_index,
            close,
            close + 1.0,
            close - 1.0,
            close,
            true,
        ));
        if bullish {
            model
                .swings
                .push_back(swing(SwingKind::High, SwingClass::LH, 110.0, 1));
            model
                .swings
                .push_back(swing(SwingKind::Low, SwingClass::LL, 90.0, 2));
            model
                .swings
                .push_back(swing(SwingKind::High, SwingClass::HH, 105.0, 3));
            model
                .swings
                .push_back(swing(SwingKind::Low, SwingClass::HL, 96.0, 5));
        } else {
            model
                .swings
                .push_back(swing(SwingKind::Low, SwingClass::HL, 90.0, 1));
            model
                .swings
                .push_back(swing(SwingKind::High, SwingClass::HH, 110.0, 2));
            model
                .swings
                .push_back(swing(SwingKind::Low, SwingClass::LL, 95.0, 3));
            model
                .swings
                .push_back(swing(SwingKind::High, SwingClass::LH, 104.0, 5));
        }
        model
    }

    #[test]
    fn rev_3drive_uses_confirmed_mirrored_pivots_and_expires_causally() {
        let m = reversal_3drive_fixture(true, 99.0, 94.0, 100.0, 359_999, true);
        let a = m.current_reversal_3drive_assessment();
        assert_eq!(a.detector_id, "REV-3DRIVE:v1");
        assert_eq!(a.result, ReversalResult::Match);
        assert_eq!(a.direction, Some(ReversalDirection::Bullish));
        assert_eq!(a.pivots.len(), 5);
        assert_eq!(a.point1, a.pivots[0]);
        assert_eq!(a.point2, a.pivots[2]);
        assert_eq!(a.point3, a.pivots[4]);
        assert_eq!(a.invalidation_level, Some(86.0));
        assert!(a.expiry_at_ms.is_some());
        assert_eq!(a.confirmed_at_ms, Some(359_999));
        let bearish = reversal_3drive_fixture(false, 101.0, 94.0, 106.0, 359_999, true)
            .current_reversal_3drive_assessment();
        assert_eq!(bearish.result, ReversalResult::Match);
        assert_eq!(bearish.direction, Some(ReversalDirection::Bearish));
        assert_eq!(bearish.confirmed_at_ms, Some(359_999));
    }

    fn reversal_3drive_fixture(
        bullish: bool,
        close: f64,
        low: f64,
        high: f64,
        close_time_ms: u64,
        closed: bool,
    ) -> MarketStructureModel {
        let mut m = model();
        m.status.availability = Availability::Available;
        m.status.observed_at_ms = Some(close_time_ms);
        m.status.last_closed_at_ms = Some(close_time_ms);
        let mut bar = candle_ohlc(5, close, high.max(close), low.min(close), close, closed);
        bar.close_time_ms = close_time_ms;
        m.bars.push_back(bar);
        let pivots = if bullish {
            [
                (SwingKind::Low, 90.0),
                (SwingKind::High, 100.0),
                (SwingKind::Low, 88.0),
                (SwingKind::High, 98.0),
                (SwingKind::Low, 86.0),
            ]
        } else {
            [
                (SwingKind::High, 110.0),
                (SwingKind::Low, 100.0),
                (SwingKind::High, 112.0),
                (SwingKind::Low, 102.0),
                (SwingKind::High, 114.0),
            ]
        };
        for (i, (kind, price)) in pivots.into_iter().enumerate() {
            m.swings.push_back(swing(
                kind,
                SwingClass::Unclassified,
                price,
                i as u64 * 60_000,
            ));
        }
        m
    }

    #[test]
    fn rev_3drive_requires_strict_confirmation_and_respects_terminal_boundaries() {
        let equal_confirmation = reversal_3drive_fixture(true, 98.0, 86.0, 99.0, 359_999, true)
            .current_reversal_3drive_assessment();
        assert_eq!(equal_confirmation.result, ReversalResult::Match);
        assert_eq!(
            equal_confirmation.direction,
            Some(ReversalDirection::Bullish)
        );
        assert_eq!(equal_confirmation.confirmed_at_ms, None);
        assert_eq!(equal_confirmation.point3, Some((240_000, 86.0)));

        let invalidated = reversal_3drive_fixture(true, 98.0, 85.99, 99.0, 359_999, true)
            .current_reversal_3drive_assessment();
        assert_eq!(invalidated.result, ReversalResult::NoMatch);
        assert_eq!(invalidated.direction, None);
        assert_eq!(invalidated.invalidation_level, Some(86.0));
    }

    #[test]
    fn rev_3drive_expires_after_bounded_window_and_requires_closed_input() {
        let expired = reversal_3drive_fixture(true, 99.0, 94.0, 100.0, 1_500_001, true)
            .current_reversal_3drive_assessment();
        assert_eq!(expired.result, ReversalResult::NoMatch);
        assert_eq!(expired.direction, None);
        assert_eq!(expired.expiry_at_ms, Some(1_500_000));

        let developing = reversal_3drive_fixture(true, 98.0, 94.0, 99.0, 359_999, false)
            .current_reversal_3drive_assessment();
        assert_eq!(
            developing.result,
            ReversalResult::Unavailable(Availability::DevelopingOnly)
        );
        assert_eq!(developing.direction, None);
        assert_eq!(developing.pivots, [None; 5]);
    }

    fn reversal_qm_fixture(
        bullish: bool,
        close: f64,
        low: f64,
        high: f64,
        close_time_ms: u64,
        closed: bool,
    ) -> MarketStructureModel {
        let mut m = model();
        m.status.availability = Availability::Available;
        m.status.observed_at_ms = Some(close_time_ms);
        m.status.last_closed_at_ms = Some(close_time_ms);
        let mut bar = candle_ohlc(5, close, high.max(close), low.min(close), close, closed);
        bar.close_time_ms = close_time_ms;
        m.bars.push_back(bar);
        let pivots = if bullish {
            [
                (SwingKind::Low, 90.0),
                (SwingKind::High, 100.0),
                (SwingKind::Low, 88.0),
                (SwingKind::High, 101.0),
                (SwingKind::Low, 92.0),
            ]
        } else {
            [
                (SwingKind::High, 110.0),
                (SwingKind::Low, 100.0),
                (SwingKind::High, 112.0),
                (SwingKind::Low, 99.0),
                (SwingKind::High, 108.0),
            ]
        };
        for (i, (kind, price)) in pivots.into_iter().enumerate() {
            m.swings.push_back(swing(
                kind,
                SwingClass::Unclassified,
                price,
                i as u64 * 60_000,
            ));
        }
        m
    }

    #[test]
    fn rev_qm_is_mirrored_causal_and_respects_confirmation_invalidation_expiry_and_replay() {
        let mut bearish = reversal_qm_fixture(false, 98.0, 97.0, 107.0, 359_999, true);
        bearish.record_snapshot();
        let assessment = bearish.current_reversal_qm_assessment();
        assert_eq!(assessment.detector_id, "REV-QM:v1");
        assert_eq!(assessment.result, ReversalResult::Match);
        assert_eq!(assessment.direction, Some(ReversalDirection::Bearish));
        assert_eq!(assessment.pivots.len(), 5);
        assert_eq!(assessment.confirmed_at_ms, Some(359_999));
        assert_eq!(bearish.snapshot_at(359_999).reversal_qm, assessment);

        let bullish = reversal_qm_fixture(true, 102.0, 93.0, 103.0, 359_999, true)
            .current_reversal_qm_assessment();
        assert_eq!(bullish.result, ReversalResult::Match);
        assert_eq!(bullish.direction, Some(ReversalDirection::Bullish));
        assert_eq!(bullish.confirmed_at_ms, Some(359_999));

        let boundary = reversal_qm_fixture(false, 99.0, 97.0, 107.0, 359_999, true)
            .current_reversal_qm_assessment();
        assert_eq!(boundary.result, ReversalResult::Match);
        assert_eq!(boundary.confirmed_at_ms, None);

        let invalidated = reversal_qm_fixture(false, 98.0, 97.0, 108.01, 359_999, true)
            .current_reversal_qm_assessment();
        assert_eq!(invalidated.result, ReversalResult::NoMatch);
        assert_eq!(invalidated.direction, None);

        let expired = reversal_qm_fixture(false, 98.0, 97.0, 107.0, 1_500_001, true)
            .current_reversal_qm_assessment();
        assert_eq!(expired.result, ReversalResult::NoMatch);
        assert_eq!(expired.expiry_at_ms, Some(1_500_000));

        let mut unavailable = reversal_qm_fixture(false, 98.0, 97.0, 107.0, 359_999, true);
        unavailable.status.availability = Availability::Gap;
        assert_eq!(
            unavailable.current_reversal_qm_assessment().result,
            ReversalResult::Unavailable(Availability::Gap)
        );
    }

    fn class_cup_fixture(
        close: f64,
        low: f64,
        high: f64,
        close_time_ms: u64,
    ) -> MarketStructureModel {
        let mut m = model();
        m.status.availability = Availability::Available;
        m.status.observed_at_ms = Some(close_time_ms);
        m.status.last_closed_at_ms = Some(close_time_ms);
        let mut bar = candle_ohlc(10, close, high.max(close), low.min(close), close, true);
        bar.close_time_ms = close_time_ms;
        m.bars.push_back(bar);
        for (i, (kind, price)) in [
            (SwingKind::Low, 80.0),
            (SwingKind::High, 100.0),
            (SwingKind::Low, 85.0),
            (SwingKind::High, 90.0),
            (SwingKind::Low, 80.0),
            (SwingKind::High, 92.0),
            (SwingKind::Low, 86.0),
            (SwingKind::High, 100.0),
            (SwingKind::Low, 92.0),
        ]
        .into_iter()
        .enumerate()
        {
            m.swings.push_back(swing(
                kind,
                SwingClass::Unclassified,
                price,
                i as u64 * 60_000,
            ));
        }
        m
    }

    fn harmonic_abcd_fixture(
        bullish: bool,
        close: f64,
        close_time_ms: u64,
    ) -> MarketStructureModel {
        let mut m = model();
        m.status.availability = Availability::Available;
        m.status.observed_at_ms = Some(close_time_ms);
        m.status.last_closed_at_ms = Some(close_time_ms);
        let mut bar = candle_ohlc(5, close, close + 1.0, close - 1.0, close, true);
        bar.open_time_ms = close_time_ms.saturating_sub(59_999);
        bar.close_time_ms = close_time_ms;
        m.bars.push_back(bar);
        let pivots = if bullish {
            [
                (SwingKind::High, 100.0),
                (SwingKind::Low, 90.0),
                (SwingKind::High, 95.0),
                (SwingKind::Low, 85.0),
            ]
        } else {
            [
                (SwingKind::Low, 90.0),
                (SwingKind::High, 100.0),
                (SwingKind::Low, 95.0),
                (SwingKind::High, 105.0),
            ]
        };
        for (index, (kind, price)) in pivots.into_iter().enumerate() {
            m.swings.push_back(swing(
                kind,
                SwingClass::Unclassified,
                price,
                index as u64 * 60_000,
            ));
        }
        m
    }

    #[test]
    fn class_cup_develops_from_causal_rounded_pivots_and_confirms_on_strict_rim_close() {
        let developing_model = class_cup_fixture(99.0, 94.0, 100.0, 659_999);
        let developing = developing_model.current_class_cup_assessment();
        assert_eq!(developing.detector_id, "CLASS-CUP:v1");
        assert_eq!(developing.lifecycle, ClassCupLifecycle::Developing);
        assert_eq!(developing.pivots.len(), 9);
        assert_eq!(developing.rim_level, Some(100.0));
        assert_eq!(developing.base_level, Some(80.0));
        assert_eq!(developing.invalidation_level, Some(92.0));
        assert_eq!(developing.target_level, Some(120.0));
        assert_eq!(developing.occurred_at_ms, Some(480_000));
        assert_eq!(developing.detected_at_ms, Some(540_000));
        assert_eq!(developing.confirmed_at_ms, None);
        assert_eq!(developing.pivot_detection_at_ms.len(), 9);
        assert_eq!(developing.pivot_confirmation_at_ms.len(), 9);
        assert!(
            developing
                .pivot_detection_at_ms
                .iter()
                .zip(developing.pivot_confirmation_at_ms.iter())
                .all(|(detected, confirmed)| (*detected)
                    .zip(*confirmed)
                    .is_some_and(|(d, c)| d <= c))
        );

        let equal_rim =
            class_cup_fixture(100.0, 94.0, 100.0, 659_999).current_class_cup_assessment();
        assert_eq!(equal_rim.lifecycle, ClassCupLifecycle::Developing);
        assert_eq!(equal_rim.confirmed_at_ms, None);

        let confirmed =
            class_cup_fixture(100.01, 94.0, 101.0, 659_999).current_class_cup_assessment();
        assert_eq!(confirmed.lifecycle, ClassCupLifecycle::Confirmed);
        assert_eq!(confirmed.confirmed_at_ms, Some(659_999));
    }

    #[test]
    fn class_cup_rejects_bad_shape_and_tracks_invalidation_expiry_and_replay() {
        let mut bad_advance = class_cup_fixture(99.0, 94.0, 100.0, 659_999);
        bad_advance.swings[0].price = 99.0;
        assert_eq!(
            bad_advance.current_class_cup_assessment().lifecycle,
            ClassCupLifecycle::NoMatch
        );

        let invalidated =
            class_cup_fixture(99.0, 91.99, 100.0, 659_999).current_class_cup_assessment();
        assert_eq!(invalidated.lifecycle, ClassCupLifecycle::Invalidated);
        assert_eq!(invalidated.invalidation_level, Some(92.0));
        assert_eq!(invalidated.invalidated_at_ms, Some(659_999));
        assert_eq!(invalidated.expired_at_ms, None);

        // Handle pivot confirmation is 540,000ms; expiry is exactly 30 intervals later.
        let boundary_expiry =
            class_cup_fixture(99.0, 94.0, 100.0, 2_340_000).current_class_cup_assessment();
        assert_eq!(boundary_expiry.lifecycle, ClassCupLifecycle::Developing);
        assert_eq!(boundary_expiry.expiry_at_ms, Some(2_340_000));
        let expired =
            class_cup_fixture(99.0, 94.0, 100.0, 2_340_001).current_class_cup_assessment();
        assert_eq!(expired.lifecycle, ClassCupLifecycle::Expired);
        assert_eq!(expired.expired_at_ms, Some(2_340_001));
        assert_eq!(expired.invalidated_at_ms, None);

        let mut replay = class_cup_fixture(99.0, 94.0, 100.0, 659_999);
        let expected = replay.current_class_cup_assessment();
        replay.record_snapshot();
        assert_eq!(replay.snapshot_at(659_999).class_cup, expected);
        assert_eq!(
            replay.snapshot_at(659_998).class_cup.lifecycle,
            ClassCupLifecycle::Unavailable(Availability::Restarted)
        );
        replay.status.observed_at_ms = Some(719_999);
        replay.status.last_closed_at_ms = Some(719_999);
        let latest = replay.bars.back_mut().unwrap();
        latest.close = 101.0;
        latest.high = 102.0;
        latest.close_time_ms = 719_999;
        replay.record_snapshot();
        assert_eq!(
            replay.snapshot_at(659_999).class_cup.lifecycle,
            ClassCupLifecycle::Developing
        );
        assert_eq!(
            replay.snapshot_at(719_999).class_cup.lifecycle,
            ClassCupLifecycle::Confirmed
        );
    }

    #[test]
    fn class_cup_is_unavailable_without_confirmed_swings_or_on_stale_source() {
        let mut warming = class_cup_fixture(99.0, 94.0, 100.0, 659_999);
        warming.swings.pop_back();
        assert_eq!(
            warming.current_class_cup_assessment().lifecycle,
            ClassCupLifecycle::Unavailable(Availability::WarmingUp)
        );

        let mut stale = class_cup_fixture(99.0, 94.0, 100.0, 659_999);
        stale.status.availability = Availability::Stale;
        assert_eq!(
            stale.current_class_cup_assessment().lifecycle,
            ClassCupLifecycle::Unavailable(Availability::Stale)
        );
    }

    #[test]
    fn harm_abcd_emits_causal_mirrored_ratios_and_completion_zone() {
        for (bullish, expected_direction) in [
            (true, ReversalDirection::Bullish),
            (false, ReversalDirection::Bearish),
        ] {
            let model = harmonic_abcd_fixture(bullish, if bullish { 85.0 } else { 105.0 }, 299_999);
            let assessment = model.current_harm_abcd_assessment();
            assert_eq!(assessment.detector_id, HARM_ABCD_DETECTOR_ID);
            assert_eq!(assessment.result, ReversalResult::Match);
            assert_eq!(assessment.direction, Some(expected_direction));
            assert_eq!(assessment.pivots.len(), 4);
            assert_eq!(
                assessment.pivot_detection_at_ms,
                vec![60_000, 120_000, 180_000, 240_000]
            );
            assert_eq!(
                assessment.pivot_confirmation_at_ms,
                vec![60_000, 120_000, 180_000, 240_000]
            );
            assert_eq!(assessment.occurred_at_ms, Some(0));
            assert_eq!(assessment.detected_at_ms, Some(240_000));
            assert_eq!(assessment.confirmed_at_ms, Some(299_999));
            assert!(
                assessment.confirmed_at_ms.unwrap()
                    > *assessment.pivot_confirmation_at_ms.iter().max().unwrap()
            );
            let geometry = assessment.harmonic_geometry.as_ref().unwrap();
            assert_eq!(geometry.measured_ratios.get("bc_ab"), Some(&0.5));
            assert_eq!(geometry.measured_ratios.get("cd_ab"), Some(&1.0));
            assert_eq!(geometry.measured_ratios.get("cd_bc"), Some(&2.0));
            assert_eq!(
                geometry.ratio_residuals.get("cd_ab_to_equal_leg"),
                Some(&0.0)
            );
            assert_eq!(
                geometry.ratio_residuals.get("cd_bc_to_reciprocal_bc_ab"),
                Some(&0.0)
            );
            assert_eq!(geometry.completion_zone_atr, Some(2.0));
            if bullish {
                assert_eq!(geometry.completion_zone_lower, Some(84.5));
                assert_eq!(geometry.completion_zone_upper, Some(85.5));
                assert_eq!(assessment.invalidation_level, Some(84.5));
                assert_eq!(assessment.target_level, Some(95.0));
            } else {
                assert_eq!(geometry.completion_zone_lower, Some(104.5));
                assert_eq!(geometry.completion_zone_upper, Some(105.5));
                assert_eq!(assessment.invalidation_level, Some(105.5));
                assert_eq!(assessment.target_level, Some(95.0));
            }
        }
    }

    #[test]
    fn harm_abcd_rejects_missing_or_malformed_pivots_and_tracks_lifecycle() {
        let mut missing = harmonic_abcd_fixture(true, 85.0, 299_999);
        missing.swings.back_mut().unwrap().confirmed_at_ms = None;
        assert_eq!(
            missing.current_harm_abcd_assessment().result,
            ReversalResult::Unavailable(Availability::WarmingUp)
        );

        let mut malformed = harmonic_abcd_fixture(true, 85.0, 299_999);
        malformed.swings.back_mut().unwrap().kind = SwingKind::High;
        assert_eq!(
            malformed.current_harm_abcd_assessment().result,
            ReversalResult::NoMatch
        );

        let mut outside_zone = harmonic_abcd_fixture(true, 85.0, 299_999);
        outside_zone.swings.back_mut().unwrap().price = 84.0;
        assert_eq!(
            outside_zone.current_harm_abcd_assessment().result,
            ReversalResult::NoMatch
        );

        let invalidated =
            harmonic_abcd_fixture(true, 84.49, 299_999).current_harm_abcd_assessment();
        assert_eq!(invalidated.result, ReversalResult::NoMatch);
        assert_eq!(invalidated.invalidated_at_ms, Some(299_999));
        assert_eq!(invalidated.expired_at_ms, None);

        let expired = harmonic_abcd_fixture(true, 85.0, 840_001).current_harm_abcd_assessment();
        assert_eq!(expired.result, ReversalResult::NoMatch);
        assert_eq!(expired.expired_at_ms, Some(840_001));
        assert_eq!(expired.expiry_at_ms, Some(840_000));
        assert_eq!(expired.invalidated_at_ms, None);
    }

    fn classical_reversal_fixture(
        detector_id: &'static str,
        bullish: bool,
        close: f64,
        low: f64,
        high: f64,
        close_time_ms: u64,
    ) -> MarketStructureModel {
        let mut m = model();
        m.status.availability = Availability::Available;
        m.status.observed_at_ms = Some(close_time_ms);
        m.status.last_closed_at_ms = Some(close_time_ms);
        let mut bar = candle_ohlc(5, close, high.max(close), low.min(close), close, true);
        bar.close_time_ms = close_time_ms;
        m.bars.push_back(bar);
        let pivots: Vec<(SwingKind, f64)> = match (detector_id, bullish) {
            (CLASS_DOUBLE_DETECTOR_ID, false) => vec![
                (SwingKind::Low, 85.0),
                (SwingKind::High, 100.0),
                (SwingKind::Low, 94.0),
                (SwingKind::High, 100.1),
            ],
            (CLASS_DOUBLE_DETECTOR_ID, true) => vec![
                (SwingKind::High, 115.0),
                (SwingKind::Low, 100.0),
                (SwingKind::High, 106.0),
                (SwingKind::Low, 99.9),
            ],
            (CLASS_HS_DETECTOR_ID, false) => vec![
                (SwingKind::Low, 80.0),
                (SwingKind::High, 110.0),
                (SwingKind::Low, 100.0),
                (SwingKind::High, 115.0),
                (SwingKind::Low, 99.0),
                (SwingKind::High, 110.0),
            ],
            (CLASS_HS_DETECTOR_ID, true) => vec![
                (SwingKind::High, 120.0),
                (SwingKind::Low, 90.0),
                (SwingKind::High, 100.0),
                (SwingKind::Low, 85.0),
                (SwingKind::High, 101.0),
                (SwingKind::Low, 90.0),
            ],
            (CLASS_TRIPLE_DETECTOR_ID, false) => vec![
                (SwingKind::Low, 70.0),
                (SwingKind::High, 100.0),
                (SwingKind::Low, 90.0),
                (SwingKind::High, 101.0),
                (SwingKind::Low, 91.0),
                (SwingKind::High, 100.5),
            ],
            (CLASS_TRIPLE_DETECTOR_ID, true) => vec![
                (SwingKind::High, 130.0),
                (SwingKind::Low, 100.0),
                (SwingKind::High, 110.0),
                (SwingKind::Low, 99.0),
                (SwingKind::High, 109.0),
                (SwingKind::Low, 100.5),
            ],
            _ => unreachable!(),
        };
        for (i, (kind, price)) in pivots.into_iter().enumerate() {
            m.swings.push_back(swing(
                kind,
                SwingClass::Unclassified,
                price,
                i as u64 * 60_000,
            ));
        }
        m
    }

    fn assess_classical_reversal(
        model: &MarketStructureModel,
        detector_id: &'static str,
    ) -> ClassicalReversalAssessment {
        model
            .current_classical_reversal_assessment(detector_id, detector_id == CLASS_HS_DETECTOR_ID)
    }

    #[test]
    fn class_double_has_mirrored_confirmed_geometry_and_strict_boundaries() {
        let mut top =
            classical_reversal_fixture(CLASS_DOUBLE_DETECTOR_ID, false, 93.0, 92.0, 96.0, 359_999);
        top.record_snapshot();
        let bearish = assess_classical_reversal(&top, CLASS_DOUBLE_DETECTOR_ID);
        assert_eq!(bearish.detector_id, "CLASS-DOUBLE:v1");
        assert_eq!(bearish.result, ReversalResult::Match);
        assert_eq!(bearish.direction, Some(ReversalDirection::Bearish));
        assert_eq!(bearish.pivots.len(), 4);
        assert_eq!(bearish.pivot_detection_at_ms.len(), 4);
        assert_eq!(bearish.pivot_confirmation_at_ms.len(), 4);
        assert_eq!(bearish.invalidation_level, Some(100.1));
        assert!(
            bearish
                .target_level
                .is_some_and(|target| (target - 87.95).abs() < 1e-9)
        );
        assert_eq!(bearish.confirmed_at_ms, Some(359_999));
        assert_eq!(top.snapshot_at(359_999).classical_reversals[0], bearish);

        let bullish_model = classical_reversal_fixture(
            CLASS_DOUBLE_DETECTOR_ID,
            true,
            107.0,
            102.0,
            108.0,
            359_999,
        );
        let bullish = assess_classical_reversal(&bullish_model, CLASS_DOUBLE_DETECTOR_ID);
        assert_eq!(bullish.result, ReversalResult::Match);
        assert_eq!(bullish.direction, Some(ReversalDirection::Bullish));
        assert_eq!(bullish.confirmed_at_ms, Some(359_999));

        let equal_neckline =
            classical_reversal_fixture(CLASS_DOUBLE_DETECTOR_ID, false, 94.0, 93.0, 98.0, 359_999);
        let boundary = assess_classical_reversal(&equal_neckline, CLASS_DOUBLE_DETECTOR_ID);
        assert_eq!(boundary.result, ReversalResult::Match);
        assert_eq!(boundary.confirmed_at_ms, None);

        let invalidated = classical_reversal_fixture(
            CLASS_DOUBLE_DETECTOR_ID,
            false,
            98.0,
            96.0,
            100.11,
            359_999,
        );
        let terminal = assess_classical_reversal(&invalidated, CLASS_DOUBLE_DETECTOR_ID);
        assert_eq!(terminal.result, ReversalResult::NoMatch);
        assert_eq!(terminal.invalidated_at_ms, Some(359_999));

        let mut unequal_peaks =
            classical_reversal_fixture(CLASS_DOUBLE_DETECTOR_ID, false, 96.0, 95.0, 99.0, 359_999);
        unequal_peaks.swings[3].price = 104.0;
        assert_eq!(
            assess_classical_reversal(&unequal_peaks, CLASS_DOUBLE_DETECTOR_ID).result,
            ReversalResult::NoMatch
        );

        let expired = classical_reversal_fixture(
            CLASS_DOUBLE_DETECTOR_ID,
            false,
            96.0,
            95.0,
            99.0,
            1_440_001,
        );
        let terminal = assess_classical_reversal(&expired, CLASS_DOUBLE_DETECTOR_ID);
        assert_eq!(terminal.result, ReversalResult::NoMatch);
        assert_eq!(terminal.expiry_at_ms, Some(1_440_000));
        assert_eq!(terminal.expired_at_ms, Some(1_440_001));
    }

    #[test]
    fn class_hs_has_mirrored_neckline_confirmation_and_geometry_boundaries() {
        let mut bearish_model =
            classical_reversal_fixture(CLASS_HS_DETECTOR_ID, false, 95.0, 94.0, 100.0, 419_999);
        bearish_model.record_snapshot();
        let bearish = assess_classical_reversal(&bearish_model, CLASS_HS_DETECTOR_ID);
        assert_eq!(bearish.detector_id, "CLASS-HS:v1");
        assert_eq!(bearish.result, ReversalResult::Match);
        assert_eq!(bearish.direction, Some(ReversalDirection::Bearish));
        assert_eq!(bearish.pivots.len(), 5);
        assert_eq!(bearish.invalidation_level, Some(115.0));
        assert_eq!(bearish.confirmed_at_ms, Some(419_999));
        assert_eq!(
            bearish_model.snapshot_at(419_999).classical_reversals[1],
            bearish
        );

        let bullish_model =
            classical_reversal_fixture(CLASS_HS_DETECTOR_ID, true, 105.0, 102.0, 107.0, 419_999);
        let bullish = assess_classical_reversal(&bullish_model, CLASS_HS_DETECTOR_ID);
        assert_eq!(bullish.result, ReversalResult::Match);
        assert_eq!(bullish.direction, Some(ReversalDirection::Bullish));

        // Strict neckline confirmation: equal close remains developing.
        let equal_neckline =
            classical_reversal_fixture(CLASS_HS_DETECTOR_ID, false, 97.5, 96.0, 99.0, 420_000);
        let boundary = assess_classical_reversal(&equal_neckline, CLASS_HS_DETECTOR_ID);
        assert_eq!(boundary.result, ReversalResult::Match);
        assert_eq!(boundary.confirmed_at_ms, None);

        let invalidated =
            classical_reversal_fixture(CLASS_HS_DETECTOR_ID, false, 115.0, 113.5, 115.01, 419_999);
        let terminal = assess_classical_reversal(&invalidated, CLASS_HS_DETECTOR_ID);
        assert_eq!(terminal.result, ReversalResult::NoMatch);
        assert_eq!(
            terminal.invalidated_at_ms,
            Some(419_999),
            "assessment: {terminal:?}"
        );

        let mut wrong_geometry =
            classical_reversal_fixture(CLASS_HS_DETECTOR_ID, false, 95.0, 94.0, 100.0, 419_999);
        wrong_geometry.swings[2].price = 109.0;
        assert_eq!(
            assess_classical_reversal(&wrong_geometry, CLASS_HS_DETECTOR_ID).result,
            ReversalResult::NoMatch
        );

        let expiry_boundary =
            classical_reversal_fixture(CLASS_HS_DETECTOR_ID, false, 95.0, 94.0, 100.0, 1_560_000);
        assert_eq!(
            assess_classical_reversal(&expiry_boundary, CLASS_HS_DETECTOR_ID).result,
            ReversalResult::Match
        );
        let expired =
            classical_reversal_fixture(CLASS_HS_DETECTOR_ID, false, 95.0, 94.0, 100.0, 1_560_001);
        let terminal = assess_classical_reversal(&expired, CLASS_HS_DETECTOR_ID);
        assert_eq!(terminal.result, ReversalResult::NoMatch);
        assert_eq!(terminal.expired_at_ms, Some(1_560_001));
    }

    #[test]
    fn class_triple_is_mirrored_causal_bounded_and_restart_replayable() {
        let mut top =
            classical_reversal_fixture(CLASS_TRIPLE_DETECTOR_ID, false, 89.0, 88.0, 94.0, 419_999);
        top.record_snapshot();
        let bearish = top.current_class_triple_assessment();
        assert_eq!(bearish.detector_id, "CLASS-TRIPLE:v1");
        assert_eq!(bearish.result, ReversalResult::Match);
        assert_eq!(bearish.direction, Some(ReversalDirection::Bearish));
        assert_eq!(bearish.pivots.len(), 6);
        assert_eq!(bearish.occurred_at_ms, Some(0));
        assert_eq!(bearish.invalidation_anchor_index, Some(3));
        assert_eq!(bearish.invalidation_level, Some(101.0));
        assert!(bearish.target_level.is_some_and(|target| target < 90.0));
        assert_eq!(bearish.confirmed_at_ms, Some(419_999));
        assert_eq!(top.snapshot_at(419_999).classical_reversals[2], bearish);

        let bottom = classical_reversal_fixture(
            CLASS_TRIPLE_DETECTOR_ID,
            true,
            111.0,
            106.0,
            112.0,
            419_999,
        );
        let bullish = bottom.current_class_triple_assessment();
        assert_eq!(bullish.result, ReversalResult::Match);
        assert_eq!(bullish.direction, Some(ReversalDirection::Bullish));
        assert_eq!(bullish.invalidation_anchor_index, Some(3));
        assert_eq!(bullish.invalidation_level, Some(99.0));
        assert!(bullish.target_level.is_some_and(|target| target > 110.0));

        let equal_neckline =
            classical_reversal_fixture(CLASS_TRIPLE_DETECTOR_ID, false, 92.5, 91.0, 95.0, 420_000);
        assert_eq!(
            equal_neckline
                .current_class_triple_assessment()
                .confirmed_at_ms,
            None
        );

        let mut too_short =
            classical_reversal_fixture(CLASS_TRIPLE_DETECTOR_ID, false, 89.0, 88.0, 94.0, 419_999);
        too_short.swings[4].occurrence_at_ms = 181_000;
        assert_eq!(
            too_short.current_class_triple_assessment().result,
            ReversalResult::NoMatch
        );
        let mut unequal_extreme =
            classical_reversal_fixture(CLASS_TRIPLE_DETECTOR_ID, false, 89.0, 88.0, 94.0, 419_999);
        unequal_extreme.swings[5].price = 103.0;
        assert_eq!(
            unequal_extreme.current_class_triple_assessment().result,
            ReversalResult::NoMatch
        );
        let invalidated = classical_reversal_fixture(
            CLASS_TRIPLE_DETECTOR_ID,
            false,
            100.0,
            95.0,
            101.01,
            419_999,
        )
        .current_class_triple_assessment();
        assert_eq!(invalidated.result, ReversalResult::NoMatch);
        assert_eq!(invalidated.invalidated_at_ms, Some(419_999));

        let mut future_pivot =
            classical_reversal_fixture(CLASS_TRIPLE_DETECTOR_ID, false, 89.0, 88.0, 94.0, 359_999);
        assert_eq!(
            future_pivot.current_class_triple_assessment().result,
            ReversalResult::Unavailable(Availability::WarmingUp)
        );

        let mut stale =
            classical_reversal_fixture(CLASS_TRIPLE_DETECTOR_ID, false, 89.0, 88.0, 94.0, 419_999);
        stale.status.availability = Availability::Stale;
        assert_eq!(
            stale.current_class_triple_assessment().result,
            ReversalResult::Unavailable(Availability::Stale)
        );
        let mut gapped =
            classical_reversal_fixture(CLASS_TRIPLE_DETECTOR_ID, false, 89.0, 88.0, 94.0, 419_999);
        gapped.status.availability = Availability::Gap;
        assert_eq!(
            gapped.current_class_triple_assessment().result,
            ReversalResult::Unavailable(Availability::Gap)
        );

        let mut gap = classical_reversal_fixture(
            CLASS_TRIPLE_DETECTOR_ID,
            false,
            89.0,
            88.0,
            94.0,
            6_619_999,
        );
        gap.swings[5].occurrence_at_ms = 6_200_000;
        gap.swings[5].detected_at_ms = 6_260_000;
        gap.swings[5].confirmed_at_ms = Some(6_260_000);
        assert_eq!(
            gap.current_class_triple_assessment().result,
            ReversalResult::NoMatch
        );

        let expired = classical_reversal_fixture(
            CLASS_TRIPLE_DETECTOR_ID,
            false,
            89.0,
            88.0,
            94.0,
            1_560_001,
        )
        .current_class_triple_assessment();
        let expiry_boundary = classical_reversal_fixture(
            CLASS_TRIPLE_DETECTOR_ID,
            false,
            89.0,
            88.0,
            94.0,
            1_560_000,
        )
        .current_class_triple_assessment();
        assert_eq!(expiry_boundary.expiry_at_ms, Some(1_560_000));
        assert_eq!(expiry_boundary.expired_at_ms, None);
        assert_eq!(expired.result, ReversalResult::NoMatch);
        assert_eq!(expired.expired_at_ms, Some(1_560_001));

        let mut replay = top;
        replay.record_snapshot();
        assert_eq!(replay.snapshot_at(419_999).classical_reversals[2], bearish);
        assert_eq!(
            replay.snapshot_at(419_998).classical_reversals[2].result,
            ReversalResult::Unavailable(Availability::Restarted)
        );
    }

    fn classical_triangle_fixture(
        detector_id: &'static str,
        observed_at_ms: u64,
        close: f64,
    ) -> MarketStructureModel {
        let mut model = model();
        model.status.availability = Availability::Available;
        model.status.observed_at_ms = Some(observed_at_ms);
        model.status.last_closed_at_ms = Some(observed_at_ms);
        for i in 0..10 {
            model
                .bars
                .push_back(candle_ohlc(i, close, close + 1.0, close - 1.0, close, true));
        }
        let (upper_end, lower_end) = match detector_id {
            CLASS_ASCENDING_TRIANGLE_DETECTOR_ID => (110.0, 98.0),
            CLASS_DESCENDING_TRIANGLE_DETECTOR_ID => (107.0, 95.0),
            CLASS_SYMMETRIC_TRIANGLE_DETECTOR_ID => (108.0, 97.0),
            CLASS_RISING_WEDGE_DETECTOR_ID => (112.0, 99.0),
            CLASS_FALLING_WEDGE_DETECTOR_ID => (105.5, 93.0),
            _ => panic!("unsupported converging-pattern fixture ID: {detector_id}"),
        };
        let pivots = [
            (SwingKind::High, 120_000, 110.0),
            (SwingKind::Low, 240_000, 95.0),
            (SwingKind::High, 360_000, upper_end),
            (SwingKind::Low, 480_000, lower_end),
        ];
        for (kind, at, price) in pivots {
            model
                .swings
                .push_back(swing(kind, SwingClass::Unclassified, price, at));
        }
        model.trendlines.push_back(Trendline {
            from: (120_000, 110.0),
            to: (360_000, upper_end),
            kind: SwingKind::High,
            confirmed_at_ms: 420_000,
        });
        model.trendlines.push_back(Trendline {
            from: (240_000, 95.0),
            to: (480_000, lower_end),
            kind: SwingKind::Low,
            confirmed_at_ms: 540_000,
        });
        model
    }

    fn append_triangle_bar(model: &mut MarketStructureModel, at_ms: u64, close: f64) {
        model.bars.push_back(Candle {
            open_time_ms: at_ms.saturating_sub(59_999),
            close_time_ms: at_ms,
            open: close,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume: 1.0,
            signed_flow: None,
            closed: true,
        });
        model.status.availability = Availability::Available;
        model.status.observed_at_ms = Some(at_ms);
        model.status.last_closed_at_ms = Some(at_ms);
    }

    fn triangle_assessment(
        model: &MarketStructureModel,
        detector_id: &'static str,
    ) -> ClassicalReversalAssessment {
        model
            .current_classical_reversal_assessments()
            .into_iter()
            .find(|assessment| assessment.detector_id == detector_id)
            .expect("the versioned triangle assessment is always present")
    }

    fn classical_channel_fixture(
        rising: bool,
        observed_at_ms: u64,
        close: f64,
    ) -> MarketStructureModel {
        let mut model = model();
        model.status.availability = Availability::Available;
        model.status.observed_at_ms = Some(observed_at_ms);
        model.status.last_closed_at_ms = Some(observed_at_ms);
        for i in 0..8 {
            model
                .bars
                .push_back(candle_ohlc(i, 100.0, 101.0, 99.0, 100.0, true));
        }
        model.bars.push_back(Candle {
            open_time_ms: observed_at_ms.saturating_sub(59_999),
            close_time_ms: observed_at_ms,
            open: close,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume: 1.0,
            signed_flow: None,
            closed: true,
        });
        let (highs, lows) = if rising {
            (
                [(120_000, 110.0), (360_000, 112.0)],
                [(240_000, 100.0), (480_000, 102.0)],
            )
        } else {
            (
                [(120_000, 112.0), (360_000, 110.0)],
                [(240_000, 102.0), (480_000, 100.0)],
            )
        };
        for (at, price) in highs {
            model
                .swings
                .push_back(swing(SwingKind::High, SwingClass::Unclassified, price, at));
        }
        for (at, price) in lows {
            model
                .swings
                .push_back(swing(SwingKind::Low, SwingClass::Unclassified, price, at));
        }
        let (upper, lower) = if rising {
            (112.0, 102.0)
        } else {
            (110.0, 100.0)
        };
        model.channels.push_back(Channel {
            upper: Trendline {
                from: (120_000, if rising { 110.0 } else { 112.0 }),
                to: (360_000, upper),
                kind: SwingKind::High,
                confirmed_at_ms: 540_000,
            },
            lower: Trendline {
                from: (240_000, if rising { 100.0 } else { 102.0 }),
                to: (480_000, lower),
                kind: SwingKind::Low,
                confirmed_at_ms: 540_000,
            },
            confirmed_at_ms: 540_000,
        });
        model
    }

    #[test]
    fn class_channel_reuses_confirmed_lines_and_enforces_parallel_boundary_lifecycle() {
        let rising = classical_channel_fixture(true, 599_999, 108.0);
        let assessed = rising.current_class_channel_assessment();
        assert_eq!(assessed.detector_id, "CLASS-CHANNEL:v1");
        assert_eq!(assessed.result, ReversalResult::Match);
        assert_eq!(assessed.direction, Some(ReversalDirection::Bullish));
        assert_eq!(assessed.pivots.len(), 4);
        assert_eq!(assessed.pivot_detection_at_ms.len(), 4);
        assert_eq!(assessed.pivot_confirmation_at_ms.len(), 4);
        assert_eq!(assessed.confirmed_at_ms, Some(540_000));
        assert_eq!(assessed.expiry_at_ms, Some(1_740_000));

        let falling = classical_channel_fixture(false, 599_999, 104.0);
        let assessed = falling.current_class_channel_assessment();
        assert_eq!(assessed.result, ReversalResult::Match);
        assert_eq!(assessed.direction, Some(ReversalDirection::Bearish));

        // A close exactly on the projected edge is not a strict invalidation.
        let upper_edge = 110.0 + (2.0 / 240_000.0) * 479_999.0;
        let edge_model = classical_channel_fixture(true, 599_999, upper_edge);
        assert_eq!(
            edge_model
                .current_class_channel_assessment()
                .invalidated_at_ms,
            None
        );
        let outside = classical_channel_fixture(true, 599_999, upper_edge + 0.01);
        let invalidated = outside.current_class_channel_assessment();
        assert_eq!(invalidated.result, ReversalResult::NoMatch);
        assert_eq!(invalidated.invalidated_at_ms, Some(599_999));

        let expiry_edge = classical_channel_fixture(true, 1_740_000, 119.0);
        assert_eq!(
            expiry_edge.current_class_channel_assessment().result,
            ReversalResult::Match
        );
        let expired = classical_channel_fixture(true, 1_740_001, 119.0);
        assert_eq!(
            expired.current_class_channel_assessment().expired_at_ms,
            Some(1_740_001)
        );

        let mut non_parallel = rising;
        non_parallel.channels.back_mut().unwrap().upper.to.1 = 114.0;
        assert_eq!(
            non_parallel.current_class_channel_assessment().result,
            ReversalResult::NoMatch
        );
    }

    fn classical_rectangle_fixture(
        closes: &[f64],
        last_close_at_ms: Option<u64>,
    ) -> MarketStructureModel {
        let mut model = model();
        model.status.availability = Availability::Available;
        let base_bars = 17usize;
        for i in 0..base_bars {
            model
                .bars
                .push_back(candle_ohlc(i as u64, 100.0, 101.0, 99.0, 100.0, true));
        }
        for (offset, close) in closes.iter().copied().enumerate() {
            let index = base_bars as u64 + offset as u64;
            let mut bar = candle_ohlc(index, 100.0, close.max(101.0), close.min(99.0), close, true);
            if last_close_at_ms.is_some() && offset + 1 == closes.len() {
                bar.close_time_ms = last_close_at_ms.unwrap();
            }
            model.bars.push_back(bar);
        }
        let last_closed_at_ms = model.bars.back().unwrap().close_time_ms;
        model.status.observed_at_ms = Some(last_closed_at_ms);
        model.status.last_closed_at_ms = Some(last_closed_at_ms);
        for (kind, price, at) in [
            (SwingKind::High, 110.0, 119_999),
            (SwingKind::Low, 100.0, 359_999),
            (SwingKind::High, 110.0, 719_999),
            (SwingKind::Low, 100.0, 959_999),
        ] {
            model
                .swings
                .push_back(swing(kind, SwingClass::Unclassified, price, at));
        }
        model.channels.push_back(Channel {
            upper: Trendline {
                from: (119_999, 110.0),
                to: (719_999, 110.0),
                kind: SwingKind::High,
                confirmed_at_ms: 1_019_999,
            },
            lower: Trendline {
                from: (359_999, 100.0),
                to: (959_999, 100.0),
                kind: SwingKind::Low,
                confirmed_at_ms: 1_019_999,
            },
            confirmed_at_ms: 1_019_999,
        });
        model
    }

    #[test]
    fn class_rectangle_requires_separated_interactions_and_projects_mirrored_breakout_lifecycle() {
        let developing = classical_rectangle_fixture(&[], None);
        let forming = developing.current_class_rectangle_assessment();
        assert_eq!(forming.result, ReversalResult::Match);
        assert_eq!(
            forming.direction, None,
            "a developing range has no directional bias"
        );
        assert_eq!(
            forming.pivots,
            vec![
                (119_999, 110.0),
                (359_999, 100.0),
                (719_999, 110.0),
                (959_999, 100.0),
            ]
        );
        assert_eq!(forming.confirmed_at_ms, None);
        assert_eq!(forming.expiry_at_ms, Some(2_219_999));

        let boundary =
            classical_rectangle_fixture(&[110.0], None).current_class_rectangle_assessment();
        assert_eq!(boundary.result, ReversalResult::Match);
        assert_eq!(
            boundary.direction, None,
            "a close on the edge is not a strict breakout"
        );

        let bullish =
            classical_rectangle_fixture(&[111.0], None).current_class_rectangle_assessment();
        assert_eq!(bullish.result, ReversalResult::Match);
        assert_eq!(bullish.direction, Some(ReversalDirection::Bullish));
        assert_eq!(bullish.confirmed_at_ms, Some(1_079_999));
        assert_eq!(bullish.invalidation_level, Some(100.0));
        assert_eq!(bullish.invalidation_anchor_index, Some(3));
        assert_eq!(bullish.target_level, Some(120.0));

        let bearish =
            classical_rectangle_fixture(&[99.0], None).current_class_rectangle_assessment();
        assert_eq!(bearish.result, ReversalResult::Match);
        assert_eq!(bearish.direction, Some(ReversalDirection::Bearish));
        assert_eq!(bearish.target_level, Some(90.0));

        let reclaimed =
            classical_rectangle_fixture(&[111.0, 100.0], None).current_class_rectangle_assessment();
        assert_eq!(reclaimed.result, ReversalResult::NoMatch);
        assert_eq!(reclaimed.invalidated_at_ms, Some(1_139_999));

        let at_expiry = classical_rectangle_fixture(&[100.0], Some(2_219_999))
            .current_class_rectangle_assessment();
        assert_eq!(at_expiry.result, ReversalResult::Match);
        assert_eq!(at_expiry.expired_at_ms, None);
        let after_expiry = classical_rectangle_fixture(&[100.0], Some(2_220_000))
            .current_class_rectangle_assessment();
        assert_eq!(after_expiry.result, ReversalResult::NoMatch);
        assert_eq!(after_expiry.expired_at_ms, Some(2_220_000));

        let mut unclosed = classical_rectangle_fixture(&[], None);
        unclosed.bars.back_mut().unwrap().closed = false;
        assert_eq!(
            unclosed.current_class_rectangle_assessment().result,
            ReversalResult::Unavailable(Availability::DevelopingOnly)
        );

        let mut too_narrow = classical_rectangle_fixture(&[], None);
        too_narrow.channels.back_mut().unwrap().upper.from.1 = 100.5;
        too_narrow.channels.back_mut().unwrap().upper.to.1 = 100.5;
        for swing in too_narrow
            .swings
            .iter_mut()
            .filter(|swing| swing.kind == SwingKind::High)
        {
            swing.price = 100.5;
        }
        assert_eq!(
            too_narrow.current_class_rectangle_assessment().result,
            ReversalResult::NoMatch,
            "ranges below the minimum ATR width are rejected"
        );

        let mut unavailable = classical_rectangle_fixture(&[], None);
        unavailable.status.availability = Availability::Stale;
        assert_eq!(
            unavailable.current_class_rectangle_assessment().result,
            ReversalResult::Unavailable(Availability::Stale)
        );
    }

    #[test]
    fn classical_triangle_variants_reuse_confirmed_lines_and_withhold_direction_before_breakout() {
        for detector_id in [
            CLASS_ASCENDING_TRIANGLE_DETECTOR_ID,
            CLASS_DESCENDING_TRIANGLE_DETECTOR_ID,
            CLASS_SYMMETRIC_TRIANGLE_DETECTOR_ID,
            CLASS_RISING_WEDGE_DETECTOR_ID,
            CLASS_FALLING_WEDGE_DETECTOR_ID,
        ] {
            // The falling wedge's upper boundary is below 103 at this observation;
            // keep the fixture inside the formation until the explicit breakout.
            let close = if detector_id == CLASS_FALLING_WEDGE_DETECTOR_ID {
                97.0
            } else {
                103.0
            };
            let model = classical_triangle_fixture(detector_id, 599_999, close);
            let assessed = triangle_assessment(&model, detector_id);
            assert_eq!(assessed.result, ReversalResult::Match, "{detector_id}");
            assert_eq!(
                assessed.direction, None,
                "pre-break direction: {detector_id}"
            );
            assert_eq!(assessed.confirmed_at_ms, None, "{detector_id}");
            assert_eq!(assessed.pivots.len(), 4, "{detector_id}");
            assert_eq!(assessed.pivot_detection_at_ms.len(), 4, "{detector_id}");
            assert_eq!(assessed.pivot_confirmation_at_ms.len(), 4, "{detector_id}");
            assert_eq!(assessed.occurred_at_ms, Some(120_000), "{detector_id}");
            assert_eq!(assessed.detected_at_ms, Some(540_000), "{detector_id}");
            assert_eq!(assessed.expiry_at_ms, Some(1_140_000), "{detector_id}");
        }

        let wrong_variant =
            classical_triangle_fixture(CLASS_DESCENDING_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        assert_eq!(
            triangle_assessment(&wrong_variant, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID).result,
            ReversalResult::NoMatch
        );

        let mut stale =
            classical_triangle_fixture(CLASS_ASCENDING_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        stale.status.availability = Availability::Stale;
        assert_eq!(
            triangle_assessment(&stale, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID).result,
            ReversalResult::Unavailable(Availability::Stale)
        );
    }

    #[test]
    fn classical_wedges_reuse_confirmed_lines_and_require_strict_causal_breakout() {
        for detector_id in [
            CLASS_RISING_WEDGE_DETECTOR_ID,
            CLASS_FALLING_WEDGE_DETECTOR_ID,
        ] {
            // Falling-wedge upper boundary projects below 103 here; 97 is inside
            // the converging boundaries and therefore is genuinely pre-breakout.
            let close = if detector_id == CLASS_FALLING_WEDGE_DETECTOR_ID {
                97.0
            } else {
                103.0
            };
            let mut model = classical_triangle_fixture(detector_id, 599_999, close);
            model.record_snapshot();
            let developing = triangle_assessment(&model, detector_id);
            assert_eq!(developing.result, ReversalResult::Match, "{detector_id}");
            assert_eq!(developing.direction, None, "{detector_id}");
            assert_eq!(developing.confirmed_at_ms, None, "{detector_id}");
            assert_eq!(developing.pivots.len(), 4, "{detector_id}");
            assert_eq!(
                model
                    .snapshot_at(599_999)
                    .classical_reversals
                    .iter()
                    .find(|assessment| assessment.detector_id == detector_id),
                Some(&developing)
            );
        }

        // Same-sign parallel boundaries are a channel, not either wedge.
        let mut parallel =
            classical_triangle_fixture(CLASS_RISING_WEDGE_DETECTOR_ID, 599_999, 103.0);
        parallel.trendlines[0].to.1 = 114.0;
        parallel.swings[2].price = 114.0;
        assert_eq!(
            triangle_assessment(&parallel, CLASS_RISING_WEDGE_DETECTOR_ID).result,
            ReversalResult::NoMatch
        );

        // A converging triangle has opposite-sign slopes and cannot be relabelled as a wedge.
        let triangle =
            classical_triangle_fixture(CLASS_SYMMETRIC_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        assert_eq!(
            triangle_assessment(&triangle, CLASS_RISING_WEDGE_DETECTOR_ID).result,
            ReversalResult::NoMatch
        );
        assert_eq!(
            triangle_assessment(&triangle, CLASS_FALLING_WEDGE_DETECTOR_ID).result,
            ReversalResult::NoMatch
        );

        let mut stale = classical_triangle_fixture(CLASS_RISING_WEDGE_DETECTOR_ID, 599_999, 103.0);
        stale.status.availability = Availability::Stale;
        assert_eq!(
            triangle_assessment(&stale, CLASS_RISING_WEDGE_DETECTOR_ID).result,
            ReversalResult::Unavailable(Availability::Stale)
        );

        let mut expired =
            classical_triangle_fixture(CLASS_FALLING_WEDGE_DETECTOR_ID, 1_140_001, 97.0);
        append_triangle_bar(&mut expired, 1_140_001, 89.0);
        assert_eq!(
            triangle_assessment(&expired, CLASS_FALLING_WEDGE_DETECTOR_ID).expired_at_ms,
            Some(1_140_001)
        );

        let mut rising = classical_triangle_fixture(CLASS_RISING_WEDGE_DETECTOR_ID, 599_999, 103.0);
        rising.record_snapshot();
        let prior = triangle_assessment(&rising, CLASS_RISING_WEDGE_DETECTOR_ID);
        let upper_boundary = 110.0 + (2.0 / 240_000.0) * 539_999.0;
        append_triangle_bar(&mut rising, 659_999, upper_boundary);
        let boundary = triangle_assessment(&rising, CLASS_RISING_WEDGE_DETECTOR_ID);
        assert_eq!(boundary.result, ReversalResult::Match);
        assert_eq!(
            boundary.direction, None,
            "equality with projected boundary is not confirmation"
        );

        append_triangle_bar(&mut rising, 719_999, 115.01);
        let breakout = triangle_assessment(&rising, CLASS_RISING_WEDGE_DETECTOR_ID);
        assert_eq!(breakout.detector_id, "CLASS-RISING-WEDGE:v1");
        assert_eq!(breakout.result, ReversalResult::Match);
        assert_eq!(breakout.direction, Some(ReversalDirection::Bullish));
        assert_eq!(breakout.confirmed_at_ms, Some(719_999));
        assert_eq!(
            rising
                .snapshot_at(599_999)
                .classical_reversals
                .iter()
                .find(|assessment| assessment.detector_id == CLASS_RISING_WEDGE_DETECTOR_ID),
            Some(&prior)
        );

        append_triangle_bar(&mut rising, 779_999, 90.0);
        let failed = triangle_assessment(&rising, CLASS_RISING_WEDGE_DETECTOR_ID);
        assert_eq!(failed.result, ReversalResult::NoMatch);
        assert_eq!(failed.invalidated_at_ms, Some(779_999));
        assert_eq!(failed.direction, None);

        let mut falling =
            classical_triangle_fixture(CLASS_FALLING_WEDGE_DETECTOR_ID, 599_999, 97.0);
        append_triangle_bar(&mut falling, 659_999, 91.49);
        let bearish = triangle_assessment(&falling, CLASS_FALLING_WEDGE_DETECTOR_ID);
        assert_eq!(bearish.direction, Some(ReversalDirection::Bearish));
        assert_eq!(bearish.confirmed_at_ms, Some(659_999));
    }

    #[test]
    fn classical_triangle_breakout_is_strict_mirrored_and_failed_breakout_invalidates() {
        let mut edge =
            classical_triangle_fixture(CLASS_ASCENDING_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        // The upper boundary is exactly flat at 110; equality is not a break.
        append_triangle_bar(&mut edge, 659_999, 110.0);
        let boundary = triangle_assessment(&edge, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID);
        assert_eq!(boundary.result, ReversalResult::Match);
        assert_eq!(boundary.confirmed_at_ms, None);
        assert_eq!(boundary.direction, None);

        let mut upward =
            classical_triangle_fixture(CLASS_ASCENDING_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        append_triangle_bar(&mut upward, 659_999, 110.01);
        let confirmed = triangle_assessment(&upward, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID);
        assert_eq!(confirmed.result, ReversalResult::Match);
        assert_eq!(confirmed.confirmed_at_ms, Some(659_999));
        assert_eq!(confirmed.direction, Some(ReversalDirection::Bullish));
        assert!(confirmed.target_level.is_some_and(|target| target > 110.0));
        assert!(confirmed.invalidation_level.is_some());

        let mut downward =
            classical_triangle_fixture(CLASS_SYMMETRIC_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        append_triangle_bar(&mut downward, 659_999, 97.0);
        let mirrored = triangle_assessment(&downward, CLASS_SYMMETRIC_TRIANGLE_DETECTOR_ID);
        assert_eq!(mirrored.result, ReversalResult::Match);
        assert_eq!(mirrored.confirmed_at_ms, Some(659_999));
        assert_eq!(mirrored.direction, Some(ReversalDirection::Bearish));
        assert!(mirrored.target_level.is_some_and(|target| target < 98.0));

        let mut failed =
            classical_triangle_fixture(CLASS_ASCENDING_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        append_triangle_bar(&mut failed, 659_999, 110.01);
        append_triangle_bar(&mut failed, 719_999, 90.0);
        let terminal = triangle_assessment(&failed, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID);
        assert_eq!(terminal.result, ReversalResult::NoMatch);
        assert_eq!(terminal.confirmed_at_ms, Some(659_999));
        assert_eq!(terminal.invalidated_at_ms, Some(719_999));
        assert_eq!(terminal.direction, None);
    }

    #[test]
    fn classical_triangle_width_shape_expiry_and_asof_replay_are_bounded() {
        let mut non_convergent =
            classical_triangle_fixture(CLASS_ASCENDING_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        non_convergent.trendlines[0].to.1 = 111.0;
        non_convergent.swings[2].price = 111.0;
        assert_eq!(
            triangle_assessment(&non_convergent, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID).result,
            ReversalResult::NoMatch
        );

        let mut expiry_boundary =
            classical_triangle_fixture(CLASS_ASCENDING_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        // Keep the post-confirmation bars inside the projected channel so this
        // checks formation expiry rather than starting breakout expiry.
        append_triangle_bar(&mut expiry_boundary, 1_140_000, 108.0);
        assert_eq!(
            triangle_assessment(&expiry_boundary, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID).result,
            ReversalResult::Match
        );
        append_triangle_bar(&mut expiry_boundary, 1_140_001, 108.0);
        let expired = triangle_assessment(&expiry_boundary, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID);
        assert_eq!(expired.result, ReversalResult::NoMatch);
        assert_eq!(expired.expiry_at_ms, Some(1_140_000));
        assert_eq!(expired.expired_at_ms, Some(1_140_001));

        let mut asof =
            classical_triangle_fixture(CLASS_ASCENDING_TRIANGLE_DETECTOR_ID, 599_999, 103.0);
        asof.record_snapshot();
        let expected = triangle_assessment(&asof, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID);
        let replay = asof.clone();
        assert_eq!(
            triangle_assessment(&replay, CLASS_ASCENDING_TRIANGLE_DETECTOR_ID),
            expected
        );
        asof.update(Candle {
            open_time_ms: 600_000,
            close_time_ms: 659_999,
            open: 103.0,
            high: 104.0,
            low: 102.0,
            close: 103.0,
            volume: 1.0,
            signed_flow: None,
            closed: true,
        });
        let historical = asof.snapshot_at(599_999);
        assert_eq!(
            historical
                .classical_reversals
                .iter()
                .find(|assessment| {
                    assessment.detector_id == CLASS_ASCENDING_TRIANGLE_DETECTOR_ID
                })
                .unwrap(),
            &expected,
            "a later bar must not repaint the as-of triangle projection"
        );
    }

    fn candle_ohlc(i: u64, open: f64, high: f64, low: f64, close: f64, closed: bool) -> Candle {
        Candle {
            open_time_ms: i * 60_000,
            close_time_ms: (i + 1) * 60_000 - 1,
            open,
            high,
            low,
            close,
            volume: 1.0,
            signed_flow: None,
            closed,
        }
    }

    fn result_at<'a>(snapshot: &'a StructureSnapshot, id: &str) -> &'a CandleReversalAssessment {
        snapshot
            .candle_reversals
            .iter()
            .find(|item| item.detector_id == id)
            .unwrap()
    }

    fn continuation_at<'a>(
        snapshot: &'a StructureSnapshot,
        id: &str,
    ) -> &'a ContinuationAssessment {
        snapshot
            .continuations
            .iter()
            .find(|item| item.detector_id == id)
            .unwrap()
    }

    fn squeeze_fixture(bullish: bool) -> Vec<Candle> {
        let mut bars = Vec::with_capacity(SQUEEZE_BARS_REQUIRED);
        for i in 0..15 {
            bars.push(candle_ohlc(i as u64, 100.0, 101.0, 99.0, 100.0, true));
        }
        for (offset, range) in [1.79, 1.49, 1.19, 0.89, 0.59].into_iter().enumerate() {
            let half = range / 2.0;
            bars.push(candle_ohlc(
                (15 + offset) as u64,
                100.0,
                100.0 + half,
                100.0 - half,
                100.0,
                true,
            ));
        }
        let current = if bullish {
            candle_ohlc(20, 100.0, 102.6, 100.0, 102.0, true)
        } else {
            candle_ohlc(20, 100.0, 100.0, 97.4, 98.0, true)
        };
        bars.push(current);
        for bar in &mut bars {
            bar.volume = 10.0;
            bar.signed_flow = Some(0.0);
        }
        let current = bars.last_mut().unwrap();
        current.volume = 20.0;
        current.signed_flow = Some(if bullish { 0.30 } else { -0.30 });
        bars
    }

    fn squeeze_assessment(model: &MarketStructureModel) -> ContinuationAssessment {
        model
            .current_snapshot()
            .continuations
            .into_iter()
            .find(|item| item.detector_id == SQUEEZE_DETECTOR_ID)
            .unwrap()
    }

    fn sfp_at(snapshot: &StructureSnapshot) -> &SwingFailureAssessment {
        snapshot
            .swing_failures
            .iter()
            .find(|item| item.detector_id == "REV-SFP:v1")
            .unwrap()
    }

    fn swept_model(
        high_sweep: bool,
        stale_after_ms: u64,
    ) -> (MarketStructureModel, Candle, Candle) {
        let mut m = MarketStructureModel::new(Config {
            pivot_left: 1,
            pivot_right: 1,
            stale_after_ms,
            ..Config::default()
        });
        let bars = if high_sweep {
            [
                candle_ohlc(0, 100., 102., 98., 100., true),
                candle_ohlc(1, 101., 110., 99., 105., true),
                candle_ohlc(2, 102., 104., 100., 102., true),
                candle_ohlc(3, 104., 111., 101., 109., true),
            ]
        } else {
            [
                candle_ohlc(0, 100., 102., 98., 100., true),
                candle_ohlc(1, 95., 101., 90., 95., true),
                candle_ohlc(2, 100., 104., 96., 100., true),
                candle_ohlc(3, 96., 99., 89., 91., true),
            ]
        };
        for bar in bars {
            m.update(bar);
        }
        (m, bars[2], bars[3])
    }

    #[test]
    fn rev_sfp_reuses_confirmed_swing_sweep_and_reclaim_in_both_directions() {
        for (high_sweep, expected_direction, expected_kind) in [
            (
                true,
                ReversalDirection::Bearish,
                StructureEventKind::SweepHigh,
            ),
            (
                false,
                ReversalDirection::Bullish,
                StructureEventKind::SweepLow,
            ),
        ] {
            let (m, _, sweep_bar) = swept_model(high_sweep, 2_000_000);
            let snapshot = m.snapshot_at(sweep_bar.close_time_ms);
            let a = sfp_at(&snapshot);
            assert_eq!(a.result, ReversalResult::Match);
            assert_eq!(a.direction, Some(expected_direction));
            assert!(a.level.is_some());
            assert!(a.sweep_extreme.is_some());
            assert!(
                a.target_level
                    .is_none_or(|target| match expected_direction {
                        ReversalDirection::Bullish => target > sweep_bar.close,
                        ReversalDirection::Bearish => target < sweep_bar.close,
                    })
            );
            assert!(a.penetration_atr.is_some_and(sfp_penetration_matches));
            assert_eq!(a.occurred_at_ms, Some(sweep_bar.open_time_ms));
            assert_eq!(a.detected_at_ms, Some(sweep_bar.close_time_ms));
            assert_eq!(a.confirmed_at_ms, Some(sweep_bar.close_time_ms));
            assert_eq!(a.confirmation_bars, Some(1));
            assert!(
                snapshot
                    .events
                    .iter()
                    .any(|event| event.kind == expected_kind)
            );
        }
    }

    #[test]
    fn opposing_swing_target_is_nearest_confirmed_valid_level_known_at_decision() {
        let swings = [
            Swing {
                kind: SwingKind::High,
                class: SwingClass::HH,
                price: 105.0,
                occurrence_at_ms: 80,
                detected_at_ms: 90,
                confirmed_at_ms: Some(99),
                invalidated_at_ms: None,
                developing: false,
            },
            Swing {
                kind: SwingKind::High,
                class: SwingClass::HH,
                price: 103.0,
                occurrence_at_ms: 90,
                detected_at_ms: 101,
                confirmed_at_ms: Some(101),
                invalidated_at_ms: None,
                developing: false,
            },
            Swing {
                kind: SwingKind::High,
                class: SwingClass::HH,
                price: 101.0,
                occurrence_at_ms: 70,
                detected_at_ms: 80,
                confirmed_at_ms: Some(90),
                invalidated_at_ms: Some(100),
                developing: false,
            },
            Swing {
                kind: SwingKind::High,
                class: SwingClass::HH,
                price: 110.0,
                occurrence_at_ms: 60,
                detected_at_ms: 70,
                confirmed_at_ms: Some(80),
                invalidated_at_ms: None,
                developing: false,
            },
        ];
        assert_eq!(
            nearest_opposing_swing_target(swings.iter(), ReversalDirection::Bullish, 100.0, 100,),
            Some(105.0)
        );
    }

    #[test]
    fn rev_sfp_penetration_bounds_are_inclusive_and_reject_outside_values() {
        assert!(!sfp_penetration_matches(
            SFP_MIN_PENETRATION_ATR - f64::EPSILON
        ));
        assert!(sfp_penetration_matches(SFP_MIN_PENETRATION_ATR));
        assert!(sfp_penetration_matches(SFP_MAX_PENETRATION_ATR));
        assert!(!sfp_penetration_matches(
            SFP_MAX_PENETRATION_ATR + f64::EPSILON
        ));
    }

    #[test]
    fn rev_sfp_no_match_expiry_as_of_gap_developing_and_restart_are_explicit() {
        let (mut m, first, sweep_bar) = swept_model(true, 2_000_000);
        let before = m.snapshot_at(first.close_time_ms);
        assert_eq!(sfp_at(&before).result, ReversalResult::NoMatch);
        let matched = m.snapshot_at(sweep_bar.close_time_ms);
        let a = sfp_at(&matched);
        assert_eq!(a.result, ReversalResult::Match);
        assert_eq!(a.expiry_at_ms, a.confirmed_at_ms.map(|at| at + 10 * 60_000));
        assert_eq!(
            sfp_at(&m.snapshot_at(sweep_bar.close_time_ms - 1)).result,
            ReversalResult::NoMatch
        );

        let mut after_expiry = sweep_bar;
        for index in 4..=14 {
            after_expiry = candle_ohlc(index, 100., 102., 98., 100., true);
            m.update(after_expiry);
        }
        assert_eq!(
            sfp_at(&m.snapshot_at(after_expiry.close_time_ms)).result,
            ReversalResult::NoMatch,
            "a confirmed assessment expires after its declared ten-bar window"
        );

        assert_eq!(
            sfp_at(&m.snapshot_at(after_expiry.close_time_ms + 2_000_001)).result,
            ReversalResult::Unavailable(Availability::Stale)
        );

        let forming = candle_ohlc(15, 100., 102., 98., 100., false);
        m.update(forming);
        assert_eq!(
            sfp_at(&m.snapshot_at(forming.close_time_ms)).result,
            ReversalResult::Unavailable(Availability::DevelopingOnly)
        );

        let mut gap_model = model();
        gap_model.update(candle_ohlc(0, 100., 102., 98., 100., true));
        gap_model.update(candle_ohlc(1, 100., 102., 98., 100., true));
        let gap = candle_ohlc(5, 100., 102., 98., 100., true);
        gap_model.update(gap);
        assert_eq!(
            sfp_at(&gap_model.snapshot_at(gap.close_time_ms)).result,
            ReversalResult::Unavailable(Availability::Gap)
        );

        let restarted = MarketStructureModel::new(Config::default());
        assert_eq!(
            sfp_at(&restarted.snapshot_at(u64::MAX)).result,
            ReversalResult::Unavailable(Availability::Restarted)
        );
    }

    #[test]
    fn versioned_reversal_detectors_cover_positive_negative_and_geometry_boundaries() {
        let cases: [(&str, Vec<Candle>); 6] = [
            (
                "REV-2BAR:v1",
                vec![
                    candle_ohlc(0, 10., 10.2, 8.8, 9., true),
                    candle_ohlc(1, 9., 10.2, 8.8, 10., true),
                ],
            ),
            (
                "REV-3BAR:v1",
                vec![
                    candle_ohlc(0, 12., 12.2, 8.8, 9., true),
                    candle_ohlc(1, 10., 10.2, 9.9, 10.1, true),
                    candle_ohlc(2, 9.5, 11.2, 9.3, 11., true),
                ],
            ),
            (
                "REV-PIN:v1",
                vec![
                    candle_ohlc(0, 10., 10.2, 8.8, 9., true),
                    candle_ohlc(1, 9.5, 9.72, 8., 9.7, true),
                ],
            ),
            (
                "REV-OUTSIDE:v1",
                vec![
                    candle_ohlc(0, 10., 10.2, 8.8, 9., true),
                    candle_ohlc(1, 9., 10.5, 8.5, 10., true),
                ],
            ),
            (
                "REV-TWEEZER:v1",
                vec![
                    candle_ohlc(0, 10., 10.2, 8.8, 9., true),
                    candle_ohlc(1, 9., 10.2, 8.82, 10., true),
                ],
            ),
            (
                "HYP-ENGULF:v1",
                vec![
                    candle_ohlc(0, 10., 10.2, 8.8, 9., true),
                    candle_ohlc(1, 8.8, 10.3, 8.6, 10.2, true),
                ],
            ),
        ];
        for (id, bars) in cases {
            let mut m = model();
            for bar in bars {
                m.update(bar);
            }
            assert_eq!(
                result_at(&m.snapshot_at(m.status().observed_at_ms.unwrap()), id).result,
                ReversalResult::Match,
                "{id}"
            );
        }

        let mut m = model();
        m.update(candle_ohlc(0, 10., 10.2, 8.8, 9., true));
        m.update(candle_ohlc(1, 9., 10.2, 8.8, 9., true)); // doji: no directional reversal
        let snapshot = m.snapshot_at(m.status().observed_at_ms.unwrap());
        assert_eq!(
            result_at(&snapshot, "REV-2BAR:v1").result,
            ReversalResult::NoMatch
        );
        assert_eq!(
            result_at(&snapshot, "HYP-ENGULF:v1").result,
            ReversalResult::NoMatch
        );

        // Exact equality at a prior high is not a strict outside-bar breakout.
        let mut outside = model();
        outside.update(candle_ohlc(0, 10., 10.2, 8.8, 9., true));
        outside.update(candle_ohlc(1, 9., 10.2, 8.5, 10., true));
        assert_eq!(
            result_at(
                &outside.snapshot_at(outside.status().observed_at_ms.unwrap()),
                "REV-OUTSIDE:v1"
            )
            .result,
            ReversalResult::NoMatch
        );
    }

    #[test]
    fn inside_bar_continuation_requires_completed_close_beyond_strict_boundary() {
        let mut inside_model = model();
        let parent = candle_ohlc(0, 100., 103., 97., 100., true);
        let inside = candle_ohlc(1, 100., 102., 98., 100., true);
        inside_model.update(parent);
        inside_model.update(inside);
        assert_eq!(
            continuation_at(
                &inside_model.snapshot_at(inside.close_time_ms),
                "CONT-IB:v1"
            )
            .result,
            ContinuationResult::Unavailable(Availability::WarmingUp)
        );

        let boundary_touch = candle_ohlc(2, 101., 103., 100., 102., true);
        inside_model.update(boundary_touch);
        assert_eq!(
            continuation_at(
                &inside_model.snapshot_at(boundary_touch.close_time_ms),
                "CONT-IB:v1"
            )
            .result,
            ContinuationResult::NoMatch,
            "closing exactly at the inside high is not a breakout"
        );

        let mut positive = model();
        positive.update(parent);
        positive.update(inside);
        let breakout = candle_ohlc(2, 101., 104., 100., 103., true);
        positive.update(breakout);
        let breakout_snapshot = positive.snapshot_at(breakout.close_time_ms);
        let assessment = continuation_at(&breakout_snapshot, "CONT-IB:v1");
        assert_eq!(assessment.result, ContinuationResult::Match);
        assert_eq!(assessment.direction, Some(ContinuationDirection::Bullish));
        assert_eq!(assessment.observed_at_ms, Some(breakout.close_time_ms));

        let mut developing = model();
        developing.update(parent);
        developing.update(inside);
        let forming = candle_ohlc(2, 101., 104., 100., 103., false);
        developing.update(forming);
        assert_eq!(
            continuation_at(&developing.snapshot_at(forming.close_time_ms), "CONT-IB:v1").result,
            ContinuationResult::Unavailable(Availability::DevelopingOnly)
        );
    }

    #[test]
    fn producer_episode_requires_exact_complete_parent_inside_breakout_lineage_and_replays() {
        let candles = [
            candle_ohlc(0, 95.0, 100.0, 90.0, 95.0, true),
            candle_ohlc(1, 95.0, 98.0, 92.0, 96.0, true),
            candle_ohlc(2, 97.0, 102.0, 94.0, 101.0, true),
        ];
        let lineage = |index: usize| {
            vec![SourceRecordIdentity {
                producer_namespace: "feed.okx.trade".into(),
                source_epoch: "session-17".into(),
                record_id: format!("trade-{index}"),
            }]
        };
        let mut model = MarketStructureModel::new(Config::default());
        for (index, candle) in candles.into_iter().enumerate() {
            model.update_with_source_lineage(candle, lineage(index), true);
        }
        let snapshot = model.snapshot_at(candles[2].close_time_ms);
        let episode = continuation_at(&snapshot, "CONT-IB:v1")
            .producer_episode
            .clone()
            .expect("strict breakout with complete producer lineage creates an episode");
        assert_eq!(episode.lifecycle_family, "inside_bar_breakout_attempt:v1");
        assert_eq!(episode.created_at_ms, candles[2].close_time_ms);
        assert_eq!(episode.source_records.len(), 3);
        assert_eq!(episode.projection_occurrences.len(), 2);
        assert_ne!(
            episode.projection_occurrences[0].1,
            episode.projection_occurrences[1].1
        );
        assert_eq!(
            continuation_at(&snapshot, "CONT-FAKEY:v1").lifecycle_state,
            Some(FakeyLifecycle::Developing)
        );

        // A second instrument can make the same geometric transition in the
        // same evaluation timestamp. Similarity/time do not merge it: distinct
        // producer source lineage yields a distinct causal episode.
        let mut independent = MarketStructureModel::new(Config::default());
        for (index, candle) in candles.into_iter().enumerate() {
            independent.update_with_source_lineage(
                candle,
                vec![SourceRecordIdentity {
                    producer_namespace: "feed.okx.trade:ETH-USDT".into(),
                    source_epoch: "session-17".into(),
                    record_id: format!("trade-{index}"),
                }],
                true,
            );
        }
        let independent_episode = continuation_at(
            &independent.snapshot_at(candles[2].close_time_ms),
            "CONT-IB:v1",
        )
        .producer_episode
        .clone()
        .expect("independent same-time lifecycle remains eligible as its own episode");
        assert_ne!(
            episode.causal_episode_id,
            independent_episode.causal_episode_id
        );

        let replay =
            MarketStructureModel::from_checkpoint_bytes(&model.checkpoint_bytes().unwrap())
                .expect("producer lineage and episode source candles survive checkpoint recovery");
        let replay_episode = continuation_at(
            &replay.snapshot_at(candles[2].close_time_ms),
            "CONT-FAKEY:v1",
        )
        .producer_episode
        .clone()
        .unwrap();
        assert_eq!(episode, replay_episode);

        model.update_with_source_lineage(
            candle_ohlc(3, 100.0, 101.0, 95.0, 96.0, true),
            lineage(3),
            true,
        );
        let confirmed = model.snapshot_at(candles[2].close_time_ms + 60_000);
        let later_fakey = continuation_at(&confirmed, "CONT-FAKEY:v1");
        assert_eq!(later_fakey.result, ContinuationResult::Match);
        assert_eq!(later_fakey.producer_episode, None);
        assert_eq!(later_fakey.breakout_at_ms, Some(candles[2].close_time_ms));

        let mut missing = MarketStructureModel::new(Config::default());
        for (index, candle) in candles.into_iter().enumerate() {
            missing.update_with_source_lineage(
                candle,
                if index == 1 {
                    Vec::new()
                } else {
                    lineage(index)
                },
                index != 1,
            );
        }
        assert!(
            continuation_at(&missing.snapshot_at(candles[2].close_time_ms), "CONT-IB:v1")
                .producer_episode
                .is_none()
        );

        let repeated = SourceRecordIdentity {
            producer_namespace: "feed.okx.trade".into(),
            source_epoch: "session-17".into(),
            record_id: "one-shared-record".into(),
        };
        let mut shared_only = MarketStructureModel::new(Config::default());
        for candle in candles {
            shared_only.update_with_source_lineage(candle, vec![repeated.clone()], true);
        }
        assert!(
            continuation_at(
                &shared_only.snapshot_at(candles[2].close_time_ms),
                "CONT-IB:v1"
            )
            .producer_episode
            .is_none()
        );
    }

    fn fakey_seed(upper_break: bool) -> (Candle, Candle, Candle) {
        let parent = candle_ohlc(0, 100.0, 103.0, 97.0, 100.0, true);
        let inside = candle_ohlc(1, 100.0, 102.0, 98.0, 100.0, true);
        let breakout = if upper_break {
            candle_ohlc(2, 101.0, 104.0, 100.0, 103.0, true)
        } else {
            candle_ohlc(2, 99.0, 100.0, 96.0, 97.0, true)
        };
        (parent, inside, breakout)
    }

    fn fakey_model(upper_break: bool) -> MarketStructureModel {
        let mut market = model();
        let (parent, inside, breakout) = fakey_seed(upper_break);
        market.update(parent);
        market.update(inside);
        market.update(breakout);
        market
    }

    #[test]
    fn fakey_requires_single_strict_break_then_completed_close_back_inside() {
        for (upper_break, expected_direction, reentry_close) in [
            (true, ContinuationDirection::Bearish, 102.0),
            (false, ContinuationDirection::Bullish, 98.0),
        ] {
            let (parent, inside, breakout) = fakey_seed(upper_break);
            let mut market = model();
            market.update(parent);
            market.update(inside);
            market.update(breakout);
            let breakout_snapshot = market.snapshot_at(breakout.close_time_ms);
            let developing = continuation_at(&breakout_snapshot, FAKEY_DETECTOR_ID);
            assert_eq!(developing.result, ContinuationResult::NoMatch);
            assert_eq!(developing.lifecycle_state, Some(FakeyLifecycle::Developing));
            assert_eq!(developing.direction, None);
            assert_eq!(
                developing.boundary_level,
                Some(if upper_break { 102.0 } else { 98.0 })
            );
            assert_eq!(developing.breakout_at_ms, Some(breakout.close_time_ms));
            assert_eq!(developing.retest_at_ms, None);

            let reentry = candle_ohlc(
                3,
                reentry_close,
                reentry_close,
                reentry_close,
                reentry_close,
                true,
            );
            market.update(reentry);
            let reentry_snapshot = market.snapshot_at(reentry.close_time_ms);
            let assessment = continuation_at(&reentry_snapshot, FAKEY_DETECTOR_ID);
            assert_eq!(assessment.result, ContinuationResult::Match);
            assert_eq!(assessment.direction, Some(expected_direction));
            assert_eq!(assessment.lifecycle_state, Some(FakeyLifecycle::Confirmed));
            assert_eq!(assessment.retest_at_ms, Some(reentry.close_time_ms));
            assert_eq!(
                assessment.expiry_at_ms,
                Some(breakout.close_time_ms + 5 * 60_000 + 1)
            );
            assert!(assessment.observed_at_ms.unwrap() < assessment.expiry_at_ms.unwrap());
        }
    }

    #[test]
    fn fakey_rejects_boundary_wick_dual_break_and_malformed_inside_bar() {
        for upper_break in [true, false] {
            let (parent, inside, breakout) = fakey_seed(upper_break);
            let boundary = if upper_break { inside.high } else { inside.low };
            let mut boundary_touch = model();
            boundary_touch.update(parent);
            boundary_touch.update(inside);
            let bar = if upper_break {
                candle_ohlc(2, 101.0, 104.0, 100.0, boundary, true)
            } else {
                candle_ohlc(2, 99.0, 100.0, 96.0, boundary, true)
            };
            boundary_touch.update(bar);
            let boundary_snapshot = boundary_touch.snapshot_at(bar.close_time_ms);
            let assessment = continuation_at(&boundary_snapshot, FAKEY_DETECTOR_ID);
            assert_eq!(assessment.result, ContinuationResult::NoMatch);
            assert_eq!(assessment.lifecycle_state, Some(FakeyLifecycle::NoMatch));

            let mut wick_only = model();
            wick_only.update(parent);
            wick_only.update(inside);
            let bar = if upper_break {
                candle_ohlc(2, 101.0, 103.0, 100.0, 101.0, true)
            } else {
                candle_ohlc(2, 99.0, 100.0, 97.0, 99.0, true)
            };
            wick_only.update(bar);
            let wick_snapshot = wick_only.snapshot_at(bar.close_time_ms);
            assert_eq!(
                continuation_at(&wick_snapshot, FAKEY_DETECTOR_ID).lifecycle_state,
                Some(FakeyLifecycle::NoMatch)
            );

            let mut dual_break = model();
            dual_break.update(parent);
            dual_break.update(inside);
            let bar = candle_ohlc(
                2,
                100.0,
                104.0,
                96.0,
                if upper_break { 103.0 } else { 97.0 },
                true,
            );
            dual_break.update(bar);
            let dual_break_snapshot = dual_break.snapshot_at(bar.close_time_ms);
            assert_eq!(
                continuation_at(&dual_break_snapshot, FAKEY_DETECTOR_ID).lifecycle_state,
                Some(FakeyLifecycle::NoMatch)
            );

            let mut malformed_inside = model();
            malformed_inside.update(parent);
            let outside_inside = candle_ohlc(1, 100.0, 104.0, 98.0, 101.0, true);
            malformed_inside.update(outside_inside);
            malformed_inside.update(breakout);
            let malformed_snapshot = malformed_inside.snapshot_at(breakout.close_time_ms);
            assert_eq!(
                continuation_at(&malformed_snapshot, FAKEY_DETECTOR_ID).lifecycle_state,
                Some(FakeyLifecycle::NoMatch)
            );
        }
    }

    #[test]
    fn fakey_invalidation_expiry_and_source_unavailability_are_explicit() {
        for upper_break in [true, false] {
            let (parent, inside, breakout) = fakey_seed(upper_break);
            let mut invalidated = model();
            invalidated.update(parent);
            invalidated.update(inside);
            invalidated.update(breakout);
            let (open, close) = if upper_break {
                (105.0, 105.0)
            } else {
                (95.0, 95.0)
            };
            let invalidation = candle_ohlc(3, open, open.max(close), open.min(close), close, true);
            invalidated.update(invalidation);
            let invalidated_snapshot = invalidated.snapshot_at(invalidation.close_time_ms);
            let invalidated_assessment = continuation_at(&invalidated_snapshot, FAKEY_DETECTOR_ID);
            assert_eq!(invalidated_assessment.result, ContinuationResult::NoMatch);
            assert_eq!(
                invalidated_assessment.lifecycle_state,
                Some(FakeyLifecycle::Invalidated)
            );
            assert_eq!(invalidated_assessment.direction, None);

            let mut expired = model();
            expired.update(parent);
            expired.update(inside);
            expired.update(breakout);
            for index in 3..=8 {
                let close = if upper_break { 102.5 } else { 97.5 };
                expired.update(candle_ohlc(index, close, close, close, close, true));
            }
            let expired_at = 9 * 60_000 - 1;
            let expired_snapshot = expired.snapshot_at(expired_at);
            let expired_assessment = continuation_at(&expired_snapshot, FAKEY_DETECTOR_ID);
            assert_eq!(expired_assessment.result, ContinuationResult::NoMatch);
            assert_eq!(
                expired_assessment.lifecycle_state,
                Some(FakeyLifecycle::Expired)
            );
        }

        let (parent, inside, breakout) = fakey_seed(true);
        let mut incomplete_inside = model();
        incomplete_inside.update(parent);
        let mut forming_inside = inside;
        forming_inside.closed = false;
        incomplete_inside.update(forming_inside);
        let incomplete_inside_snapshot = incomplete_inside.current_snapshot();
        let incomplete_inside_assessment =
            continuation_at(&incomplete_inside_snapshot, FAKEY_DETECTOR_ID);
        assert_eq!(
            incomplete_inside_assessment.result,
            ContinuationResult::Unavailable(Availability::DevelopingOnly)
        );
        assert_eq!(
            incomplete_inside_assessment.lifecycle_state,
            Some(FakeyLifecycle::NoMatch)
        );

        let mut incomplete_breakout = model();
        incomplete_breakout.update(parent);
        incomplete_breakout.update(inside);
        let mut forming_breakout = breakout;
        forming_breakout.closed = false;
        incomplete_breakout.update(forming_breakout);
        let incomplete_breakout_snapshot = incomplete_breakout.current_snapshot();
        assert_eq!(
            continuation_at(&incomplete_breakout_snapshot, FAKEY_DETECTOR_ID).result,
            ContinuationResult::Unavailable(Availability::DevelopingOnly)
        );

        let mut stale = model();
        stale.update(parent);
        stale.update(inside);
        stale.update(breakout);
        let stale_snapshot = stale.snapshot_at(breakout.close_time_ms + 120_001);
        assert_eq!(
            continuation_at(&stale_snapshot, FAKEY_DETECTOR_ID).result,
            ContinuationResult::Unavailable(Availability::Stale)
        );

        let mut out_of_order = model();
        out_of_order.update(parent);
        out_of_order.update(inside);
        out_of_order.update(breakout);
        out_of_order.update(inside);
        let out_of_order_snapshot = out_of_order.current_snapshot();
        assert_eq!(
            continuation_at(&out_of_order_snapshot, FAKEY_DETECTOR_ID).result,
            ContinuationResult::Unavailable(Availability::OutOfOrder)
        );

        let mut gap = model();
        gap.update(parent);
        gap.update(inside);
        gap.update(breakout);
        let after_gap = candle_ohlc(7, 100.0, 101.0, 99.0, 100.0, true);
        gap.update(after_gap);
        let gap_snapshot = gap.snapshot_at(after_gap.close_time_ms);
        assert_eq!(
            continuation_at(&gap_snapshot, FAKEY_DETECTOR_ID).result,
            ContinuationResult::Unavailable(Availability::Gap)
        );

        let restarted = model();
        let restarted_snapshot = restarted.current_snapshot();
        assert_eq!(
            continuation_at(&restarted_snapshot, FAKEY_DETECTOR_ID).result,
            ContinuationResult::Unavailable(Availability::Restarted)
        );
    }

    #[test]
    fn fakey_as_of_projection_is_replay_stable_and_future_reentry_does_not_repaint() {
        let mut market = fakey_model(true);
        let (_, _, breakout) = fakey_seed(true);
        let before_reentry = market.snapshot_at(breakout.close_time_ms);
        assert_eq!(
            continuation_at(&before_reentry, FAKEY_DETECTOR_ID).lifecycle_state,
            Some(FakeyLifecycle::Developing)
        );
        let reentry = candle_ohlc(3, 101.0, 101.0, 101.0, 101.0, true);
        market.update(reentry);
        let confirmed = market.snapshot_at(reentry.close_time_ms);
        let serialized = serde_json::to_vec(&confirmed).expect("snapshot serializes");
        let replayed: StructureSnapshot =
            serde_json::from_slice(&serialized).expect("snapshot deserializes on restart");
        assert_eq!(
            continuation_at(&confirmed, FAKEY_DETECTOR_ID),
            continuation_at(&replayed, FAKEY_DETECTOR_ID)
        );
        assert_eq!(
            continuation_at(&before_reentry, FAKEY_DETECTOR_ID).lifecycle_state,
            Some(FakeyLifecycle::Developing),
            "future re-entry must not repaint the historical false-break observation"
        );
    }

    fn seeded_h1h2_model(bullish: bool) -> MarketStructureModel {
        let mut market = model();
        for index in 0..14 {
            market.update(candle_ohlc(index, 100.0, 101.0, 99.0, 100.0, true));
        }
        market.swings.clear();
        let swings = if bullish {
            [
                (SwingKind::Low, SwingClass::Unclassified, 95.0, 1),
                (SwingKind::High, SwingClass::Unclassified, 110.0, 3),
                (SwingKind::Low, SwingClass::HL, 96.0, 5),
                (SwingKind::High, SwingClass::HH, 112.0, 7),
                (SwingKind::Low, SwingClass::HL, 97.0, 9),
                (SwingKind::High, SwingClass::HH, 114.0, 11),
            ]
        } else {
            [
                (SwingKind::High, SwingClass::Unclassified, 110.0, 1),
                (SwingKind::Low, SwingClass::Unclassified, 90.0, 3),
                (SwingKind::High, SwingClass::LH, 109.0, 5),
                (SwingKind::Low, SwingClass::LL, 88.0, 7),
                (SwingKind::High, SwingClass::LH, 108.0, 9),
                (SwingKind::Low, SwingClass::LL, 86.0, 11),
            ]
        };
        for (kind, class, price, occurrence_index) in swings {
            let occurrence_at_ms = (occurrence_index + 1) * 60_000 - 1;
            let confirmed_at_ms = (occurrence_index + 2) * 60_000 - 1;
            market.swings.push_back(Swing {
                kind,
                class,
                price,
                occurrence_at_ms,
                detected_at_ms: confirmed_at_ms,
                confirmed_at_ms: Some(confirmed_at_ms),
                invalidated_at_ms: None,
                developing: false,
            });
        }
        market
    }

    fn update_h1h2_bar_with_seeded_swings(market: &mut MarketStructureModel, bar: Candle) {
        // The fixture supplies a confirmed pivot ledger; later attempt bars
        // must not replace that ledger with unrelated fixture-only pivots.
        let swings = market.swings.clone();
        market.update(bar);
        market.swings = swings;
    }

    fn h1h2_assessment(model: &MarketStructureModel) -> ContinuationAssessment {
        model
            .current_snapshot()
            .continuations
            .into_iter()
            .find(|assessment| assessment.detector_id == H1H2_L1L2_DETECTOR_ID)
            .unwrap()
    }

    fn h1h2_attempt_bar(index: u64, bullish: bool, countertrend: bool) -> Candle {
        match (bullish, countertrend) {
            (true, true) => candle_ohlc(index, 100.5, 101.0, 99.0, 99.5, true),
            (true, false) => candle_ohlc(index, 99.5, 102.0, 99.4, 101.5, true),
            (false, true) => candle_ohlc(index, 99.5, 101.0, 99.0, 100.5, true),
            (false, false) => candle_ohlc(index, 100.5, 100.6, 98.0, 98.5, true),
        }
    }

    #[test]
    fn h1h2_l1l2_requires_confirmed_alternating_structure_and_reports_bounded_attempts() {
        for (bullish, expected_direction, expected_boundary) in [
            (true, ContinuationDirection::Bullish, 101.0),
            (false, ContinuationDirection::Bearish, 99.0),
        ] {
            let mut market = seeded_h1h2_model(bullish);
            update_h1h2_bar_with_seeded_swings(&mut market, h1h2_attempt_bar(14, bullish, true));
            let first_signal = h1h2_attempt_bar(15, bullish, false);
            update_h1h2_bar_with_seeded_swings(&mut market, first_signal);
            let first = h1h2_assessment(&market);
            assert_eq!(first.result, ContinuationResult::Match);
            assert_eq!(first.direction, Some(expected_direction));
            assert_eq!(first.attempt_number, Some(1));
            assert_eq!(first.boundary_level, Some(expected_boundary));
            assert_eq!(first.breakout_at_ms, Some(first_signal.close_time_ms));
            assert_eq!(first.countertrend_close_at_ms, Some((15 * 60_000) - 1));
            assert_eq!(
                first.trend_swing_occurrence_at_ms,
                Some([359_999, 479_999, 599_999, 719_999])
            );
            assert_eq!(
                first.trend_swing_confirmation_at_ms,
                Some([419_999, 539_999, 659_999, 779_999])
            );
            assert_eq!(first.expiry_at_ms, Some(779_999 + 12 * 60_000));

            update_h1h2_bar_with_seeded_swings(&mut market, h1h2_attempt_bar(16, bullish, true));
            update_h1h2_bar_with_seeded_swings(&mut market, h1h2_attempt_bar(17, bullish, false));
            let second = h1h2_assessment(&market);
            assert_eq!(second.result, ContinuationResult::Match);
            assert_eq!(second.attempt_number, Some(2));
            assert_eq!(second.direction, Some(expected_direction));

            update_h1h2_bar_with_seeded_swings(&mut market, h1h2_attempt_bar(18, bullish, true));
            update_h1h2_bar_with_seeded_swings(&mut market, h1h2_attempt_bar(19, bullish, false));
            let third = h1h2_assessment(&market);
            assert_eq!(third.result, ContinuationResult::NoMatch);
            assert_eq!(third.attempt_number, None);
        }
    }

    #[test]
    fn h1h2_l1l2_rejects_wrong_structure_unseparated_attempts_and_invalidated_swings() {
        let mut no_structure = seeded_h1h2_model(true);
        no_structure.swings.back_mut().unwrap().class = SwingClass::LH;
        update_h1h2_bar_with_seeded_swings(&mut no_structure, h1h2_attempt_bar(14, true, true));
        update_h1h2_bar_with_seeded_swings(&mut no_structure, h1h2_attempt_bar(15, true, false));
        assert_eq!(
            h1h2_assessment(&no_structure).result,
            ContinuationResult::NoMatch
        );

        let mut no_separator = seeded_h1h2_model(true);
        update_h1h2_bar_with_seeded_swings(&mut no_separator, h1h2_attempt_bar(14, true, false));
        assert_eq!(
            h1h2_assessment(&no_separator).result,
            ContinuationResult::NoMatch
        );

        let mut invalidated = seeded_h1h2_model(true);
        let latest = invalidated.swings.back_mut().unwrap();
        latest.invalidated_at_ms = latest.confirmed_at_ms;
        update_h1h2_bar_with_seeded_swings(&mut invalidated, h1h2_attempt_bar(14, true, true));
        update_h1h2_bar_with_seeded_swings(&mut invalidated, h1h2_attempt_bar(15, true, false));
        assert_eq!(
            h1h2_assessment(&invalidated).result,
            ContinuationResult::NoMatch
        );
    }

    #[test]
    fn h1h2_l1l2_uses_strict_prior_extreme_boundary_and_twelve_bar_expiry() {
        let mut equal_close = seeded_h1h2_model(true);
        update_h1h2_bar_with_seeded_swings(&mut equal_close, h1h2_attempt_bar(14, true, true));
        update_h1h2_bar_with_seeded_swings(
            &mut equal_close,
            candle_ohlc(15, 99.5, 102.0, 99.4, 101.0, true),
        );
        assert_eq!(
            h1h2_assessment(&equal_close).result,
            ContinuationResult::NoMatch
        );

        let mut wick_only = seeded_h1h2_model(true);
        update_h1h2_bar_with_seeded_swings(&mut wick_only, h1h2_attempt_bar(14, true, true));
        update_h1h2_bar_with_seeded_swings(
            &mut wick_only,
            candle_ohlc(15, 100.0, 102.0, 99.4, 100.9, true),
        );
        assert_eq!(
            h1h2_assessment(&wick_only).result,
            ContinuationResult::NoMatch
        );

        let mut expired = seeded_h1h2_model(true);
        for index in 14..=24 {
            update_h1h2_bar_with_seeded_swings(&mut expired, h1h2_attempt_bar(index, true, true));
        }
        update_h1h2_bar_with_seeded_swings(&mut expired, h1h2_attempt_bar(25, true, false));
        assert_eq!(
            h1h2_assessment(&expired).result,
            ContinuationResult::NoMatch
        );

        let mut at_expiry = seeded_h1h2_model(true);
        for index in 14..=22 {
            at_expiry.update(candle_ohlc(index, 100.0, 101.0, 99.0, 100.0, true));
        }
        at_expiry.update(h1h2_attempt_bar(23, true, true));
        at_expiry.update(h1h2_attempt_bar(24, true, false));
        let boundary_match = h1h2_assessment(&at_expiry);
        assert_eq!(boundary_match.result, ContinuationResult::Match);
        assert_eq!(
            boundary_match.expiry_at_ms,
            Some(at_expiry.status().observed_at_ms.unwrap())
        );
    }

    #[test]
    fn h1h2_l1l2_unavailability_and_incremental_replay_parity_are_explicit() {
        let mut warming = model();
        for index in 0..5 {
            warming.update(candle_ohlc(index, 100.0, 101.0, 99.0, 100.0, true));
        }
        assert_eq!(
            h1h2_assessment(&warming).result,
            ContinuationResult::Unavailable(Availability::WarmingUp)
        );

        let mut developing = seeded_h1h2_model(true);
        let mut forming = h1h2_attempt_bar(14, true, true);
        forming.closed = false;
        developing.update(forming);
        assert_eq!(
            h1h2_assessment(&developing).result,
            ContinuationResult::Unavailable(Availability::DevelopingOnly)
        );

        let mut gap = seeded_h1h2_model(true);
        gap.update(candle_ohlc(20, 100.0, 101.0, 99.0, 100.0, true));
        assert_eq!(
            h1h2_assessment(&gap).result,
            ContinuationResult::Unavailable(Availability::Gap)
        );

        let mut out_of_order = seeded_h1h2_model(true);
        out_of_order.update(candle_ohlc(13, 100.0, 101.0, 99.0, 100.0, true));
        assert_eq!(
            h1h2_assessment(&out_of_order).result,
            ContinuationResult::Unavailable(Availability::OutOfOrder)
        );

        let mut incremental = seeded_h1h2_model(true);
        let additions = [
            h1h2_attempt_bar(14, true, true),
            h1h2_attempt_bar(15, true, false),
        ];
        for bar in additions {
            update_h1h2_bar_with_seeded_swings(&mut incremental, bar);
        }
        let mut replay = seeded_h1h2_model(true);
        for bar in additions {
            update_h1h2_bar_with_seeded_swings(&mut replay, bar);
        }
        assert_eq!(
            h1h2_assessment(&incremental),
            h1h2_assessment(&replay),
            "incremental updates and replay must preserve attempt geometry"
        );
        assert_eq!(
            replay.snapshot_at(additions[1].close_time_ms).continuations,
            incremental.current_snapshot().continuations
        );
        assert_eq!(
            h1h2_assessment(&incremental).result,
            ContinuationResult::Match
        );
        let stale_time = additions[1]
            .close_time_ms
            .saturating_add(incremental.config.stale_after_ms + 1);
        assert_eq!(
            continuation_at(&incremental.snapshot_at(stale_time), H1H2_L1L2_DETECTOR_ID).result,
            ContinuationResult::Unavailable(Availability::Stale)
        );
    }

    fn breakout_pullback_fixture(bullish: bool) -> Vec<Candle> {
        let mut bars = (0..BREAKOUT_PULLBACK_LOOKBACK_BARS)
            .map(|i| candle_ohlc(i as u64, 100.0, 101.0, 99.0, 100.0, true))
            .collect::<Vec<_>>();
        if bullish {
            bars.push(candle_ohlc(20, 100.5, 102.2, 100.3, 102.0, true));
            bars.push(candle_ohlc(21, 101.1, 101.6, 100.8, 101.4, true));
        } else {
            bars.push(candle_ohlc(20, 99.5, 99.7, 97.8, 98.0, true));
            bars.push(candle_ohlc(21, 98.9, 99.4, 98.4, 98.6, true));
        }
        bars
    }

    #[test]
    fn breakout_pullback_requires_close_break_then_causal_retest_and_carries_geometry() {
        for (bullish, direction, boundary) in [
            (true, ContinuationDirection::Bullish, 101.0),
            (false, ContinuationDirection::Bearish, 99.0),
        ] {
            let bars = breakout_pullback_fixture(bullish);
            let mut model = model();
            for bar in bars.iter().copied() {
                model.update(bar);
            }
            let snapshot = model.snapshot_at(bars.last().unwrap().close_time_ms);
            let assessment = continuation_at(&snapshot, BREAKOUT_PULLBACK_DETECTOR_ID);
            assert_eq!(assessment.result, ContinuationResult::Match);
            assert_eq!(assessment.direction, Some(direction));
            assert_eq!(assessment.boundary_level, Some(boundary));
            assert_eq!(assessment.breakout_at_ms, Some(bars[20].close_time_ms));
            assert_eq!(assessment.retest_at_ms, Some(bars[21].close_time_ms));
            assert!(assessment.atr_at_breakout.is_some_and(|atr| atr > 0.0));
            assert_eq!(
                assessment.retest_tolerance_atr,
                Some(BREAKOUT_PULLBACK_RETEST_TOLERANCE_ATR)
            );
            assert_eq!(
                assessment.expiry_at_ms,
                Some(bars[20].close_time_ms + BREAKOUT_PULLBACK_MAX_RETEST_BARS as u64 * 60_000)
            );
        }
    }

    #[test]
    fn breakout_pullback_rejects_wick_only_boundary_acceptance_and_expired_retests() {
        let mut boundary_equality = breakout_pullback_fixture(true);
        boundary_equality[20] = candle_ohlc(20, 100.5, 102.2, 100.3, 101.1, true);
        let mut boundary_model = model();
        for bar in boundary_equality.iter().copied() {
            boundary_model.update(bar);
        }
        let boundary_snapshot =
            boundary_model.snapshot_at(boundary_equality.last().unwrap().close_time_ms);
        assert_eq!(
            continuation_at(&boundary_snapshot, BREAKOUT_PULLBACK_DETECTOR_ID).result,
            ContinuationResult::NoMatch,
            "close exactly at the ATR breakout-clearance threshold is not a strict break"
        );

        let mut wick_only = breakout_pullback_fixture(true);
        wick_only[20] = candle_ohlc(20, 100.5, 102.0, 100.3, 101.05, true);
        let mut wick_model = model();
        for bar in wick_only.iter().copied() {
            wick_model.update(bar);
        }
        let wick_snapshot = wick_model.snapshot_at(wick_only.last().unwrap().close_time_ms);
        assert_eq!(
            continuation_at(&wick_snapshot, BREAKOUT_PULLBACK_DETECTOR_ID).result,
            ContinuationResult::NoMatch
        );

        let mut invalidated = breakout_pullback_fixture(true);
        invalidated.insert(21, candle_ohlc(21, 101.0, 101.4, 99.8, 100.0, true));
        invalidated[22] = candle_ohlc(22, 101.1, 101.6, 100.8, 101.4, true);
        let mut invalidated_model = model();
        for bar in invalidated.iter().copied() {
            invalidated_model.update(bar);
        }
        let invalidated_snapshot =
            invalidated_model.snapshot_at(invalidated.last().unwrap().close_time_ms);
        assert_eq!(
            continuation_at(&invalidated_snapshot, BREAKOUT_PULLBACK_DETECTOR_ID).result,
            ContinuationResult::NoMatch
        );

        let mut expired = (0..BREAKOUT_PULLBACK_LOOKBACK_BARS)
            .map(|i| candle_ohlc(i as u64, 100.0, 101.0, 99.0, 100.0, true))
            .collect::<Vec<_>>();
        expired.push(candle_ohlc(20, 100.5, 102.2, 100.3, 102.0, true));
        for i in 21..=31 {
            expired.push(candle_ohlc(i, 103.0, 103.5, 102.5, 103.0, true));
        }
        expired.push(candle_ohlc(32, 101.1, 101.6, 100.8, 101.4, true));
        let mut expired_model = model();
        for bar in expired.iter().copied() {
            expired_model.update(bar);
        }
        let expired_snapshot = expired_model.snapshot_at(expired.last().unwrap().close_time_ms);
        assert_eq!(
            continuation_at(&expired_snapshot, BREAKOUT_PULLBACK_DETECTOR_ID).result,
            ContinuationResult::NoMatch
        );
    }

    #[test]
    fn breakout_pullback_is_unavailable_on_developing_or_gap_and_replays_deterministically() {
        let bars = breakout_pullback_fixture(true);
        let mut incremental = model();
        for bar in bars.iter().copied() {
            incremental.update(bar);
        }
        let latest_time = bars.last().unwrap().close_time_ms;
        let incremental_snapshot = incremental.snapshot_at(latest_time);
        assert_eq!(
            continuation_at(&incremental_snapshot, BREAKOUT_PULLBACK_DETECTOR_ID).result,
            ContinuationResult::Match
        );
        let mut replay = model();
        for bar in bars.iter().copied() {
            replay.update(bar);
        }
        assert_eq!(
            replay.snapshot_at(latest_time).continuations,
            incremental_snapshot.continuations,
            "closed-bar replay and incremental updates must agree"
        );

        let mut developing = model();
        for bar in bars[..bars.len() - 1].iter().copied() {
            developing.update(bar);
        }
        let mut forming_retest = *bars.last().unwrap();
        forming_retest.closed = false;
        developing.update(forming_retest);
        let developing_snapshot = developing.snapshot_at(forming_retest.close_time_ms);
        let developing_assessment =
            continuation_at(&developing_snapshot, BREAKOUT_PULLBACK_DETECTOR_ID);
        assert_eq!(
            developing_assessment.result,
            ContinuationResult::Unavailable(Availability::DevelopingOnly)
        );
        assert!(developing_assessment.boundary_level.is_none());

        let mut gapped = model();
        for bar in bars[..bars.len() - 1].iter().copied() {
            gapped.update(bar);
        }
        let mut gap_retest = *bars.last().unwrap();
        gap_retest.open_time_ms += 3 * 60_000;
        gap_retest.close_time_ms += 3 * 60_000;
        gapped.update(gap_retest);
        let gap_snapshot = gapped.snapshot_at(gap_retest.close_time_ms);
        let gap_assessment = continuation_at(&gap_snapshot, BREAKOUT_PULLBACK_DETECTOR_ID);
        assert_eq!(
            gap_assessment.result,
            ContinuationResult::Unavailable(Availability::Gap)
        );
        assert!(gap_assessment.boundary_level.is_none());
    }

    #[test]
    fn shared_structure_state_respects_configured_history_and_collection_caps() {
        let mut model = MarketStructureModel::new(Config {
            max_bars: 16,
            max_structures: 4,
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        for i in 0..256_u64 {
            let center = 100.0 + ((i % 12) as f64 - 6.0) * 0.2;
            let high = center + 0.5 + (i % 3) as f64 * 0.1;
            let low = center - 0.5 - (i % 2) as f64 * 0.1;
            let open_time_ms = i * 60_000;
            model.update(Candle {
                open_time_ms,
                close_time_ms: open_time_ms + 59_999,
                open: center,
                high,
                low,
                close: center + if i % 2 == 0 { 0.1 } else { -0.1 },
                volume: 100.0,
                signed_flow: Some(if i % 2 == 0 { 0.1 } else { -0.1 }),
                closed: true,
            });
        }
        assert!(model.bars.len() <= 16);
        assert!(model.history.len() <= 16);
        assert!(model.swings.len() <= 4);
        assert!(model.zones.len() <= 4);
        assert!(model.trendlines.len() <= 4);
        assert!(model.channels.len() <= 4);
        assert!(model.ranges.len() <= 4);
        assert!(model.events.len() <= 4);
        assert!(model.periods.len() <= 12);
    }

    #[test]
    fn nr4_nr7_use_unique_true_range_minimum_and_prior_atr_boundary() {
        let build = |latest_range: f64, tie_previous: bool| {
            let mut model = model();
            for i in 0..15 {
                let width = if tie_previous && i == 14 {
                    latest_range
                } else {
                    10.0
                };
                model.update(candle_ohlc(
                    i,
                    100.,
                    100. + width / 2.0,
                    100. - width / 2.0,
                    100.,
                    true,
                ));
            }
            let bar = candle_ohlc(
                15,
                100.,
                100. + latest_range / 2.0,
                100. - latest_range / 2.0,
                100.2,
                true,
            );
            model.update(bar);
            (model, bar)
        };

        let (positive, observed) = build(8.0, false);
        for id in ["CONT-NR4:v1", "NR7:v1"] {
            let snapshot = positive.snapshot_at(observed.close_time_ms);
            let assessment = continuation_at(&snapshot, id);
            assert_eq!(assessment.result, ContinuationResult::Match, "{id}");
            assert_eq!(
                assessment.direction, None,
                "compression has no direction yet"
            );
        }

        let (negative, observed) = build(10.0, true);
        assert_eq!(
            continuation_at(&negative.snapshot_at(observed.close_time_ms), "CONT-NR4:v1").result,
            ContinuationResult::NoMatch,
            "a tied minimum is explicitly excluded"
        );
        assert_eq!(
            continuation_at(&negative.snapshot_at(observed.close_time_ms), "NR7:v1").result,
            ContinuationResult::NoMatch
        );

        let (below_boundary, observed) = build(8.01, false);
        assert_eq!(
            continuation_at(
                &below_boundary.snapshot_at(observed.close_time_ms),
                "CONT-NR4:v1"
            )
            .result,
            ContinuationResult::NoMatch,
            "the range must be no greater than 80% of the prior ATR"
        );

        // The latest bar is the minimum of its preceding four bars, but not of
        // its preceding seven; this distinguishes the versioned rolling windows.
        let mut different_windows = model();
        for i in 0..15 {
            let width = if i == 8 { 7.0 } else { 12.0 };
            different_windows.update(candle_ohlc(
                i,
                100.,
                100. + width / 2.0,
                100. - width / 2.0,
                100.,
                true,
            ));
        }
        let observed = candle_ohlc(15, 100., 104., 96., 100.2, true);
        different_windows.update(observed);
        let snapshot = different_windows.snapshot_at(observed.close_time_ms);
        assert_eq!(
            continuation_at(&snapshot, "CONT-NR4:v1").result,
            ContinuationResult::Match
        );
        assert_eq!(
            continuation_at(&snapshot, "NR7:v1").result,
            ContinuationResult::NoMatch
        );
    }

    #[test]
    fn continuation_assessments_are_incremental_causal_and_replay_deterministic() {
        let mut incremental = model();
        let bars = [
            candle_ohlc(0, 100., 103., 97., 100., true),
            candle_ohlc(1, 100., 102., 98., 100., true),
            candle_ohlc(2, 101., 104., 100., 103., true),
        ];
        let first = bars[0].close_time_ms;
        let second = bars[1].close_time_ms;
        for bar in bars {
            incremental.update(bar);
        }
        let before_break = incremental.snapshot_at(second);
        let after_break = incremental.snapshot_at(bars[2].close_time_ms);
        assert_eq!(
            continuation_at(&before_break, "CONT-IB:v1").result,
            ContinuationResult::Unavailable(Availability::WarmingUp)
        );
        assert_eq!(
            continuation_at(&after_break, "CONT-IB:v1").result,
            ContinuationResult::Match
        );

        let mut replay = model();
        for bar in bars {
            replay.update(bar);
        }
        assert_eq!(
            replay.snapshot_at(bars[2].close_time_ms).continuations,
            after_break.continuations
        );
        assert_eq!(
            continuation_at(&incremental.snapshot_at(first), "CONT-IB:v1").result,
            ContinuationResult::Unavailable(Availability::WarmingUp)
        );

        let restarted = MarketStructureModel::new(Config::default());
        assert_eq!(
            continuation_at(&restarted.snapshot_at(u64::MAX), "CONT-IB:v1").result,
            ContinuationResult::Unavailable(Availability::Restarted)
        );
    }

    #[test]
    fn reversal_hypotheses_are_closed_bar_causal_and_replay_incremental() {
        let mut m = model();
        let first = candle_ohlc(0, 10., 10.2, 8.8, 9., true);
        let second = candle_ohlc(1, 9., 10.2, 8.8, 10., true);
        m.update(first);
        let before = m.snapshot_at(first.close_time_ms);
        assert_eq!(
            result_at(&before, "REV-2BAR:v1").result,
            ReversalResult::Unavailable(Availability::WarmingUp)
        );
        m.update(second);
        let detected_at = m.snapshot_at(second.close_time_ms);
        assert_eq!(
            result_at(&detected_at, "REV-2BAR:v1").result,
            ReversalResult::Match
        );
        let developing = candle_ohlc(2, 10., 12., 9., 11.5, false);
        m.update(developing);
        assert_eq!(
            result_at(&m.snapshot_at(developing.close_time_ms), "REV-2BAR:v1").result,
            ReversalResult::Unavailable(Availability::DevelopingOnly)
        );
        assert_eq!(
            result_at(&m.snapshot_at(second.close_time_ms), "REV-2BAR:v1").result,
            ReversalResult::Match
        );
        assert_eq!(
            result_at(&m.snapshot_at(developing.close_time_ms), "REV-2BAR:v1").result,
            ReversalResult::Unavailable(Availability::DevelopingOnly)
        );

        // A new model after restart explicitly reports unavailable until it has enough bars.
        let restarted = model();
        assert_eq!(
            result_at(&restarted.snapshot_at(u64::MAX), "REV-2BAR:v1").result,
            ReversalResult::Unavailable(Availability::Restarted)
        );
    }

    #[test]
    fn reversal_hypotheses_reset_on_gap_and_reject_out_of_order_input() {
        let mut m = model();
        m.update(candle_ohlc(0, 10., 10.2, 8.8, 9., true));
        m.update(candle_ohlc(1, 9., 10.2, 8.8, 10., true));
        let rejected = candle_ohlc(1, 9., 10.2, 8.8, 10., true);
        assert_eq!(m.update(rejected), Availability::OutOfOrder);
        assert_eq!(
            result_at(&m.snapshot_at(2 * 60_000 - 1), "REV-2BAR:v1").result,
            ReversalResult::Match
        );
        m.update(candle_ohlc(5, 10., 10.2, 8.8, 9., true));
        assert_eq!(
            result_at(
                &m.snapshot_at(m.status().observed_at_ms.unwrap()),
                "REV-2BAR:v1"
            )
            .result,
            ReversalResult::Unavailable(Availability::Gap)
        );
        assert_eq!(
            continuation_at(
                &m.snapshot_at(m.status().observed_at_ms.unwrap()),
                "CONT-IB:v1"
            )
            .result,
            ContinuationResult::Unavailable(Availability::Gap)
        );
    }
    #[test]
    fn pivot_is_not_visible_until_right_confirmation_and_replay_does_not_repaint() {
        let mut m = model();
        for (i, (h, l)) in [(10., 8.), (12., 9.), (11., 8.)].into_iter().enumerate() {
            m.update(c(i as u64, h, l, true));
        }
        let snap = m.snapshot_at(2 * 60_000);
        assert!(
            !snap.swings.iter().any(|s| {
                s.occurrence_at_ms == c(1, 12., 9., true).close_time_ms && !s.developing
            })
        );
        let later = m.snapshot_at(3 * 60_000);
        assert!(later.swings.iter().any(|s| s.kind == SwingKind::High
            && s.occurrence_at_ms == c(1, 12., 9., true).close_time_ms
            && s.confirmed_at_ms == Some(c(2, 11., 8., true).close_time_ms)));
    }
    #[test]
    fn developing_bar_is_marked_and_period_levels_remain_available() {
        let mut m = model();
        m.update(c(0, 11., 9., false));
        let s = m.snapshot_at(60_000);
        assert_eq!(s.status.availability, Availability::DevelopingOnly);
        assert!(s.swings.iter().any(|x| x.developing));
        assert!(s.period_levels.iter().any(|p| !p.closed));
    }

    #[test]
    fn higher_timeframe_bar_availability_changes_only_when_closed() {
        let mut m = MarketStructureModel::new(Config {
            interval_ms: 15 * 60_000,
            source_timeframe_ms: 15 * 60_000,
            ..Config::default()
        });
        let mut developing = c(0, 11.0, 9.0, false);
        developing.close_time_ms = 15 * 60_000 - 1;
        assert_eq!(m.update(developing), Availability::DevelopingOnly);
        assert_eq!(m.status().last_closed_at_ms, None);

        let mut closed = developing;
        closed.closed = true;
        assert_ne!(m.update(closed), Availability::DevelopingOnly);
        assert_eq!(m.status().last_closed_at_ms, Some(15 * 60_000 - 1));
    }
    #[test]
    fn rejects_out_of_order_and_exposes_gaps() {
        let mut m = model();
        m.update(c(0, 11., 9., true));
        assert_eq!(m.update(c(0, 12., 8., true)), Availability::OutOfOrder);
        assert_eq!(m.update(c(4, 12., 8., true)), Availability::Gap);
        assert_eq!(m.status().gap_count, 1);
    }
    #[test]
    fn pivots_create_provenance_rich_zones_and_bound_storage() {
        let mut m = MarketStructureModel::new(Config {
            pivot_left: 1,
            pivot_right: 1,
            max_bars: 4,
            max_structures: 8,
            ..Config::default()
        });
        for (i, (h, l)) in [
            (10., 8.),
            (12., 9.),
            (11., 8.),
            (10., 7.),
            (9., 8.),
            (11., 9.),
            (10., 8.),
            (12., 9.),
            (11., 8.),
        ]
        .into_iter()
        .enumerate()
        {
            m.update(c(i as u64, h, l, true));
        }
        let s = m.snapshot_at(u64::MAX);
        assert!(s.zones.iter().all(|z| z.source_timeframe_ms > 0
            && z.formation_at_ms <= z.first_observed_at_ms
            && z.upper > z.lower));
        assert!(m.bars.len() <= 4);
        assert!(s.zones.len() <= 8);
        assert!(m.history.iter().any(|snapshot| {
            snapshot.swings.iter().any(|x| {
                x.class == SwingClass::HH
                    || x.class == SwingClass::LL
                    || x.class == SwingClass::HL
                    || x.class == SwingClass::LH
            })
        }));
    }
    #[test]
    fn restart_and_stale_are_explicit() {
        let mut m = model();
        assert_eq!(m.status().availability, Availability::Restarted);
        m.update(c(0, 11., 9., true));
        m.update(c(1, 11., 9., false));
        assert_eq!(m.status().availability, Availability::DevelopingOnly);
        assert_eq!(
            m.snapshot_at(10 * 60_000).status.availability,
            Availability::Stale
        );
        assert_eq!(
            result_at(&m.snapshot_at(10 * 60_000), "REV-2BAR:v1").result,
            ReversalResult::Unavailable(Availability::Stale)
        );
        assert_eq!(
            continuation_at(&m.snapshot_at(10 * 60_000), "CONT-IB:v1").result,
            ContinuationResult::Unavailable(Availability::Stale)
        );
    }

    #[test]
    fn past_snapshot_does_not_include_future_zone_lifecycle_or_interactions() {
        let mut m = model();
        m.update(c(0, 10., 8., true));
        m.update(c(1, 12., 9., true));
        m.update(c(2, 11., 8., true)); // confirms the high pivot and creates its zone
        let confirmed_at = c(2, 11., 8., true).close_time_ms;
        let before_touch = m.snapshot_at(confirmed_at);
        assert_eq!(before_touch.zones.len(), 1);
        assert_eq!(before_touch.zones[0].lifecycle, Lifecycle::Active);
        assert_eq!(before_touch.zones[0].interactions, 0);

        m.update(c(3, 50., 9., true)); // future close breaks the resistance zone
        let after_break = m.snapshot_at(c(3, 50., 9., true).close_time_ms);
        assert_eq!(after_break.zones[0].lifecycle, Lifecycle::Broken);
        assert!(after_break.zones[0].interactions > before_touch.zones[0].interactions);

        let replayed = m.snapshot_at(confirmed_at);
        assert_eq!(replayed.zones[0].lifecycle, Lifecycle::Active);
        assert_eq!(replayed.zones[0].interactions, 0);
        assert_eq!(replayed.zones[0].last_interaction_at_ms, None);
    }

    #[test]
    fn swing_invalidation_is_causal_and_disables_the_breached_level() {
        let mut m = model();
        m.update(c(0, 10.0, 8.0, true));
        m.update(c(1, 12.0, 9.0, true));
        m.update(c(2, 11.0, 8.0, true));
        let pivot_time = c(1, 12.0, 9.0, true).close_time_ms;
        let confirmed = m
            .snapshot_at(c(2, 11.0, 8.0, true).close_time_ms)
            .swings
            .into_iter()
            .find(|swing| swing.kind == SwingKind::High && swing.occurrence_at_ms == pivot_time)
            .expect("right-side confirmation exposes the high pivot");
        assert_eq!(confirmed.invalidated_at_ms, None);

        let breach = c(3, 14.0, 12.0, true);
        m.update(breach);
        let prior = m.snapshot_at(c(2, 11.0, 8.0, true).close_time_ms);
        let after = m.snapshot_at(breach.close_time_ms);
        assert_eq!(
            prior
                .swings
                .iter()
                .find(|swing| swing.kind == SwingKind::High && swing.occurrence_at_ms == pivot_time)
                .and_then(|swing| swing.invalidated_at_ms),
            None
        );
        assert_eq!(
            after
                .swings
                .iter()
                .find(|swing| swing.kind == SwingKind::High && swing.occurrence_at_ms == pivot_time)
                .and_then(|swing| swing.invalidated_at_ms),
            Some(breach.close_time_ms)
        );
        let broken_level_events = m
            .events
            .iter()
            .filter(|event| {
                event.level == 12.0
                    && matches!(
                        event.kind,
                        StructureEventKind::BosUp | StructureEventKind::ChochUp
                    )
            })
            .count();
        m.update(c(4, 15.0, 13.0, true));
        assert_eq!(
            m.events
                .iter()
                .filter(|event| {
                    event.level == 12.0
                        && matches!(
                            event.kind,
                            StructureEventKind::BosUp | StructureEventKind::ChochUp
                        )
                })
                .count(),
            broken_level_events,
            "a breached swing level must not continue generating structure events"
        );
    }

    #[test]
    fn past_snapshot_range_through_time_does_not_move_forward() {
        let mut m = model();
        for i in 0..6 {
            m.update(c(i, 10.0 + (i % 2) as f64, 8.0 + (i % 2) as f64, true));
        }
        let range_time = c(5, 11., 9., true).close_time_ms;
        let at_creation = m.snapshot_at(range_time);
        assert_eq!(at_creation.ranges.len(), 1);
        assert_eq!(at_creation.ranges[0].through_ms, range_time);

        m.update(c(6, 10., 8., true));
        assert!(m.ranges.back().unwrap().through_ms > range_time);
        let replayed = m.snapshot_at(range_time);
        assert_eq!(replayed.ranges[0].through_ms, range_time);
    }

    #[test]
    fn gap_clears_active_levels_before_new_events_can_be_derived() {
        let mut m = model();
        for (i, (high, low)) in [(10., 8.), (12., 9.), (11., 8.)].into_iter().enumerate() {
            m.update(c(i as u64, high, low, true));
        }
        let old_pivot_time = c(1, 12., 9., true).close_time_ms;
        assert!(
            m.swings
                .iter()
                .any(|s| s.occurrence_at_ms == old_pivot_time)
        );

        assert_eq!(m.update(c(5, 11., 9., true)), Availability::Gap);
        assert!(
            m.swings
                .iter()
                .all(|s| { s.developing && s.occurrence_at_ms != old_pivot_time })
        );
        assert!(m.zones.is_empty());
        assert!(m.events.is_empty());
        m.update(c(6, 10., 8., true));
        m.update(c(7, 9., 7., true));
        assert!(m.events.is_empty());
        assert!(
            !m.swings
                .iter()
                .any(|s| s.occurrence_at_ms == old_pivot_time)
        );
        let after_gap = m.snapshot_at(c(5, 11., 9., true).close_time_ms);
        assert!(
            after_gap
                .swings
                .iter()
                .all(|s| s.developing && s.occurrence_at_ms != old_pivot_time)
        );
    }

    #[test]
    fn cont_squeeze_matches_bullish_and_bearish_with_causal_windows() {
        for (bullish, expected) in [
            (true, ContinuationDirection::Bullish),
            (false, ContinuationDirection::Bearish),
        ] {
            let bars = squeeze_fixture(bullish);
            let mut m = MarketStructureModel::new(Config {
                stale_after_ms: 2_000_000,
                ..Config::default()
            });
            for bar in bars.iter().copied() {
                m.update(bar);
            }
            let assessment = squeeze_assessment(&m);
            assert_eq!(assessment.result, ContinuationResult::Match);
            assert_eq!(assessment.direction, Some(expected));
            assert_eq!(assessment.bars_required, SQUEEZE_BARS_REQUIRED);
            assert_eq!(
                assessment.observed_at_ms,
                bars.last().map(|bar| bar.close_time_ms)
            );
            for existing in ["CONT-IB:v1", "CONT-NR4:v1", "NR7:v1"] {
                assert!(
                    m.snapshot_at(u64::MAX)
                        .continuations
                        .iter()
                        .any(|item| item.detector_id == existing)
                );
            }
        }
    }

    #[test]
    fn cont_squeeze_thresholds_are_inclusive_and_outside_values_fail() {
        assert!(squeeze_compression_matches(0.70, 1.0));
        assert!(!squeeze_compression_matches(0.700_001, 1.0));
        assert!(squeeze_expansion_matches(1.50, 1.0));
        assert!(!squeeze_expansion_matches(1.499_999, 1.0));
        assert!(squeeze_volume_matches(20.0, 10.0));
        assert!(!squeeze_volume_matches(19.999, 10.0));
        assert!(!squeeze_volume_matches(20.0, 0.0));
        assert!(!squeeze_volume_matches(0.0, 10.0));
        assert!(squeeze_flow_matches(0.30, 1));
        assert!(!squeeze_flow_matches(0.299_999, 1));
        assert!(squeeze_flow_matches(-0.30, -1));
        assert!(!squeeze_flow_matches(-0.299_999, -1));

        let mut tied_ranges = squeeze_fixture(true);
        let tie_range = tied_ranges[18].high - tied_ranges[18].low;
        tied_ranges[19].low = tied_ranges[19].high - tie_range;
        assert!(
            !squeeze_match(&tied_ranges),
            "pre-break ranges must contract strictly"
        );

        let mut no_break = squeeze_fixture(true);
        no_break.last_mut().unwrap().close = 101.0;
        assert!(
            !squeeze_match(&no_break),
            "the close must exceed the prior high strictly"
        );
    }

    #[test]
    fn cont_squeeze_missing_or_nonfinite_required_data_is_unavailable() {
        let mut bars = squeeze_fixture(true);
        bars.last_mut().unwrap().signed_flow = None;
        let mut m = MarketStructureModel::new(Config::default());
        for bar in bars {
            m.update(bar);
        }
        assert_eq!(
            squeeze_assessment(&m).result,
            ContinuationResult::Unavailable(Availability::MissingRequiredData)
        );

        let mut zero_current_volume = squeeze_fixture(true);
        zero_current_volume.last_mut().unwrap().volume = 0.0;
        let mut zero_volume_model = MarketStructureModel::new(Config::default());
        for bar in zero_current_volume {
            zero_volume_model.update(bar);
        }
        assert_eq!(
            squeeze_assessment(&zero_volume_model).result,
            ContinuationResult::Unavailable(Availability::MissingRequiredData)
        );

        let mut empty_baseline = squeeze_fixture(true);
        for bar in empty_baseline.iter_mut().take(11) {
            bar.volume = 0.0;
        }
        let mut empty_baseline_model = MarketStructureModel::new(Config::default());
        for bar in empty_baseline {
            empty_baseline_model.update(bar);
        }
        assert_eq!(
            squeeze_assessment(&empty_baseline_model).result,
            ContinuationResult::Unavailable(Availability::MissingRequiredData)
        );

        for (mut bad_bars, make_flow_invalid) in [
            (squeeze_fixture(true), false),
            (squeeze_fixture(true), true),
        ] {
            let last = bad_bars.last_mut().unwrap();
            if make_flow_invalid {
                last.signed_flow = Some(f64::NAN);
            } else {
                last.volume = f64::INFINITY;
            }
            let mut invalid_model = MarketStructureModel::new(Config::default());
            for bar in bad_bars {
                invalid_model.update(bar);
            }
            assert_eq!(
                squeeze_assessment(&invalid_model).result,
                ContinuationResult::Unavailable(Availability::InvalidInput)
            );
        }
    }

    #[test]
    fn cont_squeeze_warmup_developing_gap_stale_and_as_of_are_explicit() {
        let bars = squeeze_fixture(true);
        let mut m = MarketStructureModel::new(Config {
            stale_after_ms: 120_000,
            ..Config::default()
        });
        for bar in bars.iter().take(SQUEEZE_BARS_REQUIRED - 1).copied() {
            m.update(bar);
        }
        assert_eq!(
            squeeze_assessment(&m).result,
            ContinuationResult::Unavailable(Availability::WarmingUp)
        );
        let before_break = bars[SQUEEZE_BARS_REQUIRED - 2].close_time_ms;
        m.update(*bars.last().unwrap());
        assert_eq!(
            continuation_at(&m.snapshot_at(before_break), SQUEEZE_DETECTOR_ID).result,
            ContinuationResult::Unavailable(Availability::WarmingUp)
        );
        assert_eq!(squeeze_assessment(&m).result, ContinuationResult::Match);

        let developing = candle_ohlc(22, 100.0, 103.0, 100.0, 102.0, false);
        m.update(developing);
        assert_eq!(
            squeeze_assessment(&m).result,
            ContinuationResult::Unavailable(Availability::DevelopingOnly)
        );
        let latest_closed = bars.last().unwrap().close_time_ms;
        assert_eq!(
            continuation_at(&m.snapshot_at(latest_closed + 120_001), SQUEEZE_DETECTOR_ID).result,
            ContinuationResult::Unavailable(Availability::Stale)
        );

        let mut gap_model = MarketStructureModel::new(Config {
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        for bar in bars {
            gap_model.update(bar);
        }
        gap_model.update(candle_ohlc(30, 100.0, 101.0, 99.0, 100.0, true));
        assert_eq!(
            squeeze_assessment(&gap_model).result,
            ContinuationResult::Unavailable(Availability::Gap)
        );
    }

    #[test]
    fn rev123_requires_confirmed_shared_pivots_and_completed_point2_break() {
        let bullish = reversal_123_model(true, 106.0, 8).current_reversal_123_assessment();
        assert_eq!(bullish.detector_id, REVERSAL_123_DETECTOR_ID);
        assert_eq!(bullish.result, ReversalResult::Match);
        assert_eq!(bullish.direction, Some(ReversalDirection::Bullish));
        assert_eq!(bullish.point1, Some((2, 90.0)));
        assert_eq!(bullish.point2, Some((3, 105.0)));
        assert_eq!(bullish.point3, Some((5, 96.0)));
        assert_eq!(bullish.invalidation_level, Some(90.0));
        assert_eq!(bullish.confirmed_at_ms, Some(9 * 60_000 - 1));

        let bearish = reversal_123_model(false, 94.0, 8).current_reversal_123_assessment();
        assert_eq!(bearish.result, ReversalResult::Match);
        assert_eq!(bearish.direction, Some(ReversalDirection::Bearish));
        assert_eq!(bearish.point1, Some((2, 110.0)));
        assert_eq!(bearish.point2, Some((3, 95.0)));
        assert_eq!(bearish.point3, Some((5, 104.0)));
        assert_eq!(bearish.invalidation_level, Some(110.0));
    }

    #[test]
    fn rev123_rejects_unconfirmed_invalidated_and_expired_setups() {
        let not_confirmed = reversal_123_model(true, 104.0, 8).current_reversal_123_assessment();
        assert_eq!(not_confirmed.result, ReversalResult::NoMatch);
        assert_eq!(not_confirmed.confirmed_at_ms, None);

        let equal_point2 = reversal_123_model(true, 105.0, 8).current_reversal_123_assessment();
        assert_eq!(equal_point2.result, ReversalResult::NoMatch);
        assert_eq!(equal_point2.confirmed_at_ms, None);

        let renewed_extreme = reversal_123_model(true, 89.0, 8).current_reversal_123_assessment();
        assert_eq!(renewed_extreme.result, ReversalResult::NoMatch);
        assert_eq!(renewed_extreme.confirmed_at_ms, None);

        let expired = reversal_123_model(true, 106.0, 27).current_reversal_123_assessment();
        assert_eq!(expired.result, ReversalResult::NoMatch);
        assert_eq!(expired.expiry_at_ms, Some(5 + 60_000 + 20 * 60_000));
        assert_eq!(expired.confirmed_at_ms, None);

        let mut gap = reversal_123_model(true, 106.0, 8);
        gap.status.availability = Availability::Gap;
        let unavailable = gap.current_reversal_123_assessment();
        assert_eq!(
            unavailable.result,
            ReversalResult::Unavailable(Availability::Gap)
        );
        assert_eq!(unavailable.point1, None);
    }

    #[test]
    fn history_shares_unchanged_collections_and_checkpoint_replays_exactly() {
        let mut model = MarketStructureModel::new(Config::default());
        let mut expected = Vec::new();
        for index in 0..40_u64 {
            let phase = (index % 40) as i32 - 20;
            let open = 100.0 + phase as f64 * 0.025;
            let close = open + if index % 2 == 0 { 0.025 } else { -0.025 };
            let high = open.max(close) + 0.025;
            let low = open.min(close) - 0.025;
            // The intentional missing interval verifies that gap snapshots retain their own
            // causal status while unchanged detector collections remain shared.
            let open_time_ms = index * 60_000 + u64::from(index >= 20) * 60_000;
            let candle = Candle {
                open_time_ms,
                close_time_ms: open_time_ms + 59_999,
                open,
                high,
                low,
                close,
                volume: 100.0 + (index % 7) as f64,
                signed_flow: Some(if index % 2 == 0 { 0.1 } else { -0.1 }),
                closed: true,
            };
            model.update(candle);
            expected.push((candle.close_time_ms, model.current_snapshot()));
        }
        assert_eq!(model.history.len(), expected.len());
        let mut shared_collection_count = 0;
        for pair in model.history.as_slices().0.windows(2) {
            if pair[0].swings == pair[1].swings {
                assert!(Arc::ptr_eq(&pair[0].swings, &pair[1].swings));
                shared_collection_count += 1;
            } else {
                assert!(!Arc::ptr_eq(&pair[0].swings, &pair[1].swings));
            }
            if pair[0].zones == pair[1].zones {
                assert!(Arc::ptr_eq(&pair[0].zones, &pair[1].zones));
                shared_collection_count += 1;
            }
        }
        assert!(shared_collection_count > 0);
        for (at, snapshot) in &expected {
            let actual = model.snapshot_at(*at);
            assert_eq!(&actual, snapshot);
            assert_eq!(
                bincode::serialize(&actual).unwrap(),
                bincode::serialize(snapshot).unwrap()
            );
        }

        let checkpoint = model.checkpoint_bytes().expect("valid bounded checkpoint");
        let replayed = MarketStructureModel::from_checkpoint_bytes(&checkpoint)
            .expect("shared history checkpoint decodes");
        for (at, snapshot) in expected {
            assert_eq!(replayed.snapshot_at(at), snapshot);
        }
    }
}
