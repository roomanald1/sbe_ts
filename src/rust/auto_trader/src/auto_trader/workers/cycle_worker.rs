async fn acquire_cycle_lock(state: &AutoTraderState, worker: &str) -> CycleLockGuard {
    let wait_started = Instant::now();
    let guard = state.cycle_lock.clone().lock_owned().await;
    record_cycle_lock_wait(state, worker, wait_started.elapsed()).await;
    CycleLockGuard {
        _guard: guard,
        hold_samples: state.cycle_lock_hold_ms.clone(),
        worker: worker.to_owned(),
        acquired_at: Instant::now(),
    }
}

async fn record_cycle_lock_wait(state: &AutoTraderState, worker: &str, elapsed: Duration) {
    let mut samples = state.cycle_lock_wait_ms.lock().await;
    let values = samples.entry(worker.to_owned()).or_default();
    values.push(elapsed.as_secs_f64() * 1000.0);
    if values.len() > 500 {
        values.remove(0);
    }
}

fn record_cycle_lock_scope(state: &AutoTraderState, scope: &str, elapsed: Duration) {
    if let Ok(mut samples) = state.cycle_lock_scope_ms.lock() {
        let values = samples.entry(scope.to_owned()).or_default();
        values.push(elapsed.as_secs_f64() * 1_000.0);
        if values.len() > 500 {
            values.remove(0);
        }
    }
}

fn summarize_lock_wait(values: &[f64]) -> Option<CycleLockWaitSummary> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    Some(CycleLockWaitSummary {
        latest_ms: *values.last()?,
        average_ms: sorted.iter().sum::<f64>() / sorted.len() as f64,
        p95_ms: sorted[(95 * sorted.len()).div_ceil(100).saturating_sub(1)],
        samples: sorted.len(),
    })
}

async fn run_cycle(
    state: &AutoTraderState,
    dashboard: Dashboard,
) -> Result<CycleResult, (StatusCode, String)> {
    let processing_started = Instant::now();
    let result = run_cycle_inner(state, dashboard).await;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    record_cycle_gap_summary(state, &result);
    if let Err((_, error)) = request_entry_diagnostic_history_persist_if_due(state).await {
        crate::service_log!("WARN", "Entry diagnostic history checkpoint was not queued: {error}");
    }
    let mut message = cycle_decision_message(&result);
    let mut settings = state.settings.lock().await;
    if !settings.last_risk_note.is_empty() {
        message.push_str(" · ");
        message.push_str(&settings.last_risk_note);
    }
    settings.last_decision = message;
    settings.last_decision_at = now;
    // The last decision is informational. Keep it in memory immediately and
    // let the next durable settings write include it, rather than writing the
    // full state file on every signal cycle.
    drop(settings);
    let mut processing_times = state.insight_processing_ms.lock().await;
    processing_times.push(processing_started.elapsed().as_secs_f64() * 1000.0);
    if processing_times.len() > 500 {
        processing_times.remove(0);
    }
    result
}

fn cycle_decision_message(result: &Result<CycleResult, (StatusCode, String)>) -> String {
    match result {
        Ok(cycle) if cycle.status == "order_submitted" || cycle.status == "hedge_submitted" => {
            let order = format!(
                "{}: {} {} {}",
                cycle.status,
                cycle.side.as_deref().unwrap_or(""),
                cycle.symbol.as_deref().unwrap_or(""),
                cycle.order_type.as_deref().unwrap_or("")
            );
            cycle
                .reason
                .as_deref()
                .filter(|reason| reason.starts_with("Daily strategy batch:"))
                .map_or(order.clone(), |summary| format!("{order} · {summary}"))
        }
        Ok(cycle) => cycle
            .reason
            .clone()
            .unwrap_or_else(|| cycle.status.to_owned()),
        Err((_, error)) => format!("Cycle error: {error}"),
    }
}

fn record_cycle_gap_summary(
    state: &AutoTraderState,
    result: &Result<CycleResult, (StatusCode, String)>,
) {
    let observed_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let traded = matches!(&result, Ok(cycle) if cycle.status == "order_submitted" || cycle.status == "hedge_submitted");
    let order_queued = matches!(&result, Ok(cycle) if cycle.status == "order_submitting");
    if let Ok(mut summary) = state.gap_summary.lock() {
        let day = utc_day();
        if summary.utc_day != day {
            let entry_diagnostic_history = std::mem::take(&mut summary.entry_diagnostic_history);
            *summary = GapSummary {
                utc_day: day.clone(),
                entry_diagnostic_history,
                ..GapSummary::default()
            };
        }
        if let Ok(cycle) = &result {
            if let Some(diagnostic) = &cycle.entry_diagnostic {
                let reason = cycle.reason.as_deref().unwrap_or_default();
                let mut diagnostic = diagnostic.clone();
                let inferred_gates = gate_hits_for_reason(reason);
                if !inferred_gates.is_empty() {
                    diagnostic.gate_counts = inferred_gates
                        .into_iter()
                        .map(|gate| GateHit { gate, count: 1 })
                        .collect();
                }
                summary.latest_entry_diagnostic = Some(diagnostic);
            }
        }
        if traded {
            let previous_diagnostic = summary.latest_entry_diagnostic.clone();
            let entry_diagnostic_history = std::mem::take(&mut summary.entry_diagnostic_history);
            let entry_order = matches!(&result, Ok(cycle)
                if cycle.status == "order_submitted"
                    && !matches!(cycle.order_type.as_deref(), Some("Ioc exit" | "Ioc hedge")));
            let filled_quantity = if entry_order {
                result
                    .as_ref()
                    .ok()
                    .and_then(|cycle| cycle.filled_quantity)
                    .unwrap_or_default()
            } else {
                0.0
            };
            *summary = GapSummary {
                utc_day: day,
                entry_diagnostic_history,
                ..GapSummary::default()
            };
            summary.latest_entry_diagnostic = previous_diagnostic.map(|mut diagnostic| {
                if entry_order {
                    diagnostic.outcome = EntryCycleOutcome::OrderSubmitted;
                    diagnostic.fill_confirmed = filled_quantity > 0.0;
                    diagnostic.timestamp_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64;
                    diagnostic.primary_gate_id = None;
                    diagnostic.primary_blocker = None;
                    diagnostic.detail = if filled_quantity > 0.0 {
                        format!("Trade fill confirmed: {filled_quantity:.8} units")
                    } else {
                        "Order was submitted, but the execution response confirms no fill yet"
                            .into()
                    };
                }
                diagnostic
            });
            if let Ok(cycle) = &result {
                if cycle.status == "order_submitted"
                    && cycle.order_type.as_deref() != Some("Ioc exit")
                {
                    if let (Some(symbol), Some(side)) = (&cycle.symbol, &cycle.side) {
                        let direction = match side.as_str() {
                            "buy" => "BULLISH",
                            "sell" => "BEARISH",
                            other => other,
                        };
                        summary.symbol_gate_hits.insert(
                            (symbol.clone(), direction.to_owned(), "Readiness".to_owned()),
                            SymbolGateCount {
                                count: 0,
                                last_detail:
                                    "All entry, risk, and execution gates passed; order submitted."
                                        .to_owned(),
                                last_seen_ms: observed_at_ms,
                                distance_to_pass: Some(0.0),
                            },
                        );
                    }
                }
            }
        } else if !order_queued {
            summary
                .symbol_gate_hits
                .retain(|(_, _, gate), _| gate != "Readiness");
            summary.decisions = summary.decisions.saturating_add(1);
            let raw_reason = match &result {
                Ok(cycle) => cycle.reason.as_deref().unwrap_or(cycle.status),
                Err((_, error)) => error.as_str(),
            };
            let reason = gap_reason_category(raw_reason);
            *summary.reasons.entry(reason).or_default() += 1;
            for gate in gate_hits_for_reason(raw_reason) {
                *summary.gate_hits.entry(gate).or_default() += 1;
            }
            for (symbol, direction, gate, detail, distance_to_pass) in
                symbol_gate_hits_for_reason(raw_reason)
            {
                let entry = summary
                    .symbol_gate_hits
                    .entry((symbol, direction, gate))
                    .or_default();
                entry.count = entry.count.saturating_add(1);
                entry.last_detail = detail;
                entry.last_seen_ms = observed_at_ms;
                entry.distance_to_pass = distance_to_pass;
            }
            if let Ok(cycle) = &result {
                if let (Some(symbol), Some(direction)) = (&cycle.symbol, &cycle.side) {
                    for gate in gate_hits_for_reason(raw_reason) {
                        let distance_to_pass = gate_distance_to_pass(&gate, raw_reason);
                        let entry = summary
                            .symbol_gate_hits
                            .entry((symbol.clone(), direction.clone(), gate))
                            .or_default();
                        entry.count = entry.count.saturating_add(1);
                        entry.last_detail = raw_reason.to_owned();
                        entry.last_seen_ms = observed_at_ms;
                        entry.distance_to_pass = distance_to_pass;
                    }
                }
            }
            summary.latest_detail = raw_reason.to_owned();
        }
        if let Err((_, error)) = result {
            let timestamp_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            summary.latest_entry_diagnostic = Some(LatestEntryDiagnostic {
                cycle_id: format!("autotrader-{timestamp_ms}"),
                timestamp_ms,
                timestamp_basis: EntryDiagnosticTimestampBasis::AutoTraderObservedAt,
                worker_event_ids: Vec::new(),
                candidate_decision_ids: Vec::new(),
                gate_counts: Vec::new(),
                candidate_gate_counts: Vec::new(),
                candidate_coverage: CandidateDiagnosticCoverage {
                    state: CandidateDiagnosticCoverageState::Unavailable,
                    retained: 0,
                    observed: None,
                    truncated: false,
                },
                candidate_details: Vec::new(),
                outcome: EntryCycleOutcome::CycleError,
                raw_signal_count: 0,
                allowed_signal_count: 0,
                strategy_candidate_count: 0,
                fresh_directional_candidate_count: 0,
                stale_candidate_count: 0,
                non_directional_candidate_count: 0,
                position_blocked_candidate_count: 0,
                strategy_rejected_candidate_count: 0,
                evidence_present_candidate_count: 0,
                eligible_candidate_count: None,
                rejected_candidate_count: 0,
                selected_candidate_count: 0,
                order_attempt_count: 0,
                submitted_order_count: 0,
                fill_confirmed: false,
                primary_gate_id: Some("cycle_error".into()),
                primary_blocker: Some(error.clone()),
                detail: error.clone(),
            });
        }
        if let Some(diagnostic) = summary.latest_entry_diagnostic.clone() {
            if summary
                .entry_diagnostic_history
                .last()
                .is_none_or(|previous| previous.cycle_id != diagnostic.cycle_id)
            {
                summary.entry_diagnostic_history.push(diagnostic);
                if summary.entry_diagnostic_history.len() > MAX_ENTRY_DIAGNOSTIC_HISTORY {
                    let excess =
                        summary.entry_diagnostic_history.len() - MAX_ENTRY_DIAGNOSTIC_HISTORY;
                    summary.entry_diagnostic_history.drain(..excess);
                }
            } else if let Some(previous) = summary.entry_diagnostic_history.last_mut() {
                *previous = diagnostic;
            }
        }
    }
}
