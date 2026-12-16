async fn apply_protection_order_failure_reasons(
    state: &AutoTraderState,
    orders: &mut [TraderOrder],
    fallback_open_symbols: &[String],
) {
    if !orders.iter().any(|order| {
        order.failure_reason.is_none()
            && order.purpose.to_lowercase().contains("stop")
            && order.status == "unfilled"
    }) {
        return;
    }
    let ledger_open_symbols = state
        .position_management_get("/positions?source=auto")
        .await
        .ok()
        .and_then(|body| {
            body["positions"].as_array().map(|positions| {
                positions
                    .iter()
                    .filter(|position| {
                        position["quantity"]
                            .as_f64()
                            .is_some_and(|quantity| quantity.abs() > 1e-12)
                    })
                    .filter_map(|position| position["symbol"].as_str().map(str::to_owned))
                    .collect::<BTreeSet<_>>()
            })
        })
        .unwrap_or_else(|| fallback_open_symbols.iter().cloned().collect());

    for order in orders.iter_mut().filter(|order| {
        order.failure_reason.is_none()
            && order.purpose.to_lowercase().contains("stop")
            && order.status == "unfilled"
    }) {
        order.failure_reason = Some(if ledger_open_symbols.contains(&order.symbol) {
            "Stop triggered, but the position manager reported no fill.".into()
        } else {
            "Stop triggered after the position was closed; no open quantity remained to reduce."
                .into()
        });
    }
}

const ACTIVITY_SNAPSHOT_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const ACTIVITY_SNAPSHOT_REFRESH_TIMEOUT: Duration = Duration::from_secs(10);
const ACTIVITY_SNAPSHOT_STALE_AFTER_MS: u64 = 15_000;

#[derive(Serialize)]
struct ActivitySnapshotMetadata {
    snapshot_state: &'static str,
    snapshot_generated_at_ms: u64,
    snapshot_age_ms: Option<u64>,
    snapshot_last_attempt_at_ms: u64,
    snapshot_last_failure_at_ms: u64,
    snapshot_failure_count: u64,
    snapshot_last_error: Option<String>,
    price_path_sampler_last_attempt_at_ms: u64,
    price_path_sampler_last_success_at_ms: u64,
    price_path_sampler_last_failure_at_ms: u64,
    price_path_sampler_failure_count: u64,
    price_path_sampler_last_error: Option<String>,
}

fn cached_activity_response_body(
    cached: axum::body::Bytes,
    metadata: ActivitySnapshotMetadata,
) -> Result<axum::body::Body, String> {
    if cached.last() != Some(&b'}') {
        return Err("cached AutoTrader activity snapshot is not a JSON object".into());
    }
    let metadata = serde_json::to_vec(&metadata)
        .map_err(|error| format!("activity snapshot metadata serialization failed: {error}"))?;
    if metadata.len() < 2 || metadata.first() != Some(&b'{') || metadata.last() != Some(&b'}') {
        return Err("activity snapshot metadata did not serialize as a JSON object".into());
    }
    let metadata = axum::body::Bytes::from(metadata);
    let chunks = futures_util::stream::iter([
        Ok::<_, std::convert::Infallible>(cached.slice(..cached.len() - 1)),
        Ok(axum::body::Bytes::from_static(b",")),
        Ok(metadata.slice(1..metadata.len() - 1)),
        Ok(axum::body::Bytes::from_static(b"}")),
    ]);
    Ok(axum::body::Body::from_stream(chunks))
}

fn activity_snapshot_freshness_state(generated_at_ms: u64, now_ms: u64) -> &'static str {
    if generated_at_ms == 0 || generated_at_ms > now_ms {
        "unknown"
    } else if now_ms - generated_at_ms > ACTIVITY_SNAPSHOT_STALE_AFTER_MS {
        "stale"
    } else {
        "fresh"
    }
}

async fn record_activity_snapshot_failure(state: &AutoTraderState, error: String) {
    let now_ms = current_time_ms();
    state
        .activity_snapshot_last_failure_at_ms
        .store(now_ms, Ordering::Release);
    state
        .activity_snapshot_failure_count
        .fetch_add(1, Ordering::Relaxed);
    *state.activity_snapshot_last_error.lock().await = Some(error);
}

fn start_activity_snapshot_worker(state: &AutoTraderState) {
    let worker_state = state.clone();
    tokio::spawn(async move {
        let mut ticker = interval(ACTIVITY_SNAPSHOT_REFRESH_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let started = Instant::now();
            worker_state
                .activity_snapshot_last_attempt_at_ms
                .store(current_time_ms(), Ordering::Release);
            let activity = match tokio::time::timeout(
                ACTIVITY_SNAPSHOT_REFRESH_TIMEOUT,
                build_activity_response(&worker_state),
            )
            .await
            {
                Ok(Ok(activity)) => activity,
                Ok(Err(error)) => {
                    record_activity_snapshot_failure(&worker_state, error.clone()).await;
                    crate::service_log!(
                        "WARN",
                        "AutoTrader background activity snapshot refresh failed: {error}"
                    );
                    continue;
                }
                Err(_) => {
                    let error = format!(
                        "activity snapshot refresh timed out after {} ms",
                        ACTIVITY_SNAPSHOT_REFRESH_TIMEOUT.as_millis()
                    );
                    record_activity_snapshot_failure(&worker_state, error.clone()).await;
                    crate::service_log!("WARN", "AutoTrader background {error}");
                    continue;
                }
            };
            let serialized = match serde_json::to_vec(&activity) {
                Ok(serialized) => serialized,
                Err(error) => {
                    record_activity_snapshot_failure(
                        &worker_state,
                        format!("activity snapshot serialization failed: {error}"),
                    )
                    .await;
                    crate::service_log!(
                        "ERROR",
                        "AutoTrader activity snapshot serialization failed: {error}"
                    );
                    continue;
                }
            };
            *worker_state.activity_snapshot.lock().await =
                Some(axum::body::Bytes::from(serialized));
            worker_state
                .activity_snapshot_generated_at_ms
                .store(current_time_ms(), Ordering::Release);
            *worker_state.activity_snapshot_last_error.lock().await = None;
            let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
            if elapsed_ms >= 500.0 {
                crate::service_log!(
                    "WARN",
                    "AutoTrader background activity snapshot refresh completed in {:.1} ms",
                    elapsed_ms,
                );
            }
        }
    });
}

async fn get_activity(State(state): State<AutoTraderState>) -> axum::response::Response {
    let cached = state.activity_snapshot.lock().await.clone();
    let Some(cached) = cached else {
        let error = state.activity_snapshot_last_error.lock().await.clone();
        let mut response = axum::response::Response::new(axum::body::Body::from(
            serde_json::to_vec(&serde_json::json!({
                "snapshot_state": "warming",
                "snapshot_generated_at_ms": null,
                "snapshot_last_attempt_at_ms": state.activity_snapshot_last_attempt_at_ms.load(Ordering::Acquire),
                "snapshot_last_failure_at_ms": state.activity_snapshot_last_failure_at_ms.load(Ordering::Acquire),
                "snapshot_failure_count": state.activity_snapshot_failure_count.load(Ordering::Relaxed),
                "snapshot_last_error": error,
                "price_path_sampler_last_attempt_at_ms": state.price_path_sampler_last_attempt_at_ms.load(Ordering::Acquire),
                "price_path_sampler_last_success_at_ms": state.price_path_sampler_last_success_at_ms.load(Ordering::Acquire),
                "price_path_sampler_last_failure_at_ms": state.price_path_sampler_last_failure_at_ms.load(Ordering::Acquire),
                "price_path_sampler_failure_count": state.price_path_sampler_failure_count.load(Ordering::Relaxed),
                "price_path_sampler_last_error": state.price_path_sampler_last_error.lock().await.clone(),
            }))
            .unwrap_or_default(),
        ));
        *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
        response.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/json"),
        );
        return response;
    };
    let generated_at_ms = state
        .activity_snapshot_generated_at_ms
        .load(Ordering::Acquire);
    let now_ms = current_time_ms();
    let last_error = state.activity_snapshot_last_error.lock().await.clone();
    let snapshot_state = activity_snapshot_freshness_state(generated_at_ms, now_ms);
    let metadata = ActivitySnapshotMetadata {
        snapshot_state,
        snapshot_generated_at_ms: generated_at_ms,
        snapshot_age_ms: now_ms.checked_sub(generated_at_ms),
        snapshot_last_attempt_at_ms: state
            .activity_snapshot_last_attempt_at_ms
            .load(Ordering::Acquire),
        snapshot_last_failure_at_ms: state
            .activity_snapshot_last_failure_at_ms
            .load(Ordering::Acquire),
        snapshot_failure_count: state
            .activity_snapshot_failure_count
            .load(Ordering::Relaxed),
        snapshot_last_error: last_error,
        price_path_sampler_last_attempt_at_ms: state
            .price_path_sampler_last_attempt_at_ms
            .load(Ordering::Acquire),
        price_path_sampler_last_success_at_ms: state
            .price_path_sampler_last_success_at_ms
            .load(Ordering::Acquire),
        price_path_sampler_last_failure_at_ms: state
            .price_path_sampler_last_failure_at_ms
            .load(Ordering::Acquire),
        price_path_sampler_failure_count: state
            .price_path_sampler_failure_count
            .load(Ordering::Relaxed),
        price_path_sampler_last_error: state.price_path_sampler_last_error.lock().await.clone(),
    };
    let body = match cached_activity_response_body(cached, metadata) {
        Ok(body) => body,
        Err(error) => {
            let mut response = axum::response::Response::new(axum::body::Body::from(error));
            *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
            return response;
        }
    };
    let mut response = axum::response::Response::new(body);
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    response
}

fn matching_activity_protective_barrier(
    position: &OpenStrategyPosition,
    barriers: &[serde_json::Value],
) -> Option<serde_json::Value> {
    let profile_id = position.exit_profile_id.as_deref();
    let profile_version = position.exit_profile_version;
    let trade_id = position
        .lifecycle
        .as_ref()
        .and_then(|identity| identity["trade_id"].as_str());
    let barrier = barriers.iter().find(|barrier| {
        let id_matches = barrier["id"].as_str().is_some_and(|id| {
            position
                .protective_barrier_ids
                .iter()
                .any(|expected| expected == id)
        }) || trade_id
            .is_some_and(|trade_id| barrier["lifecycle"]["trade_id"].as_str() == Some(trade_id));
        let market_matches = barrier["symbol"].as_str() == Some(position.symbol.as_str());
        let barrier_profile_id = barrier["lifecycle"]["profile_id"]
            .as_str()
            .or_else(|| barrier["trigger_adjustments"].as_array()?.last()?["profile_id"].as_str());
        let barrier_profile_version =
            barrier["lifecycle"]["profile_version"]
                .as_u64()
                .or_else(|| {
                    barrier["trigger_adjustments"].as_array()?.last()?["profile_version"].as_u64()
                });
        let profile_matches = match (profile_id, profile_version) {
            (Some(id), Some(version)) => {
                barrier_profile_id == Some(id) && barrier_profile_version == Some(version)
            }
            (None, None) => barrier_profile_id.is_none() && barrier_profile_version.is_none(),
            _ => false,
        };
        id_matches && market_matches && profile_matches
    })?;
    let adjustments = barrier["trigger_adjustments"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Some(serde_json::json!({
        "id": barrier["id"],
        "status": barrier["status"],
        "profile_id": barrier["lifecycle"]["profile_id"].as_str().or_else(|| barrier["trigger_adjustments"].as_array().and_then(|rows| rows.last()).and_then(|row| row["profile_id"].as_str())),
        "profile_version": barrier["lifecycle"]["profile_version"].as_u64().or_else(|| barrier["trigger_adjustments"].as_array().and_then(|rows| rows.last()).and_then(|row| row["profile_version"].as_u64())),
        "trigger_price": barrier["trigger_price"],
        "trigger_adjustments": adjustments,
    }))
}

fn activity_barrier_rows(response: &serde_json::Value) -> Option<&[serde_json::Value]> {
    response
        .as_array()
        .or_else(|| response["barriers"].as_array())
        .map(Vec::as_slice)
}

async fn attach_activity_protective_barriers(
    state: &AutoTraderState,
    positions: &mut [OpenStrategyPosition],
) {
    let Ok(response) = state.position_management_get("/positions/barriers").await else {
        return;
    };
    let Some(barriers) = activity_barrier_rows(&response) else {
        return;
    };
    for position in positions {
        position.protective_barrier = matching_activity_protective_barrier(position, barriers);
    }
}

fn durable_path_progress_summary(
    mut page: serde_json::Value,
    canonical_trade_id: &str,
    storage_trade_id: &str,
    classification: &str,
) -> serde_json::Value {
    if let Some(object) = page.as_object_mut() {
        object.remove("samples");
        object.remove("next_timestamp_ms");
        object.remove("next_cursor");
        object.remove("has_more");
    }
    page["trade_id"] = serde_json::json!(canonical_trade_id);
    page["storage_trade_id"] = serde_json::json!(storage_trade_id);
    page["storage_identity_status"] =
        serde_json::json!(if canonical_trade_id == storage_trade_id {
            "canonical"
        } else {
            "exact_entry_decision_alias"
        });
    page["acquisition_classification"] = serde_json::json!(classification);
    page["acquisition_classification_basis"] =
        serde_json::json!("durable_sqlite_path_and_current_open_position");
    page["durable_read_at_ms"] = serde_json::json!(current_time_ms());
    page
}

fn exact_decision_alias_for_activity_path<'a>(
    position: &'a OpenStrategyPosition,
    lifecycle_match_count: usize,
) -> Option<&'a str> {
    if lifecycle_match_count != 1 {
        return None;
    }
    let canonical_trade_id = position
        .lifecycle
        .as_ref()
        .and_then(|lifecycle| lifecycle["trade_id"].as_str())
        .filter(|trade_id| !trade_id.trim().is_empty())?;
    position
        .decision_id
        .as_deref()
        .filter(|decision_id| !decision_id.trim().is_empty() && *decision_id != canonical_trade_id)
}

async fn attach_durable_trade_path_progress(
    state: &AutoTraderState,
    positions: &mut [OpenStrategyPosition],
) {
    let database_path = settings_database_path(&state.settings_path);
    let mut lifecycle_counts = BTreeMap::<String, usize>::new();
    for position in positions.iter() {
        if let Some(trade_id) = position
            .lifecycle
            .as_ref()
            .and_then(|lifecycle| lifecycle["trade_id"].as_str())
            .filter(|trade_id| !trade_id.trim().is_empty())
        {
            *lifecycle_counts.entry(trade_id.to_owned()).or_default() += 1;
        }
    }
    let mut tasks = JoinSet::new();
    for (index, position) in positions.iter_mut().enumerate() {
        let trade_id = position
            .lifecycle
            .as_ref()
            .and_then(|lifecycle| lifecycle["trade_id"].as_str())
            .filter(|trade_id| !trade_id.trim().is_empty());
        let Some(trade_id) = trade_id.map(str::to_owned) else {
            position.price_path_evidence = Some(serde_json::json!({
                "coverage_status": "unavailable",
                "history_complete": false,
                "acquisition_classification": "unavailable",
                "missing_reasons": ["stable_trade_id_unavailable"]
            }));
            continue;
        };
        let decision_id = exact_decision_alias_for_activity_path(
            position,
            lifecycle_counts.get(&trade_id).copied().unwrap_or_default(),
        )
        .map(str::to_owned);
        position.price_path_evidence = Some(serde_json::json!({
            "coverage_status": "unavailable",
            "history_complete": false,
            "acquisition_classification": "ongoing_live_acquisition",
            "missing_reasons": ["durable_path_progress_read_pending"]
        }));
        let path = database_path.clone();
        tasks.spawn(async move {
            let canonical_trade_id = trade_id.clone();
            let page = tokio::task::spawn_blocking(move || {
                read_trade_price_path_progress_for_lifecycle(
                    &path,
                    &canonical_trade_id,
                    decision_id.as_deref(),
                )
            })
            .await;
            (index, trade_id, page)
        });
    }
    while let Some(result) = tasks.join_next().await {
        let Ok((index, trade_id, page)) = result else {
            continue;
        };
        let summary = match page {
            Ok(Ok((page, storage_trade_id))) => durable_path_progress_summary(
                page,
                &trade_id,
                &storage_trade_id,
                "ongoing_live_acquisition",
            ),
            Ok(Err((_, error))) => serde_json::json!({
                "schema_version": 1,
                "trade_id": trade_id,
                "coverage_status": "unavailable",
                "history_complete": false,
                "acquisition_classification": "ongoing_live_acquisition",
                "missing_reasons": [format!("durable_path_read_failed:{error}")]
            }),
            Err(error) => serde_json::json!({
                "schema_version": 1,
                "trade_id": trade_id,
                "coverage_status": "unavailable",
                "history_complete": false,
                "acquisition_classification": "ongoing_live_acquisition",
                "missing_reasons": [format!("durable_path_query_failed:{error}")]
            }),
        };
        if let Some(position) = positions.get_mut(index) {
            position.price_path_evidence = Some(summary);
        }
    }
}

async fn build_activity_response(state: &AutoTraderState) -> Result<ActivityResponse, String> {
    let today_start = utc_day_start_ms();
    let (position_snapshot, pending_post_exit_counts, extended_observations) = {
        let settings = state.settings.lock().await;
        let pending = settings
            .post_exit_observations
            .iter()
            .filter_map(|observation| {
                let trade_id = observation["trade_id"].as_str()?;
                Some((
                    trade_id.to_owned(),
                    observation["price_path"]
                        .as_array()
                        .map_or(0, |path| path.len() as u64),
                ))
            })
            .collect::<BTreeMap<_, _>>();
        let mut extended = settings
            .post_exit_adaptation_history
            .iter()
            .filter_map(|observation| {
                Some((
                    observation["trade_id"].as_str()?.to_owned(),
                    observation.clone(),
                ))
            })
            .collect::<BTreeMap<_, _>>();
        for observation in &settings.post_exit_observations {
            let Some(trade_id) = observation["trade_id"].as_str() else {
                continue;
            };
            let mut live = observation.clone();
            let elapsed = current_time_ms().saturating_sub(
                observation["exit_timestamp_ms"]
                    .as_u64()
                    .unwrap_or_default(),
            );
            let horizon = observation["target_horizon_ms"]
                .as_u64()
                .unwrap_or_else(|| {
                    observation["observe_at_ms"]
                        .as_u64()
                        .unwrap_or_default()
                        .saturating_sub(
                            observation["exit_timestamp_ms"]
                                .as_u64()
                                .unwrap_or_default(),
                        )
                });
            live["elapsed_observation_ms"] = serde_json::json!(elapsed);
            live["target_horizon_ms"] = serde_json::json!(horizon);
            live["collection_progress_percent"] = serde_json::json!(if horizon > 0 {
                (elapsed as f64 / horizon as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            });
            live["collection_status"] = serde_json::json!(
                if observation["path_restart_interrupted"].as_bool() == Some(true) {
                    "interrupted"
                } else if observation["path_resource_limit_exceeded"].as_bool() == Some(true) {
                    "interrupted"
                } else if observation["price_path"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
                {
                    "pending"
                } else {
                    "collecting"
                }
            );
            let mut live_missing_reasons = Vec::new();
            if observation["missed_checkpoint_offsets_ms"]
                .as_array()
                .is_some_and(|offsets| !offsets.is_empty())
            {
                live_missing_reasons
                    .push(serde_json::json!("required_immediate_checkpoint_missed"));
            }
            if observation["path_restart_interrupted"].as_bool() == Some(true) {
                live_missing_reasons.push(serde_json::json!("process_restart_interrupted"));
            }
            if observation["path_resource_limit_exceeded"].as_bool() == Some(true) {
                live_missing_reasons.push(serde_json::json!(
                    observation["last_collection_status"]
                        .as_str()
                        .unwrap_or("post_exit_path_resource_limit_exceeded")
                ));
            }
            if let Some(collection_status) = observation["last_collection_status"].as_str()
                && !matches!(collection_status, "sampled" | "completion_pending_durable")
            {
                live_missing_reasons.push(serde_json::json!(collection_status));
            }
            live["price_path_evidence"] = serde_json::json!({
                "missing_reasons":live_missing_reasons,
                "restart_interrupted":observation["path_restart_interrupted"]
            });
            extended.insert(trade_id.to_owned(), live);
        }
        (
            snapshot_activity_positions(&settings, today_start),
            pending,
            extended,
        )
    };
    let ActivityPositionSnapshot {
        mut orders,
        lifecycle_links,
        auto_positions,
        mut strategy_positions,
        open_position_symbols,
        position_exit_policies,
    } = position_snapshot;
    attach_durable_trade_path_progress(state, &mut strategy_positions).await;
    attach_activity_protective_barriers(state, &mut strategy_positions).await;
    let carry_positions = state.dated_carry.lock().await.positions.clone();
    strategy_positions.extend(
        carry_positions
            .clone()
            .into_iter()
            .filter(|position| position.status.eq_ignore_ascii_case("open"))
            .map(|position| OpenStrategyPosition {
                symbol: position.future_symbol.clone(),
                strategy: "dated-futures-carry".into(),
                decision_id: Some(format!("dated-carry:{}", position.future_symbol)),
                lifecycle: None,
                quantity: position.quantity,
                average_entry_price: position.spot_entry_price,
                entry_fees: -position.entry_fees.abs(),
                entry_timestamp_ms: position.entry_ms,
                entry_order_type: "dated-carry".into(),
                entry_order_types: vec!["dated-carry".into()],
                stop_loss_percent: None,
                take_profit_percent: None,
                effective_stop_loss_percent: None,
                effective_take_profit_percent: None,
                selected_stop_loss_percent: None,
                selected_take_profit_percent: None,
                stop_loss_source: "not_applicable".into(),
                take_profit_source: "not_applicable".into(),
                fallback_stop_loss_percent: None,
                fallback_take_profit_percent: None,
                exit_profile_id: None,
                exit_profile_version: None,
                exit_policy_as_of_ms: None,
                exit_parameter_provenance: None,
                protective_barrier: None,
                protective_barrier_ids: Vec::new(),
                initial_risk_reference: None,
                initial_risk_evidence_status: "unavailable".into(),
                horizon_take_profit_percent: None,
                stop_loss_active: false,
                take_profit_active: false,
                exit_control_mode: "not_applicable".into(),
                carry_details: Some(position),
                price_path_evidence: Some(serde_json::json!({
                    "complete": false,
                    "coverage_status": "unavailable",
                    "missing_coverage": ["dated_carry_lifetime_path_source_coverage_unavailable"],
                    "replay_eligibility": {"status": "unavailable"}
                })),
            }),
    );
    apply_protection_order_failure_reasons(state, &mut orders, &open_position_symbols).await;
    // Read the fill ledger and realized P&L once per background snapshot. The
    // browser route serves the cached JSON and never opens ledger queries.
    let ledger_trades = state
        .position_management_get("/positions/trades?source=auto")
        .await
        .map_err(|error| format!("fetching Auto position fills: {error}"))?;
    if !ledger_trades["trades"].is_array() {
        return Err("Position Manager fills response has no trades array".into());
    }
    let ledger_pnl = fetch_ledger_realized_pnl(state)
        .await
        .map_err(|(_, error)| format!("fetching Auto realized P&L: {error}"))?;
    let realized_by_parent = state
        .position_management_get("/positions/realized-pnl?source=auto&since_ms=0")
        .await
        .ok()
        .and_then(|value| {
            serde_json::from_value::<BTreeMap<String, f64>>(
                value["realized_pnl_all_time_by_parent_order"].clone(),
            )
            .ok()
        });
    let (mut realized_pnl, mut realized_pnl_by_quote, mut pnl_breakdown) =
        activity_realized_pnl(&mut orders, Some(&ledger_pnl));
    // Closed-position ledger rows are supplied by the backend activity contract
    // so the client does not have to infer strategy ownership from fill history.
    let realized_by_parent = realized_by_parent.as_ref();
    let mut closed_ledger_rows = build_closed_ledger_rows(
        &orders,
        &lifecycle_links,
        &strategy_positions,
        &carry_positions,
        &ledger_trades,
        realized_by_parent,
    );
    let closed_trade_ids = closed_ledger_rows
        .iter()
        .filter_map(|row| row["provenance"]["tradeId"].as_str().map(str::to_owned))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let database_path = settings_database_path(&state.settings_path);
    let excursion_summaries = tokio::task::spawn_blocking(move || {
        read_closed_trade_excursion_summaries(&database_path, &closed_trade_ids)
    })
    .await
    .map_err(|error| format!("closed excursion summary query task failed: {error}"))?
    .map_err(|(_, error)| format!("reading closed excursion summaries: {error}"))?;
    attach_closed_excursion_summaries(
        &mut closed_ledger_rows,
        &excursion_summaries,
        &pending_post_exit_counts,
    );
    attach_live_extended_observations(&mut closed_ledger_rows, &extended_observations);
    let excursion_coverage =
        closed_population_excursion_coverage(&closed_ledger_rows, current_time_ms());
    for position in carry_positions.iter().filter(|position| {
        position.status.starts_with("closed")
            && position
                .closed_at_ms
                .is_some_and(|closed_at| closed_at >= today_start)
    }) {
        let Some(net) = position.net_pnl_usdt.filter(|value| value.is_finite()) else {
            continue;
        };
        let symbol = position.spot_symbol.replace("USDT", "-USDT");
        *realized_pnl_by_quote
            .get_or_insert_with(BTreeMap::new)
            .entry("USDT".into())
            .or_default() += net;
        pnl_breakdown.push(PnlBreakdown {
            symbol,
            direction: "LONG".into(),
            purpose: "dated-carry-close".into(),
            strategy: "dated-futures-carry".into(),
            decision_id: Some(format!("dated-carry:{}", position.future_symbol)),
            realized_pnl: net,
            outcomes: 1,
        });
        realized_pnl = None;
    }
    let unrealized_pnl = calculate_auto_unrealized_pnl(&auto_positions, &carry_positions).await;
    let learning = {
        let settings = state.settings.lock().await;
        calculate_activity_learning_metrics(&settings, today_start)
    };
    let processing_times = state.insight_processing_ms.lock().await.clone();
    let insight_processing_latest_ms = processing_times.last().copied();
    let mut sorted_processing_times = processing_times;
    sorted_processing_times.sort_by(f64::total_cmp);
    let insight_processing_samples = sorted_processing_times.len();
    let insight_processing_average_ms = (insight_processing_samples > 0)
        .then(|| sorted_processing_times.iter().sum::<f64>() / insight_processing_samples as f64);
    let insight_processing_p95_ms = (insight_processing_samples > 0).then(|| {
        sorted_processing_times[(95 * insight_processing_samples)
            .div_ceil(100)
            .saturating_sub(1)]
    });
    let lock_wait_samples = state.cycle_lock_wait_ms.lock().await.clone();
    let cycle_lock_wait_ms = lock_wait_samples
        .into_iter()
        .filter_map(|(worker, values)| {
            summarize_lock_wait(&values).map(|summary| (worker, summary))
        })
        .collect();
    let lock_hold_samples = state
        .cycle_lock_hold_ms
        .lock()
        .ok()
        .map(|samples| samples.clone())
        .unwrap_or_default();
    let cycle_lock_hold_ms = lock_hold_samples
        .into_iter()
        .filter_map(|(worker, values)| {
            summarize_lock_wait(&values).map(|summary| (worker, summary))
        })
        .collect();
    let cycle_lock_scope_ms = state
        .cycle_lock_scope_ms
        .lock()
        .ok()
        .map(|samples| samples.clone())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(scope, values)| summarize_lock_wait(&values).map(|summary| (scope, summary)))
        .collect();
    let settings_persistence_ms = state
        .settings_persist_timings_ms
        .lock()
        .ok()
        .map(|samples| samples.clone())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(phase, values)| summarize_lock_wait(&values).map(|summary| (phase, summary)))
        .collect();
    let (unrealized_pnl, unrealized_pnl_by_quote) = unrealized_pnl
        .map(|(total, by_quote)| (Some(total), Some(by_quote)))
        .unwrap_or((None, None));
    Ok(ActivityResponse {
        orders,
        open_position_symbols,
        open_positions: auto_positions
            .iter()
            .map(|(symbol, position)| OpenPositionAttribution {
                symbol: symbol.clone(),
                strategy: position.strategy.clone(),
                decision_id: position.entry_decision_id.clone(),
            })
            .collect(),
        strategy_positions,
        position_exit_policies,
        pnl_breakdown,
        closed_ledger_rows,
        excursion_coverage,
        realized_pnl,
        realized_pnl_by_quote,
        unrealized_pnl,
        unrealized_pnl_by_quote,
        exit_learning_samples: learning.exit_learning_samples,
        closed_trade_average_return_percent: learning.closed_trade_average_return_percent,
        closed_trade_wins: learning.closed_trade_wins,
        closed_trade_losses: learning.closed_trade_losses,
        closed_trade_flat: learning.closed_trade_flat,
        closed_trade_realized_usd: learning.closed_trade_realized_usd,
        closed_trade_fees_usd: learning.closed_trade_fees_usd,
        closed_trade_needs_audit_count: learning.closed_trade_needs_audit_count,
        closed_trade_needs_audit_recent: learning.closed_trade_needs_audit_recent,
        learning_samples: learning.learning_samples,
        learning_win_rate: learning.learning_win_rate,
        preferred_order_type: learning.preferred_order_type,
        parameter_profile_samples: learning.parameter_profile_samples,
        insight_processing_latest_ms,
        insight_processing_average_ms,
        insight_processing_p95_ms,
        insight_processing_samples,
        cycle_lock_wait_ms,
        cycle_lock_hold_ms,
        cycle_lock_scope_ms,
        settings_persistence_ms,
    })
}

#[cfg(test)]
mod activity_barrier_contract_tests {
    use super::*;

    #[tokio::test]
    async fn cached_activity_body_preserves_payload_and_appends_live_metadata() {
        use http_body_util::BodyExt;

        let cached = axum::body::Bytes::from_static(
            br#"{"orders":[{"id":"order-1"}],"closed_ledger_rows":[{"trade_id":"trade-1","excursion":{"mfe":1.25}}]}"#,
        );
        let body = cached_activity_response_body(
            cached,
            ActivitySnapshotMetadata {
                snapshot_state: "fresh",
                snapshot_generated_at_ms: 20_000,
                snapshot_age_ms: Some(5),
                snapshot_last_attempt_at_ms: 20_001,
                snapshot_last_failure_at_ms: 0,
                snapshot_failure_count: 0,
                snapshot_last_error: None,
                price_path_sampler_last_attempt_at_ms: 19_999,
                price_path_sampler_last_success_at_ms: 19_998,
                price_path_sampler_last_failure_at_ms: 0,
                price_path_sampler_failure_count: 0,
                price_path_sampler_last_error: None,
            },
        )
        .unwrap();
        let bytes = body.collect().await.unwrap().to_bytes();
        let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(response["orders"][0]["id"], "order-1");
        assert_eq!(response["closed_ledger_rows"][0]["trade_id"], "trade-1");
        assert_eq!(response["closed_ledger_rows"][0]["excursion"]["mfe"], 1.25);
        assert_eq!(response["snapshot_state"], "fresh");
        assert_eq!(response["snapshot_generated_at_ms"], 20_000);
        assert_eq!(response["snapshot_age_ms"], 5);
        assert_eq!(response["price_path_sampler_last_success_at_ms"], 19_998);
    }

    #[test]
    fn cached_activity_body_rejects_non_object_cache_bytes() {
        let metadata = ActivitySnapshotMetadata {
            snapshot_state: "fresh",
            snapshot_generated_at_ms: 20_000,
            snapshot_age_ms: Some(0),
            snapshot_last_attempt_at_ms: 20_000,
            snapshot_last_failure_at_ms: 0,
            snapshot_failure_count: 0,
            snapshot_last_error: None,
            price_path_sampler_last_attempt_at_ms: 20_000,
            price_path_sampler_last_success_at_ms: 20_000,
            price_path_sampler_last_failure_at_ms: 0,
            price_path_sampler_failure_count: 0,
            price_path_sampler_last_error: None,
        };
        assert!(cached_activity_response_body(
            axum::body::Bytes::from_static(b"[]"),
            metadata,
        )
        .is_err());
    }

    #[test]
    fn cached_activity_freshness_is_explicit_and_bounded() {
        assert_eq!(activity_snapshot_freshness_state(0, 20_000), "unknown");
        assert_eq!(activity_snapshot_freshness_state(10_000, 25_000), "fresh");
        assert_eq!(activity_snapshot_freshness_state(10_000, 25_001), "stale");
        assert_eq!(activity_snapshot_freshness_state(25_001, 25_000), "unknown");
    }

    #[test]
    fn durable_alias_requires_one_exact_open_lifecycle() {
        let mut position = position();
        position.decision_id = Some("decision-1".into());
        position.lifecycle = Some(serde_json::json!({"trade_id":"trade-1"}));
        assert_eq!(
            exact_decision_alias_for_activity_path(&position, 1),
            Some("decision-1")
        );
        assert_eq!(exact_decision_alias_for_activity_path(&position, 2), None);
        position.decision_id = Some("trade-1".into());
        assert_eq!(exact_decision_alias_for_activity_path(&position, 1), None);
        position.lifecycle = None;
        position.decision_id = Some("decision-1".into());
        assert_eq!(exact_decision_alias_for_activity_path(&position, 1), None);
    }

    #[test]
    fn open_path_progress_uses_durable_summary_without_embedding_raw_sample_pages() {
        let page = serde_json::json!({
            "trade_id":"trade-a",
            "coverage_status":"incomplete",
            "history_complete":false,
            "total_sample_count":123,
            "samples":[{"timestamp_ms":1_000}],
            "next_timestamp_ms":1_000,
            "next_cursor":7,
            "has_more":true,
            "lifetime_excursion_evidence":{"gross_mfe_percent":1.25}
        });
        let summary =
            durable_path_progress_summary(page, "trade-a", "trade-a", "ongoing_live_acquisition");

        assert_eq!(summary["total_sample_count"], 123);
        assert_eq!(summary["storage_trade_id"], "trade-a");
        assert_eq!(summary["storage_identity_status"], "canonical");
        assert_eq!(
            summary["lifetime_excursion_evidence"]["gross_mfe_percent"],
            1.25
        );
        assert_eq!(
            summary["acquisition_classification"],
            "ongoing_live_acquisition"
        );
        assert!(summary.get("samples").is_none());
        assert!(summary.get("next_cursor").is_none());
    }

    fn position() -> OpenStrategyPosition {
        OpenStrategyPosition {
            symbol: "BTC-USDT".into(),
            strategy: "momentum".into(),
            decision_id: None,
            lifecycle: Some(serde_json::json!({"trade_id":"trade-a"})),
            quantity: 1.0,
            average_entry_price: 100.0,
            entry_fees: 0.0,
            entry_timestamp_ms: 1,
            entry_order_type: "market".into(),
            entry_order_types: vec![],
            stop_loss_percent: Some(0.5),
            take_profit_percent: Some(0.8),
            effective_stop_loss_percent: Some(0.5),
            effective_take_profit_percent: Some(0.8),
            selected_stop_loss_percent: Some(0.5),
            selected_take_profit_percent: Some(0.8),
            stop_loss_source: "profile".into(),
            take_profit_source: "profile".into(),
            fallback_stop_loss_percent: None,
            fallback_take_profit_percent: None,
            exit_profile_id: Some("profile-a".into()),
            exit_profile_version: Some(3),
            exit_policy_as_of_ms: None,
            exit_parameter_provenance: None,
            protective_barrier: None,
            protective_barrier_ids: vec!["barrier-1".into()],
            initial_risk_reference: None,
            initial_risk_evidence_status: "unavailable".into(),
            horizon_take_profit_percent: None,
            stop_loss_active: true,
            take_profit_active: true,
            exit_control_mode: "protective_stop_and_target".into(),
            carry_details: None,
            price_path_evidence: None,
        }
    }

    #[test]
    fn activity_barrier_requires_recorded_id_symbol_and_exact_profile_version() {
        let position_row = position();
        let barrier = serde_json::json!({
            "id":"barrier-1", "symbol":"BTC-USDT", "status":"armed", "trigger_price":99.5,
            "lifecycle":{"trade_id":"trade-a", "profile_id":"profile-a", "profile_version":3},
            "trigger_adjustments":[{"request_id":"r1", "reason":"breakeven-protection", "expected_trigger_price":99.5, "new_trigger_price":100.1, "policy_source":"validated_profile", "adjusted_at_ms":2, "profile_id":"profile-a", "profile_version":3}]
        });
        let summary =
            matching_activity_protective_barrier(&position_row, std::slice::from_ref(&barrier))
                .expect("matching barrier should be exposed");
        assert_eq!(summary["trigger_price"], 99.5);
        assert_eq!(
            summary["trigger_adjustments"][0]["new_trigger_price"],
            100.1
        );

        let mut without_saved_barrier_id = position();
        without_saved_barrier_id.protective_barrier_ids.clear();
        assert!(
            matching_activity_protective_barrier(
                &without_saved_barrier_id,
                std::slice::from_ref(&barrier)
            )
            .is_some()
        );

        let mismatched = serde_json::json!({
            "id":"barrier-1", "symbol":"BTC-USDT", "status":"armed", "trigger_price":99.5,
            "lifecycle":{"trade_id":"trade-a", "profile_id":"profile-a", "profile_version":2}
        });
        assert!(matching_activity_protective_barrier(&position_row, &[mismatched]).is_none());
        let wrong_id = serde_json::json!({
            "id":"barrier-other", "symbol":"BTC-USDT", "status":"armed", "trigger_price":99.5,
            "lifecycle":{"trade_id":"trade-other", "profile_id":"profile-a", "profile_version":3}
        });
        assert!(matching_activity_protective_barrier(&position_row, &[wrong_id]).is_none());
    }

    #[test]
    fn activity_barrier_response_accepts_authoritative_array_and_wrapped_contract() {
        let rows = vec![serde_json::json!({"id":"barrier-1"})];
        assert_eq!(
            activity_barrier_rows(&serde_json::json!(rows)),
            Some(&[serde_json::json!({"id":"barrier-1"})][..])
        );
        let wrapped = serde_json::json!({"barriers":[{"id":"barrier-2"}]});
        assert_eq!(
            activity_barrier_rows(&wrapped).unwrap()[0]["id"],
            "barrier-2"
        );
    }
}
