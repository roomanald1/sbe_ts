const POST_EXIT_OBSERVATION_HORIZON_MS: u64 = 60 * 60 * 1_000;
const POST_EXIT_SAMPLE_INTERVAL_MS: u64 = 60 * 1_000;
const POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS: u64 = 2 * POST_EXIT_SAMPLE_INTERVAL_MS;
const POST_EXIT_EXTENDED_CADENCE_START_MS: u64 = POST_EXIT_OBSERVATION_HORIZON_MS;
const MAX_POST_EXIT_TRACKER_SAMPLES: usize = 24_000;
const MAX_POST_EXIT_PATH_SAMPLE_BYTES: usize = 16 * 1024;
const MAX_POST_EXIT_TRACKER_BYTES: usize = 32 * 1024 * 1024;
const MAX_POST_EXIT_ALL_TRACKERS_BYTES: usize = 128 * 1024 * 1024;
const POST_EXIT_INITIAL_CHECKPOINTS_MS: [u64; 4] = [100, 500, 1_000, 5_000];
const POST_EXIT_SCHEDULER_POLL_MS: u64 = 50;
const POST_EXIT_DEFER_RETRY_MS: u64 = 250;
const POST_EXIT_CHECKPOINT_TOLERANCE_MS: u64 = 100;
const EXIT_TIMING_HISTORY_BACKFILL_VERSION: u32 = 2;
const EXIT_TIMING_FEEDBACK_BATCH_SIZE: usize = 32;
const EXIT_TIMING_FEEDBACK_MAX_BYTES: usize = 15 * 1024;
const EXIT_TIMING_PRE_EXIT_PATH_MAX_POINTS: usize = 96;
const EXIT_TIMING_POST_EXIT_PATH_MAX_POINTS: usize = 32;

fn source_quote_timestamp_ms(
    observed_at_ms: u64,
    source_updated_at_ms: Option<u64>,
) -> Option<u64> {
    source_updated_at_ms.filter(|timestamp| *timestamp > 0 && *timestamp <= observed_at_ms)
}

fn quote_currency_fx_reference_from_mark(
    market: &serde_json::Value,
    currency: &str,
    quote_timestamp_ms: u64,
) -> Option<serde_json::Value> {
    if currency == "USD" {
        return Some(serde_json::json!({
            "schema_version":1,
            "status":"not_required",
            "currency":"USD",
            "timestamp_ms":quote_timestamp_ms,
            "bid":1.0,
            "ask":1.0,
            "source_system":"account_currency_identity",
            "source_epoch":"USD",
            "source_cursor":1,
            "source_record_id":"account-currency:USD"
        }));
    }
    let expected_symbol = format!("{currency}-USD");
    let freshness = &market["symbol_freshness"];
    let timestamp = market["updated_at_ms"].as_u64()?;
    let max_age = freshness["max_age_ms"].as_u64()?;
    let bid = market["bid"].as_f64()?;
    let ask = market["ask"].as_f64()?;
    let source_system = market["source_system"].as_str()?;
    let source_epoch = market["source_epoch"].as_str()?;
    let source_cursor = market["source_cursor"].as_u64()?;
    let source_record_id = market["source_record_id"].as_str()?;
    if market["symbol"].as_str() != Some(expected_symbol.as_str())
        || freshness["contract_version"].as_u64() != Some(1)
        || freshness["scope"].as_str() != Some("symbol")
        || freshness["state"].as_str() != Some("fresh")
        || timestamp > quote_timestamp_ms
        || quote_timestamp_ms.saturating_sub(timestamp) > max_age
        || !bid.is_finite()
        || bid <= 0.0
        || !ask.is_finite()
        || ask < bid
        || source_system.trim().is_empty()
        || source_epoch.trim().is_empty()
        || source_cursor == 0
        || source_record_id.trim().is_empty()
    {
        return None;
    }
    Some(serde_json::json!({
        "schema_version":1,
        "status":"source_backed",
        "currency":currency,
        "symbol":expected_symbol,
        "timestamp_ms":timestamp,
        "bid":bid,
        "ask":ask,
        "source_updated_at_ms":timestamp,
        "freshness_max_age_ms":max_age,
        "source_fresh":true,
        "source_system":source_system,
        "source_epoch":source_epoch,
        "source_cursor":source_cursor,
        "source_record_id":source_record_id
    }))
}

fn fee_schedule_reference_from_snapshot(
    snapshot: &serde_json::Value,
    symbol: &str,
    quote_timestamp_ms: u64,
    order_class: &str,
) -> Option<serde_json::Value> {
    if !matches!(order_class, "maker" | "taker")
        || snapshot["schema_version"].as_str() != Some("paper_exchange_financial_evidence:v1")
        || snapshot["captured_at_utc_ms"].as_u64() != Some(quote_timestamp_ms)
    {
        return None;
    }
    let schedules = snapshot["schedules"].as_array()?;
    if schedules.len() != 1 {
        return None;
    }
    let schedule = &schedules[0];
    let fee_schedule_id = schedule["fee_schedule_id"].as_str()?;
    let fee_schedule_version = schedule["fee_schedule_version"].as_str()?;
    let effective_from = schedule["effective_from_utc_ms"].as_u64()?;
    let effective_to = match schedule.get("effective_to_utc_ms") {
        Some(value) if value.is_null() => None,
        Some(value) => Some(value.as_u64()?),
        None => return None,
    };
    let source_epoch = schedule["source_epoch"]
        .as_str()
        .filter(|value| !value.trim().is_empty())?;
    let source_cursor = schedule["source_cursor"].as_u64().filter(|cursor| *cursor > 0)?;
    let source_record_id = schedule["source_record_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())?;
    let source_timestamp = schedule["source_timestamp_utc_ms"].as_u64()?;
    let maker_rate = schedule["maker_rate"].as_f64()?;
    let taker_rate = schedule["taker_rate"].as_f64()?;
    let applied_rate = match order_class {
        "maker" => maker_rate,
        "taker" => taker_rate,
        _ => return None,
    };
    let quote_currency = symbol.rsplit_once('-')?.1;
    let expected_source_record_id =
        format!("configured-fee-schedule:{fee_schedule_id}:{fee_schedule_version}:{symbol}");
    if schedule["status"].as_str() != Some("matched")
        || schedule["symbol"].as_str() != Some(symbol)
        || fee_schedule_id.trim().is_empty()
        || fee_schedule_version.trim().is_empty()
        || effective_from == 0
        || effective_from > quote_timestamp_ms
        || effective_to.is_some_and(|end| quote_timestamp_ms >= end || end <= effective_from)
        || source_timestamp == 0
        || source_timestamp > quote_timestamp_ms
        || !maker_rate.is_finite()
        || !taker_rate.is_finite()
        || maker_rate < 0.0
        || taker_rate < 0.0
        || source_record_id != expected_source_record_id
        || snapshot["ledger_epoch"].as_str().is_none_or(str::is_empty)
    {
        return None;
    }
    let event_id = format!("paper-fee-schedule:{fee_schedule_id}:{fee_schedule_version}:{symbol}");
    Some(serde_json::json!({
        "status":"matched",
        "quote_timestamp_ms":quote_timestamp_ms,
        "symbol":symbol,
        "fee_schedule_id":fee_schedule_id,
        "fee_schedule_version":fee_schedule_version,
        "exit_order_class":order_class,
        "applied_rate":applied_rate,
        "fee_currency":quote_currency,
        "fee_currency_conversion":serde_json::Value::Null,
        "schedule_event":{
            "schema_version":"paper_exchange_financial_evidence:v1",
            "event_type":"fee_schedule",
            "event_id":event_id,
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":source_epoch,
            "source_cursor":source_cursor,
            "source_record_id":source_record_id,
            "source_timestamp_utc_ms":source_timestamp,
            "fee_schedule_id":fee_schedule_id,
            "fee_schedule_version":fee_schedule_version,
            "symbol":symbol,
            "effective_from_utc_ms":effective_from,
            "effective_to_utc_ms":effective_to,
            "maker_rate":maker_rate,
            "taker_rate":taker_rate
        },
        "lookup_snapshot":{
            "ledger_epoch":snapshot["ledger_epoch"],
            "observed_max_cursor":snapshot["observed_max_cursor"]
        }
    }))
}

async fn resolve_counterfactual_fee_schedule_reference(
    symbol: &str,
    quote_timestamp_ms: u64,
    order_class: &str,
) -> Option<serde_json::Value> {
    let snapshot = crate::service_rpc::execution_get(&format!(
        "/internal/financial/fee-schedules?symbols={symbol}&at_utc_ms={quote_timestamp_ms}"
    ))
    .await
    .ok()?;
    fee_schedule_reference_from_snapshot(&snapshot, symbol, quote_timestamp_ms, order_class)
}

fn extended_excursion_metrics(
    observation: &serde_json::Value,
    path: &[serde_json::Value],
    fee_attribution: &serde_json::Value,
) -> serde_json::Value {
    let entry_notional = observation["original_entry_notional"]
        .as_f64()
        .unwrap_or_default();
    let exit_price = observation["exit_price"].as_f64().unwrap_or_default();
    let exit_quantity = observation["exit_filled_quantity"]
        .as_f64()
        .unwrap_or_default();
    let direction = observation["direction"].as_f64().unwrap_or_default();
    let realized_net = observation["realized_net_pnl_at_close"].as_f64();
    let realized_gross = observation["realized_gross_pnl_at_close"].as_f64();
    let actual_exit_fee = observation["exit_fees"].as_f64();
    let quote_observations = fee_attribution["quote_observations"].as_array();
    let valid_basis = entry_notional.is_finite()
        && entry_notional > 0.0
        && exit_price.is_finite()
        && exit_price > 0.0
        && exit_quantity.is_finite()
        && exit_quantity > 0.0
        && direction.is_finite()
        && direction.abs() == 1.0;
    let mut gross = Vec::new();
    let mut net = Vec::new();
    if valid_basis {
        for quote in path {
            if !post_exit_sample_has_valid_freshness(quote) {
                continue;
            }
            let Some(timestamp) = quote["timestamp"].as_u64() else {
                continue;
            };
            let price = if direction > 0.0 {
                quote["bid"].as_f64()
            } else {
                quote["ask"].as_f64()
            };
            let Some(price) = price.filter(|price| price.is_finite() && *price > 0.0) else {
                continue;
            };
            let delta = (price - exit_price) * exit_quantity * direction;
            if let Some(close_gross) = realized_gross {
                let value = (close_gross + delta) / entry_notional * 100.0;
                if value.is_finite() {
                    gross.push((timestamp, value));
                }
            }
            let reference = &quote["fee_schedule_reference"];
            let rate = reference["applied_rate"].as_f64();
            let fee_is_resolved = reference["status"].as_str() == Some("matched")
                && reference["exit_order_class"].as_str() == Some("taker")
                && reference["quote_timestamp_ms"].as_u64() == Some(timestamp)
                && quote_observations.is_some_and(|items| {
                    items.iter().any(|item| item[0].as_u64() == Some(timestamp))
                });
            if let (Some(close_net), Some(actual_fee), Some(rate)) = (
                realized_net,
                actual_exit_fee,
                rate.filter(|r| r.is_finite() && *r >= 0.0),
            ) && fee_is_resolved
            {
                let hypothetical_exit_fee = price * exit_quantity * rate;
                let value = (close_net + delta + actual_fee - hypothetical_exit_fee)
                    / entry_notional
                    * 100.0;
                if value.is_finite() {
                    net.push((timestamp, value));
                }
            }
        }
    }
    let extrema = |values: &[(u64, f64)]| {
        let best = values.iter().copied().reduce(
            |left, right| {
                if right.1 > left.1 { right } else { left }
            },
        );
        let worst = values.iter().copied().reduce(
            |left, right| {
                if right.1 < left.1 { right } else { left }
            },
        );
        (best, worst)
    };
    let (gross_mfe, gross_mae) = extrema(&gross);
    let (net_mfe, net_mae) = extrema(&net);
    let realized_return = realized_net
        .filter(|value| value.is_finite())
        .filter(|_| entry_notional.is_finite() && entry_notional > 0.0)
        .map(|value| value / entry_notional * 100.0);
    serde_json::json!({
        "gross_mfe_percent":gross_mfe.map(|item| item.1),
        "gross_mae_percent":gross_mae.map(|item| item.1),
        "gross_mfe_at_ms":gross_mfe.map(|item| item.0),
        "gross_mae_at_ms":gross_mae.map(|item| item.0),
        "net_mfe_percent":net_mfe.map(|item| item.1),
        "net_mae_percent":net_mae.map(|item| item.1),
        "net_mfe_at_ms":net_mfe.map(|item| item.0),
        "net_mae_at_ms":net_mae.map(|item| item.0),
        "realized_net_return_percent":realized_return,
        "potential_missed_profit_percent":net_mfe.zip(realized_return).map(|(mfe, actual)| mfe.1 - actual),
        "additional_adverse_movement_percent":net_mae.zip(realized_return).map(|(mae, actual)| mae.1 - actual),
        "avoided_loss_percent":net_mae.zip(realized_return).map(|(mae, actual)| (actual - mae.1).max(0.0)),
        "net_status":if net.is_empty() { "unavailable" } else { "source_costed" },
        "net_missing_reason":if net.is_empty() { Some("hypothetical_exit_fee_lineage_incomplete") } else { None },
        "sample_count":path.len()
    })
}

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

fn next_post_exit_sample_at_ms(exit_timestamp_ms: u64, last_source_timestamp_ms: u64) -> u64 {
    let elapsed_ms = last_source_timestamp_ms.saturating_sub(exit_timestamp_ms);
    if let Some(offset) = POST_EXIT_INITIAL_CHECKPOINTS_MS
        .into_iter()
        .find(|offset| *offset > elapsed_ms)
    {
        return exit_timestamp_ms.saturating_add(offset);
    }
    let interval_ms = if elapsed_ms < POST_EXIT_EXTENDED_CADENCE_START_MS {
        POST_EXIT_SAMPLE_INTERVAL_MS
    } else {
        POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS
    };
    let next_interval = elapsed_ms
        .checked_div(interval_ms)
        .unwrap_or_default()
        .saturating_add(1)
        .saturating_mul(interval_ms);
    exit_timestamp_ms.saturating_add(next_interval)
}

fn maximum_post_exit_tracker_samples(horizon_ms: u64) -> usize {
    let immediate = POST_EXIT_INITIAL_CHECKPOINTS_MS.len();
    let fine_samples = POST_EXIT_OBSERVATION_HORIZON_MS / POST_EXIT_SAMPLE_INTERVAL_MS;
    let coarse_samples = horizon_ms
        .saturating_sub(POST_EXIT_EXTENDED_CADENCE_START_MS)
        .div_ceil(POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS);
    immediate
        .saturating_add(fine_samples as usize)
        .saturating_add(coarse_samples as usize)
}

fn post_exit_path_within_storage_budget(
    sample_count: usize,
    tracker_bytes: usize,
    all_tracker_bytes: usize,
) -> bool {
    sample_count <= MAX_POST_EXIT_TRACKER_SAMPLES
        && tracker_bytes <= MAX_POST_EXIT_TRACKER_BYTES
        && all_tracker_bytes <= MAX_POST_EXIT_ALL_TRACKERS_BYTES
}

fn serialized_path_bytes(path: &[serde_json::Value]) -> usize {
    path.iter()
        .map(|sample| {
            serde_json::to_vec(sample)
                .map_or(MAX_POST_EXIT_PATH_SAMPLE_BYTES, |bytes| bytes.len() + 1)
        })
        .sum()
}

fn update_post_exit_checkpoint_coverage(tracker: &mut serde_json::Value, source_timestamp_ms: u64) {
    let exit_timestamp_ms = tracker["exit_timestamp_ms"].as_u64().unwrap_or_default();
    let elapsed_ms = source_timestamp_ms.saturating_sub(exit_timestamp_ms);
    let mut observed = tracker["observed_checkpoint_offsets_ms"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut missed = tracker["missed_checkpoint_offsets_ms"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for checkpoint in POST_EXIT_INITIAL_CHECKPOINTS_MS {
        let already_observed = observed
            .iter()
            .any(|offset| offset.as_u64() == Some(checkpoint));
        let already_missed = missed
            .iter()
            .any(|offset| offset.as_u64() == Some(checkpoint));
        if already_observed || already_missed {
            continue;
        }
        if elapsed_ms.abs_diff(checkpoint) <= POST_EXIT_CHECKPOINT_TOLERANCE_MS {
            observed.push(serde_json::json!(checkpoint));
        } else if elapsed_ms > checkpoint.saturating_add(POST_EXIT_CHECKPOINT_TOLERANCE_MS) {
            missed.push(serde_json::json!(checkpoint));
        }
    }
    observed.sort_by_key(|offset| offset.as_u64().unwrap_or_default());
    missed.sort_by_key(|offset| offset.as_u64().unwrap_or_default());
    tracker["observed_checkpoint_offsets_ms"] = serde_json::json!(observed);
    tracker["missed_checkpoint_offsets_ms"] = serde_json::json!(missed);
}

fn start_post_exit_observation_worker(state: &AutoTraderState) {
    let worker_state = state.clone();
    tokio::spawn(async move {
        let mut collection_ticker = interval(Duration::from_millis(POST_EXIT_SCHEDULER_POLL_MS));
        collection_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut feedback_ticker = interval(Duration::from_secs(15));
        feedback_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = collection_ticker.tick() => {
                    if let Err(error) = collect_due_post_exit_observations(&worker_state).await {
                        crate::service_log!("WARN", "Post-exit observation collection failed: {}", error);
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
            item["path_resource_limit_exceeded"].as_bool() != Some(true)
                && (item["observe_at_ms"].as_u64().unwrap_or(u64::MAX) <= now
                    || item["next_sample_at_ms"].as_u64().unwrap_or(u64::MAX) <= now)
        })
        .cloned()
        .collect::<Vec<_>>();
    let trade_symbols = due
        .iter()
        .filter_map(|observation| observation["symbol"].as_str())
        .filter(|symbol| !symbol.is_empty())
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let fx_symbols = trade_symbols
        .iter()
        .filter_map(|symbol| symbol.rsplit_once('-').map(|(_, quote)| quote))
        .filter(|quote| *quote != "USD")
        .map(|quote| format!("{quote}-USD"))
        .collect::<BTreeSet<_>>();
    let market_symbols = trade_symbols
        .union(&fx_symbols)
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut market_by_symbol = BTreeMap::<String, Result<serde_json::Value, String>>::new();
    let mut fee_schedule_by_symbol_timestamp =
        BTreeMap::<(String, u64), Option<serde_json::Value>>::new();
    for symbol in market_symbols {
        let result =
            crate::service_rpc::execution_get(&format!("/internal/market-mark?symbol={symbol}"))
                .await
                .map_err(|error| error.to_string());
        market_by_symbol.insert(symbol, result);
    }
    for observation in due {
        let symbol = observation["symbol"].as_str().unwrap_or_default();
        if symbol.is_empty() {
            continue;
        }
        let market = match market_by_symbol.get(symbol) {
            Some(Ok(market)) => market.clone(),
            Some(Err(error)) => {
                defer_post_exit_observation(state, &observation, now, "market_mark_unavailable")
                    .await?;
                crate::service_log!(
                    "WARN",
                    "Post-exit market mark unavailable symbol={} error={}",
                    symbol,
                    error
                );
                continue;
            }
            None => {
                defer_post_exit_observation(state, &observation, now, "market_mark_unavailable")
                    .await?;
                continue;
            }
        };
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
        let quote_currency_fx = symbol.rsplit_once('-').and_then(|(_, quote)| {
            if quote == "USD" {
                quote_currency_fx_reference_from_mark(
                    &serde_json::Value::Null,
                    quote,
                    book_updated_at,
                )
            } else {
                market_by_symbol
                    .get(&format!("{quote}-USD"))
                    .and_then(|result| result.as_ref().ok())
                    .and_then(|fx_mark| {
                        quote_currency_fx_reference_from_mark(fx_mark, quote, book_updated_at)
                    })
            }
        });
        let mut price_path = observation["price_path"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut price_path_bytes = observation["price_path_bytes"]
            .as_u64()
            .and_then(|bytes| usize::try_from(bytes).ok())
            .unwrap_or_else(|| serialized_path_bytes(&price_path));
        let fee_schedule_key = (symbol.to_owned(), book_updated_at);
        let fee_schedule_reference =
            if let Some(cached) = fee_schedule_by_symbol_timestamp.get(&fee_schedule_key) {
                cached.clone()
            } else {
                let resolved =
                    resolve_counterfactual_fee_schedule_reference(symbol, book_updated_at, "taker")
                        .await;
                fee_schedule_by_symbol_timestamp.insert(fee_schedule_key, resolved.clone());
                resolved
            };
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
            "quote_currency_fx": quote_currency_fx,
        });
        let sample_bytes = serde_json::to_vec(&sample)
            .map_err(|error| error.to_string())?
            .len()
            .saturating_add(1);
        if sample_bytes > MAX_POST_EXIT_PATH_SAMPLE_BYTES {
            let mut settings = state.settings.lock().await;
            if let Some(tracker) = settings
                .post_exit_observations
                .iter_mut()
                .find(|item| item["event_id"].as_str() == Some(event_id))
            {
                tracker["path_resource_limit_exceeded"] = serde_json::Value::Bool(true);
                tracker["collection_status"] = serde_json::json!("interrupted");
                tracker["last_collection_status"] =
                    serde_json::json!("post_exit_sample_exceeds_16_kib_storage_budget");
            }
            request_settings_persist(state).map_err(|error| error.1)?;
            continue;
        }
        let mut quote_conflict = false;
        let previous_path_len = price_path.len();
        let mut fee_reference_enriched = false;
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
                    fee_reference_enriched = true;
                }
            }
            Some(_) => quote_conflict = true,
        }
        let appended_sample = !quote_conflict && price_path.len() > previous_path_len;
        if !quote_conflict && (appended_sample || fee_reference_enriched) {
            let added_bytes = sample_bytes;
            let next_tracker_bytes = price_path_bytes.saturating_add(added_bytes);
            let settings = state.settings.lock().await;
            let other_tracker_bytes = settings
                .post_exit_observations
                .iter()
                .filter(|item| item["event_id"].as_str() != Some(event_id))
                .map(|item| {
                    item["price_path_bytes"]
                        .as_u64()
                        .and_then(|bytes| usize::try_from(bytes).ok())
                        .unwrap_or_else(|| {
                            serialized_path_bytes(
                                item["price_path"]
                                    .as_array()
                                    .map(Vec::as_slice)
                                    .unwrap_or(&[]),
                            )
                        })
                })
                .sum::<usize>();
            let aggregate_bytes = other_tracker_bytes.saturating_add(next_tracker_bytes);
            drop(settings);
            if !post_exit_path_within_storage_budget(
                price_path.len(),
                next_tracker_bytes,
                aggregate_bytes,
            ) {
                let mut settings = state.settings.lock().await;
                if let Some(tracker) = settings
                    .post_exit_observations
                    .iter_mut()
                    .find(|item| item["event_id"].as_str() == Some(event_id))
                {
                    tracker["path_resource_limit_exceeded"] = serde_json::Value::Bool(true);
                    tracker["collection_status"] = serde_json::json!("interrupted");
                    tracker["last_collection_status"] =
                        serde_json::json!(if next_tracker_bytes > MAX_POST_EXIT_TRACKER_BYTES {
                            "post_exit_tracker_32_mib_storage_budget_exceeded"
                        } else if aggregate_bytes > MAX_POST_EXIT_ALL_TRACKERS_BYTES {
                            "post_exit_all_trackers_128_mib_storage_budget_exceeded"
                        } else {
                            "post_exit_tracker_sample_limit_exceeded"
                        });
                }
                request_settings_persist(state).map_err(|error| error.1)?;
                continue;
            }
            price_path_bytes = next_tracker_bytes;
        }
        let exit_timestamp_ms = observation["exit_timestamp_ms"]
            .as_u64()
            .unwrap_or_default();
        let target_horizon_ms = observation["observe_at_ms"]
            .as_u64()
            .unwrap_or(exit_timestamp_ms)
            .saturating_sub(exit_timestamp_ms);
        let target_timestamp_ms = exit_timestamp_ms.saturating_add(target_horizon_ms);
        let terminal_complete = observed_at >= target_timestamp_ms;
        let learning_checkpoint_timestamp_ms =
            exit_timestamp_ms.saturating_add(POST_EXIT_OBSERVATION_HORIZON_MS);
        let checkpoint_due = !terminal_complete
            && target_horizon_ms > POST_EXIT_OBSERVATION_HORIZON_MS
            && observation["learning_checkpoint_sent"].as_bool() != Some(true)
            && observation["learning_checkpoint_attempted"].as_bool() != Some(true)
            && book_updated_at >= learning_checkpoint_timestamp_ms;
        let checkpoint_path = checkpoint_due
            .then(|| {
                price_path
                    .iter()
                    .filter(|sample| {
                        sample["timestamp"]
                            .as_u64()
                            .is_some_and(|timestamp| timestamp <= learning_checkpoint_timestamp_ms)
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut checkpoint_snapshot = observation.clone();
        update_post_exit_checkpoint_coverage(&mut checkpoint_snapshot, book_updated_at);
        let required_checkpoints = checkpoint_snapshot["required_checkpoint_offsets_ms"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let observed_checkpoints = checkpoint_snapshot["observed_checkpoint_offsets_ms"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let missed_checkpoints = checkpoint_snapshot["missed_checkpoint_offsets_ms"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let checkpoints_complete = required_checkpoints.len() == 4
            && required_checkpoints
                .iter()
                .all(|required| observed_checkpoints.contains(required))
            && missed_checkpoints.is_empty();
        let checkpoint_usable_count = checkpoint_path
            .iter()
            .filter(|sample| post_exit_sample_has_valid_freshness(sample))
            .count();
        let checkpoint_path_complete = checkpoint_due
            && checkpoints_complete
            && post_exit_path_coverage_complete(
                &checkpoint_path,
                path_epoch.as_str().unwrap_or_default(),
                checkpoint_usable_count,
                true,
                observation["path_restart_interrupted"].as_bool() == Some(true),
                observed_at,
                exit_timestamp_ms,
                learning_checkpoint_timestamp_ms,
                POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS,
            );
        let checkpoint_only = checkpoint_path_complete;
        let evidence_path = if checkpoint_only {
            &checkpoint_path
        } else {
            &price_path
        };
        let mut quotes_by_timestamp = std::collections::BTreeMap::new();
        for quote in observation["pre_exit_price_path"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(evidence_path.iter())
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
        let extended_excursion =
            extended_excursion_metrics(&observation, evidence_path, &fee_attribution);
        let completed = terminal_complete;
        if !completed && !checkpoint_only {
            let mut settings = state.settings.lock().await;
            if let Some(tracker) = settings
                .post_exit_observations
                .iter_mut()
                .find(|item| item["event_id"].as_str() == Some(event_id))
            {
                tracker["price_path"] = serde_json::json!(price_path);
                tracker["price_path_bytes"] = serde_json::json!(price_path_bytes);
                tracker["counterfactual_exit_fee_attribution"] = fee_attribution;
                tracker["extended_excursion"] = extended_excursion;
                if checkpoint_due && !checkpoint_only {
                    tracker["learning_checkpoint_attempted"] = serde_json::Value::Bool(true);
                }
                let exit_at = tracker["exit_timestamp_ms"].as_u64().unwrap_or_default();
                let horizon = tracker["observe_at_ms"].as_u64().unwrap_or(exit_at);
                let elapsed = book_updated_at.saturating_sub(exit_at);
                tracker["elapsed_observation_ms"] = serde_json::json!(elapsed);
                tracker["target_horizon_ms"] = serde_json::json!(horizon.saturating_sub(exit_at));
                tracker["collection_progress_percent"] = serde_json::json!(if horizon > exit_at {
                    (elapsed as f64 / (horizon - exit_at) as f64 * 100.0).clamp(0.0, 100.0)
                } else {
                    100.0
                });
                tracker["collection_status"] = serde_json::json!("collecting");
                update_post_exit_checkpoint_coverage(tracker, book_updated_at);
                tracker["next_sample_at_ms"] = serde_json::json!(next_post_exit_sample_at_ms(
                    tracker["exit_timestamp_ms"].as_u64().unwrap_or_default(),
                    book_updated_at,
                ));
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
        let path_returns = evidence_path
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
        let path_timestamps = evidence_path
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
        let expected_last_at_ms = if checkpoint_only {
            learning_checkpoint_timestamp_ms
        } else {
            observation["observe_at_ms"].as_u64().unwrap_or_default()
        };
        let max_allowed_gap_ms = POST_EXIT_SAMPLE_INTERVAL_MS.saturating_mul(2);
        let evidence_complete = completed || checkpoint_only;
        let path_coverage_complete = post_exit_path_coverage_complete(
            evidence_path,
            path_epoch.as_str().unwrap_or_default(),
            path_returns.len(),
            evidence_complete,
            observation["path_restart_interrupted"].as_bool() == Some(true),
            observed_at,
            expected_first_at_ms,
            expected_last_at_ms,
            max_allowed_gap_ms,
        );
        let mut checkpoint_snapshot = observation.clone();
        update_post_exit_checkpoint_coverage(&mut checkpoint_snapshot, book_updated_at);
        let observed_checkpoints = checkpoint_snapshot["observed_checkpoint_offsets_ms"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let missed_checkpoints = checkpoint_snapshot["missed_checkpoint_offsets_ms"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let required_checkpoints = checkpoint_snapshot["required_checkpoint_offsets_ms"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let missing_checkpoints = required_checkpoints
            .iter()
            .filter(|required| !observed_checkpoints.contains(required))
            .cloned()
            .collect::<Vec<_>>();
        let checkpoint_coverage_complete = required_checkpoints.len() == 4
            && missing_checkpoints.is_empty()
            && missed_checkpoints.is_empty();
        let path_coverage_complete = path_coverage_complete && checkpoint_coverage_complete;
        let mut path_missing_reasons = Vec::new();
        if !path_coverage_complete {
            path_missing_reasons.push(serde_json::json!("path_has_missing_or_incomplete_coverage"));
        }
        if !checkpoint_coverage_complete {
            path_missing_reasons.push(serde_json::json!(
                "required_immediate_post_exit_checkpoints_missing"
            ));
        }
        let price_path_evidence = serde_json::json!({
            "schema_version": 1,
            "scope": "post_exit_executable_bid_ask_relative_to_exit_fill",
            "complete": path_coverage_complete,
            "sample_count": evidence_path.len(),
            "fresh_sample_count": path_returns.len(),
            "maximum_observed_gap_ms": maximum_path_gap_ms,
            "maximum_allowed_gap_ms": max_allowed_gap_ms,
            "expected_first_sample_at_ms": expected_first_at_ms,
            "expected_last_sample_at_ms": expected_last_at_ms,
            "required_checkpoint_offsets_ms": required_checkpoints,
            "observed_checkpoint_offsets_ms": observed_checkpoints,
            "missed_checkpoint_offsets_ms": missed_checkpoints,
            "missing_checkpoint_offsets_ms": missing_checkpoints,
            "missing_reasons": path_missing_reasons,
            "fee_adjusted": false,
            "missing_reason": if path_coverage_complete { serde_json::Value::Null } else { serde_json::json!("post_exit_path_or_required_checkpoint_incomplete") },
        });
        let completed_horizon_ms = expected_last_at_ms.saturating_sub(exit_timestamp_ms);
        let observation_revision = if target_horizon_ms > POST_EXIT_OBSERVATION_HORIZON_MS {
            if checkpoint_only { 1 } else { 2 }
        } else {
            1
        };
        let mut post_exit_observation = serde_json::json!({
            "event_id": event_id,
            "observation_revision": observation_revision,
            "horizon_ms": completed_horizon_ms,
            "exit_timestamp_ms": observation["exit_timestamp_ms"],
            "observed_at_ms": observed_at,
            "elapsed_observation_ms": observed_at.saturating_sub(observation["exit_timestamp_ms"].as_u64().unwrap_or_default()),
            "target_horizon_ms": completed_horizon_ms,
            "collection_progress_percent": 100.0,
            "collection_status": if path_coverage_complete { "complete" } else { "interrupted" },
            "exit_price": exit_price,
            "side": observation["side"],
            "direction": observation["direction"],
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
            "price_path": evidence_path.clone(),
            "extended_excursion": extended_excursion,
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
        learning_observation["delivery_status"] = serde_json::json!("pending");
        if let Some(existing) = settings
            .post_exit_adaptation_history
            .iter_mut()
            .find(|item| item["event_id"] == event_id)
        {
            *existing = learning_observation.clone();
        } else {
            settings
                .post_exit_adaptation_history
                .push(learning_observation.clone());
        }
        if settings.post_exit_adaptation_history.len() > 500 {
            let excess = settings.post_exit_adaptation_history.len() - 500;
            settings.post_exit_adaptation_history.drain(..excess);
        }
        if let Some(existing) = settings
            .exit_timing_feedback_outbox
            .iter_mut()
            .find(|item| item["event_id"] == event_id)
        {
            *existing = compact_exit_timing_feedback_outbox_record(&learning_observation);
        } else {
            settings
                .exit_timing_feedback_outbox
                .push(compact_exit_timing_feedback_outbox_record(
                    &learning_observation,
                ));
        }
        if let Some(tracker) = settings
            .post_exit_observations
            .iter_mut()
            .find(|item| item["event_id"].as_str() == Some(event_id))
        {
            tracker["price_path"] = serde_json::json!(price_path);
            tracker["price_path_bytes"] = serde_json::json!(price_path_bytes);
            tracker["counterfactual_exit_fee_attribution"] = fee_attribution;
            if checkpoint_only {
                tracker["learning_checkpoint_sent"] = serde_json::Value::Bool(true);
                tracker["learning_checkpoint_attempted"] = serde_json::Value::Bool(true);
                tracker["learning_checkpoint_completed_at_ms"] =
                    serde_json::json!(learning_checkpoint_timestamp_ms);
                tracker["last_collection_status"] =
                    serde_json::json!("learning_checkpoint_complete");
                tracker["next_sample_at_ms"] = serde_json::json!(next_post_exit_sample_at_ms(
                    exit_timestamp_ms,
                    book_updated_at,
                ));
            } else {
                tracker["completion_pending_durable"] = serde_json::Value::Bool(true);
                tracker["last_collection_status"] = serde_json::json!("completion_pending_durable");
            }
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
        if checkpoint_only {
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
        let exit_at_ms = tracker["exit_timestamp_ms"].as_u64().unwrap_or_default();
        let elapsed_ms = attempted_at_ms.saturating_sub(exit_at_ms);
        let retry_delay_ms = if elapsed_ms < POST_EXIT_INITIAL_CHECKPOINTS_MS[3] {
            POST_EXIT_DEFER_RETRY_MS
        } else {
            POST_EXIT_SAMPLE_INTERVAL_MS
        };
        tracker["next_sample_at_ms"] =
            serde_json::json!(attempted_at_ms.saturating_add(retry_delay_ms));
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
                Ok(())
            }
            .await;
            (event_id, revision, result)
        });
    }

    let mut acknowledged = BTreeMap::new();
    let mut failures = BTreeMap::new();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok((event_id, revision, Ok(()))) => {
                acknowledged.insert(event_id, revision);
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
    acknowledged: &BTreeMap<String, u64>,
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
    fn thirty_day_horizon_uses_bounded_two_minute_extended_cadence() {
        const DAY_MS: u64 = 86_400_000;
        let exit_at = 1_700_000_000_000_u64;
        assert_eq!(
            next_post_exit_sample_at_ms(exit_at, exit_at + 59 * POST_EXIT_SAMPLE_INTERVAL_MS),
            exit_at + POST_EXIT_OBSERVATION_HORIZON_MS
        );
        assert_eq!(
            next_post_exit_sample_at_ms(exit_at, exit_at + POST_EXIT_OBSERVATION_HORIZON_MS),
            exit_at + POST_EXIT_OBSERVATION_HORIZON_MS + POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS
        );
        let thirty_day_samples = maximum_post_exit_tracker_samples(30 * DAY_MS);
        assert!(thirty_day_samples <= MAX_POST_EXIT_TRACKER_SAMPLES);
        assert!(
            1_801 + thirty_day_samples < 32_768,
            "30-day post-exit rows plus the 30-minute fine pre-exit path fit Learning's row bound"
        );
        assert!(post_exit_path_within_storage_budget(
            thirty_day_samples,
            8 * 1024 * 1024,
            64 * 1024 * 1024
        ));
        assert!(!post_exit_path_within_storage_budget(
            MAX_POST_EXIT_TRACKER_SAMPLES + 1,
            1,
            1
        ));
        assert!(!post_exit_path_within_storage_budget(
            1,
            MAX_POST_EXIT_TRACKER_BYTES + 1,
            1
        ));
        assert!(!post_exit_path_within_storage_budget(
            1,
            1,
            MAX_POST_EXIT_ALL_TRACKERS_BYTES + 1
        ));
        let mut schedule = POST_EXIT_INITIAL_CHECKPOINTS_MS.to_vec();
        let mut last_offset = *schedule.last().unwrap();
        while let Some(next) = Some(
            next_post_exit_sample_at_ms(exit_at, exit_at + last_offset).saturating_sub(exit_at),
        )
        .filter(|next| *next <= 30 * DAY_MS)
        {
            assert!(next > last_offset);
            schedule.push(next);
            last_offset = next;
        }
        assert_eq!(last_offset, 30 * DAY_MS);
        assert_eq!(schedule.len(), thirty_day_samples);
        assert!(
            schedule
                .windows(2)
                .all(|pair| pair[1] - pair[0] <= POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS)
        );
        assert_eq!(
            next_post_exit_sample_at_ms(
                exit_at,
                exit_at + POST_EXIT_OBSERVATION_HORIZON_MS + POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS,
            ),
            exit_at + POST_EXIT_OBSERVATION_HORIZON_MS + 2 * POST_EXIT_EXTENDED_SAMPLE_INTERVAL_MS
        );
    }

    #[test]
    fn extended_excursion_uses_original_basis_direction_and_sourced_hypothetical_fee() {
        let quote = |timestamp: u64, bid: f64, ask: f64| {
            serde_json::json!({
                "timestamp":timestamp,"bid":bid,"ask":ask,
                "source_updated_at_ms":timestamp,"source_fresh":true,
                "freshness_contract_version":1,"freshness_max_age_ms":5000,
                "symbol_freshness":{"contract_version":1,"scope":"symbol","state":"fresh","max_age_ms":5000},
                "quote_source_system":"paper_exchange.market_data_cache",
                "quote_source_epoch":"paper-epoch","quote_source_cursor":timestamp,
                "quote_source_record_id":format!("mark-{timestamp}"),
                "fee_schedule_reference":{"status":"matched","quote_timestamp_ms":timestamp,"exit_order_class":"taker","applied_rate":0.01}
            })
        };
        for (direction, path, expected_mfe, expected_mae) in [
            (
                1.0,
                vec![quote(2_000, 110.0, 110.1), quote(3_000, 89.9, 90.0)],
                14.4,
                -5.499,
            ),
            (
                -1.0,
                vec![quote(2_000, 89.9, 90.0), quote(3_000, 109.9, 110.0)],
                14.6,
                -5.6,
            ),
        ] {
            let observation = serde_json::json!({
                "original_entry_notional":200.0,"exit_price":100.0,
                "exit_filled_quantity":2.0,"direction":direction,
                "realized_net_pnl_at_close":10.0,"realized_gross_pnl_at_close":11.0,
                "exit_fees":1.0
            });
            let fee = serde_json::json!({"quote_observations":[[2000],[3000]]});
            let metrics = extended_excursion_metrics(&observation, &path, &fee);
            assert!((metrics["net_mfe_percent"].as_f64().unwrap() - expected_mfe).abs() < 1e-9);
            assert!((metrics["net_mae_percent"].as_f64().unwrap() - expected_mae).abs() < 1e-9);
            assert_eq!(metrics["net_mfe_at_ms"], 2_000);
            assert_eq!(metrics["net_mae_at_ms"], 3_000);
            assert!(
                (metrics["potential_missed_profit_percent"].as_f64().unwrap()
                    - (expected_mfe - 5.0))
                    .abs()
                    < 1e-9
            );
            assert!(
                (metrics["avoided_loss_percent"].as_f64().unwrap() - (5.0 - expected_mae)).abs()
                    < 1e-9
            );
        }
        let unavailable = extended_excursion_metrics(
            &serde_json::json!({
                "original_entry_notional":200.0,"exit_price":100.0,"exit_filled_quantity":2.0,
                "direction":1.0,"realized_net_pnl_at_close":10.0,
                "realized_gross_pnl_at_close":11.0,"exit_fees":1.0
            }),
            &[quote(2_000, 110.0, 110.1)],
            &serde_json::Value::Null,
        );
        assert_eq!(unavailable["net_mfe_percent"], serde_json::Value::Null);
        assert_eq!(
            unavailable["net_missing_reason"],
            "hypothetical_exit_fee_lineage_incomplete"
        );
    }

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
    fn post_exit_scheduler_uses_immediate_checkpoints_then_sixty_second_cadence() {
        let exit_at = 10_000_u64;
        let mut last = exit_at;
        for offset in POST_EXIT_INITIAL_CHECKPOINTS_MS {
            assert_eq!(next_post_exit_sample_at_ms(exit_at, last), exit_at + offset);
            last = exit_at + offset;
        }
        assert_eq!(
            next_post_exit_sample_at_ms(exit_at, exit_at + 5_000),
            exit_at + POST_EXIT_SAMPLE_INTERVAL_MS
        );
        assert_eq!(
            next_post_exit_sample_at_ms(exit_at, exit_at + 60_000),
            exit_at + 120_000
        );
    }

    #[test]
    fn post_exit_scheduler_records_missed_immediate_checkpoints_explicitly() {
        let mut tracker = serde_json::json!({
            "exit_timestamp_ms":1_000,
            "required_checkpoint_offsets_ms":[100,500,1000,5000],
            "observed_checkpoint_offsets_ms":[],
            "missed_checkpoint_offsets_ms":[]
        });
        update_post_exit_checkpoint_coverage(&mut tracker, 1_150);
        assert_eq!(
            tracker["observed_checkpoint_offsets_ms"],
            serde_json::json!([100])
        );
        assert_eq!(
            tracker["missed_checkpoint_offsets_ms"],
            serde_json::json!([])
        );

        update_post_exit_checkpoint_coverage(&mut tracker, 2_101);
        assert_eq!(
            tracker["missed_checkpoint_offsets_ms"],
            serde_json::json!([500, 1000])
        );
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
    async fn production_post_exit_worker_delivers_short_then_long_horizon_revisions() {
        use rsocket_rust::prelude::*;
        use rsocket_rust_transport_websocket::WebsocketServerTransport;

        struct ControlledPaperMarkResponder {
            now_ms: Arc<AtomicU64>,
            next_cursor: Arc<AtomicU64>,
            market_mark_requests: Arc<AtomicU64>,
            fee_schedule_requests: Arc<AtomicU64>,
            fee_schedule_event: serde_json::Value,
            learning_router: Arc<std::sync::Mutex<Option<axum::Router>>>,
            auto_trader_router: Arc<std::sync::Mutex<Option<axum::Router>>>,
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
                if let Ok(command) = serde_json::from_slice::<strategy::ScoutCoordinatorRequest>(
                    request.data().context("request data missing")?.as_ref(),
                ) {
                    let (command, worker_route) = match command {
                        strategy::ScoutCoordinatorRequest::LearningRoute(command) => {
                            (command, false)
                        }
                        strategy::ScoutCoordinatorRequest::WorkerRoute(command) => (command, true),
                        _ => bail!("expected Learning or AutoTrader worker route command"),
                    };
                    use tower::ServiceExt;
                    let is_auto_trader_path = command
                        .path
                        .starts_with("/positions/auto-trader/trade-price-path");
                    let router = if is_auto_trader_path {
                        self.auto_trader_router
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .clone()
                    } else {
                        self.learning_router
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .clone()
                    }
                    .ok_or_else(|| anyhow::anyhow!("test service router is not initialized"))?;
                    let method = match command.method {
                        strategy::ScoutWorkerHttpMethod::Get => "GET",
                        strategy::ScoutWorkerHttpMethod::Post => "POST",
                        strategy::ScoutWorkerHttpMethod::Put => "PUT",
                        strategy::ScoutWorkerHttpMethod::Delete => "DELETE",
                    };
                    let response = router
                        .oneshot(
                            axum::http::Request::builder()
                                .method(method)
                                .uri(&command.path)
                                .header("content-type", "application/json")
                                .body(axum::body::Body::from(serde_json::to_vec(
                                    &command.payload,
                                )?))?,
                        )
                        .await?;
                    let status = response.status().as_u16();
                    let bytes = http_body_util::BodyExt::collect(response.into_body())
                        .await?
                        .to_bytes();
                    let body = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                        serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
                    });
                    let route_result = strategy::ScoutCoordinatorRouteResult {
                        request_id: command.request_id,
                        status,
                        body,
                    };
                    let response = if worker_route {
                        strategy::ScoutCoordinatorResponse::WorkerRoute(route_result)
                    } else {
                        strategy::ScoutCoordinatorResponse::LearningRoute(route_result)
                    };
                    return Ok(Some(
                        Payload::builder()
                            .set_data(serde_json::to_vec(&response)?)
                            .build(),
                    ));
                }
                let request: crate::service_rpc::RpcRequest = serde_json::from_slice(
                    request.data().context("request data missing")?.as_ref(),
                )?;
                let response = if request.path.starts_with("/internal/market-mark?") {
                    self.market_mark_requests.fetch_add(1, Ordering::AcqRel);
                    let timestamp = self.now_ms.load(Ordering::Acquire);
                    let cursor = self.next_cursor.fetch_add(1, Ordering::AcqRel) + 1;
                    let symbol = request
                        .path
                        .split("symbol=")
                        .nth(1)
                        .and_then(|value| value.split('&').next())
                        .unwrap_or_default();
                    let (bid, ask, source_epoch, source_record_prefix) = if symbol == "USDT-USD" {
                        (0.999, 1.001, "paper-test-fx-epoch", "paper-test-fx")
                    } else {
                        (100.0, 100.02, "paper-test-epoch-60m", "paper-test-book")
                    };
                    serde_json::json!({
                        "status": 200,
                        "body": {
                            "symbol": symbol,
                            "bid": bid,
                            "ask": ask,
                            "mid": (bid+ask)/2.0,
                            "updated_at_ms": timestamp,
                            "source_system": "paper_exchange.market_data_cache",
                            "source_epoch": source_epoch,
                            "source_cursor": cursor,
                            "source_record_id": format!("{source_record_prefix}-{cursor}"),
                            "symbol_freshness": {
                                "contract_version": 1,
                                "scope": "symbol",
                                "state": "fresh",
                                "max_age_ms": 5_000,
                                "timestamp_field": "updated_at_ms"
                            }
                        }
                    })
                } else if request
                    .path
                    .starts_with("/internal/financial/fee-schedules?")
                {
                    self.fee_schedule_requests.fetch_add(1, Ordering::AcqRel);
                    let timestamp = request
                        .path
                        .split("at_utc_ms=")
                        .nth(1)
                        .and_then(|value| value.split('&').next())
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or_default();
                    let mut schedule = self.fee_schedule_event.clone();
                    schedule["status"] = serde_json::json!("matched");
                    serde_json::json!({
                        "status":200,
                        "body":{
                            "schema_version":"paper_exchange_financial_evidence:v1",
                            "captured_at_utc_ms":timestamp,
                            "ledger_epoch":"paper-test-fee-ledger",
                            "observed_max_cursor":1,
                            "schedules":[schedule]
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

        struct RestoreLearningRouteEndpoints {
            learning: Option<std::ffi::OsString>,
            auto_trader: Option<std::ffi::OsString>,
            state_file: Option<std::ffi::OsString>,
        }
        impl Drop for RestoreLearningRouteEndpoints {
            fn drop(&mut self) {
                unsafe {
                    match self.learning.take() {
                        Some(value) => std::env::set_var("LEARNING_RSOCKET_URL", value),
                        None => std::env::remove_var("LEARNING_RSOCKET_URL"),
                    }
                    match self.auto_trader.take() {
                        Some(value) => std::env::set_var("AUTO_TRADER_RSOCKET_URL", value),
                        None => std::env::remove_var("AUTO_TRADER_RSOCKET_URL"),
                    }
                    match self.state_file.take() {
                        Some(value) => std::env::set_var("AUTO_TRADER_STATE_FILE", value),
                        None => std::env::remove_var("AUTO_TRADER_STATE_FILE"),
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
        let _restore_learning_routes = RestoreLearningRouteEndpoints {
            learning: std::env::var_os("LEARNING_RSOCKET_URL"),
            auto_trader: std::env::var_os("AUTO_TRADER_RSOCKET_URL"),
            state_file: std::env::var_os("AUTO_TRADER_STATE_FILE"),
        };

        let now_ms = Arc::new(AtomicU64::new(1_700_000_060_000));
        let next_cursor = Arc::new(AtomicU64::new(2_000));
        let market_mark_requests = Arc::new(AtomicU64::new(0));
        let fee_schedule_requests = Arc::new(AtomicU64::new(0));
        let exit_timestamp_ms = 1_700_000_000_000_u64;
        let fee_schedule_event = serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "event_type":"fee_schedule",
            "event_id":"paper-fee-schedule:fixture-fees:v1:BTC-USDT",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"paper-test-fee-epoch",
            "source_cursor":1,
            "source_record_id":"configured-fee-schedule:fixture-fees:v1:BTC-USDT",
            "source_timestamp_utc_ms":exit_timestamp_ms-3_600_000,
            "fee_schedule_id":"fixture-fees",
            "fee_schedule_version":"v1",
            "symbol":"BTC-USDT",
            "effective_from_utc_ms":exit_timestamp_ms-3_600_000,
            "effective_to_utc_ms":null,
            "maker_rate":0.001,
            "taker_rate":0.001
        });
        let learning_database_path = std::env::temp_dir().join(format!(
            "auto-trader-post-exit-learning-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        let learning_router = Arc::new(std::sync::Mutex::new(Some(
            learning::router(learning_database_path.clone())
                .expect("real Learning router accepts test observations"),
        )));
        let auto_trader_router = Arc::new(std::sync::Mutex::new(None));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let responder = ControlledPaperMarkResponder {
            now_ms: Arc::clone(&now_ms),
            next_cursor,
            market_mark_requests: Arc::clone(&market_mark_requests),
            fee_schedule_requests: Arc::clone(&fee_schedule_requests),
            fee_schedule_event: fee_schedule_event.clone(),
            learning_router: Arc::clone(&learning_router),
            auto_trader_router: Arc::clone(&auto_trader_router),
        };
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(ControlledPaperMarkResponder {
                    now_ms: Arc::clone(&responder.now_ms),
                    next_cursor: Arc::clone(&responder.next_cursor),
                    market_mark_requests: Arc::clone(&responder.market_mark_requests),
                    fee_schedule_requests: Arc::clone(&responder.fee_schedule_requests),
                    fee_schedule_event: responder.fee_schedule_event.clone(),
                    learning_router: Arc::clone(&responder.learning_router),
                    auto_trader_router: Arc::clone(&responder.auto_trader_router),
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
            std::env::set_var("LEARNING_RSOCKET_URL", format!("ws://{address}"));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;

        let trade_id = "paper-test-trade-60m";
        let event_id = format!("exit-timing:{trade_id}");
        let concurrent_trade_id = "paper-test-trade-60m-concurrent";
        let concurrent_event_id = format!("exit-timing:{concurrent_trade_id}");
        let path_epoch = "active-path-epoch";
        let observe_at_ms = exit_timestamp_ms + 2 * POST_EXIT_OBSERVATION_HORIZON_MS;
        let pre_exit_path = (0..=30 * 60_u64)
            .map(|second| {
                let timestamp = exit_timestamp_ms - 30 * 60_000 + second * 1_000;
                let mut quote = executable_path_sample(timestamp, timestamp);
                // Path sequence is the contiguous per-trade recorder sequence,
                // independent of the source quote timestamp/cursor.
                quote["sequence"] = serde_json::json!(second + 1);
                quote["freshness_contract_version"] = serde_json::json!(1);
                quote["freshness_max_age_ms"] = serde_json::json!(500);
                quote["fee_schedule_reference"] = serde_json::json!({
                    "status":"matched","quote_timestamp_ms":timestamp,"symbol":"BTC-USDT",
                    "fee_schedule_id":"fixture-fees","fee_schedule_version":"v1",
                    "exit_order_class":"taker","applied_rate":0.001,"fee_currency":"USDT",
                    "fee_currency_conversion":null,"schedule_event":fee_schedule_event
                });
                quote["quote_currency_fx"] = serde_json::json!({
                    "schema_version":1,"status":"source_backed","currency":"USDT","symbol":"USDT-USD",
                    "timestamp_ms":timestamp,"bid":0.999,"ask":1.001,"source_updated_at_ms":timestamp,
                    "freshness_max_age_ms":5_000,"source_fresh":true,
                    "source_system":"paper_exchange.market_data_cache","source_epoch":"paper-test-fx-epoch",
                    "source_cursor":second+1,"source_record_id":format!("paper-test-fx-{}",second+1)
                });
                quote
            })
            .collect::<Vec<_>>();
        let mut state = super::strategy_cleanup_integration_tests::test_state(Settings::default());
        let settings_path = std::env::temp_dir().join(format!(
            "auto-trader-post-exit-60m-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        state.settings_path = settings_path.clone();
        state.dated_carry_path = settings_path.clone();
        let entry_context = serde_json::json!({
            "trade_id":trade_id,
            "lifecycle_identity":{
                "schema_version":1,
                "opportunity_id":"paper-test-opportunity-60m",
                "episode_id":"paper-test-episode-60m",
                "trade_id":trade_id
            },
            "quantity":1.0,"average_price":100.0,"fees":0.1,
            "timestamp_ms":exit_timestamp_ms-30*60_000,
            "initial_entry_notional":100.0,"total_fees_paid":0.2,
            "entry_fill_costs_complete":true,"entry_fill_ids":["entry-fill-60m"],
            "entry_fee_currencies":["USDT"],
            "entry_fill_links":[{
                "fill_id":"entry-fill-60m","timestamp_ms":exit_timestamp_ms-30*60_000,
                "side":"buy","quantity":1.0,"execution_price":100.0,
                "decision_timestamp_ms":exit_timestamp_ms-3_600_001,
                "decision_price":100.0,"decision_mid_price":100.0,"slippage":0.0,"slippage_bps":0.0,
                "paper_exchange_fee_amount":-0.1,"paper_exchange_fee_currency":"USDT",
                "paper_exchange_fee_schedule_id":"fixture-fees","paper_exchange_fee_schedule_version":"v1",
                "paper_exchange_fee_order_class":"taker","paper_exchange_fee_schedule_evidence":fee_schedule_event
            }]
        });
        let exit_fill_evidence = serde_json::json!({
            "fees_complete":true,
            "fills":[{
                "timestamp_ms":exit_timestamp_ms,"side":"sell","quantity":1.0,"execution_price":100.0,
                "decision_timestamp_ms":exit_timestamp_ms-1,
                "decision_price":100.0,"decision_mid_price":100.0,"slippage":0.0,"slippage_bps":0.0,
                "fee_currency":"USDT",
                "paper_exchange_fee_amount":-0.1,"paper_exchange_fee_currency":"USDT",
                "paper_exchange_fee_schedule_id":"fixture-fees","paper_exchange_fee_schedule_version":"v1",
                "paper_exchange_fee_order_class":"taker","paper_exchange_fee_schedule_evidence":fee_schedule_event
            }]
        });
        {
            let mut settings = state.settings.lock().await;
            let mut tracker = serde_json::json!({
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
                "exit_fees":0.1,
                "exit_filled_quantity":1.0,
                "effective_stop_loss_percent":0.5,
                "effective_take_profit_percent":0.8,
                "pre_exit_price_path":[],
                "pre_exit_price_path_evidence":{
                    "schema_version":1,
                    "trade_id":trade_id,
                    "active_path_epoch":path_epoch,
                    "total_sample_count":30 * 60 + 1,
                    "complete":true,
                    "continuity_complete":true,
                    "identity_complete":true,
                    "event_driven_metrics_complete":true,
                    "event_driven_sample_count":30 * 60 + 1,
                    "event_driven_maximum_gap_ms":1_000,
                    "gross_executable_mfe_percent":-0.1,
                    "gross_executable_mae_percent":-0.1,
                    "gross_mfe_at_ms":exit_timestamp_ms-30*60_000,
                    "gross_mae_at_ms":exit_timestamp_ms-30*60_000,
                    "net_excursion_complete":true,
                    "net_excursion_status":"complete_for_source_costed_samples",
                    "net_executable_mfe_percent":-0.2999,
                    "net_executable_mae_percent":-0.2999
                },
                "original_entry_notional":100.0,
                "realized_net_pnl_at_close":0.0,
                "realized_gross_pnl_at_close":0.2,
                "counterfactual_exit_fee_attribution":null,
                "exit_fill_evidence":null,
                "realized_r_evidence":{"status":"complete"},
                "independent_reconciliation":{"status":"reconciled"},
                "exit_timestamp_ms":exit_timestamp_ms,
                "observe_at_ms":observe_at_ms,
                "required_checkpoint_offsets_ms":POST_EXIT_INITIAL_CHECKPOINTS_MS,
                "observed_checkpoint_offsets_ms":[],
                "missed_checkpoint_offsets_ms":[],
                "next_sample_at_ms":exit_timestamp_ms + POST_EXIT_INITIAL_CHECKPOINTS_MS[0],
                "price_path":[],
                "entry_context":null,
                "strategy_decision":{}
            });
            tracker["entry_context"] = entry_context;
            tracker["exit_fill_evidence"] = exit_fill_evidence;
            tracker["pre_exit_price_path"] = serde_json::json!(pre_exit_path);
            let mut concurrent = tracker.clone();
            concurrent["event_id"] = serde_json::json!(concurrent_event_id);
            concurrent["trade_id"] = serde_json::json!(concurrent_trade_id);
            concurrent["decision_id"] = serde_json::json!("paper-test-decision-60m-concurrent");
            concurrent["canonical_lifecycle_identity"]["trade_id"] =
                serde_json::json!(concurrent_trade_id);
            concurrent["canonical_lifecycle_identity"]["opportunity_id"] =
                serde_json::json!("paper-test-opportunity-60m-concurrent");
            concurrent["canonical_lifecycle_identity"]["episode_id"] =
                serde_json::json!("paper-test-episode-60m-concurrent");
            concurrent["entry_context"]["entry_fill_ids"] =
                serde_json::json!(["entry-fill-60m-concurrent"]);
            concurrent["entry_context"]["entry_fill_links"][0]["fill_id"] =
                serde_json::json!("entry-fill-60m-concurrent");
            settings.post_exit_observations.push(concurrent);
            settings.post_exit_observations.push(tracker);
        }

        for (index, offset) in POST_EXIT_INITIAL_CHECKPOINTS_MS.into_iter().enumerate() {
            now_ms.store(exit_timestamp_ms + offset, Ordering::Release);
            let marks_before = market_mark_requests.load(Ordering::Acquire);
            let fees_before = fee_schedule_requests.load(Ordering::Acquire);
            collect_due_post_exit_observations_with_clock(&state, || {
                now_ms.load(Ordering::Acquire)
            })
            .await
            .expect("production worker collects each immediate source-backed checkpoint");
            assert_eq!(
                market_mark_requests.load(Ordering::Acquire),
                marks_before + 2
            );
            assert_eq!(
                fee_schedule_requests.load(Ordering::Acquire),
                fees_before + 1
            );
            let settings = state.settings.lock().await;
            let tracker = settings
                .post_exit_observations
                .iter()
                .find(|observation| observation["event_id"] == event_id)
                .expect("tracker remains pending through its immediate observations");
            assert_eq!(tracker["price_path"].as_array().unwrap().len(), index + 1);
            assert_eq!(
                tracker["observed_checkpoint_offsets_ms"]
                    .as_array()
                    .unwrap()
                    .len(),
                index + 1
            );
            let concurrent = settings
                .post_exit_observations
                .iter()
                .find(|item| item["event_id"] == concurrent_event_id)
                .expect("the overlapping same-symbol lifecycle is sampled in the same pass");
            assert_eq!(
                concurrent["price_path"].as_array().unwrap().len(),
                index + 1
            );
        }

        for minute in 1..=60_u64 {
            let timestamp = exit_timestamp_ms + minute * POST_EXIT_SAMPLE_INTERVAL_MS;
            now_ms.store(timestamp, Ordering::Release);
            let marks_before = market_mark_requests.load(Ordering::Acquire);
            let fees_before = fee_schedule_requests.load(Ordering::Acquire);
            collect_due_post_exit_observations_with_clock(&state, || {
                now_ms.load(Ordering::Acquire)
            })
            .await
            .expect("production post-exit worker accepts each fresh controlled Paper mark");
            assert_eq!(
                market_mark_requests.load(Ordering::Acquire),
                marks_before + 2
            );
            assert_eq!(
                fee_schedule_requests.load(Ordering::Acquire),
                fees_before + 1
            );
            if minute < 60 {
                let settings = state.settings.lock().await;
                let tracker = settings
                    .post_exit_observations
                    .iter()
                    .find(|observation| observation["event_id"] == event_id)
                    .expect("tracker remains pending until the 60-minute boundary");
                assert_eq!(
                    tracker["price_path"].as_array().unwrap().len(),
                    POST_EXIT_INITIAL_CHECKPOINTS_MS.len() + minute as usize
                );
                assert_eq!(tracker["observe_at_ms"], observe_at_ms);
                assert_eq!(
                    tracker["extended_excursion"]["sample_count"],
                    POST_EXIT_INITIAL_CHECKPOINTS_MS.len() as u64 + minute
                );
                assert_eq!(tracker["collection_status"], "collecting");
                assert!(tracker["elapsed_observation_ms"].as_u64().unwrap() > 0);
                assert!(tracker["collection_progress_percent"].as_f64().unwrap() > 0.0);
            }
        }

        unsafe {
            std::env::set_var("AUTO_TRADER_STATE_FILE", &settings_path);
            std::env::set_var("AUTO_TRADER_RSOCKET_URL", format!("ws://{address}"));
        }
        *auto_trader_router
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(
            axum::Router::new()
                .route(
                    "/positions/auto-trader/trade-price-path",
                    axum::routing::get(get_trade_price_path),
                )
                .with_state(state.clone()),
        );
        publish_exit_timing_feedback(&state)
            .await
            .expect("the independently complete 60-minute window reaches Learning early");
        {
            let settings = state.settings.lock().await;
            assert!(
                settings
                    .post_exit_observations
                    .iter()
                    .any(|item| item["event_id"] == event_id)
            );
            assert_eq!(
                settings
                    .post_exit_adaptation_history
                    .iter()
                    .find(|item| item["event_id"] == event_id)
                    .unwrap()["delivery_status"],
                "acknowledged"
            );
        }
        let learning_connection = rusqlite::Connection::open(&learning_database_path).unwrap();
        let checkpoint_payload: String = learning_connection
            .query_row(
                "SELECT payload FROM learning_exit_timing_observations WHERE id=?1",
                [event_id.as_str()],
                |row| row.get(0),
            )
            .expect("Learning persists the shorter complete horizon before final completion");
        let checkpoint: serde_json::Value = serde_json::from_str(&checkpoint_payload).unwrap();
        assert_eq!(checkpoint["observation_revision"], 1);
        assert_eq!(checkpoint["horizon_ms"], POST_EXIT_OBSERVATION_HORIZON_MS);
        assert_eq!(checkpoint["direction"], 1.0);
        drop(learning_connection);

        for minute in (62..=120_u64).step_by(2) {
            let timestamp = exit_timestamp_ms + minute * POST_EXIT_SAMPLE_INTERVAL_MS;
            now_ms.store(timestamp, Ordering::Release);
            let marks_before = market_mark_requests.load(Ordering::Acquire);
            let fees_before = fee_schedule_requests.load(Ordering::Acquire);
            collect_due_post_exit_observations_with_clock(&state, || {
                now_ms.load(Ordering::Acquire)
            })
            .await
            .expect("the longer cadence continues through the strategy horizon");
            assert_eq!(
                market_mark_requests.load(Ordering::Acquire),
                marks_before + 2
            );
            assert_eq!(
                fee_schedule_requests.load(Ordering::Acquire),
                fees_before + 1
            );
            if minute < 120 {
                let settings = state.settings.lock().await;
                let tracker = settings
                    .post_exit_observations
                    .iter()
                    .find(|item| item["event_id"] == event_id)
                    .expect("longer observation continues after short Learning consumption");
                assert_eq!(tracker["observe_at_ms"], observe_at_ms);
                assert_eq!(
                    tracker["price_path"].as_array().unwrap().last().unwrap()["timestamp"],
                    timestamp
                );
                let concurrent = settings
                    .post_exit_observations
                    .iter()
                    .find(|item| item["event_id"] == concurrent_event_id)
                    .expect("concurrent position retains an independent continuation");
                assert_eq!(
                    concurrent["price_path"].as_array().unwrap().last().unwrap()["timestamp"],
                    timestamp
                );
            }
        }

        let settings = state.settings.lock().await.clone();
        assert!(
            settings
                .post_exit_observations
                .iter()
                .all(|observation| observation["event_id"] != event_id),
            "the production worker completes and retires the two-hour tracker"
        );
        assert!(
            settings
                .post_exit_observations
                .iter()
                .all(|observation| observation["event_id"] != concurrent_event_id)
        );
        assert_eq!(
            settings
                .post_exit_adaptation_history
                .iter()
                .filter(
                    |item| item["trade_id"] == trade_id || item["trade_id"] == concurrent_trade_id
                )
                .count(),
            2,
            "concurrent positions retain separate excursion histories"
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
        assert_eq!(
            completed["horizon_ms"],
            2 * POST_EXIT_OBSERVATION_HORIZON_MS
        );
        assert_eq!(completed["price_path_evidence"]["complete"], true);
        assert_eq!(completed["collection_status"], "complete");
        assert_eq!(completed["collection_progress_percent"], 100.0);
        let completed_path = completed["price_path"].as_array().unwrap();
        assert_eq!(
            completed_path.len(),
            POST_EXIT_INITIAL_CHECKPOINTS_MS.len() + 60 + 30
        );
        assert_eq!(
            completed_path.first().unwrap()["timestamp"],
            exit_timestamp_ms + POST_EXIT_INITIAL_CHECKPOINTS_MS[0]
        );
        assert_eq!(
            completed_path.last().unwrap()["timestamp"],
            observe_at_ms,
            "the final source sample lands exactly on the configured longer horizon"
        );
        assert_eq!(
            completed["price_path_evidence"]["maximum_allowed_gap_ms"],
            120_000
        );
        assert_eq!(
            completed["price_path_evidence"]["required_checkpoint_offsets_ms"],
            serde_json::json!(POST_EXIT_INITIAL_CHECKPOINTS_MS)
        );
        assert_eq!(
            completed["price_path_evidence"]["observed_checkpoint_offsets_ms"],
            serde_json::json!(POST_EXIT_INITIAL_CHECKPOINTS_MS)
        );
        assert_eq!(
            completed["price_path_evidence"]["missing_checkpoint_offsets_ms"],
            serde_json::json!([])
        );
        assert!(
            settings
                .exit_timing_feedback_outbox
                .iter()
                .any(|event| event["event_id"] == event_id)
        );

        persist_durable_settings_snapshot(&settings_path, &settings)
            .expect("the full controlled two-hour path persists in the existing snapshot");
        let path_connection = rusqlite::Connection::open(&settings_path).unwrap();
        let pre_exit_segments: (i64, i64) = path_connection
            .query_row(
                "SELECT COUNT(*),COALESCE(MIN(complete),0) FROM trade_price_path_segments WHERE trade_id=?1",
                [trade_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let post_exit_segments: (i64, i64) = path_connection
            .query_row(
                "SELECT COUNT(*),COALESCE(MIN(complete),0) FROM trade_price_path_post_exit_segments WHERE trade_id=?1 AND event_id=?2",
                rusqlite::params![trade_id, event_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let replay_context_count: i64 = path_connection
            .query_row(
                "SELECT COUNT(*) FROM trade_price_path_replay_context WHERE trade_id=?1",
                [trade_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            replay_context_count, 1,
            "a complete closed path should be backfill-recoverable; pre_exit_segments={pre_exit_segments:?}, post_exit_segments={post_exit_segments:?}"
        );
        let (replay_event_id, replay_context_payload): (String, String) = path_connection
            .query_row(
                "SELECT event_id,payload FROM trade_price_path_replay_context WHERE trade_id=?1",
                [trade_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("completed replay context is committed with the pending Learning outbox");
        let replay_context: serde_json::Value =
            serde_json::from_str(&replay_context_payload).unwrap();
        assert_eq!(replay_event_id, event_id);
        assert_eq!(replay_context["event_id"], event_id);
        assert_eq!(replay_context["trade_id"], trade_id);
        assert_eq!(
            replay_context["pre_exit_price_path_evidence"]["complete"],
            true
        );
        assert_eq!(
            replay_context["pre_exit_price_path_evidence"]["net_excursion_complete"],
            true
        );
        drop(path_connection);
        let persisted_before_learning = read_settings_database(&settings_path)
            .unwrap()
            .expect("the two-hour settings snapshot reloads before Learning delivery");
        assert!(
            persisted_before_learning
                .exit_timing_feedback_outbox
                .iter()
                .any(|item| item["event_id"] == replay_event_id)
        );
        assert_eq!(
            persisted_before_learning.post_exit_adaptation_history[0]["price_path"]
                .as_array()
                .unwrap()
                .len(),
            POST_EXIT_INITIAL_CHECKPOINTS_MS.len() + 60 + 30
        );

        // Route the completed outbox event through the real Learning router.
        // Learning hydrates both path scopes back through AutoTrader's real
        // durable path endpoint before acknowledging its SQLite insert.
        unsafe {
            std::env::set_var("AUTO_TRADER_STATE_FILE", &settings_path);
            std::env::set_var("AUTO_TRADER_RSOCKET_URL", format!("ws://{address}"));
        }
        *auto_trader_router
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(
            axum::Router::new()
                .route(
                    "/positions/auto-trader/trade-price-path",
                    axum::routing::get(get_trade_price_path),
                )
                .with_state(state.clone()),
        );
        publish_exit_timing_feedback(&state)
            .await
            .expect("the longer completed revision is durably delivered to Learning");
        {
            let settings = state.settings.lock().await;
            assert!(
                settings
                    .exit_timing_feedback_outbox
                    .iter()
                    .all(|event| event["event_id"] != event_id),
                "Learning's durable acknowledgment retires the delivery outbox row"
            );
            assert_eq!(
                settings
                    .post_exit_adaptation_history
                    .iter()
                    .find(|event| event["event_id"] == event_id)
                    .unwrap()["delivery_status"],
                "acknowledged"
            );
            assert_eq!(
                settings
                    .post_exit_adaptation_history
                    .iter()
                    .find(|event| event["event_id"] == event_id)
                    .unwrap()["price_path"]
                    .as_array()
                    .unwrap()
                    .len(),
                POST_EXIT_INITIAL_CHECKPOINTS_MS.len() + 60 + 30
            );
        }
        let learning_connection = rusqlite::Connection::open(&learning_database_path).unwrap();
        let learning_payload: String = learning_connection
            .query_row(
                "SELECT payload FROM learning_exit_timing_observations WHERE id=?1",
                [event_id.as_str()],
                |row| row.get(0),
            )
            .expect("Learning persists the completed excursion observation before ack");
        let learning_observation: serde_json::Value =
            serde_json::from_str(&learning_payload).unwrap();
        assert_eq!(learning_observation["event_id"], event_id);
        assert_eq!(learning_observation["observation_revision"], 2);
        assert_eq!(
            learning_observation["horizon_ms"],
            2 * POST_EXIT_OBSERVATION_HORIZON_MS
        );
        assert_eq!(
            learning_observation["extended_excursion"]["sample_count"],
            94
        );
        assert_eq!(
            learning_observation["extended_excursion"]["net_status"],
            "source_costed"
        );
        assert!(learning_observation["extended_excursion"]["net_mfe_percent"].is_number());
        assert!(learning_observation["extended_excursion"]["net_mae_percent"].is_number());
        let durable_event_count: i64 = learning_connection
            .query_row(
                "SELECT COUNT(*) FROM learning_exit_timing_observations WHERE id IN (?1,?2)",
                rusqlite::params![event_id.as_str(), concurrent_event_id.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            durable_event_count, 2,
            "two positions remain two Learning samples despite two horizon revisions each"
        );
        let concurrent_learning_payload: String = learning_connection
            .query_row(
                "SELECT payload FROM learning_exit_timing_observations WHERE id=?1",
                [concurrent_event_id.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        let concurrent_learning: serde_json::Value =
            serde_json::from_str(&concurrent_learning_payload).unwrap();
        assert_eq!(concurrent_learning["observation_revision"], 2);
        assert_eq!(
            concurrent_learning["extended_excursion"]["net_status"],
            "source_costed"
        );
        assert_eq!(learning_observation["direction"], 1.0);
        assert_eq!(learning_observation["extended_excursion"]["net_status"], "source_costed");
        let restored = read_settings_database(&settings_path)
            .unwrap()
            .expect("the full two-hour post-exit observation restores from SQLite");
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
            POST_EXIT_INITIAL_CHECKPOINTS_MS.len() + 60 + 30
        );
        assert!(
            restored
                .post_exit_adaptation_history
                .iter()
                .any(|item| item["trade_id"] == concurrent_trade_id)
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

        let failures =
            BTreeMap::from([("event-a".to_owned(), (1, "Learning rejected event".into()))]);
        apply_exit_timing_feedback_results(&mut settings, &BTreeMap::new(), &failures, 2_100);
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
    fn compact_exit_timing_outbox_rehydrates_exact_causal_payload() {
        let payload = serde_json::json!({
            "event_id": "exit-event-1",
            "observation_revision": 2,
            "created_at_ms": 1_000,
            "symbol": "BTC-USDT",
            "trade_id": "trade-1",
            "price_path": [{
                "timestamp": 1_001,
                "bid": 99.0,
                "ask": 100.0,
                "sequence": 7,
                "quote_source_system": "paper_exchange.market_data_cache",
                "quote_source_epoch": "epoch-1",
                "quote_source_cursor": 9,
                "quote_source_record_id": "quote-9"
            }],
            "price_path_evidence": {"complete": true, "source_identity": "epoch-1:9"},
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
        assert_eq!(ready[0]["price_path"], payload["price_path"]);
        assert_eq!(
            ready[0]["price_path_evidence"],
            payload["price_path_evidence"]
        );
        assert_eq!(
            ready[0]["price_path"][0]["quote_source_record_id"],
            payload["price_path"][0]["quote_source_record_id"]
        );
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
