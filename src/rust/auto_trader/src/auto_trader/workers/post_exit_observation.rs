const POST_EXIT_OBSERVATION_HORIZON_MS: u64 = 60 * 60 * 1_000;
const POST_EXIT_SCHEDULER_POLL_MS: u64 = 1_000;
const EXIT_TIMING_HISTORY_BACKFILL_VERSION: u32 = 2;
const EXIT_TIMING_FEEDBACK_BATCH_SIZE: usize = 32;
const EXIT_TIMING_FEEDBACK_MAX_BYTES: usize = 15 * 1024;
const CLOSED_POSITION_CANDLE_BACKFILL_INTERVAL_MS: u64 = 60_000;
const CLOSED_POSITION_CANDLE_BACKFILL_BATCH_SIZE: usize = 1;
const CLOSED_POSITION_CANDLE_BACKFILL_CONCURRENCY: usize = 1;
const CLOSED_POSITION_CANDLE_REQUEST_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(135);

fn start_post_exit_observation_worker(state: &AutoTraderState) {
    let candle_worker_state = state.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if let Err(error) = backfill_missing_closed_position_candles(&candle_worker_state).await
            {
                crate::service_log!("WARN", "Closed-position candle backfill failed: {}", error);
            }
        }
    });

    let worker_state = state.clone();
    tokio::spawn(async move {
        let mut collection_ticker = tokio::time::interval(std::time::Duration::from_millis(
            POST_EXIT_SCHEDULER_POLL_MS,
        ));
        collection_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut feedback_ticker = tokio::time::interval(std::time::Duration::from_secs(15));
        feedback_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = collection_ticker.tick() => {
                    if let Err(error) = collect_due_post_exit_observations(&worker_state).await {
                        crate::service_log!("WARN", "Post-exit observation scheduling failed: {}", error);
                    }
                }
                _ = feedback_ticker.tick() => {
                    if let Err(error) = publish_exit_timing_feedback(&worker_state).await {
                        crate::service_log!("WARN", "Post-exit learning feedback failed: {}", error);
                    }
                }
            }
        }
    });
}

async fn backfill_missing_closed_position_candles(state: &AutoTraderState) -> Result<(), String> {
    if std::env::var("LEARNING_RSOCKET_URL").is_err() {
        return Ok(());
    }
    let Some(snapshot_bytes) = state.activity_snapshot.lock().await.clone() else {
        crate::service_log!(
            "WARN",
            "Closed-position candle backfill has no activity snapshot yet"
        );
        return Ok(());
    };
    let snapshot: serde_json::Value = serde_json::from_slice(&snapshot_bytes)
        .map_err(|error| format!("cached activity snapshot is invalid: {error}"))?;
    let now_ms = current_time_ms();
    let existing = state
        .settings
        .lock()
        .await
        .closed_position_candle_evidence
        .iter()
        .filter_map(|record| Some((record["row_id"].as_str()?.to_owned(), record.clone())))
        .collect::<BTreeMap<_, _>>();
    let mut closed_rows = snapshot["closed_ledger_rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| {
            row["status"] == "Closed"
                && row["rowId"]
                    .as_str()
                    .is_some_and(|row_id| row_id.starts_with("ledger-summary:"))
        })
        .collect::<Vec<_>>();
    closed_rows.sort_by_key(|row| std::cmp::Reverse(row["closedAt"].as_u64().unwrap_or_default()));
    let mut candidates = Vec::new();
    for row in closed_rows {
        let Some(row_id) = row["rowId"].as_str().filter(|value| !value.is_empty()) else {
            continue;
        };
        let prior = existing.get(row_id);
        let prior_evidence = &prior.map(|record| &record["candle_history_evidence"]);
        let post_exit_complete =
            prior_evidence.and_then(|evidence| evidence["complete"].as_bool()) == Some(true);
        let lifetime_complete = prior_evidence
            .and_then(|evidence| evidence["pre_exit_coverage_complete"].as_bool())
            == Some(true)
            && prior_evidence
                .and_then(|evidence| evidence["pre_exit_gross_mfe_percent"].as_f64())
                .is_some()
            && prior_evidence
                .and_then(|evidence| evidence["pre_exit_gross_mae_percent"].as_f64())
                .is_some();
        if post_exit_complete && (lifetime_complete || row["entryPrice"].as_f64().is_none()) {
            continue;
        }
        if prior.is_some_and(|record| {
            now_ms.saturating_sub(record["last_attempt_at_ms"].as_u64().unwrap_or_default())
                < CLOSED_POSITION_CANDLE_BACKFILL_INTERVAL_MS
        }) {
            continue;
        }
        // Rows with existing extended values already have the requested data;
        // this loop is strictly a missing-data repair path.
        let needs_post_exit = row["extendedMfePercent"].as_f64().is_none()
            || row["extendedMaePercent"].as_f64().is_none();
        let needs_lifetime = row["lifetimeExcursionEvidence"]["complete"].as_bool() != Some(true);
        let has_entry = row["entryPrice"].as_f64().is_some()
            && row["openedAt"].as_u64().is_some()
            && row["side"]
                .as_str()
                .is_some_and(|side| matches!(side, "buy" | "sell"));
        if !needs_post_exit && (!needs_lifetime || !has_entry) {
            continue;
        }
        let Some(symbol) = row["symbol"].as_str() else {
            continue;
        };
        let Some(exit_timestamp_ms) = row["exitTimestampMs"]
            .as_u64()
            .or_else(|| row["closedAt"].as_u64())
            .filter(|timestamp| *timestamp > 0 && now_ms > timestamp.saturating_add(60_000))
        else {
            continue;
        };
        let entry_price = row["entryPrice"]
            .as_f64()
            .filter(|price| price.is_finite() && *price > 0.0);
        let reference_price = row["postExitReferencePrice"]
            .as_f64()
            .or(entry_price)
            .filter(|price| price.is_finite() && *price > 0.0);
        let direction = row["postExitDirection"]
            .as_f64()
            .or_else(|| match row["side"].as_str() {
                Some("buy") => Some(1.0),
                Some("sell") => Some(-1.0),
                _ => None,
            });
        let (Some(reference_price), Some(direction)) = (reference_price, direction) else {
            continue;
        };
        candidates.push(serde_json::json!({
            "row_id": row_id,
            "symbol": symbol,
            "reference_price": reference_price,
            "direction": direction,
            "exit_timestamp_ms": exit_timestamp_ms,
            "realized_r_multiple": row["realizedRMultiple"],
            "realized_r_evidence": row["realizedREvidence"],
            "entry_risk_quote_amount": row["entryRiskQuoteAmount"],
            "entry_risk_source": row["entryRiskSource"],
            "entry_timestamp_ms": if has_entry { row["openedAt"].clone() } else { serde_json::Value::Null },
            "entry_price": if has_entry { row["entryPrice"].clone() } else { serde_json::Value::Null },
            "horizon_ms": POST_EXIT_OBSERVATION_HORIZON_MS,
            "reference_basis": row["postExitReferenceBasis"].as_str().unwrap_or("entry_price")
        }));
        if candidates.len() >= CLOSED_POSITION_CANDLE_BACKFILL_BATCH_SIZE {
            break;
        }
    }
    if candidates.is_empty() {
        crate::service_log!(
            "INFO",
            "Closed-position candle backfill pass found no candidates (closed_rows={} evidence_records={})",
            snapshot["closed_ledger_rows"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| {
                    row["status"] == "Closed"
                        && row["rowId"]
                            .as_str()
                            .is_some_and(|row_id| row_id.starts_with("ledger-summary:"))
                })
                .count(),
            existing.len()
        );
        return Ok(());
    }
    crate::service_log!(
        "INFO",
        "Closed-position candle backfill processing {} candidates (evidence_records={})",
        candidates.len(),
        existing.len()
    );

    let mut tasks = tokio::task::JoinSet::new();
    let request_slots = std::sync::Arc::new(tokio::sync::Semaphore::new(
        CLOSED_POSITION_CANDLE_BACKFILL_CONCURRENCY,
    ));
    for request in candidates {
        let request_slots = request_slots.clone();
        tasks.spawn(async move {
            let row_id = request["row_id"].as_str().unwrap_or_default().to_owned();
            let realized_r_multiple = request["realized_r_multiple"].clone();
            let realized_r_evidence = request["realized_r_evidence"].clone();
            let entry_risk_quote_amount = request["entry_risk_quote_amount"].clone();
            let entry_risk_source = request["entry_risk_source"].clone();
            let response = match request_slots.acquire_owned().await {
                Ok(_permit) => tokio::time::timeout(
                    CLOSED_POSITION_CANDLE_REQUEST_TIMEOUT,
                    crate::service_rpc::learning_request(
                        strategy::ScoutWorkerHttpMethod::Post,
                        "/closed-position-post-exit-excursion",
                        Some(request),
                    ),
                )
                .await
                .map_err(|_| anyhow::anyhow!("Learning candle request timed out"))
                .and_then(|response| response),
                Err(error) => Err(anyhow::anyhow!(
                    "Learning candle request queue closed: {error}"
                )),
            };
            (
                row_id,
                response,
                realized_r_multiple,
                realized_r_evidence,
                entry_risk_quote_amount,
                entry_risk_source,
            )
        });
    }
    let mut completed_count = 0usize;
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok((
                row_id,
                Ok(response),
                realized_r_multiple,
                realized_r_evidence,
                entry_risk_quote_amount,
                entry_risk_source,
            )) if (200..300).contains(&response.status) => {
                let evidence = response.body["candle_history_evidence"].clone();
                if evidence.is_object() {
                    let record = serde_json::json!({
                        "row_id": row_id,
                        "last_attempt_at_ms": now_ms,
                        "realized_r_multiple": realized_r_multiple,
                        "realized_r_evidence": realized_r_evidence,
                        "entry_risk_quote_amount": entry_risk_quote_amount,
                        "entry_risk_source": entry_risk_source,
                        "candle_history_evidence": evidence
                    });
                    persist_closed_position_candle_evidence(state, record).await?;
                    completed_count = completed_count.saturating_add(1);
                }
            }
            Ok((row_id, Ok(response), _, _, _, _)) => crate::service_log!(
                "WARN",
                "Learning rejected post-exit candle analysis row_id={} status={}",
                row_id,
                response.status
            ),
            Ok((row_id, Err(error), _, _, _, _)) => crate::service_log!(
                "WARN",
                "Learning post-exit candle analysis failed row_id={} error={}",
                row_id,
                error
            ),
            Err(error) => crate::service_log!(
                "WARN",
                "Learning post-exit candle analysis task failed: {}",
                error
            ),
        }
    }
    crate::service_log!(
        "INFO",
        "Closed-position candle backfill received {} successful evidence records",
        completed_count
    );
    Ok(())
}

async fn persist_closed_position_candle_evidence(
    state: &AutoTraderState,
    record: serde_json::Value,
) -> Result<(), String> {
    let row_id = record["row_id"].as_str().unwrap_or_default().to_owned();
    let mut settings = state.settings.lock().await;
    if let Some(existing) = settings
        .closed_position_candle_evidence
        .iter_mut()
        .find(|item| item["row_id"].as_str() == Some(row_id.as_str()))
    {
        *existing = record;
    } else {
        settings.closed_position_candle_evidence.push(record);
    }
    if settings.closed_position_candle_evidence.len() > 4096 {
        settings
            .closed_position_candle_evidence
            .sort_by_key(|record| record["last_attempt_at_ms"].as_u64().unwrap_or_default());
        let excess = settings.closed_position_candle_evidence.len() - 4096;
        settings.closed_position_candle_evidence.drain(..excess);
    }
    drop(settings);
    request_settings_persist(state).map_err(|error| error.1)?;
    persist_settings_snapshot_durable(state)
        .await
        .map_err(|error| error.1)
}

async fn collect_due_post_exit_observations(state: &AutoTraderState) -> Result<(), String> {
    collect_due_post_exit_observations_with_clock(state, current_time_ms).await
}

fn build_exit_timing_candle_event(
    tracker: &serde_json::Value,
    observed_at_ms: u64,
    horizon_ms: u64,
    revision: u64,
) -> serde_json::Value {
    serde_json::json!({
        "event_id":tracker["event_id"],
        "observation_revision":revision,
        "decision_id":tracker["decision_id"],
        "trade_id":tracker["trade_id"],
        "canonical_lifecycle_identity":tracker["canonical_lifecycle_identity"],
        "canonical_identity_status":tracker["canonical_identity_status"],
        "symbol":tracker["symbol"],
        "strategy":tracker["strategy"],
        "reason":tracker["reason"],
        "direction":tracker["direction"],
        "exit_timestamp_ms":tracker["exit_timestamp_ms"],
        "observed_at_ms":observed_at_ms,
        "horizon_ms":horizon_ms,
        "entry_context":tracker["entry_context"],
        "strategy_decision":tracker["strategy_decision"],
        "exit_parameter_provenance":tracker["exit_parameter_provenance"],
        "effective_stop_loss_percent":tracker["effective_stop_loss_percent"],
        "effective_take_profit_percent":tracker["effective_take_profit_percent"],
        "exit_return_percent":tracker["exit_return_percent"],
        "exit_fees":tracker["exit_fees"],
        "exit_filled_quantity":tracker["exit_filled_quantity"],
        "exit_fill_evidence":tracker["exit_fill_evidence"],
        "realized_r_evidence":tracker["realized_r_evidence"],
        "running_excursion_evidence":tracker["running_excursion_evidence"],
        "independent_reconciliation":tracker["independent_reconciliation"],
        "lineage_status":tracker["lineage_status"],
        "entry_timestamp_ms":tracker["entry_timestamp_ms"],
        "original_entry_notional":tracker["original_entry_notional"],
        "realized_net_pnl_at_close":tracker["realized_net_pnl_at_close"],
        "learning_context":tracker["learning_context"]
    })
}

async fn collect_due_post_exit_observations_with_clock(
    state: &AutoTraderState,
    now_ms: impl Fn() -> u64,
) -> Result<(), String> {
    if !state.settings.lock().await.learning_enabled {
        return Ok(());
    }
    let now = now_ms();
    let mut settings = state.settings.lock().await;
    let mut generated = Vec::new();
    let mut completed = BTreeSet::new();

    for tracker in &mut settings.post_exit_observations {
        let Some(event_id) = tracker["event_id"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
        else {
            continue;
        };
        let exit_timestamp_ms = tracker["exit_timestamp_ms"].as_u64().unwrap_or_default();
        let target_timestamp_ms = tracker["observe_at_ms"].as_u64().unwrap_or_default();
        if exit_timestamp_ms == 0 || target_timestamp_ms <= exit_timestamp_ms {
            continue;
        }
        let target_horizon_ms = target_timestamp_ms.saturating_sub(exit_timestamp_ms);
        let checkpoint_timestamp_ms =
            exit_timestamp_ms.saturating_add(POST_EXIT_OBSERVATION_HORIZON_MS);
        let checkpoint_due = target_horizon_ms > POST_EXIT_OBSERVATION_HORIZON_MS
            && now >= checkpoint_timestamp_ms
            && tracker["learning_checkpoint_sent"].as_bool() != Some(true);
        let terminal_due = now >= target_timestamp_ms;
        if !checkpoint_due && !terminal_due {
            continue;
        }
        // The only retained state is the close identity, realized trade and
        // schedule. Learning retrieves OHLC candles on demand; AutoTrader does
        // not sample or retain post-exit market quotes.
        let horizon_ms = if checkpoint_due {
            POST_EXIT_OBSERVATION_HORIZON_MS
        } else {
            target_horizon_ms
        };
        let revision = if checkpoint_due {
            1
        } else if target_horizon_ms > POST_EXIT_OBSERVATION_HORIZON_MS {
            2
        } else {
            1
        };
        let event = build_exit_timing_candle_event(tracker, now, horizon_ms, revision);
        generated.push(event);
        if checkpoint_due {
            tracker["learning_checkpoint_sent"] = serde_json::Value::Bool(true);
            tracker["learning_checkpoint_attempted"] = serde_json::Value::Bool(true);
            tracker["learning_checkpoint_completed_at_ms"] = serde_json::json!(now);
            tracker["last_collection_status"] =
                serde_json::json!("candle_learning_checkpoint_queued");
        } else {
            completed.insert(event_id);
        }
    }

    let has_generated = !generated.is_empty();
    for event in generated {
        let event_id = event["event_id"].as_str().unwrap_or_default().to_owned();
        let revision = event["observation_revision"].as_u64().unwrap_or(1);
        let mut event = event;
        event["delivery_status"] = serde_json::json!("pending");
        event["created_at_ms"] = serde_json::json!(now);
        event["timestamp"] = serde_json::json!(now);
        if let Some(existing) = settings
            .post_exit_adaptation_history
            .iter_mut()
            .find(|item| {
                item["event_id"].as_str() == Some(event_id.as_str())
                    && item["observation_revision"].as_u64().unwrap_or(1) == revision
            })
        {
            *existing = event.clone();
        } else {
            settings.post_exit_adaptation_history.push(event.clone());
        }
        if !settings.exit_timing_feedback_outbox.iter().any(|item| {
            item["event_id"].as_str() == Some(event_id.as_str())
                && item["observation_revision"].as_u64().unwrap_or(1) == revision
        }) {
            settings
                .exit_timing_feedback_outbox
                .push(compact_exit_timing_feedback_outbox_record(&event));
        }
    }
    if !completed.is_empty() {
        settings.post_exit_observations.retain(|item| {
            item["event_id"]
                .as_str()
                .is_none_or(|event_id| !completed.contains(event_id))
        });
    }
    drop(settings);
    request_settings_persist(state).map_err(|error| error.1)?;
    if has_generated {
        persist_settings_snapshot_durable(state)
            .await
            .map_err(|error| error.1)?;
    }
    Ok(())
}

async fn publish_exit_timing_feedback(state: &AutoTraderState) -> Result<(), String> {
    if !state.settings.lock().await.learning_enabled {
        return Ok(());
    }
    let backfilled = {
        let mut settings = state.settings.lock().await;
        backfill_exit_timing_history(&mut settings)
    };
    if backfilled {
        request_settings_persist(state).map_err(|error| error.1)?;
    }
    if std::env::var("LEARNING_RSOCKET_URL").is_err() {
        return Ok(());
    }
    let now = current_time_ms();
    let events = {
        let mut settings = state.settings.lock().await;
        let events = prepare_exit_timing_feedback(&mut settings, now);
        if !events.is_empty() {
            request_settings_persist(state).map_err(|error| error.1)?;
        }
        let (queue_depth, oldest_age_ms) = exit_timing_feedback_queue_lag(&settings, now);
        crate::service_log!(
            "INFO",
            "Exit-timing feedback queue depth={} oldest_age_ms={}",
            queue_depth,
            oldest_age_ms.unwrap_or_default()
        );
        events
    };
    if events.is_empty() {
        return Ok(());
    }

    let mut tasks = tokio::task::JoinSet::new();
    for event in events {
        let event_id = event["event_id"].as_str().unwrap_or_default().to_owned();
        let revision = event["observation_revision"].as_u64().unwrap_or(1);
        if event_id.is_empty() {
            crate::service_log!(
                "WARN",
                "Skipping malformed exit-timing feedback without event_id"
            );
            continue;
        }
        tasks.spawn(async move {
            let payload = compact_exit_timing_feedback_for_delivery(&event)
                .map_err(|error| error.to_string());
            let result = async {
                let payload = payload?;
                let response = crate::service_rpc::learning_request(
                    strategy::ScoutWorkerHttpMethod::Post,
                    "/exit-timing",
                    Some(payload),
                )
                .await
                .map_err(|error| error.to_string())?;
                if !(200..300).contains(&response.status) {
                    return Err(format!(
                        "Learning rejected exit-timing event with status {}: {}",
                        response.status, response.body
                    ));
                }
                if response.body["accepted"] != true {
                    return Err("Learning returned no durable exit-timing acknowledgement".into());
                }
                Ok(response.body["candle_history_evidence"].clone())
            }
            .await;
            (event_id, revision, result)
        });
    }

    let mut acknowledged = BTreeMap::new();
    let mut acknowledged_evidence = BTreeMap::new();
    let mut failures = BTreeMap::new();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok((event_id, revision, Ok(evidence))) => {
                acknowledged.insert(event_id.clone(), revision);
                acknowledged_evidence.insert(event_id, evidence);
            }
            Ok((event_id, revision, Err(error))) => {
                failures.insert(event_id.clone(), (revision, error.clone()));
                crate::service_log!(
                    "WARN",
                    "Exit-timing feedback remains queued event_id={} error={}",
                    event_id,
                    error
                );
            }
            Err(error) => {
                crate::service_log!("WARN", "Exit-timing feedback worker task failed: {}", error)
            }
        }
    }
    if acknowledged.is_empty() && failures.is_empty() {
        return Ok(());
    }
    let mut settings = state.settings.lock().await;
    let changed = apply_exit_timing_feedback_results(
        &mut settings,
        &acknowledged,
        &acknowledged_evidence,
        &failures,
        current_time_ms(),
    );
    if changed {
        request_settings_persist(state).map_err(|error| error.1)?;
    }
    drop(settings);
    if changed && !acknowledged.is_empty() {
        persist_settings_snapshot_durable(state)
            .await
            .map_err(|error| error.1)?;
    }
    Ok(())
}

fn backfill_exit_timing_history(settings: &mut Settings) -> bool {
    if settings.exit_timing_history_backfill_version >= EXIT_TIMING_HISTORY_BACKFILL_VERSION {
        return false;
    }

    let mut queued_ids = BTreeSet::new();
    settings.exit_timing_feedback_outbox.retain(|item| {
        item["event_id"]
            .as_str()
            .is_none_or(|event_id| event_id.is_empty() || queued_ids.insert(event_id.to_owned()))
    });
    for item in &settings.post_exit_adaptation_history {
        let Some(event_id) = item["event_id"].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if queued_ids.insert(event_id.to_owned()) {
            settings
                .exit_timing_feedback_outbox
                .push(compact_exit_timing_feedback_outbox_record(item));
        }
    }
    for item in &mut settings.exit_timing_feedback_outbox {
        let Some(event_id) = item["event_id"].as_str() else {
            continue;
        };
        let revision = item["observation_revision"].as_u64().unwrap_or(1);
        if settings.post_exit_adaptation_history.iter().any(|history| {
            history["event_id"].as_str() == Some(event_id)
                && history["observation_revision"].as_u64().unwrap_or(1) == revision
        }) {
            let compact = compact_exit_timing_feedback_outbox_record(item);
            if compact != *item {
                *item = compact;
            }
        }
    }
    settings.exit_timing_history_backfill_version = EXIT_TIMING_HISTORY_BACKFILL_VERSION;
    true
}

fn remove_acknowledged_exit_timing_feedback(
    settings: &mut Settings,
    acknowledged: &BTreeMap<String, u64>,
) -> bool {
    let original_len = settings.exit_timing_feedback_outbox.len();
    settings.exit_timing_feedback_outbox.retain(|item| {
        item["event_id"].as_str().is_none_or(|event_id| {
            acknowledged.get(event_id).is_none_or(|revision| {
                *revision != item["observation_revision"].as_u64().unwrap_or(1)
            })
        })
    });
    settings.exit_timing_feedback_outbox.len() != original_len
}

fn prepare_exit_timing_feedback(settings: &mut Settings, now_ms: u64) -> Vec<serde_json::Value> {
    let (outbox, history) = (
        &mut settings.exit_timing_feedback_outbox,
        &settings.post_exit_adaptation_history,
    );
    outbox
        .iter_mut()
        .filter(|event| exit_timing_feedback_retry_due(event, now_ms))
        .take(EXIT_TIMING_FEEDBACK_BATCH_SIZE)
        .map(|event| {
            let attempts = event["delivery_attempts"].as_u64().unwrap_or_default() + 1;
            event["delivery_attempts"] = serde_json::json!(attempts);
            event["last_attempt_at_ms"] = serde_json::json!(now_ms);
            event["delivery_status"] = serde_json::json!("delivering");
            event["last_delivery_error"] = serde_json::Value::Null;
            let revision = event["observation_revision"].as_u64().unwrap_or(1);
            let Some(mut payload) = history
                .iter()
                .find(|history_event| {
                    history_event["event_id"] == event["event_id"]
                        && history_event["observation_revision"].as_u64().unwrap_or(1) == revision
                })
                .cloned()
            else {
                // Legacy or incomplete records remain deliverable from their
                // durable payload; do not discard evidence during migration.
                return event.clone();
            };
            copy_exit_timing_delivery_metadata(event, &mut payload);
            payload
        })
        .collect()
}

fn compact_exit_timing_feedback_outbox_record(event: &serde_json::Value) -> serde_json::Value {
    let mut record = serde_json::Map::new();
    for field in [
        "event_id",
        "observation_revision",
        "created_at_ms",
        "observed_at_ms",
        "timestamp",
        "delivery_attempts",
        "last_attempt_at_ms",
        "delivery_status",
        "last_delivery_error",
    ] {
        if let Some(value) = event.get(field) {
            record.insert(field.to_owned(), value.clone());
        }
    }
    serde_json::Value::Object(record)
}

fn copy_exit_timing_delivery_metadata(
    source: &serde_json::Value,
    destination: &mut serde_json::Value,
) {
    for field in [
        "delivery_attempts",
        "last_attempt_at_ms",
        "delivery_status",
        "last_delivery_error",
    ] {
        if let Some(value) = source.get(field) {
            destination[field] = value.clone();
        }
    }
}

fn exit_timing_feedback_retry_due(event: &serde_json::Value, now_ms: u64) -> bool {
    let Some(last_attempt_at_ms) = event["last_attempt_at_ms"].as_u64() else {
        return true;
    };
    let attempts = event["delivery_attempts"].as_u64().unwrap_or(1).max(1);
    let error = event["last_delivery_error"].as_str().unwrap_or_default();
    // These deterministic oversize rejections cannot succeed without changing the
    // evidence contract. Keep the exact event queued, but avoid reserializing and
    // rewriting its settings snapshot on every publisher cycle.
    let delay_ms = if error.contains("remains ") && error.contains("bytes after path compaction")
        || error.contains("status 413")
    {
        60 * 60 * 1_000
    } else {
        5_000u64
            .saturating_mul(1u64 << attempts.saturating_sub(1).min(4))
            .min(60_000)
    };
    now_ms.saturating_sub(last_attempt_at_ms) >= delay_ms
}

fn compact_exit_timing_feedback_for_delivery(
    event: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let mut payload = event.clone();
    if let Some(object) = payload.as_object_mut() {
        for field in [
            "delivery_attempts",
            "last_attempt_at_ms",
            "delivery_status",
            "last_delivery_error",
            "acknowledged_at_ms",
        ] {
            object.remove(field);
        }
    }
    if let Some(entry_fills) = payload["entry_context"]["entry_fill_links"].as_array_mut() {
        for fill in entry_fills {
            if let Some(fill) = fill.as_object_mut() {
                fill.remove("paper_exchange_fee_schedule_evidence");
            }
        }
    }
    if let Some(exit_fills) = payload["exit_fill_evidence"]["fills"].as_array_mut() {
        for fill in exit_fills {
            if let Some(fill) = fill.as_object_mut() {
                fill.remove("paper_exchange_fee_schedule_evidence");
            }
        }
    }
    for field in [
        "pre_exit_price_path",
        "price_path",
        "pre_exit_price_path_evidence",
        "price_path_evidence",
        "history_path_compacted",
        "pre_exit_path_original_count",
        "post_exit_path_original_count",
        "counterfactual_exit_fee_attribution",
    ] {
        payload.as_object_mut().expect("JSON object").remove(field);
    }
    let encoded = serde_json::to_vec(&payload)
        .map_err(|error| format!("could not encode exit-timing feedback: {error}"))?;
    if encoded.len() > EXIT_TIMING_FEEDBACK_MAX_BYTES {
        return Err(format!(
            "path-free exit-timing feedback exceeds {} bytes",
            EXIT_TIMING_FEEDBACK_MAX_BYTES
        ));
    }
    Ok(payload)
}

fn apply_exit_timing_feedback_results(
    settings: &mut Settings,
    acknowledged: &BTreeMap<String, u64>,
    acknowledged_evidence: &BTreeMap<String, serde_json::Value>,
    failures: &BTreeMap<String, (u64, String)>,
    acknowledged_at_ms: u64,
) -> bool {
    let created_at_by_id = settings
        .exit_timing_feedback_outbox
        .iter()
        .filter_map(|event| {
            Some((
                (
                    event["event_id"].as_str()?.to_owned(),
                    event["observation_revision"].as_u64().unwrap_or(1),
                ),
                event["created_at_ms"]
                    .as_u64()
                    .or_else(|| event["observed_at_ms"].as_u64())
                    .or_else(|| event["timestamp"].as_u64())?,
            ))
        })
        .collect::<BTreeMap<_, _>>();
    for event in &mut settings.post_exit_adaptation_history {
        let Some(event_id) = event["event_id"].as_str().map(str::to_owned) else {
            continue;
        };
        let revision = event["observation_revision"].as_u64().unwrap_or(1);
        if acknowledged.get(&event_id) == Some(&revision) {
            event["delivery_status"] = serde_json::json!("acknowledged");
            event["acknowledged_at_ms"] = serde_json::json!(acknowledged_at_ms);
            event["last_delivery_error"] = serde_json::Value::Null;
            if acknowledged_evidence
                .get(&event_id)
                .is_some_and(|evidence| evidence.is_object())
            {
                event["candle_history_evidence"] = acknowledged_evidence[&event_id].clone();
            }
            if let Some(created_at) = created_at_by_id.get(&(event_id.clone(), revision)) {
                event["delivery_age_ms"] =
                    serde_json::json!(acknowledged_at_ms.saturating_sub(*created_at));
            }
        }
    }
    for tracker in &mut settings.post_exit_observations {
        let Some(event_id) = tracker["event_id"].as_str() else {
            continue;
        };
        if acknowledged.get(event_id) == Some(&1) {
            tracker["learning_checkpoint_acknowledged"] = serde_json::Value::Bool(true);
        }
    }
    for event in &mut settings.exit_timing_feedback_outbox {
        let Some(event_id) = event["event_id"].as_str() else {
            continue;
        };
        let revision = event["observation_revision"].as_u64().unwrap_or(1);
        if let Some((failed_revision, error)) = failures.get(event_id)
            && *failed_revision == revision
        {
            event["delivery_status"] = serde_json::json!(if error.contains("rejected") {
                "rejected"
            } else {
                "error"
            });
            event["last_delivery_error"] = serde_json::json!(error);
        }
    }
    remove_acknowledged_exit_timing_feedback(settings, acknowledged)
        || !failures.is_empty()
        || !acknowledged.is_empty()
}

fn exit_timing_feedback_queue_lag(settings: &Settings, now_ms: u64) -> (usize, Option<u64>) {
    let oldest_created_at = settings
        .exit_timing_feedback_outbox
        .iter()
        .filter_map(|event| {
            event["created_at_ms"]
                .as_u64()
                .or_else(|| event["observed_at_ms"].as_u64())
                .or_else(|| event["timestamp"].as_u64())
        })
        .min();
    (
        settings.exit_timing_feedback_outbox.len(),
        oldest_created_at.map(|created_at| now_ms.saturating_sub(created_at)),
    )
}

#[cfg(test)]
mod post_exit_feedback_tests {
    use super::*;
    use anyhow::{Context, bail};

    #[test]
    fn candle_feedback_uses_realized_trade_and_identity_without_quote_history() {
        let tracker = serde_json::json!({
            "event_id":"exit-timing:trade-1",
            "trade_id":"trade-1",
            "decision_id":"decision-1",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"trade-1"},
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "reason":"take-profit",
            "direction":1.0,
            "exit_timestamp_ms":1000,
            "exit_return_percent":0.4,
            "entry_timestamp_ms":500,
            "entry_context":{"timestamp_ms":500,"average_price":100.0,"quantity":1.0},
            "exit_fill_evidence":{"fills":[{"fill_id":"exit-fill-1"}]},
            "running_excursion_evidence":{"gross_mfe_percent":0.8,"gross_mae_percent":-0.2}
        });
        let payload = build_exit_timing_candle_event(&tracker, 61_000, 60_000, 1);
        assert_eq!(
            payload["canonical_lifecycle_identity"]["trade_id"],
            "trade-1"
        );
        assert_eq!(payload["exit_return_percent"], 0.4);
        assert_eq!(payload["horizon_ms"], 60_000);
        assert_eq!(
            payload["running_excursion_evidence"]["gross_mfe_percent"],
            0.8
        );
        assert!(payload.get("post_exit_return_percent").is_none());
        assert!(payload.get("missed_return_percent").is_none());
        assert!(payload.get("price_path").is_none());
        assert!(payload.get("quote_path").is_none());
    }

    #[test]
    fn oversized_legacy_exit_path_is_removed_before_learning_delivery() {
        let path = (0..2_618)
            .map(|index| {
                serde_json::json!({
                    "timestamp": 1_000 + index * 1_000,
                    "bid": 0.30553 + index as f64 * 0.00001,
                    "ask": 0.30555 + index as f64 * 0.00001
                })
            })
            .collect::<Vec<_>>();
        let event = serde_json::json!({
            "event_id": "exit-timing:large-event",
            "symbol": "BNB-USDT",
            "strategy": "live-vwap-dislocation",
            "exit_return_percent": -0.5,
            "post_exit_return_percent": 0.1,
            "missed_return_percent": 0.1,
            "pre_exit_price_path": path,
            "price_path": [{"timestamp": 3_000_000, "bid": 0.3, "ask": 0.31}],
            "delivery_attempts": 1,
            "last_attempt_at_ms": 4_000_000,
            "delivery_status": "delivering"
        });
        assert!(serde_json::to_vec(&event).unwrap().len() > 16 * 1024);

        let payload = compact_exit_timing_feedback_for_delivery(&event).unwrap();
        let encoded = serde_json::to_vec(&payload).unwrap();

        assert!(encoded.len() <= EXIT_TIMING_FEEDBACK_MAX_BYTES);
        assert_eq!(payload["event_id"], "exit-timing:large-event");
        assert!(payload.get("pre_exit_path_original_count").is_none());
        assert!(payload.get("history_path_compacted").is_none());
        assert!(payload.get("pre_exit_price_path").is_none());
        assert!(payload.get("price_path").is_none());
        assert!(payload.get("pre_exit_price_path_evidence").is_none());
        assert!(payload.get("price_path_evidence").is_none());
        assert!(payload.get("delivery_attempts").is_none());
    }

    #[test]
    fn compact_feedback_preserves_identity_without_historical_paths() {
        let event = serde_json::json!({
            "event_id":"exit-timing:autotrader:v1:trade:1-42:3",
            "trade_id":"autotrader:v1:trade:1-42:3",
            "decision_id":"decision-42",
            "canonical_lifecycle_identity":{
                "schema_version":1,
                "trade_id":"autotrader:v1:trade:1-42:3"
            },
            "canonical_identity_status":"complete",
            "pre_exit_price_path_evidence":{
                "active_path_epoch":"path-epoch-7",
                "complete":true
            },
            "entry_context":{
                "strategy_decision":{
                    "learning_profile_id":"profile-9",
                    "learning_profile_version":12
                }
            },
            "exit_return_percent":-0.5,
            "post_exit_return_percent":0.1,
            "missed_return_percent":0.1,
            "pre_exit_price_path":[],
            "price_path":[],
            "price_path_evidence":{"complete":true}
        });

        let payload = compact_exit_timing_feedback_for_delivery(&event).unwrap();

        assert_eq!(payload["event_id"], event["event_id"]);
        assert_eq!(
            payload["canonical_lifecycle_identity"]["trade_id"],
            event["trade_id"]
        );
        assert_eq!(payload["decision_id"], "decision-42");
        assert_eq!(
            payload["entry_context"]["strategy_decision"]["learning_profile_id"],
            "profile-9"
        );
        assert_eq!(
            payload["entry_context"]["strategy_decision"]["learning_profile_version"],
            12
        );
        assert!(payload.get("pre_exit_price_path_evidence").is_none());
        assert!(payload.get("pre_exit_price_path").is_none());
        assert!(payload.get("price_path_evidence").is_none());
        assert!(payload.get("price_path").is_none());
    }

    #[test]
    fn exit_timing_outbox_persists_attempt_error_ack_and_queue_lag() {
        let mut settings = Settings::default();
        settings.exit_timing_feedback_outbox = vec![serde_json::json!({
            "event_id": "event-a",
            "timestamp": 1_000,
        })];
        settings.post_exit_adaptation_history = settings.exit_timing_feedback_outbox.clone();

        let events = prepare_exit_timing_feedback(&mut settings, 2_000);
        assert_eq!(events[0]["delivery_attempts"], 1);
        assert_eq!(events[0]["delivery_status"], "delivering");
        let (depth, oldest_age_ms) = exit_timing_feedback_queue_lag(&settings, 2_000);
        assert_eq!(depth, 1);
        assert_eq!(oldest_age_ms, Some(1_000));

        let failures =
            BTreeMap::from([("event-a".to_owned(), (1, "Learning rejected event".into()))]);
        apply_exit_timing_feedback_results(
            &mut settings,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &failures,
            2_100,
        );
        assert_eq!(
            settings.exit_timing_feedback_outbox[0]["delivery_status"],
            "rejected"
        );
        assert_eq!(
            settings.exit_timing_feedback_outbox[0]["last_delivery_error"],
            "Learning rejected event"
        );

        apply_exit_timing_feedback_results(
            &mut settings,
            &BTreeMap::from([("event-a".to_owned(), 1)]),
            &BTreeMap::new(),
            &BTreeMap::new(),
            3_000,
        );
        assert!(settings.exit_timing_feedback_outbox.is_empty());
        assert_eq!(
            settings.post_exit_adaptation_history[0]["delivery_status"],
            "acknowledged"
        );
        assert_eq!(
            settings.post_exit_adaptation_history[0]["acknowledged_at_ms"],
            3_000
        );
        assert_eq!(
            settings.post_exit_adaptation_history[0]["delivery_age_ms"],
            2_000
        );
    }

    #[test]
    fn compact_exit_timing_outbox_rehydrates_path_free_causal_payload() {
        let payload = serde_json::json!({
            "event_id": "exit-event-1",
            "observation_revision": 2,
            "created_at_ms": 1_000,
            "symbol": "BTC-USDT",
            "trade_id": "trade-1",
            "running_excursion_evidence": {"gross_mfe_percent": 1.0, "gross_mae_percent": -0.5},
            "delivery_status": "pending"
        });
        let mut settings = Settings::default();
        settings.post_exit_adaptation_history = vec![payload.clone()];
        settings.exit_timing_feedback_outbox =
            vec![compact_exit_timing_feedback_outbox_record(&payload)];
        let compact_bytes = serde_json::to_vec(&settings.exit_timing_feedback_outbox)
            .unwrap()
            .len();
        let full_bytes = serde_json::to_vec(&payload).unwrap().len();

        let ready = prepare_exit_timing_feedback(&mut settings, 2_000);
        assert_eq!(ready.len(), 1);
        assert_eq!(
            ready[0]["running_excursion_evidence"],
            payload["running_excursion_evidence"]
        );
        assert!(ready[0].get("price_path").is_none());
        assert!(ready[0].get("price_path_evidence").is_none());
        assert_eq!(ready[0]["delivery_attempts"], 1);
        assert_eq!(
            settings.exit_timing_feedback_outbox[0]["event_id"],
            "exit-event-1"
        );
        assert!(compact_bytes < full_bytes);
    }

    #[test]
    fn exit_timing_feedback_retries_back_off_without_dropping_evidence() {
        let mut settings = Settings::default();
        settings.exit_timing_feedback_outbox = vec![
            serde_json::json!({
                "event_id": "transient",
                "timestamp": 1_000,
                "delivery_attempts": 1,
                "last_attempt_at_ms": 10_000,
                "delivery_status": "rejected",
                "last_delivery_error": "connection timeout"
            }),
            serde_json::json!({
                "event_id": "oversized",
                "timestamp": 2_000,
                "delivery_attempts": 4,
                "last_attempt_at_ms": 10_000,
                "delivery_status": "rejected",
                "last_delivery_error": "exit-timing feedback remains 20480 bytes after path compaction"
            }),
        ];

        assert!(prepare_exit_timing_feedback(&mut settings, 14_999).is_empty());
        let due = prepare_exit_timing_feedback(&mut settings, 15_000);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0]["event_id"], "transient");
        assert_eq!(due[0]["delivery_attempts"], 2);
        assert_eq!(settings.exit_timing_feedback_outbox.len(), 2);
        assert_eq!(
            settings.exit_timing_feedback_outbox[1]["event_id"],
            "oversized"
        );

        let oversized_due = prepare_exit_timing_feedback(&mut settings, 3_610_000);
        assert!(
            oversized_due
                .iter()
                .any(|event| event["event_id"] == "oversized")
        );
    }

    #[test]
    fn backfill_is_one_time_and_deduplicates_existing_queue_and_history_ids() {
        let mut settings = Settings::default();
        settings.post_exit_adaptation_history = vec![
            serde_json::json!({"event_id": "event-a", "value": 1}),
            serde_json::json!({"event_id": "event-b", "value": 2}),
            serde_json::json!({"event_id": "event-a", "value": 3}),
            serde_json::json!({"value": 4}),
        ];
        settings.exit_timing_feedback_outbox = vec![
            serde_json::json!({"event_id": "event-a", "value": 9}),
            serde_json::json!({"event_id": "event-a", "value": 10}),
        ];

        assert!(backfill_exit_timing_history(&mut settings));
        let ids = settings
            .exit_timing_feedback_outbox
            .iter()
            .filter_map(|item| item["event_id"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["event-a", "event-b"]);
        assert_eq!(settings.exit_timing_history_backfill_version, 2);
        assert_eq!(
            settings.exit_timing_feedback_outbox[0]["value"],
            serde_json::Value::Null
        );
        assert_eq!(settings.post_exit_adaptation_history[0]["value"], 1);
        let persisted = rmp_serde::to_vec_named(&settings).unwrap();
        let mut restarted: Settings = rmp_serde::from_slice(&persisted).unwrap();
        let queued = restarted.exit_timing_feedback_outbox.clone();
        assert!(!backfill_exit_timing_history(&mut restarted));
        assert_eq!(restarted.exit_timing_feedback_outbox, queued);
    }

    #[test]
    fn partial_acknowledgement_removes_only_durably_accepted_events() {
        let mut settings = Settings::default();
        settings.exit_timing_feedback_outbox = vec![
            serde_json::json!({"event_id": "accepted-a"}),
            serde_json::json!({"event_id": "retry-b"}),
            serde_json::json!({"event_id": "accepted-c"}),
        ];
        let acknowledged =
            BTreeMap::from([("accepted-a".to_owned(), 1), ("accepted-c".to_owned(), 1)]);

        assert!(remove_acknowledged_exit_timing_feedback(
            &mut settings,
            &acknowledged
        ));
        assert_eq!(settings.exit_timing_feedback_outbox.len(), 1);
        assert_eq!(
            settings.exit_timing_feedback_outbox[0]["event_id"],
            "retry-b"
        );
    }

    #[test]
    fn stale_checkpoint_ack_cannot_remove_a_newer_horizon_revision() {
        let mut settings = Settings::default();
        settings.exit_timing_feedback_outbox = vec![serde_json::json!({
            "event_id":"trade-revision",
            "observation_revision":2,
            "delivery_status":"delivering"
        })];
        settings.post_exit_adaptation_history = settings.exit_timing_feedback_outbox.clone();
        settings.post_exit_observations = vec![serde_json::json!({
            "event_id":"trade-revision",
            "learning_checkpoint_sent":true
        })];

        apply_exit_timing_feedback_results(
            &mut settings,
            &BTreeMap::from([("trade-revision".to_owned(), 1)]),
            &BTreeMap::new(),
            &BTreeMap::new(),
            2_000,
        );

        assert_eq!(settings.exit_timing_feedback_outbox.len(), 1);
        assert_eq!(
            settings.exit_timing_feedback_outbox[0]["observation_revision"],
            2
        );
        assert_eq!(
            settings.post_exit_adaptation_history[0]["delivery_status"],
            "delivering"
        );
        assert_eq!(
            settings.post_exit_observations[0]["learning_checkpoint_acknowledged"],
            true
        );
    }
}
