const POST_EXIT_OBSERVATION_HORIZON_MS: u64 = 60 * 60 * 1_000;
const POST_EXIT_SAMPLE_INTERVAL_MS: u64 = 60 * 1_000;
const EXIT_TIMING_HISTORY_BACKFILL_VERSION: u32 = 1;
const EXIT_TIMING_FEEDBACK_BATCH_SIZE: usize = 32;
const EXIT_TIMING_FEEDBACK_MAX_BYTES: usize = 15 * 1024;
const EXIT_TIMING_PRE_EXIT_PATH_MAX_POINTS: usize = 96;
const EXIT_TIMING_POST_EXIT_PATH_MAX_POINTS: usize = 32;

fn attach_post_exit_path_lineage_metadata(
    payload: &mut serde_json::Value,
    observation: &serde_json::Value,
) {
    let Some(payload) = payload.as_object_mut() else {
        return;
    };
    payload.insert(
        "pre_exit_price_path_evidence".into(),
        observation["pre_exit_price_path_evidence"].clone(),
    );
    payload.insert(
        "canonical_lifecycle_identity".into(),
        observation["canonical_lifecycle_identity"].clone(),
    );
    payload.insert(
        "canonical_identity_status".into(),
        observation["canonical_identity_status"].clone(),
    );
    payload.insert("decision_id".into(), observation["decision_id"].clone());
}

fn is_post_exit_source_quote(exit_timestamp_ms: u64, source_timestamp_ms: Option<u64>) -> bool {
    source_timestamp_ms.is_some_and(|timestamp| timestamp > exit_timestamp_ms)
}

fn start_post_exit_observation_worker(state: &AutoTraderState) {
    let worker_state = state.clone();
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(15));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if let Err(error) = collect_due_post_exit_observations(&worker_state).await {
                crate::service_log!("WARN", "Post-exit observation collection failed: {}", error);
            }
            if let Err(error) = publish_exit_timing_feedback(&worker_state).await {
                crate::service_log!("WARN", "Post-exit learning feedback failed: {}", error);
            }
        }
    });
}

async fn collect_due_post_exit_observations(state: &AutoTraderState) -> Result<(), String> {
    collect_due_post_exit_observations_with_clock(state, current_time_ms).await
}

async fn collect_due_post_exit_observations_with_clock(
    state: &AutoTraderState,
    now_ms: impl Fn() -> u64,
) -> Result<(), String> {
    let now = now_ms();
    let due = state
        .settings
        .lock()
        .await
        .post_exit_observations
        .iter()
        .filter(|item| {
            item["observe_at_ms"].as_u64().unwrap_or(u64::MAX) <= now
                || item["next_sample_at_ms"].as_u64().unwrap_or(u64::MAX) <= now
        })
        .cloned()
        .collect::<Vec<_>>();
    for observation in due {
        let symbol = observation["symbol"].as_str().unwrap_or_default();
        if symbol.is_empty() {
            continue;
        }
        let market =
            crate::service_rpc::execution_get(&format!("/internal/market-mark?symbol={symbol}"))
                .await
                .map_err(|error| error.to_string())?;
        let observed_at = now_ms();
        let book_updated_at = market["updated_at_ms"].as_u64().unwrap_or_default();
        let freshness_contract = &market["symbol_freshness"];
        let freshness_max_age = freshness_contract["max_age_ms"].as_u64();
        if freshness_contract["contract_version"].as_u64() != Some(1)
            || freshness_contract["scope"].as_str() != Some("symbol")
            || freshness_contract["state"].as_str() != Some("fresh")
            || freshness_max_age.is_none()
        {
            defer_post_exit_observation(
                state,
                &observation,
                observed_at,
                "symbol_freshness_contract_missing_or_unsupported",
            )
            .await?;
            continue;
        }
        if book_updated_at == 0
            || book_updated_at > observed_at
            || observed_at.saturating_sub(book_updated_at) > freshness_max_age.unwrap_or_default()
        {
            defer_post_exit_observation(state, &observation, observed_at, "stale_market_mark")
                .await?;
            continue;
        }
        if !is_post_exit_source_quote(
            observation["exit_timestamp_ms"]
                .as_u64()
                .unwrap_or_default(),
            Some(book_updated_at),
        ) {
            defer_post_exit_observation(
                state,
                &observation,
                observed_at,
                "awaiting_source_quote_after_exit_timestamp",
            )
            .await?;
            continue;
        }
        let bid = market["bid"].as_f64();
        let ask = market["ask"].as_f64();
        let (Some(bid), Some(ask)) = (bid, ask) else {
            defer_post_exit_observation(state, &observation, observed_at, "incomplete_market_book")
                .await?;
            continue;
        };
        let mark = (bid + ask) * 0.5;
        let exit_price = observation["exit_price"].as_f64().unwrap_or_default();
        if exit_price <= 0.0 || !mark.is_finite() || mark <= 0.0 {
            defer_post_exit_observation(
                state,
                &observation,
                observed_at,
                "invalid_observation_price",
            )
            .await?;
            continue;
        }
        let event_id = observation["event_id"].as_str().unwrap_or_default();
        let mut price_path = observation["price_path"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let fee_schedule_reference =
            resolve_counterfactual_fee_schedule_reference(symbol, book_updated_at, "taker").await;
        let path_epoch = observation["pre_exit_price_path_evidence"]["active_path_epoch"].clone();
        if path_epoch.as_str().is_none_or(str::is_empty) {
            defer_post_exit_observation(
                state,
                &observation,
                observed_at,
                "active_pre_exit_path_epoch_missing",
            )
            .await?;
            continue;
        }
        let path_sequence = observation["pre_exit_price_path_evidence"]["total_sample_count"]
            .as_u64()
            .unwrap_or_default()
            .saturating_add(price_path.len() as u64)
            .saturating_add(1);
        let sample = serde_json::json!({
            // Preserve source event time. The collector's wake-up time is not
            // the time at which the executable quote existed.
            "timestamp": book_updated_at,
            "bid": bid,
            "ask": ask,
            "mid": mark,
            "epoch": path_epoch,
            "sequence": path_sequence,
            "source_updated_at_ms": book_updated_at,
            "source_fresh": true,
            "freshness_contract_version": freshness_contract["contract_version"],
            "freshness_max_age_ms": freshness_contract["max_age_ms"],
            "symbol_freshness": freshness_contract,
            "quote_source_system": market["source_system"],
            "quote_source_epoch": market["source_epoch"],
            "quote_source_cursor": market["source_cursor"],
            "quote_source_record_id": market["source_record_id"],
            "fee_schedule_reference": fee_schedule_reference,
        });
        let mut quote_conflict = false;
        match price_path.last_mut() {
            None => price_path.push(sample),
            Some(last)
                if last["timestamp"]
                    .as_u64()
                    .is_some_and(|timestamp| timestamp < book_updated_at) =>
            {
                price_path.push(sample)
            }
            Some(last) if last["timestamp"].as_u64() == Some(book_updated_at) => {
                if last["bid"] != sample["bid"]
                    || last["ask"] != sample["ask"]
                    || last["quote_source_record_id"] != sample["quote_source_record_id"]
                    || last["quote_source_epoch"] != sample["quote_source_epoch"]
                    || last["quote_source_cursor"] != sample["quote_source_cursor"]
                {
                    quote_conflict = true;
                } else if last["fee_schedule_reference"].is_null()
                    && !sample["fee_schedule_reference"].is_null()
                {
                    last["fee_schedule_reference"] = sample["fee_schedule_reference"].clone();
                }
            }
            Some(_) => quote_conflict = true,
        }
        let mut quotes_by_timestamp = std::collections::BTreeMap::new();
        for quote in observation["pre_exit_price_path"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(price_path.iter())
        {
            let Some(timestamp) = quote["timestamp"].as_u64() else {
                quote_conflict = true;
                continue;
            };
            if quotes_by_timestamp
                .get(&timestamp)
                .is_some_and(|previous: &serde_json::Value| {
                    previous["bid"] != quote["bid"]
                        || previous["ask"] != quote["ask"]
                        || previous["quote_source_record_id"] != quote["quote_source_record_id"]
                })
            {
                quote_conflict = true;
            }
            quotes_by_timestamp.insert(timestamp, quote.clone());
        }
        let fee_attribution = (!quote_conflict)
            .then(|| {
                counterfactual_exit_fee_attribution(
                    symbol,
                    observation["exit_timestamp_ms"]
                        .as_u64()
                        .unwrap_or_default(),
                    &observation["entry_context"]["entry_fill_links"],
                    &observation["exit_fill_evidence"],
                    &quotes_by_timestamp.into_values().collect::<Vec<_>>(),
                )
            })
            .flatten()
            .unwrap_or(serde_json::Value::Null);
        let completed = observed_at >= observation["observe_at_ms"].as_u64().unwrap_or(u64::MAX);
        if !completed {
            let mut settings = state.settings.lock().await;
            if let Some(tracker) = settings
                .post_exit_observations
                .iter_mut()
                .find(|item| item["event_id"].as_str() == Some(event_id))
            {
                tracker["price_path"] = serde_json::json!(price_path);
                tracker["counterfactual_exit_fee_attribution"] = fee_attribution;
                tracker["next_sample_at_ms"] =
                    serde_json::json!(observed_at.saturating_add(POST_EXIT_SAMPLE_INTERVAL_MS));
                tracker["last_collection_attempt_at_ms"] = serde_json::json!(observed_at);
                tracker["last_collection_status"] = serde_json::json!("sampled");
            }
            request_settings_persist(state).map_err(|error| error.1)?;
            continue;
        }
        let direction = observation["direction"].as_f64().unwrap_or(1.0);
        let post_exit_return_percent = (mark / exit_price - 1.0) * direction * 100.0;
        let quantity = observation["entry_context"]["quantity"]
            .as_f64()
            .unwrap_or_default();
        let entry_price = observation["entry_context"]["average_price"]
            .as_f64()
            .unwrap_or_default();
        let entry_fees = observation["entry_context"]["fees"]
            .as_f64()
            .unwrap_or_default();
        let entry_notional = quantity * entry_price;
        let executable_hold_price = if direction > 0.0 { bid } else { ask };
        let taker_fee_rate = configured_taker_fee_rate();
        let hold_to_horizon_net_return_percent =
            (entry_notional > 0.0 && quantity.is_finite() && entry_fees.is_finite())
                .then(|| {
                    ((executable_hold_price - entry_price) * quantity * direction
                        - entry_fees
                        - executable_hold_price * quantity * taker_fee_rate)
                        / entry_notional
                        * 100.0
                })
                .filter(|value| value.is_finite());
        let hold_improvement_percent = hold_to_horizon_net_return_percent
            .zip(observation["exit_return_percent"].as_f64())
            .map(|(held, exited)| held - exited)
            .filter(|value| value.is_finite());
        let path_returns = price_path
            .iter()
            .filter_map(|sample| {
                if !post_exit_sample_has_valid_freshness(sample) {
                    return None;
                }
                let bid = sample["bid"].as_f64()?;
                let ask = sample["ask"].as_f64()?;
                if !bid.is_finite() || !ask.is_finite() || bid <= 0.0 || ask < bid {
                    return None;
                }
                let price = if direction > 0.0 { bid } else { ask };
                (price.is_finite() && price > 0.0)
                    .then_some((price / exit_price - 1.0) * direction * 100.0)
            })
            .collect::<Vec<_>>();
        let best_post_exit_return_percent = path_returns
            .iter()
            .copied()
            .reduce(f64::max)
            .unwrap_or(post_exit_return_percent);
        let worst_post_exit_return_percent = path_returns
            .iter()
            .copied()
            .reduce(f64::min)
            .unwrap_or(post_exit_return_percent);
        let path_timestamps = price_path
            .iter()
            .filter_map(|sample| sample["timestamp"].as_u64())
            .collect::<Vec<_>>();
        let maximum_path_gap_ms = path_timestamps
            .windows(2)
            .map(|window| window[1].saturating_sub(window[0]))
            .max()
            .unwrap_or_default();
        let expected_first_at_ms = observation["exit_timestamp_ms"]
            .as_u64()
            .unwrap_or_default();
        let expected_last_at_ms = observation["observe_at_ms"].as_u64().unwrap_or_default();
        let max_allowed_gap_ms = POST_EXIT_SAMPLE_INTERVAL_MS.saturating_mul(2);
        let path_coverage_complete = post_exit_path_coverage_complete(
            &price_path,
            path_epoch.as_str().unwrap_or_default(),
            path_returns.len(),
            completed,
            observation["path_restart_interrupted"].as_bool() == Some(true),
            observed_at,
            expected_first_at_ms,
            expected_last_at_ms,
            max_allowed_gap_ms,
        );
        let price_path_evidence = serde_json::json!({
            "schema_version": 1,
            "scope": "post_exit_executable_bid_ask_relative_to_exit_fill",
            "complete": path_coverage_complete,
            "sample_count": price_path.len(),
            "fresh_sample_count": path_returns.len(),
            "maximum_observed_gap_ms": maximum_path_gap_ms,
            "maximum_allowed_gap_ms": max_allowed_gap_ms,
            "expected_first_sample_at_ms": expected_first_at_ms,
            "expected_last_sample_at_ms": expected_last_at_ms,
            "fee_adjusted": false,
            "missing_reason": if path_coverage_complete { serde_json::Value::Null } else { serde_json::json!("path_has_missing_or_incomplete_coverage") },
        });
        let mut post_exit_observation = serde_json::json!({
            "event_id": event_id,
            "horizon_ms": POST_EXIT_OBSERVATION_HORIZON_MS,
            "exit_timestamp_ms": observation["exit_timestamp_ms"],
            "observed_at_ms": observed_at,
            "exit_price": exit_price,
            "side": observation["side"],
            "entry_context": observation["entry_context"],
            "exit_fees": observation["exit_fees"],
            "exit_filled_quantity": observation["exit_filled_quantity"],
            "effective_stop_loss_percent": observation["effective_stop_loss_percent"],
            "effective_take_profit_percent": observation["effective_take_profit_percent"],
            "pre_exit_price_path": observation["pre_exit_price_path"],
            "mark_price": mark,
            "bid": bid,
            "ask": ask,
            "exit_return_percent": observation["exit_return_percent"],
            "post_exit_return_percent": post_exit_return_percent,
            "missed_return_percent": post_exit_return_percent,
            "hold_to_horizon_net_return_percent": hold_to_horizon_net_return_percent,
            "hold_improvement_percent": hold_improvement_percent,
            "counterfactual_exit_price": executable_hold_price,
            "counterfactual_exit_fee_rate": taker_fee_rate,
            "best_post_exit_return_percent": best_post_exit_return_percent,
            "worst_post_exit_return_percent": worst_post_exit_return_percent,
            "post_exit_mfe_percent": best_post_exit_return_percent,
            "post_exit_mae_percent": worst_post_exit_return_percent,
            "price_path_evidence": price_path_evidence,
            "price_path": price_path.clone(),
            "counterfactual_exit_fee_attribution": fee_attribution.clone(),
            "independent_reconciliation": observation["independent_reconciliation"],
            "missed_pnl_quote": hold_improvement_percent
                .map(|improvement| improvement / 100.0 * entry_notional),
            "learning_context": observation["learning_context"],
            "strategy_decision": observation["strategy_decision"]
        });
        attach_post_exit_path_lineage_metadata(&mut post_exit_observation, &observation);
        let payload = serde_json::json!({
            "record_schema_version": 1,
            "decision_id": observation["decision_id"],
            "trade_id": observation["trade_id"],
            "stage": format!("exit:post:{event_id}"),
            "timestamp": observed_at,
            "symbol": symbol,
            "strategy": observation["strategy"],
            "reason": observation["reason"],
            "status": "observed",
            "post_exit_observation": post_exit_observation
        });
        queue_auto_trader_audit(state, payload.clone());
        let mut settings = state.settings.lock().await;
        let mut learning_observation = serde_json::json!({
            "event_id": event_id,
            "symbol": symbol,
            "strategy": observation["strategy"],
            "reason": observation["reason"],
            "trade_id": observation["trade_id"],
        });
        learning_observation.as_object_mut().unwrap().extend(
            payload["post_exit_observation"]
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
        if !settings
            .post_exit_adaptation_history
            .iter()
            .any(|item| item["event_id"] == event_id)
        {
            settings
                .post_exit_adaptation_history
                .push(learning_observation.clone());
            if settings.post_exit_adaptation_history.len() > 500 {
                let excess = settings.post_exit_adaptation_history.len() - 500;
                settings.post_exit_adaptation_history.drain(..excess);
            }
        }
        if !settings
            .exit_timing_feedback_outbox
            .iter()
            .any(|item| item["event_id"] == event_id)
        {
            settings
                .exit_timing_feedback_outbox
                .push(learning_observation);
        }
        if let Some(tracker) = settings
            .post_exit_observations
            .iter_mut()
            .find(|item| item["event_id"].as_str() == Some(event_id))
        {
            tracker["price_path"] = serde_json::json!(price_path);
            tracker["counterfactual_exit_fee_attribution"] = fee_attribution;
            tracker["completion_pending_durable"] = serde_json::Value::Bool(true);
            tracker["last_collection_status"] = serde_json::json!("completion_pending_durable");
        }
        request_settings_persist(state).map_err(|error| error.1)?;
        drop(settings);

        // Commit the final path samples while the pending close observation is
        // still present. On write failure the record remains queued for retry;
        // it is never removed after an unacknowledged path append.
        if let Err(error) = persist_settings_snapshot_durable(state).await {
            crate::service_log!(
                "WARN",
                "Could not durably finish post-exit path {event_id}: {}",
                error.1
            );
            continue;
        }
        let mut settings = state.settings.lock().await;
        settings
            .post_exit_observations
            .retain(|item| item["event_id"] != event_id);
        request_settings_persist(state).map_err(|error| error.1)?;
    }
    Ok(())
}

async fn defer_post_exit_observation(
    state: &AutoTraderState,
    observation: &serde_json::Value,
    attempted_at_ms: u64,
    status: &str,
) -> Result<(), String> {
    let mut settings = state.settings.lock().await;
    record_post_exit_collection_status(
        &mut settings,
        observation["event_id"].as_str().unwrap_or_default(),
        attempted_at_ms,
        status,
    );
    request_settings_persist(state).map_err(|error| error.1)
}

fn post_exit_sample_has_valid_freshness(sample: &serde_json::Value) -> bool {
    let timestamp = sample["timestamp"].as_u64();
    let source_updated_at = sample["source_updated_at_ms"].as_u64();
    let freshness = &sample["symbol_freshness"];
    let max_age_ms = freshness["max_age_ms"].as_u64();
    sample["source_fresh"] == serde_json::Value::Bool(true)
        && freshness["contract_version"] == serde_json::json!(1)
        && freshness["scope"] == serde_json::json!("symbol")
        && freshness["state"] == serde_json::json!("fresh")
        && timestamp.is_some()
        && source_updated_at.is_some()
        && max_age_ms.is_some()
        && source_updated_at <= timestamp
        && timestamp
            .zip(source_updated_at)
            .zip(max_age_ms)
            .is_some_and(|((timestamp, updated), maximum_age)| {
                timestamp.saturating_sub(updated) <= maximum_age
            })
        && sample["quote_source_system"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
        && sample["quote_source_epoch"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
        && sample["quote_source_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
        && sample["quote_source_record_id"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
}

fn post_exit_path_coverage_complete(
    price_path: &[serde_json::Value],
    expected_path_epoch: &str,
    usable_sample_count: usize,
    completed: bool,
    restart_interrupted: bool,
    observed_at: u64,
    expected_first_at_ms: u64,
    expected_last_at_ms: u64,
    max_allowed_gap_ms: u64,
) -> bool {
    let timestamps = price_path
        .iter()
        .filter_map(|sample| sample["timestamp"].as_u64())
        .collect::<Vec<_>>();
    let strictly_increasing = timestamps.windows(2).all(|window| window[0] < window[1]);
    let source_identity_consistent = !expected_path_epoch.trim().is_empty()
        && price_path.iter().all(|sample| {
            post_exit_sample_has_valid_freshness(sample)
                && sample["epoch"]
                    .as_str()
                    .is_some_and(|epoch| epoch == expected_path_epoch)
                && sample["sequence"]
                    .as_u64()
                    .is_some_and(|sequence| sequence > 0)
        })
        && price_path.windows(2).all(|window| {
            window[0]["quote_source_system"] == window[1]["quote_source_system"]
                && window[0]["quote_source_epoch"] == window[1]["quote_source_epoch"]
                && window[0]["quote_source_cursor"]
                    .as_u64()
                    .zip(window[1]["quote_source_cursor"].as_u64())
                    .is_some_and(|(previous, current)| current > previous)
                && window[0]["sequence"]
                    .as_u64()
                    .zip(window[1]["sequence"].as_u64())
                    .is_some_and(|(previous, current)| current == previous.saturating_add(1))
        });
    let maximum_gap_ms = timestamps
        .windows(2)
        .map(|window| window[1].saturating_sub(window[0]))
        .max()
        .unwrap_or_default();
    completed
        && !restart_interrupted
        && !price_path.is_empty()
        && usable_sample_count == price_path.len()
        && source_identity_consistent
        && timestamps.len() == price_path.len()
        && strictly_increasing
        && timestamps.first().is_some_and(|first| {
            *first >= expected_first_at_ms
                && first.saturating_sub(expected_first_at_ms) <= max_allowed_gap_ms
        })
        && timestamps.last().is_some_and(|last| {
            *last <= observed_at
                && observed_at.saturating_sub(*last) <= max_allowed_gap_ms
                && last.saturating_add(max_allowed_gap_ms) >= expected_last_at_ms
        })
        && maximum_gap_ms <= max_allowed_gap_ms
}

fn record_post_exit_collection_status(
    settings: &mut Settings,
    event_id: &str,
    attempted_at_ms: u64,
    status: &str,
) {
    if let Some(tracker) = settings
        .post_exit_observations
        .iter_mut()
        .find(|item| item["event_id"].as_str() == Some(event_id))
    {
        tracker["last_collection_attempt_at_ms"] = serde_json::json!(attempted_at_ms);
        tracker["last_collection_status"] = serde_json::json!(status);
        tracker["next_sample_at_ms"] =
            serde_json::json!(attempted_at_ms.saturating_add(POST_EXIT_SAMPLE_INTERVAL_MS));
    }
}

async fn publish_exit_timing_feedback(state: &AutoTraderState) -> Result<(), String> {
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
                Ok(())
            }
            .await;
            (event_id, result)
        });
    }

    let mut acknowledged = BTreeSet::new();
    let mut failures = BTreeMap::new();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok((event_id, Ok(()))) => {
                acknowledged.insert(event_id);
            }
            Ok((event_id, Err(error))) => {
                failures.insert(event_id.clone(), error.clone());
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
        &failures,
        current_time_ms(),
    );
    if changed {
        request_settings_persist(state).map_err(|error| error.1)?;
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
            settings.exit_timing_feedback_outbox.push(item.clone());
        }
    }
    settings.exit_timing_history_backfill_version = EXIT_TIMING_HISTORY_BACKFILL_VERSION;
    true
}

fn remove_acknowledged_exit_timing_feedback(
    settings: &mut Settings,
    acknowledged: &BTreeSet<String>,
) -> bool {
    let original_len = settings.exit_timing_feedback_outbox.len();
    settings.exit_timing_feedback_outbox.retain(|item| {
        item["event_id"]
            .as_str()
            .is_none_or(|event_id| !acknowledged.contains(event_id))
    });
    settings.exit_timing_feedback_outbox.len() != original_len
}

fn prepare_exit_timing_feedback(settings: &mut Settings, now_ms: u64) -> Vec<serde_json::Value> {
    settings
        .exit_timing_feedback_outbox
        .iter_mut()
        .take(EXIT_TIMING_FEEDBACK_BATCH_SIZE)
        .map(|event| {
            let attempts = event["delivery_attempts"].as_u64().unwrap_or_default() + 1;
            event["delivery_attempts"] = serde_json::json!(attempts);
            event["last_attempt_at_ms"] = serde_json::json!(now_ms);
            event["delivery_status"] = serde_json::json!("delivering");
            event["last_delivery_error"] = serde_json::Value::Null;
            event.clone()
        })
        .collect()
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

    let pre_exit_path = payload["pre_exit_price_path"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let post_exit_path = payload["price_path"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut pre_exit_cap = pre_exit_path
        .len()
        .min(EXIT_TIMING_PRE_EXIT_PATH_MAX_POINTS);
    let mut post_exit_cap = post_exit_path
        .len()
        .min(EXIT_TIMING_POST_EXIT_PATH_MAX_POINTS);
    loop {
        let pre_exit_compact = sample_exit_timing_path(&pre_exit_path, pre_exit_cap);
        let post_exit_compact = sample_exit_timing_path(&post_exit_path, post_exit_cap);
        payload["pre_exit_price_path"] = compact_executable_quote_path(&pre_exit_compact);
        payload["price_path"] = compact_executable_quote_path(&post_exit_compact);
        let compacted = pre_exit_cap < pre_exit_path.len() || post_exit_cap < post_exit_path.len();
        if compacted {
            payload["history_path_compacted"] = serde_json::json!(true);
            payload["pre_exit_path_original_count"] = serde_json::json!(pre_exit_path.len());
            payload["post_exit_path_original_count"] = serde_json::json!(post_exit_path.len());
            let retained_timestamps = pre_exit_compact
                .iter()
                .chain(post_exit_compact.iter())
                .filter_map(|quote| quote["timestamp"].as_u64())
                .collect::<std::collections::BTreeSet<_>>();
            if let Some(observations) =
                payload["counterfactual_exit_fee_attribution"]["quote_observations"].as_array_mut()
            {
                observations.retain(|source| {
                    let timestamp = if source.is_array() {
                        source[0].as_u64()
                    } else {
                        source["timestamp_ms"].as_u64()
                    };
                    timestamp.is_some_and(|timestamp| retained_timestamps.contains(&timestamp))
                });
            }
            payload["pre_exit_price_path_evidence"]["complete"] = serde_json::json!(false);
            payload["pre_exit_price_path_evidence"]["missing_coverage"] =
                serde_json::json!(["transport_path_compacted"]);
            payload["price_path_evidence"]["complete"] = serde_json::json!(false);
            payload["price_path_evidence"]["missing_reason"] =
                serde_json::json!("transport_path_compacted");
        }
        let encoded = serde_json::to_vec(&payload)
            .map_err(|error| format!("could not encode exit-timing feedback: {error}"))?;
        if encoded.len() <= EXIT_TIMING_FEEDBACK_MAX_BYTES {
            return Ok(payload);
        }

        if pre_exit_cap >= post_exit_cap && pre_exit_cap > 8 {
            pre_exit_cap = (pre_exit_cap / 2).max(8);
        } else if post_exit_cap > 8 {
            post_exit_cap = (post_exit_cap / 2).max(8);
        } else {
            return Err(format!(
                "exit-timing feedback remains {} bytes after path compaction",
                encoded.len()
            ));
        }
    }
}

fn compact_executable_quote_path(path: &[serde_json::Value]) -> serde_json::Value {
    let mut source_indexes = std::collections::BTreeMap::<String, usize>::new();
    let mut sources = Vec::<serde_json::Value>::new();
    let mut quotes = Vec::with_capacity(path.len());
    for quote in path {
        let source = serde_json::json!({
            "epoch": quote["epoch"],
            "freshness_contract_version": quote["freshness_contract_version"],
            "freshness_max_age_ms": quote["freshness_max_age_ms"],
            "quote_source_system": quote["quote_source_system"],
            "quote_source_epoch": quote["quote_source_epoch"],
        });
        let key = serde_json::to_string(&source).unwrap_or_default();
        let source_index = *source_indexes.entry(key).or_insert_with(|| {
            let index = sources.len();
            sources.push(source);
            index
        });
        quotes.push(serde_json::json!([
            quote["timestamp"],
            quote["bid"],
            quote["ask"],
            quote["sequence"],
            quote["source_updated_at_ms"],
            quote["source_fresh"],
            source_index,
            quote["quote_source_cursor"],
            quote["quote_source_record_id"],
        ]));
    }
    serde_json::json!({
        "encoding":"executable_quote_path:v1",
        "sources":sources,
        "quotes":quotes,
    })
}

fn sample_exit_timing_path(
    path: &[serde_json::Value],
    maximum_points: usize,
) -> Vec<serde_json::Value> {
    if path.len() <= maximum_points {
        return path.to_vec();
    }
    if maximum_points <= 1 {
        return path.first().cloned().into_iter().collect();
    }
    let last_index = path.len() - 1;
    (0..maximum_points)
        .map(|sample| {
            let index = sample * last_index / (maximum_points - 1);
            path[index].clone()
        })
        .collect()
}

fn apply_exit_timing_feedback_results(
    settings: &mut Settings,
    acknowledged: &BTreeSet<String>,
    failures: &BTreeMap<String, String>,
    acknowledged_at_ms: u64,
) -> bool {
    let created_at_by_id = settings
        .exit_timing_feedback_outbox
        .iter()
        .filter_map(|event| {
            Some((
                event["event_id"].as_str()?.to_owned(),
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
        if acknowledged.contains(&event_id) {
            event["delivery_status"] = serde_json::json!("acknowledged");
            event["acknowledged_at_ms"] = serde_json::json!(acknowledged_at_ms);
            event["last_delivery_error"] = serde_json::Value::Null;
            if let Some(created_at) = created_at_by_id.get(&event_id) {
                event["delivery_age_ms"] =
                    serde_json::json!(acknowledged_at_ms.saturating_sub(*created_at));
            }
        }
    }
    for event in &mut settings.exit_timing_feedback_outbox {
        let Some(event_id) = event["event_id"].as_str() else {
            continue;
        };
        if let Some(error) = failures.get(event_id) {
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
    fn exit_timing_payload_carries_exact_canonical_path_reference() {
        let tracker = serde_json::json!({
            "trade_id":"autotrader:v1:trade:1-42:3",
            "decision_id":"decision-42",
            "canonical_lifecycle_identity":{
                "schema_version":1,
                "trade_id":"autotrader:v1:trade:1-42:3",
                "episode_id":"episode-v1",
                "opportunity_id":"opportunity-v1"
            },
            "canonical_identity_status":"complete",
            "pre_exit_price_path_evidence":{
                "active_path_epoch":"auto-trader-position-path:v1:1000:autotrader:v1:trade:1-42:3",
                "complete":true,
                "status":"complete",
                "sample_count":12,
                "missing_coverage":[]
            }
        });

        let mut payload = serde_json::json!({"event_id":"exit-timing:fixture"});
        attach_post_exit_path_lineage_metadata(&mut payload, &tracker);
        assert_eq!(
            payload["canonical_lifecycle_identity"]["trade_id"],
            tracker["trade_id"]
        );
        assert_eq!(payload["decision_id"], "decision-42");
        assert_eq!(payload["canonical_identity_status"], "complete");
        assert_eq!(
            payload["pre_exit_price_path_evidence"]["active_path_epoch"],
            "auto-trader-position-path:v1:1000:autotrader:v1:trade:1-42:3"
        );
        assert_eq!(payload["pre_exit_price_path_evidence"]["complete"], true);
        assert_eq!(payload["pre_exit_price_path_evidence"]["sample_count"], 12);
        assert!(payload.get("pre_exit_price_path").is_none());
    }

    fn executable_path_sample(timestamp: u64, source_updated_at_ms: u64) -> serde_json::Value {
        serde_json::json!({
            "timestamp": timestamp,
            "bid": 99.9,
            "ask": 100.1,
            "epoch":"active-path-epoch",
            "sequence":timestamp / 1_000,
            "source_updated_at_ms": source_updated_at_ms,
            "source_fresh": true,
            "quote_source_system":"paper_exchange",
            "quote_source_epoch":"pex-epoch",
            "quote_source_cursor":timestamp,
            "quote_source_record_id":format!("quote-{timestamp}"),
            "symbol_freshness": {
                "contract_version": 1,
                "scope": "symbol",
                "state": "fresh",
                "max_age_ms": 500
            }
        })
    }

    fn path_is_complete(path: &[serde_json::Value]) -> bool {
        let usable_sample_count = path
            .iter()
            .filter(|sample| post_exit_sample_has_valid_freshness(sample))
            .count();
        post_exit_path_coverage_complete(
            path,
            "active-path-epoch",
            usable_sample_count,
            true,
            false,
            3_000,
            1_000,
            3_000,
            1_000,
        )
    }

    #[test]
    fn executable_post_exit_path_requires_strict_timestamps_and_valid_freshness() {
        let ordered = vec![
            executable_path_sample(1_000, 900),
            executable_path_sample(2_000, 1_900),
            executable_path_sample(3_000, 2_900),
        ];
        assert!(path_is_complete(&ordered));

        let duplicate = vec![
            executable_path_sample(1_000, 900),
            executable_path_sample(2_000, 1_900),
            executable_path_sample(2_000, 1_950),
        ];
        assert!(!path_is_complete(&duplicate));

        let reversed = vec![
            executable_path_sample(1_000, 900),
            executable_path_sample(3_000, 2_900),
            executable_path_sample(2_000, 1_900),
        ];
        assert!(!path_is_complete(&reversed));

        let mut stale = ordered.clone();
        stale[1]["source_updated_at_ms"] = serde_json::json!(1_000);
        assert!(!path_is_complete(&stale));

        let mut invalid_freshness = ordered;
        invalid_freshness[1]["symbol_freshness"]["state"] = serde_json::json!("stale");
        assert!(!path_is_complete(&invalid_freshness));
    }

    #[test]
    fn post_exit_completion_requires_one_source_and_contiguous_identified_quotes() {
        let ordered = vec![
            executable_path_sample(1_000, 1_000),
            executable_path_sample(2_000, 2_000),
            executable_path_sample(3_000, 3_000),
        ];
        assert!(path_is_complete(&ordered));

        // The coverage predicate must independently reject missing provenance,
        // even if a caller supplies an incorrect usable-sample count.
        let mut missing_identity = ordered.clone();
        missing_identity[1]["quote_source_cursor"] = serde_json::Value::Null;
        assert!(!post_exit_path_coverage_complete(
            &missing_identity,
            "active-path-epoch",
            missing_identity.len(),
            true,
            false,
            3_000,
            1_000,
            3_000,
            1_000,
        ));

        let mut changed_source_epoch = ordered.clone();
        changed_source_epoch[2]["quote_source_epoch"] = serde_json::json!("restarted-epoch");
        assert!(!path_is_complete(&changed_source_epoch));

        let mut changed_path_epoch = ordered.clone();
        for sample in &mut changed_path_epoch {
            sample["epoch"] = serde_json::json!("other-path-epoch");
        }
        assert!(!path_is_complete(&changed_path_epoch));

        let mut missing_path_epoch = ordered.clone();
        missing_path_epoch[1]["epoch"] = serde_json::Value::Null;
        assert!(!path_is_complete(&missing_path_epoch));

        let mut discontinuous_sequence = ordered.clone();
        discontinuous_sequence[2]["sequence"] = serde_json::json!(9);
        assert!(!path_is_complete(&discontinuous_sequence));

        let mut repeated_cursor = ordered;
        repeated_cursor[2]["quote_source_cursor"] =
            repeated_cursor[1]["quote_source_cursor"].clone();
        assert!(!path_is_complete(&repeated_cursor));
    }

    #[test]
    fn post_exit_capture_covers_the_configured_sixty_minute_horizon() {
        let exit_timestamp_ms = 10_000_u64;
        let expected_last_at_ms = exit_timestamp_ms + POST_EXIT_OBSERVATION_HORIZON_MS;
        // The first source event must be strictly after exit; the final event
        // reaches the configured observation horizon using the 60s cadence.
        let path = (1..=60)
            .map(|minute| {
                let timestamp = exit_timestamp_ms + minute * POST_EXIT_SAMPLE_INTERVAL_MS;
                let mut sample = executable_path_sample(timestamp, timestamp);
                sample["sequence"] = serde_json::json!(minute + 1);
                sample["quote_source_cursor"] = serde_json::json!(minute + 1);
                sample
            })
            .collect::<Vec<_>>();
        let usable_sample_count = path
            .iter()
            .filter(|sample| post_exit_sample_has_valid_freshness(sample))
            .count();
        assert_eq!(path.len(), 60);
        assert_eq!(path.last().unwrap()["timestamp"], expected_last_at_ms);
        assert!(post_exit_path_coverage_complete(
            &path,
            "active-path-epoch",
            usable_sample_count,
            true,
            false,
            expected_last_at_ms,
            exit_timestamp_ms,
            expected_last_at_ms,
            POST_EXIT_SAMPLE_INTERVAL_MS * 2,
        ));

        let gapped_path = path
            .iter()
            .enumerate()
            .filter(|(index, _)| !(29..=30).contains(index))
            .map(|(_, sample)| sample.clone())
            .collect::<Vec<_>>();
        let gapped_usable_count = gapped_path
            .iter()
            .filter(|sample| post_exit_sample_has_valid_freshness(sample))
            .count();
        assert!(!post_exit_path_coverage_complete(
            &gapped_path,
            "active-path-epoch",
            gapped_usable_count,
            false,
            false,
            expected_last_at_ms,
            exit_timestamp_ms,
            expected_last_at_ms,
            POST_EXIT_SAMPLE_INTERVAL_MS * 2,
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn production_post_exit_worker_persists_the_exact_sixty_minute_path() {
        use rsocket_rust::prelude::*;
        use rsocket_rust_transport_websocket::WebsocketServerTransport;

        struct ControlledPaperMarkResponder {
            now_ms: Arc<AtomicU64>,
            next_cursor: Arc<AtomicU64>,
        }

        #[rsocket_rust::async_trait]
        impl RSocket for ControlledPaperMarkResponder {
            async fn metadata_push(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> anyhow::Result<()> {
                bail!("unsupported")
            }

            async fn request_response(&self, request: Payload) -> anyhow::Result<Option<Payload>> {
                let request: crate::service_rpc::RpcRequest = serde_json::from_slice(
                    request.data().context("request data missing")?.as_ref(),
                )?;
                let response = if request.path.starts_with("/internal/market-mark?") {
                    let timestamp = self.now_ms.load(Ordering::Acquire);
                    let cursor = self.next_cursor.fetch_add(1, Ordering::AcqRel) + 1;
                    serde_json::json!({
                        "status": 200,
                        "body": {
                            "symbol": "BTC-USDT",
                            "bid": 100.0,
                            "ask": 100.02,
                            "mid": 100.01,
                            "updated_at_ms": timestamp,
                            "source_system": "paper_exchange.market_data_cache",
                            "source_epoch": "paper-test-epoch-60m",
                            "source_cursor": cursor,
                            "source_record_id": format!("paper-test-book-{cursor}"),
                            "symbol_freshness": {
                                "contract_version": 1,
                                "scope": "symbol",
                                "state": "fresh",
                                "max_age_ms": 5_000,
                                "timestamp_field": "updated_at_ms"
                            }
                        }
                    })
                } else {
                    serde_json::json!({
                        "status": 404,
                        "body": {"error": "fee schedule is unavailable in this path-only fixture"}
                    })
                };
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response)?)
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<anyhow::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                requests: Flux<anyhow::Result<Payload>>,
            ) -> Flux<anyhow::Result<Payload>> {
                requests
            }
        }

        struct RestorePaperExchangeEndpoint(Option<std::ffi::OsString>);
        impl Drop for RestorePaperExchangeEndpoint {
            fn drop(&mut self) {
                unsafe {
                    match self.0.take() {
                        Some(value) => std::env::set_var("PAPER_EXCHANGE_RSOCKET_URL", value),
                        None => std::env::remove_var("PAPER_EXCHANGE_RSOCKET_URL"),
                    }
                }
            }
        }

        struct AbortServer(Option<tokio::task::JoinHandle<()>>);
        impl AbortServer {
            async fn abort_and_wait(mut self) {
                if let Some(task) = self.0.take() {
                    task.abort();
                    let _ = task.await;
                }
            }
        }
        impl Drop for AbortServer {
            fn drop(&mut self) {
                if let Some(task) = self.0.as_ref() {
                    task.abort();
                }
            }
        }

        let _environment = service_endpoint_environment_lock();
        crate::service_rpc::clear_rpc_client_pool_for_tests();
        let previous_endpoint = std::env::var_os("PAPER_EXCHANGE_RSOCKET_URL");
        let _restore_endpoint = RestorePaperExchangeEndpoint(previous_endpoint);

        let now_ms = Arc::new(AtomicU64::new(1_700_000_060_000));
        let next_cursor = Arc::new(AtomicU64::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let responder = ControlledPaperMarkResponder {
            now_ms: Arc::clone(&now_ms),
            next_cursor,
        };
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(ControlledPaperMarkResponder {
                    now_ms: Arc::clone(&responder.now_ms),
                    next_cursor: Arc::clone(&responder.next_cursor),
                }))
            }))
            .serve();
        let server = AbortServer(Some(tokio::spawn(async move {
            server
                .await
                .expect("controlled Paper Exchange mark boundary is available");
        })));
        let endpoint = format!("ws://{address}");
        unsafe {
            std::env::set_var("PAPER_EXCHANGE_RSOCKET_URL", endpoint);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;

        let exit_timestamp_ms = 1_700_000_000_000_u64;
        let trade_id = "paper-test-trade-60m";
        let event_id = format!("exit-timing:{trade_id}");
        let path_epoch = "auto-trader-position-path:v1:test:paper-test-trade-60m";
        let observe_at_ms = exit_timestamp_ms + POST_EXIT_OBSERVATION_HORIZON_MS;
        let mut state = super::strategy_cleanup_integration_tests::test_state(Settings::default());
        let settings_path = std::env::temp_dir().join(format!(
            "auto-trader-post-exit-60m-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        state.settings_path = settings_path.clone();
        state.dated_carry_path = settings_path.clone();
        {
            let mut settings = state.settings.lock().await;
            settings.post_exit_observations.push(serde_json::json!({
                "event_id":event_id,
                "trade_id":trade_id,
                "decision_id":"paper-test-decision-60m",
                "canonical_lifecycle_identity":{
                    "schema_version":1,
                    "opportunity_id":"paper-test-opportunity-60m",
                    "episode_id":"paper-test-episode-60m",
                    "trade_id":trade_id
                },
                "canonical_identity_status":"complete",
                "symbol":"BTC-USDT",
                "strategy":"live-momentum",
                "reason":"trailing-stop",
                "side":"sell",
                "direction":1.0,
                "exit_price":100.0,
                "exit_return_percent":0.0,
                "exit_fees":0.01,
                "exit_filled_quantity":1.0,
                "effective_stop_loss_percent":0.5,
                "effective_take_profit_percent":0.8,
                "pre_exit_price_path":[executable_path_sample(exit_timestamp_ms, exit_timestamp_ms)],
                "pre_exit_price_path_evidence":{
                    "schema_version":1,
                    "active_path_epoch":path_epoch,
                    "total_sample_count":1,
                    "complete":true,
                    "identity_complete":true
                },
                "counterfactual_exit_fee_attribution":null,
                "exit_fill_evidence":{"fills":[]},
                "realized_r_evidence":{"status":"complete"},
                "independent_reconciliation":{"status":"reconciled"},
                "exit_timestamp_ms":exit_timestamp_ms,
                "observe_at_ms":observe_at_ms,
                "next_sample_at_ms":exit_timestamp_ms + POST_EXIT_SAMPLE_INTERVAL_MS,
                "price_path":[],
                "entry_context":{
                    "quantity":1.0,
                    "average_price":100.0,
                    "fees":0.01,
                    "entry_fill_links":[]
                },
                "strategy_decision":{}
            }));
        }

        for minute in 1..=60_u64 {
            let timestamp = exit_timestamp_ms + minute * POST_EXIT_SAMPLE_INTERVAL_MS;
            now_ms.store(timestamp, Ordering::Release);
            collect_due_post_exit_observations_with_clock(&state, || {
                now_ms.load(Ordering::Acquire)
            })
            .await
            .expect("production post-exit worker accepts each fresh controlled Paper mark");
            if minute < 60 {
                let settings = state.settings.lock().await;
                let tracker = settings
                    .post_exit_observations
                    .iter()
                    .find(|observation| observation["event_id"] == event_id)
                    .expect("tracker remains pending until the 60-minute boundary");
                assert_eq!(
                    tracker["price_path"].as_array().unwrap().len(),
                    minute as usize
                );
                assert_eq!(tracker["observe_at_ms"], observe_at_ms);
            }
        }

        let settings = state.settings.lock().await.clone();
        assert!(
            settings
                .post_exit_observations
                .iter()
                .all(|observation| observation["event_id"] != event_id),
            "the production worker completes and retires the 60-minute tracker"
        );
        let completed = settings
            .post_exit_adaptation_history
            .iter()
            .find(|observation| observation["event_id"] == event_id)
            .expect("the terminal sample creates one complete exit-timing observation");
        assert_eq!(completed["trade_id"], trade_id);
        assert_eq!(
            completed["canonical_lifecycle_identity"]["trade_id"],
            trade_id
        );
        assert_eq!(completed["horizon_ms"], POST_EXIT_OBSERVATION_HORIZON_MS);
        assert_eq!(completed["price_path_evidence"]["complete"], true);
        let completed_path = completed["price_path"].as_array().unwrap();
        assert_eq!(completed_path.len(), 60);
        assert_eq!(
            completed_path.first().unwrap()["timestamp"],
            exit_timestamp_ms + POST_EXIT_SAMPLE_INTERVAL_MS
        );
        assert_eq!(
            completed_path.last().unwrap()["timestamp"],
            observe_at_ms,
            "the final source sample lands exactly on the configured horizon"
        );
        assert_eq!(
            completed["price_path_evidence"]["maximum_allowed_gap_ms"],
            120_000
        );
        assert!(
            settings
                .exit_timing_feedback_outbox
                .iter()
                .any(|event| event["event_id"] == event_id)
        );

        persist_durable_settings_snapshot(&settings_path, &settings)
            .expect("the full controlled 60-minute path persists in the existing snapshot");
        let restored = read_settings_database(&settings_path)
            .unwrap()
            .expect("the full 60-minute post-exit observation restores from SQLite");
        let restored_observation = restored
            .post_exit_adaptation_history
            .iter()
            .find(|observation| observation["event_id"] == event_id)
            .expect("restart retains the canonical observation");
        assert_eq!(restored_observation["trade_id"], trade_id);
        assert_eq!(
            restored_observation["canonical_lifecycle_identity"]["trade_id"],
            trade_id
        );
        assert_eq!(
            restored_observation["price_path_evidence"]["complete"],
            true
        );
        assert_eq!(
            restored_observation["price_path"].as_array().unwrap().len(),
            60
        );
        assert_eq!(
            restored_observation["price_path"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["timestamp"],
            observe_at_ms
        );

        let gap_path = completed_path
            .iter()
            .enumerate()
            .filter(|(index, _)| !(29..=30).contains(index))
            .map(|(_, sample)| sample.clone())
            .collect::<Vec<_>>();
        let gap_usable_samples = gap_path
            .iter()
            .filter(|sample| post_exit_sample_has_valid_freshness(sample))
            .count();
        assert!(!post_exit_path_coverage_complete(
            &gap_path,
            path_epoch,
            gap_usable_samples,
            true,
            false,
            observe_at_ms,
            exit_timestamp_ms,
            observe_at_ms,
            POST_EXIT_SAMPLE_INTERVAL_MS * 2,
        ));

        server.abort_and_wait().await;
        crate::service_rpc::clear_rpc_client_pool_for_tests();
        let _ = std::fs::remove_file(&settings_path);
        let _ = std::fs::remove_file(settings_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(settings_path.with_extension("sqlite-shm"));
    }

    #[test]
    fn a_pre_exit_or_equal_timestamp_quote_is_not_post_exit_evidence() {
        assert!(!is_post_exit_source_quote(2_000, None));
        assert!(!is_post_exit_source_quote(2_000, Some(1_999)));
        assert!(!is_post_exit_source_quote(2_000, Some(2_000)));
        assert!(is_post_exit_source_quote(2_000, Some(2_001)));
    }

    #[test]
    fn post_exit_restart_gap_remains_incomplete_even_if_samples_cover_the_horizon() {
        let ordered = vec![
            executable_path_sample(1_000, 1_000),
            executable_path_sample(2_000, 2_000),
            executable_path_sample(3_000, 3_000),
        ];
        let usable_sample_count = ordered
            .iter()
            .filter(|sample| post_exit_sample_has_valid_freshness(sample))
            .count();
        assert!(!post_exit_path_coverage_complete(
            &ordered,
            "active-path-epoch",
            usable_sample_count,
            true,
            true,
            3_000,
            1_000,
            3_000,
            1_000,
        ));
    }

    #[test]
    fn deferred_observation_records_reason_and_next_retry_time() {
        let mut settings = Settings::default();
        settings.post_exit_observations = vec![serde_json::json!({"event_id": "event-a"})];

        record_post_exit_collection_status(&mut settings, "event-a", 10_000, "stale_market_mark");

        let observation = &settings.post_exit_observations[0];
        assert_eq!(observation["last_collection_attempt_at_ms"], 10_000);
        assert_eq!(observation["last_collection_status"], "stale_market_mark");
        assert_eq!(
            observation["next_sample_at_ms"],
            10_000 + POST_EXIT_SAMPLE_INTERVAL_MS
        );
    }

    #[test]
    fn oversized_exit_timing_feedback_is_compacted_below_learning_limit() {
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
        assert_eq!(payload["pre_exit_path_original_count"], 2_618);
        assert_eq!(payload["history_path_compacted"], true);
        assert_eq!(
            payload["pre_exit_price_path"]["quotes"][0][0],
            event["pre_exit_price_path"][0]["timestamp"]
        );
        assert_eq!(
            payload["pre_exit_price_path"]["quotes"][payload["pre_exit_price_path"]["quotes"]
                .as_array()
                .unwrap()
                .len()
                - 1][0],
            event["pre_exit_price_path"][2_617]["timestamp"]
        );
        assert_eq!(payload["pre_exit_price_path_evidence"]["complete"], false);
        assert_eq!(payload["price_path_evidence"]["complete"], false);
        assert!(payload.get("delivery_attempts").is_none());
    }

    #[test]
    fn compact_feedback_preserves_learning_profile_and_durable_path_identity() {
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
        assert_eq!(
            payload["pre_exit_price_path_evidence"]["active_path_epoch"],
            "path-epoch-7"
        );
        assert_eq!(payload["pre_exit_price_path_evidence"]["complete"], true);
        assert_eq!(payload["price_path_evidence"]["complete"], true);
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

        let failures = BTreeMap::from([("event-a".to_owned(), "Learning rejected event".into())]);
        apply_exit_timing_feedback_results(&mut settings, &BTreeSet::new(), &failures, 2_100);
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
            &BTreeSet::from(["event-a".to_owned()]),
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
        assert_eq!(settings.exit_timing_history_backfill_version, 1);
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
        let acknowledged = BTreeSet::from(["accepted-a".to_owned(), "accepted-c".to_owned()]);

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
}
