const SIGNAL_PRICE_SAMPLE_INTERVAL_MS: u64 = 1_000;

impl SignalEngine {
    pub fn live_snapshot_due(&mut self, timestamp: u64) -> bool {
        let due = self.last_live_snapshot_at.map_or(true, |last| {
            timestamp < last || timestamp.saturating_sub(last) >= LIVE_SIGNAL_SNAPSHOT_INTERVAL_MS
        });
        if due {
            self.last_live_snapshot_at = Some(timestamp);
        }
        due
    }

    /// Check the research cadence without consuming its slot.
    pub fn research_sample_is_due(&self, timestamp: u64) -> bool {
        self.last_research_sample_at.map_or(true, |last| {
            timestamp < last || timestamp.saturating_sub(last) >= RESEARCH_SAMPLE_INTERVAL_MS
        })
    }

    /// Gate research feature extraction and persistence, independently of live snapshots.
    pub fn research_sample_due(&mut self, timestamp: u64) -> bool {
        let due = self.research_sample_is_due(timestamp);
        if due {
            self.last_research_sample_at = Some(timestamp);
        }
        due
    }

    pub fn on_price(
        &mut self,
        timestamp: u64,
        price: f64,
        volatility_1m: f64,
    ) -> Vec<CompletedSignalOutcome> {
        if !self.record_price_sample(timestamp, price) {
            return Vec::new();
        }
        self.volatility_1m = volatility_1m.is_finite().then_some(volatility_1m);
        self.prune(timestamp);
        let mut outcomes = Vec::new();
        let mut remaining = std::mem::take(&mut self.pending_scratch);
        remaining.clear();
        while let Some(mut pending) = self.pending.pop_front() {
            if pending.first_long_positive_net_timestamp.is_none()
                || pending.first_short_positive_net_timestamp.is_none()
            {
                let quote = self.best_quote.filter(|(quote_time, _, _)| {
                    *quote_time <= timestamp
                        && timestamp.saturating_sub(*quote_time) <= MAX_BOOK_AGE_MS
                });
                if let Some((_, exit_bid, exit_ask)) = quote {
                    if pending.first_long_positive_net_timestamp.is_none()
                        && pending.entry_ask.is_some_and(|entry| {
                            directional_net_return(
                                "bullish",
                                entry,
                                exit_bid,
                                pending.taker_fee_rate,
                            )
                            .is_some_and(|net| net > 0.0)
                        })
                    {
                        pending.first_long_positive_net_timestamp = Some(timestamp);
                    }
                    if pending.first_short_positive_net_timestamp.is_none()
                        && pending.entry_bid.is_some_and(|entry| {
                            directional_net_return(
                                "bearish",
                                entry,
                                exit_ask,
                                pending.taker_fee_rate,
                            )
                            .is_some_and(|net| net > 0.0)
                        })
                    {
                        pending.first_short_positive_net_timestamp = Some(timestamp);
                    }
                }
            }
            let fixed_horizon_exit = timestamp
                >= pending.timestamp.saturating_add(pending.horizon_seconds * 1000);
            if fixed_horizon_exit {
                let evaluation_horizon_seconds = pending.horizon_seconds;
                let change = (price / pending.base_price - 1.0) * 100.0;
                let direction_match = match pending.direction.as_str() {
                    "bullish" => change > 0.0,
                    "bearish" => change < 0.0,
                    _ => false,
                };
                let exit_quote = self.best_quote.filter(|(quote_time, _, _)| {
                    *quote_time <= timestamp
                        && timestamp.saturating_sub(*quote_time) <= MAX_BOOK_AGE_MS
                });
                let fee_rate = pending.taker_fee_rate;
                let net_return_percent = match (
                    pending.direction.as_str(),
                    pending.entry_bid,
                    pending.entry_ask,
                    exit_quote,
                ) {
                    ("bullish", _, Some(entry_ask), Some((_, exit_bid, _))) => {
                        directional_net_return("bullish", entry_ask, exit_bid, fee_rate)
                    }
                    ("bearish", Some(entry_bid), _, Some((_, _, exit_ask))) => {
                        directional_net_return("bearish", entry_bid, exit_ask, fee_rate)
                    }
                    _ => None,
                };
                let gross_directional_return = match pending.direction.as_str() {
                    "bullish" => Some(change),
                    "bearish" => Some(-change),
                    _ => None,
                };
                let execution_cost_percent = gross_directional_return
                    .zip(net_return_percent)
                    .map(|(gross, net)| gross - net);
                let trend_5m_direction = pending
                    .trend_5m_volatility_units
                    .filter(|value| value.abs() >= 0.25)
                    .map(|value| if value > 0.0 { "bullish" } else { "bearish" });
                let trend_5m_direction_match = trend_5m_direction.map(|direction| {
                    if direction == "bullish" {
                        change > 0.0
                    } else {
                        change < 0.0
                    }
                });
                let trend_5m_net_return_percent = match (
                    trend_5m_direction,
                    pending.entry_bid,
                    pending.entry_ask,
                    exit_quote,
                ) {
                    (Some("bullish"), _, Some(entry_ask), Some((_, exit_bid, _))) => {
                        directional_net_return("bullish", entry_ask, exit_bid, fee_rate)
                    }
                    (Some("bearish"), Some(entry_bid), _, Some((_, _, exit_ask))) => {
                        directional_net_return("bearish", entry_bid, exit_ask, fee_rate)
                    }
                    _ => None,
                };
                let legacy = SignalOutcome {
                    record_type: "outcome".into(),
                    symbol: pending.symbol.clone(),
                    signal_timestamp: pending.timestamp,
                    evaluated_timestamp: timestamp,
                    horizon_seconds: evaluation_horizon_seconds,
                    return_percent: change,
                    direction_match,
                    direction: pending.direction.clone(),
                    strength: pending.strength,
                    net_return_percent,
                    execution_cost_percent,
                    trend_5m_volatility_units: pending.trend_5m_volatility_units,
                    trend_5m_direction_match,
                    trend_5m_net_return_percent,
                    features: pending.features,
                };

                let exit_quote = self.best_quote.filter(|(quote_time, _, _)| {
                    *quote_time <= timestamp
                        && timestamp.saturating_sub(*quote_time) <= MAX_BOOK_AGE_MS
                });
                let (exit_bid, exit_ask, exit_quote_timestamp) = exit_quote
                    .map_or((None, None, None), |(quote_time, bid, ask)| {
                        (Some(bid), Some(ask), Some(quote_time))
                    });
                let long_gross_percent = (price / pending.base_price - 1.0) * 100.0;
                let short_gross_percent =
                    ((pending.base_price - price) / pending.base_price) * 100.0;
                let long_net_percent = pending.entry_ask.zip(exit_bid).and_then(|(entry, exit)| {
                    directional_net_return("bullish", entry, exit, pending.taker_fee_rate)
                });
                let short_net_percent =
                    pending.entry_bid.zip(exit_ask).and_then(|(entry, exit)| {
                        directional_net_return("bearish", entry, exit, pending.taker_fee_rate)
                    });
                let evaluation = SignalEvaluation {
                    symbol: pending.symbol,
                    signal_timestamp: pending.timestamp,
                    evaluated_timestamp: timestamp,
                    horizon_seconds: evaluation_horizon_seconds,
                    signal_direction: pending.direction.clone(),
                    signal_score: pending.score,
                    ranging_probability: pending.ranging_probability,
                    reference_entry_price: pending.base_price,
                    reference_exit_price: price,
                    entry_bid: pending.entry_bid,
                    entry_ask: pending.entry_ask,
                    entry_quote_timestamp: pending.entry_quote_timestamp,
                    exit_bid,
                    exit_ask,
                    exit_quote_timestamp,
                    taker_fee_rate: pending.taker_fee_rate,
                    long_gross_percent,
                    short_gross_percent,
                    long_net_percent,
                    short_net_percent,
                    // Retained only to decode legacy kind-2 bincode rows.
                    // New outcomes do not generate or retain price extrema.
                    path_high: 0.0,
                    path_high_timestamp: 0,
                    path_low: 0.0,
                    path_low_timestamp: 0,
                    long_time_to_positive_net_seconds: pending
                        .first_long_positive_net_timestamp
                        .map(|first| first.saturating_sub(pending.timestamp) / 1000),
                    short_time_to_positive_net_seconds: pending
                        .first_short_positive_net_timestamp
                        .map(|first| first.saturating_sub(pending.timestamp) / 1000),
                    scout_path_evidence: None,
                };
                outcomes.push(CompletedSignalOutcome { legacy, evaluation });
            } else {
                remaining.push_back(pending);
            }
        }
        self.pending_scratch = std::mem::replace(&mut self.pending, remaining);
        outcomes
    }

    pub fn return_context(&self, timestamp: u64) -> (Option<f64>, Option<f64>) {
        let fresh = self.prices.back().is_some_and(|(sample_time, _)| {
            timestamp.saturating_sub(*sample_time) <= MAX_BOOK_AGE_MS
        });
        if !fresh {
            return (None, None);
        }
        (
            self.price_return(timestamp.saturating_sub(60_000)),
            self.price_return(timestamp.saturating_sub(300_000)),
        )
    }
}

#[cfg(test)]
mod independent_snapshot_cadence_tests {
    use super::*;

    fn pending() -> PendingOutcome {
        PendingOutcome {
            symbol: "BTC-USDT".into(),
            timestamp: 1_000,
            base_price: 100.0,
            direction: "bullish".into(),
            strength: 0.8,
            horizon_seconds: 60,
            entry_bid: Some(99.9),
            entry_ask: Some(100.1),
            trend_5m_volatility_units: None,
            features: None,
            score: 0.5,
            ranging_probability: None,
            entry_quote_timestamp: Some(1_000),
            taker_fee_rate: 0.001,
            first_long_positive_net_timestamp: None,
            first_short_positive_net_timestamp: None,
        }
    }

    #[test]
    fn research_sampling_does_not_replace_live_snapshot_cadence() {
        let mut engine = SignalEngine::default();
        let start = 1_000;

        assert!(engine.live_snapshot_due(start));
        assert!(engine.research_sample_is_due(start));
        assert!(engine.research_sample_due(start));

        assert!(engine.live_snapshot_due(start + LIVE_SIGNAL_SNAPSHOT_INTERVAL_MS));
        assert!(!engine.research_sample_is_due(start + LIVE_SIGNAL_SNAPSHOT_INTERVAL_MS));

        let research_due = start + RESEARCH_SAMPLE_INTERVAL_MS;
        assert!(engine.live_snapshot_due(research_due));
        assert!(engine.research_sample_is_due(research_due));
        assert!(engine.research_sample_due(research_due));
    }

    #[test]
    fn live_signal_fixed_horizon_outcome_has_no_scout_evaluation_state() {
        let mut engine = SignalEngine::default();
        engine.on_price(1_000, 100.0, 0.0);
        engine.pending.push_back(pending());
        engine.on_book(61_000, 100.3, 100.5, &[1.0], &[1.0], &[], &[]);

        let outcomes = engine.on_price(61_000, 100.4, 0.0);
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].evaluation.horizon_seconds, 60);
        assert!(outcomes[0].evaluation.long_net_percent.is_some());
        assert!(outcomes[0].evaluation.scout_path_evidence.is_none());
        assert!(engine.pending.is_empty());
    }
}
