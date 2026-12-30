fn strategies_represented_in_portfolio_or_exposure(settings: &Settings) -> Vec<Strategy> {
    let mut identities = settings
        .active_portfolio_revision
        .iter()
        .flat_map(|revision| revision.entries.keys().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    for strategies in settings.strategy_positions.values() {
        identities.extend(strategies.keys().cloned());
    }
    identities.extend(
        settings
            .positions
            .values()
            .filter_map(|position| position.strategy.clone()),
    );
    identities.extend(
        settings
            .orders
            .iter()
            .filter_map(|order| order.strategy.clone()),
    );
    identities
        .into_iter()
        .filter_map(|identity| Strategy::from_name(&identity))
        .collect()
}

fn diagnostic_strategy_blocker(diagnostic: &StrategyDiagnostic) -> Option<StrategyBlocker> {
    let (symbol, reason) =
        if diagnostic.btc_gate_required && diagnostic.btc_gate_passed == Some(false) {
            let window = diagnostic
                .btc_window_days
                .map(|days| format!("SMA{days}"))
                .unwrap_or_else(|| "trend average".to_owned());
            (
                "BTC-USDT".to_owned(),
                match (diagnostic.btc_close, diagnostic.btc_sma) {
                    (Some(close), Some(sma)) => {
                        format!("BTC trend gate not passed: close {close:.2} vs {window} {sma:.2}")
                    }
                    _ => format!("BTC trend gate not passed ({window})"),
                },
            )
        } else {
            let failed = diagnostic.symbols.iter().find_map(|item| {
                if !item.evaluated || item.signal_active {
                    return None;
                }
                if diagnostic.strategy == "relative-strength-90-sma200"
                    && item.secondary_passed == Some(false)
                {
                    let rule = item.secondary_rule.as_deref().unwrap_or("Own SMA200 gate");
                    let threshold = item
                        .secondary_level
                        .map(|value| format!("{value:.8}"))
                        .unwrap_or_else(|| "unavailable".to_owned());
                    let distance = item
                        .secondary_distance_percent
                        .map(|value| format!("{value:.2}%"))
                        .unwrap_or_else(|| "unavailable".to_owned());
                    return Some((
                        item.symbol.clone(),
                        format!(
                        "{rule} not met: close {:.8}, threshold {threshold}; distance {distance}",
                        item.close
                    ),
                    ));
                }
                if !item.eligible {
                    return Some((
                        item.symbol.clone(),
                        "not eligible for this strategy".to_owned(),
                    ));
                }
                if !item.primary_passed {
                    let unit = item.primary_metric_unit.as_deref().unwrap_or("");
                    let observed = item
                        .primary_metric_value
                        .map(|value| format!("{value:.2} {unit}"))
                        .unwrap_or_else(|| "unavailable".to_owned());
                    let threshold = item
                        .primary_level
                        .map(|value| format!("{value:.2} {unit}"))
                        .unwrap_or_else(|| "unavailable".to_owned());
                    let distance = item
                        .primary_distance_percent
                        .map(|value| {
                            format!(
                                "{value:.2} {}",
                                item.primary_distance_unit.as_deref().unwrap_or("%")
                            )
                        })
                        .unwrap_or_else(|| "unavailable".to_owned());
                    return Some((
                        item.symbol.clone(),
                        format!(
                            "{} not met: observed {}, threshold {}; distance {}",
                            item.primary_rule, observed, threshold, distance,
                        ),
                    ));
                }
                if item.secondary_passed == Some(false) {
                    return Some((
                        item.symbol.clone(),
                        format!(
                            "{} not met (distance {:.2}%)",
                            item.secondary_rule.as_deref().unwrap_or("secondary rule"),
                            item.secondary_distance_percent.unwrap_or_default()
                        ),
                    ));
                }
                None
            })?;
            failed
        };
    Some(StrategyBlocker {
        strategy: diagnostic.strategy.clone(),
        symbol,
        reason,
        timestamp_ms: diagnostic.as_of_ms,
    })
}

#[cfg(test)]
mod strategy_blocker_tests {
    use super::*;
    use strategy::daily::StrategySymbolDiagnostic;

    #[test]
    fn reports_the_failed_strategy_rule_and_observed_metric() {
        let diagnostic = StrategyDiagnostic {
            strategy: "trend-50-200".to_owned(),
            as_of_ms: 123,
            btc_close: None,
            btc_sma: None,
            btc_distance_percent: None,
            btc_gate_required: false,
            btc_gate_passed: None,
            btc_window_days: None,
            btc_source_close_time_ms: None,
            btc_source_timeframe: None,
            symbols: vec![StrategySymbolDiagnostic {
                symbol: "ETH-USDT".to_owned(),
                close: 90.0,
                eligible: true,
                primary_rule: "price above SMA50".to_owned(),
                primary_level: Some(100.0),
                primary_distance_percent: Some(-10.0),
                primary_distance_unit: Some("%".to_owned()),
                primary_metric_value: Some(90.0),
                primary_metric_unit: Some("price".to_owned()),
                primary_passed: false,
                secondary_rule: None,
                secondary_level: None,
                secondary_distance_percent: None,
                secondary_passed: None,
                evaluated: true,
                signal_active: false,
                leader_gap_percent: None,
                relative_strength_gap_pp: None,
                rsi_exit_level: None,
                maximum_hold_days: None,
                trend_return_windows: None,
            }],
        };

        let blocker = diagnostic_strategy_blocker(&diagnostic).unwrap();
        assert_eq!(blocker.strategy, "trend-50-200");
        assert_eq!(blocker.symbol, "ETH-USDT");
        assert!(blocker.reason.contains("observed 90.00 price"));
        assert!(blocker.reason.contains("threshold 100.00 price"));
        assert_eq!(blocker.timestamp_ms, 123);
    }

    #[test]
    fn entry_diagnostic_history_exposes_cycle_bound_without_claiming_time_window() {
        let retention =
            entry_diagnostic_history_retention(&[1_000, 31_000, 61_000], Some(31_000), 3, 12_000);
        let value = serde_json::to_value(retention).unwrap();

        assert_eq!(value["basis"], "bounded_cycle_count");
        assert_eq!(value["maximumCycles"], 100);
        assert_eq!(value["observedCycles"], 3);
        assert!(value["timeWindowMs"].is_null());
        assert_eq!(value["oldestTimestampMs"], 1_000);
        assert_eq!(value["newestTimestampMs"], 61_000);
        assert_eq!(value["checkpointRequestedThroughTimestampMs"], 31_000);
        assert_eq!(value["checkpointRequestedCycles"], 3);
        assert_eq!(value["checkpointRequestedBytes"], 12_000);
        assert_eq!(value["maximumCheckpointBytes"], 1_000_000);
    }
}

fn capital_allocation_status(
    state: &AutoTraderState,
    settings: &Settings,
    now_ms: u64,
) -> CapitalAllocationStatus {
    const SNAPSHOT_MAX_AGE_MS: u64 = 60_000;
    let snapshot = state
        .capital_allocation_snapshot
        .try_lock()
        .map(|snapshot| snapshot.clone())
        .unwrap_or_default();
    let allocation_telemetry_current = now_ms.saturating_sub(snapshot.as_of_ms)
        <= SNAPSHOT_MAX_AGE_MS
        && (snapshot.pool_limit - settings.daily_notional_limit).abs() <= 1e-9;
    let candidates = if allocation_telemetry_current {
        snapshot.candidates
    } else {
        BTreeMap::new()
    };
    let portfolio_strategies = strategies_represented_in_portfolio_or_exposure(settings);
    let mut rows = Vec::with_capacity(candidates.len() + portfolio_strategies.len());
    for ((strategy, symbol, horizon), candidate) in &candidates {
        let Some(entry) = allocation_portfolio_entry(settings, strategy) else {
            continue;
        };
        if entry.status != strategy::PortfolioEntryStatus::Enabled {
            continue;
        }
        let used = candidate_used_notional(settings, strategy, symbol);
        let reserved = candidate_reserved_notional(settings, strategy, symbol);
        let effective_allocation = candidate.effective_allocation.max(used + reserved);
        rows.push(CapitalAllocationRow {
            strategy: strategy.clone(),
            portfolio_status: Some(format!("{:?}", entry.status).to_ascii_lowercase()),
            configuration_hash: entry.configuration_hash.clone(),
            portfolio_revision_id: settings
                .active_portfolio_revision
                .as_ref()
                .map(|r| r.revision_id.clone()),
            symbol: symbol.clone(),
            horizon: horizon.clone(),
            // A current candidate budget must never understate capital already
            // committed to this strategy/symbol.
            effective_allocation,
            reserved,
            used,
            utilization: (effective_allocation > 0.0)
                .then_some((used + reserved) / effective_allocation),
            evidence_eligible: candidate.evidence_eligible,
            state: candidate.state.clone(),
            reason: candidate.reason.clone(),
        });
    }
    for strategy in &portfolio_strategies {
        let name = strategy.as_str();
        let horizon = if strategy.is_live_insight() {
            "intraday"
        } else {
            "daily"
        };
        let mut symbols = std::collections::BTreeSet::new();
        for (symbol, positions) in &settings.strategy_positions {
            if positions.contains_key(name) {
                symbols.insert(symbol.clone());
            }
        }
        if settings.strategy_positions.is_empty() {
            for (symbol, position) in &settings.positions {
                if position.strategy.as_deref() == Some(name) {
                    symbols.insert(symbol.clone());
                }
            }
        }
        for order in &settings.orders {
            if order.strategy.as_deref() == Some(name)
                && order.purpose == "signal"
                && matches!(
                    order.status.as_str(),
                    "submitting" | "accepted" | "resting" | "partially_filled"
                )
                && order.quantity > order.filled_quantity + 1e-12
            {
                symbols.insert(order.symbol.clone());
            }
        }
        for symbol in symbols {
            let key = (name.to_owned(), symbol.clone(), horizon.to_owned());
            if candidates.contains_key(&key) {
                continue;
            }
            let used = candidate_used_notional(settings, name, &symbol);
            let reserved = candidate_reserved_notional(settings, name, &symbol);
            let committed = used + reserved;
            if committed <= 0.0 {
                continue;
            }
            rows.push(CapitalAllocationRow {
                strategy: name.to_owned(),
                portfolio_status: active_portfolio_entry(settings, name)
                    .map(|entry| format!("{:?}", entry.status).to_ascii_lowercase()),
                configuration_hash: active_portfolio_entry(settings, name)
                    .and_then(|entry| entry.configuration_hash.clone()),
                portfolio_revision_id: settings.active_portfolio_revision.as_ref().map(|r| r.revision_id.clone()),
                symbol,
                horizon: horizon.to_owned(),
                effective_allocation: committed,
                reserved,
                used,
                utilization: Some(1.0),
                evidence_eligible: None,
                state: "committed".to_owned(),
                reason: "Existing strategy position or active signal order is committed from the shared pool; no fresh candidate budget is reported for this row".to_owned(),
            });
        }
        if strategy.is_dated_carry()
            && settings.dated_carry_reserved_usd > 0.0
            && !rows.iter().any(|row| row.strategy == name)
        {
            let committed = settings.dated_carry_reserved_usd;
            rows.push(CapitalAllocationRow {
                strategy: name.to_owned(),
                portfolio_status: active_portfolio_entry(settings, name)
                    .map(|entry| format!("{:?}", entry.status).to_ascii_lowercase()),
                configuration_hash: active_portfolio_entry(settings, name)
                    .and_then(|entry| entry.configuration_hash.clone()),
                portfolio_revision_id: settings.active_portfolio_revision.as_ref().map(|r| r.revision_id.clone()),
                symbol: "*".to_owned(),
                horizon: "daily".to_owned(),
                effective_allocation: committed,
                reserved: 0.0,
                used: committed,
                utilization: Some(1.0),
                evidence_eligible: None,
                state: "committed".to_owned(),
                reason: "Open dated-carry spot and future exposure is committed from the shared pool; new sizing remains bounded by the separate carry-book spot cap".to_owned(),
            });
            continue;
        }
        if rows.iter().any(|row| row.strategy == name) {
            continue;
        }
        rows.push(CapitalAllocationRow {
            strategy: name.to_owned(),
            portfolio_status: active_portfolio_entry(settings, name)
                .map(|entry| format!("{:?}", entry.status).to_ascii_lowercase()),
            configuration_hash: active_portfolio_entry(settings, name)
                .and_then(|entry| entry.configuration_hash.clone()),
            portfolio_revision_id: settings
                .active_portfolio_revision
                .as_ref()
                .map(|r| r.revision_id.clone()),
            symbol: "*".to_owned(),
            horizon: horizon.to_owned(),
            effective_allocation: 0.0,
            reserved: 0.0,
            used: 0.0,
            utilization: None,
            evidence_eligible: None,
            state: "unavailable".to_owned(),
            reason: "No fresh eligible directional candidate; capital remains in the shared pool"
                .to_owned(),
        });
    }
    // QEPR entries are catalogue identities, not Strategy enum variants. Project
    // them directly from the active revision and use the exact id/version/hash
    // allocation key used by the allocator; never join on a display label.
    if let Some(revision) = settings.active_portfolio_revision.as_ref() {
        for entry in revision.entries.values().filter(|entry| {
            entry.configuration_hash.as_ref().is_some_and(|hash| {
                settings
                    .qepr_observation_registry
                    .values()
                    .any(|registration| {
                        let identity = &registration.candidate_configuration_identity;
                        identity.candidate_id == entry.strategy_id
                            && identity.configuration_version.to_string()
                                == entry.implementation_version
                            && identity.content_hash == *hash
                    })
            })
        }) {
            let Some(configuration_hash) = entry.configuration_hash.as_deref() else {
                continue;
            };
            let allocation_identity = format!(
                "qepr_candidate::qepr:{}:v{}:{}",
                entry.strategy_id, entry.implementation_version, configuration_hash
            );
            let matching_rows = rows
                .iter_mut()
                .filter(|row| row.strategy == allocation_identity);
            let mut found = false;
            for row in matching_rows {
                found = true;
                row.portfolio_status = Some(format!("{:?}", entry.status).to_ascii_lowercase());
                row.configuration_hash = Some(configuration_hash.to_owned());
                row.portfolio_revision_id = Some(revision.revision_id.clone());
            }
            if found {
                continue;
            }
            let (used, reserved, symbol) = qepr_committed_exposure(settings, &allocation_identity);
            rows.push(qepr_portfolio_row(
                entry,
                &revision.revision_id,
                &allocation_identity,
                used,
                reserved,
                symbol,
                allocation_telemetry_current,
            ));
        }
    }
    if settings.dated_carry_reserved_usd > 0.0
        && !rows
            .iter()
            .any(|row| row.strategy == Strategy::DatedCarry.as_str())
    {
        let committed = settings.dated_carry_reserved_usd;
        rows.push(CapitalAllocationRow {
            strategy: Strategy::DatedCarry.as_str().to_owned(),
            portfolio_status: active_portfolio_entry(settings, Strategy::DatedCarry.as_str())
                .map(|entry| format!("{:?}", entry.status).to_ascii_lowercase()),
            configuration_hash: active_portfolio_entry(settings, Strategy::DatedCarry.as_str())
                .and_then(|entry| entry.configuration_hash.clone()),
            portfolio_revision_id: settings
                .active_portfolio_revision
                .as_ref()
                .map(|revision| revision.revision_id.clone()),
            symbol: "*".to_owned(),
            horizon: "daily".to_owned(),
            effective_allocation: committed,
            reserved: 0.0,
            used: committed,
            utilization: Some(1.0),
            evidence_eligible: None,
            state: "committed".to_owned(),
            reason: "Open dated-carry spot and future exposure is committed from the shared pool; new sizing remains bounded by the separate carry-book spot cap".to_owned(),
        });
    }
    let allocated = allocated_notional(settings);
    let reserved = settings
        .orders
        .iter()
        .filter(|order| {
            order.purpose == "signal"
                && matches!(
                    order.status.as_str(),
                    "submitting" | "accepted" | "resting" | "partially_filled"
                )
                && order.quantity > order.filled_quantity + 1e-12
        })
        .map(|order| {
            let remaining_fraction = ((order.quantity - order.filled_quantity).max(0.0)
                / order.quantity)
                .clamp(0.0, 1.0);
            let reference = if order.reserved_notional > 0.0 {
                order.reserved_notional
            } else {
                order.average_price.unwrap_or(0.0)
                    * order.quantity
                    * quote_usd_rate(settings, &order.symbol)
            };
            reference
                * remaining_fraction
                * scheduled_stop_headroom_multiplier(&order.order_type, order.strategy.as_deref())
        })
        .sum::<f64>();
    CapitalAllocationStatus {
        version: "v1".to_owned(),
        model: "shared_pool".to_owned(),
        portfolio_revision_id: settings
            .active_portfolio_revision
            .as_ref()
            .map(|r| r.revision_id.clone()),
        portfolio_revision: settings
            .active_portfolio_revision
            .as_ref()
            .map(|r| r.revision),
        pool_limit: settings.daily_notional_limit,
        available: (settings.daily_notional_limit - allocated).max(0.0),
        reserved,
        used: (allocated - reserved).max(0.0),
        rows,
    }
}

fn qepr_portfolio_row(
    entry: &strategy::PortfolioEntry,
    revision_id: &str,
    allocation_identity: &str,
    used: f64,
    reserved: f64,
    symbol: String,
    allocation_telemetry_current: bool,
) -> CapitalAllocationRow {
    let status = format!("{:?}", entry.status).to_ascii_lowercase();
    let enabled = entry.status == strategy::PortfolioEntryStatus::Enabled;
    CapitalAllocationRow {
        strategy: allocation_identity.to_owned(),
        portfolio_status: Some(status.clone()),
        configuration_hash: entry.configuration_hash.clone(),
        portfolio_revision_id: Some(revision_id.to_owned()),
        symbol,
        horizon: entry
            .timeframe
            .as_deref()
            .unwrap_or("daily")
            .to_ascii_lowercase(),
        effective_allocation: used + reserved,
        reserved,
        used,
        utilization: (used + reserved > 0.0).then_some(1.0),
        evidence_eligible: None,
        state: if enabled && !allocation_telemetry_current {
            "telemetry_unavailable"
        } else if enabled {
            "signal_ineligible"
        } else {
            "portfolio_inactive"
        }
        .to_owned(),
        reason: if enabled && !allocation_telemetry_current {
            "Allocation telemetry is missing or stale; authoritative deployed/reserved exposure is shown, but no per-strategy candidate budget is inferred and remaining capital belongs to the shared pool".to_owned()
        } else if enabled {
            "No current allocation for this enabled QEPR candidate; deployed/reserved reflect authoritative exposure only, and remaining capital stays in the shared pool".to_owned()
        } else {
            format!("Candidate is {status}; any displayed deployed/reserved amount remains sourced from authoritative exposure records")
        },
    }
}

fn allocation_portfolio_entry<'a>(
    settings: &'a Settings,
    allocation_strategy: &str,
) -> Option<&'a strategy::PortfolioEntry> {
    if let Some(entry) = active_portfolio_entry(settings, allocation_strategy) {
        return Some(entry);
    }
    let revision = settings.active_portfolio_revision.as_ref()?;
    revision.entries.values().find(|entry| {
        let Some(hash) = entry.configuration_hash.as_deref() else {
            return false;
        };
        let registered = settings
            .qepr_observation_registry
            .values()
            .any(|registration| {
                let identity = &registration.candidate_configuration_identity;
                identity.candidate_id == entry.strategy_id
                    && identity.configuration_version.to_string() == entry.implementation_version
                    && identity.content_hash == hash
            });
        registered
            && allocation_strategy
                == format!(
                    "qepr_candidate::qepr:{}:v{}:{}",
                    entry.strategy_id, entry.implementation_version, hash
                )
    })
}

fn qepr_committed_exposure(settings: &Settings, strategy: &str) -> (f64, f64, String) {
    let mut symbols = std::collections::BTreeSet::new();
    for (symbol, positions) in &settings.strategy_positions {
        if positions.contains_key(strategy) {
            symbols.insert(symbol.clone());
        }
    }
    for (symbol, position) in &settings.positions {
        if position.strategy.as_deref() == Some(strategy) {
            symbols.insert(symbol.clone());
        }
    }
    for order in &settings.orders {
        if order.strategy.as_deref() == Some(strategy)
            && order.purpose == "signal"
            && matches!(
                order.status.as_str(),
                "submitting" | "accepted" | "resting" | "partially_filled"
            )
            && order.quantity > order.filled_quantity + 1e-12
        {
            symbols.insert(order.symbol.clone());
        }
    }
    let mut used = 0.0;
    let mut reserved = 0.0;
    let mut labels = Vec::new();
    for symbol in symbols {
        used += candidate_used_notional(settings, strategy, &symbol);
        reserved += candidate_reserved_notional(settings, strategy, &symbol);
        labels.push(symbol);
    }
    (
        used,
        reserved,
        if labels.is_empty() {
            "*".to_owned()
        } else {
            labels.join(", ")
        },
    )
}

#[cfg(test)]
mod capital_allocation_contract_tests {
    use super::*;

    #[test]
    fn qepr_zero_allocation_rows_retain_revision_identity_and_portfolio_status() {
        let mut enabled = strategy::PortfolioEntry {
            strategy_id: "DAY001".to_owned(),
            implementation_version: "3".to_owned(),
            status: strategy::PortfolioEntryStatus::Enabled,
            configuration_hash: Some("sha256:canonical".to_owned()),
            parameters: serde_json::Value::Null,
            symbols: vec![],
            timeframe: Some("1d".to_owned()),
            market_universe: None,
            execution_mode: strategy::PortfolioExecutionMode::Paper,
            execution_destination: Some("paper_exchange".to_owned()),
            allocation_pool_id: Some("qepr_shared".to_owned()),
        };
        let strategy = "qepr_candidate::qepr:DAY001:v3:sha256:canonical";
        let row = qepr_portfolio_row(
            &enabled,
            "portfolio-r7",
            strategy,
            0.0,
            0.0,
            "*".to_owned(),
            true,
        );
        assert_eq!(row.strategy, strategy);
        assert_eq!(row.portfolio_status.as_deref(), Some("enabled"));
        assert_eq!(row.configuration_hash.as_deref(), Some("sha256:canonical"));
        assert_eq!(row.portfolio_revision_id.as_deref(), Some("portfolio-r7"));
        assert_eq!(
            (row.effective_allocation, row.used, row.reserved),
            (0.0, 0.0, 0.0)
        );
        assert_eq!(row.state, "signal_ineligible");
        assert!(row.reason.contains("capital stays in the shared pool"));

        enabled.status = strategy::PortfolioEntryStatus::Disabled;
        let disabled = qepr_portfolio_row(
            &enabled,
            "portfolio-r8",
            strategy,
            12.0,
            8.0,
            "BTC-USDT".to_owned(),
            true,
        );
        assert_eq!(disabled.portfolio_status.as_deref(), Some("disabled"));
        assert_eq!(
            (
                disabled.effective_allocation,
                disabled.used,
                disabled.reserved
            ),
            (20.0, 12.0, 8.0)
        );
        assert!(disabled.reason.contains("Candidate is disabled"));

        enabled.status = strategy::PortfolioEntryStatus::Blocked;
        let blocked = qepr_portfolio_row(
            &enabled,
            "portfolio-r9",
            strategy,
            0.0,
            0.0,
            "*".to_owned(),
            false,
        );
        assert_eq!(blocked.portfolio_status.as_deref(), Some("blocked"));
        assert_ne!(blocked.portfolio_status, row.portfolio_status);
        assert_eq!(blocked.state, "portfolio_inactive");

        enabled.status = strategy::PortfolioEntryStatus::Enabled;
        let missing = qepr_portfolio_row(
            &enabled,
            "portfolio-r9",
            strategy,
            0.0,
            0.0,
            "*".to_owned(),
            false,
        );
        assert_eq!(missing.state, "telemetry_unavailable");
        assert!(missing
            .reason
            .contains("no per-strategy candidate budget is inferred"));
    }

    #[test]
    fn status_contract_uses_camel_case_and_reports_committed_carry_exposure() {
        let status = CapitalAllocationStatus {
            version: "v1".to_owned(),
            model: "shared_pool".to_owned(),
            portfolio_revision_id: Some("portfolio-r7".to_owned()),
            portfolio_revision: Some(7),
            pool_limit: 1_000.0,
            available: 300.0,
            reserved: 100.0,
            used: 600.0,
            rows: vec![CapitalAllocationRow {
                strategy: "dated-futures-carry".to_owned(),
                portfolio_status: None,
                configuration_hash: None,
                portfolio_revision_id: None,
                symbol: "*".to_owned(),
                horizon: "daily".to_owned(),
                effective_allocation: 600.0,
                reserved: 0.0,
                used: 600.0,
                utilization: Some(1.0),
                evidence_eligible: None,
                state: "committed".to_owned(),
                reason: "Open carry exposure is committed from the shared pool".to_owned(),
            }],
        };
        let value = serde_json::to_value(status).unwrap();
        assert_eq!(value["version"], "v1");
        assert_eq!(value["model"], "shared_pool");
        assert_eq!(value["poolLimit"], 1_000.0);
        assert_eq!(value["portfolioRevisionId"], "portfolio-r7");
        assert_eq!(value["portfolioRevision"], 7);
        assert_eq!(value["available"], 300.0);
        assert_eq!(value["rows"][0]["effectiveAllocation"], 600.0);
        assert_eq!(
            value["rows"][0]["evidenceEligible"],
            serde_json::Value::Null
        );
        assert_eq!(value["rows"][0]["state"], "committed");
    }
}

#[cfg(test)]
mod audit_status_contract_tests {
    use super::*;

    #[test]
    fn status_requires_both_persistence_ack_bits_even_with_empty_queues_and_no_drops() {
        // A worker removes an event from the bounded queue before persistence;
        // while retrying, queue depth and dropped-event counts can both be zero.
        let in_flight_queue_depth = 0;
        let dropped_events = 0;
        assert_eq!(in_flight_queue_depth, 0);
        assert_eq!(dropped_events, 0);

        assert!(audit_persistence_healthy(0b11, false));
        assert!(!audit_persistence_healthy(0b10, false));
        assert!(!audit_persistence_healthy(0b01, false));
        assert!(!audit_persistence_healthy(0b00, false));
        assert!(!audit_persistence_healthy(0b11, true));
    }
}

fn entry_diagnostic_history_retention(
    timestamps_ms: &[u64],
    checkpoint_requested_through_timestamp_ms: Option<u64>,
    checkpoint_requested_cycles: usize,
    checkpoint_requested_bytes: usize,
) -> EntryDiagnosticHistoryRetention {
    EntryDiagnosticHistoryRetention {
        basis: "bounded_cycle_count",
        maximum_cycles: MAX_ENTRY_DIAGNOSTIC_HISTORY,
        observed_cycles: timestamps_ms.len(),
        time_window_ms: None,
        oldest_timestamp_ms: timestamps_ms.iter().copied().min(),
        newest_timestamp_ms: timestamps_ms.iter().copied().max(),
        checkpoint_requested_through_timestamp_ms,
        checkpoint_requested_cycles,
        checkpoint_requested_bytes,
        maximum_checkpoint_bytes: MAX_PERSISTED_ENTRY_DIAGNOSTIC_HISTORY_BYTES,
    }
}

fn audit_persistence_healthy(health_bits: u64, failure_latched: bool) -> bool {
    health_bits == 3 && !failure_latched
}

fn status(state: &AutoTraderState, settings: &Settings) -> StatusResponse {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    if let Ok(mut summary) = state.gap_summary.lock() {
        let day = utc_day();
        if summary.utc_day != day {
            let entry_diagnostic_history = std::mem::take(&mut summary.entry_diagnostic_history);
            *summary = GapSummary {
                utc_day: day,
                entry_diagnostic_history,
                ..GapSummary::default()
            };
        }
    }
    let entry_diagnostic_history = state
        .gap_summary
        .lock()
        .map(|summary| summary.entry_diagnostic_history.clone())
        .unwrap_or_default();
    let entry_diagnostic_history_timestamps = entry_diagnostic_history
        .iter()
        .map(|diagnostic| diagnostic.timestamp_ms)
        .collect::<Vec<_>>();
    let mut latest_strategy_blockers = state
        .latest_strategy_blockers
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let diagnostics = {
        state
            .strategy_diagnostic
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    };
    for diagnostic in diagnostics.iter() {
        let existing = latest_strategy_blockers.get(&diagnostic.strategy);
        if existing.is_some_and(|blocker| blocker.timestamp_ms > diagnostic.as_of_ms) {
            continue;
        }
        if let Some(blocker) = diagnostic_strategy_blocker(diagnostic) {
            latest_strategy_blockers.insert(diagnostic.strategy.clone(), blocker);
        } else {
            latest_strategy_blockers.remove(&diagnostic.strategy);
        }
    }
    if state.enabled.load(Ordering::Relaxed) {
        for strategy in settings
            .active_portfolio_revision
            .iter()
            .flat_map(|revision| revision.entries.values())
            .filter(|entry| entry.status == strategy::PortfolioEntryStatus::Enabled)
            .filter_map(|entry| Strategy::from_name(&entry.strategy_id))
        {
            let strategy_name = strategy.as_str();
            latest_strategy_blockers
                .entry(strategy_name.to_owned())
                .or_insert_with(|| StrategyBlocker {
                    strategy: strategy_name.to_owned(),
                    symbol: "MARKET".to_owned(),
                    reason: "No entry candidate was reported by the latest strategy evaluation"
                        .to_owned(),
                    timestamp_ms: now_ms,
                });
        }
    }
    StatusResponse {
        enabled: state.enabled.load(Ordering::Relaxed),
        entries_paused: state.entries_paused.load(Ordering::Acquire),
        learning_enabled: settings.learning_enabled,
        exploratory_execution_authorized: settings.exploratory_execution_authorized,
        learning_observation_only: settings.learning_observation_only,
        promotion_approval_mode: settings.promotion_approval_mode.clone(),
        audit_healthy: audit_persistence_healthy(
            state.audit_health.load(Ordering::Relaxed),
            state.audit_failure_latched.load(Ordering::Relaxed),
        ),
        audit_failure_latched: state.audit_failure_latched.load(Ordering::Relaxed),
        paper_learning_exploration_until_ms: settings.paper_learning_exploration_until_ms,
        decision_audit_queue_depth: state.audit_tx.depth(),
        execution_audit_queue_depth: state.execution_audit_tx.depth(),
        decision_audit_in_flight_events: state.audit_tx.in_flight_depth(),
        execution_audit_in_flight_events: state.execution_audit_tx.in_flight_depth(),
        decision_audit_queue_estimated_bytes: state.audit_tx.estimated_bytes(),
        execution_audit_queue_estimated_bytes: state.execution_audit_tx.estimated_bytes(),
        audit_coalesced_decisions: state.audit_tx.coalesced.load(Ordering::Relaxed),
        audit_dropped_events: state.audit_tx.dropped.load(Ordering::Relaxed)
            + state.execution_audit_tx.dropped.load(Ordering::Relaxed),
        decision_audit_loss_watermark: state.audit_tx.loss_watermark(now_ms),
        execution_audit_loss_watermark: state.execution_audit_tx.loss_watermark(now_ms),
        strategy: settings
            .strategies
            .first()
            .copied()
            .unwrap_or_default()
            .as_str()
            .to_owned(),
        strategies: settings
            .strategies
            .iter()
            .map(|strategy| strategy.as_str().to_owned())
            .collect(),
        signal_strategies_enabled: settings.signal_strategies_enabled,
        max_order_notional: settings.max_order_notional,
        daily_notional_limit: settings.daily_notional_limit,
        daily_realized_loss_limit: settings.daily_realized_loss_limit,
        exploration_percent: settings.exploration_percent,
        risk_appetite: settings.risk_appetite,
        max_open_positions: settings.max_open_positions,
        max_intraday_open_positions: settings.max_intraday_open_positions,
        max_daily_open_positions: settings.max_daily_open_positions,
        capital_allocation: capital_allocation_status(state, settings, now_ms),
        max_entries_per_auto_position: settings.max_entries_per_auto_position,
        stop_loss_percent: settings.stop_loss_percent,
        take_profit_percent: settings.take_profit_percent,
        vwap_duration_minutes: settings.vwap_duration_minutes,
        vwap_participation_percent: settings.vwap_participation_percent,
        limit_offset_bps: settings.limit_offset_bps,
        trigger_offset_bps: settings.trigger_offset_bps,
        trailing_distance_percent: settings.trailing_distance_percent,
        closed_trade_window: settings.closed_trade_window,
        minimum_scout_parameter_samples: settings.minimum_live_scout_parameter_samples,
        used_notional_today: settings.used_notional_today,
        available_notional: (settings.daily_notional_limit - settings.used_notional_today).max(0.0),
        last_decision: settings.last_decision.clone(),
        last_decision_at: settings.last_decision_at,
        decisions_since_trade: state
            .gap_summary
            .lock()
            .map(|summary| summary.decisions)
            .unwrap_or_default(),
        gap_reasons: state
            .gap_summary
            .lock()
            .map(|summary| {
                summary
                    .reasons
                    .iter()
                    .map(|(reason, count)| GapReason {
                        reason: reason.clone(),
                        count: *count,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        gate_hits: state
            .gap_summary
            .lock()
            .map(|summary| {
                summary
                    .gate_hits
                    .iter()
                    .map(|(gate, count)| GateHit {
                        gate: gate.clone(),
                        count: *count,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        stale_signal_candidates_total: state.stale_signal_candidates_total.load(Ordering::Relaxed),
        stale_signal_cycles_total: state.stale_signal_cycles_total.load(Ordering::Relaxed),
        symbol_gate_hits: state
            .gap_summary
            .lock()
            .map(|summary| {
                summary
                    .symbol_gate_hits
                    .iter()
                    .map(|((symbol, direction, gate), count)| SymbolGateHit {
                        symbol: symbol.clone(),
                        direction: direction.clone(),
                        gate: gate.clone(),
                        count: count.count,
                        last_detail: count.last_detail.clone(),
                        last_seen_ms: count.last_seen_ms,
                        distance_to_pass: count.distance_to_pass,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        latest_signal_diagnostic: state
            .gap_summary
            .lock()
            .map(|summary| summary.latest_detail.clone())
            .unwrap_or_default(),
        latest_entry_diagnostic: state
            .gap_summary
            .lock()
            .ok()
            .and_then(|summary| summary.latest_entry_diagnostic.clone()),
        entry_diagnostic_history_retention: entry_diagnostic_history_retention(
            &entry_diagnostic_history_timestamps,
            settings.entry_diagnostic_history_checkpoint_requested_through_ms,
            settings.entry_diagnostic_history_checkpoint_requested_cycles,
            settings.entry_diagnostic_history_checkpoint_requested_bytes,
        ),
        entry_diagnostic_history,
        latest_symbol_entry_results: {
            let reports = state
                .latest_worker_decisions
                .try_lock()
                .ok()
                .map(|decisions| {
                    decisions
                        .values()
                        .filter(|report| {
                            strategy_enabled_in_active_portfolio(settings, report.strategy.as_str())
                        })
                        .map(|report| {
                            (
                                (
                                    report.strategy.as_str().to_owned(),
                                    report.symbol.clone(),
                                    report.profile_id.clone(),
                                ),
                                SymbolEntryResult {
                                    strategy: report.strategy.as_str().to_owned(),
                                    symbol: report.symbol.clone(),
                                    profile_id: Some(report.profile_id.clone()),
                                    event_id: Some(report.event_id.clone()),
                                    decision: Some(report.decision),
                                    reason: report.reason.clone().unwrap_or_default(),
                                    timestamp_ms: Some(report.event_time_ms),
                                    gate_measurements: report
                                        .reason
                                        .as_deref()
                                        .map(|reason| {
                                            parse_reported_gate_measurements(
                                                "strategy_worker",
                                                reason,
                                            )
                                        })
                                        .unwrap_or_default(),
                                },
                            )
                        })
                        .collect::<BTreeMap<_, _>>()
                })
                .unwrap_or_default();
            let mut results = reports;
            let diagnostics = state
                .latest_worker_diagnostics
                .try_lock()
                .ok()
                .map(|diagnostics| diagnostics.values().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            for diagnostic in diagnostics {
                let key = (
                    diagnostic.strategy.as_str().to_owned(),
                    diagnostic.symbol.clone(),
                    diagnostic.profile_id.clone().unwrap_or_default(),
                );
                if now_ms.saturating_sub(diagnostic.event_time_ms) > 10 * 60_000 {
                    continue;
                }
                let newer_decision_exists = results
                    .get(&key)
                    .and_then(|result| result.timestamp_ms)
                    .is_some_and(|timestamp| timestamp >= diagnostic.event_time_ms);
                if !newer_decision_exists {
                    results.insert(
                        key,
                        SymbolEntryResult {
                            strategy: diagnostic.strategy.as_str().to_owned(),
                            symbol: diagnostic.symbol,
                            profile_id: diagnostic.profile_id,
                            event_id: Some(diagnostic.event_id),
                            decision: None,
                            gate_measurements: parse_reported_gate_measurements(
                                "strategy_worker",
                                &diagnostic.reason,
                            ),
                            reason: diagnostic.reason,
                            timestamp_ms: Some(diagnostic.event_time_ms),
                        },
                    );
                }
            }
            for kind in Strategy::live_strategies() {
                let enabled = strategy_enabled_in_active_portfolio(settings, kind.as_str());
                for symbol in strategy::autotrader_allowed_symbols() {
                    let configured_profiles = settings
                        .active_live_strategy_profiles
                        .get(kind.as_str())
                        .map(|profiles| {
                            profiles
                                .iter()
                                .filter(|profile| profile.profile_symbol == *symbol)
                                .map(|profile| profile.profile_id.clone())
                                .collect::<Vec<_>>()
                        })
                        .filter(|profiles| !profiles.is_empty())
                        .unwrap_or_else(|| {
                            vec![live_profile_for_symbol(&settings, symbol, kind).profile_id]
                        });
                    for profile_id in configured_profiles {
                        let key = (
                            kind.as_str().to_owned(),
                            (*symbol).to_owned(),
                            profile_id.clone(),
                        );
                        results.entry(key).or_insert_with(|| SymbolEntryResult {
                            strategy: kind.as_str().to_owned(),
                            symbol: (*symbol).to_owned(),
                            profile_id: Some(profile_id),
                            event_id: None,
                            decision: None,
                            reason: if enabled {
                                "No worker decision or skip report received for this profile"
                                    .to_owned()
                            } else {
                                "Strategy disabled".to_owned()
                            },
                            timestamp_ms: None,
                            gate_measurements: Vec::new(),
                        });
                    }
                }
            }
            results.into_values().collect()
        },
        strategy_diagnostics: state
            .strategy_diagnostic
            .lock()
            .ok()
            .map(|diagnostics| diagnostics.clone())
            .unwrap_or_default(),
        latest_strategy_blockers: latest_strategy_blockers.into_values().collect(),
    }
}
