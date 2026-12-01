//! Bounded hydration of durable AutoTrader paths before Learning accepts an
//! exit-timing observation. Missing, truncated, or mismatched pages fail
//! closed so the AutoTrader outbox can retry the exact event.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sha2::Digest;
use std::{collections::BTreeMap, sync::OnceLock, time::Duration};
use strategy::{
    ScoutCoordinatorRouteCommand, ScoutWorkerHttpMethod, request_scout_service_route_with_timeouts,
};
use tokio::sync::Semaphore;

const PATH_ROUTE: &str = "/positions/auto-trader/trade-price-path";
const PAGE_ROWS: usize = 500;
const MAX_TOTAL_ROWS: usize = 32_768;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_PAGES: usize = 66;
const MAX_PAGE_BYTES: usize = 512 * 1024;
const PATH_FETCH_DEADLINE: Duration = Duration::from_secs(120);
pub(crate) const MAX_PROFILE_EVENTS: usize = 64;
pub(crate) const MAX_PROFILE_TYPED_QUOTE_ROWS: usize = 2_000_000;
pub(crate) const MAX_PROFILE_TYPED_QUOTE_BYTES: usize = 64 * 1024 * 1024;

static PATH_HYDRATION_SLOTS: OnceLock<Semaphore> = OnceLock::new();

fn unavailable(message: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::SERVICE_UNAVAILABLE, message.into())
}

fn invalid(message: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn valid_fee_reference_identifier(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub(crate) async fn capture_reference(observation: &mut Value) -> Result<(), (StatusCode, String)> {
    let trade_id = observation["canonical_lifecycle_identity"]["trade_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("exit-timing canonical trade identity is missing"))?
        .to_owned();
    if observation["canonical_lifecycle_identity"]["schema_version"].as_u64() != Some(1)
        || observation["trade_id"].as_str() != Some(trade_id.as_str())
        || observation["canonical_identity_status"].as_str() != Some("complete")
    {
        return Err(invalid(
            "exit-timing canonical trade identity is inconsistent",
        ));
    }
    let path_epoch = observation["pre_exit_price_path_evidence"]["active_path_epoch"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("exit-timing active path epoch is missing"))?
        .to_owned();
    let symbol = observation["symbol"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("exit-timing symbol is missing"))?
        .to_owned();
    let event_id = observation["event_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("exit-timing event identity is missing"))?
        .to_owned();
    let decision_id = observation["decision_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned);
    let exit_timestamp_ms = observation["exit_timestamp_ms"]
        .as_u64()
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid("exit-timing exit timestamp is missing"))?;
    let horizon_ms = observation["horizon_ms"]
        .as_u64()
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid("exit-timing post-exit horizon is missing"))?;
    let expected_event_id = format!("exit-timing:{trade_id}");
    if event_id != expected_event_id {
        return Err(invalid(
            "exit-timing event does not identify the canonical trade",
        ));
    }

    let semaphore = PATH_HYDRATION_SLOTS.get_or_init(|| Semaphore::const_new(2));
    let _permit = semaphore
        .acquire()
        .await
        .map_err(|_| unavailable("durable path hydration is shutting down"))?;
    let url = std::env::var("AUTO_TRADER_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://auto-trader:10006".to_owned());
    let fetched = tokio::time::timeout(
        PATH_FETCH_DEADLINE,
        fetch_complete_paths(
            &url,
            &symbol,
            &trade_id,
            decision_id.as_deref(),
            &event_id,
            &path_epoch,
            exit_timestamp_ms,
            horizon_ms,
        ),
    )
    .await
    .map_err(|_| unavailable("durable path hydration exceeded its deadline"))??;

    let merged_bytes = serde_json::to_vec(&fetched)
        .map_err(|error| invalid(format!("could not encode merged durable paths: {error}")))?;
    if merged_bytes.len() > MAX_TOTAL_BYTES {
        return Err(invalid("merged durable paths exceed the 16 MiB bound"));
    }

    store_compact_path_reference(
        observation,
        &fetched,
        &trade_id,
        &event_id,
        decision_id.as_deref(),
        &path_epoch,
        merged_bytes.len(),
    );
    Ok(())
}

/// Refetches one compact persisted observation for optimizer use. The caller
/// parses it immediately and drops this full JSON value before fetching the
/// next event.
pub(crate) async fn hydrate_paths_for_evaluation(
    observation: &Value,
) -> Result<Value, (StatusCode, String)> {
    let reference = &observation["durable_path_hydration"];
    if reference["schema_version"].as_u64() != Some(1)
        || reference["trade_id"].as_str() != observation["trade_id"].as_str()
        || reference["event_id"].as_str() != observation["event_id"].as_str()
        || reference["path_epoch"].as_str().is_none_or(str::is_empty)
        || reference["path_content_hash"]
            .as_str()
            .is_none_or(str::is_empty)
    {
        return Err(invalid(
            "stored durable path reference is incomplete or inconsistent",
        ));
    }
    if !path_reference_is_complete(reference) {
        return Err(invalid("stored durable path coverage is incomplete"));
    }
    let semaphore = PATH_HYDRATION_SLOTS.get_or_init(|| Semaphore::const_new(2));
    let _permit = semaphore
        .acquire()
        .await
        .map_err(|_| unavailable("durable path hydration is shutting down"))?;
    let url = std::env::var("AUTO_TRADER_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://auto-trader:10006".to_owned());
    let fetched = tokio::time::timeout(
        PATH_FETCH_DEADLINE,
        fetch_complete_paths(
            &url,
            observation["symbol"].as_str().unwrap_or_default(),
            reference["trade_id"].as_str().unwrap_or_default(),
            reference["decision_id"].as_str(),
            reference["event_id"].as_str().unwrap_or_default(),
            reference["path_epoch"].as_str().unwrap_or_default(),
            reference["exit_timestamp_ms"].as_u64().unwrap_or_default(),
            reference["horizon_ms"].as_u64().unwrap_or_default(),
        ),
    )
    .await
    .map_err(|_| unavailable("durable path hydration exceeded its deadline"))??;
    verify_fetched_reference(reference, &fetched)?;
    attach_fetched_paths(observation, &fetched)
}

fn verify_fetched_reference(
    reference: &Value,
    fetched: &Value,
) -> Result<(), (StatusCode, String)> {
    let comparisons = [
        (
            "path_content_hash",
            fetched["path_content_hash"].as_str() == reference["path_content_hash"].as_str(),
        ),
        (
            "pre_exit_sample_count",
            fetched["pre_exit_count"].as_u64() == reference["pre_exit_sample_count"].as_u64(),
        ),
        (
            "post_exit_sample_count",
            fetched["post_exit_count"].as_u64() == reference["post_exit_sample_count"].as_u64(),
        ),
        (
            "exit_timestamp_ms",
            fetched["exit_timestamp_ms"].as_u64() == reference["exit_timestamp_ms"].as_u64(),
        ),
        (
            "horizon_ms",
            fetched["horizon_ms"].as_u64() == reference["horizon_ms"].as_u64(),
        ),
        ("coverage", fetched["coverage"] == reference["coverage"]),
        (
            "pre_exit_source_rows_incomplete",
            fetched["pre_exit_source_rows_incomplete"]
                .as_u64()
                .unwrap_or_default()
                == reference["pre_exit_source_rows_incomplete"]
                    .as_u64()
                    .unwrap_or_default(),
        ),
        (
            "post_exit_source_rows_incomplete",
            fetched["post_exit_source_rows_incomplete"]
                .as_u64()
                .unwrap_or_default()
                == reference["post_exit_source_rows_incomplete"]
                    .as_u64()
                    .unwrap_or_default(),
        ),
        (
            "pre_exit_storage_trade_id",
            fetched["pre_exit_storage_trade_id"] == reference["pre_exit_storage_trade_id"],
        ),
        (
            "pre_exit_storage_identity_status",
            fetched["pre_exit_storage_identity_status"]
                == reference["pre_exit_storage_identity_status"],
        ),
        (
            "post_exit_storage_trade_id",
            fetched["post_exit_storage_trade_id"] == reference["post_exit_storage_trade_id"],
        ),
        (
            "post_exit_storage_identity_status",
            fetched["post_exit_storage_identity_status"]
                == reference["post_exit_storage_identity_status"],
        ),
        (
            "fx_path_content_hash",
            format!(
                "sha256:{:x}",
                sha2::Sha256::digest(serde_json::to_vec(&fetched["fx_path"]).unwrap_or_default())
            ) == reference["fx_path_content_hash"]
                .as_str()
                .unwrap_or_default(),
        ),
    ];
    if let Some((field, _)) = comparisons.iter().find(|(_, matches)| !matches) {
        return Err(invalid(format!("durable path reference mismatch: {field}")));
    }
    Ok(())
}

pub(crate) fn path_reference_is_complete(reference: &Value) -> bool {
    reference["coverage"]["pre_exit"]["complete"].as_bool() == Some(true)
        && reference["coverage"]["post_exit"]["complete"].as_bool() == Some(true)
        && reference["pre_exit_source_rows_incomplete"]
            .as_u64()
            .unwrap_or_default()
            == 0
        && reference["post_exit_source_rows_incomplete"]
            .as_u64()
            .unwrap_or_default()
            == 0
}

fn store_compact_path_reference(
    observation: &mut Value,
    fetched: &Value,
    trade_id: &str,
    event_id: &str,
    decision_id: Option<&str>,
    path_epoch: &str,
    serialized_bytes: usize,
) {
    let pre_complete = fetched["coverage"]["pre_exit"]["complete"].as_bool() == Some(true);
    let post_complete = fetched["coverage"]["post_exit"]["complete"].as_bool() == Some(true);
    let pre_incomplete_source_rows = fetched["pre_exit_source_rows_incomplete"]
        .as_u64()
        .unwrap_or_default();
    let post_incomplete_source_rows = fetched["post_exit_source_rows_incomplete"]
        .as_u64()
        .unwrap_or_default();
    let fx_path_content_hash = format!(
        "sha256:{:x}",
        sha2::Sha256::digest(serde_json::to_vec(&fetched["fx_path"]).unwrap_or_default())
    );
    let mut fx_path_summary = fetched["fx_path"].clone();
    if let Some(fields) = fx_path_summary.as_object_mut() {
        fields.remove("quotes");
    }
    observation["history_path_compacted"] = Value::Bool(!pre_complete || !post_complete);
    observation["pre_exit_price_path_evidence"]["complete"] = Value::Bool(pre_complete);
    observation["pre_exit_price_path_evidence"]["identity_complete"] = Value::Bool(true);
    observation["pre_exit_price_path_evidence"]["active_path_epoch"] = json!(path_epoch);
    observation["pre_exit_price_path_evidence"]["sample_count"] = json!(fetched["pre_exit_count"]);
    observation["pre_exit_price_path_evidence"]["total_sample_count"] =
        json!(fetched["pre_exit_count"]);
    observation["pre_exit_price_path_evidence"]["missing_coverage"] = json!(if pre_complete {
        Vec::<&str>::new()
    } else if pre_incomplete_source_rows > 0 {
        vec!["durable_path_source_provenance_incomplete"]
    } else {
        vec!["durable_pre_exit_coverage_incomplete"]
    });
    observation["pre_exit_price_path_evidence"]["hydrated_from_durable_path"] = Value::Bool(true);
    observation["price_path_evidence"]["complete"] = Value::Bool(post_complete);
    observation["price_path_evidence"]["sample_count"] = json!(fetched["post_exit_count"]);
    observation["price_path_evidence"]["missing_reason"] = if post_complete {
        Value::Null
    } else if post_incomplete_source_rows > 0 {
        json!("durable_path_source_provenance_incomplete")
    } else {
        json!("durable_post_exit_coverage_incomplete")
    };
    observation["price_path_evidence"]["hydrated_from_durable_path"] = Value::Bool(true);
    observation["price_path_evidence"]["path_epoch"] = json!(path_epoch);
    observation["fx_path"] = fx_path_summary;
    observation["durable_path_hydration"] = json!({
        "schema_version": 1,
        "trade_id": trade_id,
        "event_id": event_id,
        "decision_id": decision_id,
        "path_epoch": path_epoch,
        "exit_timestamp_ms": fetched["exit_timestamp_ms"],
        "horizon_ms": fetched["horizon_ms"],
        "pre_exit_sample_count": fetched["pre_exit_count"],
        "post_exit_sample_count": fetched["post_exit_count"],
        "total_sample_count": fetched["total_count"],
        "pre_exit_source_rows_incomplete": pre_incomplete_source_rows,
        "post_exit_source_rows_incomplete": post_incomplete_source_rows,
        "coverage": fetched["coverage"],
        "pre_exit_storage_trade_id": fetched["pre_exit_storage_trade_id"],
        "pre_exit_storage_identity_status": fetched["pre_exit_storage_identity_status"],
        "post_exit_storage_trade_id": fetched["post_exit_storage_trade_id"],
        "post_exit_storage_identity_status": fetched["post_exit_storage_identity_status"],
        "source_response_bytes": fetched["source_bytes"],
        "serialized_bytes": serialized_bytes,
        "pre_exit_pages": fetched["pre_exit_pages"],
        "post_exit_pages": fetched["post_exit_pages"],
        "path_content_hash": fetched["path_content_hash"],
        "fx_path_content_hash": fx_path_content_hash
    });
    if let Some(fields) = observation.as_object_mut() {
        fields.remove("pre_exit_price_path");
        fields.remove("price_path");
        fields.remove("pre_exit_path_original_count");
        fields.remove("post_exit_path_original_count");
    }
}

fn attach_fetched_paths(
    observation: &Value,
    fetched: &Value,
) -> Result<Value, (StatusCode, String)> {
    if fetched["pre_exit_path"]["quotes"].as_array().is_none()
        || fetched["post_exit_path"]["quotes"].as_array().is_none()
    {
        return Err(invalid("hydrated durable path omitted quote rows"));
    }
    let mut hydrated = observation.clone();
    hydrated["pre_exit_price_path"] = fetched["pre_exit_path"].clone();
    hydrated["price_path"] = fetched["post_exit_path"].clone();
    hydrated["fx_path"] = fetched["fx_path"].clone();
    if hydrated["counterfactual_exit_fee_attribution"].is_object() {
        let fee_attribution = hydrate_counterfactual_fee_attribution(
            &hydrated,
            &fetched["pre_exit_path"],
            &fetched["post_exit_path"],
        );
        let fee_attribution = match fee_attribution {
            Ok(attribution) => attribution,
            Err(reason) => {
                hydrated["durable_path_hydration"]["fee_attribution_hydration_failure"] =
                    json!(reason);
                Value::Null
            }
        };
        hydrated["counterfactual_exit_fee_attribution"] = fee_attribution;
    }
    normalize_signed_entry_fill_debits_for_replay(&mut hydrated);
    Ok(hydrated)
}

/// Exit replay consumes fees as positive costs, while authoritative Paper and
/// Position Management fill rows preserve signed cash debits. Normalize only
/// an exact, fully linked quote-currency set whose absolute total equals the
/// aggregate entry fee. The original signed source amount remains alongside
/// the replay magnitude in this transient evaluation copy.
fn normalize_signed_entry_fill_debits_for_replay(observation: &mut Value) -> bool {
    let Some(symbol) = observation["symbol"].as_str().map(str::to_owned) else {
        return false;
    };
    let Some(quote_currency) = symbol.rsplit_once('-').map(|(_, quote)| quote.to_owned()) else {
        return false;
    };
    let entry = &mut observation["entry_context"];
    let Some(currencies) = entry["entry_fee_currencies"].as_array().cloned() else {
        return false;
    };
    let Some(fill_ids) = entry["entry_fill_ids"].as_array().cloned() else {
        return false;
    };
    let Some(reported_fees) = entry["fees"].as_f64() else {
        return false;
    };
    let entry_costs_complete = entry["entry_fill_costs_complete"].as_bool() == Some(true);
    let Some(fills) = entry["entry_fill_links"].as_array_mut() else {
        return false;
    };
    if !entry_costs_complete
        || currencies.is_empty()
        || currencies
            .iter()
            .any(|currency| currency.as_str() != Some(quote_currency.as_str()))
        || fill_ids.is_empty()
        || fills.len() != fill_ids.len()
        || !reported_fees.is_finite()
        || reported_fees < 0.0
    {
        return false;
    }

    let ids = fill_ids
        .iter()
        .filter_map(Value::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    let linked_ids = fills
        .iter()
        .filter_map(|fill| fill["fill_id"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if ids.len() != fill_ids.len() || linked_ids.len() != fills.len() || ids != linked_ids {
        return false;
    }

    let mut signed_total = 0.0;
    let mut has_debit_sign = false;
    for fill in fills.iter() {
        let Some(amount) = fill["fee_amount"].as_f64() else {
            return false;
        };
        let Some(paper_amount) = fill["paper_exchange_fee_amount"].as_f64() else {
            return false;
        };
        if fill["fee_known"].as_bool() != Some(true)
            || fill["paper_exchange_source_complete"].as_bool() != Some(true)
            || fill["fee_currency"].as_str() != Some(quote_currency.as_str())
            || fill["paper_exchange_fee_currency"].as_str() != Some(quote_currency.as_str())
            || !amount.is_finite()
            || amount > 0.0
            || !paper_amount.is_finite()
            || (amount - paper_amount).abs() > 1e-9 * amount.abs().max(paper_amount.abs()).max(1.0)
        {
            return false;
        }
        has_debit_sign |= amount < 0.0;
        signed_total += amount.abs();
    }
    if !has_debit_sign
        || !signed_total.is_finite()
        || (signed_total - reported_fees).abs() > 1e-8_f64.max(reported_fees.abs() * 1e-8)
    {
        return false;
    }

    for fill in fills.iter_mut() {
        let signed_amount = fill["fee_amount"].as_f64().unwrap_or_default();
        fill["source_fee_amount_signed"] = json!(signed_amount);
        fill["fee_amount"] = json!(signed_amount.abs());
    }
    true
}

fn hydrate_counterfactual_fee_attribution(
    observation: &Value,
    pre_exit_path: &Value,
    post_exit_path: &Value,
) -> Result<Value, &'static str> {
    macro_rules! required {
        ($value:expr, $reason:literal) => {
            $value.ok_or($reason)?
        };
    }
    let attribution = &observation["counterfactual_exit_fee_attribution"];
    if attribution["schema_version"].as_u64() != Some(1) {
        return Err("fee_attribution_schema_invalid");
    }
    let symbol = required!(observation["symbol"].as_str(), "symbol_missing");
    let quote_currency = required!(symbol.rsplit_once('-'), "quote_currency_missing").1;
    let mut schedules = BTreeMap::<(String, String), Value>::new();
    for schedule in required!(
        attribution["fee_schedules"].as_array(),
        "fee_schedule_list_missing"
    ) {
        let key = (
            required!(
                schedule["fee_schedule_id"].as_str(),
                "fee_schedule_id_missing"
            )
            .to_owned(),
            required!(
                schedule["fee_schedule_version"].as_str(),
                "fee_schedule_version_missing"
            )
            .to_owned(),
        );
        schedules.insert(key, schedule.clone());
    }
    let mut quote_observations = BTreeMap::<u64, Value>::new();
    for path in [pre_exit_path, post_exit_path] {
        let quotes = required!(path["quotes"].as_array(), "hydrated_quote_rows_missing");
        let references = required!(
            path["fee_schedule_references"].as_array(),
            "hydrated_fee_schedule_references_missing"
        );
        if quotes.len() != references.len() {
            return Err("hydrated_fee_reference_count_mismatch");
        }
        let sources = required!(path["sources"].as_array(), "hydrated_quote_sources_missing");
        for (quote, reference) in quotes.iter().zip(references) {
            let values = required!(quote.as_array(), "hydrated_quote_row_invalid");
            if values.len() != 9 {
                return Err("hydrated_quote_row_shape_invalid");
            }
            let timestamp = required!(values[0].as_u64(), "hydrated_quote_timestamp_missing");
            let source_index = required!(values[6].as_u64(), "hydrated_quote_source_index_missing");
            let source = required!(
                sources.get(source_index as usize),
                "hydrated_quote_source_missing"
            );
            if source["quote_source_system"]
                .as_str()
                .is_none_or(str::is_empty)
                || source["quote_source_epoch"]
                    .as_str()
                    .is_none_or(str::is_empty)
                || values[7].as_u64().is_none_or(|cursor| cursor == 0)
                || values[8].as_str().is_none_or(str::is_empty)
            {
                return Err("hydrated_quote_source_provenance_incomplete");
            }
            let event = &reference["schedule_event"];
            let schedule_id = required!(
                event["fee_schedule_id"].as_str(),
                "fee_reference_schedule_id_missing"
            );
            let schedule_version = required!(
                event["fee_schedule_version"].as_str(),
                "fee_reference_schedule_version_missing"
            );
            let order_class = required!(
                reference["exit_order_class"].as_str(),
                "fee_reference_order_class_missing"
            );
            let applied_rate = required!(
                reference["applied_rate"].as_f64(),
                "fee_reference_rate_missing"
            );
            let expected_rate = match order_class {
                "maker" => required!(
                    event["maker_rate"].as_f64(),
                    "fee_schedule_maker_rate_missing"
                ),
                "taker" => required!(
                    event["taker_rate"].as_f64(),
                    "fee_schedule_taker_rate_missing"
                ),
                _ => return Err("fee_reference_order_class_invalid"),
            };
            let effective_from = required!(
                event["effective_from_utc_ms"].as_u64(),
                "fee_schedule_effective_from_missing"
            );
            let effective_to = match event.get("effective_to_utc_ms") {
                Some(value) if value.is_null() => None,
                Some(value) => Some(required!(
                    value.as_u64(),
                    "fee_schedule_effective_to_invalid"
                )),
                None => return Err("fee_schedule_effective_to_missing"),
            };
            let source_timestamp = required!(
                event["source_timestamp_utc_ms"].as_u64(),
                "fee_schedule_source_timestamp_missing"
            );
            let maker_rate = required!(
                event["maker_rate"].as_f64(),
                "fee_schedule_maker_rate_missing"
            );
            let taker_rate = required!(
                event["taker_rate"].as_f64(),
                "fee_schedule_taker_rate_missing"
            );
            let expected_event_id =
                format!("paper-fee-schedule:{schedule_id}:{schedule_version}:{symbol}");
            let expected_record_id =
                format!("configured-fee-schedule:{schedule_id}:{schedule_version}:{symbol}");
            if reference["status"].as_str() != Some("matched")
                || reference["quote_timestamp_ms"].as_u64() != Some(timestamp)
                || reference["symbol"].as_str() != Some(symbol)
                || reference["fee_currency"].as_str() != Some(quote_currency)
                || !reference["fee_currency_conversion"].is_null()
            {
                return Err("fee_quote_reference_identity_invalid");
            }
            if !valid_fee_reference_identifier(schedule_id)
                || !valid_fee_reference_identifier(schedule_version)
            {
                return Err("fee_schedule_reference_identity_invalid");
            }
            if event["schema_version"].as_str() != Some("paper_exchange_financial_evidence:v1")
                || event["event_type"].as_str() != Some("fee_schedule")
                || event["event_id"].as_str() != Some(expected_event_id.as_str())
                || event["source_system"].as_str() != Some("paper_exchange_simulator_configuration")
                || event["source_epoch"].as_str().is_none_or(str::is_empty)
                || event["source_record_id"].as_str() != Some(expected_record_id.as_str())
                || event["source_cursor"]
                    .as_u64()
                    .is_none_or(|cursor| cursor == 0)
                || event["symbol"].as_str() != Some(symbol)
            {
                return Err("fee_schedule_source_provenance_invalid");
            }
            if effective_from == 0
                || effective_from > timestamp
                || effective_to.is_some_and(|to| to <= timestamp || to <= effective_from)
                || source_timestamp == 0
                || source_timestamp > timestamp
            {
                return Err("fee_schedule_effective_interval_invalid");
            }
            if !maker_rate.is_finite()
                || !taker_rate.is_finite()
                || maker_rate < 0.0
                || taker_rate < 0.0
                || applied_rate != expected_rate
            {
                return Err("fee_schedule_rate_contract_invalid");
            }
            let normalized = json!({
                "source_schema_version":event["schema_version"],
                "source_event_id":event["event_id"],
                "source_system":event["source_system"],
                "source_epoch":event["source_epoch"],
                "source_cursor":event["source_cursor"],
                "source_record_id":event["source_record_id"],
                "source_timestamp_utc_ms":event["source_timestamp_utc_ms"],
                "fee_schedule_id":schedule_id,
                "fee_schedule_version":schedule_version,
                "symbol":event["symbol"],
                "effective_from_utc_ms":event["effective_from_utc_ms"],
                "effective_to_utc_ms":event["effective_to_utc_ms"],
                "maker_rate":event["maker_rate"],
                "taker_rate":event["taker_rate"]
            });
            let key = (schedule_id.to_owned(), schedule_version.to_owned());
            if let Some(existing) = schedules.get(&key) {
                if existing != &normalized {
                    let mut existing_without_end = existing.clone();
                    let mut normalized_without_end = normalized.clone();
                    existing_without_end["effective_to_utc_ms"] = Value::Null;
                    normalized_without_end["effective_to_utc_ms"] = Value::Null;
                    if existing_without_end != normalized_without_end {
                        return Err("conflicting_fee_schedule_events");
                    }
                    match (
                        existing["effective_to_utc_ms"].as_u64(),
                        normalized["effective_to_utc_ms"].as_u64(),
                    ) {
                        (None, Some(_)) => {
                            schedules.insert(key, normalized);
                        }
                        (Some(existing_end), Some(candidate_end))
                            if existing_end != candidate_end =>
                        {
                            return Err("conflicting_fee_schedule_validity_windows");
                        }
                        _ => {}
                    }
                }
            } else {
                schedules.insert(key, normalized);
            }
            let quote_observation = json!([
                timestamp,
                schedule_id,
                schedule_version,
                order_class,
                applied_rate,
                reference["fee_currency"]
            ]);
            if quote_observations
                .insert(timestamp, quote_observation.clone())
                .is_some_and(|previous| previous != quote_observation)
            {
                return Err("conflicting_fee_schedule_refs_for_quote_timestamp");
            }
        }
    }
    if quote_observations.is_empty() || schedules.is_empty() {
        return Err("hydrated_fee_attribution_has_no_quotes_or_schedules");
    }
    let mut hydrated = attribution.clone();
    hydrated["fee_schedules"] = json!(schedules.into_values().collect::<Vec<_>>());
    hydrated["quote_observations"] = json!(quote_observations.into_values().collect::<Vec<_>>());
    Ok(hydrated)
}

async fn fetch_complete_paths(
    url: &str,
    symbol: &str,
    trade_id: &str,
    decision_id: Option<&str>,
    event_id: &str,
    expected_epoch: &str,
    exit_timestamp_ms: u64,
    horizon_ms: u64,
) -> Result<Value, (StatusCode, String)> {
    let (pre_rows, pre_metadata, pre_pages, pre_bytes, pre_incomplete_source_rows) = fetch_pages(
        url,
        trade_id,
        decision_id,
        None,
        None,
        expected_epoch,
        MAX_TOTAL_ROWS,
        MAX_TOTAL_BYTES,
    )
    .await?;
    let pre_metadata_complete =
        validate_pre_metadata(&pre_metadata, trade_id, expected_epoch, pre_rows.len())?;
    let pre_path = encode_path(&pre_rows)?;

    let (post_rows, post_metadata, post_pages, post_bytes, post_incomplete_source_rows) =
        fetch_pages(
            url,
            trade_id,
            decision_id,
            Some(event_id),
            Some(horizon_ms),
            expected_epoch,
            MAX_TOTAL_ROWS.saturating_sub(pre_rows.len()),
            MAX_TOTAL_BYTES.saturating_sub(pre_bytes),
        )
        .await?;
    let post_metadata_complete = validate_post_metadata(
        &post_metadata,
        trade_id,
        event_id,
        expected_epoch,
        post_rows.len(),
        exit_timestamp_ms,
        horizon_ms,
    )?;
    let total_count = pre_rows
        .len()
        .checked_add(post_rows.len())
        .ok_or_else(|| invalid("durable path row count overflow"))?;
    if total_count > MAX_TOTAL_ROWS {
        return Err(invalid("durable paths exceed the 32,768 row bound"));
    }
    let source_bytes = pre_bytes
        .checked_add(post_bytes)
        .ok_or_else(|| invalid("durable path byte count overflow"))?;
    if source_bytes > MAX_TOTAL_BYTES {
        return Err(invalid(
            "durable path pages exceed the 16 MiB aggregate bound",
        ));
    }
    let post_path = encode_path(&post_rows)?;
    let fx_path = timestamped_quote_currency_fx_path(symbol, &pre_rows, &post_rows);
    let path_content_hash = path_content_hash(&pre_rows, &post_rows)?;
    let pre_segment = &pre_metadata["segments"][0];
    let post_segment = &post_metadata["coverage"]["segments"][0];
    let pre_complete = pre_metadata_complete && pre_incomplete_source_rows == 0;
    let post_complete = post_metadata_complete && post_incomplete_source_rows == 0;
    let coverage = json!({
        "pre_exit": {
            "status":pre_metadata["coverage_status"],
            "complete":pre_complete,
            "segment": {
                "path_epoch":pre_segment["path_epoch"],
                "sample_count":pre_segment["sample_count"],
                "first_timestamp_ms":pre_segment["first_timestamp_ms"],
                "last_timestamp_ms":pre_segment["last_timestamp_ms"],
                "maximum_gap_ms":pre_segment["maximum_gap_ms"],
                "complete":pre_segment["complete"]
            },
            "horizons":pre_metadata["horizon_coverage"]
        },
        "post_exit": {
            "status":post_metadata["coverage"]["status"],
            "complete":post_complete,
            "segment": {
                "path_epoch":post_segment["path_epoch"],
                "sample_count":post_segment["sample_count"],
                "first_timestamp_ms":post_segment["first_timestamp_ms"],
                "last_timestamp_ms":post_segment["last_timestamp_ms"],
                "maximum_observed_gap_ms":post_segment["maximum_observed_gap_ms"],
                "sampling_interval_ms":post_segment["sampling_interval_ms"],
                "complete":post_segment["complete"]
            }
        }
    });
    Ok(json!({
        "pre_exit_path":pre_path,
        "post_exit_path":post_path,
        "pre_exit_count":pre_rows.len(),
        "post_exit_count":post_rows.len(),
        "total_count":total_count,
        "pre_exit_source_rows_incomplete":pre_incomplete_source_rows,
        "post_exit_source_rows_incomplete":post_incomplete_source_rows,
        "fx_path":fx_path,
        "source_bytes":source_bytes,
        "path_content_hash":path_content_hash,
        "coverage":coverage,
        "pre_exit_storage_trade_id":pre_metadata["storage_trade_id"],
        "pre_exit_storage_identity_status":pre_metadata["storage_identity_status"],
        "post_exit_storage_trade_id":post_metadata["storage_trade_id"],
        "post_exit_storage_identity_status":post_metadata["storage_identity_status"],
        "exit_timestamp_ms":exit_timestamp_ms,
        "horizon_ms":horizon_ms,
        "pre_exit_pages":pre_pages,
        "post_exit_pages":post_pages
    }))
}

fn timestamped_quote_currency_fx_path(
    symbol: &str,
    pre_rows: &[Value],
    post_rows: &[Value],
) -> Value {
    let Some(currency) = symbol.rsplit_once('-').map(|(_, quote)| quote) else {
        return json!({"schema_version":1,"status":"unavailable","reason":"quote_currency_missing"});
    };
    if currency == "USD" {
        return json!({"schema_version":1,"status":"not_required","currency":"USD","reason":"account_currency_identity"});
    }
    let rows = pre_rows.iter().chain(post_rows.iter()).collect::<Vec<_>>();
    let mut quotes = Vec::with_capacity(rows.len());
    let mut missing_count = 0_u64;
    let mut epochs = std::collections::BTreeSet::new();
    let mut cursors = Vec::new();
    let mut event_ids = std::collections::BTreeSet::new();
    let mut previous_fx_timestamp = None;
    let mut maximum_fx_gap_ms = 0_u64;
    let mut maximum_freshness_ms = 0_u64;
    for row in rows {
        let sample = &row["sample"];
        let quote_timestamp_ms = row["timestamp_ms"].as_u64().unwrap_or_default();
        let fx = &sample["quote_currency_fx"];
        let fx_timestamp_ms = fx["timestamp_ms"].as_u64();
        let bid = fx["bid"].as_f64();
        let ask = fx["ask"].as_f64();
        let freshness_max_age_ms = fx["freshness_max_age_ms"].as_u64();
        let source_epoch = fx["source_epoch"].as_str();
        let source_cursor = fx["source_cursor"].as_u64();
        let source_record_id = fx["source_record_id"].as_str();
        let valid = fx["schema_version"].as_u64() == Some(1)
            && fx["status"].as_str() == Some("source_backed")
            && fx["currency"].as_str() == Some(currency)
            && fx["symbol"].as_str() == Some(format!("{currency}-USD").as_str())
            && fx["source_fresh"].as_bool() == Some(true)
            && fx["source_system"]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            && source_epoch.is_some_and(|value| !value.trim().is_empty())
            && source_cursor.is_some_and(|cursor| cursor > 0)
            && source_record_id.is_some_and(|value| !value.trim().is_empty())
            && freshness_max_age_ms.is_some_and(|value| value > 0)
            && fx_timestamp_ms.is_some_and(|timestamp| timestamp <= quote_timestamp_ms)
            && fx_timestamp_ms
                .zip(freshness_max_age_ms)
                .is_some_and(|(timestamp, age)| {
                    quote_timestamp_ms.saturating_sub(timestamp) <= age
                })
            && bid.is_some_and(|value| value.is_finite() && value > 0.0)
            && ask
                .zip(bid)
                .is_some_and(|(ask, bid)| ask.is_finite() && ask >= bid);
        if !valid {
            missing_count = missing_count.saturating_add(1);
            continue;
        }
        let timestamp = fx_timestamp_ms.unwrap_or_default();
        if let Some(previous) = previous_fx_timestamp {
            maximum_fx_gap_ms = maximum_fx_gap_ms.max(timestamp.saturating_sub(previous));
        }
        previous_fx_timestamp = Some(timestamp);
        let epoch = source_epoch.unwrap_or_default();
        epochs.insert(epoch.to_owned());
        let cursor = source_cursor.unwrap_or_default();
        cursors.push(cursor);
        event_ids.insert(source_record_id.unwrap_or_default().to_owned());
        maximum_freshness_ms = maximum_freshness_ms.max(freshness_max_age_ms.unwrap_or_default());
        quotes.push(json!({
            "quote_timestamp_ms":quote_timestamp_ms,
            "timestamp_ms":timestamp,
            "bid":bid,
            "ask":ask,
            "freshness_max_age_ms":freshness_max_age_ms,
            "source_system":fx["source_system"],
            "source_epoch":epoch,
            "source_cursor":cursor,
            "source_record_id":source_record_id
        }));
    }
    let cursor_start = cursors.first().copied();
    let cursor_end = cursors.last().copied();
    let source_event_ids = event_ids.into_iter().collect::<Vec<_>>();
    let digest = serde_json::to_vec(&source_event_ids)
        .ok()
        .map(|bytes| format!("sha256:{:x}", sha2::Sha256::digest(bytes)));
    let complete =
        missing_count == 0 && quotes.len() == pre_rows.len() + post_rows.len() && epochs.len() == 1;
    json!({
        "schema_version":1,
        "status":if complete {"complete"} else {"unavailable"},
        "currency":currency,
        "symbol":format!("{currency}-USD"),
        "source_system":"paper_exchange.market_data_cache",
        "source_epoch":epochs.iter().next(),
        "quotes":quotes,
        "coverage":{
            "quote_count":pre_rows.len()+post_rows.len(),
            "event_count":source_event_ids.len(),
            "missing_count":missing_count,
            "source_cursor_start":cursor_start,
            "source_cursor_end":cursor_end,
            "maximum_fx_timestamp_gap_ms":maximum_fx_gap_ms,
            "maximum_freshness_age_ms":maximum_freshness_ms,
            "source_event_ids_sha256":digest
        },
        "missing_reason":if complete {Value::Null} else {json!("timestamp_aligned_quote_currency_fx_path_incomplete")}
    })
}

fn path_content_hash(
    pre_rows: &[Value],
    post_rows: &[Value],
) -> Result<String, (StatusCode, String)> {
    let mut digest = sha2::Sha256::new();
    for (scope, rows) in [
        (b"pre_exit".as_slice(), pre_rows),
        (b"post_exit".as_slice(), post_rows),
    ] {
        digest.update(scope);
        digest.update([0]);
        for row in rows {
            let encoded = serde_json::to_vec(row)
                .map_err(|error| invalid(format!("could not hash durable path row: {error}")))?;
            digest.update((encoded.len() as u64).to_be_bytes());
            digest.update(encoded);
        }
    }
    Ok(format!("sha256:v1:{:x}", digest.finalize()))
}

async fn fetch_pages(
    url: &str,
    trade_id: &str,
    decision_id: Option<&str>,
    post_exit_event: Option<&str>,
    horizon_ms: Option<u64>,
    expected_epoch: &str,
    row_budget: usize,
    byte_budget: usize,
) -> Result<(Vec<Value>, Value, usize, usize, u64), (StatusCode, String)> {
    let scope = if post_exit_event.is_some() {
        "post_exit"
    } else {
        "pre_exit"
    };
    let mut rows = Vec::new();
    let mut cursor: Option<(u64, i64)> = None;
    let mut first_metadata: Option<Value> = None;
    let mut previous: Option<(u64, i64, u64)> = None;
    let mut storage_identity: Option<(String, String)> = None;
    let mut total_page_bytes = 0usize;
    let mut incomplete_source_rows = 0u64;
    for page_index in 0..MAX_PAGES {
        let mut path = format!(
            "{PATH_ROUTE}?trade_id={}&scope={scope}&limit={PAGE_ROWS}",
            encode_query_component(trade_id)
        );
        if let Some(event_id) = post_exit_event {
            path.push_str("&event_id=");
            path.push_str(&encode_query_component(event_id));
        }
        if let Some(horizon_ms) = horizon_ms {
            path.push_str(&format!("&horizon_ms={horizon_ms}"));
        }
        if let Some((timestamp, sample_cursor)) = cursor {
            path.push_str(&format!(
                "&after_timestamp_ms={timestamp}&after_cursor={sample_cursor}"
            ));
        }
        let request = ScoutCoordinatorRouteCommand {
            request_id: format!("exit-path:{trade_id}:{scope}:{page_index}"),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path,
            payload: Value::Null,
        };
        let response = request_scout_service_route_with_timeouts(
            url,
            &request,
            Duration::from_secs(2),
            Duration::from_secs(5),
        )
        .await
        .map_err(|error| unavailable(format!("durable {scope} path request failed: {error}")))?;
        if response.status != 200 {
            return Err(unavailable(format!(
                "durable {scope} path request returned HTTP {}",
                response.status
            )));
        }
        let page = response.body;
        let current_storage_identity = validate_page_identity(
            &page,
            trade_id,
            decision_id,
            scope,
            post_exit_event,
            expected_epoch,
        )?;
        if storage_identity
            .as_ref()
            .is_some_and(|previous| previous != &current_storage_identity)
        {
            return Err(invalid(
                "durable path storage identity changed between pages",
            ));
        }
        storage_identity.get_or_insert(current_storage_identity);
        let encoded_page = serde_json::to_vec(&page)
            .map_err(|error| invalid(format!("could not encode durable path page: {error}")))?;
        if encoded_page.len() > MAX_PAGE_BYTES {
            return Err(invalid("durable path page exceeds the 512 KiB bound"));
        }
        total_page_bytes = total_page_bytes
            .checked_add(encoded_page.len())
            .ok_or_else(|| invalid("durable path page byte count overflow"))?;
        if total_page_bytes > byte_budget {
            return Err(invalid(
                "durable path pages exceed the 16 MiB aggregate bound",
            ));
        }
        if first_metadata.is_none() {
            first_metadata = Some(page.clone());
        }
        let page_rows = page["samples"]
            .as_array()
            .ok_or_else(|| invalid("durable path page omitted its samples array"))?;
        if rows.len().saturating_add(page_rows.len()) > row_budget {
            return Err(invalid("durable paths exceed the 32,768 row bound"));
        }
        let fee_schedule_events = page_fee_schedule_events(&page);
        for page_row in page_rows {
            let mut row = page_row.clone();
            restore_fee_schedule_event_reference(&mut row, &fee_schedule_events);
            validate_sample_quote_identity(&row, expected_epoch)?;
            if !sample_source_provenance_complete(&row) {
                incomplete_source_rows = incomplete_source_rows.saturating_add(1);
            }
            let timestamp = row["timestamp_ms"]
                .as_u64()
                .ok_or_else(|| invalid("durable path row timestamp is invalid"))?;
            let row_cursor = row["cursor"]
                .as_i64()
                .ok_or_else(|| invalid("durable path row cursor is invalid"))?;
            let sequence = row["sequence"]
                .as_u64()
                .ok_or_else(|| invalid("durable path row sequence is invalid"))?;
            if previous.is_some_and(|(previous_timestamp, previous_cursor, previous_sequence)| {
                timestamp <= previous_timestamp
                    || row_cursor <= previous_cursor
                    || sequence <= previous_sequence
            }) {
                return Err(invalid("durable path rows are not strictly chronological"));
            }
            previous = Some((timestamp, row_cursor, sequence));
            rows.push(row);
        }
        let has_more = page["has_more"]
            .as_bool()
            .ok_or_else(|| invalid("durable path page omitted has_more"))?;
        if !has_more {
            let metadata =
                first_metadata.ok_or_else(|| invalid("durable path returned no page metadata"))?;
            return Ok((
                rows,
                metadata,
                page_index + 1,
                total_page_bytes,
                incomplete_source_rows,
            ));
        }
        let next_timestamp = page["next_timestamp_ms"]
            .as_u64()
            .ok_or_else(|| invalid("durable path continuation timestamp is missing"))?;
        let next_cursor = page["next_cursor"]
            .as_i64()
            .ok_or_else(|| invalid("durable path continuation cursor is missing"))?;
        if page_rows.is_empty()
            || previous.is_none_or(|(timestamp, sample_cursor, _)| {
                timestamp != next_timestamp || sample_cursor != next_cursor
            })
            || cursor.is_some_and(|(timestamp, sample_cursor)| {
                next_timestamp < timestamp
                    || (next_timestamp == timestamp && next_cursor <= sample_cursor)
            })
        {
            return Err(invalid("durable path continuation cursor did not advance"));
        }
        cursor = Some((next_timestamp, next_cursor));
    }
    Err(invalid("durable path exceeded the 66 page bound"))
}

fn validate_page_identity(
    page: &Value,
    trade_id: &str,
    decision_id: Option<&str>,
    scope: &str,
    event_id: Option<&str>,
    expected_epoch: &str,
) -> Result<(String, String), (StatusCode, String)> {
    if page["schema_version"].as_u64() != Some(1)
        || page["scope"].as_str() != Some(scope)
        || page["trade_id"].as_str() != Some(trade_id)
        || event_id.is_some_and(|event_id| page["event_id"].as_str() != Some(event_id))
    {
        return Err(invalid(
            "durable path response identity does not match the request",
        ));
    }
    let segments = if scope == "pre_exit" {
        page["segments"].as_array()
    } else {
        page["coverage"]["segments"].as_array()
    }
    .ok_or_else(|| invalid("durable path response omitted segment identity"))?;
    if segments.len() != 1 || segments[0]["path_epoch"].as_str() != Some(expected_epoch) {
        return Err(invalid(
            "durable path epoch does not match exit-timing identity",
        ));
    }
    let storage_trade_id = page["storage_trade_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("durable path storage identity is missing"))?;
    let storage_identity_status = page["storage_identity_status"]
        .as_str()
        .ok_or_else(|| invalid("durable path storage identity status is missing"))?;
    match (scope, storage_identity_status) {
        ("pre_exit", "canonical") if storage_trade_id == trade_id => {}
        ("pre_exit", "exact_entry_decision_alias")
            if decision_id.is_some_and(|decision_id| decision_id == storage_trade_id) => {}
        ("post_exit", "canonical") if storage_trade_id == trade_id => {}
        _ => {
            return Err(invalid(
                "durable path storage identity is not an exact allowed identity",
            ));
        }
    }
    Ok((
        storage_trade_id.to_owned(),
        storage_identity_status.to_owned(),
    ))
}

fn validate_pre_metadata(
    metadata: &Value,
    trade_id: &str,
    expected_epoch: &str,
    rows: usize,
) -> Result<bool, (StatusCode, String)> {
    let segments = metadata["segments"]
        .as_array()
        .filter(|segments| segments.len() == 1)
        .ok_or_else(|| invalid("pre-exit path omitted exact segment identity"))?;
    let segment = &segments[0];
    if metadata["trade_id"].as_str() != Some(trade_id)
        || metadata["total_sample_count"].as_u64() != Some(rows as u64)
        || segment["path_epoch"].as_str() != Some(expected_epoch)
        || segment["sample_count"].as_u64() != Some(rows as u64)
    {
        return Err(invalid(
            "pre-exit durable path identity or row count is inconsistent",
        ));
    }
    let horizons = metadata["horizon_coverage"].as_array();
    let fine = horizons.and_then(|items| items.iter().find(|item| item["horizon"] == "fine_0_30m"));
    let coarse = horizons.and_then(|items| {
        items
            .iter()
            .find(|item| item["horizon"] == "coarse_after_30m")
    });
    Ok(metadata["history_complete"].as_bool() == Some(true)
        && metadata["coverage_status"].as_str() == Some("complete")
        && segment["complete"].as_bool() == Some(true)
        && fine.is_some_and(|item| item["complete"].as_bool() == Some(true))
        && coarse.is_some_and(|item| item["complete"].as_bool() == Some(true)))
}

fn validate_post_metadata(
    metadata: &Value,
    trade_id: &str,
    event_id: &str,
    expected_epoch: &str,
    rows: usize,
    exit_timestamp_ms: u64,
    horizon_ms: u64,
) -> Result<bool, (StatusCode, String)> {
    let coverage = &metadata["coverage"];
    let segments = coverage["segments"]
        .as_array()
        .filter(|segments| segments.len() == 1)
        .ok_or_else(|| invalid("post-exit path omitted exact segment identity"))?;
    let segment = &segments[0];
    if metadata["trade_id"].as_str() != Some(trade_id)
        || metadata["event_id"].as_str() != Some(event_id)
        || metadata["total_sample_count"].as_u64() != Some(rows as u64)
        || coverage["sample_count"].as_u64() != Some(rows as u64)
        || segment["path_epoch"].as_str() != Some(expected_epoch)
        || segment["sample_count"].as_u64() != Some(rows as u64)
    {
        return Err(invalid(
            "post-exit durable path identity or row count is inconsistent",
        ));
    }
    Ok(coverage["complete"].as_bool() == Some(true)
        && segment["complete"].as_bool() == Some(true)
        && segment["first_timestamp_ms"]
            .as_u64()
            .is_some_and(|timestamp| timestamp >= exit_timestamp_ms)
        && segment["last_timestamp_ms"]
            .as_u64()
            .is_some_and(|timestamp| timestamp >= exit_timestamp_ms.saturating_add(horizon_ms))
        && segment["maximum_observed_gap_ms"]
            .as_u64()
            .is_some_and(|gap| gap <= 120_000))
}

fn validate_sample_row(row: &Value, expected_epoch: &str) -> Result<(), (StatusCode, String)> {
    validate_sample_quote_identity(row, expected_epoch)?;
    if !sample_source_provenance_complete(row) {
        return Err(invalid(
            "durable path sample failed source or quote validation",
        ));
    }
    Ok(())
}

fn validate_sample_quote_identity(
    row: &Value,
    expected_epoch: &str,
) -> Result<(), (StatusCode, String)> {
    let sample = &row["sample"];
    let timestamp = row["timestamp_ms"].as_u64();
    let sequence = row["sequence"].as_u64();
    if row["path_epoch"].as_str() != Some(expected_epoch)
        || sample["epoch"].as_str() != Some(expected_epoch)
        || timestamp.is_none()
        || sample["timestamp"].as_u64() != timestamp
        || sequence.is_none()
        || sample["sequence"].as_u64() != sequence
        || sample["bid"]
            .as_f64()
            .is_none_or(|value| !value.is_finite() || value <= 0.0)
        || sample["ask"].as_f64().is_none_or(|value| {
            !value.is_finite() || value < sample["bid"].as_f64().unwrap_or_default()
        })
    {
        return Err(invalid(
            "durable path sample failed epoch, cursor, timestamp or quote validation",
        ));
    }
    Ok(())
}

fn sample_source_provenance_complete(row: &Value) -> bool {
    let sample = &row["sample"];
    sample["source_fresh"].as_bool() == Some(true)
        && sample["freshness_contract_version"].as_u64().is_some()
        && sample["freshness_max_age_ms"].as_u64().is_some()
        && sample["quote_source_system"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
        && sample["quote_source_epoch"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
        && sample["quote_source_cursor"].as_u64().is_some()
        && sample["quote_source_record_id"]
            .as_str()
            .is_some_and(|value| !value.trim().is_empty())
}

fn page_fee_schedule_events(page: &Value) -> BTreeMap<String, Value> {
    let mut events = BTreeMap::<String, Value>::new();
    for event in page["fee_schedule_events"].as_array().into_iter().flatten() {
        let Some(event_id) = event["event_id"].as_str() else {
            continue;
        };
        if events
            .get(event_id)
            .is_some_and(|previous| previous != event)
        {
            events.insert(event_id.to_owned(), Value::Null);
        } else {
            events.insert(event_id.to_owned(), event.clone());
        }
    }
    events
}

fn restore_fee_schedule_event_reference(row: &mut Value, events: &BTreeMap<String, Value>) {
    let reference = &mut row["sample"]["fee_schedule_reference"];
    if reference.is_null() || reference["schedule_event"].is_object() {
        return;
    }
    let Some(event_id) = reference["schedule_event_id"].as_str() else {
        reference["status"] = json!("source_event_unavailable");
        return;
    };
    if let Some(event) = events
        .get(event_id)
        .filter(|event| event.is_object() && event["event_id"].as_str() == Some(event_id))
    {
        reference["schedule_event"] = event.clone();
    } else {
        reference["status"] = json!("source_event_unavailable");
    }
}

fn encode_path(rows: &[Value]) -> Result<Value, (StatusCode, String)> {
    let mut source_indexes = BTreeMap::<String, usize>::new();
    let mut sources = Vec::<Value>::new();
    let mut quotes = Vec::with_capacity(rows.len());
    let mut fee_schedule_references = Vec::with_capacity(rows.len());
    for row in rows {
        let sample = &row["sample"];
        let source = json!({
            "epoch":sample["epoch"],
            "freshness_contract_version":sample["freshness_contract_version"],
            "freshness_max_age_ms":sample["freshness_max_age_ms"],
            "quote_source_system":sample["quote_source_system"],
            "quote_source_epoch":sample["quote_source_epoch"]
        });
        let source_key = serde_json::to_string(&source)
            .map_err(|error| invalid(format!("could not encode source identity: {error}")))?;
        let source_index = *source_indexes.entry(source_key).or_insert_with(|| {
            let index = sources.len();
            sources.push(source);
            index
        });
        quotes.push(json!([
            sample["timestamp"],
            sample["bid"],
            sample["ask"],
            sample["sequence"],
            sample["source_updated_at_ms"],
            sample["source_fresh"],
            source_index,
            sample["quote_source_cursor"],
            sample["quote_source_record_id"]
        ]));
        fee_schedule_references.push(sample["fee_schedule_reference"].clone());
    }
    Ok(json!({
        "encoding":"executable_quote_path:v1",
        "sources":sources,
        "quotes":quotes,
        "fee_schedule_references":fee_schedule_references
    }))
}

fn encode_query_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_paper_entry_fee_debits_are_normalized_only_for_exact_quote_costs() {
        let mut observation = json!({
            "symbol":"AVAX-USDT",
            "entry_context":{
                "entry_fill_costs_complete":true,
                "entry_fee_currencies":["USDT"],
                "entry_fill_ids":["fill-1", "fill-2"],
                "fees":0.03,
                "entry_fill_links":[
                    {
                        "fill_id":"fill-1",
                        "fee_amount":-0.01,
                        "fee_currency":"USDT",
                        "fee_known":true,
                        "paper_exchange_fee_amount":-0.01,
                        "paper_exchange_fee_currency":"USDT",
                        "paper_exchange_source_complete":true
                    },
                    {
                        "fill_id":"fill-2",
                        "fee_amount":-0.02,
                        "fee_currency":"USDT",
                        "fee_known":true,
                        "paper_exchange_fee_amount":-0.02,
                        "paper_exchange_fee_currency":"USDT",
                        "paper_exchange_source_complete":true
                    }
                ]
            }
        });

        assert!(normalize_signed_entry_fill_debits_for_replay(
            &mut observation
        ));
        assert_eq!(
            observation["entry_context"]["entry_fill_links"][0]["fee_amount"],
            0.01
        );
        assert_eq!(
            observation["entry_context"]["entry_fill_links"][0]["source_fee_amount_signed"],
            -0.01
        );
        assert_eq!(
            observation["entry_context"]["entry_fill_links"][1]["fee_amount"],
            0.02
        );
        assert_eq!(
            observation["entry_context"]["entry_fill_links"][1]["source_fee_amount_signed"],
            -0.02
        );
    }

    #[test]
    fn signed_entry_fee_normalization_rejects_unmatched_or_incomplete_fill_evidence() {
        let mut observation = json!({
            "symbol":"AVAX-USDT",
            "entry_context":{
                "entry_fill_costs_complete":true,
                "entry_fee_currencies":["USDT"],
                "entry_fill_ids":["fill-1"],
                "fees":0.01,
                "entry_fill_links":[
                    {
                        "fill_id":"fill-1",
                        "fee_amount":-0.01,
                        "fee_currency":"USDT",
                        "fee_known":true,
                        "paper_exchange_fee_amount":-0.02,
                        "paper_exchange_fee_currency":"USDT",
                        "paper_exchange_source_complete":true
                    }
                ]
            }
        });

        assert!(!normalize_signed_entry_fill_debits_for_replay(
            &mut observation
        ));
        assert_eq!(
            observation["entry_context"]["entry_fill_links"][0]["fee_amount"],
            -0.01
        );
        assert!(
            observation["entry_context"]["entry_fill_links"][0]
                .get("source_fee_amount_signed")
                .is_none()
        );
    }

    fn sample_row(index: usize, timestamp: u64, epoch: &str) -> Value {
        let sequence = index as u64 + 1;
        json!({
            "cursor":sequence as i64,
            "path_epoch":epoch,
            "sequence":sequence,
            "timestamp_ms":timestamp,
            "sample":{
                "timestamp":timestamp,
                "bid":100.0 + index as f64 / 100_000.0,
                "ask":100.1 + index as f64 / 100_000.0,
                "epoch":epoch,
                "sequence":sequence,
                "source_updated_at_ms":timestamp,
                "source_fresh":true,
                "freshness_contract_version":1,
                "freshness_max_age_ms":10_000,
                "quote_source_system":"paper_exchange",
                "quote_source_epoch":"paper:epoch:1",
                "quote_source_cursor":sequence,
                "quote_source_record_id":format!("quote-{sequence}")
            }
        })
    }

    fn schedule_event(symbol: &str) -> Value {
        json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "event_type":"fee_schedule",
            "event_id":format!("paper-fee-schedule:v35-paper-sim-spot:v1:{symbol}"),
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"pex-fee-epoch-1",
            "source_cursor":7,
            "source_record_id":format!("configured-fee-schedule:v35-paper-sim-spot:v1:{symbol}"),
            "source_timestamp_utc_ms":500,
            "fee_schedule_id":"v35-paper-sim-spot",
            "fee_schedule_version":"v1",
            "symbol":symbol,
            "effective_from_utc_ms":500,
            "effective_to_utc_ms":null,
            "maker_rate":0.0008,
            "taker_rate":0.001
        })
    }

    fn sample_row_with_fee_schedule(
        index: usize,
        timestamp: u64,
        epoch: &str,
        event: &Value,
    ) -> Value {
        let mut row = sample_row(index, timestamp, epoch);
        row["sample"]["fee_schedule_reference"] = json!({
            "status":"matched",
            "quote_timestamp_ms":timestamp,
            "symbol":event["symbol"],
            "fee_schedule_id":event["fee_schedule_id"],
            "fee_schedule_version":event["fee_schedule_version"],
            "exit_order_class":"taker",
            "applied_rate":event["taker_rate"],
            "fee_currency":"USDT",
            "fee_currency_conversion":null,
            "schedule_event":event
        });
        row
    }

    fn normalized_schedule(event: &Value) -> Value {
        json!({
            "source_schema_version":event["schema_version"],
            "source_event_id":event["event_id"],
            "source_system":event["source_system"],
            "source_epoch":event["source_epoch"],
            "source_cursor":event["source_cursor"],
            "source_record_id":event["source_record_id"],
            "source_timestamp_utc_ms":event["source_timestamp_utc_ms"],
            "fee_schedule_id":event["fee_schedule_id"],
            "fee_schedule_version":event["fee_schedule_version"],
            "symbol":event["symbol"],
            "effective_from_utc_ms":event["effective_from_utc_ms"],
            "effective_to_utc_ms":event["effective_to_utc_ms"],
            "maker_rate":event["maker_rate"],
            "taker_rate":event["taker_rate"]
        })
    }

    #[test]
    fn hydrates_exact_per_quote_fee_schedule_refs_into_full_path_attribution() {
        let event = schedule_event("BTC-USDT");
        let mut compacted_row = sample_row_with_fee_schedule(0, 1_000, "path-epoch-1", &event);
        compacted_row["sample"]["fee_schedule_reference"]
            .as_object_mut()
            .unwrap()
            .remove("schedule_event");
        compacted_row["sample"]["fee_schedule_reference"]["schedule_event_id"] =
            event["event_id"].clone();
        let source_events = page_fee_schedule_events(&json!({
            "fee_schedule_events":[event.clone()]
        }));
        restore_fee_schedule_event_reference(&mut compacted_row, &source_events);
        assert_eq!(
            compacted_row["sample"]["fee_schedule_reference"]["schedule_event"],
            event
        );

        let pre_path = encode_path(&[sample_row_with_fee_schedule(
            0,
            1_000,
            "path-epoch-1",
            &event,
        )])
        .unwrap();
        let post_path = encode_path(&[
            sample_row_with_fee_schedule(0, 1_000, "path-epoch-1", &event),
            sample_row_with_fee_schedule(1, 2_000, "path-epoch-1", &event),
        ])
        .unwrap();
        let observation = json!({
            "symbol":"BTC-USDT",
            "counterfactual_exit_fee_attribution":{
                "schema_version":1,
                "fee_schedules":[normalized_schedule(&event)],
                "exit_fee_schedule_ref":{
                    "timestamp_ms":2_000,
                    "fee_schedule_id":"v35-paper-sim-spot",
                    "fee_schedule_version":"v1",
                    "exit_order_class":"taker",
                    "applied_rate":0.001,
                    "fee_currency":"USDT",
                    "fee_currency_conversion":null
                },
                "quote_observations":[]
            }
        });

        let attribution =
            hydrate_counterfactual_fee_attribution(&observation, &pre_path, &post_path).unwrap();
        assert_eq!(attribution["fee_schedules"].as_array().unwrap().len(), 1);
        assert_eq!(
            attribution["quote_observations"].as_array().unwrap().len(),
            2,
            "the exit timestamp shared by pre- and post-exit paths is one unique observation"
        );
        assert_eq!(attribution["quote_observations"][0][0], 1_000);
        assert_eq!(attribution["quote_observations"][1][0], 2_000);
        assert_eq!(attribution["quote_observations"][1][2], "v1");

        let mut expired_path = post_path.clone();
        expired_path["fee_schedule_references"][1]["schedule_event"]["effective_to_utc_ms"] =
            json!(2_000);
        assert_eq!(
            hydrate_counterfactual_fee_attribution(&observation, &pre_path, &expired_path),
            Err("fee_schedule_effective_interval_invalid")
        );

        let mut mismatched_source = post_path;
        mismatched_source["fee_schedule_references"][0]["schedule_event"]["source_record_id"] =
            json!("unlinked-schedule-row");
        assert_eq!(
            hydrate_counterfactual_fee_attribution(&observation, &pre_path, &mismatched_source),
            Err("fee_schedule_source_provenance_invalid")
        );
    }

    #[test]
    fn source_incomplete_rows_are_retainable_but_never_executable() {
        let mut row = sample_row(0, 1_000, "epoch-1");
        row["sample"]
            .as_object_mut()
            .unwrap()
            .remove("quote_source_record_id");

        validate_sample_quote_identity(&row, "epoch-1").unwrap();
        assert!(!sample_source_provenance_complete(&row));
        assert!(validate_sample_row(&row, "epoch-1").is_err());
    }

    #[test]
    fn upstream_cadence_gaps_are_reported_incomplete_without_rejecting_exact_rows() {
        let pre = json!({
            "trade_id":"trade-1",
            "total_sample_count":412,
            "history_complete":false,
            "coverage_status":"incomplete",
            "segments":[{"path_epoch":"epoch-1","sample_count":412,"complete":false,"maximum_gap_ms":3200}],
            "horizon_coverage":[]
        });
        assert!(!validate_pre_metadata(&pre, "trade-1", "epoch-1", 412).unwrap());

        let post = json!({
            "trade_id":"trade-1",
            "event_id":"exit-timing:trade-1",
            "total_sample_count":11,
            "coverage":{"complete":false,"sample_count":11,"segments":[{
                "path_epoch":"epoch-1","sample_count":11,"complete":false,
                "first_timestamp_ms":10_000,"last_timestamp_ms":1_809_000,
                "maximum_observed_gap_ms":1_784_000
            }]}
        });
        assert!(
            !validate_post_metadata(
                &post,
                "trade-1",
                "exit-timing:trade-1",
                "epoch-1",
                11,
                10_000,
                1_800_000
            )
            .unwrap()
        );
    }

    #[test]
    fn incomplete_durable_coverage_is_retained_as_reference_but_fails_optimizer_gate() {
        let epoch = "epoch-1";
        let pre_rows = vec![sample_row(0, 1_000, epoch)];
        let post_rows = vec![sample_row(1, 2_000, epoch)];
        let fetched = json!({
            "pre_exit_path":encode_path(&pre_rows).unwrap(),
            "post_exit_path":encode_path(&post_rows).unwrap(),
            "pre_exit_count":pre_rows.len(),
            "post_exit_count":post_rows.len(),
            "total_count":pre_rows.len() + post_rows.len(),
            "source_bytes":1024,
            "pre_exit_pages":1,
            "post_exit_pages":1,
            "pre_exit_source_rows_incomplete":2,
            "post_exit_source_rows_incomplete":0,
            "exit_timestamp_ms":2_000,
            "horizon_ms":1_000,
            "coverage":{"pre_exit":{"complete":false,"source_rows_incomplete":2},"post_exit":{"complete":true,"source_rows_incomplete":0}},
            "pre_exit_storage_trade_id":"decision-1",
            "pre_exit_storage_identity_status":"exact_entry_decision_alias",
            "post_exit_storage_trade_id":"trade-1",
            "post_exit_storage_identity_status":"canonical",
            "path_content_hash":path_content_hash(&pre_rows, &post_rows).unwrap()
        });
        let mut source = json!({
            "event_id":"exit-timing:trade-1",
            "trade_id":"trade-1",
            "pre_exit_price_path":[{"timestamp":1_000}],
            "price_path":[{"timestamp":2_000}],
            "pre_exit_price_path_evidence":{"active_path_epoch":epoch},
            "price_path_evidence":{}
        });

        store_compact_path_reference(
            &mut source,
            &fetched,
            "trade-1",
            "exit-timing:trade-1",
            Some("decision-1"),
            epoch,
            serde_json::to_vec(&fetched).unwrap().len(),
        );

        assert!(source.get("pre_exit_price_path").is_none());
        assert!(source.get("price_path").is_none());
        assert_eq!(source["history_path_compacted"], true);
        assert_eq!(source["pre_exit_price_path_evidence"]["complete"], false);
        assert_eq!(
            source["pre_exit_price_path_evidence"]["missing_coverage"][0],
            "durable_path_source_provenance_incomplete"
        );
        assert_eq!(
            source["durable_path_hydration"]["pre_exit_source_rows_incomplete"],
            2
        );
        assert!(!path_reference_is_complete(
            &source["durable_path_hydration"]
        ));
    }

    #[test]
    fn encodes_all_21600_coarse_samples_without_dropping_rows() {
        let epoch = "auto-trader-position-path:v1:15d";
        let rows = (0..21_600)
            .map(|index| sample_row(index, 1_800_000 + index as u64 * 60_000, epoch))
            .collect::<Vec<_>>();
        for row in &rows {
            validate_sample_row(row, epoch).unwrap();
        }
        let encoded = encode_path(&rows).unwrap();
        assert_eq!(encoded["quotes"].as_array().unwrap().len(), 21_600);
        assert_eq!(
            encoded["fee_schedule_references"].as_array().unwrap().len(),
            21_600
        );
        assert!(rows.len() <= MAX_TOTAL_ROWS);
        assert!(serde_json::to_vec(&encoded).unwrap().len() <= MAX_TOTAL_BYTES);
        for (index, quote) in encoded["quotes"].as_array().unwrap().iter().enumerate() {
            assert_eq!(
                quote[0].as_u64(),
                Some(1_800_000 + index as u64 * 60_000),
                "source sample {index} was omitted or reordered"
            );
        }
    }

    #[test]
    fn stores_compact_path_reference_and_refetch_rehydrates_all_21600_rows() {
        let epoch = "auto-trader-position-path:v1:15d";
        let rows = (0..21_600)
            .map(|index| sample_row(index, 1_800_000 + index as u64 * 60_000, epoch))
            .collect::<Vec<_>>();
        let post_rows = vec![sample_row(21_600, 1_300_000_000, epoch)];
        let fetched = json!({
            "pre_exit_path":encode_path(&rows).unwrap(),
            "post_exit_path":encode_path(&post_rows).unwrap(),
            "pre_exit_count":rows.len(),
            "post_exit_count":post_rows.len(),
            "total_count":rows.len() + post_rows.len(),
            "source_bytes":3_000_000,
            "pre_exit_pages":44,
            "post_exit_pages":1,
            "exit_timestamp_ms":1_297_800_000,
            "horizon_ms":1_800_000,
            "coverage":{"pre_exit":{"complete":true},"post_exit":{"complete":true}},
            "pre_exit_storage_trade_id":"decision-1",
            "pre_exit_storage_identity_status":"exact_entry_decision_alias",
            "post_exit_storage_trade_id":"trade-1",
            "post_exit_storage_identity_status":"canonical",
            "path_content_hash":path_content_hash(&rows, &post_rows).unwrap()
        });
        let mut source = json!({
            "event_id":"exit-timing:trade-1",
            "trade_id":"trade-1",
            "pre_exit_price_path":[{"timestamp":1000}],
            "price_path":[{"timestamp":2000}],
            "pre_exit_price_path_evidence":{"active_path_epoch":epoch,"missing_coverage":["transport_path_compacted"]},
            "price_path_evidence":{"missing_reason":"transport_path_compacted"}
        });
        store_compact_path_reference(
            &mut source,
            &fetched,
            "trade-1",
            "exit-timing:trade-1",
            Some("decision-1"),
            epoch,
            serde_json::to_vec(&fetched).unwrap().len(),
        );
        assert!(source.get("pre_exit_price_path").is_none());
        assert!(source.get("price_path").is_none());
        assert_eq!(
            source["durable_path_hydration"]["pre_exit_sample_count"],
            21_600
        );
        assert_eq!(
            source["durable_path_hydration"]["path_content_hash"],
            fetched["path_content_hash"]
        );
        assert!(serde_json::to_vec(&source).unwrap().len() < 8 * 1024);
        verify_fetched_reference(&source["durable_path_hydration"], &fetched).unwrap();
        let mut changed = fetched.clone();
        changed["path_content_hash"] = json!("sha256:v1:changed");
        assert_eq!(
            verify_fetched_reference(&source["durable_path_hydration"], &changed)
                .unwrap_err()
                .1,
            "durable path reference mismatch: path_content_hash"
        );
        let mut changed_count = fetched.clone();
        changed_count["pre_exit_count"] = json!(0);
        assert_eq!(
            verify_fetched_reference(&source["durable_path_hydration"], &changed_count)
                .unwrap_err()
                .1,
            "durable path reference mismatch: pre_exit_sample_count"
        );
        let mut changed_coverage = fetched.clone();
        changed_coverage["coverage"]["pre_exit"]["segment"]["sample_count"] = json!(1);
        assert_eq!(
            verify_fetched_reference(&source["durable_path_hydration"], &changed_coverage)
                .unwrap_err()
                .1,
            "durable path reference mismatch: coverage"
        );

        let rehydrated = attach_fetched_paths(&source, &fetched).unwrap();
        assert_eq!(
            rehydrated["pre_exit_price_path"]["quotes"]
                .as_array()
                .unwrap()
                .len(),
            21_600
        );
        for (index, quote) in rehydrated["pre_exit_price_path"]["quotes"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            assert_eq!(
                quote[0].as_u64(),
                Some(1_800_000 + index as u64 * 60_000),
                "source sample {index} was omitted or reordered during refetch"
            );
        }
    }

    #[test]
    fn rejects_wrong_epoch_or_non_chronological_rows() {
        let mut row = sample_row(0, 1_000, "epoch-a");
        assert!(validate_sample_row(&row, "epoch-b").is_err());
        row["path_epoch"] = json!("epoch-a");
        row["sample"]["timestamp"] = json!(999);
        assert!(validate_sample_row(&row, "epoch-a").is_err());
    }

    #[test]
    fn query_component_encodes_event_delimiters() {
        assert_eq!(
            encode_query_component("exit-timing:trade|id"),
            "exit-timing%3Atrade%7Cid"
        );
    }

    #[test]
    fn accepts_only_canonical_or_exact_decision_alias_storage_identity() {
        let canonical_page = json!({
            "schema_version":1,
            "scope":"pre_exit",
            "trade_id":"trade-1",
            "storage_trade_id":"trade-1",
            "storage_identity_status":"canonical",
            "segments":[{"path_epoch":"epoch-1"}]
        });
        assert_eq!(
            validate_page_identity(
                &canonical_page,
                "trade-1",
                None,
                "pre_exit",
                None,
                "epoch-1"
            )
            .unwrap(),
            ("trade-1".into(), "canonical".into())
        );

        let alias_page = json!({
            "schema_version":1,
            "scope":"pre_exit",
            "trade_id":"trade-1",
            "storage_trade_id":"decision-1",
            "storage_identity_status":"exact_entry_decision_alias",
            "segments":[{"path_epoch":"epoch-1"}]
        });
        assert!(
            validate_page_identity(
                &alias_page,
                "trade-1",
                Some("decision-1"),
                "pre_exit",
                None,
                "epoch-1"
            )
            .is_ok()
        );
        assert!(
            validate_page_identity(
                &alias_page,
                "trade-1",
                Some("other-decision"),
                "pre_exit",
                None,
                "epoch-1"
            )
            .is_err()
        );
        assert!(
            validate_page_identity(
                &alias_page,
                "trade-1",
                Some("decision-1"),
                "post_exit",
                Some("exit-timing:trade-1"),
                "epoch-1"
            )
            .is_err()
        );
    }
}
