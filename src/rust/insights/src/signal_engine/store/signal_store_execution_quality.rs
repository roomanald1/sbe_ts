fn coalesce_execution_entry_fill_records(
    records: Vec<serde_json::Value>,
) -> Vec<serde_json::Value> {
    const FILL_FIELDS: &[&str] = &[
        "order_quantity",
        "filled_quantity",
        "average_price",
        "fees",
        "side",
        "status",
        "fill_rate",
    ];
    let mut coalesced = Vec::<serde_json::Value>::with_capacity(records.len());
    let mut entry_by_decision = HashMap::<String, usize>::new();

    for mut record in records {
        let stage = record
            .get("stage")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if stage != "entry" && stage != "entry_fill" {
            coalesced.push(record);
            continue;
        }

        let decision_id = record
            .get("decision_id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let Some(decision_id) = decision_id else {
            // Keep an unkeyed fill visible as an individual event. It cannot be
            // safely joined to a submitted order without a stable identity.
            if stage == "entry_fill" {
                let event_timestamp = record
                    .get("timestamp")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                record["stage"] = serde_json::json!("entry");
                record["execution_quality_update_timestamp"] = event_timestamp;
            }
            coalesced.push(record);
            continue;
        };

        if let Some(index) = entry_by_decision.get(&decision_id).copied() {
            let current = &mut coalesced[index];
            if stage == "entry_fill" {
                let fill_timestamp = record
                    .get("timestamp")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default();
                let previous_fill_timestamp = current
                    .get("execution_quality_fill_timestamp")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default();
                if fill_timestamp >= previous_fill_timestamp {
                    for field in FILL_FIELDS {
                        if let Some(value) = record.get(*field) {
                            current[*field] = value.clone();
                        }
                    }
                    current["execution_quality_fill_timestamp"] = serde_json::json!(fill_timestamp);
                }
                let event_timestamp = record
                    .get("timestamp")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default();
                let previous_timestamp = current
                    .get("execution_quality_update_timestamp")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_default();
                current["execution_quality_update_timestamp"] =
                    serde_json::json!(previous_timestamp.max(event_timestamp));
            } else {
                // Fill records can be read before their submit event if their
                // event clocks differ. Preserve fill fields while enriching
                // the exact decision identity with submission reference data.
                for (key, value) in record.as_object().into_iter().flatten() {
                    if key != "stage"
                        && key != "order_quantity"
                        && key != "filled_quantity"
                        && key != "average_price"
                        && key != "fees"
                        && key != "side"
                        && key != "status"
                        && key != "fill_rate"
                    {
                        current
                            .as_object_mut()
                            .expect("audit record is a JSON object")
                            .entry(key.clone())
                            .or_insert_with(|| value.clone());
                    }
                }
            }
            continue;
        }

        entry_by_decision.insert(decision_id, coalesced.len());
        if stage == "entry_fill" {
            let event_timestamp = record
                .get("timestamp")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or_default();
            record["stage"] = serde_json::json!("entry");
            record["execution_quality_fill_timestamp"] = serde_json::json!(event_timestamp);
            record["execution_quality_update_timestamp"] = serde_json::json!(event_timestamp);
        } else {
            let event_timestamp = record
                .get("response_received_at")
                .or_else(|| record.get("observed_at"))
                .or_else(|| record.get("timestamp"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or_default();
            record["execution_quality_update_timestamp"] = serde_json::json!(event_timestamp);
        }
        coalesced.push(record);
    }

    coalesced
}

impl SignalStore {
    async fn auto_trader_execution_quality(
        &self,
        since: Option<u64>,
    ) -> Result<AutoTraderExecutionQualitySummary> {
        let mut cache = self.execution_quality_cache.lock().await;
        if let Some((cached_since, created, summary)) = cache.as_ref()
            && *cached_since == since
            && created.elapsed() < Duration::from_secs(300)
        {
            return Ok(summary.clone());
        }
        let summary = self.compute_auto_trader_execution_quality(since).await?;
        *cache = Some((since, Instant::now(), summary.clone()));
        Ok(summary)
    }

    async fn compute_auto_trader_execution_quality(
        &self,
        since: Option<u64>,
    ) -> Result<AutoTraderExecutionQualitySummary> {
        let records = coalesce_execution_entry_fill_records(
            self.load_auto_trader_execution_audit(since, 10_000).await?,
        );
        let mut summary = AutoTraderExecutionQualitySummary::default();
        let (mut requested_quantity, mut filled_quantity, mut measured_notional) = (0.0, 0.0, 0.0);
        let (mut shortfall_total, mut fee_total, mut all_in_total, mut fee_notional) =
            (0.0, 0.0, 0.0, 0.0);
        let (mut response_latency_total, mut response_latency_samples) = (0u64, 0usize);
        let external_exit_ids = records
            .iter()
            .filter(|record| {
                record
                    .get("exit_order_type")
                    .and_then(serde_json::Value::as_str)
                    == Some("external-ledger-fill")
            })
            .flat_map(|record| {
                let trade_id = record
                    .get("trade_id")
                    .or_else(|| record.get("decision_id"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                record
                    .get("exit_fills")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(move |fill| {
                        fill.get("parent_order_id")
                            .and_then(serde_json::Value::as_str)
                            .map(|id| (trade_id.clone(), id.to_owned()))
                    })
            })
            .collect::<HashSet<_>>();

        for record in records {
            let stage = record
                .get("stage")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if stage != "entry" && !stage.starts_with("exit") {
                continue;
            }
            let trade_id = record
                .get("trade_id")
                .or_else(|| record.get("decision_id"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            if record
                .get("exit_order_type")
                .and_then(serde_json::Value::as_str)
                == Some("StopMarket")
                && record
                    .get("barrier_order_id")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|id| {
                        external_exit_ids.contains(&(trade_id.to_owned(), id.to_owned()))
                    })
            {
                continue;
            }
            summary.order_samples += 1;
            summary.last_updated_at = summary.last_updated_at.max(
                record
                    .get("execution_quality_update_timestamp")
                    .or_else(|| record.get("response_received_at"))
                    .or_else(|| record.get("observed_at"))
                    .or_else(|| record.get("timestamp"))
                    .and_then(serde_json::Value::as_u64),
            );
            if let Some(latency_ms) = record
                .get("submit_response_ms")
                .and_then(serde_json::Value::as_f64)
                .filter(|value| value.is_finite() && *value >= 0.0)
            {
                response_latency_total += (latency_ms * 1_000.0) as u64;
                response_latency_samples += 1;
            }
            let quantity = (if stage == "entry" {
                record.get("order_quantity")
            } else {
                record.get("exit_order_quantity")
            })
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0);
            let filled = (if stage == "entry" {
                record.get("filled_quantity")
            } else {
                record.get("exit_filled_quantity")
            })
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, quantity);
            requested_quantity += quantity;
            filled_quantity += filled;
            if filled <= 0.0 {
                summary.unfilled_order_samples += 1;
                continue;
            }
            summary.filled_order_samples += 1;
            if quantity > 0.0 && filled + 1e-12 < quantity {
                summary.partial_fill_samples += 1;
            }

            let average_price = (if stage == "entry" {
                record.get("average_price")
            } else {
                record.get("exit_average_price")
            })
            .and_then(serde_json::Value::as_f64)
            .filter(|price| price.is_finite() && *price > 0.0);
            let fee = (if stage == "entry" {
                record.get("fees")
            } else {
                record.get("exit_fees")
            })
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
            .abs();
            let Some(execution_price) = average_price else {
                continue;
            };
            let notional = filled * execution_price;
            if notional <= 0.0 || !notional.is_finite() {
                continue;
            }
            let fee_bps = fee / notional * 10_000.0;
            fee_total += fee_bps * notional;
            fee_notional += notional;

            let Some(mid) = record
                .get("decision_mid_price")
                .and_then(serde_json::Value::as_f64)
                .filter(|price| price.is_finite() && *price > 0.0)
            else {
                continue;
            };
            let Some(side) = record.get("side").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let shortfall_bps = if side == "buy" {
                (execution_price / mid - 1.0) * 10_000.0
            } else {
                (1.0 - execution_price / mid) * 10_000.0
            };
            measured_notional += notional;
            shortfall_total += shortfall_bps * notional;
            all_in_total += (shortfall_bps + fee_bps) * notional;
            summary.measured_fill_samples += 1;
        }

        summary.average_fill_rate =
            (requested_quantity > 0.0).then_some(filled_quantity / requested_quantity);
        summary.reference_price_coverage_percent = (summary.filled_order_samples > 0).then_some(
            summary.measured_fill_samples as f64 / summary.filled_order_samples as f64 * 100.0,
        );
        summary.average_implementation_shortfall_bps =
            (measured_notional > 0.0).then_some(shortfall_total / measured_notional);
        summary.average_all_in_cost_bps =
            (measured_notional > 0.0).then_some(all_in_total / measured_notional);
        summary.average_fee_bps = (fee_notional > 0.0).then_some(fee_total / fee_notional);
        summary.response_latency_samples = response_latency_samples;
        summary.average_submit_response_ms = (response_latency_samples > 0)
            .then_some(response_latency_total as f64 / response_latency_samples as f64 / 1_000.0);
        Ok(summary)
    }
}
