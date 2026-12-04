async fn receive_scout_markout(
    State(service): State<ServiceState>,
    Json(markout): Json<ScoutMarkoutRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    if !is_liquid_scout_symbol(&markout.symbol) {
        return Ok(StatusCode::NO_CONTENT);
    }
    let instance = {
        let mut state = service.scout.data.lock().await;
        ensure_scout_instance_loaded(&mut state, &service.scout.path, &markout.decision_id)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    };
    let Some(instance) = instance else {
        return Ok(StatusCode::NO_CONTENT);
    };
    let mut observation = scout_markout_observation(&instance, &markout);
    let markout_observation_valid = observation.is_some();
    if observation.is_none() && instance["structure_attribution"]["catalogue_id"] == "REV-SFP" {
        observation = Some(serde_json::json!({
            "kind":"rev_sfp_trial",
            "evaluated_timestamp_ms":markout.evaluated_timestamp_ms,
            "scout_path_evidence":persisted_scout_path_evidence(markout.scout_path_evidence.as_ref())
        }));
    }
    if let Some(observation) = observation.as_mut() {
        let quote_path = fetch_scout_source_quote_path(&markout).await;
        let entry_at = quote_path["entryQuote"]["timestampMs"]
            .as_u64()
            .unwrap_or(markout.signal_timestamp_ms);
        let exit_at = quote_path["exitQuote"]["timestampMs"]
            .as_u64()
            .unwrap_or(markout.evaluated_timestamp_ms);
        let quote_currency = markout.symbol.split_once('-').map(|(_, quote)| quote);
        let quote_fx_path =
            if let Some(currency) = quote_currency.filter(|currency| *currency != "USD") {
                let mut fx_markout = markout.clone();
                fx_markout.symbol = format!("{currency}-USD");
                fetch_scout_source_quote_path(&fx_markout).await
            } else {
                serde_json::json!({
                    "schemaVersion": 1,
                    "status": "not_required",
                    "currency": "USD",
                    "reason": "quote_currency_is_usd"
                })
            };
        observation["sourceQuotePath"] = quote_path;
        observation["quoteFxPath"] = quote_fx_path;
        observation["modeledExecutionCostEvidence"] =
            fetch_scout_modeled_fee_evidence(&markout.symbol, entry_at, exit_at).await;
        let executable_arm_evidence =
            scout_executable_arm_evidence(&instance, &markout, observation);
        observation["executable_arm_evidence"] =
            serde_json::to_value(executable_arm_evidence).unwrap_or(serde_json::Value::Null);
        if let Some(request) = rev_sfp_alternative_arm_request(&instance, &markout, observation) {
            observation["revSfpAlternativeArmRequest"] =
                serde_json::to_value(request).unwrap_or(serde_json::Value::Null);
        }
        if instance["scout_execution_assignment_receipts"].is_array() {
            observation["scoutExecutionAssignmentReceipts"] =
                instance["scout_execution_assignment_receipts"].clone();
        }
    }
    let structure_cost_lineage_complete = observation
        .as_ref()
        .is_some_and(|observation| scout_structure_cost_lineage_complete(observation, &markout));
    let rev_sfp_arm_attribution = observation.as_ref().and_then(|observation| {
        serde_json::from_value::<RevSfpAlternativeArmRequest>(
            observation["revSfpAlternativeArmRequest"].clone(),
        )
        .ok()
        .map(|request| request.attribution)
    });
    let executable_arm_evidence = observation.as_ref().and_then(|observation| {
        serde_json::from_value::<strategies::ExecutableAlternativeEvidence>(
            observation["executable_arm_evidence"].clone(),
        )
        .ok()
    });
    if let Some(observation) = observation {
        record_scout_markout_observation(&service, &markout.decision_id, observation).await?;
    }
    if markout.observation_only && !markout_observation_valid {
        return Ok(StatusCode::NO_CONTENT);
    }
    let Some(mut outcome) = scout_outcome_from_markout(&instance, markout) else {
        return Ok(StatusCode::NO_CONTENT);
    };
    outcome.executable_arm_evidence = executable_arm_evidence;
    attach_rev_sfp_arm_attribution(&mut outcome, rev_sfp_arm_attribution);
    if outcome.structure_attribution.is_some()
        && !structure_cost_lineage_complete
        && !matches!(
            outcome.structure_evidence_disposition.as_deref(),
            Some("stale" | "mismatched" | "unsupported")
        )
    {
        outcome.structure_evidence_disposition = Some("incomplete".to_owned());
    }
    if outcome.exit_scenario.starts_with("horizon-") {
        return receive_scout_horizon_outcome(&service, outcome).await;
    }
    receive_scout_outcome(State(service), Json(outcome)).await
}

async fn fetch_scout_source_quote_path(markout: &ScoutMarkoutRequest) -> serde_json::Value {
    let unavailable = |reason: &str| {
        serde_json::json!({
            "schemaVersion": 1,
            "status": "unavailable",
            "reason": reason,
            "symbol": markout.symbol,
            "entryQuote": null,
            "exitQuote": null,
            "coverage": null,
        })
    };
    let Some(endpoint) = std::env::var("PAPER_EXCHANGE_RSOCKET_URL")
        .ok()
        .filter(|value| value.starts_with("ws://") || value.starts_with("wss://"))
    else {
        return unavailable("paper_exchange_endpoint_missing_or_invalid");
    };
    let mut after_cursor = 0_i64;
    let mut evidence = Vec::new();
    let mut contract = None;
    let mut retention_ms = None;
    let mut sample_interval_ms = None;
    let mut freshness_max_age_ms = None;
    let mut truncated = false;
    for page_index in 0..128 {
        let response = strategies::request_scout_service_route_with_timeouts(
            &endpoint,
            &strategies::ScoutCoordinatorRouteCommand {
                request_id: format!(
                    "scout-mark-path:{}:{}:{page_index}",
                    markout.decision_id, markout.evaluated_timestamp_ms
                ),
                strategy: None,
                method: strategies::ScoutWorkerHttpMethod::Get,
                path: format!(
                    "/internal/market-mark-evidence?symbol={}&after_cursor={after_cursor}&limit=500",
                    markout.symbol
                ),
                payload: serde_json::Value::Null,
            },
            std::time::Duration::from_secs(3),
            std::time::Duration::from_secs(3),
        )
        .await;
        let Ok(response) = response else {
            return unavailable("paper_exchange_market_mark_evidence_request_failed");
        };
        if !(200..300).contains(&response.status) {
            return unavailable("paper_exchange_market_mark_evidence_request_rejected");
        }
        let body = response.body;
        let Some(rows) = body["evidence"].as_array() else {
            return unavailable("paper_exchange_market_mark_evidence_malformed");
        };
        let (
            Some(contract_version),
            Some(page_retention),
            Some(page_interval),
            Some(page_freshness),
        ) = (
            body["contract_version"].as_u64(),
            body["retention_ms"].as_u64(),
            body["sample_interval_ms"].as_u64(),
            body["freshness_max_age_ms"].as_u64(),
        )
        else {
            return unavailable("paper_exchange_market_mark_evidence_contract_missing");
        };
        if contract.is_some_and(|value| value != contract_version)
            || retention_ms.is_some_and(|value| value != page_retention)
            || sample_interval_ms.is_some_and(|value| value != page_interval)
            || freshness_max_age_ms.is_some_and(|value| value != page_freshness)
        {
            return unavailable("paper_exchange_market_mark_evidence_contract_changed_during_scan");
        }
        contract = Some(contract_version);
        retention_ms = Some(page_retention);
        sample_interval_ms = Some(page_interval);
        freshness_max_age_ms = Some(page_freshness);
        evidence.extend(rows.iter().cloned());
        if body["has_more"] != true {
            break;
        }
        let Some(next_cursor) = body["next_cursor"]
            .as_i64()
            .filter(|cursor| *cursor > after_cursor)
        else {
            truncated = true;
            break;
        };
        after_cursor = next_cursor;
        if page_index == 127 {
            truncated = true;
        }
    }
    evidence.sort_by(|left, right| {
        left["evidence_cursor"]
            .as_i64()
            .cmp(&right["evidence_cursor"].as_i64())
    });
    let valid_rows = evidence.iter().all(|row| {
        row["symbol"].as_str() == Some(markout.symbol.as_str())
            && row["source_epoch"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && row["source_cursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > 0)
            && row["source_record_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && row["quote_timestamp_ms"].as_u64().is_some()
            && row["bid"]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 0.0)
            && row["ask"].as_f64().is_some_and(|value| {
                value.is_finite() && value >= row["bid"].as_f64().unwrap_or_default()
            })
    });
    let freshness = freshness_max_age_ms.unwrap_or_default();
    let quote_before = |timestamp: u64| {
        evidence
            .iter()
            .filter(|row| {
                row["quote_timestamp_ms"]
                    .as_u64()
                    .is_some_and(|time| time <= timestamp)
            })
            .max_by_key(|row| row["quote_timestamp_ms"].as_u64().unwrap_or_default())
            .filter(|row| {
                row["quote_timestamp_ms"]
                    .as_u64()
                    .is_some_and(|time| timestamp.saturating_sub(time) <= freshness)
            })
    };
    let entry_source = quote_before(markout.signal_timestamp_ms);
    let exit_source = quote_before(markout.evaluated_timestamp_ms);
    let (Some(entry_source), Some(exit_source)) = (entry_source, exit_source) else {
        return unavailable("source_quote_missing_or_stale_at_entry_or_exit");
    };
    let entry_quote = serde_json::json!({
        "sourceSystem": "paper_exchange.market_mark_evidence",
        "sourceEpoch": entry_source["source_epoch"],
        "sourceCursor": entry_source["source_cursor"],
        "sourceRecordId": entry_source["source_record_id"],
        "evidenceCursor": entry_source["evidence_cursor"],
        "timestampMs": entry_source["quote_timestamp_ms"],
        "bid": entry_source["bid"],
        "ask": entry_source["ask"],
    });
    let exit_quote = serde_json::json!({
        "sourceSystem": "paper_exchange.market_mark_evidence",
        "sourceEpoch": exit_source["source_epoch"],
        "sourceCursor": exit_source["source_cursor"],
        "sourceRecordId": exit_source["source_record_id"],
        "evidenceCursor": exit_source["evidence_cursor"],
        "timestampMs": exit_source["quote_timestamp_ms"],
        "bid": exit_source["bid"],
        "ask": exit_source["ask"],
    });
    let entry_time = entry_source["quote_timestamp_ms"]
        .as_u64()
        .unwrap_or_default();
    let exit_time = exit_source["quote_timestamp_ms"]
        .as_u64()
        .unwrap_or_default();
    let path_rows = evidence
        .iter()
        .filter(|row| {
            row["quote_timestamp_ms"]
                .as_u64()
                .is_some_and(|time| time >= entry_time && time <= exit_time)
        })
        .collect::<Vec<_>>();
    let path_epochs = path_rows
        .iter()
        .filter_map(|row| row["source_epoch"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let maximum_gap_ms = path_rows
        .windows(2)
        .filter_map(|pair| {
            pair[0]["quote_timestamp_ms"]
                .as_u64()
                .zip(pair[1]["quote_timestamp_ms"].as_u64())
                .map(|(left, right)| right.saturating_sub(left))
        })
        .max()
        .unwrap_or_default();
    let event_ids = path_rows
        .iter()
        .filter_map(|row| row["source_record_id"].as_str())
        .collect::<Vec<_>>();
    let event_id_bytes = serde_json::to_vec(&event_ids).unwrap_or_default();
    let digest = format!("sha256:{:x}", sha2::Sha256::digest(&event_id_bytes));
    const MAX_RETAINED_QUOTE_PATH_EVENTS: usize = 1_024;
    let retained_path_complete = path_rows.len() <= MAX_RETAINED_QUOTE_PATH_EVENTS;
    let source_events = if retained_path_complete {
        path_rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "sourceSystem": "paper_exchange.market_mark_evidence",
                    "sourceEpoch": row["source_epoch"],
                    "sourceCursor": row["source_cursor"],
                    "sourceRecordId": row["source_record_id"],
                    "timestampMs": row["quote_timestamp_ms"],
                    "bid": row["bid"],
                    "ask": row["ask"],
                })
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let entry_epoch = entry_source["source_epoch"].as_str();
    let start_cursor = path_rows
        .first()
        .and_then(|row| row["source_cursor"].as_u64());
    let end_cursor = path_rows
        .last()
        .and_then(|row| row["source_cursor"].as_u64());
    let source_path_complete = !truncated
        && valid_rows
        && contract == Some(1)
        && retention_ms.is_some_and(|value| value > 0)
        && sample_interval_ms.is_some_and(|value| value > 0)
        && freshness > 0
        && path_epochs.len() == 1
        && entry_epoch.is_some_and(|epoch| exit_source["source_epoch"] == epoch)
        && start_cursor
            .zip(end_cursor)
            .is_some_and(|(start, end)| start <= end)
        && maximum_gap_ms
            <= sample_interval_ms
                .unwrap_or_default()
                .saturating_add(freshness)
        && !path_rows.is_empty()
        && retained_path_complete
        && event_ids.len() == path_rows.len();
    serde_json::json!({
        "schemaVersion": 1,
        "status": if source_path_complete { "complete" } else { "partial" },
        "symbol": markout.symbol,
        "sourceSystem": "paper_exchange.market_mark_evidence",
        "sourceEpoch": entry_epoch,
        "entryQuote": entry_quote,
        "exitQuote": exit_quote,
        "sourceEvents": source_events,
        "coverage": {
            "sourceEpoch": entry_epoch,
            "sourceCursorStart": start_cursor,
            "sourceCursorEnd": end_cursor,
            "evidenceCursorStart": path_rows.first().map(|row| row["evidence_cursor"].clone()),
            "evidenceCursorEnd": path_rows.last().map(|row| row["evidence_cursor"].clone()),
            "eventCount": path_rows.len(),
            "sourceEventIdsSha256": digest,
            "maximumGapMs": maximum_gap_ms,
            "sampleIntervalMs": sample_interval_ms,
            "freshnessMaxAgeMs": freshness_max_age_ms,
            "pagesComplete": !truncated,
            "sourceEpochSetSize": path_epochs.len(),
        },
    })
}

async fn fetch_scout_modeled_fee_evidence(
    symbol: &str,
    entry_at_utc_ms: u64,
    exit_at_utc_ms: u64,
) -> serde_json::Value {
    async fn fee_schedule_at(symbol: &str, at_utc_ms: u64) -> serde_json::Value {
        let unavailable = |reason: &str| {
            serde_json::json!({
                "status": "unavailable",
                "reason": reason,
                "requestedAtUtcMs": at_utc_ms,
                "snapshot": null,
            })
        };
        let Some(endpoint) = std::env::var("PAPER_EXCHANGE_RSOCKET_URL")
            .ok()
            .filter(|value| value.starts_with("ws://") || value.starts_with("wss://"))
        else {
            return unavailable("paper_exchange_endpoint_missing_or_invalid");
        };
        let response = strategies::request_scout_service_route_with_timeouts(
            &endpoint,
            &strategies::ScoutCoordinatorRouteCommand {
                request_id: format!("scout-fee-schedule:{symbol}:{at_utc_ms}"),
                strategy: None,
                method: strategies::ScoutWorkerHttpMethod::Get,
                path: format!(
                    "/internal/financial/fee-schedules?symbols={symbol}&at_utc_ms={at_utc_ms}"
                ),
                payload: serde_json::Value::Null,
            },
            std::time::Duration::from_secs(3),
            std::time::Duration::from_secs(3),
        )
        .await;
        let Ok(response) = response else {
            return unavailable("paper_exchange_fee_schedule_request_failed");
        };
        if !(200..300).contains(&response.status) {
            return unavailable("paper_exchange_fee_schedule_request_rejected");
        }
        let schedules = response.body["schedules"].as_array();
        let Some(entries) = schedules else {
            return unavailable("paper_exchange_fee_schedule_snapshot_malformed");
        };
        let matching = entries
            .iter()
            .filter(|entry| entry["symbol"].as_str() == Some(symbol))
            .collect::<Vec<_>>();
        if matching.len() != 1
            || response.body["captured_at_utc_ms"].as_u64() != Some(at_utc_ms)
            || response.body["schema_version"].as_str().is_none()
            || response.body["ledger_epoch"]
                .as_str()
                .is_none_or(|epoch| epoch.trim().is_empty())
        {
            return unavailable("paper_exchange_fee_schedule_snapshot_scope_mismatch");
        }
        let entry = matching[0];
        let source_cursor = entry["source_cursor"].as_u64();
        let observed_max_cursor = response.body["observed_max_cursor"].as_u64();
        let exact_source = entry["status"] == "matched"
            && entry["source_epoch"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && entry["source_epoch"] == response.body["ledger_epoch"]
            && source_cursor.is_some_and(|cursor| {
                cursor > 0 && observed_max_cursor.is_some_and(|max| cursor <= max)
            })
            && entry["source_record_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && entry["source_timestamp_utc_ms"]
                .as_u64()
                .is_some_and(|timestamp| timestamp <= at_utc_ms)
            && entry["fee_schedule_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && entry["fee_schedule_version"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && entry["instrument_class"].as_str() == Some("spot")
            && entry["fee_currency_convention"].as_str() == Some("quote")
            && entry["taker_rate"]
                .as_f64()
                .is_some_and(|rate| rate.is_finite() && rate >= 0.0)
            && entry["effective_from_utc_ms"]
                .as_u64()
                .is_some_and(|start| start <= at_utc_ms)
            && entry.get("effective_to_utc_ms").is_some_and(|end| {
                end.is_null() || end.as_u64().is_some_and(|end| at_utc_ms < end)
            });
        if !exact_source {
            return unavailable("paper_exchange_fee_schedule_source_lineage_incomplete");
        }
        serde_json::json!({
            "status": "matched",
            "requestedAtUtcMs": at_utc_ms,
            "snapshot": response.body,
            "schedule": entry,
        })
    }

    let (entry, exit) = tokio::join!(
        fee_schedule_at(symbol, entry_at_utc_ms),
        fee_schedule_at(symbol, exit_at_utc_ms),
    );
    let matched = entry["status"] == "matched" && exit["status"] == "matched";
    serde_json::json!({
        "schemaVersion": 1,
        "model": "paper_exchange_spot_taker_quote_path_v1",
        "status": if matched { "fee_schedule_lineage_complete" } else { "partial" },
        "entry": entry,
        "exit": exit,
    })
}

fn scout_structure_cost_lineage_complete(
    observation: &serde_json::Value,
    markout: &ScoutMarkoutRequest,
) -> bool {
    let symbol = markout.symbol.as_str();
    let quote_path = &observation["sourceQuotePath"];
    let quote_event_complete = |quote: &serde_json::Value| {
        quote["sourceSystem"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
            && quote["sourceEpoch"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && quote["sourceCursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > 0)
            && quote["sourceRecordId"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
            && quote["timestampMs"].as_u64().is_some()
            && quote["bid"]
                .as_f64()
                .is_some_and(|value| value.is_finite() && value > 0.0)
            && quote["ask"].as_f64().is_some_and(|value| {
                value.is_finite() && value >= quote["bid"].as_f64().unwrap_or_default()
            })
    };
    let source_quote_complete = quote_path["schemaVersion"] == 1
        && quote_path["status"] == "complete"
        && quote_path["symbol"].as_str() == Some(symbol)
        && quote_path["sourceSystem"] == "paper_exchange.market_mark_evidence"
        && quote_event_complete(&quote_path["entryQuote"])
        && quote_event_complete(&quote_path["exitQuote"])
        && quote_path["entryQuote"]["sourceEpoch"] == quote_path["exitQuote"]["sourceEpoch"]
        && quote_path["entryQuote"]["timestampMs"]
            .as_u64()
            .zip(quote_path["exitQuote"]["timestampMs"].as_u64())
            .is_some_and(|(entry, exit)| entry <= exit)
        && quote_path["entryQuote"]["timestampMs"]
            .as_u64()
            .is_some_and(|entry| entry <= markout.signal_timestamp_ms)
        && quote_path["exitQuote"]["timestampMs"]
            .as_u64()
            .is_some_and(|exit| exit <= markout.evaluated_timestamp_ms)
        && quote_path["sourceEvents"].as_array().is_some_and(|events| {
            !events.is_empty()
                && quote_path["coverage"]["eventCount"].as_u64() == Some(events.len() as u64)
                && events.iter().all(|event| {
                    event["sourceSystem"] == "paper_exchange.market_mark_evidence"
                        && event["sourceEpoch"] == quote_path["entryQuote"]["sourceEpoch"]
                        && event["sourceCursor"]
                            .as_u64()
                            .is_some_and(|cursor| cursor > 0)
                        && event["sourceRecordId"]
                            .as_str()
                            .is_some_and(|id| !id.is_empty())
                        && event["timestampMs"].as_u64().is_some_and(|time| {
                            quote_path["entryQuote"]["timestampMs"]
                                .as_u64()
                                .is_some_and(|entry| time >= entry)
                                && quote_path["exitQuote"]["timestampMs"]
                                    .as_u64()
                                    .is_some_and(|exit| time <= exit)
                        })
                        && event["bid"]
                            .as_f64()
                            .is_some_and(|bid| bid.is_finite() && bid > 0.0)
                        && event["ask"].as_f64().is_some_and(|ask| {
                            ask.is_finite() && ask >= event["bid"].as_f64().unwrap_or_default()
                        })
                })
                && events.windows(2).all(|pair| {
                    pair[0]["timestampMs"]
                        .as_u64()
                        .zip(pair[1]["timestampMs"].as_u64())
                        .is_some_and(|(left, right)| right >= left)
                })
        })
        && quote_path["coverage"]["sourceEpoch"] == quote_path["entryQuote"]["sourceEpoch"]
        && quote_path["coverage"]["sourceCursorStart"]
            .as_u64()
            .zip(quote_path["coverage"]["sourceCursorEnd"].as_u64())
            .is_some_and(|(start, end)| start <= end)
        && quote_path["coverage"]["eventCount"]
            .as_u64()
            .is_some_and(|count| count > 0)
        && quote_path["coverage"]["maximumGapMs"]
            .as_u64()
            .zip(
                quote_path["coverage"]["sampleIntervalMs"]
                    .as_u64()
                    .zip(quote_path["coverage"]["freshnessMaxAgeMs"].as_u64()),
            )
            .is_some_and(|(gap, (interval, freshness))| gap <= interval.saturating_add(freshness))
        && quote_path["coverage"]["sourceEventIdsSha256"]
            .as_str()
            .is_some_and(|digest| digest.starts_with("sha256:") && digest.len() == 71);
    let quote_currency = symbol.split_once('-').map(|(_, quote)| quote);
    let fx_path = &observation["quoteFxPath"];
    let fx_complete = match quote_currency {
        Some("USD") => fx_path["status"] == "not_required",
        Some(currency) => {
            let expected_fx_symbol = format!("{currency}-USD");
            fx_path["schemaVersion"] == 1
                && fx_path["status"] == "complete"
                && fx_path["symbol"].as_str() == Some(expected_fx_symbol.as_str())
                && fx_path["sourceSystem"] == "paper_exchange.market_mark_evidence"
                && quote_event_complete(&fx_path["entryQuote"])
                && quote_event_complete(&fx_path["exitQuote"])
                && fx_path["entryQuote"]["sourceEpoch"] == fx_path["exitQuote"]["sourceEpoch"]
                && fx_path["entryQuote"]["timestampMs"]
                    .as_u64()
                    .zip(fx_path["exitQuote"]["timestampMs"].as_u64())
                    .is_some_and(|(entry, exit)| entry <= exit)
                && fx_path["entryQuote"]["timestampMs"]
                    .as_u64()
                    .is_some_and(|entry| entry <= markout.signal_timestamp_ms)
                && fx_path["exitQuote"]["timestampMs"]
                    .as_u64()
                    .is_some_and(|exit| exit <= markout.evaluated_timestamp_ms)
                && fx_path["coverage"]["sourceEpoch"] == fx_path["entryQuote"]["sourceEpoch"]
                && fx_path["coverage"]["sourceCursorStart"]
                    .as_u64()
                    .zip(fx_path["coverage"]["sourceCursorEnd"].as_u64())
                    .is_some_and(|(start, end)| start <= end)
                && fx_path["coverage"]["eventCount"]
                    .as_u64()
                    .is_some_and(|count| count > 0)
                && fx_path["sourceEvents"].as_array().is_some_and(|events| {
                    !events.is_empty()
                        && fx_path["coverage"]["eventCount"].as_u64() == Some(events.len() as u64)
                        && events.iter().all(|event| {
                            event["sourceEpoch"] == fx_path["entryQuote"]["sourceEpoch"]
                                && event["timestampMs"].as_u64().is_some_and(|time| {
                                    fx_path["entryQuote"]["timestampMs"]
                                        .as_u64()
                                        .is_some_and(|entry| time >= entry)
                                        && fx_path["exitQuote"]["timestampMs"]
                                            .as_u64()
                                            .is_some_and(|exit| time <= exit)
                                })
                        })
                        && events.windows(2).all(|pair| {
                            pair[0]["timestampMs"]
                                .as_u64()
                                .zip(pair[1]["timestampMs"].as_u64())
                                .is_some_and(|(left, right)| right >= left)
                        })
                })
                && fx_path["coverage"]["maximumGapMs"]
                    .as_u64()
                    .zip(
                        fx_path["coverage"]["sampleIntervalMs"]
                            .as_u64()
                            .zip(fx_path["coverage"]["freshnessMaxAgeMs"].as_u64()),
                    )
                    .is_some_and(|(gap, (interval, freshness))| {
                        gap <= interval.saturating_add(freshness)
                    })
                && fx_path["coverage"]["sourceEventIdsSha256"]
                    .as_str()
                    .is_some_and(|digest| digest.starts_with("sha256:") && digest.len() == 71)
        }
        None => false,
    };
    let fees = &observation["modeledExecutionCostEvidence"];
    let entry_fee = &fees["entry"]["schedule"];
    let exit_fee = &fees["exit"]["schedule"];
    let entry_fee_time = fees["entry"]["requestedAtUtcMs"].as_u64();
    let exit_fee_time = fees["exit"]["requestedAtUtcMs"].as_u64();
    let fee_lineage_complete = fees["schemaVersion"] == 1
        && fees["status"] == "fee_schedule_lineage_complete"
        && fees["entry"]["status"] == "matched"
        && fees["exit"]["status"] == "matched"
        && entry_fee["instrument_class"] == "spot"
        && exit_fee["instrument_class"] == "spot"
        && entry_fee["fee_currency_convention"] == "quote"
        && exit_fee["fee_currency_convention"] == "quote"
        && entry_fee["source_epoch"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && entry_fee["source_epoch"] == exit_fee["source_epoch"]
        && entry_fee["source_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
        && exit_fee["source_cursor"]
            .as_u64()
            .is_some_and(|cursor| cursor > 0)
        && entry_fee["source_record_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && exit_fee["source_record_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && entry_fee["fee_schedule_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && exit_fee["fee_schedule_id"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && entry_fee["fee_schedule_version"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && exit_fee["fee_schedule_version"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && entry_fee_time.is_some_and(|time| time <= markout.signal_timestamp_ms)
        && exit_fee_time.is_some_and(|time| time <= markout.evaluated_timestamp_ms)
        && entry_fee_time == quote_path["entryQuote"]["timestampMs"].as_u64()
        && exit_fee_time == quote_path["exitQuote"]["timestampMs"].as_u64()
        && entry_fee["source_timestamp_utc_ms"]
            .as_u64()
            .zip(entry_fee_time)
            .is_some_and(|(source, requested)| source <= requested)
        && exit_fee["source_timestamp_utc_ms"]
            .as_u64()
            .zip(exit_fee_time)
            .is_some_and(|(source, requested)| source <= requested)
        && entry_fee["effective_from_utc_ms"]
            .as_u64()
            .zip(entry_fee_time)
            .is_some_and(|(start, requested)| start <= requested)
        && exit_fee["effective_from_utc_ms"]
            .as_u64()
            .zip(exit_fee_time)
            .is_some_and(|(start, requested)| start <= requested)
        && entry_fee
            .get("effective_to_utc_ms")
            .zip(entry_fee_time)
            .is_some_and(|(end, requested)| {
                end.is_null() || end.as_u64().is_some_and(|end| requested < end)
            })
        && exit_fee
            .get("effective_to_utc_ms")
            .zip(exit_fee_time)
            .is_some_and(|(end, requested)| {
                end.is_null() || end.as_u64().is_some_and(|end| requested < end)
            })
        && entry_fee["taker_rate"]
            .as_f64()
            .is_some_and(|rate| rate.is_finite() && rate >= 0.0)
        && exit_fee["taker_rate"]
            .as_f64()
            .is_some_and(|rate| rate.is_finite() && rate >= 0.0);
    source_quote_complete && fx_complete && fee_lineage_complete
}

fn scout_executable_arm_evidence(
    instance: &serde_json::Value,
    markout: &ScoutMarkoutRequest,
    observation: &serde_json::Value,
) -> strategies::ExecutableAlternativeEvidence {
    if let Some(mut evidence) = markout.executable_arm_evidence.clone() {
        let known_comparison = instance["scout_comparison_id"]
            .as_str()
            .is_some_and(|id| id == evidence.comparison_id);
        let expected_arm_id = instance["scout_arm_id"].as_str().unwrap_or_default();
        let expected_cluster_id = instance["structure_attribution"]["opportunity_cluster_id"]
            .as_str()
            .or_else(|| instance["opportunity_cluster_id"].as_str())
            .unwrap_or_default();
        let causal_quotes = evidence
            .entry_quote
            .as_ref()
            .zip(evidence.exit_quote.as_ref())
            .is_some_and(|(entry, exit)| {
                evidence.signal_timestamp_ms == markout.signal_timestamp_ms
                    && evidence.evaluated_timestamp_ms == markout.evaluated_timestamp_ms
                    && evidence.signal_timestamp_ms <= evidence.decision_timestamp_ms
                    && entry.timestamp_ms <= evidence.decision_timestamp_ms
                    && evidence.decision_timestamp_ms <= exit.timestamp_ms
                    && exit.timestamp_ms <= markout.evaluated_timestamp_ms
                    && entry.timestamp_ms <= exit.timestamp_ms
            });
        if !known_comparison
            || evidence.arm_id != expected_arm_id
            || !evidence.matches_opportunity_cluster(expected_cluster_id)
            || !causal_quotes
        {
            evidence.certification_eligible = false;
            evidence.disposition = strategies::ExecutableEvidenceDisposition::Rejected;
            evidence
                .blockers
                .push("arm_identity_or_causal_quote_link_mismatch".to_owned());
        } else if !evidence.is_certification_eligible() {
            evidence.certification_eligible = false;
            if evidence.disposition == strategies::ExecutableEvidenceDisposition::Complete {
                evidence.disposition = strategies::ExecutableEvidenceDisposition::Rejected;
                evidence
                    .blockers
                    .push("malformed_or_synthetic_arm_evidence".to_owned());
            }
        }
        return evidence;
    }
    let quote_path = &observation["sourceQuotePath"];
    let quote = |value: &serde_json::Value| -> Option<strategies::ExecutableEvidenceQuote> {
        Some(strategies::ExecutableEvidenceQuote {
            source_system: value["sourceSystem"].as_str()?.to_owned(),
            source_epoch: value["sourceEpoch"].as_str()?.to_owned(),
            source_cursor: value["sourceCursor"].as_u64()?,
            source_record_id: value["sourceRecordId"].as_str()?.to_owned(),
            timestamp_ms: value["timestampMs"].as_u64()?,
            bid: value["bid"].as_f64()?,
            ask: value["ask"].as_f64()?,
        })
    };
    let entry_quote = quote(&quote_path["entryQuote"]);
    let exit_quote = quote(&quote_path["exitQuote"]);
    let fx_path = &observation["quoteFxPath"];
    let quote_currency = markout.symbol.split_once('-').map(|(_, quote)| quote);
    let fx_evidence = if quote_currency == Some("USD") {
        scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::NotRequired,
            None,
            Some(serde_json::json!({"currency":"USD","reason":"quote_currency_is_usd"})),
            Some("quote_currency_is_usd"),
        )
    } else if fx_path["status"] == "complete" {
        scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Available,
            Some("paper_exchange.market_mark_evidence"),
            Some(fx_path.clone()),
            None,
        )
    } else {
        scout_arm_slot(
            scout_slot_status(&fx_path["status"], &fx_path["reason"]),
            fx_path["sourceSystem"].as_str(),
            Some(fx_path.clone()),
            fx_path["reason"]
                .as_str()
                .or(Some("quote_fx_lineage_missing")),
        )
    };
    let fees = &observation["modeledExecutionCostEvidence"];
    let fee_evidence = if fees["status"] == "fee_schedule_lineage_complete" {
        scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Available,
            Some("paper_exchange.financial.fee_schedules"),
            Some(fees.clone()),
            None,
        )
    } else {
        scout_arm_slot(
            scout_slot_status(&fees["status"], &fees["reason"]),
            Some("paper_exchange.financial.fee_schedules"),
            Some(fees.clone()),
            fees["reason"]
                .as_str()
                .or(Some("fee_schedule_lineage_missing")),
        )
    };
    let quote_path_valid = scout_structure_cost_lineage_complete(observation, markout);
    let slippage_evidence = if quote_path_valid {
        scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Available,
            Some("paper_exchange.market_mark_evidence"),
            Some(serde_json::json!({
                "status":"modeled",
                "model":"crossing_bid_ask_spread_v1",
                "actual_slippage":false,
                "quote_path":quote_path
            })),
            Some("modeled_from_source_bid_ask_not_actual_fill_slippage"),
        )
    } else {
        scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Missing,
            None,
            None,
            Some("source_quote_path_not_complete"),
        )
    };
    let blockers = [
        (
            instance["scout_comparison_id"]
                .as_str()
                .is_none_or(str::is_empty),
            "canonical_comparison_id_missing",
        ),
        (
            instance["scout_arm_id"].as_str().is_none_or(str::is_empty),
            "canonical_arm_id_missing",
        ),
        (
            instance["scout_comparison_role"]
                .as_str()
                .is_none_or(str::is_empty),
            "canonical_arm_role_missing",
        ),
        (
            instance["structure_attribution"]["opportunity_cluster_id"]
                .as_str()
                .is_none_or(str::is_empty)
                && instance["opportunity_cluster_id"]
                    .as_str()
                    .is_none_or(str::is_empty),
            "canonical_opportunity_cluster_id_missing",
        ),
        (
            entry_quote.is_none() || exit_quote.is_none(),
            "causal_entry_or_exit_quote_missing",
        ),
        (
            !quote_path_valid,
            "source_quote_fx_or_fee_lineage_incomplete",
        ),
        (true, "source_order_book_depth_missing"),
        (true, "actual_fill_or_nonfill_disposition_missing"),
        (true, "stop_target_execution_path_missing"),
    ]
    .into_iter()
    .filter_map(|(missing, blocker)| missing.then_some(blocker.to_owned()))
    .collect::<Vec<_>>();
    let stale_source = [
        &quote_path["status"],
        &quote_path["reason"],
        &fx_path["status"],
        &fx_path["reason"],
        &fees["status"],
        &fees["reason"],
    ]
    .into_iter()
    .filter_map(serde_json::Value::as_str)
    .any(|value| value.contains("stale"));
    let rejected_source = [
        &quote_path["status"],
        &quote_path["reason"],
        &fx_path["status"],
        &fx_path["reason"],
        &fees["status"],
        &fees["reason"],
    ]
    .into_iter()
    .filter_map(serde_json::Value::as_str)
    .any(|value| value.contains("rejected"));
    let disposition = if stale_source {
        strategies::ExecutableEvidenceDisposition::Stale
    } else if rejected_source {
        strategies::ExecutableEvidenceDisposition::Rejected
    } else if blockers.is_empty() {
        strategies::ExecutableEvidenceDisposition::Complete
    } else {
        strategies::ExecutableEvidenceDisposition::Incomplete
    };
    strategies::ExecutableAlternativeEvidence {
        schema_version: 1,
        symbol: markout.symbol.clone(),
        opportunity_cluster_id: instance["structure_attribution"]["opportunity_cluster_id"]
            .as_str()
            .or_else(|| instance["opportunity_cluster_id"].as_str())
            .unwrap_or_default()
            .to_owned(),
        comparison_id: instance["scout_comparison_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        arm_id: instance["scout_arm_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        arm_role: instance["scout_comparison_role"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        signal_timestamp_ms: markout.signal_timestamp_ms,
        decision_timestamp_ms: markout.signal_timestamp_ms,
        evaluated_timestamp_ms: markout.evaluated_timestamp_ms,
        disposition,
        certification_eligible: false,
        synthetic: false,
        entry_quote,
        exit_quote,
        quote_path_evidence: quote_path.clone(),
        fx_evidence,
        fee_evidence,
        slippage_evidence,
        depth_evidence: scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Missing,
            None,
            None,
            Some("paper_exchange_market_mark_evidence_contains_quotes_without_depth"),
        ),
        modeled_fill_eligibility: scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Missing,
            None,
            None,
            Some("no_source_backed_depth_or_modeled_fill_model_attached"),
        ),
        actual_fill_disposition: scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Missing,
            None,
            None,
            Some("no_actual_order_fill_or_nonfill_source_attached"),
        ),
        exit_trigger_execution: scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Missing,
            None,
            None,
            Some("no_generic_stop_target_execution_source_attached"),
        ),
        exit_cost_evidence: scout_arm_slot(
            strategies::ExecutableEvidenceSlotStatus::Missing,
            None,
            None,
            Some("no_actual_exit_cost_evidence_attached"),
        ),
        blockers,
    }
}

fn scout_arm_slot(
    status: strategies::ExecutableEvidenceSlotStatus,
    source_system: Option<&str>,
    evidence: Option<serde_json::Value>,
    reason: Option<&str>,
) -> strategies::ExecutableEvidenceSlot {
    strategies::ExecutableEvidenceSlot {
        status,
        source_system: source_system.map(str::to_owned),
        evidence,
        reason: reason.map(str::to_owned),
    }
}

fn scout_slot_status(
    status: &serde_json::Value,
    reason: &serde_json::Value,
) -> strategies::ExecutableEvidenceSlotStatus {
    if status.as_str() == Some("stale")
        || reason.as_str().is_some_and(|value| value.contains("stale"))
    {
        strategies::ExecutableEvidenceSlotStatus::Stale
    } else if status.as_str() == Some("rejected")
        || reason
            .as_str()
            .is_some_and(|value| value.contains("rejected"))
    {
        strategies::ExecutableEvidenceSlotStatus::Rejected
    } else {
        strategies::ExecutableEvidenceSlotStatus::Missing
    }
}

fn project_rev_sfp_counterfactual_path(
    attribution: &strategies::StructureAttribution,
    markout: &ScoutMarkoutRequest,
    source_path: &serde_json::Value,
    stop_price: Option<f64>,
) -> RevSfpCounterfactualPath {
    let unavailable = |status: &str, reason: &str| RevSfpCounterfactualPath {
        status: status.to_owned(),
        observation_window_complete: false,
        fallback: "unchanged_baseline".to_owned(),
        trigger_kind: None,
        executable_side: None,
        trigger_timestamp_ms: None,
        trigger_quote_price: None,
        source_record_id: None,
        observation_end_timestamp_ms: None,
        reason: Some(reason.to_owned()),
    };
    let Some(context) = attribution.context.as_ref() else {
        return unavailable("incomplete", "source_geometry_missing");
    };
    let (Some(occurred), Some(detected), Some(confirmed), Some(expiry)) = (
        context.occurred_at_ms,
        context.detected_at_ms,
        context.confirmed_at_ms,
        context.expiry_at_ms,
    ) else {
        return unavailable("incomplete", "source_geometry_timeline_missing");
    };
    if markout.signal_timestamp_ms < occurred
        || markout.signal_timestamp_ms < detected
        || markout.signal_timestamp_ms < confirmed
        || markout.signal_timestamp_ms > expiry
    {
        return unavailable("stale", "decision_time_outside_source_geometry_window");
    }
    let (Some(stop), Some(target), Some(direction)) = (
        stop_price,
        context.target_level,
        context.direction.as_deref(),
    ) else {
        return unavailable("incomplete", "structural_stop_or_target_missing");
    };
    let (side, price_key) = match direction {
        "bullish" | "long" => ("sell_bid_for_long", "bid"),
        "bearish" | "short" => ("buy_ask_for_short", "ask"),
        _ => return unavailable("incomplete", "source_direction_unsupported"),
    };
    let events = match source_path["sourceEvents"].as_array() {
        Some(events) if !events.is_empty() => events,
        _ => return unavailable("incomplete", "source_quote_events_missing"),
    };
    let event_ids = events
        .iter()
        .filter_map(|event| event["sourceRecordId"].as_str())
        .collect::<Vec<_>>();
    let event_ids_bytes = serde_json::to_vec(&event_ids).unwrap_or_default();
    let event_ids_digest = format!("sha256:{:x}", sha2::Sha256::digest(event_ids_bytes));
    let maximum_gap_ms = events
        .windows(2)
        .filter_map(|pair| {
            pair[0]["timestampMs"]
                .as_u64()
                .zip(pair[1]["timestampMs"].as_u64())
                .map(|(previous, current)| current.saturating_sub(previous))
        })
        .max()
        .unwrap_or_default();
    let entry = &source_path["entryQuote"];
    let exit = &source_path["exitQuote"];
    let Some((entry_time, exit_time, freshness)) = entry["timestampMs"]
        .as_u64()
        .zip(exit["timestampMs"].as_u64())
        .zip(source_path["coverage"]["freshnessMaxAgeMs"].as_u64())
        .map(|((entry, exit), freshness)| (entry, exit, freshness))
    else {
        return unavailable("incomplete", "source_quote_time_missing");
    };
    let barriers_causal = context
        .level
        .zip(context.sweep_extreme)
        .is_some_and(|(level, sweep)| match direction {
            "bullish" | "long" => {
                stop < sweep
                    && sweep < level
                    && stop < entry["ask"].as_f64().unwrap_or_default()
                    && target > level
                    && target > entry["ask"].as_f64().unwrap_or_default()
            }
            "bearish" | "short" => {
                stop > sweep
                    && sweep > level
                    && stop > entry["bid"].as_f64().unwrap_or_default()
                    && target < level
                    && target < entry["bid"].as_f64().unwrap_or_default()
            }
            _ => false,
        });
    let path_checks = [
        (
            "path_schema_version_invalid",
            source_path["schemaVersion"] == 1,
        ),
        (
            "path_status_not_complete",
            source_path["status"] == "complete",
        ),
        (
            "path_symbol_mismatch",
            source_path["symbol"].as_str() == Some(markout.symbol.as_str()),
        ),
        (
            "path_source_system_invalid",
            source_path["sourceSystem"] == "paper_exchange.market_mark_evidence",
        ),
        (
            "entry_source_system_invalid",
            entry["sourceSystem"] == "paper_exchange.market_mark_evidence",
        ),
        (
            "exit_source_system_invalid",
            exit["sourceSystem"] == "paper_exchange.market_mark_evidence",
        ),
        (
            "quote_source_epoch_missing",
            entry["sourceEpoch"]
                .as_str()
                .is_some_and(|epoch| !epoch.is_empty()),
        ),
        (
            "quote_source_epoch_mismatch",
            entry["sourceEpoch"] == exit["sourceEpoch"],
        ),
        (
            "entry_record_id_missing",
            entry["sourceRecordId"]
                .as_str()
                .is_some_and(|id| !id.is_empty()),
        ),
        (
            "exit_record_id_missing",
            exit["sourceRecordId"]
                .as_str()
                .is_some_and(|id| !id.is_empty()),
        ),
        (
            "entry_cursor_invalid",
            entry["sourceCursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > 0),
        ),
        (
            "exit_cursor_invalid",
            exit["sourceCursor"]
                .as_u64()
                .is_some_and(|cursor| cursor > 0),
        ),
        (
            "entry_quote_invalid",
            entry["bid"]
                .as_f64()
                .is_some_and(|bid| bid.is_finite() && bid > 0.0)
                && entry["ask"].as_f64().is_some_and(|ask| {
                    ask.is_finite() && ask >= entry["bid"].as_f64().unwrap_or_default()
                }),
        ),
        (
            "exit_quote_invalid",
            exit["bid"]
                .as_f64()
                .is_some_and(|bid| bid.is_finite() && bid > 0.0)
                && exit["ask"].as_f64().is_some_and(|ask| {
                    ask.is_finite() && ask >= exit["bid"].as_f64().unwrap_or_default()
                }),
        ),
        (
            "entry_quote_stale_or_after_decision",
            entry_time <= markout.signal_timestamp_ms
                && markout.signal_timestamp_ms.saturating_sub(entry_time) <= freshness,
        ),
        (
            "exit_quote_stale_or_after_observation",
            exit_time <= markout.evaluated_timestamp_ms
                && markout.evaluated_timestamp_ms.saturating_sub(exit_time) <= freshness,
        ),
        ("barriers_not_causal", barriers_causal),
        (
            "source_event_count_mismatch",
            source_path["coverage"]["eventCount"].as_u64() == Some(events.len() as u64),
        ),
        (
            "source_event_digest_mismatch",
            source_path["coverage"]["sourceEventIdsSha256"].as_str()
                == Some(event_ids_digest.as_str()),
        ),
        (
            "coverage_epoch_mismatch",
            source_path["coverage"]["sourceEpoch"] == entry["sourceEpoch"],
        ),
        (
            "coverage_cursor_start_mismatch",
            source_path["coverage"]["sourceCursorStart"] == entry["sourceCursor"],
        ),
        (
            "coverage_cursor_end_mismatch",
            source_path["coverage"]["sourceCursorEnd"] == exit["sourceCursor"],
        ),
        (
            "first_event_cursor_mismatch",
            events
                .first()
                .and_then(|event| event["sourceCursor"].as_u64())
                == source_path["coverage"]["sourceCursorStart"].as_u64(),
        ),
        (
            "last_event_cursor_mismatch",
            events
                .last()
                .and_then(|event| event["sourceCursor"].as_u64())
                == source_path["coverage"]["sourceCursorEnd"].as_u64(),
        ),
        (
            "first_event_does_not_match_entry_quote",
            events.first().is_some_and(|event| {
                event["sourceCursor"] == entry["sourceCursor"]
                    && event["sourceRecordId"] == entry["sourceRecordId"]
                    && event["timestampMs"] == entry["timestampMs"]
            }),
        ),
        (
            "last_event_does_not_match_exit_quote",
            events.last().is_some_and(|event| {
                event["sourceCursor"] == exit["sourceCursor"]
                    && event["sourceRecordId"] == exit["sourceRecordId"]
                    && event["timestampMs"] == exit["timestampMs"]
            }),
        ),
        (
            "maximum_gap_mismatch",
            source_path["coverage"]["maximumGapMs"].as_u64() == Some(maximum_gap_ms),
        ),
        (
            "maximum_gap_exceeded",
            source_path["coverage"]["maximumGapMs"]
                .as_u64()
                .zip(
                    source_path["coverage"]["sampleIntervalMs"]
                        .as_u64()
                        .zip(source_path["coverage"]["freshnessMaxAgeMs"].as_u64()),
                )
                .is_some_and(|(gap, (interval, freshness))| {
                    gap <= interval.saturating_add(freshness)
                }),
        ),
        (
            "source_event_invalid",
            !events.iter().any(|event| {
                event["sourceSystem"] != "paper_exchange.market_mark_evidence"
                    || event["sourceEpoch"] != entry["sourceEpoch"]
                    || event["sourceCursor"]
                        .as_u64()
                        .is_none_or(|cursor| cursor == 0)
                    || event["sourceRecordId"].as_str().is_none_or(str::is_empty)
                    || event["timestampMs"]
                        .as_u64()
                        .is_none_or(|timestamp| timestamp < entry_time || timestamp > exit_time)
                    || event["bid"]
                        .as_f64()
                        .is_none_or(|price| !price.is_finite() || price <= 0.0)
                    || event["ask"].as_f64().is_none_or(|price| {
                        !price.is_finite() || price < event["bid"].as_f64().unwrap_or_default()
                    })
            }),
        ),
        (
            "source_events_out_of_order",
            !events.windows(2).any(|pair| {
                pair[0]["timestampMs"]
                    .as_u64()
                    .zip(pair[1]["timestampMs"].as_u64())
                    .is_none_or(|(previous, current)| current < previous)
                    || pair[0]["sourceCursor"]
                        .as_u64()
                        .zip(pair[1]["sourceCursor"].as_u64())
                        .is_none_or(|(previous, current)| current <= previous)
            }),
        ),
    ];
    if let Some((reason, _)) = path_checks.iter().find(|(_, valid)| !valid) {
        return unavailable("incomplete", reason);
    }
    let observation_end = markout.evaluated_timestamp_ms.min(expiry);
    let observation_window_complete =
        markout.evaluated_timestamp_ms >= expiry && exit_time >= expiry;
    for event in events {
        let Some(timestamp) = event["timestampMs"].as_u64() else {
            continue;
        };
        if timestamp < markout.signal_timestamp_ms {
            continue;
        }
        if timestamp > observation_end {
            break;
        }
        let Some(price) = event[price_key].as_f64() else {
            return unavailable("incomplete", "executable_side_quote_missing");
        };
        // Evaluate the stop first when one source quote crosses both barriers.
        let trigger_kind = match direction {
            "bullish" | "long" if price <= stop => Some("stop"),
            "bullish" | "long" if price >= target => Some("target"),
            "bearish" | "short" if price >= stop => Some("stop"),
            "bearish" | "short" if price <= target => Some("target"),
            _ => None,
        };
        if let Some(trigger_kind) = trigger_kind {
            return RevSfpCounterfactualPath {
                status: "triggered".to_owned(),
                observation_window_complete,
                fallback: "unchanged_baseline".to_owned(),
                trigger_kind: Some(trigger_kind.to_owned()),
                executable_side: Some(side.to_owned()),
                trigger_timestamp_ms: Some(timestamp),
                trigger_quote_price: Some(price),
                source_record_id: event["sourceRecordId"].as_str().map(str::to_owned),
                observation_end_timestamp_ms: Some(observation_end),
                reason: None,
            };
        }
    }
    RevSfpCounterfactualPath {
        status: "no_trigger".to_owned(),
        observation_window_complete,
        fallback: "unchanged_baseline".to_owned(),
        trigger_kind: None,
        executable_side: Some(side.to_owned()),
        trigger_timestamp_ms: None,
        trigger_quote_price: None,
        source_record_id: None,
        observation_end_timestamp_ms: Some(observation_end),
        reason: Some(if observation_window_complete {
            "no_barrier_crossing_through_source_expiry".to_owned()
        } else {
            "no_barrier_crossing_through_observed_path_end".to_owned()
        }),
    }
}

fn rev_sfp_alternative_arm_request(
    instance: &serde_json::Value,
    markout: &ScoutMarkoutRequest,
    observation: &serde_json::Value,
) -> Option<RevSfpAlternativeArmRequest> {
    let mut attribution: strategies::StructureAttribution =
        serde_json::from_value(instance.get("structure_attribution")?.clone()).ok()?;
    if attribution.catalogue_id != "REV-SFP" || !attribution.is_valid() {
        return None;
    }
    let source_event_id = instance["source_insight_event_id"]
        .as_str()
        .filter(|id| strategies::core::feedback::valid_source_insight_event_id(id))
        .map(str::to_owned);
    let profile_id = instance["source_learning_profile_id"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned);
    let profile_version = instance["source_learning_profile_version"].as_u64();
    let context = attribution.context.as_ref();
    let geometry_complete = context.is_some_and(|context| {
        context.level.is_some()
            && context.sweep_extreme.is_some()
            && context.atr_at_sweep.is_some()
            && context.penetration_atr.is_some()
            && context.target_level.is_some()
            && context.occurred_at_ms.is_some()
            && context.detected_at_ms.is_some()
            && context.confirmed_at_ms.is_some()
            && context.expiry_at_ms.is_some()
            && context.confirmation_bars.is_some()
    });
    let decision_time_ms = markout.signal_timestamp_ms;
    let stale = context.is_some_and(|context| {
        context
            .occurred_at_ms
            .is_some_and(|time| time > decision_time_ms)
            || context
                .detected_at_ms
                .is_some_and(|time| time > decision_time_ms)
            || context
                .confirmed_at_ms
                .is_some_and(|time| time > decision_time_ms)
            || context
                .expiry_at_ms
                .is_some_and(|time| decision_time_ms > time)
    });
    let chronology_valid = context.is_some_and(|context| {
        context
            .occurred_at_ms
            .zip(context.detected_at_ms)
            .zip(context.confirmed_at_ms)
            .zip(context.expiry_at_ms)
            .is_some_and(|(((occurred, detected), confirmed), expiry)| {
                occurred <= detected
                    && detected <= confirmed
                    && confirmed <= decision_time_ms
                    && decision_time_ms <= expiry
            })
    });
    let source_path = &observation["sourceQuotePath"];
    let fx_path = &observation["quoteFxPath"];
    let costs = &observation["modeledExecutionCostEvidence"];
    let entry_price = context.and_then(|context| match context.direction.as_deref() {
        Some("bullish" | "long") => source_path["entryQuote"]["ask"].as_f64(),
        Some("bearish" | "short") => source_path["entryQuote"]["bid"].as_f64(),
        _ => None,
    });
    const MIN_STRUCTURE_STOP_BUFFER_ATR: f64 = 0.05;
    let barriers_valid = context.is_some_and(|context| {
        entry_price
            .zip(context.sweep_extreme)
            .zip(context.atr_at_sweep)
            .zip(context.level)
            .zip(context.target_level)
            .is_some_and(|((((entry, sweep_extreme), atr), level), target)| {
                let stop = match context.direction.as_deref() {
                    Some("bullish" | "long") => sweep_extreme - MIN_STRUCTURE_STOP_BUFFER_ATR * atr,
                    Some("bearish" | "short") => {
                        sweep_extreme + MIN_STRUCTURE_STOP_BUFFER_ATR * atr
                    }
                    _ => return false,
                };
                stop.is_finite()
                    && match context.direction.as_deref() {
                        Some("bullish" | "long") => {
                            stop < sweep_extreme
                                && stop < level
                                && stop < entry
                                && target > level
                                && target > entry
                        }
                        Some("bearish" | "short") => {
                            stop > sweep_extreme
                                && stop > level
                                && stop > entry
                                && target < level
                                && target < entry
                        }
                        _ => false,
                    }
            })
    });
    let source_path_event_count = source_path["sourceEvents"].as_array().map_or(0, Vec::len);
    let cost_lineage_complete = scout_structure_cost_lineage_complete(observation, markout);

    let mut blockers = Vec::new();
    if source_event_id.is_none() {
        blockers.push("source_insight_event_id_missing".to_owned());
    }
    if profile_id.is_none() || profile_version.is_none_or(|version| version == 0) {
        blockers.push("exact_learning_profile_identity_missing".to_owned());
    }
    if !attribution.has_verified_parameters() {
        blockers.push("detector_parameter_hash_unverified".to_owned());
    }
    if !geometry_complete {
        blockers.push("causal_decision_geometry_incomplete".to_owned());
    }
    if geometry_complete && !barriers_valid {
        blockers.push("structural_barriers_not_beyond_decision_entry".to_owned());
    }
    if stale {
        blockers.push("decision_time_outside_source_geometry_window".to_owned());
    }
    if geometry_complete && !chronology_valid && !stale {
        blockers.push("source_geometry_timeline_invalid".to_owned());
    }
    if source_path_event_count == 0 || source_path["status"] != "complete" {
        blockers.push("causal_executable_quote_series_unavailable".to_owned());
    }
    if !cost_lineage_complete {
        blockers.push("quote_fx_or_modeled_fee_lineage_incomplete".to_owned());
    }
    // The source may identify a confirmed opposing swing, but current Scout
    // marks do not provide size-aware fills or fee schedules at this arm's
    // hypothetical exit time.
    if context.and_then(|context| context.target_level).is_none() {
        blockers.push("opposing_structure_target_geometry_unavailable".to_owned());
    }
    blockers.push("alternative_exit_fee_schedule_unavailable".to_owned());
    blockers.push("market_depth_and_fill_evidence_unavailable".to_owned());

    let status = if stale {
        "stale"
    } else if !geometry_complete
        || !chronology_valid
        || !barriers_valid
        || source_event_id.is_none()
        || profile_id.is_none()
        || profile_version.is_none_or(|version| version == 0)
        || !attribution.has_verified_parameters()
        || source_path_event_count == 0
        || source_path["status"] != "complete"
        || !cost_lineage_complete
    {
        "incomplete"
    } else {
        "untested"
    };
    let identity = serde_json::to_vec(&(
        source_event_id.as_deref(),
        attribution.opportunity_cluster_id.as_str(),
        profile_id.as_deref(),
        profile_version,
        decision_time_ms,
        attribution.detector_id.as_str(),
        attribution.detector_version.as_str(),
        attribution.variant_id.as_str(),
        attribution.parameters_sha256.as_str(),
    ))
    .unwrap_or_default();
    let request_fingerprint = format!("{:x}", sha2::Sha256::digest(identity));
    let source_quote_path_digest = source_path["coverage"]["sourceEventIdsSha256"]
        .as_str()
        .filter(|digest| digest.starts_with("sha256:") && digest.len() == 71)
        .map(str::to_owned);
    let quote_fx_path_digest = fx_path["coverage"]["sourceEventIdsSha256"]
        .as_str()
        .filter(|digest| digest.starts_with("sha256:") && digest.len() == 71)
        .map(str::to_owned);
    let baseline_arm_id = format!("rev-sfp-baseline:{}", &request_fingerprint[..24]);
    let candidate_arm_id = format!(
        "rev-sfp-structural-stop-target:{}",
        &request_fingerprint[..24]
    );
    let baseline_arm = RevSfpAlternativeArm {
        arm_id: baseline_arm_id.clone(),
        arm_role: "baseline".to_owned(),
        hypothesis: "unchanged_strategy".to_owned(),
        status: "preserved".to_owned(),
        path_lineage_id: format!("{baseline_arm_id}:path"),
        source_quote_path_status: source_path["status"]
            .as_str()
            .unwrap_or("unavailable")
            .to_owned(),
        quote_fx_path_status: fx_path["status"]
            .as_str()
            .unwrap_or("unavailable")
            .to_owned(),
        modeled_cost_status: costs["status"].as_str().unwrap_or("unavailable").to_owned(),
        source_quote_path_digest: source_quote_path_digest.clone(),
        quote_fx_path_digest: quote_fx_path_digest.clone(),
        counterfactual_path: None,
        stop_anchor: None,
        stop_price: None,
        stop_buffer_atr: None,
        target_anchor: None,
        target_price: None,
        blockers: Vec::new(),
    };
    let mut candidate_arm = RevSfpAlternativeArm {
        arm_id: candidate_arm_id.clone(),
        arm_role: "context".to_owned(),
        hypothesis: "sweep_extreme_plus_0_05_atr_stop_confirmed_opposing_swing_target".to_owned(),
        status: status.to_owned(),
        path_lineage_id: format!("{candidate_arm_id}:path"),
        source_quote_path_status: source_path["status"]
            .as_str()
            .unwrap_or("unavailable")
            .to_owned(),
        quote_fx_path_status: fx_path["status"]
            .as_str()
            .unwrap_or("unavailable")
            .to_owned(),
        modeled_cost_status: if cost_lineage_complete {
            "per_arm_exit_fee_schedule_unavailable".to_owned()
        } else {
            "incomplete".to_owned()
        },
        source_quote_path_digest,
        quote_fx_path_digest,
        counterfactual_path: None,
        stop_anchor: context
            .and_then(|context| context.sweep_extreme.map(|_| "sweep_extreme".to_owned())),
        stop_price: context.and_then(|context| {
            context
                .sweep_extreme
                .zip(context.atr_at_sweep)
                .map(|(extreme, atr)| match context.direction.as_deref() {
                    Some("bullish" | "long") => extreme - MIN_STRUCTURE_STOP_BUFFER_ATR * atr,
                    Some("bearish" | "short") => extreme + MIN_STRUCTURE_STOP_BUFFER_ATR * atr,
                    _ => f64::NAN,
                })
                .filter(|price| price.is_finite() && *price > 0.0)
        }),
        stop_buffer_atr: Some(MIN_STRUCTURE_STOP_BUFFER_ATR),
        target_anchor: context.and_then(|context| {
            context
                .target_level
                .map(|_| "confirmed_opposing_swing".to_owned())
        }),
        target_price: context.and_then(|context| context.target_level),
        blockers: blockers.clone(),
    };
    candidate_arm.counterfactual_path = Some(project_rev_sfp_counterfactual_path(
        &attribution,
        markout,
        source_path,
        candidate_arm.stop_price,
    ));
    if let Some(context) = attribution.context.as_mut() {
        context.scout_arm_evidence = Some(strategies::StructureScoutArmEvidence {
            schema_version: 1,
            signal_timestamp_ms: markout.signal_timestamp_ms,
            evaluated_timestamp_ms: markout.evaluated_timestamp_ms,
            request_id: format!("rev-sfp-trial:v1:{request_fingerprint}"),
            comparison_id: format!("rev-sfp-comparison:v1:{request_fingerprint}"),
            arm_id: candidate_arm.arm_id.clone(),
            arm_role: candidate_arm.arm_role.clone(),
            hypothesis: candidate_arm.hypothesis.clone(),
            status: candidate_arm.status.clone(),
            stop_anchor: candidate_arm.stop_anchor.clone(),
            stop_price: candidate_arm.stop_price,
            stop_buffer_atr: candidate_arm.stop_buffer_atr,
            target_anchor: candidate_arm.target_anchor.clone(),
            target_price: candidate_arm.target_price,
            source_quote_path_digest: candidate_arm.source_quote_path_digest.clone(),
            quote_fx_path_digest: candidate_arm.quote_fx_path_digest.clone(),
            modeled_cost_status: candidate_arm.modeled_cost_status.clone(),
            counterfactual_path: candidate_arm.counterfactual_path.as_ref().map(|path| {
                strategies::StructureScoutCounterfactualPath {
                    status: path.status.clone(),
                    observation_window_complete: path.observation_window_complete,
                    fallback: path.fallback.clone(),
                    trigger_kind: path.trigger_kind.clone(),
                    executable_side: path.executable_side.clone(),
                    trigger_timestamp_ms: path.trigger_timestamp_ms,
                    trigger_quote_price: path.trigger_quote_price,
                    source_record_id: path.source_record_id.clone(),
                    observation_end_timestamp_ms: path.observation_end_timestamp_ms,
                    reason: path.reason.clone(),
                }
            }),
            blockers: candidate_arm.blockers.clone(),
        });
    }
    Some(RevSfpAlternativeArmRequest {
        schema_version: 1,
        request_id: format!("rev-sfp-trial:v1:{request_fingerprint}"),
        comparison_id: format!("rev-sfp-comparison:v1:{request_fingerprint}"),
        status: status.to_owned(),
        source_insight_event_id: source_event_id,
        opportunity_cluster_id: attribution.opportunity_cluster_id.clone(),
        profile_id,
        profile_version,
        decision_time_ms,
        attribution,
        baseline_arm,
        candidate_arm,
        source_quote_path_status: source_path["status"]
            .as_str()
            .unwrap_or("unavailable")
            .to_owned(),
        quote_fx_path_status: fx_path["status"]
            .as_str()
            .unwrap_or("unavailable")
            .to_owned(),
        modeled_cost_status: costs["status"].as_str().unwrap_or("unavailable").to_owned(),
        source_path_event_count,
        blockers,
    })
}

fn attach_rev_sfp_arm_attribution(
    outcome: &mut ScoutOutcomeRequest,
    request_attribution: Option<strategies::StructureAttribution>,
) {
    let Some(mut attribution) = request_attribution else {
        return;
    };
    if let Some(existing) = outcome.structure_attribution.as_ref() {
        attribution.arm_role = existing.arm_role.clone();
    }
    outcome.structure_attribution = Some(attribution);
}

fn scout_horizon_is_timely(markout: &ScoutMarkoutRequest) -> bool {
    let due_at = markout
        .signal_timestamp_ms
        .saturating_add(markout.horizon_seconds.saturating_mul(1_000));
    let maximum_delay_ms = markout.horizon_seconds.max(30).saturating_mul(1_000);
    markout.evaluated_timestamp_ms >= due_at
        && markout.evaluated_timestamp_ms.saturating_sub(due_at) <= maximum_delay_ms
}

fn scout_markout_observation(
    instance: &serde_json::Value,
    markout: &ScoutMarkoutRequest,
) -> Option<serde_json::Value> {
    let timestamp = instance["signal_timestamp"].as_u64()?;
    if instance["symbol"].as_str() != Some(markout.symbol.as_str())
        || instance["decision_id"].as_str() != Some(markout.decision_id.as_str())
        || timestamp.abs_diff(markout.signal_timestamp_ms) > 10_000
        || markout.evaluated_timestamp_ms < markout.signal_timestamp_ms
        || !markout.taker_fee_rate.is_finite()
        || markout.taker_fee_rate < 0.0
        || (markout.observation_only
            && (!matches!(markout.horizon_seconds, 60 | 300 | 900 | 3_600)
                || !scout_horizon_is_timely(markout)))
        || [
            markout.long_net_percent,
            markout.short_net_percent,
            markout.reference_entry_price,
            markout.reference_exit_price,
            markout.entry_bid,
            markout.entry_ask,
            markout.exit_bid,
            markout.exit_ask,
            markout.long_gross_percent,
            markout.short_gross_percent,
            markout.path_high,
            markout.path_low,
        ]
        .into_iter()
        .flatten()
        .any(|value| !value.is_finite())
    {
        return None;
    }
    let direction = instance["direction"].as_str()?;
    let direction_net_return = match direction {
        "bullish" => markout.long_net_percent,
        "bearish" => markout.short_net_percent,
        _ => return None,
    };
    direction_net_return?;
    let scout_path_evidence = persisted_scout_path_evidence(markout.scout_path_evidence.as_ref());
    Some(serde_json::json!({
        "kind": if markout.observation_only { "horizon" } else { "strategy_exit" },
        "horizon_seconds": markout.horizon_seconds,
        "evaluated_timestamp_ms": markout.evaluated_timestamp_ms,
        "taker_fee_rate": markout.taker_fee_rate,
        "reference_entry_price": markout.reference_entry_price,
        "reference_exit_price": markout.reference_exit_price,
        "entry_bid": markout.entry_bid,
        "entry_ask": markout.entry_ask,
        "exit_bid": markout.exit_bid,
        "exit_ask": markout.exit_ask,
        "long_gross_percent": markout.long_gross_percent,
        "short_gross_percent": markout.short_gross_percent,
        "long_net_percent": markout.long_net_percent,
        "short_net_percent": markout.short_net_percent,
        "path_high": markout.path_high,
        "path_low": markout.path_low,
        "long_time_to_positive_net_seconds": markout.long_time_to_positive_net_seconds,
        "short_time_to_positive_net_seconds": markout.short_time_to_positive_net_seconds,
        "scout_path_evidence": scout_path_evidence,
    }))
}

fn persisted_scout_path_evidence(value: Option<&serde_json::Value>) -> serde_json::Value {
    let Some(value) = value else {
        return serde_json::json!({"schema_version":1,"status":"unknown","reason":"legacy_markout_missing_path_evidence","maximum_favorable_excursion_percent":null,"maximum_adverse_excursion_percent":null});
    };
    let status = value.get("status").and_then(serde_json::Value::as_str);
    let complete = value.get("complete").and_then(serde_json::Value::as_bool);
    let valid_v1 = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        == Some(1)
        && matches!(
            (status, complete),
            (Some("complete"), Some(true)) | (Some("incomplete"), Some(false))
        )
        || value
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            == Some(1)
            && status == Some("unavailable");
    if valid_v1 {
        value.clone()
    } else {
        serde_json::json!({"schema_version":1,"status":"unknown","reason":"unsupported_or_malformed_path_evidence","source_value":value,"maximum_favorable_excursion_percent":null,"maximum_adverse_excursion_percent":null})
    }
}

fn structure_outcome_disposition(
    attribution: &strategies::StructureAttribution,
    markout: &ScoutMarkoutRequest,
    direction: &str,
    existing: Option<&str>,
) -> String {
    // Preserve explicit negative/stale/mismatched states supplied by the
    // source. Scout outcomes must not turn those into usable policy evidence.
    if matches!(existing, Some("stale" | "mismatched" | "unsupported")) {
        return existing.unwrap_or("incomplete").to_owned();
    }
    let context = attribution.context.as_ref();
    let decision_time = markout.signal_timestamp_ms;
    let stale = context.is_some_and(|context| {
        context
            .occurred_at_ms
            .is_some_and(|occurred| occurred > decision_time)
            || context
                .detected_at_ms
                .is_some_and(|detected| detected > decision_time)
            || context
                .confirmed_at_ms
                .is_some_and(|confirmed| confirmed > decision_time)
            || context
                .expiry_at_ms
                .is_some_and(|expiry| decision_time > expiry)
    });
    if stale {
        return "stale".to_owned();
    }
    let geometry_complete = context.is_some_and(|context| {
        context.level.is_some()
            && context.sweep_extreme.is_some()
            && context.penetration_atr.is_some()
            && context.occurred_at_ms.is_some()
            && context.detected_at_ms.is_some()
            && context.confirmed_at_ms.is_some()
            && context.expiry_at_ms.is_some()
            && context.confirmation_bars.is_some()
    });
    let path_complete = markout.scout_path_evidence.as_ref().is_some_and(|path| {
        path["schema_version"].as_u64() == Some(1)
            && path["status"].as_str() == Some("complete")
            && path["complete"].as_bool() == Some(true)
            && path["source"].as_str() == Some("per_symbol_book_event")
            && path["direction"].as_str() == Some(direction)
            && path["executable_side"].as_str()
                == Some(if direction == "bullish" {
                    "sell_bid_for_long"
                } else {
                    "buy_ask_for_short"
                })
            && path["sample_count"].as_u64().is_some_and(|count| count > 0)
            && path["source_timestamps_monotonic"].as_bool() == Some(true)
    });
    let prices_and_fees_present = markout.taker_fee_rate.is_finite()
        && markout.taker_fee_rate >= 0.0
        && [
            markout.reference_entry_price,
            markout.reference_exit_price,
            markout.entry_bid,
            markout.entry_ask,
            markout.exit_bid,
            markout.exit_ask,
        ]
        .into_iter()
        .flatten()
        .all(|price| price.is_finite() && price > 0.0)
        && markout.reference_entry_price.is_some()
        && markout.reference_exit_price.is_some()
        && markout.entry_bid.is_some()
        && markout.entry_ask.is_some()
        && markout.exit_bid.is_some()
        && markout.exit_ask.is_some();
    if !attribution.has_verified_parameters()
        || !geometry_complete
        || !path_complete
        || !prices_and_fees_present
    {
        "incomplete".to_owned()
    } else {
        existing.unwrap_or("untested").to_owned()
    }
}

async fn record_scout_markout_observation(
    service: &ServiceState,
    decision_id: &str,
    observation: serde_json::Value,
) -> Result<(), (StatusCode, String)> {
    let mut state = service.scout.data.lock().await;
    ensure_scout_instance_loaded(&mut state, &service.scout.path, decision_id)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let Some(instance) = state.scout_instances.get_mut(decision_id) else {
        return Ok(());
    };
    let observations = instance
        .get("scout_markout_observations")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let duplicate_index = observations.iter().position(|existing| {
        existing["kind"] == observation["kind"]
            && (observation["kind"] == "strategy_exit"
                || existing["horizon_seconds"] == observation["horizon_seconds"])
    });
    let mut observations = observations;
    if let Some(index) = duplicate_index {
        let existing_trial = &observations[index]["revSfpAlternativeArmRequest"];
        let new_trial = &observation["revSfpAlternativeArmRequest"];
        let old_status = existing_trial["status"].as_str();
        let new_status = new_trial["status"].as_str();
        let should_upgrade = !new_trial.is_null()
            && (existing_trial.is_null()
                || (old_status == Some("incomplete")
                    && matches!(new_status, Some("stale" | "untested"))));
        if !should_upgrade {
            return Ok(());
        }
        observations[index]["revSfpAlternativeArmRequest"] = new_trial.clone();
    } else {
        observations.push(observation);
    }
    instance["scout_markout_observations"] = serde_json::json!(observations);
    state.scout_lifecycle_updated_at_ms = state.scout_lifecycle_updated_at_ms.max(scout_now_ms());
    persist_scout_state(
        &service.scout.path,
        &state,
        &[&format!("scout_instances@{decision_id}")],
    )?;
    Ok(())
}

fn scout_outcome_from_markout(
    instance: &serde_json::Value,
    markout: ScoutMarkoutRequest,
) -> Option<ScoutOutcomeRequest> {
    if instance["symbol"].as_str() != Some(markout.symbol.as_str())
        || instance["decision_id"].as_str() != Some(markout.decision_id.as_str())
        || instance["signal_timestamp"]
            .as_u64()
            .is_none_or(|timestamp| timestamp.abs_diff(markout.signal_timestamp_ms) > 10_000)
        || markout.evaluated_timestamp_ms < markout.signal_timestamp_ms
        || (markout.observation_only && !scout_horizon_is_timely(&markout))
        || (!markout.observation_only && instance["scout_net_return_percent"].is_number())
        || !markout.taker_fee_rate.is_finite()
        || markout.taker_fee_rate < 0.0
    {
        return None;
    }
    let direction = instance["direction"].as_str().unwrap_or_default();
    let markout_net_return_percent = match direction {
        "bullish" => markout.long_net_percent,
        "bearish" => markout.short_net_percent,
        _ => None,
    };
    let markout_net_return_percent =
        markout_net_return_percent.filter(|value| value.is_finite())?;
    let early_exit_return = (!markout.observation_only
        && instance["scout_exit_scenario"].as_str() == Some("strategy"))
    .then(|| instance["scout_thesis_failure_exit_net_return_percent"].as_f64())
    .flatten()
    .filter(|value| value.is_finite());
    let net_return_percent = early_exit_return.unwrap_or(markout_net_return_percent);
    let notional = instance["scout_notional_usd"].as_f64().unwrap_or_default();
    let learning_context = instance["scout_learning_context"].as_str()?.to_owned();
    let structure_attribution = match instance.get("structure_attribution") {
        Some(value) if !value.is_null() => {
            let mut attribution: strategies::StructureAttribution =
                serde_json::from_value(value.clone()).ok()?;
            match instance["scout_comparison_role"].as_str() {
                Some("baseline") => attribution.arm_role = "baseline".to_owned(),
                Some("variant") => attribution.arm_role = "context".to_owned(),
                _ => {}
            }
            if !attribution.is_valid() {
                return None;
            }
            Some(attribution)
        }
        _ => None,
    };
    let structure_policy_reference = match instance.get("structure_policy_reference") {
        Some(value) if !value.is_null() => {
            let reference: strategies::StructurePolicyReference =
                serde_json::from_value(value.clone()).ok()?;
            let profile_id = instance["source_learning_profile_id"].as_str()?;
            let profile_version = instance["source_learning_profile_version"].as_u64()?;
            if !reference.matches_profile(profile_id, profile_version) {
                return None;
            }
            Some(reference)
        }
        _ => None,
    };
    let structure_evidence_disposition = structure_attribution
        .as_ref()
        .map(|attribution| {
            structure_outcome_disposition(
                attribution,
                &markout,
                direction,
                instance["structure_evidence_disposition"].as_str(),
            )
        })
        .or_else(|| {
            instance["structure_evidence_disposition"]
                .as_str()
                .map(str::to_owned)
        });
    // Keep the source-issued catalogue observation opaque and distinct from
    // the policy-attribution evidence disposition above. It is intentionally
    // not inferred from attribution or other markout data.
    let structure_observation = instance
        .get("structure_observation")
        .filter(|value| !value.is_null())
        .cloned();
    let structure_observation_disposition = instance
        .get("structure_observation_disposition")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    if !notional.is_finite() || notional <= 0.0 {
        return None;
    }
    Some(ScoutOutcomeRequest {
        decision_id: markout.decision_id,
        source_insight_event_id: instance["source_insight_event_id"]
            .as_str()
            .filter(|value| strategies::core::feedback::valid_source_insight_event_id(value))
            .map(str::to_owned),
        learning_context,
        simulated_net_pnl_usd: notional * net_return_percent / 100.0,
        net_return_percent,
        signal_timestamp_ms: markout.signal_timestamp_ms,
        evaluated_timestamp_ms: markout.evaluated_timestamp_ms,
        market_regime: canonical_market_regime(instance["market_regime"].as_str()),
        taker_fee_rate: markout.taker_fee_rate,
        symbol: markout.symbol,
        strategy: instance["strategy"].as_str().unwrap_or_default().to_owned(),
        source_profile_id: instance["source_learning_profile_id"]
            .as_str()
            .map(str::to_owned),
        source_profile_version: instance["source_learning_profile_version"].as_u64(),
        horizon_seconds: markout.observation_only.then_some(markout.horizon_seconds),
        structure_attribution,
        structure_policy_reference,
        structure_evidence_disposition,
        structure_observation,
        structure_observation_disposition,
        executable_arm_evidence: markout.executable_arm_evidence.clone(),
        strategy_parameters: serde_json::from_value(instance["strategy_parameters"].clone())
            .unwrap_or_default(),
        exit_scenario: if markout.observation_only {
            format!("horizon-{}", markout.horizon_seconds)
        } else {
            instance["scout_exit_scenario"]
                .as_str()
                .unwrap_or("strategy")
                .to_owned()
        },
        sample_group_id: if markout.observation_only {
            String::new()
        } else {
            instance["scout_sample_group_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        },
        scout_parameter_key: instance["scout_parameter_key"].as_str().map(str::to_owned),
        scout_parameter_value: instance["scout_parameter_value"].as_f64(),
        scout_parameter_profile_symbol: instance["scout_parameter_profile_symbol"]
            .as_str()
            .map(str::to_owned),
        scout_comparison_id: instance["scout_comparison_id"].as_str().map(str::to_owned),
        scout_comparison_ids: instance["scout_comparison_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect(),
        scout_comparison_zero_sides: serde_json::from_value(
            instance["scout_comparison_zero_sides"].clone(),
        )
        .unwrap_or_default(),
        scout_comparison_role: instance["scout_comparison_role"]
            .as_str()
            .map(str::to_owned),
        scout_comparison_zero_role: instance["scout_comparison_zero_role"]
            .as_str()
            .map(str::to_owned),
        scout_comparison_parameter_key: instance["scout_comparison_parameter_key"]
            .as_str()
            .map(str::to_owned),
        scout_comparison_parameter_value: instance["scout_comparison_parameter_value"].as_f64(),
        scout_comparison_parameter_profile_symbol:
            instance["scout_comparison_parameter_profile_symbol"]
                .as_str()
                .map(str::to_owned),
        strategy_parameter_specs: serde_json::from_value(
            instance["strategy_parameter_specs"].clone(),
        )
        .unwrap_or_default(),
    })
}

async fn receive_scout_horizon_outcome(
    service: &ServiceState,
    outcome: ScoutOutcomeRequest,
) -> Result<StatusCode, (StatusCode, String)> {
    let tested = validate_scout_outcome(&outcome)?;
    let outcome_key = scout_outcome_idempotency_key(&outcome);
    let mut state = service.scout.data.lock().await;
    if state.seen.contains(&outcome_key)
        || scout_record_exists(&service.scout.path, "seen", &outcome_key)?
    {
        return Ok(StatusCode::NO_CONTENT);
    }

    let mut changed_sections = BTreeSet::from(["seen".to_owned()]);
    if let Some(event) = learning_outcome_event(&outcome, &tested) {
        if !outbox_has_learning(&state, &event) {
            state.outbox.push(ScoutOutboxItem::Learning(event));
            changed_sections.insert("outbox".to_owned());
        }
    }
    if outcome.scout_comparison_role.is_some() {
        let (_, paired_ids) = record_paired_scout_outcome(&mut state, &outcome);
        changed_sections.insert("outbox".to_owned());
        changed_sections.extend(paired_ids.into_iter().map(|id| format!("pairs@{id}")));
    }
    state.seen.insert(outcome_key);
    while state.seen.len() > 100_000 {
        if let Some(oldest) = state.seen.iter().next().cloned() {
            state.seen.remove(&oldest);
        }
    }
    let changed_sections = changed_sections
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    persist_scout_state(&service.scout.path, &state, &changed_sections)?;
    drop(state);
    schedule_scout_outbox_flush(service);
    Ok(StatusCode::NO_CONTENT)
}

async fn receive_scout_outcome(
    State(service): State<ServiceState>,
    Json(outcome): Json<ScoutOutcomeRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    let tested = validate_scout_outcome(&outcome)?;
    let mut projection_changed = false;
    {
        let mut state = service.scout.data.lock().await;
        let outcome_key = scout_outcome_idempotency_key(&outcome);
        if !state.seen.contains(&outcome_key)
            && !scout_record_exists(&service.scout.path, "seen", &outcome_key)?
        {
            // Build the new close state off to the side. A failed durable write
            // must leave the live idempotency key and instance open so the
            // same outcome can be retried safely.
            let mut candidate = state.clone();
            let mut changed_records = BTreeSet::from([
                format!("outcomes@{outcome_key}"),
                format!("scout_instances@{}", outcome.decision_id),
                format!("seen@{outcome_key}"),
            ]);
            if let Some(event) = learning_outcome_event(&outcome, &tested) {
                if !outbox_has_learning(&candidate, &event) {
                    candidate.outbox.push(ScoutOutboxItem::Learning(event));
                }
            }
            let (paired_updates, paired_ids) =
                record_paired_scout_outcome(&mut candidate, &outcome);
            for comparison_id in paired_ids {
                changed_records.insert(format!("pairs@{comparison_id}"));
            }
            insert_scout_outcome(&mut candidate, outcome_key.clone(), outcome.clone());
            ensure_scout_instance_loaded(&mut candidate, &service.scout.path, &outcome.decision_id)
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
            if let Some(instance) = candidate.scout_instances.get_mut(&outcome.decision_id) {
                instance["scout_net_return_percent"] =
                    serde_json::json!(outcome.net_return_percent);
                instance["scout_evaluated_timestamp_ms"] =
                    serde_json::json!(outcome.evaluated_timestamp_ms);
                instance["scout_taker_fee_rate"] = serde_json::json!(outcome.taker_fee_rate);
            }
            for (variant_id, delta) in paired_updates {
                changed_records.insert(format!("scout_instances@{variant_id}"));
                ensure_scout_instance_loaded(&mut candidate, &service.scout.path, &variant_id)
                    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
                if let Some(instance) = candidate.scout_instances.get_mut(&variant_id) {
                    instance["paired_delta_percent"] = serde_json::json!(delta);
                }
            }
            trim_scout_outcome_cache(&mut candidate);
            if !outcome.sample_group_id.is_empty() {
                changed_records.insert(format!(
                    "scout_sample_active_scenarios@{}",
                    outcome.sample_group_id
                ));
                changed_records.insert(format!("scout_plan_profiles@{}", outcome.sample_group_id));
                changed_records.insert(format!("scout_active_audits@{}", outcome.sample_group_id));
                let finished = candidate
                    .scout_sample_active_scenarios
                    .get_mut(&outcome.sample_group_id)
                    .is_some_and(|scenarios| {
                        let token = format!("{}|{}", outcome.decision_id, outcome.exit_scenario);
                        if !scenarios.remove(&token) {
                            scenarios.remove(&outcome.exit_scenario);
                        }
                        scenarios.is_empty()
                    });
                if finished {
                    candidate
                        .scout_sample_active_scenarios
                        .remove(&outcome.sample_group_id);
                    candidate
                        .scout_plan_profiles
                        .remove(&outcome.sample_group_id);
                    candidate
                        .scout_active_audits
                        .remove(&outcome.sample_group_id);
                }
            }
            candidate.scout_lifecycle_updated_at_ms =
                candidate.scout_lifecycle_updated_at_ms.max(scout_now_ms());
            candidate.seen.insert(outcome_key.clone());
            while candidate.seen.len() > 100_000 {
                if let Some(oldest) = candidate.seen.iter().next().cloned() {
                    candidate.seen.remove(&oldest);
                    changed_records.insert(format!("seen@{oldest}"));
                }
            }
            let mut changed_sections = vec!["outbox".to_owned()];
            changed_sections.extend(changed_records);
            let changed_sections = changed_sections
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            persist_scout_state(&service.scout.path, &candidate, &changed_sections)?;
            *state = candidate;
            projection_changed = true;
        }
    }
    if projection_changed {
        // The durable outcome and its updated Scout instance are now visible
        // to report readers. Evict cached open/resolved projections only after
        // persistence succeeds so a failed write cannot fabricate a transition.
        service.scout_outcomes_cache.lock().await.clear();
    }
    schedule_scout_outbox_flush(&service);
    Ok(StatusCode::NO_CONTENT)
}

fn outcome_comparison_ids(outcome: &ScoutOutcomeRequest) -> Vec<String> {
    if outcome.scout_comparison_role.as_deref() == Some("baseline")
        && !outcome.scout_comparison_ids.is_empty()
    {
        outcome.scout_comparison_ids.clone()
    } else {
        outcome.scout_comparison_id.iter().cloned().collect()
    }
}

async fn get_scout_lifecycle_state(
    State(service): State<ServiceState>,
) -> Json<ScoutLifecycleSnapshot> {
    let state = service.scout.data.lock().await;
    Json(ScoutLifecycleSnapshot {
        updated_at_ms: state.scout_lifecycle_updated_at_ms,
        scout_sample_at_ms: state.scout_sample_at_ms.clone(),
        scout_sample_active_scenarios: state.scout_sample_active_scenarios.clone(),
        scout_variant_rotation_cursor: state.scout_variant_rotation_cursor,
    })
}

async fn set_scout_lifecycle_state(
    State(service): State<ServiceState>,
    Json(snapshot): Json<ScoutLifecycleSnapshot>,
) -> Result<StatusCode, (StatusCode, String)> {
    if snapshot.scout_sample_at_ms.len() > 100_000
        || snapshot.scout_sample_active_scenarios.len() > 10_000
        || snapshot.scout_variant_rotation_cursor > 1_000_000_000
        || snapshot
            .scout_sample_at_ms
            .keys()
            .any(|key| key.is_empty() || key.len() > 512)
        || snapshot
            .scout_sample_active_scenarios
            .iter()
            .any(|(group, scenarios)| {
                group.is_empty()
                    || group.len() > 512
                    || scenarios.len() > 10_000
                    || scenarios
                        .iter()
                        .any(|scenario| scenario.is_empty() || scenario.len() > 512)
            })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid Scout lifecycle state".into(),
        ));
    }
    let mut state = service.scout.data.lock().await;
    if snapshot.updated_at_ms < state.scout_lifecycle_updated_at_ms {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.scout_sample_at_ms = snapshot.scout_sample_at_ms;
    state.scout_sample_active_scenarios = snapshot.scout_sample_active_scenarios;
    state.scout_variant_rotation_cursor = snapshot.scout_variant_rotation_cursor;
    state.scout_lifecycle_updated_at_ms = snapshot.updated_at_ms;
    persist_scout_state(
        &service.scout.path,
        &state,
        &["scout_sample_at_ms", "scout_sample_active_scenarios"],
    )?;
    Ok(StatusCode::NO_CONTENT)
}

fn dated_carry_markout(
    entry: &strategies::DatedCarryEntryCandidate,
    exit: &strategies::DatedCarryEntryCandidate,
) -> Option<f64> {
    const SLIPPAGE: f64 = 0.0005;
    let quantity = entry.quantity;
    let entry_spot = entry.spot_ask * (1.0 + SLIPPAGE);
    let entry_future = entry.future_bid * (1.0 - SLIPPAGE);
    let exit_spot = exit.spot_bid * (1.0 - SLIPPAGE);
    let exit_future = exit.future_ask * (1.0 + SLIPPAGE);
    let entry_fees = quantity * (0.001 * entry_spot + 0.0005 * entry_future);
    let exit_fees = quantity * (0.001 * exit_spot + 0.0005 * exit_future);
    let net =
        quantity * (exit_spot - entry_spot + entry_future - exit_future) - entry_fees - exit_fees;
    let notional = quantity * entry_spot;
    (quantity.is_finite()
        && quantity > 0.0
        && [entry_spot, entry_future, exit_spot, exit_future, notional]
            .iter()
            .all(|v| v.is_finite() && *v > 0.0)
        && net.is_finite())
    .then_some(net / notional * 100.0)
}

#[cfg(test)]
fn apply_scout_lifecycle_observation(
    state: &mut PersistedState,
    request: &ScoutLifecycleObserveRequest,
) -> ScoutLifecycleObserveResponse {
    apply_scout_lifecycle_observation_with_changes(state, request).0
}

fn apply_scout_lifecycle_observation_with_changes(
    state: &mut PersistedState,
    request: &ScoutLifecycleObserveRequest,
) -> (ScoutLifecycleObserveResponse, BTreeSet<String>) {
    if let Some(response) = state.scout_observation_results.get(&request.request_id) {
        return (response.clone(), BTreeSet::new());
    }
    let mut changed_records = BTreeSet::new();
    let mut finalized_count = 0usize;
    let ids = state
        .scout_pending_samples
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    for id in ids {
        let Some(ScoutSamplePayload::DatedCarryProbe(probe)) =
            state.scout_pending_samples.get(&id).cloned()
        else {
            continue;
        };
        if dated_carry_profile_symbol(&probe.candidate.spot_symbol).as_deref()
            != Some(probe.profile_symbol.as_str())
        {
            state.scout_pending_samples.remove(&id);
            state.scout_sample_active_scenarios.remove(&id);
            state.scout_plan_profiles.remove(&id);
            changed_records.insert(format!("scout_pending_samples@{id}"));
            changed_records.insert(format!("scout_sample_active_scenarios@{id}"));
            changed_records.insert(format!("scout_plan_profiles@{id}"));
            continue;
        }
        let age = request.now_ms.saturating_sub(probe.opened_at_ms);
        if age > 3 * 86_400_000 {
            if state.scout_pending_samples.remove(&id).is_some() {
                changed_records.insert(format!("scout_pending_samples@{id}"));
            }
            if state.scout_sample_active_scenarios.remove(&id).is_some() {
                changed_records.insert(format!("scout_sample_active_scenarios@{id}"));
            }
            if state.scout_plan_profiles.remove(&id).is_some() {
                changed_records.insert(format!("scout_plan_profiles@{id}"));
            }
            continue;
        }
        if age < 86_400_000 {
            continue;
        }
        let net_return_percent = if probe.would_enter {
            let Some(exit) = request.candidates.iter().find(|candidate| {
                candidate.spot_symbol == probe.candidate.spot_symbol
                    && candidate.future_symbol == probe.candidate.future_symbol
            }) else {
                continue;
            };
            let Some(markout) = dated_carry_markout(&probe.candidate, exit) else {
                continue;
            };
            markout
        } else {
            0.0
        };
        let specs = probe
            .parameter_specs
            .iter()
            .filter(|spec| probe.tested_parameters.contains_key(&spec.key))
            .cloned()
            .collect::<Vec<_>>();
        let paired = probe.comparison_role.is_some();
        if !paired {
            let event = FeedbackEvent::ScoutOutcome {
                event_id: format!(
                    "dated-carry-scout:{}:{}:{}",
                    probe.candidate.future_symbol, probe.opened_at_ms, probe.parameter_key
                ),
                observed_at_ms: request.now_ms,
                source_insight_event_id: None,
                learning_context: None,
                market_regime: None,
                symbol: probe.profile_symbol.clone(),
                strategy: probe.strategy.clone(),
                source_profile_id: None,
                source_profile_version: None,
                horizon_seconds: None,
                structure_attribution: None,
                structure_policy_reference: None,
                structure_evidence_disposition: None,
                structure_observation: None,
                structure_observation_disposition: None,
                executable_arm_evidence: None,
                profile_id: strategies::profile_id(
                    &probe.profile_symbol,
                    &probe.strategy,
                    &probe.parameters,
                ),
                parameters: probe.parameters.clone(),
                baseline_parameters: BTreeMap::new(),
                comparison: strategies::ScoutComparisonMetadata::Independent,
                specs: specs.clone(),
                net_return_percent,
            };
            if !outbox_has_learning(state, &event) {
                state.outbox.push(ScoutOutboxItem::Learning(event));
            }
        }
        if probe.would_enter || paired {
            let mut tested_profile = probe.parameters.clone();
            tested_profile.extend(probe.tested_parameters.clone());
            let notional = probe.candidate.quantity * probe.candidate.spot_ask;
            let outcome = ScoutOutcomeRequest {
                decision_id: probe.sample_id.clone(),
                source_insight_event_id: None,
                learning_context: format!("scout:dated-carry:{}", probe.profile_symbol),
                simulated_net_pnl_usd: notional * net_return_percent / 100.0,
                net_return_percent,
                signal_timestamp_ms: probe.opened_at_ms,
                evaluated_timestamp_ms: request.now_ms,
                market_regime: None,
                taker_fee_rate: 0.0,
                symbol: probe.profile_symbol.clone(),
                strategy: strategies::Strategy::DatedCarry.as_str().to_owned(),
                source_profile_id: None,
                source_profile_version: None,
                horizon_seconds: None,
                structure_attribution: None,
                structure_policy_reference: None,
                structure_evidence_disposition: None,
                structure_observation: None,
                structure_observation_disposition: None,
                executable_arm_evidence: None,
                strategy_parameters: tested_profile,
                exit_scenario: "strategy".into(),
                sample_group_id: probe.sample_id.clone(),
                scout_parameter_key: (probe.comparison_role.as_deref() == Some("variant"))
                    .then(|| probe.parameter_key.clone()),
                scout_parameter_value: (probe.comparison_role.as_deref() == Some("variant"))
                    .then_some(probe.parameter_value),
                scout_parameter_profile_symbol: (probe.comparison_role.as_deref()
                    == Some("variant"))
                .then(|| probe.profile_symbol.clone()),
                scout_comparison_id: probe.comparison_id.clone(),
                scout_comparison_ids: probe.comparison_ids.clone(),
                scout_comparison_zero_sides: Vec::new(),
                scout_comparison_role: probe.comparison_role.clone(),
                scout_comparison_zero_role: None,
                scout_comparison_parameter_key: (probe.comparison_role.as_deref()
                    == Some("variant"))
                .then(|| probe.parameter_key.clone()),
                scout_comparison_parameter_value: (probe.comparison_role.as_deref()
                    == Some("variant"))
                .then_some(probe.parameter_value),
                scout_comparison_parameter_profile_symbol: (probe.comparison_role.as_deref()
                    == Some("variant"))
                .then(|| probe.profile_symbol.clone()),
                strategy_parameter_specs: probe.parameter_specs.clone(),
            };
            let key = scout_outcome_idempotency_key(&outcome);
            insert_scout_outcome(state, key.clone(), outcome.clone());
            changed_records.insert(format!("outcomes@{key}"));
            if paired {
                let (paired_updates, paired_ids) = record_paired_scout_outcome(state, &outcome);
                changed_records.extend(paired_ids.into_iter().map(|id| format!("pairs@{id}")));
                changed_records.extend(
                    paired_updates
                        .into_iter()
                        .map(|(id, _)| format!("scout_instances@{id}")),
                );
            }
            trim_scout_outcome_cache(state);
        }
        if state.scout_pending_samples.remove(&id).is_some() {
            changed_records.insert(format!("scout_pending_samples@{id}"));
        }
        if state.scout_sample_active_scenarios.remove(&id).is_some() {
            changed_records.insert(format!("scout_sample_active_scenarios@{id}"));
        }
        if state.scout_plan_profiles.remove(&id).is_some() {
            changed_records.insert(format!("scout_plan_profiles@{id}"));
        }
        finalized_count += 1;
    }
    let response = ScoutLifecycleObserveResponse { finalized_count };
    state
        .scout_observation_results
        .insert(request.request_id.clone(), response.clone());
    changed_records.insert(format!("scout_observation_results@{}", request.request_id));
    while state.scout_observation_results.len() > 10_000 {
        if let Some(oldest) = state.scout_observation_results.keys().next().cloned() {
            state.scout_observation_results.remove(&oldest);
            changed_records.insert(format!("scout_observation_results@{oldest}"));
        }
    }
    trim_scout_instance_cache(state);
    state.scout_lifecycle_updated_at_ms = state.scout_lifecycle_updated_at_ms.max(request.now_ms);
    (response, changed_records)
}

// Active audits are duplicated in SQLite-backed `scout_instances` for report
// and markout use. Keep the replay-state copy bounded independently.
const MAX_ACTIVE_SCOUT_AUDIT_GROUPS: usize = 128;
const MAX_ACTIVE_SCOUT_AUDITS: usize = 4_096;
fn trim_active_scout_audits(state: &mut PersistedState) -> Vec<String> {
    let mut active_audit_count = state
        .scout_active_audits
        .values()
        .map(Vec::len)
        .sum::<usize>();
    let mut evicted = Vec::new();
    while state.scout_active_audits.len() > MAX_ACTIVE_SCOUT_AUDIT_GROUPS
        || active_audit_count > MAX_ACTIVE_SCOUT_AUDITS
    {
        let oldest = state
            .scout_active_audits
            .iter()
            .min_by_key(|(_, audits)| {
                audits
                    .iter()
                    .filter_map(|audit| audit["timestamp"].as_u64())
                    .min()
                    .unwrap_or_default()
            })
            .map(|(group, _)| group.clone());
        let Some(oldest) = oldest else { break };
        if let Some(audits) = state.scout_active_audits.remove(&oldest) {
            active_audit_count = active_audit_count.saturating_sub(audits.len());
        }
        evicted.push(oldest);
    }
    evicted
}

async fn observe_scout_lifecycle(
    State(service): State<ServiceState>,
    Json(request): Json<ScoutLifecycleObserveRequest>,
) -> Result<Json<ScoutLifecycleObserveResponse>, (StatusCode, String)> {
    if request.request_id.is_empty()
        || request.request_id.len() > 240
        || request.candidates.len() > 10_000
        || request.now_ms > scout_now_ms().saturating_add(5_000)
        || request.candidates.iter().any(|candidate| {
            candidate.spot_symbol.is_empty()
                || candidate.future_symbol.is_empty()
                || dated_carry_profile_symbol(&candidate.spot_symbol).is_none()
                || ![
                    candidate.quantity,
                    candidate.spot_ask,
                    candidate.future_bid,
                    candidate.spot_bid,
                    candidate.future_ask,
                ]
                .iter()
                .all(|v| v.is_finite())
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid Scout lifecycle observation".into(),
        ));
    }
    let mut state = service.scout.data.lock().await;
    if let Some(response) = state.scout_observation_results.get(&request.request_id) {
        let response = response.clone();
        drop(state);
        schedule_scout_outbox_flush(&service);
        return Ok(Json(response));
    }
    let (response, changed_records) =
        apply_scout_lifecycle_observation_with_changes(&mut state, &request);
    if !changed_records.is_empty() {
        let mut changed_sections = vec!["outbox".to_owned()];
        changed_sections.extend(changed_records);
        let changed_sections = changed_sections
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        persist_scout_state(&service.scout.path, &state, &changed_sections)?;
    }
    drop(state);
    schedule_scout_outbox_flush(&service);
    Ok(Json(response))
}

fn valid_dated_carry_probe(probe: &DatedCarryProbe, sample_group_id: &str, now_ms: u64) -> bool {
    if probe.sample_id != sample_group_id
        || probe.opened_at_ms > now_ms.saturating_add(5_000)
        || probe.strategy.is_empty()
        || dated_carry_profile_symbol(&probe.candidate.spot_symbol).as_deref()
            != Some(probe.profile_symbol.as_str())
        || probe
            .parameters
            .values()
            .chain(probe.tested_parameters.values())
            .any(|value| !value.is_finite())
        || !probe.parameter_value.is_finite()
        || probe.tested_parameters.iter().any(|(key, value)| {
            let Some(spec) = probe.parameter_specs.iter().find(|spec| spec.key == *key) else {
                return true;
            };
            let position = (*value - spec.min) / spec.step;
            *value < spec.min
                || *value > spec.max
                || spec.step <= 0.0
                || (position - position.round()).abs() > 1e-6
        })
        || !strategies::dated_carry_entry_is_eligible(
            &probe.candidate,
            probe.opened_at_ms,
            probe.opened_at_ms,
            1.0,
            0.0,
        )
    {
        return false;
    }
    match probe.comparison_role.as_deref() {
        Some("baseline") => {
            probe.parameter_key.is_empty()
                && probe.parameter_value == 0.0
                && probe.tested_parameters.is_empty()
                && probe.comparison_id.is_none()
                && !probe.comparison_ids.is_empty()
                && probe.comparison_ids.len() <= MAX_PARAMETER_VARIANTS_PER_BATCH
                && probe
                    .comparison_ids
                    .iter()
                    .all(|id| !id.is_empty() && id.len() <= 240)
                && probe.comparison_ids.iter().collect::<BTreeSet<_>>().len()
                    == probe.comparison_ids.len()
        }
        Some("variant") => {
            probe
                .parameter_key
                .starts_with("combo:")
                .then(|| {
                    probe.parameter_value == 0.0
                        && parse_combination(&probe.parameter_key, &probe.parameter_specs).as_ref()
                            == Some(&probe.tested_parameters)
                })
                .unwrap_or_else(|| {
                    probe.tested_parameters.len() == 1
                        && probe.tested_parameters.get(&probe.parameter_key)
                            == Some(&probe.parameter_value)
                })
                && probe
                    .comparison_id
                    .as_ref()
                    .is_some_and(|id| !id.is_empty() && id.len() <= 240)
                && probe.comparison_ids.is_empty()
        }
        None => {
            probe.comparison_id.is_none()
                && probe.comparison_ids.is_empty()
                && if probe.parameter_key.starts_with("combo:") {
                    probe.parameter_value == 0.0
                        && parse_combination(&probe.parameter_key, &probe.parameter_specs).as_ref()
                            == Some(&probe.tested_parameters)
                } else {
                    probe.tested_parameters.len() == 1
                        && probe.tested_parameters.get(&probe.parameter_key)
                            == Some(&probe.parameter_value)
                }
        }
        Some(_) => false,
    }
}

fn rev_sfp_execution_assignments(
    audit: &serde_json::Value,
    decision_time_ms: u64,
) -> Vec<serde_json::Value> {
    if audit["scout_comparison_role"].as_str() == Some("variant")
        || audit["scout_parameter_probe"].as_bool() == Some(true)
    {
        return Vec::new();
    }
    let Ok(mut source_signal) = serde_json::from_value::<strategies::Signal>(audit.clone()) else {
        return Vec::new();
    };
    let decision = source_signal.strategy_decision.clone().unwrap_or_default();
    let source_event_id = audit["source_insight_event_id"]
        .as_str()
        .or_else(|| decision["source_insight_event_id"].as_str())
        .filter(|event_id| strategies::core::feedback::valid_source_insight_event_id(event_id));
    let Some(source_event_id) = source_event_id.map(str::to_owned) else {
        return Vec::new();
    };
    let mut attributions = source_signal
        .candle_reversals
        .iter()
        .filter(|projection| projection.catalogue_id.as_deref() == Some("REV-SFP"))
        .filter_map(|projection| {
            projection.source_attribution(source_signal.market_regime.as_deref(), None)
        })
        .collect::<Vec<_>>();
    if let Some(explicit) = decision
        .get("structure_attribution")
        .and_then(|value| {
            serde_json::from_value::<strategies::StructureAttribution>(value.clone()).ok()
        })
        .filter(|attribution| attribution.catalogue_id == "REV-SFP" && attribution.is_valid())
    {
        if !attributions.iter().any(|source| {
            source.opportunity_cluster_id == explicit.opportunity_cluster_id
                && source.detector_id == explicit.detector_id
                && source.parameters_sha256 == explicit.parameters_sha256
        }) {
            attributions.push(explicit);
        }
    }
    if attributions.len() != 1 {
        return Vec::new();
    }
    let attribution = attributions.remove(0);
    let Some(context) = attribution.context.as_ref() else {
        return Vec::new();
    };
    let Some(expiry_at_ms) = context.expiry_at_ms.filter(|expiry| {
        context
            .confirmed_at_ms
            .is_some_and(|confirmed| confirmed <= decision_time_ms)
            && decision_time_ms <= *expiry
    }) else {
        return Vec::new();
    };
    if source_signal.timestamp > decision_time_ms
        || source_signal.stale
        || !matches!(source_signal.direction.as_str(), "bullish" | "bearish")
        || source_signal
            .strategy
            .as_deref()
            .and_then(strategies::Strategy::from_name)
            .is_none_or(|strategy| !strategy.is_live_insight())
    {
        return Vec::new();
    }
    let profile_id = audit["source_learning_profile_id"]
        .as_str()
        .or_else(|| decision["learning_profile_id"].as_str())
        .or_else(|| decision["scout_parameter_profile_id"].as_str());
    let profile_version = audit["source_learning_profile_version"]
        .as_u64()
        .or_else(|| decision["learning_profile_version"].as_u64())
        .or_else(|| decision["live_worker_profile_version"].as_u64());
    let Some((profile_id, profile_version)) = profile_id
        .filter(|id| !id.trim().is_empty() && id.len() <= 512)
        .zip(profile_version.filter(|version| *version > 0))
    else {
        return Vec::new();
    };
    let entry_reference = if source_signal.direction == "bullish" {
        audit["scout_entry_ask"]
            .as_f64()
            .or_else(|| audit["best_ask"].as_f64())
    } else {
        audit["scout_entry_bid"]
            .as_f64()
            .or_else(|| audit["best_bid"].as_f64())
    }
    .or_else(|| audit["scout_entry_price"].as_f64())
    .or_else(|| audit["price"].as_f64());
    let Some(entry_reference) = entry_reference.filter(|price| price.is_finite() && *price > 0.0)
    else {
        return Vec::new();
    };
    let Some((sweep_extreme, atr, target_level)) = context
        .sweep_extreme
        .zip(context.atr_at_sweep)
        .zip(context.target_level)
        .map(|((sweep, atr), target)| (sweep, atr, target))
    else {
        return Vec::new();
    };
    let baseline_stop_percent = audit["stop_loss_percent"]
        .as_f64()
        .filter(|percent| percent.is_finite() && *percent > 0.0);
    let Some(pair_budget) = audit["scout_notional_usd"]
        .as_f64()
        .filter(|budget| budget.is_finite() && *budget > 0.0)
    else {
        return Vec::new();
    };
    let Some(strategy_kind) = source_signal
        .strategy
        .as_deref()
        .and_then(strategies::Strategy::from_name)
    else {
        return Vec::new();
    };
    let parameter_spec = |key: &str| {
        strategy_kind
            .parameter_specs()
            .into_iter()
            .find(|spec| spec.key.as_str() == key)
    };
    let (Some(stop_spec), Some(target_spec)) = (
        parameter_spec("stop_loss_percent"),
        parameter_spec("take_profit_percent"),
    ) else {
        return Vec::new();
    };
    let family_identity = serde_json::to_vec(&(
        source_event_id.as_str(),
        attribution.opportunity_cluster_id.as_str(),
        profile_id,
        profile_version,
        decision_time_ms,
        source_signal.symbol.as_str(),
        source_signal.strategy.as_deref().unwrap_or_default(),
        source_signal.direction.as_str(),
    ))
    .unwrap_or_default();
    let family_id = format!(
        "rev-sfp-family:v1:{:x}",
        sha2::Sha256::digest(family_identity)
    );
    if source_signal.strategy_decision.is_none() {
        source_signal.strategy_decision = Some(serde_json::json!({}));
    }
    if let Some(decision) = source_signal
        .strategy_decision
        .as_mut()
        .and_then(serde_json::Value::as_object_mut)
    {
        decision.insert(
            "source_insight_event_id".into(),
            serde_json::json!(source_event_id),
        );
        decision.insert(
            "structure_attribution".into(),
            serde_json::to_value(&attribution).unwrap_or(serde_json::Value::Null),
        );
        decision.insert("learning_profile_id".into(), serde_json::json!(profile_id));
        decision.insert(
            "learning_profile_version".into(),
            serde_json::json!(profile_version),
        );
    }
    let make_policy =
        |entry_timing: &str,
         entry_buffer_atr: Option<f64>,
         stop_buffer_atr: f64,
         target_anchor: &str,
         trailing: Option<(f64, f64)>| strategies::StructurePolicyAction {
            schema_version: 1,
            entry_timing: entry_timing.to_owned(),
            entry_buffer_atr,
            stop_anchor: "sweep_extreme_plus_atr_buffer".to_owned(),
            stop_buffer_atr,
            target_anchor: target_anchor.to_owned(),
            pattern_boundary: None,
            trailing_activation_percent: trailing.map(|pair| pair.0),
            trailing_distance_percent: trailing.map(|pair| pair.1),
        };
    let comparison_for = |action_sha256: &str| {
        let encoded = serde_json::to_vec(&(family_id.as_str(), action_sha256)).unwrap_or_default();
        format!("rev-sfp-pair:v1:{:x}", sha2::Sha256::digest(encoded))
    };
    let mut assignments = Vec::with_capacity(13);
    let mut pair_stop_risk_limits = Vec::new();
    let mut push_pair = |policy: strategies::StructurePolicyAction,
                         action: serde_json::Value,
                         arm_role: &str,
                         executable_candidate: bool| {
        let action_sha256 = policy.sha256();
        let comparison_id = comparison_for(&action_sha256);
        let mut pair_budget_risk = baseline_stop_percent
            .map(|percent| percent / 100.0 * pair_budget)
            .unwrap_or(0.0);
        if executable_candidate {
            if let serde_json::Value::Object(action_fields) = &action {
                let stop_price = action_fields["stop_price"].as_f64().unwrap_or_default();
                let candidate_stop_percent =
                    (entry_reference - stop_price).abs() / entry_reference * 100.0;
                pair_budget_risk =
                    pair_budget_risk.min(candidate_stop_percent / 100.0 * pair_budget);
            }
        }
        pair_stop_risk_limits.push(pair_budget_risk);
        let roles = if arm_role == "candidate" {
            vec!["baseline", "candidate", "abstention"]
        } else {
            vec![arm_role]
        };
        for role in roles {
            let arm_action = if role == "baseline" {
                serde_json::json!({"kind":"baseline"})
            } else if role == "abstention" {
                serde_json::json!({"kind":"abstention","reason":"paired_no_order_control"})
            } else {
                action.clone()
            };
            let arm_id = format!("{comparison_id}:{role}");
            assignments.push(serde_json::json!({
                "schemaVersion":1,
                "requestId":arm_id,
                "sourceInsightEventId":source_event_id,
                "opportunityClusterId":attribution.opportunity_cluster_id,
                "familyId":family_id,
                "comparisonId":comparison_id,
                "pairedActionSha256":action_sha256,
                "armId":arm_id,
                "armRole":role,
                "profileId":profile_id,
                "profileVersion":profile_version,
                "decisionTimeMs":decision_time_ms,
                "expiresAtMs":expiry_at_ms,
                "pairNotionalBudgetUsd":pair_budget,
                "pairStopRiskBudgetUsd":pair_budget_risk,
                "armNotionalCapUsd":0.0,
                "armStopRiskCapUsd":0.0,
                "symbol":source_signal.symbol,
                "strategy":source_signal.strategy,
                "direction":source_signal.direction,
                "sourceSignal":source_signal,
                "attribution":attribution,
                "action":arm_action
            }));
        }
    };
    for stop_buffer_atr in [0.05_f64, 0.10_f64] {
        let stop_price = if source_signal.direction == "bullish" {
            sweep_extreme - stop_buffer_atr * atr
        } else {
            sweep_extreme + stop_buffer_atr * atr
        };
        let directionally_valid = if source_signal.direction == "bullish" {
            stop_price < entry_reference && target_level > entry_reference
        } else {
            stop_price > entry_reference && target_level < entry_reference
        };
        let stop_percent = (entry_reference - stop_price).abs() / entry_reference * 100.0;
        let target_percent = (target_level - entry_reference).abs() / entry_reference * 100.0;
        if !directionally_valid
            || !stop_price.is_finite()
            || stop_price <= 0.0
            || stop_percent < stop_spec.min
            || stop_percent > stop_spec.max
            || target_percent < target_spec.min
            || target_percent > target_spec.max
        {
            continue;
        }
        let policy = make_policy(
            "confirmation_close",
            None,
            stop_buffer_atr,
            "confirmed_opposing_swing",
            None,
        );
        let action_sha256 = policy.sha256();
        let action = serde_json::json!({
            "kind":"structural",
            "policy":policy.clone(),
            "stop_anchor":"sweep_extreme",
            "stop_price":stop_price,
            "stop_buffer_atr":stop_buffer_atr,
            "target_anchor":"confirmed_opposing_swing",
            "target_price":target_level,
            "action_sha256":action_sha256
        });
        push_pair(policy, action, "candidate", true);
    }
    for (policy, reason) in [
        (
            make_policy(
                "first_reclaim_retest",
                Some(0.10),
                0.05,
                "confirmed_opposing_swing",
                None,
            ),
            "reclaim_retest_entry_path_unsupported",
        ),
        (
            make_policy(
                "confirmation_close",
                None,
                0.05,
                "next_structural_level",
                None,
            ),
            "alternate_target_path_unsupported",
        ),
        (
            make_policy(
                "confirmation_close",
                None,
                0.05,
                "confirmed_opposing_swing",
                Some((1.0, 0.5)),
            ),
            "trailing_protection_path_unsupported",
        ),
    ] {
        let action_sha256 = policy.sha256();
        let action = serde_json::json!({
            "kind":"unsupported",
            "policy":policy.clone(),
            "reason":reason,
            "action_sha256":action_sha256
        });
        push_pair(policy, action, "untested", false);
    }
    let family_risk_cap = pair_stop_risk_limits
        .into_iter()
        .filter(|risk| risk.is_finite() && *risk > 0.0)
        .fold(pair_budget, f64::min);
    if family_risk_cap <= 0.0 || !family_risk_cap.is_finite() {
        return Vec::new();
    }
    let executable_arm_count = assignments
        .iter()
        .filter(|assignment| {
            matches!(
                assignment["armRole"].as_str(),
                Some("baseline" | "candidate")
            )
        })
        .count();
    let per_arm_notional_cap = if executable_arm_count == 0 {
        0.0
    } else {
        pair_budget / executable_arm_count as f64
    };
    let per_arm_stop_risk_cap = if executable_arm_count == 0 {
        0.0
    } else {
        family_risk_cap / executable_arm_count as f64
    };
    for assignment in &mut assignments {
        assignment["pairStopRiskBudgetUsd"] = serde_json::json!(family_risk_cap);
        if matches!(
            assignment["armRole"].as_str(),
            Some("baseline" | "candidate")
        ) {
            assignment["armNotionalCapUsd"] = serde_json::json!(per_arm_notional_cap);
            assignment["armStopRiskCapUsd"] = serde_json::json!(per_arm_stop_risk_cap);
        }
    }
    assignments
}

async fn submit_rev_sfp_paper_assignments(
    service: &ServiceState,
    audits: &[serde_json::Value],
    decision_time_ms: u64,
) -> Result<(), (StatusCode, String)> {
    let endpoint =
        std::env::var("AUTO_TRADER_RSOCKET_URL").unwrap_or_else(|_| "ws://127.0.0.1:10006".into());
    let mut seen = std::collections::BTreeSet::new();
    for audit in audits {
        let decision_id = audit["decision_id"].as_str().unwrap_or_default();
        for assignment in rev_sfp_execution_assignments(audit, decision_time_ms) {
            let request_id = assignment["requestId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if request_id.is_empty() || !seen.insert(request_id.to_owned()) {
                continue;
            }
            // A durable successful delivery receipt makes the same immutable
            // assignment idempotent across cached-plan retries and service
            // restart. Changed payload reuse is an identity conflict, not a
            // reason to silently suppress or redispatch the request.
            if !decision_id.is_empty() {
                let mut state = service.scout.data.lock().await;
                ensure_scout_instance_loaded(&mut state, &service.scout.path, decision_id)
                    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
                if let Some(receipt) = state
                    .scout_instances
                    .get(decision_id)
                    .and_then(|instance| instance["scout_execution_assignment_receipts"].as_array())
                    .and_then(|receipts| {
                        receipts.iter().find(|receipt| {
                            receipt["assignment"]["requestId"].as_str() == Some(request_id.as_str())
                        })
                    })
                {
                    if receipt["assignment"] != assignment {
                        return Err((
                            StatusCode::CONFLICT,
                            format!(
                                "Scout assignment request ID {request_id} was reused with a different payload"
                            ),
                        ));
                    }
                    continue;
                }
            }
            let response = strategies::request_scout_service_route_with_timeouts(
                &endpoint,
                &strategies::ScoutCoordinatorRouteCommand {
                    request_id: request_id.clone(),
                    strategy: None,
                    method: strategies::ScoutWorkerHttpMethod::Post,
                    path: "/internal/scout-execution-assignment".into(),
                    payload: assignment.clone(),
                },
                std::time::Duration::from_secs(3),
                std::time::Duration::from_secs(10),
            )
            .await
            .map_err(|error| {
                (
                    StatusCode::BAD_GATEWAY,
                    format!("AutoTrader Scout assignment route unavailable: {error}"),
                )
            })?;
            if !(200..300).contains(&response.status) {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!(
                        "AutoTrader Scout assignment route returned {}: {}",
                        response.status, response.body
                    ),
                ));
            }
            if !decision_id.is_empty() {
                let mut state = service.scout.data.lock().await;
                ensure_scout_instance_loaded(&mut state, &service.scout.path, decision_id)
                    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
                if let Some(instance) = state.scout_instances.get_mut(decision_id) {
                    let mut receipts = instance["scout_execution_assignment_receipts"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    receipts.retain(|receipt| {
                        receipt["request_id"].as_str() != Some(request_id.as_str())
                    });
                    receipts.push(serde_json::json!({
                        "assignment": assignment,
                        "receipt": response.body,
                    }));
                    instance["scout_execution_assignment_receipts"] =
                        serde_json::Value::Array(receipts);
                    persist_scout_state(
                        &service.scout.path,
                        &state,
                        &[&format!("scout_instances@{decision_id}")],
                    )?;
                }
            }
        }
    }
    Ok(())
}

async fn create_scout_plan(
    State(service): State<ServiceState>,
    Json(mut request): Json<ScoutPlanRequest>,
) -> Result<Json<ScoutPlanResponse>, (StatusCode, String)> {
    for candidate in &mut request.candidates {
        for audit in &mut candidate.audit_plans {
            attach_market_regime(audit);
        }
        for template in &mut candidate.audit_templates {
            attach_market_regime(&mut template.base_audit);
        }
    }
    if request.request_id.is_empty()
        || request.request_id.len() > 240
        || request.candidates.len() > MAX_SCOUT_PLAN_CANDIDATES
        || request.legacy_cooldowns.len() > 100_000
        || request
            .legacy_cooldowns
            .keys()
            .any(|key| key.is_empty() || key.len() > 512)
        || request.legacy_comparisons.len() > 20_000
        || request.legacy_comparisons.iter().any(|comparison| {
            comparison.comparison_id.is_empty()
                || comparison.comparison_id.len() > 240
                || comparison
                    .baseline_return_percent
                    .is_some_and(|value| !value.is_finite())
                || comparison
                    .variant_return_percent
                    .is_some_and(|value| !value.is_finite())
                || comparison.learning_key.len() > 512
        })
        || request.max_active_batches > 5_000
        || request.max_active_variants_per_profile > 1_000
        || request.now_ms > scout_now_ms().saturating_add(5_000)
        || request.candidates.iter().any(|candidate| {
            !scout_plan_candidate_is_allowlisted(candidate)
                || (candidate.sample_group_id.is_empty() && !candidate.generate_group_id)
                || candidate.sample_group_id.len() > 512
                || (candidate.cooldown_key.is_empty() && !candidate.generate_group_id)
                || candidate.cooldown_key.len() > 512
                || candidate.profile_key.len() > 512
                || candidate.cooldown_ms > 30 * 86_400_000
                || candidate
                    .audit_plans
                    .len()
                    .saturating_add(candidate.audit_templates.len())
                    > 64
                || (candidate.audit_plans.is_empty()
                    && candidate.audit_templates.is_empty()
                    && candidate.sample_payload.is_none())
                || candidate.audit_templates.iter().any(|template| {
                    !template.notional_usd.is_finite()
                        || template.notional_usd < 0.0
                        || !template.stop_loss_percent.is_finite()
                        || template.stop_loss_percent <= 0.0
                        || !template.take_profit_percent.is_finite()
                        || template.take_profit_percent <= 0.0
                        || !template.level_percent.is_finite()
                        || template.learning_context.len() > 512
                })
                || candidate.daily_policy.as_ref().is_some_and(|policy| {
                    !matches!(
                        policy.evaluator_decision.as_str(),
                        "enter" | "scout" | "reject"
                    ) || policy.parameter_key.is_some() != policy.parameter_value.is_some()
                        || policy
                            .parameter_value
                            .is_some_and(|value| !value.is_finite())
                        || candidate.audit_templates.is_empty()
                })
                || candidate.live_policy.as_ref().is_some_and(|policy| {
                    policy.now_ms > request.now_ms.saturating_add(5_000)
                        || policy.best_bid.is_some_and(|value| !value.is_finite())
                        || policy.best_ask.is_some_and(|value| !value.is_finite())
                })
                || candidate.audit_plans.iter().any(|audit| {
                    audit
                        .get("decision_id")
                        .and_then(serde_json::Value::as_str)
                        .is_none_or(|id| id.is_empty() || id.len() > 240)
                        || audit
                            .get("scout_exit_scenario")
                            .and_then(serde_json::Value::as_str)
                            .is_none_or(|scenario| {
                                !matches!(scenario, "strategy" | "tight" | "wide")
                            })
                })
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid Scout scout-plan request".into(),
        ));
    }
    let learning_snapshot = cached_learning_profile_snapshot(&service).await;
    let mut state = service.scout.data.lock().await;
    let persisted_ledger = match state.scout_search_ledger.get(&request.request_id).cloned() {
        Some(ledger) => Some(ledger),
        None => load_scout_record::<ScoutSearchLedger>(
            &service.scout.path,
            "scout_search_ledger",
            &request.request_id,
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?,
    };
    if let Some(ledger) = persisted_ledger {
        let response = ledger.response.clone();
        state
            .scout_search_ledger
            .insert(request.request_id.clone(), ledger);
        trim_scout_search_ledger_cache(&mut state);
        drop(state);
        submit_rev_sfp_paper_assignments(&service, &response.audits, request.now_ms).await?;
        return Ok(Json(response));
    }
    for (key, timestamp) in &request.legacy_cooldowns {
        state
            .scout_sample_at_ms
            .entry(key.clone())
            .and_modify(|current| *current = (*current).max(*timestamp))
            .or_insert(*timestamp);
    }
    for comparison in &request.legacy_comparisons {
        let pair = state
            .pairs
            .entry(comparison.comparison_id.clone())
            .or_default();
        pair.updated_at_ms = pair.updated_at_ms.max(comparison.updated_at_ms);
        if comparison.baseline_return_percent.is_some() {
            pair.legacy_baseline_return_percent = comparison.baseline_return_percent;
        }
        if comparison.variant_return_percent.is_some() {
            pair.legacy_variant_return_percent = comparison.variant_return_percent;
        }
        if !comparison.learning_key.is_empty() {
            pair.legacy_learning_key = comparison.learning_key.clone();
        }
    }
    let cached_plan_result = state.scout_plan_results.get(&request.request_id).cloned();
    let persisted_plan_result = if cached_plan_result.is_none() {
        load_scout_record::<ScoutPlanResponse>(
            &service.scout.path,
            "scout_plan_results",
            &request.request_id,
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    } else {
        None
    };
    if let Some(response) = cached_plan_result.or(persisted_plan_result) {
        state
            .scout_plan_results
            .insert(request.request_id.clone(), response.clone());
        while state.scout_plan_results.len() > MAX_CACHED_SCOUT_PLAN_RESULTS {
            if let Some(oldest) = state.scout_plan_results.keys().next().cloned() {
                state.scout_plan_results.remove(&oldest);
            }
        }
        if !request.legacy_cooldowns.is_empty() || !request.legacy_comparisons.is_empty() {
            persist_scout_state(
                &service.scout.path,
                &state,
                &["scout_sample_at_ms", "pairs"],
            )?;
        }
        drop(state);
        schedule_scout_outbox_flush(&service);
        return Ok(Json(response));
    }
    let mut active_batch_keys = state
        .scout_sample_active_scenarios
        .keys()
        .map(|key| key.split("|probe:").next().unwrap_or(key))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let cooldowns_at_request_start = state.scout_sample_at_ms.clone();
    let expanded_candidates_with_source =
        expand_daily_scout_candidates_with_source(&request.candidates);
    let expanded_source_indices = expanded_candidates_with_source
        .iter()
        .map(|(source_index, _)| *source_index)
        .collect::<Vec<_>>();
    let expanded_candidates = expanded_candidates_with_source
        .into_iter()
        .map(|(_, candidate)| candidate)
        .collect::<Vec<_>>();
    // Prefer candidates whose Learning walk-forward evidence has the largest
    // gap to the effective-sample target. Keep the existing rotation as a
    // stable tie-breaker so equally supported cohorts still get turns.
    const EFFECTIVE_SAMPLE_TARGET: f64 = 10.0;
    let start = if expanded_candidates.is_empty() {
        0
    } else {
        state.scout_variant_rotation_cursor % expanded_candidates.len()
    };
    if !expanded_candidates.is_empty() {
        state.scout_variant_rotation_cursor = (start + 1) % expanded_candidates.len();
    }
    let effective_sample_sizes = expanded_candidates
        .iter()
        .map(|candidate| {
            scout_candidate_effective_sample_size(
                candidate,
                &learning_snapshot["walk_forward_evidence"],
                request.now_ms,
            )
        })
        .collect::<Vec<_>>();
    let selection_metric_values = effective_sample_sizes
        .iter()
        .map(|sample_size| (EFFECTIVE_SAMPLE_TARGET - sample_size).max(0.0))
        .collect::<Vec<_>>();
    let mut candidate_order = (0..expanded_candidates.len()).collect::<Vec<_>>();
    candidate_order.sort_by(|left, right| {
        let left_gap = selection_metric_values[*left];
        let right_gap = selection_metric_values[*right];
        right_gap.total_cmp(&left_gap).then_with(|| {
            let left_rotation =
                (left + expanded_candidates.len() - start) % expanded_candidates.len();
            let right_rotation =
                (right + expanded_candidates.len() - start) % expanded_candidates.len();
            left_rotation.cmp(&right_rotation)
        })
    });
    let mut priority_ranks = vec![None; expanded_candidates.len()];
    let mut selection_reasons = vec![Vec::<String>::new(); expanded_candidates.len()];
    let rotation_orders = (0..expanded_candidates.len())
        .map(|index| (index + expanded_candidates.len() - start) % expanded_candidates.len())
        .collect::<Vec<_>>();
    let mut response = ScoutPlanResponse::default();
    let mut changed_instance_ids = BTreeSet::new();
    let mut changed_group_ids = BTreeSet::new();
    let mut changed_cooldown_keys = BTreeSet::new();
    let mut changed_pending_sample_ids = BTreeSet::new();
    let mut selected_candidate_indices = BTreeSet::new();
    for (priority_rank, candidate_index) in candidate_order.iter().copied().enumerate() {
        priority_ranks[candidate_index] = Some(priority_rank);
        let mut candidate = expanded_candidates[candidate_index].clone();
        if candidate.generate_group_id {
            let Some((group_id, cooldown_key)) = generated_scout_group_and_cooldown(&candidate)
            else {
                selection_reasons[candidate_index]
                    .push("sample_group_could_not_be_generated".into());
                continue;
            };
            candidate.sample_group_id = group_id;
            candidate.cooldown_key = cooldown_key;
        }
        if !candidate.eligible {
            selection_reasons[candidate_index].push("candidate_marked_ineligible".into());
        }
        if candidate.audit_plans.is_empty()
            && candidate.audit_templates.is_empty()
            && candidate.sample_payload.is_none()
        {
            selection_reasons[candidate_index]
                .push("candidate_has_no_audit_or_sample_payload".into());
        }
        if state
            .scout_sample_active_scenarios
            .contains_key(&candidate.sample_group_id)
        {
            selection_reasons[candidate_index].push("sample_group_already_active".into());
        }
        if cooldowns_at_request_start
            .get(&candidate.cooldown_key)
            .is_some_and(|previous| {
                request.now_ms.saturating_sub(*previous) < candidate.cooldown_ms
            })
        {
            selection_reasons[candidate_index].push("candidate_cooldown_active".into());
        }
        if !selection_reasons[candidate_index].is_empty() {
            continue;
        }
        if candidate
            .sample_payload
            .as_ref()
            .is_some_and(|payload| match payload {
                ScoutSamplePayload::DatedCarryProbe(probe) => {
                    !valid_dated_carry_probe(probe, &candidate.sample_group_id, request.now_ms)
                }
            })
        {
            selection_reasons[candidate_index].push("dated_carry_probe_invalid_or_expired".into());
            continue;
        }
        if candidate
            .sample_payload
            .as_ref()
            .is_some_and(|payload| match payload {
                ScoutSamplePayload::DatedCarryProbe(probe) => {
                    state.scout_pending_samples.contains_key(&probe.sample_id)
                }
            })
        {
            selection_reasons[candidate_index].push("dated_carry_probe_already_pending".into());
            continue;
        }
        if !candidate.parameter_variant
            && !candidate.cooldown_key.starts_with("daily|")
            && !scout_comparison_changes_exit(&candidate)
        {
            selection_reasons[candidate_index]
                .push("candidate_is_not_a_parameter_or_exit_comparison_probe".into());
            continue;
        }
        if candidate.parameter_variant && !candidate.profile_key.is_empty() {
            let active_variants = state
                .scout_plan_profiles
                .values()
                .filter(|profile| *profile == &candidate.profile_key)
                .count();
            if active_variants >= request.max_active_variants_per_profile {
                selection_reasons[candidate_index].push("active_variant_limit_reached".into());
                continue;
            }
        }
        let batch_key = candidate
            .sample_group_id
            .split("|probe:")
            .next()
            .unwrap_or(&candidate.sample_group_id)
            .to_owned();
        if !active_batch_keys.contains(&batch_key)
            && active_batch_keys.len() >= request.max_active_batches
        {
            for remaining_index in candidate_order.iter().skip(priority_rank).copied() {
                selection_reasons[remaining_index].push("active_batch_limit_reached".into());
            }
            break;
        }
        let mut tokens = BTreeSet::new();
        let mut active_audits = Vec::new();
        let generated = candidate
            .audit_templates
            .iter()
            .flat_map(|template| build_scout_audits(template, &candidate.sample_group_id))
            .collect::<Vec<_>>();
        let plans = candidate
            .audit_plans
            .iter()
            .cloned()
            .chain(generated)
            .collect::<Vec<_>>();
        for source in &plans {
            let mut audit = source.clone();
            audit["scout_sample_group_id"] = serde_json::json!(candidate.sample_group_id);
            audit["scout"] = serde_json::json!(true);
            let decision_id = audit["decision_id"].as_str().unwrap_or_default();
            let scenario = audit["scout_exit_scenario"].as_str().unwrap_or_default();
            if !decision_id.is_empty() {
                insert_scout_instance(&mut state, decision_id, audit.clone());
                changed_instance_ids.insert(decision_id.to_owned());
            }
            if let Some(registration) = scout_registration(&audit) {
                tokens.insert(format!("{decision_id}|{scenario}"));
                active_audits.push(compact_scout_instance(&audit));
                state
                    .outbox
                    .push(ScoutOutboxItem::Registration(registration));
            }
            response.audits.push(audit);
        }
        if let Some(ScoutSamplePayload::DatedCarryProbe(probe)) = &candidate.sample_payload {
            state.scout_pending_samples.insert(
                probe.sample_id.clone(),
                ScoutSamplePayload::DatedCarryProbe(probe.clone()),
            );
            changed_pending_sample_ids.insert(probe.sample_id.clone());
            tokens.insert(format!("{}|carry", probe.sample_id));
        }
        state
            .scout_sample_at_ms
            .insert(candidate.cooldown_key.clone(), request.now_ms);
        if !tokens.is_empty() && candidate.parameter_variant && !candidate.profile_key.is_empty() {
            state.scout_plan_profiles.insert(
                candidate.sample_group_id.clone(),
                candidate.profile_key.clone(),
            );
        }
        if !active_audits.is_empty() {
            state
                .scout_active_audits
                .insert(candidate.sample_group_id.clone(), active_audits);
        }
        if !tokens.is_empty() {
            state
                .scout_sample_active_scenarios
                .insert(candidate.sample_group_id.clone(), tokens);
        }
        response
            .selected_groups
            .push(candidate.sample_group_id.clone());
        selected_candidate_indices.insert(candidate_index);
        changed_group_ids.insert(candidate.sample_group_id.clone());
        changed_cooldown_keys.insert(candidate.cooldown_key.clone());
        active_batch_keys.insert(batch_key);
    }
    trim_scout_instance_cache(&mut state);
    state.scout_lifecycle_updated_at_ms = state.scout_lifecycle_updated_at_ms.max(request.now_ms);
    let mut cached_response = response.clone();
    cached_response.audits = cached_response
        .audits
        .iter()
        .map(compact_scout_instance)
        .collect();
    state
        .scout_plan_results
        .insert(request.request_id.clone(), cached_response);
    while state.scout_plan_results.len() > MAX_CACHED_SCOUT_PLAN_RESULTS {
        if let Some(oldest) = state.scout_plan_results.keys().next().cloned() {
            state.scout_plan_results.remove(&oldest);
        }
    }
    let _evicted_audit_cache_groups = trim_active_scout_audits(&mut state);
    let expanded_sources = expanded_source_indices
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let mut ledger_candidates = request
        .candidates
        .iter()
        .enumerate()
        .map(|(source_candidate_index, candidate)| {
            let parameter_map = scout_candidate_parameter_map(candidate);
            ScoutSearchCandidateRecord {
                candidate_id: format!("input:{source_candidate_index}"),
                candidate_index: source_candidate_index,
                sample_group_id: candidate.sample_group_id.clone(),
                source_candidate_index,
                stage: "input".to_owned(),
                selection_result: if expanded_sources.contains(&source_candidate_index) {
                    "expanded".to_owned()
                } else {
                    "filtered_during_expansion".to_owned()
                },
                selection_reasons: if expanded_sources.contains(&source_candidate_index) {
                    Vec::new()
                } else {
                    vec!["filtered_during_expansion".into()]
                },
                effective_sample_size: None,
                selection_metric_value: None,
                priority_rank: None,
                rotation_order: None,
                parameter_map_status: if parameter_map.is_some() {
                    "recorded".to_owned()
                } else {
                    "not_present_as_a_single_parameter_map".to_owned()
                },
                parameter_map,
                candidate: serde_json::to_value(candidate).unwrap_or(serde_json::Value::Null),
            }
        })
        .collect::<Vec<_>>();
    ledger_candidates.extend(expanded_candidates.iter().enumerate().map(
        |(candidate_index, candidate)| {
            let group_id = if candidate.generate_group_id {
                generated_scout_group_and_cooldown(candidate)
                    .map(|(group_id, _)| group_id)
                    .unwrap_or_else(|| format!("candidate:{candidate_index}"))
            } else if candidate.sample_group_id.is_empty() {
                format!("candidate:{candidate_index}")
            } else {
                candidate.sample_group_id.clone()
            };
            let source_candidate_index = expanded_source_indices[candidate_index];
            let candidate_id =
                format!("expanded:{source_candidate_index}:{candidate_index}:{group_id}");
            let parameter_map = scout_candidate_parameter_map(candidate);
            ScoutSearchCandidateRecord {
                candidate_index: request.candidates.len() + candidate_index,
                sample_group_id: group_id.clone(),
                source_candidate_index,
                stage: "expanded".to_owned(),
                effective_sample_size: Some(effective_sample_sizes[candidate_index]),
                selection_metric_value: Some(selection_metric_values[candidate_index]),
                priority_rank: priority_ranks[candidate_index],
                rotation_order: Some(rotation_orders[candidate_index]),
                selection_result: if selected_candidate_indices.contains(&candidate_index) {
                    "selected".to_owned()
                } else {
                    "not_selected".to_owned()
                },
                selection_reasons: selection_reasons[candidate_index].clone(),
                candidate: serde_json::to_value(candidate).unwrap_or(serde_json::Value::Null),
                parameter_map_status: if parameter_map.is_some() {
                    "recorded".to_owned()
                } else {
                    "not_present_as_a_single_parameter_map".to_owned()
                },
                parameter_map,
                candidate_id,
            }
        },
    ));
    let selected_candidates = ledger_candidates
        .iter()
        .filter(|candidate| candidate.selection_result == "selected")
        .map(|candidate| candidate.candidate.clone())
        .collect::<Vec<_>>();
    let baseline_candidates = scout_search_baseline_candidates(&request.candidates);
    let baseline_status = if baseline_candidates.is_empty() {
        "not_provided"
    } else {
        "recorded"
    };
    let ledger = ScoutSearchLedger {
        request_id: request.request_id.clone(),
        as_of_timestamp_ms: request.now_ms,
        outcome_cutoff_timestamp_ms: request.now_ms,
        selection_metric: Some("effective_sample_shortfall_to_10_then_rotation".to_owned()),
        selection_metric_status: "recorded".to_owned(),
        selection_target_effective_sample_size: Some(EFFECTIVE_SAMPLE_TARGET),
        baseline_candidates,
        baseline_status: baseline_status.to_owned(),
        evaluation_window: ScoutSearchEvaluationWindow {
            start_timestamp_ms: request.now_ms,
            end_timestamp_ms: None,
            end_rule: "selected Scout outcomes close individually when their configured exit scenario completes; this planner has no fixed evaluation end".to_owned(),
            fixed_horizon: false,
        },
        selected_candidate_ids: ledger_candidates
            .iter()
            .filter(|candidate| candidate.selection_result == "selected")
            .map(|candidate| candidate.candidate_id.clone())
            .collect(),
        candidates: ledger_candidates,
        selected_candidates,
        response: response.clone(),
    };
    state
        .scout_search_ledger
        .insert(request.request_id.clone(), ledger);
    let mut changed_sections = vec!["outbox".to_owned()];
    changed_sections.extend(
        changed_instance_ids
            .into_iter()
            .map(|key| format!("scout_instances@{key}")),
    );
    changed_sections.extend(changed_group_ids.iter().flat_map(|key| {
        [
            format!("scout_sample_active_scenarios@{key}"),
            format!("scout_plan_profiles@{key}"),
            format!("scout_active_audits@{key}"),
        ]
    }));
    changed_sections.extend(
        changed_cooldown_keys
            .into_iter()
            .map(|key| format!("scout_sample_at_ms@{key}")),
    );
    changed_sections.extend(
        changed_pending_sample_ids
            .into_iter()
            .map(|key| format!("scout_pending_samples@{key}")),
    );
    changed_sections.push(format!("scout_plan_results@{}", request.request_id));
    changed_sections.push(format!("scout_search_ledger@{}", request.request_id));
    let changed_sections = changed_sections
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    persist_scout_state(&service.scout.path, &state, &changed_sections)?;
    trim_scout_search_ledger_cache(&mut state);
    drop(state);
    submit_rev_sfp_paper_assignments(&service, &response.audits, request.now_ms).await?;
    schedule_scout_outbox_flush(&service);
    Ok(Json(response))
}

fn canonical_market_regime(value: Option<&str>) -> Option<String> {
    value
        .filter(|regime| matches!(*regime, "range" | "trend" | "volatile" | "mixed"))
        .map(str::to_owned)
}

fn scout_candidate_effective_sample_size(
    candidate: &ScoutPlanCandidate,
    walk_forward_evidence: &serde_json::Value,
    now_ms: u64,
) -> f64 {
    let read_evidence = |audit: &serde_json::Value| {
        let evidence = &audit["strategy_decision"]["strategy_walk_forward"];
        evidence["effectiveSampleSize"]
            .as_f64()
            .or_else(|| evidence["effective_sample_size"].as_f64())
            .or_else(|| {
                evidence["sampleCount"]
                    .as_u64()
                    .or_else(|| evidence["sample_count"].as_u64())
                    .map(|count| count as f64)
            })
    };
    let audit = candidate.audit_plans.first().or_else(|| {
        candidate
            .audit_templates
            .first()
            .map(|template| &template.base_audit)
    });
    let attached = candidate
        .audit_plans
        .iter()
        .find_map(read_evidence)
        .or_else(|| {
            candidate
                .audit_templates
                .iter()
                .find_map(|template| read_evidence(&template.base_audit))
        });
    let learning_evidence = audit.and_then(|audit| {
        let symbol = audit.get("symbol")?.as_str()?;
        let strategy = audit
            .get("strategy")
            .and_then(serde_json::Value::as_str)
            .or_else(|| audit["strategy_decision"]["strategy"].as_str())?;
        let profile_symbol = audit
            .get("scout_parameter_profile_symbol")
            .and_then(serde_json::Value::as_str)
            .or_else(|| audit["strategy_decision"]["scout_parameter_profile_symbol"].as_str())
            .unwrap_or(symbol);
        let parameters = audit
            .get("strategy_parameters")
            .or_else(|| {
                audit
                    .get("strategy_decision")
                    .and_then(|decision| decision.get("strategy_parameters"))
            })
            .cloned()
            .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok());
        let exact_profile = parameters.map(|parameters| {
            let profile_id = strategies::profile_id(profile_symbol, strategy, &parameters);
            format!("{profile_symbol}|{strategy}|profile:{profile_id}")
        });
        exact_profile
            .as_ref()
            .and_then(|key| walk_forward_evidence.get(key))
            .or_else(|| walk_forward_evidence.get(&format!("{symbol}|{strategy}")))
    });
    let attached_evidence = candidate
        .audit_plans
        .iter()
        .find_map(|audit| audit["strategy_decision"]["strategy_walk_forward"].as_object())
        .or_else(|| {
            candidate.audit_templates.iter().find_map(|template| {
                template.base_audit["strategy_decision"]["strategy_walk_forward"].as_object()
            })
        });
    let last_sample_timestamp_ms = attached_evidence
        .and_then(|evidence| {
            evidence
                .get("lastSampleTimestampMs")
                .or_else(|| evidence.get("last_sample_timestamp_ms"))
                .and_then(serde_json::Value::as_u64)
        })
        .or_else(|| {
            learning_evidence.and_then(|evidence| evidence["lastSampleTimestampMs"].as_u64())
        });
    let maximum_age_seconds = audit
        .and_then(|audit| {
            audit["strategy_decision"]["strategy_parameters"]["scout_maximum_evidence_age_seconds"]
                .as_f64()
                .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
                .map(|seconds| seconds as u64)
        })
        .unwrap_or(86_400);
    let stale = last_sample_timestamp_ms.map_or_else(
        || {
            learning_evidence.and_then(|evidence| evidence["freshnessStatus"].as_str())
                == Some("stale")
        },
        |timestamp| {
            timestamp > 0
                && now_ms.saturating_sub(timestamp) > maximum_age_seconds.saturating_mul(1_000)
        },
    );
    if stale {
        return 0.0;
    }
    attached
        .or_else(|| learning_evidence.and_then(|evidence| evidence["effectiveSampleSize"].as_f64()))
        .filter(|value| value.is_finite() && *value >= 0.0)
        .unwrap_or(0.0)
}

fn attach_market_regime(audit: &mut serde_json::Value) {
    if canonical_market_regime(audit["market_regime"].as_str()).is_some() {
        return;
    }
    let signal_regime = serde_json::from_value::<strategies::StrategyMarketSignal>(audit.clone())
        .ok()
        .and_then(|signal| strategies::market_regime(&signal).map(str::to_owned));
    let regime = signal_regime.or_else(|| {
        if audit["strategy_candidate"].as_bool().unwrap_or(false) {
            return None;
        }
        let context_regime = audit["market_context"]
            .as_str()
            .and_then(|context| context.split(':').nth(1));
        canonical_market_regime(context_regime)
    });
    if let Some(regime) = regime {
        audit["market_regime"] = serde_json::json!(regime);
    }
}

fn scout_plan_candidate_is_allowlisted(candidate: &ScoutPlanCandidate) -> bool {
    let mut symbols =
        Vec::with_capacity(candidate.audit_plans.len() + candidate.audit_templates.len() + 1);
    for audit in &candidate.audit_plans {
        let Some(symbol) = audit.get("symbol").and_then(serde_json::Value::as_str) else {
            return false;
        };
        symbols.push(symbol);
    }
    for template in &candidate.audit_templates {
        let Some(symbol) = template
            .base_audit
            .get("symbol")
            .and_then(serde_json::Value::as_str)
        else {
            return false;
        };
        symbols.push(symbol);
    }
    if let Some(ScoutSamplePayload::DatedCarryProbe(probe)) = &candidate.sample_payload {
        let Some(derived_symbol) = dated_carry_profile_symbol(&probe.candidate.spot_symbol) else {
            return false;
        };
        if probe.profile_symbol != derived_symbol {
            return false;
        }
        symbols.push(&probe.profile_symbol);
    }
    !symbols.is_empty() && symbols.into_iter().all(is_liquid_scout_symbol)
}

fn scout_candidate_parameter_map(candidate: &ScoutPlanCandidate) -> Option<BTreeMap<String, f64>> {
    let from_value = |value: &serde_json::Value| {
        serde_json::from_value::<BTreeMap<String, f64>>(value.clone()).ok()
    };
    if let Some(ScoutSamplePayload::DatedCarryProbe(probe)) = &candidate.sample_payload {
        if !probe.parameters.is_empty() {
            return Some(probe.parameters.clone());
        }
    }
    if let Some(values) = candidate
        .audit_plans
        .iter()
        .find_map(|audit| from_value(&audit["strategy_parameters"]))
    {
        return Some(values);
    }
    if let Some(values) = candidate
        .audit_templates
        .iter()
        .find_map(|template| from_value(&template.base_audit["strategy_parameters"]))
    {
        return Some(values);
    }
    candidate
        .daily_policy
        .as_ref()
        .and_then(|policy| Some((policy.parameter_key.clone()?, policy.parameter_value?)))
        .map(|(key, value)| BTreeMap::from([(key, value)]))
}

fn scout_search_baseline_candidates(candidates: &[ScoutPlanCandidate]) -> Vec<serde_json::Value> {
    let mut baselines = Vec::new();
    for (source_candidate_index, candidate) in candidates.iter().enumerate() {
        for (source, audit) in candidate
            .audit_plans
            .iter()
            .map(|audit| ("audit_plan", audit))
            .chain(
                candidate
                    .audit_templates
                    .iter()
                    .map(|template| ("audit_template", &template.base_audit)),
            )
        {
            if audit["scout_comparison_role"].as_str() == Some("baseline")
                || audit["scout_comparison_zero_role"].as_str() == Some("baseline")
            {
                baselines.push(serde_json::json!({
                    "source_candidate_index": source_candidate_index,
                    "source": source,
                    "comparison_id": audit["scout_comparison_id"],
                    "strategy_parameters": audit["strategy_parameters"],
                    "audit": audit,
                }));
            }
        }
        if let Some(ScoutSamplePayload::DatedCarryProbe(probe)) = &candidate.sample_payload
            && probe.comparison_role.as_deref() == Some("baseline")
        {
            baselines.push(serde_json::json!({
                "source_candidate_index": source_candidate_index,
                "source": "dated_carry_probe",
                "comparison_id": probe.comparison_id,
                "strategy_parameters": probe.parameters,
                "candidate": probe,
            }));
        }
    }
    baselines
}

fn trim_scout_search_ledger_cache(state: &mut PersistedState) {
    while state.scout_search_ledger.len() > MAX_CACHED_SCOUT_SEARCH_LEDGER {
        if let Some(oldest) = state.scout_search_ledger.keys().next().cloned() {
            state.scout_search_ledger.remove(&oldest);
        }
    }
}

async fn forward_outcome(
    State(service): State<ServiceState>,
    Json(event): Json<FeedbackEvent>,
) -> Result<StatusCode, (StatusCode, String)> {
    forward_event(&service, &event).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn forward_event(
    service: &ServiceState,
    event: &FeedbackEvent,
) -> Result<(), (StatusCode, String)> {
    if let FeedbackEvent::ScoutOutcome { symbol, .. } = event {
        if !is_liquid_scout_symbol(symbol) {
            return Err((
                StatusCode::BAD_REQUEST,
                "Scout outcome symbol is outside the Scout allowlist".into(),
            ));
        }
    }
    let acknowledgement = strategies::request_scout_feedback(&service.learning_rsocket_url, event)
        .await
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("Learning rejected Scout feedback over RSocket: {error}"),
            )
        })?;
    if acknowledgement.status >= 400 {
        return Err((
            StatusCode::BAD_GATEWAY,
            acknowledgement
                .detail
                .unwrap_or_else(|| "Learning rejected Scout feedback".into()),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct FinalizeRequest {
    sample: ScoutSample,
    closed_at_ms: u64,
    exit_price: f64,
    cost_percent: f64,
}

impl ScoutSample {
    /// Finalize a scout sample using the observed exit price and round-trip costs.
    pub fn finalize(
        self,
        closed_at_ms: u64,
        exit_price: f64,
        cost_percent: f64,
    ) -> Option<FeedbackEvent> {
        if !is_liquid_scout_symbol(&self.symbol)
            || self.entry_price <= 0.0
            || exit_price <= 0.0
            || !self.entry_price.is_finite()
            || !exit_price.is_finite()
            || !cost_percent.is_finite()
            || ![-1, 1].contains(&self.side)
            || closed_at_ms < self.opened_at_ms
            || self
                .structure_attribution
                .as_ref()
                .is_some_and(|attribution| !attribution.is_valid())
            || self
                .structure_policy_reference
                .as_ref()
                .is_some_and(|reference| {
                    self.profile_version
                        .is_none_or(|version| !reference.matches_profile(&self.profile_id, version))
                })
        {
            return None;
        }
        let net_return_percent =
            ((exit_price / self.entry_price - 1.0) * f64::from(self.side) * 100.0) - cost_percent;
        let structure_evidence_disposition =
            self.structure_evidence_disposition.clone().or_else(|| {
                self.structure_attribution
                    .as_ref()
                    .filter(|attribution| !attribution.has_verified_parameters())
                    .map(|_| "incomplete".to_owned())
            });
        Some(FeedbackEvent::ScoutOutcome {
            event_id: self.event_id,
            observed_at_ms: closed_at_ms,
            source_insight_event_id: None,
            learning_context: None,
            market_regime: canonical_market_regime(self.market_regime.as_deref()),
            symbol: self.symbol,
            strategy: self.strategy,
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            structure_attribution: self.structure_attribution,
            structure_observation: None,
            structure_observation_disposition: None,
            structure_policy_reference: self.structure_policy_reference,
            structure_evidence_disposition,
            executable_arm_evidence: None,
            profile_id: self.profile_id,
            parameters: self.parameters,
            baseline_parameters: BTreeMap::new(),
            comparison: strategies::ScoutComparisonMetadata::Independent,
            specs: self.specs,
            net_return_percent,
        })
    }
}

async fn generate_variants(
    Json(request): Json<ParameterVariantsRequest>,
) -> Result<Json<ParameterVariantsResponse>, (StatusCode, String)> {
    validate_variant_request(&request)?;
    Ok(Json(ParameterVariantsResponse {
        variants: build_parameter_variants(&request),
    }))
}

async fn generate_variants_batch(
    Json(request): Json<ParameterVariantsBatchRequest>,
) -> Result<Json<ParameterVariantsBatchResponse>, (StatusCode, String)> {
    if request.requests.len() > 512 {
        return Err((
            StatusCode::BAD_REQUEST,
            "too many parameter variant requests".into(),
        ));
    }
    for item in &request.requests {
        validate_variant_request(item)?;
    }
    Ok(Json(ParameterVariantsBatchResponse {
        responses: request
            .requests
            .iter()
            .map(|item| ParameterVariantsResponse {
                variants: build_parameter_variants(item),
            })
            .collect(),
    }))
}

fn validate_variant_request(
    request: &ParameterVariantsRequest,
) -> Result<(), (StatusCode, String)> {
    if request.parameters.values().any(|value| !value.is_finite())
        || request.specs.iter().any(|spec| {
            !spec.default.is_finite()
                || !spec.min.is_finite()
                || !spec.max.is_finite()
                || !spec.step.is_finite()
                || !spec.learning_direction.is_finite()
                || spec.min >= spec.max
                || spec.step <= 0.0
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid parameter variant request".into(),
        ));
    }
    Ok(())
}

fn build_parameter_variants(request: &ParameterVariantsRequest) -> Option<Vec<ParameterVariant>> {
    all_parameter_variants(&request.parameters, &request.specs, request.day).map(|variants| {
        variants
            .into_iter()
            .filter(|changes| {
                changes.iter().all(|(key, value)| {
                    !request.rejected_values.get(key).is_some_and(|rejected| {
                        rejected
                            .iter()
                            .any(|candidate| (candidate - value).abs() <= 1e-8)
                    })
                })
            })
            .filter_map(|changes| {
                let (key, value) = if changes.len() == 1 {
                    let (key, value) = changes.iter().next()?;
                    (key.clone(), *value)
                } else {
                    (combination_key(&changes, &request.parameters)?, 0.0)
                };
                Some(ParameterVariant {
                    key,
                    value,
                    changes,
                })
            })
            .collect()
    })
}

async fn generate_live_candidates(
    Json(request): Json<LiveScoutCandidatesRequest>,
) -> Result<Json<Vec<serde_json::Value>>, (StatusCode, String)> {
    if request.signals.len() > 2_000
        || request.profiles.len() > 100
        || request
            .profiles
            .iter()
            .any(|profile| !is_liquid_scout_symbol(&profile.symbol))
        || request
            .profiles
            .iter()
            .any(|profile| profile.parameters.values().any(|value| !value.is_finite()))
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid live Scout candidate request".into(),
        ));
    }
    let mut candidates = Vec::new();
    for profile in &request.profiles {
        if !matches!(
            profile.strategy.as_str(),
            "live-momentum"
                | "live-trade-flow"
                | "live-order-book"
                | "live-vwap-dislocation"
                | "live-absorption-pressure"
                | "live-range-mean-reversion"
        ) {
            continue;
        }
        for source in &request.signals {
            if source.get("symbol").and_then(serde_json::Value::as_str)
                != Some(profile.symbol.as_str())
            {
                continue;
            }
            if profile
                .market_regime
                .as_deref()
                .is_some_and(|regime| live_scout_evidence_regime(source) != Some(regime))
            {
                continue;
            }
            if source
                .get("strategy_candidate")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                continue;
            }
            let Some(configured) = live_scout_feature_signal(source, profile) else {
                continue;
            };
            let structure_attribution = match source.get("structure_attribution") {
                Some(value) if !value.is_null() => {
                    let attribution: strategies::StructureAttribution =
                        serde_json::from_value(value.clone()).map_err(|_| {
                            (
                                StatusCode::BAD_REQUEST,
                                "invalid structure attribution".into(),
                            )
                        })?;
                    if !attribution.is_valid() {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            "invalid structure attribution".into(),
                        ));
                    }
                    Some(attribution)
                }
                _ => None,
            };
            let explicit_structure_policy_reference = match source.get("structure_policy_reference")
            {
                Some(value) if !value.is_null() => {
                    let reference: strategies::StructurePolicyReference =
                        serde_json::from_value(value.clone()).map_err(|_| {
                            (
                                StatusCode::BAD_REQUEST,
                                "invalid structure policy reference".into(),
                            )
                        })?;
                    let profile_id = profile.profile_id.as_deref().ok_or_else(|| {
                        (
                            StatusCode::BAD_REQUEST,
                            "structure policy profile identity missing".into(),
                        )
                    })?;
                    let profile_version = profile.profile_version.ok_or_else(|| {
                        (
                            StatusCode::BAD_REQUEST,
                            "structure policy profile identity missing".into(),
                        )
                    })?;
                    if !reference.matches_profile(profile_id, profile_version) {
                        return Err((
                            StatusCode::BAD_REQUEST,
                            "structure policy profile identity mismatch".into(),
                        ));
                    }
                    Some(reference)
                }
                _ => None,
            };
            let components = &configured["components"];
            let directional_values = match profile.strategy.as_str() {
                "live-momentum" => vec![
                    number(components, "momentum_10s_percent"),
                    number(components, "trend_5m_volatility_units"),
                ],
                "live-trade-flow" => vec![number(components, "trade_flow_imbalance")],
                "live-order-book" => vec![number(components, "book_imbalance")],
                "live-vwap-dislocation" => vec![number(components, "mispricing_vs_vwap_bps")],
                "live-absorption-pressure" => {
                    vec![number(components, "pressure_without_price_move").map(|value| -value)]
                }
                "live-range-mean-reversion" => match configured
                    .get("direction")
                    .and_then(serde_json::Value::as_str)
                {
                    Some("bullish") => vec![Some(1.0)],
                    Some("bearish") => vec![Some(-1.0)],
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            };
            let mut directions = directional_values
                .into_iter()
                .flatten()
                .filter(|value| value.is_finite() && *value != 0.0)
                .map(|value| if value > 0.0 { "bullish" } else { "bearish" })
                .collect::<std::collections::BTreeSet<_>>();
            let mut passing = Vec::new();
            for direction in std::mem::take(&mut directions) {
                let side = if direction == "bullish" { 1.0 } else { -1.0 };
                let enters = live_strategy_enters(
                    profile.strategy.as_str(),
                    configured.clone(),
                    direction,
                    profile.parameters.clone(),
                );
                if enters {
                    let mut candidate = configured.clone();
                    let structure_policy_reference =
                        explicit_structure_policy_reference.clone().or_else(|| {
                            structure_attribution.as_ref().and_then(|attribution| {
                                live_structure_policy_reference(
                                    &request.structure_policies,
                                    profile,
                                    direction,
                                    attribution,
                                )
                            })
                        });
                    // The input signal has no strategy attribution. The downstream plan
                    // receiver needs the profile owner on the serialized candidate.
                    candidate["strategy"] = serde_json::json!(profile.strategy);
                    candidate["direction"] = serde_json::json!(direction);
                    if let Some(attribution) = &structure_attribution {
                        candidate["structure_attribution"] =
                            serde_json::to_value(attribution).unwrap_or(serde_json::Value::Null);
                        if !attribution.has_verified_parameters() {
                            candidate["structure_evidence_disposition"] =
                                serde_json::json!("incomplete");
                        } else if let Some(disposition) =
                            source["structure_evidence_disposition"].as_str()
                        {
                            candidate["structure_evidence_disposition"] =
                                serde_json::json!(disposition);
                        }
                    }
                    // These fields are source-issued Learning evidence. Copy
                    // them verbatim; neither attribution nor policy evidence
                    // is a substitute for an observation.
                    if let Some(observation) = source
                        .get("structure_observation")
                        .filter(|value| !value.is_null())
                    {
                        candidate["structure_observation"] = observation.clone();
                    }
                    if let Some(disposition) = source
                        .get("structure_observation_disposition")
                        .filter(|value| !value.is_null())
                    {
                        candidate["structure_observation_disposition"] = disposition.clone();
                    }
                    if let Some(reference) = &structure_policy_reference {
                        candidate["structure_policy_reference"] =
                            serde_json::to_value(reference).unwrap_or(serde_json::Value::Null);
                    }
                    if let Some(regime) = profile.market_regime.as_deref() {
                        candidate["market_regime"] = serde_json::json!(regime);
                    }
                    let source_score = number(source, "score").unwrap_or_default().abs();
                    candidate["score"] = serde_json::json!(source_score * side);
                    let strength = number(source, "strength").unwrap_or_default();
                    candidate["strength"] = serde_json::json!(strength);
                    candidate["strategy_decision"] = serde_json::json!({
                        "scout_only": false,
                        "strategy": profile.strategy,
                        "strategy_parameters": profile.parameters,
                        "observed_insight": source.get("components").cloned().unwrap_or_default(),
                        "direction": direction,
                        "strength": strength,
                        "score": source_score * side,
                        "direction_source": "strategy_insight"
                    });
                    if let Some(reference) = &structure_policy_reference {
                        candidate["strategy_decision"]["structure_policy_reference"] =
                            serde_json::to_value(reference).unwrap_or(serde_json::Value::Null);
                    }
                    passing.push(candidate);
                }
            }
            let distinct_directions = passing
                .iter()
                .filter_map(|candidate| {
                    candidate
                        .get("direction")
                        .and_then(serde_json::Value::as_str)
                })
                .collect::<std::collections::BTreeSet<_>>();
            if distinct_directions.len() == 1 {
                candidates.extend(passing);
            }
        }
    }
    Ok(Json(candidates))
}

fn normalized_structure_policy_direction(value: &str) -> Option<&'static str> {
    match value {
        "bullish" | "long" => Some("long"),
        "bearish" | "short" => Some("short"),
        _ => None,
    }
}

fn live_structure_policy_reference(
    policies: &[strategies::LearnedStructurePolicy],
    profile: &LiveScoutProfile,
    direction: &str,
    attribution: &strategies::StructureAttribution,
) -> Option<strategies::StructurePolicyReference> {
    if !attribution.is_valid() || !attribution.has_verified_parameters() {
        return None;
    }
    let source_context = attribution.context.as_ref()?;
    let source_scope = source_context.policy_scope();
    let direction = normalized_structure_policy_direction(direction)?;
    policies
        .iter()
        .find(|policy| {
            let policy_direction = policy
                .direction
                .as_deref()
                .and_then(normalized_structure_policy_direction);
            policy.is_publishable()
                && policy.symbol == profile.symbol
                && policy.strategy == profile.strategy
                && profile.profile_id.as_deref() == Some(policy.profile_id.as_str())
                && profile.profile_version == Some(policy.profile_version)
                && policy
                    .direction
                    .as_deref()
                    .is_none_or(|_| policy_direction == Some(direction))
                && policy.market_regime.as_deref() == source_context.market_regime.as_deref()
                && policy.timeframe.as_deref() == source_context.timeframe.as_deref()
                && policy.horizon_seconds == source_context.horizon_seconds
                && policy.identity.catalogue_id == attribution.catalogue_id
                && policy.identity.detector_id == attribution.detector_id
                && policy.identity.detector_version == attribution.detector_version
                && policy.identity.variant_id == attribution.variant_id
                && policy.identity.parameters_sha256 == attribution.parameters_sha256
                && policy.identity.context.as_ref() == Some(&source_scope)
        })
        .map(|policy| strategies::StructurePolicyReference {
            policy_id: policy.policy_id.clone(),
            policy_version: policy.policy_version,
            policy_hash: policy.policy_hash.clone(),
            profile_id: policy.profile_id.clone(),
            profile_version: policy.profile_version,
        })
}

async fn get_strategy_walk_forward(
    State(service): State<ServiceState>,
    Json(request): Json<StrategyEvidenceRequest>,
) -> Result<Json<Vec<Option<StrategyWalkForwardEvidence>>>, (StatusCode, String)> {
    if request.candidates.len() > 10_000
        || request.candidates.iter().any(|candidate| {
            candidate.symbol.is_empty()
                || strategies::Strategy::from_name(&candidate.strategy).is_none()
                || candidate.signal_timestamp_ms > scout_now_ms().saturating_add(5_000)
                || candidate
                    .parameters
                    .values()
                    .any(|value| !value.is_finite())
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid strategy walk-forward request".into(),
        ));
    }

    if !service
        .strategy_outcome_profile_index_ready
        .load(std::sync::atomic::Ordering::Acquire)
    {
        let mut state = service.scout.data.lock().await;
        rebuild_strategy_outcome_profile_index(&mut state);
        service
            .strategy_outcome_profile_index_ready
            .store(true, std::sync::atomic::Ordering::Release);
    }
    let has_portfolio_candidates = request
        .candidates
        .iter()
        .any(|candidate| candidate.strategy == "risk-adjusted-trend-portfolio");
    if !has_portfolio_candidates {
        let index = service
            .strategy_outcomes_by_profile
            .read()
            .unwrap_or_else(|error| error.into_inner());
        let results = request
            .candidates
            .iter()
            .map(|candidate| {
                let profile = strategy_evidence_profile_key(candidate);
                strategy_walk_forward_for_indexed_samples(
                    candidate,
                    index.get(&profile).map(Vec::as_slice).unwrap_or_default(),
                )
            })
            .collect();
        return Ok(Json(results));
    }

    let index = service
        .strategy_outcomes_by_profile
        .read()
        .unwrap_or_else(|error| error.into_inner());
    let portfolio_profiles = request
        .candidates
        .iter()
        .filter(|candidate| candidate.strategy == "risk-adjusted-trend-portfolio")
        .map(strategy_evidence_profile_key)
        .collect::<BTreeSet<_>>();
    let mut portfolio_outcomes_by_group =
        BTreeMap::<String, Vec<StrategyOutcomeProfileIndexEntry>>::new();
    for profile in &portfolio_profiles {
        let Some(indexed_outcomes) = index.get(profile) else {
            continue;
        };
        for indexed in indexed_outcomes {
            if !indexed.sample_group_id.is_empty() {
                portfolio_outcomes_by_group
                    .entry(indexed.sample_group_id.clone())
                    .or_default()
                    .push(indexed.clone());
            }
        }
    }
    let instance_index = service
        .portfolio_instances_by_group
        .read()
        .unwrap_or_else(|error| error.into_inner());
    let portfolio_instances_by_group = portfolio_outcomes_by_group
        .keys()
        .filter_map(|group| {
            instance_index
                .get(group)
                .map(|instances| (group.clone(), instances.clone()))
        })
        .collect::<BTreeMap<_, _>>();
    let results = request
        .candidates
        .iter()
        .map(|candidate| {
            if candidate.strategy == "risk-adjusted-trend-portfolio" {
                portfolio_strategy_walk_forward(
                    candidate,
                    &portfolio_outcomes_by_group,
                    &portfolio_instances_by_group,
                )
            } else {
                let key = strategy_evidence_profile_key(candidate);
                strategy_walk_forward_for_indexed_samples(
                    candidate,
                    index.get(&key).map(Vec::as_slice).unwrap_or_default(),
                )
            }
        })
        .collect();
    Ok(Json(results))
}

fn strategy_walk_forward_for_candidate(
    candidate: &StrategyEvidenceCandidate,
    outcomes: &[&ScoutOutcomeRequest],
) -> Option<StrategyWalkForwardEvidence> {
    let mut samples = outcomes
        .iter()
        .copied()
        .filter(|outcome| {
            outcome.evaluated_timestamp_ms < candidate.signal_timestamp_ms
                && outcome.net_return_percent.is_finite()
        })
        .cloned()
        .collect::<Vec<_>>();
    samples.sort_by_key(|sample| sample.signal_timestamp_ms);

    // Evaluate only matured, non-overlapping prior samples. This is a
    // forward-only cohort for the same strategy, market, and full profile.
    let mut non_overlapping = Vec::new();
    let mut next_timestamp_ms = 0_u64;
    for sample in samples {
        if sample.signal_timestamp_ms < next_timestamp_ms {
            continue;
        }
        next_timestamp_ms = sample
            .evaluated_timestamp_ms
            .max(sample.signal_timestamp_ms.saturating_add(60_000));
        non_overlapping.push(sample);
    }
    if non_overlapping.is_empty() {
        return None;
    }
    let sample_count = non_overlapping.len();
    let positive_count = non_overlapping
        .iter()
        .filter(|sample| sample.net_return_percent > 0.0)
        .count();
    let average_net_return_percent = non_overlapping
        .iter()
        .map(|sample| sample.net_return_percent)
        .sum::<f64>()
        / sample_count as f64;
    Some(StrategyWalkForwardEvidence {
        symbol: candidate.symbol.clone(),
        strategy: candidate.strategy.clone(),
        sample_count,
        positive_net_rate: positive_count as f64 / sample_count as f64,
        average_net_return_percent,
        last_sample_timestamp_ms: non_overlapping.last()?.evaluated_timestamp_ms,
    })
}

fn strategy_walk_forward_for_indexed_samples(
    candidate: &StrategyEvidenceCandidate,
    outcomes: &[StrategyOutcomeProfileIndexEntry],
) -> Option<StrategyWalkForwardEvidence> {
    let mut sample_count = 0;
    let mut positive_count = 0;
    let mut net_return_total = 0.0;
    let mut last_sample_timestamp_ms = 0;
    let mut next_timestamp_ms = 0_u64;

    for outcome in outcomes {
        if outcome.signal_timestamp_ms > candidate.signal_timestamp_ms {
            break;
        }
        if outcome.evaluated_timestamp_ms >= candidate.signal_timestamp_ms
            || !outcome.net_return_percent.is_finite()
            || outcome.signal_timestamp_ms < next_timestamp_ms
        {
            continue;
        }
        next_timestamp_ms = outcome
            .evaluated_timestamp_ms
            .max(outcome.signal_timestamp_ms.saturating_add(60_000));
        sample_count += 1;
        positive_count += usize::from(outcome.net_return_percent > 0.0);
        net_return_total += outcome.net_return_percent;
        last_sample_timestamp_ms = outcome.evaluated_timestamp_ms;
    }

    (sample_count > 0).then(|| StrategyWalkForwardEvidence {
        symbol: candidate.symbol.clone(),
        strategy: candidate.strategy.clone(),
        sample_count,
        positive_net_rate: positive_count as f64 / sample_count as f64,
        average_net_return_percent: net_return_total / sample_count as f64,
        last_sample_timestamp_ms,
    })
}

fn strategy_evidence_profile_key(candidate: &StrategyEvidenceCandidate) -> String {
    strategy_evidence_profile_key_from_parts(
        &candidate.strategy,
        if candidate.strategy == "risk-adjusted-trend-portfolio" {
            ""
        } else {
            &candidate.symbol
        },
        &candidate.parameters,
    )
}

fn strategy_evidence_profile_key_from_parts(
    strategy: &str,
    symbol: &str,
    parameters: &BTreeMap<String, f64>,
) -> String {
    let parameters = parameters_without_walk_forward_policy(parameters);
    serde_json::to_string(&(strategy, symbol, parameters)).unwrap_or_default()
}

fn strategy_outcome_profile_key(outcome: &ScoutOutcomeRequest) -> String {
    strategy_evidence_profile_key_from_parts(
        &outcome.strategy,
        if outcome.strategy == "risk-adjusted-trend-portfolio" {
            ""
        } else {
            &outcome.symbol
        },
        &outcome.strategy_parameters,
    )
}

#[derive(Clone, Debug)]
struct StrategyOutcomeProfileIndexEntry {
    outcome_key: String,
    decision_id: String,
    sample_group_id: String,
    signal_timestamp_ms: u64,
    evaluated_timestamp_ms: u64,
    net_return_percent: f64,
}

#[derive(Clone, Debug)]
struct PortfolioInstanceEvidence {
    decision_id: String,
    timestamp_ms: u64,
    strategy_parameters: BTreeMap<String, f64>,
    strategy_order_size_multiplier: Option<f64>,
}

const MAX_CACHED_PORTFOLIO_INSTANCES: usize = 4_096;

fn rebuild_strategy_outcome_profile_index(state: &mut PersistedState) {
    let mut rebuilt = BTreeMap::<String, Vec<StrategyOutcomeProfileIndexEntry>>::new();
    for (outcome_key, outcome) in &state.outcomes {
        if outcome.exit_scenario == "strategy" {
            rebuilt
                .entry(strategy_outcome_profile_key(outcome))
                .or_default()
                .push(StrategyOutcomeProfileIndexEntry {
                    outcome_key: outcome_key.clone(),
                    decision_id: outcome.decision_id.clone(),
                    sample_group_id: outcome.sample_group_id.clone(),
                    signal_timestamp_ms: outcome.signal_timestamp_ms,
                    evaluated_timestamp_ms: outcome.evaluated_timestamp_ms,
                    net_return_percent: outcome.net_return_percent,
                });
        }
    }
    for outcomes in rebuilt.values_mut() {
        outcomes.sort_by(|left, right| {
            left.signal_timestamp_ms
                .cmp(&right.signal_timestamp_ms)
                .then_with(|| left.outcome_key.cmp(&right.outcome_key))
        });
    }
    *state
        .strategy_outcomes_by_profile
        .write()
        .unwrap_or_else(|error| error.into_inner()) = rebuilt;
}

fn portfolio_instance_entry(
    decision_id: &str,
    instance: &serde_json::Value,
) -> Option<(String, PortfolioInstanceEvidence)> {
    if instance.get("strategy").and_then(serde_json::Value::as_str)
        != Some("risk-adjusted-trend-portfolio")
        || instance
            .get("scout_exit_scenario")
            .and_then(serde_json::Value::as_str)
            != Some("strategy")
        || instance.get("scout_parameter_key").is_some()
    {
        return None;
    }
    let group = instance
        .get("scout_sample_group_id")
        .and_then(serde_json::Value::as_str)?;
    let strategy_parameters = instance
        .get("strategy_parameters")
        .cloned()
        .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
        .unwrap_or_default();
    let strategy_order_size_multiplier = instance
        .get("strategy_decision")
        .and_then(|decision| decision.get("strategy_order_size_multiplier"))
        .and_then(serde_json::Value::as_f64)
        .filter(|weight| weight.is_finite() && *weight > 0.0);
    Some((
        group.to_owned(),
        PortfolioInstanceEvidence {
            decision_id: decision_id.to_owned(),
            timestamp_ms: instance["timestamp"].as_u64().unwrap_or_default(),
            strategy_parameters,
            strategy_order_size_multiplier,
        },
    ))
}

#[cfg(test)]
fn rebuild_portfolio_instance_index(state: &mut PersistedState) {
    let mut rebuilt = BTreeMap::<String, Vec<PortfolioInstanceEvidence>>::new();
    for (decision_id, instance) in &state.scout_instances {
        if let Some((group, evidence)) = portfolio_instance_entry(decision_id, instance) {
            rebuilt.entry(group).or_default().push(evidence);
        }
    }
    for instances in rebuilt.values_mut() {
        instances.sort_by(|left, right| {
            left.timestamp_ms
                .cmp(&right.timestamp_ms)
                .then_with(|| left.decision_id.cmp(&right.decision_id))
        });
    }
    *state
        .portfolio_instances_by_group
        .write()
        .unwrap_or_else(|error| error.into_inner()) = rebuilt;
}

fn remove_portfolio_instance_index_entry_by_id(state: &mut PersistedState, decision_id: &str) {
    let mut index = state
        .portfolio_instances_by_group
        .write()
        .unwrap_or_else(|error| error.into_inner());
    let empty_groups = index
        .iter_mut()
        .filter_map(|(group, instances)| {
            instances.retain(|entry| entry.decision_id != decision_id);
            instances.is_empty().then(|| group.clone())
        })
        .collect::<Vec<_>>();
    for group in empty_groups {
        index.remove(&group);
    }
}

fn add_portfolio_instance_index_entry(
    state: &mut PersistedState,
    decision_id: &str,
    instance: &serde_json::Value,
) {
    let Some((group, evidence)) = portfolio_instance_entry(decision_id, instance) else {
        return;
    };
    let mut index = state
        .portfolio_instances_by_group
        .write()
        .unwrap_or_else(|error| error.into_inner());
    let instances = index.entry(group).or_default();
    let position = instances
        .binary_search_by(|existing| {
            existing
                .timestamp_ms
                .cmp(&evidence.timestamp_ms)
                .then_with(|| existing.decision_id.cmp(&evidence.decision_id))
        })
        .unwrap_or_else(|position| position);
    instances.insert(position, evidence);
    while index.values().map(Vec::len).sum::<usize>() > MAX_CACHED_PORTFOLIO_INSTANCES {
        let oldest = index
            .iter()
            .flat_map(|(group, instances)| {
                instances
                    .iter()
                    .enumerate()
                    .map(move |(position, instance)| {
                        (
                            instance.timestamp_ms,
                            instance.decision_id.clone(),
                            group.clone(),
                            position,
                        )
                    })
            })
            .min();
        let Some((_, _, group, position)) = oldest else {
            break;
        };
        if let Some(instances) = index.get_mut(&group) {
            instances.remove(position);
            if instances.is_empty() {
                index.remove(&group);
            }
        }
    }
}

fn insert_scout_instance(
    state: &mut PersistedState,
    decision_id: &str,
    mut instance: serde_json::Value,
) {
    let configuration = scout_portfolio_configuration_evidence(&state.scout_configuration);
    instance["scout_portfolio_configuration"] = configuration.clone();
    instance["scout_portfolio_config_hash"] = configuration["configHash"].clone();
    instance["scout_portfolio_capital_model"] = configuration["capitalModel"].clone();
    instance["scout_portfolio_capital_usd"] = configuration["capitalUsd"].clone();
    cache_scout_instance(state, decision_id, instance);
}

fn scout_portfolio_configuration_evidence(config: &ScoutConfiguration) -> serde_json::Value {
    let config_value = serde_json::to_value(config).unwrap_or(serde_json::Value::Null);
    let config_bytes = serde_json::to_vec(&config_value).unwrap_or_default();
    let config_hash = format!("sha256:{:x}", sha2::Sha256::digest(&config_bytes));
    let capital_usd = (config.max_active_positions > 0
        && config.max_sample_notional.is_finite()
        && config.max_sample_notional > 0.0)
        .then(|| config.max_active_positions as f64 * config.max_sample_notional)
        .filter(|capital| capital.is_finite() && *capital > 0.0);
    serde_json::json!({
        "schemaVersion": 1,
        "status": if capital_usd.is_some() { "complete" } else { "unavailable" },
        "capitalModel": "max_active_positions_x_max_sample_notional_usd_v1",
        "capitalUsd": capital_usd,
        "maxActivePositions": config.max_active_positions,
        "maxSampleNotionalUsd": config.max_sample_notional,
        "configHash": config_hash,
        "configuration": config_value,
    })
}

fn compact_scout_instance(instance: &serde_json::Value) -> serde_json::Value {
    const FIELDS: &[&str] = &[
        "decision_id",
        "source_insight_event_id",
        "structure_attribution",
        "structure_policy_reference",
        "structure_evidence_disposition",
        "structure_observation",
        "structure_observation_disposition",
        "source_learning_profile_id",
        "source_learning_profile_version",
        "symbol",
        "market_regime",
        "direction",
        "timestamp",
        "signal_timestamp",
        "strategy",
        "scout_entry_price",
        "scout_entry_bid",
        "scout_entry_ask",
        "scout_notional_usd",
        "scout_portfolio_configuration",
        "scout_portfolio_config_hash",
        "scout_portfolio_capital_model",
        "scout_portfolio_capital_usd",
        "scout_learning_context",
        "scout_sample_group_id",
        "scout_exit_scenario",
        "scout_parameter_key",
        "scout_parameter_value",
        "scout_parameter_profile_symbol",
        "scout_parameter_entry_eligible",
        "scout_comparison_id",
        "scout_comparison_ids",
        "scout_comparison_zero_sides",
        "scout_comparison_role",
        "scout_comparison_zero_role",
        "scout_comparison_parameter_key",
        "scout_comparison_parameter_value",
        "scout_comparison_parameter_profile_symbol",
        "scout_execution_assignment_receipts",
        "strategy_parameters",
        "strategy_parameter_specs",
        "stop_loss_percent",
        "take_profit_percent",
        "scout_level_percent",
        "scout_net_return_percent",
        "scout_evaluated_timestamp_ms",
        "scout_taker_fee_rate",
        "paired_delta_percent",
        "scout_markout_observations",
        "scout_thesis_failure_confirmation_count",
        "scout_thesis_failure_last_signal_timestamp_ms",
        "scout_thesis_failure_exit_net_return_percent",
        "scout_thesis_failure_exit_timestamp_ms",
        "scout_thesis_failure_stop_timestamp_ms",
        "strength",
    ];
    let mut compact = serde_json::Map::new();
    for key in FIELDS {
        if let Some(value) = instance.get(*key) {
            compact.insert((*key).to_owned(), value.clone());
        }
    }
    let mut decision = serde_json::Map::new();
    if let Some(source) = instance.get("strategy_decision") {
        for key in [
            "observed_close",
            "strategy_order_size_multiplier",
            "strategy_parameters",
        ] {
            if let Some(value) = source.get(key) {
                decision.insert(key.to_owned(), value.clone());
            }
        }
    }
    if !decision.is_empty() {
        compact.insert("strategy_decision".to_owned(), decision.into());
    }
    compact.into()
}

#[cfg(test)]
fn compact_persisted_scout_payloads(
    state: &mut PersistedState,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut changed_instances = Vec::new();
    for (decision_id, instance) in &mut state.scout_instances {
        let compact = compact_scout_instance(instance);
        if *instance != compact {
            *instance = compact;
            changed_instances.push(decision_id.clone());
        }
    }
    let mut changed_audit_groups = Vec::new();
    for (group_id, audits) in &mut state.scout_active_audits {
        let mut changed = false;
        for audit in audits {
            let compact = compact_scout_instance(audit);
            if *audit != compact {
                *audit = compact;
                changed = true;
            }
        }
        if changed {
            changed_audit_groups.push(group_id.clone());
        }
    }
    let mut changed_plan_results = Vec::new();
    for (request_id, response) in &mut state.scout_plan_results {
        let mut changed = false;
        for audit in &mut response.audits {
            let compact = compact_scout_instance(audit);
            if *audit != compact {
                *audit = compact;
                changed = true;
            }
        }
        if changed {
            changed_plan_results.push(request_id.clone());
        }
    }
    (
        changed_instances,
        changed_audit_groups,
        changed_plan_results,
    )
}

#[cfg(test)]
fn remove_scout_instance(state: &mut PersistedState, decision_id: &str) {
    state.scout_instances.remove(decision_id);
    remove_portfolio_instance_index_entry_by_id(state, decision_id);
}

fn remove_outcome_from_profile_index(
    state: &mut PersistedState,
    outcome_key: &str,
    outcome: &ScoutOutcomeRequest,
) {
    let profile = strategy_outcome_profile_key(outcome);
    let mut profiles = state
        .strategy_outcomes_by_profile
        .write()
        .unwrap_or_else(|error| error.into_inner());
    let remove_profile = if let Some(indexed) = profiles.get_mut(&profile) {
        if let Ok(index) = indexed.binary_search_by(|entry| {
            entry
                .signal_timestamp_ms
                .cmp(&outcome.signal_timestamp_ms)
                .then_with(|| entry.outcome_key.as_str().cmp(outcome_key))
        }) {
            indexed.remove(index);
        }
        indexed.is_empty()
    } else {
        false
    };
    if remove_profile {
        profiles.remove(&profile);
    }
}

fn add_outcome_to_profile_index(
    state: &mut PersistedState,
    outcome_key: &str,
    outcome: &ScoutOutcomeRequest,
) {
    let profile = strategy_outcome_profile_key(outcome);
    let mut profiles = state
        .strategy_outcomes_by_profile
        .write()
        .unwrap_or_else(|error| error.into_inner());
    let indexed = profiles.entry(profile).or_default();
    let index = indexed
        .binary_search_by(|entry| {
            entry
                .signal_timestamp_ms
                .cmp(&outcome.signal_timestamp_ms)
                .then_with(|| entry.outcome_key.as_str().cmp(outcome_key))
        })
        .unwrap_or_else(|index| index);
    indexed.insert(
        index,
        StrategyOutcomeProfileIndexEntry {
            outcome_key: outcome_key.to_owned(),
            decision_id: outcome.decision_id.clone(),
            sample_group_id: outcome.sample_group_id.clone(),
            signal_timestamp_ms: outcome.signal_timestamp_ms,
            evaluated_timestamp_ms: outcome.evaluated_timestamp_ms,
            net_return_percent: outcome.net_return_percent,
        },
    );
}

fn insert_scout_outcome(
    state: &mut PersistedState,
    outcome_key: String,
    outcome: ScoutOutcomeRequest,
) {
    if let Some(previous) = state.outcomes.remove(&outcome_key) {
        if previous.exit_scenario == "strategy" {
            remove_outcome_from_profile_index(state, &outcome_key, &previous);
        }
    }
    if outcome.exit_scenario == "strategy" {
        add_outcome_to_profile_index(state, &outcome_key, &outcome);
    }
    state.outcomes.insert(outcome_key, outcome);
}

fn remove_scout_outcome(state: &mut PersistedState, outcome_key: &str) {
    let Some(outcome) = state.outcomes.remove(outcome_key) else {
        return;
    };
    if outcome.exit_scenario == "strategy" {
        remove_outcome_from_profile_index(state, outcome_key, &outcome);
    }
}

fn trim_scout_outcome_cache(state: &mut PersistedState) {
    while state.outcomes.len() > MAX_CACHED_SCOUT_OUTCOMES {
        let oldest = state
            .outcomes
            .iter()
            .min_by_key(|(key, outcome)| (outcome.evaluated_timestamp_ms, (*key).clone()))
            .map(|(key, _)| key.clone());
        let Some(oldest) = oldest else { break };
        // SQLite is the durable source. Evict only the runtime copy and its
        // derived profile-index entry; never issue a DELETE for history.
        remove_scout_outcome(state, &oldest);
    }
}

fn parameters_without_walk_forward_policy(
    parameters: &BTreeMap<String, f64>,
) -> BTreeMap<String, f64> {
    parameters
        .iter()
        .filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "scout_minimum_walk_forward_samples"
                    | "scout_minimum_positive_net_rate"
                    // Cooldown is evaluated as a paired follow-on-entry
                    // policy. It must not reset the evidence cohort for an
                    // otherwise identical entry profile.
                    | "post_stop_cooldown_minutes"
            )
        })
        .map(|(key, value)| (key.clone(), *value))
        .collect()
}

fn same_strategy_parameters(
    observed: &BTreeMap<String, f64>,
    requested: &BTreeMap<String, f64>,
) -> bool {
    parameters_without_walk_forward_policy(observed)
        == parameters_without_walk_forward_policy(requested)
}

fn portfolio_strategy_walk_forward(
    candidate: &StrategyEvidenceCandidate,
    outcomes_by_group: &BTreeMap<String, Vec<StrategyOutcomeProfileIndexEntry>>,
    instances_by_group: &BTreeMap<String, Vec<PortfolioInstanceEvidence>>,
) -> Option<StrategyWalkForwardEvidence> {
    let mut samples = Vec::<(u64, u64, f64)>::new();
    for (group, expected) in instances_by_group {
        if expected.len() < 2 {
            continue;
        }
        let expected_ids = expected
            .iter()
            .map(|instance| instance.decision_id.as_str())
            .collect::<BTreeSet<_>>();
        let mut weights = BTreeMap::<String, f64>::new();
        let mut valid_group = true;
        for instance in expected {
            if !same_strategy_parameters(&instance.strategy_parameters, &candidate.parameters)
                || instance.strategy_order_size_multiplier.is_none()
            {
                valid_group = false;
                break;
            }
            weights.insert(
                instance.decision_id.clone(),
                instance.strategy_order_size_multiplier.unwrap(),
            );
        }
        if !valid_group {
            continue;
        }
        let matching = outcomes_by_group
            .get(group)
            .into_iter()
            .flatten()
            .filter(|outcome| {
                expected_ids.contains(outcome.decision_id.as_str())
                    && outcome.evaluated_timestamp_ms < candidate.signal_timestamp_ms
                    && outcome.net_return_percent.is_finite()
            })
            .collect::<Vec<_>>();
        if matching.len() != expected.len() {
            continue;
        }
        let mut portfolio_return = 0.0;
        let mut signal_timestamp_ms = u64::MAX;
        let mut evaluated_timestamp_ms = 0;
        for outcome in matching {
            let weight = weights.get(&outcome.decision_id).copied()?;
            portfolio_return += weight * outcome.net_return_percent;
            signal_timestamp_ms = signal_timestamp_ms.min(outcome.signal_timestamp_ms);
            evaluated_timestamp_ms = evaluated_timestamp_ms.max(outcome.evaluated_timestamp_ms);
        }
        if signal_timestamp_ms != u64::MAX {
            samples.push((
                signal_timestamp_ms,
                evaluated_timestamp_ms,
                portfolio_return,
            ));
        }
    }
    samples.sort_by_key(|sample| sample.0);
    let mut non_overlapping = Vec::new();
    let mut next_timestamp_ms = 0_u64;
    for sample in samples {
        if sample.0 < next_timestamp_ms {
            continue;
        }
        next_timestamp_ms = sample.1;
        non_overlapping.push(sample);
    }
    if non_overlapping.is_empty() {
        return None;
    }
    let sample_count = non_overlapping.len();
    let positive_count = non_overlapping
        .iter()
        .filter(|sample| sample.2 > 0.0)
        .count();
    let average_net_return_percent =
        non_overlapping.iter().map(|sample| sample.2).sum::<f64>() / sample_count as f64;
    Some(StrategyWalkForwardEvidence {
        symbol: candidate.symbol.clone(),
        strategy: candidate.strategy.clone(),
        sample_count,
        positive_net_rate: positive_count as f64 / sample_count as f64,
        average_net_return_percent,
        last_sample_timestamp_ms: non_overlapping.last()?.1,
    })
}

#[cfg(test)]
mod strategy_walk_forward_tests {
    use super::*;

    #[test]
    fn scout_plan_audit_keeps_or_derives_only_canonical_regimes() {
        let mut contextual = serde_json::json!({
            "market_context": "long:volatile:BTC-USDT:live-momentum",
            "market_regime": null
        });
        attach_market_regime(&mut contextual);
        assert_eq!(contextual["market_regime"], "volatile");

        let mut feature_derived = serde_json::json!({
            "market_regime": "risk-on",
            "ranging_probability": 0.8
        });
        attach_market_regime(&mut feature_derived);
        assert_eq!(feature_derived["market_regime"], "range");

        let mut unknown = serde_json::json!({"symbol":"BTC-USDT"});
        attach_market_regime(&mut unknown);
        assert!(unknown.get("market_regime").is_none());
    }

    pub(super) fn test_service(path: &std::path::Path, state: PersistedState) -> ServiceState {
        ServiceState {
            learning_rsocket_url: String::new(),
            insights_rsocket_url: String::new(),
            strategy_outcomes_by_profile: Arc::clone(&state.strategy_outcomes_by_profile),
            portfolio_instances_by_group: Arc::clone(&state.portfolio_instances_by_group),
            strategy_outcome_profile_index_ready: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            live_scout_maximum_duration_ms: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            live_profile_snapshot_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout_outcomes_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout: ScoutState {
                data: Arc::new(Mutex::new(state)),
                path: path.to_path_buf(),
                flush_lock: Arc::new(Mutex::new(())),
                flush_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            },
        }
    }

    #[tokio::test]
    async fn scout_plan_retry_after_restart_returns_original_search_result() {
        let path = std::env::temp_dir().join(format!(
            "scout-plan-ledger-retry-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let request_id = "idempotent-search".to_owned();
        let first = ScoutPlanRequest {
            request_id: request_id.clone(),
            now_ms: scout_now_ms(),
            max_active_batches: 1,
            max_active_variants_per_profile: 1,
            legacy_cooldowns: BTreeMap::new(),
            legacy_comparisons: Vec::new(),
            candidates: Vec::new(),
        };
        let first_response = create_scout_plan(
            State(test_service(&path, PersistedState::default())),
            Json(first),
        )
        .await
        .unwrap()
        .0;
        let loaded = load_scout_state(&path).unwrap();
        let second = ScoutPlanRequest {
            request_id: request_id.clone(),
            now_ms: scout_now_ms(),
            max_active_batches: 99,
            max_active_variants_per_profile: 99,
            legacy_cooldowns: BTreeMap::new(),
            legacy_comparisons: Vec::new(),
            candidates: Vec::new(),
        };
        let second_response = create_scout_plan(State(test_service(&path, loaded)), Json(second))
            .await
            .unwrap()
            .0;
        assert_eq!(
            first_response.selected_groups,
            second_response.selected_groups
        );
        let ledger =
            load_scout_record::<ScoutSearchLedger>(&path, "scout_search_ledger", &request_id)
                .unwrap()
                .unwrap();
        assert_eq!(
            ledger.response.selected_groups,
            first_response.selected_groups
        );
        assert_eq!(
            ledger.outcome_cutoff_timestamp_ms,
            ledger.as_of_timestamp_ms
        );
        assert_eq!(ledger.selection_metric_status, "recorded");
        assert_eq!(ledger.selection_target_effective_sample_size, Some(10.0));
        assert_eq!(
            ledger.evaluation_window.start_timestamp_ms,
            ledger.as_of_timestamp_ms
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn active_scout_audit_cache_evicts_payload_but_preserves_lifecycle_state() {
        let mut state = PersistedState::default();
        state.scout_active_audits.insert(
            "old-group".into(),
            vec![serde_json::json!({"timestamp": 1}); MAX_ACTIVE_SCOUT_AUDITS + 1],
        );
        state.scout_sample_active_scenarios.insert(
            "old-group".into(),
            BTreeSet::from(["decision|strategy".into()]),
        );
        state
            .scout_plan_profiles
            .insert("old-group".into(), "profile".into());

        assert_eq!(trim_active_scout_audits(&mut state), vec!["old-group"]);
        assert!(state.scout_active_audits.is_empty());
        assert!(
            state
                .scout_sample_active_scenarios
                .contains_key("old-group")
        );
        assert!(state.scout_plan_profiles.contains_key("old-group"));
    }

    #[test]
    fn portfolio_evidence_index_rebuilds_from_sqlite_without_resident_instances() {
        let path = std::env::temp_dir().join(format!(
            "scout-portfolio-index-restart-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let mut persisted = PersistedState::default();
        for (decision_id, weight) in [("portfolio-a", 0.6), ("portfolio-b", 0.4)] {
            persisted.scout_instances.insert(
                decision_id.into(),
                serde_json::json!({
                    "strategy":"risk-adjusted-trend-portfolio",
                    "scout_exit_scenario":"strategy",
                    "scout_sample_group_id":"portfolio-group",
                    "strategy_parameters":{"risk_target":0.1},
                    "strategy_decision":{"strategy_order_size_multiplier":weight}
                }),
            );
        }
        persist_scout_state(&path, &persisted, &["scout_instances"]).unwrap();
        let mut restarted = load_scout_state(&path).unwrap();
        assert!(restarted.scout_instances.is_empty());
        rebuild_portfolio_instance_index_from_db(&path, &mut restarted).unwrap();
        let index = restarted.portfolio_instances_by_group.read().unwrap();
        let evidence = &index["portfolio-group"];
        assert_eq!(evidence.len(), 2);
        assert_eq!(evidence[0].decision_id, "portfolio-a");
        assert_eq!(evidence[1].decision_id, "portfolio-b");
        drop(index);
        let _ = std::fs::remove_file(path);
    }

    fn outcome(
        id: &str,
        profile: BTreeMap<String, f64>,
        signal_ms: u64,
        evaluated_ms: u64,
        net: f64,
    ) -> ScoutOutcomeRequest {
        ScoutOutcomeRequest {
            decision_id: id.into(),
            source_insight_event_id: None,
            learning_context: "scout:live-momentum:BTC-USDT:bullish:scenario".into(),
            simulated_net_pnl_usd: net,
            net_return_percent: net,
            signal_timestamp_ms: signal_ms,
            evaluated_timestamp_ms: evaluated_ms,
            market_regime: Some("trend".into()),
            taker_fee_rate: 0.001,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            source_profile_id: None,
            source_profile_version: None,
            horizon_seconds: None,
            structure_attribution: None,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
            executable_arm_evidence: None,
            strategy_parameters: profile,
            exit_scenario: "strategy".into(),
            sample_group_id: id.into(),
            scout_parameter_key: None,
            scout_parameter_value: None,
            scout_parameter_profile_symbol: None,
            scout_comparison_id: None,
            scout_comparison_ids: Vec::new(),
            scout_comparison_zero_sides: Vec::new(),
            scout_comparison_role: None,
            scout_comparison_zero_role: None,
            scout_comparison_parameter_key: None,
            scout_comparison_parameter_value: None,
            scout_comparison_parameter_profile_symbol: None,
            strategy_parameter_specs: Vec::new(),
        }
    }

    #[tokio::test]
    async fn paired_baseline_strategy_outcome_is_queued_for_its_exact_profile() {
        let path = std::env::temp_dir().join(format!(
            "scout-baseline-learning-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let parameters = BTreeMap::from([("minimum_momentum".into(), 0.5)]);
        let mut baseline = outcome(
            "baseline",
            parameters.clone(),
            scout_now_ms() - 1_000,
            scout_now_ms(),
            0.4,
        );
        baseline.scout_comparison_ids = vec!["comparison".into()];
        baseline.scout_comparison_role = Some("baseline".into());
        persist_scout_state(&path, &PersistedState::default(), &["seen"]).unwrap();
        let service = test_service(&path, PersistedState::default());

        let response = receive_scout_outcome(State(service.clone()), Json(baseline))
            .await
            .unwrap();
        assert_eq!(response, StatusCode::NO_CONTENT);
        let state = service.scout.data.lock().await;
        assert_eq!(state.outbox.len(), 1);
        let ScoutOutboxItem::Learning(FeedbackEvent::ScoutOutcome {
            profile_id,
            parameters: learned_parameters,
            comparison,
            market_regime,
            net_return_percent,
            ..
        }) = &state.outbox[0]
        else {
            panic!("paired baseline should produce an exact-profile Learning event");
        };
        assert_eq!(
            profile_id,
            &strategies::profile_id("BTC-USDT", "live-momentum", &parameters)
        );
        assert_eq!(learned_parameters, &parameters);
        assert_eq!(market_regime.as_deref(), Some("trend"));
        assert_eq!(
            comparison,
            &strategies::ScoutComparisonMetadata::Independent
        );
        assert_eq!(*net_return_percent, 0.4);
        drop(state);
        drop(service);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn persisted_outcome_retry_is_idempotent_after_worker_restart() {
        let path = std::env::temp_dir().join(format!(
            "scout-outcome-restart-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let initial = PersistedState::default();
        persist_scout_state(&path, &initial, &["scout_configuration"]).unwrap();
        let first = test_service(&path, load_scout_state(&path).unwrap());
        let now = scout_now_ms();
        let request = outcome(
            "restart-idempotency",
            BTreeMap::new(),
            now.saturating_sub(100),
            now,
            0.25,
        );
        let source_observation = serde_json::json!({
            "schema_version":"structure_observation:v1",
            "catalogue_id":"REV-2BAR",
            "detector_id":"REV-2BAR:v1",
            "detector_version":"REV-2BAR:v1",
            "variant_id":"default",
            "parameters_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "opportunity_cluster_id":null,
            "observed_at_ms":100,
            "occurred_at_ms":80,
            "detected_at_ms":90,
            "confirmed_at_ms":95,
            "expiry_at_ms":200,
            "source_projection":{
                "catalogue_id":"REV-2BAR",
                "detector_id":"REV-2BAR:v1",
                "detector_version":"REV-2BAR:v1",
                "variant_id":"default",
                "parameters_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "opportunity_cluster_id":null,
                "observed_at_ms":100,
                "occurred_at_ms":80,
                "detected_at_ms":90,
                "confirmed_at_ms":95,
                "expiry_at_ms":200,
                "opportunity_identity_version":0,
                "availability":"available",
                "market_stream_status":"continuous",
                "result":"match"
            }
        });
        let mut request = request;
        request.structure_observation = Some(source_observation.clone());
        request.structure_observation_disposition = Some("incomplete".into());
        receive_scout_outcome(State(first), Json(request.clone()))
            .await
            .unwrap();

        let restarted_state = load_scout_state(&path).unwrap();
        assert_eq!(restarted_state.outcomes.len(), 1);
        let restored = restarted_state.outcomes.values().next().unwrap();
        assert_eq!(
            restored.structure_observation,
            Some(source_observation.clone())
        );
        assert_eq!(
            restored.structure_observation_disposition.as_deref(),
            Some("incomplete")
        );
        let Some(ScoutOutboxItem::Learning(FeedbackEvent::ScoutOutcome {
            structure_observation,
            structure_observation_disposition,
            ..
        })) = restarted_state
            .outbox
            .iter()
            .find(|item| matches!(item, ScoutOutboxItem::Learning(_)))
        else {
            panic!("strategy restart must retain the typed Learning outcome receipt");
        };
        assert_eq!(structure_observation, &Some(source_observation));
        assert_eq!(
            structure_observation_disposition.as_deref(),
            Some("incomplete")
        );
        assert!(restarted_state.seen.is_empty());
        assert!(
            scout_record_exists(&path, "seen", &scout_outcome_idempotency_key(&request)).unwrap()
        );
        let restarted = test_service(&path, restarted_state);
        receive_scout_outcome(State(restarted), Json(request))
            .await
            .unwrap();
        assert_eq!(load_scout_state(&path).unwrap().outcomes.len(), 1);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scout_outcome_hydration_is_bounded_without_deleting_durable_history() {
        let path = std::env::temp_dir().join(format!(
            "scout-outcome-cache-bound-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let mut persisted = PersistedState::default();
        for index in 0..(MAX_CACHED_SCOUT_OUTCOMES + 19) {
            let row = outcome(
                &format!("decision-{index:05}"),
                BTreeMap::new(),
                index as u64 + 1,
                index as u64 + 1,
                0.25,
            );
            let key = scout_outcome_idempotency_key(&row);
            persisted.outcomes.insert(key, row);
        }
        persist_scout_state(&path, &persisted, &["outcomes"]).unwrap();

        let hydrated = load_scout_state(&path).unwrap();
        assert_eq!(hydrated.outcomes.len(), MAX_CACHED_SCOUT_OUTCOMES);
        assert!(
            hydrated
                .outcomes
                .values()
                .any(|row| row.decision_id == "decision-04114")
        );
        assert!(
            !hydrated
                .outcomes
                .values()
                .any(|row| row.decision_id == "decision-00000")
        );
        assert_eq!(
            rusqlite::Connection::open(&path)
                .unwrap()
                .query_row(
                    "SELECT COUNT(*) FROM scout_records WHERE collection='outcomes'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap() as usize,
            MAX_CACHED_SCOUT_OUTCOMES + 19
        );
        assert_eq!(
            load_scout_outcomes_since(&path, 1).unwrap().len(),
            MAX_CACHED_SCOUT_OUTCOMES + 19,
            "time-range report reads must still see outcomes outside the RAM cache"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn paired_outcome_completes_and_retries_after_worker_restart() {
        let path = std::env::temp_dir().join(format!(
            "scout-paired-outcome-restart-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let initial = PersistedState::default();
        persist_scout_state(&path, &initial, &["scout_configuration"]).unwrap();
        let now = scout_now_ms();
        let mut baseline = outcome(
            "paired-baseline",
            BTreeMap::from([("minimum_momentum".into(), 0.5)]),
            now.saturating_sub(100),
            now,
            0.2,
        );
        baseline.scout_comparison_role = Some("baseline".into());
        baseline.scout_comparison_ids = vec!["restart-comparison".into()];
        baseline.strategy_parameter_specs = vec![strategies::ParameterSpec {
            key: "minimum_momentum".into(),
            label: "Minimum momentum".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            unit: "rate".into(),
            learning_direction: 1.0,
        }];
        receive_scout_outcome(
            State(test_service(&path, load_scout_state(&path).unwrap())),
            Json(baseline),
        )
        .await
        .unwrap();

        let mut variant = outcome(
            "paired-variant",
            BTreeMap::from([("minimum_momentum".into(), 0.6)]),
            now.saturating_sub(100),
            now,
            0.5,
        );
        variant.scout_parameter_key = Some("minimum_momentum".into());
        variant.scout_parameter_value = Some(0.6);
        variant.scout_parameter_profile_symbol = Some("BTC-USDT".into());
        variant.scout_comparison_id = Some("restart-comparison".into());
        variant.scout_comparison_role = Some("variant".into());
        variant.strategy_parameter_specs = vec![strategies::ParameterSpec {
            key: "minimum_momentum".into(),
            label: "Minimum momentum".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            unit: "rate".into(),
            learning_direction: 1.0,
        }];
        receive_scout_outcome(
            State(test_service(&path, load_scout_state(&path).unwrap())),
            Json(variant.clone()),
        )
        .await
        .unwrap();
        let completed = load_scout_state(&path).unwrap();
        assert_eq!(completed.outcomes.len(), 2);
        assert!(completed.pairs.is_empty());
        let feedback_count = completed.outbox.len();
        assert!(feedback_count <= 1);

        receive_scout_outcome(
            State(test_service(&path, load_scout_state(&path).unwrap())),
            Json(variant),
        )
        .await
        .unwrap();
        let retried = load_scout_state(&path).unwrap();
        assert_eq!(retried.outcomes.len(), 2);
        assert_eq!(retried.outbox.len(), feedback_count);
        let _ = std::fs::remove_file(path);
    }

    fn indexed_outcome(outcome: &ScoutOutcomeRequest) -> StrategyOutcomeProfileIndexEntry {
        StrategyOutcomeProfileIndexEntry {
            outcome_key: scout_outcome_idempotency_key(outcome),
            decision_id: outcome.decision_id.clone(),
            sample_group_id: outcome.sample_group_id.clone(),
            signal_timestamp_ms: outcome.signal_timestamp_ms,
            evaluated_timestamp_ms: outcome.evaluated_timestamp_ms,
            net_return_percent: outcome.net_return_percent,
        }
    }

    fn portfolio_instance(
        decision_id: &str,
        parameters: BTreeMap<String, f64>,
        weight: Option<f64>,
    ) -> PortfolioInstanceEvidence {
        PortfolioInstanceEvidence {
            decision_id: decision_id.into(),
            timestamp_ms: 1,
            strategy_parameters: parameters,
            strategy_order_size_multiplier: weight,
        }
    }

    #[test]
    fn strategy_outcome_profile_index_tracks_additions_and_evictions() {
        let profile = BTreeMap::from([("minimum_momentum".into(), 0.2)]);
        let mut state = PersistedState::default();
        rebuild_strategy_outcome_profile_index(&mut state);

        insert_scout_outcome(
            &mut state,
            "first".into(),
            outcome("first", profile.clone(), 100, 60_100, -0.1),
        );
        insert_scout_outcome(
            &mut state,
            "second".into(),
            outcome("second", profile.clone(), 200, 60_200, 0.2),
        );
        let index_key =
            strategy_evidence_profile_key_from_parts("live-momentum", "BTC-USDT", &profile);
        {
            let index = state
                .strategy_outcomes_by_profile
                .read()
                .unwrap_or_else(|error| error.into_inner());
            assert_eq!(
                index[&index_key]
                    .iter()
                    .map(|entry| entry.outcome_key.as_str())
                    .collect::<Vec<_>>(),
                vec!["first", "second"]
            );
        }

        remove_scout_outcome(&mut state, "first");
        let index = state
            .strategy_outcomes_by_profile
            .read()
            .unwrap_or_else(|error| error.into_inner());
        assert_eq!(
            index[&index_key]
                .iter()
                .map(|entry| entry.outcome_key.as_str())
                .collect::<Vec<_>>(),
            vec!["second"]
        );
    }

    #[test]
    fn portfolio_instance_cache_tracks_plan_insertions_and_evictions() {
        let mut state = PersistedState::default();
        rebuild_portfolio_instance_index(&mut state);
        let instance = serde_json::json!({
            "strategy": "risk-adjusted-trend-portfolio",
            "scout_exit_scenario": "strategy",
            "scout_sample_group_id": "portfolio-group",
            "strategy_parameters": {"trend_portfolio_lookback_days": 90.0},
            "strategy_decision": {"strategy_order_size_multiplier": 0.5}
        });
        insert_scout_instance(&mut state, "decision-btc", instance);
        {
            let index = state
                .portfolio_instances_by_group
                .read()
                .unwrap_or_else(|error| error.into_inner());
            assert_eq!(index["portfolio-group"].len(), 1);
            assert_eq!(index["portfolio-group"][0].decision_id, "decision-btc");
        }

        remove_scout_instance(&mut state, "decision-btc");
        let index = state
            .portfolio_instances_by_group
            .read()
            .unwrap_or_else(|error| error.into_inner());
        assert!(!index.contains_key("portfolio-group"));
    }

    #[tokio::test]
    async fn evidence_uses_only_prior_non_overlapping_samples_from_the_exact_profile() {
        let profile = BTreeMap::from([("minimum_momentum".into(), 0.2)]);
        let mut persisted = PersistedState::default();
        let rows = [
            outcome("prior-loss", profile.clone(), 100, 60_100, -0.1),
            outcome("overlap-win", profile.clone(), 30_000, 90_000, 0.2),
            outcome(
                "other-profile",
                BTreeMap::from([("minimum_momentum".into(), 0.3)]),
                100,
                60_100,
                1.0,
            ),
            outcome("future", profile.clone(), 80_000, 120_000, 1.0),
        ];
        for row in rows {
            persisted
                .outcomes
                .insert(scout_outcome_idempotency_key(&row), row);
        }
        let strategy_outcomes_by_profile = Arc::clone(&persisted.strategy_outcomes_by_profile);
        let portfolio_instances_by_group = Arc::clone(&persisted.portfolio_instances_by_group);
        let service = ServiceState {
            learning_rsocket_url: String::new(),
            insights_rsocket_url: String::new(),
            strategy_outcomes_by_profile,
            portfolio_instances_by_group,
            strategy_outcome_profile_index_ready: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            live_scout_maximum_duration_ms: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            live_profile_snapshot_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout_outcomes_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout: ScoutState {
                data: Arc::new(Mutex::new(persisted)),
                path: PathBuf::from("unused"),
                flush_lock: Arc::new(Mutex::new(())),
                flush_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            },
        };
        let response = get_strategy_walk_forward(
            State(service),
            Json(StrategyEvidenceRequest {
                candidates: vec![StrategyEvidenceCandidate {
                    symbol: "BTC-USDT".into(),
                    strategy: "live-momentum".into(),
                    signal_timestamp_ms: 70_000,
                    parameters: BTreeMap::from([
                        ("minimum_momentum".into(), 0.2),
                        ("scout_minimum_walk_forward_samples".into(), 10.0),
                        ("scout_minimum_positive_net_rate".into(), 0.45),
                    ]),
                }],
            }),
        )
        .await
        .unwrap()
        .0;

        let evidence = response[0].as_ref().unwrap();
        assert_eq!(evidence.sample_count, 1);
        assert_eq!(evidence.positive_net_rate, 0.0);
        assert_eq!(evidence.average_net_return_percent, -0.1);
        assert_eq!(evidence.last_sample_timestamp_ms, 60_100);
    }

    #[test]
    fn portfolio_strategy_evidence_combines_complete_weighted_candidate_batches() {
        let profile = BTreeMap::from([("trend_portfolio_lookback_days".into(), 90.0)]);
        let candidate = StrategyEvidenceCandidate {
            symbol: "BTC-USDT".into(),
            strategy: "risk-adjusted-trend-portfolio".into(),
            signal_timestamp_ms: 70_000,
            parameters: profile.clone(),
        };
        let mut btc = outcome("decision-btc", profile.clone(), 100, 60_100, 1.0);
        btc.strategy = candidate.strategy.clone();
        btc.sample_group_id = "portfolio-sample-1".into();
        let mut eth = btc.clone();
        eth.decision_id = "decision-eth".into();
        eth.symbol = "ETH-USDT".into();
        eth.net_return_percent = -0.5;
        let outcomes = vec![btc, eth];
        let instances = vec![
            portfolio_instance("decision-btc", profile.clone(), Some(0.5)),
            portfolio_instance(
                "decision-eth",
                BTreeMap::from([("trend_portfolio_lookback_days".into(), 90.0)]),
                Some(0.25),
            ),
        ];

        let outcomes_by_group = BTreeMap::from([(
            "portfolio-sample-1".into(),
            outcomes.iter().map(indexed_outcome).collect::<Vec<_>>(),
        )]);
        let instances_by_group = BTreeMap::from([("portfolio-sample-1".into(), instances.clone())]);
        let evidence =
            portfolio_strategy_walk_forward(&candidate, &outcomes_by_group, &instances_by_group)
                .unwrap();

        assert_eq!(evidence.sample_count, 1);
        assert_eq!(evidence.positive_net_rate, 1.0);
        assert!((evidence.average_net_return_percent - 0.375).abs() < 1e-9);

        let mut incomplete_profile = instances.clone();
        incomplete_profile[1].strategy_parameters =
            BTreeMap::from([("trend_portfolio_lookback_days".into(), 91.0)]);
        let incomplete_instances_by_group =
            BTreeMap::from([("portfolio-sample-1".into(), incomplete_profile)]);
        assert!(
            portfolio_strategy_walk_forward(
                &candidate,
                &outcomes_by_group,
                &incomplete_instances_by_group,
            )
            .is_none()
        );

        let single_asset = vec![portfolio_instance("decision-btc", profile, Some(0.5))];
        let single_outcomes_by_group = BTreeMap::from([(
            "portfolio-sample-1".into(),
            outcomes[..1]
                .iter()
                .map(indexed_outcome)
                .collect::<Vec<_>>(),
        )]);
        let single_instances_by_group =
            BTreeMap::from([("portfolio-sample-1".into(), single_asset)]);
        assert!(
            portfolio_strategy_walk_forward(
                &candidate,
                &single_outcomes_by_group,
                &single_instances_by_group,
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn generic_signal_walk_forward_does_not_veto_a_strategy_candidate() {
        let persisted = PersistedState::default();
        let strategy_outcomes_by_profile = Arc::clone(&persisted.strategy_outcomes_by_profile);
        let portfolio_instances_by_group = Arc::clone(&persisted.portfolio_instances_by_group);
        let service = ServiceState {
            learning_rsocket_url: String::new(),
            insights_rsocket_url: String::new(),
            strategy_outcomes_by_profile,
            portfolio_instances_by_group,
            strategy_outcome_profile_index_ready: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            live_scout_maximum_duration_ms: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            live_profile_snapshot_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout_outcomes_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout: ScoutState {
                data: Arc::new(Mutex::new(persisted)),
                path: PathBuf::from("unused"),
                flush_lock: Arc::new(Mutex::new(())),
                flush_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            },
        };
        let response = select_scout_entry(
            State(service),
            Json(ScoutEntrySelectionRequest {
                candidates: vec![serde_json::json!({
                    "symbol":"BTC-USDT",
                    "strategy":"live-momentum",
                    "direction":"bullish",
                    "timestamp":70_000,
                    "strength":0.8,
                    "score":0.8,
                    "strategy_decision":{"strategy_parameters":{
                        "scout_minimum_walk_forward_samples":10.0,
                        "scout_minimum_positive_net_rate":0.45
                    },"scout_only":false}
                })],
                walk_forward: vec![serde_json::json!({
                    "symbol":"BTC-USDT",
                    "horizon_seconds":60,
                    "all_signal_long":{"sample_count":80,"average_net_return_percent":-1.0,"positive_net_rate":0.0}
                })],
                strategy_parameter_specs: BTreeMap::from([(
                    "live-momentum".into(),
                    strategies::scout_parameter_specs(strategies::Strategy::LiveMomentum),
                )]),
                active_scout_count: 1,
                scout_max_active_positions: 100,
                risk_appetite: 50.0,
            }),
        )
        .await
        .unwrap()
        .0;

        assert_eq!(response.candidate_index, Some(0));
    }
}

fn live_strategy_enters(
    strategy_name: &str,
    mut candidate: serde_json::Value,
    direction: &str,
    parameters: BTreeMap<String, f64>,
) -> bool {
    candidate["strategy"] = serde_json::json!(strategy_name);
    candidate["direction"] = serde_json::json!(direction);
    let Ok(input) = strategies::StrategySignal::from_candidate_json(candidate, parameters) else {
        return false;
    };
    input.strategy.is_some_and(|strategy| {
        matches!(
            strategies::evaluate(strategy, &input),
            Ok(strategies::StrategyDecision::Enter)
        )
    })
}

async fn select_scout_entry(
    State(service): State<ServiceState>,
    Json(request): Json<ScoutEntrySelectionRequest>,
) -> Result<Json<ScoutEntrySelectionResponse>, (StatusCode, String)> {
    if request.candidates.len() > 10_000
        || request.walk_forward.len() > 100_000
        || request.scout_max_active_positions > 10_000
        || !request.risk_appetite.is_finite()
        || request.candidates.iter().any(|candidate| {
            number(candidate, "strength").is_some_and(|value| !value.is_finite())
                || number(candidate, "score").is_some_and(|value| !value.is_finite())
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid Scout entry selection request".into(),
        ));
    }
    if request.active_scout_count >= request.scout_max_active_positions {
        return Ok(Json(ScoutEntrySelectionResponse {
            candidate_index: None,
        }));
    }
    let density = request
        .active_scout_count
        .min(request.scout_max_active_positions) as f64;
    let risk_scale = 1.5 - request.risk_appetite.clamp(0.0, 100.0) / 100.0;
    let strength_floor = (density * 0.025 * risk_scale).clamp(0.0, 1.0);
    let score_floor = ((0.05 + density * 0.05) * risk_scale).max(0.0);
    let state = service.scout.data.lock().await;
    let prior_outcomes = state.outcomes.values().collect::<Vec<_>>();
    let selected = request
        .candidates
        .iter()
        .enumerate()
        .filter_map(|(index, signal)| {
            let direction = signal
                .get("direction")
                .and_then(serde_json::Value::as_str)?;
            if !matches!(direction, "bullish" | "bearish") {
                return None;
            }
            let strength = number(signal, "strength")?;
            let score = number(signal, "score")?;
            let strategy = signal
                .get("strategy")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let live_scout_only = signal
                .get("strategy_decision")
                .and_then(|decision| decision.get("scout_only"))
                .and_then(serde_json::Value::as_bool)
                == Some(true)
                && strategy.starts_with("live-")
                && strategy != "unattributed";
            let (minimum_samples, positive_floor) =
                scout_walk_forward_thresholds(signal, strategy, &request.strategy_parameter_specs)?;
            if !live_scout_only && (strength < strength_floor || score.abs() < score_floor) {
                return None;
            }
            let evidence = signal
                .get("strategy")
                .and_then(serde_json::Value::as_str)
                .zip(signal.get("symbol").and_then(serde_json::Value::as_str))
                .zip(
                    signal
                        .get("signal_timestamp")
                        .or_else(|| signal.get("timestamp"))
                        .and_then(serde_json::Value::as_u64),
                )
                .and_then(|((strategy, symbol), signal_timestamp_ms)| {
                    let parameters = signal
                        .get("strategy_decision")?
                        .get("strategy_parameters")?
                        .clone();
                    let parameters =
                        serde_json::from_value::<BTreeMap<String, f64>>(parameters).ok()?;
                    Some(StrategyEvidenceCandidate {
                        symbol: symbol.to_owned(),
                        strategy: strategy.to_owned(),
                        signal_timestamp_ms,
                        parameters,
                    })
                })
                .and_then(|candidate| {
                    if candidate.strategy == "risk-adjusted-trend-portfolio" {
                        return None;
                    }
                    let matching = prior_outcomes
                        .iter()
                        .copied()
                        .filter(|outcome| {
                            outcome.strategy == candidate.strategy
                                && outcome.symbol == candidate.symbol
                                && outcome.exit_scenario == "strategy"
                                && same_strategy_parameters(
                                    &outcome.strategy_parameters,
                                    &candidate.parameters,
                                )
                        })
                        .collect::<Vec<_>>();
                    strategy_walk_forward_for_candidate(&candidate, &matching)
                });
            let measured_negative = evidence.is_some_and(|evidence| {
                evidence.sample_count >= minimum_samples
                    && (evidence.average_net_return_percent <= 0.0
                        || evidence.positive_net_rate < positive_floor)
            });
            (!measured_negative || request.active_scout_count == 0).then_some((index, strength))
        })
        .max_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(index, _)| index);
    Ok(Json(ScoutEntrySelectionResponse {
        candidate_index: selected,
    }))
}

fn scout_walk_forward_thresholds(
    signal: &serde_json::Value,
    strategy: &str,
    specs_by_strategy: &BTreeMap<String, Vec<ParameterSpec>>,
) -> Option<(usize, f64)> {
    let parameters = signal
        .get("strategy_decision")?
        .get("strategy_parameters")?;
    let specs = specs_by_strategy.get(strategy)?;
    let read_bounded = |key: &str| {
        let spec = specs.iter().find(|spec| spec.key == key)?;
        let value = parameters.get(key)?.as_f64()?;
        let position = (value - spec.min) / spec.step;
        (value.is_finite()
            && value >= spec.min
            && value <= spec.max
            && (position - position.round()).abs() <= 1e-6)
            .then_some(value)
    };
    Some((
        read_bounded("scout_minimum_walk_forward_samples")?.round() as usize,
        read_bounded("scout_minimum_positive_net_rate")?,
    ))
}

fn number(value: &serde_json::Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite())
}

fn parameter(profile: &LiveScoutProfile, key: &str) -> Option<f64> {
    profile
        .parameters
        .get(key)
        .copied()
        .filter(|value| value.is_finite())
}

fn live_scout_feature_signal(
    source: &serde_json::Value,
    profile: &LiveScoutProfile,
) -> Option<serde_json::Value> {
    let mut configured = source.clone();
    if profile.strategy == "live-range-mean-reversion" {
        let probability = number(&configured, "ranging_probability")?;
        let location = number(&configured, "range_location")?;
        if probability < 0.70 || !(0.0..=1.0).contains(&location) {
            return None;
        }
        let direction = if location <= 0.12 {
            "bullish"
        } else if location >= 0.88 {
            "bearish"
        } else {
            return None;
        };
        configured["direction"] = serde_json::json!(direction);
        return Some(configured);
    }
    let components = configured.get_mut("components")?.as_object_mut()?;
    let source_components = source.get("components")?;
    let window_value = |key: &str, field: &str| -> Option<&serde_json::Value> {
        let window = parameter(profile, key)? as u64;
        source_components
            .get(field)?
            .as_array()?
            .iter()
            .find(|item| {
                item.get("window_seconds")
                    .and_then(serde_json::Value::as_u64)
                    == Some(window)
            })
    };
    let set_optional = |target: &mut serde_json::Map<String, serde_json::Value>,
                        name: &str,
                        value: Option<f64>| {
        target.insert(
            name.to_owned(),
            value
                .filter(|value| value.is_finite())
                .map_or(serde_json::Value::Null, |value| serde_json::json!(value)),
        );
    };
    match profile.strategy.as_str() {
        "live-momentum" => {
            set_optional(
                components,
                "momentum_10s_percent",
                window_value("momentum_lookback_seconds", "momentum_by_window")
                    .and_then(|item| number(item, "value")),
            );
            set_optional(
                components,
                "trend_5m_volatility_units",
                window_value("trend_lookback_seconds", "trend_volatility_units_by_window")
                    .and_then(|item| number(item, "value")),
            );
        }
        "live-trade-flow" => set_optional(
            components,
            "trade_flow_imbalance",
            window_value("trade_flow_window_seconds", "trade_flow_by_window")
                .and_then(|item| number(item, "value")),
        ),
        "live-order-book" => {
            let depth = parameter(profile, "book_depth_levels")? as u64;
            let imbalance = source_components
                .get("book_imbalance_by_depth")?
                .as_array()?
                .iter()
                .find(|item| {
                    item.get("depth_levels").and_then(serde_json::Value::as_u64) == Some(depth)
                })
                .and_then(|item| number(item, "value"));
            set_optional(components, "book_imbalance", imbalance);
            set_optional(
                components,
                "momentum_10s_percent",
                window_value("momentum_lookback_seconds", "momentum_by_window")
                    .and_then(|item| number(item, "value")),
            );
        }
        "live-vwap-dislocation" => {
            let window = parameter(profile, "vwap_lookback_seconds")? as u64;
            let feature = source_components
                .get("vwap_dislocation_by_window")?
                .as_array()?
                .iter()
                .find(|item| {
                    item.get("window_seconds")
                        .and_then(serde_json::Value::as_u64)
                        == Some(window)
                });
            let vwap = feature
                .filter(|item| {
                    item.get("sample_count")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or_default()
                        >= parameter(profile, "vwap_minimum_trade_count").unwrap_or(f64::INFINITY)
                            as u64
                        && item
                            .get("span_ms")
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or_default()
                            >= (parameter(profile, "vwap_minimum_trade_span_seconds")
                                .unwrap_or(f64::INFINITY)
                                * 1_000.0) as u64
                })
                .and_then(|item| number(item, "value"));
            set_optional(components, "mispricing_vs_vwap_bps", vwap);
            set_optional(
                components,
                "momentum_10s_percent",
                window_value("momentum_lookback_seconds", "momentum_by_window")
                    .and_then(|item| number(item, "value")),
            );
        }
        "live-absorption-pressure" => {
            let momentum = window_value("momentum_lookback_seconds", "momentum_by_window")
                .and_then(|item| number(item, "value"))?;
            if momentum.abs() > parameter(profile, "absorption_maximum_price_move_percent")? {
                return None;
            }
            let window = parameter(profile, "absorption_lookback_seconds")? as u64;
            let replenishment_ms =
                (parameter(profile, "absorption_replenishment_seconds")? * 1_000.0).round() as u64;
            let tolerance = parameter(profile, "absorption_touch_tolerance_bps")?;
            let pressure = source_components
                .get("absorption_pressure_by_window")?
                .as_array()?
                .iter()
                .find(|item| {
                    item.get("window_seconds")
                        .and_then(serde_json::Value::as_u64)
                        == Some(window)
                        && item
                            .get("replenishment_window_ms")
                            .and_then(serde_json::Value::as_u64)
                            == Some(replenishment_ms)
                        && item
                            .get("touch_tolerance_bps")
                            .and_then(serde_json::Value::as_f64)
                            .is_some_and(|value| (value - tolerance).abs() < 1e-6)
                })
                .and_then(|item| number(item, "value"));
            let flow_window = parameter(profile, "trade_flow_window_seconds")? as u64;
            let minimum_flow = parameter(profile, "absorption_minimum_flow_imbalance")?;
            let flow = source_components
                .get("trade_flow_by_window")?
                .as_array()?
                .iter()
                .find(|item| {
                    item.get("window_seconds")
                        .and_then(serde_json::Value::as_u64)
                        == Some(flow_window)
                })
                .and_then(|item| number(item, "value"))
                .filter(|flow| flow.abs() >= minimum_flow)
                .map(|flow| -flow);
            set_optional(components, "momentum_10s_percent", Some(momentum));
            set_optional(components, "pressure_without_price_move", pressure.or(flow));
        }
        _ => return None,
    }
    for key in [
        "momentum_by_window",
        "trend_volatility_units_by_window",
        "trade_flow_by_window",
        "book_imbalance_by_depth",
        "vwap_dislocation_by_window",
        "absorption_pressure_by_window",
    ] {
        components.insert(key.to_owned(), serde_json::Value::Array(Vec::new()));
    }
    Some(configured)
}

#[cfg(test)]
mod scout_markout_instance_tests {
    use super::*;

    #[test]
    fn executable_arm_evidence_keeps_missing_canonical_ids_incomplete() {
        let instance = serde_json::json!({
            "decision_id":"decision-77",
            "structure_attribution":{"opportunity_cluster_id":"cluster-77"}
        });
        let markout = ScoutMarkoutRequest {
            decision_id: "decision-77".into(),
            symbol: "BTC-USD".into(),
            signal_timestamp_ms: 100,
            evaluated_timestamp_ms: 200,
            ..ScoutMarkoutRequest::default()
        };
        let observation = serde_json::json!({
            "sourceQuotePath":{"schemaVersion":1,"status":"unavailable"},
            "quoteFxPath":{"schemaVersion":1,"status":"not_required"},
            "modeledExecutionCostEvidence":{"schemaVersion":1,"status":"partial"}
        });

        let evidence = scout_executable_arm_evidence(&instance, &markout, &observation);
        assert_eq!(evidence.comparison_id, "");
        assert_eq!(evidence.arm_id, "");
        assert_eq!(evidence.opportunity_cluster_id, "cluster-77");
        assert_eq!(
            evidence.disposition,
            strategies::ExecutableEvidenceDisposition::Incomplete
        );
        assert!(!evidence.is_certification_eligible());
        assert!(
            evidence
                .blockers
                .iter()
                .any(|reason| reason == "canonical_comparison_id_missing")
        );
        assert!(
            evidence
                .blockers
                .iter()
                .any(|reason| reason == "canonical_arm_id_missing")
        );
    }

    fn complete_structure_cost_observation() -> serde_json::Value {
        let source_event_digest = format!(
            "sha256:{:x}",
            sha2::Sha256::digest(
                serde_json::to_vec(&vec![
                    "quote:BTC-USDT:1",
                    "quote-event-2",
                    "quote:BTC-USDT:3",
                ])
                .unwrap(),
            )
        );
        let fx_event_digest = format!(
            "sha256:{:x}",
            sha2::Sha256::digest(
                serde_json::to_vec(&vec!["quote:USDT-USD:3", "fx-event-4", "quote:USDT-USD:5"])
                    .unwrap(),
            )
        );
        let quote = |symbol: &str, epoch: &str, cursor: u64, timestamp: u64| {
            serde_json::json!({
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "sourceEpoch":epoch,"sourceCursor":cursor,
                "sourceRecordId":format!("quote:{symbol}:{cursor}"),
                "timestampMs":timestamp,"bid":100.0,"ask":100.1
            })
        };
        let fee = |cursor: u64, requested_at: u64| {
            serde_json::json!({
                "requestedAtUtcMs":requested_at,
                "status":"matched",
                "schedule":{
                    "instrument_class":"spot","fee_currency_convention":"quote",
                    "source_epoch":"fee-epoch","source_cursor":cursor,
                    "source_record_id":format!("fee:{cursor}"),"fee_schedule_id":"spot-fees",
                    "fee_schedule_version":"v1","taker_rate":0.001,
                    "source_timestamp_utc_ms":requested_at,"effective_from_utc_ms":1,
                    "effective_to_utc_ms":null
                }
            })
        };
        serde_json::json!({
            "sourceQuotePath":{
                "schemaVersion":1,"status":"complete","symbol":"BTC-USDT",
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "entryQuote":quote("BTC-USDT","market-epoch",1,100),
                "exitQuote":quote("BTC-USDT","market-epoch",3,200),
                "sourceEvents":[
                    quote("BTC-USDT","market-epoch",1,100),
                    {"sourceSystem":"paper_exchange.market_mark_evidence",
                        "sourceEpoch":"market-epoch","sourceCursor":2,"sourceRecordId":"quote-event-2",
                        "timestampMs":150,"bid":100.5,"ask":100.6},
                    quote("BTC-USDT","market-epoch",3,200)
                ],
                "coverage":{"sourceEpoch":"market-epoch","sourceCursorStart":1,
                    "sourceCursorEnd":3,"eventCount":3,"maximumGapMs":50,
                    "sampleIntervalMs":100,"freshnessMaxAgeMs":10,
                    "sourceEventIdsSha256":source_event_digest}
            },
            "quoteFxPath":{
                "schemaVersion":1,"status":"complete","symbol":"USDT-USD",
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "entryQuote":quote("USDT-USD","fx-epoch",3,100),
                "exitQuote":quote("USDT-USD","fx-epoch",5,200),
                "sourceEvents":[
                    quote("USDT-USD","fx-epoch",3,100),
                    {"sourceSystem":"paper_exchange.market_mark_evidence",
                        "sourceEpoch":"fx-epoch","sourceCursor":4,"sourceRecordId":"fx-event-4",
                        "timestampMs":150,"bid":0.9999,"ask":1.0001},
                    quote("USDT-USD","fx-epoch",5,200)
                ],
                "coverage":{"sourceEpoch":"fx-epoch","sourceCursorStart":3,
                    "sourceCursorEnd":5,"eventCount":3,"maximumGapMs":50,
                    "sampleIntervalMs":100,"freshnessMaxAgeMs":10,
                    "sourceEventIdsSha256":fx_event_digest}
            },
            "modeledExecutionCostEvidence":{
                "schemaVersion":1,"status":"fee_schedule_lineage_complete",
                "entry":fee(5,100),"exit":fee(6,200)
            }
        })
    }

    fn counterfactual_path_fixture(
        direction: &str,
        stop: f64,
        target: f64,
        expiry: u64,
        path_status: &str,
        events: Vec<serde_json::Value>,
    ) -> (
        strategies::StructureAttribution,
        ScoutMarkoutRequest,
        serde_json::Value,
    ) {
        let (instance, mut markout) = rev_sfp_trial_fixture();
        let mut attribution: strategies::StructureAttribution =
            serde_json::from_value(instance["structure_attribution"].clone()).unwrap();
        let context = attribution.context.as_mut().unwrap();
        context.direction = Some(direction.to_owned());
        context.sweep_extreme = Some(stop);
        context.target_level = Some(target);
        context.expiry_at_ms = Some(expiry);
        markout.signal_timestamp_ms = 100;
        markout.evaluated_timestamp_ms = 200;
        let entry_price = if matches!(direction, "bullish" | "long") {
            serde_json::json!({
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "sourceEpoch":"market","sourceCursor":1,"sourceRecordId":"entry",
                "timestampMs":95,"bid":100.0,"ask":100.1
            })
        } else {
            serde_json::json!({
                "sourceSystem":"paper_exchange.market_mark_evidence",
                "sourceEpoch":"market","sourceCursor":1,"sourceRecordId":"entry",
                "timestampMs":95,"bid":99.9,"ask":100.0
            })
        };
        let exit_price = serde_json::json!({
            "sourceSystem":"paper_exchange.market_mark_evidence",
            "sourceEpoch":"market","sourceCursor":999,"sourceRecordId":"exit",
            "timestampMs":200,"bid":100.0,"ask":100.1
        });
        let mut source_events = vec![entry_price.clone()];
        source_events.extend(events);
        source_events.push(exit_price.clone());
        let event_ids = source_events
            .iter()
            .filter_map(|event| event["sourceRecordId"].as_str())
            .collect::<Vec<_>>();
        let event_ids_digest = format!(
            "sha256:{:x}",
            sha2::Sha256::digest(serde_json::to_vec(&event_ids).unwrap())
        );
        let event_count = source_events.len();
        let cursor_start = source_events
            .first()
            .and_then(|event| event["sourceCursor"].as_u64())
            .unwrap_or(1);
        let cursor_end = source_events
            .last()
            .and_then(|event| event["sourceCursor"].as_u64())
            .unwrap_or(cursor_start);
        let maximum_gap_ms = source_events
            .windows(2)
            .filter_map(|pair| {
                pair[0]["timestampMs"]
                    .as_u64()
                    .zip(pair[1]["timestampMs"].as_u64())
                    .map(|(previous, current)| current.saturating_sub(previous))
            })
            .max()
            .unwrap_or_default();
        let path = serde_json::json!({
            "schemaVersion":1,"status":path_status,
            "symbol":"BTC-USDT",
            "sourceSystem":"paper_exchange.market_mark_evidence",
            "entryQuote":entry_price,"exitQuote":exit_price,
            "coverage":{"freshnessMaxAgeMs":10,"eventCount":event_count,
                "maximumGapMs":maximum_gap_ms,"sampleIntervalMs":100,
                "sourceEpoch":"market","sourceCursorStart":cursor_start,
                "sourceCursorEnd":cursor_end,"sourceEventIdsSha256":event_ids_digest},
            "sourceEvents":source_events
        });
        (attribution, markout, path)
    }

    fn path_event(timestamp: u64, bid: f64, ask: f64, id: &str) -> serde_json::Value {
        serde_json::json!({
            "sourceSystem":"paper_exchange.market_mark_evidence",
            "sourceEpoch":"market","sourceCursor":timestamp,
            "sourceRecordId":id,"timestampMs":timestamp,"bid":bid,"ask":ask
        })
    }

    #[test]
    fn scout_instance_binds_modeled_capital_to_exact_configuration_hash() {
        let mut state = PersistedState::default();
        let expected_capital = state.scout_configuration.max_active_positions as f64
            * state.scout_configuration.max_sample_notional;
        let original = scout_portfolio_configuration_evidence(&state.scout_configuration);
        let mut instance = serde_json::json!({
            "decision_id":"portfolio-model-instance",
            "scout_notional_usd":100.0,
            "symbol":"BTC-USDT"
        });
        insert_scout_instance(&mut state, "portfolio-model-instance", instance.clone());
        instance = state.scout_instances["portfolio-model-instance"].clone();
        assert_eq!(instance["scout_portfolio_capital_usd"], expected_capital);
        assert_eq!(
            instance["scout_portfolio_config_hash"],
            original["configHash"]
        );
        assert_eq!(
            instance["scout_portfolio_configuration"]["status"],
            "complete"
        );
        assert_eq!(
            instance["scout_portfolio_capital_model"],
            "max_active_positions_x_max_sample_notional_usd_v1"
        );

        state.scout_configuration.max_active_positions += 1;
        let changed = scout_portfolio_configuration_evidence(&state.scout_configuration);
        assert_ne!(changed["configHash"], original["configHash"]);
    }

    #[tokio::test]
    async fn markout_observation_loads_and_updates_instance_after_restart() {
        let path = std::env::temp_dir().join(format!(
            "scout-markout-restart-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let mut persisted = PersistedState::default();
        persisted.scout_instances.insert(
            "decision-restart".into(),
            serde_json::json!({
                "decision_id":"decision-restart",
                "symbol":"BTC-USDT",
                "strategy":"live-trade-flow",
                "direction":"bullish",
                "signal_timestamp":100,
                "scout_sample_group_id":"restart-group"
            }),
        );
        persist_scout_state(&path, &persisted, &["scout_instances"]).unwrap();
        let restarted = load_scout_state(&path).unwrap();
        assert!(restarted.scout_instances.is_empty());
        let service = ServiceState {
            learning_rsocket_url: String::new(),
            insights_rsocket_url: String::new(),
            strategy_outcomes_by_profile: Arc::clone(&restarted.strategy_outcomes_by_profile),
            portfolio_instances_by_group: Arc::clone(&restarted.portfolio_instances_by_group),
            strategy_outcome_profile_index_ready: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            live_scout_maximum_duration_ms: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            live_profile_snapshot_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout_outcomes_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout: ScoutState {
                data: Arc::new(Mutex::new(restarted)),
                path: path.clone(),
                flush_lock: Arc::new(Mutex::new(())),
                flush_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            },
        };
        record_scout_markout_observation(
            &service,
            "decision-restart",
            serde_json::json!({"kind":"horizon","horizon_seconds":60,"scout_path_evidence":{"schema_version":1,"status":"complete","complete":true,"maximum_favorable_excursion_percent":0.4,"maximum_adverse_excursion_percent":-0.2,"observation_only":true}}),
        )
        .await
        .unwrap();
        let updated = load_scout_instance(&path, "decision-restart")
            .unwrap()
            .unwrap();
        assert_eq!(updated["scout_markout_observations"][0]["kind"], "horizon");
        assert_eq!(
            updated["scout_markout_observations"][0]["scout_path_evidence"]["schema_version"],
            1
        );
        assert_eq!(
            updated["scout_markout_observations"][0]["scout_path_evidence"]["maximum_favorable_excursion_percent"],
            0.4
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn parameter_variant_generation_skips_confidently_rejected_values() {
        let spec = ParameterSpec {
            key: "threshold".into(),
            label: "Threshold".into(),
            default: 0.5,
            min: 0.1,
            max: 0.9,
            step: 0.1,
            unit: "ratio".into(),
            learning_direction: 1.0,
        };
        let request = ParameterVariantsRequest {
            parameters: BTreeMap::from([("threshold".into(), 0.5)]),
            specs: vec![spec],
            day: 0,
            rejected_values: BTreeMap::from([("threshold".into(), vec![0.6])]),
        };
        let variants = build_parameter_variants(&request).unwrap();
        assert!(
            variants
                .iter()
                .all(|variant| { variant.changes.get("threshold") != Some(&0.6) })
        );
    }

    #[test]
    fn cooldown_variants_share_their_parent_entry_evidence() {
        let parent = BTreeMap::from([
            ("minimum_momentum_percent".into(), 0.04),
            ("post_stop_cooldown_minutes".into(), 2.0),
        ]);
        let cooldown_variant = BTreeMap::from([
            ("minimum_momentum_percent".into(), 0.04),
            ("post_stop_cooldown_minutes".into(), 4.0),
        ]);
        let entry_variant = BTreeMap::from([
            ("minimum_momentum_percent".into(), 0.06),
            ("post_stop_cooldown_minutes".into(), 4.0),
        ]);

        assert!(same_strategy_parameters(&parent, &cooldown_variant));
        assert!(!same_strategy_parameters(&parent, &entry_variant));
    }

    #[test]
    fn scouts_generate_bounded_early_exit_policy_probes() {
        let specs = [
            (
                "thesis_failure_loss_activation_percent",
                0.20,
                0.10,
                0.75,
                0.05,
            ),
            ("thesis_failure_confirmation_samples", 2.0, 1.0, 4.0, 1.0),
            (
                "thesis_failure_minimum_signal_strength",
                0.60,
                0.40,
                0.90,
                0.05,
            ),
        ]
        .into_iter()
        .map(|(key, default, min, max, step)| ParameterSpec {
            key: key.into(),
            label: key.into(),
            default,
            min,
            max,
            step,
            unit: "".into(),
            learning_direction: 0.0,
        })
        .collect::<Vec<_>>();
        let parameters = specs
            .iter()
            .map(|spec| (spec.key.clone(), spec.default))
            .collect();

        let variants = single_parameter_variants(&parameters, &specs, 0).unwrap();
        assert_eq!(variants.len(), 6);
        assert!(variants.iter().all(|changes| {
            changes.len() == 1 && changes.keys().all(|key| key.starts_with("thesis_failure_"))
        }));
    }

    #[test]
    fn markout_uses_the_scout_instance_stored_by_this_service() {
        let instance = compact_scout_instance(&serde_json::json!({
            "decision_id":"decision-1", "symbol":"BTC-USDT", "strategy":"live-momentum",
            "direction":"bullish", "signal_timestamp":10, "scout_notional_usd":100.0, "scout_learning_context":"scout:live:test",
            "source_insight_event_id":"insights-event:lineage-1",
            "source_learning_profile_id":"active-profile-7",
            "source_learning_profile_version":7,
            "structure_observation":{
                "schema_version":"structure_observation:v1",
                "catalogue_id":"REV-2BAR",
                "detector_id":"REV-2BAR:v1",
                "detector_version":"REV-2BAR:v1",
                "variant_id":"default",
                "parameters_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "opportunity_cluster_id":null,
                "observed_at_ms":100,
                "occurred_at_ms":80,
                "detected_at_ms":90,
                "confirmed_at_ms":95,
                "expiry_at_ms":200,
                "source_projection":{
                    "catalogue_id":"REV-2BAR",
                    "detector_id":"REV-2BAR:v1",
                    "detector_version":"REV-2BAR:v1",
                    "variant_id":"default",
                    "parameters_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "opportunity_cluster_id":null,
                    "observed_at_ms":100,
                    "occurred_at_ms":80,
                    "detected_at_ms":90,
                    "confirmed_at_ms":95,
                    "expiry_at_ms":200,
                    "opportunity_identity_version":0,
                    "availability":"available",
                    "market_stream_status":"continuous",
                    "result":"match"
                }
            },
            "structure_observation_disposition":"incomplete",
            "strategy_parameters":{
                "minimum_momentum_trend":0.006,
                "minimum_momentum_range":0.005,
                "minimum_momentum_volatile":0.004,
                "minimum_signal_strength":0.3
            },
            "scout_parameter_key":"minimum_momentum_trend",
            "scout_parameter_value":0.006,
            "scout_parameter_profile_symbol":"BTC-USDT",
            "scout_exit_scenario":"strategy",
            "scout_sample_group_id":"group-1",
            "strategy_parameter_specs":[{
                "key":"minimum_momentum_trend",
                "label":"Momentum threshold in trending markets",
                "default":0.005,
                "min":0.0,
                "max":0.02,
                "step":0.001,
                "unit":"percent",
                "learning_direction":-1.0
            }]
        }));
        let outcome = scout_outcome_from_markout(
            &instance,
            ScoutMarkoutRequest {
                decision_id: "decision-1".into(),
                symbol: "BTC-USDT".into(),
                signal_timestamp_ms: 10,
                evaluated_timestamp_ms: 20,
                taker_fee_rate: 0.001,
                long_net_percent: Some(0.25),
                short_net_percent: Some(-0.3),
                ..ScoutMarkoutRequest::default()
            },
        )
        .unwrap();
        assert_eq!(outcome.net_return_percent, 0.25);
        assert_eq!(outcome.simulated_net_pnl_usd, 0.25);
        assert_eq!(outcome.strategy, "live-momentum");
        assert_eq!(outcome.strategy_parameters["minimum_momentum_trend"], 0.006);
        assert_eq!(outcome.strategy_parameters["minimum_momentum_range"], 0.005);
        assert_eq!(
            outcome.scout_parameter_key.as_deref(),
            Some("minimum_momentum_trend")
        );
        assert_eq!(outcome.scout_parameter_value, Some(0.006));
        assert_eq!(
            outcome.scout_parameter_profile_symbol.as_deref(),
            Some("BTC-USDT")
        );
        assert_eq!(
            outcome.strategy_parameter_specs[0].key,
            "minimum_momentum_trend"
        );
        assert_eq!(
            outcome.source_insight_event_id.as_deref(),
            Some("insights-event:lineage-1")
        );
        assert_eq!(
            outcome.structure_observation.as_ref().unwrap()["source_projection"]["detector_id"],
            "REV-2BAR:v1"
        );
        assert_eq!(
            outcome.structure_observation_disposition.as_deref(),
            Some("incomplete")
        );
        assert_eq!(
            outcome.source_profile_id.as_deref(),
            Some("active-profile-7")
        );
        assert_eq!(outcome.source_profile_version, Some(7));
        assert!(
            scout_outcome_from_markout(
                &instance,
                ScoutMarkoutRequest {
                    decision_id: "other".into(),
                    symbol: "ETH-USDT".into(),
                    signal_timestamp_ms: 10,
                    evaluated_timestamp_ms: 20,
                    taker_fee_rate: 0.001,
                    long_net_percent: Some(0.25),
                    short_net_percent: None,
                    ..ScoutMarkoutRequest::default()
                }
            )
            .is_none()
        );
    }

    #[test]
    fn versioned_path_markout_preserves_coverage_and_legacy_unknown() {
        let request: ScoutMarkoutRequest = serde_json::from_value(serde_json::json!({
            "decision_id":"path-v1","symbol":"BTC-USDT","signal_timestamp_ms":1_000,
            "evaluated_timestamp_ms":61_000,"taker_fee_rate":0.001,"observation_only":true,
            "horizon_seconds":60,"long_net_percent":0.2,"short_net_percent":-0.3,
            "scout_path_evidence":{"schema_version":1,"status":"incomplete","complete":false,
                "source":"per_symbol_book_event","observation_only":true,"direction":"bullish",
                "executable_side":"sell_bid_for_long","sample_count":4,"maximum_gap_ms":8_000,
                "source_timestamps_monotonic":true,"maximum_favorable_excursion_percent":0.4,
                "maximum_adverse_excursion_percent":-0.2,"completeness_reason":"maximum_gap_exceeded"}
        })).unwrap();
        let stored = persisted_scout_path_evidence(request.scout_path_evidence.as_ref());
        assert_eq!(stored["status"], "incomplete");
        assert_eq!(stored["maximum_gap_ms"], 8_000);
        let instance = serde_json::json!({"decision_id":"path-v1","symbol":"BTC-USDT","direction":"bullish","signal_timestamp":1_000});
        let observation = scout_markout_observation(&instance, &request).unwrap();
        assert_eq!(observation["scout_path_evidence"]["maximum_gap_ms"], 8_000);
        let unknown = persisted_scout_path_evidence(None);
        assert_eq!(unknown["status"], "unknown");
        assert_eq!(
            unknown["maximum_favorable_excursion_percent"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn horizon_markout_requires_a_completed_supported_window() {
        let instance = serde_json::json!({
            "decision_id":"decision-horizon",
            "symbol":"BTC-USDT",
            "direction":"bullish",
            "signal_timestamp":10
        });
        let request = || ScoutMarkoutRequest {
            decision_id: "decision-horizon".into(),
            symbol: "BTC-USDT".into(),
            signal_timestamp_ms: 10,
            evaluated_timestamp_ms: 60_010,
            taker_fee_rate: 0.001,
            observation_only: true,
            horizon_seconds: 60,
            long_net_percent: Some(0.2),
            short_net_percent: Some(-0.3),
            reference_entry_price: Some(100.0),
            reference_exit_price: Some(100.3),
            long_gross_percent: Some(0.3),
            short_gross_percent: Some(-0.3),
            ..ScoutMarkoutRequest::default()
        };
        let observation = scout_markout_observation(&instance, &request()).unwrap();
        assert_eq!(observation["kind"], "horizon");
        assert_eq!(observation["horizon_seconds"], 60);
        assert_eq!(observation["long_net_percent"], 0.2);
        let evaluated_at_ms = scout_now_ms();
        let signal_at_ms = evaluated_at_ms.saturating_sub(60_000);
        let completed_instance = serde_json::json!({
            "decision_id":"decision-horizon",
            "source_insight_event_id":"insights-event:horizon-source",
            "source_learning_profile_id":"active-profile-17",
            "source_learning_profile_version":17,
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "direction":"bullish",
            "signal_timestamp":signal_at_ms,
            "scout_notional_usd":100.0,
            "scout_learning_context":"scout:live:momentum",
            "scout_exit_scenario":"strategy",
            "scout_sample_group_id":"group-1",
            "scout_net_return_percent":1.5
        });
        let mut learning_request = request();
        learning_request.signal_timestamp_ms = signal_at_ms;
        learning_request.evaluated_timestamp_ms = evaluated_at_ms;
        let horizon_outcome =
            scout_outcome_from_markout(&completed_instance, learning_request).unwrap();
        assert_eq!(horizon_outcome.net_return_percent, 0.2);
        assert_eq!(
            horizon_outcome.source_insight_event_id.as_deref(),
            Some("insights-event:horizon-source")
        );
        assert_eq!(horizon_outcome.exit_scenario, "horizon-60");
        assert_eq!(
            horizon_outcome.source_profile_id.as_deref(),
            Some("active-profile-17")
        );
        assert_eq!(horizon_outcome.source_profile_version, Some(17));
        assert_eq!(horizon_outcome.horizon_seconds, Some(60));
        assert!(horizon_outcome.sample_group_id.is_empty());
        assert!(validate_scout_outcome(&horizon_outcome).is_ok());
        assert!(
            scout_markout_observation(
                &instance,
                &ScoutMarkoutRequest {
                    evaluated_timestamp_ms: 60_009,
                    ..request()
                }
            )
            .is_none()
        );
    }

    #[test]
    fn strategy_markout_uses_the_replayed_early_exit_return_when_triggered() {
        let mut instance = serde_json::json!({
            "decision_id":"decision-early", "symbol":"BTC-USDT", "strategy":"live-momentum",
            "direction":"bullish", "signal_timestamp":10, "scout_notional_usd":100.0,
            "scout_learning_context":"scout:live:momentum", "strategy_parameters":{},
            "scout_exit_scenario":"strategy", "scout_thesis_failure_exit_net_return_percent":-0.35
        });
        let request = || ScoutMarkoutRequest {
            decision_id: "decision-early".into(),
            symbol: "BTC-USDT".into(),
            signal_timestamp_ms: 10,
            evaluated_timestamp_ms: 500,
            taker_fee_rate: 0.001,
            long_net_percent: Some(-1.0),
            short_net_percent: None,
            ..ScoutMarkoutRequest::default()
        };

        let outcome = scout_outcome_from_markout(&instance, request()).unwrap();
        assert_eq!(outcome.net_return_percent, -0.35);
        assert_eq!(outcome.simulated_net_pnl_usd, -0.35);

        instance["scout_exit_scenario"] = serde_json::json!("stop");
        assert_eq!(
            scout_outcome_from_markout(&instance, request())
                .unwrap()
                .net_return_percent,
            -1.0
        );
    }

    #[test]
    fn one_baseline_markout_fans_out_to_each_variant_comparison() {
        let instance = serde_json::json!({
            "decision_id":"baseline-1", "symbol":"BTC-USDT", "strategy":"test-strategy",
            "direction":"bullish", "signal_timestamp":10, "scout_notional_usd":100.0,
            "scout_learning_context":"scout:daily:test", "strategy_parameters":{"threshold":0.5},
            "scout_exit_scenario":"strategy", "scout_comparison_role":"baseline",
            "scout_comparison_ids":["pair-a", "pair-b", "pair-c"]
        });
        let outcome = scout_outcome_from_markout(
            &instance,
            ScoutMarkoutRequest {
                decision_id: "baseline-1".into(),
                symbol: "BTC-USDT".into(),
                signal_timestamp_ms: 10,
                evaluated_timestamp_ms: 20,
                taker_fee_rate: 0.001,
                long_net_percent: Some(0.25),
                short_net_percent: None,
                ..ScoutMarkoutRequest::default()
            },
        )
        .unwrap();
        assert_eq!(
            outcome_comparison_ids(&outcome),
            ["pair-a", "pair-b", "pair-c"]
        );
    }

    #[test]
    fn persisted_structure_attribution_reaches_markout_with_missing_parameters_incomplete() {
        let instance = serde_json::json!({
            "decision_id":"structure-1",
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "direction":"bullish",
            "signal_timestamp":100,
            "scout_notional_usd":100.0,
            "scout_learning_context":"scout:live-momentum:BTC-USDT:bullish:scenario",
            "strategy_parameters":{"minimum_momentum":0.5},
            "source_learning_profile_id":"profile-btc-v4",
            "source_learning_profile_version":4,
            "structure_attribution":{
                "schema_version":"structure_attribution:v1",
                "catalogue_id":"REV-SFP",
                "detector_id":"sfp",
                "detector_version":"v1",
                "variant_id":"reclaim-close",
                "parameters_sha256":format!("sha256:{}", "a".repeat(64)),
                "opportunity_cluster_id":"cluster-1",
                "arm_role":"context"
            }
        });
        let outcome = scout_outcome_from_markout(
            &instance,
            ScoutMarkoutRequest {
                decision_id: "structure-1".into(),
                symbol: "BTC-USDT".into(),
                signal_timestamp_ms: 100,
                evaluated_timestamp_ms: 200,
                taker_fee_rate: 0.001,
                long_net_percent: Some(0.25),
                ..ScoutMarkoutRequest::default()
            },
        )
        .unwrap();
        assert_eq!(
            outcome.structure_attribution.as_ref().unwrap().catalogue_id,
            "REV-SFP"
        );
        assert_eq!(
            outcome.structure_evidence_disposition.as_deref(),
            Some("incomplete")
        );

        let comparison_outcome = |arm_role: &str| {
            let mut comparison_instance = instance.clone();
            comparison_instance["scout_comparison_role"] = serde_json::json!(arm_role);
            scout_outcome_from_markout(
                &comparison_instance,
                ScoutMarkoutRequest {
                    decision_id: "structure-1".into(),
                    symbol: "BTC-USDT".into(),
                    signal_timestamp_ms: 100,
                    evaluated_timestamp_ms: 200,
                    taker_fee_rate: 0.001,
                    long_net_percent: Some(0.25),
                    ..ScoutMarkoutRequest::default()
                },
            )
            .unwrap()
        };
        assert_eq!(
            comparison_outcome("baseline")
                .structure_attribution
                .unwrap()
                .arm_role,
            "baseline"
        );
        assert_eq!(
            comparison_outcome("variant")
                .structure_attribution
                .unwrap()
                .arm_role,
            "context"
        );
    }

    #[test]
    fn rev_sfp_outcome_stays_incomplete_without_complete_executable_path_and_geometry() {
        let parameters = std::collections::BTreeMap::from([("penetration_atr".into(), 0.2)]);
        let attribution = strategies::StructureAttribution {
            schema_version: strategies::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "sfp".into(),
            detector_version: "v1".into(),
            variant_id: "reclaim-close".into(),
            parameters_sha256: strategies::StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "cluster-1".into(),
            arm_role: "context".into(),
            context: Some(strategies::StructureAttributionContext {
                direction: Some("bullish".into()),
                level: Some(100.0),
                target_level: Some(105.0),
                sweep_extreme: Some(99.0),
                atr_at_sweep: Some(2.0),
                atr_at_structure: None,
                penetration_atr: Some(0.2),
                retest_tolerance_atr: None,
                occurred_at_ms: Some(10),
                detected_at_ms: Some(11),
                confirmed_at_ms: Some(12),
                expiry_at_ms: Some(100),
                confirmation_bars: Some(1),
                ..Default::default()
            }),
        };
        let markout = ScoutMarkoutRequest {
            signal_timestamp_ms: 20,
            taker_fee_rate: 0.001,
            reference_entry_price: Some(100.0),
            reference_exit_price: Some(101.0),
            scout_path_evidence: Some(serde_json::json!({
                "schema_version":1,"status":"incomplete","complete":false,
                "source":"per_symbol_book_event","direction":"bullish",
                "executable_side":"sell_bid_for_long","sample_count":4,
                "source_timestamps_monotonic":true
            })),
            ..ScoutMarkoutRequest::default()
        };
        assert_eq!(
            structure_outcome_disposition(&attribution, &markout, "bullish", None),
            "incomplete"
        );

        let mut complete_markout = markout.clone();
        complete_markout.entry_bid = Some(99.9);
        complete_markout.entry_ask = Some(100.1);
        complete_markout.exit_bid = Some(100.9);
        complete_markout.exit_ask = Some(101.1);
        complete_markout.scout_path_evidence = Some(serde_json::json!({
            "schema_version":1,"status":"complete","complete":true,
            "source":"per_symbol_book_event","direction":"bullish",
            "executable_side":"sell_bid_for_long","sample_count":4,
            "source_timestamps_monotonic":true
        }));
        assert_eq!(
            structure_outcome_disposition(&attribution, &complete_markout, "bullish", None),
            "untested"
        );

        let stale = strategies::StructureAttribution {
            context: Some(strategies::StructureAttributionContext {
                expiry_at_ms: Some(19),
                ..attribution.context.clone().unwrap()
            }),
            ..attribution
        };
        assert_eq!(
            structure_outcome_disposition(&stale, &markout, "bullish", None),
            "stale"
        );
    }

    #[test]
    fn rev_sfp_cost_lineage_requires_source_quotes_fx_and_fee_schedules() {
        let observation = complete_structure_cost_observation();
        let markout = ScoutMarkoutRequest {
            symbol: "BTC-USDT".into(),
            signal_timestamp_ms: 100,
            evaluated_timestamp_ms: 200,
            ..ScoutMarkoutRequest::default()
        };
        assert!(scout_structure_cost_lineage_complete(
            &observation,
            &markout
        ));

        let mut missing_fx = observation.clone();
        missing_fx["quoteFxPath"]["status"] = serde_json::json!("partial");
        assert!(!scout_structure_cost_lineage_complete(
            &missing_fx,
            &markout
        ));
        let mut missing_fees = observation;
        missing_fees["modeledExecutionCostEvidence"]["status"] = serde_json::json!("partial");
        assert!(!scout_structure_cost_lineage_complete(
            &missing_fees,
            &markout
        ));
    }

    fn rev_sfp_trial_fixture() -> (serde_json::Value, ScoutMarkoutRequest) {
        let parameters = BTreeMap::from([("penetration_atr".into(), 0.2)]);
        let attribution = strategies::StructureAttribution {
            schema_version: strategies::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "REV-SFP:v1".into(),
            detector_version: "REV-SFP:v1".into(),
            variant_id: "reclaim-close".into(),
            parameters_sha256: strategies::StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "cluster-exact-1".into(),
            arm_role: "context".into(),
            context: Some(strategies::StructureAttributionContext {
                timeframe: Some("1m".into()),
                direction: Some("bullish".into()),
                market_regime: Some("range".into()),
                horizon_seconds: Some(60),
                level: Some(100.0),
                target_level: Some(105.0),
                sweep_extreme: Some(99.0),
                atr_at_sweep: Some(2.0),
                atr_at_structure: None,
                penetration_atr: Some(0.2),
                retest_tolerance_atr: None,
                occurred_at_ms: Some(10),
                detected_at_ms: Some(11),
                confirmed_at_ms: Some(12),
                expiry_at_ms: Some(100),
                confirmation_bars: Some(1),
                attempt_number: None,
                trend_swing_occurrence_at_ms: None,
                trend_swing_confirmation_at_ms: None,
                countertrend_close_at_ms: None,
                scout_arm_evidence: None,
                structure_geometry: None,
                structure_pattern_geometry: None,
                cup_geometry: None,
            }),
        };
        let instance = serde_json::json!({
            "decision_id":"decision-rev-sfp",
            "source_insight_event_id":"insights-event:rev-sfp-1",
            "source_learning_profile_id":"profile-btc-live-v4",
            "source_learning_profile_version":4,
            "structure_attribution":attribution
        });
        let markout = ScoutMarkoutRequest {
            decision_id: "decision-rev-sfp".into(),
            symbol: "BTC-USDT".into(),
            signal_timestamp_ms: 100,
            evaluated_timestamp_ms: 200,
            ..ScoutMarkoutRequest::default()
        };
        (instance, markout)
    }

    fn rev_sfp_execution_assignment_fixture() -> serde_json::Value {
        let (instance, _) = rev_sfp_trial_fixture();
        let mut attribution = instance["structure_attribution"].clone();
        // Keep the target inside this strategy's bounded 0.2–3.0% target
        // contract so the production assignment builder emits executable
        // candidates in this deterministic plumbing fixture.
        attribution["context"]["target_level"] = serde_json::json!(102.0);
        let signal = serde_json::json!({
            "symbol":"BTC-USDT",
            "direction":"bullish",
            "timestamp":50,
            "strategy_candidate":true,
            "strategy":"live-momentum",
            "strategy_decision":{
                "structure_attribution":attribution,
                "learning_profile_id":"profile-btc-live-v4",
                "learning_profile_version":4
            }
        });
        let mut audit = serde_json::from_value::<strategies::Signal>(signal)
            .map(|signal| serde_json::to_value(signal).unwrap())
            .unwrap();
        audit["source_insight_event_id"] = serde_json::json!("insights-event:rev-sfp-1");
        audit["source_learning_profile_id"] = serde_json::json!("profile-btc-live-v4");
        audit["source_learning_profile_version"] = serde_json::json!(4);
        audit["scout_entry_ask"] = serde_json::json!(100.0);
        audit["scout_notional_usd"] = serde_json::json!(100.0);
        audit["stop_loss_percent"] = serde_json::json!(2.0);
        audit
    }

    #[test]
    fn rev_sfp_execution_family_pairs_bounded_actions_under_one_family_cap() {
        let audit = rev_sfp_execution_assignment_fixture();
        let assignments = rev_sfp_execution_assignments(&audit, 50);
        assert_eq!(assignments.len(), 9);
        let family_ids = assignments
            .iter()
            .map(|assignment| assignment["familyId"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(family_ids.len(), 1);
        let arm_ids = assignments
            .iter()
            .map(|assignment| assignment["armId"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(arm_ids.len(), assignments.len());
        let candidate_buffers = assignments
            .iter()
            .filter(|assignment| assignment["armRole"] == "candidate")
            .map(|assignment| {
                assert_eq!(assignment["action"]["kind"], "structural");
                assert_eq!(
                    assignment["action"]["policy"]["entry_timing"],
                    "confirmation_close"
                );
                assert_eq!(
                    assignment["action"]["policy"]["target_anchor"],
                    "confirmed_opposing_swing"
                );
                assert_eq!(
                    assignment["action"]["policy"]["trailing_activation_percent"],
                    serde_json::Value::Null
                );
                assignment["action"]["stop_buffer_atr"].as_f64().unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(candidate_buffers, vec![0.05, 0.10]);
        let order_arms = assignments
            .iter()
            .filter(|assignment| {
                matches!(
                    assignment["armRole"].as_str(),
                    Some("baseline" | "candidate")
                )
            })
            .collect::<Vec<_>>();
        let reserved_notional_cap = order_arms
            .iter()
            .map(|assignment| assignment["armNotionalCapUsd"].as_f64().unwrap())
            .sum::<f64>();
        let reserved_risk_cap = order_arms
            .iter()
            .map(|assignment| assignment["armStopRiskCapUsd"].as_f64().unwrap())
            .sum::<f64>();
        assert!((reserved_notional_cap - 100.0).abs() < 1e-9);
        let family_risk_budget = order_arms[0]["pairStopRiskBudgetUsd"].as_f64().unwrap();
        assert!((reserved_risk_cap - family_risk_budget).abs() < 1e-9);
        let untested = assignments
            .iter()
            .filter(|assignment| assignment["armRole"] == "untested")
            .collect::<Vec<_>>();
        assert_eq!(untested.len(), 3);
        assert!(untested.iter().all(|assignment| {
            assignment["action"]["kind"] == "unsupported"
                && assignment["action"]["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.ends_with("_unsupported"))
        }));
        assert_eq!(
            assignments
                .iter()
                .filter(|assignment| assignment["armRole"] == "abstention")
                .count(),
            2
        );
        let pair_ids = assignments
            .iter()
            .filter(|assignment| {
                matches!(
                    assignment["armRole"].as_str(),
                    Some("baseline" | "candidate")
                )
            })
            .map(|assignment| assignment["comparisonId"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(pair_ids.len(), 2);
        for pair_id in pair_ids {
            let pair = assignments
                .iter()
                .filter(|assignment| assignment["comparisonId"] == pair_id)
                .collect::<Vec<_>>();
            assert_eq!(
                pair.len(),
                3,
                "comparison {pair_id} is missing baseline/candidate/abstention"
            );
            assert_eq!(
                pair[0]["sourceInsightEventId"],
                pair[1]["sourceInsightEventId"]
            );
            assert_eq!(
                pair[0]["opportunityClusterId"],
                pair[1]["opportunityClusterId"]
            );
            assert_eq!(pair[0]["profileId"], pair[1]["profileId"]);
            assert_eq!(pair[0]["decisionTimeMs"], pair[1]["decisionTimeMs"]);
            assert_eq!(
                pair[0]["pairStopRiskBudgetUsd"],
                pair[1]["pairStopRiskBudgetUsd"]
            );
            assert_eq!(pair[0]["action"]["kind"], "baseline");
            assert_eq!(pair[0]["pairedActionSha256"], pair[1]["pairedActionSha256"]);
            assert_eq!(pair[0]["pairedActionSha256"], pair[2]["pairedActionSha256"]);
            assert_eq!(pair[2]["armRole"], "abstention");
            assert_eq!(pair[2]["action"]["kind"], "abstention");
            assert_eq!(pair[0]["comparisonId"], pair[2]["comparisonId"]);
            assert_ne!(pair[0]["armId"], pair[2]["armId"]);
        }
        let first_candidate = assignments
            .iter()
            .find(|assignment| {
                assignment["armRole"] == "candidate"
                    && assignment["action"]["stop_buffer_atr"] == 0.05
            })
            .unwrap();
        let mut later_opportunity = audit.clone();
        later_opportunity["source_insight_event_id"] =
            serde_json::json!("insights-event:rev-sfp-2");
        let later_assignments = rev_sfp_execution_assignments(&later_opportunity, 51);
        let later_candidate = later_assignments
            .iter()
            .find(|assignment| {
                assignment["armRole"] == "candidate"
                    && assignment["action"]["stop_buffer_atr"] == 0.05
            })
            .unwrap();
        assert_ne!(first_candidate["familyId"], later_candidate["familyId"]);
        assert_eq!(
            first_candidate["action"]["action_sha256"],
            later_candidate["action"]["action_sha256"]
        );
    }

    #[test]
    fn rev_sfp_arm_request_is_exact_and_keeps_structural_candidate_untested() {
        let (instance, markout) = rev_sfp_trial_fixture();
        let observation = complete_structure_cost_observation();
        let request = rev_sfp_alternative_arm_request(&instance, &markout, &observation).unwrap();
        assert_eq!(request.schema_version, 1);
        assert_eq!(
            request.status, "untested",
            "blockers={:?}",
            request.blockers
        );
        assert_eq!(
            request.source_insight_event_id.as_deref(),
            Some("insights-event:rev-sfp-1")
        );
        assert_eq!(request.opportunity_cluster_id, "cluster-exact-1");
        assert_eq!(request.profile_id.as_deref(), Some("profile-btc-live-v4"));
        assert_eq!(request.profile_version, Some(4));
        assert_eq!(request.attribution.detector_id, "REV-SFP:v1");
        assert_eq!(request.attribution.variant_id, "reclaim-close");
        assert_eq!(request.baseline_arm.arm_role, "baseline");
        assert_eq!(request.baseline_arm.status, "preserved");
        assert_eq!(request.candidate_arm.arm_role, "context");
        assert_eq!(request.candidate_arm.status, "untested");
        assert_ne!(
            request.baseline_arm.path_lineage_id,
            request.candidate_arm.path_lineage_id
        );
        assert_eq!(
            request.baseline_arm.source_quote_path_digest,
            request.candidate_arm.source_quote_path_digest
        );
        assert_eq!(
            request.baseline_arm.quote_fx_path_digest,
            request.candidate_arm.quote_fx_path_digest
        );
        assert_eq!(
            request.baseline_arm.modeled_cost_status,
            "fee_schedule_lineage_complete"
        );
        assert_eq!(
            request.candidate_arm.modeled_cost_status,
            "per_arm_exit_fee_schedule_unavailable"
        );
        assert_eq!(
            request.candidate_arm.stop_anchor.as_deref(),
            Some("sweep_extreme")
        );
        assert!(
            request
                .candidate_arm
                .stop_price
                .is_some_and(|price| (price - 98.9).abs() < 1e-9)
        );
        assert_eq!(request.candidate_arm.stop_buffer_atr, Some(0.05));
        assert_eq!(
            request.candidate_arm.target_anchor.as_deref(),
            Some("confirmed_opposing_swing")
        );
        assert_eq!(request.candidate_arm.target_price, Some(105.0));
        let projected_path = request.candidate_arm.counterfactual_path.as_ref().unwrap();
        assert_eq!(
            projected_path.status, "no_trigger",
            "reason={:?}",
            projected_path.reason
        );
        assert_eq!(projected_path.fallback, "unchanged_baseline");
        let arm_evidence = request
            .attribution
            .context
            .as_ref()
            .unwrap()
            .scout_arm_evidence
            .as_ref()
            .unwrap();
        assert!(
            arm_evidence.is_valid(),
            "invalid arm evidence: {arm_evidence:#?}"
        );
        assert_eq!(arm_evidence.status, "untested");
        assert_eq!(arm_evidence.stop_buffer_atr, Some(0.05));
        assert_eq!(
            arm_evidence
                .counterfactual_path
                .as_ref()
                .map(|path| path.status.as_str()),
            Some("no_trigger")
        );
        let mut fabricated_trigger = arm_evidence.clone();
        fabricated_trigger
            .counterfactual_path
            .as_mut()
            .unwrap()
            .status = "triggered".to_owned();
        assert!(!fabricated_trigger.is_valid());
        assert!(
            request
                .blockers
                .contains(&"alternative_exit_fee_schedule_unavailable".into())
        );
        assert!(
            request
                .blockers
                .contains(&"market_depth_and_fill_evidence_unavailable".into())
        );
        let mut short_instance = instance.clone();
        short_instance["structure_attribution"]["context"]["direction"] =
            serde_json::json!("bearish");
        short_instance["structure_attribution"]["context"]["sweep_extreme"] =
            serde_json::json!(101.0);
        short_instance["structure_attribution"]["context"]["target_level"] =
            serde_json::json!(95.0);
        let short_request =
            rev_sfp_alternative_arm_request(&short_instance, &markout, &observation).unwrap();
        assert!(
            short_request
                .candidate_arm
                .stop_price
                .is_some_and(|price| (price - 101.1).abs() < 1e-9)
        );
        assert!(short_request.candidate_arm.stop_buffer_atr == Some(0.05));
        let encoded = serde_json::to_value(&request).unwrap();
        assert!(encoded.get("net_return_percent").is_none());
        assert!(encoded["candidate_arm"].get("fill_price").is_none());
        assert_eq!(
            serde_json::from_value::<RevSfpAlternativeArmRequest>(encoded).unwrap(),
            request
        );
    }

    #[test]
    fn rev_sfp_arm_evidence_is_attached_to_learning_scout_outcome() {
        let (instance, mut markout) = rev_sfp_trial_fixture();
        let request = rev_sfp_alternative_arm_request(
            &instance,
            &markout,
            &complete_structure_cost_observation(),
        )
        .unwrap();
        let mut outcome_instance = serde_json::json!({
            "decision_id":"decision-rev-sfp",
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "direction":"bullish",
            "signal_timestamp":100,
            "scout_notional_usd":100.0,
            "scout_learning_context":"scout:live-momentum:BTC-USDT:bullish:rev-sfp",
            "scout_exit_scenario":"strategy",
            "scout_comparison_role":"variant"
        });
        outcome_instance["structure_attribution"] =
            serde_json::to_value(&request.attribution).unwrap();
        markout.long_net_percent = Some(0.2);
        let mut outcome = scout_outcome_from_markout(&outcome_instance, markout).unwrap();
        attach_rev_sfp_arm_attribution(&mut outcome, Some(request.attribution));
        let learning_event = serde_json::to_value(outcome).unwrap();
        assert_eq!(
            learning_event["structure_attribution"]["arm_role"],
            "context"
        );
        assert_eq!(
            learning_event["structure_attribution"]["context"]["scout_arm_evidence"]["status"],
            "untested"
        );
        assert_eq!(
            learning_event["structure_attribution"]["context"]["scout_arm_evidence"]["stop_buffer_atr"],
            0.05
        );
        assert_eq!(
            learning_event["structure_attribution"]["context"]["scout_arm_evidence"]["modeled_cost_status"],
            "per_arm_exit_fee_schedule_unavailable"
        );
    }

    #[test]
    fn rev_sfp_arm_request_keeps_missing_costs_incomplete_and_expired_geometry_stale() {
        let (instance, markout) = rev_sfp_trial_fixture();
        let no_costs = serde_json::json!({
            "sourceQuotePath":{"schemaVersion":1,"status":"unavailable"},
            "quoteFxPath":{"schemaVersion":1,"status":"unavailable"},
            "modeledExecutionCostEvidence":{"schemaVersion":1,"status":"partial"}
        });
        let incomplete = rev_sfp_alternative_arm_request(&instance, &markout, &no_costs).unwrap();
        assert_eq!(incomplete.status, "incomplete");
        assert_eq!(incomplete.baseline_arm.status, "preserved");
        assert_eq!(incomplete.candidate_arm.target_price, Some(105.0));

        let mut stale_instance = instance;
        stale_instance["structure_attribution"]["context"]["expiry_at_ms"] = serde_json::json!(19);
        let stale = rev_sfp_alternative_arm_request(
            &stale_instance,
            &markout,
            &complete_structure_cost_observation(),
        )
        .unwrap();
        assert_eq!(stale.status, "stale");
        assert_eq!(stale.baseline_arm.status, "preserved");
    }

    #[tokio::test]
    async fn rev_sfp_arm_observation_survives_scout_state_restart() {
        let path = std::env::temp_dir().join(format!(
            "scout-rev-sfp-arm-restart-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let (instance, markout) = rev_sfp_trial_fixture();
        let incomplete_request = rev_sfp_alternative_arm_request(
            &instance,
            &markout,
            &serde_json::json!({
                "sourceQuotePath":{"schemaVersion":1,"status":"unavailable"},
                "quoteFxPath":{"schemaVersion":1,"status":"unavailable"},
                "modeledExecutionCostEvidence":{"schemaVersion":1,"status":"partial"}
            }),
        )
        .unwrap();
        let request = rev_sfp_alternative_arm_request(
            &instance,
            &markout,
            &complete_structure_cost_observation(),
        )
        .unwrap();
        let mut initial = PersistedState::default();
        insert_scout_instance(&mut initial, "decision-rev-sfp", instance.clone());
        persist_scout_state(&path, &initial, &["scout_instances@decision-rev-sfp"]).unwrap();
        let first = super::strategy_walk_forward_tests::test_service(
            &path,
            load_scout_state(&path).unwrap(),
        );
        record_scout_markout_observation(
            &first,
            "decision-rev-sfp",
            serde_json::json!({
                "kind":"strategy_exit",
                "revSfpAlternativeArmRequest":incomplete_request
            }),
        )
        .await
        .unwrap();
        record_scout_markout_observation(
            &first,
            "decision-rev-sfp",
            serde_json::json!({
                "kind":"strategy_exit",
                "revSfpAlternativeArmRequest":request
            }),
        )
        .await
        .unwrap();
        let retry_incomplete = rev_sfp_alternative_arm_request(
            &instance,
            &markout,
            &serde_json::json!({
                "sourceQuotePath":{"schemaVersion":1,"status":"unavailable"},
                "quoteFxPath":{"schemaVersion":1,"status":"unavailable"},
                "modeledExecutionCostEvidence":{"schemaVersion":1,"status":"partial"}
            }),
        )
        .unwrap();
        record_scout_markout_observation(
            &first,
            "decision-rev-sfp",
            serde_json::json!({
                "kind":"strategy_exit",
                "revSfpAlternativeArmRequest":retry_incomplete
            }),
        )
        .await
        .unwrap();
        drop(first);

        let mut restarted = load_scout_state(&path).unwrap();
        let restored = ensure_scout_instance_loaded(&mut restarted, &path, "decision-rev-sfp")
            .unwrap()
            .unwrap();
        assert_eq!(
            restored["scout_markout_observations"][0]["revSfpAlternativeArmRequest"]["status"],
            "untested"
        );
        assert_eq!(
            restored["scout_markout_observations"][0]["revSfpAlternativeArmRequest"]["opportunity_cluster_id"],
            "cluster-exact-1"
        );
        assert_eq!(
            restored["scout_markout_observations"][0]["revSfpAlternativeArmRequest"]["candidate_arm"]
                ["counterfactual_path"]["status"],
            "no_trigger"
        );
        drop(restarted);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn rev_sfp_counterfactual_projection_uses_long_bid_and_short_ask_in_event_order() {
        let long_events = vec![
            path_event(96, 98.0, 98.1, "pre-decision-stop"),
            path_event(110, 100.5, 100.6, "long-before-target"),
            path_event(120, 105.2, 105.3, "long-target"),
            path_event(130, 98.0, 98.1, "long-later-stop"),
        ];
        let (long_attribution, long_markout, long_path) =
            counterfactual_path_fixture("bullish", 99.0, 105.0, 300, "complete", long_events);
        let long = project_rev_sfp_counterfactual_path(
            &long_attribution,
            &long_markout,
            &long_path,
            Some(98.9),
        );
        assert_eq!(long.status, "triggered", "reason={:?}", long.reason);
        assert_eq!(long.trigger_kind.as_deref(), Some("target"));
        assert_eq!(long.executable_side.as_deref(), Some("sell_bid_for_long"));
        assert_eq!(long.trigger_timestamp_ms, Some(120));
        assert_eq!(long.trigger_quote_price, Some(105.2));
        assert_eq!(long.source_record_id.as_deref(), Some("long-target"));

        let (long_stop_attribution, long_stop_markout, long_stop_path) =
            counterfactual_path_fixture(
                "bullish",
                99.0,
                105.0,
                300,
                "complete",
                vec![path_event(110, 98.8, 98.9, "long-stop")],
            );
        let long_stop = project_rev_sfp_counterfactual_path(
            &long_stop_attribution,
            &long_stop_markout,
            &long_stop_path,
            Some(98.9),
        );
        assert_eq!(long_stop.trigger_kind.as_deref(), Some("stop"));
        assert_eq!(
            long_stop.executable_side.as_deref(),
            Some("sell_bid_for_long")
        );
        assert_eq!(long_stop.trigger_timestamp_ms, Some(110));

        let short_events = vec![
            path_event(96, 101.9, 102.0, "pre-decision-stop"),
            path_event(110, 100.9, 101.2, "short-stop"),
            path_event(120, 94.8, 95.0, "short-later-target"),
        ];
        let (short_attribution, short_markout, short_path) =
            counterfactual_path_fixture("bearish", 101.0, 95.0, 300, "complete", short_events);
        let short = project_rev_sfp_counterfactual_path(
            &short_attribution,
            &short_markout,
            &short_path,
            Some(101.1),
        );
        assert_eq!(short.status, "triggered");
        assert_eq!(short.trigger_kind.as_deref(), Some("stop"));
        assert_eq!(short.executable_side.as_deref(), Some("buy_ask_for_short"));
        assert_eq!(short.trigger_timestamp_ms, Some(110));
        assert_eq!(short.trigger_quote_price, Some(101.2));
        assert_eq!(short.source_record_id.as_deref(), Some("short-stop"));
        assert_eq!(short.fallback, "unchanged_baseline");

        let (short_target_attribution, short_target_markout, short_target_path) =
            counterfactual_path_fixture(
                "bearish",
                101.0,
                95.0,
                300,
                "complete",
                vec![path_event(110, 94.9, 95.0, "short-target")],
            );
        let short_target = project_rev_sfp_counterfactual_path(
            &short_target_attribution,
            &short_target_markout,
            &short_target_path,
            Some(101.1),
        );
        assert_eq!(short_target.trigger_kind.as_deref(), Some("target"));
        assert_eq!(
            short_target.executable_side.as_deref(),
            Some("buy_ask_for_short")
        );
        assert_eq!(short_target.trigger_timestamp_ms, Some(110));
    }

    #[test]
    fn rev_sfp_counterfactual_no_trigger_falls_back_and_bad_path_is_withheld() {
        let events = vec![path_event(110, 100.5, 100.6, "no-trigger-1")];
        let (attribution, markout, path) =
            counterfactual_path_fixture("bullish", 99.0, 105.0, 300, "complete", events);
        let no_trigger =
            project_rev_sfp_counterfactual_path(&attribution, &markout, &path, Some(98.9));
        assert_eq!(no_trigger.status, "no_trigger");
        assert!(!no_trigger.observation_window_complete);
        assert_eq!(no_trigger.fallback, "unchanged_baseline");
        assert_eq!(no_trigger.trigger_quote_price, None);

        let mut stale_attribution = attribution.clone();
        stale_attribution.context.as_mut().unwrap().expiry_at_ms = Some(99);
        let stale =
            project_rev_sfp_counterfactual_path(&stale_attribution, &markout, &path, Some(98.9));
        assert_eq!(stale.status, "stale");
        assert_eq!(
            stale.reason.as_deref(),
            Some("decision_time_outside_source_geometry_window")
        );

        let mut incomplete_path = path.clone();
        incomplete_path["status"] = serde_json::json!("partial");
        let incomplete = project_rev_sfp_counterfactual_path(
            &attribution,
            &markout,
            &incomplete_path,
            Some(98.9),
        );
        assert_eq!(incomplete.status, "incomplete");
        assert_eq!(incomplete.trigger_timestamp_ms, None);

        let mut reordered_path = path;
        reordered_path["sourceEvents"] = serde_json::json!([
            path_event(120, 100.0, 100.1, "later"),
            path_event(110, 105.2, 105.3, "out-of-order-target")
        ]);
        let reordered = project_rev_sfp_counterfactual_path(
            &attribution,
            &markout,
            &reordered_path,
            Some(98.9),
        );
        assert_eq!(reordered.status, "incomplete");
        assert_eq!(reordered.trigger_timestamp_ms, None);
    }
}
