fn feature_vector(components: &SignalComponents) -> Option<[f64; 4]> {
    let values = [
        components
            .trend_1m_percent
            .map(|v| (v / 0.25).clamp(-4.0, 4.0)),
        components
            .momentum_10s_percent
            .map(|v| (v / 0.12).clamp(-4.0, 4.0)),
        components.trade_flow_imbalance,
        components.book_imbalance,
    ];
    values
        .iter()
        .all(Option::is_some)
        .then(|| values.map(Option::unwrap))
}

impl SignalEngine {
    pub fn book_snapshot(&self, symbol: &str, timestamp: u64) -> Option<SignalBookSnapshot> {
        let (quote_timestamp, _, _) = self.best_quote?;
        if quote_timestamp > timestamp
            || timestamp.saturating_sub(quote_timestamp) > MAX_BOOK_AGE_MS
        {
            return None;
        }
        Some(SignalBookSnapshot {
            symbol: symbol.to_owned(),
            timestamp,
            bid_levels: self.book_bid_levels.clone(),
            ask_levels: self.book_ask_levels.clone(),
        })
    }

    pub fn track(&mut self, snapshot: &SignalSnapshot) {
        if let Some((_, base_price)) = self.prices.back().copied() {
            let quote = self.best_quote.filter(|(quote_time, _, _)| {
                *quote_time <= snapshot.timestamp
                    && snapshot.timestamp.saturating_sub(*quote_time) <= MAX_BOOK_AGE_MS
            });
            // Keep short-term checks while adding swing-style horizons. Outcomes are
            // evaluated from backend price/book data and persisted with the same cost model.
            for horizon_seconds in [60, 300, 900, 3_600] {
                self.pending.push_back(PendingOutcome {
                    symbol: snapshot.symbol.clone(),
                    timestamp: snapshot.timestamp,
                    base_price,
                    direction: snapshot.direction.clone(),
                    strength: snapshot.strength,
                    horizon_seconds,
                    entry_bid: quote.map(|(_, bid, _)| bid),
                    entry_ask: quote.map(|(_, _, ask)| ask),
                    trend_5m_volatility_units: snapshot.components.trend_5m_volatility_units,
                    features: feature_vector(&snapshot.components),
                    score: snapshot.score,
                    ranging_probability: snapshot.ranging_probability,
                    entry_quote_timestamp: quote.map(|(quote_time, _, _)| quote_time),
                    taker_fee_rate: configured_signal_taker_fee_rate(),
                    first_long_positive_net_timestamp: None,
                    first_short_positive_net_timestamp: None,
                });
            }
        }
    }

    pub fn on_trade(
        &mut self,
        timestamp: u64,
        price: f64,
        size: f64,
        is_buy: bool,
        trade_id: Option<&str>,
    ) {
        self.on_trade_with_source_record(timestamp, price, size, is_buy, trade_id, None);
    }

    /// Ingest a trade with exact producer-owned lineage. Legacy callers remain
    /// supported, but their bars are explicitly marked incomplete for lineage.
    pub fn on_trade_with_source_record(
        &mut self,
        timestamp: u64,
        price: f64,
        size: f64,
        is_buy: bool,
        trade_id: Option<&str>,
        source_record: Option<&SourceRecordIdentity>,
    ) {
        if !price.is_finite() || price <= 0.0 || !size.is_finite() || size <= 0.0 {
            return;
        }
        self.ingest_structure_trade_with_source(
            timestamp,
            price,
            size,
            is_buy,
            trade_id,
            source_record,
        );
        // Fill short-term mark history from active trade streams when ticker
        // updates are sparse. The sampler handles cross-stream reordering.
        self.record_price_history_sample(timestamp, price);
        self.record_bar_sample(
            timestamp,
            price,
            Some((size, is_buy, trade_id)),
            source_record,
        );
        let aggressor_cost_bps = self
            .best_quote
            .filter(|(quote_time, bid, ask)| {
                *quote_time <= timestamp
                    && timestamp.saturating_sub(*quote_time) <= MAX_BOOK_AGE_MS
                    && bid.is_finite()
                    && ask.is_finite()
                    && *bid > 0.0
                    && *ask >= *bid
            })
            .map(|(_, bid, ask)| {
                let midpoint = bid + (ask - bid) * 0.5;
                let paid_vs_mid = if is_buy {
                    price - midpoint
                } else {
                    midpoint - price
                };
                paid_vs_mid / midpoint * 10_000.0
            })
            .filter(|cost| cost.is_finite());
        self.trades
            .push_back((timestamp, price, size, is_buy, aggressor_cost_bps));
        if let Some((_quote_time, bid, ask)) = self.best_quote.filter(|(qt, bid, ask)| {
            *qt <= timestamp
                && timestamp.saturating_sub(*qt) <= MAX_BOOK_AGE_MS
                && bid.is_finite()
                && ask.is_finite()
                && *bid > 0.0
                && *ask >= *bid
        }) {
            let depth_at = |levels: &[(f64, f64)], target: f64| {
                levels
                    .iter()
                    .find(|(level, _)| (*level - target).abs() <= target * 1e-8)
                    .map(|(_, quantity)| *quantity)
                    .unwrap_or(0.0)
            };
            self.absorption_trades.push_back(AbsorptionTrade {
                timestamp,
                price,
                size,
                is_buy,
                bid,
                ask,
                bid_depth: depth_at(&self.book_bid_levels, bid),
                ask_depth: depth_at(&self.book_ask_levels, ask),
            });
        }
        self.prune(timestamp);
    }

    pub fn on_book(
        &mut self,
        timestamp: u64,
        best_bid: f64,
        best_ask: f64,
        bid_sizes: &[f64],
        ask_sizes: &[f64],
        bid_levels: &[(f64, f64)],
        ask_levels: &[(f64, f64)],
    ) {
        self.on_book_with_receive_time(
            timestamp, timestamp, best_bid, best_ask, bid_sizes, ask_sizes, bid_levels, ask_levels,
        );
    }

    pub fn on_book_with_receive_time(
        &mut self,
        timestamp: u64,
        received_at_ms: u64,
        best_bid: f64,
        best_ask: f64,
        bid_sizes: &[f64],
        ask_sizes: &[f64],
        bid_levels: &[(f64, f64)],
        ask_levels: &[(f64, f64)],
    ) {
        self.book_input_provenance.received = self.book_input_provenance.received.saturating_add(1);
        self.book_input_provenance.last_source_timestamp_ms = Some(timestamp);
        self.book_input_provenance.last_received_at_ms = Some(received_at_ms);
        if best_bid.is_finite() && best_ask.is_finite() && best_bid > 0.0 && best_ask >= best_bid {
            // Feed streams can deliver older book events after newer ticker or
            // trade events. Never let a late event regress snapshot quote state.
            // No source sequence is available, so the first quote wins when
            // timestamps are equal.
            let current_timestamp = self
                .best_quote
                .map(|(current_timestamp, _, _)| current_timestamp);
            let advances_current_quote =
                current_timestamp.is_none_or(|current| timestamp > current);
            if advances_current_quote {
                self.best_quote = Some((timestamp, best_bid, best_ask));
                self.book_input_provenance.accepted =
                    self.book_input_provenance.accepted.saturating_add(1);
                self.book_input_provenance.last_accepted_source_timestamp_ms = Some(timestamp);
                self.book_input_provenance.last_accepted_at_ms = Some(received_at_ms);
            } else if current_timestamp == Some(timestamp) {
                self.book_input_provenance.equal_timestamp_rejected = self
                    .book_input_provenance
                    .equal_timestamp_rejected
                    .saturating_add(1);
            } else {
                self.book_input_provenance.older_timestamp_rejected = self
                    .book_input_provenance
                    .older_timestamp_rejected
                    .saturating_add(1);
            }
            if !advances_current_quote {
                return;
            }
        } else {
            self.book_input_provenance.invalid_book_rejected = self
                .book_input_provenance
                .invalid_book_rejected
                .saturating_add(1);
        }
        self.book_bid_levels.clear();
        self.book_bid_levels
            .extend(bid_levels.iter().copied().filter(|(price, size)| {
                price.is_finite() && *price > 0.0 && size.is_finite() && *size > 0.0
            }));
        self.book_ask_levels.clear();
        self.book_ask_levels
            .extend(ask_levels.iter().copied().filter(|(price, size)| {
                price.is_finite() && *price > 0.0 && size.is_finite() && *size > 0.0
            }));
        if best_bid > 0.0 && best_ask >= best_bid {
            let mut bid_levels = [(0.0, 0.0); 7];
            let mut ask_levels = [(0.0, 0.0); 7];
            for (target, source) in bid_levels.iter_mut().zip(self.book_bid_levels.iter()) {
                *target = *source;
            }
            for (target, source) in ask_levels.iter_mut().zip(self.book_ask_levels.iter()) {
                *target = *source;
            }
            let sample = BookHistorySample {
                timestamp,
                bid: best_bid,
                ask: best_ask,
                bid_levels,
                ask_levels,
            };
            let should_record = self.book_history.back().is_none_or(|previous| {
                timestamp == previous.timestamp
                    || timestamp.saturating_sub(previous.timestamp)
                        >= BOOK_HISTORY_SAMPLE_INTERVAL_MS
            });
            if should_record {
                if self
                    .book_history
                    .back()
                    .is_some_and(|previous| timestamp == previous.timestamp)
                {
                    *self.book_history.back_mut().expect("history has a back") = sample;
                } else {
                    self.book_history.push_back(sample);
                }
            }
            while self.book_history.front().is_some_and(|sample| {
                sample.timestamp < timestamp.saturating_sub(60_000)
                    || self.book_history.len() > BOOK_HISTORY_SAMPLE_LIMIT
            }) {
                self.book_history.pop_front();
            }
        }
        let bid: f64 = bid_sizes
            .iter()
            .copied()
            .filter(|n| n.is_finite() && *n > 0.0)
            .sum();
        let ask: f64 = ask_sizes
            .iter()
            .copied()
            .filter(|n| n.is_finite() && *n > 0.0)
            .sum();
        if bid + ask > 0.0 {
            self.book_imbalance = Some((bid - ask) / (bid + ask));
        }
    }
}

#[cfg(test)]
mod market_input_tests {
    use super::*;

    #[test]
    fn trade_prices_fill_momentum_history_when_ticker_updates_are_sparse_and_reordered() {
        let mut engine = SignalEngine::default();
        // A newer ticker can be processed before the trade stream catches up.
        engine.on_price(12_000, 100.12, 0.0);
        for second in 0_u32..=11 {
            let price = 100.0 + f64::from(second) * 0.01;
            engine.on_trade(
                u64::from(second) * 1_000,
                price,
                1.0,
                true,
                Some(&format!("trade-{second}")),
            );
        }

        let snapshot = engine.snapshot("BTC-USDT", 12_000).unwrap();
        let momentum = snapshot
            .components
            .momentum_by_window
            .iter()
            .find(|feature| feature.window_seconds == 10)
            .and_then(|feature| feature.value);
        assert!(momentum.is_some());
    }

    #[test]
    fn late_book_events_do_not_regress_the_current_quote_or_book_state() {
        let mut engine = SignalEngine::default();
        engine.on_book(
            20_000,
            100.0,
            100.2,
            &[3.0],
            &[1.0],
            &[(100.0, 3.0)],
            &[(100.2, 1.0)],
        );
        engine.on_book(
            20_000,
            105.0,
            105.2,
            &[1.0],
            &[3.0],
            &[(105.0, 1.0)],
            &[(105.2, 3.0)],
        );
        engine.on_book(
            10_000,
            90.0,
            90.2,
            &[1.0],
            &[3.0],
            &[(90.0, 1.0)],
            &[(90.2, 3.0)],
        );

        assert_eq!(engine.best_quote, Some((20_000, 100.0, 100.2)));
        assert_eq!(engine.book_imbalance, Some(0.5));
        assert_eq!(engine.book_bid_levels, vec![(100.0, 3.0)]);
        assert_eq!(engine.book_ask_levels, vec![(100.2, 1.0)]);
        assert_eq!(
            engine.book_history.back().map(|sample| sample.timestamp),
            Some(20_000)
        );
        assert_eq!(engine.book_input_provenance.received, 3);
        assert_eq!(engine.book_input_provenance.accepted, 1);
        assert_eq!(engine.book_input_provenance.equal_timestamp_rejected, 1);
        assert_eq!(engine.book_input_provenance.older_timestamp_rejected, 1);
    }

    #[test]
    fn book_input_diagnostics_capture_source_time_receive_time_and_order_disposition() {
        let mut engine = SignalEngine::default();
        engine.on_book_with_receive_time(20_000, 30_000, 100.0, 100.2, &[1.0], &[1.0], &[], &[]);
        engine.on_book_with_receive_time(10_000, 31_000, 90.0, 90.2, &[1.0], &[1.0], &[], &[]);

        let diagnostic = engine.input_diagnostic(32_000);
        assert!(diagnostic.contains("book_events_received=2"));
        assert!(diagnostic.contains("book_quotes_accepted=1"));
        assert!(diagnostic.contains("book_older_rejected=1"));
        assert!(diagnostic.contains("book_last_source_timestamp_ms=Some(10000)"));
        assert!(diagnostic.contains("book_last_received_at_ms=Some(31000)"));
        assert!(diagnostic.contains("book_last_source_receive_delta_ms=Some(21000)"));
        assert!(diagnostic.contains("book_last_accepted_source_timestamp_ms=Some(20000)"));
    }

    #[test]
    fn delayed_source_book_keeps_event_time_and_cannot_supply_a_fresh_entry_quote() {
        let mut engine = SignalEngine::default();
        let source_timestamp = 1_000_000;
        let received_at = source_timestamp + 6 * 60 * 1_000;
        engine.on_book_with_receive_time(
            source_timestamp,
            received_at,
            100.0,
            100.2,
            &[1.0],
            &[1.0],
            &[(100.0, 1.0)],
            &[(100.2, 1.0)],
        );

        assert_eq!(engine.best_quote, Some((source_timestamp, 100.0, 100.2)));
        assert!(engine.book_snapshot("BTC-USDT", received_at).is_none());
        assert!(
            engine
                .input_diagnostic(received_at)
                .contains("book_last_source_receive_delta_ms=Some(360000)")
        );
    }

    #[test]
    fn book_history_is_sampled_and_bounded_under_high_frequency_updates() {
        let mut engine = SignalEngine::default();
        for timestamp in 0..120_000 {
            engine.on_book(
                timestamp,
                99.9,
                100.1,
                &[1.0],
                &[1.0],
                &[(99.9, 1.0)],
                &[(100.1, 1.0)],
            );
        }
        assert!(engine.book_history.len() <= BOOK_HISTORY_SAMPLE_LIMIT);
        assert!(engine.book_history.len() <= 601);
        assert_eq!(engine.book_history.back().unwrap().timestamp, 119_900);
    }
}
