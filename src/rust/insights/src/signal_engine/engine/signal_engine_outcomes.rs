const MAX_SCOUT_SCOUT_DURATION_MS: u64 = 7 * 86_400_000;
const MAX_COMPLETED_SCOUT_IDS_PER_SYMBOL: usize = 1_024;
const SIGNAL_PRICE_SAMPLE_INTERVAL_MS: u64 = 1_000;

fn scout_exit_trigger(
    pending: &mut PendingOutcome,
    quote: Option<(u64, f64, f64)>,
) -> Option<&'static str> {
    let Some((_, bid, ask)) = quote else {
        return None;
    };
    let (entry, exit) = match pending.direction.as_str() {
        "bullish" => (pending.entry_ask, bid),
        "bearish" => (pending.entry_bid, ask),
        _ => return None,
    };
    let (Some(entry), Some(stop), Some(target)) = (
        entry,
        pending.stop_loss_percent,
        pending.take_profit_percent,
    ) else {
        return None;
    };
    let Some(return_percent) =
        directional_net_return(&pending.direction, entry, exit, pending.taker_fee_rate)
    else {
        return None;
    };
    if let Some(activation) = pending.profit_protection_activation_percent {
        if return_percent >= activation {
            pending.profit_protection_peak_return_percent = Some(
                pending
                    .profit_protection_peak_return_percent
                    .map_or(return_percent, |peak| peak.max(return_percent)),
            );
        }
    }
    if pending
        .trailing_activation_percent
        .is_some_and(|activation| return_percent >= activation)
    {
        pending.trailing_peak_return_percent = Some(
            pending
                .trailing_peak_return_percent
                .map_or(return_percent, |peak| peak.max(return_percent)),
        );
    }
    if pending
        .breakeven_activation_percent
        .is_some_and(|activation| return_percent >= activation)
    {
        pending.breakeven_armed = true;
    }
    let trailing_exit = pending
        .trailing_peak_return_percent
        .zip(pending.trailing_distance_percent)
        .is_some_and(|(peak, distance)| return_percent <= peak - distance);
    let protection_exit = pending
        .profit_protection_peak_return_percent
        .is_some_and(|peak| {
            let giveback = pending
                .profit_protection_giveback_percent
                .unwrap_or_default();
            let minimum_lock = pending
                .profit_protection_minimum_lock_percent
                .unwrap_or_default();
            return_percent <= (peak - giveback).max(minimum_lock)
        });
    if return_percent <= -stop {
        Some("stop_loss")
    } else if return_percent >= target {
        Some("take_profit")
    } else if trailing_exit {
        Some("trailing_stop")
    } else if pending.breakeven_armed && return_percent <= 0.0 {
        Some("breakeven")
    } else if protection_exit {
        Some("profit_protection")
    } else {
        None
    }
}

impl SignalEngine {
    fn remember_completed_scout(&mut self, sample_id: String) {
        if !self.completed_scout_ids.insert(sample_id.clone()) {
            return;
        }
        self.completed_scout_order.push_back(sample_id);
        while self.completed_scout_order.len() > MAX_COMPLETED_SCOUT_IDS_PER_SYMBOL {
            if let Some(expired) = self.completed_scout_order.pop_front() {
                self.completed_scout_ids.remove(&expired);
            }
        }
    }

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
            let current_quote = self.best_quote.filter(|(quote_time, _, _)| {
                *quote_time <= timestamp && timestamp.saturating_sub(*quote_time) <= MAX_BOOK_AGE_MS
            });
            let is_scout = pending.sample_id.is_some() && !pending.scout_observation_only;
            // Exit-policy What-if requires a synchronized executable bid/ask;
            // a trade print cannot establish spread or fee-adjusted execution.
            let scout_mark_quote = current_quote;
            let scout_age_ms = timestamp.saturating_sub(pending.timestamp);
            let minimum_hold_active = pending
                .scout_minimum_hold_days
                .is_some_and(|days| scout_age_ms < (days * 86_400_000.0) as u64);
            let maximum_hold_elapsed = pending
                .scout_maximum_hold_days
                .is_some_and(|days| scout_age_ms >= (days * 86_400_000.0) as u64);
            let maximum_scout_duration_elapsed = is_scout
                && scout_age_ms
                    >= pending
                        .scout_maximum_duration_ms
                        .unwrap_or(MAX_SCOUT_SCOUT_DURATION_MS);
            let scout_exit_reason = if !is_scout {
                None
            } else if pending.strategy_exit_requested && !minimum_hold_active {
                Some("strategy")
            } else if maximum_hold_elapsed {
                Some("maximum_hold")
            } else if maximum_scout_duration_elapsed {
                Some("maximum_scout_duration")
            } else if let Some(reason) = scout_exit_trigger(&mut pending, scout_mark_quote) {
                Some(reason)
            } else {
                None
            };
            let scout_exit = is_scout && scout_mark_quote.is_some() && scout_exit_reason.is_some();
            let fixed_horizon_exit = !is_scout
                && timestamp
                    >= pending
                        .timestamp
                        .saturating_add(pending.horizon_seconds * 1000);
            // A dormant symbol can receive its next price hours after a Scout
            // horizon. That price is not a measurement of the requested horizon.
            if fixed_horizon_exit && pending.scout_observation_only {
                let due_at = pending
                    .timestamp
                    .saturating_add(pending.horizon_seconds.saturating_mul(1_000));
                let maximum_delay_ms = pending.horizon_seconds.max(30).saturating_mul(1_000);
                let lateness_ms = timestamp.saturating_sub(due_at);
                if lateness_ms > maximum_delay_ms {
                    crate::latency::record_late_scout_observation_drop(
                        pending.horizon_seconds,
                        lateness_ms,
                    );
                    continue;
                }
            }
            if scout_exit || fixed_horizon_exit {
                let evaluation_horizon_seconds = if is_scout {
                    timestamp
                        .saturating_sub(pending.timestamp)
                        .saturating_div(1000)
                        .max(1)
                } else {
                    pending.horizon_seconds
                };
                let change = (price / pending.base_price - 1.0) * 100.0;
                let direction_match = match pending.direction.as_str() {
                    "bullish" => change > 0.0,
                    "bearish" => change < 0.0,
                    _ => false,
                };
                let exit_quote = if is_scout {
                    scout_mark_quote
                } else {
                    self.best_quote.filter(|(quote_time, _, _)| {
                        *quote_time <= timestamp
                            && timestamp.saturating_sub(*quote_time) <= MAX_BOOK_AGE_MS
                    })
                };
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

                let mut path_high = pending.base_price;
                let mut path_high_timestamp = pending.timestamp;
                let mut path_low = pending.base_price;
                let mut path_low_timestamp = pending.timestamp;
                for (sample_time, sample_price) in self.prices.iter().filter(|(sample_time, _)| {
                    *sample_time >= pending.timestamp && *sample_time <= timestamp
                }) {
                    if *sample_price > path_high {
                        path_high = *sample_price;
                        path_high_timestamp = *sample_time;
                    }
                    if *sample_price < path_low {
                        path_low = *sample_price;
                        path_low_timestamp = *sample_time;
                    }
                }
                let exit_quote = if is_scout {
                    scout_mark_quote
                } else {
                    self.best_quote.filter(|(quote_time, _, _)| {
                        *quote_time <= timestamp
                            && timestamp.saturating_sub(*quote_time) <= MAX_BOOK_AGE_MS
                    })
                };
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
                    path_high,
                    path_high_timestamp,
                    path_low,
                    path_low_timestamp,
                    long_time_to_positive_net_seconds: pending
                        .first_long_positive_net_timestamp
                        .map(|first| first.saturating_sub(pending.timestamp) / 1000),
                    short_time_to_positive_net_seconds: pending
                        .first_short_positive_net_timestamp
                        .map(|first| first.saturating_sub(pending.timestamp) / 1000),
                    scout_path_evidence: pending.sample_id.as_ref().map(|_| {
                        let path = &pending.scout_path;
                        let source_freshness_ms = path
                            .last_source_timestamp
                            .filter(|source_time| *source_time <= timestamp)
                            .map(|source_time| timestamp.saturating_sub(source_time));
                        let starts_near_signal = path.first_source_timestamp.is_some_and(|first| {
                            first >= pending.timestamp
                                && first.saturating_sub(pending.timestamp) <= MAX_BOOK_AGE_MS
                        });
                        let endpoint_near_horizon = !pending.scout_observation_only
                            || path.last_source_timestamp.is_some_and(|last| {
                                let target = pending
                                    .timestamp
                                    .saturating_add(pending.horizon_seconds.saturating_mul(1_000));
                                last.abs_diff(target) <= MAX_BOOK_AGE_MS
                            });
                        let completeness_reason = if path.interrupted_by_process_restart {
                            "process_restart_interrupted"
                        } else if path.capture_failed {
                            "durable_capture_failed"
                        } else if path.truncated {
                            "retained_path_truncated"
                        } else if pending.entry_quote_timestamp.is_none() {
                            "missing_entry_quote"
                        } else if path.sample_count == 0 {
                            "no_book_samples"
                        } else if !path.source_timestamps_monotonic {
                            "non_monotonic_source_timestamps"
                        } else if path.maximum_gap_ms > MAX_BOOK_AGE_MS {
                            "maximum_gap_exceeded"
                        } else if !starts_near_signal {
                            "coverage_starts_late"
                        } else if source_freshness_ms.is_none_or(|age| age > MAX_BOOK_AGE_MS) {
                            "stale_at_evaluation"
                        } else if !endpoint_near_horizon {
                            "horizon_endpoint_missing"
                        } else {
                            "complete"
                        };
                        ScoutPathEvidence {
                            schema_version: 1,
                            source: "per_symbol_book_event".into(),
                            completeness_basis: "observed_book_events_with_5s_max_gap".into(),
                            per_symbol_freshness_guaranteed: false,
                            observation_only: pending.scout_observation_only,
                            direction: pending.direction.clone(),
                            executable_side: match pending.direction.as_str() {
                                "bullish" => "sell_bid_for_long".into(),
                                "bearish" => "buy_ask_for_short".into(),
                                _ => "unsupported_direction".into(),
                            },
                            entry_quote_timestamp: pending.entry_quote_timestamp,
                            first_source_event_timestamp: path.first_source_timestamp,
                            last_source_event_timestamp: path.last_source_timestamp,
                            evaluated_timestamp: timestamp,
                            source_freshness_ms,
                            sample_count: path.sample_count,
                            maximum_gap_ms: path.maximum_gap_ms,
                            source_timestamps_monotonic: path.source_timestamps_monotonic,
                            maximum_favorable_excursion_percent: path
                                .maximum_favorable_excursion_percent,
                            maximum_adverse_excursion_percent: path
                                .maximum_adverse_excursion_percent,
                            compact_learning_evidence: (completeness_reason == "complete")
                                .then(|| path.learning.evidence()),
                            complete: completeness_reason == "complete",
                            completeness_reason: completeness_reason.into(),
                        }
                    }),
                };
                let scout_id = pending.sample_id.clone();
                if let Some(sample_id) = scout_id
                    .as_ref()
                    .filter(|_| !pending.scout_observation_only)
                {
                    self.remember_completed_scout(sample_id.clone());
                }
                outcomes.push(CompletedSignalOutcome {
                    legacy,
                    evaluation,
                    scout_id,
                    strategy: pending.strategy.clone(),
                    scout_exit_reason,
                    scout_observation_only: pending.scout_observation_only,
                });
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
}

#[cfg(test)]
mod completed_scout_id_tests {
    use super::*;

    #[test]
    fn completed_scout_deduplication_history_is_bounded() {
        let mut engine = SignalEngine::default();
        for index in 0..=MAX_COMPLETED_SCOUT_IDS_PER_SYMBOL {
            engine.remember_completed_scout(format!("sample-{index}"));
        }

        assert_eq!(
            engine.completed_scout_order.len(),
            MAX_COMPLETED_SCOUT_IDS_PER_SYMBOL
        );
        assert_eq!(
            engine.completed_scout_ids.len(),
            MAX_COMPLETED_SCOUT_IDS_PER_SYMBOL
        );
        assert!(!engine.completed_scout_ids.contains("sample-0"));
        assert!(
            engine
                .completed_scout_ids
                .contains(&format!("sample-{MAX_COMPLETED_SCOUT_IDS_PER_SYMBOL}"))
        );
    }
}
