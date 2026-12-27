//! Candle-backed historical analysis for exit-timing observations.
//!
//! Learning must not request or retain executable quote paths from AutoTrader.
//! OKX OHLC is used for gross market excursion analysis only; it is never
//! promoted to executable fills, fee evidence, or an intrabar event sequence.

use axum::http::StatusCode;
use serde_json::Value;
use std::time::Duration;

pub(crate) const MAX_PROFILE_EVENTS: usize = 64;
const CANDLE_FETCH_DEADLINE: Duration = Duration::from_secs(120);

fn invalid(message: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::UNPROCESSABLE_ENTITY, message.into())
}

fn unavailable(message: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::SERVICE_UNAVAILABLE, message.into())
}

pub(crate) async fn capture_candle_evidence(
    observation: &mut Value,
) -> Result<(), (StatusCode, String)> {
    let trade_id = observation["canonical_lifecycle_identity"]["trade_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("exit-timing canonical trade identity is missing"))?;
    if observation["canonical_lifecycle_identity"]["schema_version"].as_u64() != Some(1)
        || observation["trade_id"].as_str() != Some(trade_id)
        || observation["canonical_identity_status"].as_str() != Some("complete")
    {
        return Err(invalid(
            "exit-timing canonical trade identity is inconsistent",
        ));
    }
    let symbol = observation["symbol"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("exit-timing symbol is missing"))?;
    let event_id = observation["event_id"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid("exit-timing event identity is missing"))?;
    if event_id != format!("exit-timing:{trade_id}") {
        return Err(invalid(
            "exit-timing event does not identify the canonical trade",
        ));
    }
    let entry_timestamp_ms = observation["entry_context"]["timestamp_ms"]
        .as_u64()
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid("exit-timing entry timestamp is missing"))?;
    let entry_price = observation["entry_context"]["average_price"]
        .as_f64()
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| invalid("exit-timing entry price is missing"))?;
    let direction = observation["direction"]
        .as_f64()
        .filter(|value| value.is_finite() && *value != 0.0)
        .ok_or_else(|| invalid("exit-timing trade direction is missing"))?;
    let exit_timestamp_ms = observation["exit_timestamp_ms"]
        .as_u64()
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid("exit-timing exit timestamp is missing"))?;
    let horizon_ms = observation["horizon_ms"]
        .as_u64()
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid("exit-timing post-exit horizon is missing"))?;
    let end_ms = exit_timestamp_ms
        .checked_add(horizon_ms)
        .ok_or_else(|| invalid("exit-timing candle range overflow"))?;

    let series = tokio::time::timeout(
        CANDLE_FETCH_DEADLINE,
        crate::market_history::candles(symbol, entry_timestamp_ms, end_ms),
    )
    .await
    .map_err(|_| unavailable("OKX candle retrieval exceeded its deadline"))?
    .map_err(unavailable)?;
    observation["candle_history_evidence"] =
        crate::market_history::summarize(&series, entry_price, direction);
    let (extended_mfe, extended_mae, extended_candle_count) =
        crate::market_history::summarize_post_exit(
            &series,
            entry_price,
            direction,
            exit_timestamp_ms,
        );
    observation["candle_history_evidence"]["post_exit_gross_mfe_percent"] =
        serde_json::json!(extended_mfe);
    observation["candle_history_evidence"]["post_exit_gross_mae_percent"] =
        serde_json::json!(extended_mae);
    observation["candle_history_evidence"]["post_exit_candle_count"] =
        serde_json::json!(extended_candle_count);
    discard_historical_path_payload(observation);
    Ok(())
}

fn discard_historical_path_payload(observation: &mut Value) {
    let Some(object) = observation.as_object_mut() else {
        return;
    };
    for field in [
        "pre_exit_price_path",
        "pre_exit_price_path_evidence",
        "price_path",
        "price_path_evidence",
        "durable_path_hydration",
        "history_path_compacted",
        "pre_exit_path_original_count",
        "post_exit_path_original_count",
        "counterfactual_exit_fee_attribution",
    ] {
        object.remove(field);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn drops_quote_paths_but_preserves_realized_trade_and_fee_records() {
        let mut observation = json!({
            "pre_exit_price_path":[{"bid":100.0,"ask":101.0}],
            "pre_exit_price_path_evidence":{"complete":true},
            "price_path":[{"bid":102.0,"ask":103.0}],
            "price_path_evidence":{"complete":true},
            "durable_path_hydration":{"schema_version":1},
            "counterfactual_exit_fee_attribution":{"quote_observations":[[1,2]]},
            "entry_context":{"fees":0.1,"entry_fill_ids":["entry-fill"]},
            "exit_fill_evidence":{"fees_complete":true,"fills":[{"fill_id":"exit-fill"}]}
        });

        discard_historical_path_payload(&mut observation);

        assert!(observation.get("pre_exit_price_path").is_none());
        assert!(observation.get("price_path").is_none());
        assert!(observation.get("durable_path_hydration").is_none());
        assert!(
            observation
                .get("counterfactual_exit_fee_attribution")
                .is_none()
        );
        assert_eq!(observation["entry_context"]["fees"], 0.1);
        assert_eq!(
            observation["exit_fill_evidence"]["fills"][0]["fill_id"],
            "exit-fill"
        );
    }
}
