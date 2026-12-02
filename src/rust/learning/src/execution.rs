use super::*;

const MAX_EXECUTION_OUTCOME_COHORTS: usize = 512;
const MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT: u64 = 10_000;
const EXECUTION_MARKOUT_METRIC_LABEL: &str =
    "filled_5s_mark_to_executable_side_after_entry_costs_quote";
const MIN_EXECUTION_MARKOUT_SAMPLES_FOR_UNCERTAINTY: u64 = 30;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct ExecutionOutcomeCohortState {
    pub summary: strategy::ExecutionOutcomeCohortSummary,
}

pub(super) async fn execution_decision(
    State(service): State<ServiceState>,
    Json(request): Json<ExecutionLearningRequest>,
) -> Result<Json<ExecutionLearningResponse>, (StatusCode, String)> {
    if request.context.is_empty()
        || request.context.len() > 256
        || request.order_types.len() > 32
        || request.profile_count > 16
        || !request.risk_appetite.is_finite()
        || request.learning.len() > 100_000
        || request.learning.values().any(|stats| {
            !stats.fill_rate_total.is_finite()
                || !stats.cost_notional.is_finite()
                || !stats.all_in_cost_notional_bps.is_finite()
        })
        || request
            .learning
            .keys()
            .any(|key| key.is_empty() || key.len() > 320)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid execution-learning request".into(),
        ));
    }
    let mut state = service.state.lock().await;
    let new_keys = request
        .learning
        .keys()
        .filter(|key| !state.execution_learning.contains_key(*key))
        .count();
    if state.execution_learning.len().saturating_add(new_keys) > retention::MAX_EXECUTION_STATS {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Learning execution-stat capacity is full".into(),
        ));
    }
    let mut imported = false;
    for (key, stats) in &request.learning {
        if !state.execution_learning.contains_key(key) {
            state.execution_learning.insert(key.clone(), stats.clone());
            imported = true;
        }
    }
    if imported {
        persist(&service.path, &state)?;
    }
    let mut request = request;
    request.learning = state.execution_learning.clone();
    let execution_outcome_cohorts = state
        .execution_outcome_cohorts
        .iter()
        .map(|(key, value)| (key.clone(), value.summary.clone()))
        .collect();
    let execution_outcome_cohorts_overflowed = state.execution_outcome_cohorts_overflowed;
    drop(state);
    let learned_order_type = learned_order_type(&request);
    let (schedule_depth_threshold, schedule_threshold_samples) =
        learned_schedule_threshold(&request);
    let parameter_profiles = request
        .order_types
        .iter()
        .map(|order_type| {
            (
                order_type.clone(),
                choose_execution_profile(
                    &request,
                    order_type,
                    request.explore_profile_order_types.contains(order_type),
                ),
            )
        })
        .collect();
    Ok(Json(ExecutionLearningResponse {
        learned_order_type,
        schedule_depth_threshold,
        schedule_threshold_samples,
        parameter_profiles,
        execution_outcome_cohorts,
        execution_outcome_cohorts_overflowed,
    }))
}

//TODO remove all hardcoded values.
pub(super) async fn execution_outcome(
    State(service): State<ServiceState>,
    Json(event): Json<ExecutionOutcomeEvent>,
) -> Result<StatusCode, (StatusCode, String)> {
    if event.event_id.is_empty()
        || event.event_id.len() > 240
        || event.context.is_empty()
        || event.context.len() > 256
        || event.order_type.is_empty()
        || event.order_type.len() > 40
        || !event.fill_rate.is_finite()
        || !(0.0..=1.0).contains(&event.fill_rate)
        || !event.cost_notional.is_finite()
        || event.cost_notional < 0.0
        || !event.all_in_cost_notional_bps.is_finite()
        || event.observed_at_ms > now_ms().saturating_add(5_000)
    {
        return Err((StatusCode::BAD_REQUEST, "invalid execution outcome".into()));
    }
    let mut state = service.state.lock().await;
    if state.seen_execution_event_ids.contains(&event.event_id)
        || (state.seen_execution_event_ids_overflowed
            && durable_event_id_exists(
                &service.path,
                "learning_seen_execution_event_ids",
                &event.event_id,
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?)
    {
        return Ok(StatusCode::NO_CONTENT);
    }
    if let Some((cohort_key, opportunity_marker)) = execution_outcome_cohort_identity(&event) {
        let opportunity_seen = state.seen_execution_event_ids.contains(&opportunity_marker)
            || (state.seen_execution_event_ids_overflowed
                && durable_event_id_exists(
                    &service.path,
                    "learning_seen_execution_event_ids",
                    &opportunity_marker,
                )
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?);
        if opportunity_seen {
            remember_execution_event_id(&mut state, &event.event_id);
            persist(&service.path, &state)?;
            return Ok(StatusCode::NO_CONTENT);
        }
        record_execution_cohort_coverage(&mut state, &cohort_key, &event);
        remember_execution_event_id(&mut state, &opportunity_marker);
    }
    // Keep durable idempotency for structurally valid producer events even
    // when they do not carry enough authoritative lineage to affect a learned
    // execution profile. Legacy snapshots remain readable, but new incomplete
    // events must not add samples to promotable execution statistics.
    if !eligible_execution_outcome(&event) {
        remember_execution_event_id(&mut state, &event.event_id);
        persist(&service.path, &state)?;
        return Ok(StatusCode::NO_CONTENT);
    }
    let key = format!("{}:exec:{}", event.context, event.order_type);
    retention::ensure_execution_room(&state, &key)?;
    let stats = state
        .execution_learning
        .entry(key)
        .or_insert(ExecutionLearningStat {
            samples: 0,
            filled_samples: 0,
            fill_rate_total: 0.0,
            cost_notional: 0.0,
            all_in_cost_notional_bps: 0.0,
            updated_at_ms: event.observed_at_ms,
        });
    if stats.updated_at_ms != 0 {
        let weight = 0.5_f64.powf(
            event.observed_at_ms.saturating_sub(stats.updated_at_ms) as f64
                / (7.0 * 24.0 * 60.0 * 60.0 * 1_000.0),
        );
        stats.samples = (stats.samples as f64 * weight).round() as usize;
        stats.filled_samples =
            ((stats.filled_samples as f64 * weight).round() as usize).min(stats.samples);
        stats.fill_rate_total *= weight;
        stats.cost_notional *= weight;
        stats.all_in_cost_notional_bps *= weight;
    }
    stats.samples = stats.samples.saturating_add(1);
    stats.fill_rate_total += event.fill_rate;
    if event.filled {
        stats.filled_samples = stats.filled_samples.saturating_add(1);
        stats.cost_notional += event.cost_notional;
        stats.all_in_cost_notional_bps += event.all_in_cost_notional_bps;
    }
    stats.updated_at_ms = event.observed_at_ms;
    remember_execution_event_id(&mut state, &event.event_id);
    persist(&service.path, &state)?;
    Ok(StatusCode::NO_CONTENT)
}

fn remember_execution_event_id(state: &mut LearningState, event_id: &str) {
    state.seen_execution_event_ids.insert(event_id.to_owned());
    while state.seen_execution_event_ids.len() > 100_000 {
        if let Some(oldest) = state
            .seen_execution_event_ids
            .iter()
            .find(|seen_id| seen_id.as_str() != event_id)
            .cloned()
        {
            state.seen_execution_event_ids.remove(&oldest);
            state.seen_execution_event_ids_overflowed = true;
        }
    }
}

fn execution_outcome_cohort_identity(event: &ExecutionOutcomeEvent) -> Option<(String, String)> {
    if !valid_execution_terminal_quantities(event) {
        return None;
    }
    let strategy_id = event
        .strategy_profile_id
        .as_deref()
        .filter(|value| !value.trim().is_empty() && value.len() <= 512)?;
    let strategy_version = event.strategy_profile_version.filter(|value| *value > 0)?;
    let execution_id = event
        .execution_profile_id
        .as_deref()
        .filter(|value| !value.trim().is_empty() && value.len() <= 512)?;
    let execution_version = event.execution_profile_version.filter(|value| *value > 0)?;
    let opportunity_id = event
        .opportunity_id
        .as_deref()
        .filter(|value| !value.trim().is_empty() && value.len() <= 512)?;
    let symbol = event
        .symbol
        .as_deref()
        .filter(|value| !value.trim().is_empty() && value.len() <= 64)?;
    let side = event
        .side
        .as_deref()
        .filter(|value| matches!(*value, "buy" | "sell"))?;
    let cohort_key = format!(
        "strategy:{strategy_id}@{strategy_version}|execution:{execution_id}@{execution_version}|symbol:{symbol}|side:{side}"
    );
    use sha2::Digest;
    let identity = format!("execution-opportunity:v1:{cohort_key}:{opportunity_id}");
    let opportunity_marker = format!(
        "execution-opportunity:v1:{:x}",
        sha2::Sha256::digest(identity.as_bytes())
    );
    Some((cohort_key, opportunity_marker))
}

fn valid_execution_terminal_quantities(event: &ExecutionOutcomeEvent) -> bool {
    let (Some(requested), Some(filled)) = (event.requested_quantity, event.filled_quantity) else {
        return false;
    };
    if !requested.is_finite()
        || requested <= 0.0
        || !filled.is_finite()
        || filled < 0.0
        || filled > requested
        || !event.fill_rate.is_finite()
        || !(0.0..=1.0).contains(&event.fill_rate)
        || (event.fill_rate - filled / requested).abs() > 1e-9
    {
        return false;
    }
    let signed_matches = match (event.side.as_deref(), event.signed_filled_quantity) {
        (Some("buy"), Some(signed)) => signed.is_finite() && (signed - filled).abs() <= 1e-9,
        (Some("sell"), Some(signed)) => signed.is_finite() && (signed + filled).abs() <= 1e-9,
        _ => false,
    };
    let terminal_matches = match event.terminal_status {
        Some(strategy::ExecutionTerminalStatus::Filled) => filled == requested && event.filled,
        Some(strategy::ExecutionTerminalStatus::PartiallyFilled) => {
            filled > 0.0 && filled < requested && event.filled
        }
        Some(strategy::ExecutionTerminalStatus::NoFill) => filled == 0.0 && !event.filled,
        Some(strategy::ExecutionTerminalStatus::Unknown) | None => false,
    };
    signed_matches && terminal_matches
}

fn record_execution_cohort_coverage(
    state: &mut LearningState,
    cohort_key: &str,
    event: &ExecutionOutcomeEvent,
) {
    if !state.execution_outcome_cohorts.contains_key(cohort_key)
        && state.execution_outcome_cohorts.len() >= MAX_EXECUTION_OUTCOME_COHORTS
    {
        state.execution_outcome_cohorts_overflowed = true;
        return;
    }
    let cohort = state
        .execution_outcome_cohorts
        .entry(cohort_key.to_owned())
        .or_default();
    let summary = &mut cohort.summary;
    summary.opportunities = summary.opportunities.saturating_add(1);
    if event.terminal_status == Some(strategy::ExecutionTerminalStatus::Filled)
        || event.terminal_status == Some(strategy::ExecutionTerminalStatus::PartiallyFilled)
    {
        summary.filled_opportunities = summary.filled_opportunities.saturating_add(1);
    } else if event.terminal_status == Some(strategy::ExecutionTerminalStatus::NoFill) {
        summary.unfilled_opportunities = summary.unfilled_opportunities.saturating_add(1);
    }
    match event.horizon_status {
        Some(strategy::ExecutionOutcomeHorizonStatus::Complete)
            if valid_execution_horizon_marks(event) =>
        {
            summary.horizon_complete = summary.horizon_complete.saturating_add(1);
        }
        _ => {
            summary.horizon_unavailable = summary.horizon_unavailable.saturating_add(1);
        }
    }
    if event.fee_data_complete == Some(true) {
        summary.fee_complete = summary.fee_complete.saturating_add(1);
    } else {
        summary.unknown_fee_evidence = summary.unknown_fee_evidence.saturating_add(1);
    }
    if event.cost_data_complete == Some(true) {
        summary.cost_complete = summary.cost_complete.saturating_add(1);
    } else {
        summary.unknown_cost_evidence = summary.unknown_cost_evidence.saturating_add(1);
    }
    let metrics = execution_markout_metrics(event);
    if let Some(metrics) = metrics {
        if let Some(counterfactual_gross) = metrics.counterfactual_gross_quote {
            if summary.counterfactual_samples >= MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT {
                summary.sample_cap_reached = true;
            } else {
                let count = summary.counterfactual_samples.saturating_add(1);
                summary.mean_unfilled_counterfactual_gross_quote = Some(update_mean(
                    summary.mean_unfilled_counterfactual_gross_quote,
                    count,
                    counterfactual_gross,
                ));
                summary.mean_avoided_loss_quote = Some(update_mean(
                    summary.mean_avoided_loss_quote,
                    count,
                    metrics.avoided_loss_quote.unwrap_or(0.0),
                ));
                summary.counterfactual_samples = count;
            }
        }
        if let Some(gross) = metrics.filled_gross_quote {
            if summary.filled_gross_samples >= MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT {
                summary.sample_cap_reached = true;
            } else {
                let count = summary.filled_gross_samples.saturating_add(1);
                summary.mean_filled_gross_markout_quote = Some(update_mean(
                    summary.mean_filled_gross_markout_quote,
                    count,
                    gross,
                ));
                summary.filled_gross_samples = count;
            }
        }
        if let Some(net) = metrics.filled_net_quote {
            if summary.complete_after_cost < MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT {
                let previous_count = summary.complete_after_cost;
                let n = previous_count.saturating_add(1);
                let old_mean = summary.mean_after_entry_cost_markout_quote.unwrap_or(0.0);
                let old_variance = summary
                    .variance_after_entry_cost_markout_quote
                    .unwrap_or(0.0);
                let new_mean = old_mean + (net - old_mean) / n as f64;
                let new_m2 = old_variance * previous_count.saturating_sub(1) as f64
                    + (net - old_mean) * (net - new_mean);
                summary.complete_after_cost = n;
                summary.mean_after_entry_cost_markout_quote = Some(new_mean);
                summary.variance_after_entry_cost_markout_quote =
                    Some(if n > 1 { new_m2 / (n - 1) as f64 } else { 0.0 });
                summary.effective_n = n as f64;
                let standard_error = summary
                    .variance_after_entry_cost_markout_quote
                    .map(|variance| (variance / n as f64).sqrt());
                summary.standard_error_quote = standard_error;
                summary.confidence_interval_95_quote =
                    standard_error.map(|error| [new_mean - 1.96 * error, new_mean + 1.96 * error]);
                summary.uncertainty_status = if n < MIN_EXECUTION_MARKOUT_SAMPLES_FOR_UNCERTAINTY {
                    "sparse_samples".to_owned()
                } else {
                    "nominal_normal_approximation_95pct_independence_unadjusted".to_owned()
                };
            } else {
                summary.sample_cap_reached = true;
            }
        }
        if event.after_cost_status == Some(strategy::ExecutionAfterCostStatus::Complete)
            && event.filled_quantity.is_some_and(|quantity| quantity > 0.0)
            && metrics.filled_net_quote.is_none()
        {
            summary.unknown_outcome_metric = summary.unknown_outcome_metric.saturating_add(1);
        }
    } else if event.after_cost_status == Some(strategy::ExecutionAfterCostStatus::Complete)
        || event.after_cost_status == Some(strategy::ExecutionAfterCostStatus::UnknownOutcomeMetric)
    {
        summary.unknown_outcome_metric = summary.unknown_outcome_metric.saturating_add(1);
    }
    summary.markout_metric_label = EXECUTION_MARKOUT_METRIC_LABEL.to_owned();
    if summary.complete_after_cost == 0 {
        summary.uncertainty_status = "no_complete_after_cost_samples".to_owned();
    }
}

#[derive(Clone, Copy)]
struct ExecutionMarkoutMetrics {
    counterfactual_gross_quote: Option<f64>,
    avoided_loss_quote: Option<f64>,
    filled_gross_quote: Option<f64>,
    filled_net_quote: Option<f64>,
}

fn update_mean(current: Option<f64>, count: u64, value: f64) -> f64 {
    current.unwrap_or(0.0) + (value - current.unwrap_or(0.0)) / count.max(1) as f64
}

fn execution_markout_metrics(event: &ExecutionOutcomeEvent) -> Option<ExecutionMarkoutMetrics> {
    if event.horizon_status != Some(strategy::ExecutionOutcomeHorizonStatus::Complete)
        || !valid_execution_horizon_marks(event)
    {
        return None;
    }
    let (Some(requested), Some(filled), Some(side), Some(symbol)) = (
        event.requested_quantity,
        event.filled_quantity,
        event.side.as_deref(),
        event.symbol.as_deref(),
    ) else {
        return None;
    };
    if !requested.is_finite()
        || requested <= 0.0
        || !filled.is_finite()
        || filled < 0.0
        || filled > requested
        || !matches!(side, "buy" | "sell")
        || event.decision_mark.as_ref()?.symbol != symbol
        || event.outcome_mark.as_ref()?.symbol != symbol
    {
        return None;
    }
    let direction = if side == "buy" { 1.0 } else { -1.0 };
    let decision = event.decision_mark.as_ref()?;
    let outcome = event.outcome_mark.as_ref()?;
    let executable_exit = if side == "buy" {
        outcome.bid
    } else {
        outcome.ask
    };
    let decision_entry = if side == "buy" {
        decision.ask
    } else {
        decision.bid
    };
    let residual_quantity = requested - filled;
    let counterfactual_gross_quote = (residual_quantity > 0.0)
        .then_some(direction * residual_quantity * (executable_exit - decision_entry))
        .filter(|value| value.is_finite());
    let filled_gross_quote = if filled == 0.0 {
        None
    } else {
        validated_fill_quantities(event, symbol, side, filled).and_then(
            |(entry_notional, evidence_quantity)| {
                let gross =
                    direction * filled * (executable_exit - entry_notional / evidence_quantity);
                gross.is_finite().then_some(gross)
            },
        )
    };
    let filled_net_quote = filled_gross_quote
        .and_then(|gross| {
            validated_quote_entry_fees(event, symbol, side, filled).map(|fees| gross + fees)
        })
        .filter(|net| net.is_finite());
    Some(ExecutionMarkoutMetrics {
        counterfactual_gross_quote,
        avoided_loss_quote: counterfactual_gross_quote.map(|value| (-value).max(0.0)),
        filled_gross_quote,
        filled_net_quote,
    })
}

fn validated_fill_quantities(
    event: &ExecutionOutcomeEvent,
    symbol: &str,
    side: &str,
    filled: f64,
) -> Option<(f64, f64)> {
    if event.per_fill_fee_evidence.is_empty() {
        return None;
    }
    let opportunity_id = event.opportunity_id.as_deref()?;
    let execution_order_id = event.execution_order_id.as_deref()?;
    let mut fill_ids = std::collections::BTreeSet::new();
    let mut total_quantity = 0.0;
    let mut entry_notional = 0.0;
    for row in &event.per_fill_fee_evidence {
        let (fill_id, quantity, price) =
            settled_fill_evidence(row, opportunity_id, execution_order_id, symbol, side)?;
        if !fill_ids.insert(fill_id) {
            return None;
        }
        total_quantity += quantity;
        entry_notional += quantity * price;
    }
    (total_quantity.is_finite()
        && entry_notional.is_finite()
        && (total_quantity - filled).abs() <= 1e-9 * filled.max(1.0))
    .then_some((entry_notional, total_quantity))
}

fn settled_fill_evidence(
    row: &serde_json::Value,
    opportunity_id: &str,
    execution_order_id: &str,
    symbol: &str,
    side: &str,
) -> Option<(String, f64, f64)> {
    let source = &row["source_fill"];
    let fill_id = row["fill_id"].as_str()?;
    let settled_id = row["settled_pex_fill_id"].as_str()?;
    let quantity = source["quantity"].as_f64()?;
    let price = source["execution_price"].as_f64()?;
    let receipt_identity = &row["source_receipt_identity"];
    let receipt = &receipt_identity["settlement_receipt"];
    let settlement = &receipt["event"];
    if !fill_id.starts_with("pm-fill:v1:")
        || row["opportunity_id"].as_str() != Some(opportunity_id)
        || row["execution_order_id"].as_str() != Some(execution_order_id)
        || source["symbol"].as_str() != Some(symbol)
        || source["side"].as_str() != Some(side)
        || source["parent_order_id"].as_str() != Some(opportunity_id)
        || !quantity.is_finite()
        || quantity <= 0.0
        || !price.is_finite()
        || price <= 0.0
        || row["autotrader_order_timestamp"].as_u64().is_none()
        || receipt["source_system"].as_str() != Some("paper_exchange_simulator")
        || receipt["source_epoch"].as_str().is_none_or(str::is_empty)
        || receipt["local_cursor"]
            .as_u64()
            .is_none_or(|value| value == 0)
        || receipt["source_record_id"].as_str() != Some(settled_id)
        || receipt["source_timestamp_utc_ms"].as_u64()
            != settlement["source_timestamp_utc_ms"].as_u64()
        || settlement["source_system"].as_str() != receipt["source_system"].as_str()
        || settlement["source_epoch"].as_str() != receipt["source_epoch"].as_str()
        || settlement["source_cursor"].as_u64() != receipt["provider_cursor"].as_u64()
        || receipt["provider_cursor"].as_u64() != source["paper_exchange_source_cursor"].as_u64()
        || row["paper_exchange_execution_id"].as_str()
            != source["paper_exchange_execution_id"].as_str()
        || settlement["event_type"].as_str() != Some("settled_execution")
        || settlement["source_record_id"].as_str() != Some(settled_id)
        || settlement["execution_id"].as_str() != source["paper_exchange_execution_id"].as_str()
        || receipt_identity["execution_id"].as_str()
            != source["paper_exchange_execution_id"].as_str()
        || receipt_identity["source_schema_version"].as_str()
            != source["paper_exchange_schema_version"].as_str()
        || receipt_identity["source_epoch"].as_str()
            != source["paper_exchange_source_epoch"].as_str()
        || receipt_identity["source_cursor"].as_u64()
            != source["paper_exchange_source_cursor"].as_u64()
        || receipt_identity["request_fingerprint"].as_str()
            != source["paper_exchange_request_fingerprint"].as_str()
        || settlement["order_id"].as_str() != Some(opportunity_id)
        || settlement["symbol"].as_str() != Some(symbol)
        || settlement["side"].as_str() != Some(side)
        || settlement["quantity"]
            .as_f64()
            .is_none_or(|value| !same_finite(value, quantity))
        || settlement["price"]
            .as_f64()
            .is_none_or(|value| !same_finite(value, price))
    {
        return None;
    }
    Some((fill_id.to_owned(), quantity, price))
}

fn validated_quote_entry_fees(
    event: &ExecutionOutcomeEvent,
    symbol: &str,
    side: &str,
    filled: f64,
) -> Option<f64> {
    if event.fee_data_complete != Some(true)
        || event.cost_data_complete != Some(true)
        || event.after_cost_status != Some(strategy::ExecutionAfterCostStatus::Complete)
        || event.per_fill_fee_evidence.is_empty()
    {
        return None;
    }
    let quote_currency = symbol.split_once('-')?.1;
    let opportunity_id = event.opportunity_id.as_deref()?;
    let execution_order_id = event.execution_order_id.as_deref()?;
    let mut fee_total = 0.0;
    let mut total_quantity = 0.0;
    let mut fill_ids = std::collections::BTreeSet::new();
    let mut settled_ids = std::collections::BTreeSet::new();
    for row in &event.per_fill_fee_evidence {
        let source = &row["source_fill"];
        let fee = row["fee_amount"].as_f64()?;
        let fee_currency = row["fee_currency"].as_str()?;
        let (fill_id, quantity, _price) =
            settled_fill_evidence(row, opportunity_id, execution_order_id, symbol, side)?;
        let settled_id = row["settled_pex_fill_id"].as_str()?;
        let receipt = &row["source_receipt_identity"]["settlement_receipt"];
        let settlement = &receipt["event"];
        let fee_schedule = &row["fee_schedule_event"];
        let schedule_receipt = &row["source_receipt_identity"]["fee_schedule_receipt"];
        let schedule_receipt_event = &schedule_receipt["event"];
        let fill_timestamp = source["timestamp"].as_u64()?;
        let schedule_effective_from = fee_schedule["effective_from_utc_ms"].as_u64()?;
        let schedule_effective_to = fee_schedule["effective_to_utc_ms"].as_u64();
        if row["fee_known"].as_bool() != Some(true)
            || row["cost_data_complete"].as_bool() != Some(true)
            || row["quote_currency"].as_str() != Some(quote_currency)
            || row["fee_currency"].as_str() != Some(quote_currency)
            || !fee.is_finite()
            || !fill_ids.insert(fill_id.to_owned())
            || !settled_ids.insert(settled_id.to_owned())
            || settlement["fee"]
                .as_f64()
                .is_none_or(|value| !same_finite(value, fee))
            || fee_currency != quote_currency
            || settlement["fee_currency"].as_str() != Some(fee_currency)
            || settlement["fee_schedule_id"].as_str()
                != source["paper_exchange_fee_schedule_id"].as_str()
            || settlement["fee_schedule_version"].as_str()
                != source["paper_exchange_fee_schedule_version"].as_str()
            || row["source_receipt_identity"]["source_epoch"].as_str()
                != source["paper_exchange_source_epoch"].as_str()
            || row["source_receipt_identity"]["source_cursor"].as_u64()
                != source["paper_exchange_source_cursor"].as_u64()
            || row["source_receipt_identity"]["request_fingerprint"].as_str()
                != source["paper_exchange_request_fingerprint"].as_str()
            || row["source_receipt_identity"]["execution_id"].as_str()
                != source["paper_exchange_execution_id"].as_str()
            || fee_schedule["event_type"].as_str() != Some("fee_schedule")
            || schedule_receipt_event != fee_schedule
            || schedule_receipt["source_system"].as_str() != fee_schedule["source_system"].as_str()
            || schedule_receipt["source_epoch"]
                .as_str()
                .is_none_or(str::is_empty)
            || schedule_receipt["source_epoch"].as_str() != fee_schedule["source_epoch"].as_str()
            || schedule_receipt["local_cursor"]
                .as_u64()
                .is_none_or(|value| value == 0)
            || schedule_receipt["source_record_id"].as_str()
                != fee_schedule["source_record_id"].as_str()
            || schedule_receipt["provider_cursor"].as_u64()
                != fee_schedule["source_cursor"].as_u64()
            || schedule_receipt["source_timestamp_utc_ms"].as_u64()
                != fee_schedule["source_timestamp_utc_ms"].as_u64()
            || fee_schedule["source_system"].as_str()
                != Some("paper_exchange_simulator_configuration")
            || fee_schedule["source_epoch"]
                .as_str()
                .is_none_or(str::is_empty)
            || fee_schedule["source_cursor"]
                .as_u64()
                .is_none_or(|value| value == 0)
            || fee_schedule["source_record_id"]
                .as_str()
                .is_none_or(str::is_empty)
            || fee_schedule["symbol"].as_str() != Some(symbol)
            || fee_schedule["fee_schedule_id"].as_str()
                != source["paper_exchange_fee_schedule_id"].as_str()
            || fee_schedule["fee_schedule_version"].as_str()
                != source["paper_exchange_fee_schedule_version"].as_str()
            || settlement["fee_schedule_id"].as_str() != fee_schedule["fee_schedule_id"].as_str()
            || settlement["fee_schedule_version"].as_str()
                != fee_schedule["fee_schedule_version"].as_str()
            || fill_timestamp < schedule_effective_from
            || schedule_effective_to.is_some_and(|end| fill_timestamp >= end)
        {
            return None;
        }
        total_quantity += quantity;
        fee_total += fee;
    }
    (total_quantity.is_finite()
        && (total_quantity - filled).abs() <= 1e-9 * filled.max(1.0)
        && fee_total.is_finite())
    .then_some(fee_total)
}

fn same_finite(left: f64, right: f64) -> bool {
    left.is_finite()
        && right.is_finite()
        && (left - right).abs() <= 1e-9 * left.abs().max(right.abs()).max(1.0)
}

fn valid_execution_horizon_marks(event: &ExecutionOutcomeEvent) -> bool {
    let (Some(decision), Some(outcome)) =
        (event.decision_mark.as_ref(), event.outcome_mark.as_ref())
    else {
        return false;
    };
    let valid = |mark: &strategy::ExecutionMarketMark| {
        mark.source_system == "paper_exchange.market_data_cache"
            && !mark.symbol.trim().is_empty()
            && mark.symbol.len() <= 64
            && mark.quote_timestamp_ms > 0
            && mark.bid.is_finite()
            && mark.bid > 0.0
            && mark.ask.is_finite()
            && mark.ask >= mark.bid
            && !mark.source_epoch.trim().is_empty()
            && mark.source_cursor > 0
            && mark.source_record_id
                == format!(
                    "paper-book:v1:{}:{}:{}",
                    mark.source_epoch, mark.symbol, mark.source_cursor
                )
    };
    valid(decision)
        && valid(outcome)
        && event.horizon_ms == Some(5_000)
        && decision.symbol == outcome.symbol
        && decision.source_epoch == outcome.source_epoch
        && outcome.source_cursor > decision.source_cursor
        && decision
            .quote_timestamp_ms
            .checked_add(5_000)
            .is_some_and(|target| {
                outcome.quote_timestamp_ms >= target
                    && outcome.quote_timestamp_ms <= target.saturating_add(4_000)
            })
}

fn eligible_execution_outcome(_event: &ExecutionOutcomeEvent) -> bool {
    // Execution markouts are exposed as bounded research evidence only. They
    // do not alter legacy execution-profile learning until a validated policy
    // consumer explicitly uses these exact-profile cohorts.
    false
}

pub(super) fn decayed_execution_stat(
    mut stats: ExecutionLearningStat,
    now: u64,
) -> ExecutionLearningStat {
    if stats.updated_at_ms != 0 {
        let weight = 0.5_f64.powf(
            now.saturating_sub(stats.updated_at_ms) as f64 / (7.0 * 24.0 * 60.0 * 60.0 * 1_000.0),
        );
        stats.samples = (stats.samples as f64 * weight).round() as usize;
        stats.filled_samples =
            ((stats.filled_samples as f64 * weight).round() as usize).min(stats.samples);
        stats.fill_rate_total *= weight;
        stats.cost_notional *= weight;
        stats.all_in_cost_notional_bps *= weight;
    }
    stats
}

pub(super) fn aggregate_execution_stats(
    request: &ExecutionLearningRequest,
    prefix: &str,
    suffix: &str,
) -> ExecutionLearningStat {
    let now = now_ms();
    request
        .learning
        .iter()
        //TODO do not iterate every time we add something new.
        //Need a way to have the data structure determine the bucket and simply append this learning outcome to that bucket of information i.e. strategy + symbol = Bucket[outcome1, outcome2].
        .filter(|(key, _)| key.starts_with(prefix) && key.ends_with(suffix))
        .map(|(_, stats)| decayed_execution_stat(stats.clone(), now))
        .fold(
            ExecutionLearningStat {
                samples: 0,
                filled_samples: 0,
                fill_rate_total: 0.0,
                cost_notional: 0.0,
                all_in_cost_notional_bps: 0.0,
                updated_at_ms: now,
            },
            |mut total, stats| {
                total.samples += stats.samples;
                total.filled_samples += stats.filled_samples;
                total.fill_rate_total += stats.fill_rate_total;
                total.cost_notional += stats.cost_notional;
                total.all_in_cost_notional_bps += stats.all_in_cost_notional_bps;
                total
            },
        )
}

pub(super) fn learned_order_type(request: &ExecutionLearningRequest) -> Option<String> {
    const MIN_SAMPLES: usize = 10;
    const MIN_FILLS: usize = 5;
    if !request.allow_order_type_adaptation {
        return Some(request.baseline_order_type.clone());
    }
    let baseline = aggregate_execution_stats(
        request,
        &format!("{}:P", request.context),
        &format!(":exec:{}", request.baseline_order_type),
    );
    if baseline.samples < MIN_SAMPLES
        || baseline.filled_samples < MIN_FILLS
        || baseline.cost_notional <= 0.0
    {
        return Some(request.baseline_order_type.clone());
    }
    let baseline_cost = baseline.all_in_cost_notional_bps / baseline.cost_notional;
    let baseline_fill = baseline.fill_rate_total / baseline.samples as f64;
    request
        .order_types
        .iter()
        .filter(|kind| *kind != &request.baseline_order_type)
        .filter_map(|kind| {
            let stats = aggregate_execution_stats(
                request,
                &format!("{}:P", request.context), //TODO remove prefix, postfix - lets instead have a composite key and multiple different maps to look up the items by different ids
                &format!(":exec:{kind}"),
            );
            if stats.samples < MIN_SAMPLES
                || stats.filled_samples < MIN_FILLS
                || stats.cost_notional <= 0.0
            {
                return None;
            }
            let cost = stats.all_in_cost_notional_bps / stats.cost_notional;
            let fill = stats.fill_rate_total / stats.samples as f64;
            (fill + 0.05 >= baseline_fill && cost + 0.5 < baseline_cost)
                .then_some((kind.clone(), cost))
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .map(|(kind, _)| kind)
        .or_else(|| Some(request.baseline_order_type.clone()))
}

pub(super) fn choose_execution_profile(
    request: &ExecutionLearningRequest,
    order_type: &str,
    explore: bool,
) -> usize {
    const MIN_SAMPLES: usize = 10;
    const MIN_FILLS: usize = 5;
    let profiles = (0..request.profile_count)
        .map(|profile| {
            let prefix = format!("{}:P{profile}:", request.context);
            let suffix = format!(":exec:{order_type}");
            (
                profile,
                aggregate_execution_stats(request, &prefix, &suffix),
            )
        })
        .collect::<Vec<_>>();
    if explore {
        if let Some((profile, _)) = profiles
            .iter()
            .filter(|(_, stats)| stats.samples < MIN_SAMPLES || stats.filled_samples < MIN_FILLS)
            .min_by_key(|(_, stats)| stats.samples)
        {
            return *profile;
        }
    }
    profiles
        .iter()
        .filter(|(_, stats)| {
            stats.samples >= MIN_SAMPLES
                && stats.filled_samples >= MIN_FILLS
                && stats.cost_notional > 0.0
                && stats.fill_rate_total / stats.samples as f64 >= 0.60
        })
        .min_by(|left, right| {
            (left.1.all_in_cost_notional_bps / left.1.cost_notional)
                .total_cmp(&(right.1.all_in_cost_notional_bps / right.1.cost_notional))
        })
        .map(|(profile, _)| *profile)
        .unwrap_or(0)
}

pub(super) fn learned_schedule_threshold(request: &ExecutionLearningRequest) -> (f64, usize) {
    const MIN_SAMPLES: usize = 10;
    const MIN_FILLS: usize = 5;
    let mut threshold: f64 = 0.25;
    let mut paired_samples = 0;
    //TODO remove hardcoding
    for (bucket, lower, upper) in [
        ("05_10", 0.05_f64, 0.10_f64),
        ("10_15", 0.10, 0.15),
        ("15_25", 0.15, 0.25),
        ("25_40", 0.25, 0.40),
        ("ge40", 0.40, 1.0),
    ] {
        let marker = format!(":depth:{bucket}:");
        let mut scheduled = ExecutionLearningStat {
            samples: 0,
            filled_samples: 0,
            fill_rate_total: 0.0,
            cost_notional: 0.0,
            all_in_cost_notional_bps: 0.0,
            updated_at_ms: 0,
        };
        let mut alternatives = scheduled.clone();
        for (key, raw) in request.learning.iter().filter(|(key, _)| {
            key.starts_with(&format!("{}:P", request.context)) && key.contains(&marker)
        }) {
            let stats = decayed_execution_stat(raw.clone(), now_ms());
            let target = if key.ends_with(":exec:Vwap") || key.ends_with(":exec:Twap") {
                &mut scheduled
            } else {
                &mut alternatives
            };
            target.samples += stats.samples;
            target.filled_samples += stats.filled_samples;
            target.fill_rate_total += stats.fill_rate_total;
            target.cost_notional += stats.cost_notional;
            target.all_in_cost_notional_bps += stats.all_in_cost_notional_bps;
        }
        if scheduled.samples < MIN_SAMPLES
            || scheduled.filled_samples < MIN_FILLS
            || scheduled.cost_notional <= 0.0
        {
            continue;
        }
        paired_samples += scheduled.samples + alternatives.samples;
        if alternatives.samples >= MIN_SAMPLES
            && alternatives.filled_samples >= MIN_FILLS
            && alternatives.cost_notional > 0.0
        {
            let s_cost = scheduled.all_in_cost_notional_bps / scheduled.cost_notional;
            let a_cost = alternatives.all_in_cost_notional_bps / alternatives.cost_notional;
            let s_fill = scheduled.fill_rate_total / scheduled.samples as f64;
            let a_fill = alternatives.fill_rate_total / alternatives.samples as f64;
            if s_cost + 0.5 < a_cost && s_fill + 0.05 >= a_fill {
                threshold = threshold.min(lower.max(0.05));
            } else if s_cost > a_cost + 0.5 && s_fill + 0.05 < a_fill {
                threshold = threshold.max(upper.min(1.0));
            }
        }
    }
    (threshold.clamp(0.05, 1.0), paired_samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    fn request() -> ExecutionLearningRequest {
        ExecutionLearningRequest {
            context: "ctx".into(),
            baseline_order_type: "Limit".into(),
            order_types: vec!["Limit".into(), "Market".into()],
            profile_count: 2,
            risk_appetite: 0.5,
            allow_order_type_adaptation: true,
            explore_profile_order_types: Vec::new(),
            learning: BTreeMap::new(),
        }
    }

    fn stat(
        samples: usize,
        fills: usize,
        rate_total: f64,
        notional: f64,
        bps_total: f64,
    ) -> ExecutionLearningStat {
        ExecutionLearningStat {
            samples,
            filled_samples: fills,
            fill_rate_total: rate_total,
            cost_notional: notional,
            all_in_cost_notional_bps: bps_total,
            updated_at_ms: 0,
        }
    }

    // This fixture intentionally has no fee or after-cost outcome evidence.
    // It verifies coverage reporting and fail-closed aggregation only.
    fn unknown_fee_event(event_id: &str, opportunity_id: &str) -> ExecutionOutcomeEvent {
        let observed_at_ms = now_ms();
        let source_mark = |quote_timestamp_ms, source_cursor| strategy::ExecutionMarketMark {
            symbol: "BTC-USDT".into(),
            quote_timestamp_ms,
            bid: 49_999.0,
            ask: 50_001.0,
            source_system: "paper_exchange.market_data_cache".into(),
            source_epoch: "paper-epoch-1".into(),
            source_cursor,
            source_record_id: format!("paper-book:v1:paper-epoch-1:BTC-USDT:{source_cursor}"),
        };
        ExecutionOutcomeEvent {
            event_id: event_id.into(),
            observed_at_ms,
            context: "ctx:P0".into(),
            order_type: "Limit".into(),
            filled: true,
            fill_rate: 0.5,
            cost_notional: 0.0,
            all_in_cost_notional_bps: 0.0,
            opportunity_id: Some(opportunity_id.into()),
            symbol: Some("BTC-USDT".into()),
            execution_order_id: Some("execution-order-1".into()),
            strategy_profile_id: Some("strategy-profile-1".into()),
            strategy_profile_version: Some(4),
            execution_profile_id: Some("execution-profile-1".into()),
            execution_profile_version: Some(2),
            source_quote_id: None,
            source_quote_timestamp_ms: None,
            fee_data_complete: None,
            cost_data_complete: None,
            requested_quantity: Some(2.0),
            filled_quantity: Some(1.0),
            side: Some("buy".into()),
            signed_filled_quantity: Some(1.0),
            terminal_status: Some(strategy::ExecutionTerminalStatus::PartiallyFilled),
            horizon_ms: Some(5_000),
            horizon_status: Some(strategy::ExecutionOutcomeHorizonStatus::Complete),
            decision_mark: Some(source_mark(observed_at_ms.saturating_sub(10_000), 10)),
            outcome_mark: Some(source_mark(observed_at_ms.saturating_sub(5_000), 12)),
            after_cost_status: Some(strategy::ExecutionAfterCostStatus::UnknownFeeEvidence),
            per_fill_fee_evidence: Vec::new(),
        }
    }

    fn complete_buy_event(event_id: &str, outcome_bid: f64) -> ExecutionOutcomeEvent {
        let mut event = unknown_fee_event(event_id, "opportunity-1");
        event.execution_order_id = Some("execution-order-1".into());
        event.fee_data_complete = Some(true);
        event.cost_data_complete = Some(true);
        event.after_cost_status = Some(strategy::ExecutionAfterCostStatus::Complete);
        let schedule = serde_json::json!({
            "event_type":"fee_schedule",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"fee-epoch-1",
            "source_cursor":10,
            "source_record_id":"schedule-event-1",
            "source_timestamp_utc_ms":event.observed_at_ms,
            "symbol":"BTC-USDT",
            "fee_schedule_id":"schedule-1",
            "fee_schedule_version":"v1",
            "effective_from_utc_ms":1,
            "effective_to_utc_ms":null,
            "maker_rate":0.001,
            "taker_rate":0.001
        });
        let settlement_event = serde_json::json!({
            "event_type":"settled_execution",
            "source_system":"paper_exchange_simulator",
            "source_epoch":"financial-epoch-1",
            "source_cursor":7,
            "source_record_id":"settled-fill-1",
            "source_timestamp_utc_ms":event.observed_at_ms,
            "execution_id":"paper-match-7",
            "order_id":"opportunity-1",
            "symbol":"BTC-USDT",
            "side":"buy",
            "quantity":1.0,
            "price":50002.0,
            "fee":-50.002,
            "fee_currency":"USDT",
            "fee_schedule_id":"schedule-1",
            "fee_schedule_version":"v1"
        });
        let settlement_receipt = serde_json::json!({
            "local_cursor":100,
            "source_system":"paper_exchange_simulator",
            "source_epoch":"financial-epoch-1",
            "source_record_id":"settled-fill-1",
            "provider_cursor":7,
            "source_timestamp_utc_ms":event.observed_at_ms,
            "event":settlement_event
        });
        let fee_schedule_receipt = serde_json::json!({
            "local_cursor":90,
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"fee-epoch-1",
            "source_record_id":"schedule-event-1",
            "provider_cursor":10,
            "source_timestamp_utc_ms":event.observed_at_ms,
            "event":schedule
        });
        event.outcome_mark.as_mut().unwrap().bid = outcome_bid;
        event.per_fill_fee_evidence = vec![serde_json::json!({
            "fill_id":"pm-fill:v1:pm-epoch-1:7",
            "settled_pex_fill_id":"settled-fill-1",
            "paper_exchange_execution_id":"paper-match-7",
            "opportunity_id":"opportunity-1",
            "execution_order_id":"execution-order-1",
            "autotrader_order_timestamp":event.observed_at_ms,
            "fee_known":true,
            "fee_amount":-50.002,
            "fee_currency":"USDT",
            "quote_currency":"USDT",
            "cost_data_complete":true,
            "fee_schedule_event":schedule,
            "source_receipt_identity":{
                "source_schema_version":"paper_exchange_match:v1",
                "source_epoch":"paper-epoch-1",
                "source_cursor":7,
                "request_fingerprint":"fingerprint-7",
                "execution_id":"paper-match-7",
                "settlement_receipt":settlement_receipt,
                "fee_schedule_receipt":fee_schedule_receipt
            },
            "source_fill":{
                "quantity":1.0,
                "execution_price":50002.0,
                "symbol":"BTC-USDT",
                "side":"buy",
                "parent_order_id":"opportunity-1",
                "timestamp":event.observed_at_ms,
                "paper_exchange_schema_version":"paper_exchange_match:v1",
                "paper_exchange_source_epoch":"paper-epoch-1",
                "paper_exchange_source_cursor":7,
                "paper_exchange_execution_id":"paper-match-7",
                "paper_exchange_request_fingerprint":"fingerprint-7",
                "paper_exchange_fee_schedule_id":"schedule-1",
                "paper_exchange_fee_schedule_version":"v1"
            }
        })];
        event
    }

    fn complete_sell_event(event_id: &str) -> ExecutionOutcomeEvent {
        let mut event = complete_buy_event(event_id, 50_005.0);
        event.side = Some("sell".into());
        event.signed_filled_quantity = Some(-1.0);
        event.decision_mark.as_mut().unwrap().bid = 49_999.0;
        event.outcome_mark.as_mut().unwrap().bid = 50_005.0;
        event.outcome_mark.as_mut().unwrap().ask = 50_007.0;
        let fill = &mut event.per_fill_fee_evidence[0];
        fill["fee_amount"] = serde_json::json!(-49.998);
        fill["source_fill"]["side"] = serde_json::json!("sell");
        fill["source_fill"]["execution_price"] = serde_json::json!(49_998.0);
        fill["source_receipt_identity"]["settlement_receipt"]["event"]["side"] =
            serde_json::json!("sell");
        fill["source_receipt_identity"]["settlement_receipt"]["event"]["price"] =
            serde_json::json!(49_998.0);
        fill["source_receipt_identity"]["settlement_receipt"]["event"]["fee"] =
            serde_json::json!(-49.998);
        event
    }

    fn complete_full_buy_event(event_id: &str) -> ExecutionOutcomeEvent {
        let mut event = complete_buy_event(event_id, 49_993.0);
        event.requested_quantity = Some(1.0);
        event.fill_rate = 1.0;
        event.terminal_status = Some(strategy::ExecutionTerminalStatus::Filled);
        event
    }

    async fn post_outcome(path: &std::path::Path, event: serde_json::Value) -> StatusCode {
        let response = crate::router(path.to_path_buf())
            .unwrap()
            .oneshot(
                Request::post("/execution-outcomes")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&event).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        response.status()
    }

    fn route_test_path(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "learning-execution-outcome-{label}-{}-{}.sqlite",
            std::process::id(),
            now_ms()
        ))
    }

    fn remove_route_test_db(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn execution_stat_decay_and_aggregation_preserve_recent_counts() {
        let decayed = decayed_execution_stat(stat(20, 10, 12.0, 100.0, 300.0), 0);
        assert_eq!(decayed.samples, 20);
        let mut req = request();
        req.learning
            .insert("ctx:P0:exec:Limit".into(), stat(4, 3, 2.0, 10.0, 30.0));
        req.learning
            .insert("ctx:P1:exec:Limit".into(), stat(6, 2, 4.0, 20.0, 40.0));
        req.learning.insert(
            "other:P0:exec:Limit".into(),
            stat(100, 100, 100.0, 100.0, 0.0),
        );
        let total = aggregate_execution_stats(&req, "ctx:P", ":exec:Limit");
        assert_eq!(total.samples, 10);
        assert_eq!(total.filled_samples, 5);
        assert_eq!(total.cost_notional, 30.0);
    }

    #[test]
    fn unavailable_fee_and_after_cost_contracts_are_never_eligible() {
        let event = unknown_fee_event("unknown-fees", "opportunity-1");
        assert!(!eligible_execution_outcome(&event));

        let mut unknown = event.clone();
        unknown.source_quote_id = None;
        unknown.fee_data_complete = None;
        assert!(!eligible_execution_outcome(&unknown));
        let mut legacy_zero = event.clone();
        legacy_zero.opportunity_id = None;
        legacy_zero.fee_data_complete = None;
        legacy_zero.cost_data_complete = None;
        legacy_zero.cost_notional = 0.0;
        legacy_zero.all_in_cost_notional_bps = 0.0;
        assert!(!eligible_execution_outcome(&legacy_zero));

        let mut malformed = event.clone();
        malformed.terminal_status = Some(strategy::ExecutionTerminalStatus::Filled);
        assert!(!eligible_execution_outcome(&malformed));
        let mut wrong_epoch = event.clone();
        wrong_epoch.outcome_mark.as_mut().unwrap().source_epoch = "paper-epoch-2".into();
        wrong_epoch.outcome_mark.as_mut().unwrap().source_record_id =
            "paper-book:v1:paper-epoch-2:BTC-USDT:12".into();
        assert!(!eligible_execution_outcome(&wrong_epoch));
        let mut late = event.clone();
        late.outcome_mark.as_mut().unwrap().quote_timestamp_ms += 4_001;
        assert!(!eligible_execution_outcome(&late));
        let mut partial_mismatch = event;
        partial_mismatch.fill_rate = 1.0;
        assert!(!eligible_execution_outcome(&partial_mismatch));
    }

    #[test]
    fn long_markout_uses_executable_bid_and_subtracts_exact_quote_fees() {
        let event = complete_buy_event("filled-buy", 49_993.0);
        let metrics = execution_markout_metrics(&event).unwrap();
        assert_eq!(metrics.filled_gross_quote, Some(-9.0));
        assert!((metrics.filled_net_quote.unwrap() + 59.002).abs() < 1e-9);
        assert_eq!(metrics.counterfactual_gross_quote, Some(-8.0));
        assert_eq!(metrics.avoided_loss_quote, Some(8.0));

        let mut malformed_fee = event.clone();
        malformed_fee.per_fill_fee_evidence[0]["cost_data_complete"] =
            serde_json::Value::Bool(false);
        let metrics = execution_markout_metrics(&malformed_fee).unwrap();
        assert_eq!(metrics.filled_gross_quote, Some(-9.0));
        assert_eq!(metrics.filled_net_quote, None);

        let mut altered_receipt = event;
        altered_receipt.per_fill_fee_evidence[0]["source_receipt_identity"]["settlement_receipt"]
            ["event"]["fee"] = serde_json::json!(-49.0);
        let metrics = execution_markout_metrics(&altered_receipt).unwrap();
        assert_eq!(metrics.filled_gross_quote, Some(-9.0));
        assert_eq!(metrics.filled_net_quote, None);
    }

    #[test]
    fn short_markout_uses_executable_ask_and_subtracts_exact_quote_fees() {
        let event = complete_sell_event("filled-sell");
        let metrics = execution_markout_metrics(&event).unwrap();
        assert_eq!(metrics.filled_gross_quote, Some(-9.0));
        assert!((metrics.filled_net_quote.unwrap() + 58.998).abs() < 1e-9);
        assert_eq!(metrics.counterfactual_gross_quote, Some(-8.0));
        assert_eq!(metrics.avoided_loss_quote, Some(8.0));

        let mut wrong_declared_horizon = event;
        wrong_declared_horizon.horizon_ms = Some(10_000);
        assert!(execution_markout_metrics(&wrong_declared_horizon).is_none());
    }

    #[test]
    fn full_fill_markout_has_no_unfilled_counterfactual_component() {
        let event = complete_full_buy_event("filled-full-buy");
        let metrics = execution_markout_metrics(&event).unwrap();
        assert_eq!(metrics.filled_gross_quote, Some(-9.0));
        assert!((metrics.filled_net_quote.unwrap() + 59.002).abs() < 1e-9);
        assert_eq!(metrics.counterfactual_gross_quote, None);
        assert_eq!(metrics.avoided_loss_quote, None);
    }

    #[test]
    fn no_fill_reports_gross_missed_opportunity_or_avoided_loss_without_actual_pnl() {
        let mut event = unknown_fee_event("no-fill", "opportunity-no-fill");
        event.filled = false;
        event.fill_rate = 0.0;
        event.filled_quantity = Some(0.0);
        event.signed_filled_quantity = Some(0.0);
        event.terminal_status = Some(strategy::ExecutionTerminalStatus::NoFill);
        event.per_fill_fee_evidence.clear();
        event.outcome_mark.as_mut().unwrap().bid = 50_010.0;
        event.outcome_mark.as_mut().unwrap().ask = 50_012.0;
        let metrics = execution_markout_metrics(&event).unwrap();
        assert_eq!(metrics.counterfactual_gross_quote, Some(18.0));
        assert_eq!(metrics.avoided_loss_quote, Some(0.0));
        assert_eq!(metrics.filled_gross_quote, None);
        assert_eq!(metrics.filled_net_quote, None);

        event.outcome_mark.as_mut().unwrap().bid = 49_993.0;
        event.outcome_mark.as_mut().unwrap().ask = 49_995.0;
        let metrics = execution_markout_metrics(&event).unwrap();
        assert_eq!(metrics.counterfactual_gross_quote, Some(-16.0));
        assert_eq!(metrics.avoided_loss_quote, Some(16.0));
        assert_eq!(metrics.filled_net_quote, None);
    }

    #[test]
    fn complete_markouts_aggregate_uncertainty_within_exact_profile_side_cohort() {
        let cohort_key = "strategy:strategy-profile-1@4|execution:execution-profile-1@2|symbol:BTC-USDT|side:buy";
        let mut state = LearningState::default();
        for index in 0..MIN_EXECUTION_MARKOUT_SAMPLES_FOR_UNCERTAINTY {
            let outcome_bid = if index % 2 == 0 { 49_993.0 } else { 50_001.0 };
            let mut event = complete_buy_event(&format!("markout-{index}"), outcome_bid);
            let opportunity_id = format!("opportunity-{index}");
            event.opportunity_id = Some(opportunity_id.clone());
            event.per_fill_fee_evidence[0]["opportunity_id"] =
                serde_json::json!(opportunity_id.clone());
            event.per_fill_fee_evidence[0]["source_fill"]["parent_order_id"] =
                serde_json::json!(opportunity_id.clone());
            event.per_fill_fee_evidence[0]["source_receipt_identity"]["settlement_receipt"]["event"]
                ["order_id"] = serde_json::json!(opportunity_id);
            record_execution_cohort_coverage(&mut state, cohort_key, &event);
        }
        let summary = &state.execution_outcome_cohorts[cohort_key].summary;
        assert_eq!(
            summary.opportunities,
            MIN_EXECUTION_MARKOUT_SAMPLES_FOR_UNCERTAINTY
        );
        assert_eq!(
            summary.complete_after_cost,
            MIN_EXECUTION_MARKOUT_SAMPLES_FOR_UNCERTAINTY
        );
        assert_eq!(
            summary.effective_n,
            MIN_EXECUTION_MARKOUT_SAMPLES_FOR_UNCERTAINTY as f64
        );
        assert!(summary.variance_after_entry_cost_markout_quote.unwrap() > 0.0);
        assert!(summary.standard_error_quote.unwrap() > 0.0);
        assert_eq!(
            summary.uncertainty_status,
            "nominal_normal_approximation_95pct_independence_unadjusted"
        );
    }

    #[tokio::test]
    async fn complete_markout_is_durable_and_idempotent_by_event_and_opportunity() {
        let path = route_test_path("complete-markout");
        let event = complete_buy_event("complete-event", 49_993.0);
        let event_json = serde_json::to_value(event).unwrap();
        assert_eq!(
            post_outcome(&path, event_json.clone()).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            post_outcome(&path, event_json.clone()).await,
            StatusCode::NO_CONTENT
        );
        let mut duplicate_opportunity = event_json;
        duplicate_opportunity["event_id"] = serde_json::json!("second-event-same-opportunity");
        duplicate_opportunity["order_type"] = serde_json::json!("Market");
        assert_eq!(
            post_outcome(&path, duplicate_opportunity).await,
            StatusCode::NO_CONTENT
        );

        let recovered = load_state(&path).unwrap();
        let cohort = &recovered.execution_outcome_cohorts[
            "strategy:strategy-profile-1@4|execution:execution-profile-1@2|symbol:BTC-USDT|side:buy"
        ]
        .summary;
        assert_eq!(cohort.opportunities, 1);
        assert_eq!(cohort.complete_after_cost, 1);
        assert_eq!(cohort.effective_n, 1.0);
        assert_eq!(cohort.uncertainty_status, "sparse_samples");
        assert!(recovered.execution_learning.is_empty());
        assert!(
            recovered
                .seen_execution_event_ids
                .contains("complete-event")
        );
        assert!(
            recovered
                .seen_execution_event_ids
                .contains("second-event-same-opportunity")
        );
        remove_route_test_db(&path);
    }

    #[test]
    fn execution_outcome_cohort_sample_caps_fail_closed() {
        let cohort_key = "strategy:strategy-profile-1@4|execution:execution-profile-1@2|symbol:BTC-USDT|side:buy";
        let mut state = LearningState::default();
        let mut summary = strategy::ExecutionOutcomeCohortSummary::default();
        summary.complete_after_cost = MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT;
        summary.counterfactual_samples = MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT;
        summary.filled_gross_samples = MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT;
        state.execution_outcome_cohorts.insert(
            cohort_key.to_owned(),
            ExecutionOutcomeCohortState { summary },
        );
        record_execution_cohort_coverage(
            &mut state,
            cohort_key,
            &complete_buy_event("over-cap", 49_993.0),
        );
        let summary = &state.execution_outcome_cohorts[cohort_key].summary;
        assert_eq!(
            summary.complete_after_cost,
            MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT
        );
        assert_eq!(
            summary.counterfactual_samples,
            MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT
        );
        assert_eq!(
            summary.filled_gross_samples,
            MAX_EXECUTION_OUTCOME_SAMPLES_PER_COHORT
        );
        assert!(summary.sample_cap_reached);
    }

    #[tokio::test]
    async fn execution_outcome_route_deduplicates_ineligible_rows_and_preserves_legacy_stats() {
        let path = route_test_path("legacy");
        let mut state = LearningState::default();
        state.execution_learning.insert(
            "legacy-snapshot:exec:Limit".into(),
            stat(12, 8, 10.0, 50.0, 75.0),
        );
        persist(&path, &state).unwrap();

        let legacy = serde_json::json!({
            "event_id": "legacy-event",
            "observed_at_ms": now_ms(),
            "context": "ctx:P0",
            "order_type": "Limit",
            "filled": false,
            "fill_rate": 0.0,
            "cost_notional": 0.0,
            "all_in_cost_notional_bps": 0.0
        });
        assert_eq!(
            post_outcome(&path, legacy.clone()).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(post_outcome(&path, legacy).await, StatusCode::NO_CONTENT);

        let recovered = load_state(&path).unwrap();
        assert_eq!(
            recovered.execution_learning["legacy-snapshot:exec:Limit"].samples,
            12
        );
        assert!(
            !recovered
                .execution_learning
                .contains_key("ctx:P0:exec:Limit")
        );
        assert!(recovered.seen_execution_event_ids.contains("legacy-event"));
        remove_route_test_db(&path);
    }

    #[tokio::test]
    async fn execution_outcome_route_reports_exact_cohort_coverage_without_fake_returns() {
        let path = route_test_path("boundary");
        let mut unknown =
            serde_json::to_value(unknown_fee_event("unknown-event", "opp-1")).unwrap();
        unknown["fee_data_complete"] = serde_json::Value::Null;
        assert_eq!(post_outcome(&path, unknown).await, StatusCode::NO_CONTENT);

        let mut malformed =
            serde_json::to_value(unknown_fee_event("malformed-event", "opp-2")).unwrap();
        malformed["filled_quantity"] = serde_json::json!(3.0);
        assert_eq!(post_outcome(&path, malformed).await, StatusCode::NO_CONTENT);

        let mut partial =
            serde_json::to_value(unknown_fee_event("partial-event", "opp-3")).unwrap();
        partial["cost_data_complete"] = serde_json::Value::Bool(false);
        assert_eq!(post_outcome(&path, partial).await, StatusCode::NO_CONTENT);

        let mut duplicate_opportunity =
            serde_json::to_value(unknown_fee_event("duplicate-opportunity-event", "opp-1"))
                .unwrap();
        duplicate_opportunity["order_type"] = serde_json::json!("Market");
        assert_eq!(
            post_outcome(&path, duplicate_opportunity).await,
            StatusCode::NO_CONTENT
        );
        let recovered = load_state(&path).unwrap();
        assert!(recovered.execution_learning.is_empty());
        let cohort = &recovered.execution_outcome_cohorts[
            "strategy:strategy-profile-1@4|execution:execution-profile-1@2|symbol:BTC-USDT|side:buy"
        ].summary;
        assert_eq!(cohort.opportunities, 2);
        assert_eq!(cohort.horizon_complete, 2);
        assert_eq!(cohort.unknown_fee_evidence, 2);
        assert_eq!(cohort.complete_after_cost, 0);
        assert_eq!(cohort.effective_n, 0.0);
        assert_eq!(cohort.standard_error_quote, None);
        assert_eq!(cohort.confidence_interval_95_quote, None);
        assert_eq!(cohort.uncertainty_status, "no_complete_after_cost_samples");
        assert!(recovered.seen_execution_event_ids.contains("unknown-event"));
        assert!(
            recovered
                .seen_execution_event_ids
                .contains("malformed-event")
        );
        assert!(recovered.seen_execution_event_ids.contains("partial-event"));
        assert!(
            recovered
                .seen_execution_event_ids
                .contains("duplicate-opportunity-event")
        );
        remove_route_test_db(&path);
    }

    #[test]
    fn order_type_adaptation_requires_evidence_and_prefers_lower_cost() {
        let mut req = request();
        assert_eq!(learned_order_type(&req).as_deref(), Some("Limit"));
        req.allow_order_type_adaptation = false;
        assert_eq!(learned_order_type(&req).as_deref(), Some("Limit"));
        req.allow_order_type_adaptation = true;
        req.learning
            .insert("ctx:P0:exec:Limit".into(), stat(12, 8, 10.0, 100.0, 500.0));
        req.learning
            .insert("ctx:P0:exec:Market".into(), stat(12, 8, 10.0, 100.0, 100.0));
        assert_eq!(learned_order_type(&req).as_deref(), Some("Market"));
    }

    #[test]
    fn profile_selection_explores_under_sampled_profiles_then_minimizes_cost() {
        let mut req = request();
        req.learning
            .insert("ctx:P0:exec:Limit".into(), stat(12, 8, 10.0, 100.0, 300.0));
        assert_eq!(choose_execution_profile(&req, "Limit", true), 1);
        req.learning
            .insert("ctx:P1:exec:Limit".into(), stat(12, 8, 10.0, 100.0, 100.0));
        assert_eq!(choose_execution_profile(&req, "Limit", false), 1);
    }

    #[test]
    fn schedule_threshold_changes_only_when_paired_bucket_evidence_supports_it() {
        let mut req = request();
        assert_eq!(learned_schedule_threshold(&req), (0.25, 0));
        req.learning.insert(
            "ctx:P0:depth:05_10:exec:Vwap".into(),
            stat(10, 8, 8.0, 10.0, 10.0),
        );
        req.learning.insert(
            "ctx:P0:depth:05_10:exec:Limit".into(),
            stat(10, 8, 8.0, 10.0, 100.0),
        );
        let (threshold, samples) = learned_schedule_threshold(&req);
        assert_eq!(threshold, 0.05);
        assert_eq!(samples, 20);
    }
}
