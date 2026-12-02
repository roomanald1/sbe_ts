fn update_live_bar_series(
    bars: &mut VecDeque<SignalBar>,
    trade_ids: &mut HashSet<String>,
    timestamp: u64,
    price: f64,
    trade: Option<(f64, bool, Option<&str>)>,
    interval_ms: u64,
    retention: usize,
) {
    let bucket_start = timestamp / interval_ms * interval_ms;
    if bars
        .back()
        .is_some_and(|bar| bucket_start < bar.start_timestamp_ms)
    {
        // Closed bars are immutable. Late feed events remain available to
        // existing signal logic but cannot rewrite chart/setup history.
        return;
    }
    if bars
        .back()
        .is_none_or(|bar| bucket_start > bar.start_timestamp_ms)
    {
        let gap_before_bars = bars.back_mut().map_or(0, |previous| {
            previous.closed = true;
            bucket_start
                .saturating_sub(previous.start_timestamp_ms)
                .saturating_div(interval_ms)
                .saturating_sub(1)
        });
        trade_ids.clear();
        bars.push_back(SignalBar {
            start_timestamp_ms: bucket_start,
            open: price,
            high: price,
            low: price,
            close: price,
            base_volume: 0.0,
            quote_volume: 0.0,
            taker_buy_volume: 0.0,
            taker_sell_volume: 0.0,
            trade_volume_observed: false,
            closed: false,
            gap_before_bars,
            volume_idempotent: true,
            open_timestamp_ms: timestamp,
            close_timestamp_ms: timestamp,
        });
        while bars.len() > retention {
            bars.pop_front();
        }
    }
    if trade
        .and_then(|(_, _, trade_id)| trade_id)
        .is_some_and(|trade_id| trade_ids.contains(trade_id))
    {
        return;
    }
    let Some(bar) = bars.back_mut() else {
        return;
    };
    bar.high = bar.high.max(price);
    bar.low = bar.low.min(price);
    if timestamp < bar.open_timestamp_ms {
        bar.open_timestamp_ms = timestamp;
        bar.open = price;
    }
    if timestamp >= bar.close_timestamp_ms {
        bar.close_timestamp_ms = timestamp;
        bar.close = price;
    }
    if let Some((size, is_buy, trade_id)) = trade {
        bar.trade_volume_observed = true;
        let Some(trade_id) = trade_id.filter(|id| !id.is_empty()) else {
            bar.volume_idempotent = false;
            bar.base_volume += size;
            bar.quote_volume += price * size;
            if is_buy {
                bar.taker_buy_volume += size;
            } else {
                bar.taker_sell_volume += size;
            }
            return;
        };
        if trade_ids.len() >= LIVE_BAR_TRADE_ID_LIMIT {
            bar.volume_idempotent = false;
            return;
        }
        trade_ids.insert(trade_id.to_owned());
        bar.base_volume += size;
        bar.quote_volume += price * size;
        if is_buy {
            bar.taker_buy_volume += size;
        } else {
            bar.taker_sell_volume += size;
        }
    }
}

impl SignalEngine {
    fn ingest_structure_trade(
        &mut self,
        timestamp: u64,
        price: f64,
        size: f64,
        is_buy: bool,
        trade_id: Option<&str>,
    ) {
        const INTERVAL_MS: u64 = 60_000;
        const MAX_TRADE_IDS_PER_BAR: usize = 65_536;
        const CLEAN_RECOVERY_BARS: u8 = 16;
        let bucket = timestamp / INTERVAL_MS * INTERVAL_MS;
        if self.structure_suppressed_bucket.is_some_and(|suppressed| bucket <= suppressed) {
            if self.structure_last_trade_at.is_none_or(|last| timestamp >= last) {
                self.structure_last_trade_at = Some(timestamp);
            }
            return;
        }
        if self.structure_suppressed_bucket.is_some() {
            self.structure_suppressed_bucket = None;
        }
        if self.structure_last_trade_at.is_some_and(|last| timestamp < last) {
            self.structure_input_availability = Some(crate::market_structure::Availability::OutOfOrder);
            self.structure_model = crate::market_structure::MarketStructureModel::new(
                crate::market_structure::Config::default(),
            );
            self.structure_clean_bars_since_reset = 0;
            self.structure_reset_generation = self.structure_reset_generation.saturating_add(1);
            self.structure_last_completed_at = None;
            self.structure_last_volume_complete = None;
            if self.structure_current_bar.is_some_and(|bar| bucket == bar.start_ms) {
                self.structure_current_bar = None;
                self.structure_trade_ids.clear();
                self.structure_suppressed_bucket = Some(bucket);
            }
            return;
        }
        let mut completed = None;
        if self.structure_current_bar.is_some_and(|bar| bucket < bar.start_ms) {
            self.structure_input_availability = Some(crate::market_structure::Availability::OutOfOrder);
            return;
        }
        if self.structure_current_bar.is_some_and(|bar| bucket > bar.start_ms) {
            completed = self.structure_current_bar.take();
            self.structure_trade_ids.clear();
        }

        let identified_id = trade_id.filter(|id| !id.is_empty());
        let volume_event_complete = if let Some(id) = identified_id {
            if self.structure_trade_ids.contains(id) {
                return;
            }
            if self.structure_trade_ids.len() < MAX_TRADE_IDS_PER_BAR {
                self.structure_trade_ids.insert(id.to_owned());
                true
            } else {
                false
            }
        } else {
            false
        };
        self.structure_last_trade_at = Some(timestamp);

        match self.structure_current_bar.as_mut() {
            Some(bar) => {
                bar.high = bar.high.max(price);
                bar.low = bar.low.min(price);
                bar.close = price;
                if bar.volume_complete && volume_event_complete {
                    bar.volume += size;
                    bar.signed_volume += if is_buy { size } else { -size };
                } else {
                    // Incomplete IDs make the entire candle's volume and flow unprovable.
                    bar.volume_complete = false;
                }
            }
            None => {
                self.structure_current_bar = Some(StructureTradeBar {
                    start_ms: bucket,
                    open: price,
                    high: price,
                    low: price,
                    close: price,
                    volume: if volume_event_complete { size } else { 0.0 },
                    signed_volume: if volume_event_complete && is_buy { size } else if volume_event_complete { -size } else { 0.0 },
                    volume_complete: volume_event_complete,
                });
            }
        }
        if let Some(bar) = completed {
            // Keep the source candle's actual one-minute bounds in the model so
            // gap detection remains correct. Track the later knowledge time
            // separately for causal projection.
            let close_time_ms = bar.start_ms.saturating_add(INTERVAL_MS - 1);
            self.structure_model.update(crate::market_structure::Candle {
                open_time_ms: bar.start_ms,
                close_time_ms,
                open: bar.open,
                high: bar.high,
                low: bar.low,
                close: bar.close,
                volume: if bar.volume_complete { bar.volume } else { 0.0 },
                signed_flow: (bar.volume_complete && bar.volume > 0.0)
                    .then_some(bar.signed_volume / bar.volume),
                closed: true,
            });
            self.structure_last_completed_at = Some(timestamp);
            self.structure_last_volume_complete = Some(bar.volume_complete);
            if bar.volume_complete {
                self.structure_clean_bars_since_reset = self.structure_clean_bars_since_reset.saturating_add(1);
            } else {
                self.structure_clean_bars_since_reset = 0;
            }
            if self.structure_input_availability == Some(crate::market_structure::Availability::OutOfOrder)
                && self.structure_clean_bars_since_reset >= CLEAN_RECOVERY_BARS
            {
                self.structure_input_availability = None;
            }
        }
    }

    fn structure_projection(&self, now: u64) -> (Vec<StructureReversalProjection>, Vec<StructureContinuationProjection>) {
        use crate::market_structure::{ContinuationResult, ReversalResult};
        let snapshot = self.structure_model.snapshot_at(now);
        let availability = self.structure_input_availability.unwrap_or(snapshot.status.availability);
        let not_yet_known = self.structure_last_completed_at.is_some_and(|known_at| now < known_at);
        let force_unavailable = not_yet_known || self.structure_input_availability.is_some();
        let market_stream_status = structure_market_stream_label(
            self.structure_input_availability,
            self.structure_last_trade_at.is_some_and(|last| now.saturating_sub(last) > 120_000),
            self.structure_current_bar.is_some(),
        ).to_owned();
        let volume_status = match self.structure_last_volume_complete {
            Some(true) => "complete",
            Some(false) | None => "unknown",
        }.to_owned();
        let reversals = snapshot.candle_reversals.into_iter().map(|a| {
            let (result, direction, own_availability) = if force_unavailable {
                ("unavailable", None, self.structure_input_availability.unwrap_or(crate::market_structure::Availability::WarmingUp))
            } else { match a.result {
                ReversalResult::Unavailable(status) => ("unavailable", None, status),
                ReversalResult::NoMatch => ("no_match", None, availability),
                ReversalResult::Match => ("match", a.direction.map(|d| match d {
                    crate::market_structure::ReversalDirection::Bullish => "bullish".to_owned(),
                    crate::market_structure::ReversalDirection::Bearish => "bearish".to_owned(),
                }), availability),
            }};
            StructureReversalProjection {
                detector_id: a.detector_id.to_owned(), result: result.to_owned(), direction,
                timeframe_ms: 60_000, availability: structure_availability_label(own_availability).to_owned(), observed_at_ms: self.structure_last_completed_at,
                market_stream_status: market_stream_status.clone(),
                volume_status: volume_status.clone(),
                gap_count: snapshot.status.gap_count,
                rejected_out_of_order: snapshot.status.rejected_out_of_order,
                restart_generation: snapshot.status.restart_generation.saturating_add(self.structure_reset_generation),
            }
        }).collect();
        let continuations = snapshot.continuations.into_iter().map(|a| {
            let (result, direction, own_availability) = if force_unavailable {
                ("unavailable", None, self.structure_input_availability.unwrap_or(crate::market_structure::Availability::WarmingUp))
            } else { match a.result {
                ContinuationResult::Unavailable(status) => ("unavailable", None, status),
                ContinuationResult::NoMatch => ("no_match", None, availability),
                ContinuationResult::Match => ("match", a.direction.map(|d| match d {
                    crate::market_structure::ContinuationDirection::Bullish => "bullish".to_owned(),
                    crate::market_structure::ContinuationDirection::Bearish => "bearish".to_owned(),
                }), availability),
            }};
            StructureContinuationProjection {
                detector_id: a.detector_id.to_owned(), result: result.to_owned(), direction,
                timeframe_ms: 60_000, availability: structure_availability_label(own_availability).to_owned(), observed_at_ms: self.structure_last_completed_at,
                market_stream_status: market_stream_status.clone(),
                volume_status: volume_status.clone(),
                gap_count: snapshot.status.gap_count,
                rejected_out_of_order: snapshot.status.rejected_out_of_order,
                restart_generation: snapshot.status.restart_generation.saturating_add(self.structure_reset_generation),
            }
        }).collect();
        (reversals, continuations)
    }

    fn record_bar_sample(
        &mut self,
        timestamp: u64,
        price: f64,
        trade: Option<(f64, bool, Option<&str>)>,
    ) {
        if !price.is_finite() || price <= 0.0 {
            return;
        }
        for &(interval_seconds, interval_ms, retention) in &LIVE_BAR_INTERVALS {
            let bars = self.live_bars.entry(interval_seconds).or_default();
            let trade_ids = self
                .current_bar_trade_ids
                .entry(interval_seconds)
                .or_default();
            update_live_bar_series(
                bars,
                trade_ids,
                timestamp,
                price,
                trade,
                interval_ms,
                retention,
            );
        }
    }

    pub fn live_bars(&self) -> Vec<SignalBar> {
        self.live_bars_for_interval(60).unwrap_or_default()
    }

    /// `None` means the interval is unsupported; an empty vector means the
    /// interval is supported but no live bars have arrived in this process.
    pub fn live_bars_for_interval(&self, interval_seconds: u16) -> Option<Vec<SignalBar>> {
        LIVE_BAR_INTERVALS
            .iter()
            .any(|(interval, _, _)| *interval == interval_seconds)
            .then(|| {
                self.live_bars
                    .get(&interval_seconds)
                    .map(|bars| bars.iter().cloned().collect())
                    .unwrap_or_default()
            })
    }

    /// Return the bounded set of currently detected research candidates. These
    /// retain detector IDs and metrics, but source-record IDs are unavailable
    /// from the in-memory SignalBar lineage today.
    pub fn research_setup_candidates(&self, symbol: &str) -> Vec<ResearchSetupCandidate> {
        let mut candidates = Vec::with_capacity(3);
        if let Some(candidate) = self.sweep_reclaim_candidate(symbol) {
            candidates.push(ResearchSetupCandidate {
                setup_id: candidate.setup_id.clone(),
                setup_type: candidate.setup_type.clone(),
                version: candidate.version.clone(),
                symbol: candidate.symbol.clone(),
                direction: candidate.direction.clone(),
                interval_seconds: candidate.interval_seconds,
                decision_bar_timestamp_ms: candidate.decision_bar_timestamp_ms,
                stage: candidate.stage.clone(),
                source_record_ids: None,
                source_coverage: "unknown_incomplete".to_owned(),
                details: ResearchSetupDetails::SweepReclaim(candidate),
            });
        }
        if let Some(candidate) = self.compression_breakout_candidate(symbol) {
            candidates.push(ResearchSetupCandidate {
                setup_id: candidate.setup_id.clone(),
                setup_type: "compression_breakout".to_owned(),
                version: candidate.version.clone(),
                symbol: candidate.symbol.clone(),
                direction: candidate.direction.clone(),
                interval_seconds: candidate.interval_seconds,
                decision_bar_timestamp_ms: candidate.decision_bar_timestamp_ms,
                stage: candidate.stage.clone(),
                source_record_ids: None,
                source_coverage: "unknown_incomplete".to_owned(),
                details: ResearchSetupDetails::CompressionBreakout(candidate),
            });
        }
        if let Some(candidate) = self.impulse_pullback_candidate(symbol) {
            candidates.push(ResearchSetupCandidate {
                setup_id: candidate.setup_id.clone(),
                setup_type: "impulse_pullback".to_owned(),
                version: candidate.version.clone(),
                symbol: candidate.symbol.clone(),
                direction: candidate.direction.clone(),
                interval_seconds: candidate.interval_seconds,
                decision_bar_timestamp_ms: candidate.decision_bar_timestamp_ms,
                stage: candidate.stage.clone(),
                source_record_ids: None,
                source_coverage: "unknown_incomplete".to_owned(),
                details: ResearchSetupDetails::ImpulsePullback(candidate),
            });
        }
        candidates
    }

    fn minute_bars(&self) -> Option<&VecDeque<SignalBar>> {
        self.live_bars.get(&60)
    }

    /// Detect a research-only sweep/reclaim candidate from the current
    /// developing minute against prior closed bars. This never produces a
    /// Strategy signal or an execution decision.
    pub fn sweep_reclaim_candidate(&self, symbol: &str) -> Option<SetupCandidate> {
        const RANGE_LOOKBACK: usize = 20;
        const ATR_PERIOD: usize = 14;
        const VERSION: &str = "sweep-reclaim-1m:v1";

        let bars = self.minute_bars()?;
        if symbol.trim().is_empty() || bars.len() < RANGE_LOOKBACK + 1 {
            return None;
        }
        let decision = bars.back()?;
        if decision.closed || decision.gap_before_bars > 0 {
            return None;
        }
        let previous = bars
            .iter()
            .skip(bars.len() - RANGE_LOOKBACK - 1)
            .take(RANGE_LOOKBACK)
            .collect::<Vec<_>>();
        if previous
            .iter()
            .any(|bar| !bar.closed || bar.gap_before_bars > 0 || !valid_bar_prices(bar))
            || !valid_bar_prices(decision)
        {
            return None;
        }

        let prior_low = previous
            .iter()
            .map(|bar| bar.low)
            .fold(f64::INFINITY, f64::min);
        let prior_high = previous
            .iter()
            .map(|bar| bar.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let atr_start = previous.len().checked_sub(ATR_PERIOD + 1)?;
        let atr_bars = &previous[atr_start + 1..];
        let mut true_ranges = Vec::with_capacity(ATR_PERIOD);
        for (index, bar) in atr_bars.iter().enumerate() {
            let prior_close = previous[atr_start + index].close;
            true_ranges.push(
                (bar.high - bar.low)
                    .max((bar.high - prior_close).abs())
                    .max((bar.low - prior_close).abs()),
            );
        }
        let atr14 = true_ranges.iter().sum::<f64>() / ATR_PERIOD as f64;
        if !atr14.is_finite() || atr14 <= 0.0 {
            return None;
        }

        let total_range = decision.high - decision.low;
        if !total_range.is_finite() || total_range <= 0.0 {
            return None;
        }
        let lower_wick_fraction =
            (decision.open.min(decision.close) - decision.low).max(0.0) / total_range;
        let upper_wick_fraction =
            (decision.high - decision.open.max(decision.close)).max(0.0) / total_range;
        let long_penetration_atr = (prior_low - decision.low) / atr14;
        let short_penetration_atr = (decision.high - prior_high) / atr14;
        let epsilon = 1e-9;
        let long = long_penetration_atr + epsilon >= 0.10
            && decision.close > prior_low
            && lower_wick_fraction + epsilon >= 0.60;
        let short = short_penetration_atr + epsilon >= 0.10
            && decision.close < prior_high
            && upper_wick_fraction + epsilon >= 0.60;
        let (direction, reference_boundary, penetration_atr, rejection_wick_fraction) =
            match (long, short) {
                (true, false) => ("long", prior_low, long_penetration_atr, lower_wick_fraction),
                (false, true) => (
                    "short",
                    prior_high,
                    short_penetration_atr,
                    upper_wick_fraction,
                ),
                _ => return None,
            };
        Some(SetupCandidate {
            setup_id: format!(
                "{VERSION}:{symbol}:60s:{}:{direction}",
                decision.start_timestamp_ms
            ),
            version: VERSION.to_owned(),
            symbol: symbol.to_owned(),
            interval_seconds: 60,
            decision_bar_timestamp_ms: decision.start_timestamp_ms,
            direction: direction.to_owned(),
            reference_boundary,
            atr14,
            penetration_atr,
            rejection_wick_fraction,
            setup_type: "sweep_reclaim".to_owned(),
            stage: "confirmed_reclaim".to_owned(),
        })
    }

    /// Detect a research-only compression breakout using only observed,
    /// identity-complete trade volume. The decision bar is developing; every
    /// reference statistic comes from prior closed bars.
    pub fn compression_breakout_candidate(
        &self,
        symbol: &str,
    ) -> Option<CompressionBreakoutCandidate> {
        const RANGE_LOOKBACK: usize = 20;
        const ATR_PERIOD: usize = 14;
        const COMPRESSION_BARS: usize = 5;
        const VERSION: &str = "compression-breakout-1m:v1";

        let bars = self.minute_bars()?;
        if symbol.trim().is_empty() || bars.len() < RANGE_LOOKBACK + 1 {
            return None;
        }
        let decision = bars.back()?;
        if decision.closed
            || decision.gap_before_bars > 0
            || !decision.trade_volume_observed
            || !decision.volume_idempotent
            || !valid_bar_prices(decision)
        {
            return None;
        }
        let previous = bars
            .iter()
            .skip(bars.len() - RANGE_LOOKBACK - 1)
            .take(RANGE_LOOKBACK)
            .collect::<Vec<_>>();
        if previous.iter().any(|bar| {
            !bar.closed
                || bar.gap_before_bars > 0
                || !valid_bar_prices(bar)
                || !bar.trade_volume_observed
                || !bar.volume_idempotent
                || !bar.base_volume.is_finite()
                || bar.base_volume <= 0.0
                || !bar.taker_buy_volume.is_finite()
                || !bar.taker_sell_volume.is_finite()
        }) {
            return None;
        }
        let atr_start = previous.len().checked_sub(ATR_PERIOD + 1)?;
        let true_range = |bar: &SignalBar, prior_close: f64| {
            (bar.high - bar.low)
                .max((bar.high - prior_close).abs())
                .max((bar.low - prior_close).abs())
        };
        let atr14 = previous[atr_start + 1..]
            .iter()
            .enumerate()
            .map(|(offset, bar)| true_range(bar, previous[atr_start + offset].close))
            .sum::<f64>()
            / ATR_PERIOD as f64;
        if !atr14.is_finite() || atr14 <= 0.0 {
            return None;
        }
        let compression_start = previous.len().checked_sub(COMPRESSION_BARS + 1)?;
        let compression_atr_ratio = previous[compression_start + 1..]
            .iter()
            .enumerate()
            .map(|(offset, bar)| true_range(bar, previous[compression_start + offset].close))
            .sum::<f64>()
            / COMPRESSION_BARS as f64
            / atr14;
        let mut prior_volumes = previous
            .iter()
            .map(|bar| bar.base_volume)
            .collect::<Vec<_>>();
        prior_volumes.sort_by(f64::total_cmp);
        let median_volume = (prior_volumes[9] + prior_volumes[10]) * 0.5;
        let volume_ratio = decision.base_volume / median_volume;
        let decision_true_range = true_range(decision, previous.last()?.close);
        let expansion_atr = decision_true_range / atr14;
        let total_flow = decision.taker_buy_volume + decision.taker_sell_volume;
        let signed_flow = (total_flow > 0.0)
            .then_some((decision.taker_buy_volume - decision.taker_sell_volume) / total_flow)?;
        let epsilon = 1e-9;
        if !compression_atr_ratio.is_finite()
            || !volume_ratio.is_finite()
            || !expansion_atr.is_finite()
            || !signed_flow.is_finite()
            || compression_atr_ratio > 0.70 + epsilon
            || expansion_atr + epsilon < 1.50
            || volume_ratio + epsilon < 2.0
        {
            return None;
        }

        let prior_high = previous
            .iter()
            .map(|bar| bar.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let prior_low = previous
            .iter()
            .map(|bar| bar.low)
            .fold(f64::INFINITY, f64::min);
        let (direction, stage, reference_boundary) =
            if signed_flow + epsilon >= 0.30 && decision.high > prior_high {
                (
                    "long",
                    if decision.close > prior_high {
                        "close"
                    } else {
                        "breach"
                    },
                    prior_high,
                )
            } else if signed_flow - epsilon <= -0.30 && decision.low < prior_low {
                (
                    "short",
                    if decision.close < prior_low {
                        "close"
                    } else {
                        "breach"
                    },
                    prior_low,
                )
            } else {
                return None;
            };
        Some(CompressionBreakoutCandidate {
            setup_id: format!(
                "{VERSION}:{symbol}:60s:{}:{direction}",
                decision.start_timestamp_ms
            ),
            version: VERSION.to_owned(),
            symbol: symbol.to_owned(),
            interval_seconds: 60,
            decision_bar_timestamp_ms: decision.start_timestamp_ms,
            direction: direction.to_owned(),
            stage: stage.to_owned(),
            reference_boundary,
            atr14,
            compression_atr_ratio,
            expansion_atr,
            volume_ratio,
            signed_flow,
        })
    }

    /// Detect a later-bar pullback after a chronological impulse. A decision
    /// bar that also crosses the impulse extreme is withheld because OHLC
    /// cannot establish whether the retest or breakout happened first.
    pub fn impulse_pullback_candidate(&self, symbol: &str) -> Option<ImpulsePullbackCandidate> {
        const RANGE_LOOKBACK: usize = 20;
        const ATR_PERIOD: usize = 14;
        const IMPULSE_BARS: usize = 5;
        const VERSION: &str = "impulse-pullback-1m:v1";

        let bars = self.minute_bars()?;
        if symbol.trim().is_empty() || bars.len() < RANGE_LOOKBACK + 1 {
            return None;
        }
        let decision = bars.back()?;
        if decision.closed
            || decision.gap_before_bars > 0
            || !decision.trade_volume_observed
            || !decision.volume_idempotent
            || !valid_bar_prices(decision)
        {
            return None;
        }
        let previous = bars
            .iter()
            .skip(bars.len() - RANGE_LOOKBACK - 1)
            .take(RANGE_LOOKBACK)
            .collect::<Vec<_>>();
        if previous
            .iter()
            .any(|bar| !bar.closed || bar.gap_before_bars > 0 || !valid_bar_prices(bar))
        {
            return None;
        }

        let atr_start = previous.len().checked_sub(ATR_PERIOD + 1)?;
        let atr14 = previous[atr_start + 1..]
            .iter()
            .enumerate()
            .map(|(offset, bar)| {
                let prior_close = previous[atr_start + offset].close;
                (bar.high - bar.low)
                    .max((bar.high - prior_close).abs())
                    .max((bar.low - prior_close).abs())
            })
            .sum::<f64>()
            / ATR_PERIOD as f64;
        if !atr14.is_finite() || atr14 <= 0.0 {
            return None;
        }

        let impulse_bars = &previous[previous.len() - IMPULSE_BARS..];
        let (high_index, impulse_high) = impulse_bars
            .iter()
            .enumerate()
            .max_by(|(_, left), (_, right)| left.high.total_cmp(&right.high))?;
        let (low_index, impulse_low) = impulse_bars
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| left.low.total_cmp(&right.low))?;
        let long_base = (high_index > 0)
            .then(|| {
                impulse_bars[..high_index]
                    .iter()
                    .enumerate()
                    .min_by(|(_, left), (_, right)| left.low.total_cmp(&right.low))
            })
            .flatten();
        let short_base = (low_index > 0)
            .then(|| {
                impulse_bars[..low_index]
                    .iter()
                    .enumerate()
                    .max_by(|(_, left), (_, right)| left.high.total_cmp(&right.high))
            })
            .flatten();
        let epsilon = 1e-9;
        let total_flow = decision.taker_buy_volume + decision.taker_sell_volume;
        let signed_flow = (total_flow.is_finite() && total_flow > 0.0)
            .then_some((decision.taker_buy_volume - decision.taker_sell_volume) / total_flow)?;
        if !signed_flow.is_finite() {
            return None;
        }

        if let Some((base_index, base_bar)) = long_base {
            let base_price = base_bar.low;
            let impulse_range = impulse_high.high - base_price;
            let impulse_atr = impulse_range / atr14;
            let retracement_fraction = (impulse_high.high - decision.close) / impulse_range;
            if impulse_range > 0.0
                && impulse_atr + epsilon >= 2.0
                && (0.20 - epsilon..=0.50 + epsilon).contains(&retracement_fraction)
                && signed_flow + epsilon >= 0.30
                && decision.high <= impulse_high.high
            {
                return Some(ImpulsePullbackCandidate {
                    setup_id: format!(
                        "{VERSION}:{symbol}:60s:{}:long",
                        decision.start_timestamp_ms
                    ),
                    version: VERSION.to_owned(),
                    symbol: symbol.to_owned(),
                    interval_seconds: 60,
                    decision_bar_timestamp_ms: decision.start_timestamp_ms,
                    direction: "long".to_owned(),
                    stage: "pullback".to_owned(),
                    impulse_start_timestamp_ms: impulse_bars[base_index].start_timestamp_ms,
                    impulse_extreme_timestamp_ms: impulse_high.start_timestamp_ms,
                    base_price,
                    extreme_price: impulse_high.high,
                    atr14,
                    impulse_atr,
                    retracement_fraction,
                    signed_flow,
                });
            }
        }

        if let Some((base_index, base_bar)) = short_base {
            let base_price = base_bar.high;
            let impulse_range = base_price - impulse_low.low;
            let impulse_atr = impulse_range / atr14;
            let retracement_fraction = (decision.close - impulse_low.low) / impulse_range;
            if impulse_range > 0.0
                && impulse_atr + epsilon >= 2.0
                && (0.20 - epsilon..=0.50 + epsilon).contains(&retracement_fraction)
                && signed_flow - epsilon <= -0.30
                && decision.low >= impulse_low.low
            {
                return Some(ImpulsePullbackCandidate {
                    setup_id: format!(
                        "{VERSION}:{symbol}:60s:{}:short",
                        decision.start_timestamp_ms
                    ),
                    version: VERSION.to_owned(),
                    symbol: symbol.to_owned(),
                    interval_seconds: 60,
                    decision_bar_timestamp_ms: decision.start_timestamp_ms,
                    direction: "short".to_owned(),
                    stage: "pullback".to_owned(),
                    impulse_start_timestamp_ms: impulse_bars[base_index].start_timestamp_ms,
                    impulse_extreme_timestamp_ms: impulse_low.start_timestamp_ms,
                    base_price,
                    extreme_price: impulse_low.low,
                    atr14,
                    impulse_atr,
                    retracement_fraction,
                    signed_flow,
                });
            }
        }
        None
    }

    /// Keep momentum history advancing from both ticker updates and trades.
    /// Ticker and trade streams can arrive out of timestamp order, so insert
    /// each one-second sample into the time-ordered history instead of
    /// discarding older trade marks.
    fn record_price_sample(&mut self, timestamp: u64, price: f64) -> bool {
        if !price.is_finite() || price <= 0.0 {
            return false;
        }
        self.record_bar_sample(timestamp, price, None);
        self.record_price_history_sample(timestamp, price)
    }

    fn record_price_history_sample(&mut self, timestamp: u64, price: f64) -> bool {
        if !price.is_finite() || price <= 0.0 {
            return false;
        }
        let bucket = timestamp / SIGNAL_PRICE_SAMPLE_INTERVAL_MS;
        let index = self
            .prices
            .partition_point(|sample| sample.0 / SIGNAL_PRICE_SAMPLE_INTERVAL_MS < bucket);
        if let Some(existing) = self
            .prices
            .get_mut(index)
            .filter(|sample| sample.0 / SIGNAL_PRICE_SAMPLE_INTERVAL_MS == bucket)
        {
            if timestamp >= existing.0 {
                *existing = (timestamp, price);
            }
        } else {
            self.prices.insert(index, (timestamp, price));
        }
        true
    }

    pub fn price_state(&self) -> (usize, Option<(u64, f64)>) {
        (self.prices.len(), self.prices.back().copied())
    }

    pub fn input_diagnostic(&self, timestamp: u64) -> String {
        let latest = self.prices.back().copied();
        let recent_trades = self
            .trades
            .iter()
            .filter(|(trade_time, ..)| {
                *trade_time >= timestamp.saturating_sub(TRADE_WINDOW_MS) && *trade_time <= timestamp
            })
            .count();
        let quote_age = self
            .best_quote
            .map(|(quote_time, _, _)| timestamp.saturating_sub(quote_time));
        let provenance = &self.book_input_provenance;
        let last_book_source_receive_delta_ms = provenance
            .last_received_at_ms
            .zip(provenance.last_source_timestamp_ms)
            .map(|(received_at, source_timestamp)| {
                i128::from(received_at) - i128::from(source_timestamp)
            });
        format!(
            "price_samples={} latest_price_timestamp={:?} trend_1m={} momentum_10s={} recent_trades_60s={} book_imbalance={:?} quote_age_ms={quote_age:?} book_events_received={} book_quotes_accepted={} book_older_rejected={} book_equal_rejected={} book_invalid_rejected={} book_last_source_timestamp_ms={:?} book_last_received_at_ms={:?} book_last_source_receive_delta_ms={:?} book_last_accepted_source_timestamp_ms={:?} book_last_accepted_at_ms={:?}",
            self.prices.len(),
            latest.map(|sample| sample.0),
            self.price_return(timestamp.saturating_sub(60_000))
                .is_some(),
            self.price_return(timestamp.saturating_sub(10_000))
                .is_some(),
            recent_trades,
            self.book_imbalance,
            provenance.received,
            provenance.accepted,
            provenance.older_timestamp_rejected,
            provenance.equal_timestamp_rejected,
            provenance.invalid_book_rejected,
            provenance.last_source_timestamp_ms,
            provenance.last_received_at_ms,
            last_book_source_receive_delta_ms,
            provenance.last_accepted_source_timestamp_ms,
            provenance.last_accepted_at_ms,
        )
    }

    fn realized_volatility(&self, cutoff: u64) -> Option<f64> {
        let mut previous: Option<f64> = None;
        let mut count = 0usize;
        let mut sum = 0.0f64;
        let start = self.prices.partition_point(|sample| sample.0 < cutoff);
        for &(_, price) in self.prices.range(start..) {
            count += 1;
            if let Some(previous_price) = previous {
                let change = (price / previous_price).ln();
                sum += change * change;
            }
            previous = Some(price);
        }
        (count >= 2).then_some(sum.sqrt() * 100.0)
    }

    fn price_return(&self, cutoff: u64) -> Option<f64> {
        let latest = self.prices.back()?.1;
        let index = self.prices.partition_point(|sample| sample.0 <= cutoff);
        if index == 0 {
            return None;
        }
        let (sample_time, first) = self.prices[index - 1];
        if cutoff.saturating_sub(sample_time) > MAX_PRICE_LOOKBACK_GAP_MS {
            return None;
        }
        Some((latest / first - 1.0) * 100.0)
    }

    fn prune(&mut self, now: u64) {
        while self
            .prices
            .front()
            .is_some_and(|sample| sample.0 < now.saturating_sub(PRICE_WINDOW_MS))
        {
            self.prices.pop_front();
        }
        while self
            .trades
            .front()
            .is_some_and(|sample| sample.0 < now.saturating_sub(TRADE_WINDOW_MS))
        {
            self.trades.pop_front();
        }
        while self
            .absorption_trades
            .front()
            .is_some_and(|sample| sample.timestamp < now.saturating_sub(ABSORPTION_WINDOW_MS))
        {
            self.absorption_trades.pop_front();
        }
    }
}

fn valid_bar_prices(bar: &SignalBar) -> bool {
    [bar.open, bar.high, bar.low, bar.close]
        .iter()
        .all(|value| value.is_finite() && *value > 0.0)
        && bar.high >= bar.open.max(bar.close)
        && bar.low <= bar.open.min(bar.close)
        && bar.high >= bar.low
}

fn structure_availability_label(status: crate::market_structure::Availability) -> &'static str {
    use crate::market_structure::Availability;
    match status {
        Availability::WarmingUp => "warming_up",
        Availability::Available => "available",
        Availability::DevelopingOnly => "developing_only",
        Availability::Stale => "stale",
        Availability::Gap => "gap",
        Availability::OutOfOrder => "out_of_order",
        Availability::Restarted => "restarted",
        Availability::InvalidInput => "invalid_input",
    }
}

fn structure_market_stream_label(
    issue: Option<crate::market_structure::Availability>,
    stale: bool,
    developing: bool,
) -> &'static str {
    if let Some(issue) = issue {
        return structure_availability_label(issue);
    }
    if stale {
        "stale"
    } else if developing {
        "developing_only"
    } else {
        "no_trade_data"
    }
}

#[cfg(test)]
mod live_bar_tests {
    use super::{ResearchSetupDetails, SignalEngine};

    #[test]
    fn structure_model_receives_only_completed_causal_trade_candles() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 100.0, 2.0, true, Some("a"));
        engine.on_trade(59_000, 102.0, 1.0, false, Some("b"));
        assert!(engine.structure_model.status().last_closed_at_ms.is_none());
        engine.on_trade(60_000, 101.0, 3.0, true, Some("c"));
        let model = engine.structure_model.snapshot_at(60_000);
        assert_eq!(model.status.last_closed_at_ms, Some(59_999));
        assert_eq!(model.candle_reversals.len(), 6);
        assert!(model.candle_reversals.iter().all(|assessment| assessment.observed_at_ms == Some(59_999)));
        let signal = engine.snapshot("BTC-USDT", 60_000).unwrap();
        assert_eq!(signal.candle_reversals.len(), 6);
        assert_eq!(signal.candle_reversals[0].timeframe_ms, 60_000);
        assert_eq!(signal.candle_reversals[0].observed_at_ms, Some(60_000));
        assert_eq!(signal.candle_reversals[0].market_stream_status, "developing_only");
        assert_eq!(engine.structure_current_bar.unwrap().start_ms, 60_000);
        assert!(engine.structure_trade_ids.contains("c"));
    }

    #[test]
    fn structure_projection_exposes_developing_and_out_of_order_feed_status() {
        let mut engine = SignalEngine::default();
        engine.on_trade(61_000, 10.0, 1.0, true, Some("later"));
        let (reversals, _) = engine.structure_projection(61_000);
        assert!(reversals.iter().all(|assessment| assessment.market_stream_status == "developing_only"));
        engine.on_trade(60_000, 9.0, 1.0, false, Some("late"));
        let (reversals, _) = engine.structure_projection(61_000);
        assert!(reversals.iter().all(|assessment| assessment.market_stream_status == "out_of_order"));
    }

    #[test]
    fn late_previous_bucket_resets_patterns_until_sixteen_clean_closed_bars() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 1.0, true, Some("m0-a"));
        engine.on_trade(60_000, 10.0, 1.0, true, Some("m1-a"));
        engine.on_trade(30_000, 9.0, 1.0, false, Some("late-m0"));
        assert_eq!(engine.structure_reset_generation, 1);
        engine.on_trade(120_000, 10.0, 1.0, true, Some("m2-a"));
        let (before_recovery, _) = engine.structure_projection(120_000);
        assert!(before_recovery.iter().all(|assessment| {
            assessment.result == "unavailable"
                && assessment.availability == "out_of_order"
        }));
        engine.on_trade(180_000, 10.0, 1.0, true, None);
        engine.on_trade(240_000, 10.0, 1.0, true, Some("m4-a"));
        assert_eq!(engine.structure_clean_bars_since_reset, 0);
        let (after_incomplete, _) = engine.structure_projection(240_000);
        assert!(after_incomplete.iter().all(|assessment| assessment.result == "unavailable"));

        for minute in 5..=19 {
            let trade_id = format!("m{minute}-a");
            engine.on_trade(minute * 60_000, 10.0, 1.0, true, Some(&trade_id));
        }
        assert_eq!(engine.structure_clean_bars_since_reset, 15);
        let (still_recovering, _) = engine.structure_projection(19 * 60_000);
        assert!(still_recovering.iter().all(|assessment| assessment.result == "unavailable"));
        let final_trade_id = "m20-a";
        engine.on_trade(20 * 60_000, 10.0, 1.0, true, Some(final_trade_id));
        assert_eq!(engine.structure_clean_bars_since_reset, 16);
        let (after_recovery, _) = engine.structure_projection(20 * 60_000);
        assert!(after_recovery.iter().all(|assessment| assessment.result != "unavailable"));
        assert_eq!(after_recovery[0].restart_generation, 2);
    }

    #[test]
    fn structure_model_surfaces_large_missing_trade_candle_gaps() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 1.0, true, Some("a"));
        engine.on_trade(300_000, 11.0, 1.0, false, Some("b"));
        engine.on_trade(420_000, 12.0, 1.0, true, Some("c"));
        assert_eq!(engine.structure_model.status().availability, crate::market_structure::Availability::Gap);
        assert_eq!(engine.structure_model.status().gap_count, 1);
        let (reversals, _) = engine.structure_projection(420_000);
        assert!(reversals.iter().all(|assessment| assessment.gap_count == 1));
    }

    #[test]
    fn structure_trade_id_cap_withholds_whole_bar_volume_and_flow() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 2.0, true, Some("seed"));
        engine.structure_trade_ids.clear();
        for index in 0..65_536 {
            engine.structure_trade_ids.insert(format!("retained-{index}"));
        }
        engine.on_trade(2_000, 12.0, 100.0, false, Some("over-cap"));
        let developing = engine.structure_current_bar.unwrap();
        assert_eq!(developing.high, 12.0, "price geometry remains available");
        assert!(!developing.volume_complete);
        assert_eq!(developing.volume, 2.0, "overflow trade volume is not accumulated");

        engine.on_trade(60_000, 11.0, 1.0, true, Some("next-minute"));
        assert_eq!(engine.structure_last_volume_complete, Some(false));
        let (reversals, _) = engine.structure_projection(60_000);
        assert!(reversals.iter().all(|assessment| assessment.volume_status == "unknown"));
    }

    #[test]
    fn structure_trade_without_stable_id_marks_closed_bar_volume_unknown() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 2.0, true, None);
        engine.on_trade(60_000, 11.0, 1.0, true, Some("next-minute"));
        assert_eq!(engine.structure_last_volume_complete, Some(false));
        let (reversals, _) = engine.structure_projection(60_000);
        assert!(reversals.iter().all(|assessment| assessment.volume_status == "unknown"));
    }

    fn feed_bar(engine: &mut SignalEngine, minute: u64, ohlc: (f64, f64, f64, f64)) {
        let start = minute * 60_000;
        for (offset, price) in [
            (1, ohlc.0),
            (10_000, ohlc.1),
            (20_000, ohlc.2),
            (50_000, ohlc.3),
        ] {
            engine.on_price(start + offset, price, 0.0);
        }
    }

    fn seeded_engine() -> SignalEngine {
        let mut engine = SignalEngine::default();
        for minute in 0..20 {
            feed_bar(&mut engine, minute, (100.0, 101.0, 99.0, 100.0));
        }
        engine
    }

    fn feed_volume_bar(
        engine: &mut SignalEngine,
        minute: u64,
        ohlc: (f64, f64, f64, f64),
        taker_buy: f64,
        taker_sell: f64,
    ) {
        feed_bar(engine, minute, ohlc);
        if taker_buy > 0.0 {
            engine.on_trade(
                minute * 60_000 + 51_000,
                ohlc.3,
                taker_buy,
                true,
                Some(&format!("buy-{minute}")),
            );
        }
        if taker_sell > 0.0 {
            engine.on_trade(
                minute * 60_000 + 52_000,
                ohlc.3,
                taker_sell,
                false,
                Some(&format!("sell-{minute}")),
            );
        }
    }

    fn seeded_compression_engine() -> SignalEngine {
        let mut engine = SignalEngine::default();
        for minute in 0..15 {
            feed_volume_bar(&mut engine, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 15..20 {
            feed_volume_bar(
                &mut engine,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        engine
    }

    fn seeded_impulse_engine() -> SignalEngine {
        let mut engine = SignalEngine::default();
        for minute in 0..15 {
            feed_volume_bar(&mut engine, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 15..19 {
            feed_volume_bar(
                &mut engine,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(&mut engine, 19, (100.0, 104.0, 99.75, 103.5), 150.0, 50.0);
        engine
    }

    #[test]
    fn event_time_bars_are_causal_gap_aware_and_idempotent_for_identified_trades() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 2.0, true, Some("t1"));
        engine.on_trade(2_000, 12.0, 1.0, false, Some("t2"));
        // An earlier event inside the developing bar contributes to extrema
        // and volume without regressing the close.
        engine.on_trade(1_500, 9.0, 3.0, true, Some("t3"));
        engine.on_trade(2_000, 13.0, 1.0, false, Some("t2"));

        let developing = engine.live_bars();
        assert_eq!(developing.len(), 1);
        assert!(!developing[0].closed);
        assert_eq!(
            (
                developing[0].open,
                developing[0].high,
                developing[0].low,
                developing[0].close
            ),
            (10.0, 12.0, 9.0, 12.0)
        );
        assert_eq!(developing[0].base_volume, 6.0);
        assert_eq!(developing[0].quote_volume, 59.0);
        assert_eq!(developing[0].taker_buy_volume, 5.0);
        assert_eq!(developing[0].taker_sell_volume, 1.0);
        assert!(developing[0].volume_idempotent);
        assert!(developing[0].trade_volume_observed);

        engine.on_price(60_000, 11.0, 0.0);
        engine.on_price(180_000, 13.0, 0.0);
        let bars = engine.live_bars();
        assert!(bars[0].closed);
        assert_eq!(bars[1].gap_before_bars, 0);
        assert_eq!(bars[2].gap_before_bars, 1);
        assert!(!bars[2].closed);

        // A late event from a closed bar cannot rewrite its final OHLCV.
        engine.on_trade(30_000, 1.0, 100.0, true, Some("late"));
        assert_eq!(engine.live_bars(), bars);
    }

    #[test]
    fn unidentified_trade_volume_is_explicitly_non_idempotent_and_restart_starts_empty() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 2.0, true, None);
        assert!(!engine.live_bars()[0].volume_idempotent);
        assert!(engine.live_bars()[0].trade_volume_observed);
        assert!(SignalEngine::default().live_bars().is_empty());
    }

    #[test]
    fn live_bar_history_is_bounded() {
        let mut engine = SignalEngine::default();
        let minute_retention = super::LIVE_BAR_INTERVALS[2].2;
        for minute in 0..(minute_retention as u64 + 2) {
            engine.on_price(minute * 60_000, 100.0 + minute as f64, 0.0);
        }
        let bars = engine.live_bars();
        assert_eq!(bars.len(), minute_retention);
        assert_eq!(bars[0].start_timestamp_ms, 2 * 60_000);
    }

    #[test]
    fn shorter_live_bar_intervals_preserve_deduplication_gaps_and_unknown_state() {
        let mut engine = SignalEngine::default();
        assert_eq!(engine.live_bars_for_interval(4), None);
        assert_eq!(engine.live_bars_for_interval(5), Some(Vec::new()));
        assert_eq!(engine.live_bars_for_interval(15), Some(Vec::new()));

        engine.on_price(1_000, 10.0, 0.0);
        engine.on_trade(1_000, 10.0, 2.0, true, Some("shared-id"));
        engine.on_trade(1_000, 12.0, 3.0, true, Some("shared-id"));
        engine.on_price(4_999, 11.0, 0.0);
        engine.on_price(5_000, 10.5, 0.0);
        let five_second = engine.live_bars_for_interval(5).unwrap();
        assert_eq!(five_second.len(), 2);
        assert_eq!(five_second[0].start_timestamp_ms, 0);
        assert!(five_second[0].closed);
        assert_eq!(five_second[0].open, 10.0);
        assert_eq!(five_second[0].high, 11.0);
        assert_eq!(five_second[0].close, 11.0);
        assert_eq!(five_second[0].base_volume, 2.0);
        assert_eq!(engine.live_bars_for_interval(15).unwrap().len(), 1);
        assert_eq!(engine.live_bars().len(), 1);

        engine.on_price(15_000, 10.75, 0.0);
        let five_second = engine.live_bars_for_interval(5).unwrap();
        assert_eq!(five_second[2].start_timestamp_ms, 15_000);
        assert_eq!(five_second[2].gap_before_bars, 1);
        let fifteen_second = engine.live_bars_for_interval(15).unwrap();
        assert_eq!(fifteen_second[1].start_timestamp_ms, 15_000);
        assert_eq!(fifteen_second[1].gap_before_bars, 0);

        engine.on_trade(7_000, 99.0, 50.0, true, Some("late-closed-bar"));
        assert_eq!(engine.live_bars_for_interval(5).unwrap(), five_second);
    }

    #[test]
    fn five_and_fifteen_second_bar_histories_use_independent_memory_caps() {
        let mut five_second_engine = SignalEngine::default();
        for index in 0..722_u64 {
            five_second_engine.on_price(index * 5_000, 100.0 + index as f64, 0.0);
        }
        let five_second = five_second_engine.live_bars_for_interval(5).unwrap();
        assert_eq!(five_second.len(), 720);
        assert_eq!(five_second[0].start_timestamp_ms, 10_000);

        let mut fifteen_second_engine = SignalEngine::default();
        for index in 0..482_u64 {
            fifteen_second_engine.on_price(index * 15_000, 100.0 + index as f64, 0.0);
        }
        let fifteen_second = fifteen_second_engine.live_bars_for_interval(15).unwrap();
        assert_eq!(fifteen_second.len(), 480);
        assert_eq!(fifteen_second[0].start_timestamp_ms, 30_000);
    }

    #[test]
    fn longer_live_bar_intervals_preserve_boundaries_gaps_and_daily_memory_caps() {
        for (interval_seconds, retention) in [(300_u16, 288_usize), (900, 96), (3_600, 24)] {
            let interval_ms = u64::from(interval_seconds) * 1_000;
            let mut engine = SignalEngine::default();
            engine.on_price(1_000, 100.0, 0.0);
            engine.on_price(interval_ms - 1, 101.0, 0.0);
            engine.on_price(interval_ms, 102.0, 0.0);
            let bars = engine.live_bars_for_interval(interval_seconds).unwrap();
            assert!(bars[0].closed);
            assert_eq!(bars[0].open, 100.0);
            assert_eq!(bars[0].high, 101.0);
            assert_eq!(bars[0].close, 101.0);

            engine.on_price(interval_ms * 3, 103.0, 0.0);
            let bars = engine.live_bars_for_interval(interval_seconds).unwrap();
            assert_eq!(bars.last().unwrap().gap_before_bars, 1);

            let mut bounded = SignalEngine::default();
            for index in 0..(retention as u64 + 2) {
                bounded.on_price(index * interval_ms, 100.0 + index as f64, 0.0);
            }
            let bars = bounded.live_bars_for_interval(interval_seconds).unwrap();
            assert_eq!(bars.len(), retention);
            assert_eq!(bars[0].start_timestamp_ms, 2 * interval_ms);
        }
    }

    #[test]
    fn trade_identity_overflow_stops_volume_from_appearing_idempotent() {
        let mut engine = SignalEngine::default();
        for index in 0..=(super::LIVE_BAR_TRADE_ID_LIMIT as u64) {
            engine.on_trade(
                1_000 + index,
                100.0,
                1.0,
                true,
                Some(&format!("trade-{index}")),
            );
        }
        let bar = &engine.live_bars()[0];
        assert!(!bar.volume_idempotent);
        assert_eq!(bar.base_volume, super::LIVE_BAR_TRADE_ID_LIMIT as f64);
    }

    #[test]
    fn sweep_reclaim_detector_accepts_mirrored_exact_boundaries_and_stable_identity() {
        let mut long_engine = seeded_engine();
        feed_bar(&mut long_engine, 20, (100.0, 100.2, 98.8, 99.64));
        let long = long_engine
            .sweep_reclaim_candidate("BTC-USDT")
            .expect("exact long boundary is accepted");
        assert_eq!(long.direction, "long");
        assert!((long.penetration_atr - 0.10).abs() < 1e-9);
        assert!((long.rejection_wick_fraction - 0.60).abs() < 1e-9);
        long_engine.on_price(20 * 60_000 + 55_000, 99.7, 0.0);
        assert_eq!(
            long_engine
                .sweep_reclaim_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            long.setup_id
        );
        long_engine.on_price(10 * 60_000 + 55_000, 90.0, 0.0);
        assert_eq!(
            long_engine
                .sweep_reclaim_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            long.setup_id
        );

        let mut short_engine = seeded_engine();
        feed_bar(&mut short_engine, 20, (100.0, 101.2, 99.8, 100.36));
        let short = short_engine
            .sweep_reclaim_candidate("BTC-USDT")
            .expect("exact short boundary is accepted");
        assert_eq!(short.direction, "short");
        assert!((short.penetration_atr - 0.10).abs() < 1e-9);
        assert!((short.rejection_wick_fraction - 0.60).abs() < 1e-9);
    }

    #[test]
    fn research_candidate_contract_publishes_all_detector_types_with_unknown_lineage() {
        let mut sweep = seeded_engine();
        feed_bar(&mut sweep, 20, (100.0, 100.2, 98.8, 99.64));
        let sweep_candidates = sweep.research_setup_candidates("BTC-USDT");
        assert_eq!(sweep_candidates.len(), 1);
        assert_eq!(sweep_candidates[0].setup_type, "sweep_reclaim");
        assert_eq!(sweep_candidates[0].direction, "long");
        assert_eq!(sweep_candidates[0].interval_seconds, 60);
        assert_eq!(sweep_candidates[0].decision_bar_timestamp_ms, 20 * 60_000);
        assert_eq!(sweep_candidates[0].source_coverage, "unknown_incomplete");
        assert_eq!(sweep_candidates[0].source_record_ids, None);
        assert!(matches!(
            &sweep_candidates[0].details,
            ResearchSetupDetails::SweepReclaim(_)
        ));

        let atr = (9.0 * 2.0 + 5.0 * 0.5) / 14.0;
        let mut compression = seeded_compression_engine();
        feed_volume_bar(
            &mut compression,
            20,
            (100.0, 100.0 + 1.5 * atr, 100.0, 101.5),
            130.0,
            70.0,
        );
        let compression_candidates = compression.research_setup_candidates("BTC-USDT");
        assert_eq!(compression_candidates.len(), 1);
        assert_eq!(compression_candidates[0].setup_type, "compression_breakout");
        assert!(matches!(
            &compression_candidates[0].details,
            ResearchSetupDetails::CompressionBreakout(_)
        ));

        let mut impulse = seeded_impulse_engine();
        feed_volume_bar(&mut impulse, 20, (103.5, 103.6, 102.5, 102.7), 130.0, 70.0);
        let impulse_candidates = impulse.research_setup_candidates("BTC-USDT");
        assert_eq!(impulse_candidates.len(), 1);
        assert_eq!(impulse_candidates[0].setup_type, "impulse_pullback");
        assert!(matches!(
            &impulse_candidates[0].details,
            ResearchSetupDetails::ImpulsePullback(_)
        ));

        // The existing research feature row carries the bounded contract; no
        // empty candidate payload is serialized when no setup is detected.
        let empty =
            SignalEngine::default().research_features("BTC-USDT", 0, (None, None), (None, None));
        assert!(empty.setup_candidates.is_empty());
        assert!(
            serde_json::to_value(empty)
                .unwrap()
                .get("setup_candidates")
                .is_none()
        );
        let published =
            sweep.research_features("BTC-USDT", 20 * 60_000 + 55_000, (None, None), (None, None));
        assert_eq!(published.setup_candidates.len(), 1);
        assert_eq!(
            published.setup_candidates[0].setup_id,
            sweep_candidates[0].setup_id
        );
    }

    #[test]
    fn sweep_reclaim_fails_closed_without_reclaim_or_rejection_wick() {
        let mut no_reclaim = seeded_engine();
        feed_bar(&mut no_reclaim, 20, (100.0, 100.2, 98.7, 98.9));
        assert!(no_reclaim.sweep_reclaim_candidate("BTC-USDT").is_none());

        let mut no_wick = seeded_engine();
        feed_bar(&mut no_wick, 20, (100.0, 100.5, 98.5, 99.2));
        assert!(no_wick.sweep_reclaim_candidate("BTC-USDT").is_none());

        let mut two_sided = seeded_engine();
        feed_bar(&mut two_sided, 20, (100.0, 101.5, 98.5, 100.0));
        assert!(two_sided.sweep_reclaim_candidate("BTC-USDT").is_none());
    }

    #[test]
    fn sweep_reclaim_requires_warmup_and_contiguous_event_time_bars() {
        let mut short_history = SignalEngine::default();
        for minute in 0..19 {
            feed_bar(&mut short_history, minute, (100.0, 101.0, 99.0, 100.0));
        }
        feed_bar(&mut short_history, 19, (100.0, 100.2, 98.8, 99.64));
        assert!(short_history.sweep_reclaim_candidate("BTC-USDT").is_none());

        let mut gapped = SignalEngine::default();
        for minute in 0..=10 {
            feed_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0));
        }
        for minute in 12..=21 {
            if minute == 21 {
                feed_bar(&mut gapped, minute, (100.0, 100.2, 98.8, 99.64));
            } else {
                feed_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0));
            }
        }
        assert!(gapped.sweep_reclaim_candidate("BTC-USDT").is_none());
    }

    #[test]
    fn compression_breakout_accepts_mirrored_threshold_boundaries_and_stable_identity() {
        let atr = (9.0 * 2.0 + 5.0 * 0.5) / 14.0;
        let mut long_engine = seeded_compression_engine();
        feed_volume_bar(
            &mut long_engine,
            20,
            (100.0, 100.0 + 1.5 * atr, 100.0, 101.5),
            130.0,
            70.0,
        );
        let long = long_engine
            .compression_breakout_candidate("BTC-USDT")
            .expect("long boundary candidate");
        assert_eq!(long.direction, "long");
        assert_eq!(long.stage, "close");
        assert!((long.expansion_atr - 1.5).abs() < 1e-9);
        assert!((long.volume_ratio - 2.0).abs() < 1e-9);
        assert!((long.signed_flow - 0.30).abs() < 1e-9);
        long_engine.on_price(20 * 60_000 + 55_000, 101.6, 0.0);
        assert_eq!(
            long_engine
                .compression_breakout_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            long.setup_id
        );

        let mut short_engine = seeded_compression_engine();
        feed_volume_bar(
            &mut short_engine,
            20,
            (100.0, 100.0, 100.0 - 1.5 * atr, 98.5),
            70.0,
            130.0,
        );
        let short = short_engine
            .compression_breakout_candidate("BTC-USDT")
            .expect("short boundary candidate");
        assert_eq!(short.direction, "short");
        assert_eq!(short.stage, "close");
        assert!((short.expansion_atr - 1.5).abs() < 1e-9);
        assert!((short.volume_ratio - 2.0).abs() < 1e-9);
        assert!((short.signed_flow + 0.30).abs() < 1e-9);
    }

    #[test]
    fn compression_breakout_distinguishes_breach_and_rejects_weak_variants() {
        let atr = (9.0 * 2.0 + 5.0 * 0.5) / 14.0;
        let mut breach = seeded_compression_engine();
        feed_volume_bar(
            &mut breach,
            20,
            (100.0, 100.0 + 2.0 * atr, 100.0, 100.8),
            130.0,
            70.0,
        );
        assert_eq!(
            breach
                .compression_breakout_candidate("BTC-USDT")
                .unwrap()
                .stage,
            "breach"
        );

        let mut no_compression = SignalEngine::default();
        for minute in 0..20 {
            feed_volume_bar(
                &mut no_compression,
                minute,
                (100.0, 101.0, 99.0, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(
            &mut no_compression,
            20,
            (100.0, 103.0, 99.5, 102.0),
            200.0,
            0.0,
        );
        assert!(
            no_compression
                .compression_breakout_candidate("BTC-USDT")
                .is_none()
        );

        let mut low_volume = seeded_compression_engine();
        feed_volume_bar(&mut low_volume, 20, (100.0, 103.0, 99.5, 102.0), 100.0, 0.0);
        assert!(
            low_volume
                .compression_breakout_candidate("BTC-USDT")
                .is_none()
        );

        let mut weak_flow = seeded_compression_engine();
        feed_volume_bar(&mut weak_flow, 20, (100.0, 103.0, 99.5, 102.0), 120.0, 80.0);
        assert!(
            weak_flow
                .compression_breakout_candidate("BTC-USDT")
                .is_none()
        );
    }

    #[test]
    fn compression_breakout_withholds_missing_volume_and_gapped_history() {
        let mut missing_volume = seeded_engine();
        feed_bar(&mut missing_volume, 20, (100.0, 103.0, 99.5, 102.0));
        assert!(
            missing_volume
                .compression_breakout_candidate("BTC-USDT")
                .is_none()
        );

        let mut gapped = SignalEngine::default();
        for minute in 0..=10 {
            feed_volume_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 12..=21 {
            feed_volume_bar(
                &mut gapped,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(&mut gapped, 22, (100.0, 103.0, 99.5, 102.0), 200.0, 0.0);
        assert!(gapped.compression_breakout_candidate("BTC-USDT").is_none());
    }

    #[test]
    fn impulse_pullback_detects_mirrored_impulses_and_inclusive_retracement_bounds() {
        let mut long = seeded_impulse_engine();
        feed_volume_bar(&mut long, 20, (103.5, 103.6, 102.5, 102.7), 130.0, 70.0);
        let observed = long.live_bars();
        assert_eq!(observed.len(), 21);
        assert!(observed.iter().all(|bar| bar.gap_before_bars == 0));
        assert!(
            observed[..20]
                .iter()
                .all(|bar| bar.closed && bar.trade_volume_observed && bar.volume_idempotent)
        );
        assert!(!observed[20].closed && observed[20].trade_volume_observed);
        let candidate = long
            .impulse_pullback_candidate("BTC-USDT")
            .expect("long pullback candidate");
        assert_eq!(candidate.direction, "long");
        assert_eq!(candidate.stage, "pullback");
        assert!(candidate.impulse_atr >= 2.0);
        assert!((candidate.retracement_fraction - (104.0 - 102.7) / 4.25).abs() < 1e-9);
        let setup_id = candidate.setup_id.clone();
        long.on_price(20 * 60_000 + 55_000, 102.6, 0.0);
        assert_eq!(
            long.impulse_pullback_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            setup_id
        );

        for fraction in [0.20, 0.50] {
            let mut boundary = seeded_impulse_engine();
            let close = 104.0 - 4.25 * fraction;
            feed_volume_bar(
                &mut boundary,
                20,
                (close + 0.1, close + 0.2, close - 0.2, close),
                130.0,
                70.0,
            );
            let boundary_candidate = boundary
                .impulse_pullback_candidate("BTC-USDT")
                .expect("inclusive retracement boundary");
            assert!((boundary_candidate.retracement_fraction - fraction).abs() < 1e-9);
        }

        let mut short = SignalEngine::default();
        for minute in 0..15 {
            feed_volume_bar(&mut short, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 15..19 {
            feed_volume_bar(
                &mut short,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(&mut short, 19, (100.0, 100.25, 96.0, 96.5), 50.0, 150.0);
        feed_volume_bar(&mut short, 20, (96.5, 97.5, 96.4, 97.3), 70.0, 130.0);
        assert_eq!(
            short
                .impulse_pullback_candidate("BTC-USDT")
                .unwrap()
                .direction,
            "short"
        );
    }

    #[test]
    fn impulse_pullback_rejects_weak_flow_unproved_order_and_no_impulse() {
        let mut weak_flow = seeded_impulse_engine();
        feed_volume_bar(
            &mut weak_flow,
            20,
            (103.5, 103.6, 102.5, 102.7),
            120.0,
            80.0,
        );
        assert!(weak_flow.impulse_pullback_candidate("BTC-USDT").is_none());

        let mut unproved_order = seeded_impulse_engine();
        feed_volume_bar(
            &mut unproved_order,
            20,
            (103.5, 104.1, 102.5, 102.7),
            130.0,
            70.0,
        );
        assert!(
            unproved_order
                .impulse_pullback_candidate("BTC-USDT")
                .is_none()
        );

        let mut no_impulse = seeded_compression_engine();
        feed_volume_bar(
            &mut no_impulse,
            20,
            (100.0, 100.2, 99.8, 100.0),
            130.0,
            70.0,
        );
        assert!(no_impulse.impulse_pullback_candidate("BTC-USDT").is_none());
    }

    #[test]
    fn impulse_pullback_withholds_missing_identity_gaps_and_late_history() {
        let mut missing_identity = seeded_impulse_engine();
        feed_bar(&mut missing_identity, 20, (103.5, 103.6, 102.5, 102.7));
        assert!(
            missing_identity
                .impulse_pullback_candidate("BTC-USDT")
                .is_none()
        );

        let mut gapped = SignalEngine::default();
        for minute in 0..=10 {
            feed_volume_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 12..16 {
            feed_volume_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 16..20 {
            feed_volume_bar(
                &mut gapped,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(&mut gapped, 20, (100.0, 104.0, 99.75, 103.5), 150.0, 50.0);
        feed_volume_bar(&mut gapped, 21, (103.5, 103.6, 102.5, 102.7), 130.0, 70.0);
        assert!(gapped.impulse_pullback_candidate("BTC-USDT").is_none());

        let mut late = seeded_impulse_engine();
        feed_volume_bar(&mut late, 20, (103.5, 103.6, 102.5, 102.7), 130.0, 70.0);
        let setup_id = late
            .impulse_pullback_candidate("BTC-USDT")
            .unwrap()
            .setup_id;
        late.on_price(5 * 60_000 + 55_000, 90.0, 0.0);
        assert_eq!(
            late.impulse_pullback_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            setup_id
        );
    }
}
