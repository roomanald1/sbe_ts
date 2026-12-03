//! Bounded, causal market structure derived from candles already owned by FeedHandlers.
//!
//! The model deliberately accepts candle values rather than acquiring them. Every published
//! structure carries event-time provenance; `known_at_ms` on queries prevents replay from
//! observing facts that were confirmed later.

use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelStatus {
    pub availability: Availability,
    pub observed_at_ms: Option<u64>,
    pub last_closed_at_ms: Option<u64>,
    pub gap_count: u64,
    pub rejected_out_of_order: u64,
    pub restart_generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwingKind {
    High,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwingClass {
    HH,
    HL,
    LH,
    LL,
    EqualHigh,
    EqualLow,
    Unclassified,
}

#[derive(Clone, Debug, PartialEq)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneKind {
    Support,
    Resistance,
    SupplyHypothesis,
    DemandHypothesis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    Developing,
    Active,
    Broken,
    Reclaimed,
    Expired,
}

#[derive(Clone, Debug, PartialEq)]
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

#[derive(Clone, Debug, PartialEq)]
pub struct Trendline {
    pub from: (u64, f64),
    pub to: (u64, f64),
    pub kind: SwingKind,
    pub confirmed_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub lower: Trendline,
    pub upper: Trendline,
    pub confirmed_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PriceRange {
    pub lower: f64,
    pub upper: f64,
    pub from_ms: u64,
    pub through_ms: u64,
    pub interactions: u32,
    pub lifecycle: Lifecycle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq)]
pub struct StructureEvent {
    pub kind: StructureEventKind,
    pub level: f64,
    pub occurred_at_ms: u64,
    pub detected_at_ms: u64,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelPeriod {
    Session,
    Day,
    Week,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PeriodLevels {
    pub period: LevelPeriod,
    pub starts_at_ms: u64,
    pub observed_at_ms: u64,
    pub high: f64,
    pub low: f64,
    pub closed: bool,
}

#[derive(Clone, Debug, PartialEq)]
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
}

/// Versioned detector output. These are descriptive hypotheses, never trade instructions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReversalResult {
    Unavailable(Availability),
    NoMatch,
    Match,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReversalDirection {
    Bullish,
    Bearish,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandleReversalAssessment {
    /// Stable detector ID, including rule version.
    pub detector_id: &'static str,
    pub result: ReversalResult,
    pub direction: Option<ReversalDirection>,
    pub observed_at_ms: Option<u64>,
    pub bars_required: usize,
}

/// Point geometry for a causal 1-2-3 reversal hypothesis. Prices are observations,
/// not selected order levels or profitability claims.
#[derive(Clone, Debug, PartialEq)]
pub struct Reversal123Assessment {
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

const REVERSAL_123_DETECTOR_ID: &str = "REV-123:v1";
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuationResult {
    Unavailable(Availability),
    NoMatch,
    Match,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuationDirection {
    Bullish,
    Bearish,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContinuationAssessment {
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
}

/// A causal, descriptive REV-SFP assessment over shared swing/sweep/reclaim events.
/// `Match` means only that completed OHLC penetrated and reclaimed a confirmed swing.
#[derive(Clone, Debug, PartialEq)]
pub struct SwingFailureAssessment {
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
const ALL_CONTINUATION_DETECTORS: [(&str, usize); 6] = [
    ("CONT-IB:v1", 3),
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

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
pub struct MarketStructureModel {
    config: Config,
    bars: VecDeque<Candle>,
    status: ModelStatus,
    swings: VecDeque<Swing>,
    zones: VecDeque<Zone>,
    trendlines: VecDeque<Trendline>,
    channels: VecDeque<Channel>,
    ranges: VecDeque<PriceRange>,
    events: VecDeque<StructureEvent>,
    periods: VecDeque<PeriodLevels>,
    /// Exact bounded as-of views avoid exposing later lifecycle counters in replay queries.
    history: VecDeque<StructureSnapshot>,
    next_id: u64,
    trend: i8,
    pending_sweep: Option<(SwingKind, f64, u64)>,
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

    pub fn status(&self) -> &ModelStatus {
        &self.status
    }

    /// Ingest one FeedHandlers candle. A duplicate/out-of-order bar is rejected and visible.
    pub fn update(&mut self, candle: Candle) -> Availability {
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
                .cloned()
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
            return empty;
        };
        let mut snapshot = snapshot.clone();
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
                        .or_else(|| matched_h1h2.map(|matched| matched.boundary_level)),
                    breakout_at_ms: matched_geometry
                        .map(|matched| matched.breakout_at_ms)
                        .or_else(|| matched_h1h2.map(|matched| matched.signal_at_ms)),
                    retest_at_ms: matched_geometry.map(|matched| matched.retest_at_ms),
                    atr_at_breakout: matched_geometry.map(|matched| matched.atr_at_breakout),
                    retest_tolerance_atr: (*detector_id == BREAKOUT_PULLBACK_DETECTOR_ID)
                        .then_some(BREAKOUT_PULLBACK_RETEST_TOLERANCE_ATR)
                        .filter(|_| matched_geometry.is_some()),
                    expiry_at_ms: matched_geometry
                        .map(|matched| matched.expiry_at_ms)
                        .or_else(|| matched_h1h2.map(|matched| matched.expiry_at_ms)),
                    attempt_number: matched_h1h2.map(|matched| matched.attempt_number),
                    trend_swing_occurrence_at_ms: matched_h1h2
                        .map(|matched| matched.trend_swing_occurrence_at_ms),
                    trend_swing_confirmation_at_ms: matched_h1h2
                        .map(|matched| matched.trend_swing_confirmation_at_ms),
                    countertrend_close_at_ms: matched_h1h2
                        .map(|matched| matched.countertrend_close_at_ms),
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
        self.history.push_back(self.current_snapshot());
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
}
