use serde_json::{Value, json};

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ScoutOutcomesQuery {
    pub since_ms: Option<u64>,
    pub page: Option<usize>,
    pub page_size: Option<usize>,
    pub source: Option<String>,
    pub status: Option<String>,
    pub learning_symbol: Option<String>,
    pub sort_by: Option<String>,
    pub sort_direction: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ScoutPlannerPopulation {
    submitted_plan_requests: usize,
    submitted_input_candidate_records: usize,
    expanded_candidate_records: usize,
    caller_marked_eligible_expanded_candidates: usize,
    selected_expanded_candidates: usize,
    not_selected_expanded_candidates: usize,
    selected_audit_decision_ids: usize,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ScoutInstancePopulation {
    simulated_instance_records: usize,
    distinct_decision_ids: usize,
    evaluated_instance_records: usize,
    still_open_instance_records: usize,
    aggregate_complete: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ScoutOutcomePopulation {
    evaluated_outcome_records: usize,
    distinct_decision_ids: usize,
    distinct_sample_group_ids: usize,
    aggregate_complete: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ScoutFunnelGroup {
    key: String,
    symbol: Option<String>,
    strategy: Option<String>,
    planner: ScoutPlannerPopulation,
    instances: ScoutInstancePopulation,
    outcomes: ScoutOutcomePopulation,
}

#[derive(Default)]
struct ScoutFunnelGroupBuilder {
    symbol: Option<String>,
    strategy: Option<String>,
    plan_requests: std::collections::BTreeSet<String>,
    input_candidates: usize,
    expanded_candidates: usize,
    caller_marked_eligible: usize,
    selected_candidates: usize,
    not_selected_candidates: usize,
    selected_audit_decisions: std::collections::BTreeSet<String>,
    instance_records: usize,
    instance_decisions: std::collections::BTreeSet<String>,
    evaluated_instances: usize,
    open_instances: usize,
    outcome_records: usize,
    outcome_decisions: std::collections::BTreeSet<String>,
    outcome_sample_groups: std::collections::BTreeSet<String>,
    exact_instances: Option<ScoutInstancePopulation>,
    exact_outcomes: Option<ScoutOutcomePopulation>,
}

#[derive(Default)]
struct ScoutInstanceAggregate {
    population: ScoutInstancePopulation,
    groups: Vec<(Option<String>, Option<String>, ScoutInstancePopulation)>,
    group_count: usize,
}

#[derive(Default)]
struct ScoutOutcomeAggregate {
    population: ScoutOutcomePopulation,
    groups: Vec<(Option<String>, Option<String>, ScoutOutcomePopulation)>,
    group_count: usize,
}

#[derive(Default)]
struct ScoutCounts {
    total: usize,
    open: usize,
    wins: usize,
    losses: usize,
    flats: usize,
    unavailable: usize,
}

#[derive(Default)]
struct LearningAggregate {
    kind: String,
    symbol: String,
    strategy: String,
    scenario: String,
    parameter: Option<String>,
    value: Option<f64>,
    entry_eligible: Option<bool>,
    level: Option<f64>,
    count: usize,
    wins: usize,
    returns: Vec<f64>,
    paired_deltas: Vec<f64>,
}

const SCOUT_FUNNEL_MAX_SEARCH_REQUESTS: usize = 25;
const SCOUT_FUNNEL_MAX_CANDIDATE_ROWS: usize = 1_000;
const SCOUT_FUNNEL_MAX_INSTANCE_ROWS: usize = 500;
const SCOUT_FUNNEL_MAX_OUTCOME_ROWS: usize = 500;
const SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS: usize = 500;
const SCOUT_FUNNEL_MAX_OUTPUT_GROUPS: usize = 1_000;
const SCOUT_FUNNEL_MAX_PLANNER_ROW_BYTES: usize = 256 * 1024;
const SCOUT_FUNNEL_MAX_PLANNER_BYTES: usize = 2 * 1024 * 1024;
const SCOUT_FUNNEL_MAX_INSTANCE_ROW_BYTES: usize = 64 * 1024;
const SCOUT_FUNNEL_MAX_INSTANCE_BYTES: usize = 1024 * 1024;
const SCOUT_FUNNEL_MAX_OUTCOME_ROW_BYTES: usize = 64 * 1024;
const SCOUT_FUNNEL_MAX_OUTCOME_BYTES: usize = 1024 * 1024;
const SCOUT_FUNNEL_MAX_PAGE_SIZE: usize = 100;
const SCOUT_FUNNEL_MAX_PAGE: usize = SCOUT_FUNNEL_MAX_CANDIDATE_ROWS;

fn scout_funnel_window(raw: Option<&str>) -> Result<(&'static str, Option<u64>), String> {
    match raw.unwrap_or("7d") {
        "latest" => Ok(("latest", None)),
        "1h" => Ok(("1h", Some(60 * 60 * 1_000))),
        "24h" => Ok(("24h", Some(24 * 60 * 60 * 1_000))),
        "7d" => Ok(("7d", Some(7 * 24 * 60 * 60 * 1_000))),
        _ => Err("window must be latest, 1h, 24h, or 7d".into()),
    }
}

/// Build one strategy partition's source-backed Scout decision-funnel report.
/// This public boundary lets the isolated UI read service reuse the same
/// query, aggregation, ordering, and pagination logic as the worker route.
pub fn read_scout_decision_funnel(
    path: &std::path::Path,
    now_ms: u64,
    window: Option<&str>,
    group_by: Option<&str>,
    detail_source: Option<&str>,
    page: Option<usize>,
    page_size: Option<usize>,
) -> anyhow::Result<Value> {
    let (window, duration) = scout_funnel_window(window).map_err(anyhow::Error::msg)?;
    let group_by = group_by.unwrap_or("strategy");
    anyhow::ensure!(
        matches!(group_by, "symbol" | "strategy" | "pair"),
        "group_by must be symbol, strategy, or pair"
    );
    let detail_source = detail_source.unwrap_or("planner_candidates");
    anyhow::ensure!(
        matches!(detail_source, "planner_candidates" | "instances" | "outcomes"),
        "detail_source must be planner_candidates, instances, or outcomes"
    );
    let page = page.unwrap_or_default().min(SCOUT_FUNNEL_MAX_PAGE);
    let page_size = page_size.unwrap_or(25).clamp(1, SCOUT_FUNNEL_MAX_PAGE_SIZE);
    load_scout_decision_funnel(
        path,
        now_ms,
        window,
        duration.map(|duration| now_ms.saturating_sub(duration)),
        group_by,
        detail_source,
        page,
        page_size,
    )
}

fn scout_funnel_group_key(
    dimension: &str,
    symbol: Option<&str>,
    strategy: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let symbol = symbol.filter(|value| !value.trim().is_empty());
    let strategy = strategy.filter(|value| !value.trim().is_empty());
    match dimension {
        "symbol" => {
            let symbol = symbol.map(str::to_owned);
            (
                symbol.clone().unwrap_or_else(|| "Unknown symbol".into()),
                symbol,
                None,
            )
        }
        "pair" => {
            let symbol = symbol.map(str::to_owned);
            let strategy = strategy.map(str::to_owned);
            let key = format!(
                "{} / {}",
                symbol.as_deref().unwrap_or("Unknown symbol"),
                strategy.as_deref().unwrap_or("Unknown strategy")
            );
            (key, symbol, strategy)
        }
        _ => {
            let strategy = strategy.map(str::to_owned);
            (
                strategy
                    .clone()
                    .unwrap_or_else(|| "Unknown strategy".into()),
                None,
                strategy,
            )
        }
    }
}

fn candidate_identity_dimensions(candidate: &Value) -> (Option<String>, Option<String>) {
    let mut symbols = std::collections::BTreeSet::new();
    let mut strategies = std::collections::BTreeSet::new();
    fn add_audit(
        audit: &Value,
        symbols: &mut std::collections::BTreeSet<String>,
        strategies: &mut std::collections::BTreeSet<String>,
    ) {
        if let Some(symbol) = audit
            .get("symbol")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            symbols.insert(symbol.to_owned());
        }
        if let Some(strategy) = audit
            .get("strategy")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            strategies.insert(strategy.to_owned());
        }
    }
    add_audit(candidate, &mut symbols, &mut strategies);
    for audit in candidate
        .get("audit_plans")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        add_audit(audit, &mut symbols, &mut strategies);
    }
    for template in candidate
        .get("audit_templates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(audit) = template.get("base_audit") {
            add_audit(audit, &mut symbols, &mut strategies);
        }
    }
    if let Some(payload) = candidate
        .get("sample_payload")
        .and_then(|payload| payload.get("payload"))
    {
        if let Some(strategy) = payload
            .get("strategy")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            strategies.insert(strategy.to_owned());
        }
        if let Some(symbol) = payload
            .get("profile_symbol")
            .and_then(Value::as_str)
            .or_else(|| {
                payload
                    .pointer("/candidate/spot_symbol")
                    .and_then(Value::as_str)
            })
            .filter(|value| !value.is_empty())
        {
            symbols.insert(symbol.to_owned());
        }
    }
    (
        (symbols.len() == 1).then(|| symbols.into_iter().next().unwrap()),
        (strategies.len() == 1).then(|| strategies.into_iter().next().unwrap()),
    )
}

fn scout_funnel_add_group<'a>(
    groups: &'a mut std::collections::BTreeMap<String, ScoutFunnelGroupBuilder>,
    dimension: &str,
    symbol: Option<&str>,
    strategy: Option<&str>,
) -> &'a mut ScoutFunnelGroupBuilder {
    let (key, symbol, strategy) = scout_funnel_group_key(dimension, symbol, strategy);
    let group = groups.entry(key).or_default();
    group.symbol = symbol;
    group.strategy = strategy;
    group
}

fn scout_funnel_finish_groups(
    groups: std::collections::BTreeMap<String, ScoutFunnelGroupBuilder>,
) -> Vec<ScoutFunnelGroup> {
    groups
        .into_iter()
        .map(|(key, group)| ScoutFunnelGroup {
            key,
            symbol: group.symbol,
            strategy: group.strategy,
            planner: ScoutPlannerPopulation {
                submitted_plan_requests: group.plan_requests.len(),
                submitted_input_candidate_records: group.input_candidates,
                expanded_candidate_records: group.expanded_candidates,
                caller_marked_eligible_expanded_candidates: group.caller_marked_eligible,
                selected_expanded_candidates: group.selected_candidates,
                not_selected_expanded_candidates: group.not_selected_candidates,
                selected_audit_decision_ids: group.selected_audit_decisions.len(),
            },
            instances: group.exact_instances.unwrap_or(ScoutInstancePopulation {
                simulated_instance_records: group.instance_records,
                distinct_decision_ids: group.instance_decisions.len(),
                evaluated_instance_records: group.evaluated_instances,
                still_open_instance_records: group.open_instances,
                aggregate_complete: false,
            }),
            outcomes: group.exact_outcomes.unwrap_or(ScoutOutcomePopulation {
                evaluated_outcome_records: group.outcome_records,
                distinct_decision_ids: group.outcome_decisions.len(),
                distinct_sample_group_ids: group.outcome_sample_groups.len(),
                aggregate_complete: false,
            }),
        })
        .collect()
}

fn string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn tone(value: f64) -> &'static str {
    if value > 1e-12 {
        "is-positive"
    } else if value < -1e-12 {
        "is-negative"
    } else {
        "is-flat"
    }
}

fn win_rate_color(rate: f64) -> String {
    let progress = rate.clamp(0.0, 100.0) / 100.0;
    let red = [240.0, 110.0, 114.0];
    let green = [69.0, 201.0, 137.0];
    let channels = (0..3)
        .map(|index| (red[index] + (green[index] - red[index]) * progress).round() as u8)
        .collect::<Vec<_>>();
    format!("rgb({}, {}, {})", channels[0], channels[1], channels[2])
}

fn duration_label(milliseconds: u64) -> String {
    let seconds = milliseconds / 1_000;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    let remainder = minutes % 60;
    if remainder == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {remainder}m")
    }
}

fn scout_horizon_markouts(audit: &Value, direction: &str) -> Value {
    let strategy_exit = audit["scout_markout_observations"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|observation| observation["kind"] == "strategy_exit");
    let mut markouts = BTreeMap::new();
    for observation in audit["scout_markout_observations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|observation| observation["kind"] == "horizon")
    {
        let Some(horizon) = observation["horizon_seconds"].as_u64() else {
            continue;
        };
        if !matches!(horizon, 60 | 300 | 900 | 3_600) {
            continue;
        }
        let net = match direction {
            "bullish" => number(observation, "long_net_percent"),
            "bearish" => number(observation, "short_net_percent"),
            _ => None,
        };
        let Some(net) = net else {
            continue;
        };
        let path_evidence = persisted_scout_path_evidence(observation.get("scout_path_evidence"));
        let favorable = number(&path_evidence, "maximum_favorable_excursion_percent");
        let adverse = number(&path_evidence, "maximum_adverse_excursion_percent");
        let gross = match direction {
            "bullish" => number(observation, "long_gross_percent"),
            "bearish" => number(observation, "short_gross_percent"),
            _ => None,
        };
        let time_to_positive = match direction {
            "bullish" => observation["long_time_to_positive_net_seconds"].as_u64(),
            "bearish" => observation["short_time_to_positive_net_seconds"].as_u64(),
            _ => None,
        };
        let post_exit_net = strategy_exit.and_then(|exit| {
            if observation["evaluated_timestamp_ms"].as_u64()?
                <= exit["evaluated_timestamp_ms"].as_u64()?
            {
                return None;
            }
            let (entry, close) = match direction {
                "bullish" => (number(exit, "exit_ask")?, number(observation, "exit_bid")?),
                "bearish" => (number(exit, "exit_bid")?, number(observation, "exit_ask")?),
                _ => return None,
            };
            if entry <= 0.0 || close <= 0.0 {
                return None;
            }
            let gross = match direction {
                "bullish" => (close / entry - 1.0) * 100.0,
                "bearish" => ((entry - close) / entry) * 100.0,
                _ => return None,
            };
            let fee_rate = number(exit, "taker_fee_rate")?;
            Some(gross - 2.0 * fee_rate * 100.0)
        });
        let excursion_summary_complete = path_evidence["schema_version"] == 1
            && path_evidence["status"] == "complete"
            && path_evidence["complete"] == true;
        // Retain independently accumulated scalar extrema, but keep the
        // completeness indicator false when historical path coverage is gone.
        let executable_mfe = number(&path_evidence, "maximum_favorable_excursion_percent");
        let executable_mae = number(&path_evidence, "maximum_adverse_excursion_percent");
        markouts.insert(
            horizon.to_string(),
            json!({
                "horizonSeconds": horizon,
                "netReturnPercent": net,
                "grossReturnPercent": gross,
                "executionCostPercent": gross.map(|gross| gross - net),
                "bestFavorablePercent": favorable.filter(|value| value.is_finite()),
                "worstAdversePercent": adverse.filter(|value| value.is_finite()),
                "scoutPathEvidence": path_evidence,
                "executablePathComparisonEligible": false,
                "excursionSummaryComplete": excursion_summary_complete,
                "executableMaximumFavorableExcursionPercent": executable_mfe,
                "executableMaximumAdverseExcursionPercent": executable_mae,
                "timeToPositiveNetSeconds": time_to_positive,
                "postExitNetReturnPercent": post_exit_net.filter(|value| value.is_finite()),
                "observedAt": observation["evaluated_timestamp_ms"],
                "takerFeeRate": observation["taker_fee_rate"],
            }),
        );
    }
    json!(markouts)
}

fn instance_row(audit: &Value, now: u64) -> Option<Value> {
    let decision_id = string(audit, "decision_id")?;
    let symbol = string(audit, "symbol")?;
    let strategy = string(audit, "strategy").unwrap_or_else(|| "unattributed".into());
    // Simulated outcomes can lack direction and entry-price audit data. Keep
    // them visible as Scout evidence without fabricating a fill or position.
    let direction = string(audit, "direction").unwrap_or_else(|| "unknown".into());
    if !matches!(direction.as_str(), "bullish" | "bearish" | "unknown") {
        return None;
    }
    let opened_at = audit["timestamp"]
        .as_u64()
        .or_else(|| audit["signal_timestamp"].as_u64())
        .unwrap_or_default();
    let net_return = number(audit, "scout_net_return_percent");
    let expired = net_return.is_none() && now.saturating_sub(opened_at) > 7 * 86_400_000;
    let status = if let Some(value) = net_return {
        if value > 1e-12 {
            "Won"
        } else if value < -1e-12 {
            "Lost"
        } else {
            "Flat"
        }
    } else if expired {
        "Outcome unavailable"
    } else {
        "Open"
    };
    let entry_bid = number(audit, "scout_entry_bid");
    let entry_ask = number(audit, "scout_entry_ask");
    let entry_price = number(audit, "scout_entry_price")
        .or_else(|| number(audit, "price"))
        .or_else(|| number(&audit["strategy_decision"], "observed_close"));
    let missing_live_entry = strategy.starts_with("live-") && entry_price.is_none();
    let status = if missing_live_entry && status == "Open" {
        "Outcome unavailable"
    } else {
        status
    };
    let comparison_id = string(audit, "scout_comparison_id");
    let paired_delta = number(audit, "paired_delta_percent");
    let evaluated_at = audit["scout_evaluated_timestamp_ms"].as_u64();
    let taker_fee_rate = number(audit, "scout_taker_fee_rate").unwrap_or(0.001);
    let open_net_return = None::<f64>;
    let display_return = net_return;
    let bar_position = display_return.map(|value| (50.0 + value / 2.0 * 40.0).clamp(10.0, 90.0));
    let bar_left = bar_position.map(|position| position.min(50.0));
    let bar_width = bar_position.map(|position| (position - 50.0).abs());
    let bar_tone = display_return.map(tone);
    let return_basis = net_return.map(|_| "strategy exit");
    let net_return_label =
        display_return.map(|value| format!("{}{value:.3}%", if value > 0.0 { "+" } else { "" }));
    Some(json!({
        "decisionId": decision_id, "symbol": symbol, "strategy": strategy, "source": "Scout",
        "profileSymbol": string(audit, "scout_parameter_profile_symbol")
            .or_else(|| string(audit, "scout_comparison_parameter_profile_symbol")),
        "strategyParameters": audit.get("strategy_parameters").cloned().unwrap_or_else(|| json!({})),
        "scoutLevelPercent": number(audit,"scout_level_percent"),
        "scoutParameterKey": string(audit,"scout_parameter_key"),
        "scoutParameterValue": number(audit,"scout_parameter_value"),
        "scoutParameterEntryEligible": audit.get("scout_parameter_entry_eligible").and_then(Value::as_bool),
        "comparisonRole": string(audit,"scout_comparison_role"), "pairedDeltaPercent": paired_delta,
        "scoutComparisonId": comparison_id,
        "scoutComparisonIds": audit.get("scout_comparison_ids").cloned().unwrap_or_else(|| json!([])),
        "scoutComparisonZeroRole": string(audit,"scout_comparison_zero_role"),
        "scoutComparisonParameterKey": string(audit,"scout_comparison_parameter_key"),
        "scoutComparisonParameterValue": number(audit,"scout_comparison_parameter_value"),
        "scoutComparisonParameterProfileSymbol": string(audit,"scout_comparison_parameter_profile_symbol"),
        "pairedDeltaTone": paired_delta.map(tone),
        "exitScenario": string(audit,"scout_exit_scenario").unwrap_or_else(|| "strategy".into()),
        "direction": direction, "strength": number(audit,"strength").unwrap_or(0.0), "openedAt": opened_at,
        "durationLabel": (status == "Open").then(|| duration_label(now.saturating_sub(opened_at))),
        "durationMs": (status == "Open").then(|| now.saturating_sub(opened_at)),
        "closedAt": evaluated_at, "entryPrice": entry_price, "entryBid": entry_bid, "entryAsk": entry_ask,
        "markPrice": null, "takerFeeRate": taker_fee_rate, "status": status, "netReturnPercent": net_return,
        "openNetReturnPercent": open_net_return, "returnBasis": return_basis,
        "horizonMarkouts": scout_horizon_markouts(audit, &direction),
        "displayNetReturnPercent": display_return, "netReturnLabel": net_return_label,
        "netReturnEstimated": status == "Open", "netVsBreakevenLeft": bar_left,
        "netVsBreakevenWidth": bar_width, "netVsBreakevenTone": bar_tone,
        "simulated": audit["simulated"].as_bool().unwrap_or(false)
    }))
}

fn outcome_instance(outcome: &ScoutOutcomeRequest) -> Value {
    json!({
        "decision_id": outcome.decision_id,
        "symbol": outcome.symbol,
        "strategy": outcome.strategy,
        "direction": "unknown",
        "timestamp": outcome.signal_timestamp_ms,
        "scout_net_return_percent": outcome.net_return_percent,
        "scout_evaluated_timestamp_ms": outcome.evaluated_timestamp_ms,
        "scout_taker_fee_rate": outcome.taker_fee_rate,
        "scout_learning_context": outcome.learning_context,
        "scout_exit_scenario": outcome.exit_scenario,
        "scout_sample_group_id": outcome.sample_group_id,
        "strategy_parameters": outcome.strategy_parameters,
        "scout_parameter_key": outcome.scout_parameter_key,
        "scout_parameter_value": outcome.scout_parameter_value,
        "scout_parameter_profile_symbol": outcome.scout_parameter_profile_symbol,
        "scout_comparison_id": outcome.scout_comparison_id,
        "scout_comparison_ids": outcome.scout_comparison_ids,
        "scout_comparison_role": outcome.scout_comparison_role,
        "scout_comparison_zero_role": outcome.scout_comparison_zero_role,
        "scout_comparison_parameter_key": outcome.scout_comparison_parameter_key,
        "scout_comparison_parameter_value": outcome.scout_comparison_parameter_value,
        "scout_comparison_parameter_profile_symbol": outcome.scout_comparison_parameter_profile_symbol,
        "scout_parameter_entry_eligible": false,
        "simulated": true
    })
}

fn count_rows(rows: &[Value], live_only: bool) -> ScoutCounts {
    let mut counts = ScoutCounts::default();
    for row in rows {
        if live_only
            && !string(row, "strategy").is_some_and(|strategy| strategy.starts_with("live-"))
        {
            continue;
        }
        counts.total += 1;
        match row["status"].as_str().unwrap_or_default() {
            "Open" => counts.open += 1,
            "Won" => counts.wins += 1,
            "Lost" => counts.losses += 1,
            "Flat" => counts.flats += 1,
            "Outcome unavailable" => counts.unavailable += 1,
            _ => {}
        }
    }
    counts
}

fn sort_rows(rows: &mut [Value], sort_by: &str, descending: bool) {
    let sort_key = match sort_by {
        "durationLabel" => "durationMs",
        "netReturnLabel" => "displayNetReturnPercent",
        _ => sort_by,
    };
    rows.sort_by(|left, right| {
        let ordering = match sort_by {
            "symbol" | "strategy" | "status" | "exitScenario" | "comparisonRole" => {
                left[sort_key].as_str().cmp(&right[sort_key].as_str())
            }
            "durationLabel" => left[sort_key].as_u64().cmp(&right[sort_key].as_u64()),
            "scoutLevelPercent"
            | "displayNetReturnPercent"
            | "netReturnLabel"
            | "pairedDeltaPercent"
            | "strength"
            | "entryPrice"
            | "markPrice" => left[sort_key]
                .as_f64()
                .partial_cmp(&right[sort_key].as_f64())
                .unwrap_or(std::cmp::Ordering::Equal),
            _ => left["openedAt"].as_u64().cmp(&right["openedAt"].as_u64()),
        };
        let ordering = if descending {
            ordering.reverse()
        } else {
            ordering
        };
        ordering.then_with(|| {
            left["decisionId"]
                .as_str()
                .cmp(&right["decisionId"].as_str())
        })
    });
}

fn count_json(counts: ScoutCounts) -> Value {
    json!({"total":counts.total,"open":counts.open,"resolved":counts.wins+counts.losses+counts.flats,"wins":counts.wins,"losses":counts.losses,"flats":counts.flats,"unavailable":counts.unavailable})
}

fn add_learning_result(
    groups: &mut BTreeMap<String, LearningAggregate>,
    key: String,
    mut group: LearningAggregate,
    row: &Value,
) {
    let aggregate = groups.entry(key).or_insert_with(|| {
        group.returns = Vec::new();
        group.paired_deltas = Vec::new();
        group
    });
    let status = row["status"].as_str().unwrap_or_default();
    if !matches!(status, "Won" | "Lost" | "Flat") {
        return;
    }
    aggregate.count += 1;
    aggregate.wins += usize::from(status == "Won");
    if let Some(value) = number(row, "netReturnPercent") {
        aggregate.returns.push(value);
    }
    if row["comparisonRole"] == "variant" {
        if let Some(value) = number(row, "pairedDeltaPercent") {
            aggregate.paired_deltas.push(value);
        }
    }
}

fn learning_rows(rows: &[Value]) -> Vec<Value> {
    let mut groups = BTreeMap::<String, LearningAggregate>::new();
    for row in rows {
        let (Some(symbol), Some(strategy)) = (string(row, "symbol"), string(row, "strategy"))
        else {
            continue;
        };
        let scenario = string(row, "exitScenario").unwrap_or_else(|| "strategy".into());
        let comparison = string(row, "comparisonRole");
        if comparison.is_none() {
            add_learning_result(
                &mut groups,
                format!("summary|{symbol}|{strategy}|{scenario}"),
                LearningAggregate {
                    kind: "Scout summary".into(),
                    symbol: symbol.clone(),
                    strategy: strategy.clone(),
                    scenario: scenario.clone(),
                    ..LearningAggregate::default()
                },
                row,
            );
        }
        if let (Some(parameter), Some(value)) = (
            string(row, "scoutParameterKey"),
            number(row, "scoutParameterValue"),
        ) {
            let eligible = row
                .get("scoutParameterEntryEligible")
                .and_then(Value::as_bool);
            add_learning_result(
                &mut groups,
                format!(
                    "parameter|{symbol}|{strategy}|{scenario}|{parameter}|{value:.8}|{eligible:?}"
                ),
                LearningAggregate {
                    kind: "Parameter probe".into(),
                    symbol: symbol.clone(),
                    strategy: strategy.clone(),
                    scenario: scenario.clone(),
                    parameter: Some(parameter),
                    value: Some(value),
                    entry_eligible: eligible,
                    ..LearningAggregate::default()
                },
                row,
            );
        }
        if let Some(level) = number(row, "scoutLevelPercent") {
            add_learning_result(
                &mut groups,
                format!("level|{symbol}|{strategy}|{scenario}|{level:.8}"),
                LearningAggregate {
                    kind: "Breakout distance".into(),
                    symbol,
                    strategy,
                    scenario,
                    level: Some(level),
                    ..LearningAggregate::default()
                },
                row,
            );
        }
    }
    groups.into_values().filter(|group| group.count > 0).map(|group| {
        let average=(!group.returns.is_empty()).then(||group.returns.iter().sum::<f64>()/group.returns.len() as f64);
        let paired=(!group.paired_deltas.is_empty()).then(||group.paired_deltas.iter().sum::<f64>()/group.paired_deltas.len() as f64);
        let win_rate=(group.count>0).then(||group.wins as f64*100.0/group.count as f64);
        json!({"kind":group.kind,"symbol":group.symbol,"strategy":group.strategy,"scenario":group.scenario,"parameter":group.parameter,"value":group.value,"entryEligible":group.entry_eligible,"level":group.level,"count":group.count,"wins":group.wins,"winRatePercent":win_rate,"winRateColor":win_rate.map(win_rate_color),"average":average,"averageTone":average.map(tone),"pairedDeltaAverage":paired,"pairedDeltaTone":paired.map(tone)})
    }).collect()
}

// Kept as an internal compatibility harness for persisted-report regression
// tests. The dashboard route is owned by ui_read_service; production routing
// no longer registers this handler.
#[cfg(test)]
async fn get_scout_outcomes(
    State(service): State<ServiceState>,
    axum::extract::Query(query): axum::extract::Query<ScoutOutcomesQuery>,
) -> axum::response::Response {
    let cache_key = format!("{}|{}|{}|{}|{}|{}|{}|{}", query.since_ms.unwrap_or_default(), query.source.as_deref().unwrap_or(""), query.status.as_deref().unwrap_or(""), query.page.unwrap_or_default(), query.page_size.unwrap_or_default(), query.learning_symbol.as_deref().unwrap_or(""), query.sort_by.as_deref().unwrap_or(""), query.sort_direction.as_deref().unwrap_or(""));
    if let Some(bytes) = cached_scout_outcomes_response(&service.scout_outcomes_cache, &cache_key, std::time::Duration::from_secs(30)).await {
        return axum::response::Response::builder().header(axum::http::header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(bytes)).expect("valid cached Scout outcomes response");
    }
    let body = match read_scout_outcomes(&service.scout.path, scout_now_ms(), query) {
        Ok(body) => body,
        Err(error) => return axum::response::Response::builder().status(axum::http::StatusCode::SERVICE_UNAVAILABLE).body(axum::body::Body::from(error.to_string())).expect("valid Scout outcomes error response"),
    };
    let bytes = axum::body::Bytes::from(serde_json::to_vec(&body).unwrap_or_default());
    cache_scout_outcomes_response(&mut service.scout_outcomes_cache.lock().await, cache_key, bytes.clone());
    axum::response::Response::builder().header(axum::http::header::CONTENT_TYPE, "application/json").body(axum::body::Body::from(bytes)).expect("valid Scout outcomes response")
}

pub fn read_scout_outcomes(
    path: &std::path::Path,
    now_ms: u64,
    query: ScoutOutcomesQuery,
) -> anyhow::Result<Value> {
    let now = now_ms;
    let since = query
        .since_ms
        .filter(|since| *since <= now)
        .unwrap_or_else(|| now.saturating_sub(7 * 86_400_000));
    let instances = load_scout_instances_bounded(path, since)?;
    let mut rows = instances
        .values()
        .filter_map(|audit| instance_row(audit, now))
        .collect::<Vec<_>>();
    let instance_ids = rows
        .iter()
        .filter_map(|row| row["decisionId"].as_str().map(str::to_owned))
        .collect::<BTreeSet<_>>();
    let simulated_outcomes = load_scout_outcomes_bounded(path, since)?;
    let simulated_outcomes = simulated_outcomes
        .into_iter()
        .filter(|outcome| !instance_ids.contains(&outcome.decision_id))
        .collect::<Vec<_>>();
    rows.extend(
        simulated_outcomes
            .iter()
            .filter_map(|outcome| instance_row(&outcome_instance(outcome), now)),
    );
    let sort_by = query
        .sort_by
        .as_deref()
        .filter(|field| {
            matches!(
                *field,
                "symbol"
                    | "strategy"
                    | "status"
                    | "exitScenario"
                    | "scoutLevelPercent"
                    | "openedAt"
                    | "durationLabel"
                    | "entryPrice"
                    | "markPrice"
                    | "netReturnLabel"
                    | "displayNetReturnPercent"
                    | "comparisonRole"
                    | "pairedDeltaPercent"
                    | "strength"
            )
        })
        .unwrap_or("openedAt");
    let descending = query.sort_direction.as_deref() != Some("asc");
    sort_rows(&mut rows, sort_by, descending);
    let all_summary = count_json(count_rows(&rows, false));
    let live_summary = count_json(count_rows(&rows, true));
    let mut pending_parameters =
        BTreeMap::<(String, String, String, String), BTreeSet<String>>::new();
    for row in rows.iter().filter(|row| row["status"] == "Open") {
        let Some(strategy) = row["strategy"]
            .as_str()
            .filter(|strategy| !strategy.starts_with("live-"))
        else {
            continue;
        };
        let Some(comparison_id) = row["scoutComparisonId"].as_str() else {
            continue;
        };
        if row["comparisonRole"] != "variant" && row["scoutComparisonZeroRole"] != "variant" {
            continue;
        }
        let parameter = row["scoutParameterKey"]
            .as_str()
            .or_else(|| row["scoutComparisonParameterKey"].as_str());
        let candidate = row["scoutParameterValue"]
            .as_f64()
            .or_else(|| row["scoutComparisonParameterValue"].as_f64());
        let (Some(parameter), Some(candidate)) = (parameter, candidate) else {
            continue;
        };
        let symbol = row["scoutParameterProfileSymbol"]
            .as_str()
            .or_else(|| row["scoutComparisonParameterProfileSymbol"].as_str())
            .or_else(|| row["symbol"].as_str())
            .unwrap_or_default();
        pending_parameters
            .entry((
                symbol.to_owned(),
                strategy.to_owned(),
                parameter.to_owned(),
                format!("{candidate:.8}"),
            ))
            .or_default()
            .insert(comparison_id.to_owned());
    }
    let pending_parameter_probes = pending_parameters
        .into_iter()
        .filter_map(|((symbol, strategy, parameter, value), comparisons)| {
            Some(json!({
                "symbol": symbol,
                "strategy": strategy,
                "parameter": parameter,
                "candidateValue": value.parse::<f64>().ok()?,
                "openSamples": comparisons.len(),
            }))
        })
        .collect::<Vec<_>>();
    let all_learning_rows = learning_rows(&rows);
    let symbols = all_learning_rows
        .iter()
        .filter_map(|row| row["symbol"].as_str().map(str::to_owned))
        .collect::<BTreeSet<_>>();
    let requested_symbol = query
        .learning_symbol
        .as_deref()
        .filter(|symbol| symbols.contains(*symbol));
    let visible_learning_rows = all_learning_rows
        .into_iter()
        .filter(|row| requested_symbol.is_none_or(|symbol| row["symbol"].as_str() == Some(symbol)))
        .collect::<Vec<_>>();
    let mut learning_outcomes = BTreeMap::<String, (usize, usize, f64)>::new();
    for row in rows
        .iter()
        .filter(|row| requested_symbol.is_none_or(|symbol| row["symbol"].as_str() == Some(symbol)))
        .filter(|row| {
            row["status"] != "Open" && row.get("scoutComparisonId").is_none_or(Value::is_null)
        })
    {
        let (Some(strategy), Some(value)) =
            (string(row, "strategy"), number(row, "netReturnPercent"))
        else {
            continue;
        };
        let aggregate = learning_outcomes.entry(strategy).or_default();
        aggregate.0 += 1;
        aggregate.1 += usize::from(value > 0.0);
        aggregate.2 += value;
    }
    let learning_outcomes = learning_outcomes.into_iter().map(|(strategy, (count, positive, return_total))| {
        json!({"strategy": strategy, "count": count, "positive": positive, "returnTotal": return_total})
    }).collect::<Vec<_>>();
    let source = if query.source.as_deref() == Some("all") {
        "all"
    } else {
        "live"
    };
    let status = query
        .status
        .as_deref()
        .filter(|status| matches!(*status, "open" | "closed"));
    let mut open_by_strategy = BTreeMap::<String, u64>::new();
    for row in rows.iter().filter(|row| {
        row["status"] == "Open"
            && (source == "all"
                || row["strategy"]
                    .as_str()
                    .is_some_and(|strategy| strategy.starts_with("live-")))
    }) {
        if let Some(strategy) = row["strategy"].as_str() {
            *open_by_strategy.entry(strategy.to_owned()).or_default() += 1;
        }
    }
    let open_by_strategy = open_by_strategy
        .into_iter()
        .map(|(strategy, count)| json!({"strategy":strategy,"count":count}))
        .collect::<Vec<_>>();
    let mut filtered = rows
        .into_iter()
        .filter(|row| {
            source == "all"
                || row["strategy"]
                    .as_str()
                    .is_some_and(|strategy| strategy.starts_with("live-"))
        })
        .filter(|row| {
            status.is_none_or(|status| {
                if status == "open" {
                    row["status"] == "Open"
                } else {
                    row["status"] != "Open"
                }
            })
        })
        .collect::<Vec<_>>();
    let page_size = query.page_size.unwrap_or(50).clamp(1, 100);
    let total = filtered.len();
    let page_count = total.div_ceil(page_size);
    let page = query.page.unwrap_or(0).min(page_count.saturating_sub(1));
    let page_rows = filtered
        .drain(page.saturating_mul(page_size)..)
        .take(page_size)
        .collect::<Vec<_>>();
    let body = json!({"rows":page_rows,"summary":{"all":all_summary,"live":live_summary},"openByStrategy":open_by_strategy,"learningRows":visible_learning_rows,"learningOutcomes":learning_outcomes,"pendingParameterProbes":pending_parameter_probes,"symbols":symbols,"learningSymbol":requested_symbol,"updatedAt":now,"source":source,"status":status.unwrap_or("all"),"sortBy":sort_by,"sortDirection":if descending {"desc"} else {"asc"},"page":page,"pageSize":page_size,"pageCount":page_count,"totalRows":total,"pageNumber":page+1,"hasPrevious":page>0,"hasNext":page+1<page_count});
    Ok(body)
}

const SCOUT_OUTCOMES_MAX_ROWS_PER_COLLECTION: usize = 4_096;
const SCOUT_OUTCOMES_MAX_ROW_BYTES: usize = 64 * 1024;
const SCOUT_OUTCOMES_MAX_BYTES_PER_COLLECTION: usize = 8 * 1024 * 1024;

fn load_scout_instances_bounded(
    path: &std::path::Path,
    since_ms: u64,
) -> anyhow::Result<BTreeMap<String, Value>> {
    let connection = open_scout_read_connection(path)?;
    let mut statement = connection.prepare(
        "SELECT record_key, payload FROM scout_records INDEXED BY scout_instances_by_timestamp WHERE collection='scout_instances' AND CAST(json_extract(payload, '$.timestamp') AS INTEGER)>=?1 ORDER BY CAST(json_extract(payload, '$.timestamp') AS INTEGER), record_key LIMIT ?2",
    )?;
    let rows = statement.query_map(
        rusqlite::params![since_ms.min(i64::MAX as u64) as i64, (SCOUT_OUTCOMES_MAX_ROWS_PER_COLLECTION + 1) as i64],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    let mut values = BTreeMap::new();
    let mut bytes = 0usize;
    for row in rows {
        let (key, payload) = row?;
        anyhow::ensure!(values.len() < SCOUT_OUTCOMES_MAX_ROWS_PER_COLLECTION, "Scout outcomes partition row cap exceeded");
        bytes = bytes.saturating_add(payload.len());
        anyhow::ensure!(payload.len() <= SCOUT_OUTCOMES_MAX_ROW_BYTES && bytes <= SCOUT_OUTCOMES_MAX_BYTES_PER_COLLECTION, "Scout outcomes partition byte cap exceeded");
        values.insert(key, serde_json::from_str(&payload)?);
    }
    Ok(values)
}

fn load_scout_outcomes_bounded(
    path: &std::path::Path,
    since_ms: u64,
) -> anyhow::Result<Vec<ScoutOutcomeRequest>> {
    let connection = open_scout_read_connection(path)?;
    let mut statement = connection.prepare(
        "SELECT payload FROM scout_records INDEXED BY scout_outcomes_by_evaluated_at WHERE collection='outcomes' AND CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER)>=?1 ORDER BY CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER), record_key LIMIT ?2",
    )?;
    let rows = statement.query_map(
        rusqlite::params![since_ms.min(i64::MAX as u64) as i64, (SCOUT_OUTCOMES_MAX_ROWS_PER_COLLECTION + 1) as i64],
        |row| row.get::<_, String>(0),
    )?;
    let mut values = Vec::new();
    let mut bytes = 0usize;
    for row in rows {
        let payload = row?;
        anyhow::ensure!(values.len() < SCOUT_OUTCOMES_MAX_ROWS_PER_COLLECTION, "Scout outcomes partition row cap exceeded");
        bytes = bytes.saturating_add(payload.len());
        anyhow::ensure!(payload.len() <= SCOUT_OUTCOMES_MAX_ROW_BYTES && bytes <= SCOUT_OUTCOMES_MAX_BYTES_PER_COLLECTION, "Scout outcomes partition byte cap exceeded");
        values.push(decode_scout_path_free(&payload)?);
    }
    Ok(values)
}

fn load_scout_decision_funnel(
    path: &std::path::Path,
    now_ms: u64,
    window: &'static str,
    since_ms: Option<u64>,
    group_by: &str,
    detail_source: &str,
    page: usize,
    page_size: usize,
) -> anyhow::Result<Value> {
    let connection = open_scout_read_connection(path)?;
    let planner = load_funnel_rows(
        &connection,
        "scout_search_ledger",
        "as_of_timestamp_ms",
        since_ms,
        now_ms,
        SCOUT_FUNNEL_MAX_SEARCH_REQUESTS,
        SCOUT_FUNNEL_MAX_PLANNER_BYTES,
        SCOUT_FUNNEL_MAX_PLANNER_ROW_BYTES,
    )?;
    let instances = load_funnel_rows(
        &connection,
        "scout_instances",
        "timestamp",
        since_ms,
        now_ms,
        SCOUT_FUNNEL_MAX_INSTANCE_ROWS,
        SCOUT_FUNNEL_MAX_INSTANCE_BYTES,
        SCOUT_FUNNEL_MAX_INSTANCE_ROW_BYTES,
    )?;
    let outcomes = load_funnel_rows(
        &connection,
        "outcomes",
        "evaluated_timestamp_ms",
        since_ms,
        now_ms,
        SCOUT_FUNNEL_MAX_OUTCOME_ROWS,
        SCOUT_FUNNEL_MAX_OUTCOME_BYTES,
        SCOUT_FUNNEL_MAX_OUTCOME_ROW_BYTES,
    )?;
    let instance_aggregate =
        load_scout_instance_aggregate(&connection, now_ms, since_ms, group_by)?;
    let outcome_aggregate = load_scout_outcome_aggregate(&connection, now_ms, since_ms, group_by)?;
    let mut groups = std::collections::BTreeMap::<String, ScoutFunnelGroupBuilder>::new();
    let mut detail_items = Vec::<Value>::new();
    let mut planner_requests = std::collections::BTreeSet::new();
    let mut planner_candidate_records = 0usize;
    let mut planner_input_records = 0usize;
    let mut planner_expanded_records = 0usize;
    let mut planner_eligible_records = 0usize;
    let mut planner_selected_records = 0usize;
    let mut planner_not_selected_records = 0usize;
    let mut selected_audit_decisions = std::collections::BTreeSet::new();
    let mut malformed_planner_records = 0usize;
    let mut candidate_limit_hit = false;
    let offset = page.saturating_mul(page_size);

    for (record_key, payload) in &planner.rows {
        let Ok(search) = serde_json::from_str::<ScoutSearchLedger>(payload) else {
            malformed_planner_records += 1;
            continue;
        };
        planner_requests.insert(search.request_id.clone());
        for candidate in &search.candidates {
            if planner_candidate_records >= SCOUT_FUNNEL_MAX_CANDIDATE_ROWS {
                candidate_limit_hit = true;
                break;
            }
            let detail_index = planner_candidate_records;
            planner_candidate_records += 1;
            let expanded = candidate.stage == "expanded";
            let eligible = expanded
                && candidate.candidate.get("eligible").and_then(Value::as_bool) == Some(true);
            let selected = expanded && candidate.selection_result.eq_ignore_ascii_case("selected");
            if candidate.stage == "input" {
                planner_input_records += 1;
            }
            if expanded {
                planner_expanded_records += 1;
            }
            if eligible {
                planner_eligible_records += 1;
            }
            if selected {
                planner_selected_records += 1;
            } else if expanded {
                planner_not_selected_records += 1;
            }
            let (symbol, strategy) = candidate_identity_dimensions(&candidate.candidate);
            let group = scout_funnel_add_group(
                &mut groups,
                group_by,
                symbol.as_deref(),
                strategy.as_deref(),
            );
            group.plan_requests.insert(search.request_id.clone());
            if candidate.stage == "input" {
                group.input_candidates += 1;
            }
            if expanded {
                group.expanded_candidates += 1;
            }
            if eligible {
                group.caller_marked_eligible += 1;
            }
            if selected {
                group.selected_candidates += 1;
            } else if expanded {
                group.not_selected_candidates += 1;
            }
            if detail_source == "planner_candidates"
                && detail_index >= offset
                && detail_index < offset.saturating_add(page_size)
            {
                detail_items.push(json!({"request_id": search.request_id, "candidate_id": candidate.candidate_id,
                    "candidate_index": candidate.candidate_index, "stage": candidate.stage,
                    "selection_result": candidate.selection_result,
                    "selection_reasons": candidate.selection_reasons, "caller_marked_eligible": eligible,
                    "symbol": symbol, "strategy": strategy,
                    "sample_group_id": candidate.sample_group_id,
                    "source_candidate_index": candidate.source_candidate_index,
                    "effective_sample_size": candidate.effective_sample_size,
                    "selection_metric_value": candidate.selection_metric_value,
                    "priority_rank": candidate.priority_rank,
                    "rotation_order": candidate.rotation_order,
                    "parameter_map": candidate.parameter_map,
                    "parameter_map_status": candidate.parameter_map_status}));
            }
            let _ = record_key;
        }
        for audit in &search.response.audits {
            if let Some(id) = audit.get("decision_id").and_then(Value::as_str) {
                selected_audit_decisions.insert(id.to_owned());
                let (symbol, strategy) = candidate_identity_dimensions(audit);
                scout_funnel_add_group(
                    &mut groups,
                    group_by,
                    symbol.as_deref(),
                    strategy.as_deref(),
                )
                .selected_audit_decisions
                .insert(id.to_owned());
            }
        }
    }
    let mut valid_instance_records = 0usize;
    let mut malformed_instance_records = 0usize;
    for (record_key, payload) in &instances.rows {
        let Ok(instance) = serde_json::from_str::<Value>(payload) else {
            malformed_instance_records += 1;
            continue;
        };
        let detail_index = valid_instance_records;
        valid_instance_records += 1;
        let (symbol, strategy) = candidate_identity_dimensions(&instance);
        let group = scout_funnel_add_group(
            &mut groups,
            group_by,
            symbol.as_deref(),
            strategy.as_deref(),
        );
        group.instance_records += 1;
        if let Some(id) = instance.get("decision_id").and_then(Value::as_str) {
            group.instance_decisions.insert(id.to_owned());
        }
        if instance
            .get("scout_evaluated_timestamp_ms")
            .and_then(Value::as_u64)
            .is_some()
            || instance
                .get("scout_net_return_percent")
                .and_then(Value::as_f64)
                .is_some()
        {
            group.evaluated_instances += 1;
        } else {
            group.open_instances += 1;
        }
        let mut item = instance.clone();
        item["record_key"] = json!(record_key);
        if detail_source == "instances"
            && detail_index >= offset
            && detail_index < offset.saturating_add(page_size)
        {
            detail_items.push(item);
        }
    }
    let mut valid_outcome_records = 0usize;
    let mut malformed_outcome_records = 0usize;
    for (record_key, payload) in &outcomes.rows {
        let Ok(outcome) = serde_json::from_str::<ScoutOutcomeRequest>(payload) else {
            malformed_outcome_records += 1;
            continue;
        };
        let detail_index = valid_outcome_records;
        valid_outcome_records += 1;
        let group = scout_funnel_add_group(
            &mut groups,
            group_by,
            Some(&outcome.symbol),
            Some(&outcome.strategy),
        );
        group.outcome_records += 1;
        group.outcome_decisions.insert(outcome.decision_id.clone());
        if !outcome.sample_group_id.is_empty() {
            group
                .outcome_sample_groups
                .insert(outcome.sample_group_id.clone());
        }
        if detail_source == "outcomes"
            && detail_index >= offset
            && detail_index < offset.saturating_add(page_size)
        {
            detail_items.push(json!({"record_key":record_key,"decision_id":outcome.decision_id,
                "evaluated_timestamp_ms":outcome.evaluated_timestamp_ms,"symbol":outcome.symbol,
                "strategy":outcome.strategy,"exit_scenario":outcome.exit_scenario,
                "comparison_role":outcome.scout_comparison_role,"sample_group_id":outcome.sample_group_id,
                "net_return_percent":outcome.net_return_percent}));
        }
    }
    for (symbol, strategy, population) in &instance_aggregate.groups {
        scout_funnel_add_group(
            &mut groups,
            group_by,
            symbol.as_deref(),
            strategy.as_deref(),
        )
        .exact_instances = Some(population.clone());
    }
    for (symbol, strategy, population) in &outcome_aggregate.groups {
        scout_funnel_add_group(
            &mut groups,
            group_by,
            symbol.as_deref(),
            strategy.as_deref(),
        )
        .exact_outcomes = Some(population.clone());
    }
    if instance_aggregate.group_count == instance_aggregate.groups.len() {
        for group in groups.values_mut() {
            group
                .exact_instances
                .get_or_insert_with(|| ScoutInstancePopulation {
                    aggregate_complete: true,
                    ..ScoutInstancePopulation::default()
                });
        }
    }
    if outcome_aggregate.group_count == outcome_aggregate.groups.len() {
        for group in groups.values_mut() {
            group
                .exact_outcomes
                .get_or_insert_with(|| ScoutOutcomePopulation {
                    aggregate_complete: true,
                    ..ScoutOutcomePopulation::default()
                });
        }
    }
    let planner_truncated = planner.truncated || candidate_limit_hit;
    let (total_detail, detail_available, detail_complete) = match detail_source {
        "planner_candidates" => (
            planner_candidate_records,
            planner_candidate_records,
            !planner_truncated && malformed_planner_records == 0,
        ),
        "instances" => (
            instance_aggregate.population.simulated_instance_records,
            valid_instance_records,
            !instances.truncated && malformed_instance_records == 0,
        ),
        _ => (
            outcome_aggregate.population.evaluated_outcome_records,
            valid_outcome_records,
            !outcomes.truncated && malformed_outcome_records == 0,
        ),
    };
    let items = detail_items;
    let mut groups = scout_funnel_finish_groups(groups);
    let total_groups = groups.len();
    groups.truncate(SCOUT_FUNNEL_MAX_OUTPUT_GROUPS);
    Ok(json!({
        "datasetVersion":1,"source":"scout_records","window":window,
        "requestedSinceMs":since_ms,"generatedAtMs":now_ms,"groupBy":group_by,
        "populations":{
          "planner":{"source":"scout_records.scout_search_ledger","requests":planner_requests.len(),"candidateRecords":planner_candidate_records.min(SCOUT_FUNNEL_MAX_CANDIDATE_ROWS),"inputCandidateRecords":planner_input_records,"expandedCandidateRecords":planner_expanded_records,"callerMarkedEligibleExpandedCandidateRecords":planner_eligible_records,"selectedExpandedCandidateRecords":planner_selected_records,"notSelectedExpandedCandidateRecords":planner_not_selected_records,"selectedAuditDecisionIds":selected_audit_decisions.len(),"malformedRecords":malformed_planner_records,"scannedRows":planner.scanned_rows,"payloadBytes":planner.payload_bytes,"oversizedRows":planner.oversized_rows,"byteBudgetExhausted":planner.byte_budget_exhausted,"complete":!planner_truncated && !planner.truncated && malformed_planner_records==0,"truncated":planner_truncated || planner.truncated,"scannedRequests":planner.rows.len()},
          "simulatedInstances":{"source":"scout_records.scout_instances","records":instance_aggregate.population.simulated_instance_records,"distinctDecisionIds":instance_aggregate.population.distinct_decision_ids,"evaluatedInstanceRecords":instance_aggregate.population.evaluated_instance_records,"stillOpenInstanceRecords":instance_aggregate.population.still_open_instance_records,"aggregateComplete":instance_aggregate.population.aggregate_complete,"aggregateGroupCount":instance_aggregate.group_count,"aggregateGroupsReturned":instance_aggregate.groups.len(),"aggregateGroupsOmitted":instance_aggregate.group_count.saturating_sub(instance_aggregate.groups.len()),"detailRecords":valid_instance_records,"malformedRecords":malformed_instance_records,"scannedRows":instances.scanned_rows,"payloadBytes":instances.payload_bytes,"oversizedRows":instances.oversized_rows,"byteBudgetExhausted":instances.byte_budget_exhausted,"complete":!instances.truncated && malformed_instance_records==0,"truncated":instances.truncated},
          "evaluatedOutcomes":{"source":"scout_records.outcomes","records":outcome_aggregate.population.evaluated_outcome_records,"distinctDecisionIds":outcome_aggregate.population.distinct_decision_ids,"distinctSampleGroupIds":outcome_aggregate.population.distinct_sample_group_ids,"aggregateComplete":outcome_aggregate.population.aggregate_complete,"aggregateGroupCount":outcome_aggregate.group_count,"aggregateGroupsReturned":outcome_aggregate.groups.len(),"aggregateGroupsOmitted":outcome_aggregate.group_count.saturating_sub(outcome_aggregate.groups.len()),"detailRecords":valid_outcome_records,"malformedRecords":malformed_outcome_records,"scannedRows":outcomes.scanned_rows,"payloadBytes":outcomes.payload_bytes,"oversizedRows":outcomes.oversized_rows,"byteBudgetExhausted":outcomes.byte_budget_exhausted,"complete":!outcomes.truncated && malformed_outcome_records==0,"truncated":outcomes.truncated},
          "marketGeneratedSignals":{"available":false,"reason":"not_persisted_in_scout_search_ledger"},
          "physicalPositionsAndFills":{"available":false,"reason":"Scout instance and outcome records are simulated evidence, not PM or Paper Exchange lifecycle"},
          "learningAcceptedExcludedAndEffectiveGain":{"available":false,"reason":"Learning ingress acknowledgements and per-event evidence disposition are not durably exposed by Strategy"}
        },
        "groups":groups,"groupsReturned":groups.len(),"groupsTotal":total_groups,"groupsOmitted":total_groups.saturating_sub(groups.len()),"groupsTruncated":total_groups>groups.len(),"detailSource":detail_source,"page":page,"pageSize":page_size,"totalDetailRecords":total_detail,"detailAvailableRecords":detail_available,"detailOmittedRecords":total_detail.saturating_sub(detail_available),"detailSourceComplete":detail_complete,"hasMore":offset.saturating_add(items.len())<detail_available,"items":items
    }))
}

struct FunnelRows {
    rows: Vec<(String, String)>,
    truncated: bool,
    scanned_rows: usize,
    payload_bytes: usize,
    oversized_rows: usize,
    byte_budget_exhausted: bool,
}

fn load_funnel_rows(
    connection: &rusqlite::Connection,
    collection: &str,
    timestamp_field: &str,
    since_ms: Option<u64>,
    now_ms: u64,
    max_rows: usize,
    max_payload_bytes: usize,
    max_row_bytes: usize,
) -> anyhow::Result<FunnelRows> {
    let (collection_sql, timestamp_sql, index_name) = match (collection, timestamp_field) {
        ("scout_search_ledger", "as_of_timestamp_ms") => (
            "scout_search_ledger",
            "$.as_of_timestamp_ms",
            "scout_search_ledger_by_as_of",
        ),
        ("scout_instances", "timestamp") => (
            "scout_instances",
            "$.timestamp",
            "scout_instances_by_timestamp",
        ),
        ("outcomes", "evaluated_timestamp_ms") => (
            "outcomes",
            "$.evaluated_timestamp_ms",
            "scout_outcomes_by_evaluated_at",
        ),
        _ => anyhow::bail!("unsupported Scout funnel source"),
    };
    let where_time = if since_ms.is_some() {
        format!(
            "AND CAST(json_extract(payload, '{timestamp_sql}') AS INTEGER) >= ?1 AND CAST(json_extract(payload, '{timestamp_sql}') AS INTEGER) <= ?2"
        )
    } else {
        format!("AND CAST(json_extract(payload, '{timestamp_sql}') AS INTEGER) <= ?1")
    };
    let order = if since_ms.is_some() { "ASC" } else { "DESC" };
    let sql = if since_ms.is_some() {
        format!(
            "SELECT record_key,payload,length(payload) FROM scout_records INDEXED BY {index_name} WHERE collection='{collection_sql}' {where_time} ORDER BY CAST(json_extract(payload, '{timestamp_sql}') AS INTEGER) {order},record_key LIMIT ?3"
        )
    } else {
        format!(
            "SELECT record_key,payload,length(payload) FROM scout_records INDEXED BY {index_name} WHERE collection='{collection_sql}' {where_time} ORDER BY CAST(json_extract(payload, '{timestamp_sql}') AS INTEGER) {order},record_key LIMIT ?2"
        )
    };
    let mut statement = connection.prepare(&sql)?;
    let limit = max_rows.saturating_add(1) as i64;
    let mut rows = if let Some(since) = since_ms {
        statement.query(rusqlite::params![since as i64, now_ms as i64, limit])?
    } else {
        statement.query(rusqlite::params![now_ms as i64, limit])?
    };
    let mut values = Vec::new();
    let mut scanned_rows = 0usize;
    let mut payload_bytes = 0usize;
    let mut oversized_rows = 0usize;
    let mut byte_budget_exhausted = false;
    let mut truncated = false;
    while let Some(row) = rows.next()? {
        scanned_rows += 1;
        if scanned_rows > max_rows {
            truncated = true;
            break;
        }
        let row_bytes = row.get::<_, i64>(2)?.max(0) as usize;
        if row_bytes > max_row_bytes {
            oversized_rows += 1;
            truncated = true;
            continue;
        }
        if payload_bytes.saturating_add(row_bytes) > max_payload_bytes {
            byte_budget_exhausted = true;
            truncated = true;
            break;
        }
        values.push((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
        payload_bytes += row_bytes;
    }
    Ok(FunnelRows {
        rows: values,
        truncated,
        scanned_rows: scanned_rows.min(max_rows),
        payload_bytes,
        oversized_rows,
        byte_budget_exhausted,
    })
}

fn scout_aggregate_group_expressions(group_by: &str) -> (&'static str, &'static str) {
    const SYMBOL: &str = "CASE WHEN json_type(payload, '$.symbol') = 'text' AND json_extract(payload, '$.symbol') <> '' THEN json_extract(payload, '$.symbol') END";
    const STRATEGY: &str = "CASE WHEN json_type(payload, '$.strategy') = 'text' AND json_extract(payload, '$.strategy') <> '' THEN json_extract(payload, '$.strategy') END";
    match group_by {
        "symbol" => (SYMBOL, "NULL"),
        "pair" => (SYMBOL, STRATEGY),
        _ => ("NULL", STRATEGY),
    }
}

fn scout_aggregate_window_clause(timestamp_field: &str, since_ms: Option<u64>) -> String {
    let timestamp = match timestamp_field {
        "timestamp" => "$.timestamp",
        "evaluated_timestamp_ms" => "$.evaluated_timestamp_ms",
        _ => unreachable!("Scout aggregate timestamp field is selected by the caller"),
    };
    match since_ms {
        Some(_) => format!(
            "AND CAST(json_extract(payload, '{timestamp}') AS INTEGER) >= ?1 AND CAST(json_extract(payload, '{timestamp}') AS INTEGER) <= ?2"
        ),
        None => format!("AND CAST(json_extract(payload, '{timestamp}') AS INTEGER) <= ?1"),
    }
}

fn scout_aggregate_query_values<'statement, 'connection>(
    statement: &'statement mut rusqlite::Statement<'connection>,
    since_ms: Option<u64>,
    now_ms: u64,
    group_limit: Option<usize>,
) -> anyhow::Result<rusqlite::Rows<'statement>> {
    let rows = match (since_ms, group_limit) {
        (Some(since), Some(limit)) => statement.query(rusqlite::params![
            since as i64,
            now_ms as i64,
            limit.min(i64::MAX as usize) as i64
        ])?,
        (None, Some(limit)) => statement.query(rusqlite::params![
            now_ms as i64,
            limit.min(i64::MAX as usize) as i64
        ])?,
        (Some(since), None) => statement.query(rusqlite::params![since as i64, now_ms as i64])?,
        (None, None) => statement.query(rusqlite::params![now_ms as i64])?,
    };
    Ok(rows)
}

fn count_from_sql(value: i64) -> usize {
    usize::try_from(value.max(0)).unwrap_or(usize::MAX)
}

fn load_scout_instance_aggregate(
    connection: &rusqlite::Connection,
    now_ms: u64,
    since_ms: Option<u64>,
    group_by: &str,
) -> anyhow::Result<ScoutInstanceAggregate> {
    const COLLECTION: &str = "scout_instances";
    const EVALUATED: &str = "(json_type(payload, '$.scout_evaluated_timestamp_ms') IN ('integer','real') OR json_type(payload, '$.scout_net_return_percent') IN ('integer','real'))";
    const DECISION_ID: &str = "CASE WHEN json_type(payload, '$.decision_id') = 'text' THEN json_extract(payload, '$.decision_id') END";
    let time_clause = scout_aggregate_window_clause("timestamp", since_ms);
    let totals_sql = format!(
        "SELECT COUNT(*), COUNT(DISTINCT {DECISION_ID}), COALESCE(SUM(CASE WHEN {EVALUATED} THEN 1 ELSE 0 END),0), COALESCE(SUM(CASE WHEN {EVALUATED} THEN 0 ELSE 1 END),0) FROM scout_records INDEXED BY scout_instances_by_timestamp WHERE collection='{COLLECTION}' {time_clause}"
    );
    let mut totals_statement = connection.prepare(&totals_sql)?;
    let mut totals_rows =
        scout_aggregate_query_values(&mut totals_statement, since_ms, now_ms, None)?;
    let totals = totals_rows
        .next()?
        .ok_or_else(|| anyhow::anyhow!("Scout instance aggregate returned no totals row"))?;
    let population = ScoutInstancePopulation {
        simulated_instance_records: count_from_sql(totals.get(0)?),
        distinct_decision_ids: count_from_sql(totals.get(1)?),
        evaluated_instance_records: count_from_sql(totals.get(2)?),
        still_open_instance_records: count_from_sql(totals.get(3)?),
        aggregate_complete: true,
    };

    let (symbol_expression, strategy_expression) = scout_aggregate_group_expressions(group_by);
    let groups_from_sql = format!(
        "SELECT {symbol_expression}, {strategy_expression}, COUNT(*), COUNT(DISTINCT {DECISION_ID}), COALESCE(SUM(CASE WHEN {EVALUATED} THEN 1 ELSE 0 END),0), COALESCE(SUM(CASE WHEN {EVALUATED} THEN 0 ELSE 1 END),0), COUNT(*) OVER() FROM scout_records INDEXED BY scout_instances_by_timestamp WHERE collection='{COLLECTION}' {time_clause} GROUP BY 1,2 ORDER BY 3 DESC, 1,2 LIMIT ?{}",
        if since_ms.is_some() { 3 } else { 2 }
    );
    let mut group_statement = connection.prepare(&groups_from_sql)?;
    let mut group_rows = scout_aggregate_query_values(
        &mut group_statement,
        since_ms,
        now_ms,
        Some(SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS),
    )?;
    let mut groups = Vec::new();
    let mut group_count = 0;
    while let Some(row) = group_rows.next()? {
        group_count = count_from_sql(row.get(6)?);
        groups.push((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
            ScoutInstancePopulation {
                simulated_instance_records: count_from_sql(row.get(2)?),
                distinct_decision_ids: count_from_sql(row.get(3)?),
                evaluated_instance_records: count_from_sql(row.get(4)?),
                still_open_instance_records: count_from_sql(row.get(5)?),
                aggregate_complete: true,
            },
        ));
    }

    Ok(ScoutInstanceAggregate {
        population,
        groups,
        group_count,
    })
}

fn load_scout_outcome_aggregate(
    connection: &rusqlite::Connection,
    now_ms: u64,
    since_ms: Option<u64>,
    group_by: &str,
) -> anyhow::Result<ScoutOutcomeAggregate> {
    const COLLECTION: &str = "outcomes";
    const SAMPLE_GROUP: &str = "CASE WHEN json_type(payload, '$.sample_group_id') = 'text' THEN NULLIF(json_extract(payload, '$.sample_group_id'), '') END";
    const DECISION_ID: &str = "CASE WHEN json_type(payload, '$.decision_id') = 'text' THEN json_extract(payload, '$.decision_id') END";
    let time_clause = scout_aggregate_window_clause("evaluated_timestamp_ms", since_ms);
    let totals_sql = format!(
        "SELECT COUNT(*), COUNT(DISTINCT {DECISION_ID}), COUNT(DISTINCT {SAMPLE_GROUP}) FROM scout_records INDEXED BY scout_outcomes_by_evaluated_at WHERE collection='{COLLECTION}' {time_clause}"
    );
    let mut totals_statement = connection.prepare(&totals_sql)?;
    let mut totals_rows =
        scout_aggregate_query_values(&mut totals_statement, since_ms, now_ms, None)?;
    let totals = totals_rows
        .next()?
        .ok_or_else(|| anyhow::anyhow!("Scout outcome aggregate returned no totals row"))?;
    let population = ScoutOutcomePopulation {
        evaluated_outcome_records: count_from_sql(totals.get(0)?),
        distinct_decision_ids: count_from_sql(totals.get(1)?),
        distinct_sample_group_ids: count_from_sql(totals.get(2)?),
        aggregate_complete: true,
    };

    let (symbol_expression, strategy_expression) = scout_aggregate_group_expressions(group_by);
    let groups_from_sql = format!(
        "SELECT {symbol_expression}, {strategy_expression}, COUNT(*), COUNT(DISTINCT {DECISION_ID}), COUNT(DISTINCT {SAMPLE_GROUP}), COUNT(*) OVER() FROM scout_records INDEXED BY scout_outcomes_by_evaluated_at WHERE collection='{COLLECTION}' {time_clause} GROUP BY 1,2 ORDER BY 3 DESC, 1,2 LIMIT ?{}",
        if since_ms.is_some() { 3 } else { 2 }
    );
    let mut group_statement = connection.prepare(&groups_from_sql)?;
    let mut group_rows = scout_aggregate_query_values(
        &mut group_statement,
        since_ms,
        now_ms,
        Some(SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS),
    )?;
    let mut groups = Vec::new();
    let mut group_count = 0;
    while let Some(row) = group_rows.next()? {
        group_count = count_from_sql(row.get(5)?);
        groups.push((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
            ScoutOutcomePopulation {
                evaluated_outcome_records: count_from_sql(row.get(2)?),
                distinct_decision_ids: count_from_sql(row.get(3)?),
                distinct_sample_group_ids: count_from_sql(row.get(4)?),
                aggregate_complete: true,
            },
        ));
    }

    Ok(ScoutOutcomeAggregate {
        population,
        groups,
        group_count,
    })
}

#[cfg(test)]
const MAX_CACHED_SCOUT_OUTCOMES_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
#[cfg(test)]
const MAX_CACHED_SCOUT_OUTCOMES_BYTES: usize = 8 * 1024 * 1024;
#[cfg(test)]
const MAX_CACHED_SCOUT_OUTCOMES_RESPONSES: usize = 4;

#[cfg(test)]
fn cache_scout_outcomes_response(
    cache: &mut BTreeMap<String, (std::time::Instant, axum::body::Bytes)>,
    key: String,
    bytes: axum::body::Bytes,
) {
    if bytes.len() > MAX_CACHED_SCOUT_OUTCOMES_RESPONSE_BYTES {
        return;
    }
    cache.insert(key, (std::time::Instant::now(), bytes));
    while cache.len() > MAX_CACHED_SCOUT_OUTCOMES_RESPONSES
        || cache.values().map(|(_, bytes)| bytes.len()).sum::<usize>()
            > MAX_CACHED_SCOUT_OUTCOMES_BYTES
    {
        let Some(oldest_key) = cache
            .iter()
            .min_by_key(|(_, (created, _))| *created)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        cache.remove(&oldest_key);
    }
}

#[cfg(test)]
async fn cached_scout_outcomes_response(
    cache: &Mutex<BTreeMap<String, (std::time::Instant, axum::body::Bytes)>>,
    key: &str,
    ttl: std::time::Duration,
) -> Option<axum::body::Bytes> {
    let mut cache = cache.lock().await;
    cache.retain(|_, (created, _)| created.elapsed() < ttl);
    cache.get(key).map(|(_, bytes)| bytes.clone())
}

#[cfg(test)]
mod scout_report_tests {
    use super::*;
    use http_body_util::BodyExt;



    fn audit() -> Value {
        json!({"decision_id":"sample-1","symbol":"BTC-USDT","strategy":"live-trade-flow","direction":"bullish","timestamp":1000,"strength":0.8,"scout_entry_price":100.0,"scout_exit_scenario":"strategy","scout":true})
    }

    fn report_service(path: &std::path::Path, state: PersistedState) -> ServiceState {
        ServiceState {
            learning_rsocket_url: String::new(),
            insights_rsocket_url: String::new(),
            strategy_outcomes_by_profile: Arc::clone(&state.strategy_outcomes_by_profile),
            portfolio_instances_by_group: Arc::clone(&state.portfolio_instances_by_group),
            strategy_outcome_profile_index_ready: Arc::new(std::sync::atomic::AtomicBool::new(
                true,
            )),
            live_scout_maximum_duration_ms: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            live_profile_snapshot_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout_outcomes_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout: ScoutState {
                data: Arc::new(Mutex::new(state)),
                path: path.to_path_buf(),
                flush_lock: Arc::new(Mutex::new(())),
                // Keep report fixtures isolated from background Learning I/O.
                flush_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            },
        }
    }

    fn closed_scout_outcome(now: u64) -> ScoutOutcomeRequest {
        serde_json::from_value(json!({
            "decision_id":"sample-1",
            "learning_context":"scout:live-trade-flow:BTC-USDT:bullish:strategy",
            "simulated_net_pnl_usd":-0.25,
            "net_return_percent":-0.25,
            "signal_timestamp_ms":now - 1_000,
            "evaluated_timestamp_ms":now,
            "market_regime":"trend",
            "taker_fee_rate":0.001,
            "symbol":"BTC-USDT",
            "strategy":"live-trade-flow",
            "strategy_parameters":{},
            "exit_scenario":"strategy"
        }))
        .unwrap()
    }









    #[test]
    fn decision_funnel_uses_source_timestamps_and_keeps_populations_separate() {
        let path = std::env::temp_dir().join(format!(
            "scout-decision-funnel-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.execute_batch(
            "CREATE TABLE scout_records (collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection, record_key));\
             CREATE INDEX scout_search_ledger_by_as_of ON scout_records (CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER), record_key) WHERE collection='scout_search_ledger';\
             CREATE INDEX scout_instances_by_timestamp ON scout_records (CAST(json_extract(payload, '$.timestamp') AS INTEGER), record_key) WHERE collection='scout_instances';\
             CREATE INDEX scout_outcomes_by_evaluated_at ON scout_records (CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER), record_key) WHERE collection='outcomes';"
        ).unwrap();
        let ledger = |request_id: &str, timestamp: u64| ScoutSearchLedger {
            request_id: request_id.into(),
            as_of_timestamp_ms: timestamp,
            outcome_cutoff_timestamp_ms: timestamp,
            selection_metric: None,
            selection_metric_status: "recorded".into(),
            selection_target_effective_sample_size: None,
            baseline_candidates: Vec::new(),
            baseline_status: "not_provided".into(),
            evaluation_window: ScoutSearchEvaluationWindow {
                start_timestamp_ms: timestamp,
                end_timestamp_ms: None,
                end_rule: "completion".into(),
                fixed_horizon: false,
            },
            candidates: vec![
                ScoutSearchCandidateRecord {
                    candidate_id: "input:0".into(),
                    candidate_index: 0,
                    sample_group_id: String::new(),
                    source_candidate_index: 0,
                    stage: "input".into(),
                    selection_result: "expanded".into(),
                    selection_reasons: Vec::new(),
                    effective_sample_size: None,
                    selection_metric_value: None,
                    priority_rank: None,
                    rotation_order: None,
                    parameter_map: None,
                    parameter_map_status: "not_recorded".into(),
                    candidate: json!({"eligible":true,"symbol":"BTC-USDT","strategy":"alpha"}),
                },
                ScoutSearchCandidateRecord {
                    candidate_id: "expanded:0:0:g".into(),
                    candidate_index: 1,
                    sample_group_id: "g".into(),
                    source_candidate_index: 0,
                    stage: "expanded".into(),
                    selection_result: "selected".into(),
                    selection_reasons: Vec::new(),
                    effective_sample_size: Some(2.0),
                    selection_metric_value: Some(1.0),
                    priority_rank: Some(1),
                    rotation_order: Some(0),
                    parameter_map: None,
                    parameter_map_status: "not_recorded".into(),
                    candidate: json!({"eligible":true,"audit_plans":[{"symbol":"BTC-USDT","strategy":"alpha"}]}),
                },
            ],
            selected_candidate_ids: vec!["expanded:0:0:g".into()],
            selected_candidates: Vec::new(),
            response: ScoutPlanResponse {
                audits: vec![json!({"decision_id":"d1","symbol":"BTC-USDT","strategy":"alpha"})],
                selected_groups: vec!["g".into()],
            },
        };
        for (key, timestamp) in [("old", 100u64), ("new", 300u64)] {
            let payload = serde_json::to_string(&ledger(key, timestamp)).unwrap();
            connection
                .execute(
                    "INSERT INTO scout_records VALUES('scout_search_ledger',?1,?2)",
                    rusqlite::params![key, payload],
                )
                .unwrap();
        }
        for (key, timestamp) in [("old-instance", 150u64), ("new-instance", 250u64)] {
            let payload = json!({"timestamp":timestamp,"decision_id":key,"symbol":"BTC-USDT","strategy":"alpha"}).to_string();
            connection
                .execute(
                    "INSERT INTO scout_records VALUES('scout_instances',?1,?2)",
                    rusqlite::params![key, payload],
                )
                .unwrap();
        }
        let outcome = json!({"decision_id":"d1","learning_context":"scout:alpha","simulated_net_pnl_usd":1.0,"net_return_percent":0.5,"signal_timestamp_ms":200,"evaluated_timestamp_ms":275,"taker_fee_rate":0.001,"symbol":"BTC-USDT","strategy":"alpha","strategy_parameters":{},"exit_scenario":"strategy","sample_group_id":"sample-1"});
        connection
            .execute(
                "INSERT INTO scout_records VALUES('outcomes','outcome-1',?1)",
                [outcome.to_string()],
            )
            .unwrap();
        drop(connection);

        let response = load_scout_decision_funnel(
            &path,
            1_000,
            "24h",
            Some(200),
            "pair",
            "planner_candidates",
            0,
            25,
        )
        .unwrap();
        assert_eq!(response["populations"]["planner"]["requests"], 1);
        assert_eq!(
            response["populations"]["planner"]["inputCandidateRecords"],
            1
        );
        assert_eq!(
            response["populations"]["planner"]["expandedCandidateRecords"],
            1
        );
        assert_eq!(
            response["populations"]["planner"]["callerMarkedEligibleExpandedCandidateRecords"],
            1
        );
        assert_eq!(
            response["populations"]["planner"]["selectedExpandedCandidateRecords"],
            1
        );
        assert_eq!(response["populations"]["simulatedInstances"]["records"], 1);
        assert_eq!(response["populations"]["evaluatedOutcomes"]["records"], 1);
        assert_eq!(response["groups"][0]["key"], "BTC-USDT / alpha");
        assert_eq!(
            response["groups"][0]["planner"]["selectedAuditDecisionIds"],
            1
        );
        assert_eq!(response["items"][0]["request_id"], "new");
        assert_eq!(response["items"][0]["candidate_id"], "input:0");
        assert!(response["items"][0].get("candidate").is_none());
        assert!(response["items"][0].get("selection_reasons").is_some());
        assert_eq!(
            response["populations"]["physicalPositionsAndFills"]["available"],
            false
        );
        assert_eq!(
            response["populations"]["learningAcceptedExcludedAndEffectiveGain"]["available"],
            false
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn decision_funnel_aggregates_full_lifecycle_before_detail_caps_and_keeps_sources_separate() {
        let path = std::env::temp_dir().join(format!(
            "scout-decision-funnel-aggregate-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.execute_batch(
            "CREATE TABLE scout_records (collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection, record_key));\
             CREATE INDEX scout_search_ledger_by_as_of ON scout_records (CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER), record_key) WHERE collection='scout_search_ledger';\
             CREATE INDEX scout_instances_by_timestamp ON scout_records (CAST(json_extract(payload, '$.timestamp') AS INTEGER), record_key) WHERE collection='scout_instances';\
             CREATE INDEX scout_outcomes_by_evaluated_at ON scout_records (CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER), record_key) WHERE collection='outcomes';",
        )
        .unwrap();

        for index in 0..SCOUT_FUNNEL_MAX_INSTANCE_ROWS {
            let evaluated = index < 400;
            let payload = json!({
                "timestamp": 500,
                "decision_id": format!("instance-{index}"),
                "symbol": "BTC-USDT",
                "strategy": "alpha",
                "scout_evaluated_timestamp_ms": evaluated.then_some(600),
                "scout_net_return_percent": evaluated.then_some(0.1),
            });
            connection
                .execute(
                    "INSERT INTO scout_records VALUES('scout_instances',?1,?2)",
                    rusqlite::params![format!("instance-{index}"), payload.to_string()],
                )
                .unwrap();
        }
        connection
            .execute(
                "INSERT INTO scout_records VALUES('scout_instances','instance-beta',?1)",
                [json!({"timestamp":500,"decision_id":"instance-beta","symbol":"ETH-USDT","strategy":"beta","scout_net_return_percent":0.2}).to_string()],
            )
            .unwrap();
        let oversized_instance = json!({
            "timestamp": 400,
            "decision_id": "instance-gamma",
            "symbol": "XRP-USDT",
            "strategy": "gamma",
            "scout_net_return_percent": 0.3,
            "padding": "x".repeat(SCOUT_FUNNEL_MAX_INSTANCE_ROW_BYTES + 1),
        });
        connection
            .execute(
                "INSERT INTO scout_records VALUES('scout_instances','instance-gamma',?1)",
                [oversized_instance.to_string()],
            )
            .unwrap();

        for index in 0..SCOUT_FUNNEL_MAX_OUTCOME_ROWS {
            let outcome = json!({
                "decision_id": format!("outcome-{index}"),
                "learning_context": "scout:alpha",
                "simulated_net_pnl_usd": 1.0,
                "net_return_percent": 0.5,
                "signal_timestamp_ms": 100,
                "evaluated_timestamp_ms": 500,
                "taker_fee_rate": 0.001,
                "symbol": "BTC-USDT",
                "strategy": "alpha",
                "strategy_parameters": {},
                "exit_scenario": "strategy",
                "sample_group_id": format!("group-{}", index % 50),
            });
            connection
                .execute(
                    "INSERT INTO scout_records VALUES('outcomes',?1,?2)",
                    rusqlite::params![format!("outcome-{index}"), outcome.to_string()],
                )
                .unwrap();
        }
        let beta_outcome = json!({
            "decision_id": "outcome-beta",
            "learning_context": "scout:beta",
            "simulated_net_pnl_usd": 1.0,
            "net_return_percent": 0.5,
            "signal_timestamp_ms": 100,
            "evaluated_timestamp_ms": 500,
            "taker_fee_rate": 0.001,
            "symbol": "ETH-USDT",
            "strategy": "beta",
            "strategy_parameters": {},
            "exit_scenario": "strategy",
            "sample_group_id": "group-beta",
        });
        connection
            .execute(
                "INSERT INTO scout_records VALUES('outcomes','outcome-beta',?1)",
                [beta_outcome.to_string()],
            )
            .unwrap();
        let oversized_outcome = json!({
            "decision_id": "outcome-gamma",
            "learning_context": "scout:gamma",
            "simulated_net_pnl_usd": 1.0,
            "net_return_percent": 0.5,
            "signal_timestamp_ms": 100,
            "evaluated_timestamp_ms": 400,
            "taker_fee_rate": 0.001,
            "symbol": "XRP-USDT",
            "strategy": "gamma",
            "strategy_parameters": {},
            "exit_scenario": "strategy",
            "sample_group_id": "group-gamma",
            "padding": "x".repeat(SCOUT_FUNNEL_MAX_OUTCOME_ROW_BYTES + 1),
        });
        connection
            .execute(
                "INSERT INTO scout_records VALUES('outcomes','outcome-gamma',?1)",
                [oversized_outcome.to_string()],
            )
            .unwrap();
        drop(connection);

        let response =
            load_scout_decision_funnel(&path, 1_000, "24h", Some(0), "strategy", "outcomes", 0, 1)
                .unwrap();

        assert_eq!(
            response["populations"]["simulatedInstances"]["records"],
            502
        );
        assert_eq!(
            response["populations"]["simulatedInstances"]["detailRecords"],
            499
        );
        assert_eq!(
            response["populations"]["simulatedInstances"]["stillOpenInstanceRecords"],
            100
        );
        assert_eq!(
            response["populations"]["simulatedInstances"]["evaluatedInstanceRecords"],
            402
        );
        assert_eq!(
            response["populations"]["simulatedInstances"]["aggregateComplete"],
            true
        );
        assert_eq!(
            response["populations"]["simulatedInstances"]["truncated"],
            true
        );
        assert_eq!(
            response["populations"]["simulatedInstances"]["oversizedRows"],
            1
        );

        assert_eq!(response["populations"]["evaluatedOutcomes"]["records"], 502);
        assert_eq!(
            response["populations"]["evaluatedOutcomes"]["detailRecords"],
            499
        );
        assert_eq!(
            response["populations"]["evaluatedOutcomes"]["distinctDecisionIds"],
            502
        );
        assert_eq!(
            response["populations"]["evaluatedOutcomes"]["distinctSampleGroupIds"],
            52
        );
        assert_eq!(
            response["populations"]["evaluatedOutcomes"]["oversizedRows"],
            1
        );
        assert_eq!(response["totalDetailRecords"], 502);
        assert_eq!(response["detailAvailableRecords"], 499);
        assert_eq!(response["detailOmittedRecords"], 3);
        assert_eq!(response["detailSourceComplete"], false);
        assert_eq!(response["hasMore"], true);

        let groups = response["groups"].as_array().unwrap();
        let alpha = groups.iter().find(|group| group["key"] == "alpha").unwrap();
        let beta = groups.iter().find(|group| group["key"] == "beta").unwrap();
        let gamma = groups.iter().find(|group| group["key"] == "gamma").unwrap();
        assert_eq!(alpha["instances"]["simulatedInstanceRecords"], 500);
        assert_eq!(alpha["instances"]["stillOpenInstanceRecords"], 100);
        assert_eq!(alpha["outcomes"]["evaluatedOutcomeRecords"], 500);
        assert_eq!(beta["instances"]["simulatedInstanceRecords"], 1);
        assert_eq!(beta["outcomes"]["evaluatedOutcomeRecords"], 1);
        assert_eq!(gamma["instances"]["simulatedInstanceRecords"], 1);
        assert_eq!(gamma["outcomes"]["evaluatedOutcomeRecords"], 1);
        assert_eq!(alpha["instances"]["aggregateComplete"], true);
        assert_eq!(alpha["outcomes"]["aggregateComplete"], true);
        assert_eq!(
            response["populations"]["simulatedInstances"]["aggregateGroupCount"],
            3
        );
        assert_eq!(
            response["populations"]["evaluatedOutcomes"]["aggregateGroupCount"],
            3
        );
        assert_eq!(response["groupsTruncated"], false);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn decision_funnel_aggregate_group_counts_survive_group_row_cap() {
        let path = std::env::temp_dir().join(format!(
            "scout-decision-funnel-group-cap-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE scout_records (collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection, record_key));\
                 CREATE INDEX scout_instances_by_timestamp ON scout_records (CAST(json_extract(payload, '$.timestamp') AS INTEGER), record_key) WHERE collection='scout_instances';\
                 CREATE INDEX scout_outcomes_by_evaluated_at ON scout_records (CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER), record_key) WHERE collection='outcomes';",
            )
            .unwrap();

        for index in 0..=SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS {
            let symbol = format!("SCOUT-{index:04}");
            let instance = json!({
                "timestamp": 500,
                "decision_id": format!("instance-{index}"),
                "symbol": symbol,
                "strategy": "live-momentum",
            });
            connection
                .execute(
                    "INSERT INTO scout_records VALUES('scout_instances',?1,?2)",
                    rusqlite::params![format!("instance-{index}"), instance.to_string()],
                )
                .unwrap();
            let outcome = json!({
                "evaluated_timestamp_ms": 500,
                "decision_id": format!("outcome-{index}"),
                "sample_group_id": format!("sample-{index}"),
                "symbol": symbol,
                "strategy": "live-momentum",
            });
            connection
                .execute(
                    "INSERT INTO scout_records VALUES('outcomes',?1,?2)",
                    rusqlite::params![format!("outcome-{index}"), outcome.to_string()],
                )
                .unwrap();
        }

        let instances =
            load_scout_instance_aggregate(&connection, 1_000, Some(0), "symbol").unwrap();
        assert_eq!(
            instances.population.simulated_instance_records,
            SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS + 1
        );
        assert_eq!(instances.group_count, SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS + 1);
        assert_eq!(instances.groups.len(), SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS);

        let outcomes = load_scout_outcome_aggregate(&connection, 1_000, Some(0), "symbol").unwrap();
        assert_eq!(
            outcomes.population.evaluated_outcome_records,
            SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS + 1
        );
        assert_eq!(outcomes.group_count, SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS + 1);
        assert_eq!(outcomes.groups.len(), SCOUT_FUNNEL_MAX_AGGREGATE_GROUPS);

        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn decision_funnel_detail_pages_are_bounded_and_timestamp_query_uses_index() {
        let path = std::env::temp_dir().join(format!(
            "scout-decision-funnel-index-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection.execute_batch(
            "CREATE TABLE scout_records (collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection, record_key));\
             CREATE INDEX scout_search_ledger_by_as_of ON scout_records (CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER), record_key) WHERE collection='scout_search_ledger';"
        ).unwrap();
        for timestamp in 1..=3 {
            connection
                .execute(
                    "INSERT INTO scout_records VALUES('scout_search_ledger',?1,?2)",
                    rusqlite::params![
                        timestamp.to_string(),
                        json!({"as_of_timestamp_ms":timestamp}).to_string()
                    ],
                )
                .unwrap();
        }
        let plan: String = connection.query_row("EXPLAIN QUERY PLAN SELECT record_key,payload FROM scout_records INDEXED BY scout_search_ledger_by_as_of WHERE collection='scout_search_ledger' AND CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER) >= 2 AND CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER) <= 3 ORDER BY CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER) ASC,record_key LIMIT 3", [], |row| row.get::<_, String>(3)).unwrap();
        assert!(
            plan.contains("scout_search_ledger_by_as_of"),
            "query plan: {plan}"
        );
        drop(connection);
        let connection = open_scout_read_connection(&path).unwrap();
        let page = load_funnel_rows(
            &connection,
            "scout_search_ledger",
            "as_of_timestamp_ms",
            Some(2),
            3,
            1,
            1_000,
            1_024,
        )
        .unwrap();
        assert_eq!(page.rows.len(), 1);
        assert!(page.truncated);
        assert_eq!(page.scanned_rows, 1);
        assert_eq!(page.rows[0].0, "2");
        let latest = load_funnel_rows(
            &connection,
            "scout_search_ledger",
            "as_of_timestamp_ms",
            None,
            2,
            3,
            1_000,
            1_024,
        )
        .unwrap();
        assert_eq!(
            latest
                .rows
                .iter()
                .map(|row| row.0.as_str())
                .collect::<Vec<_>>(),
            ["2", "1"]
        );
        let byte_limited = load_funnel_rows(
            &connection,
            "scout_search_ledger",
            "as_of_timestamp_ms",
            Some(1),
            3,
            10,
            1,
            1_024,
        )
        .unwrap();
        assert!(byte_limited.rows.is_empty());
        assert!(byte_limited.truncated);
        assert!(byte_limited.byte_budget_exhausted);
        assert_eq!(byte_limited.payload_bytes, 0);
        let oversized = load_funnel_rows(
            &connection,
            "scout_search_ledger",
            "as_of_timestamp_ms",
            Some(1),
            3,
            10,
            1_000,
            1,
        )
        .unwrap();
        assert!(oversized.rows.is_empty());
        assert!(oversized.truncated);
        assert_eq!(oversized.oversized_rows, 3);
        assert!(
            load_funnel_rows(
                &connection,
                "outcomes",
                "timestamp",
                Some(2),
                3,
                1,
                1_000,
                1_024
            )
            .is_err()
        );
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn report_rows_are_built_from_scout_owned_instances_and_outcomes() {
        let row = instance_row(&audit(), 2000).unwrap();
        assert_eq!(row["status"], "Open");
        assert_eq!(row["source"], "Scout");
        assert_eq!(row["decisionId"], "sample-1");

        let mut completed = audit();
        completed["scout_net_return_percent"] = json!(-0.25);
        completed["scout_evaluated_timestamp_ms"] = json!(1500);
        let row = instance_row(&completed, 2000).unwrap();
        assert_eq!(row["status"], "Lost");
        assert_eq!(row["netReturnPercent"], -0.25);
        assert_eq!(row["closedAt"], 1500);
    }

    #[test]
    fn open_instance_omits_row_deadline_when_only_multiple_markout_horizons_exist() {
        let mut audit = audit();
        audit["scout_markout_observations"] = json!([
            {"kind":"horizon", "horizon_seconds":60, "long_net_percent":0.1},
            {"kind":"horizon", "horizon_seconds":300, "long_net_percent":0.2}
        ]);
        assert!(audit.get("evaluation_horizon_seconds").is_none());

        let row = instance_row(&audit, 2_000).unwrap();
        assert_eq!(row["status"], "Open");
        assert_eq!(row["openedAt"], 1_000);
        assert!(row["horizonMarkouts"].get("60").is_some());
        assert!(row["horizonMarkouts"].get("300").is_some());

        let serialized = serde_json::to_string(&row).unwrap();
        let response: Value = serde_json::from_str(&serialized).unwrap();
        assert!(response.get("evaluationHorizonSeconds").is_none());
        assert!(response.get("evaluationDeadlineAt").is_none());
    }

    #[test]
    fn scout_outcomes_response_cache_is_bounded_by_bytes_and_entry_count() {
        let mut cache = BTreeMap::new();
        let cached_size = 3 * 1024 * 1024;
        for index in 0..4 {
            cache_scout_outcomes_response(
                &mut cache,
                format!("response-{index}"),
                axum::body::Bytes::from(vec![0; cached_size]),
            );
        }
        assert_eq!(cache.len(), 2);
        assert!(!cache.contains_key("response-0"));
        assert!(!cache.contains_key("response-1"));
        assert!(cache.contains_key("response-2"));
        assert!(cache.contains_key("response-3"));
        assert!(
            cache.values().map(|(_, bytes)| bytes.len()).sum::<usize>()
                <= MAX_CACHED_SCOUT_OUTCOMES_BYTES
        );

        cache_scout_outcomes_response(
            &mut cache,
            "oversized".into(),
            axum::body::Bytes::from(vec![0; MAX_CACHED_SCOUT_OUTCOMES_RESPONSE_BYTES + 1]),
        );
        assert!(!cache.contains_key("oversized"));
        assert_eq!(cache.len(), 2);
    }

    #[tokio::test]
    async fn scout_outcomes_cache_miss_releases_lock_before_durable_scan() {
        let cache = Arc::new(Mutex::new(BTreeMap::new()));
        assert!(
            cached_scout_outcomes_response(
                &cache,
                "status=closed&page=0",
                std::time::Duration::from_secs(30),
            )
            .await
            .is_none()
        );

        // The handler performs SQLite loads and row projection after a miss.
        // Another page/filter can check its independent key while that work
        // runs, rather than queueing behind the full report construction.
        let _scan_in_progress =
            tokio::time::timeout(std::time::Duration::from_millis(10), cache.lock())
                .await
                .expect("cache lookup must release the shared lock before report work");
    }

    #[tokio::test]
    async fn persisted_scout_report_rows_survive_worker_restart() {
        let path = std::env::temp_dir().join(format!(
            "scout-report-restart-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let now = scout_now_ms();
        let mut state = PersistedState::default();
        let mut stored = audit();
        stored["timestamp"] = json!(now);
        state
            .scout_instances
            .insert("sample-1".into(), stored.clone());
        persist_scout_state(&path, &state, &["scout_instances"]).unwrap();

        let restarted = load_scout_state(&path).unwrap();
        assert!(restarted.scout_instances.is_empty());
        let service = ServiceState {
            learning_rsocket_url: String::new(),
            insights_rsocket_url: String::new(),
            strategy_outcomes_by_profile: Arc::clone(&restarted.strategy_outcomes_by_profile),
            portfolio_instances_by_group: Arc::clone(&restarted.portfolio_instances_by_group),
            strategy_outcome_profile_index_ready: Arc::new(std::sync::atomic::AtomicBool::new(
                true,
            )),
            live_scout_maximum_duration_ms: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            live_profile_snapshot_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout_outcomes_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout: ScoutState {
                data: Arc::new(Mutex::new(restarted)),
                path: path.clone(),
                flush_lock: Arc::new(Mutex::new(())),
                flush_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            },
        };
        let response = get_scout_outcomes(
            State(service),
            axum::extract::Query(ScoutOutcomesQuery {
                since_ms: None,
                page: Some(0),
                page_size: Some(50),
                source: Some("all".into()),
                status: None,
                learning_symbol: None,
                sort_by: None,
                sort_direction: None,
            }),
        )
        .await;
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(report["totalRows"], 1);
        assert_eq!(report["rows"][0]["decisionId"], "sample-1");
        assert_eq!(report["rows"][0]["symbol"], "BTC-USDT");
        assert_eq!(report["rows"][0]["status"], "Open");
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn durable_scout_outcome_closes_cached_open_report_without_duplicate_row() {
        let path = std::env::temp_dir().join(format!(
            "scout-outcome-report-transition-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let now = scout_now_ms();
        let mut initial = PersistedState::default();
        let mut open_instance = audit();
        open_instance["timestamp"] = json!(now - 1_000);
        open_instance["scout_learning_context"] =
            json!("scout:live-trade-flow:BTC-USDT:bullish:strategy");
        initial
            .scout_instances
            .insert("sample-1".into(), open_instance);
        persist_scout_state(&path, &initial, &["scout_instances"]).unwrap();

        let restarted = load_scout_state(&path).unwrap();
        assert!(restarted.scout_instances.is_empty());
        let service = report_service(&path, restarted);
        let query = || {
            axum::extract::Query(ScoutOutcomesQuery {
                since_ms: Some(0),
                page: Some(0),
                page_size: Some(50),
                source: Some("all".into()),
                status: None,
                learning_symbol: None,
                sort_by: None,
                sort_direction: None,
            })
        };
        let open_response = get_scout_outcomes(State(service.clone()), query()).await;
        let open_bytes = open_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let open_report: Value = serde_json::from_slice(&open_bytes).unwrap();
        assert_eq!(open_report["totalRows"], 1);
        assert_eq!(open_report["rows"][0]["decisionId"], "sample-1");
        assert_eq!(open_report["rows"][0]["status"], "Open");
        assert_eq!(open_report["summary"]["all"]["open"], 1);
        assert_eq!(
            open_report["openByStrategy"],
            json!([{ "strategy": "live-trade-flow", "count": 1 }])
        );
        assert_eq!(service.scout_outcomes_cache.lock().await.len(), 1);

        let outcome = closed_scout_outcome(now);
        let acknowledgement =
            receive_scout_outcome(State(service.clone()), axum::Json(outcome.clone()))
                .await
                .unwrap();
        assert_eq!(acknowledgement, axum::http::StatusCode::NO_CONTENT);
        assert!(service.scout_outcomes_cache.lock().await.is_empty());

        let closed_response = get_scout_outcomes(State(service.clone()), query()).await;
        let closed_bytes = closed_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let closed_report: Value = serde_json::from_slice(&closed_bytes).unwrap();
        assert_eq!(closed_report["totalRows"], 1);
        assert_eq!(closed_report["rows"].as_array().unwrap().len(), 1);
        assert_eq!(closed_report["rows"][0]["status"], "Lost");
        assert_eq!(closed_report["rows"][0]["closedAt"], now);
        assert_eq!(closed_report["summary"]["all"]["open"], 0);
        assert_eq!(closed_report["summary"]["all"]["resolved"], 1);

        // The persisted idempotency key and source instance must prevent a
        // retry from creating another resolved row or outcome record.
        receive_scout_outcome(State(service.clone()), axum::Json(outcome))
            .await
            .unwrap();
        let retry_response = get_scout_outcomes(State(service.clone()), query()).await;
        let retry_bytes = retry_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let retry_report: Value = serde_json::from_slice(&retry_bytes).unwrap();
        assert_eq!(retry_report["totalRows"], 1);
        assert_eq!(retry_report["rows"].as_array().unwrap().len(), 1);
        assert_eq!(retry_report["rows"][0]["status"], "Lost");
        let connection = open_scout_read_connection(&path).unwrap();
        let instance_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM scout_records WHERE collection='scout_instances' AND record_key='sample-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let outcome_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM scout_records WHERE collection='outcomes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(instance_count, 1);
        assert_eq!(outcome_count, 1);
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn failed_scout_outcome_persistence_keeps_cached_and_durable_instance_open() {
        let path = std::env::temp_dir().join(format!(
            "scout-outcome-report-write-failure-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let now = scout_now_ms();
        let mut initial = PersistedState::default();
        let mut open_instance = audit();
        open_instance["timestamp"] = json!(now - 1_000);
        initial
            .scout_instances
            .insert("sample-1".into(), open_instance);
        persist_scout_state(&path, &initial, &["scout_instances"]).unwrap();
        let service = report_service(&path, load_scout_state(&path).unwrap());
        let query = || {
            axum::extract::Query(ScoutOutcomesQuery {
                since_ms: Some(0),
                page: Some(0),
                page_size: Some(50),
                source: Some("all".into()),
                status: None,
                learning_symbol: None,
                sort_by: None,
                sort_direction: None,
            })
        };
        let open_response = get_scout_outcomes(State(service.clone()), query()).await;
        let open_bytes = open_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let open_report: Value = serde_json::from_slice(&open_bytes).unwrap();
        assert_eq!(open_report["rows"][0]["status"], "Open");
        assert_eq!(service.scout_outcomes_cache.lock().await.len(), 1);

        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER reject_scout_instance_update
                 BEFORE UPDATE ON scout_records
                 WHEN OLD.collection = 'scout_instances'
                 BEGIN SELECT RAISE(ABORT, 'injected Scout persistence failure'); END;",
            )
            .unwrap();
        drop(connection);
        let outcome = closed_scout_outcome(now);
        let outcome_key = scout_outcome_idempotency_key(&outcome);
        let result =
            receive_scout_outcome(State(service.clone()), axum::Json(outcome.clone())).await;
        assert!(
            result.is_err(),
            "failed durable update must be returned to caller"
        );
        assert_eq!(service.scout_outcomes_cache.lock().await.len(), 1);
        {
            let state = service.scout.data.lock().await;
            assert!(!state.seen.contains(&outcome_key));
            assert!(!state.outcomes.contains_key(&outcome_key));
            assert!(state.scout_instances.is_empty());
        }

        let still_open_response = get_scout_outcomes(State(service.clone()), query()).await;
        let still_open_bytes = still_open_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let still_open_report: Value = serde_json::from_slice(&still_open_bytes).unwrap();
        assert_eq!(still_open_report["rows"][0]["status"], "Open");
        let connection = rusqlite::Connection::open(&path).unwrap();
        let outcome_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM scout_records WHERE collection='outcomes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let instance_payload: String = connection
            .query_row(
                "SELECT payload FROM scout_records WHERE collection='scout_instances' AND record_key='sample-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            outcome_count, 0,
            "transaction rollback prevents a partial close"
        );
        let persisted_instance: Value = serde_json::from_str(&instance_payload).unwrap();
        assert!(persisted_instance.get("scout_net_return_percent").is_none());
        drop(connection);

        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TRIGGER reject_scout_instance_update;")
            .unwrap();
        drop(connection);
        receive_scout_outcome(State(service.clone()), axum::Json(outcome))
            .await
            .expect("same outcome retries after the source writer recovers");
        assert!(service.scout_outcomes_cache.lock().await.is_empty());
        let retried_response = get_scout_outcomes(State(service.clone()), query()).await;
        let retried_bytes = retried_response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes();
        let retried_report: Value = serde_json::from_slice(&retried_bytes).unwrap();
        assert_eq!(retried_report["totalRows"], 1);
        assert_eq!(retried_report["rows"].as_array().unwrap().len(), 1);
        assert_eq!(retried_report["rows"][0]["status"], "Lost");
        let connection = rusqlite::Connection::open(&path).unwrap();
        let outcome_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM scout_records WHERE collection='outcomes'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(outcome_count, 1);
        drop(connection);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn horizon_markouts_report_directional_net_and_excursion_values() {
        let mut bullish = audit();
        bullish["scout_markout_observations"] = json!([{
            "kind": "horizon",
            "horizon_seconds": 60,
            "evaluated_timestamp_ms": 61_000,
            "reference_entry_price": 100.0,
            "long_gross_percent": 0.1,
            "short_gross_percent": -0.1,
            "long_net_percent": 0.05,
            "short_net_percent": -0.15,
            "exit_bid": 100.0,
            "exit_ask": 100.2,
            "long_time_to_positive_net_seconds": 25,
            "short_time_to_positive_net_seconds": null,
            "taker_fee_rate": 0.001,
            "scout_path_evidence":{"schema_version":1,"status":"complete","complete":true,
                "maximum_favorable_excursion_percent":0.45,"maximum_adverse_excursion_percent":-0.22}
        },{
            "kind": "strategy_exit",
            "evaluated_timestamp_ms": 30_000,
            "exit_bid": 100.0,
            "exit_ask": 100.2,
            "taker_fee_rate": 0.001
        }]);
        let markout = instance_row(&bullish, 70_000).unwrap()["horizonMarkouts"]["60"].clone();
        assert_eq!(markout["netReturnPercent"], 0.05);
        assert_eq!(markout["executionCostPercent"], 0.05);
        assert!((markout["bestFavorablePercent"].as_f64().unwrap() - 0.45).abs() < 1e-9);
        assert!((markout["worstAdversePercent"].as_f64().unwrap() + 0.22).abs() < 1e-9);
        assert_eq!(markout["timeToPositiveNetSeconds"], 25);
        assert_eq!(markout["executablePathComparisonEligible"], false);
        // Scalar extrema survive; source-path coverage does not.
        assert_eq!(markout["excursionSummaryComplete"], false);
        assert_eq!(markout["executableMaximumFavorableExcursionPercent"], 0.45);
        assert_eq!(markout["executableMaximumAdverseExcursionPercent"], -0.22);
        assert!(
            (markout["postExitNetReturnPercent"].as_f64().unwrap() + 0.3996007984).abs() < 1e-8
        );

        bullish["direction"] = json!("bearish");
        let short_markout =
            instance_row(&bullish, 70_000).unwrap()["horizonMarkouts"]["60"].clone();
        assert_eq!(short_markout["netReturnPercent"], -0.15);
        assert!((short_markout["bestFavorablePercent"].as_f64().unwrap() - 0.45).abs() < 1e-9);
        assert!((short_markout["worstAdversePercent"].as_f64().unwrap() + 0.22).abs() < 1e-9);
    }

    #[test]
    fn incomplete_and_legacy_path_excursions_are_not_wp15_comparable() {
        for path_evidence in [
            json!({"schema_version":1,"status":"incomplete","complete":false,
                "maximum_favorable_excursion_percent":1.2,"maximum_adverse_excursion_percent":-0.8}),
            serde_json::Value::Null,
        ] {
            let mut audit = audit();
            let mut observation = json!({"kind":"horizon","horizon_seconds":60,
                "evaluated_timestamp_ms":61_000,"long_net_percent":0.1,"short_net_percent":-0.1});
            let legacy_unknown = path_evidence.is_null();
            if !legacy_unknown {
                observation["scout_path_evidence"] = path_evidence;
            }
            audit["scout_markout_observations"] = json!([observation]);
            let markout = instance_row(&audit, 70_000).unwrap()["horizonMarkouts"]["60"].clone();
            assert_eq!(markout["executablePathComparisonEligible"], false);
            if legacy_unknown {
                assert_eq!(markout["scoutPathEvidence"]["status"], "unknown");
                assert_eq!(markout["executableMaximumFavorableExcursionPercent"], Value::Null);
                assert_eq!(markout["executableMaximumAdverseExcursionPercent"], Value::Null);
            } else {
                assert_eq!(markout["executableMaximumFavorableExcursionPercent"], 1.2);
                assert_eq!(markout["executableMaximumAdverseExcursionPercent"], -0.8);
            }
        }
    }

    #[test]
    fn reports_expire_unresolved_instances_after_seven_days() {
        let row = instance_row(&audit(), 8 * 86_400_000).unwrap();
        assert_eq!(row["status"], "Outcome unavailable");
    }

    #[test]
    fn sorts_before_pagination_using_requested_backend_field_and_direction() {
        let mut rows = vec![
            json!({"decisionId":"older","openedAt":10,"displayNetReturnPercent":2.0}),
            json!({"decisionId":"newer","openedAt":20,"displayNetReturnPercent":-1.0}),
            json!({"decisionId":"middle","openedAt":15,"displayNetReturnPercent":0.5}),
        ];
        sort_rows(&mut rows, "displayNetReturnPercent", true);
        assert_eq!(
            rows.iter()
                .map(|row| row["decisionId"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["older", "middle", "newer"]
        );
        sort_rows(&mut rows, "openedAt", false);
        assert_eq!(
            rows.iter()
                .map(|row| row["decisionId"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["older", "middle", "newer"]
        );
    }

    #[test]
    fn scout_history_can_exceed_five_thousand_rows() {
        let rows = (0..5_002)
            .map(|index| {
                let mut row = audit();
                row["decision_id"] = json!(format!("live-{index}"));
                row["strategy"] = json!("live-trade-flow");
                instance_row(&row, 2_000).unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 5_002);
        assert_eq!(count_rows(&rows, true).total, 5_002);
    }




}
