const AUTOTRADER_FUNNEL_MINUTE_MS: i64 = 60_000;
const AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS: i64 = 7 * 86_400_000;
const AUTOTRADER_FUNNEL_DETAIL_ID_MAX_BYTES: usize = 512;
const AUTOTRADER_FUNNEL_RECENT_INDEX_BYTES_LIMIT: u64 = 32 * 1024 * 1024;
const AUTOTRADER_FUNNEL_STAGE_MAX_BYTES: usize = 128;
const AUTOTRADER_FUNNEL_SYMBOL_MAX_BYTES: usize = 32;
const AUTOTRADER_FUNNEL_STRATEGY_MAX_BYTES: usize = 64;
const AUTOTRADER_FUNNEL_REASON_TEXT_MAX_CHARS: usize = 160;
const AUTOTRADER_FUNNEL_MAX_GATE_MEASUREMENTS: usize = 8;
const AUTOTRADER_FUNNEL_MAX_DETAIL_BYTES: usize = 2_048;
const AUTOTRADER_FUNNEL_GROUP_LIMIT: usize = 100;
const AUTOTRADER_FUNNEL_DETAIL_PAGE_LIMIT: usize = 64;
const AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT: i64 = 250_000;
const DECISION_AUDIT_LOSS_WATERMARK_STAGE: &str = "decision_queue_loss_watermark";
const DECISION_AUDIT_LOSS_WATERMARK_STALE_AFTER_MS: u64 = 900_000;

const AUTOTRADER_FUNNEL_STAGE_DEFINITIONS: [(&str, &str, &str, &str, bool); 10] = [
    (
        "decision",
        "autotrader_audit_decision_events",
        "decision",
        "Persisted AutoTrader decision audit events; not a distinct candidate denominator.",
        true,
    ),
    (
        "strategy_evaluation",
        "autotrader_audit_strategy_evaluation_events",
        "strategy:evaluation",
        "Persisted AutoTrader strategy evaluation events; separate from directional decisions and strategy rejections. Direct Insights daily rows have no versioned source opportunity identity.",
        true,
    ),
    (
        "strategy_rejection",
        "autotrader_audit_strategy_rejection_events",
        "strategy_rejection",
        "Persisted AutoTrader strategy rejection audit events; queue eviction may make upstream capture incomplete.",
        true,
    ),
    (
        "entry",
        "autotrader_audit_entry_events",
        "entry",
        "Persisted AutoTrader entry audit events; submission is not an exchange fill.",
        true,
    ),
    (
        "entry_fill",
        "autotrader_audit_entry_fill_events",
        "entry_fill",
        "Persisted AutoTrader entry fill audit updates; updates may describe the same order.",
        true,
    ),
    (
        "entry_status",
        "autotrader_audit_entry_status_events",
        "entry_status",
        "Persisted AutoTrader entry status updates; updates may describe the same order.",
        true,
    ),
    (
        "exit",
        "autotrader_audit_exit_events",
        "exit*",
        "Persisted AutoTrader exit audit events; dynamic exit stage suffixes are grouped here.",
        true,
    ),
    (
        "dated_carry_entry",
        "autotrader_audit_dated_carry_entry_events",
        "dated_carry_entry|dated_carry_signal_entry",
        "Persisted dated-carry entry audit events; dated_carry_signal_entry is a canonical alias of dated_carry_entry.",
        true,
    ),
    (
        "dated_carry_exit",
        "autotrader_audit_dated_carry_exit_events",
        "dated_carry_exit|dated_carry_signal_settlement",
        "Persisted dated-carry exit audit events; dated_carry_signal_settlement is a canonical alias of dated_carry_exit.",
        true,
    ),
    (
        "other",
        "autotrader_audit_other_stage_events",
        "unrecognized stage",
        "Persisted AutoTrader audit events with an unrecognized source stage.",
        true,
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct AutoTraderFunnelDimensions {
    minute_start_ms: i64,
    stage_family: &'static str,
    symbol: String,
    symbol_available: bool,
    strategy: String,
    strategy_available: bool,
    reason_code: &'static str,
}

#[derive(Clone, Debug)]
struct AutoTraderFunnelEvent {
    decision_id: String,
    source_stage: String,
    timestamp_ms: i64,
    dimensions: AutoTraderFunnelDimensions,
    opportunity_id: Option<String>,
    opportunity_identity_version: Option<u16>,
    detail_json: Option<String>,
    detail_truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AutoTraderFunnelGateMeasurement {
    gate_id: String,
    observed: Option<f64>,
    operator: Option<String>,
    required: Option<f64>,
    unit: Option<String>,
    status: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AutoTraderFunnelDetailPayload {
    status: Option<String>,
    reason: Option<String>,
    gates: Vec<AutoTraderFunnelGateMeasurement>,
}

fn autotrader_funnel_minute(timestamp_ms: i64) -> i64 {
    timestamp_ms.div_euclid(AUTOTRADER_FUNNEL_MINUTE_MS) * AUTOTRADER_FUNNEL_MINUTE_MS
}

fn autotrader_funnel_ceiling_minute(timestamp_ms: i64) -> i64 {
    let minute_start = autotrader_funnel_minute(timestamp_ms);
    if minute_start == timestamp_ms {
        timestamp_ms
    } else {
        minute_start.saturating_add(AUTOTRADER_FUNNEL_MINUTE_MS)
    }
}

fn autotrader_funnel_stage_family(stage: &str) -> &'static str {
    match stage {
        "decision" => "decision",
        "strategy:evaluation" => "strategy_evaluation",
        "strategy_rejection" => "strategy_rejection",
        "entry" => "entry",
        "entry_fill" => "entry_fill",
        "entry_status" => "entry_status",
        "dated_carry_entry" | "dated_carry_signal_entry" => "dated_carry_entry",
        "dated_carry_exit" | "dated_carry_signal_settlement" => "dated_carry_exit",
        value if value.starts_with("exit") => "exit",
        _ => "other",
    }
}

fn autotrader_funnel_opportunity_identity(
    payload: &serde_json::Value,
    stage_family: &str,
    symbol: &str,
    symbol_available: bool,
    strategy: &str,
    strategy_available: bool,
) -> Option<(String, u16)> {
    if stage_family == "strategy_evaluation"
        || !symbol_available
        || !strategy_available
        || autotrader_funnel_identity_dimension_is_unavailable(symbol)
        || autotrader_funnel_identity_dimension_is_unavailable(strategy)
    {
        return None;
    }
    let decision = payload.get("strategy_decision")?;
    let version = decision
        .get("live_worker_event_identity_version")?
        .as_u64()?
        .try_into()
        .ok()?;
    if version != 1_u16 {
        return None;
    }
    let event_id = decision.get("live_worker_event_id")?.as_str()?;
    if event_id.is_empty()
        || event_id.len() > AUTOTRADER_FUNNEL_DETAIL_ID_MAX_BYTES
        || event_id.chars().any(char::is_control)
        || !event_id
            .strip_prefix("strategy-insight:v1:")
            .is_some_and(|source_event_id| !source_event_id.is_empty())
    {
        return None;
    }
    Some((event_id.to_owned(), version))
}

fn autotrader_funnel_identity_dimension_is_unavailable(value: &str) -> bool {
    ["unknown", "unattributed", "unavailable"]
        .iter()
        .any(|sentinel| value.eq_ignore_ascii_case(sentinel))
}

fn autotrader_funnel_known_reason_code(value: &str) -> Option<&'static str> {
    Some(match value {
        "btc_trend_gate" => "btc_trend_gate",
        "strategy_entry_gate" => "strategy_entry_gate",
        "execution_cost_vs_edge" => "execution_cost_vs_edge",
        "walk_forward_evidence" => "walk_forward_evidence",
        "order_book_unavailable" => "order_book_unavailable",
        "deep_book_liquidity" => "deep_book_liquidity",
        "learned_strategy_pause" => "learned_strategy_pause",
        "notional_budget" => "notional_budget",
        "position_or_order_limit" => "position_or_order_limit",
        "protective_risk_limit" => "protective_risk_limit",
        "execution_or_risk_gate" => "execution_or_risk_gate",
        "daily_strategy_execution" => "daily_strategy_execution",
        "async_order_submission" => "async_order_submission",
        "daily_realized_loss_limit" => "daily_realized_loss_limit",
        "insights_strategy_feed" => "insights_strategy_feed",
        "daily_strategy_entry_gates" => "daily_strategy_entry_gates",
        "portfolio_rebalance_threshold" => "portfolio_rebalance_threshold",
        "strength_floor" => "strength_floor",
        "range_probability_floor" => "range_probability_floor",
        "range_edge_location" => "range_edge_location",
        "momentum_floor" => "momentum_floor",
        "trade_flow_imbalance_floor" => "trade_flow_imbalance_floor",
        "trade_flow_price_confirmation" => "trade_flow_price_confirmation",
        "order_book_imbalance_floor" => "order_book_imbalance_floor",
        "opposing_absorption_pressure_floor" => "opposing_absorption_pressure_floor",
        "vwap_dislocation_floor" => "vwap_dislocation_floor",
        "own_primary_sma" => "own_primary_sma",
        "own_secondary_sma" => "own_secondary_sma",
        "raw_score_floor" => "raw_score_floor",
        "exploration_context" => "exploration_context",
        "multiple_gates" => "multiple_gates",
        "none" => "none",
        "unknown" => "unknown",
        "other" => "other",
        _ => return None,
    })
}

fn autotrader_funnel_gate_id(payload: &serde_json::Value) -> Option<&'static str> {
    let entry_gate = &payload["entry_gate"];
    let candidates = [
        payload["execution_gate"]["gate_id"].as_str(),
        entry_gate["gate_id"].as_str(),
        entry_gate["primary_gate_id"].as_str(),
        payload["gate_path"][1]["gate_id"].as_str(),
        payload["gate_path"][0]["gate_id"].as_str(),
    ];
    for candidate in candidates.into_iter().flatten() {
        if let Some(code) = autotrader_funnel_known_reason_code(candidate) {
            return Some(code);
        }
    }
    let typed_failures = entry_gate["measurements"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|measurement| {
            let gate_id = measurement["gateId"]
                .as_str()
                .and_then(autotrader_funnel_known_reason_code)?;
            let (operator, unit) = autotrader_funnel_typed_gate_contract(gate_id)?;
            let observed = measurement["observed"]
                .as_f64()
                .filter(|value| value.is_finite())?;
            let required = measurement["required"]
                .as_f64()
                .filter(|value| value.is_finite())?;
            (measurement["status"].as_str() == Some("failed")
                && measurement["operator"].as_str() == Some(operator)
                && autotrader_funnel_unit_matches(measurement.get("unit"), unit)
                && observed.is_finite()
                && required.is_finite())
            .then_some(gate_id)
        })
        .collect::<std::collections::BTreeSet<_>>();
    match typed_failures.len() {
        1 => return typed_failures.iter().next().copied(),
        n if n > 1 => return Some("multiple_gates"),
        _ => {}
    }
    let strategy_decision = entry_gate
        .get("strategy_decision")
        .filter(|value| value.is_object())
        .unwrap_or(&payload["strategy_decision"]);
    if strategy_decision["btc_gate_required"].as_bool() == Some(true) {
        return Some("btc_trend_gate");
    }
    if strategy_decision["primary_passed"].as_bool() == Some(false) {
        return Some("strategy_entry_gate");
    }
    let checks = &entry_gate["checks"];
    let failed = [
        (
            checks["strength_pass"].as_bool() == Some(false),
            "strength_floor",
        ),
        (
            checks["exploration_score_pass"].as_bool() == Some(false),
            "raw_score_floor",
        ),
        (
            checks["exploration_context_pass"].as_bool() == Some(false),
            "exploration_context",
        ),
    ]
    .into_iter()
    .filter_map(|(failed, code)| failed.then_some(code))
    .collect::<Vec<_>>();
    match failed.as_slice() {
        [code] => autotrader_funnel_known_reason_code(code),
        [] => None,
        _ => Some("multiple_gates"),
    }
}

fn autotrader_funnel_typed_gate_contract(
    gate_id: &str,
) -> Option<(&'static str, Option<&'static str>)> {
    Some(match gate_id {
        "momentum_floor" | "trade_flow_price_confirmation" => (">", Some("percent")),
        "trade_flow_imbalance_floor"
        | "order_book_imbalance_floor"
        | "opposing_absorption_pressure_floor" => (">=", Some("ratio")),
        "vwap_dislocation_floor" => (">=", Some("bps")),
        "own_primary_sma" | "own_secondary_sma" => (">", None),
        _ => return None,
    })
}

fn autotrader_funnel_unit_matches(
    unit_value: Option<&serde_json::Value>,
    expected_unit: Option<&str>,
) -> bool {
    match expected_unit {
        Some(expected) => unit_value.and_then(serde_json::Value::as_str) == Some(expected),
        None => unit_value.is_some_and(serde_json::Value::is_null),
    }
}

fn autotrader_funnel_reason_code(payload: &serde_json::Value) -> &'static str {
    if let Some(code) = autotrader_funnel_gate_id(payload) {
        return code;
    }
    if payload["reason"]
        .as_str()
        .is_some_and(|reason| !reason.trim().is_empty())
        || payload["execution_gate"]["reason"]
            .as_str()
            .is_some_and(|reason| !reason.trim().is_empty())
    {
        "other"
    } else if matches!(
        payload["status"].as_str(),
        Some("rejected" | "blocked" | "failed")
    ) {
        "unknown"
    } else {
        "none"
    }
}

fn bounded_funnel_identifier(value: Option<&str>, max_bytes: usize) -> (String, bool, bool) {
    let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
        return (String::new(), false, false);
    };
    if value.len() > max_bytes || value.chars().any(char::is_control) {
        return (String::new(), false, true);
    }
    (value.to_owned(), true, false)
}

fn autotrader_funnel_gate_measurements(
    payload: &serde_json::Value,
) -> (Vec<AutoTraderFunnelGateMeasurement>, bool) {
    let entry_gate = &payload["entry_gate"];
    let observed = &entry_gate["observed"];
    let thresholds = &entry_gate["thresholds"];
    let checks = &entry_gate["checks"];
    let mut measurements = Vec::new();
    if let Some(source_measurements) = entry_gate["measurements"].as_array() {
        for source in source_measurements {
            let Some(gate_id) = source["gateId"]
                .as_str()
                .and_then(autotrader_funnel_known_reason_code)
            else {
                continue;
            };
            let typed_contract = autotrader_funnel_typed_gate_contract(gate_id);
            if !matches!(
                gate_id,
                "strength_floor" | "range_probability_floor" | "range_edge_location"
            ) && typed_contract.is_none()
            {
                continue;
            }
            let operator = source["operator"].as_str();
            let required = source["required"]
                .as_f64()
                .filter(|value| value.is_finite());
            if typed_contract.is_none() && (operator.is_none() || required.is_none()) {
                continue;
            }
            let observed = source["observed"]
                .as_f64()
                .filter(|value| value.is_finite());
            let status = source["status"]
                .as_str()
                .filter(|status| matches!(*status, "passed" | "failed" | "unavailable"));
            let unit = source["unit"].as_str();
            let valid_typed_contract =
                typed_contract.is_none_or(|(expected_operator, expected_unit)| {
                    operator == Some(expected_operator)
                        && autotrader_funnel_unit_matches(source.get("unit"), expected_unit)
                });
            let status = if typed_contract.is_some()
                && (!valid_typed_contract
                    || observed.is_none()
                    || required.is_none()
                    || status.is_none())
            {
                Some("unavailable")
            } else {
                status
            };
            measurements.push(AutoTraderFunnelGateMeasurement {
                gate_id: gate_id.to_owned(),
                observed,
                operator: operator.map(str::to_owned),
                required,
                unit: unit.map(str::to_owned),
                status: status.map(str::to_owned),
            });
        }
    }
    for (gate_id, observed_key, required_key, check_key) in [
        (
            "strength_floor",
            "strength",
            "strength_floor",
            "strength_pass",
        ),
        (
            "raw_score_floor",
            "absolute_score",
            "exploration_score_absolute_floor",
            "exploration_score_pass",
        ),
    ] {
        let observed_value = observed[observed_key].as_f64().filter(|v| v.is_finite());
        let required_value = thresholds[required_key].as_f64().filter(|v| v.is_finite());
        if observed_value.is_some() && required_value.is_some() {
            measurements.push(AutoTraderFunnelGateMeasurement {
                gate_id: gate_id.to_owned(),
                observed: observed_value,
                operator: Some(">=".into()),
                required: required_value,
                unit: None,
                status: checks[check_key]
                    .as_bool()
                    .map(|passed| if passed { "passed" } else { "failed" }.to_owned()),
            });
        }
    }

    let strategy_decision = entry_gate
        .get("strategy_decision")
        .filter(|value| value.is_object())
        .unwrap_or(&payload["strategy_decision"]);
    if strategy_decision["btc_gate_required"].as_bool() == Some(true) {
        let observed_value = strategy_decision["btc_close"]
            .as_f64()
            .filter(|value| value.is_finite());
        let required_value = strategy_decision["btc_sma"]
            .as_f64()
            .filter(|value| value.is_finite());
        if observed_value.is_some() && required_value.is_some() {
            measurements.push(AutoTraderFunnelGateMeasurement {
                gate_id: "btc_trend_gate".into(),
                observed: observed_value,
                operator: Some(">".into()),
                required: required_value,
                unit: Some("USD".into()),
                status: strategy_decision["btc_gate_passed"]
                    .as_bool()
                    .map(|passed| if passed { "passed" } else { "failed" }.to_owned()),
            });
        }
    }
    let primary_observed = strategy_decision["primary_metric_value"]
        .as_f64()
        .filter(|value| value.is_finite());
    let primary_required = strategy_decision["primary_level"]
        .as_f64()
        .filter(|value| value.is_finite());
    if primary_observed.is_some() && primary_required.is_some() {
        measurements.push(AutoTraderFunnelGateMeasurement {
            gate_id: "strategy_entry_gate".into(),
            observed: primary_observed,
            operator: None,
            required: primary_required,
            unit: None,
            status: strategy_decision["primary_passed"]
                .as_bool()
                .map(|passed| if passed { "passed" } else { "failed" }.to_owned()),
        });
    }

    let truncated = measurements.len() > AUTOTRADER_FUNNEL_MAX_GATE_MEASUREMENTS;
    measurements.truncate(AUTOTRADER_FUNNEL_MAX_GATE_MEASUREMENTS);
    (measurements, truncated)
}

fn autotrader_funnel_detail_json(payload: &serde_json::Value) -> (String, bool) {
    let (gates, mut truncated) = autotrader_funnel_gate_measurements(payload);
    let reason = payload["reason"]
        .as_str()
        .or_else(|| payload["execution_gate"]["reason"].as_str());
    let reason = reason.map(|value| {
        let bounded = value
            .chars()
            .take(AUTOTRADER_FUNNEL_REASON_TEXT_MAX_CHARS)
            .collect::<String>();
        if bounded.chars().count() < value.chars().count() {
            truncated = true;
        }
        bounded
    });
    let status = payload["status"]
        .as_str()
        .or_else(|| payload["execution_gate"]["status"].as_str())
        .map(|value| value.chars().take(32).collect::<String>());
    let details = AutoTraderFunnelDetailPayload {
        status,
        reason,
        gates,
    };
    let encoded = serde_json::to_string(&details).unwrap_or_else(|_| "{}".into());
    if encoded.len() <= AUTOTRADER_FUNNEL_MAX_DETAIL_BYTES {
        return (encoded, truncated);
    }

    // Measurement cardinality is already bounded; this is a defensive cap for
    // unexpectedly large upstream strings and future additive fields.
    truncated = true;
    (
        "{\"status\":null,\"reason\":null,\"gates\":[]}".into(),
        truncated,
    )
}

fn autotrader_funnel_event(
    decision_id: &str,
    source_stage: &str,
    timestamp_ms: i64,
    symbol: Option<&str>,
    payload: &serde_json::Value,
) -> AutoTraderFunnelEvent {
    let (symbol, symbol_available, symbol_oversized) =
        bounded_funnel_identifier(symbol, AUTOTRADER_FUNNEL_SYMBOL_MAX_BYTES);
    let (strategy, strategy_available, strategy_oversized) = bounded_funnel_identifier(
        payload["strategy"].as_str(),
        AUTOTRADER_FUNNEL_STRATEGY_MAX_BYTES,
    );
    let stage_family = autotrader_funnel_stage_family(source_stage);
    let opportunity_identity = autotrader_funnel_opportunity_identity(
        payload,
        stage_family,
        &symbol,
        symbol_available,
        &strategy,
        strategy_available,
    );
    let bounded_key = decision_id.len() <= AUTOTRADER_FUNNEL_DETAIL_ID_MAX_BYTES
        && !decision_id.chars().any(char::is_control);
    let bounded_stage = source_stage.len() <= AUTOTRADER_FUNNEL_STAGE_MAX_BYTES
        && !source_stage.chars().any(char::is_control);
    let (detail_json, mut detail_truncated) = autotrader_funnel_detail_json(payload);
    detail_truncated |= symbol_oversized || strategy_oversized;
    AutoTraderFunnelEvent {
        decision_id: decision_id.to_owned(),
        source_stage: source_stage.to_owned(),
        timestamp_ms,
        dimensions: AutoTraderFunnelDimensions {
            minute_start_ms: autotrader_funnel_minute(timestamp_ms),
            stage_family,
            symbol,
            symbol_available,
            strategy,
            strategy_available,
            reason_code: autotrader_funnel_reason_code(payload),
        },
        opportunity_id: opportunity_identity.as_ref().map(|(id, _)| id.clone()),
        opportunity_identity_version: opportunity_identity.map(|(_, version)| version),
        detail_json: (bounded_key && bounded_stage).then_some(detail_json),
        detail_truncated,
    }
}

fn decode_auto_trader_audit_payload(payload: &[u8]) -> Result<serde_json::Value> {
    let mut decoder = MultiGzDecoder::new(payload);
    let mut decoded = Vec::new();
    decoder.read_to_end(&mut decoded)?;
    Ok(serde_json::from_slice(&decoded)?)
}

fn unavailable_decision_audit_loss_watermark(
    status: &'static str,
    source_timestamp_ms: Option<u64>,
    as_of_ms: u64,
) -> DecisionAuditLossWatermarkSummary {
    DecisionAuditLossWatermarkSummary {
        status,
        source_timestamp_ms,
        sample_age_ms: source_timestamp_ms.map(|timestamp| as_of_ms.saturating_sub(timestamp)),
        stale_after_ms: DECISION_AUDIT_LOSS_WATERMARK_STALE_AFTER_MS,
        observed_at_ms: None,
        queue_started_at_ms: None,
        source_window_duration_ms: None,
        source_window_start_ms: None,
        source_window_coverage_start_ms: None,
        source_window_end_ms: None,
        dropped_events: None,
        coalesced_decisions: None,
        source_window_complete: None,
        retained_loss_events: None,
        retained_loss_history_capacity: None,
        retained_loss_history_truncated_through_ms: None,
        source_window_history_truncated_through_ms: None,
    }
}

fn decision_audit_loss_watermark_summary(
    connection: &Connection,
    window: &str,
    as_of_ms: u64,
) -> Result<DecisionAuditLossWatermarkSummary> {
    let source = connection
        .query_row(
            "SELECT timestamp, payload FROM auto_trader_audit
             WHERE stage = ?1 AND timestamp <= ?2
             ORDER BY timestamp DESC, decision_id DESC LIMIT 1",
            params![
                DECISION_AUDIT_LOSS_WATERMARK_STAGE,
                as_of_ms.min(i64::MAX as u64) as i64
            ],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?;
    let Some((timestamp_ms, payload)) = source else {
        return Ok(unavailable_decision_audit_loss_watermark(
            "unavailable",
            None,
            as_of_ms,
        ));
    };
    let timestamp_ms = timestamp_ms.max(0) as u64;
    let source_timestamp_ms = Some(timestamp_ms);
    let Ok(payload) = decode_auto_trader_audit_payload(&payload) else {
        return Ok(unavailable_decision_audit_loss_watermark(
            "partial",
            source_timestamp_ms,
            as_of_ms,
        ));
    };
    let watermark = &payload["decision_audit_loss_watermark"];
    let observed_at_ms = watermark["observed_at_ms"].as_u64();
    let queue_started_at_ms = watermark["queue_started_at_ms"].as_u64();
    let window_key = match window {
        "1h" => "one_hour",
        "24h" => "twenty_four_hours",
        "7d" => "seven_days",
        _ => return Err(anyhow::anyhow!("unsupported decision audit loss window")),
    };
    let source_window = &watermark[window_key];
    let source_window_duration_ms = source_window["window_ms"].as_u64();
    let from_ms = source_window["from_ms"].as_u64();
    let coverage_start_ms = source_window["coverage_start_ms"].as_u64();
    let dropped_events = source_window["dropped_events"].as_u64();
    let coalesced_decisions = source_window["coalesced_decisions"].as_u64();
    let source_window_complete = source_window["complete"].as_bool();
    let retained_loss_events = watermark["retained_loss_events"].as_u64();
    let retained_loss_history_capacity = watermark["retained_loss_history_capacity"].as_u64();
    let retained_loss_history_truncated_through_ms =
        watermark["history_truncated_through_ms"].as_u64();
    let source_window_history_truncated_through_ms =
        source_window["history_truncated_through_ms"].as_u64();
    let age_ms = as_of_ms.saturating_sub(timestamp_ms);
    let expected_window_duration_ms = match window {
        "1h" => Some(60 * 60 * 1_000),
        "24h" => Some(24 * 60 * 60 * 1_000),
        "7d" => Some(AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS as u64),
        _ => None,
    };
    let shape_complete = observed_at_ms == Some(timestamp_ms)
        && queue_started_at_ms.is_some()
        && source_window_duration_ms.is_some()
        && from_ms.is_some()
        && coverage_start_ms.is_some()
        && dropped_events.is_some()
        && coalesced_decisions.is_some()
        && source_window_complete.is_some()
        && retained_loss_events.is_some()
        && retained_loss_history_capacity.is_some()
        && watermark.get("history_truncated_through_ms").is_some()
        && (watermark["history_truncated_through_ms"].is_null()
            || retained_loss_history_truncated_through_ms.is_some())
        && source_window.get("history_truncated_through_ms").is_some()
        && (source_window["history_truncated_through_ms"].is_null()
            || source_window_history_truncated_through_ms.is_some());
    let boundaries_complete = expected_window_duration_ms == source_window_duration_ms
        && from_ms
            == observed_at_ms
                .zip(source_window_duration_ms)
                .map(|(end, duration)| end.saturating_sub(duration))
        && coverage_start_ms == from_ms
        && queue_started_at_ms
            .zip(from_ms)
            .is_some_and(|(queue_start, window_start)| queue_start <= window_start)
        && source_window_history_truncated_through_ms
            .zip(from_ms)
            .is_none_or(|(truncated_through, window_start)| truncated_through < window_start);
    let status = if age_ms > DECISION_AUDIT_LOSS_WATERMARK_STALE_AFTER_MS {
        "stale"
    } else if !shape_complete || !boundaries_complete || source_window_complete != Some(true) {
        "partial"
    } else {
        "complete"
    };
    Ok(DecisionAuditLossWatermarkSummary {
        status,
        source_timestamp_ms,
        sample_age_ms: Some(age_ms),
        stale_after_ms: DECISION_AUDIT_LOSS_WATERMARK_STALE_AFTER_MS,
        observed_at_ms,
        queue_started_at_ms,
        source_window_duration_ms,
        source_window_start_ms: from_ms,
        source_window_coverage_start_ms: coverage_start_ms,
        source_window_end_ms: observed_at_ms,
        dropped_events,
        coalesced_decisions,
        source_window_complete,
        retained_loss_events,
        retained_loss_history_capacity,
        retained_loss_history_truncated_through_ms,
        source_window_history_truncated_through_ms,
    })
}

fn adjust_auto_trader_funnel_summary(
    transaction: &rusqlite::Transaction<'_>,
    event: &AutoTraderFunnelEvent,
    detail_available: bool,
    delta: i64,
) -> Result<()> {
    let detail_truncated = detail_available && event.detail_truncated;
    let detail_available_count = if detail_available { 1_i64 } else { 0_i64 };
    let detail_unavailable_count = if detail_available { 0_i64 } else { 1_i64 };
    let detail_truncated_count = if detail_truncated { 1_i64 } else { 0_i64 };
    let opportunity_identity_available_count = i64::from(event.opportunity_id.is_some());
    if delta > 0 {
        transaction.execute(
            "INSERT INTO auto_trader_funnel_minute_summary (
               minute_start_ms, stage_family, symbol, symbol_available,
               strategy, strategy_available, reason_code, record_count,
               detail_available_count, detail_unavailable_count, detail_truncated_count,
               opportunity_identity_available_count
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9, ?10, ?11)
             ON CONFLICT(minute_start_ms, stage_family, symbol_available, symbol,
                         strategy_available, strategy, reason_code)
             DO UPDATE SET record_count = record_count + 1,
               detail_available_count = detail_available_count + excluded.detail_available_count,
               detail_unavailable_count = detail_unavailable_count + excluded.detail_unavailable_count,
               detail_truncated_count = detail_truncated_count + excluded.detail_truncated_count,
               opportunity_identity_available_count = opportunity_identity_available_count
                   + excluded.opportunity_identity_available_count",
            params![
                event.dimensions.minute_start_ms,
                event.dimensions.stage_family,
                event.dimensions.symbol,
                event.dimensions.symbol_available,
                event.dimensions.strategy,
                event.dimensions.strategy_available,
                event.dimensions.reason_code,
                detail_available_count,
                detail_unavailable_count,
                detail_truncated_count,
                opportunity_identity_available_count,
            ],
        )?;
        adjust_auto_trader_funnel_opportunity_membership(transaction, event, 1)?;
        return Ok(());
    }

    transaction.execute(
        "UPDATE auto_trader_funnel_minute_summary
         SET record_count = MAX(0, record_count - 1),
             detail_available_count = MAX(0, detail_available_count - ?8),
             detail_unavailable_count = MAX(0, detail_unavailable_count - ?9),
             detail_truncated_count = MAX(0, detail_truncated_count - ?10),
             opportunity_identity_available_count = MAX(
                 0,
                 opportunity_identity_available_count - ?11
             )
         WHERE minute_start_ms = ?1 AND stage_family = ?2 AND symbol = ?3
           AND symbol_available = ?4 AND strategy = ?5 AND strategy_available = ?6
           AND reason_code = ?7",
        params![
            event.dimensions.minute_start_ms,
            event.dimensions.stage_family,
            event.dimensions.symbol,
            event.dimensions.symbol_available,
            event.dimensions.strategy,
            event.dimensions.strategy_available,
            event.dimensions.reason_code,
            detail_available_count,
            detail_unavailable_count,
            detail_truncated_count,
            opportunity_identity_available_count,
        ],
    )?;
    adjust_auto_trader_funnel_opportunity_membership(transaction, event, -1)?;
    transaction.execute(
        "DELETE FROM auto_trader_funnel_minute_summary
         WHERE minute_start_ms = ?1 AND stage_family = ?2 AND symbol = ?3
           AND symbol_available = ?4 AND strategy = ?5 AND strategy_available = ?6
           AND reason_code = ?7 AND record_count = 0",
        params![
            event.dimensions.minute_start_ms,
            event.dimensions.stage_family,
            event.dimensions.symbol,
            event.dimensions.symbol_available,
            event.dimensions.strategy,
            event.dimensions.strategy_available,
            event.dimensions.reason_code,
        ],
    )?;
    Ok(())
}

fn adjust_auto_trader_funnel_opportunity_membership(
    transaction: &rusqlite::Transaction<'_>,
    event: &AutoTraderFunnelEvent,
    delta: i64,
) -> Result<()> {
    let (Some(opportunity_id), Some(identity_version)) = (
        event.opportunity_id.as_deref(),
        event.opportunity_identity_version,
    ) else {
        return Ok(());
    };
    if delta > 0 {
        transaction.execute(
            "INSERT INTO auto_trader_funnel_opportunity_minute (
               minute_start_ms, stage_family, symbol, symbol_available,
               strategy, strategy_available, reason_code, opportunity_id,
               opportunity_identity_version, source_event_count
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1)
             ON CONFLICT(minute_start_ms, stage_family, symbol_available, symbol,
                         strategy_available, strategy, reason_code, opportunity_id,
                         opportunity_identity_version)
             DO UPDATE SET source_event_count = source_event_count + 1",
            params![
                event.dimensions.minute_start_ms,
                event.dimensions.stage_family,
                event.dimensions.symbol,
                event.dimensions.symbol_available,
                event.dimensions.strategy,
                event.dimensions.strategy_available,
                event.dimensions.reason_code,
                opportunity_id,
                identity_version,
            ],
        )?;
        return Ok(());
    }

    transaction.execute(
        "UPDATE auto_trader_funnel_opportunity_minute
         SET source_event_count = MAX(0, source_event_count - 1)
         WHERE minute_start_ms = ?1 AND stage_family = ?2 AND symbol = ?3
           AND symbol_available = ?4 AND strategy = ?5 AND strategy_available = ?6
           AND reason_code = ?7 AND opportunity_id = ?8
           AND opportunity_identity_version = ?9",
        params![
            event.dimensions.minute_start_ms,
            event.dimensions.stage_family,
            event.dimensions.symbol,
            event.dimensions.symbol_available,
            event.dimensions.strategy,
            event.dimensions.strategy_available,
            event.dimensions.reason_code,
            opportunity_id,
            identity_version,
        ],
    )?;
    transaction.execute(
        "DELETE FROM auto_trader_funnel_opportunity_minute
         WHERE minute_start_ms = ?1 AND stage_family = ?2 AND symbol = ?3
           AND symbol_available = ?4 AND strategy = ?5 AND strategy_available = ?6
           AND reason_code = ?7 AND opportunity_id = ?8
           AND opportunity_identity_version = ?9 AND source_event_count = 0",
        params![
            event.dimensions.minute_start_ms,
            event.dimensions.stage_family,
            event.dimensions.symbol,
            event.dimensions.symbol_available,
            event.dimensions.strategy,
            event.dimensions.strategy_available,
            event.dimensions.reason_code,
            opportunity_id,
            identity_version,
        ],
    )?;
    Ok(())
}

fn persist_auto_trader_funnel_event(
    transaction: &rusqlite::Transaction<'_>,
    event: &AutoTraderFunnelEvent,
) -> Result<()> {
    // This telemetry is stored in the raw audit table, but has its own projection.
    // It must never enter opportunity, stage, reason, or `other` funnel populations.
    if event.source_stage == DECISION_AUDIT_LOSS_WATERMARK_STAGE {
        return Ok(());
    }
    let current_as_of_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    let retained_from_ms = autotrader_funnel_minute(current_as_of_ms)
        .saturating_sub(AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS);
    let opportunity_complete_from_ms: i64 = transaction.query_row(
        "SELECT complete_from_ms FROM auto_trader_funnel_opportunity_metadata WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let mut event = event.clone();
    if event.timestamp_ms < opportunity_complete_from_ms {
        event.opportunity_id = None;
        event.opportunity_identity_version = None;
    }
    let previous = transaction
        .query_row(
            "SELECT timestamp, symbol, payload FROM auto_trader_audit
             WHERE decision_id = ?1 AND stage = ?2",
            params![event.decision_id, event.source_stage],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            },
        )
        .optional()?;

    if let Some((previous_timestamp, previous_symbol, previous_payload)) = previous {
        let previous_json = decode_auto_trader_audit_payload(&previous_payload)?;
        let mut previous_event = autotrader_funnel_event(
            &event.decision_id,
            &event.source_stage,
            previous_timestamp,
            previous_symbol.as_deref(),
            &previous_json,
        );
        if previous_timestamp < opportunity_complete_from_ms {
            previous_event.opportunity_id = None;
            previous_event.opportunity_identity_version = None;
        }
        if previous_timestamp >= retained_from_ms {
            let (detail_available, detail_truncated) = transaction
                .query_row(
                    "SELECT 1, detail_truncated FROM auto_trader_funnel_event_detail
                     WHERE decision_id = ?1 AND source_stage = ?2",
                    params![event.decision_id, event.source_stage],
                    |row| Ok((true, row.get::<_, bool>(1)?)),
                )
                .optional()?
                .unwrap_or((false, false));
            let mut previous_event = previous_event;
            previous_event.detail_truncated = detail_truncated;
            adjust_auto_trader_funnel_summary(transaction, &previous_event, detail_available, -1)?;
        }
    } else if let Some((
        previous_timestamp,
        minute_start_ms,
        stage_family,
        symbol,
        symbol_available,
        strategy,
        strategy_available,
        reason_code,
        detail_truncated,
        opportunity_id,
        opportunity_identity_version,
    )) = transaction
        .query_row(
            "SELECT timestamp_ms, minute_start_ms, stage_family, symbol,
                    symbol_available, strategy, strategy_available, reason_code,
                    detail_truncated, opportunity_id, opportunity_identity_version
             FROM auto_trader_funnel_event_detail
             WHERE decision_id = ?1 AND source_stage = ?2",
            params![event.decision_id, event.source_stage],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, bool>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, bool>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<u16>>(10)?,
                ))
            },
        )
        .optional()?
    {
        if previous_timestamp >= retained_from_ms {
            let (opportunity_id, opportunity_identity_version) =
                if previous_timestamp < opportunity_complete_from_ms {
                    (None, None)
                } else {
                    (opportunity_id, opportunity_identity_version)
                };
            let previous_event = AutoTraderFunnelEvent {
                decision_id: event.decision_id.clone(),
                source_stage: event.source_stage.clone(),
                timestamp_ms: previous_timestamp,
                dimensions: AutoTraderFunnelDimensions {
                    minute_start_ms,
                    stage_family: match stage_family.as_str() {
                        "decision" => "decision",
                        "strategy_rejection" => "strategy_rejection",
                        "entry" => "entry",
                        "entry_fill" => "entry_fill",
                        "entry_status" => "entry_status",
                        "exit" => "exit",
                        "dated_carry_entry" => "dated_carry_entry",
                        "dated_carry_exit" => "dated_carry_exit",
                        _ => "other",
                    },
                    symbol,
                    symbol_available,
                    strategy,
                    strategy_available,
                    reason_code: autotrader_funnel_known_reason_code(&reason_code)
                        .unwrap_or("other"),
                },
                opportunity_id,
                opportunity_identity_version,
                detail_json: None,
                detail_truncated,
            };
            adjust_auto_trader_funnel_summary(transaction, &previous_event, true, -1)?;
        }
    }
    transaction.execute(
        "DELETE FROM auto_trader_funnel_event_detail WHERE decision_id = ?1 AND source_stage = ?2",
        params![event.decision_id, event.source_stage],
    )?;

    if event.timestamp_ms < retained_from_ms {
        return Ok(());
    }

    let detail_available = if let Some(detail_json) = &event.detail_json {
        transaction.execute(
            "INSERT INTO auto_trader_funnel_event_detail (
               decision_id, source_stage, timestamp_ms, minute_start_ms, stage_family,
               symbol, symbol_available, strategy, strategy_available, reason_code,
               detail_json, detail_truncated, opportunity_id, opportunity_identity_version
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                event.decision_id,
                event.source_stage,
                event.timestamp_ms,
                event.dimensions.minute_start_ms,
                event.dimensions.stage_family,
                event.dimensions.symbol,
                event.dimensions.symbol_available,
                event.dimensions.strategy,
                event.dimensions.strategy_available,
                event.dimensions.reason_code,
                detail_json,
                event.detail_truncated,
                event.opportunity_id,
                event.opportunity_identity_version,
            ],
        )?;
        true
    } else {
        false
    };
    adjust_auto_trader_funnel_summary(transaction, &event, detail_available, 1)
}

fn prune_auto_trader_funnel_storage(
    transaction: &rusqlite::Transaction<'_>,
    as_of_ms: i64,
) -> Result<()> {
    let retained_from_ms =
        autotrader_funnel_minute(as_of_ms).saturating_sub(AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS);
    transaction.execute(
        "DELETE FROM auto_trader_funnel_event_detail WHERE timestamp_ms < ?1",
        [retained_from_ms],
    )?;
    transaction.execute(
        "DELETE FROM auto_trader_funnel_minute_summary WHERE minute_start_ms < ?1",
        [retained_from_ms],
    )?;
    transaction.execute(
        "DELETE FROM auto_trader_funnel_opportunity_minute WHERE minute_start_ms < ?1",
        [retained_from_ms],
    )?;
    Ok(())
}

fn auto_trader_funnel_stage_definitions() -> Vec<AutoTraderFunnelStageDefinition> {
    AUTOTRADER_FUNNEL_STAGE_DEFINITIONS
        .iter()
        .map(
            |(stage_family, population, source_stage_pattern, definition, supported)| {
                AutoTraderFunnelStageDefinition {
                    stage_family: *stage_family,
                    population: *population,
                    source_stage_pattern: *source_stage_pattern,
                    supported: *supported,
                    definition: *definition,
                }
            },
        )
        .collect()
}

fn auto_trader_funnel_capture_status(
    window_start_ms: i64,
    window_end_ms: i64,
    complete_from_ms: i64,
    retained_from_ms: i64,
) -> &'static str {
    if window_end_ms <= complete_from_ms {
        "unavailable"
    } else if window_start_ms >= complete_from_ms && window_start_ms >= retained_from_ms {
        "stored_source_records_complete"
    } else {
        "partial"
    }
}

type AutoTraderFunnelGroupKey = (
    String,
    Option<(bool, String)>,
    Option<(bool, String)>,
    Option<String>,
);

#[derive(Default)]
struct AutoTraderFunnelGroupAggregate {
    count: u64,
    identified_event_count: u64,
    known_distinct_opportunity_count: Option<u64>,
}

fn auto_trader_funnel_grouping_keys(
    stage_family: &str,
    symbol: &str,
    symbol_available: bool,
    strategy: &str,
    strategy_available: bool,
    reason_code: &str,
) -> [(&'static str, AutoTraderFunnelGroupKey); 5] {
    let symbol_dimension = Some((symbol_available, symbol.to_owned()));
    let strategy_dimension = Some((strategy_available, strategy.to_owned()));
    [
        ("stage", (stage_family.to_owned(), None, None, None)),
        (
            "symbol",
            (
                stage_family.to_owned(),
                symbol_dimension.clone(),
                None,
                None,
            ),
        ),
        (
            "strategy",
            (
                stage_family.to_owned(),
                None,
                strategy_dimension.clone(),
                None,
            ),
        ),
        (
            "symbol_strategy",
            (
                stage_family.to_owned(),
                symbol_dimension,
                strategy_dimension,
                None,
            ),
        ),
        (
            "reason",
            (
                stage_family.to_owned(),
                None,
                None,
                Some(reason_code.to_owned()),
            ),
        ),
    ]
}

type AutoTraderFunnelGrouped =
    BTreeMap<&'static str, BTreeMap<AutoTraderFunnelGroupKey, AutoTraderFunnelGroupAggregate>>;

fn auto_trader_funnel_empty_grouped() -> AutoTraderFunnelGrouped {
    ["stage", "symbol", "strategy", "symbol_strategy", "reason"]
        .into_iter()
        .map(|dimension| (dimension, BTreeMap::new()))
        .collect()
}

fn auto_trader_funnel_window_summary_groups(
    connection: &Connection,
    window_starts_ms: &[i64],
    window_end_ms: i64,
) -> Result<Vec<AutoTraderFunnelGrouped>> {
    let mut grouped = window_starts_ms
        .iter()
        .map(|_| auto_trader_funnel_empty_grouped())
        .collect::<Vec<_>>();
    let Some(earliest_window_start_ms) = window_starts_ms.iter().copied().min() else {
        return Ok(grouped);
    };
    let mut statement = connection.prepare(
        "SELECT minute_start_ms, stage_family, symbol, symbol_available, strategy,
                strategy_available, reason_code, record_count,
                opportunity_identity_available_count
         FROM auto_trader_funnel_minute_summary
         WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2",
    )?;
    let rows = statement.query_map(params![earliest_window_start_ms, window_end_ms], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, bool>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, bool>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, i64>(7)?.max(0) as u64,
            row.get::<_, i64>(8)?.max(0) as u64,
        ))
    })?;
    for row in rows {
        let (
            minute_start_ms,
            stage,
            symbol,
            symbol_available,
            strategy,
            strategy_available,
            reason,
            count,
            identified,
        ) = row?;
        for (index, window_start_ms) in window_starts_ms.iter().enumerate() {
            if minute_start_ms < *window_start_ms {
                continue;
            }
            for (dimension, key) in auto_trader_funnel_grouping_keys(
                &stage,
                &symbol,
                symbol_available,
                &strategy,
                strategy_available,
                &reason,
            ) {
                let aggregate = grouped[index]
                    .get_mut(dimension)
                    .expect("known funnel grouping")
                    .entry(key)
                    .or_default();
                aggregate.count += count;
                aggregate.identified_event_count += identified;
            }
        }
    }
    Ok(grouped)
}

fn auto_trader_funnel_materialize_recent_opportunities(
    connection: &Connection,
    window_start_ms: i64,
    window_end_ms: i64,
) -> Result<()> {
    // All requested windows share an end time and are nested. Keeping the newest
    // cap + 1 weekly rows is enough to decide each window's cap and to count
    // every identity exactly whenever that window has at most the cap rows.
    // Older rows can only belong to a larger window; any window that exceeds
    // the cap remains fail-closed and does not publish a partial distinct count.
    connection.execute_batch(
        "DROP TABLE IF EXISTS temp.auto_trader_funnel_recent_opportunity;
         CREATE TEMP TABLE auto_trader_funnel_recent_opportunity (
             minute_start_ms INTEGER NOT NULL,
             stage_family TEXT NOT NULL,
             symbol TEXT NOT NULL,
             symbol_available INTEGER NOT NULL,
             strategy TEXT NOT NULL,
             strategy_available INTEGER NOT NULL,
             reason_code TEXT NOT NULL,
             opportunity_id TEXT NOT NULL
         );",
    )?;
    connection.execute(
        "INSERT INTO temp.auto_trader_funnel_recent_opportunity
         SELECT minute_start_ms, stage_family, symbol, symbol_available, strategy,
                strategy_available, reason_code, opportunity_id
         FROM auto_trader_funnel_opportunity_minute
         WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2
         ORDER BY minute_start_ms DESC
         LIMIT ?3",
        params![
            window_start_ms,
            window_end_ms,
            AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT + 1
        ],
    )?;
    let estimated_index_bytes = connection.query_row(
        "SELECT COALESCE(SUM(
             2 * (
                 length(CAST(stage_family AS BLOB))
                 + length(CAST(symbol AS BLOB)) + 1
                 + length(CAST(strategy AS BLOB)) + 1
                 + length(CAST(opportunity_id AS BLOB)) + 40
             )
             + length(CAST(reason_code AS BLOB)) + 40
         ), 0)
         FROM temp.auto_trader_funnel_recent_opportunity",
        [],
        |row| row.get::<_, i64>(0),
    )?;
    if auto_trader_funnel_recent_indexes_fit_budget(estimated_index_bytes.max(0) as u64) {
        connection.execute_batch(
            "CREATE INDEX temp.auto_trader_funnel_recent_stage_identity
                 ON auto_trader_funnel_recent_opportunity (
                     stage_family, symbol, symbol_available, strategy,
                     strategy_available, opportunity_id, minute_start_ms
                 );
             CREATE INDEX temp.auto_trader_funnel_recent_reason_identity
                 ON auto_trader_funnel_recent_opportunity (
                     stage_family, symbol, symbol_available, strategy,
                     strategy_available, reason_code, opportunity_id, minute_start_ms
                 );",
        )?;
    }
    Ok(())
}

fn auto_trader_funnel_recent_indexes_fit_budget(estimated_index_bytes: u64) -> bool {
    estimated_index_bytes <= AUTOTRADER_FUNNEL_RECENT_INDEX_BYTES_LIMIT
}

fn auto_trader_funnel_recent_window_cap_statuses(
    connection: &Connection,
    window_starts_ms: [i64; 3],
) -> Result<[bool; 3]> {
    let (one_hour_rows, one_day_rows, seven_day_rows): (Option<i64>, Option<i64>, Option<i64>) =
        connection.query_row(
            "SELECT
               SUM(CASE WHEN minute_start_ms >= ?1 THEN 1 ELSE 0 END),
               SUM(CASE WHEN minute_start_ms >= ?2 THEN 1 ELSE 0 END),
               COUNT(*)
             FROM temp.auto_trader_funnel_recent_opportunity",
            params![window_starts_ms[0], window_starts_ms[1]],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    Ok([
        one_hour_rows.unwrap_or_default() > AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT,
        one_day_rows.unwrap_or_default() > AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT,
        seven_day_rows.unwrap_or_default() > AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT,
    ])
}

fn auto_trader_funnel_window_opportunity_counts(
    connection: &Connection,
    window_start_ms: i64,
    window_end_ms: i64,
    grouped: &mut AutoTraderFunnelGrouped,
    row_cap_exceeded: bool,
) -> Result<bool> {
    if row_cap_exceeded {
        return Ok(true);
    }
    for dimension_groups in grouped.values_mut() {
        for aggregate in dimension_groups.values_mut() {
            aggregate.known_distinct_opportunity_count = Some(0);
        }
    }

    let mut statement = connection.prepare(
        // A source update can be evaluated for more than one symbol/strategy.
        // The opportunity identity is therefore the stable source event ID
        // paired with its authoritative dimensions; reason is only added for
        // reason-level counts so phase/reason changes do not inflate stage totals.
        "WITH unique_stage_opportunities AS MATERIALIZED (
           SELECT DISTINCT stage_family, symbol, symbol_available, strategy,
                           strategy_available, opportunity_id
           FROM temp.auto_trader_funnel_recent_opportunity
           WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2
         ), unique_reason_opportunities AS MATERIALIZED (
           SELECT DISTINCT stage_family, symbol, symbol_available, strategy,
                           strategy_available, reason_code, opportunity_id
           FROM temp.auto_trader_funnel_recent_opportunity
           WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2
         ), opportunity_counts AS (
           SELECT 'stage' AS dimension, stage_family, NULL AS symbol_available,
                  NULL AS symbol, NULL AS strategy_available, NULL AS strategy,
                  NULL AS reason_code, COUNT(*) AS opportunity_count
           FROM unique_stage_opportunities GROUP BY stage_family
           UNION ALL
           SELECT 'symbol', stage_family, symbol_available, symbol, NULL, NULL,
                  NULL, COUNT(*)
           FROM unique_stage_opportunities
           GROUP BY stage_family, symbol_available, symbol
           UNION ALL
           SELECT 'strategy', stage_family, NULL, NULL, strategy_available, strategy,
                  NULL, COUNT(*)
           FROM unique_stage_opportunities
           GROUP BY stage_family, strategy_available, strategy
           UNION ALL
           SELECT 'symbol_strategy', stage_family, symbol_available, symbol,
                  strategy_available, strategy, NULL, COUNT(*)
           FROM unique_stage_opportunities
           GROUP BY stage_family, symbol_available, symbol, strategy_available, strategy
           UNION ALL
           SELECT 'reason', stage_family, NULL, NULL, NULL, NULL, reason_code,
                  COUNT(*)
           FROM unique_reason_opportunities GROUP BY stage_family, reason_code
         )
         SELECT dimension, stage_family, symbol_available, symbol,
                strategy_available, strategy, reason_code, opportunity_count
         FROM opportunity_counts",
    )?;
    let rows = statement.query_map(params![window_start_ms, window_end_ms], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<bool>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<bool>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, i64>(7)?.max(0) as u64,
        ))
    })?;
    for row in rows {
        let (
            dimension,
            stage,
            symbol_available,
            symbol,
            strategy_available,
            strategy,
            reason,
            count,
        ) = row?;
        let key = (
            stage,
            symbol_available.zip(symbol),
            strategy_available.zip(strategy),
            reason,
        );
        if let Some(aggregate) = grouped
            .get_mut(dimension.as_str())
            .and_then(|dimension_groups| dimension_groups.get_mut(&key))
        {
            aggregate.known_distinct_opportunity_count = Some(count);
        }
    }
    Ok(false)
}

fn auto_trader_funnel_groups_for_dimension(
    grouped: &BTreeMap<AutoTraderFunnelGroupKey, AutoTraderFunnelGroupAggregate>,
    opportunity_identity_capture_status: &str,
    limit: usize,
) -> (Vec<AutoTraderFunnelGroupCount>, u64) {
    let total = grouped.len() as u64;
    let mut groups = grouped
        .iter()
        .map(|(key, aggregate)| {
            let symbol = key
                .1
                .as_ref()
                .filter(|(available, _)| *available)
                .map(|(_, value)| value.clone());
            let strategy = key
                .2
                .as_ref()
                .filter(|(available, _)| *available)
                .map(|(_, value)| value.clone());
            let count = aggregate.count;
            funnel_opportunity_group_count(
                key.0.clone(),
                symbol,
                strategy,
                key.3.clone(),
                count,
                aggregate.identified_event_count,
                aggregate.known_distinct_opportunity_count,
                opportunity_identity_capture_status,
                auto_trader_funnel_stage_supports_opportunity_identity(&key.0),
            )
        })
        .collect::<Vec<_>>();
    groups.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.stage_family.cmp(&right.stage_family))
            .then_with(|| left.symbol.cmp(&right.symbol))
            .then_with(|| left.strategy.cmp(&right.strategy))
            .then_with(|| left.reason_code.cmp(&right.reason_code))
    });
    groups.truncate(limit);
    (groups, total)
}

fn auto_trader_funnel_stage_supports_opportunity_identity(stage_family: &str) -> bool {
    !matches!(stage_family, "strategy_evaluation" | "other")
}

fn funnel_opportunity_group_count(
    stage_family: String,
    symbol: Option<String>,
    strategy: Option<String>,
    reason_code: Option<String>,
    count: u64,
    identified_event_count: u64,
    known_distinct_opportunity_count: Option<u64>,
    opportunity_identity_capture_status: &str,
    stage_identity_supported: bool,
) -> AutoTraderFunnelGroupCount {
    let unidentified_event_count = count.saturating_sub(identified_event_count);
    let has_known_identity = identified_event_count > 0;
    let empty_complete_group = count == 0
        && opportunity_identity_capture_status == "stored_source_records_complete"
        && stage_identity_supported;
    let opportunity_identity_status =
        if !stage_identity_supported || (!has_known_identity && !empty_complete_group) {
            "unavailable"
        } else if opportunity_identity_capture_status != "stored_source_records_complete"
            || unidentified_event_count > 0
        {
            "partial"
        } else {
            "complete"
        };
    AutoTraderFunnelGroupCount {
        stage_family,
        symbol,
        strategy,
        reason_code,
        count,
        known_distinct_opportunity_count: (has_known_identity || empty_complete_group)
            .then_some(known_distinct_opportunity_count)
            .flatten(),
        opportunity_identity_status,
        opportunity_identity_available_event_count: identified_event_count,
        opportunity_identity_unavailable_event_count: unidentified_event_count,
    }
}

fn load_auto_trader_funnel_snapshot_sync(path: &PathBuf) -> Result<AutoTraderFunnelSnapshot> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    load_auto_trader_funnel_snapshot_sync_at(path, autotrader_funnel_minute(now_ms))
}

fn load_auto_trader_funnel_snapshot_sync_at(
    path: &PathBuf,
    as_of_ms: i64,
) -> Result<AutoTraderFunnelSnapshot> {
    let connection = SignalStore::open_database_path(path)?;
    let complete_from_ms: i64 = connection.query_row(
        "SELECT complete_from_ms FROM auto_trader_funnel_metadata WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let opportunity_identity_complete_from_ms: i64 = connection.query_row(
        "SELECT complete_from_ms FROM auto_trader_funnel_opportunity_metadata WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let retained_from_ms = as_of_ms.saturating_sub(AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS);
    let opportunity_identity_retained_from_ms = retained_from_ms;
    let window_specs = [
        ("1h", 60 * 60 * 1_000_i64),
        ("24h", 24 * 60 * 60 * 1_000_i64),
        ("7d", AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS),
    ];
    let window_starts_ms =
        std::array::from_fn(|index| as_of_ms.saturating_sub(window_specs[index].1));
    let mut grouped_windows =
        auto_trader_funnel_window_summary_groups(&connection, &window_starts_ms, as_of_ms)?;
    auto_trader_funnel_materialize_recent_opportunities(
        &connection,
        window_starts_ms[2],
        as_of_ms,
    )?;
    let window_row_cap_exceeded =
        auto_trader_funnel_recent_window_cap_statuses(&connection, window_starts_ms)?;
    let mut windows = Vec::with_capacity(window_specs.len());
    for (index, (name, _duration_ms)) in window_specs.into_iter().enumerate() {
        let window_start_ms = window_starts_ms[index];
        let capture_status = auto_trader_funnel_capture_status(
            window_start_ms,
            as_of_ms,
            complete_from_ms,
            retained_from_ms,
        );
        let mut opportunity_identity_capture_status = auto_trader_funnel_capture_status(
            window_start_ms,
            as_of_ms,
            opportunity_identity_complete_from_ms,
            opportunity_identity_retained_from_ms,
        );
        let opportunity_identity_row_cap_exceeded = auto_trader_funnel_window_opportunity_counts(
            &connection,
            window_start_ms,
            as_of_ms,
            &mut grouped_windows[index],
            window_row_cap_exceeded[index],
        )?;
        if opportunity_identity_row_cap_exceeded
            && opportunity_identity_capture_status != "unavailable"
        {
            opportunity_identity_capture_status = "partial";
        }
        let (stage_rows, _) = auto_trader_funnel_groups_for_dimension(
            grouped_windows[index]
                .get("stage")
                .expect("stage grouping is initialized"),
            opportunity_identity_capture_status,
            usize::MAX,
        );
        let stage_counts = if capture_status == "stored_source_records_complete" {
            let counts = stage_rows
                .into_iter()
                .map(|group| (group.stage_family.clone(), group))
                .collect::<BTreeMap<_, _>>();
            AUTOTRADER_FUNNEL_STAGE_DEFINITIONS
                .iter()
                .map(|(stage_family, _, _, _, _)| {
                    counts.get(*stage_family).cloned().unwrap_or_else(|| {
                        funnel_opportunity_group_count(
                            (*stage_family).to_owned(),
                            None,
                            None,
                            None,
                            0,
                            0,
                            Some(0),
                            opportunity_identity_capture_status,
                            auto_trader_funnel_stage_supports_opportunity_identity(stage_family),
                        )
                    })
                })
                .collect()
        } else {
            stage_rows
        };
        let mut omitted_groups_by_dimension = BTreeMap::new();
        let mut truncated = false;
        let mut load_grouping = |dimension: &str| -> Result<Vec<AutoTraderFunnelGroupCount>> {
            let (groups, total) = auto_trader_funnel_groups_for_dimension(
                grouped_windows[index]
                    .get(dimension)
                    .ok_or_else(|| anyhow::anyhow!("unsupported AutoTrader funnel grouping"))?,
                opportunity_identity_capture_status,
                AUTOTRADER_FUNNEL_GROUP_LIMIT,
            );
            let omitted = total.saturating_sub(groups.len() as u64);
            if omitted > 0 {
                truncated = true;
                omitted_groups_by_dimension.insert(dimension.to_owned(), omitted);
            }
            Ok(groups)
        };
        let symbol_counts = load_grouping("symbol")?;
        let strategy_counts = load_grouping("strategy")?;
        let symbol_strategy_counts = load_grouping("symbol_strategy")?;
        let reason_counts = load_grouping("reason")?;
        windows.push(AutoTraderFunnelWindow {
            window: name,
            window_start_ms: window_start_ms.max(0) as u64,
            window_end_ms: as_of_ms.max(0) as u64,
            capture_status,
            opportunity_identity_capture_status,
            stage_counts,
            symbol_counts,
            strategy_counts,
            symbol_strategy_counts,
            reason_counts,
            truncated,
            omitted_groups_by_dimension,
            decision_audit_loss_watermark: decision_audit_loss_watermark_summary(
                &connection,
                name,
                as_of_ms.max(0) as u64,
            )?,
        });
    }
    Ok(AutoTraderFunnelSnapshot {
        schema_version: 1,
        source: "insights.auto_trader_audit",
        capture_status: "per_window",
        upstream_completeness: "unknown",
        complete_from_ms: complete_from_ms.max(0) as u64,
        retained_from_ms: retained_from_ms.max(0) as u64,
        opportunity_identity_complete_from_ms: opportunity_identity_complete_from_ms.max(0) as u64,
        opportunity_identity_retained_from_ms: opportunity_identity_retained_from_ms.max(0) as u64,
        as_of_ms: as_of_ms.max(0) as u64,
        stage_definitions: auto_trader_funnel_stage_definitions(),
        windows,
    })
}

impl SignalStore {
    pub async fn load_auto_trader_funnel_snapshot(&self) -> Result<AutoTraderFunnelSnapshot> {
        let path = self.audit_path.clone();
        tokio::task::spawn_blocking(move || load_auto_trader_funnel_snapshot_sync(&path))
            .await
            .map_err(|error| anyhow::anyhow!("AutoTrader funnel summary task failed: {error}"))?
    }

    pub async fn load_auto_trader_funnel_details(
        &self,
        query: AutoTraderFunnelDetailQuery,
    ) -> Result<AutoTraderFunnelDetailPage> {
        let path = self.audit_path.clone();
        tokio::task::spawn_blocking(move || load_auto_trader_funnel_details_sync(&path, query))
            .await
            .map_err(|error| anyhow::anyhow!("AutoTrader funnel detail task failed: {error}"))?
    }
}

fn validate_auto_trader_funnel_detail_query(query: &AutoTraderFunnelDetailQuery) -> Result<i64> {
    let window_duration_ms = match query.window.as_str() {
        "1h" => 60 * 60 * 1_000_i64,
        "24h" => 24 * 60 * 60 * 1_000_i64,
        "7d" => AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS,
        _ => anyhow::bail!("unsupported AutoTrader funnel window"),
    };
    let cursor_has_any = query.before_timestamp_ms.is_some()
        || query.before_decision_id.is_some()
        || query.before_stage.is_some();
    let cursor_has_all = query.before_timestamp_ms.is_some()
        && query.before_decision_id.is_some()
        && query.before_stage.is_some();
    if cursor_has_any != cursor_has_all {
        anyhow::bail!("AutoTrader funnel cursor requires timestamp, decision ID and stage");
    }
    if query
        .before_timestamp_ms
        .is_some_and(|timestamp| timestamp > i64::MAX as u64)
        || (query.symbol_unavailable == Some(true) && query.symbol.is_some())
        || (query.strategy_unavailable == Some(true) && query.strategy.is_some())
        || query
            .before_decision_id
            .as_ref()
            .is_some_and(|value| value.len() > AUTOTRADER_FUNNEL_DETAIL_ID_MAX_BYTES)
        || query
            .before_stage
            .as_ref()
            .is_some_and(|value| value.len() > AUTOTRADER_FUNNEL_STAGE_MAX_BYTES)
        || query
            .symbol
            .as_ref()
            .is_some_and(|value| value.len() > AUTOTRADER_FUNNEL_SYMBOL_MAX_BYTES)
        || query
            .strategy
            .as_ref()
            .is_some_and(|value| value.len() > AUTOTRADER_FUNNEL_STRATEGY_MAX_BYTES)
        || query.stage_family.as_ref().is_some_and(|value| {
            !AUTOTRADER_FUNNEL_STAGE_DEFINITIONS
                .iter()
                .any(|(stage_family, _, _, _, _)| *stage_family == value)
        })
        || query
            .reason_code
            .as_ref()
            .is_some_and(|value| autotrader_funnel_known_reason_code(value).is_none())
        || query
            .symbol
            .as_ref()
            .is_some_and(|value| value.chars().any(char::is_control))
        || query
            .strategy
            .as_ref()
            .is_some_and(|value| value.chars().any(char::is_control))
        || query
            .before_decision_id
            .as_ref()
            .is_some_and(|value| value.chars().any(char::is_control))
        || query
            .before_stage
            .as_ref()
            .is_some_and(|value| value.chars().any(char::is_control))
    {
        anyhow::bail!("invalid AutoTrader funnel identity or cursor");
    }
    Ok(window_duration_ms)
}

fn load_auto_trader_funnel_details_sync(
    path: &PathBuf,
    query: AutoTraderFunnelDetailQuery,
) -> Result<AutoTraderFunnelDetailPage> {
    let window_duration_ms = validate_auto_trader_funnel_detail_query(&query)?;
    let connection = SignalStore::open_database_path(path)?;
    let complete_from_ms: i64 = connection.query_row(
        "SELECT complete_from_ms FROM auto_trader_funnel_metadata WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let opportunity_identity_complete_from_ms: i64 = connection.query_row(
        "SELECT complete_from_ms FROM auto_trader_funnel_opportunity_metadata WHERE id = 1",
        [],
        |row| row.get(0),
    )?;
    let as_of_ms = autotrader_funnel_minute(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64,
    );
    let window_start_ms = as_of_ms.saturating_sub(window_duration_ms);
    let retained_from_ms = as_of_ms.saturating_sub(AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS);
    let opportunity_identity_retained_from_ms = retained_from_ms;
    let capture_status = auto_trader_funnel_capture_status(
        window_start_ms,
        as_of_ms,
        complete_from_ms,
        retained_from_ms,
    );
    let opportunity_identity_capture_status = auto_trader_funnel_capture_status(
        window_start_ms,
        as_of_ms,
        opportunity_identity_complete_from_ms,
        opportunity_identity_retained_from_ms,
    );
    let symbol = query.symbol.as_deref();
    let symbol_unavailable = query.symbol_unavailable;
    let strategy = query.strategy.as_deref();
    let strategy_unavailable = query.strategy_unavailable;
    let reason_code = query.reason_code.as_deref();
    let stage_family = query.stage_family.as_deref();
    let summary = connection.query_row(
        "SELECT COALESCE(SUM(record_count), 0),
                COALESCE(SUM(detail_available_count), 0),
                COALESCE(SUM(detail_unavailable_count), 0),
                COALESCE(SUM(detail_truncated_count), 0)
         FROM auto_trader_funnel_minute_summary
         WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2
           AND (?3 IS NULL OR stage_family = ?3)
           AND (?4 IS NULL OR (?4 = 1 AND symbol_available = 0) OR
                (?4 = 0 AND symbol_available = 1 AND (?5 IS NULL OR symbol = ?5)))
           AND (?6 IS NULL OR (?6 = 1 AND strategy_available = 0) OR
                (?6 = 0 AND strategy_available = 1 AND (?7 IS NULL OR strategy = ?7)))
           AND (?8 IS NULL OR reason_code = ?8)",
        params![
            window_start_ms,
            as_of_ms,
            stage_family,
            symbol_unavailable,
            symbol,
            strategy_unavailable,
            strategy,
            reason_code,
        ],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        },
    )?;
    let limit = query
        .limit
        .unwrap_or(AUTOTRADER_FUNNEL_DETAIL_PAGE_LIMIT)
        .clamp(1, AUTOTRADER_FUNNEL_DETAIL_PAGE_LIMIT);
    let mut statement = connection.prepare(
        "SELECT decision_id, source_stage, timestamp_ms, stage_family,
                symbol, symbol_available, strategy, strategy_available,
                reason_code, detail_json, detail_truncated,
                opportunity_id, opportunity_identity_version
         FROM auto_trader_funnel_event_detail
         WHERE timestamp_ms >= ?1 AND timestamp_ms < ?2
           AND (?3 IS NULL OR stage_family = ?3)
           AND (?4 IS NULL OR (?4 = 1 AND symbol_available = 0) OR
                (?4 = 0 AND symbol_available = 1 AND (?5 IS NULL OR symbol = ?5)))
           AND (?6 IS NULL OR (?6 = 1 AND strategy_available = 0) OR
                (?6 = 0 AND strategy_available = 1 AND (?7 IS NULL OR strategy = ?7)))
           AND (?8 IS NULL OR reason_code = ?8)
           AND (?9 IS NULL OR timestamp_ms < ?9 OR
                (timestamp_ms = ?9 AND (decision_id < ?10 OR
                 (decision_id = ?10 AND source_stage < ?11))))
         ORDER BY timestamp_ms DESC, decision_id DESC, source_stage DESC
         LIMIT ?12",
    )?;
    let rows = statement.query_map(
        params![
            window_start_ms,
            as_of_ms,
            stage_family,
            symbol_unavailable,
            symbol,
            strategy_unavailable,
            strategy,
            reason_code,
            query.before_timestamp_ms.map(|value| value as i64),
            query.before_decision_id,
            query.before_stage,
            (limit + 1) as i64,
        ],
        |row| {
            let detail_json: String = row.get(9)?;
            let detail = serde_json::from_str(&detail_json).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    9,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            Ok(AutoTraderFunnelDetailRecord {
                decision_id: row.get(0)?,
                source_stage: row.get(1)?,
                timestamp_ms: row.get::<_, i64>(2)?.max(0) as u64,
                stage_family: row.get(3)?,
                symbol: row
                    .get::<_, bool>(5)?
                    .then(|| row.get::<_, String>(4))
                    .transpose()?,
                strategy: row
                    .get::<_, bool>(7)?
                    .then(|| row.get::<_, String>(6))
                    .transpose()?,
                reason_code: row.get(8)?,
                detail,
                detail_truncated: row.get(10)?,
                opportunity_id: row.get(11)?,
                opportunity_identity_version: row.get(12)?,
            })
        },
    )?;
    let mut records = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let has_more = records.len() > limit;
    records.truncate(limit);
    let next_cursor = has_more
        .then(|| {
            records.last().map(|record| AutoTraderFunnelDetailCursor {
                timestamp_ms: record.timestamp_ms,
                decision_id: record.decision_id.clone(),
                source_stage: record.source_stage.clone(),
            })
        })
        .flatten();
    Ok(AutoTraderFunnelDetailPage {
        schema_version: 1,
        source: "insights.auto_trader_audit",
        capture_status: capture_status.to_owned(),
        upstream_completeness: "unknown",
        complete_from_ms: complete_from_ms.max(0) as u64,
        retained_from_ms: retained_from_ms.max(0) as u64,
        opportunity_identity_complete_from_ms: opportunity_identity_complete_from_ms.max(0) as u64,
        opportunity_identity_retained_from_ms: opportunity_identity_retained_from_ms.max(0) as u64,
        opportunity_identity_capture_status,
        window: query.window,
        window_start_ms: window_start_ms.max(0) as u64,
        window_end_ms: as_of_ms.max(0) as u64,
        total_count: summary.0.max(0) as u64,
        detail_available_count: summary.1.max(0) as u64,
        detail_unavailable_count: summary.2.max(0) as u64,
        detail_truncated_count: summary.3.max(0) as u64,
        returned_count: records.len(),
        records,
        next_cursor,
        truncated: has_more,
    })
}

#[cfg(test)]
mod auto_trader_funnel_tests {
    use super::*;

    #[test]
    fn recent_identity_indexes_are_skipped_above_the_temporary_byte_budget() {
        assert!(auto_trader_funnel_recent_indexes_fit_budget(
            AUTOTRADER_FUNNEL_RECENT_INDEX_BYTES_LIMIT
        ));
        assert!(!auto_trader_funnel_recent_indexes_fit_budget(
            AUTOTRADER_FUNNEL_RECENT_INDEX_BYTES_LIMIT + 1
        ));
    }

    fn unique_path(label: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "insights-autotrader-funnel-{label}-{}-{unique}.sqlite",
            std::process::id()
        ))
    }

    fn current_window_end() -> i64 {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        autotrader_funnel_minute(now_ms)
    }

    fn rejection_payload(timestamp_ms: i64, symbol: &str) -> serde_json::Value {
        serde_json::json!({
            "stage": "strategy_rejection",
            "timestamp": timestamp_ms,
            "symbol": symbol,
            "strategy": "live-momentum",
            "status": "rejected",
            "reason": "candidate failed a gate",
            "entry_gate": {
                "observed": {"strength": 0.25, "absolute_score": 0.42},
                "thresholds": {"strength_floor": 0.30, "exploration_score_absolute_floor": 0.35},
                "checks": {
                    "strength_pass": false,
                    "exploration_score_pass": true,
                    "exploration_context_pass": true
                }
            }
        })
    }

    fn loss_watermark_payload(timestamp_ms: i64, complete: bool) -> serde_json::Value {
        let timestamp_ms = timestamp_ms.max(0) as u64;
        let source_window = |window_ms: u64, from_ms: u64| {
            serde_json::json!({
                "window_ms": window_ms,
                "from_ms": from_ms,
                "dropped_events": 3,
                "coalesced_decisions": 2,
                "complete": complete,
                "coverage_start_ms": from_ms,
                "history_truncated_through_ms": null
            })
        };
        serde_json::json!({
            "record_schema_version": 1,
            "decision_id": format!("decision-queue-loss-watermark:1:{timestamp_ms}"),
            "stage": DECISION_AUDIT_LOSS_WATERMARK_STAGE,
            "status": "reported",
            "timestamp": timestamp_ms,
            "symbol": "AUTO-TRADER",
            "strategy": "decision-audit-queue",
            "decision_audit_loss_watermark": {
                "observed_at_ms": timestamp_ms,
                "queue_started_at_ms": timestamp_ms.saturating_sub(604_800_000),
                "retained_loss_events": 4,
                "retained_loss_history_capacity": 65536,
                "history_truncated_through_ms": null,
                "one_hour": source_window(3_600_000, timestamp_ms.saturating_sub(3_600_000)),
                "twenty_four_hours": source_window(86_400_000, timestamp_ms.saturating_sub(86_400_000)),
                "seven_days": source_window(604_800_000, timestamp_ms.saturating_sub(604_800_000))
            }
        })
    }

    #[test]
    fn decision_audit_loss_watermark_is_idempotent_and_outside_funnel_populations() {
        let path = unique_path("loss-watermark-separate");
        let timestamp = current_window_end();
        let decision_id = "decision-queue-loss-watermark:queue:sample";
        write_funnel_source_row(
            &path,
            decision_id,
            &loss_watermark_payload(timestamp - 1_000, true),
        )
        .unwrap();
        write_funnel_source_row(&path, decision_id, &loss_watermark_payload(timestamp, true))
            .unwrap();

        let snapshot = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        assert!(
            snapshot
                .stage_definitions
                .iter()
                .all(|stage| { stage.source_stage_pattern != DECISION_AUDIT_LOSS_WATERMARK_STAGE })
        );
        for window in &snapshot.windows {
            assert!(
                window
                    .stage_counts
                    .iter()
                    .all(|row| { row.stage_family != "other" || row.count == 0 })
            );
        }
        let db = SignalStore::open_audit_database_at(&path).unwrap();
        let (raw_count, stored_timestamp): (i64, i64) = db
            .query_row(
                "SELECT COUNT(*), MAX(timestamp) FROM auto_trader_audit WHERE stage = ?1",
                [DECISION_AUDIT_LOSS_WATERMARK_STAGE],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(raw_count, 1);
        assert_eq!(stored_timestamp, timestamp);
        assert_eq!(
            snapshot.windows[0].decision_audit_loss_watermark.status,
            "complete"
        );
        assert_eq!(
            snapshot.windows[0]
                .decision_audit_loss_watermark
                .dropped_events,
            Some(3)
        );
        remove_database(&path);
    }

    #[test]
    fn decision_audit_loss_windows_use_source_bounds_and_report_partial_stale_and_unknown() {
        let path = unique_path("loss-watermark-coverage");
        let timestamp = current_window_end() as u64;
        let decision_id = "decision-queue-loss-watermark:queue:coverage";
        write_funnel_source_row(
            &path,
            decision_id,
            &loss_watermark_payload(timestamp as i64, true),
        )
        .unwrap();
        write_funnel_source_row(
            &path,
            "decision-queue-loss-watermark:queue:future",
            &loss_watermark_payload(
                (timestamp + DECISION_AUDIT_LOSS_WATERMARK_STALE_AFTER_MS + 60_000) as i64,
                true,
            ),
        )
        .unwrap();
        let db = SignalStore::open_audit_database_at(&path).unwrap();
        let one_hour = decision_audit_loss_watermark_summary(&db, "1h", timestamp + 500).unwrap();
        let day = decision_audit_loss_watermark_summary(&db, "24h", timestamp + 500).unwrap();
        let week = decision_audit_loss_watermark_summary(&db, "7d", timestamp + 500).unwrap();
        assert_eq!(one_hour.status, "complete");
        assert_eq!(one_hour.source_window_duration_ms, Some(3_600_000));
        assert_eq!(one_hour.source_window_start_ms, Some(timestamp - 3_600_000));
        assert_eq!(
            one_hour.source_window_coverage_start_ms,
            Some(timestamp - 3_600_000)
        );
        assert_eq!(one_hour.source_window_end_ms, Some(timestamp));
        assert_eq!(one_hour.source_timestamp_ms, Some(timestamp));
        assert_eq!(day.source_window_start_ms, Some(timestamp - 86_400_000));
        assert_eq!(week.source_window_start_ms, Some(timestamp - 604_800_000));
        assert_eq!(one_hour.sample_age_ms, Some(500));
        assert_eq!(
            one_hour.stale_after_ms,
            DECISION_AUDIT_LOSS_WATERMARK_STALE_AFTER_MS
        );

        let stale = decision_audit_loss_watermark_summary(
            &db,
            "1h",
            timestamp + DECISION_AUDIT_LOSS_WATERMARK_STALE_AFTER_MS + 1,
        )
        .unwrap();
        assert_eq!(stale.status, "stale");
        assert_eq!(stale.dropped_events, Some(3));
        drop(db);
        remove_database(&path);

        let partial_path = unique_path("loss-watermark-partial");
        write_funnel_source_row(
            &partial_path,
            "decision-queue-loss-watermark:queue:partial",
            &loss_watermark_payload(timestamp as i64, false),
        )
        .unwrap();
        let db = SignalStore::open_audit_database_at(&partial_path).unwrap();
        let partial = decision_audit_loss_watermark_summary(&db, "1h", timestamp + 1).unwrap();
        assert_eq!(partial.status, "partial");
        assert_eq!(partial.source_window_complete, Some(false));
        drop(db);
        remove_database(&partial_path);

        let empty_path = unique_path("loss-watermark-unknown");
        let db = SignalStore::open_audit_database_at(&empty_path).unwrap();
        let unknown = decision_audit_loss_watermark_summary(&db, "1h", timestamp).unwrap();
        assert_eq!(unknown.status, "unavailable");
        assert_eq!(unknown.dropped_events, None);
        drop(db);
        remove_database(&empty_path);
    }

    fn write_funnel_source_row(
        path: &PathBuf,
        decision_id: &str,
        payload: &serde_json::Value,
    ) -> Result<()> {
        let stage = payload["stage"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("test source stage missing"))?;
        let timestamp_ms = payload["timestamp"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("test source timestamp missing"))?;
        let symbol = payload["symbol"].as_str().unwrap_or_default();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&serde_json::to_vec(payload)?)?;
        let compressed_payload = encoder.finish()?;
        let event =
            autotrader_funnel_event(decision_id, stage, timestamp_ms, Some(symbol), payload);
        let connection = SignalStore::open_audit_database_at(path)?;
        let transaction = connection.unchecked_transaction()?;
        persist_auto_trader_funnel_event(&transaction, &event)?;
        transaction.execute(
            "INSERT INTO auto_trader_audit(decision_id, stage, timestamp, symbol, payload)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(decision_id, stage) DO UPDATE SET timestamp=excluded.timestamp,
               symbol=excluded.symbol, payload=excluded.payload",
            params![decision_id, stage, timestamp_ms, symbol, compressed_payload],
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn set_complete_from(path: &PathBuf, timestamp_ms: i64) -> Result<()> {
        let connection = SignalStore::open_audit_database_at(path)?;
        connection.execute(
            "UPDATE auto_trader_funnel_metadata SET complete_from_ms = ?1 WHERE id = 1",
            [timestamp_ms],
        )?;
        connection.execute(
            "UPDATE auto_trader_funnel_opportunity_metadata SET complete_from_ms = ?1 WHERE id = 1",
            [timestamp_ms],
        )?;
        Ok(())
    }

    fn remove_database(path: &PathBuf) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn dynamic_exit_stages_are_a_separate_canonical_population() {
        assert_eq!(
            autotrader_funnel_stage_family("exit:stop:order-123"),
            "exit"
        );
        assert_eq!(autotrader_funnel_stage_family("exit_fill"), "exit");
        assert_eq!(
            autotrader_funnel_stage_family("dated_carry_exit"),
            "dated_carry_exit"
        );
        assert_eq!(autotrader_funnel_stage_family("future_stage"), "other");
    }

    #[test]
    fn dated_carry_signal_stages_map_to_separate_canonical_populations() {
        assert_eq!(
            autotrader_funnel_stage_family("dated_carry_signal_entry"),
            "dated_carry_entry"
        );
        assert_eq!(
            autotrader_funnel_stage_family("dated_carry_signal_settlement"),
            "dated_carry_exit"
        );
        let definitions = auto_trader_funnel_stage_definitions();
        let entry_definition = definitions
            .iter()
            .find(|definition| definition.stage_family == "dated_carry_entry")
            .unwrap();
        let exit_definition = definitions
            .iter()
            .find(|definition| definition.stage_family == "dated_carry_exit")
            .unwrap();
        assert_ne!(entry_definition.population, exit_definition.population);
        assert!(
            entry_definition
                .source_stage_pattern
                .contains("dated_carry_signal_entry")
        );
        assert!(
            exit_definition
                .source_stage_pattern
                .contains("dated_carry_signal_settlement")
        );

        let path = unique_path("dated-carry-aliases");
        let window_end_ms = current_window_end();
        set_complete_from(&path, window_end_ms - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS).unwrap();
        for (source_stage, decision_id) in [
            ("dated_carry_signal_entry", "dated-entry"),
            ("dated_carry_signal_settlement", "dated-settlement"),
        ] {
            let mut payload = rejection_payload(window_end_ms - 1, "BTC-USDT");
            payload["stage"] = serde_json::json!(source_stage);
            write_funnel_source_row(&path, decision_id, &payload).unwrap();
        }

        let snapshot = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        let one_hour = &snapshot.windows[0];
        for (stage_family, expected_source_stage) in [
            ("dated_carry_entry", "dated_carry_signal_entry"),
            ("dated_carry_exit", "dated_carry_signal_settlement"),
        ] {
            assert_eq!(
                one_hour
                    .stage_counts
                    .iter()
                    .find(|row| row.stage_family == stage_family)
                    .unwrap()
                    .count,
                1
            );
            assert!(
                one_hour
                    .stage_counts
                    .iter()
                    .all(|row| row.stage_family != "other" || row.count == 0)
            );
            let page = load_auto_trader_funnel_details_sync(
                &path,
                AutoTraderFunnelDetailQuery {
                    window: "1h".to_owned(),
                    stage_family: Some(stage_family.to_owned()),
                    symbol: None,
                    symbol_unavailable: None,
                    strategy: None,
                    strategy_unavailable: None,
                    reason_code: None,
                    before_timestamp_ms: None,
                    before_decision_id: None,
                    before_stage: None,
                    limit: Some(10),
                },
            )
            .unwrap();
            assert_eq!(page.records.len(), 1);
            assert_eq!(page.records[0].source_stage, expected_source_stage);
            assert_eq!(page.records[0].stage_family, stage_family);
        }
        remove_database(&path);
    }

    #[test]
    fn strategy_evaluation_is_separate_from_decision_and_rejection_populations() {
        assert_eq!(
            autotrader_funnel_stage_family("strategy:evaluation"),
            "strategy_evaluation"
        );
        let definitions = auto_trader_funnel_stage_definitions();
        let evaluation_definition = definitions
            .iter()
            .find(|definition| definition.stage_family == "strategy_evaluation")
            .unwrap();
        assert_eq!(
            evaluation_definition.source_stage_pattern,
            "strategy:evaluation"
        );
        assert!(
            evaluation_definition
                .definition
                .contains("separate from directional decisions and strategy rejections")
        );
        assert_ne!(
            evaluation_definition.population,
            definitions
                .iter()
                .find(|definition| definition.stage_family == "decision")
                .unwrap()
                .population
        );
        assert_ne!(
            evaluation_definition.population,
            definitions
                .iter()
                .find(|definition| definition.stage_family == "strategy_rejection")
                .unwrap()
                .population
        );

        let path = unique_path("strategy-evaluation");
        let window_end_ms = current_window_end();
        set_complete_from(&path, window_end_ms - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS).unwrap();
        for (source_stage, decision_id) in [
            ("decision", "decision-population"),
            ("strategy:evaluation", "evaluation-population"),
            ("strategy_rejection", "rejection-population"),
        ] {
            let mut payload = rejection_payload(window_end_ms - 1, "BTC-USDT");
            payload["stage"] = serde_json::json!(source_stage);
            write_funnel_source_row(&path, decision_id, &payload).unwrap();
        }

        let snapshot = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        let one_hour = &snapshot.windows[0];
        for stage_family in ["decision", "strategy_evaluation", "strategy_rejection"] {
            assert_eq!(
                one_hour
                    .stage_counts
                    .iter()
                    .find(|row| row.stage_family == stage_family)
                    .unwrap()
                    .count,
                1,
                "population {stage_family} must remain independently counted"
            );
        }
        let page = load_auto_trader_funnel_details_sync(
            &path,
            AutoTraderFunnelDetailQuery {
                window: "1h".to_owned(),
                stage_family: Some("strategy_evaluation".to_owned()),
                symbol: None,
                symbol_unavailable: None,
                strategy: None,
                strategy_unavailable: None,
                reason_code: None,
                before_timestamp_ms: None,
                before_decision_id: None,
                before_stage: None,
                limit: Some(10),
            },
        )
        .unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].source_stage, "strategy:evaluation");
        assert_eq!(page.records[0].stage_family, "strategy_evaluation");
        assert_eq!(page.records[0].opportunity_id, None);
        assert_eq!(page.records[0].opportunity_identity_version, None);
        remove_database(&path);
    }

    #[test]
    fn opportunity_identity_deduplicates_source_event_and_marks_partial_coverage() {
        let path = unique_path("opportunity-identity");
        let window_end_ms = current_window_end();
        let timestamp_ms = window_end_ms - 1;
        set_complete_from(&path, window_end_ms - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS).unwrap();

        let mut first = rejection_payload(timestamp_ms, "BTC-USDT");
        first["strategy_decision"] = serde_json::json!({
            "live_worker_event_identity_version": 1,
            "live_worker_event_id": "strategy-insight:v1:source-a"
        });
        let mut same_opportunity_other_phase = first.clone();
        same_opportunity_other_phase["phase"] = serde_json::json!("pre-submit");
        let mut second = first.clone();
        second["strategy_decision"]["live_worker_event_id"] =
            serde_json::json!("strategy-insight:v1:source-b");
        let mut unidentified = first.clone();
        unidentified["strategy_decision"] = serde_json::Value::Null;

        for (decision_id, payload) in [
            ("audit-phase-1", first.clone()),
            ("audit-phase-2", same_opportunity_other_phase),
            ("audit-phase-3", second),
            ("audit-phase-4", unidentified),
        ] {
            write_funnel_source_row(&path, decision_id, &payload).unwrap();
        }

        let snapshot = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        let rejection = snapshot.windows[0]
            .stage_counts
            .iter()
            .find(|group| group.stage_family == "strategy_rejection")
            .unwrap();
        assert_eq!(rejection.count, 4, "event-record count remains unchanged");
        assert_eq!(rejection.known_distinct_opportunity_count, Some(2));
        assert_eq!(rejection.opportunity_identity_status, "partial");
        assert_eq!(rejection.opportunity_identity_available_event_count, 3);
        assert_eq!(rejection.opportunity_identity_unavailable_event_count, 1);

        let detail = load_auto_trader_funnel_details_sync(
            &path,
            AutoTraderFunnelDetailQuery {
                window: "1h".into(),
                stage_family: Some("strategy_rejection".into()),
                symbol: None,
                symbol_unavailable: None,
                strategy: Some("live-momentum".into()),
                strategy_unavailable: Some(false),
                reason_code: None,
                before_timestamp_ms: None,
                before_decision_id: None,
                before_stage: None,
                limit: Some(10),
            },
        )
        .unwrap();
        assert_eq!(detail.total_count, 4);
        assert_eq!(
            detail.opportunity_identity_capture_status,
            "stored_source_records_complete"
        );
        let ids = detail
            .records
            .iter()
            .filter_map(|record| record.opportunity_id.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 3);
        assert_eq!(
            ids.iter()
                .filter(|id| **id == "strategy-insight:v1:source-a")
                .count(),
            2
        );
        assert_eq!(
            ids.iter()
                .filter(|id| **id == "strategy-insight:v1:source-b")
                .count(),
            1
        );
        assert_eq!(
            detail
                .records
                .iter()
                .filter(|record| record.opportunity_id.is_none())
                .count(),
            1
        );

        first["strategy_decision"]["live_worker_event_id"] =
            serde_json::json!("strategy-insight:v1:source-c");
        write_funnel_source_row(&path, "audit-phase-1", &first).unwrap();
        let updated = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        let updated_rejection = updated.windows[0]
            .stage_counts
            .iter()
            .find(|group| group.stage_family == "strategy_rejection")
            .unwrap();
        assert_eq!(
            updated_rejection.count, 4,
            "source event upsert keeps event rows idempotent"
        );
        assert_eq!(updated_rejection.known_distinct_opportunity_count, Some(3));
        assert_eq!(
            updated_rejection.opportunity_identity_available_event_count,
            3
        );
        remove_database(&path);
    }

    #[test]
    fn strategy_rejection_opportunities_are_distinct_by_source_symbol_and_strategy() {
        let path = unique_path("strategy-rejection-opportunity-dimensions");
        let window_end_ms = current_window_end();
        let timestamp_ms = window_end_ms - 1;
        set_complete_from(&path, window_end_ms - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS).unwrap();

        let rows = [
            (
                "phase-btc-momentum-1",
                "BTC-USDT",
                "live-momentum",
                "strength_floor",
                "source-a",
                "classifier",
            ),
            (
                "phase-btc-momentum-2",
                "BTC-USDT",
                "live-momentum",
                "strength_floor",
                "source-a",
                "reservation",
            ),
            (
                "phase-eth-momentum",
                "ETH-USDT",
                "live-momentum",
                "strength_floor",
                "source-a",
                "classifier",
            ),
            (
                "phase-btc-order-book",
                "BTC-USDT",
                "live-order-book",
                "strength_floor",
                "source-a",
                "classifier",
            ),
            (
                "phase-btc-momentum-second-reason",
                "BTC-USDT",
                "live-momentum",
                "momentum_floor",
                "source-a",
                "risk",
            ),
            (
                "phase-btc-momentum-distinct-source",
                "BTC-USDT",
                "live-momentum",
                "strength_floor",
                "source-b",
                "classifier",
            ),
        ];
        for (decision_id, symbol, strategy, reason, source_id, phase) in rows {
            let mut payload = rejection_payload(timestamp_ms, symbol);
            payload["strategy"] = serde_json::json!(strategy);
            payload["phase"] = serde_json::json!(phase);
            payload["entry_gate"]["gate_id"] = serde_json::json!(reason);
            payload["strategy_decision"] = serde_json::json!({
                "live_worker_event_identity_version": 1,
                "live_worker_event_id": format!("strategy-insight:v1:{source_id}"),
            });
            write_funnel_source_row(&path, decision_id, &payload).unwrap();
        }

        let snapshot = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        let window = &snapshot.windows[0];
        let stage = window
            .stage_counts
            .iter()
            .find(|group| group.stage_family == "strategy_rejection")
            .unwrap();
        assert_eq!(
            stage.count,
            rows.len() as u64,
            "audit event rows remain separate"
        );
        assert_eq!(stage.known_distinct_opportunity_count, Some(4));
        assert_eq!(stage.opportunity_identity_status, "complete");

        fn find_group<'a>(
            groups: &'a [AutoTraderFunnelGroupCount],
            symbol: Option<&str>,
            strategy: Option<&str>,
            reason: Option<&str>,
        ) -> &'a AutoTraderFunnelGroupCount {
            groups
                .iter()
                .find(|group| {
                    group.stage_family == "strategy_rejection"
                        && group.symbol.as_deref() == symbol
                        && group.strategy.as_deref() == strategy
                        && group.reason_code.as_deref() == reason
                })
                .unwrap()
        }
        let btc = find_group(&window.symbol_counts, Some("BTC-USDT"), None, None);
        assert_eq!(btc.count, 5);
        assert_eq!(btc.known_distinct_opportunity_count, Some(3));
        let eth = find_group(&window.symbol_counts, Some("ETH-USDT"), None, None);
        assert_eq!(eth.known_distinct_opportunity_count, Some(1));
        let momentum = find_group(&window.strategy_counts, None, Some("live-momentum"), None);
        assert_eq!(momentum.count, 5);
        assert_eq!(momentum.known_distinct_opportunity_count, Some(3));
        let btc_momentum = find_group(
            &window.symbol_strategy_counts,
            Some("BTC-USDT"),
            Some("live-momentum"),
            None,
        );
        assert_eq!(btc_momentum.count, 4);
        assert_eq!(btc_momentum.known_distinct_opportunity_count, Some(2));
        let strength = find_group(&window.reason_counts, None, None, Some("strength_floor"));
        assert_eq!(strength.count, 5);
        assert_eq!(strength.known_distinct_opportunity_count, Some(4));
        let momentum_floor = find_group(&window.reason_counts, None, None, Some("momentum_floor"));
        assert_eq!(momentum_floor.count, 1);
        assert_eq!(momentum_floor.known_distinct_opportunity_count, Some(1));

        let detail = load_auto_trader_funnel_details_sync(
            &path,
            AutoTraderFunnelDetailQuery {
                window: "1h".into(),
                stage_family: Some("strategy_rejection".into()),
                symbol: None,
                symbol_unavailable: None,
                strategy: None,
                strategy_unavailable: None,
                reason_code: None,
                before_timestamp_ms: None,
                before_decision_id: None,
                before_stage: None,
                limit: Some(10),
            },
        )
        .unwrap();
        assert_eq!(detail.total_count, rows.len() as u64);
        assert_eq!(detail.records.len(), rows.len());
        assert_eq!(
            detail.opportunity_identity_capture_status,
            "stored_source_records_complete"
        );
        let mut raw_decision_ids = detail
            .records
            .iter()
            .map(|record| record.decision_id.as_str())
            .collect::<Vec<_>>();
        raw_decision_ids.sort_unstable();
        assert_eq!(raw_decision_ids.len(), rows.len());
        assert_eq!(raw_decision_ids[0], "phase-btc-momentum-1");
        assert_eq!(raw_decision_ids[1], "phase-btc-momentum-2");
        assert_eq!(
            detail
                .records
                .iter()
                .filter(|record| record.opportunity_id.as_deref()
                    == Some("strategy-insight:v1:source-a"))
                .count(),
            5,
            "raw drilldown retains each source audit event even when the opportunity metric deduplicates it"
        );
        remove_database(&path);
    }

    #[test]
    fn opportunity_identity_requires_versioned_source_id_and_attributed_dimensions() {
        let payload = serde_json::json!({
            "strategy_decision": {
                "live_worker_event_identity_version": 1,
                "live_worker_event_id": "strategy-insight:v1:source-a",
                "live_worker_episode_id": "episode-not-an-opportunity"
            }
        });
        assert_eq!(
            autotrader_funnel_opportunity_identity(
                &payload,
                "decision",
                "BTC-USDT",
                true,
                "live-momentum",
                true,
            ),
            Some(("strategy-insight:v1:source-a".into(), 1))
        );
        assert_eq!(
            autotrader_funnel_opportunity_identity(
                &payload,
                "strategy_evaluation",
                "BTC-USDT",
                true,
                "live-momentum",
                true,
            ),
            None
        );
        assert_eq!(
            autotrader_funnel_opportunity_identity(
                &payload,
                "decision",
                "BTC-USDT",
                true,
                "unattributed",
                true,
            ),
            None
        );

        let mut invalid = payload;
        invalid["strategy_decision"]["live_worker_event_identity_version"] = serde_json::json!(2);
        assert_eq!(
            autotrader_funnel_opportunity_identity(
                &invalid,
                "decision",
                "BTC-USDT",
                true,
                "live-momentum",
                true,
            ),
            None
        );
        invalid["strategy_decision"]["live_worker_event_identity_version"] = serde_json::json!(1);
        invalid["strategy_decision"]["live_worker_event_id"] =
            serde_json::json!("display-id-not-source-id");
        assert_eq!(
            autotrader_funnel_opportunity_identity(
                &invalid,
                "decision",
                "BTC-USDT",
                true,
                "live-momentum",
                true,
            ),
            None
        );
    }

    #[test]
    fn strategy_decision_details_keep_exact_primary_values_without_guessing_operator() {
        let payload = serde_json::json!({
            "status": "rejected",
            "strategy_decision": {
                "primary_metric_value": 97.5,
                "primary_level": 100.0,
                "primary_passed": false
            }
        });
        assert_eq!(
            autotrader_funnel_reason_code(&payload),
            "strategy_entry_gate"
        );
        let detail: serde_json::Value =
            serde_json::from_str(&autotrader_funnel_detail_json(&payload).0).unwrap();
        let measurement = detail["gates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|gate| gate["gateId"] == "strategy_entry_gate")
            .unwrap();
        assert_eq!(measurement["observed"], 97.5);
        assert_eq!(measurement["required"], 100.0);
        assert!(measurement["operator"].is_null());
        assert_eq!(measurement["status"], "failed");
    }

    #[test]
    fn structured_strategy_rejection_measurements_keep_canonical_gate_and_values() {
        let payload = serde_json::json!({
            "status": "rejected",
            "reason": "Range probability 0.350 is below 0.700",
            "entry_gate": {
                "gate_id": "range_probability_floor",
                "measurements": [{
                    "gateId": "range_probability_floor",
                    "observed": 0.35,
                    "operator": ">=",
                    "required": 0.70,
                    "unit": null,
                    "status": "failed"
                }]
            }
        });
        assert_eq!(
            autotrader_funnel_reason_code(&payload),
            "range_probability_floor"
        );
        let detail: serde_json::Value =
            serde_json::from_str(&autotrader_funnel_detail_json(&payload).0).unwrap();
        let measurement = detail["gates"].as_array().unwrap().first().unwrap();
        assert_eq!(measurement["gateId"], "range_probability_floor");
        assert_eq!(measurement["observed"], 0.35);
        assert_eq!(measurement["operator"], ">=");
        assert_eq!(measurement["required"], 0.70);
        assert_eq!(measurement["status"], "failed");
    }

    #[test]
    fn strategy_measurement_survives_autotrader_payload_and_funnel_persistence() {
        let entry_strategy = strategy::Strategy::LiveMomentum;
        let parameters = entry_strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let window_end_ms = current_window_end();
        let mut signal = strategy::Signal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 1.0,
            timestamp: (window_end_ms - 1) as u64,
            strategy_candidate: true,
            strategy: Some(entry_strategy.as_str().into()),
            market_regime: Some("trend".into()),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..Default::default()
        };
        signal.components.momentum_10s_percent = Some(-0.01);
        let input = strategy::StrategySignal::entry(&signal, &parameters);
        assert_eq!(
            entry_strategy.evaluate(&input).unwrap(),
            strategy::StrategyDecision::Reject
        );
        let measurements = entry_strategy.entry_rejection_gate_measurements(&input);
        let momentum_gate = measurements
            .iter()
            .find(|measurement| measurement.gate_id == "momentum_floor")
            .expect("Strategy should report its failed momentum gate");
        assert_eq!(momentum_gate.observed, Some(-0.01));
        assert_eq!(momentum_gate.operator, ">");
        assert_eq!(momentum_gate.status, "failed");
        assert_eq!(momentum_gate.unit.as_deref(), Some("percent"));

        let payload = auto_trader::auto_trader::test_support_strategy_rejection_audit_payload_with_gate_measurements(
            &signal,
            entry_strategy.as_str(),
            "Live strategy evaluator rejected the signal",
            (window_end_ms - 1) as u64,
            0.5,
            0.75,
            "live_worker",
            &measurements,
        );
        assert!(payload["entry_gate"].get("gate_id").is_none());
        assert_eq!(
            payload["entry_gate"]["measurements"]
                .as_array()
                .unwrap()
                .iter()
                .find(|measurement| measurement["gateId"] == "momentum_floor")
                .unwrap()["required"],
            momentum_gate.required
        );

        let path = unique_path("strategy-autotrader-insights-gate-chain");
        set_complete_from(&path, window_end_ms - 60 * 60 * 1_000).unwrap();
        write_funnel_source_row(&path, "decision-typed-live-momentum", &payload).unwrap();
        let detail = load_auto_trader_funnel_details_sync(
            &path,
            AutoTraderFunnelDetailQuery {
                window: "1h".into(),
                stage_family: Some("strategy_rejection".into()),
                symbol: Some("BTC-USDT".into()),
                symbol_unavailable: Some(false),
                strategy: Some("live-momentum".into()),
                strategy_unavailable: Some(false),
                reason_code: Some("momentum_floor".into()),
                before_timestamp_ms: None,
                before_decision_id: None,
                before_stage: None,
                limit: Some(10),
            },
        )
        .unwrap();
        assert_eq!(detail.total_count, 1);
        assert_eq!(detail.records.len(), 1);
        let persisted = &detail.records[0].detail["gates"];
        let persisted = persisted
            .as_array()
            .unwrap()
            .iter()
            .find(|measurement| measurement["gateId"] == "momentum_floor")
            .unwrap();
        assert_eq!(persisted["observed"], -0.01);
        assert_eq!(persisted["operator"], ">");
        assert_eq!(persisted["required"], momentum_gate.required);
        assert_eq!(persisted["unit"], "percent");
        assert_eq!(persisted["status"], "failed");
        remove_database(&path);
    }

    #[test]
    fn typed_strategy_gate_ids_group_and_persist_exact_measurements() {
        let path = unique_path("typed-strategy-gates");
        let window_end_ms = current_window_end();
        set_complete_from(&path, window_end_ms - 60 * 60 * 1_000).unwrap();
        let cases = [
            ("momentum_floor", 0.03, ">", 0.05, "percent"),
            ("trade_flow_imbalance_floor", 0.2, ">=", 0.3, "ratio"),
            ("trade_flow_price_confirmation", -0.01, ">", 0.0, "percent"),
            ("order_book_imbalance_floor", 0.1, ">=", 0.25, "ratio"),
            (
                "opposing_absorption_pressure_floor",
                0.25,
                ">=",
                0.4,
                "ratio",
            ),
            ("vwap_dislocation_floor", 3.0, ">=", 4.0, "bps"),
        ];

        for (gate_id, observed, operator, required, unit) in cases.iter() {
            let decision_id = format!("typed-gate-{gate_id}");
            let mut payload = rejection_payload(window_end_ms - 1, "BTC-USDT");
            payload["entry_gate"] = serde_json::json!({
                "measurements": [{
                    "gateId": gate_id,
                    "observed": observed,
                    "operator": operator,
                    "required": required,
                    "unit": unit,
                    "status": "failed"
                }]
            });
            assert_eq!(autotrader_funnel_reason_code(&payload), *gate_id);
            write_funnel_source_row(&path, &decision_id, &payload).unwrap();

            let detail = load_auto_trader_funnel_details_sync(
                &path,
                AutoTraderFunnelDetailQuery {
                    window: "1h".into(),
                    stage_family: Some("strategy_rejection".into()),
                    symbol: Some("BTC-USDT".into()),
                    symbol_unavailable: Some(false),
                    strategy: Some("live-momentum".into()),
                    strategy_unavailable: Some(false),
                    reason_code: Some((*gate_id).into()),
                    before_timestamp_ms: None,
                    before_decision_id: None,
                    before_stage: None,
                    limit: Some(10),
                },
            )
            .unwrap();
            assert_eq!(detail.total_count, 1, "typed reason group {gate_id}");
            assert_eq!(detail.records.len(), 1);
            let measurement = detail.records[0].detail["gates"].as_array().unwrap()[0].clone();
            assert_eq!(measurement["gateId"], *gate_id);
            assert_eq!(measurement["observed"], *observed);
            assert_eq!(measurement["operator"], *operator);
            assert_eq!(measurement["required"], *required);
            assert_eq!(measurement["unit"], *unit);
            assert_eq!(measurement["status"], "failed");
        }

        let db = SignalStore::open_audit_database_at(&path).unwrap();
        let grouped = db
            .prepare(
                "SELECT reason_code, record_count FROM auto_trader_funnel_minute_summary \
                 WHERE reason_code IN ('momentum_floor', 'trade_flow_imbalance_floor', \
                 'trade_flow_price_confirmation', 'order_book_imbalance_floor', \
                 'opposing_absorption_pressure_floor', 'vwap_dislocation_floor') \
                 ORDER BY reason_code",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(grouped.len(), cases.len());
        assert!(grouped.iter().all(|(_, count)| *count == 1));
        drop(db);
        remove_database(&path);
    }

    #[test]
    fn own_sma_typed_gates_group_failed_primary_and_preserve_exact_levels() {
        let path = unique_path("own-sma-gates");
        let window_end_ms = current_window_end();
        set_complete_from(&path, window_end_ms - 60 * 60 * 1_000).unwrap();
        for (gate_id, observed, required) in [
            ("own_primary_sma", 99.5, 100.0),
            ("own_secondary_sma", 98.0, 101.0),
        ] {
            let mut payload = rejection_payload(window_end_ms - 1, "BTC-USDT");
            payload["entry_gate"] = serde_json::json!({
                "measurements": [{
                    "gateId": gate_id,
                    "observed": observed,
                    "operator": ">",
                    "required": required,
                    "unit": null,
                    "status": "failed"
                }]
            });
            assert_eq!(autotrader_funnel_reason_code(&payload), gate_id);
            assert_eq!(
                autotrader_funnel_gate_measurements(&payload).0[0].unit,
                None
            );
            let decision_id = format!("own-sma-{gate_id}");
            write_funnel_source_row(&path, &decision_id, &payload).unwrap();

            let detail = load_auto_trader_funnel_details_sync(
                &path,
                AutoTraderFunnelDetailQuery {
                    window: "1h".into(),
                    stage_family: Some("strategy_rejection".into()),
                    symbol: Some("BTC-USDT".into()),
                    symbol_unavailable: Some(false),
                    strategy: Some("live-momentum".into()),
                    strategy_unavailable: Some(false),
                    reason_code: Some(gate_id.into()),
                    before_timestamp_ms: None,
                    before_decision_id: None,
                    before_stage: None,
                    limit: Some(10),
                },
            )
            .unwrap();
            assert_eq!(detail.total_count, 1, "typed SMA reason group {gate_id}");
            let measurement = &detail.records[0].detail["gates"][0];
            assert_eq!(measurement["gateId"], gate_id);
            assert_eq!(measurement["observed"], observed);
            assert_eq!(measurement["operator"], ">");
            assert_eq!(measurement["required"], required);
            assert!(measurement["unit"].is_null());
            assert_eq!(measurement["status"], "failed");
        }

        let db = SignalStore::open_audit_database_at(&path).unwrap();
        for gate_id in ["own_primary_sma", "own_secondary_sma"] {
            let count: i64 = db
                .query_row(
                    "SELECT SUM(record_count) FROM auto_trader_funnel_minute_summary
                     WHERE reason_code = ?1",
                    [gate_id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "persisted reason group {gate_id}");
        }
        drop(db);
        remove_database(&path);
    }

    #[test]
    fn unsupported_or_unavailable_typed_gates_are_not_guessed_from_text() {
        let unavailable = serde_json::json!({
            "status": "rejected",
            "reason": "momentum was 0.03 below 0.05",
            "entry_gate": {"measurements": [{
                "gateId": "momentum_floor",
                "observed": null,
                "operator": ">",
                "required": 0.05,
                "unit": "percent",
                "status": "unavailable"
            }]}
        });
        assert_eq!(autotrader_funnel_reason_code(&unavailable), "other");
        let detail: serde_json::Value =
            serde_json::from_str(&autotrader_funnel_detail_json(&unavailable).0).unwrap();
        let gate = &detail["gates"][0];
        assert_eq!(gate["gateId"], "momentum_floor");
        assert!(gate["observed"].is_null());
        assert_eq!(gate["status"], "unavailable");

        let unsupported = serde_json::json!({
            "status": "rejected",
            "reason": "momentum was 0.03 below 0.05",
            "entry_gate": {"measurements": [{
                "gateId": "future_unregistered_gate",
                "observed": 0.03,
                "operator": "<",
                "required": 0.05,
                "unit": "percent",
                "status": "failed"
            }]}
        });
        assert_eq!(autotrader_funnel_reason_code(&unsupported), "other");
        let detail: serde_json::Value =
            serde_json::from_str(&autotrader_funnel_detail_json(&unsupported).0).unwrap();
        assert!(detail["gates"].as_array().unwrap().is_empty());
    }

    #[test]
    fn funnel_rollups_are_idempotent_and_survive_database_reopen() {
        let path = unique_path("idempotent");
        let window_end_ms = current_window_end();
        let timestamp_ms = window_end_ms - 1;
        let complete_from_ms = window_end_ms - 60 * 60 * 1_000;
        set_complete_from(&path, complete_from_ms).unwrap();

        let first = rejection_payload(timestamp_ms, "BTC-USDT");
        write_funnel_source_row(&path, "decision-1", &first).unwrap();
        write_funnel_source_row(&path, "decision-1", &first).unwrap();

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let total: i64 = connection
            .query_row(
                "SELECT SUM(record_count) FROM auto_trader_funnel_minute_summary",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(total, 1, "replaying one source key must not double count");
        let retained: i64 = connection
            .query_row(
                "SELECT SUM(detail_available_count) FROM auto_trader_funnel_minute_summary",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retained, 1);
        drop(connection);

        let mut updated = first.clone();
        updated["entry_gate"]["checks"]["strength_pass"] = serde_json::json!(true);
        updated["entry_gate"]["checks"]["exploration_score_pass"] = serde_json::json!(false);
        assert_eq!(autotrader_funnel_reason_code(&updated), "raw_score_floor");
        write_funnel_source_row(&path, "decision-1", &updated).unwrap();

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let reason = connection
            .query_row(
                "SELECT reason_code, record_count FROM auto_trader_funnel_minute_summary",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(reason, ("raw_score_floor".to_owned(), 1));
        drop(connection);

        let detail = load_auto_trader_funnel_details_sync(
            &path,
            AutoTraderFunnelDetailQuery {
                window: "1h".into(),
                stage_family: Some("strategy_rejection".into()),
                symbol: Some("BTC-USDT".into()),
                symbol_unavailable: Some(false),
                strategy: Some("live-momentum".into()),
                strategy_unavailable: Some(false),
                reason_code: Some("raw_score_floor".into()),
                before_timestamp_ms: None,
                before_decision_id: None,
                before_stage: None,
                limit: Some(10),
            },
        )
        .unwrap();
        assert_eq!(detail.total_count, 1);
        assert_eq!(detail.detail_available_count, 1);
        assert_eq!(detail.records.len(), 1);
        assert_eq!(detail.records[0].decision_id, "decision-1");
        let raw_score_gate = detail.records[0].detail["gates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|gate| gate["gateId"] == "raw_score_floor")
            .unwrap();
        assert_eq!(raw_score_gate["observed"], 0.42);
        assert_eq!(raw_score_gate["operator"], ">=");
        assert_eq!(raw_score_gate["required"], 0.35);

        let restarted = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        assert_eq!(
            restarted.windows[0].capture_status,
            "stored_source_records_complete"
        );
        assert_eq!(
            restarted.windows[0]
                .stage_counts
                .iter()
                .find(|group| group.stage_family == "strategy_rejection")
                .unwrap()
                .count,
            1
        );
        remove_database(&path);
    }

    #[test]
    fn funnel_detail_page_and_group_response_are_bounded_and_explicitly_truncated() {
        let path = unique_path("limits");
        let window_end_ms = current_window_end();
        let timestamp_ms = window_end_ms - 1;
        set_complete_from(&path, window_end_ms - 60 * 60 * 1_000).unwrap();
        for index in 0..(AUTOTRADER_FUNNEL_GROUP_LIMIT + 3) {
            let symbol = format!("S{index:03}-USDT");
            let mut payload = rejection_payload(timestamp_ms, &symbol);
            payload["stage"] = serde_json::json!("decision");
            payload["status"] = serde_json::json!("selected");
            payload["reason"] = serde_json::Value::Null;
            payload["entry_gate"] = serde_json::json!({});
            write_funnel_source_row(&path, &format!("decision-{index:04}"), &payload).unwrap();
        }

        let snapshot = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        assert!(snapshot.windows[0].truncated);
        assert_eq!(
            snapshot.windows[0].symbol_counts.len(),
            AUTOTRADER_FUNNEL_GROUP_LIMIT
        );
        assert_eq!(
            snapshot.windows[0]
                .omitted_groups_by_dimension
                .get("symbol"),
            Some(&3)
        );

        let detail = load_auto_trader_funnel_details_sync(
            &path,
            AutoTraderFunnelDetailQuery {
                window: "1h".into(),
                stage_family: Some("decision".into()),
                symbol: None,
                symbol_unavailable: Some(false),
                strategy: Some("live-momentum".into()),
                strategy_unavailable: Some(false),
                reason_code: Some("none".into()),
                before_timestamp_ms: None,
                before_decision_id: None,
                before_stage: None,
                limit: Some(usize::MAX),
            },
        )
        .unwrap();
        assert_eq!(detail.total_count, AUTOTRADER_FUNNEL_GROUP_LIMIT as u64 + 3);
        assert_eq!(detail.records.len(), AUTOTRADER_FUNNEL_DETAIL_PAGE_LIMIT);
        assert!(detail.truncated);
        assert!(detail.next_cursor.is_some());
        assert!(detail
            .records
            .iter()
            .all(|record| record.detail.to_string().len() <= AUTOTRADER_FUNNEL_MAX_DETAIL_BYTES));
        remove_database(&path);
    }

    #[test]
    fn funnel_windows_keep_audit_stage_populations_separate() {
        let path = unique_path("windows");
        let window_end_ms = current_window_end();
        set_complete_from(&path, window_end_ms - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS).unwrap();
        let samples = [
            ("decision", "decision-1", window_end_ms - 30 * 60_000),
            ("entry", "entry-1", window_end_ms - 12 * 60 * 60_000),
            ("exit:stop:1", "exit-1", window_end_ms - 48 * 60 * 60_000),
        ];
        for (stage, decision_id, timestamp_ms) in samples {
            let mut payload = rejection_payload(timestamp_ms, "BTC-USDT");
            payload["stage"] = serde_json::json!(stage);
            payload["status"] = serde_json::json!("selected");
            payload["reason"] = serde_json::Value::Null;
            payload["entry_gate"] = serde_json::json!({});
            write_funnel_source_row(&path, decision_id, &payload).unwrap();
        }

        let snapshot = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        let one_hour = &snapshot.windows[0];
        let one_day = &snapshot.windows[1];
        let seven_days = &snapshot.windows[2];
        assert_eq!(
            one_hour.window_end_ms - one_hour.window_start_ms,
            60 * 60 * 1_000
        );
        assert_eq!(
            one_day.window_end_ms - one_day.window_start_ms,
            24 * 60 * 60 * 1_000
        );
        assert_eq!(
            seven_days.window_end_ms - seven_days.window_start_ms,
            7 * 24 * 60 * 60 * 1_000
        );
        assert_eq!(one_hour.capture_status, "stored_source_records_complete");
        assert_eq!(
            one_hour
                .stage_counts
                .iter()
                .map(|row| row.count)
                .sum::<u64>(),
            1
        );
        assert_eq!(
            one_day
                .stage_counts
                .iter()
                .map(|row| row.count)
                .sum::<u64>(),
            2
        );
        assert_eq!(
            seven_days
                .stage_counts
                .iter()
                .map(|row| row.count)
                .sum::<u64>(),
            3
        );
        assert_eq!(
            seven_days
                .stage_counts
                .iter()
                .find(|row| row.stage_family == "exit")
                .unwrap()
                .count,
            1
        );
        assert_eq!(snapshot.upstream_completeness, "unknown");
        assert!(
            snapshot
                .stage_definitions
                .iter()
                .all(|definition| definition.supported)
        );
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let plan = connection
            .prepare(
                "EXPLAIN QUERY PLAN SELECT SUM(record_count)
                 FROM auto_trader_funnel_minute_summary
                 WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2
                 GROUP BY stage_family",
            )
            .unwrap()
            .query_map(
                params![window_end_ms - 7 * 86_400_000, window_end_ms],
                |row| row.get::<_, String>(3),
            )
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
            .join(" ");
        assert!(plan.contains("auto_trader_funnel_summary_minute"), "{plan}");
        drop(connection);
        remove_database(&path);
    }

    #[test]
    fn funnel_snapshot_handles_67299_opportunities_with_bounded_summary_scans() {
        const OPPORTUNITY_COUNT: usize = 67_299;
        const MINUTES: usize = 60;
        const SYMBOLS: usize = 4;
        let path = unique_path("scale");
        let window_end_ms = current_window_end();
        set_complete_from(&path, window_end_ms - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS).unwrap();
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        let mut per_minute_symbol = [[0_i64; SYMBOLS]; MINUTES];
        {
            let mut insert = transaction
                .prepare(
                    "INSERT INTO auto_trader_funnel_opportunity_minute (
                       minute_start_ms, stage_family, symbol, symbol_available,
                       strategy, strategy_available, reason_code, opportunity_id,
                       opportunity_identity_version, source_event_count
                     ) VALUES (?1, 'strategy_rejection', ?2, 1, 'live-momentum', 1,
                               'strength_floor', ?3, 1, 1)",
                )
                .unwrap();
            for index in 0..OPPORTUNITY_COUNT {
                let minute = index % MINUTES;
                let symbol = index % SYMBOLS;
                let minute_start = window_end_ms - (MINUTES as i64 - minute as i64) * 60_000;
                let symbol_name = format!("S{symbol}-USDT");
                let opportunity_id = format!("strategy-insight:v1:scale-{index}");
                insert
                    .execute(params![minute_start, symbol_name, opportunity_id])
                    .unwrap();
                per_minute_symbol[minute][symbol] += 1;
            }
        }
        {
            let mut insert = transaction
                .prepare(
                    "INSERT INTO auto_trader_funnel_minute_summary (
                       minute_start_ms, stage_family, symbol, symbol_available,
                       strategy, strategy_available, reason_code, record_count,
                       detail_available_count, detail_unavailable_count,
                       detail_truncated_count, opportunity_identity_available_count
                     ) VALUES (?1, 'strategy_rejection', ?2, 1, 'live-momentum', 1,
                               'strength_floor', ?3, ?3, 0, 0, ?3)",
                )
                .unwrap();
            for (minute, symbols) in per_minute_symbol.iter().enumerate() {
                let minute_start = window_end_ms - (MINUTES as i64 - minute as i64) * 60_000;
                for (symbol, count) in symbols.iter().enumerate().filter(|(_, count)| **count > 0) {
                    insert
                        .execute(params![minute_start, format!("S{symbol}-USDT"), count])
                        .unwrap();
                }
            }
        }
        transaction.commit().unwrap();

        let started = std::time::Instant::now();
        let snapshot = load_auto_trader_funnel_snapshot_sync_at(&path, window_end_ms).unwrap();
        let elapsed = started.elapsed();
        let seven_days = &snapshot.windows[2];
        let rejection = seven_days
            .stage_counts
            .iter()
            .find(|group| group.stage_family == "strategy_rejection")
            .unwrap();
        assert_eq!(rejection.count, OPPORTUNITY_COUNT as u64);
        assert_eq!(
            rejection.known_distinct_opportunity_count,
            Some(OPPORTUNITY_COUNT as u64)
        );
        assert_eq!(seven_days.symbol_counts.len(), SYMBOLS);
        assert_eq!(
            seven_days
                .symbol_counts
                .iter()
                .map(|group| group.known_distinct_opportunity_count.unwrap_or_default())
                .sum::<u64>(),
            OPPORTUNITY_COUNT as u64
        );
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "67,299-event snapshot exceeded the 5s Insights request deadline: {elapsed:?}"
        );
        remove_database(&path);
    }

    #[test]
    fn funnel_shared_window_materialization_preserves_repeated_identity_counts() {
        let path = unique_path("shared-window-identities");
        let window_end_ms = current_window_end();
        set_complete_from(&path, window_end_ms - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS).unwrap();
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        let memberships = [
            (1, "BTC-USDT", "momentum", "strength_floor", "shared"),
            (1, "BTC-USDT", "momentum", "strength_floor", "recent-only"),
            (2, "BTC-USDT", "momentum", "strength_floor", "shared"),
            (2, "ETH-USDT", "breakout", "volatility_gate", "shared"),
            (120, "BTC-USDT", "momentum", "strength_floor", "shared"),
            (120, "ETH-USDT", "breakout", "volatility_gate", "day-only"),
            (2_880, "BTC-USDT", "momentum", "strength_floor", "shared"),
            (
                2_880,
                "BTC-USDT",
                "momentum",
                "daily_trend_gate",
                "week-only",
            ),
        ];
        {
            let mut insert = transaction
                .prepare(
                    "INSERT INTO auto_trader_funnel_opportunity_minute (
                       minute_start_ms, stage_family, symbol, symbol_available,
                       strategy, strategy_available, reason_code, opportunity_id,
                       opportunity_identity_version, source_event_count
                     ) VALUES (?1, 'strategy_rejection', ?2, 1, ?3, 1, ?4, ?5, 1, 1)",
                )
                .unwrap();
            for (minutes_ago, symbol, strategy, reason, opportunity_id) in memberships {
                let minute_start = window_end_ms - minutes_ago * 60_000;
                insert
                    .execute(params![
                        minute_start,
                        symbol,
                        strategy,
                        reason,
                        format!("id:{opportunity_id}")
                    ])
                    .unwrap();
            }
        }
        {
            let mut insert = transaction
                .prepare(
                    "INSERT INTO auto_trader_funnel_minute_summary (
                       minute_start_ms, stage_family, symbol, symbol_available,
                       strategy, strategy_available, reason_code, record_count,
                       detail_available_count, detail_unavailable_count,
                       detail_truncated_count, opportunity_identity_available_count
                     ) VALUES (?1, 'strategy_rejection', ?2, 1, ?3, 1, ?4, ?5, ?5, 0, 0, ?5)",
                )
                .unwrap();
            let mut counts = BTreeMap::new();
            for (minutes_ago, symbol, strategy, reason, _) in memberships {
                *counts
                    .entry((minutes_ago, symbol, strategy, reason))
                    .or_insert(0_i64) += 1;
            }
            for ((minutes_ago, symbol, strategy, reason), count) in counts {
                insert
                    .execute(params![
                        window_end_ms - minutes_ago * 60_000,
                        symbol,
                        strategy,
                        reason,
                        count
                    ])
                    .unwrap();
            }
        }
        transaction.commit().unwrap();
        drop(connection);

        let snapshot = load_auto_trader_funnel_snapshot_sync(&path).unwrap();
        let identity_count = |groups: &[AutoTraderFunnelGroupCount], symbol: Option<&str>| {
            groups
                .iter()
                .find(|group| {
                    group.stage_family == "strategy_rejection" && group.symbol.as_deref() == symbol
                })
                .and_then(|group| group.known_distinct_opportunity_count)
                .unwrap()
        };
        let stage_count = |window_index: usize| {
            snapshot.windows[window_index]
                .stage_counts
                .iter()
                .find(|group| group.stage_family == "strategy_rejection")
                .unwrap()
                .known_distinct_opportunity_count
                .unwrap()
        };
        let stage_event_count = |window_index: usize| {
            snapshot.windows[window_index]
                .stage_counts
                .iter()
                .find(|group| group.stage_family == "strategy_rejection")
                .unwrap()
                .count
        };
        assert_eq!(stage_count(0), 3);
        assert_eq!(stage_count(1), 4);
        assert_eq!(stage_count(2), 5);
        assert_eq!(stage_event_count(0), 4);
        assert_eq!(stage_event_count(1), 6);
        assert_eq!(stage_event_count(2), 8);
        assert_eq!(
            identity_count(&snapshot.windows[0].symbol_counts, Some("BTC-USDT")),
            2
        );
        assert_eq!(
            identity_count(&snapshot.windows[0].symbol_counts, Some("ETH-USDT")),
            1
        );
        assert_eq!(
            identity_count(&snapshot.windows[1].symbol_counts, Some("BTC-USDT")),
            2
        );
        assert_eq!(
            identity_count(&snapshot.windows[1].symbol_counts, Some("ETH-USDT")),
            2
        );
        assert_eq!(
            identity_count(&snapshot.windows[2].symbol_counts, Some("BTC-USDT")),
            3
        );
        assert_eq!(
            identity_count(&snapshot.windows[2].symbol_counts, Some("ETH-USDT")),
            2
        );
        assert_eq!(
            snapshot.windows[0]
                .symbol_strategy_counts
                .iter()
                .find(|group| {
                    group.stage_family == "strategy_rejection"
                        && group.symbol.as_deref() == Some("BTC-USDT")
                        && group.strategy.as_deref() == Some("momentum")
                })
                .unwrap()
                .known_distinct_opportunity_count,
            Some(2)
        );
        assert_eq!(
            snapshot.windows[0]
                .reason_counts
                .iter()
                .find(|group| group.reason_code.as_deref() == Some("strength_floor"))
                .unwrap()
                .known_distinct_opportunity_count,
            Some(2)
        );
        assert_eq!(
            snapshot.windows[2].opportunity_identity_capture_status,
            "stored_source_records_complete"
        );
        remove_database(&path);
    }

    #[test]
    fn funnel_seven_day_identity_limit_fails_closed_without_heap_identity_sets() {
        let path = unique_path("seven-day-cap");
        let window_end_ms = current_window_end();
        let complete_from_ms = window_end_ms - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS;
        set_complete_from(&path, complete_from_ms).unwrap();
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        let mut per_minute_count =
            vec![0_i64; (AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS / 60_000) as usize];
        {
            let mut insert = transaction
                .prepare(
                    "INSERT INTO auto_trader_funnel_opportunity_minute (
                       minute_start_ms, stage_family, symbol, symbol_available,
                       strategy, strategy_available, reason_code, opportunity_id,
                       opportunity_identity_version, source_event_count
                     ) VALUES (?1, 'strategy_rejection', 'BTC-USDT', 1,
                               'live-momentum', 1, 'strength_floor', ?2, 1, 1)",
                )
                .unwrap();
            for index in 0..=AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT {
                let minute = index as usize % per_minute_count.len();
                let minute_start = complete_from_ms + minute as i64 * 60_000;
                insert
                    .execute(params![
                        minute_start,
                        format!("strategy-insight:v1:seven-day-{index}")
                    ])
                    .unwrap();
                per_minute_count[minute] += 1;
            }
        }
        {
            let mut insert = transaction
                .prepare(
                    "INSERT INTO auto_trader_funnel_minute_summary (
                       minute_start_ms, stage_family, symbol, symbol_available,
                       strategy, strategy_available, reason_code, record_count,
                       detail_available_count, detail_unavailable_count,
                       detail_truncated_count, opportunity_identity_available_count
                     ) VALUES (?1, 'strategy_rejection', 'BTC-USDT', 1,
                               'live-momentum', 1, 'strength_floor', ?2, ?2, 0, 0, ?2)",
                )
                .unwrap();
            for (minute, count) in per_minute_count
                .iter()
                .enumerate()
                .filter(|(_, count)| **count > 0)
            {
                insert
                    .execute(params![complete_from_ms + minute as i64 * 60_000, count])
                    .unwrap();
            }
        }
        transaction.commit().unwrap();

        let seeded_summary = connection
            .query_row(
                "SELECT SUM(record_count) FROM auto_trader_funnel_minute_summary
                 WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2",
                params![complete_from_ms, window_end_ms],
                |row| row.get::<_, Option<i64>>(0),
            )
            .unwrap()
            .unwrap_or_default();
        assert_eq!(
            seeded_summary,
            (AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT + 1) as i64,
            "the deterministic fixture must seed all weekly source rows"
        );
        let seeded_minutes = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_minute_summary
                 WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2",
                params![complete_from_ms, window_end_ms],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
        assert_eq!(
            seeded_minutes,
            per_minute_count.len() as i64,
            "the deterministic fixture must cover every weekly minute"
        );

        let started = std::time::Instant::now();
        let snapshot = load_auto_trader_funnel_snapshot_sync_at(&path, window_end_ms).unwrap();
        let elapsed = started.elapsed();
        let seven_days = &snapshot.windows[2];
        let rejection = seven_days
            .stage_counts
            .iter()
            .find(|group| group.stage_family == "strategy_rejection")
            .unwrap();
        assert_eq!(
            rejection.count,
            (AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT + 1) as u64
        );
        assert_eq!(seven_days.capture_status, "stored_source_records_complete");
        assert_eq!(seven_days.opportunity_identity_capture_status, "partial");
        assert_eq!(rejection.known_distinct_opportunity_count, None);
        assert_eq!(rejection.opportunity_identity_status, "partial");
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "over-cap 7d snapshot took {elapsed:?}"
        );
        remove_database(&path);
    }

    #[test]
    fn shared_membership_materialization_uses_the_minute_range_index_and_cap() {
        let path = unique_path("membership-limit-plan");
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let mut statement = connection
            .prepare(
                "EXPLAIN QUERY PLAN
                 SELECT minute_start_ms, stage_family, symbol, symbol_available,
                        strategy, strategy_available, reason_code, opportunity_id
                 FROM auto_trader_funnel_opportunity_minute
                 WHERE minute_start_ms >= ?1 AND minute_start_ms < ?2
                 ORDER BY minute_start_ms DESC
                 LIMIT ?3",
            )
            .unwrap();
        let details = statement
            .query_map(
                params![
                    0_i64,
                    AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS,
                    AUTOTRADER_FUNNEL_OPPORTUNITY_ROW_LIMIT
                ],
                |row| row.get::<_, String>(3),
            )
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            details.iter().any(|detail| detail.contains("SEARCH")),
            "{details:?}"
        );
        assert!(
            details
                .iter()
                .all(|detail| !detail.contains("SCAN auto_trader_funnel_opportunity_minute")),
            "{details:?}"
        );
        drop(statement);
        drop(connection);
        remove_database(&path);
    }

    #[test]
    fn funnel_retention_prunes_only_compact_data_not_raw_audit_rows() {
        let path = unique_path("retention");
        let event_minute = current_window_end() - 2 * 60_000;
        let timestamp_ms = event_minute + 1;
        let payload = rejection_payload(timestamp_ms, "BTC-USDT");
        write_funnel_source_row(&path, "decision-retention", &payload).unwrap();

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        prune_auto_trader_funnel_storage(
            &transaction,
            event_minute + AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS + 2 * AUTOTRADER_FUNNEL_MINUTE_MS,
        )
        .unwrap();
        transaction.commit().unwrap();
        let raw_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| {
                row.get(0)
            })
            .unwrap();
        let detail_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_event_detail",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let summary_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_minute_summary",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(raw_count, 1);
        assert_eq!(detail_count, 0);
        assert_eq!(summary_count, 0);
        drop(connection);
        remove_database(&path);
    }

    #[tokio::test]
    async fn audit_writer_persists_raw_event_and_funnel_rollup_atomically() {
        let path = unique_path("writer");
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let (writer, receiver) = mpsc::channel(4);
        let writer_task =
            tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));
        let timestamp_ms = current_window_end() - 1;
        let payload = rejection_payload(timestamp_ms, "BTC-USDT");
        let (ack, response) = oneshot::channel();
        writer
            .send(WriteRequest {
                operation: WriteOperation::Audit {
                    decision_id: "writer-event-1".into(),
                    stage: "strategy_rejection".into(),
                    timestamp: timestamp_ms,
                    symbol: "BTC-USDT".into(),
                    payload: serde_json::to_vec(&payload).unwrap(),
                },
                ack,
            })
            .await
            .unwrap();
        response.await.unwrap().unwrap();
        drop(writer);
        writer_task.await.unwrap();

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let raw_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| {
                row.get(0)
            })
            .unwrap();
        let summary: (i64, i64, String) = connection
            .query_row(
                "SELECT record_count, detail_available_count, reason_code
                 FROM auto_trader_funnel_minute_summary",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        let detail_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_event_detail",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(raw_count, 1);
        assert_eq!(summary, (1, 1, "strength_floor".into()));
        assert_eq!(detail_count, 1);
        drop(connection);
        remove_database(&path);
    }

    #[tokio::test]
    async fn audit_batch_commit_and_lost_ack_retry_keep_raw_and_funnel_counts_idempotent() {
        let path = unique_path("batch-writer");
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let (writer, receiver) = mpsc::channel(4);
        let writer_task =
            tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));
        let timestamp_ms = current_window_end() - 1;
        let records = ["BTC-USDT", "ETH-USDT"]
            .into_iter()
            .enumerate()
            .map(|(index, symbol)| {
                let decision_id = format!("batch-event-{index}");
                let mut payload = rejection_payload(timestamp_ms, symbol);
                payload["decision_id"] = serde_json::json!(decision_id);
                AuditWriteRecord {
                    decision_id,
                    stage: "strategy_rejection".into(),
                    timestamp: timestamp_ms,
                    symbol: symbol.into(),
                    payload: serde_json::to_vec(&payload).unwrap(),
                }
            })
            .collect::<Vec<_>>();
        for _ in 0..2 {
            let (ack, response) = oneshot::channel();
            writer
                .send(WriteRequest {
                    operation: WriteOperation::AuditBatch(records.clone()),
                    ack,
                })
                .await
                .unwrap();
            response.await.unwrap().unwrap();
        }
        drop(writer);
        writer_task.await.unwrap();

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let raw_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| row.get(0))
            .unwrap();
        let (summary_count, detail_count): (i64, i64) = connection
            .query_row(
                "SELECT COALESCE(SUM(record_count), 0),
                        COALESCE(SUM(detail_available_count), 0)
                 FROM auto_trader_funnel_minute_summary",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let stored_details: i64 = connection
            .query_row("SELECT COUNT(*) FROM auto_trader_funnel_event_detail", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(raw_count, 2);
        assert_eq!((summary_count, detail_count, stored_details), (2, 2, 2));
        drop(connection);
        remove_database(&path);
    }

    #[tokio::test]
    async fn funnel_retention_runs_on_maintenance_not_each_write_batch() {
        let path = unique_path("audit-maintenance");
        let now = current_window_end();
        let stale_timestamp = now - AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS - 1;
        write_funnel_source_row(
            &path,
            "stale-rejection",
            &rejection_payload(stale_timestamp, "BTC-USDT"),
        )
        .unwrap();
        // Do not use open_audit_database_at here: its startup maintenance is
        // intentionally allowed to prune before the periodic writer starts.
        let connection = Connection::open(&path).unwrap();
        let (writer, receiver) = mpsc::channel(4);
        let writer_task =
            tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));

        let timestamp_ms = now - 1;
        let payload = rejection_payload(timestamp_ms, "BTC-USDT");
        let (ack, response) = oneshot::channel();
        writer
            .send(WriteRequest {
                operation: WriteOperation::Audit {
                    decision_id: "fresh-rejection".into(),
                    stage: "strategy_rejection".into(),
                    timestamp: timestamp_ms,
                    symbol: "BTC-USDT".into(),
                    payload: serde_json::to_vec(&payload).unwrap(),
                },
                ack,
            })
            .await
            .unwrap();
        response.await.unwrap().unwrap();

        let check_path = path.clone();
        let stale_before_maintenance = tokio::task::spawn_blocking(move || {
            let connection = Connection::open(check_path).unwrap();
            connection
                .query_row(
                    "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='stale-rejection'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(stale_before_maintenance, 1);

        let (ack, response) = oneshot::channel();
        writer
            .send(WriteRequest {
                operation: WriteOperation::AuditMaintenance,
                ack,
            })
            .await
            .unwrap();
        response.await.unwrap().unwrap();
        drop(writer);
        writer_task.await.unwrap();

        let connection = Connection::open(&path).unwrap();
        let stale_raw_after_maintenance: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='stale-rejection'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let fresh_after_maintenance: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='fresh-rejection'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let stale_details: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_event_detail WHERE decision_id='stale-rejection'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            stale_raw_after_maintenance, 1,
            "funnel maintenance must not own strategy rejection raw retention"
        );
        assert_eq!(fresh_after_maintenance, 1);
        assert_eq!(stale_details, 0);
        drop(connection);
        remove_database(&path);
    }

    #[tokio::test]
    async fn strategy_rejection_retention_runs_on_serialized_audit_writer() {
        let path = unique_path("strategy-rejection-retention");
        let now = current_window_end();
        let cutoff = now - STRATEGY_REJECTION_AUDIT_RETENTION_MS as i64;
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        for (decision_id, timestamp) in [
            ("stale-rejection", cutoff - 1),
            ("fresh-rejection", cutoff + 60_000),
            ("old-decision", cutoff - 1),
        ] {
            let payload = rejection_payload(timestamp, "BTC-USDT");
            connection
                .execute(
                    "INSERT INTO auto_trader_audit(decision_id, stage, timestamp, symbol, payload)
                     VALUES (?1, ?2, ?3, 'BTC-USDT', ?4)",
                    params![
                        decision_id,
                        if decision_id == "old-decision" {
                            "decision"
                        } else {
                            "strategy_rejection"
                        },
                        timestamp,
                        serde_json::to_vec(&payload).unwrap(),
                    ],
                )
                .unwrap();
        }
        drop(connection);

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let (writer, receiver) = mpsc::channel(2);
        let writer_task =
            tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));
        let (ack, response) = oneshot::channel();
        writer
            .send(WriteRequest {
                operation: WriteOperation::StrategyRejectionRetention,
                ack,
            })
            .await
            .unwrap();
        response.await.unwrap().unwrap();
        drop(writer);
        writer_task.await.unwrap();

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let stale_rejections: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='stale-rejection'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let fresh_rejections: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='fresh-rejection'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let old_decisions: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='old-decision'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stale_rejections, 0);
        assert_eq!(fresh_rejections, 1);
        assert_eq!(old_decisions, 1);
        drop(connection);
        remove_database(&path);
    }

    async fn run_daily_audit_retention(path: &PathBuf) {
        let connection = SignalStore::open_audit_database_at(path).unwrap();
        let (writer, receiver) = mpsc::channel(2);
        let writer_task =
            tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));
        let (ack, response) = oneshot::channel();
        writer
            .send(WriteRequest {
                operation: WriteOperation::AuditDailyRetention,
                ack,
            })
            .await
            .unwrap();
        response.await.unwrap().unwrap();
        drop(writer);
        writer_task.await.unwrap();
    }

    #[tokio::test]
    async fn daily_audit_retention_survives_writer_restart_without_double_counting() {
        const DAY_MS: i64 = 86_400_000;
        const RETENTION_DAYS: i64 = 90;
        let path = unique_path("daily-audit-retention-restart");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        let today_start = now.div_euclid(DAY_MS) * DAY_MS;
        let cutoff = today_start - RETENTION_DAYS * DAY_MS;
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        for (decision_id, timestamp) in [
            ("old-decision", cutoff - 1),
            ("current-decision", cutoff + DAY_MS),
        ] {
            connection
                .execute(
                    "INSERT INTO auto_trader_audit(decision_id, stage, timestamp, symbol, payload) VALUES (?1, 'decision', ?2, 'BTC-USDT', X'01')",
                    params![decision_id, timestamp],
                )
                .unwrap();
        }
        drop(connection);

        // First writer run compacts and deletes atomically; the restarted
        // writer may safely retry without incrementing the summary twice.
        run_daily_audit_retention(&path).await;
        run_daily_audit_retention(&path).await;
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let rows: i64 = connection
            .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| row.get(0))
            .unwrap();
        let old_detail: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='old-decision'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let current_detail: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_audit WHERE decision_id='current-decision'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let summary_count: i64 = connection
            .query_row(
                "SELECT record_count FROM auto_trader_audit_daily_summary WHERE day_start_ms=?1 AND stage='decision' AND symbol='BTC-USDT'",
                [(cutoff - 1).div_euclid(DAY_MS) * DAY_MS],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1);
        assert_eq!(old_detail, 0);
        assert_eq!(current_detail, 1);
        assert_eq!(summary_count, 1);
        drop(connection);
        remove_database(&path);
    }

    #[tokio::test]
    async fn concurrent_audit_burst_is_bounded_acknowledged_and_lossless() {
        const EVENTS: usize = 512;
        const PRODUCERS: usize = 16;
        let path = unique_path("audit-concurrent-burst");
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let (writer, receiver) = mpsc::channel(32);
        let writer_task =
            tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));
        let timestamp_ms = current_window_end() - 1;
        let started = std::time::Instant::now();
        let mut producers = tokio::task::JoinSet::new();
        for producer in 0..PRODUCERS {
            let writer = writer.clone();
            producers.spawn(async move {
                let mut acknowledged = 0;
                for index in (producer..EVENTS).step_by(PRODUCERS) {
                    let decision_id = format!("burst-{index}");
                    let payload = rejection_payload(timestamp_ms, "BTC-USDT");
                    let (ack, response) = oneshot::channel();
                    writer
                        .send(WriteRequest {
                            operation: WriteOperation::Audit {
                                decision_id,
                                stage: "strategy_rejection".to_owned(),
                                timestamp: timestamp_ms,
                                symbol: "BTC-USDT".to_owned(),
                                payload: serde_json::to_vec(&payload).unwrap(),
                            },
                            ack,
                        })
                        .await
                        .unwrap();
                    response.await.unwrap().unwrap();
                    acknowledged += 1;
                }
                acknowledged
            });
        }
        let mut acknowledged = 0;
        while let Some(result) = producers.join_next().await {
            acknowledged += result.unwrap();
        }
        drop(writer);
        writer_task.await.unwrap();
        let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;
        let connection = Connection::open(&path).unwrap();
        let stored: i64 = connection
            .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| row.get(0))
            .unwrap();
        assert_eq!(acknowledged, EVENTS);
        assert_eq!(stored, EVENTS as i64);
        eprintln!(
            "INSIGHTS_AUDIT_BURST producers={PRODUCERS} events={EVENTS} queue_capacity=32 acknowledged={acknowledged} persisted={stored} dropped=0 elapsed_ms={elapsed_ms:.3}"
        );
        drop(connection);
        remove_database(&path);
    }

    #[tokio::test]
    async fn audit_transaction_failure_preserves_prior_state_and_retry_is_idempotent() {
        async fn submit(
            writer: &mpsc::Sender<WriteRequest>,
            decision_id: &str,
            payload: &serde_json::Value,
        ) -> std::result::Result<(), String> {
            let stage = payload["stage"].as_str().unwrap();
            let timestamp = payload["timestamp"].as_i64().unwrap();
            let symbol = payload["symbol"].as_str().unwrap_or_default();
            let (ack, response) = oneshot::channel();
            writer
                .send(WriteRequest {
                    operation: WriteOperation::Audit {
                        decision_id: decision_id.to_owned(),
                        stage: stage.to_owned(),
                        timestamp,
                        symbol: symbol.to_owned(),
                        payload: serde_json::to_vec(payload).unwrap(),
                    },
                    ack,
                })
                .await
                .map_err(|error| error.to_string())?;
            response.await.map_err(|error| error.to_string())?
        }

        let path = unique_path("audit-writer-failure-recovery");
        let timestamp_ms = current_window_end() - 1;
        set_complete_from(
            &path,
            timestamp_ms.saturating_sub(AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS),
        )
        .unwrap();
        let mut original = rejection_payload(timestamp_ms, "BTC-USDT");
        original["strategy_decision"] = serde_json::json!({
            "live_worker_event_identity_version": 1,
            "live_worker_event_id": "strategy-insight:v1:before-failure"
        });
        let mut replacement = rejection_payload(timestamp_ms, "ETH-USDT");
        replacement["strategy_decision"] = serde_json::json!({
            "live_worker_event_identity_version": 1,
            "live_worker_event_id": "strategy-insight:v1:after-recovery"
        });

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let (writer, receiver) = mpsc::channel(4);
        let writer_task =
            tokio::task::spawn_blocking(move || run_database_writer(connection, receiver));
        submit(&writer, "stable-decision-id", &original)
            .await
            .expect("initial durable audit write succeeds");

        let failpoint = Connection::open(&path).unwrap();
        failpoint
            .execute_batch(
                "CREATE TRIGGER fail_audit_funnel_insert
                 BEFORE INSERT ON auto_trader_funnel_minute_summary
                 BEGIN SELECT RAISE(ABORT, 'injected audit store failure'); END;",
            )
            .unwrap();

        let failure = submit(&writer, "stable-decision-id", &replacement).await;
        let error_count = if failure.is_err() { 1 } else { 0 };
        assert_eq!(error_count, 1, "one request receives one error");
        assert!(
            failure
                .unwrap_err()
                .contains("injected audit store failure")
        );

        let raw_payload: Vec<u8> = failpoint
            .query_row(
                "SELECT payload FROM auto_trader_audit
                 WHERE decision_id = 'stable-decision-id' AND stage = 'strategy_rejection'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            decode_auto_trader_audit_payload(&raw_payload).unwrap(),
            original
        );
        let mut summary_statement = failpoint
            .prepare("SELECT symbol FROM auto_trader_funnel_minute_summary ORDER BY symbol")
            .unwrap();
        let persisted_symbols: Vec<String> = summary_statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(persisted_symbols, vec!["BTC-USDT".to_owned()]);
        drop(summary_statement);
        let event_detail_count: i64 = failpoint
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_event_detail
                 WHERE decision_id = 'stable-decision-id'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let opportunity_count: i64 = failpoint
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_opportunity_minute
                 WHERE opportunity_id = 'strategy-insight:v1:before-failure'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(event_detail_count, 1);
        assert_eq!(opportunity_count, 1);

        failpoint
            .execute_batch("DROP TRIGGER fail_audit_funnel_insert")
            .unwrap();
        submit(&writer, "stable-decision-id", &replacement)
            .await
            .expect("retry succeeds after storage recovery");
        submit(&writer, "stable-decision-id", &replacement)
            .await
            .expect("duplicate replay is acknowledged idempotently");

        let raw_count: i64 = failpoint
            .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| {
                row.get(0)
            })
            .unwrap();
        let current_payload: Vec<u8> = failpoint
            .query_row(
                "SELECT payload FROM auto_trader_audit
                 WHERE decision_id = 'stable-decision-id' AND stage = 'strategy_rejection'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut summary_statement = failpoint
            .prepare("SELECT symbol FROM auto_trader_funnel_minute_summary ORDER BY symbol")
            .unwrap();
        let persisted_symbols: Vec<String> = summary_statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        drop(summary_statement);
        let detail_count: i64 = failpoint
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_event_detail
                 WHERE decision_id = 'stable-decision-id'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let opportunity_count: i64 = failpoint
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_opportunity_minute
                 WHERE opportunity_id = 'strategy-insight:v1:after-recovery'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(raw_count, 1);
        assert_eq!(
            decode_auto_trader_audit_payload(&current_payload).unwrap(),
            replacement
        );
        assert_eq!(persisted_symbols, vec!["ETH-USDT".to_owned()]);
        assert_eq!(detail_count, 1);
        assert_eq!(opportunity_count, 1);

        drop(failpoint);
        drop(writer);
        writer_task.await.unwrap();
        remove_database(&path);
    }

    #[test]
    fn replacing_audit_event_reconciles_only_its_exact_funnel_dimensions() {
        let path = unique_path("audit-replacement-exact-cleanup");
        let timestamp_ms = current_window_end() - 1;
        set_complete_from(
            &path,
            timestamp_ms.saturating_sub(AUTOTRADER_FUNNEL_DETAIL_RETENTION_MS),
        )
        .unwrap();

        let mut replaced = rejection_payload(timestamp_ms, "BTC-USDT");
        replaced["strategy_decision"] = serde_json::json!({
            "live_worker_event_identity_version": 1,
            "live_worker_event_id": "strategy-insight:v1:replaced"
        });
        let mut retained = rejection_payload(timestamp_ms, "ETH-USDT");
        retained["strategy_decision"] = serde_json::json!({
            "live_worker_event_identity_version": 1,
            "live_worker_event_id": "strategy-insight:v1:retained"
        });
        let mut replacement = rejection_payload(timestamp_ms, "SOL-USDT");
        replacement["strategy_decision"] = serde_json::json!({
            "live_worker_event_identity_version": 1,
            "live_worker_event_id": "strategy-insight:v1:replacement"
        });

        write_funnel_source_row(&path, "replace-this-event", &replaced).unwrap();
        write_funnel_source_row(&path, "keep-this-event", &retained).unwrap();
        write_funnel_source_row(&path, "replace-this-event", &replacement).unwrap();

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let mut summary_statement = connection
            .prepare(
                "SELECT symbol, record_count FROM auto_trader_funnel_minute_summary
                 ORDER BY symbol",
            )
            .unwrap();
        let summary_rows = summary_statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            summary_rows,
            vec![("ETH-USDT".to_owned(), 1), ("SOL-USDT".to_owned(), 1)]
        );

        let mut opportunity_statement = connection
            .prepare(
                "SELECT opportunity_id, source_event_count
                 FROM auto_trader_funnel_opportunity_minute ORDER BY opportunity_id",
            )
            .unwrap();
        let opportunity_rows = opportunity_statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        drop(opportunity_statement);
        drop(summary_statement);
        assert_eq!(
            opportunity_rows,
            vec![
                ("strategy-insight:v1:replacement".to_owned(), 1),
                ("strategy-insight:v1:retained".to_owned(), 1),
            ]
        );

        let raw_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            raw_count, 2,
            "replacement remains idempotent by decision/stage"
        );
        drop(connection);
        remove_database(&path);
    }

    #[test]
    fn funnel_storage_does_not_backfill_existing_raw_audit_rows() {
        let path = unique_path("no-backfill");
        let legacy = Connection::open(&path).unwrap();
        legacy
            .execute(
                "CREATE TABLE auto_trader_audit (
                   decision_id TEXT NOT NULL, stage TEXT NOT NULL, timestamp INTEGER NOT NULL,
                   symbol TEXT, payload BLOB NOT NULL, PRIMARY KEY(decision_id, stage)
                 )",
                [],
            )
            .unwrap();
        legacy
            .execute(
                "INSERT INTO auto_trader_audit VALUES ('existing', 'strategy_rejection', ?1, 'BTC-USDT', X'00')",
                [current_window_end()],
            )
            .unwrap();
        assert_eq!(
            legacy
                .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1,
            "fixture has a legacy audit row before schema initialization"
        );
        drop(legacy);

        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        let raw_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM auto_trader_audit", [], |row| {
                row.get(0)
            })
            .unwrap();
        let rollup_count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM auto_trader_funnel_minute_summary",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(raw_count, 1);
        assert_eq!(
            rollup_count, 0,
            "startup does not backfill retained raw payloads"
        );
        drop(connection);
        remove_database(&path);
    }
}
