const TRADE_PRICE_PATH_SAMPLE_INTERVAL_MS: u64 = 1_000;
const TRADE_PRICE_PATH_MAX_GAP_MS: u64 = 1_000;
const TRADE_PRICE_PATH_FINE_WINDOW_MS: u64 = 30 * 60 * 1_000;
const TRADE_PRICE_PATH_COARSE_INTERVAL_MS: u64 = 60 * 1_000;
const TRADE_PRICE_PATH_COARSE_SAMPLE_LEAD_MS: u64 = 5_000;

async fn fetch_independent_closed_trade_reconciliation(
    state: &AutoTraderState,
    identity: &CanonicalLifecycleIdentity,
) -> Option<strategy::IndependentClosedTradeReconciliation> {
    if identity.schema_version != 1
        || identity.trade_id.trim().is_empty()
        || identity.episode_id.trim().is_empty()
        || identity.opportunity_id.trim().is_empty()
        || identity.trade_id.chars().any(|character| {
            !character.is_ascii_alphanumeric() && !matches!(character, '-' | '_' | '.' | ':')
        })
    {
        return None;
    }
    let response = state
        .position_management_get(&format!(
            "/positions/closed-trade-reconciliation?trade_id={}",
            identity.trade_id
        ))
        .await
        .ok()?;
    if response.get("status").and_then(serde_json::Value::as_str) != Some("reconciled") {
        return None;
    }
    let receipt: strategy::IndependentClosedTradeReconciliation =
        serde_json::from_value(response.get("receipt")?.clone()).ok()?;
    (receipt.schema_version == 1
        && receipt.status == strategy::IndependentClosedTradeReconciliationStatus::Reconciled
        && receipt.source == "paper_exchange_settled_execution_exact_id_lookup"
        && receipt.canonical_trade_id == identity.trade_id
        && receipt.episode_id == identity.episode_id
        && receipt.opportunity_id == identity.opportunity_id
        && !receipt.match_ledger_epoch.trim().is_empty()
        && !receipt.financial_evidence_epoch.trim().is_empty()
        && receipt.observed_max_cursor > 0
        && receipt.reconciled_at_ms > 0)
        .then_some(receipt)
}

fn trade_price_path_interval_ms(entry_timestamp_ms: u64, last_timestamp_ms: u64) -> u64 {
    if last_timestamp_ms.saturating_sub(entry_timestamp_ms) < TRADE_PRICE_PATH_FINE_WINDOW_MS {
        TRADE_PRICE_PATH_SAMPLE_INTERVAL_MS
    } else {
        TRADE_PRICE_PATH_COARSE_INTERVAL_MS
    }
}

fn trade_price_path_sample_due(
    last_timestamp_ms: Option<u64>,
    entry_timestamp_ms: u64,
    observed_at_ms: u64,
) -> bool {
    last_timestamp_ms.is_none_or(|last| {
        let interval_ms = trade_price_path_interval_ms(entry_timestamp_ms, last);
        // Start coarse samples one freshness window early so the 1s polling
        // worker can persist the next fresh quote before the 60s gap bound.
        let lead_ms = if interval_ms == TRADE_PRICE_PATH_COARSE_INTERVAL_MS {
            TRADE_PRICE_PATH_COARSE_SAMPLE_LEAD_MS
        } else {
            0
        };
        observed_at_ms >= last
            && observed_at_ms.saturating_sub(last) >= interval_ms.saturating_sub(lead_ms)
    })
}

fn gross_executable_return_percent(
    signed_quantity: f64,
    entry_price: f64,
    bid: f64,
    ask: f64,
) -> Option<f64> {
    if !signed_quantity.is_finite()
        || signed_quantity.abs() <= f64::EPSILON
        || !entry_price.is_finite()
        || entry_price <= 0.0
        || !bid.is_finite()
        || bid <= 0.0
        || !ask.is_finite()
        || ask < bid
    {
        return None;
    }
    let value = if signed_quantity > 0.0 {
        (bid / entry_price - 1.0) * 100.0
    } else {
        (entry_price / ask - 1.0) * 100.0
    };
    value.is_finite().then_some(value)
}

fn quote_source_event_identity<'a>(
    quote_source_system: Option<&'a str>,
    quote_source_epoch: Option<&'a str>,
    quote_source_cursor: Option<u64>,
    quote_source_record_id: Option<&'a str>,
) -> Option<(&'a str, &'a str, u64, &'a str)> {
    let system = quote_source_system.filter(|value| !value.trim().is_empty())?;
    let epoch = quote_source_epoch.filter(|value| !value.trim().is_empty())?;
    let cursor = quote_source_cursor.filter(|cursor| *cursor > 0)?;
    let record_id = quote_source_record_id.filter(|value| !value.trim().is_empty())?;
    Some((system, epoch, cursor, record_id))
}

fn record_event_driven_gross_excursion(
    position: &mut TraderPosition,
    observed_at_ms: u64,
    return_percent: Option<f64>,
    quote_identity: Option<(&str, &str, u64, &str)>,
    freshness_complete: bool,
) -> bool {
    if position.price_path_restart_interrupted {
        position.price_path_event_metrics_complete = false;
    }
    let quote_identity_complete = quote_identity.is_some();
    if let Some(value) = return_percent.filter(|value| value.is_finite()) {
        if position
            .price_path_gross_mfe_percent
            .is_none_or(|prior| value > prior)
        {
            position.price_path_gross_mfe_percent = Some(value);
            position.price_path_gross_mfe_at_ms = Some(observed_at_ms);
        }
        if position
            .price_path_gross_mae_percent
            .is_none_or(|prior| value < prior)
        {
            position.price_path_gross_mae_percent = Some(value);
            position.price_path_gross_mae_at_ms = Some(observed_at_ms);
        }
    }
    let Some((system, epoch, cursor, record_id)) = quote_identity else {
        position.price_path_event_metrics_complete = false;
        return false;
    };
    if position
        .price_path_last_event_quote_source_system
        .as_deref()
        == Some(system)
        && position.price_path_last_event_quote_source_epoch.as_deref() == Some(epoch)
        && position.price_path_last_event_quote_source_cursor == Some(cursor)
        && position
            .price_path_last_event_quote_source_record_id
            .as_deref()
            == Some(record_id)
    {
        return false;
    }
    let source_identity_continuity_complete = match (
        position
            .price_path_last_event_quote_source_system
            .as_deref(),
        position.price_path_last_event_quote_source_epoch.as_deref(),
        position.price_path_last_event_quote_source_cursor,
    ) {
        (None, None, None) => true,
        (Some(previous_system), Some(previous_epoch), Some(previous_cursor))
            if previous_system == system && previous_epoch == epoch =>
        {
            cursor > previous_cursor
        }
        _ => false,
    };
    let first_event = position.price_path_event_sample_count == 0;
    let cadence_complete =
        if let Some(previous_timestamp) = position.price_path_last_event_timestamp_ms {
            let gap_ms = observed_at_ms.saturating_sub(previous_timestamp);
            position.price_path_event_maximum_gap_ms =
                position.price_path_event_maximum_gap_ms.max(gap_ms);
            observed_at_ms > previous_timestamp && gap_ms <= TRADE_PRICE_PATH_MAX_GAP_MS
        } else {
            position.entry_timestamp_ms > 0
                && observed_at_ms >= position.entry_timestamp_ms
                && observed_at_ms.saturating_sub(position.entry_timestamp_ms)
                    <= TRADE_PRICE_PATH_MAX_GAP_MS
        };
    let event_has_return = return_percent.is_some_and(f64::is_finite);
    if event_has_return {
        position.price_path_event_sample_count =
            position.price_path_event_sample_count.saturating_add(1);
    }
    if !quote_identity_complete
        || !source_identity_continuity_complete
        || !freshness_complete
        || !event_has_return
        || !cadence_complete
    {
        position.price_path_event_metrics_complete = false;
    } else if first_event && !position.price_path_restart_interrupted {
        position.price_path_event_metrics_complete = true;
    }
    position.price_path_last_event_quote_source_system = Some(system.to_owned());
    position.price_path_last_event_quote_source_epoch = Some(epoch.to_owned());
    position.price_path_last_event_quote_source_cursor = Some(cursor);
    position.price_path_last_event_quote_source_record_id = Some(record_id.to_owned());
    position.price_path_last_event_timestamp_ms = Some(observed_at_ms);
    true
}

#[derive(Clone, Copy, Debug, Default)]
struct PricePathObservationUpdate {
    changed: bool,
    new_source_event: bool,
}

fn record_executable_price_path_observation(
    position: &mut TraderPosition,
    observed_at_ms: u64,
    bid: f64,
    ask: f64,
    source_updated_at_ms: Option<u64>,
    freshness_contract_version: Option<u16>,
    freshness_max_age_ms: Option<u64>,
    source_fresh: Option<bool>,
    quote_source_system: Option<&str>,
    quote_source_epoch: Option<&str>,
    quote_source_cursor: Option<u64>,
    quote_source_record_id: Option<&str>,
    fee_schedule_reference: Option<serde_json::Value>,
) -> PricePathObservationUpdate {
    let should_sample = trade_price_path_sample_due(
        position.price_path.last().map(|sample| sample.timestamp),
        position.entry_timestamp_ms,
        observed_at_ms,
    );
    let quote_identity = quote_source_event_identity(
        quote_source_system,
        quote_source_epoch,
        quote_source_cursor,
        quote_source_record_id,
    );
    let quote_epoch_changed = quote_identity.is_some_and(|(system, epoch, _, _)| {
        position
            .price_path_last_event_quote_source_system
            .as_deref()
            .is_some_and(|previous| previous != system)
            || position
                .price_path_last_event_quote_source_epoch
                .as_deref()
                .is_some_and(|previous| previous != epoch)
    });
    if quote_epoch_changed {
        position.price_path_event_metrics_complete = false;
    }
    let return_percent = (source_fresh == Some(true))
        .then(|| {
            gross_executable_return_percent(
                position.quantity,
                position.average_entry_price,
                bid,
                ask,
            )
        })
        .flatten();
    let new_source_event = record_event_driven_gross_excursion(
        position,
        observed_at_ms,
        return_percent,
        quote_identity,
        source_fresh == Some(true),
    );
    let quote_identity_missing = quote_identity.is_none();
    // Repeated polls of the same authoritative record are not new path points.
    // Missing identity is retained as explicitly incomplete evidence.
    let record_sample = should_sample && (new_source_event || quote_identity_missing);
    let mut changed = record_sample || new_source_event;
    if record_sample {
        if position.price_path_epoch.is_none() {
            position.price_path_epoch = position.trade_id.as_ref().map(|trade_id| {
                format!(
                    "auto-trader-position-path:v1:{}:{trade_id}",
                    position.entry_timestamp_ms
                )
            });
        }
        let sequence = position
            .price_path_total_samples
            .max(position.price_path.len() as u64)
            .saturating_add(1);
        position.price_path.push(TradePriceSample {
            timestamp: observed_at_ms,
            bid,
            ask,
            sequence,
            epoch: position.price_path_epoch.clone(),
            source_updated_at_ms,
            freshness_contract_version,
            freshness_max_age_ms,
            source_fresh,
            quote_source_system: quote_source_system.map(str::to_owned),
            quote_source_epoch: quote_source_epoch.map(str::to_owned),
            quote_source_cursor,
            quote_source_record_id: quote_source_record_id.map(str::to_owned),
            fee_schedule_reference: None,
            quote_currency_fx: None,
            signed_quantity: Some(position.quantity),
            average_entry_price: Some(position.average_entry_price),
            remaining_entry_fees: Some(position.entry_fees),
            realized_pnl_before_close: Some(position.realized_pnl),
            initial_entry_notional: Some(position.initial_entry_notional),
        });
        position.price_path_total_samples = sequence;
        if position.price_path.len() > 4_096 {
            position
                .price_path
                .drain(..position.price_path.len() - 4_096);
            position.price_path_memory_window_truncated = true;
        }
    }
    if let (Some(identity), Some(fee_schedule_reference)) = (quote_identity, fee_schedule_reference)
    {
        if let Some(sample) = position.price_path.iter_mut().rev().find(|sample| {
            sample.quote_source_system.as_deref() == Some(identity.0)
                && sample.quote_source_epoch.as_deref() == Some(identity.1)
                && sample.quote_source_cursor == Some(identity.2)
                && sample.quote_source_record_id.as_deref() == Some(identity.3)
        }) {
            match sample.fee_schedule_reference.as_ref() {
                None => {
                    sample.fee_schedule_reference = Some(fee_schedule_reference);
                    changed = true;
                }
                Some(existing) if existing != &fee_schedule_reference => {
                    sample.fee_schedule_reference = None;
                    position.price_path_event_metrics_complete = false;
                    changed = true;
                }
                Some(_) => {}
            }
        }
    }
    PricePathObservationUpdate {
        changed,
        new_source_event,
    }
}

fn merge_price_path_threshold_crossings(
    position: &mut TraderPosition,
    crossings: Vec<serde_json::Value>,
) -> bool {
    let mut changed = false;
    for crossing in crossings {
        let kind = crossing
            .get("threshold_type")
            .and_then(serde_json::Value::as_str);
        if kind.is_some_and(|kind| {
            position
                .price_path_threshold_crossings
                .iter()
                .any(|existing| {
                    existing
                        .get("threshold_type")
                        .and_then(serde_json::Value::as_str)
                        == Some(kind)
                })
        }) {
            continue;
        }
        position.price_path_threshold_crossings.push(crossing);
        changed = true;
    }
    if changed {
        position
            .price_path_threshold_crossings
            .sort_by(|left, right| {
                left.get("timestamp_ms")
                    .and_then(serde_json::Value::as_u64)
                    .cmp(
                        &right
                            .get("timestamp_ms")
                            .and_then(serde_json::Value::as_u64),
                    )
                    .then_with(|| {
                        left.get("quote_source_epoch")
                            .and_then(serde_json::Value::as_str)
                            .cmp(
                                &right
                                    .get("quote_source_epoch")
                                    .and_then(serde_json::Value::as_str),
                            )
                    })
                    .then_with(|| {
                        left.get("quote_source_cursor")
                            .and_then(serde_json::Value::as_u64)
                            .cmp(
                                &right
                                    .get("quote_source_cursor")
                                    .and_then(serde_json::Value::as_u64),
                            )
                    })
            });
    }
    changed
}

fn price_path_threshold_crossings_for_event(
    position: &TraderPosition,
    observed_at_ms: u64,
    bid: f64,
    ask: f64,
    source_fresh: Option<bool>,
    quote_source_system: Option<&str>,
    quote_source_epoch: Option<&str>,
    quote_source_cursor: Option<u64>,
    quote_source_record_id: Option<&str>,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    immediate_net_return_percent: f64,
    profit_net_return_percent: f64,
    immediate_exit_fee_rate: f64,
    profit_exit_fee_rate: f64,
    stop_loss_source: &str,
    take_profit_source: &str,
) -> Vec<serde_json::Value> {
    let Some(quote_source_system) = quote_source_system.filter(|value| !value.trim().is_empty())
    else {
        return Vec::new();
    };
    let Some(quote_source_epoch) = quote_source_epoch.filter(|value| !value.trim().is_empty())
    else {
        return Vec::new();
    };
    let Some(quote_source_cursor) = quote_source_cursor.filter(|cursor| *cursor > 0) else {
        return Vec::new();
    };
    let Some(quote_source_record_id) =
        quote_source_record_id.filter(|value| !value.trim().is_empty())
    else {
        return Vec::new();
    };
    let Some(path_epoch) = position.price_path_epoch.as_deref() else {
        return Vec::new();
    };
    if source_fresh != Some(true) || !bid.is_finite() || bid <= 0.0 || !ask.is_finite() || ask < bid
    {
        return Vec::new();
    }
    let close_mark = if position.quantity > 0.0 { bid } else { ask };
    let mut crossings = Vec::with_capacity(2);
    if stop_loss_percent.is_finite()
        && stop_loss_percent > 0.0
        && immediate_net_return_percent <= -stop_loss_percent
    {
        crossings.push(serde_json::json!({
            "schema_version": 1,
            "threshold_type": "stop_loss",
            "threshold_source": stop_loss_source,
            "threshold_percent": -stop_loss_percent,
            "observed_net_return_percent": immediate_net_return_percent,
            "threshold_comparator": "less_than_or_equal",
            "timestamp_ms": observed_at_ms,
            "position_path_epoch": path_epoch,
            "quote_side": if position.quantity > 0.0 { "bid" } else { "ask" },
            "close_mark": close_mark,
            "quote_source_system": quote_source_system,
            "quote_source_epoch": quote_source_epoch,
            "quote_source_cursor": quote_source_cursor,
            "quote_source_record_id": quote_source_record_id,
            "fee_rate": immediate_exit_fee_rate,
            "fee_rate_attribution": "local_estimate_unverified_against_effective_paper_exchange_schedule",
            "crossing_evidence_status": "observed_but_fee_schedule_unverified"
        }));
    }
    if take_profit_percent.is_finite()
        && take_profit_percent > 0.0
        && profit_net_return_percent >= take_profit_percent
    {
        crossings.push(serde_json::json!({
            "schema_version": 1,
            "threshold_type": "take_profit",
            "threshold_source": take_profit_source,
            "threshold_percent": take_profit_percent,
            "observed_net_return_percent": profit_net_return_percent,
            "threshold_comparator": "greater_than_or_equal",
            "timestamp_ms": observed_at_ms,
            "position_path_epoch": path_epoch,
            "quote_side": if position.quantity > 0.0 { "bid" } else { "ask" },
            "close_mark": close_mark,
            "quote_source_system": quote_source_system,
            "quote_source_epoch": quote_source_epoch,
            "quote_source_cursor": quote_source_cursor,
            "quote_source_record_id": quote_source_record_id,
            "fee_rate": profit_exit_fee_rate,
            "fee_rate_attribution": "local_estimate_unverified_against_effective_paper_exchange_schedule",
            "crossing_evidence_status": "observed_but_fee_schedule_unverified"
        }));
    }
    crossings
}

fn counterfactual_exit_fee_attribution(
    symbol: &str,
    exit_timestamp_ms: u64,
    entry_fill_links: &serde_json::Value,
    exit_fill_evidence: &serde_json::Value,
    quotes: &[serde_json::Value],
) -> Option<serde_json::Value> {
    let quote_currency = symbol.rsplit_once('-')?.1;
    if quotes.is_empty() || exit_fill_evidence["fees_complete"].as_bool() != Some(true) {
        return None;
    }
    let entry_fills = entry_fill_links.as_array()?;
    let exit_fills = exit_fill_evidence["fills"].as_array()?;
    if entry_fills.is_empty() || exit_fills.is_empty() {
        return None;
    }
    let fill_schedule_matches = |fill: &serde_json::Value| {
        let event = &fill["paper_exchange_fee_schedule_evidence"];
        let order_class = fill["paper_exchange_fee_order_class"].as_str();
        let quantity = fill["quantity"].as_f64();
        let execution_price = fill["execution_price"].as_f64();
        let fee_amount = fill["paper_exchange_fee_amount"].as_f64();
        let rate = match order_class {
            Some("maker") => event["maker_rate"].as_f64(),
            Some("taker") => event["taker_rate"].as_f64(),
            _ => None,
        };
        let fee_matches_schedule = quantity
            .zip(execution_price)
            .zip(rate)
            .zip(fee_amount)
            .is_some_and(|(((quantity, price), rate), amount)| {
                let expected_signed_fee = -(quantity * price * rate);
                quantity.is_finite()
                    && quantity > 0.0
                    && price.is_finite()
                    && price > 0.0
                    && rate.is_finite()
                    && rate >= 0.0
                    && amount.is_finite()
                    && amount < 0.0
                    && expected_signed_fee.is_finite()
                    && (amount - expected_signed_fee).abs()
                        <= 1e-9 * expected_signed_fee.abs().max(1e-12)
            });
        fill["paper_exchange_fee_currency"].as_str() == Some(quote_currency)
            && event["fee_schedule_id"].as_str() == fill["paper_exchange_fee_schedule_id"].as_str()
            && event["fee_schedule_version"].as_str()
                == fill["paper_exchange_fee_schedule_version"].as_str()
            && event["schema_version"].as_str() == Some("paper_exchange_financial_evidence:v1")
            && event["event_type"].as_str() == Some("fee_schedule")
            && event["source_system"].as_str() == Some("paper_exchange_simulator_configuration")
            && event["symbol"].as_str() == Some(symbol)
            && event["event_id"].as_str()
                == event["fee_schedule_id"]
                    .as_str()
                    .zip(event["fee_schedule_version"].as_str())
                    .map(|(id, version)| format!("paper-fee-schedule:{id}:{version}:{symbol}"))
                    .as_deref()
            && fee_matches_schedule
    };
    if entry_fills
        .iter()
        .chain(exit_fills)
        .any(|fill| !fill_schedule_matches(fill))
    {
        return None;
    }
    let mut schedule_events = entry_fill_links
        .as_array()?
        .iter()
        .filter_map(|fill| fill.get("paper_exchange_fee_schedule_evidence"))
        .filter(|event| !event.is_null())
        .chain(
            exit_fill_evidence["fills"]
                .as_array()?
                .iter()
                .filter_map(|fill| {
                    fill["paper_exchange_fee_schedule_evidence"]
                        .as_object()
                        .map(|_| &fill["paper_exchange_fee_schedule_evidence"])
                }),
        )
        .cloned()
        .collect::<Vec<_>>();
    for quote in quotes {
        let timestamp = quote["timestamp"].as_u64()?;
        let reference = &quote["fee_schedule_reference"];
        let event = &reference["schedule_event"];
        let order_class = reference["exit_order_class"].as_str()?;
        let expected_rate = match order_class {
            "maker" => event["maker_rate"].as_f64()?,
            "taker" => event["taker_rate"].as_f64()?,
            _ => return None,
        };
        let source_timestamp = quote["source_updated_at_ms"].as_u64()?;
        let freshness_max_age = quote["freshness_max_age_ms"].as_u64()?;
        if reference["status"].as_str() != Some("matched")
            || reference["quote_timestamp_ms"].as_u64() != Some(timestamp)
            || reference["symbol"].as_str() != Some(symbol)
            || reference["fee_currency"].as_str() != Some(quote_currency)
            || reference["applied_rate"].as_f64() != Some(expected_rate)
            || !reference["fee_currency_conversion"].is_null()
            || quote["source_fresh"] != serde_json::Value::Bool(true)
            || quote["freshness_contract_version"].as_u64() != Some(1)
            || source_timestamp > timestamp
            || timestamp.saturating_sub(source_timestamp) > freshness_max_age
            || freshness_max_age == 0
            || quote["quote_source_system"]
                .as_str()
                .is_none_or(str::is_empty)
            || quote["quote_source_epoch"]
                .as_str()
                .is_none_or(str::is_empty)
            || quote["quote_source_cursor"]
                .as_u64()
                .is_none_or(|cursor| cursor == 0)
            || quote["quote_source_record_id"]
                .as_str()
                .is_none_or(str::is_empty)
        {
            return None;
        }
        schedule_events.push(event.clone());
    }
    let mut schedules = std::collections::BTreeMap::<(String, String), serde_json::Value>::new();
    for event in &schedule_events {
        if event["schema_version"].as_str() != Some("paper_exchange_financial_evidence:v1")
            || event["event_type"].as_str() != Some("fee_schedule")
            || event["source_system"].as_str() != Some("paper_exchange_simulator_configuration")
        {
            return None;
        }
        let schedule_id = event["fee_schedule_id"].as_str()?.to_owned();
        let schedule_version = event["fee_schedule_version"].as_str()?.to_owned();
        let maker_rate = event["maker_rate"].as_f64()?;
        let taker_rate = event["taker_rate"].as_f64()?;
        let effective_from = event["effective_from_utc_ms"].as_u64()?;
        let source_timestamp = event["source_timestamp_utc_ms"].as_u64()?;
        let expected_source_record_id =
            format!("configured-fee-schedule:{schedule_id}:{schedule_version}:{symbol}");
        if event["symbol"].as_str() != Some(symbol)
            || event["source_epoch"].as_str().is_none_or(str::is_empty)
            || event["source_record_id"].as_str() != Some(expected_source_record_id.as_str())
            || event["source_cursor"]
                .as_u64()
                .is_none_or(|cursor| cursor == 0)
            || event["source_timestamp_utc_ms"]
                .as_u64()
                .is_none_or(|ts| ts == 0)
            || !maker_rate.is_finite()
            || !taker_rate.is_finite()
            || maker_rate < 0.0
            || taker_rate < 0.0
            || effective_from == 0
            || source_timestamp == 0
            || event["effective_to_utc_ms"]
                .as_u64()
                .is_some_and(|end| end <= effective_from)
        {
            return None;
        }
        let normalized = serde_json::json!({
            "source_schema_version": event["schema_version"],
            "source_event_id": event["event_id"],
            "source_system": event["source_system"],
            "source_epoch": event["source_epoch"],
            "source_cursor": event["source_cursor"],
            "source_record_id": event["source_record_id"],
            "source_timestamp_utc_ms": event["source_timestamp_utc_ms"],
            "fee_schedule_id": schedule_id,
            "fee_schedule_version": schedule_version,
            "symbol": event["symbol"],
            "effective_from_utc_ms": event["effective_from_utc_ms"],
            "effective_to_utc_ms": event["effective_to_utc_ms"],
            "maker_rate": event["maker_rate"],
            "taker_rate": event["taker_rate"],
        });
        let key = (schedule_id, schedule_version);
        if let Some(prior) = schedules.get(&key) {
            if prior != &normalized {
                let mut prior_without_end = prior.clone();
                let mut current_without_end = normalized.clone();
                prior_without_end["effective_to_utc_ms"] = serde_json::Value::Null;
                current_without_end["effective_to_utc_ms"] = serde_json::Value::Null;
                if prior_without_end != current_without_end {
                    return None;
                }
                match (
                    prior["effective_to_utc_ms"].as_u64(),
                    normalized["effective_to_utc_ms"].as_u64(),
                ) {
                    (None, Some(_)) => {
                        schedules.insert(key, normalized);
                    }
                    (Some(existing), Some(candidate)) if existing != candidate => return None,
                    _ => {}
                }
            }
        } else {
            schedules.insert(key, normalized);
        }
    }
    if schedules.is_empty() {
        return None;
    }
    let covers = |schedule: &&serde_json::Value, timestamp: u64| {
        schedule["effective_from_utc_ms"]
            .as_u64()
            .is_some_and(|from| from <= timestamp)
            && schedule["effective_to_utc_ms"]
                .as_u64()
                .is_none_or(|to| timestamp < to)
    };
    for fill in entry_fills {
        let timestamp = fill["timestamp_ms"].as_u64()?;
        let schedule_key = (
            fill["paper_exchange_fee_schedule_id"].as_str()?.to_owned(),
            fill["paper_exchange_fee_schedule_version"]
                .as_str()?
                .to_owned(),
        );
        let schedule = schedules.get(&schedule_key)?;
        if !covers(&schedule, timestamp)
            || schedules
                .values()
                .filter(|candidate| covers(candidate, timestamp))
                .count()
                != 1
        {
            return None;
        }
    }
    let mut quote_observations = Vec::with_capacity(quotes.len());
    for quote in quotes {
        let timestamp = quote["timestamp"].as_u64()?;
        let covering = schedules
            .values()
            .filter(|schedule| covers(schedule, timestamp))
            .collect::<Vec<_>>();
        if covering.len() != 1
            || quote["source_fresh"] != serde_json::Value::Bool(true)
            || quote["freshness_contract_version"].as_u64() != Some(1)
        {
            return None;
        }
        let schedule = covering[0];
        let reference = &quote["fee_schedule_reference"];
        if reference["fee_schedule_id"] != schedule["fee_schedule_id"]
            || reference["fee_schedule_version"] != schedule["fee_schedule_version"]
            || reference["applied_rate"] != schedule["taker_rate"]
            || reference["exit_order_class"] != "taker"
        {
            return None;
        }
        quote_observations.push(serde_json::json!([
            timestamp,
            schedule["fee_schedule_id"],
            schedule["fee_schedule_version"],
            "taker",
            schedule["taker_rate"],
            quote_currency,
        ]));
    }
    let exit_schedules = schedules
        .values()
        .filter(|schedule| covers(schedule, exit_timestamp_ms))
        .collect::<Vec<_>>();
    if exit_schedules.len() != 1 {
        return None;
    }
    let schedule = exit_schedules[0];
    if exit_fills.iter().any(|fill| {
        fill["paper_exchange_fee_schedule_id"].as_str() != schedule["fee_schedule_id"].as_str()
            || fill["paper_exchange_fee_schedule_version"].as_str()
                != schedule["fee_schedule_version"].as_str()
    }) {
        return None;
    }
    Some(serde_json::json!({
        "schema_version": 1,
        "fee_schedules": schedules.values().collect::<Vec<_>>(),
        "exit_fee_schedule_ref": {
            "timestamp_ms": exit_timestamp_ms,
            "fee_schedule_id": schedule["fee_schedule_id"],
            "fee_schedule_version": schedule["fee_schedule_version"],
            "exit_order_class": "taker",
            "applied_rate": schedule["taker_rate"],
            "fee_currency": quote_currency,
            "fee_currency_conversion": serde_json::Value::Null,
        },
        "quote_observations": quote_observations,
    }))
}

fn size_aware_net_excursion_metrics(
    position: &TraderPosition,
    quotes: &[serde_json::Value],
    fee_attribution: &serde_json::Value,
    realized_net_pnl_at_close: f64,
) -> serde_json::Value {
    let unavailable = |reason: &str| {
        serde_json::json!({
            "net_executable_mfe_percent":null,
            "net_executable_mae_percent":null,
            "net_mfe_quote_amount":null,
            "net_mae_quote_amount":null,
            "net_excursion_status":"unavailable",
            "net_excursion_missing_reason":reason
        })
    };
    if fee_attribution["quote_observations"].as_array().is_none()
        || fee_attribution["quote_observations"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        return unavailable("source_backed_path_fee_schedule_attribution_incomplete");
    }
    let quote_fee_rates = fee_attribution["quote_observations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|observation| Some((observation[0].as_u64()?, observation[4].as_f64()?)))
        .collect::<std::collections::BTreeMap<_, _>>();
    if quote_fee_rates.len()
        != fee_attribution["quote_observations"]
            .as_array()
            .unwrap()
            .len()
        || quotes.is_empty()
    {
        return unavailable("path_quote_fee_schedule_identity_incomplete");
    }
    let mut net_observations = Vec::with_capacity(quotes.len());
    for quote in quotes {
        let Some(timestamp) = quote["timestamp"].as_u64() else {
            return unavailable("path_sample_timestamp_missing");
        };
        let (
            Some(quantity),
            Some(entry_price),
            Some(remaining_entry_fees),
            Some(realized_pnl),
            Some(entry_notional),
        ) = (
            quote["signed_quantity"].as_f64(),
            quote["average_entry_price"].as_f64(),
            quote["remaining_entry_fees"].as_f64(),
            quote["realized_pnl_before_close"].as_f64(),
            quote["initial_entry_notional"].as_f64(),
        )
        else {
            return unavailable("sample_position_size_or_cost_basis_missing");
        };
        let Some(exit_fee_rate) = quote_fee_rates.get(&timestamp).copied() else {
            return unavailable("sample_fee_schedule_not_source_resolved");
        };
        let executable_price = if quantity > 0.0 {
            quote["bid"].as_f64()
        } else {
            quote["ask"].as_f64()
        };
        let Some(executable_price) = executable_price else {
            return unavailable("sample_executable_close_side_missing");
        };
        if !quantity.is_finite()
            || quantity.abs() <= 1e-12
            || !entry_price.is_finite()
            || entry_price <= 0.0
            || !remaining_entry_fees.is_finite()
            || remaining_entry_fees < 0.0
            || !realized_pnl.is_finite()
            || !entry_notional.is_finite()
            || entry_notional <= 0.0
            || !executable_price.is_finite()
            || executable_price <= 0.0
            || !exit_fee_rate.is_finite()
            || exit_fee_rate < 0.0
        {
            return unavailable("sample_position_or_cost_values_invalid");
        }
        let open_gross_pnl = (executable_price - entry_price) * quantity;
        let counterfactual_exit_fee = quantity.abs() * executable_price * exit_fee_rate;
        let net_pnl =
            realized_pnl + open_gross_pnl - remaining_entry_fees - counterfactual_exit_fee;
        let net_return_percent = net_pnl / entry_notional * 100.0;
        if !net_pnl.is_finite() || !net_return_percent.is_finite() {
            return unavailable("sample_net_excursion_non_finite");
        }
        net_observations.push((timestamp, net_pnl, net_return_percent));
    }
    let Some(best) = net_observations.iter().copied().reduce(|best, candidate| {
        if candidate.2 > best.2 {
            candidate
        } else {
            best
        }
    }) else {
        return unavailable("no_costed_position_samples");
    };
    let worst = net_observations
        .iter()
        .copied()
        .reduce(|worst, candidate| {
            if candidate.2 < worst.2 {
                candidate
            } else {
                worst
            }
        })
        .unwrap();
    let entry_timestamp = position.entry_timestamp_ms;
    let realized_return_percent = (position.initial_entry_notional.is_finite()
        && position.initial_entry_notional > 0.0)
        .then_some(realized_net_pnl_at_close / position.initial_entry_notional * 100.0);
    let profit_capture_percent = (best.1 > 0.0 && realized_net_pnl_at_close.is_finite())
        .then_some(realized_net_pnl_at_close / best.1 * 100.0);
    serde_json::json!({
        "net_executable_mfe_percent":best.2,
        "net_executable_mae_percent":worst.2,
        "net_mfe_quote_amount":best.1,
        "net_mae_quote_amount":worst.1,
        "net_mfe_at_ms":best.0,
        "net_mae_at_ms":worst.0,
        "time_to_net_mfe_ms":(best.0 >= entry_timestamp).then_some(best.0 - entry_timestamp),
        "time_to_net_mae_ms":(worst.0 >= entry_timestamp).then_some(worst.0 - entry_timestamp),
        "realized_net_pnl_quote":realized_net_pnl_at_close,
        "realized_net_return_percent":realized_return_percent,
        "profit_capture_percent":profit_capture_percent,
        "profit_giveback_quote":best.1 - realized_net_pnl_at_close,
        "net_excursion_status":"complete_for_source_costed_samples",
        "net_excursion_resolution":"sampled_executable_bid_ask_and_source_fee_schedule"
    })
}

fn entry_fill_identity_complete(position: &TraderPosition) -> bool {
    let unique_ids = position
        .entry_fill_ids
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let linked_fee_currencies = position
        .entry_fill_links
        .iter()
        .filter_map(|fill| fill.fee_currency.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let recorded_fee_currencies = position
        .entry_fee_currencies
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    !position.entry_fill_ids.is_empty()
        && unique_ids.len() == position.entry_fill_ids.len()
        && position.entry_fill_costs_complete
        && !position.entry_fee_currencies.is_empty()
        && linked_fee_currencies == recorded_fee_currencies
        && position.entry_fill_links.len() == position.entry_fill_ids.len()
        && position
            .entry_fill_ids
            .iter()
            .all(|fill_id| stable_pm_exit_fill_id(fill_id))
        && position.entry_fill_links.iter().all(|fill| {
            unique_ids.contains(&fill.fill_id)
                && !fill.client_order_id.trim().is_empty()
                && !fill.symbol.trim().is_empty()
                && matches!(fill.side.as_str(), "buy" | "sell")
                && fill.quantity.is_finite()
                && fill.quantity > 0.0
                && fill.execution_price.is_finite()
                && fill.execution_price > 0.0
                && fill.fee_known
                && fill.fee_amount.is_some_and(f64::is_finite)
                && fill
                    .fee_currency
                    .as_deref()
                    .is_some_and(|currency| !currency.trim().is_empty())
        })
}

fn price_path_excursion_evidence(
    position: &TraderPosition,
    exit_observed_at_ms: u64,
) -> serde_json::Value {
    let mut evidence = price_path_excursion_evidence_for_samples(
        &position.price_path,
        position.price_path_total_samples,
        position.price_path_truncated,
        position.price_path_restart_interrupted,
        position.average_entry_price,
        position.quantity,
        position.entry_timestamp_ms,
        exit_observed_at_ms,
    );
    evidence["threshold_crossings"] =
        serde_json::Value::Array(position.price_path_threshold_crossings.clone());
    evidence["threshold_crossing_evidence_status"] =
        serde_json::json!(if position.price_path_threshold_crossings.is_empty() {
            "no_source_backed_threshold_crossing_recorded"
        } else {
            "observed_with_unverified_fee_schedule"
        });
    evidence["event_driven_gross_mfe_percent"] =
        serde_json::json!(position.price_path_gross_mfe_percent);
    evidence["event_driven_gross_mae_percent"] =
        serde_json::json!(position.price_path_gross_mae_percent);
    let gross_mfe_at_ms = position
        .price_path_gross_mfe_at_ms
        .or_else(|| evidence["gross_mfe_at_ms"].as_u64());
    let gross_mae_at_ms = position
        .price_path_gross_mae_at_ms
        .or_else(|| evidence["gross_mae_at_ms"].as_u64());
    evidence["gross_mfe_at_ms"] = serde_json::json!(gross_mfe_at_ms);
    evidence["gross_mae_at_ms"] = serde_json::json!(gross_mae_at_ms);
    evidence["time_to_gross_mfe_ms"] = serde_json::json!(
        gross_mfe_at_ms
            .filter(|timestamp| *timestamp >= position.entry_timestamp_ms)
            .map(|timestamp| timestamp - position.entry_timestamp_ms)
    );
    evidence["time_to_gross_mae_ms"] = serde_json::json!(
        gross_mae_at_ms
            .filter(|timestamp| *timestamp >= position.entry_timestamp_ms)
            .map(|timestamp| timestamp - position.entry_timestamp_ms)
    );
    evidence["net_mfe_percent"] = serde_json::Value::Null;
    evidence["net_mae_percent"] = serde_json::Value::Null;
    evidence["net_excursion_status"] =
        serde_json::json!("unavailable_until_sample_size_and_partial_fill_costs_are_attributed");
    evidence["event_driven_sample_count"] =
        serde_json::json!(position.price_path_event_sample_count);
    evidence["event_driven_maximum_gap_ms"] =
        serde_json::json!(position.price_path_event_maximum_gap_ms);
    let event_metrics_complete =
        position.price_path_event_metrics_complete && !position.price_path_restart_interrupted;
    evidence["event_driven_metrics_complete"] = serde_json::json!(event_metrics_complete);
    evidence["event_driven_metrics_attribution"] = serde_json::json!(if event_metrics_complete {
        "fresh_source_identity_within_one_second_cadence"
    } else {
        "incomplete_or_unverified_source_cadence"
    });
    // Post-exit continuation belongs to the exact active source/path epoch at
    // close. Keep it explicit instead of trying to infer it from the set of
    // epochs retained across earlier process restarts.
    evidence["active_path_epoch"] = serde_json::json!(position.price_path_epoch);
    let identity = position.lifecycle_identity.as_ref();
    let identity_complete = identity.is_some_and(|identity| {
        identity.schema_version == 1
            && !identity.trade_id.trim().is_empty()
            && !identity.episode_id.trim().is_empty()
            && !identity.opportunity_id.trim().is_empty()
            && position.trade_id.as_deref() == Some(identity.trade_id.as_str())
            && entry_fill_identity_complete(position)
    });
    let mut missing_coverage = evidence["missing_coverage"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !event_metrics_complete {
        missing_coverage.push(serde_json::json!("event_driven_excursion_incomplete"));
    }
    let active_epoch_matches = position.price_path_epoch.as_deref().is_some_and(|active| {
        position
            .price_path
            .last()
            .and_then(|sample| sample.epoch.as_deref())
            == Some(active)
    });
    if !active_epoch_matches {
        missing_coverage.push(serde_json::json!("active_path_epoch_mismatch_or_missing"));
    }
    let continuity_complete = evidence["complete"].as_bool() == Some(true) && active_epoch_matches;
    if !identity_complete {
        missing_coverage.push(serde_json::json!(
            "position_trade_identity_or_entry_fills_missing"
        ));
    }
    evidence["continuity_complete"] = serde_json::json!(continuity_complete);
    evidence["complete"] = serde_json::json!(continuity_complete && identity_complete);
    evidence["missing_coverage"] = serde_json::Value::Array(missing_coverage);
    let initial_risk_complete = position
        .initial_risk_reference
        .as_ref()
        .is_some_and(|risk| {
            risk.schema_version == 1
                && risk.status == "complete"
                && risk
                    .quote_amount
                    .is_some_and(|amount| amount.is_finite() && amount > 0.0)
                && risk
                    .quote_currency
                    .as_deref()
                    .is_some_and(|currency| !currency.is_empty())
                && !risk.fill_ids.is_empty()
        });
    evidence["identity_complete"] = serde_json::json!(identity_complete);
    evidence["trade_id"] = serde_json::json!(position.trade_id);
    evidence["source_episode_id"] =
        serde_json::json!(identity.map(|identity| &identity.episode_id));
    evidence["opportunity_id"] =
        serde_json::json!(identity.map(|identity| &identity.opportunity_id));
    evidence["initial_risk_complete"] = serde_json::json!(initial_risk_complete);
    let mut policy_evaluation_blockers = Vec::new();
    if !continuity_complete {
        policy_evaluation_blockers.push("executable_price_path_incomplete");
    }
    if !identity_complete {
        policy_evaluation_blockers.push("position_trade_identity_or_entry_fills_missing");
    }
    if !initial_risk_complete {
        policy_evaluation_blockers.push("authoritative_initial_risk_missing_or_incomplete");
    }
    evidence["policy_evaluation_eligible"] =
        serde_json::json!(evidence["complete"].as_bool() == Some(true) && initial_risk_complete);
    evidence["policy_evaluation_blockers"] = serde_json::json!(policy_evaluation_blockers);
    evidence
}

fn price_path_excursion_evidence_for_samples(
    price_path: &[TradePriceSample],
    total_sample_count: u64,
    path_truncated: bool,
    restart_interrupted: bool,
    entry_price: f64,
    signed_quantity: f64,
    entry_timestamp_ms: u64,
    exit_observed_at_ms: u64,
) -> serde_json::Value {
    let is_long = signed_quantity > 0.0;
    let mut excursions = Vec::with_capacity(price_path.len());
    let mut missing = Vec::new();
    if entry_timestamp_ms == 0 {
        missing.push("entry_timestamp_unknown");
    }
    if price_path.is_empty() {
        missing.push("price_path_empty");
    }
    if path_truncated {
        missing.push("price_path_retention_truncated");
    }
    if restart_interrupted {
        missing.push("price_path_restart_interrupted");
    }
    if total_sample_count > price_path.len() as u64 {
        missing.push("price_path_has_unretained_samples");
    }
    let mut maximum_gap_ms = 0_u64;
    let mut freshness_unknown_samples = 0_usize;
    let mut stale_samples = 0_usize;
    let mut invalid_quote_samples = 0_usize;
    let mut non_monotonic = false;
    let mut sequence_discontinuities = 0_usize;
    let mut unknown_sequence_samples = 0_usize;
    let mut missing_epoch_samples = 0_usize;
    let mut path_epochs = std::collections::BTreeSet::new();
    let mut quote_source_epochs = std::collections::BTreeSet::new();
    let mut missing_quote_identity_samples = 0_usize;

    for (index, sample) in price_path.iter().enumerate() {
        if index > 0 {
            let previous = &price_path[index - 1];
            if sample.timestamp <= previous.timestamp {
                non_monotonic = true;
            } else {
                maximum_gap_ms = maximum_gap_ms.max(sample.timestamp - previous.timestamp);
            }
            if previous.sequence == 0 || sample.sequence == 0 {
                unknown_sequence_samples += 1;
            } else if sample.sequence != previous.sequence.saturating_add(1) {
                sequence_discontinuities += 1;
            }
        }
        if sample.sequence == 0 {
            unknown_sequence_samples += usize::from(index == 0);
        }
        if let Some(epoch) = sample.epoch.as_deref().filter(|epoch| !epoch.is_empty()) {
            path_epochs.insert(epoch.to_owned());
        } else {
            missing_epoch_samples += 1;
        }
        match (
            sample.quote_source_system.as_deref(),
            sample.quote_source_epoch.as_deref(),
            sample.quote_source_cursor,
            sample.quote_source_record_id.as_deref(),
        ) {
            (Some(system), Some(epoch), Some(cursor), Some(record_id))
                if !system.trim().is_empty()
                    && !epoch.trim().is_empty()
                    && cursor > 0
                    && !record_id.trim().is_empty() =>
            {
                quote_source_epochs.insert(format!("{system}:{epoch}"));
            }
            _ => missing_quote_identity_samples += 1,
        }
        if sample.source_fresh != Some(true)
            || sample.freshness_contract_version != Some(1)
            || sample.freshness_max_age_ms.is_none()
            || sample.source_updated_at_ms.is_none()
        {
            if sample.source_fresh == Some(false) {
                stale_samples += 1;
            } else {
                freshness_unknown_samples += 1;
            }
            continue;
        }
        let executable_price = if is_long { sample.bid } else { sample.ask };
        if !executable_price.is_finite() || executable_price <= 0.0 || entry_price <= 0.0 {
            invalid_quote_samples += 1;
            continue;
        }
        let signed_return_percent = if is_long {
            (executable_price / entry_price - 1.0) * 100.0
        } else {
            (entry_price / executable_price - 1.0) * 100.0
        };
        if signed_return_percent.is_finite() {
            excursions.push((signed_return_percent, sample.timestamp));
        } else {
            invalid_quote_samples += 1;
        }
    }

    if non_monotonic {
        missing.push("price_path_timestamps_not_monotonic");
    }
    if maximum_gap_ms > TRADE_PRICE_PATH_MAX_GAP_MS {
        missing.push("price_path_gap_exceeds_bound");
    }
    if stale_samples > 0 {
        missing.push("stale_source_marks");
    }
    if freshness_unknown_samples > 0 {
        missing.push("source_freshness_unknown");
    }
    if invalid_quote_samples > 0 {
        missing.push("invalid_executable_quotes");
    }
    if unknown_sequence_samples > 0 {
        missing.push("path_sequence_unknown");
    }
    if sequence_discontinuities > 0 {
        missing.push("path_sequence_discontinuity");
    }
    if missing_epoch_samples > 0 {
        missing.push("path_epoch_missing");
    }
    if path_epochs.len() > 1 {
        missing.push("path_spans_multiple_epochs");
    }
    if missing_quote_identity_samples > 0 {
        missing.push("quote_source_identity_missing");
    }
    if quote_source_epochs.len() > 1 {
        missing.push("quote_source_spans_multiple_epochs");
    }

    let first_timestamp = price_path.first().map(|sample| sample.timestamp);
    let last_timestamp = price_path.last().map(|sample| sample.timestamp);
    if first_timestamp.is_some_and(|first| {
        first < entry_timestamp_ms
            || first.saturating_sub(entry_timestamp_ms) > TRADE_PRICE_PATH_MAX_GAP_MS
    }) {
        missing.push("entry_to_first_sample_gap_exceeds_bound");
    }
    if last_timestamp.is_some_and(|last| {
        last > exit_observed_at_ms
            || exit_observed_at_ms.saturating_sub(last) > TRADE_PRICE_PATH_MAX_GAP_MS
    }) {
        missing.push("last_sample_to_exit_gap_exceeds_bound");
    }

    let gross_mfe = excursions.iter().copied().reduce(|best, candidate| {
        if candidate.0 > best.0 {
            candidate
        } else {
            best
        }
    });
    let gross_mae = excursions.iter().copied().reduce(|worst, candidate| {
        if candidate.0 < worst.0 {
            candidate
        } else {
            worst
        }
    });
    let first_positive_at_ms = excursions
        .iter()
        .find(|(return_percent, _)| *return_percent > 0.0)
        .map(|(_, timestamp)| *timestamp);
    serde_json::json!({
        "schema_version": 1,
        "sampling_interval_ms": TRADE_PRICE_PATH_SAMPLE_INTERVAL_MS,
        "maximum_allowed_gap_ms": TRADE_PRICE_PATH_MAX_GAP_MS,
        "retained_sample_count": price_path.len(),
        "total_sample_count": total_sample_count.max(price_path.len() as u64),
        "source_fresh_sample_count": excursions.len(),
        "source_stale_sample_count": stale_samples,
        "source_freshness_unknown_sample_count": freshness_unknown_samples,
        "invalid_quote_sample_count": invalid_quote_samples,
        "maximum_observed_gap_ms": maximum_gap_ms,
        "sequence_discontinuity_count": sequence_discontinuities,
        "unknown_sequence_sample_count": unknown_sequence_samples,
        "missing_epoch_sample_count": missing_epoch_samples,
        "path_epochs": path_epochs,
        "first_sample_at_ms": first_timestamp,
        "last_sample_at_ms": last_timestamp,
        "gross_executable_mfe_percent": gross_mfe.map(|(value, _)| value),
        "gross_executable_mae_percent": gross_mae.map(|(value, _)| value),
        "gross_mfe_at_ms": gross_mfe.map(|(_, timestamp)| timestamp),
        "gross_mae_at_ms": gross_mae.map(|(_, timestamp)| timestamp),
        "time_to_gross_mfe_ms": gross_mfe
            .filter(|(_, timestamp)| *timestamp >= entry_timestamp_ms)
            .map(|(_, timestamp)| timestamp - entry_timestamp_ms),
        "time_to_gross_mae_ms": gross_mae
            .filter(|(_, timestamp)| *timestamp >= entry_timestamp_ms)
            .map(|(_, timestamp)| timestamp - entry_timestamp_ms),
        "first_positive_executable_return_at_ms": first_positive_at_ms,
        "time_to_first_positive_executable_return_ms": first_positive_at_ms
            .filter(|timestamp| *timestamp >= entry_timestamp_ms)
            .map(|timestamp| timestamp - entry_timestamp_ms),
        "net_executable_mfe_percent": null,
        "net_executable_mae_percent": null,
        "net_excursion_status": "unavailable_until_sample_size_and_partial_fill_costs_are_attributed",
        "fee_adjusted_mfe_mae_status": "not_computed_without_path_level_execution_costs",
        "complete": missing.is_empty(),
        "missing_coverage": missing,
    })
}

fn stable_pm_exit_fill_id(value: &str) -> bool {
    value
        .strip_prefix("pm-fill:v1:")
        .and_then(|identity| identity.split_once(':'))
        .is_some_and(|(epoch, sequence)| {
            !epoch.trim().is_empty() && sequence.parse::<u64>().is_ok()
        })
}

fn realized_r_evidence(
    position: &TraderPosition,
    symbol: &str,
    trade_closed: bool,
    cumulative_realized_pnl: f64,
    fee_currency: Option<&str>,
    fee_coverage_complete: bool,
) -> serde_json::Value {
    let expected_quote = symbol
        .split_once('-')
        .map(|(_, quote)| quote)
        .filter(|quote| !quote.trim().is_empty());
    let reference = position.initial_risk_reference.as_ref();
    let quote_amount = reference
        .and_then(|reference| reference.quote_amount)
        .filter(|amount| amount.is_finite() && *amount > 0.0);
    let quote_currency = reference.and_then(|reference| reference.quote_currency.as_deref());
    let identity_complete = position
        .lifecycle_identity
        .as_ref()
        .is_some_and(|identity| {
            identity.schema_version == 1
                && !identity.episode_id.trim().is_empty()
                && !identity.opportunity_id.trim().is_empty()
                && position.trade_id.as_deref() == Some(identity.trade_id.as_str())
        });
    let eligible = trade_closed
        && cumulative_realized_pnl.is_finite()
        && fee_coverage_complete
        && fee_currency == expected_quote
        && identity_complete
        && reference.is_some_and(|reference| {
            reference.schema_version == 1
                && reference.status == "complete"
                && quote_amount.is_some()
                && expected_quote.is_some()
                && quote_currency == expected_quote
                && !reference.fill_ids.is_empty()
                && reference
                    .fill_ids
                    .iter()
                    .all(|fill_id| position.entry_fill_ids.contains(fill_id))
                && reference.fill_ids.len() == position.entry_fill_ids.len()
                && entry_fill_identity_complete(position)
        });
    let mut missing_coverage = Vec::new();
    if !trade_closed {
        missing_coverage.push("trade_not_closed");
    } else {
        if !identity_complete {
            missing_coverage.push("canonical_trade_episode_identity_missing_or_mismatched");
        }
        if !fee_coverage_complete || fee_currency != expected_quote {
            missing_coverage.push("known_quote_currency_entry_exit_fees_incomplete");
        }
        if !reference.is_some_and(|reference| {
            reference.schema_version == 1
                && reference.status == "complete"
                && quote_amount.is_some()
                && quote_currency == expected_quote
                && !reference.fill_ids.is_empty()
                && reference.fill_ids.len() == position.entry_fill_ids.len()
                && reference
                    .fill_ids
                    .iter()
                    .all(|fill_id| position.entry_fill_ids.contains(fill_id))
                && entry_fill_identity_complete(position)
        }) {
            missing_coverage
                .push("authoritative_initial_risk_or_entry_fills_missing_or_mismatched");
        }
    }
    serde_json::json!({
        "schema_version": 1,
        "status": if eligible { "complete" } else if trade_closed { "unavailable" } else { "not_closed" },
        "net_realized_r_multiple": if eligible { Some(cumulative_realized_pnl / quote_amount.unwrap()) } else { None },
        "cumulative_realized_pnl_quote": trade_closed.then_some(cumulative_realized_pnl),
        "initial_risk_quote_amount": quote_amount,
        "quote_currency": quote_currency,
        "expected_quote_currency": expected_quote,
        "fee_coverage_complete": fee_coverage_complete,
        "fee_currency": fee_currency,
        "identity_complete": identity_complete,
        "initial_risk_fill_ids": reference.map(|reference| &reference.fill_ids),
        "missing_coverage": missing_coverage,
    })
}

fn exit_fill_lineage_evidence(
    response: &serde_json::Value,
    expected_client_order_id: Option<&str>,
    expected_symbol: &str,
    expected_side: &str,
) -> serde_json::Value {
    let reported_filled = response["filled_quantity"].as_f64().unwrap_or(f64::NAN);
    let fills = response["fill_evidence"].as_array();
    if reported_filled.is_finite()
        && reported_filled <= 1e-12
        && fills.is_none_or(|rows| rows.is_empty())
    {
        return serde_json::json!({
            "schema_version": 1,
            "expected_client_order_id": expected_client_order_id,
            "expected_symbol": expected_symbol,
            "expected_side": expected_side,
            "coverage_status": "not_applicable",
            "fee_coverage_status": "not_applicable",
            "fill_lineage_complete": true,
            "fees_complete": true,
            "complete": true,
            "exit_fill_ids": [],
            "fills": [],
            "missing_coverage": [],
        });
    }

    let mut missing = Vec::new();
    let expected_client_order_id =
        expected_client_order_id.filter(|value| !value.trim().is_empty());
    if expected_client_order_id.is_none() {
        missing.push("exit_client_order_id_missing");
    }
    let mut output_fills = Vec::new();
    let mut exit_fill_ids = Vec::new();
    let mut seen_fill_ids = std::collections::BTreeSet::new();
    let mut filled_quantity = 0.0;
    let mut known_fee_total = 0.0;
    let mut all_order_links_valid = expected_client_order_id.is_some();
    let mut all_fill_ids_valid = true;
    let mut all_fees_complete = response["fee_complete"].as_bool() == Some(true);
    if !all_fees_complete {
        missing.push("response_fee_completeness_false_or_missing");
    }

    let Some(fills) = fills else {
        missing.push("exit_fill_evidence_missing");
        return serde_json::json!({
            "schema_version": 1,
            "expected_client_order_id": expected_client_order_id,
            "expected_symbol": expected_symbol,
            "expected_side": expected_side,
            "coverage_status": "missing",
            "fee_coverage_status": "missing",
            "fill_lineage_complete": false,
            "fees_complete": false,
            "complete": false,
            "exit_fill_ids": [],
            "fills": [],
            "missing_coverage": missing,
        });
    };
    if fills.is_empty() {
        missing.push("exit_fill_evidence_empty_for_filled_order");
    }

    for fill in fills {
        let fill_id = fill["fill_id"].as_str();
        let valid_fill_id = fill_id.is_some_and(stable_pm_exit_fill_id);
        if !valid_fill_id {
            all_fill_ids_valid = false;
            missing.push("exit_fill_id_missing_or_unsupported");
        }
        let unique_fill_id = fill_id.is_some_and(|id| seen_fill_ids.insert(id.to_owned()));
        if valid_fill_id && !unique_fill_id {
            all_fill_ids_valid = false;
            missing.push("exit_fill_id_duplicate");
        }
        let parent_order_id = fill["parent_order_id"].as_str();
        let client_order_id = fill["client_order_id"].as_str();
        let order_link_valid = expected_client_order_id.is_some_and(|expected| {
            parent_order_id == Some(expected) && client_order_id == Some(expected)
        });
        let market_identity_valid = fill["symbol"].as_str() == Some(expected_symbol)
            && fill["side"].as_str() == Some(expected_side);
        if !order_link_valid {
            all_order_links_valid = false;
            missing.push("exit_fill_order_identity_missing_or_mismatched");
        }
        if !market_identity_valid {
            all_order_links_valid = false;
            missing.push("exit_fill_symbol_or_side_mismatched");
        }
        if order_link_valid && market_identity_valid && valid_fill_id && unique_fill_id {
            exit_fill_ids.push(fill_id.unwrap().to_owned());
        }

        let quantity = fill["quantity"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0);
        let execution_price = fill["execution_price"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0);
        if let Some(quantity) = quantity {
            filled_quantity += quantity;
        } else {
            missing.push("exit_fill_quantity_missing_or_invalid");
        }
        if execution_price.is_none() {
            missing.push("exit_fill_execution_price_missing_or_invalid");
        }

        let raw_fee = fill["fee"].as_f64().filter(|value| value.is_finite());
        let fee_known = fill["fee_known"].as_bool() == Some(true) && raw_fee.is_some();
        let fee_currency = fill["fee_currency"]
            .as_str()
            .filter(|value| !value.trim().is_empty());
        let fee_currency_known = fee_currency.is_some();
        if fee_known {
            known_fee_total += raw_fee.unwrap().abs();
        }
        if !fee_known || !fee_currency_known {
            all_fees_complete = false;
            missing.push(if fee_known {
                "exit_fill_fee_currency_missing"
            } else {
                "exit_fill_fee_amount_unknown"
            });
        }
        let fee_status = match (fee_known, fee_currency_known) {
            (true, true) => "known",
            (true, false) => "currency_unknown",
            _ => "unknown",
        };
        output_fills.push(serde_json::json!({
            "pm_trade_id": fill["id"],
            "fill_id": fill_id,
            "parent_order_id": parent_order_id,
            "client_order_id": client_order_id,
            "symbol": fill["symbol"],
            "side": fill["side"],
            "order_link_status": if order_link_valid && market_identity_valid { "linked" } else { "mismatched" },
            "quantity": quantity,
            "execution_price": execution_price,
            "timestamp_ms": fill["timestamp"],
            "decision_timestamp_ms": fill["decision_timestamp"],
            "decision_price": fill["decision_price"],
            "decision_mid_price": fill["decision_mid_price"],
            "slippage": fill["slippage"],
            "slippage_bps": fill["slippage_bps"],
            "fee_known": fee_known,
            "fee_amount": fee_known.then_some(raw_fee).flatten(),
            "fee_currency": fee_currency,
            "fee_currency_known": fee_currency_known,
            "fee_status": fee_status,
            "paper_exchange_fee_amount": fill["paper_exchange_fee_amount"],
            "paper_exchange_fee_currency": fill["paper_exchange_fee_currency"],
            "paper_exchange_fee_schedule_id": fill["paper_exchange_fee_schedule_id"],
            "paper_exchange_fee_schedule_version": fill["paper_exchange_fee_schedule_version"],
            "paper_exchange_fee_order_class": fill["paper_exchange_fee_order_class"],
            "paper_exchange_fee_schedule_evidence": fill["paper_exchange_fee_schedule_evidence"],
        }));
    }

    let quantity_matches = reported_filled.is_finite()
        && reported_filled >= 0.0
        && (filled_quantity - reported_filled).abs()
            <= 1e-9 * filled_quantity.abs().max(reported_filled.abs()).max(1.0);
    if !quantity_matches {
        missing.push("exit_fill_quantity_does_not_match_response");
    }
    let reported_fee = response["estimated_fee"]
        .as_f64()
        .filter(|value| value.is_finite())
        .map(f64::abs);
    let fee_total_matches = reported_fee.is_some_and(|reported| {
        (known_fee_total - reported).abs()
            <= 1e-9 * known_fee_total.abs().max(reported.abs()).max(1.0)
    });
    if !fee_total_matches {
        all_fees_complete = false;
        missing.push("per_fill_fee_total_does_not_match_response");
    }
    let fill_lineage_complete = all_order_links_valid && all_fill_ids_valid && quantity_matches;
    let fees_complete = all_fees_complete && fill_lineage_complete;
    let coverage_status = if fills.is_empty() {
        "missing"
    } else if fill_lineage_complete {
        "complete"
    } else {
        "incomplete"
    };
    let fee_coverage_status = if fills.is_empty() {
        "missing"
    } else if fees_complete {
        "complete"
    } else {
        "incomplete"
    };
    serde_json::json!({
        "schema_version": 1,
        "expected_client_order_id": expected_client_order_id,
        "expected_symbol": expected_symbol,
        "expected_side": expected_side,
        "coverage_status": coverage_status,
        "fee_coverage_status": fee_coverage_status,
        "fill_lineage_complete": fill_lineage_complete,
        "fees_complete": fees_complete,
        "complete": fill_lineage_complete && fees_complete,
        "reported_filled_quantity": reported_filled.is_finite().then_some(reported_filled),
        "fill_evidence_quantity": filled_quantity,
        "reported_estimated_fee": reported_fee,
        "known_fee_amount_abs_total": known_fee_total,
        "fee_total_matches": fee_total_matches,
        "exit_fill_ids": exit_fill_ids,
        "fills": output_fills,
        "missing_coverage": missing,
    })
}

fn position_exit_audit_payload(
    decision_id: &str,
    observed_at: u64,
    submitted_at: u64,
    symbol: &str,
    reason: &str,
    side: &str,
    order_type: &str,
    response: &serde_json::Value,
    expected_client_order_id: Option<&str>,
    lifecycle_identity: Option<&CanonicalLifecycleIdentity>,
    position: &TraderPosition,
    quantity: f64,
    filled: f64,
    average_price: Option<f64>,
    fee: f64,
    realized_pnl: f64,
    entry_notional: f64,
    return_fraction: f64,
    bid: f64,
    ask: f64,
    submit_response_ms: f64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    exit_decision_context: &serde_json::Value,
) -> serde_json::Value {
    let mid = bid + (ask - bid) * 0.5;
    let exit_fill_evidence =
        exit_fill_lineage_evidence(response, expected_client_order_id, symbol, side);
    let trade_id = lifecycle_identity
        .map(|identity| identity.trade_id.as_str())
        .or(position.trade_id.as_deref())
        .unwrap_or(decision_id);
    let canonical_identity_status = match lifecycle_identity {
        None => "missing",
        Some(identity)
            if identity.schema_version == 1
                && !identity.episode_id.trim().is_empty()
                && !identity.opportunity_id.trim().is_empty()
                && position.trade_id.as_deref() == Some(identity.trade_id.as_str()) =>
        {
            "complete"
        }
        Some(_) => "mismatched",
    };
    let lineage_status = if canonical_identity_status == "complete"
        && entry_fill_identity_complete(position)
        && exit_fill_evidence["complete"].as_bool() == Some(true)
    {
        "complete"
    } else {
        "NeedsAudit"
    };
    let mut payload = serde_json::json!({
        "record_schema_version": 2,
        "decision_id": decision_id,
        "trade_id": trade_id,
        "canonical_lifecycle_identity": lifecycle_identity,
        "canonical_identity_status": canonical_identity_status,
        "lineage_status": lineage_status,
        "exit_client_order_id": expected_client_order_id,
        "exit_fill_evidence": exit_fill_evidence,
        "trade_closed": filled + 1e-12 >= quantity,
        "strategy": position.strategy,
        "stage": format!("exit:{submitted_at}"),
        "timestamp": observed_at,
        "symbol": symbol,
        "status": exit_fill_status(filled, quantity),
        "reason": reason,
        "exit_order_type": order_type,
        "exit_order_quantity": quantity,
        "exit_filled_quantity": filled,
        "exit_average_price": average_price,
        "exit_fees": fee,
        "realized_pnl": realized_pnl,
        "execution_response": response,
        "net_return_percent": (entry_notional > 0.0).then_some(realized_pnl / entry_notional * 100.0),
        "side": side,
        "decision_mid_price": mid,
        "submitted_at": submitted_at,
        "response_received_at": observed_at,
        "submit_response_ms": submit_response_ms,
        "fill_rate": (quantity > 0.0).then_some((filled / quantity).clamp(0.0, 1.0)),
        "implementation_shortfall_bps": average_price.map(|price| if side == "buy" { (price / mid - 1.0) * 10_000.0 } else { (1.0 - price / mid) * 10_000.0 }),
        "fee_bps": (filled > 0.0).then_some(fee / (filled * mid) * 10_000.0),
        "exit_bid": bid,
        "exit_ask": ask,
        "effective_stop_loss_percent": stop_loss_percent,
        "effective_take_profit_percent": take_profit_percent,
        "exit_parameter_provenance": position.exit_parameter_provenance,
        "selected_stop_loss_percent": position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|provenance| provenance["stop_loss"]["selected_percent"].as_f64()),
        "selected_take_profit_percent": position
            .exit_parameter_provenance
            .as_ref()
            .and_then(|provenance| provenance["take_profit"]["selected_percent"].as_f64()),
    });
    let trade_closed = filled + 1e-12 >= quantity;
    let exit_fee_currencies = response["fill_evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|fill| fill["fee_currency"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let fee_currency = (position.entry_fee_currencies.len() == 1
        && exit_fee_currencies.len() == 1
        && position.entry_fee_currencies[0].as_str()
            == *exit_fee_currencies.iter().next().unwrap())
    .then(|| position.entry_fee_currencies[0].as_str());
    payload["realized_r_evidence"] = realized_r_evidence(
        position,
        symbol,
        trade_closed,
        position.realized_pnl + realized_pnl,
        fee_currency,
        exit_fill_evidence["fees_complete"].as_bool() == Some(true)
            && response["fee_complete"].as_bool() == Some(true),
    );
    let identity = position.lifecycle_identity.as_ref();
    payload["price_path"] = serde_json::json!(
        position
            .price_path
            .iter()
            .map(|sample| {
                serde_json::json!({
                    "timestamp": sample.timestamp,
                    "sequence": sample.sequence,
                    "epoch": sample.epoch,
                    "trade_id": position.trade_id,
                    "episode_id": identity.map(|identity| &identity.episode_id),
                    "opportunity_id": identity.map(|identity| &identity.opportunity_id),
                    "bid": sample.bid,
                    "ask": sample.ask,
                    "source_updated_at_ms": sample.source_updated_at_ms,
                    "freshness_contract_version": sample.freshness_contract_version,
                    "freshness_max_age_ms": sample.freshness_max_age_ms,
                    "source_fresh": sample.source_fresh,
                    "quote_source_system": sample.quote_source_system,
                    "quote_source_epoch": sample.quote_source_epoch,
                    "quote_source_cursor": sample.quote_source_cursor,
                    "quote_source_record_id": sample.quote_source_record_id,
                    "fee_schedule_reference": sample.fee_schedule_reference,
                    "signed_quantity": sample.signed_quantity,
                    "average_entry_price": sample.average_entry_price,
                    "remaining_entry_fees": sample.remaining_entry_fees,
                    "realized_pnl_before_close": sample.realized_pnl_before_close,
                    "initial_entry_notional": sample.initial_entry_notional,
                })
            })
            .collect::<Vec<_>>()
    );
    payload["price_path_evidence"] = price_path_excursion_evidence(position, observed_at);
    let executable_quotes = payload["price_path"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let entry_fill_links_full = serde_json::json!(position.entry_fill_links);
    payload["counterfactual_exit_fee_attribution"] = counterfactual_exit_fee_attribution(
        symbol,
        observed_at,
        &entry_fill_links_full,
        &payload["exit_fill_evidence"],
        &executable_quotes,
    )
    .unwrap_or(serde_json::Value::Null);
    let realized_net_pnl_at_close = position.realized_pnl + realized_pnl;
    let net_excursion = size_aware_net_excursion_metrics(
        position,
        &executable_quotes,
        &payload["counterfactual_exit_fee_attribution"],
        realized_net_pnl_at_close,
    );
    if let (Some(target), Some(source)) = (
        payload["price_path_evidence"].as_object_mut(),
        net_excursion.as_object(),
    ) {
        target.extend(
            source
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
    let actual_entry_notional = position.initial_entry_notional;
    payload["realized_net_pnl_quote"] = serde_json::json!(realized_net_pnl_at_close);
    payload["realized_net_return_percent"] = serde_json::json!(
        (actual_entry_notional.is_finite() && actual_entry_notional > 0.0)
            .then_some(realized_net_pnl_at_close / actual_entry_notional * 100.0)
    );
    payload["price_path_evidence"]["net_excursion_complete"] = serde_json::json!(
        net_excursion["net_excursion_status"] == "complete_for_source_costed_samples"
            && payload["price_path_evidence"]["complete"] == true
    );
    if payload["price_path_evidence"]["net_excursion_complete"] != true
        && payload["price_path_evidence"]["net_excursion_missing_reason"].is_null()
    {
        payload["price_path_evidence"]["net_excursion_missing_reason"] =
            serde_json::json!("source_price_path_incomplete");
    }
    payload["entry_context"] = serde_json::json!({
        "trade_id": trade_id,
        "strategy_decision": position.strategy_decision,
        "average_price": position.average_entry_price,
        "fees": position.entry_fees,
        "initial_entry_notional": position.initial_entry_notional,
        "total_entry_fees_paid": position.total_entry_fees_paid,
        "total_fees_paid": position.total_fees_paid + fee,
        "learning_context": position.entry_context,
        "timestamp_ms": position.entry_timestamp_ms,
        "duration_ms": (position.entry_timestamp_ms > 0).then_some(observed_at.saturating_sub(position.entry_timestamp_ms)),
        "quantity": position.quantity.abs(),
        "entry_fill_ids": position.entry_fill_ids,
        "entry_fill_links": entry_fill_links_full,
        "entry_fee_currencies": position.entry_fee_currencies,
        "entry_fill_costs_complete": position.entry_fill_costs_complete,
        "initial_risk_reference": position.initial_risk_reference,
        "exit_parameter_provenance": position.exit_parameter_provenance,
        "lifecycle_identity": lifecycle_identity.or(position.lifecycle_identity.as_ref()),
    });
    payload["exit_decision_context"] = exit_decision_context.clone();
    payload["exit_rule_trace"] = serde_json::json!({
        "reason": reason,
        "net_open_pnl": return_fraction * entry_notional,
        "net_return_fraction": return_fraction,
        "stop_loss_percent": stop_loss_percent,
        "take_profit_percent": take_profit_percent,
        "entry_notional": entry_notional,
        "entry_average_price": position.average_entry_price,
        "entry_fees": position.entry_fees,
        "observed_bid": bid,
        "observed_ask": ask,
    });
    let protection = profit_protection_parameters(position);
    payload["exit_rule_trace"]["profit_protection"] = serde_json::json!({
        "activation_percent": protection.activation_percent,
        "giveback_percent": protection.giveback_percent,
        "minimum_lock_percent": protection.minimum_lock_percent,
        "peak_return_percent": position.profit_protection_peak_return_percent,
        "triggered": reason == "profit-protection",
        "learning_profile_id": position.strategy_decision.as_ref()
            .and_then(|decision| decision.get("learning_profile_id")),
        "learning_profile_version": position.strategy_decision.as_ref()
            .and_then(|decision| decision.get("learning_profile_version")),
        "learned_exit_protection_policy": position.strategy_decision.as_ref()
            .and_then(|decision| decision.get("learned_exit_protection_policy")),
    });
    payload
}

fn queue_post_exit_observation(
    settings: &mut Settings,
    payload: &serde_json::Value,
    now: u64,
) -> Option<String> {
    let reason = payload["reason"].as_str().unwrap_or_default();
    // Every terminal exit starts the same independent post-exit observation
    // lifecycle, including manual and strategy-managed reasons. Partial fills
    // remain open positions and therefore do not enqueue a closed-path job.
    if payload["trade_closed"].as_bool() != Some(true) {
        return None;
    }
    let Some(exit_price) = payload["exit_average_price"]
        .as_f64()
        .filter(|value| *value > 0.0)
    else {
        return None;
    };
    // A lifecycle identity marked complete is the authoritative key for path
    // retention. Do not let a decision ID alias the canonical trade's path.
    let payload_trade_id = payload["trade_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty());
    let lifecycle_trade_id = payload["canonical_lifecycle_identity"]["trade_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty());
    let trade_id = if payload["canonical_identity_status"].as_str() == Some("complete")
        && payload["canonical_lifecycle_identity"]["schema_version"].as_u64() == Some(1)
    {
        let Some(lifecycle_trade_id) = lifecycle_trade_id else {
            return None;
        };
        lifecycle_trade_id
    } else if let Some(payload_trade_id) = payload_trade_id {
        payload_trade_id
    } else {
        return None;
    };
    let direction = if payload["side"].as_str() == Some("sell") {
        1.0
    } else {
        -1.0
    };
    let strategy_horizon_ms =
        payload["exit_parameter_provenance"]["maximum_holding_duration"]["effective_ms"]
            .as_u64()
            .zip(payload["entry_context"]["timestamp_ms"].as_u64())
            .map(|(maximum_hold_ms, entry_at_ms)| {
                maximum_hold_ms.saturating_sub(now.saturating_sub(entry_at_ms))
            })
            .unwrap_or(0);
    let target_horizon_ms = POST_EXIT_OBSERVATION_HORIZON_MS
        .max(strategy_horizon_ms)
        .min(30 * 24 * 60 * 60 * 1_000);
    let event_id = format!("exit-timing:{trade_id}");
    if settings
        .post_exit_observations
        .iter()
        .any(|item| item["event_id"] == event_id)
    {
        return Some(event_id);
    }
    settings.post_exit_observations.push(serde_json::json!({
        "event_id": event_id.clone(),
        "decision_id": payload["decision_id"],
        "trade_id": trade_id,
        "symbol": payload["symbol"],
        "strategy": payload["strategy"],
        "reason": reason,
        "side": payload["side"],
        "direction": direction,
        "exit_price": exit_price,
        "exit_return_percent": payload["net_return_percent"],
        "exit_fees": payload["exit_fees"],
        "exit_filled_quantity": payload["exit_filled_quantity"],
        "effective_stop_loss_percent": payload["effective_stop_loss_percent"],
        "effective_take_profit_percent": payload["effective_take_profit_percent"],
        "pre_exit_price_path": payload["price_path"],
        "pre_exit_price_path_evidence": payload["price_path_evidence"],
        "counterfactual_exit_fee_attribution": payload["counterfactual_exit_fee_attribution"],
        "exit_fill_evidence": payload["exit_fill_evidence"],
        "realized_r_evidence": payload["realized_r_evidence"],
        "canonical_lifecycle_identity": payload["canonical_lifecycle_identity"],
        "exit_parameter_provenance": payload["exit_parameter_provenance"],
        "canonical_identity_status": payload["canonical_identity_status"],
        "lineage_status": payload["lineage_status"],
        "independent_reconciliation": payload["independent_reconciliation"],
        "exit_timestamp_ms": now,
        "observe_at_ms": now.saturating_add(target_horizon_ms),
        "horizon_source": if target_horizon_ms > POST_EXIT_OBSERVATION_HORIZON_MS { "remaining_strategy_holding_horizon" } else { "minimum_sixty_minute_horizon" },
        "original_entry_notional": payload["entry_context"]["initial_entry_notional"],
        "realized_net_pnl_at_close": payload["realized_net_pnl_quote"],
        "realized_gross_pnl_at_close": payload["realized_net_pnl_quote"].as_f64()
            .zip(payload["entry_context"]["total_fees_paid"].as_f64())
            .map(|(net, fees)| net + fees),
        "total_fees_at_close": payload["entry_context"]["total_fees_paid"],
        "required_checkpoint_offsets_ms": POST_EXIT_INITIAL_CHECKPOINTS_MS,
        "observed_checkpoint_offsets_ms": [],
        "missed_checkpoint_offsets_ms": [],
        "next_sample_at_ms": now.saturating_add(POST_EXIT_INITIAL_CHECKPOINTS_MS[0]),
        "price_path": [],
        "price_path_bytes": 0,
        "entry_context": payload["entry_context"],
        "strategy_decision": payload["entry_context"]["strategy_decision"],
        "learning_context": payload["entry_context"]["learning_context"]
    }));
    Some(event_id)
}

async fn durably_checkpoint_post_exit_observation(state: &AutoTraderState, event_id: &str) {
    if let Err(error) = persist_settings_snapshot_durable(state).await {
        // The fill/close is already authoritative. Keep the in-memory tracker
        // queued for the normal coalescing writer and fail What-if closed until
        // its durable sample rows exist; never roll back the completed trade.
        crate::service_log!(
            "ERROR",
            "Could not durably checkpoint post-exit tracker {event_id}; tracker retained for retry: {}",
            error.1
        );
    }
}

fn exit_fill_status(filled: f64, quantity: f64) -> &'static str {
    if filled + 1e-12 >= quantity {
        "filled"
    } else if filled > 0.0 {
        "partially_filled_closed"
    } else {
        "expired_or_cancelled"
    }
}

fn new_position_exit_order(
    timestamp: u64,
    symbol: &str,
    side: &str,
    reason: &str,
    position: &TraderPosition,
    quantity: f64,
    notional: f64,
) -> TraderOrder {
    let scout_assignment = position
        .strategy_decision
        .as_ref()
        .and_then(|decision| decision.get("scout_execution_assignment"))
        .cloned();
    let revalidation_snapshot = scout_assignment.as_ref().and_then(|assignment| {
        Some(RestingOrderRevalidationSnapshot {
            symbol: symbol.to_owned(),
            strategy: position.strategy.as_deref()?.to_owned(),
            direction: assignment["direction"].as_str()?.to_owned(),
            signal_timestamp_ms: assignment["source_signal"]["timestamp"].as_u64()?,
            opportunity_id: position
                .lifecycle_identity
                .as_ref()
                .map(|identity| identity.opportunity_id.clone()),
            profile_id: assignment["profile_id"].as_str().map(str::to_owned),
            profile_version: assignment["profile_version"].as_u64(),
            execution_profile_id: Some("scout-paper-arm-exit:v1".into()),
            execution_profile_version: Some(1),
            parameter_hash: assignment["profile_id"].as_str().map(str::to_owned),
            event_identity_version: None,
            event_id: assignment["source_insight_event_id"]
                .as_str()
                .map(str::to_owned),
            episode_id: None,
            submission_request: None,
            submission_recovery_context: Some(serde_json::json!({
                "schema_version":1,
                "signal":{"strategy_decision":{"scout_execution_assignment":assignment}}
            })),
        })
    });
    TraderOrder {
        timestamp,
        triggered_at: None,
        symbol: symbol.to_owned(),
        side: side.to_owned(),
        order_type: if position.exploratory && matches!(reason, "take-profit" | "profit-protection")
        {
            "PostOnlyLimit · exit".into()
        } else {
            "Ioc".into()
        },
        purpose: reason.into(),
        exploratory: position.exploratory,
        strategy: Some(
            position
                .strategy
                .clone()
                .unwrap_or_else(|| "unattributed".into()),
        ),
        // Link the protective exit to the decision that opened this position.
        decision_id: position.entry_decision_id.clone(),
        revalidation_snapshot,
        strength: 0.0,
        ioc_fallback_for: None,
        quantity,
        filled_quantity: 0.0,
        fill_rate: 0.0,
        average_price: None,
        fees_paid: 0.0,
        reserved_notional: notional,
        execution_order_id: None,
        processed_fill_trade_ids: Vec::new(),
        learning_context: None,
        book_bid_depth_10bps: None,
        book_ask_depth_10bps: None,
        book_depth_imbalance_10bps: None,
        estimated_sweep_bps: None,
        estimated_ioc_all_in_bps: None,
        decision_bid: None,
        decision_ask: None,
        decision_mid: None,
        decision_mark: None,
        submitted_limit_price: None,
        target_price: None,
        horizon_take_profit_percent: None,
        limit_to_mid_bps: None,
        limit_to_crossing_quote_bps: None,
        expires_at: None,
        failure_reason: None,
        stage_timings_ms: BTreeMap::new(),
        status: "submitting".into(),
        realized_pnl: 0.0,
        strategy_realized_pnl: None,
        strategy_realized_pnl_today: None,
        strategy_realized_pnl_day: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trade_price_path_samples_no_slower_than_one_second_when_events_arrive() {
        assert!(trade_price_path_sample_due(None, 0, 1_000));
        assert!(!trade_price_path_sample_due(Some(1_000), 0, 1_999));
        assert!(trade_price_path_sample_due(Some(1_000), 0, 2_000));
        assert!(!trade_price_path_sample_due(Some(2_000), 0, 1_000));
    }

    #[test]
    fn trade_price_path_starts_coarse_sampling_early_to_hold_the_sixty_second_gap_bound() {
        let entry = 10_000_u64;
        let fine_boundary = entry + TRADE_PRICE_PATH_FINE_WINDOW_MS;
        let last_fine_sample = fine_boundary - 1_000;
        assert_eq!(
            trade_price_path_interval_ms(entry, last_fine_sample),
            TRADE_PRICE_PATH_SAMPLE_INTERVAL_MS
        );
        assert!(trade_price_path_sample_due(
            Some(last_fine_sample),
            entry,
            fine_boundary
        ));
        assert_eq!(
            trade_price_path_interval_ms(entry, fine_boundary),
            TRADE_PRICE_PATH_COARSE_INTERVAL_MS
        );
        assert!(!trade_price_path_sample_due(
            Some(fine_boundary),
            entry,
            fine_boundary + TRADE_PRICE_PATH_COARSE_INTERVAL_MS
                - TRADE_PRICE_PATH_COARSE_SAMPLE_LEAD_MS
                - 1
        ));
        assert!(trade_price_path_sample_due(
            Some(fine_boundary),
            entry,
            fine_boundary + TRADE_PRICE_PATH_COARSE_INTERVAL_MS
                - TRADE_PRICE_PATH_COARSE_SAMPLE_LEAD_MS
        ));
        let multi_day = entry + 3 * 86_400_000;
        assert_eq!(
            trade_price_path_interval_ms(entry, multi_day),
            TRADE_PRICE_PATH_COARSE_INTERVAL_MS
        );
        assert!(trade_price_path_sample_due(
            Some(multi_day),
            entry,
            multi_day + TRADE_PRICE_PATH_COARSE_INTERVAL_MS
                - TRADE_PRICE_PATH_COARSE_SAMPLE_LEAD_MS
        ));
    }

    #[test]
    fn event_driven_gross_excursion_uses_executable_side_for_long_and_short() {
        assert!(
            (gross_executable_return_percent(1.0, 100.0, 103.0, 104.0).unwrap() - 3.0).abs()
                < 1e-12
        );
        assert!(
            (gross_executable_return_percent(-1.0, 100.0, 96.0, 97.0).unwrap()
                - (100.0 / 97.0 - 1.0) * 100.0)
                .abs()
                < 1e-12
        );
        assert_eq!(
            gross_executable_return_percent(1.0, 0.0, 103.0, 104.0),
            None
        );
    }

    #[test]
    fn event_driven_excursion_aggregates_monotonically_and_fails_closed_on_gap_or_identity() {
        let mut position = TraderPosition {
            entry_timestamp_ms: 1_000,
            ..TraderPosition::default()
        };
        let identity = |cursor: u64| {
            let record = match cursor {
                1 => "quote-1",
                2 => "quote-2",
                _ => "quote-3",
            };
            quote_source_event_identity(
                Some("paper_exchange"),
                Some("epoch-1"),
                Some(cursor),
                Some(record),
            )
        };
        assert!(record_event_driven_gross_excursion(
            &mut position,
            2_000,
            Some(1.0),
            identity(1),
            true
        ));
        assert!(!record_event_driven_gross_excursion(
            &mut position,
            2_100,
            Some(0.5),
            identity(1),
            true
        ));
        assert!(record_event_driven_gross_excursion(
            &mut position,
            3_000,
            Some(-2.0),
            identity(2),
            true
        ));
        assert!(record_event_driven_gross_excursion(
            &mut position,
            5_000,
            Some(0.5),
            identity(3),
            true
        ));
        assert!(!record_event_driven_gross_excursion(
            &mut position,
            6_000,
            None,
            None,
            true
        ));
        assert_eq!(position.price_path_gross_mfe_percent, Some(1.0));
        assert_eq!(position.price_path_gross_mae_percent, Some(-2.0));
        assert_eq!(position.price_path_gross_mfe_at_ms, Some(2_000));
        assert_eq!(position.price_path_gross_mae_at_ms, Some(3_000));
        assert_eq!(position.price_path_event_sample_count, 3);
        assert_eq!(position.price_path_event_maximum_gap_ms, 2_000);
        assert!(!position.price_path_event_metrics_complete);
    }

    #[test]
    fn event_driven_excursion_fails_closed_on_cursor_regression_within_source_epoch() {
        let mut position = TraderPosition {
            entry_timestamp_ms: 1_000,
            ..TraderPosition::default()
        };
        let identity = |cursor| {
            quote_source_event_identity(
                Some("paper_exchange.market_data_cache"),
                Some("market-epoch-1"),
                Some(cursor),
                Some(if cursor == 12 { "quote-12" } else { "quote-11" }),
            )
        };
        assert!(record_event_driven_gross_excursion(
            &mut position,
            2_000,
            Some(0.5),
            identity(12),
            true,
        ));
        assert!(position.price_path_event_metrics_complete);
        assert!(record_event_driven_gross_excursion(
            &mut position,
            3_000,
            Some(-1.0),
            identity(11),
            true,
        ));
        assert_eq!(position.price_path_last_event_quote_source_cursor, Some(11));
        assert!(!position.price_path_event_metrics_complete);
    }

    #[test]
    fn exit_path_evidence_exposes_the_exact_active_epoch_for_post_exit_capture() {
        let active_epoch = "auto-trader-position-path:v1:restart:2000:trade-1";
        let position = TraderPosition {
            trade_id: Some("trade-1".into()),
            entry_timestamp_ms: 1_000,
            price_path_epoch: Some(active_epoch.into()),
            ..TraderPosition::default()
        };
        let evidence = price_path_excursion_evidence(&position, 3_000);
        assert_eq!(evidence["active_path_epoch"], active_epoch);
    }

    #[test]
    fn durable_path_points_follow_new_fresh_source_records_and_skip_repeat_polls() {
        let mut position = TraderPosition {
            trade_id: Some("trade-path-1".into()),
            entry_timestamp_ms: 1_000,
            quantity: 1.0,
            average_entry_price: 100.0,
            ..TraderPosition::default()
        };
        let record = |cursor| format!("paper-book:v1:epoch-1:BTC-USDT:{cursor}");
        let update = record_executable_price_path_observation(
            &mut position,
            1_000,
            102.0,
            103.0,
            Some(1_000),
            Some(1),
            Some(5_000),
            Some(true),
            Some("paper_exchange.market_data_cache"),
            Some("epoch-1"),
            Some(1),
            Some(&record(1)),
            None,
        );
        assert!(update.changed && update.new_source_event);
        assert_eq!(position.price_path.len(), 1);
        assert_eq!(position.price_path[0].timestamp, 1_000);
        assert_eq!(position.price_path[0].source_updated_at_ms, Some(1_000));
        assert_eq!(
            position.price_path[0].quote_source_system.as_deref(),
            Some("paper_exchange.market_data_cache")
        );
        assert_eq!(
            position.price_path[0].quote_source_epoch.as_deref(),
            Some("epoch-1")
        );
        assert_eq!(position.price_path[0].quote_source_cursor, Some(1));
        assert_eq!(
            position.price_path[0].quote_source_record_id.as_deref(),
            Some(record(1).as_str())
        );
        assert!((position.price_path_gross_mfe_percent.unwrap() - 2.0).abs() < 1e-12);
        assert_eq!(position.price_path_event_metrics_complete, true);

        let repeated = record_executable_price_path_observation(
            &mut position,
            2_000,
            102.0,
            103.0,
            Some(1_000),
            Some(1),
            Some(5_000),
            Some(true),
            Some("paper_exchange.market_data_cache"),
            Some("epoch-1"),
            Some(1),
            Some(&record(1)),
            None,
        );
        assert!(!repeated.changed);
        assert_eq!(position.price_path.len(), 1);

        let fee_reference = serde_json::json!({
            "status":"matched",
            "quote_timestamp_ms":1_000,
            "fee_schedule_id":"schedule-1"
        });
        let enriched = record_executable_price_path_observation(
            &mut position,
            2_000,
            102.0,
            103.0,
            Some(1_000),
            Some(1),
            Some(5_000),
            Some(true),
            Some("paper_exchange.market_data_cache"),
            Some("epoch-1"),
            Some(1),
            Some(&record(1)),
            Some(fee_reference.clone()),
        );
        assert!(enriched.changed);
        assert_eq!(position.price_path.len(), 1);
        assert_eq!(
            position.price_path[0].fee_schedule_reference,
            Some(fee_reference)
        );

        let next = record_executable_price_path_observation(
            &mut position,
            2_000,
            101.0,
            102.0,
            Some(2_000),
            Some(1),
            Some(5_000),
            Some(true),
            Some("paper_exchange.market_data_cache"),
            Some("epoch-1"),
            Some(2),
            Some(&record(2)),
            None,
        );
        assert!(next.changed && next.new_source_event);
        assert_eq!(position.price_path_total_samples, 2);
        assert_eq!(position.price_path_event_sample_count, 2);
        assert!((position.price_path_gross_mfe_percent.unwrap() - 2.0).abs() < 1e-12);
        assert!((position.price_path_gross_mae_percent.unwrap() - 1.0).abs() < 1e-12);
        assert_eq!(position.price_path_event_maximum_gap_ms, 1_000);
        assert_eq!(position.price_path_event_metrics_complete, true);

        let restarted_feed = record_executable_price_path_observation(
            &mut position,
            3_000,
            103.0,
            104.0,
            Some(3_000),
            Some(1),
            Some(5_000),
            Some(true),
            Some("paper_exchange.market_data_cache"),
            Some("epoch-2"),
            Some(1),
            Some("paper-book:v1:epoch-2:BTC-USDT:1"),
            None,
        );
        assert!(restarted_feed.new_source_event);
        assert_eq!(position.price_path_event_metrics_complete, false);
        let evidence = price_path_excursion_evidence(&position, 3_000);
        assert!(
            evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "quote_source_spans_multiple_epochs")
        );
    }

    #[test]
    fn threshold_crossings_are_chronological_and_deduplicated_by_kind() {
        let mut position = TraderPosition::default();
        let make_crossing = |kind: &str, timestamp_ms| serde_json::json!({"threshold_type":kind,"timestamp_ms":timestamp_ms});
        assert!(merge_price_path_threshold_crossings(
            &mut position,
            vec![
                make_crossing("take_profit", 20),
                make_crossing("stop_loss", 10)
            ],
        ));
        assert_eq!(
            position.price_path_threshold_crossings[0]["threshold_type"],
            "stop_loss"
        );
        assert!(!merge_price_path_threshold_crossings(
            &mut position,
            vec![make_crossing("stop_loss", 30)],
        ));
        assert_eq!(position.price_path_threshold_crossings.len(), 2);
    }

    #[test]
    fn event_driven_extrema_continue_between_coarse_raw_snapshots() {
        let entry = 1_000_u64;
        let coarse_started = entry + TRADE_PRICE_PATH_FINE_WINDOW_MS;
        assert!(!trade_price_path_sample_due(
            Some(coarse_started),
            entry,
            coarse_started + 1_000
        ));
        let mut position = TraderPosition {
            entry_timestamp_ms: entry,
            ..TraderPosition::default()
        };
        let identity = quote_source_event_identity(
            Some("paper_exchange"),
            Some("epoch-1"),
            Some(10),
            Some("quote-10"),
        );
        assert!(record_event_driven_gross_excursion(
            &mut position,
            coarse_started + 1_000,
            Some(1.25),
            identity,
            true
        ));
        assert_eq!(position.price_path_gross_mfe_percent, Some(1.25));
        assert_eq!(position.price_path_event_sample_count, 1);
    }

    #[test]
    fn executable_path_lifecycle_keeps_quote_identity_across_fine_to_coarse_boundary() {
        let entry_ms = 1_000_u64;
        let fine_end_ms = entry_ms + TRADE_PRICE_PATH_FINE_WINDOW_MS;
        let mut position = TraderPosition {
            trade_id: Some("cadence-trade-1".into()),
            entry_timestamp_ms: entry_ms,
            quantity: 1.0,
            average_entry_price: 100.0,
            ..TraderPosition::default()
        };
        let mut cursor = 0_u64;
        for timestamp in ((entry_ms + 1_000)..=fine_end_ms + 55_000).step_by(1_000) {
            cursor += 1;
            let record_id = format!("paper-book:market-epoch-1:BTC-USDT:{cursor}");
            record_executable_price_path_observation(
                &mut position,
                timestamp,
                100.1,
                100.2,
                Some(timestamp),
                Some(1),
                Some(5_000),
                Some(true),
                Some("paper_exchange.market_data_cache"),
                Some("market-epoch-1"),
                Some(cursor),
                Some(&record_id),
                None,
            );
        }

        assert_eq!(position.price_path.len(), 1_801);
        let fine_samples = &position.price_path[..1_800];
        assert!(fine_samples.iter().all(|sample| {
            sample.source_updated_at_ms == Some(sample.timestamp)
                && sample.source_fresh == Some(true)
        }));
        let maximum_fine_gap_ms = fine_samples
            .windows(2)
            .map(|window| window[1].timestamp.saturating_sub(window[0].timestamp))
            .max()
            .unwrap();
        assert_eq!(maximum_fine_gap_ms, TRADE_PRICE_PATH_SAMPLE_INTERVAL_MS);
        assert!(maximum_fine_gap_ms <= TRADE_PRICE_PATH_MAX_GAP_MS);
        assert_eq!(position.price_path[1_799].timestamp, fine_end_ms);
        assert_eq!(
            position.price_path[1_800].timestamp,
            fine_end_ms + TRADE_PRICE_PATH_COARSE_INTERVAL_MS
                - TRADE_PRICE_PATH_COARSE_SAMPLE_LEAD_MS
        );
        assert_eq!(position.price_path[1_800].sequence, 1_801);
        assert_eq!(position.price_path[1_800].quote_source_cursor, Some(cursor));
        let expected_record_id = format!("paper-book:market-epoch-1:BTC-USDT:{cursor}");
        assert_eq!(
            position.price_path[1_800].quote_source_record_id.as_deref(),
            Some(expected_record_id.as_str())
        );
        assert!(position.price_path_event_metrics_complete);
    }

    #[test]
    fn event_threshold_crossings_keep_executable_quote_lineage_and_fee_uncertainty() {
        let position = TraderPosition {
            quantity: 1.0,
            price_path_epoch: Some("path-epoch".into()),
            ..TraderPosition::default()
        };
        let crossings = price_path_threshold_crossings_for_event(
            &position,
            2_000,
            98.0,
            99.0,
            Some(true),
            Some("paper_exchange.market_data_cache"),
            Some("pex-epoch"),
            Some(11),
            Some("paper-book:v1:pex-epoch:BTC-USDT:11"),
            2.0,
            3.0,
            -2.5,
            3.5,
            0.001,
            0.001,
            "entry_profile",
            "entry_profile",
        );
        assert_eq!(crossings.len(), 2);
        assert_eq!(crossings[0]["threshold_type"], "stop_loss");
        assert_eq!(crossings[0]["quote_side"], "bid");
        assert_eq!(crossings[0]["quote_source_cursor"], 11);
        assert_eq!(
            crossings[0]["fee_rate_attribution"],
            "local_estimate_unverified_against_effective_paper_exchange_schedule"
        );
        assert_eq!(crossings[1]["threshold_type"], "take_profit");
        assert!(
            price_path_threshold_crossings_for_event(
                &position,
                2_000,
                98.0,
                99.0,
                Some(false),
                Some("paper_exchange.market_data_cache"),
                Some("pex-epoch"),
                Some(12),
                Some("paper-book:v1:pex-epoch:BTC-USDT:12"),
                2.0,
                3.0,
                -2.5,
                3.5,
                0.001,
                0.001,
                "entry_profile",
                "entry_profile",
            )
            .is_empty()
        );
    }

    #[test]
    fn counterfactual_fee_attribution_requires_exact_schedule_and_quote_provenance() {
        let schedule = serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "event_type":"fee_schedule",
            "event_id":"paper-fee-schedule:v35-paper-sim-spot:v1:AVAX-USDT",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"d2b74b4748166b230caf43ef0676cc32",
            "source_cursor":1214,
            "source_record_id":"configured-fee-schedule:v35-paper-sim-spot:v1:AVAX-USDT",
            "source_timestamp_utc_ms":1795855133347u64,
            "fee_schedule_id":"v35-paper-sim-spot",
            "fee_schedule_version":"v1",
            "symbol":"AVAX-USDT",
            "effective_from_utc_ms":1795855133347u64,
            "effective_to_utc_ms":null,
            "maker_rate":0.0008,
            "taker_rate":0.001
        });
        let trade_quantity = 0.29522556117521753;
        let entry_links = vec![PositionEntryFillLink {
            quantity: trade_quantity,
            execution_price: 6.323,
            timestamp_ms: Some(1795943043620),
            paper_exchange_fee_amount: Some(-0.0014933689786487206),
            paper_exchange_fee_currency: Some("USDT".into()),
            paper_exchange_fee_schedule_id: Some("v35-paper-sim-spot".into()),
            paper_exchange_fee_schedule_version: Some("v1".into()),
            paper_exchange_fee_order_class: Some("maker".into()),
            paper_exchange_fee_schedule_evidence: Some(schedule.clone()),
            ..PositionEntryFillLink::default()
        }];
        let exit_evidence = serde_json::json!({
            "fees_complete":true,
            "fills":[{
                "quantity":trade_quantity,
                "execution_price":6.344,
                "paper_exchange_fee_amount":-0.0018729109600955805,
                "paper_exchange_fee_currency":"USDT",
                "paper_exchange_fee_schedule_id":"v35-paper-sim-spot",
                "paper_exchange_fee_schedule_version":"v1",
                "paper_exchange_fee_order_class":"taker",
                "paper_exchange_fee_schedule_evidence":schedule.clone()
            }]
        });
        let quote_timestamp_ms = 1795943517000u64;
        let quotes = vec![serde_json::json!({
            "timestamp":quote_timestamp_ms,
            "sequence":1,
            "epoch":"path-epoch-1",
            "source_updated_at_ms":quote_timestamp_ms - 1_000,
            "freshness_contract_version":1,
            "freshness_max_age_ms":5_000,
            "source_fresh":true,
            "quote_source_system":"paper_exchange.market_data_cache",
            "quote_source_epoch":"market-epoch-1",
            "quote_source_cursor":9,
            "quote_source_record_id":"paper-book-9",
            "fee_schedule_reference":{
                "status":"matched",
                "quote_timestamp_ms":quote_timestamp_ms,
                "symbol":"AVAX-USDT",
                "fee_schedule_id":"v35-paper-sim-spot",
                "fee_schedule_version":"v1",
                "exit_order_class":"taker",
                "applied_rate":0.001,
                "fee_currency":"USDT",
                "fee_currency_conversion":null,
                "schedule_event":schedule.clone()
            }
        })];

        let attribution = counterfactual_exit_fee_attribution(
            "AVAX-USDT",
            1795943517969,
            &serde_json::json!(entry_links),
            &exit_evidence,
            &quotes,
        )
        .expect("exact schedule and quote sources allow a fee contract");
        assert_eq!(attribution["schema_version"], 1);
        assert_eq!(attribution["fee_schedules"][0]["source_cursor"], 1214);
        assert_eq!(attribution["quote_observations"][0][2], "v1");
        assert_eq!(attribution["exit_fee_schedule_ref"]["applied_rate"], 0.001);

        let mut missing_quote_schedule = quotes.clone();
        missing_quote_schedule[0]["fee_schedule_reference"] = serde_json::Value::Null;
        assert!(
            counterfactual_exit_fee_attribution(
                "AVAX-USDT",
                1795943517969,
                &serde_json::json!(entry_links),
                &exit_evidence,
                &missing_quote_schedule,
            )
            .is_none()
        );

        let mut expired_quote_schedule = quotes.clone();
        expired_quote_schedule[0]["fee_schedule_reference"]["schedule_event"]["effective_to_utc_ms"] =
            serde_json::json!(quote_timestamp_ms);
        assert!(
            counterfactual_exit_fee_attribution(
                "AVAX-USDT",
                1795943517969,
                &serde_json::json!(entry_links),
                &exit_evidence,
                &expired_quote_schedule,
            )
            .is_none()
        );

        let mut wrong_order_class = quotes.clone();
        wrong_order_class[0]["fee_schedule_reference"]["exit_order_class"] =
            serde_json::json!("unsupported");
        assert!(
            counterfactual_exit_fee_attribution(
                "AVAX-USDT",
                1795943517969,
                &serde_json::json!(entry_links),
                &exit_evidence,
                &wrong_order_class,
            )
            .is_none()
        );

        let mut wrong_source = entry_links.clone();
        wrong_source[0]
            .paper_exchange_fee_schedule_evidence
            .as_mut()
            .unwrap()["source_system"] = serde_json::json!("paper_exchange_simulator");
        assert!(
            counterfactual_exit_fee_attribution(
                "AVAX-USDT",
                1795943517969,
                &serde_json::json!(wrong_source),
                &exit_evidence,
                &quotes,
            )
            .is_none()
        );

        let mut positive_fee = entry_links.clone();
        positive_fee[0].paper_exchange_fee_amount = Some(0.0014933689786487206);
        assert!(
            counterfactual_exit_fee_attribution(
                "AVAX-USDT",
                1795943517969,
                &serde_json::json!(positive_fee),
                &exit_evidence,
                &quotes,
            )
            .is_none()
        );

        let mut mismatched_fee = entry_links.clone();
        mismatched_fee[0].paper_exchange_fee_amount = Some(-0.002);
        assert!(
            counterfactual_exit_fee_attribution(
                "AVAX-USDT",
                1795943517969,
                &serde_json::json!(mismatched_fee),
                &exit_evidence,
                &quotes,
            )
            .is_none()
        );

        let mut stale_quotes = quotes;
        stale_quotes[0]["source_fresh"] = serde_json::Value::Bool(false);
        assert!(
            counterfactual_exit_fee_attribution(
                "AVAX-USDT",
                1795943517969,
                &serde_json::json!(entry_links),
                &exit_evidence,
                &stale_quotes,
            )
            .is_none()
        );
    }

    #[test]
    fn size_aware_net_excursions_use_partial_fill_state_and_executable_side() {
        let position = TraderPosition {
            entry_timestamp_ms: 1_000,
            initial_entry_notional: 200.0,
            ..TraderPosition::default()
        };
        let quotes = vec![
            serde_json::json!({
                "timestamp":1_000,"bid":102.0,"ask":102.1,
                "signed_quantity":2.0,"average_entry_price":100.0,
                "remaining_entry_fees":0.4,"realized_pnl_before_close":0.0,
                "initial_entry_notional":200.0
            }),
            serde_json::json!({
                "timestamp":2_000,"bid":99.0,"ask":99.1,
                "signed_quantity":1.0,"average_entry_price":100.0,
                "remaining_entry_fees":0.2,"realized_pnl_before_close":0.5,
                "initial_entry_notional":200.0
            }),
        ];
        let attribution = serde_json::json!({
            "quote_observations":[[1_000,"fees","v1","taker",0.001,"USD"],
                                  [2_000,"fees","v1","taker",0.001,"USD"]]
        });
        let evidence = size_aware_net_excursion_metrics(&position, &quotes, &attribution, 0.25);
        let first_net = (4.0_f64 - 0.4 - 2.0 * 102.0 * 0.001) / 200.0 * 100.0;
        let second_net = (0.5 - 1.0 - 0.2 - 1.0 * 99.0 * 0.001) / 200.0 * 100.0;
        assert!(
            (evidence["net_executable_mfe_percent"].as_f64().unwrap() - first_net).abs() < 1e-12
        );
        assert!(
            (evidence["net_executable_mae_percent"].as_f64().unwrap() - second_net).abs() < 1e-12
        );
        assert!((evidence["net_mfe_quote_amount"].as_f64().unwrap() - 3.396).abs() < 1e-12);
        assert!((evidence["net_mae_quote_amount"].as_f64().unwrap() + 0.799).abs() < 1e-12);
        assert_eq!(evidence["net_mfe_at_ms"], 1_000);
        assert_eq!(evidence["net_mae_at_ms"], 2_000);
        assert_eq!(evidence["realized_net_pnl_quote"], 0.25);
        assert!((evidence["profit_giveback_quote"].as_f64().unwrap() - 3.146).abs() < 1e-12);
        assert_eq!(
            evidence["net_excursion_status"],
            "complete_for_source_costed_samples"
        );

        let legacy = size_aware_net_excursion_metrics(
            &position,
            &[serde_json::json!({"timestamp":1_000,"bid":102.0,"ask":102.1})],
            &attribution,
            0.25,
        );
        assert_eq!(
            legacy["net_executable_mfe_percent"],
            serde_json::Value::Null
        );
        assert_eq!(
            legacy["net_excursion_missing_reason"],
            "sample_position_size_or_cost_basis_missing"
        );
    }

    #[test]
    fn position_exit_audit_includes_execution_and_entry_context() {
        let position = TraderPosition {
            quantity: 2.0,
            average_entry_price: 100.0,
            entry_fees: 0.2,
            trade_id: Some("trade-1".into()),
            lifecycle_identity: Some(CanonicalLifecycleIdentity {
                schema_version: 1,
                opportunity_id: "opportunity-1".into(),
                episode_id: "episode-1".into(),
                trade_id: "trade-1".into(),
                profile_id: Some("profile-1".into()),
                profile_hash: Some("sha256:profile-1".into()),
                profile_version: Some(1),
                execution_mode: "paper".into(),
                entry_policy: "strict".into(),
                structure_attribution: None,
                structure_policy_reference: None,
                source: "auto_trader_entry_reservation".into(),
            }),
            entry_timestamp_ms: 1_000,
            price_path_epoch: Some("path-epoch-1".into()),
            entry_fill_ids: vec!["pm-fill:v1:entry-1:1".into(), "pm-fill:v1:entry-1:2".into()],
            entry_fill_links: vec![
                PositionEntryFillLink {
                    fill_id: "pm-fill:v1:entry-1:1".into(),
                    client_order_id: "entry-order-1".into(),
                    symbol: "BTC-USDT".into(),
                    side: "buy".into(),
                    quantity: 1.0,
                    execution_price: 100.0,
                    timestamp_ms: Some(1_000),
                    fee_known: true,
                    fee_amount: Some(0.05),
                    fee_currency: Some("USDT".into()),
                    ..PositionEntryFillLink::default()
                },
                PositionEntryFillLink {
                    fill_id: "pm-fill:v1:entry-1:2".into(),
                    client_order_id: "entry-order-1".into(),
                    symbol: "BTC-USDT".into(),
                    side: "buy".into(),
                    quantity: 1.0,
                    execution_price: 100.0,
                    timestamp_ms: Some(1_100),
                    fee_known: true,
                    fee_amount: Some(0.05),
                    fee_currency: Some("USDT".into()),
                    ..PositionEntryFillLink::default()
                },
            ],
            entry_fee_currencies: vec!["USDT".into()],
            entry_fill_costs_complete: true,
            initial_risk_reference: Some(InitialRiskReference {
                schema_version: 1,
                quote_currency: Some("USDT".into()),
                stop_loss_percent: Some(0.5),
                quote_amount: Some(10.0),
                fill_ids: vec!["pm-fill:v1:entry-1:1".into(), "pm-fill:v1:entry-1:2".into()],
                status: "complete".into(),
            }),
            strategy_decision: Some(serde_json::json!({"strategy": "test"})),
            price_path: vec![TradePriceSample {
                timestamp: 1_500,
                bid: 101.0,
                ask: 102.0,
                sequence: 1,
                epoch: Some("path-epoch-1".into()),
                source_updated_at_ms: Some(1_490),
                freshness_contract_version: Some(1),
                freshness_max_age_ms: Some(5_000),
                source_fresh: Some(true),
                ..TradePriceSample::default()
            }],
            ..TraderPosition::default()
        };
        let payload = position_exit_audit_payload(
            "decision-1",
            2_000,
            1_800,
            "BTC-USDT",
            "take-profit",
            "sell",
            "PostOnlyLimit",
            &serde_json::json!({
                "filled_quantity":2.0,
                "estimated_fee":0.1,
                "fee_complete":true,
                "fill_evidence":[
                    {"id":"pm-row-1","fill_id":"pm-fill:v1:epoch-1:1",
                     "parent_order_id":"1800","client_order_id":"1800",
                     "symbol":"BTC-USDT","side":"sell",
                     "quantity":1.0,"execution_price":109.0,"fee":-0.05,
                     "fee_known":true,"fee_currency":"USDT"},
                    {"id":"pm-row-2","fill_id":"pm-fill:v1:epoch-1:2",
                     "parent_order_id":"1800","client_order_id":"1800",
                     "symbol":"BTC-USDT","side":"sell",
                     "quantity":1.0,"execution_price":110.0,"fee":-0.05,
                     "fee_known":true,"fee_currency":"USDT"}
                ]
            }),
            Some("1800"),
            position.lifecycle_identity.as_ref(),
            &position,
            2.0,
            2.0,
            Some(110.0),
            0.1,
            19.7,
            200.0,
            0.0985,
            109.0,
            111.0,
            2.0,
            5.0,
            10.0,
            &serde_json::json!({"signal_active": true}),
        );

        assert_eq!(payload["stage"], "exit:1800");
        assert_eq!(payload["status"], "filled");
        assert_eq!(payload["net_return_percent"], 9.85);
        assert_eq!(payload["entry_context"]["duration_ms"], 1_000);
        assert_eq!(
            payload["entry_context"]["entry_fill_links"][0]["timestamp_ms"],
            1_000
        );
        assert_eq!(
            payload["entry_context"]["entry_fill_links"][1]["timestamp_ms"],
            1_100
        );
        assert_eq!(payload["price_path"][0]["timestamp"], 1_500);
        assert_eq!(payload["price_path"][0]["sequence"], 1);
        assert_eq!(payload["price_path"][0]["epoch"], "path-epoch-1");
        assert_eq!(payload["price_path"][0]["episode_id"], "episode-1");
        assert_eq!(payload["price_path_evidence"]["identity_complete"], true);
        assert_eq!(
            payload["price_path_evidence"]["initial_risk_complete"],
            true
        );
        assert_eq!(
            payload["price_path_evidence"]["policy_evaluation_eligible"], false,
            "a one-sample path is incomplete and must remain ineligible for policy replay"
        );
        assert_eq!(payload["realized_r_evidence"]["status"], "complete");
        assert_eq!(
            payload["realized_r_evidence"]["net_realized_r_multiple"],
            1.97
        );
        let partial_r = realized_r_evidence(&position, "BTC-USDT", false, 10.0, Some("USDT"), true);
        assert_eq!(partial_r["status"], "not_closed");
        assert_eq!(
            partial_r["net_realized_r_multiple"],
            serde_json::Value::Null
        );
        let foreign_fee_r =
            realized_r_evidence(&position, "BTC-USDT", true, 19.7, Some("BNB"), true);
        assert_eq!(foreign_fee_r["status"], "unavailable");
        assert_eq!(
            foreign_fee_r["net_realized_r_multiple"],
            serde_json::Value::Null
        );
        assert_eq!(payload["exit_rule_trace"]["reason"], "take-profit");
        assert_eq!(payload["exit_order_type"], "PostOnlyLimit");
        assert_eq!(payload["exit_decision_context"]["signal_active"], true);
        assert_eq!(payload["trade_id"], "trade-1");
        assert_eq!(
            payload["canonical_lifecycle_identity"]["episode_id"],
            "episode-1"
        );
        assert_eq!(payload["canonical_identity_status"], "complete");
        assert_eq!(payload["lineage_status"], "complete");
        assert_eq!(payload["exit_fill_evidence"]["coverage_status"], "complete");
        assert_eq!(
            payload["exit_fill_evidence"]["fee_coverage_status"],
            "complete"
        );
        assert_eq!(
            payload["exit_fill_evidence"]["exit_fill_ids"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            payload["exit_fill_evidence"]["fills"][0]["fee_amount"],
            -0.05
        );
        assert_eq!(
            payload["exit_fill_evidence"]["fills"][0]["fee_currency"],
            "USDT"
        );
    }

    #[test]
    fn position_exit_audit_handles_zero_quantity_metrics() {
        let payload = position_exit_audit_payload(
            "decision-2",
            2,
            1,
            "ETH-USDT",
            "stop-loss",
            "buy",
            "Ioc",
            &serde_json::json!({
                "filled_quantity":0.0,
                "estimated_fee":0.0,
                "fee_complete":true,
                "fill_evidence":[]
            }),
            None,
            None,
            &TraderPosition::default(),
            0.0,
            0.0,
            None,
            0.0,
            0.0,
            0.0,
            0.0,
            99.0,
            101.0,
            0.0,
            5.0,
            10.0,
            &serde_json::Value::Null,
        );
        assert_eq!(payload["status"], "filled");
        assert_eq!(payload["fill_rate"], serde_json::Value::Null);
        assert_eq!(payload["net_return_percent"], serde_json::Value::Null);
        assert_eq!(payload["fee_bps"], serde_json::Value::Null);
        assert_eq!(
            payload["exit_fill_evidence"]["coverage_status"],
            "not_applicable"
        );
    }

    #[test]
    fn exit_fill_evidence_keeps_unknown_fees_null_and_rejects_mismatched_parent() {
        let response = serde_json::json!({
            "filled_quantity":2.0,
            "estimated_fee":0.04,
            "fee_complete":false,
            "fill_evidence":[
                {"id":"pm-row-1","fill_id":"pm-fill:v1:epoch-1:1",
                 "parent_order_id":"order-7","client_order_id":"order-7",
                 "symbol":"BTC-USDT","side":"sell",
                 "quantity":1.0,"execution_price":109.0,"fee":-0.05,
                 "fee_known":true,"fee_currency":"USDT"},
                {"id":"pm-row-2","fill_id":"pm-fill:v1:epoch-1:2",
                 "parent_order_id":"different-order","client_order_id":"order-7",
                 "symbol":"ETH-USDT","side":"buy",
                 "quantity":1.0,"execution_price":110.0,"fee":0.0,
                 "fee_known":false,"fee_currency":""}
            ]
        });
        let evidence = exit_fill_lineage_evidence(&response, Some("order-7"), "BTC-USDT", "sell");
        assert_eq!(evidence["coverage_status"], "incomplete");
        assert_eq!(evidence["fee_coverage_status"], "incomplete");
        assert_eq!(evidence["complete"], false);
        assert_eq!(
            evidence["exit_fill_ids"],
            serde_json::json!(["pm-fill:v1:epoch-1:1"])
        );
        assert_eq!(evidence["fills"][0]["fee_amount"], -0.05);
        assert_eq!(evidence["fills"][0]["fee_currency"], "USDT");
        assert_eq!(evidence["fills"][1]["fee_amount"], serde_json::Value::Null);
        assert_eq!(
            evidence["fills"][1]["fee_currency"],
            serde_json::Value::Null
        );
        assert_eq!(evidence["fills"][1]["fee_status"], "unknown");
        assert_eq!(evidence["fee_total_matches"], false);
        assert!(
            evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "exit_fill_order_identity_missing_or_mismatched")
        );
        assert!(
            evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "exit_fill_symbol_or_side_mismatched")
        );
        assert!(
            evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "per_fill_fee_total_does_not_match_response")
        );

        let missing = exit_fill_lineage_evidence(
            &serde_json::json!({"filled_quantity":1.0,"estimated_fee":0.0,"fee_complete":false}),
            Some("order-7"),
            "BTC-USDT",
            "sell",
        );
        assert_eq!(missing["coverage_status"], "missing");
        assert_eq!(missing["exit_fill_ids"], serde_json::json!([]));
    }

    #[test]
    fn known_fee_amount_without_currency_remains_unconvertible_and_incomplete() {
        let evidence = exit_fill_lineage_evidence(
            &serde_json::json!({
                "filled_quantity":1.0,
                "estimated_fee":0.05,
                "fee_complete":false,
                "fill_evidence":[{
                    "id":"pm-row-1","fill_id":"pm-fill:v1:epoch-1:1",
                    "parent_order_id":"order-7","client_order_id":"order-7",
                    "symbol":"BTC-USDT","side":"sell",
                    "quantity":1.0,"execution_price":109.0,"fee":-0.05,
                    "fee_known":true,"fee_currency":""
                }]
            }),
            Some("order-7"),
            "BTC-USDT",
            "sell",
        );
        assert_eq!(evidence["fees_complete"], false);
        assert_eq!(evidence["fills"][0]["fee_amount"], -0.05);
        assert_eq!(
            evidence["fills"][0]["fee_currency"],
            serde_json::Value::Null
        );
        assert_eq!(evidence["fills"][0]["fee_status"], "currency_unknown");
    }

    #[test]
    fn executable_mfe_mae_uses_side_prices_and_marks_missing_coverage() {
        let fresh_sample = |timestamp, bid, ask| TradePriceSample {
            timestamp,
            bid,
            ask,
            sequence: timestamp / 1_000,
            epoch: Some("test-path-epoch".into()),
            source_updated_at_ms: Some(timestamp.saturating_sub(100)),
            freshness_contract_version: Some(1),
            freshness_max_age_ms: Some(1_000),
            source_fresh: Some(true),
            quote_source_system: Some("paper_exchange.market_data_cache".into()),
            quote_source_epoch: Some("test-source-epoch".into()),
            quote_source_cursor: Some(timestamp / 1_000),
            quote_source_record_id: Some(format!("btc-book-{timestamp}")),
            ..TradePriceSample::default()
        };
        let long = TraderPosition {
            quantity: 1.0,
            average_entry_price: 100.0,
            entry_timestamp_ms: 10_000,
            price_path_epoch: Some("test-path-epoch".into()),
            price_path: vec![
                fresh_sample(10_000, 101.0, 102.0),
                fresh_sample(11_000, 98.0, 99.0),
                fresh_sample(12_000, 103.0, 104.0),
            ],
            price_path_total_samples: 3,
            ..TraderPosition::default()
        };
        let evidence = price_path_excursion_evidence(&long, 12_000);
        assert_eq!(evidence["continuity_complete"], true);
        assert_eq!(evidence["complete"], false);
        assert_eq!(evidence["identity_complete"], false);
        assert!((evidence["gross_executable_mfe_percent"].as_f64().unwrap() - 3.0).abs() < 1e-12);
        assert!((evidence["gross_executable_mae_percent"].as_f64().unwrap() + 2.0).abs() < 1e-12);
        assert_eq!(
            evidence["fee_adjusted_mfe_mae_status"],
            "not_computed_without_path_level_execution_costs"
        );

        let mut discontinuous = long.clone();
        discontinuous.price_path[2].sequence = 13;
        let discontinuity_evidence = price_path_excursion_evidence(&discontinuous, 12_000);
        assert_eq!(discontinuity_evidence["complete"], false);
        assert!(
            discontinuity_evidence["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "path_sequence_discontinuity")
        );

        let mut short = TraderPosition {
            quantity: -1.0,
            average_entry_price: 100.0,
            entry_timestamp_ms: 10_000,
            price_path_epoch: Some("test-path-epoch".into()),
            price_path: vec![
                fresh_sample(10_000, 98.0, 99.0),
                fresh_sample(11_000, 101.0, 102.0),
                fresh_sample(12_000, 96.0, 97.0),
            ],
            price_path_total_samples: 3,
            ..TraderPosition::default()
        };
        let short_evidence = price_path_excursion_evidence(&short, 12_000);
        assert_eq!(short_evidence["continuity_complete"], true);
        assert_eq!(short_evidence["complete"], false);
        assert!(
            (short_evidence["gross_executable_mfe_percent"]
                .as_f64()
                .unwrap()
                - ((100.0 / 97.0 - 1.0) * 100.0))
                .abs()
                < 1e-12
        );
        assert!(
            (short_evidence["gross_executable_mae_percent"]
                .as_f64()
                .unwrap()
                - ((100.0 / 102.0 - 1.0) * 100.0))
                .abs()
                < 1e-12
        );

        short.price_path[1].source_fresh = Some(false);
        let incomplete = price_path_excursion_evidence(&short, 25_000);
        assert_eq!(incomplete["complete"], false);
        assert_eq!(incomplete["source_stale_sample_count"], 1);
        assert!(
            incomplete["missing_coverage"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "stale_source_marks")
        );
    }

    #[test]
    fn thesis_failure_exits_enter_the_existing_post_exit_counterfactual_loop() {
        let mut settings = Settings::default();
        let payload = serde_json::json!({
            "reason": "thesis-failure",
            "trade_closed": true,
            "exit_average_price": 99.5,
            "trade_id": "trade-early-exit",
            "decision_id": "decision-early-exit",
            "symbol": "BTC-USDT",
            "strategy": "live-momentum",
            // This fixture is a short position, so its closing order buys.
            "side": "buy",
            "exit_fees": 0.1,
            "exit_filled_quantity": 1.0,
            "effective_stop_loss_percent": 0.5,
            "effective_take_profit_percent": 0.8,
            "price_path": [{"timestamp": 123, "bid": 99.4, "ask": 99.6}],
            "exit_fill_evidence": {"coverage_status":"complete", "exit_fill_ids":["pm-fill:v1:e:1"]},
            "canonical_lifecycle_identity": {"schema_version":1,"trade_id":"trade-early-exit"},
            "canonical_identity_status":"complete",
            "lineage_status":"complete",
            "entry_context": {
                "learning_context": "btc:live-momentum:short",
                "average_price": 100.0,
                "fees": 0.1,
                "quantity": 1.0
            }
        });

        assert_eq!(
            queue_post_exit_observation(&mut settings, &payload, 1_000).as_deref(),
            Some("exit-timing:trade-early-exit")
        );

        assert_eq!(settings.post_exit_observations.len(), 1);
        assert_eq!(
            settings.post_exit_observations[0]["reason"],
            "thesis-failure"
        );
        let observation = &settings.post_exit_observations[0];
        assert_eq!(observation["direction"], -1.0);
        assert_eq!(observation["entry_context"]["average_price"], 100.0);
        assert_eq!(observation["entry_context"]["fees"], 0.1);
        assert_eq!(observation["exit_fees"], 0.1);
        assert_eq!(observation["exit_filled_quantity"], 1.0);
        assert_eq!(observation["effective_stop_loss_percent"], 0.5);
        assert_eq!(observation["pre_exit_price_path"][0]["bid"], 99.4);
        assert_eq!(
            observation["exit_fill_evidence"]["coverage_status"],
            "complete"
        );
        assert_eq!(
            observation["canonical_lifecycle_identity"]["trade_id"],
            "trade-early-exit"
        );
        assert_eq!(observation["lineage_status"], "complete");
    }

    #[test]
    fn profile_policy_exit_reasons_enter_post_exit_learning_capture() {
        let policy_reasons = [
            "stop-loss",
            "take-profit",
            "profit-protection",
            "trailing-stop",
            "breakeven-protection",
            "maximum-hold",
        ];
        let mut settings = Settings::default();

        for (index, reason) in policy_reasons.iter().copied().enumerate() {
            let trade_id = format!("policy-exit-trade-{index}");
            let expected_event_id = format!("exit-timing:{trade_id}");
            let payload = serde_json::json!({
                "reason":reason,
                "trade_closed":true,
                "exit_average_price":99.5,
                "trade_id":trade_id.clone(),
                "canonical_identity_status":"complete",
                "canonical_lifecycle_identity":{"schema_version":1,"trade_id":trade_id.clone()},
                "symbol":"BTC-USDT",
                "strategy":"live-momentum",
                "side":"sell",
                "exit_filled_quantity":1.0,
                "exit_fill_evidence":{"coverage_status":"complete"}
            });

            assert_eq!(
                queue_post_exit_observation(&mut settings, &payload, index as u64 + 1_000)
                    .as_deref(),
                Some(expected_event_id.as_str()),
                "profile-controlled exit reason {reason} must be retained"
            );
        }

        let operator_closed = serde_json::json!({
            "reason":"strategy-disabled",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"operator-disabled-trade",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"operator-disabled-trade"}
        });
        assert_eq!(
            queue_post_exit_observation(&mut settings, &operator_closed, 2_000).as_deref(),
            Some("exit-timing:operator-disabled-trade")
        );
        let manual_closed = serde_json::json!({
            "reason":"manual-close",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"manual-trade",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"manual-trade"}
        });
        assert_eq!(
            queue_post_exit_observation(&mut settings, &manual_closed, 3_000).as_deref(),
            Some("exit-timing:manual-trade")
        );
        let still_open_partial_fill = serde_json::json!({
            "reason":"manual-close",
            "trade_closed":false,
            "exit_average_price":99.5,
            "trade_id":"partial-trade"
        });
        assert!(
            queue_post_exit_observation(&mut settings, &still_open_partial_fill, 4_000).is_none()
        );
        assert_eq!(
            settings.post_exit_observations.len(),
            policy_reasons.len() + 2
        );
    }

    #[test]
    fn post_exit_queue_uses_validated_canonical_trade_identity() {
        let mut settings = Settings::default();
        let payload = serde_json::json!({
            "reason":"profit-protection",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"decision-alias",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"canonical-trade"},
            "side":"sell",
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "entry_context":{"quantity":1.0,"average_price":100.0}
        });

        assert_eq!(
            queue_post_exit_observation(&mut settings, &payload, 3_000).as_deref(),
            Some("exit-timing:canonical-trade")
        );
        assert_eq!(
            settings.post_exit_observations[0]["trade_id"],
            "canonical-trade"
        );

        assert_eq!(settings.post_exit_observations.len(), 1);
    }

    #[test]
    fn post_exit_queue_extends_to_remaining_strategy_holding_horizon() {
        let mut settings = Settings::default();
        let exit_at = 10 * 86_400_000_u64;
        let payload = serde_json::json!({
            "reason":"maximum-hold",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"long-horizon-trade",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"long-horizon-trade"},
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "side":"sell",
            "entry_context":{"timestamp_ms":0,"initial_entry_notional":100.0},
            "exit_parameter_provenance":{"maximum_holding_duration":{"effective_ms":3 * 86_400_000_u64}}
        });

        queue_post_exit_observation(&mut settings, &payload, exit_at);

        let observation = &settings.post_exit_observations[0];
        assert_eq!(
            observation["observe_at_ms"],
            exit_at + POST_EXIT_OBSERVATION_HORIZON_MS
        );
        assert_eq!(
            observation["horizon_source"],
            "minimum_sixty_minute_horizon"
        );

        let mut longer_settings = Settings::default();
        let longer_payload = serde_json::json!({
            "reason":"stop-loss",
            "trade_closed":true,
            "exit_average_price":99.5,
            "trade_id":"remaining-horizon-trade",
            "canonical_identity_status":"complete",
            "canonical_lifecycle_identity":{"schema_version":1,"trade_id":"remaining-horizon-trade"},
            "symbol":"BTC-USDT",
            "strategy":"live-momentum",
            "side":"sell",
            "entry_context":{"timestamp_ms":exit_at - 86_400_000,"initial_entry_notional":100.0},
            "exit_parameter_provenance":{"maximum_holding_duration":{"effective_ms":3 * 86_400_000_u64}}
        });
        queue_post_exit_observation(&mut longer_settings, &longer_payload, exit_at);
        let longer = &longer_settings.post_exit_observations[0];
        assert_eq!(longer["observe_at_ms"], exit_at + 2 * 86_400_000_u64);
        assert_eq!(
            longer["horizon_source"],
            "remaining_strategy_holding_horizon"
        );
    }
}
