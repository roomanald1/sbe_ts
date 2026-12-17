// Cold-path evaluation of Scout outcomes from authoritative executable marks.
// Only source cursors, exit-policy state and scalar excursion summaries are
// checkpointed. Quote points are consumed and discarded as they arrive.

use super::*;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ExecutableScoutMark {
    pub symbol: String,
    pub bid: f64,
    pub ask: f64,
    pub updated_at_ms: u64,
    pub source_epoch: String,
    pub source_cursor: u64,
    pub source_record_id: String,
}

impl ScoutMarketObservation {
    fn fee_rate() -> f64 {
        std::env::var("SIGNALS_TAKER_FEE_RATE")
            .or_else(|_| std::env::var("PAPER_OKX_SPOT_TAKER_FEE_RATE"))
            .ok()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite())
            .map(f64::abs)
            .unwrap_or(0.001)
            .clamp(0.0, 0.02)
    }

    pub(crate) fn from_registration(registration: serde_json::Value) -> Option<Self> {
        let required = ["decision_id", "symbol", "strategy", "direction"];
        if required.iter().any(|key| {
            registration[*key]
                .as_str()
                .is_none_or(|value| value.trim().is_empty())
        })
            || registration["timestamp"].as_u64().is_none()
            || registration["entry_price"].as_f64().is_none_or(|v| !v.is_finite() || v <= 0.0)
        {
            return None;
        }
        let entry_bid = registration["entry_bid"].as_f64();
        let entry_ask = registration["entry_ask"].as_f64();
        let quote_valid = entry_bid.zip(entry_ask).is_some_and(|(bid, ask)| {
            bid.is_finite() && ask.is_finite() && bid > 0.0 && ask >= bid
        });
        let entry_quote_lineage_valid = registration["entry_quote_timestamp_ms"]
            .as_u64()
            .is_some()
            && registration["entry_source_cursor"].as_u64().is_some()
            && registration["entry_source_epoch"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && registration["entry_source_record_id"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty());
        let mut registration = registration;
        if let Some(object) = registration.as_object_mut() {
            object.remove("sourceQuotePath");
            object.remove("quote_path_evidence");
            object.remove("samples");
        }
        Some(Self {
            registration,
            last_timestamp_ms: 0,
            checkpoint_at_ms: 0,
            source_epoch: None,
            source_cursor: None,
            source_record_id: None,
            continuity_uncertain: !quote_valid || !entry_quote_lineage_valid,
            maximum_favorable_excursion_percent: None,
            maximum_adverse_excursion_percent: None,
            first_long_positive_net_timestamp_ms: None,
            first_short_positive_net_timestamp_ms: None,
            strategy_active_seen: false,
            strategy_exit_requested: false,
            trailing_peak_return_percent: None,
            protection_peak_return_percent: None,
            breakeven_armed: false,
            emitted_horizons: BTreeSet::new(),
            pending_markouts: Vec::new(),
            exit_emitted: false,
            observation_complete: false,
        })
    }

    /// Apply one source-backed mark. Non-monotone or cross-epoch input is
    /// rejected as evidence; a cursor discontinuity is recorded explicitly.
    pub(crate) fn observe(&mut self, mark: &ExecutableScoutMark) -> Vec<ScoutMarkoutRequest> {
        let valid_source_identity = |value: &str| {
            !value.is_empty()
                && value.len() <= 128
                && value.is_ascii()
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        };
        if mark.symbol != self.registration["symbol"].as_str().unwrap_or_default()
            || !mark.bid.is_finite()
            || !mark.ask.is_finite()
            || mark.bid <= 0.0
            || mark.ask < mark.bid
            || !valid_source_identity(&mark.source_epoch)
            || !valid_source_identity(&mark.source_record_id)
        {
            return Vec::new();
        }
        if let (Some(epoch), Some(cursor)) = (&self.source_epoch, self.source_cursor) {
            if epoch != &mark.source_epoch {
                self.continuity_uncertain = true;
            } else if mark.source_cursor <= cursor {
                return Vec::new();
            } else if mark.source_cursor != cursor.saturating_add(1) {
                self.continuity_uncertain = true;
            }
            if mark.updated_at_ms <= self.last_timestamp_ms {
                return Vec::new();
            }
        }
        self.source_epoch = Some(mark.source_epoch.clone());
        self.source_cursor = Some(mark.source_cursor);
        self.source_record_id = Some(mark.source_record_id.clone());
        self.last_timestamp_ms = mark.updated_at_ms;
        let signal_at = self.registration["timestamp"].as_u64().unwrap_or_default();
        if mark.updated_at_ms < signal_at {
            return Vec::new();
        }

        let direction = self.registration["direction"].as_str().unwrap_or_default();
        let (entry, exit) = match direction {
            "bullish" => (self.registration["entry_ask"].as_f64(), Some(mark.bid)),
            "bearish" => (self.registration["entry_bid"].as_f64(), Some(mark.ask)),
            _ => (None, None),
        };
        let fee = Self::fee_rate();
        let net = entry.zip(exit).and_then(|(entry, exit)| {
            directional_scout_net_return(direction, entry, exit, fee)
        });
        if let Some(net) = net {
            self.maximum_favorable_excursion_percent = Some(
                self.maximum_favorable_excursion_percent.map_or(net, |v| v.max(net)),
            );
            self.maximum_adverse_excursion_percent = Some(
                self.maximum_adverse_excursion_percent.map_or(net, |v| v.min(net)),
            );
            let parameters = &self.registration;
            if parameters["profit_protection_activation_percent"].as_f64().is_some_and(|v| net >= v) {
                self.protection_peak_return_percent = Some(self.protection_peak_return_percent.map_or(net, |v| v.max(net)));
            }
            if parameters["trailing_activation_percent"].as_f64().is_some_and(|v| net >= v) {
                self.trailing_peak_return_percent = Some(self.trailing_peak_return_percent.map_or(net, |v| v.max(net)));
            }
            if parameters["breakeven_activation_percent"].as_f64().is_some_and(|v| net >= v) {
                self.breakeven_armed = true;
            }
        }

        // Preserve the original two-sided, fee-aware time-to-positive evidence
        // independently of the Scout's selected direction.
        if self.first_long_positive_net_timestamp_ms.is_none()
            && self.registration["entry_ask"].as_f64().is_some_and(|entry| {
                directional_scout_net_return("bullish", entry, mark.bid, fee)
                    .is_some_and(|value| value > 0.0)
            })
        {
            self.first_long_positive_net_timestamp_ms = Some(mark.updated_at_ms);
        }
        if self.first_short_positive_net_timestamp_ms.is_none()
            && self.registration["entry_bid"].as_f64().is_some_and(|entry| {
                directional_scout_net_return("bearish", entry, mark.ask, fee)
                    .is_some_and(|value| value > 0.0)
            })
        {
            self.first_short_positive_net_timestamp_ms = Some(mark.updated_at_ms);
        }

        let age_ms = mark.updated_at_ms.saturating_sub(signal_at);
        let min_hold = self.registration["scout_minimum_hold_days"].as_f64()
            .map(|days| (days * 86_400_000.0) as u64).unwrap_or_default();
        let exit_reason = if !self.exit_emitted && age_ms >= min_hold {
            if self.strategy_exit_requested {
                Some("strategy")
            } else if self.registration["scout_maximum_hold_days"].as_f64()
                .is_some_and(|days| age_ms >= (days * 86_400_000.0) as u64)
            {
                Some("maximum_hold")
            } else if age_ms
                >= self.registration["scout_maximum_duration_ms"]
                    .as_u64()
                    .unwrap_or(7 * 86_400_000)
            {
                Some("maximum_scout_duration")
            } else if let Some(net) = net {
                let stop = self.registration["stop_loss_percent"].as_f64().unwrap_or(f64::INFINITY);
                let target = self.registration["take_profit_percent"].as_f64().unwrap_or(f64::INFINITY);
                let trailing = self.trailing_peak_return_percent
                    .zip(self.registration["trailing_distance_percent"].as_f64())
                    .is_some_and(|(peak, gap)| net <= peak - gap);
                let protection = self.protection_peak_return_percent.is_some_and(|peak| {
                    let giveback = self.registration["profit_protection_giveback_percent"].as_f64().unwrap_or_default();
                    let lock = self.registration["profit_protection_minimum_lock_percent"].as_f64().unwrap_or_default();
                    net <= (peak - giveback).max(lock)
                });
                if net <= -stop { Some("stop_loss") }
                else if net >= target { Some("take_profit") }
                else if trailing { Some("trailing_stop") }
                else if self.breakeven_armed && net <= 0.0 { Some("breakeven") }
                else if protection { Some("profit_protection") }
                else { None }
            } else { None }
        } else { None };
        let mut out = Vec::new();
        for horizon in [60_u64, 300, 900, 3_600] {
            let due_at = signal_at.saturating_add(horizon.saturating_mul(1_000));
            if mark.updated_at_ms >= due_at && self.emitted_horizons.insert(horizon) {
                let lateness = mark.updated_at_ms.saturating_sub(due_at);
                if lateness <= horizon.max(30).saturating_mul(1_000) {
                    out.push(self.markout(mark, horizon, true));
                }
            }
        }
        if let Some(reason) = exit_reason {
            self.exit_emitted = true;
            let mut markout = self.markout(mark, age_ms.saturating_div(1_000).max(1), false);
            // The owning Scout instance records the selected policy scenario;
            // the precise trigger is retained alongside the scalar evidence.
            markout.scout_path_evidence.as_mut().map(|evidence| {
                evidence["exit_reason"] = serde_json::json!(reason);
                evidence["source_epoch"] = serde_json::json!(mark.source_epoch);
                evidence["source_cursor"] = serde_json::json!(mark.source_cursor);
                evidence["source_record_id"] = serde_json::json!(mark.source_record_id);
            });
            out.push(markout);
        }
        self.observation_complete = self.exit_emitted && self.emitted_horizons.len() == 4;
        out
    }

    fn markout(&self, mark: &ExecutableScoutMark, horizon: u64, observation_only: bool) -> ScoutMarkoutRequest {
        let decision_id = self.registration["decision_id"].as_str().unwrap_or_default().to_owned();
        let signal_timestamp_ms = self.registration["timestamp"].as_u64().unwrap_or_default();
        let entry_price = self.registration["entry_price"].as_f64().unwrap_or_default();
        let direction = self.registration["direction"].as_str().unwrap_or_default();
        let (entry_bid, entry_ask) = (self.registration["entry_bid"].as_f64(), self.registration["entry_ask"].as_f64());
        let (long_gross, short_gross) = (
            (mark.bid / entry_price - 1.0) * 100.0,
            ((entry_price - mark.ask) / entry_price) * 100.0,
        );
        let fee = Self::fee_rate();
        let long_net = entry_ask.and_then(|entry| directional_scout_net_return("bullish", entry, mark.bid, fee));
        let short_net = entry_bid.and_then(|entry| directional_scout_net_return("bearish", entry, mark.ask, fee));
        ScoutMarkoutRequest {
            decision_id,
            symbol: mark.symbol.clone(),
            signal_timestamp_ms,
            evaluated_timestamp_ms: mark.updated_at_ms,
            taker_fee_rate: fee,
            observation_only,
            horizon_seconds: horizon,
            long_net_percent: long_net,
            short_net_percent: short_net,
            reference_entry_price: Some(entry_price),
            reference_exit_price: Some((mark.bid + mark.ask) / 2.0),
            entry_bid,
            entry_ask,
            exit_bid: Some(mark.bid),
            exit_ask: Some(mark.ask),
            long_gross_percent: Some(long_gross),
            short_gross_percent: Some(short_gross),
            long_time_to_positive_net_seconds: self.first_long_positive_net_timestamp_ms.map(|at| at.saturating_sub(signal_timestamp_ms) / 1_000),
            short_time_to_positive_net_seconds: self.first_short_positive_net_timestamp_ms.map(|at| at.saturating_sub(signal_timestamp_ms) / 1_000),
            scout_path_evidence: Some(serde_json::json!({
                "schema_version":1,
                "source":"paper_exchange_executable_mark_stream",
                "observation_only":observation_only,
                "direction":direction,
                "entry_quote_timestamp":self.registration["entry_quote_timestamp_ms"],
                "evaluated_timestamp":mark.updated_at_ms,
                "maximum_favorable_excursion_percent":self.maximum_favorable_excursion_percent,
                "maximum_adverse_excursion_percent":self.maximum_adverse_excursion_percent,
                "continuity_uncertain":self.continuity_uncertain,
                "complete":false,
                "completeness_reason":if self.continuity_uncertain { "source_continuity_unknown" } else { "scalar_extrema_only_no_path_retained" },
                "source_epoch":mark.source_epoch,
                "source_cursor":mark.source_cursor,
                "source_record_id":mark.source_record_id
            })),
            executable_arm_evidence: None,
        }
    }
}

fn directional_scout_net_return(direction: &str, entry: f64, exit: f64, fee: f64) -> Option<f64> {
    if !entry.is_finite() || !exit.is_finite() || entry <= 0.0 || exit <= 0.0 { return None; }
    let gross = match direction {
        "bullish" => (exit / entry - 1.0) * 100.0,
        "bearish" => ((entry - exit) / entry) * 100.0,
        _ => return None,
    };
    Some(gross - 2.0 * fee * 100.0)
}

#[cfg(test)]
mod market_observer_tests {
    use super::*;

    fn registration() -> serde_json::Value {
        serde_json::json!({
            "decision_id":"decision-1","symbol":"BTC-USDT","timestamp":1000,
            "direction":"bullish","entry_price":100.0,"entry_bid":99.9,"entry_ask":100.1,
            "strategy":"live-momentum","exit_scenario":"strategy","strategy_exit_enabled":false,
            "stop_loss_percent":0.5,"take_profit_percent":0.8,
            "profit_protection_activation_percent":0.15,"profit_protection_giveback_percent":0.1,
            "profit_protection_minimum_lock_percent":0.05
        })
    }

    #[test]
    fn cold_observer_emits_fixed_horizon_and_exit_with_exact_source_identity() {
        let mut observer = ScoutMarketObservation::from_registration(registration()).unwrap();
        let mut out = Vec::new();
        for (cursor, at, bid, ask) in [(1, 1000, 100.1, 100.2), (2, 61_000, 100.4, 100.5)] {
            out.extend(observer.observe(&ExecutableScoutMark {
                symbol:"BTC-USDT".into(), bid, ask, updated_at_ms:at,
                source_epoch:"epoch-a".into(), source_cursor:cursor,
                source_record_id:format!("book-{cursor}"),
            }));
        }
        assert_eq!(out.len(), 1);
        assert!(out[0].observation_only);
        assert_eq!(out[0].horizon_seconds, 60);
        assert_eq!(out[0].decision_id, "decision-1");
        assert_eq!(out[0].scout_path_evidence.as_ref().unwrap()["source_record_id"], "book-2");
        let serialized = serde_json::to_string(&observer).unwrap();
        assert!(serialized.contains("\"source_record_id\":\"book-2\""));
        assert!(!serialized.contains("\"bid\":100.1"));
        assert!(!serialized.contains("book-1"));
    }

    #[test]
    fn relocated_horizon_outcome_matches_executable_quote_and_fee_contract() {
        let mut observer = ScoutMarketObservation::from_registration(registration()).unwrap();
        let output = observer.observe(&ExecutableScoutMark {
            symbol: "BTC-USDT".into(),
            bid: 100.6,
            ask: 100.7,
            updated_at_ms: 61_000,
            source_epoch: "epoch-a".into(),
            source_cursor: 43,
            source_record_id: "book-43".into(),
        });

        assert_eq!(output.len(), 1);
        let outcome = &output[0];
        let expected_long_net = (100.6 / 100.1 - 1.0) * 100.0 - 0.2;
        assert!((outcome.long_net_percent.unwrap() - expected_long_net).abs() < 1e-10);
        assert_eq!(outcome.entry_ask, Some(100.1));
        assert_eq!(outcome.exit_bid, Some(100.6));
        assert_eq!(outcome.horizon_seconds, 60);
        assert_eq!(outcome.evaluated_timestamp_ms, 61_000);
        assert_eq!(outcome.long_time_to_positive_net_seconds, Some(60));
        assert_eq!(
            outcome.scout_path_evidence.as_ref().unwrap()["source_record_id"],
            "book-43"
        );
    }

    #[test]
    fn cold_observer_records_restart_and_cursor_gaps_without_path_capture() {
        let mut observer = ScoutMarketObservation::from_registration(registration()).unwrap();
        let _ = observer.observe(&ExecutableScoutMark {
            symbol:"BTC-USDT".into(), bid:100.1, ask:100.2, updated_at_ms:2_000,
            source_epoch:"epoch-a".into(), source_cursor:10, source_record_id:"book-10".into(),
        });
        assert_eq!(observer.source_record_id.as_deref(), Some("book-10"));
        let restored: ScoutMarketObservation = serde_json::from_str(&serde_json::to_string(&observer).unwrap()).unwrap();
        let _ = restored;
        let _ = observer.observe(&ExecutableScoutMark {
            symbol:"BTC-USDT".into(), bid:100.2, ask:100.3, updated_at_ms:3_000,
            source_epoch:"epoch-a".into(), source_cursor:12, source_record_id:"book-12".into(),
        });
        assert!(observer.continuity_uncertain);
        let serialized = serde_json::to_string(&observer).unwrap();
        assert!(!serialized.contains("latest_sample"));
        assert!(!serialized.contains("bid\":100.1"));
    }

    #[test]
    fn cold_observer_emits_fee_aware_stop_with_source_lineage() {
        let mut observer = ScoutMarketObservation::from_registration(registration()).unwrap();
        let out = observer.observe(&ExecutableScoutMark {
            symbol:"BTC-USDT".into(), bid:99.55, ask:99.65, updated_at_ms:2_000,
            source_epoch:"epoch-a".into(), source_cursor:1, source_record_id:"mark-stop".into(),
        });
        assert_eq!(out.len(), 1);
        assert!(!out[0].observation_only);
        assert_eq!(out[0].scout_path_evidence.as_ref().unwrap()["exit_reason"], "stop_loss");
        assert_eq!(out[0].scout_path_evidence.as_ref().unwrap()["source_record_id"], "mark-stop");
        assert!(out[0].long_net_percent.unwrap() < -0.5);
    }

    #[test]
    fn strategy_invalidation_is_applied_by_the_cold_observer() {
        let mut observer = ScoutMarketObservation::from_registration(registration()).unwrap();
        observer.strategy_active_seen = true;
        observer.strategy_exit_requested = true;
        let out = observer.observe(&ExecutableScoutMark {
            symbol:"BTC-USDT".into(), bid:100.2, ask:100.3, updated_at_ms:2_000,
            source_epoch:"epoch-a".into(), source_cursor:1, source_record_id:"mark-strategy-exit".into(),
        });
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].scout_path_evidence.as_ref().unwrap()["exit_reason"], "strategy");
    }

    #[test]
    fn source_identity_is_required_and_positive_net_timestamps_remain_two_sided() {
        let mut observer = ScoutMarketObservation::from_registration(registration()).unwrap();
        let invalid = observer.observe(&ExecutableScoutMark {
            symbol:"BTC-USDT".into(), bid:100.2, ask:100.3, updated_at_ms:2_000,
            source_epoch:String::new(), source_cursor:1, source_record_id:"book-1".into(),
        });
        assert!(invalid.is_empty());
        assert_eq!(observer.source_cursor, None);

        let valid = observer.observe(&ExecutableScoutMark {
            symbol:"BTC-USDT".into(), bid:100.6, ask:100.7, updated_at_ms:3_000,
            source_epoch:"epoch-a".into(), source_cursor:1, source_record_id:"book-1".into(),
        });
        assert!(valid.is_empty());
        assert_eq!(observer.first_long_positive_net_timestamp_ms, Some(3_000));
        assert_eq!(observer.first_short_positive_net_timestamp_ms, None);
    }

    #[test]
    fn restart_checkpoint_stores_only_active_scalar_state_and_source_cursor() {
        let path = std::env::temp_dir().join(format!("scout-market-observation-{}-{}.sqlite", std::process::id(), scout_now_ms()));
        let mut observer = ScoutMarketObservation::from_registration(registration()).unwrap();
        observer.source_epoch = Some("epoch-a".into());
        observer.source_cursor = Some(42);
        observer.source_record_id = Some("book-42".into());
        observer.maximum_favorable_excursion_percent = Some(0.25);
        observer.pending_markouts.push(ScoutMarkoutRequest {
            decision_id: "decision-1".into(),
            symbol: "BTC-USDT".into(),
            evaluated_timestamp_ms: 60_000,
            horizon_seconds: 60,
            observation_only: true,
            ..ScoutMarkoutRequest::default()
        });
        let mut state = PersistedState::default();
        state.scout_market_observations.insert("decision-1".into(), observer);
        persist_scout_state(&path, &state, &["scout_market_observations@decision-1"]).unwrap();
        let restored = load_scout_state(&path).unwrap();
        let restored = &restored.scout_market_observations["decision-1"];
        assert_eq!(restored.source_cursor, Some(42));
        assert_eq!(restored.source_record_id.as_deref(), Some("book-42"));
        assert_eq!(restored.maximum_favorable_excursion_percent, Some(0.25));
        assert!(restored.continuity_uncertain);
        assert_eq!(restored.pending_markouts.len(), 1);
        assert_eq!(restored.pending_markouts[0].horizon_seconds, 60);
        let payload: String = rusqlite::Connection::open(&path).unwrap().query_row(
            "SELECT payload FROM scout_records WHERE collection='scout_market_observations' AND record_key='decision-1'", [], |row| row.get(0)
        ).unwrap();
        assert!(!payload.contains("sourceQuotePath"));
        assert!(!payload.contains("quote_path_evidence"));
        assert!(!payload.contains("samples"));
        assert!(!payload.contains("mark-stop"));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
