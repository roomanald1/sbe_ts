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
        }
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
}
