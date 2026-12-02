const PRICE_PATH_SAMPLING_INTERVAL: Duration = Duration::from_secs(1);

fn price_path_quote_timestamp_ms(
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
    let source_cursor = schedule["source_cursor"]
        .as_u64()
        .filter(|cursor| *cursor > 0)?;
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

fn lifecycle_trade_id_for_position<'a>(
    position: &'a TraderPosition,
    canonical_links: &'a BTreeMap<String, CanonicalLifecycleIdentity>,
) -> Option<&'a str> {
    position
        .lifecycle_identity
        .as_ref()
        .or_else(|| {
            position
                .entry_decision_id
                .as_deref()
                .and_then(|decision_id| canonical_links.get(decision_id))
        })
        .map(|identity| identity.trade_id.as_str())
        .filter(|trade_id| !trade_id.trim().is_empty())
}

fn align_unstarted_price_path_with_lifecycle_identity(
    position: &mut TraderPosition,
    lifecycle_trade_id: &str,
) -> bool {
    if lifecycle_trade_id.trim().is_empty()
        || !position.price_path.is_empty()
        || position.price_path_total_samples > 0
        || position.price_path_truncated
        || position.price_path_memory_window_truncated
        || position.price_path_finalized
        || position.price_path_event_sample_count > 0
        || position.price_path_event_maximum_gap_ms > 0
        || position.price_path_gross_mfe_percent.is_some()
        || position.price_path_gross_mae_percent.is_some()
        || position.price_path_last_event_timestamp_ms.is_some()
        || position.price_path_last_event_quote_source_system.is_some()
        || position.price_path_last_event_quote_source_epoch.is_some()
        || position.price_path_last_event_quote_source_cursor.is_some()
        || position
            .price_path_last_event_quote_source_record_id
            .is_some()
        || !position.price_path_threshold_crossings.is_empty()
    {
        return false;
    }

    let expected_epoch = format!(
        "auto-trader-position-path:v1:{}:{lifecycle_trade_id}",
        position.entry_timestamp_ms
    );
    if position.trade_id.as_deref() == Some(lifecycle_trade_id)
        && position.price_path_epoch.as_deref() == Some(expected_epoch.as_str())
        && !position.price_path_event_metrics_complete
    {
        return false;
    }

    // Newer lifecycle records use a canonical trade ID while older position
    // snapshots retained the decision ID here. Re-key only before any path
    // evidence exists so existing durable and in-memory history is untouched.
    position.trade_id = Some(lifecycle_trade_id.to_owned());
    position.price_path_epoch = Some(expected_epoch);
    position.price_path_event_metrics_complete = false;
    true
}

async fn run_trade_price_path_sampling(
    state: &AutoTraderState,
) -> Result<(), (StatusCode, String)> {
    let positions = {
        let settings = state.settings.lock().await;
        settings
            .strategy_positions
            .iter()
            .flat_map(|(symbol, lots)| {
                lots.iter()
                    .filter(|(_, position)| position.quantity.abs() > 1e-12)
                    .map(|(strategy, position)| {
                        (symbol.clone(), strategy.clone(), position.clone())
                    })
            })
            .collect::<Vec<_>>()
    };
    if positions.is_empty() {
        return Ok(());
    }

    let mut symbols = positions
        .iter()
        .map(|(symbol, _, _)| symbol.clone())
        .collect::<BTreeSet<_>>();
    let fx_symbols = positions
        .iter()
        .filter_map(|(symbol, _, _)| symbol.rsplit_once('-').map(|(_, quote)| quote))
        .filter(|quote| *quote != "USD")
        .map(|quote| format!("{quote}-USD"))
        .collect::<BTreeSet<_>>();
    symbols.extend(fx_symbols);
    let mut input_tasks = JoinSet::new();
    for symbol in symbols {
        input_tasks.spawn(async move {
            let result = crate::service_rpc::execution_get(&format!(
                "/internal/market-mark?symbol={symbol}"
            ))
            .await;
            (symbol, result)
        });
    }
    let mut marks = BTreeMap::new();
    while let Some(result) = input_tasks.join_next().await {
        let (symbol, mark) = result.map_err(|error| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Price-path market task failed: {error}"),
            )
        })?;
        if let Ok(mark) = mark {
            marks.insert(symbol, mark);
        }
    }

    let mut fee_schedule_cache = BTreeMap::<(String, u64), Option<serde_json::Value>>::new();
    for (symbol, strategy_key, position) in positions {
        let Some(mark) = marks.get(&symbol) else {
            mark_price_path_source_incomplete(state, &symbol, &strategy_key, &position).await?;
            continue;
        };
        let bid = mark["bid"].as_f64();
        let ask = mark["ask"].as_f64();
        let Some((bid, ask)) = bid
            .zip(ask)
            .filter(|(bid, ask)| bid.is_finite() && ask.is_finite() && *bid > 0.0 && *ask >= *bid)
        else {
            mark_price_path_source_incomplete(state, &symbol, &strategy_key, &position).await?;
            continue;
        };

        let observed_at_ms = current_time_ms();
        let source_updated_at_ms = mark["updated_at_ms"].as_u64();
        // Path timestamps describe when the executable quote existed, not
        // when AutoTrader happened to poll the mark endpoint. If the source
        // timestamp is absent or impossible, mark coverage incomplete and do
        // not save a poll-time value as though it were a market observation.
        let Some(quote_timestamp_ms) =
            price_path_quote_timestamp_ms(observed_at_ms, source_updated_at_ms)
        else {
            mark_price_path_source_incomplete(state, &symbol, &strategy_key, &position).await?;
            continue;
        };
        let quote_currency_fx = symbol
            .rsplit_once('-')
            .and_then(|(_, quote)| {
                if quote == "USD" {
                    quote_currency_fx_reference_from_mark(&serde_json::Value::Null, quote, quote_timestamp_ms)
                } else {
                    marks
                        .get(&format!("{quote}-USD"))
                        .and_then(|fx_mark| quote_currency_fx_reference_from_mark(fx_mark, quote, quote_timestamp_ms))
                }
            });
        let freshness_contract_version = mark["symbol_freshness"]["contract_version"]
            .as_u64()
            .and_then(|version| u16::try_from(version).ok());
        let freshness_max_age_ms = mark["symbol_freshness"]["max_age_ms"].as_u64();
        let quote_source_system = mark["source_system"].as_str().map(str::to_owned);
        let quote_source_epoch = mark["source_epoch"].as_str().map(str::to_owned);
        let quote_source_cursor = mark["source_cursor"].as_u64();
        let quote_source_record_id = mark["source_record_id"].as_str().map(str::to_owned);
        let source_fresh = match (
            freshness_contract_version,
            mark["symbol_freshness"]["state"].as_str(),
            mark["symbol"].as_str(),
            source_updated_at_ms,
            freshness_max_age_ms,
        ) {
            (Some(1), Some("fresh"), Some(mark_symbol), Some(updated_at), Some(max_age)) => Some(
                mark_symbol == symbol.as_str()
                    && updated_at <= observed_at_ms
                    && observed_at_ms - updated_at <= max_age,
            ),
            (Some(1), _, _, _, _) => Some(false),
            _ => None,
        };

        let quote_identity = quote_source_event_identity(
            quote_source_system.as_deref(),
            quote_source_epoch.as_deref(),
            quote_source_cursor,
            quote_source_record_id.as_deref(),
        );
        let sample_due = trade_price_path_sample_due(
            position.price_path.last().map(|sample| sample.timestamp),
            position.entry_timestamp_ms,
            quote_timestamp_ms,
        );
        let matching_sample = quote_identity.and_then(|(system, epoch, cursor, record_id)| {
            position.price_path.iter().rev().find(|sample| {
                sample.quote_source_system.as_deref() == Some(system)
                    && sample.quote_source_epoch.as_deref() == Some(epoch)
                    && sample.quote_source_cursor == Some(cursor)
                    && sample.quote_source_record_id.as_deref() == Some(record_id)
            })
        });
        let schedule_reference_needed =
            matching_sample.map_or(sample_due, |sample| sample.fee_schedule_reference.is_none());
        let fee_schedule_reference = if sample_due || schedule_reference_needed {
            if source_fresh == Some(true) && quote_identity.is_some() && schedule_reference_needed {
                let key = (symbol.clone(), quote_timestamp_ms);
                if let Some(reference) = fee_schedule_cache.get(&key) {
                    reference.clone()
                } else {
                    let reference = resolve_counterfactual_fee_schedule_reference(
                        &symbol,
                        quote_timestamp_ms,
                        "taker",
                    )
                    .await;
                    fee_schedule_cache.insert(key, reference.clone());
                    reference
                }
            } else {
                None
            }
        } else {
            None
        };

        let settings_snapshot = state.settings.lock().await;
        let closed_trade_returns = closed_trade_learning_returns(&settings_snapshot);
        let global_stop_loss_percent = settings_snapshot.stop_loss_percent;
        let global_take_profit_percent = settings_snapshot.take_profit_percent;
        // Older persisted positions may not embed the lifecycle identity even
        // though their entry reservation is still available in the canonical
        // link table. Resolve that exact decision link so a path with no prior
        // evidence starts under its canonical trade ID. Populated paths retain
        // their original storage key; their evidence is never re-keyed.
        let lifecycle_trade_id = lifecycle_trade_id_for_position(
            &position,
            &settings_snapshot.canonical_lifecycle_links,
        )
        .map(str::to_owned);
        let now_ms = observed_at_ms;
        let mut settings = settings_snapshot;
        let Some(current) = settings
            .strategy_positions
            .get_mut(&symbol)
            .and_then(|lots| lots.get_mut(&strategy_key))
        else {
            continue;
        };
        if (current.quantity - position.quantity).abs() > 1e-12
            || (current.average_entry_price - position.average_entry_price).abs() > 1e-12
        {
            continue;
        }

        let identity_aligned = lifecycle_trade_id.as_deref().is_some_and(|trade_id| {
            align_unstarted_price_path_with_lifecycle_identity(current, trade_id)
        });

        let update = record_executable_price_path_observation(
            current,
            quote_timestamp_ms,
            bid,
            ask,
            source_updated_at_ms,
            freshness_contract_version,
            freshness_max_age_ms,
            source_fresh,
            quote_source_system.as_deref(),
            quote_source_epoch.as_deref(),
            quote_source_cursor,
            quote_source_record_id.as_deref(),
            fee_schedule_reference,
        );
        let mut fx_sample_changed = false;
        if sample_due {
            if let Some(sample) = current.price_path.iter_mut().rev().find(|sample| {
                sample.timestamp == quote_timestamp_ms
                    && sample.quote_source_system == quote_source_system
                    && sample.quote_source_epoch == quote_source_epoch
                    && sample.quote_source_cursor == quote_source_cursor
                    && sample.quote_source_record_id == quote_source_record_id
            }) {
                if sample.quote_currency_fx != quote_currency_fx {
                    sample.quote_currency_fx = quote_currency_fx;
                    fx_sample_changed = true;
                }
            }
        }
        let mut changed = update.changed || identity_aligned || fx_sample_changed;
        if source_fresh != Some(true) && current.price_path_event_metrics_complete {
            current.price_path_event_metrics_complete = false;
            changed = true;
        }
        if update.new_source_event && source_fresh == Some(true) {
            let stop_loss_percent = current
                .stop_loss_percent
                .unwrap_or(global_stop_loss_percent);
            let (candidate_take_profit, take_profit_source) =
                position_take_profit_candidate(current, global_take_profit_percent);
            let learned_exit_policy = position_uses_learned_exit_policy(current);
            let take_profit_percent = if learned_exit_policy {
                candidate_take_profit
            } else {
                confidence_adjusted_take_profit_percent(
                    &closed_trade_returns,
                    candidate_take_profit,
                    stop_loss_percent,
                )
            };
            let take_profit_percent = if learned_exit_policy {
                take_profit_percent
            } else {
                age_adjusted_take_profit_percent(
                    current.strategy.as_deref(),
                    current.entry_timestamp_ms,
                    now_ms,
                    take_profit_percent,
                )
            };
            let exit_price = if current.quantity > 0.0 { bid } else { ask };
            let immediate_exit_fee_rate = position_exit_fee_rate(current, false);
            let profit_exit_fee_rate = position_exit_fee_rate(current, true);
            let immediate_net_return_percent =
                net_exit_return_fraction(current, exit_price, immediate_exit_fee_rate) * 100.0;
            let profit_net_return_percent =
                net_exit_return_fraction(current, exit_price, profit_exit_fee_rate) * 100.0;
            let crossings = price_path_threshold_crossings_for_event(
                current,
                quote_timestamp_ms,
                bid,
                ask,
                source_fresh,
                quote_source_system.as_deref(),
                quote_source_epoch.as_deref(),
                quote_source_cursor,
                quote_source_record_id.as_deref(),
                stop_loss_percent,
                take_profit_percent,
                immediate_net_return_percent,
                profit_net_return_percent,
                immediate_exit_fee_rate,
                profit_exit_fee_rate,
                current
                    .exit_parameter_provenance
                    .as_ref()
                    .and_then(|provenance| provenance["stop_loss"]["source"].as_str())
                    .unwrap_or(if current.stop_loss_percent.is_some() {
                        "persisted_position_parameter"
                    } else {
                        "global_fallback"
                    }),
                take_profit_source,
            );
            changed |= merge_price_path_threshold_crossings(current, crossings);
        }
        drop(settings);
        if changed {
            request_price_path_persist_if_due(state)?;
        }
    }
    Ok(())
}

async fn mark_price_path_source_incomplete(
    state: &AutoTraderState,
    symbol: &str,
    strategy_key: &str,
    position: &TraderPosition,
) -> Result<(), (StatusCode, String)> {
    let mut settings = state.settings.lock().await;
    let Some(current) = settings
        .strategy_positions
        .get_mut(symbol)
        .and_then(|lots| lots.get_mut(strategy_key))
    else {
        return Ok(());
    };
    if (current.quantity - position.quantity).abs() > 1e-12
        || (current.average_entry_price - position.average_entry_price).abs() > 1e-12
    {
        return Ok(());
    }
    current.price_path_event_metrics_complete = false;
    drop(settings);
    request_price_path_persist_if_due(state)
}

#[cfg(test)]
mod price_path_sampling_identity_tests {
    use super::*;

    fn lifecycle_identity(trade_id: &str) -> CanonicalLifecycleIdentity {
        CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-1".into(),
            episode_id: "episode-1".into(),
            trade_id: trade_id.into(),
            profile_id: None,
            profile_hash: None,
            profile_version: None,
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            structure_attribution: None,
            structure_policy_reference: None,
            source: "auto_trader_entry_reservation".into(),
        }
    }

    #[test]
    fn path_observations_use_source_quote_time_and_reject_future_source_time() {
        assert_eq!(
            price_path_quote_timestamp_ms(2_000, Some(1_500)),
            Some(1_500)
        );
        assert_eq!(price_path_quote_timestamp_ms(2_000, Some(2_001)), None);
        assert_eq!(price_path_quote_timestamp_ms(2_000, Some(0)), None);
        assert_eq!(price_path_quote_timestamp_ms(2_000, None), None);
    }

    #[test]
    fn missing_or_future_quote_time_cannot_become_a_market_sample() {
        for source_updated_at_ms in [None, Some(2_001), Some(0)] {
            assert_eq!(
                price_path_quote_timestamp_ms(2_000, source_updated_at_ms),
                None
            );
        }
    }

    #[test]
    fn usd_conversion_requires_a_fresh_source_identified_currency_pair_quote() {
        let mark = serde_json::json!({
            "symbol":"USDT-USD","bid":0.9998,"ask":1.0002,"updated_at_ms":1_500,
            "source_system":"paper_exchange.market_data_cache","source_epoch":"fx-epoch",
            "source_cursor":7,"source_record_id":"fx-quote-7",
            "symbol_freshness":{"contract_version":1,"scope":"symbol","state":"fresh","max_age_ms":500}
        });
        let fx = quote_currency_fx_reference_from_mark(&mark, "USDT", 1_750).unwrap();
        assert_eq!(fx["status"], "source_backed");
        assert_eq!(fx["symbol"], "USDT-USD");
        assert_eq!(fx["timestamp_ms"], 1_500);
        assert_eq!(fx["bid"], 0.9998);
        assert_eq!(fx["ask"], 1.0002);
        assert!(quote_currency_fx_reference_from_mark(&mark, "USDT", 2_001).is_none());
        assert!(quote_currency_fx_reference_from_mark(&mark, "USDC", 1_750).is_none());
        assert_eq!(
            quote_currency_fx_reference_from_mark(&serde_json::Value::Null, "USD", 1_750)
                .unwrap()["status"],
            "not_required"
        );
    }

    fn effective_schedule_snapshot(timestamp: u64) -> serde_json::Value {
        serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "captured_at_utc_ms":timestamp,
            "ledger_epoch":"ledger-epoch-1",
            "observed_max_cursor":100,
            "schedules":[{
                "symbol":"AVAX-USDT",
                "status":"matched",
                "fee_schedule_id":"v35-paper-sim-spot",
                "fee_schedule_version":"v1",
                "effective_from_utc_ms":timestamp - 10_000,
                "effective_to_utc_ms":null,
                "maker_rate":0.0008,
                "taker_rate":0.001,
                "source_epoch":"schedule-epoch-1",
                "source_cursor":77,
                "source_record_id":"configured-fee-schedule:v35-paper-sim-spot:v1:AVAX-USDT",
                "source_timestamp_utc_ms":timestamp - 10_000
            }]
        })
    }

    #[test]
    fn per_quote_fee_schedule_requires_exact_symbol_window_order_class_and_source() {
        let timestamp = 50_000_u64;
        let snapshot = effective_schedule_snapshot(timestamp);
        let reference =
            fee_schedule_reference_from_snapshot(&snapshot, "AVAX-USDT", timestamp, "taker")
                .expect("exact Paper Exchange schedule covers quote timestamp");
        assert_eq!(reference["quote_timestamp_ms"], timestamp);
        assert_eq!(reference["exit_order_class"], "taker");
        assert_eq!(reference["applied_rate"], 0.001);
        assert_eq!(reference["fee_currency"], "USDT");
        assert_eq!(reference["schedule_event"]["source_cursor"], 77);
        assert_eq!(
            reference["schedule_event"]["source_record_id"],
            "configured-fee-schedule:v35-paper-sim-spot:v1:AVAX-USDT"
        );

        assert!(
            fee_schedule_reference_from_snapshot(&snapshot, "BTC-USDT", timestamp, "taker")
                .is_none()
        );
        assert!(fee_schedule_reference_from_snapshot(
            &snapshot,
            "AVAX-USDT",
            timestamp,
            "unsupported"
        )
        .is_none());

        let mut expired = snapshot.clone();
        expired["schedules"][0]["effective_to_utc_ms"] = serde_json::json!(timestamp);
        assert!(
            fee_schedule_reference_from_snapshot(&expired, "AVAX-USDT", timestamp, "taker")
                .is_none()
        );

        let mut wrong_source = snapshot.clone();
        wrong_source["schedules"][0]["source_record_id"] = serde_json::json!("other-fee-schedule");
        assert!(fee_schedule_reference_from_snapshot(
            &wrong_source,
            "AVAX-USDT",
            timestamp,
            "taker"
        )
        .is_none());

        let mut ambiguous = snapshot;
        let duplicate = ambiguous["schedules"][0].clone();
        ambiguous["schedules"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(
            fee_schedule_reference_from_snapshot(&ambiguous, "AVAX-USDT", timestamp, "taker")
                .is_none()
        );
    }

    #[test]
    fn canonical_lifecycle_id_rekeys_only_an_unstarted_price_path() {
        let mut position = TraderPosition {
            quantity: 1.0,
            entry_timestamp_ms: 100,
            entry_decision_id: Some("decision-1".into()),
            trade_id: Some("decision-1".into()),
            price_path_epoch: Some("auto-trader-position-path:v1:100:decision-1".into()),
            lifecycle_identity: Some(lifecycle_identity("canonical-trade-1")),
            ..TraderPosition::default()
        };

        assert!(align_unstarted_price_path_with_lifecycle_identity(
            &mut position,
            "canonical-trade-1"
        ));
        assert_eq!(position.trade_id.as_deref(), Some("canonical-trade-1"));
        assert_eq!(
            position.price_path_epoch.as_deref(),
            Some("auto-trader-position-path:v1:100:canonical-trade-1")
        );
        assert!(position.price_path.is_empty());
        assert_eq!(position.price_path_total_samples, 0);

        let mut existing_path = TraderPosition {
            trade_id: Some("decision-2".into()),
            price_path_total_samples: 1,
            ..TraderPosition::default()
        };
        assert!(!align_unstarted_price_path_with_lifecycle_identity(
            &mut existing_path,
            "canonical-trade-2"
        ));
        assert_eq!(existing_path.trade_id.as_deref(), Some("decision-2"));
    }

    #[test]
    fn legacy_position_resolves_only_its_exact_entry_decision_lifecycle_link() {
        let position = TraderPosition {
            entry_decision_id: Some("decision-1".into()),
            trade_id: Some("decision-1".into()),
            lifecycle_identity: None,
            ..TraderPosition::default()
        };
        let links =
            BTreeMap::from([("decision-1".into(), lifecycle_identity("canonical-trade-1"))]);
        assert_eq!(
            lifecycle_trade_id_for_position(&position, &links),
            Some("canonical-trade-1")
        );
        assert_eq!(
            lifecycle_trade_id_for_position(
                &TraderPosition {
                    entry_decision_id: Some("decision-missing".into()),
                    ..position
                },
                &links
            ),
            None
        );
    }
}
