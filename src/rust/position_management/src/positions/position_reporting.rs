#[derive(Serialize)]
struct FeeSummaryRow {
    source: String,
    liquidity: String,
    fee_currency: String,
    fills: usize,
    known_fee_fills: usize,
    unknown_fee_fills: usize,
    traded_notional: f64,
    fees_paid: f64,
    effective_fee_bps: Option<f64>,
    first_fill_ms: u64,
    last_fill_ms: u64,
}
#[derive(Serialize)]
struct FeeSummaryResponse {
    fills: usize,
    rows: Vec<FeeSummaryRow>,
    first_fill_ms: Option<u64>,
    last_fill_ms: Option<u64>,
}

async fn get_fee_summary(State(store): State<Arc<PositionStore>>) -> Json<FeeSummaryResponse> {
    let ledger = store.ledger.lock().await;
    Json(fee_summary_for_ledger(&ledger))
}

fn fee_summary_for_ledger(ledger: &Ledger) -> FeeSummaryResponse {
    let mut groups = BTreeMap::<(String, String, String), FeeSummaryRow>::new();
    let mut first_fill_ms: Option<u64> = None;
    let mut last_fill_ms: Option<u64> = None;
    for trade in &ledger.trades {
        let source = if trade.source.is_empty() {
            "unknown"
        } else {
            &trade.source
        }
        .to_owned();
        let liquidity = if trade.fee_liquidity.is_empty() {
            "unknown"
        } else {
            &trade.fee_liquidity
        }
        .to_owned();
        let fee_currency = if !trade.fee_known {
            "unknown".to_owned()
        } else if trade.fee_currency.is_empty() {
            trade
                .symbol
                .split_once('-')
                .map(|(_, quote)| quote)
                .unwrap_or("unknown")
                .to_owned()
        } else {
            trade.fee_currency.clone()
        };
        let row = groups
            .entry((source.clone(), liquidity.clone(), fee_currency.clone()))
            .or_insert(FeeSummaryRow {
                source,
                liquidity,
                fee_currency,
                fills: 0,
                known_fee_fills: 0,
                unknown_fee_fills: 0,
                traded_notional: 0.0,
                fees_paid: 0.0,
                effective_fee_bps: None,
                first_fill_ms: trade.timestamp,
                last_fill_ms: trade.timestamp,
            });
        row.fills += 1;
        row.traded_notional += trade.quantity.abs() * trade.execution_price.abs();
        if trade.fee_known {
            row.known_fee_fills += 1;
            row.fees_paid += trade.fee.abs();
        } else {
            row.unknown_fee_fills += 1;
        }
        row.first_fill_ms = row.first_fill_ms.min(trade.timestamp);
        row.last_fill_ms = row.last_fill_ms.max(trade.timestamp);
        first_fill_ms =
            Some(first_fill_ms.map_or(trade.timestamp, |current| current.min(trade.timestamp)));
        last_fill_ms =
            Some(last_fill_ms.map_or(trade.timestamp, |current| current.max(trade.timestamp)));
    }
    let mut rows = groups.into_values().collect::<Vec<_>>();
    for row in &mut rows {
        row.effective_fee_bps = (row.traded_notional > 0.0 && row.unknown_fee_fills == 0)
            .then_some(row.fees_paid / row.traded_notional * 10_000.0);
    }
    rows.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.liquidity.cmp(&right.liquidity))
            .then_with(|| left.fee_currency.cmp(&right.fee_currency))
    });
    FeeSummaryResponse {
        fills: ledger.trades.len(),
        rows,
        first_fill_ms,
        last_fill_ms,
    }
}

fn ledger_evidence_epoch_id(allocator_epoch: Option<&str>) -> Option<String> {
    allocator_epoch.map(|epoch| format!("pm-ledger-evidence:v1:{epoch}"))
}

fn has_canonical_lifecycle_attribution(trade: &PositionTrade) -> bool {
    trade.lifecycle.as_ref().is_some_and(|link| {
        link.schema_version > 0
            && !link.opportunity_id.trim().is_empty()
            && !link.episode_id.trim().is_empty()
            && !link.trade_id.trim().is_empty()
            && !link.execution_mode.trim().is_empty()
            && !link.entry_policy.trim().is_empty()
            && !link.source.trim().is_empty()
    })
}

#[derive(Serialize)]
struct FinancialSnapshotLedgerCoverage {
    trade_rows: usize,
    ledger_evidence_epoch: Option<String>,
    ledger_evidence_epoch_status: &'static str,
    fills_in_evidence_epoch: usize,
    rows_without_fill_identity: usize,
    rows_with_fill_identity_outside_evidence_epoch: usize,
    clean_slate_eligible_rows: usize,
    known_fee_fills: usize,
    unknown_fee_fills: usize,
    fee_currency_missing_rows: usize,
    fee_currency_unknown_rows: usize,
    fee_cashflow_currency_mismatch_rows: usize,
    parent_order_linked_rows: usize,
    rows_without_parent_order_id: usize,
    canonical_lifecycle_linked_rows: usize,
    rows_without_canonical_lifecycle: usize,
    timestamp_order_inversion_rows: usize,
    independent_execution_ledger_reconciled: bool,
}

#[derive(Serialize)]
struct FinancialSnapshotResponse {
    snapshot_id: String,
    /// Stable fingerprint of the exact durable fill population used for this
    /// projection. Unlike snapshot_id (a per-read identifier), this lets
    /// independently rendered views prove they consumed the same ledger.
    ledger_snapshot_key: String,
    captured_at_ms: u64,
    execution_mode: &'static str,
    snapshot_consistency: &'static str,
    fx_rates_updated_at_by_currency: BTreeMap<String, u64>,
    market_marks_consistency: &'static str,
    account: AccountResponse,
    positions: PositionsResponse,
    realized_pnl: RealizedPnlResponse,
    fee_summary: FeeSummaryResponse,
    fee_rates: FeeRatesResponse,
    trades: Vec<PositionTrade>,
    ledger_snapshot_consistent: bool,
    ledger_coverage: FinancialSnapshotLedgerCoverage,
}

#[derive(Deserialize)]
struct PortfolioEvidenceIntervalsQuery {
    after_ms: Option<u64>,
    after_cursor: Option<i64>,
    latest: Option<bool>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct PortfolioRiskMetricsQuery {
    annual_risk_free_rate: Option<f64>,
    confidence_level: Option<f64>,
}

async fn request_portfolio_evidence_baseline(
    State(store): State<Arc<PositionStore>>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let baseline = store
        .persist_portfolio_evidence_baseline()
        .await
        .map_err(internal_error)?;
    Ok(Json(baseline))
}

async fn get_portfolio_evidence_intervals(
    State(store): State<Arc<PositionStore>>,
    Query(query): Query<PortfolioEvidenceIntervalsQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let path = store.path.clone();
    let after_ms = query.after_ms.unwrap_or(0);
    let limit = query.limit.unwrap_or(250).clamp(1, 1_000);
    let query_limit = limit + 1;
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<(i64, PortfolioEvidenceIntervalV1)>> {
        if !path.exists() {
            return Ok(Vec::new());
        }
        let db = rusqlite::Connection::open(path)?;
        let table_exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='portfolio_evidence_intervals')",
            [],
            |row| row.get(0),
        )?;
        if !table_exists {
            return Ok(Vec::new());
        }
        let after_cursor = query.after_cursor;
        let latest = query.latest.unwrap_or(false);
        let mut statement = if latest && after_cursor.is_some() {
            db.prepare("SELECT rowid,payload FROM portfolio_evidence_intervals WHERE rowid < ?1 ORDER BY rowid DESC LIMIT ?2")?
        } else if latest {
            db.prepare("SELECT rowid,payload FROM portfolio_evidence_intervals ORDER BY rowid DESC LIMIT ?1")?
        } else if after_cursor.is_some() {
            db.prepare("SELECT rowid,payload FROM portfolio_evidence_intervals WHERE rowid > ?1 ORDER BY rowid LIMIT ?2")?
        } else {
            db.prepare("SELECT rowid,payload FROM portfolio_evidence_intervals WHERE observed_at_ms > ?1 ORDER BY rowid LIMIT ?2")?
        };
        let rows: Vec<(i64, String)> = if latest && after_cursor.is_none() {
            statement
                .query_map([i64::try_from(query_limit)?], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<_>>()?
        } else {
            statement
                .query_map(
                    rusqlite::params![after_cursor.unwrap_or(i64::try_from(after_ms)?), i64::try_from(query_limit)?],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                )?
                .collect::<rusqlite::Result<_>>()?
        };
        rows.into_iter().map(|(cursor, payload)| {
            Ok((cursor, serde_json::from_str::<PortfolioEvidenceIntervalV1>(&payload)?))
        }).collect()
    })
    .await
    .map_err(internal_error)?
    .map_err(internal_error)?;
    let mut result = result;
    let truncated = result.len() > limit;
    result.truncate(limit);
    let next_cursor = result.last().map(|(cursor, _)| *cursor);
    let intervals = result
        .into_iter()
        .map(|(_, interval)| interval)
        .collect::<Vec<_>>();
    let coverage = if intervals.is_empty() {
        "no_durable_checkpoint"
    } else if !truncated && intervals.iter().all(|interval| interval.complete) {
        "pm_internal_complete"
    } else if truncated {
        "truncated"
    } else {
        "incomplete_or_unknown"
    };
    let action_scoped_portfolio_evidence = intervals
        .last()
        .map(|interval| &interval.action_scoped_portfolio_evidence);
    Ok(Json(serde_json::json!({
        "schema_version": 1,
        "coverage": coverage,
        "quantitative_eligibility": "blocked_pending_independent_reconciliation",
        "action_scoped_portfolio_evidence": action_scoped_portfolio_evidence,
        "truncated": truncated,
        "next_cursor": next_cursor,
        "intervals": intervals,
    })))
}

async fn get_portfolio_risk_metrics(
    State(store): State<Arc<PositionStore>>,
    Query(query): Query<PortfolioRiskMetricsQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    // The zero risk-free rate is a descriptive default assumption, returned
    // in the response. This endpoint does not read or mutate active settings.
    let annual_risk_free_rate = query.annual_risk_free_rate.unwrap_or(0.0);
    let confidence_level = query.confidence_level.unwrap_or(0.95);
    let path = store.path.clone();
    let intervals = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<PortfolioRiskIntervalV1>> {
        if !path.exists() {
            return Ok(Vec::new());
        }
        let db = rusqlite::Connection::open(path)?;
        let table_exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='portfolio_evidence_intervals')",
            [],
            |row| row.get(0),
        )?;
        if !table_exists {
            return Ok(Vec::new());
        }
        let mut statement = db.prepare(
            "SELECT payload FROM portfolio_evidence_intervals ORDER BY rowid ASC",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| {
            let payload = row?;
            Ok(serde_json::from_str::<PortfolioRiskIntervalV1>(&payload)?)
        })
        .collect()
    })
    .await
    .map_err(internal_error)?
    .map_err(internal_error)?;
    let source_interval_count = intervals.len();
    let metrics = calculate_pm_portfolio_risk_metrics(
        &intervals,
        annual_risk_free_rate,
        confidence_level,
        &[7, 30, 90],
    );
    let metrics_json = serde_json::to_value(metrics).map_err(internal_error)?;
    Ok(Json(serde_json::json!({
        "schema_version": 1,
        "source_interval_count": source_interval_count,
        "source_history_truncated": false,
        "independent_reconciliation": "not_asserted_by_pm_interval_contract",
        "metrics": metrics_json,
    })))
}

async fn get_financial_snapshot(
    State(store): State<Arc<PositionStore>>,
) -> Result<Json<FinancialSnapshotResponse>, (StatusCode, String)> {
    let fx_rates = get_usd_rates().await?.0;
    let ledger = store.ledger.lock().await.clone();
    let captured_at_ms = now_ms().map_err(internal_error)?;
    Ok(Json(build_financial_snapshot(
        &store,
        &ledger,
        &fx_rates.rates,
        fx_rates.updated_at_by_currency,
        captured_at_ms,
    )?))
}

fn build_financial_snapshot(
    store: &PositionStore,
    ledger: &Ledger,
    rates: &BTreeMap<String, f64>,
    fx_rates_updated_at_by_currency: BTreeMap<String, u64>,
    captured_at_ms: u64,
) -> Result<FinancialSnapshotResponse, (StatusCode, String)> {
    use std::sync::atomic::{AtomicU64, Ordering};

    static SNAPSHOT_SEQUENCE: AtomicU64 = AtomicU64::new(1);

    let realized = replay_realized_pnl(ledger);
    let account = account_snapshot_with_replay(store, ledger, rates, &realized)?;
    let positions = cached_position_summary(store, ledger, None);
    let fee_summary = fee_summary_for_ledger(ledger);
    let today_by_quote = realized.today_by_quote.clone();
    let today_by_parent_order = realized.today_by_parent_order.clone();
    let today_by_barrier_created_at = realized.today_by_barrier_created_at.clone();
    let all_time_by_parent_order = realized.all_time_by_parent_order.clone();
    let all_time_by_quote = realized.all_time_by_quote.clone();
    let configured_fees = configured_fee_rates();
    let convert_usd = |totals: &BTreeMap<String, f64>| -> Option<f64> {
        totals.iter().try_fold(0.0, |sum, (quote, amount)| {
            rates.get(quote).map(|rate| sum + amount * rate)
        })
    };
    let realized_pnl = RealizedPnlResponse {
        realized_pnl_by_quote: today_by_quote.clone(),
        realized_pnl_usd: convert_usd(&today_by_quote),
        realized_pnl_by_parent_order: today_by_parent_order,
        realized_pnl_by_barrier_created_at: today_by_barrier_created_at,
        realized_pnl_all_time_by_parent_order: all_time_by_parent_order,
        realized_pnl_all_time_usd: convert_usd(&all_time_by_quote),
        realized_pnl_all_time_by_quote: all_time_by_quote,
    };
    let known_fee_fills = ledger.trades.iter().filter(|trade| trade.fee_known).count();
    let ledger_evidence_epoch = ledger_evidence_epoch_id(ledger.fill_id_epoch.as_deref());
    let in_evidence_epoch = |trade: &PositionTrade| {
        let (Some(epoch), Some(fill_id)) =
            (ledger.fill_id_epoch.as_deref(), trade.fill_id.as_deref())
        else {
            return false;
        };
        fill_id
            .strip_prefix(&format!("pm-fill:v1:{epoch}:"))
            .and_then(|sequence| sequence.parse::<u64>().ok())
            .is_some_and(|sequence| sequence > 0)
    };
    let fills_in_evidence_epoch = ledger
        .trades
        .iter()
        .filter(|trade| in_evidence_epoch(trade))
        .count();
    let rows_without_fill_identity = ledger
        .trades
        .iter()
        .filter(|trade| {
            trade
                .fill_id
                .as_deref()
                .is_none_or(|id| id.trim().is_empty())
        })
        .count();
    let rows_with_fill_identity_outside_evidence_epoch = ledger
        .trades
        .iter()
        .filter(|trade| {
            trade
                .fill_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
        })
        .filter(|trade| !in_evidence_epoch(trade))
        .count();
    let fee_currency_missing_rows = ledger
        .trades
        .iter()
        .filter(|trade| trade.fee_currency.trim().is_empty())
        .count();
    let parent_order_linked_rows = ledger
        .trades
        .iter()
        .filter(|trade| {
            trade
                .parent_order_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
        })
        .count();
    let canonical_lifecycle_linked_rows = ledger
        .trades
        .iter()
        .filter(|trade| has_canonical_lifecycle_attribution(trade))
        .count();
    let clean_slate_eligible_rows = ledger
        .trades
        .iter()
        .filter(|trade| {
            in_evidence_epoch(trade)
                && trade.fee_known
                && !trade.fee_currency.trim().is_empty()
                && trade
                    .symbol
                    .split_once('-')
                    .is_some_and(|(_, quote)| trade.fee_currency == quote)
                && trade
                    .parent_order_id
                    .as_deref()
                    .is_some_and(|id| !id.trim().is_empty())
                && has_canonical_lifecycle_attribution(trade)
        })
        .count();
    let ledger_evidence_epoch_status = if ledger.trades.is_empty() {
        if ledger.fill_id_epoch.is_some() {
            "initialized_empty"
        } else {
            "uninitialized_empty"
        }
    } else if fills_in_evidence_epoch == 0 {
        "legacy_or_unknown"
    } else if fills_in_evidence_epoch == ledger.trades.len() {
        "clean_slate"
    } else {
        "mixed_legacy_and_current"
    };
    let fee_currency_unknown_rows = ledger
        .trades
        .iter()
        .filter(|trade| trade.fee_known && trade.fee_currency.is_empty())
        .count();
    let fee_cashflow_currency_mismatch_rows = ledger
        .trades
        .iter()
        .filter(|trade| {
            if !trade.fee_known || trade.fee_currency.is_empty() {
                return false;
            }
            let quote = trade
                .symbol
                .split_once('-')
                .map(|(_, quote)| quote)
                .unwrap_or("USD");
            trade.fee_currency != quote
        })
        .count();
    let mut timestamp_order_inversion_rows = 0;
    let mut max_timestamp = 0;
    for trade in &ledger.trades {
        if trade.timestamp < max_timestamp {
            timestamp_order_inversion_rows += 1;
        }
        max_timestamp = max_timestamp.max(trade.timestamp);
    }
    let sequence = SNAPSHOT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let snapshot_id = format!(
        "pm-paper-v1:{}:{captured_at_ms}:{sequence}",
        std::process::id(),
    );
    let population_bytes = serde_json::to_vec(&(
        ledger.fill_id_epoch.as_deref(),
        ledger.trades.as_slice(),
    ))
    .map_err(internal_error)?;
    use sha2::{Digest, Sha256};
    let ledger_snapshot_key = format!("pm-ledger-v1:{:x}", Sha256::digest(&population_bytes));

    Ok(FinancialSnapshotResponse {
        snapshot_id,
        ledger_snapshot_key,
        captured_at_ms,
        execution_mode: "paper",
        snapshot_consistency: "single_locked_ledger_clone",
        fx_rates_updated_at_by_currency,
        market_marks_consistency: "sampled_during_account_projection",
        ledger_snapshot_consistent: true,
        account,
        positions,
        realized_pnl,
        fee_summary,
        trades: ledger.trades.clone(),
        fee_rates: FeeRatesResponse {
            maker: configured_fees.maker.abs(),
            taker: configured_fees.taker.abs(),
        },
        ledger_coverage: FinancialSnapshotLedgerCoverage {
            trade_rows: ledger.trades.len(),
            ledger_evidence_epoch,
            ledger_evidence_epoch_status,
            fills_in_evidence_epoch,
            rows_without_fill_identity,
            rows_with_fill_identity_outside_evidence_epoch,
            clean_slate_eligible_rows,
            known_fee_fills,
            unknown_fee_fills: ledger.trades.len().saturating_sub(known_fee_fills),
            fee_currency_missing_rows,
            fee_currency_unknown_rows,
            fee_cashflow_currency_mismatch_rows,
            parent_order_linked_rows,
            rows_without_parent_order_id: ledger
                .trades
                .len()
                .saturating_sub(parent_order_linked_rows),
            canonical_lifecycle_linked_rows,
            rows_without_canonical_lifecycle: ledger
                .trades
                .len()
                .saturating_sub(canonical_lifecycle_linked_rows),
            timestamp_order_inversion_rows,
            independent_execution_ledger_reconciled: false,
        },
    })
}

fn replay_realized_pnl(ledger: &Ledger) -> RealizedPnlLedgerSnapshot {
    let trades = &ledger.trades;
    let barrier_created_at = ledger
        .barrier_orders
        .iter()
        .map(|barrier| (barrier.id.clone(), barrier.created_at.to_string()))
        .collect::<HashMap<_, _>>();
    let mut positions = BTreeMap::<String, Position>::new();
    let mut by_quote = BTreeMap::<String, f64>::new();
    let mut by_parent_order = BTreeMap::<String, f64>::new();
    let mut by_barrier_created_at = BTreeMap::<String, f64>::new();
    for trade in trades {
        let position = positions.entry(trade.symbol.clone()).or_insert(Position {
            symbol: trade.symbol.clone(),
            quantity: 0.0,
            average_entry_price: 0.0,
            realized_pnl: 0.0,
            entry_fees: 0.0,
            fees_paid: 0.0,
            known_fee_fills: 0,
            unknown_fee_fills: 0,
            estimated_exit_fee_rate: 0.0,
            last_trade_timestamp: trade.timestamp,
        });
        let prior_realized = position.realized_pnl;
        apply_trade(position, trade);
        let realized_delta = position.realized_pnl - prior_realized;
        if realized_delta.abs() <= EPSILON {
            continue;
        }
        let quote = trade
            .symbol
            .split_once('-')
            .map(|(_, quote)| quote)
            .unwrap_or("USD")
            .to_owned();
        *by_quote.entry(quote).or_default() += realized_delta;
        if let Some(parent_order_id) = trade.parent_order_id.as_deref() {
            *by_parent_order
                .entry(parent_order_id.to_owned())
                .or_default() += realized_delta;
            if let Some(created_at) = barrier_created_at.get(parent_order_id) {
                *by_barrier_created_at.entry(created_at.clone()).or_default() += realized_delta;
            }
        }
    }
    RealizedPnlLedgerSnapshot {
        trade_count: ledger.trades.len(),
        barrier_count: ledger.barrier_orders.len(),
        source: None,
        since_ms: 0,
        today_by_quote: by_quote.clone(),
        today_by_parent_order: by_parent_order.clone(),
        today_by_barrier_created_at: by_barrier_created_at,
        all_time_by_parent_order: by_parent_order,
        all_time_by_quote: by_quote,
        positions,
    }
}

#[derive(Deserialize)]

struct PositionSourceQuery {
    source: Option<String>,
}
#[derive(Clone)]
struct RealizedPnlLedgerSnapshot {
    trade_count: usize,
    barrier_count: usize,
    source: Option<String>,
    since_ms: u64,
    today_by_quote: BTreeMap<String, f64>,
    today_by_parent_order: BTreeMap<String, f64>,
    today_by_barrier_created_at: BTreeMap<String, f64>,
    all_time_by_parent_order: BTreeMap<String, f64>,
    all_time_by_quote: BTreeMap<String, f64>,
    positions: BTreeMap<String, Position>,
}

async fn get_realized_pnl(
    State(store): State<Arc<PositionStore>>,
    Query(query): Query<RealizedPnlQuery>,
) -> Result<Json<RealizedPnlResponse>, (StatusCode, String)> {
    if query
        .source
        .as_deref()
        .is_some_and(|source| !matches!(source, "manual" | "auto"))
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Position source must be manual or auto".into(),
        ));
    }
    let since_ms = query.since_ms.unwrap_or(0);
    let (ledger, _, _, _) = snapshot_position_ledger(&store.ledger).await;
    let snapshot = {
        let mut cache = store
            .realized_pnl_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let is_current = cache.as_ref().is_some_and(|snapshot| {
            snapshot.trade_count == ledger.trades.len()
                && snapshot.barrier_count == ledger.barrier_orders.len()
                && snapshot.source == query.source
                && snapshot.since_ms == since_ms
        });
        if !is_current {
            let mut trades = ledger
                .trades
                .iter()
                .filter(|trade| {
                    query
                        .source
                        .as_deref()
                        .is_none_or(|source| trade.source == source)
                })
                .cloned()
                .collect::<Vec<_>>();
            let trade_count = ledger.trades.len();
            let barrier_count = ledger.barrier_orders.len();
            let barrier_created_at = ledger
                .barrier_orders
                .iter()
                .map(|barrier| (barrier.id.clone(), barrier.created_at.to_string()))
                .collect::<HashMap<_, _>>();
            drop(ledger);
            trades.sort_by_key(|trade| trade.timestamp);
            let mut positions = BTreeMap::<String, Position>::new();
            let mut today_by_quote = BTreeMap::<String, f64>::new();
            let mut today_by_parent_order = BTreeMap::<String, f64>::new();
            let mut today_by_barrier_created_at = BTreeMap::<String, f64>::new();
            let mut all_time_by_parent_order = BTreeMap::<String, f64>::new();
            let mut all_time_by_quote = BTreeMap::<String, f64>::new();
            for trade in &trades {
                let position = positions.entry(trade.symbol.clone()).or_insert(Position {
                    symbol: trade.symbol.clone(),
                    quantity: 0.0,
                    average_entry_price: 0.0,
                    realized_pnl: 0.0,
                    entry_fees: 0.0,
                    fees_paid: 0.0,
                    known_fee_fills: 0,
                    unknown_fee_fills: 0,
                    estimated_exit_fee_rate: 0.0,
                    last_trade_timestamp: trade.timestamp,
                });
                let prior_realized = position.realized_pnl;
                apply_trade(position, trade);
                let realized_delta = position.realized_pnl - prior_realized;
                if realized_delta.abs() <= EPSILON {
                    continue;
                }
                let quote = trade
                    .symbol
                    .split_once('-')
                    .map(|(_, quote)| quote)
                    .unwrap_or("USD");
                *all_time_by_quote.entry(quote.to_owned()).or_default() += realized_delta;
                if let Some(parent_order_id) = trade.parent_order_id.as_deref() {
                    *all_time_by_parent_order
                        .entry(parent_order_id.to_owned())
                        .or_default() += realized_delta;
                }
                if trade.timestamp >= since_ms {
                    *today_by_quote.entry(quote.to_owned()).or_default() += realized_delta;
                    if let Some(parent_order_id) = trade.parent_order_id.as_deref() {
                        *today_by_parent_order
                            .entry(parent_order_id.to_owned())
                            .or_default() += realized_delta;
                        if let Some(created_at) = barrier_created_at.get(parent_order_id) {
                            *today_by_barrier_created_at
                                .entry(created_at.clone())
                                .or_default() += realized_delta;
                        }
                    }
                }
            }
            *cache = Some(RealizedPnlLedgerSnapshot {
                trade_count,
                barrier_count,
                source: query.source.clone(),
                since_ms,
                today_by_quote,
                today_by_parent_order,
                today_by_barrier_created_at,
                all_time_by_parent_order,
                all_time_by_quote,
                positions,
            });
        } else {
            drop(ledger);
        }
        cache
            .as_ref()
            .expect("realized P&L cache populated")
            .clone()
    };
    let rates = get_usd_rates().await?.0.rates;
    let convert_usd = |totals: &BTreeMap<String, f64>| -> Option<f64> {
        totals.iter().try_fold(0.0, |sum, (quote, amount)| {
            rates.get(quote).map(|rate| sum + amount * rate)
        })
    };
    Ok(Json(RealizedPnlResponse {
        realized_pnl_usd: convert_usd(&snapshot.today_by_quote),
        realized_pnl_by_quote: snapshot.today_by_quote,
        realized_pnl_by_parent_order: snapshot.today_by_parent_order,
        realized_pnl_by_barrier_created_at: snapshot.today_by_barrier_created_at,
        realized_pnl_all_time_by_parent_order: snapshot.all_time_by_parent_order,
        realized_pnl_all_time_usd: convert_usd(&snapshot.all_time_by_quote),
        realized_pnl_all_time_by_quote: snapshot.all_time_by_quote,
    }))
}

fn cached_position_summary(
    store: &PositionStore,
    ledger: &Ledger,
    source: Option<&str>,
) -> PositionsResponse {
    indexed_position_summary(store, ledger, source)
}

fn net_unrealized_quote(
    gross: Option<f64>,
    entry_fee_cashflow: f64,
    estimated_close_fee: Option<f64>,
    fees_complete: bool,
) -> Option<f64> {
    let (Some(gross), Some(close_fee)) = (gross, estimated_close_fee) else {
        return None;
    };
    (fees_complete && gross.is_finite() && entry_fee_cashflow.is_finite() && close_fee.is_finite())
        .then_some(gross + entry_fee_cashflow - close_fee)
}

fn executable_breakeven_price(
    quantity: f64,
    entry_price: f64,
    entry_fee_cashflow: f64,
    estimated_close_fee_rate: f64,
    fees_complete: bool,
) -> Option<f64> {
    let qty = quantity.abs();
    let rate = estimated_close_fee_rate.abs();
    if !fees_complete
        || !quantity.is_finite()
        || qty <= EPSILON
        || !entry_price.is_finite()
        || entry_price <= 0.0
        || !entry_fee_cashflow.is_finite()
        || !rate.is_finite()
        || rate >= 1.0
    {
        return None;
    }
    let price = if quantity > 0.0 {
        (entry_price * qty - entry_fee_cashflow) / (qty * (1.0 - rate))
    } else {
        (entry_price * qty + entry_fee_cashflow) / (qty * (1.0 + rate))
    };
    (price.is_finite() && price > 0.0).then_some(price)
}

struct ActivePositionIdentity {
    position_identity: Option<String>,
    canonical_trade_ids: Vec<String>,
    parent_order_ids: Vec<String>,
    sources: Vec<String>,
    entry_fill_ids: Vec<String>,
    all_entry_fills_known: bool,
    entry_fee_currency_is_quote: bool,
}

struct ActiveFillLot<'a> {
    signed_quantity: f64,
    trade: &'a PositionTrade,
}

fn active_position_open_fill_lots<'a>(
    trades: &'a [PositionTrade],
    symbol: &str,
    source: Option<&str>,
) -> Vec<ActiveFillLot<'a>> {
    let mut lots: Vec<ActiveFillLot<'_>> = Vec::new();
    let mut relevant_trades = trades
        .iter()
        .filter(|trade| {
            trade.symbol == symbol && source.is_none_or(|source| trade.source == source)
        })
        .collect::<Vec<_>>();
    relevant_trades.sort_by(|left, right| {
        left.timestamp
            .cmp(&right.timestamp)
            .then_with(|| left.id.cmp(&right.id))
    });
    for trade in relevant_trades {
        let incoming_sign = if matches!(&trade.side, TradeSide::Buy) {
            1.0
        } else {
            -1.0
        };
        let explicit_trade_id = trade
            .lifecycle
            .as_ref()
            .map(|lifecycle| lifecycle.trade_id.as_str())
            .filter(|trade_id| !trade_id.trim().is_empty());
        let mut remaining = trade.quantity.abs();
        while remaining > EPSILON {
            let close_index = lots.iter().position(|lot| {
                lot.signed_quantity.signum() != incoming_sign
                    && explicit_trade_id.is_none_or(|trade_id| {
                        lot.trade
                            .lifecycle
                            .as_ref()
                            .is_some_and(|lifecycle| lifecycle.trade_id == trade_id)
                    })
            });
            let Some(close_index) = close_index else {
                break;
            };
            let old_remaining = lots[close_index].signed_quantity.abs();
            let closed = old_remaining.min(remaining);
            remaining -= closed;
            if old_remaining - closed <= EPSILON {
                lots.remove(close_index);
            } else {
                lots[close_index].signed_quantity =
                    lots[close_index].signed_quantity.signum() * (old_remaining - closed);
            }
        }
        if remaining > EPSILON {
            lots.push(ActiveFillLot {
                signed_quantity: incoming_sign * remaining,
                trade,
            });
        }
    }
    lots
}

fn barrier_matches_active_position(
    barrier_symbol: &str,
    barrier_source: &str,
    barrier_trade_id: Option<&str>,
    barrier_parent_order_id: Option<&str>,
    position_symbol: &str,
    source_filter: Option<&str>,
    identity: &ActivePositionIdentity,
) -> bool {
    barrier_symbol == position_symbol
        && source_filter.map_or_else(
            || {
                identity
                    .sources
                    .iter()
                    .any(|source| source == barrier_source)
            },
            |source| source == barrier_source,
        )
        && (barrier_trade_id.is_some_and(|id| {
            identity
                .canonical_trade_ids
                .iter()
                .any(|current| current == id)
        }) || barrier_parent_order_id.is_some_and(|id| {
            identity
                .parent_order_ids
                .iter()
                .any(|current| current == id)
        }))
}

fn active_position_fill_identities(
    trades: &[PositionTrade],
    symbol: &str,
    source: Option<&str>,
) -> ActivePositionIdentity {
    let lots = active_position_open_fill_lots(trades, symbol, source);
    let fill_ids = lots
        .iter()
        .filter_map(|lot| lot.trade.fill_id.clone())
        .collect::<Vec<_>>();
    let identity = (!lots.is_empty() && fill_ids.len() == lots.len())
        .then(|| format!("pm-position:v1:{}", fill_ids.join(",")));
    let canonical_ids = lots
        .iter()
        .filter_map(|lot| {
            lot.trade
                .lifecycle
                .as_ref()
                .map(|lifecycle| lifecycle.trade_id.clone())
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let parent_order_ids = lots
        .iter()
        .filter_map(|lot| lot.trade.parent_order_id.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let sources = lots
        .iter()
        .map(|lot| lot.trade.source.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let all_entry_fills_known = !lots.is_empty() && lots.iter().all(|lot| lot.trade.fee_known);
    let entry_fee_currency_is_quote = !lots.is_empty()
        && lots.iter().all(|lot| {
            symbol
                .split_once('-')
                .is_some_and(|(_, quote)| lot.trade.fee_currency == quote)
        });
    ActivePositionIdentity {
        position_identity: identity,
        canonical_trade_ids: canonical_ids,
        parent_order_ids,
        sources,
        entry_fill_ids: fill_ids,
        all_entry_fills_known,
        entry_fee_currency_is_quote,
    }
}

struct ActiveTradePosition {
    trade_id: String,
    position: Position,
    identity: ActivePositionIdentity,
}

/// Rebuild per-trade live positions from the exact fills that remain open
/// after chronological netting. This lets a later fill without lifecycle
/// metadata close an earlier lot without poisoning a different, exactly
/// identified active lifecycle.
fn active_trade_positions(
    trades: &[PositionTrade],
    aggregate: &Position,
    source: Option<&str>,
) -> Option<Vec<ActiveTradePosition>> {
    let lots = active_position_open_fill_lots(trades, &aggregate.symbol, source);
    if lots.iter().any(|lot| {
        lot.trade.fill_id.as_deref().is_none_or(str::is_empty)
            || lot
                .trade
                .lifecycle
                .as_ref()
                .is_none_or(|lifecycle| lifecycle.trade_id.trim().is_empty())
    }) {
        return None;
    }
    let mut lots_by_id = BTreeMap::<String, Vec<&ActiveFillLot<'_>>>::new();
    for lot in &lots {
        let trade_id = lot.trade.lifecycle.as_ref()?.trade_id.clone();
        lots_by_id.entry(trade_id).or_default().push(lot);
    }
    let mut active = Vec::new();
    for (trade_id, active_lots) in lots_by_id {
        let scoped_trades = trades
            .iter()
            .filter(|trade| {
                trade.symbol == aggregate.symbol
                    && source.is_none_or(|source| trade.source == source)
                    && trade
                        .lifecycle
                        .as_ref()
                        .is_some_and(|lifecycle| lifecycle.trade_id == trade_id)
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut scoped_position = summarize_positions_from(scoped_trades.iter())
            .positions
            .into_iter()
            .find(|position| position.symbol == aggregate.symbol)?;
        let quantity = active_lots
            .iter()
            .map(|lot| lot.signed_quantity)
            .sum::<f64>();
        if !quantity.is_finite()
            || quantity.abs() <= EPSILON
            || active_lots.iter().any(|lot| {
                !lot.signed_quantity.is_finite()
                    || !lot.trade.execution_price.is_finite()
                    || lot.trade.execution_price <= 0.0
                    || !lot.trade.quantity.is_finite()
                    || lot.trade.quantity <= 0.0
                    || (lot.trade.fee_known && !lot.trade.fee.is_finite())
            })
        {
            return None;
        }
        let absolute_quantity = active_lots
            .iter()
            .map(|lot| lot.signed_quantity.abs())
            .sum::<f64>();
        scoped_position.quantity = quantity;
        scoped_position.average_entry_price = active_lots
            .iter()
            .map(|lot| lot.signed_quantity.abs() * lot.trade.execution_price)
            .sum::<f64>()
            / absolute_quantity;
        scoped_position.entry_fees = active_lots
            .iter()
            .map(|lot| {
                if lot.trade.fee_known {
                    signed_fee_cashflow(lot.trade.fee)
                        * (lot.signed_quantity.abs() / lot.trade.quantity.abs())
                } else {
                    0.0
                }
            })
            .sum();
        scoped_position.known_fee_fills =
            active_lots.iter().filter(|lot| lot.trade.fee_known).count();
        scoped_position.unknown_fee_fills = active_lots
            .iter()
            .filter(|lot| !lot.trade.fee_known)
            .count();
        let mut scoped_identity =
            active_position_fill_identities(&scoped_trades, &aggregate.symbol, source);
        // The scoped lifecycle replay can retain a fill that was closed by an
        // unlinked ledger fill. The global active lots are authoritative for
        // current identity and fee coverage.
        scoped_identity.entry_fill_ids = active_lots
            .iter()
            .filter_map(|lot| lot.trade.fill_id.clone())
            .collect();
        scoped_identity.canonical_trade_ids = vec![trade_id.clone()];
        scoped_identity.position_identity = Some(format!(
            "pm-position:v1:{}",
            scoped_identity.entry_fill_ids.join(",")
        ));
        scoped_identity.all_entry_fills_known = active_lots.iter().all(|lot| lot.trade.fee_known);
        scoped_identity.entry_fee_currency_is_quote = active_lots.iter().all(|lot| {
            aggregate
                .symbol
                .split_once('-')
                .is_some_and(|(_, quote)| lot.trade.fee_currency == quote)
        });
        active.push(ActiveTradePosition {
            trade_id,
            position: scoped_position,
            identity: scoped_identity,
        });
    }
    if active.is_empty() {
        return None;
    }
    let quantity = active.iter().map(|row| row.position.quantity).sum::<f64>();
    let tolerance = EPSILON * aggregate.quantity.abs().max(1.0);
    // Never expose a scoped row when unidentified active fills could change
    // the aggregate exposure. A matching sum proves complete active fill
    // coverage even when some historical closes lacked lifecycle metadata.
    ((quantity - aggregate.quantity).abs() <= tolerance).then_some(active)
}

#[derive(Clone)]
struct OperationalFeeSchedule {
    symbol: String,
    ledger_epoch: String,
    ledger_high_water_cursor: u64,
    id: String,
    version: String,
    source_epoch: String,
    source_cursor: u64,
    source_record_id: String,
    source_timestamp_ms: u64,
    effective_from_ms: u64,
    effective_to_ms: Option<u64>,
    taker_rate: f64,
}

fn valid_exit_fee_schedule(
    schedule: Option<&OperationalFeeSchedule>,
    symbol: &str,
    at_ms: u64,
) -> bool {
    schedule.is_some_and(|schedule| {
        schedule.symbol == symbol
            && !schedule.ledger_epoch.trim().is_empty()
            && schedule.source_cursor <= schedule.ledger_high_water_cursor
            && !schedule.id.trim().is_empty()
            && !schedule.version.trim().is_empty()
            && !schedule.source_epoch.trim().is_empty()
            && schedule.source_cursor > 0
            && !schedule.source_record_id.trim().is_empty()
            && schedule.source_timestamp_ms <= at_ms
            && schedule.effective_from_ms > 0
            && schedule.effective_from_ms <= at_ms
            && schedule.effective_to_ms.is_none_or(|end| at_ms < end)
            && schedule.taker_rate.is_finite()
            && (0.0..=0.1).contains(&schedule.taker_rate)
    })
}

fn active_entry_fee_evidence_valid(
    trade: &PositionTrade,
    symbol: &str,
    quote_currency: &str,
    execution_timestamp_ms: u64,
    settled_execution_evidence: Option<&serde_json::Value>,
) -> bool {
    let exact_join_verified = settled_execution_evidence.is_some_and(|evidence| {
        exact_settled_entry_execution_valid(trade, symbol, quote_currency, Some(evidence))
    });
    let stored_event = trade.paper_exchange_fee_schedule_evidence.as_ref();
    let event = match stored_event {
        Some(event) => event,
        None if exact_join_verified => {
            let evidence = settled_execution_evidence.expect("verified evidence exists");
            let entry = evidence.get("entry").unwrap_or(evidence);
            let Some(event) = entry
                .get("fee_schedule")
                .and_then(|schedule| schedule.get("event"))
            else {
                return false;
            };
            event
        }
        None => return false,
    };
    let payload_symbol = event.get("symbol").and_then(serde_json::Value::as_str);
    let schedule_id = event
        .get("fee_schedule_id")
        .and_then(serde_json::Value::as_str);
    let schedule_version = event
        .get("fee_schedule_version")
        .and_then(serde_json::Value::as_str);
    let schedule_time = event
        .get("source_timestamp_utc_ms")
        .and_then(serde_json::Value::as_u64);
    let effective_from = event
        .get("effective_from_utc_ms")
        .and_then(serde_json::Value::as_u64);
    let effective_to = event
        .get("effective_to_utc_ms")
        .and_then(serde_json::Value::as_u64);
    let source_epoch = event
        .get("source_epoch")
        .and_then(serde_json::Value::as_str);
    let source_record_id = event
        .get("source_record_id")
        .and_then(serde_json::Value::as_str);
    let source_cursor = event
        .get("source_cursor")
        .and_then(serde_json::Value::as_u64);
    let settled_event = settled_execution_evidence
        .and_then(|evidence| evidence.get("entry").or(Some(evidence)))
        .and_then(|entry| entry.get("settlement"))
        .and_then(|settlement| settlement.get("event"));
    let settled_order_class = settled_event
        .and_then(|settlement| settlement.get("execution_origin"))
        .and_then(serde_json::Value::as_str)
        .map(|origin| match origin {
            "resting_limit" => "maker",
            "market_match" | "protective_barrier" | "vwap" | "twap" | "other" => "taker",
            _ => "unknown",
        });
    let order_class = trade
        .paper_exchange_fee_order_class
        .as_deref()
        .or_else(|| exact_join_verified.then_some(settled_order_class).flatten());
    let independent_fee = trade.paper_exchange_fee_amount;
    let independent_currency = trade.paper_exchange_fee_currency.as_deref();
    event.get("event_type").and_then(serde_json::Value::as_str) == Some("fee_schedule")
        && event
            .get("schema_version")
            .and_then(serde_json::Value::as_str)
            == Some("paper_exchange_financial_evidence:v1")
        && event
            .get("event_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
        && event
            .get("source_system")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
        && payload_symbol == Some(symbol)
        && schedule_id.is_some_and(|value| !value.trim().is_empty())
        && schedule_version.is_some_and(|value| !value.trim().is_empty())
        && trade
            .paper_exchange_fee_schedule_id
            .as_deref()
            .map_or(exact_join_verified, |stored| schedule_id == Some(stored))
        && trade
            .paper_exchange_fee_schedule_version
            .as_deref()
            .map_or(exact_join_verified, |stored| {
                schedule_version == Some(stored)
            })
        && schedule_time.is_some_and(|time| time <= execution_timestamp_ms)
        && effective_from.is_some_and(|start| start > 0 && start <= execution_timestamp_ms)
        && effective_to.is_none_or(|end| execution_timestamp_ms < end)
        && source_epoch.is_some_and(|value| !value.trim().is_empty())
        && source_record_id.is_some_and(|value| !value.trim().is_empty())
        && source_cursor.is_some_and(|cursor| cursor > 0)
        && event
            .get("maker_rate")
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|rate| rate.is_finite() && (0.0..=0.1).contains(&rate))
        && event
            .get("taker_rate")
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|rate| rate.is_finite() && (0.0..=0.1).contains(&rate))
        && matches!(order_class, Some("maker" | "taker"))
        && trade
            .paper_exchange_fee_order_class
            .as_deref()
            .map_or(exact_join_verified, |stored| {
                matches!(stored, "maker" | "taker")
                    && settled_order_class.is_none_or(|settled| settled == stored)
            })
        && trade.fee_known
        && trade.fee_currency == quote_currency
        && independent_currency.map_or(exact_join_verified, |currency| currency == quote_currency)
        && independent_fee.map_or(exact_join_verified, |fee| {
            fee.is_finite() && (fee.abs() - trade.fee.abs()).abs() <= 1e-8_f64.max(fee.abs() * 1e-8)
        })
}

fn exact_settled_entry_execution_valid(
    trade: &PositionTrade,
    symbol: &str,
    quote_currency: &str,
    lookup: Option<&serde_json::Value>,
) -> bool {
    let Some(lookup) = lookup else {
        return false;
    };
    let match_ledger_epoch = lookup
        .get("match_ledger_epoch")
        .and_then(serde_json::Value::as_str);
    let observed_max_cursor = lookup
        .get("observed_max_cursor")
        .and_then(serde_json::Value::as_u64);
    let entry = lookup.get("entry").unwrap_or(lookup);
    let execution_id = trade.paper_exchange_execution_id.as_deref();
    let source_epoch = trade.paper_exchange_source_epoch.as_deref();
    let source_cursor = trade.paper_exchange_source_cursor;
    let Some(settlement) = entry.get("settlement") else {
        return false;
    };
    let Some(settlement_event) = settlement.get("event") else {
        return false;
    };
    let Some(fee_schedule) = entry.get("fee_schedule") else {
        return false;
    };
    let Some(schedule_event) = fee_schedule.get("event") else {
        return false;
    };
    let stored_schedule_event = trade.paper_exchange_fee_schedule_evidence.as_ref();
    let Some(execution_id) = execution_id.filter(|id| !id.trim().is_empty()) else {
        return false;
    };
    let Some(source_epoch) = source_epoch.filter(|epoch| !epoch.trim().is_empty()) else {
        return false;
    };
    let Some(source_cursor) = source_cursor.filter(|cursor| *cursor > 0) else {
        return false;
    };
    let local_cursor = settlement
        .get("local_cursor")
        .and_then(serde_json::Value::as_u64);
    let settlement_provider_cursor = settlement
        .get("provider_cursor")
        .and_then(serde_json::Value::as_u64);
    let settlement_source_epoch = settlement
        .get("source_epoch")
        .and_then(serde_json::Value::as_str);
    let settlement_record_id = settlement
        .get("source_record_id")
        .and_then(serde_json::Value::as_str);
    let settlement_time = settlement
        .get("source_timestamp_utc_ms")
        .and_then(serde_json::Value::as_u64);
    let schedule_local_cursor = fee_schedule
        .get("local_cursor")
        .and_then(serde_json::Value::as_u64);
    let schedule_provider_cursor = fee_schedule
        .get("provider_cursor")
        .and_then(serde_json::Value::as_u64);
    let schedule_source_epoch = fee_schedule
        .get("source_epoch")
        .and_then(serde_json::Value::as_str);
    let schedule_record_id = fee_schedule
        .get("source_record_id")
        .and_then(serde_json::Value::as_str);
    let schedule_source_time = fee_schedule
        .get("source_timestamp_utc_ms")
        .and_then(serde_json::Value::as_u64);
    let event_order_class = match settlement_event
        .get("execution_origin")
        .and_then(serde_json::Value::as_str)
    {
        Some("resting_limit") => "maker",
        Some("market_match" | "protective_barrier" | "vwap" | "twap" | "other") => "taker",
        _ => return false,
    };
    let pm_side = serde_json::to_value(&trade.side)
        .ok()
        .and_then(|side| side.as_str().map(str::to_owned));
    let approximately_equal = |left: f64, right: f64| {
        left.is_finite()
            && right.is_finite()
            && (left - right).abs() <= 1e-9 * left.abs().max(right.abs()).max(1.0)
    };
    let schedule_meta_matches = stored_schedule_event.is_none_or(|stored| {
        [
            "schema_version",
            "source_system",
            "source_epoch",
            "source_cursor",
            "source_record_id",
            "source_timestamp_utc_ms",
            "event_id",
            "fee_schedule_id",
            "fee_schedule_version",
            "symbol",
            "effective_from_utc_ms",
            "effective_to_utc_ms",
            "maker_rate",
            "taker_rate",
        ]
        .iter()
        .all(|key| stored.get(*key) == schedule_event.get(*key))
    });
    let quantity = settlement_event
        .get("quantity")
        .and_then(serde_json::Value::as_f64);
    let price = settlement_event
        .get("price")
        .and_then(serde_json::Value::as_f64);
    let fee = settlement_event
        .get("fee")
        .and_then(serde_json::Value::as_f64);
    let fee_currency = settlement_event
        .get("fee_currency")
        .and_then(serde_json::Value::as_str);
    let schedule_id = settlement_event
        .get("fee_schedule_id")
        .and_then(serde_json::Value::as_str);
    let schedule_version = settlement_event
        .get("fee_schedule_version")
        .and_then(serde_json::Value::as_str);
    let execution_time_is_covered = settlement_time.is_some_and(|at| {
        schedule_event
            .get("effective_from_utc_ms")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|from| from > 0 && from <= at)
            && schedule_event
                .get("effective_to_utc_ms")
                .and_then(serde_json::Value::as_u64)
                .is_none_or(|to| at < to)
            && schedule_event
                .get("source_timestamp_utc_ms")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|timestamp| timestamp > 0 && timestamp <= at)
    });
    let applied_rate = match event_order_class {
        "maker" => schedule_event.get("maker_rate"),
        _ => schedule_event.get("taker_rate"),
    }
    .and_then(serde_json::Value::as_f64);
    let applied_rate_is_valid =
        applied_rate.is_some_and(|rate| rate.is_finite() && (0.0..=0.1).contains(&rate));
    let expected_fee = quantity
        .zip(price)
        .zip(applied_rate)
        .map(|((quantity, price), rate)| -(quantity * price * rate));
    entry
        .get("execution_id")
        .and_then(serde_json::Value::as_str)
        == Some(execution_id)
        && entry
            .get("execution_status")
            .and_then(serde_json::Value::as_str)
            == Some("matched")
        && entry
            .get("fee_schedule_status")
            .and_then(serde_json::Value::as_str)
            == Some("matched")
        && match_ledger_epoch == Some(source_epoch)
        && observed_max_cursor
            .is_some_and(|max| local_cursor.is_some_and(|cursor| cursor > 0 && cursor <= max))
        && settlement
            .get("source_system")
            .and_then(serde_json::Value::as_str)
            == Some("paper_exchange_simulator")
        && settlement_source_epoch == Some(source_epoch)
        && settlement_provider_cursor == Some(source_cursor)
        && settlement_record_id == Some(execution_id)
        && settlement_time.is_some_and(|at| at > 0)
        && trade.paper_exchange_schema_version.as_deref() == Some("paper_exchange_match:v1")
        && trade
            .paper_exchange_request_fingerprint
            .as_deref()
            .is_some_and(|fingerprint| !fingerprint.trim().is_empty())
        && settlement_event
            .get("schema_version")
            .and_then(serde_json::Value::as_str)
            == Some("paper_exchange_financial_evidence:v1")
        && settlement_event
            .get("event_type")
            .and_then(serde_json::Value::as_str)
            == Some("settled_execution")
        && settlement_event
            .get("event_id")
            .and_then(serde_json::Value::as_str)
            == Some(format!("paper-settlement:{execution_id}").as_str())
        && settlement_event
            .get("source_system")
            .and_then(serde_json::Value::as_str)
            == Some("paper_exchange_simulator")
        && settlement_event
            .get("source_epoch")
            .and_then(serde_json::Value::as_str)
            == Some(source_epoch)
        && settlement_event
            .get("source_cursor")
            .and_then(serde_json::Value::as_u64)
            == Some(source_cursor)
        && settlement_event
            .get("source_record_id")
            .and_then(serde_json::Value::as_str)
            == Some(execution_id)
        && settlement_event
            .get("source_timestamp_utc_ms")
            .and_then(serde_json::Value::as_u64)
            == settlement_time
        && schedule_local_cursor.is_some_and(|cursor| {
            cursor > 0 && observed_max_cursor.is_some_and(|max| cursor <= max)
        })
        && fee_schedule
            .get("source_system")
            .and_then(serde_json::Value::as_str)
            == schedule_event
                .get("source_system")
                .and_then(serde_json::Value::as_str)
        && schedule_source_epoch
            == schedule_event
                .get("source_epoch")
                .and_then(serde_json::Value::as_str)
        && schedule_provider_cursor
            == schedule_event
                .get("source_cursor")
                .and_then(serde_json::Value::as_u64)
        && schedule_record_id
            == schedule_event
                .get("source_record_id")
                .and_then(serde_json::Value::as_str)
        && schedule_source_time
            == schedule_event
                .get("source_timestamp_utc_ms")
                .and_then(serde_json::Value::as_u64)
        && settlement_event
            .get("execution_id")
            .and_then(serde_json::Value::as_str)
            == Some(execution_id)
        && settlement_event
            .get("symbol")
            .and_then(serde_json::Value::as_str)
            == Some(symbol)
        && settlement_event
            .get("side")
            .and_then(serde_json::Value::as_str)
            == pm_side.as_deref()
        && quantity.is_some_and(|value| approximately_equal(value, trade.quantity))
        && price.is_some_and(|value| approximately_equal(value, trade.execution_price))
        && quantity.is_some_and(|value| {
            trade
                .paper_exchange_source_quantity
                .is_some_and(|source| approximately_equal(value, source))
        })
        && price.is_some_and(|value| {
            trade
                .paper_exchange_source_price
                .is_some_and(|source| approximately_equal(value, source))
        })
        && entry
            .get("match_fill_cursor")
            .and_then(serde_json::Value::as_u64)
            == Some(source_cursor)
        && entry
            .get("match_symbol")
            .and_then(serde_json::Value::as_str)
            == Some(symbol)
        && entry.get("match_side").and_then(serde_json::Value::as_str) == pm_side.as_deref()
        && entry
            .get("match_quantity")
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|value| approximately_equal(value, trade.quantity))
        && entry
            .get("match_price")
            .and_then(serde_json::Value::as_f64)
            .is_some_and(|value| approximately_equal(value, trade.execution_price))
        && trade.paper_exchange_source_complete == Some(true)
        && trade
            .paper_exchange_fee_order_class
            .as_deref()
            .is_none_or(|order_class| order_class == event_order_class)
        && fee_currency == Some(quote_currency)
        && trade
            .paper_exchange_fee_currency
            .as_deref()
            .is_none_or(|currency| currency == quote_currency)
        && fee.is_some_and(|value| {
            trade
                .paper_exchange_fee_amount
                .is_none_or(|source| approximately_equal(value, source))
                && approximately_equal(value.abs(), trade.fee.abs())
        })
        && trade
            .paper_exchange_fee_schedule_id
            .as_deref()
            .is_none_or(|stored| Some(stored) == schedule_id)
        && trade
            .paper_exchange_fee_schedule_version
            .as_deref()
            .is_none_or(|stored| Some(stored) == schedule_version)
        && schedule_event
            .get("event_type")
            .and_then(serde_json::Value::as_str)
            == Some("fee_schedule")
        && schedule_event
            .get("schema_version")
            .and_then(serde_json::Value::as_str)
            == Some("paper_exchange_financial_evidence:v1")
        && schedule_event
            .get("event_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|id| !id.trim().is_empty())
        && schedule_event
            .get("source_system")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
        && schedule_event
            .get("source_epoch")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
        && schedule_event
            .get("source_cursor")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|cursor| cursor > 0)
        && schedule_event
            .get("source_record_id")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
        && schedule_event
            .get("symbol")
            .and_then(serde_json::Value::as_str)
            == Some(symbol)
        && schedule_event
            .get("fee_schedule_id")
            .and_then(serde_json::Value::as_str)
            == schedule_id
        && schedule_event
            .get("fee_schedule_version")
            .and_then(serde_json::Value::as_str)
            == schedule_version
        && schedule_meta_matches
        && execution_time_is_covered
        && applied_rate_is_valid
        && expected_fee
            .is_some_and(|expected| fee.is_some_and(|actual| approximately_equal(expected, actual)))
}

async fn current_operational_settled_execution_evidence(
    paper_exchange_endpoint: &str,
    execution_ids: &[String],
) -> std::collections::HashMap<String, serde_json::Value> {
    current_operational_settled_execution_evidence_inner(
        paper_exchange_endpoint,
        execution_ids,
        false,
    )
    .await
}

async fn current_operational_settled_execution_evidence_for_display(
    paper_exchange_endpoint: &str,
    execution_ids: &[String],
) -> std::collections::HashMap<String, serde_json::Value> {
    current_operational_settled_execution_evidence_inner(
        paper_exchange_endpoint,
        execution_ids,
        true,
    )
    .await
}

async fn current_operational_settled_execution_evidence_inner(
    paper_exchange_endpoint: &str,
    execution_ids: &[String],
    bounded_display_read: bool,
) -> std::collections::HashMap<String, serde_json::Value> {
    const MAX_EXECUTION_IDS: usize = 128;
    if execution_ids.is_empty() || execution_ids.len() > MAX_EXECUTION_IDS {
        return std::collections::HashMap::new();
    }
    let unique_ids = execution_ids
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
    if unique_ids.iter().any(|id| {
        id.is_empty()
            || id.len() > 256
            || id.chars().any(|character| {
                !character.is_ascii_alphanumeric() && !matches!(character, '-' | '_' | '.' | ':')
            })
    }) {
        return std::collections::HashMap::new();
    }
    let path = format!(
        "/internal/financial/settled-executions?execution_ids={}",
        unique_ids
            .iter()
            .map(|id| id.as_str())
            .collect::<Vec<_>>()
            .join(",")
    );
    if path.len() > 8_192 {
        return std::collections::HashMap::new();
    }
    let snapshot_result = if bounded_display_read {
        paper_exchange_client::paper_exchange_display_get_at(paper_exchange_endpoint, &path).await
    } else {
        paper_exchange_client::paper_exchange_get_at(paper_exchange_endpoint, &path).await
    };
    let Some(snapshot) = snapshot_result.ok()
    else {
        return std::collections::HashMap::new();
    };
    let (
        Some(match_ledger_epoch),
        Some(financial_evidence_epoch),
        Some(observed_max_cursor),
        Some(entries),
    ) = (
        snapshot
            .get("match_ledger_epoch")
            .and_then(serde_json::Value::as_str),
        snapshot
            .get("financial_evidence_epoch")
            .and_then(serde_json::Value::as_str),
        snapshot
            .get("observed_max_cursor")
            .and_then(serde_json::Value::as_u64),
        snapshot
            .get("executions")
            .and_then(serde_json::Value::as_array),
    )
    else {
        return std::collections::HashMap::new();
    };
    if match_ledger_epoch.trim().is_empty()
        || financial_evidence_epoch.trim().is_empty()
        || snapshot
            .get("schema_version")
            .and_then(serde_json::Value::as_str)
            != Some("paper_exchange_financial_evidence:v1")
        || snapshot
            .get("evidence_kind")
            .and_then(serde_json::Value::as_str)
            != Some("paper_exchange_settled_execution_exact_id_lookup")
    {
        return std::collections::HashMap::new();
    }
    let mut result = std::collections::HashMap::new();
    let mut seen = std::collections::HashSet::new();
    for entry in entries {
        let Some(execution_id) = entry
            .get("execution_id")
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        if !unique_ids
            .iter()
            .any(|requested| requested.as_str() == execution_id)
            || !seen.insert(execution_id.to_owned())
        {
            result.remove(execution_id);
            continue;
        }
        result.insert(
            execution_id.to_owned(),
            serde_json::json!({
                "match_ledger_epoch": match_ledger_epoch,
                "financial_evidence_epoch": financial_evidence_epoch,
                "observed_max_cursor": observed_max_cursor,
                "entry": entry,
            }),
        );
    }
    result
}

#[cfg(not(test))]
async fn attach_exact_settled_fee_evidence(
    trades: &mut [PositionTrade],
    paper_exchange_endpoint: &str,
) {
    const MAX_TRADE_ROWS: usize = 500;
    if trades.is_empty() || trades.len() > MAX_TRADE_ROWS {
        return;
    }
    let execution_ids = trades
        .iter()
        .filter_map(|trade| trade.paper_exchange_execution_id.clone())
        .collect::<Vec<_>>();
    if execution_ids.len() != trades.len() {
        return;
    }
    let unique = execution_ids
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
    if unique.len() != execution_ids.len() {
        return;
    }
    // Preserve the exact same settled evidence while avoiding serial
    // Paper Exchange round trips for large all-time activity snapshots.
    let settled_chunks = futures_util::future::join_all(
        execution_ids.chunks(128).map(|chunk| {
            current_operational_settled_execution_evidence(paper_exchange_endpoint, chunk)
        }),
    )
    .await;
    let mut settled = std::collections::HashMap::new();
    for chunk in settled_chunks {
        settled.extend(chunk);
    }
    for trade in trades {
        let Some(execution_id) = trade.paper_exchange_execution_id.as_deref() else {
            continue;
        };
        let Some(evidence) = settled.get(execution_id) else {
            continue;
        };
        let Some((_, quote_currency)) = trade.symbol.split_once('-') else {
            continue;
        };
        let validation_status = if exact_settled_entry_execution_valid(
            trade,
            &trade.symbol,
            quote_currency,
            Some(evidence),
        ) {
            "verified"
        } else {
            "mismatch"
        };
        // This response-level flag means settled authoritative fee evidence,
        // not merely a finite match-reported fee in the PM ledger.
        trade.fee_known = validation_status == "verified";
        trade.paper_exchange_settled_execution_evidence = Some(serde_json::json!({
            "validation_status": validation_status,
            "lookup": evidence,
        }));
    }
}

#[cfg(test)]
async fn attach_exact_settled_fee_evidence(
    _trades: &mut [PositionTrade],
    _paper_exchange_endpoint: &str,
) {
}

#[derive(Deserialize)]
struct ClosedTradeReconciliationQuery {
    trade_id: String,
}

const MAX_CLOSED_TRADE_RECONCILIATION_RECEIPT_BYTES: usize = 8 * 1024;

fn closed_trade_reconciliation_receipt_fits_learning_budget(receipt: &serde_json::Value) -> bool {
    serde_json::to_vec(receipt)
        .is_ok_and(|encoded| encoded.len() <= MAX_CLOSED_TRADE_RECONCILIATION_RECEIPT_BYTES)
}

fn closed_trade_reconciliation_failure_status(reason: &str) -> &'static str {
    if reason.contains("mismatch") {
        "mismatch"
    } else {
        "partial"
    }
}

fn settlement_timestamp_precedes_pm_fill(
    settlement_timestamp_ms: Option<u64>,
    pm_fill_timestamp_ms: u64,
    reconciled_at_ms: u64,
) -> bool {
    settlement_timestamp_ms.is_some_and(|settlement_timestamp| {
        settlement_timestamp > 0
            && pm_fill_timestamp_ms > 0
            && settlement_timestamp <= pm_fill_timestamp_ms
            && pm_fill_timestamp_ms <= reconciled_at_ms
    })
}

async fn get_closed_trade_reconciliation(
    State(store): State<Arc<PositionStore>>,
    Query(query): Query<ClosedTradeReconciliationQuery>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if query.trade_id.trim().is_empty()
        || query.trade_id.len() > 256
        || query.trade_id.chars().any(|character| {
            !character.is_ascii_alphanumeric() && !matches!(character, '-' | '_' | '.' | ':')
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "A bounded canonical trade ID is required".into(),
        ));
    }

    // Clone only the exact lifecycle rows while holding the PM ledger lock.
    // The Paper Exchange request below runs after releasing the lock.
    let rows = {
        let ledger = store.ledger.lock().await;
        ledger
            .trades
            .iter()
            .filter(|trade| {
                trade.source == "auto"
                    && trade
                        .lifecycle
                        .as_ref()
                        .is_some_and(|identity| identity.trade_id == query.trade_id)
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    let Some(first) = rows.first() else {
        return Ok(Json(
            serde_json::json!({"status":"unavailable","reason":"canonical_trade_fills_missing","receipt":null}),
        ));
    };
    if rows.len() > 128 {
        return Ok(Json(
            serde_json::json!({"status":"partial","reason":"closed_trade_fill_count_exceeds_exact_lookup_bound","receipt":null}),
        ));
    }
    let mut execution_ids = rows
        .iter()
        .filter_map(|trade| trade.paper_exchange_execution_id.clone())
        .collect::<Vec<_>>();
    execution_ids.sort();
    execution_ids.dedup();
    if execution_ids.len() != rows.len() {
        return Ok(Json(
            serde_json::json!({"status":"partial","reason":"paper_exchange_execution_identity_missing_or_duplicate","receipt":null}),
        ));
    }
    let paper_exchange_endpoint = store.paper_exchange_endpoint();
    let evidence =
        current_operational_settled_execution_evidence(&paper_exchange_endpoint, &execution_ids)
            .await;
    let reconciled_at_ms = store.now_ms().map_err(internal_error)?;
    let lifecycle = first.lifecycle.as_ref().expect("filtered lifecycle row");
    let (receipt, reason) = closed_trade_reconciliation_receipt(
        &rows,
        lifecycle,
        &query.trade_id,
        &evidence,
        reconciled_at_ms,
    );
    Ok(Json(match receipt {
        Some(receipt) => serde_json::json!({"status":"reconciled","receipt":receipt}),
        None => {
            let status = closed_trade_reconciliation_failure_status(reason);
            serde_json::json!({"status":status,"reason":reason,"receipt":null})
        }
    }))
}

fn closed_trade_reconciliation_receipt(
    rows: &[PositionTrade],
    lifecycle: &CanonicalLifecycleLink,
    canonical_trade_id: &str,
    settled: &std::collections::HashMap<String, serde_json::Value>,
    reconciled_at_ms: u64,
) -> (Option<serde_json::Value>, &'static str) {
    const SOURCE: &str = "paper_exchange_settled_execution_exact_id_lookup";
    let fail = |reason| (None, reason);
    if rows.is_empty()
        || lifecycle.schema_version != 1
        || lifecycle.trade_id != canonical_trade_id
        || lifecycle.episode_id.trim().is_empty()
        || lifecycle.opportunity_id.trim().is_empty()
        || rows.iter().any(|trade| {
            trade.lifecycle.as_ref().is_none_or(|candidate| {
                candidate.schema_version != lifecycle.schema_version
                    || candidate.trade_id != lifecycle.trade_id
                    || candidate.episode_id != lifecycle.episode_id
                    || candidate.opportunity_id != lifecycle.opportunity_id
            })
        })
    {
        return fail("canonical_lifecycle_identity_incomplete_or_mismatched");
    }

    let mut ordered = rows.iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| {
        left.timestamp
            .cmp(&right.timestamp)
            .then(left.id.cmp(&right.id))
    });
    let entry_side = ordered[0].side.clone();
    let exit_side = match &entry_side {
        TradeSide::Buy => TradeSide::Sell,
        TradeSide::Sell => TradeSide::Buy,
    };
    let entry_rows = ordered
        .iter()
        .copied()
        .filter(|trade| trade.side == entry_side)
        .collect::<Vec<_>>();
    let exit_rows = ordered
        .iter()
        .copied()
        .filter(|trade| trade.side == exit_side)
        .collect::<Vec<_>>();
    if entry_rows.is_empty() || exit_rows.is_empty() {
        return fail("closed_trade_entry_or_exit_rows_missing");
    }
    let entry_quantity = entry_rows.iter().map(|trade| trade.quantity).sum::<f64>();
    let exit_quantity = exit_rows.iter().map(|trade| trade.quantity).sum::<f64>();
    if !entry_quantity.is_finite()
        || !exit_quantity.is_finite()
        || entry_quantity <= 0.0
        || exit_quantity <= 0.0
        || (entry_quantity - exit_quantity).abs()
            > 1e-9 * entry_quantity.max(exit_quantity).max(1.0)
    {
        return fail("trade_fill_quantities_do_not_prove_closed_position");
    }
    let symbol = ordered[0].symbol.as_str();
    let Some((_, quote_currency)) = symbol.split_once('-') else {
        return fail("trade_symbol_quote_currency_missing");
    };
    if ordered.iter().any(|trade| trade.symbol != symbol) {
        return fail("trade_fill_symbols_mismatch");
    }
    let entry_fill_ids = entry_rows
        .iter()
        .filter_map(|trade| trade.fill_id.clone())
        .collect::<Vec<_>>();
    let exit_fill_ids = exit_rows
        .iter()
        .filter_map(|trade| trade.fill_id.clone())
        .collect::<Vec<_>>();

    let mut fill_ids = std::collections::BTreeSet::new();
    let mut executions = Vec::with_capacity(ordered.len());
    let mut common_match_epoch: Option<String> = None;
    let mut common_financial_epoch: Option<String> = None;
    let mut common_observed_cursor: Option<u64> = None;
    for (role, role_rows) in [("entry", entry_rows), ("exit", exit_rows)] {
        for trade in role_rows {
            let (Some(fill_id), Some(execution_id), Some(parent_order_id), Some(client_order_id)) = (
                trade
                    .fill_id
                    .as_deref()
                    .filter(|value| !value.trim().is_empty()),
                trade
                    .paper_exchange_execution_id
                    .as_deref()
                    .filter(|value| !value.trim().is_empty()),
                trade
                    .parent_order_id
                    .as_deref()
                    .filter(|value| !value.trim().is_empty()),
                trade
                    .client_order_id
                    .as_deref()
                    .filter(|value| !value.trim().is_empty()),
            ) else {
                return fail("pm_fill_or_execution_identity_missing");
            };
            if !fill_ids.insert(fill_id.to_owned())
                || !trade.fee_known
                || trade.fee_currency != quote_currency
                || !trade.quantity.is_finite()
                || trade.quantity <= 0.0
                || !trade.execution_price.is_finite()
                || trade.execution_price <= 0.0
                || !trade.fee.is_finite()
            {
                return fail("pm_fill_identity_or_fee_incomplete");
            }
            let Some(lookup) = settled.get(execution_id) else {
                return fail("paper_exchange_settlement_missing");
            };
            let entry = lookup.get("entry").unwrap_or(lookup);
            let Some(settlement) = entry.get("settlement") else {
                return fail("paper_exchange_settlement_missing");
            };
            let Some(settlement_event) = settlement.get("event") else {
                return fail("paper_exchange_settlement_event_missing");
            };
            let Some(fee_schedule) = entry.get("fee_schedule") else {
                return fail("paper_exchange_fee_schedule_missing");
            };
            let Some(schedule_event) = fee_schedule.get("event") else {
                return fail("paper_exchange_fee_schedule_event_missing");
            };
            let match_epoch = lookup
                .get("match_ledger_epoch")
                .and_then(serde_json::Value::as_str);
            let financial_epoch = lookup
                .get("financial_evidence_epoch")
                .and_then(serde_json::Value::as_str);
            let observed_cursor = lookup
                .get("observed_max_cursor")
                .and_then(serde_json::Value::as_u64);
            let settlement_epoch = settlement
                .get("source_epoch")
                .and_then(serde_json::Value::as_str);
            let settlement_record_id = settlement
                .get("source_record_id")
                .and_then(serde_json::Value::as_str);
            let settlement_event_id = settlement_event
                .get("event_id")
                .and_then(serde_json::Value::as_str);
            let settlement_provider_cursor = settlement
                .get("provider_cursor")
                .and_then(serde_json::Value::as_u64);
            let settlement_local_cursor = settlement
                .get("local_cursor")
                .and_then(serde_json::Value::as_u64);
            let settlement_timestamp = settlement
                .get("source_timestamp_utc_ms")
                .and_then(serde_json::Value::as_u64);
            let pex_event_order = settlement_event
                .get("order_id")
                .and_then(serde_json::Value::as_str);
            let pex_fee = settlement_event
                .get("fee")
                .and_then(serde_json::Value::as_f64);
            let pex_fee_currency = settlement_event
                .get("fee_currency")
                .and_then(serde_json::Value::as_str);
            let schedule_id = settlement_event
                .get("fee_schedule_id")
                .and_then(serde_json::Value::as_str);
            let schedule_version = settlement_event
                .get("fee_schedule_version")
                .and_then(serde_json::Value::as_str);
            let execution_origin = settlement_event
                .get("execution_origin")
                .and_then(serde_json::Value::as_str);
            let order_class = match execution_origin {
                Some("resting_limit") => "maker",
                Some("market_match" | "protective_barrier" | "vwap" | "twap" | "other") => "taker",
                _ => return fail("paper_exchange_execution_order_class_invalid"),
            };
            let Some(pm_side) = serde_json::to_value(&trade.side)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
            else {
                return fail("pm_fill_side_invalid");
            };
            let approximately_equal = |left: f64, right: f64| {
                left.is_finite()
                    && right.is_finite()
                    && (left - right).abs() <= 1e-9 * left.abs().max(right.abs()).max(1.0)
            };
            macro_rules! require_settlement_match {
                ($condition:expr, $reason:literal) => {
                    if !$condition {
                        return fail($reason);
                    }
                };
            }
            require_settlement_match!(
                exact_settled_entry_execution_valid(trade, symbol, quote_currency, Some(lookup)),
                "paper_exchange_exact_settled_execution_mismatch"
            );
            require_settlement_match!(
                active_entry_fee_evidence_valid(
                    trade,
                    symbol,
                    quote_currency,
                    trade.timestamp,
                    Some(lookup),
                ),
                "paper_exchange_fee_evidence_mismatch"
            );
            require_settlement_match!(
                pex_event_order == Some(parent_order_id),
                "paper_exchange_order_id_mismatch"
            );
            require_settlement_match!(
                parent_order_id == client_order_id,
                "pm_parent_client_order_id_mismatch"
            );
            require_settlement_match!(
                settlement_event
                    .get("client_order_id")
                    .is_none_or(|value| value.as_str() == Some(client_order_id)),
                "paper_exchange_client_order_id_mismatch"
            );
            require_settlement_match!(
                pex_fee.is_some_and(|fee| approximately_equal(fee, -trade.fee.abs())),
                "paper_exchange_fee_amount_mismatch"
            );
            require_settlement_match!(
                schedule_id.is_some_and(|value| !value.is_empty()),
                "paper_exchange_fee_schedule_id_missing_mismatch"
            );
            require_settlement_match!(
                schedule_version.is_some_and(|value| !value.is_empty()),
                "paper_exchange_fee_schedule_version_missing_mismatch"
            );
            require_settlement_match!(
                match_epoch.is_some_and(|epoch| !epoch.trim().is_empty()),
                "paper_exchange_match_ledger_epoch_missing_mismatch"
            );
            require_settlement_match!(
                financial_epoch.is_some_and(|epoch| !epoch.trim().is_empty()),
                "paper_exchange_financial_evidence_epoch_missing_mismatch"
            );
            require_settlement_match!(
                observed_cursor.is_some_and(|cursor| cursor > 0),
                "paper_exchange_observed_cursor_missing_mismatch"
            );
            require_settlement_match!(
                settlement_local_cursor.is_some_and(|cursor| {
                    cursor > 0 && cursor <= observed_cursor.unwrap_or_default()
                }),
                "paper_exchange_settlement_local_cursor_invalid_mismatch"
            );
            require_settlement_match!(
                settlement_provider_cursor.is_some_and(|cursor| {
                    cursor > 0 && cursor <= observed_cursor.unwrap_or_default()
                }),
                "paper_exchange_settlement_provider_cursor_invalid_mismatch"
            );
            require_settlement_match!(
                settlement_epoch == match_epoch,
                "paper_exchange_settlement_epoch_mismatch"
            );
            require_settlement_match!(
                settlement_record_id == Some(execution_id),
                "paper_exchange_settlement_record_id_mismatch"
            );
            require_settlement_match!(
                settlement_event_id.is_some_and(|value| !value.is_empty()),
                "paper_exchange_settlement_event_id_missing_mismatch"
            );
            require_settlement_match!(
                settlement_provider_cursor == trade.paper_exchange_source_cursor,
                "pm_paper_exchange_source_cursor_mismatch"
            );
            require_settlement_match!(
                settlement_timestamp_precedes_pm_fill(
                    settlement_timestamp,
                    trade.timestamp,
                    reconciled_at_ms,
                ),
                "paper_exchange_settlement_timestamp_invalid_mismatch"
            );
            require_settlement_match!(
                pex_fee_currency.is_some_and(|currency| currency == quote_currency),
                "paper_exchange_fee_currency_mismatch"
            );
            require_settlement_match!(
                common_match_epoch
                    .as_deref()
                    .is_none_or(|epoch| Some(epoch) == match_epoch),
                "paper_exchange_match_ledger_epoch_inconsistent_across_fills_mismatch"
            );
            require_settlement_match!(
                common_financial_epoch
                    .as_deref()
                    .is_none_or(|epoch| Some(epoch) == financial_epoch),
                "paper_exchange_financial_evidence_epoch_inconsistent_across_fills_mismatch"
            );
            require_settlement_match!(
                common_observed_cursor.is_none_or(|cursor| Some(cursor) == observed_cursor),
                "paper_exchange_observed_cursor_inconsistent_across_fills_mismatch"
            );
            common_match_epoch.get_or_insert_with(|| match_epoch.unwrap_or_default().to_owned());
            common_financial_epoch
                .get_or_insert_with(|| financial_epoch.unwrap_or_default().to_owned());
            common_observed_cursor.get_or_insert(observed_cursor.unwrap_or_default());
            let schedule_source_system = fee_schedule
                .get("source_system")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let schedule_source_epoch = fee_schedule
                .get("source_epoch")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let schedule_record_id = fee_schedule
                .get("source_record_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let schedule_event_id = schedule_event
                .get("event_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let schedule_provider_cursor = fee_schedule
                .get("provider_cursor")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or_default();
            let schedule_local_cursor = fee_schedule
                .get("local_cursor")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or_default();
            let schedule_timestamp = fee_schedule
                .get("source_timestamp_utc_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or_default();
            let schedule_effective_at = schedule_event
                .get("effective_from_utc_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or_default();
            if schedule_source_system.trim().is_empty()
                || schedule_source_epoch.trim().is_empty()
                || schedule_record_id.trim().is_empty()
                || schedule_event_id.trim().is_empty()
                || schedule_provider_cursor == 0
                || schedule_provider_cursor > observed_cursor.unwrap_or_default()
                || schedule_local_cursor == 0
                || schedule_local_cursor > observed_cursor.unwrap_or_default()
                || schedule_timestamp == 0
                || schedule_timestamp > settlement_timestamp.unwrap_or_default()
                || schedule_timestamp > reconciled_at_ms
                || schedule_effective_at == 0
                || schedule_effective_at > settlement_timestamp.unwrap_or_default()
            {
                return fail("paper_exchange_fee_schedule_source_lineage_incomplete");
            }
            let mut execution = serde_json::json!({
                "role": role,
                "pm_fill_id": fill_id,
                "pm_row_id": trade.id,
                "pm_fill_timestamp_ms": trade.timestamp,
                "pm_order_id": parent_order_id,
                "pm_client_order_id": client_order_id,
                "paper_exchange_execution_id": execution_id,
                "paper_exchange_order_id": pex_event_order,
                "paper_exchange_client_order_id": pex_event_order,
                "pm_symbol": trade.symbol,
                "paper_exchange_symbol": settlement_event["symbol"],
                "pm_side": pm_side,
                "paper_exchange_side": settlement_event["side"],
                "pm_quantity": trade.quantity,
                "paper_exchange_quantity": settlement_event["quantity"],
                "pm_execution_price": trade.execution_price,
                "paper_exchange_execution_price": settlement_event["price"],
                "pm_fee_amount": -trade.fee.abs(),
                "pm_fee_currency": trade.fee_currency,
                "paper_exchange_fee_amount": pex_fee,
                "paper_exchange_fee_currency": pex_fee_currency,
                "fee_schedule_id": schedule_id,
                "fee_schedule_version": schedule_version,
                "fee_order_class": order_class,
                "match_fill_cursor": entry["match_fill_cursor"],
                "settlement_local_cursor": settlement_local_cursor,
                "settlement_provider_cursor": settlement_provider_cursor,
                "settlement_source_epoch": settlement_epoch,
                "settlement_source_system": settlement["source_system"],
                "settlement_source_record_id": settlement_record_id,
                "settlement_source_event_id": settlement_event_id,
                "settlement_source_timestamp_utc_ms": settlement_timestamp,
                "fee_schedule_source_system": schedule_source_system,
                "fee_schedule_source_epoch": schedule_source_epoch,
                "fee_schedule_source_record_id": schedule_record_id,
                "fee_schedule_source_event_id": schedule_event_id,
                "fee_schedule_provider_cursor": schedule_provider_cursor,
                "fee_schedule_local_cursor": schedule_local_cursor,
                "fee_schedule_timestamp_utc_ms": schedule_timestamp,
                "fee_schedule_effective_at_ms": schedule_effective_at,
            });
            execution["settlement_event"] = settlement_event.clone();
            execution["fee_schedule_event"] = schedule_event.clone();
            executions.push(execution);
        }
    }
    let receipt = serde_json::json!({
        "schema_version": 1,
        "status": "reconciled",
        "source": SOURCE,
        "match_ledger_epoch": common_match_epoch.unwrap_or_default(),
        "financial_evidence_epoch": common_financial_epoch.unwrap_or_default(),
        "observed_max_cursor": common_observed_cursor.unwrap_or_default(),
        "reconciled_at_ms": reconciled_at_ms,
        "canonical_trade_id": canonical_trade_id,
        "episode_id": lifecycle.episode_id,
        "opportunity_id": lifecycle.opportunity_id,
        "entry_fill_ids": entry_fill_ids,
        "exit_fill_ids": exit_fill_ids,
        "fills": executions,
    });
    if !closed_trade_reconciliation_receipt_fits_learning_budget(&receipt) {
        return fail("closed_trade_reconciliation_receipt_exceeds_learning_size_budget");
    }
    (Some(receipt), "reconciled")
}

#[derive(Clone)]
struct CachedOperationalFeeSchedule {
    cached_at_ms: u64,
    schedule: Option<OperationalFeeSchedule>,
}

static OPERATIONAL_FEE_SCHEDULE_CACHE: std::sync::OnceLock<
    tokio::sync::Mutex<std::collections::HashMap<String, CachedOperationalFeeSchedule>>,
> = std::sync::OnceLock::new();

async fn current_operational_fee_schedules(
    symbols: &[String],
    at_ms: u64,
) -> std::collections::HashMap<String, Option<OperationalFeeSchedule>> {
    const CACHE_TTL_MS: u64 = 10_000;
    const NEGATIVE_CACHE_TTL_MS: u64 = 1_000;
    const MAX_CACHE_SYMBOLS: usize = 256;
    let cache = OPERATIONAL_FEE_SCHEDULE_CACHE
        .get_or_init(|| tokio::sync::Mutex::new(std::collections::HashMap::new()));
    let mut result = std::collections::HashMap::new();
    let mut uncached = Vec::new();
    {
        let cache = cache.lock().await;
        for symbol in symbols {
            if let Some(cached) = cache.get(symbol) {
                let ttl = if cached.schedule.is_some() {
                    CACHE_TTL_MS
                } else {
                    NEGATIVE_CACHE_TTL_MS
                };
                if at_ms.saturating_sub(cached.cached_at_ms) <= ttl
                    && cached.schedule.as_ref().is_none_or(|schedule| {
                        valid_exit_fee_schedule(Some(schedule), symbol, at_ms)
                    })
                {
                    result.insert(symbol.clone(), cached.schedule.clone());
                    continue;
                }
            }
            uncached.push(symbol.clone());
        }
    }
    let fetched = if uncached.is_empty() {
        Some(std::collections::HashMap::new())
    } else {
        let path = format!(
            "/internal/financial/fee-schedules?symbols={}&at_utc_ms={at_ms}",
            uncached.join(",")
        );
        let snapshot = paper_exchange_client::paper_exchange_display_get(&path)
            .await
            .ok();
        snapshot.and_then(|snapshot| {
            if snapshot
                .get("captured_at_utc_ms")
                .and_then(serde_json::Value::as_u64)
                != Some(at_ms)
            {
                return None;
            }
            let ledger_epoch = snapshot
                .get("ledger_epoch")
                .and_then(serde_json::Value::as_str)?;
            if ledger_epoch.trim().is_empty() {
                return None;
            }
            let high_water = snapshot
                .get("observed_max_cursor")
                .and_then(serde_json::Value::as_u64)?;
            let entries = snapshot
                .get("schedules")
                .and_then(serde_json::Value::as_array)?;
            let mut fetched = std::collections::HashMap::new();
            for entry in entries {
                let symbol = entry.get("symbol").and_then(serde_json::Value::as_str)?;
                if !uncached.iter().any(|requested| requested == symbol) {
                    continue;
                }
                let schedule =
                    if entry.get("status").and_then(serde_json::Value::as_str) != Some("matched") {
                        None
                    } else {
                        let (
                            Some(id),
                            Some(version),
                            Some(source_epoch),
                            Some(source_cursor),
                            Some(source_record_id),
                            Some(source_timestamp_ms),
                            Some(effective_from_ms),
                            Some(taker_rate),
                        ) = (
                            entry
                                .get("fee_schedule_id")
                                .and_then(serde_json::Value::as_str),
                            entry
                                .get("fee_schedule_version")
                                .and_then(serde_json::Value::as_str),
                            entry
                                .get("source_epoch")
                                .and_then(serde_json::Value::as_str),
                            entry
                                .get("source_cursor")
                                .and_then(serde_json::Value::as_u64),
                            entry
                                .get("source_record_id")
                                .and_then(serde_json::Value::as_str),
                            entry
                                .get("source_timestamp_utc_ms")
                                .and_then(serde_json::Value::as_u64),
                            entry
                                .get("effective_from_utc_ms")
                                .and_then(serde_json::Value::as_u64),
                            entry.get("taker_rate").and_then(serde_json::Value::as_f64),
                        )
                        else {
                            fetched.insert(symbol.to_owned(), None);
                            continue;
                        };
                        let effective_to_ms = entry
                            .get("effective_to_utc_ms")
                            .and_then(serde_json::Value::as_u64);
                        if source_epoch.trim().is_empty()
                            || source_cursor == 0
                            || source_cursor > high_water
                            || id.trim().is_empty()
                            || version.trim().is_empty()
                            || source_record_id.trim().is_empty()
                            || source_timestamp_ms == 0
                            || source_timestamp_ms > at_ms
                            || effective_from_ms == 0
                            || !taker_rate.is_finite()
                            || !(0.0..=0.1).contains(&taker_rate.abs())
                        {
                            None
                        } else {
                            Some(OperationalFeeSchedule {
                                symbol: symbol.to_owned(),
                                ledger_epoch: ledger_epoch.to_owned(),
                                ledger_high_water_cursor: high_water,
                                id: id.to_owned(),
                                version: version.to_owned(),
                                source_epoch: source_epoch.to_owned(),
                                source_cursor,
                                source_record_id: source_record_id.to_owned(),
                                source_timestamp_ms,
                                effective_from_ms,
                                effective_to_ms,
                                taker_rate: taker_rate.abs(),
                            })
                        }
                    };
                fetched.insert(symbol.to_owned(), schedule);
            }
            for symbol in &uncached {
                fetched.entry(symbol.clone()).or_insert(None);
            }
            Some(fetched)
        })
    };
    let fetched = fetched.unwrap_or_else(|| {
        uncached
            .iter()
            .cloned()
            .map(|symbol| (symbol, None))
            .collect()
    });
    let mut cache = cache.lock().await;
    for symbol in &uncached {
        let schedule = fetched.get(symbol).cloned().flatten();
        if cache.len() >= MAX_CACHE_SYMBOLS && !cache.contains_key(symbol) {
            if let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, value)| value.cached_at_ms)
                .map(|(key, _)| key.clone())
            {
                cache.remove(&oldest);
            }
        }
        cache.insert(
            symbol.clone(),
            CachedOperationalFeeSchedule {
                cached_at_ms: at_ms,
                schedule: schedule.clone(),
            },
        );
        result.insert(symbol.clone(), schedule);
    }
    result
}

#[derive(Clone, Default, Serialize)]
struct OperationalPositionResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    trade_id: Option<String>,
    position_identity: Option<String>,
    canonical_trade_ids: Vec<String>,
    symbol: String,
    quantity: f64,
    average_entry_price: f64,
    realized_pnl: f64,
    entry_fees: f64,
    fees_paid: f64,
    last_trade_timestamp: u64,
    quote_currency: Option<String>,
    entry_value_quote: Option<f64>,
    entry_value_usd: Option<f64>,
    quote_fx_rate: Option<f64>,
    quote_fx_updated_at_ms: Option<u64>,
    quote_fx_source_record_id: Option<String>,
    executable_close_side: Option<String>,
    executable_mark: Option<f64>,
    observed_mark_price: Option<f64>,
    executable_bid: Option<f64>,
    executable_ask: Option<f64>,
    mark_age_ms: Option<u64>,
    mark_source_system: Option<String>,
    mark_source_epoch: Option<String>,
    mark_source_cursor: Option<u64>,
    mark_source_record_id: Option<String>,
    mark_updated_at_ms: Option<u64>,
    gross_unrealized_quote: Option<f64>,
    net_unrealized_quote: Option<f64>,
    net_unrealized_usd: Option<f64>,
    net_pnl_cost_scope: &'static str,
    entry_fees_quote: Option<f64>,
    estimated_exit_fee_rate: f64,
    projected_exit_fee_rate: Option<f64>,
    fee_schedule_status: &'static str,
    exit_fee_schedule_id: Option<String>,
    exit_fee_schedule_version: Option<String>,
    exit_fee_schedule_ledger_epoch: Option<String>,
    exit_fee_schedule_ledger_high_water_cursor: Option<u64>,
    exit_fee_schedule_source_epoch: Option<String>,
    exit_fee_schedule_source_cursor: Option<u64>,
    exit_fee_schedule_source_record_id: Option<String>,
    exit_fee_schedule_source_timestamp_ms: Option<u64>,
    known_fee_fills: usize,
    unknown_fee_fills: usize,
    signed_exposure_quote: Option<f64>,
    gross_exposure_quote: Option<f64>,
    signed_exposure_usd: Option<f64>,
    gross_exposure_usd: Option<f64>,
    breakeven_price: Option<f64>,
    net_edge_vs_breakeven_quote: Option<f64>,
    net_edge_vs_breakeven_percent: Option<f64>,
    valuation_status: &'static str,
    valuation_reasons: Vec<&'static str>,
    protection_status: &'static str,
    protection_exception: Option<bool>,
    protection_orders: Vec<BarrierOrder>,
    protection_markers: Vec<OperationalProtectionMarker>,
}

/// Apply the production, trade-scoped valuation gates to one exact active PM
/// lifecycle. Keeping this projection independent from the HTTP aggregation
/// makes the same validated path available to deterministic ledger tests.
fn project_trade_scoped_operational_position(
    base: &OperationalPositionResponse,
    active_trade: ActiveTradePosition,
    trades: &[PositionTrade],
    _source: Option<&str>,
    entry_execution_evidence: &std::collections::HashMap<String, serde_json::Value>,
    fee_schedule: Option<&OperationalFeeSchedule>,
    mark: Option<&MarketMark>,
    rates: Option<&UsdRatesResponse>,
    captured_at_ms: u64,
) -> (
    OperationalPositionResponse,
    ActivePositionIdentity,
    Position,
    bool,
    bool,
    Option<f64>,
) {
    let position = active_trade.position;
    let identity = active_trade.identity;
    let quote = position.symbol.split_once('-').map(|(_, quote)| quote);
    let close_side = if position.quantity > 0.0 {
        "bid"
    } else {
        "ask"
    };
    let close_mark = mark.and_then(|mark| {
        if position.quantity > 0.0 {
            mark.bid
        } else {
            mark.ask
        }
    });
    let mark_age_ms = mark.and_then(|mark| executable_mark_age_ms(mark, captured_at_ms));
    let mark_is_valid = mark.zip(close_mark).is_some_and(|(mark, price)| {
        operational_executable_mark_is_valid(mark, &position.symbol, price, captured_at_ms)
    });
    let valid_quantity = position.quantity.is_finite() && position.quantity.abs() > EPSILON;
    let entry_value_quote = (valid_quantity
        && position.average_entry_price.is_finite()
        && position.average_entry_price > 0.0)
        .then_some(position.quantity.abs() * position.average_entry_price);
    let active_fill_ids = identity
        .entry_fill_ids
        .iter()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    let active_fills = trades
        .iter()
        .filter(|trade| {
            trade
                .fill_id
                .as_ref()
                .is_some_and(|id| active_fill_ids.contains(id))
        })
        .collect::<Vec<_>>();
    let fee_currency_is_quote = quote.is_some()
        && identity.position_identity.is_some()
        && identity.all_entry_fills_known
        && identity.entry_fee_currency_is_quote
        && !active_fills.is_empty()
        && active_fills.len() == identity.entry_fill_ids.len();
    let entry_fee_evidence_valid = fee_currency_is_quote
        && active_fills.iter().all(|trade| {
            let exact_evidence = trade
                .paper_exchange_execution_id
                .as_ref()
                .and_then(|execution_id| entry_execution_evidence.get(execution_id));
            let execution_timestamp_ms = exact_evidence
                .and_then(|evidence| evidence.get("entry"))
                .and_then(|entry| entry.get("settlement"))
                .and_then(|settlement| settlement.get("source_timestamp_utc_ms"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(trade.timestamp);
            quote.is_some_and(|quote| {
                active_entry_fee_evidence_valid(
                    trade,
                    &position.symbol,
                    quote,
                    execution_timestamp_ms,
                    exact_evidence,
                ) && exact_evidence.is_some_and(|evidence| {
                    exact_settled_entry_execution_valid(
                        trade,
                        &position.symbol,
                        quote,
                        Some(evidence),
                    )
                })
            })
        });
    let valid_schedule = fee_schedule.filter(|schedule| {
        valid_exit_fee_schedule(Some(schedule), &position.symbol, captured_at_ms)
    });
    let fx = if quote == Some("USD") {
        Some(1.0)
    } else {
        quote.and_then(|quote| rates.and_then(|rates| rates.rates.get(quote).copied()))
    };
    let fx_at = quote
        .and_then(|quote| rates.and_then(|rates| rates.updated_at_by_currency.get(quote).copied()));
    let fx_id = quote
        .and_then(|quote| rates.and_then(|rates| rates.source_record_id_by_currency.get(quote)));
    let fx_valid = quote == Some("USD")
        || fx.zip(fx_at).zip(fx_id).is_some_and(|((rate, at), id)| {
            rate.is_finite()
                && rate > 0.0
                && at > 0
                && at <= captured_at_ms
                && captured_at_ms.saturating_sub(at) <= USD_RATE_STREAM_MAX_AGE.as_millis() as u64
                && !id.trim().is_empty()
        });
    let valid_fx = fx.filter(|_| fx_valid);
    let exit_fee_rate = valid_schedule.map(|schedule| schedule.taker_rate);
    let exit_fee_rate_valid =
        exit_fee_rate.is_some_and(|rate| rate.is_finite() && (0.0..1.0).contains(&rate));
    let gross = (mark_is_valid
        && position.average_entry_price.is_finite()
        && position.average_entry_price > 0.0)
        .then(|| position.quantity * (close_mark.unwrap() - position.average_entry_price));
    let exit_fee = (mark_is_valid && exit_fee_rate_valid)
        .then(|| position.quantity.abs() * close_mark.unwrap() * exit_fee_rate.unwrap());
    let fees_complete = entry_fee_evidence_valid && valid_schedule.is_some();
    let net = net_unrealized_quote(gross, position.entry_fees, exit_fee, fees_complete);
    let breakeven = executable_breakeven_price(
        position.quantity,
        position.average_entry_price,
        position.entry_fees,
        exit_fee_rate.unwrap_or_default(),
        fees_complete,
    );
    let exposure_quote = mark_is_valid.then(|| position.quantity * close_mark.unwrap());
    let entry_value_usd = entry_value_quote
        .zip(valid_fx)
        .map(|(value, rate)| value * rate);
    let net_usd = net.zip(valid_fx).map(|(value, rate)| value * rate);
    let exposure_usd = exposure_quote
        .zip(valid_fx)
        .map(|(value, rate)| value * rate);
    let mut reasons = Vec::new();
    if !valid_quantity {
        reasons.push("position_quantity_invalid_or_flat");
    }
    if entry_value_quote.is_none() {
        reasons.push("entry_value_unavailable");
    }
    if mark.is_none() {
        reasons.push("executable_mark_missing");
    } else if !mark_is_valid {
        reasons.push("executable_mark_stale_or_unproven");
    }
    if !fx_valid {
        reasons.push("quote_fx_missing_stale_or_unproven");
    }
    if !identity.all_entry_fills_known {
        reasons.push("active_entry_fee_unknown_or_identity_missing");
    }
    if !fee_currency_is_quote {
        reasons.push("fee_currency_not_proven_in_quote_currency");
    }
    if !entry_fee_evidence_valid {
        reasons.push("active_entry_fee_source_evidence_missing_or_mismatched");
    }
    if valid_schedule.is_none() {
        reasons.push("authoritative_exit_fee_schedule_missing_ambiguous_or_stale");
    }
    if !exit_fee_rate_valid {
        reasons.push("estimated_exit_fee_rate_unavailable_or_invalid");
    }
    let complete = reasons.is_empty() && net.is_some() && exposure_usd.is_some();
    let mut scoped = base.clone();
    scoped.trade_id = Some(active_trade.trade_id);
    scoped.position_identity = identity.position_identity.clone();
    scoped.canonical_trade_ids = identity.canonical_trade_ids.clone();
    scoped.symbol = position.symbol.clone();
    scoped.quantity = position.quantity;
    scoped.average_entry_price = position.average_entry_price;
    scoped.realized_pnl = position.realized_pnl;
    scoped.entry_fees = position.entry_fees;
    scoped.fees_paid = position.fees_paid;
    scoped.last_trade_timestamp = position.last_trade_timestamp;
    scoped.quote_currency = quote.map(str::to_owned);
    scoped.entry_value_quote = entry_value_quote;
    scoped.entry_value_usd = entry_value_usd;
    scoped.quote_fx_rate = valid_fx;
    scoped.quote_fx_updated_at_ms = fx_at.filter(|_| fx_valid);
    scoped.quote_fx_source_record_id = fx_id.filter(|_| fx_valid).cloned();
    scoped.executable_close_side = mark_is_valid.then(|| close_side.to_owned());
    scoped.executable_mark = close_mark.filter(|_| mark_is_valid);
    // Keep the latest observed market price visible even when the quote is
    // too old or lacks provenance for executable valuation.
    scoped.observed_mark_price = mark.and_then(|mark| mark.mid);
    scoped.executable_bid = mark.filter(|_| mark_is_valid).and_then(|mark| mark.bid);
    scoped.executable_ask = mark.filter(|_| mark_is_valid).and_then(|mark| mark.ask);
    scoped.mark_age_ms = mark_age_ms;
    scoped.mark_source_system = mark.and_then(|mark| mark.source_system.clone());
    scoped.mark_source_epoch = mark.and_then(|mark| mark.source_epoch.clone());
    scoped.mark_source_cursor = mark.and_then(|mark| mark.source_cursor);
    scoped.mark_source_record_id = mark.and_then(|mark| mark.source_record_id.clone());
    scoped.mark_updated_at_ms = mark.map(|mark| mark.updated_at_ms);
    scoped.gross_unrealized_quote = gross;
    scoped.net_unrealized_quote = net;
    scoped.net_unrealized_usd = net_usd;
    scoped.entry_fees_quote = entry_fee_evidence_valid.then_some(position.entry_fees);
    scoped.projected_exit_fee_rate = exit_fee_rate;
    scoped.fee_schedule_status = if valid_schedule.is_some() {
        "authoritative_versioned_taker_schedule"
    } else {
        "unavailable_or_unproven"
    };
    scoped.exit_fee_schedule_id = valid_schedule.map(|schedule| schedule.id.clone());
    scoped.exit_fee_schedule_version = valid_schedule.map(|schedule| schedule.version.clone());
    scoped.exit_fee_schedule_ledger_epoch =
        valid_schedule.map(|schedule| schedule.ledger_epoch.clone());
    scoped.exit_fee_schedule_ledger_high_water_cursor =
        valid_schedule.map(|schedule| schedule.ledger_high_water_cursor);
    scoped.exit_fee_schedule_source_epoch =
        valid_schedule.map(|schedule| schedule.source_epoch.clone());
    scoped.exit_fee_schedule_source_cursor = valid_schedule.map(|schedule| schedule.source_cursor);
    scoped.exit_fee_schedule_source_record_id =
        valid_schedule.map(|schedule| schedule.source_record_id.clone());
    scoped.exit_fee_schedule_source_timestamp_ms =
        valid_schedule.map(|schedule| schedule.source_timestamp_ms);
    scoped.known_fee_fills = position.known_fee_fills;
    scoped.unknown_fee_fills = position.unknown_fee_fills;
    scoped.signed_exposure_quote = exposure_quote;
    scoped.gross_exposure_quote = exposure_quote.map(f64::abs);
    scoped.signed_exposure_usd = exposure_usd;
    scoped.gross_exposure_usd = exposure_usd.map(f64::abs);
    scoped.breakeven_price = breakeven;
    scoped.net_edge_vs_breakeven_quote = net;
    scoped.net_edge_vs_breakeven_percent = net
        .zip(entry_value_quote)
        .map(|(value, entry)| value / entry * 100.0);
    scoped.valuation_status = if complete { "complete" } else { "incomplete" };
    scoped.valuation_reasons = reasons;
    (
        scoped,
        identity,
        position,
        fees_complete,
        exit_fee_rate_valid,
        exit_fee_rate,
    )
}

const OPERATIONAL_MARK_MAX_AGE_MS: u64 = 5_000;

fn executable_mark_age_ms(mark: &MarketMark, captured_at_ms: u64) -> Option<u64> {
    (mark.updated_at_ms > 0)
        .then(|| captured_at_ms.checked_sub(mark.updated_at_ms))
        .flatten()
}

fn operational_executable_mark_is_valid(
    mark: &MarketMark,
    symbol: &str,
    close_mark: f64,
    captured_at_ms: u64,
) -> bool {
    let Some(mark_age_ms) = executable_mark_age_ms(mark, captured_at_ms) else {
        return false;
    };
    let (Some(source_epoch), Some(source_cursor), Some(source_record_id)) = (
        mark.source_epoch.as_deref(),
        mark.source_cursor,
        mark.source_record_id.as_deref(),
    ) else {
        return false;
    };
    let expected_record_id = format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}");
    close_mark.is_finite()
        && close_mark > 0.0
        && mark.symbol.as_deref() == Some(symbol)
        && mark.updated_at_ms > 0
        && mark_age_ms <= OPERATIONAL_MARK_MAX_AGE_MS
        && mark.bid.is_some_and(|bid| bid.is_finite() && bid > 0.0)
        && mark.ask.is_some_and(|ask| ask.is_finite() && ask > 0.0)
        && mark.bid.zip(mark.ask).is_some_and(|(bid, ask)| ask >= bid)
        && mark.source_system.as_deref() == Some("paper_exchange.market_data_cache")
        && !source_epoch.is_empty()
        && source_cursor > 0
        && source_record_id == expected_record_id.as_str()
        && mark.source_evidence_checked
        && mark.source_evidence_verified
}

#[derive(Clone, Serialize)]
struct OperationalProtectionMarker {
    barrier_id: String,
    order_kind: String,
    status: String,
    trigger_price: f64,
    projected_net_return_percent: Option<f64>,
}

#[derive(Serialize)]
struct OperationalPositionsResponse {
    schema_version: u32,
    captured_at_ms: u64,
    trade_count: usize,
    gross_exposure_usd: Option<f64>,
    net_unrealized_usd: Option<f64>,
    protection_exception_count: Option<usize>,
    aggregate_valuation_status: &'static str,
    aggregate_valuation_reasons: Vec<&'static str>,
    positions: Vec<OperationalPositionResponse>,
    /// Additive exact-lifecycle projections; aggregate rows above remain unchanged.
    trade_positions: Vec<OperationalPositionResponse>,
}

async fn get_operational_positions(
    State(store): State<Arc<PositionStore>>,
    Query(query): Query<PositionSourceQuery>,
) -> Result<Json<OperationalPositionsResponse>, (StatusCode, String)> {
    if query
        .source
        .as_deref()
        .is_some_and(|source| !matches!(source, "manual" | "auto"))
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Position source must be manual or auto".into(),
        ));
    }
    let (summary, trades, barrier_ledger) = {
        let ledger = store.ledger.lock().await;
        (
            cached_position_summary(&store, &ledger, query.source.as_deref()),
            ledger.trades.clone(),
            ledger.barrier_orders.clone(),
        )
    };
    let trade_count = summary.trade_count;
    let rates = if summary.positions.is_empty() {
        None
    } else {
        tokio::time::timeout(std::time::Duration::from_secs(1), get_usd_rates())
            .await
            .ok()
            .and_then(Result::ok)
            .map(|response| response.0)
    };
    let marks = store.market_marks_snapshot();
    // Mark the snapshot cut after cloning the mark map. A source quote captured
    // during earlier async work may otherwise appear future-dated relative to
    // the response's own captured_at_ms and be incorrectly rejected.
    let captured_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(internal_error)?
        .as_millis() as u64;
    let active_symbols = summary
        .positions
        .iter()
        .filter(|position| position.quantity.abs() > EPSILON)
        .map(|position| position.symbol.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let active_entry_execution_ids = summary
        .positions
        .iter()
        .filter(|position| position.quantity.abs() > EPSILON)
        .flat_map(|position| {
            active_position_fill_identities(&trades, &position.symbol, query.source.as_deref())
                .entry_fill_ids
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|fill_id| {
            trades
                .iter()
                .find(|trade| trade.fill_id.as_deref() == Some(fill_id.as_str()))
                .and_then(|trade| trade.paper_exchange_execution_id.clone())
        })
        .collect::<Vec<_>>();
    let paper_exchange_endpoint = store.paper_exchange_endpoint();
    let (fee_schedules, entry_execution_evidence) = tokio::join!(
        current_operational_fee_schedules(&active_symbols, captured_at_ms),
        current_operational_settled_execution_evidence_for_display(
        &paper_exchange_endpoint,
        &active_entry_execution_ids,
        ),
    );
    let positions: Vec<OperationalPositionResponse> = summary.positions.into_iter().filter(|position| position.quantity.abs() > EPSILON).map(|position| {
        let mut reasons = Vec::new();
        let parsed_symbol = position.symbol.split_once('-');
        let quote = parsed_symbol.map(|(_, quote)| quote.to_owned());
        let valid_quantity = position.quantity.is_finite() && position.quantity.abs() > EPSILON;
        let entry_value_quote = (valid_quantity && position.average_entry_price.is_finite()
            && position.average_entry_price > 0.0)
            .then_some(position.quantity.abs() * position.average_entry_price);
        let mark = marks.get(&position.symbol);
        let close_side = if position.quantity > 0.0 { "bid" } else { "ask" };
        let close_mark = mark.and_then(|mark| if position.quantity > 0.0 { mark.bid } else { mark.ask });
        let mark_age_ms = mark.and_then(|mark| executable_mark_age_ms(mark, captured_at_ms));
        let mark_is_valid = mark.zip(close_mark).is_some_and(|(mark, price)| {
            operational_executable_mark_is_valid(mark, &position.symbol, price, captured_at_ms)
        });
        if !valid_quantity { reasons.push("position_quantity_invalid_or_flat"); }
        if entry_value_quote.is_none() { reasons.push("entry_value_unavailable"); }
        if mark.is_none() { reasons.push("executable_mark_missing"); }
        else if !mark_is_valid { reasons.push("executable_mark_stale_or_unproven"); }
        let quote_currency = quote.as_deref();
        let identity = active_position_fill_identities(&trades, &position.symbol, query.source.as_deref());
        let position_identity = identity.position_identity.clone();
        let canonical_trade_ids = identity.canonical_trade_ids.clone();
        let active_fill_ids = identity.entry_fill_ids.iter().cloned().collect::<std::collections::BTreeSet<_>>();
        let active_fills = trades.iter().filter(|trade| trade.fill_id.as_ref().is_some_and(|id| active_fill_ids.contains(id))).collect::<Vec<_>>();
        let fee_currency_is_quote = quote_currency.is_some() && identity.position_identity.is_some()
            && identity.all_entry_fills_known && identity.entry_fee_currency_is_quote
            && !active_fills.is_empty() && active_fills.len() == identity.entry_fill_ids.len();
        let entry_fee_evidence_valid = fee_currency_is_quote && active_fills.iter().all(|trade| {
            let exact_evidence = trade
                .paper_exchange_execution_id
                .as_ref()
                .and_then(|execution_id| entry_execution_evidence.get(execution_id));
            let execution_timestamp_ms = exact_evidence
                .and_then(|evidence| evidence.get("entry"))
                .and_then(|entry| entry.get("settlement"))
                .and_then(|settlement| settlement.get("source_timestamp_utc_ms"))
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(trade.timestamp);
            active_entry_fee_evidence_valid(
                trade,
                &position.symbol,
                quote_currency.unwrap(),
                execution_timestamp_ms,
                exact_evidence,
            ) && exact_evidence.is_some_and(|evidence| {
                        exact_settled_entry_execution_valid(
                            trade,
                            &position.symbol,
                            quote_currency.unwrap(),
                            Some(evidence),
                        )
                    })
        });
        if !identity.all_entry_fills_known { reasons.push("active_entry_fee_unknown_or_identity_missing"); }
        if !fee_currency_is_quote { reasons.push("fee_currency_not_proven_in_quote_currency"); }
        if !entry_fee_evidence_valid { reasons.push("active_entry_fee_source_evidence_missing_or_mismatched"); }
        let exit_fee_schedule = fee_schedules.get(&position.symbol).and_then(Clone::clone)
            .filter(|schedule| valid_exit_fee_schedule(Some(schedule), &position.symbol, captured_at_ms));
        if exit_fee_schedule.is_none() { reasons.push("authoritative_exit_fee_schedule_missing_ambiguous_or_stale"); }
        let fx = if quote_currency == Some("USD") { Some(1.0) } else {
            quote_currency.and_then(|quote| rates.as_ref().and_then(|rates| rates.rates.get(quote).copied()))
        };
        let fx_at = quote_currency.and_then(|quote| rates.as_ref().and_then(|rates| rates.updated_at_by_currency.get(quote).copied()));
        let fx_id = quote_currency.and_then(|quote| rates.as_ref().and_then(|rates| rates.source_record_id_by_currency.get(quote)));
        let fx_valid = quote_currency == Some("USD") || (fx.zip(fx_at).zip(fx_id).is_some_and(|((rate, at), id)|
            rate.is_finite() && rate > 0.0 && at > 0 && at <= captured_at_ms
                && captured_at_ms.saturating_sub(at) <= USD_RATE_STREAM_MAX_AGE.as_millis() as u64
                && !id.trim().is_empty()));
        if !fx_valid { reasons.push("quote_fx_missing_stale_or_unproven"); }
        let valid_fx = fx.filter(|_| fx_valid);
        let gross = (mark_is_valid && position.average_entry_price.is_finite() && position.average_entry_price > 0.0)
            .then(|| position.quantity * (close_mark.unwrap() - position.average_entry_price));
        let exit_fee_rate = exit_fee_schedule.as_ref().map(|schedule| schedule.taker_rate);
        let exit_fee_rate_valid = exit_fee_rate.is_some_and(|rate| rate.is_finite() && (0.0..1.0).contains(&rate));
        if !exit_fee_rate_valid { reasons.push("estimated_exit_fee_rate_unavailable_or_invalid"); }
        let exit_fee = (mark_is_valid && exit_fee_rate_valid)
            .then(|| position.quantity.abs() * close_mark.unwrap() * exit_fee_rate.unwrap());
        let fees_complete = entry_fee_evidence_valid && exit_fee_schedule.is_some();
        let net = net_unrealized_quote(gross, position.entry_fees, exit_fee, fees_complete);
        let breakeven = executable_breakeven_price(position.quantity, position.average_entry_price,
            position.entry_fees, exit_fee_rate.unwrap_or_default(), fees_complete);
        let edge = net;
        let edge_percent = edge.zip(entry_value_quote)
            .map(|(edge, entry_value)| edge / entry_value * 100.0);
        let exposure_quote = mark_is_valid.then(|| position.quantity * close_mark.unwrap());
        let net_usd = net.zip(valid_fx).map(|(value, rate)| value * rate);
        let exposure_usd = exposure_quote.zip(valid_fx).map(|(value, rate)| value * rate);
        let entry_value_usd = entry_value_quote.zip(valid_fx).map(|(value, rate)| value * rate);
        let protection_orders = barrier_ledger.iter().filter(|barrier| {
            barrier_matches_active_position(
                &barrier.symbol,
                &barrier.source,
                barrier.lifecycle.as_ref().map(|lifecycle| lifecycle.trade_id.as_str()),
                barrier.parent_order_id.as_deref(),
                &position.symbol,
                query.source.as_deref(),
                &identity,
            )
                && matches!(barrier.status.as_str(), "armed" | "triggering" | "interrupted" | "failed" | "rejected" | "error")
        }).cloned().collect::<Vec<_>>();
        let protection_markers = protection_orders.iter().map(|barrier| {
            let projected_net_return_percent = if fees_complete && exit_fee_rate_valid
                && barrier.trigger_price.is_finite() && barrier.trigger_price > 0.0 {
                entry_value_quote.map(|entry_value| {
                    let gross = position.quantity * (barrier.trigger_price - position.average_entry_price);
                    let close_fee = position.quantity.abs() * barrier.trigger_price * exit_fee_rate.unwrap();
                    if entry_value.is_finite() && entry_value > 0.0 {
                        net_unrealized_quote(Some(gross), position.entry_fees, Some(close_fee), fees_complete)
                            .map(|net| net / entry_value * 100.0)
                    } else { None }
                }).flatten().filter(|value| value.is_finite())
            } else { None };
            OperationalProtectionMarker {
                barrier_id: barrier.id.clone(), order_kind: barrier.order_kind.clone(),
                status: barrier.status.clone(), trigger_price: barrier.trigger_price,
                projected_net_return_percent,
            }
        }).collect::<Vec<_>>();
        let protection_exception = protection_orders.iter().any(|barrier|
            matches!(barrier.status.as_str(), "interrupted" | "failed" | "rejected" | "error"));
        let protection_status = if protection_exception { "exception" }
            else if protection_orders.iter().any(|barrier| barrier.status == "armed" || barrier.status == "triggering") { "active" }
            else { "unknown_no_exact_barrier_link" };
        let protection_exception = if protection_orders.is_empty() { None } else { Some(protection_exception) };
        let complete = reasons.is_empty() && net.is_some() && exposure_usd.is_some();
        OperationalPositionResponse {
            trade_id: None,
            position_identity, canonical_trade_ids,
            symbol: position.symbol, quantity: position.quantity, average_entry_price: position.average_entry_price,
            realized_pnl: position.realized_pnl, entry_fees: position.entry_fees,
            fees_paid: position.fees_paid, last_trade_timestamp: position.last_trade_timestamp,
            quote_currency: quote, entry_value_quote, entry_value_usd,
            quote_fx_rate: valid_fx, quote_fx_updated_at_ms: fx_at.filter(|_| fx_valid),
            quote_fx_source_record_id: fx_id.filter(|_| fx_valid).cloned(),
            executable_close_side: mark_is_valid.then(|| close_side.to_owned()),
            // `then_some` eagerly evaluates its argument; `close_mark` is
            // legitimately absent while the initial verified market mark is
            // still loading during service startup. Preserve that state as
            // `None` instead of panicking in the reporting task.
            executable_mark: close_mark.filter(|_| mark_is_valid),
            observed_mark_price: mark.and_then(|mark| mark.mid), mark_age_ms,
            executable_bid: mark.filter(|_| mark_is_valid).and_then(|mark| mark.bid),
            executable_ask: mark.filter(|_| mark_is_valid).and_then(|mark| mark.ask),
            mark_source_system: mark.and_then(|mark| mark.source_system.clone()),
            mark_source_epoch: mark.and_then(|mark| mark.source_epoch.clone()),
            mark_source_cursor: mark.and_then(|mark| mark.source_cursor),
            mark_source_record_id: mark.and_then(|mark| mark.source_record_id.clone()),
            mark_updated_at_ms: mark.map(|mark| mark.updated_at_ms), gross_unrealized_quote: gross,
            net_unrealized_quote: net, net_unrealized_usd: net_usd,
            net_pnl_cost_scope: "gross mark-to-entry less known quote-denominated entry fees and estimated taker close fee; excludes FX/reconciliation adjustments",
            entry_fees_quote: entry_fee_evidence_valid.then_some(position.entry_fees),
            estimated_exit_fee_rate: position.estimated_exit_fee_rate,
            projected_exit_fee_rate: exit_fee_rate,
            fee_schedule_status: if exit_fee_schedule.is_some() { "authoritative_versioned_taker_schedule" } else { "unavailable_or_unproven" },
            exit_fee_schedule_id: exit_fee_schedule.as_ref().map(|schedule| schedule.id.clone()),
            exit_fee_schedule_version: exit_fee_schedule.as_ref().map(|schedule| schedule.version.clone()),
            exit_fee_schedule_ledger_epoch: exit_fee_schedule.as_ref().map(|schedule| schedule.ledger_epoch.clone()),
            exit_fee_schedule_ledger_high_water_cursor: exit_fee_schedule.as_ref().map(|schedule| schedule.ledger_high_water_cursor),
            exit_fee_schedule_source_epoch: exit_fee_schedule.as_ref().map(|schedule| schedule.source_epoch.clone()),
            exit_fee_schedule_source_cursor: exit_fee_schedule.as_ref().map(|schedule| schedule.source_cursor),
            exit_fee_schedule_source_record_id: exit_fee_schedule.as_ref().map(|schedule| schedule.source_record_id.clone()),
            exit_fee_schedule_source_timestamp_ms: exit_fee_schedule.as_ref().map(|schedule| schedule.source_timestamp_ms),
            known_fee_fills: position.known_fee_fills, unknown_fee_fills: position.unknown_fee_fills,
            signed_exposure_quote: exposure_quote,
            gross_exposure_quote: exposure_quote.map(f64::abs), signed_exposure_usd: exposure_usd,
            gross_exposure_usd: exposure_usd.map(f64::abs), breakeven_price: breakeven,
            net_edge_vs_breakeven_quote: edge, net_edge_vs_breakeven_percent: edge_percent,
            valuation_status: if complete { "complete" } else { "incomplete" },
            valuation_reasons: reasons, protection_status, protection_exception, protection_orders, protection_markers,
        }
    }).collect();
    let mut trade_positions = Vec::new();
    for aggregate in &positions {
        let aggregate_state = Position {
            symbol: aggregate.symbol.clone(),
            quantity: aggregate.quantity,
            average_entry_price: aggregate.average_entry_price,
            realized_pnl: aggregate.realized_pnl,
            entry_fees: aggregate.entry_fees,
            fees_paid: aggregate.fees_paid,
            known_fee_fills: aggregate.known_fee_fills,
            unknown_fee_fills: aggregate.unknown_fee_fills,
            estimated_exit_fee_rate: aggregate.estimated_exit_fee_rate,
            last_trade_timestamp: aggregate.last_trade_timestamp,
        };
        let Some(active_trade_rows) =
            active_trade_positions(&trades, &aggregate_state, query.source.as_deref())
        else {
            continue;
        };
        for active_trade in active_trade_rows {
            let (mut scoped, identity, position, fees_complete, exit_fee_rate_valid, exit_fee_rate) =
                project_trade_scoped_operational_position(
                    aggregate,
                    active_trade,
                    &trades,
                    query.source.as_deref(),
                    &entry_execution_evidence,
                    fee_schedules
                        .get(&aggregate.symbol)
                        .and_then(Option::as_ref),
                    marks.get(&aggregate.symbol),
                    rates.as_ref(),
                    captured_at_ms,
                );
            let entry_value_quote = scoped.entry_value_quote;
            let protection_orders = barrier_ledger
                .iter()
                .filter(|barrier| {
                    barrier_matches_active_position(
                        &barrier.symbol,
                        &barrier.source,
                        barrier
                            .lifecycle
                            .as_ref()
                            .map(|lifecycle| lifecycle.trade_id.as_str()),
                        barrier.parent_order_id.as_deref(),
                        &position.symbol,
                        query.source.as_deref(),
                        &identity,
                    ) && matches!(
                        barrier.status.as_str(),
                        "armed" | "triggering" | "interrupted" | "failed" | "rejected" | "error"
                    )
                })
                .cloned()
                .collect::<Vec<_>>();
            let protection_markers = protection_orders
                .iter()
                .map(|barrier| {
                    let projected_net_return_percent = if fees_complete
                        && exit_fee_rate_valid
                        && barrier.trigger_price.is_finite()
                        && barrier.trigger_price > 0.0
                    {
                        entry_value_quote
                            .filter(|value| value.is_finite() && *value > 0.0)
                            .and_then(|entry_value| {
                                let gross = position.quantity
                                    * (barrier.trigger_price - position.average_entry_price);
                                let close_fee = position.quantity.abs()
                                    * barrier.trigger_price
                                    * exit_fee_rate.unwrap();
                                net_unrealized_quote(
                                    Some(gross),
                                    position.entry_fees,
                                    Some(close_fee),
                                    fees_complete,
                                )
                                .map(|net| net / entry_value * 100.0)
                            })
                            .filter(|value| value.is_finite())
                    } else {
                        None
                    };
                    OperationalProtectionMarker {
                        barrier_id: barrier.id.clone(),
                        order_kind: barrier.order_kind.clone(),
                        status: barrier.status.clone(),
                        trigger_price: barrier.trigger_price,
                        projected_net_return_percent,
                    }
                })
                .collect::<Vec<_>>();
            let protection_exception = protection_orders.iter().any(|barrier| {
                matches!(
                    barrier.status.as_str(),
                    "interrupted" | "failed" | "rejected" | "error"
                )
            });
            let protection_status = if protection_exception {
                "exception"
            } else if protection_orders
                .iter()
                .any(|barrier| barrier.status == "armed" || barrier.status == "triggering")
            {
                "active"
            } else {
                "unknown_no_exact_barrier_link"
            };
            let protection_exception =
                (!protection_orders.is_empty()).then_some(protection_exception);
            scoped.protection_status = protection_status;
            scoped.protection_exception = protection_exception;
            scoped.protection_orders = protection_orders;
            scoped.protection_markers = protection_markers;
            trade_positions.push(scoped);
        }
    }
    let aggregate_valuation_reasons = positions
        .iter()
        .flat_map(|position| position.valuation_reasons.iter().copied())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let aggregate_valuation_complete = positions
        .iter()
        .all(|position| position.valuation_status == "complete");
    let gross_exposure_usd = positions
        .iter()
        .map(|position| position.gross_exposure_usd)
        .collect::<Option<Vec<_>>>()
        .map(|values| values.into_iter().sum());
    let net_unrealized_usd = positions
        .iter()
        .map(|position| position.net_unrealized_usd)
        .collect::<Option<Vec<_>>>()
        .map(|values| values.into_iter().sum());
    let protection_exception_count = positions
        .iter()
        .map(|position| position.protection_exception)
        .collect::<Option<Vec<_>>>()
        .map(|values| values.into_iter().filter(|exception| *exception).count());
    Ok(Json(OperationalPositionsResponse {
        schema_version: 1,
        captured_at_ms,
        trade_count,
        gross_exposure_usd,
        net_unrealized_usd,
        protection_exception_count,
        aggregate_valuation_status: if aggregate_valuation_complete {
            "complete"
        } else {
            "incomplete"
        },
        aggregate_valuation_reasons,
        positions,
        trade_positions,
    }))
}

async fn get_positions(
    State(store): State<Arc<PositionStore>>,
    Query(query): Query<PositionSourceQuery>,
) -> Result<Json<PositionsResponse>, (StatusCode, String)> {
    if query
        .source
        .as_deref()
        .is_some_and(|source| !matches!(source, "manual" | "auto"))
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Position source must be manual or auto".into(),
        ));
    }
    let ledger = store.ledger.lock().await;
    let positions = cached_position_summary(&store, &ledger, query.source.as_deref());
    Ok(Json(positions))
}

#[cfg(test)]
mod financial_snapshot_tests {
    use super::*;

    #[test]
    fn high_fill_reconciliation_receipt_exceeding_learning_budget_fails_closed() {
        let large_fill = serde_json::json!({
            "settlement_event":{"payload":"s".repeat(320)},
            "fee_schedule_event":{"payload":"f".repeat(320)}
        });
        let receipt = serde_json::json!({
            "schema_version":1,
            "status":"reconciled",
            "fills":vec![large_fill; 16]
        });
        assert!(!closed_trade_reconciliation_receipt_fits_learning_budget(
            &receipt
        ));
    }

    #[test]
    fn detailed_reconciliation_reasons_preserve_mismatch_vs_partial_disposition() {
        assert_eq!(
            closed_trade_reconciliation_failure_status(
                "paper_exchange_fee_schedule_id_missing_mismatch"
            ),
            "mismatch",
            "missing source identity in the former mismatch group remains a mismatch"
        );
        assert_eq!(
            closed_trade_reconciliation_failure_status(
                "paper_exchange_settlement_timestamp_invalid_mismatch"
            ),
            "mismatch",
            "invalid settlement evidence in the former mismatch group remains a mismatch"
        );
        assert_eq!(
            closed_trade_reconciliation_failure_status("paper_exchange_order_id_mismatch"),
            "mismatch"
        );
        assert_eq!(
            closed_trade_reconciliation_failure_status(
                "paper_exchange_fee_schedule_source_lineage_incomplete"
            ),
            "partial",
            "the separate incomplete schedule lineage condition remains partial"
        );
    }

    #[test]
    fn settlement_execution_precedes_pm_ingestion_and_reconciliation_boundaries() {
        assert!(settlement_timestamp_precedes_pm_fill(Some(100), 100, 100));
        assert!(settlement_timestamp_precedes_pm_fill(Some(99), 100, 101));
        assert!(!settlement_timestamp_precedes_pm_fill(Some(101), 100, 102));
        assert!(!settlement_timestamp_precedes_pm_fill(Some(100), 101, 100));
        assert!(!settlement_timestamp_precedes_pm_fill(Some(0), 100, 101));
        assert!(!settlement_timestamp_precedes_pm_fill(None, 100, 101));
    }

    fn test_store() -> PositionStore {
        let (state_updates, _) = broadcast::channel(8);
        PositionStore {
            path: PathBuf::new(),
            ledger: Arc::new(Mutex::new(Ledger::default())),
            persistence_notify: Arc::new(Notify::new()),
            persistence_write_lock: Arc::new(Mutex::new(())),
            pending_client_order_commits: StdMutex::new(HashSet::new()),
            state_updates,
            persistence_timings_ms: Arc::new(StdMutex::new(BTreeMap::new())),
            trade_index: StdMutex::new(LedgerTradeIndex::default()),
            realized_pnl_cache: StdMutex::new(None),
            market_marks: StdRwLock::new(HashMap::new()),
            execution_market_marks: StdRwLock::new(HashMap::new()),
            source_backed_execution_market_marks: StdRwLock::new(HashMap::new()),
            market_mark_pollers: StdMutex::new(HashSet::new()),
            vwap_runs: Mutex::new(HashMap::new()),
            #[cfg(feature = "test-support")]
            test_clock: None,
            #[cfg(feature = "test-support")]
            test_paper_exchange_endpoint: None,
        }
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn settled_execution_lookup_uses_the_store_selected_paper_exchange_endpoint() {
        use rsocket_rust::prelude::*;
        use rsocket_rust_transport_websocket::WebsocketServerTransport;

        struct SettledExecutionResponder(Arc<StdMutex<Vec<String>>>);

        #[rsocket_rust::async_trait]
        impl RSocket for SettledExecutionResponder {
            async fn metadata_push(&self, _: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn fire_and_forget(&self, _: Payload) -> rsocket_rust::Result<()> {
                anyhow::bail!("unsupported")
            }

            async fn request_response(
                &self,
                payload: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: serde_json::Value = serde_json::from_slice(payload.data().unwrap())?;
                let path = request
                    .get("path")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                self.0.lock().unwrap().push(path);
                let response = serde_json::json!({
                    "status": 200,
                    "body": {
                        "schema_version": "paper_exchange_financial_evidence:v1",
                        "evidence_kind": "paper_exchange_settled_execution_exact_id_lookup",
                        "match_ledger_epoch": "isolated-match-ledger",
                        "financial_evidence_epoch": "isolated-financial-evidence",
                        "observed_max_cursor": 4,
                        "executions": [{"execution_id": "paper-match-exact-1"}]
                    }
                });
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).unwrap())
                        .build(),
                ))
            }

            fn request_stream(&self, _: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                _: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let paths = Arc::new(StdMutex::new(Vec::new()));
        let responder_paths = Arc::clone(&paths);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_, _| {
                Ok(Box::new(SettledExecutionResponder(Arc::clone(
                    &responder_paths,
                ))))
            }))
            .serve();
        let server_task = tokio::spawn(server);
        let endpoint = format!("ws://{address}");
        let mut store = test_store();
        store.test_paper_exchange_endpoint = Some(endpoint.clone());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let selected_endpoint = store.paper_exchange_endpoint();
        let execution_ids = ["paper-match-exact-1".to_owned()];
        let evidence =
            current_operational_settled_execution_evidence(&selected_endpoint, &execution_ids)
                .await;

        assert_eq!(
            paths.lock().unwrap().clone(),
            vec![
                "/internal/financial/settled-executions?execution_ids=paper-match-exact-1"
                    .to_owned()
            ]
        );
        let exact_execution = evidence
            .get("paper-match-exact-1")
            .expect("selected endpoint returns the exact requested execution identity");
        assert_eq!(
            exact_execution["match_ledger_epoch"],
            "isolated-match-ledger"
        );
        assert_eq!(
            exact_execution["financial_evidence_epoch"],
            "isolated-financial-evidence"
        );
        assert_eq!(exact_execution["observed_max_cursor"], 4);

        server_task.abort();
    }

    fn stored_risk_interval(
        evidence_id: &str,
        start_ms: u64,
        end_ms: u64,
        return_percent: f64,
        complete: bool,
    ) -> serde_json::Value {
        let mut payload = serde_json::json!({
            "schema_version": 1,
            "evidence_id": evidence_id,
            "portfolio_id": "pm-risk-test-portfolio",
            "execution_mode": "paper",
            "interval_start_utc_ms": start_ms,
            "interval_end_utc_ms": end_ms,
            "ledger_epoch": "pm-risk-test-epoch",
            "fill_cursor_start": 1,
            "fill_cursor_end": 1,
            "trade_row_cursor_end": 0,
            "topup_cursor_start": 1,
            "topup_cursor_end": 1,
            "baseline_source": null,
            "baseline_evidence_id": null,
            "is_baseline": false,
            "opening_cash_total_usd": 1000.0,
            "known_symbols": [],
            "positions": [],
            "explicit_flat_symbols": [],
            "all_symbols_covered": true,
            "cashflow_since_origin_by_currency": {},
            "cash_balances_by_currency": {"USD": 1000.0},
            "cash_movements_by_currency": {},
            "external_contributions_by_currency": {},
            "external_contribution_events": [],
            "position_valuations": [],
            "open_position_valuation_complete": true,
            "open_position_valuation_reasons": [],
            "closing_cash_value_usd_by_currency": {"USD": 1000.0},
            "closing_cash_total_usd": 1000.0,
        });
        payload
            .as_object_mut()
            .expect("risk interval fixture is an object")
            .extend(serde_json::json!({
            "portfolio_return_complete": complete,
            "flat_cash_period_net_pnl_usd": 1000.0 * return_percent / 100.0,
            "flat_cash_period_return_pct": return_percent,
            "portfolio_return_scope": "pm_internal_flat_cash_only",
            "unknown_cashflow_fills": 0,
            "known_fee_fills": 0,
            "unknown_fee_fills": 0,
            "legacy_fill_rows_without_allocator_identity": 0,
            "provenance": ["deterministic PM interval test fixture"],
            "heartbeat_at_utc_ms": end_ms,
            "heartbeat_source": "test",
            "heartbeat_gap": false,
            "gap_before_baseline": false,
            "ledger_epoch_changed": false,
            "valuation_status": "complete",
            "market_mark_at_utc_ms": null,
            "coverage_gap": false,
            "truncated": false,
            "complete": complete,
            "completeness_scope": "pm_internal_flat_cash_only",
            "independent_execution_ledger_reconciled": false,
            "quantitative_eligibility": "blocked_pending_independent_reconciliation",
            "action_scoped_portfolio_evidence": {
                "schema_version": 1,
                "status": "unavailable",
                "source_epoch": null,
                "source_cursor_start": null,
                "source_cursor_end": null,
                "source_record_ids": [],
                "comparisons": [],
                "blockers": [],
            },
            "completeness_reasons": [],
            "portfolio_return_completeness_reasons": if complete { vec![] } else { vec!["test_incomplete"] },
        }).as_object().expect("risk interval fixture extension is an object").clone());
        payload
    }

    fn stored_risk_baseline(evidence_id: &str, timestamp_ms: u64) -> serde_json::Value {
        let mut baseline = stored_risk_interval(evidence_id, timestamp_ms, timestamp_ms, 0.0, true);
        baseline["is_baseline"] = serde_json::json!(true);
        baseline["baseline_source"] = serde_json::json!("pm_reporting_baseline_v1");
        baseline["baseline_evidence_id"] = serde_json::json!(evidence_id);
        baseline["portfolio_return_complete"] = serde_json::json!(false);
        baseline["flat_cash_period_net_pnl_usd"] = serde_json::Value::Null;
        baseline["flat_cash_period_return_pct"] = serde_json::Value::Null;
        baseline
    }

    fn reference_risk_baseline(interval: &mut serde_json::Value, evidence_id: &str) {
        interval["baseline_evidence_id"] = serde_json::json!(evidence_id);
    }

    fn risk_metrics_test_store(path: &std::path::Path, intervals: &[serde_json::Value]) {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch("CREATE TABLE portfolio_evidence_intervals(evidence_id TEXT PRIMARY KEY, observed_at_ms INTEGER NOT NULL, fill_cursor_end INTEGER NOT NULL, payload TEXT NOT NULL);")
            .unwrap();
        for (index, interval) in intervals.iter().enumerate() {
            db.execute(
                "INSERT INTO portfolio_evidence_intervals(evidence_id, observed_at_ms, fill_cursor_end, payload) VALUES(?1, ?2, ?3, ?4)",
                rusqlite::params![
                    interval["evidence_id"].as_str().unwrap(),
                    interval["interval_end_utc_ms"].as_i64().unwrap(),
                    index as i64,
                    interval.to_string(),
                ],
            )
            .unwrap();
        }
    }

    #[tokio::test]
    async fn portfolio_risk_metrics_endpoint_reads_complete_persisted_pm_intervals() {
        let path = std::env::temp_dir().join(format!(
            "pm-portfolio-risk-metrics-{}-{}.sqlite",
            std::process::id(),
            now_ms().unwrap_or_default(),
        ));
        let mut first = stored_risk_interval("risk-interval-1", 0, 86_400_000, 10.0, true);
        reference_risk_baseline(&mut first, "risk-baseline-1");
        let mut second =
            stored_risk_interval("risk-interval-2", 86_400_000, 172_800_000, -5.0, true);
        reference_risk_baseline(&mut second, "risk-baseline-1");
        let intervals = vec![stored_risk_baseline("risk-baseline-1", 0), first, second];
        risk_metrics_test_store(&path, &intervals);
        let mut store = test_store();
        store.path = path.clone();

        let Json(response) = get_portfolio_risk_metrics(
            State(Arc::new(store)),
            Query(PortfolioRiskMetricsQuery {
                annual_risk_free_rate: None,
                confidence_level: None,
            }),
        )
        .await
        .unwrap();

        assert_eq!(response["schema_version"], 1);
        assert_eq!(response["source_interval_count"], 3);
        assert_eq!(response["source_history_truncated"], false);
        assert_eq!(
            response["independent_reconciliation"],
            "not_asserted_by_pm_interval_contract"
        );
        assert_eq!(response["metrics"]["status"], "available");
        assert_eq!(response["metrics"]["sample_count"], 2);
        assert_eq!(response["metrics"]["population"], "pm_portfolio");
        assert_eq!(
            response["metrics"]["source_scope"],
            "pm_internal_flat_cash_only"
        );
        assert_eq!(response["metrics"]["annual_risk_free_rate"], 0.0);
        assert!(response["metrics"].get("strategy").is_none());
        assert!(response["metrics"].get("exchange").is_none());

        let count: i64 = rusqlite::Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM portfolio_evidence_intervals",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 3, "GET metrics must not mutate durable evidence");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn portfolio_risk_metrics_endpoint_withholds_incomplete_persisted_rows() {
        let path = std::env::temp_dir().join(format!(
            "pm-portfolio-risk-incomplete-{}-{}.sqlite",
            std::process::id(),
            now_ms().unwrap_or_default(),
        ));
        let mut first = stored_risk_interval("risk-interval-1", 0, 86_400_000, 10.0, true);
        reference_risk_baseline(&mut first, "risk-baseline-1");
        let mut second =
            stored_risk_interval("risk-interval-2", 86_400_000, 172_800_000, -5.0, false);
        reference_risk_baseline(&mut second, "risk-baseline-1");
        let intervals = vec![stored_risk_baseline("risk-baseline-1", 0), first, second];
        risk_metrics_test_store(&path, &intervals);
        let mut store = test_store();
        store.path = path.clone();

        let Json(response) = get_portfolio_risk_metrics(
            State(Arc::new(store)),
            Query(PortfolioRiskMetricsQuery {
                annual_risk_free_rate: None,
                confidence_level: None,
            }),
        )
        .await
        .unwrap();

        assert_eq!(response["metrics"]["status"], "withheld");
        assert_eq!(response["metrics"]["sample_count"], 2);
        assert_eq!(
            response["metrics"]["annualised_sharpe"],
            serde_json::Value::Null
        );
        assert_eq!(response["metrics"]["reason"], "interval 1 is incomplete");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn live_position_snapshot_always_carries_operational_valuation_contract() {
        let snapshot = super::position_ui_snapshot(&Arc::new(test_store())).await;
        let operational = snapshot
            .get("operational_positions")
            .and_then(serde_json::Value::as_object)
            .expect("PM live snapshot must carry the operational valuation contract");
        assert_eq!(
            operational.get("schema_version"),
            Some(&serde_json::json!(1))
        );
        assert!(operational.get("captured_at_ms").is_some());
        assert!(
            operational
                .get("positions")
                .and_then(serde_json::Value::as_array)
                .is_some()
        );
        assert!(
            operational
                .get("trade_positions")
                .and_then(serde_json::Value::as_array)
                .is_some()
        );
    }

    #[test]
    fn operational_net_pnl_and_breakeven_fail_closed_without_complete_fee_inputs() {
        assert_eq!(
            net_unrealized_quote(Some(12.0), -2.0, Some(1.0), true),
            Some(9.0)
        );
        assert_eq!(
            net_unrealized_quote(Some(12.0), -2.0, Some(1.0), false),
            None
        );
        assert_eq!(net_unrealized_quote(Some(12.0), -2.0, None, true), None);
        let long = executable_breakeven_price(2.0, 100.0, -2.0, 0.01, true).unwrap();
        assert!((long - 102.020_202_020_202_02).abs() < 1e-10);
        let short = executable_breakeven_price(-2.0, 100.0, -2.0, 0.01, true).unwrap();
        assert!((short - 98.019_801_980_198_02).abs() < 1e-10);
        assert_eq!(
            executable_breakeven_price(2.0, 100.0, -2.0, 0.01, false),
            None
        );
    }

    fn trade(
        id: &str,
        side: TradeSide,
        quantity: f64,
        price: f64,
        timestamp: u64,
        fee: f64,
        fee_known: bool,
        parent_order_id: Option<&str>,
    ) -> PositionTrade {
        PositionTrade {
            id: id.to_owned(),
            fill_id: None,
            paper_exchange_schema_version: None,
            paper_exchange_source_epoch: None,
            paper_exchange_source_cursor: None,
            paper_exchange_request_fingerprint: None,
            paper_exchange_execution_id: None,
            paper_exchange_recorded_at_utc_ms: None,
            paper_exchange_source_quantity: None,
            paper_exchange_source_price: None,
            paper_exchange_source_complete: None,
            paper_exchange_fee_amount: None,
            paper_exchange_fee_currency: None,
            paper_exchange_fee_schedule_id: None,
            paper_exchange_fee_schedule_version: None,
            paper_exchange_fee_order_class: None,
            paper_exchange_fee_schedule_evidence: None,
            paper_exchange_settled_execution_evidence: None,
            symbol: "BTC-USDT".to_owned(),
            side,
            quantity,
            execution_price: price,
            reference_price: None,
            timestamp,
            source: "auto".to_owned(),
            parent_order_id: parent_order_id.map(str::to_owned),
            client_order_id: None,
            lifecycle: None,
            action_arm_lineage: None,
            action_fill_cashflow_evidence: None,
            fee,
            fee_known,
            fee_currency: if fee_known {
                "USDT".to_owned()
            } else {
                String::new()
            },
            fee_rate: 0.001,
            fee_liquidity: "taker".to_owned(),
            resting_order_id: None,
            decision_timestamp: None,
            decision_price: None,
            decision_mid_price: None,
            slippage: None,
            slippage_bps: None,
        }
    }

    #[test]
    fn operational_position_identity_tracks_remaining_open_fill_lineage() {
        let mut opening = trade(
            "open",
            TradeSide::Buy,
            2.0,
            100.0,
            1,
            0.0,
            true,
            Some("open"),
        );
        opening.fill_id = Some("fill-open".into());
        let mut partial_close = trade(
            "close",
            TradeSide::Sell,
            0.5,
            101.0,
            2,
            0.0,
            true,
            Some("close"),
        );
        partial_close.fill_id = Some("fill-close".into());
        let mut scale_in = trade("add", TradeSide::Buy, 1.0, 102.0, 3, 0.0, true, Some("add"));
        scale_in.fill_id = Some("fill-add".into());
        let ledger = Ledger {
            trades: vec![opening, partial_close, scale_in],
            ..Ledger::default()
        };
        let identity = active_position_fill_identities(&ledger.trades, "BTC-USDT", Some("auto"));
        assert_eq!(
            identity.position_identity.as_deref(),
            Some("pm-position:v1:fill-open,fill-add")
        );
        assert!(
            identity.canonical_trade_ids.is_empty(),
            "missing canonical lifecycle IDs must remain explicit"
        );
    }

    #[test]
    fn active_trade_positions_split_same_symbol_lots_and_net_unlinked_closes() {
        let mut first = trade(
            "trade-one-open",
            TradeSide::Buy,
            2.0,
            100.0,
            1,
            0.2,
            true,
            Some("parent-one"),
        );
        first.fill_id = Some("fill-one".into());
        first.lifecycle = Some(CanonicalLifecycleLink {
            trade_id: "trade-one".into(),
            ..complete_lifecycle_link()
        });
        let mut second = trade(
            "trade-two-open",
            TradeSide::Buy,
            1.0,
            110.0,
            2,
            0.1,
            true,
            Some("parent-two"),
        );
        second.fill_id = Some("fill-two".into());
        second.lifecycle = Some(CanonicalLifecycleLink {
            trade_id: "trade-two".into(),
            ..complete_lifecycle_link()
        });
        let mut partial_close = trade(
            "trade-one-close",
            TradeSide::Sell,
            0.5,
            120.0,
            3,
            0.05,
            true,
            Some("parent-one-close"),
        );
        partial_close.fill_id = Some("fill-one-close".into());
        partial_close.lifecycle = Some(CanonicalLifecycleLink {
            trade_id: "trade-one".into(),
            ..complete_lifecycle_link()
        });
        let trades = vec![first, second, partial_close];
        let aggregate = summarize_positions_from(trades.iter()).positions.remove(0);
        let active = active_trade_positions(&trades, &aggregate, Some("auto")).unwrap();
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].trade_id, "trade-one");
        assert_eq!(active[0].position.quantity, 1.5);
        assert_eq!(active[0].position.average_entry_price, 100.0);
        assert_eq!(active[0].identity.entry_fill_ids, vec!["fill-one"]);
        assert_eq!(active[1].trade_id, "trade-two");
        assert_eq!(active[1].position.quantity, 1.0);
        assert_eq!(active[1].position.average_entry_price, 110.0);
        assert_eq!(active[1].identity.entry_fill_ids, vec!["fill-two"]);

        let mut second_close = trade(
            "trade-two-close",
            TradeSide::Sell,
            1.0,
            111.0,
            4,
            0.1,
            true,
            Some("parent-two-close"),
        );
        second_close.fill_id = Some("fill-two-close".into());
        second_close.lifecycle = Some(CanonicalLifecycleLink {
            trade_id: "trade-two".into(),
            ..complete_lifecycle_link()
        });
        let trades_with_lifecycle_close = [trades.clone(), vec![second_close]].concat();
        let aggregate = summarize_positions_from(trades_with_lifecycle_close.iter())
            .positions
            .remove(0);
        let active =
            active_trade_positions(&trades_with_lifecycle_close, &aggregate, Some("auto")).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].trade_id, "trade-one");
        assert_eq!(active[0].position.quantity, 1.5);

        let mut unlinked_close = trade(
            "unlinked-close",
            TradeSide::Sell,
            0.25,
            120.0,
            4,
            0.025,
            true,
            Some("legacy-close"),
        );
        unlinked_close.fill_id = Some("legacy-close-fill".into());
        // Keep trade-two's exact lifecycle close in this scenario; the final
        // unlinked close should then net against the remaining trade-one lot.
        let trades_with_unlinked_close =
            [trades_with_lifecycle_close, vec![unlinked_close]].concat();
        let aggregate = summarize_positions_from(trades_with_unlinked_close.iter())
            .positions
            .remove(0);
        let active = active_trade_positions(&trades_with_unlinked_close, &aggregate, Some("auto"))
            .expect("chronologically netted fills retain an exact active identity");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].trade_id, "trade-one");
        assert_eq!(active[0].position.quantity, 1.25);
        assert_eq!(active[0].identity.entry_fill_ids, vec!["fill-one"]);
    }

    #[test]
    fn active_trade_projection_uses_remaining_exact_fill_after_unlinked_lifecycle_closes() {
        let mut short_open = trade(
            "short-open",
            TradeSide::Sell,
            2.0,
            100.0,
            1,
            0.2,
            true,
            Some("short-open"),
        );
        short_open.fill_id = Some("short-fill".into());
        short_open.lifecycle = Some(CanonicalLifecycleLink {
            trade_id: "short-trade".into(),
            ..complete_lifecycle_link()
        });
        let mut unlinked_buy = trade(
            "unlinked-buy",
            TradeSide::Buy,
            0.5,
            90.0,
            2,
            0.05,
            true,
            Some("unlinked-buy"),
        );
        unlinked_buy.fill_id = Some("buy-fill".into());
        let trades = vec![short_open, unlinked_buy];
        let aggregate = summarize_positions_from(trades.iter()).positions.remove(0);
        let active = active_trade_positions(&trades, &aggregate, Some("auto")).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].trade_id, "short-trade");
        assert_eq!(active[0].position.quantity, -1.5);
        assert_eq!(active[0].position.average_entry_price, 100.0);
        assert_eq!(active[0].identity.entry_fill_ids, vec!["short-fill"]);
        assert_eq!(active[0].identity.canonical_trade_ids, vec!["short-trade"]);
    }

    #[test]
    fn closed_same_symbol_fill_does_not_poison_active_fee_currency_identity() {
        let mut closed_open = trade(
            "old-open",
            TradeSide::Buy,
            1.0,
            100.0,
            1,
            0.0,
            true,
            Some("old"),
        );
        closed_open.fill_id = Some("old-open-fill".into());
        closed_open.fee_currency = "BTC".into();
        let mut closed_close = trade(
            "old-close",
            TradeSide::Sell,
            1.0,
            101.0,
            2,
            0.0,
            true,
            Some("old"),
        );
        closed_close.fill_id = Some("old-close-fill".into());
        let mut active_open = trade(
            "current",
            TradeSide::Buy,
            2.0,
            102.0,
            3,
            0.0,
            true,
            Some("current"),
        );
        active_open.fill_id = Some("active-fill".into());
        let trades = vec![closed_open, closed_close, active_open];
        let identity = active_position_fill_identities(&trades, "BTC-USDT", Some("auto"));
        assert_eq!(identity.entry_fill_ids, vec!["active-fill"]);
        assert!(identity.entry_fee_currency_is_quote);
        assert!(identity.all_entry_fills_known);
    }

    #[test]
    fn same_symbol_barrier_requires_exact_active_identity_and_source() {
        let identity = ActivePositionIdentity {
            position_identity: Some("pm-position:v1:fill".into()),
            canonical_trade_ids: vec!["trade-1".into()],
            parent_order_ids: vec!["entry-order-1".into()],
            sources: vec!["auto".into()],
            entry_fill_ids: vec!["fill".into()],
            all_entry_fills_known: true,
            entry_fee_currency_is_quote: true,
        };
        assert!(barrier_matches_active_position(
            "BTC-USDT",
            "auto",
            Some("trade-1"),
            None,
            "BTC-USDT",
            Some("auto"),
            &identity
        ));
        assert!(barrier_matches_active_position(
            "BTC-USDT",
            "auto",
            None,
            Some("entry-order-1"),
            "BTC-USDT",
            Some("auto"),
            &identity
        ));
        assert!(!barrier_matches_active_position(
            "BTC-USDT",
            "manual",
            Some("trade-1"),
            None,
            "BTC-USDT",
            Some("auto"),
            &identity
        ));
        assert!(!barrier_matches_active_position(
            "BTC-USDT",
            "auto",
            Some("trade-other"),
            None,
            "BTC-USDT",
            Some("auto"),
            &identity
        ));
    }

    #[test]
    fn entry_fee_evidence_requires_matching_version_and_source_identity() {
        let mut fill = trade(
            "fee",
            TradeSide::Buy,
            1.0,
            100.0,
            10,
            -0.1,
            true,
            Some("entry"),
        );
        fill.paper_exchange_fee_amount = Some(0.1);
        fill.paper_exchange_fee_currency = Some("USDT".into());
        fill.paper_exchange_fee_schedule_id = Some("spot-fees".into());
        fill.paper_exchange_fee_schedule_version = Some("v1".into());
        fill.paper_exchange_fee_order_class = Some("taker".into());
        fill.paper_exchange_fee_schedule_evidence = Some(serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1", "event_id":"fees-1",
            "source_system":"simulator", "source_epoch":"epoch-1", "source_cursor":7,
            "source_record_id":"record-7", "source_timestamp_utc_ms":9,
            "event_type":"fee_schedule", "fee_schedule_id":"spot-fees", "fee_schedule_version":"v1",
            "symbol":"BTC-USDT", "effective_from_utc_ms":1, "effective_to_utc_ms":null,
            "maker_rate":0.0, "taker_rate":0.001
        }));
        assert!(active_entry_fee_evidence_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            fill.timestamp,
            None,
        ));
        fill.paper_exchange_fee_schedule_version = Some("v2".into());
        assert!(!active_entry_fee_evidence_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            fill.timestamp,
            None,
        ));
        fill.paper_exchange_fee_schedule_version = Some("v1".into());
        fill.paper_exchange_fee_schedule_evidence = None;
        assert!(!active_entry_fee_evidence_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            fill.timestamp,
            None,
        ));
    }

    fn exact_settled_execution_fixture() -> (PositionTrade, serde_json::Value) {
        let mut fill = trade(
            "entry-fill",
            TradeSide::Buy,
            1.0,
            100.0,
            1_000,
            -0.1,
            true,
            Some("entry-order"),
        );
        fill.fill_id = Some("entry-fill-id".into());
        fill.lifecycle = Some(CanonicalLifecycleLink {
            trade_id: "trade-1".into(),
            ..complete_lifecycle_link()
        });
        fill.paper_exchange_schema_version = Some("paper_exchange_match:v1".into());
        fill.paper_exchange_source_epoch = Some("pex-epoch-1".into());
        fill.paper_exchange_source_cursor = Some(30);
        fill.paper_exchange_request_fingerprint = Some("sha256:v1:request-1204".into());
        fill.paper_exchange_execution_id = Some("paper-match-1204-0".into());
        fill.paper_exchange_source_quantity = Some(1.0);
        fill.paper_exchange_source_price = Some(100.0);
        fill.paper_exchange_source_complete = Some(true);
        fill.paper_exchange_fee_amount = Some(-0.1);
        fill.paper_exchange_fee_currency = Some("USDT".into());
        fill.paper_exchange_fee_schedule_id = Some("spot-fees".into());
        fill.paper_exchange_fee_schedule_version = Some("v1".into());
        fill.paper_exchange_fee_order_class = Some("taker".into());
        let schedule_event = serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence:v1",
            "event_id":"paper-fee-schedule:spot-fees:v1:BTC-USDT",
            "source_system":"paper_exchange_simulator_configuration",
            "source_epoch":"pex-epoch-1", "source_cursor":29,
            "source_record_id":"schedule-record-29", "source_timestamp_utc_ms":800,
            "event_type":"fee_schedule", "fee_schedule_id":"spot-fees",
            "fee_schedule_version":"v1", "symbol":"BTC-USDT",
            "effective_from_utc_ms":100, "effective_to_utc_ms":null,
            "maker_rate":0.0, "taker_rate":0.001
        });
        fill.paper_exchange_fee_schedule_evidence = Some(schedule_event.clone());
        let lookup = serde_json::json!({
            "match_ledger_epoch":"pex-epoch-1",
            "financial_evidence_epoch":"financial-epoch-1",
            "observed_max_cursor":43389,
            "entry": {
                "execution_id":"paper-match-1204-0", "execution_status":"matched",
                "fee_schedule_status":"matched", "match_fill_cursor":30,
                "match_symbol":"BTC-USDT", "match_side":"buy",
                "match_quantity":1.0, "match_price":100.0,
                "settlement": {
                    "local_cursor":43389, "source_system":"paper_exchange_simulator",
                    "source_epoch":"pex-epoch-1", "provider_cursor":30,
                    "source_record_id":"paper-match-1204-0", "source_timestamp_utc_ms":900,
                    "event": {
                        "schema_version":"paper_exchange_financial_evidence:v1",
                        "event_id":"paper-settlement:paper-match-1204-0",
                        "source_system":"paper_exchange_simulator", "source_epoch":"pex-epoch-1",
                        "source_cursor":30, "source_record_id":"paper-match-1204-0",
                        "source_timestamp_utc_ms":900, "event_type":"settled_execution",
                        "execution_id":"paper-match-1204-0", "order_id":"entry-order",
                        "symbol":"BTC-USDT", "side":"buy", "quantity":1.0, "price":100.0,
                        "fee":-0.1, "fee_currency":"USDT", "fee_schedule_id":"spot-fees",
                        "fee_schedule_version":"v1", "execution_origin":"market_match"
                    }
                },
                "fee_schedule": {
                    "local_cursor":41587,
                    "source_system":"paper_exchange_simulator_configuration",
                    "source_epoch":"pex-epoch-1", "provider_cursor":29,
                    "source_record_id":"schedule-record-29", "source_timestamp_utc_ms":800,
                    "event": schedule_event
                }
            }
        });
        (fill, lookup)
    }

    #[test]
    fn production_trade_projection_requires_exact_settlement_schedule_mark_and_fx() {
        let (fill, lookup) = exact_settled_execution_fixture();
        let evidence =
            std::collections::HashMap::from([("paper-match-1204-0".to_owned(), lookup.clone())]);
        // The earlier short is completely covered by a later unlinked buy.
        // Chronological PM netting must leave the exact canonical fill as the
        // sole active lot, rather than contaminating its fee or identity.
        let mut prior_short = trade(
            "prior-short",
            TradeSide::Sell,
            0.25,
            99.0,
            800,
            0.0,
            true,
            None,
        );
        prior_short.fill_id = Some("prior-short-fill".into());
        prior_short.lifecycle = Some(CanonicalLifecycleLink {
            trade_id: "closed-prior-trade".into(),
            ..complete_lifecycle_link()
        });
        let mut unlinked_residual_close = trade(
            "unlinked-residual-close",
            TradeSide::Buy,
            0.25,
            99.5,
            900,
            0.0,
            true,
            None,
        );
        unlinked_residual_close.fill_id = Some("unlinked-residual-close-fill".into());
        unlinked_residual_close.lifecycle = None;
        let trades = vec![prior_short, unlinked_residual_close, fill.clone()];
        let aggregate = summarize_positions_from(trades.iter())
            .positions
            .into_iter()
            .find(|position| position.symbol == "BTC-USDT")
            .expect("real PM ledger summary contains active BTC-USDT");
        let active = active_trade_positions(&trades, &aggregate, Some("auto"))
            .expect("exact remaining fill has canonical lifecycle");
        assert_eq!(active.len(), 1);
        let active = active.into_iter().next().unwrap();
        assert_eq!(active.trade_id, "trade-1");
        assert_eq!(active.position.quantity, 1.0);
        assert_eq!(
            active.identity.entry_fill_ids,
            vec!["entry-fill-id".to_owned()]
        );

        let valid_schedule = OperationalFeeSchedule {
            symbol: "BTC-USDT".into(),
            ledger_epoch: "pm-ledger-epoch".into(),
            ledger_high_water_cursor: 40,
            id: "spot-fees".into(),
            version: "v1".into(),
            source_epoch: "fee-config-epoch".into(),
            source_cursor: 29,
            source_record_id: "schedule-record-29".into(),
            source_timestamp_ms: 1_800,
            effective_from_ms: 100,
            effective_to_ms: None,
            taker_rate: 0.001,
        };
        let valid_mark = MarketMark {
            symbol: Some("BTC-USDT".into()),
            bid: Some(104.0),
            ask: Some(105.0),
            mid: Some(104.5),
            worst_ask: None,
            updated_at_ms: 1_999,
            source_system: Some("paper_exchange.market_data_cache".into()),
            source_epoch: Some("mark-epoch".into()),
            source_cursor: Some(42),
            source_record_id: Some("paper-book:v1:mark-epoch:BTC-USDT:42".into()),
            source_evidence_checked: true,
            source_evidence_verified: true,
        };
        let valid_rates = UsdRatesResponse {
            rates: std::collections::BTreeMap::from([("USDT".into(), 1.0)]),
            updated_at: 1_999,
            updated_at_by_currency: std::collections::BTreeMap::from([("USDT".into(), 1_999)]),
            source_record_id_by_currency: std::collections::BTreeMap::from([(
                "USDT".into(),
                "fx-record-1".into(),
            )]),
            source_system: "test-source".into(),
            synthetic: false,
        };
        let (projected, _, _, _, _, _) = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active,
            &trades,
            Some("auto"),
            &evidence,
            Some(&valid_schedule),
            Some(&valid_mark),
            Some(&valid_rates),
            2_000,
        );
        assert_eq!(projected.trade_id.as_deref(), Some("trade-1"));
        assert_eq!(
            projected.position_identity.as_deref(),
            Some("pm-position:v1:entry-fill-id")
        );
        assert_eq!(projected.canonical_trade_ids, vec!["trade-1".to_owned()]);
        assert_eq!(projected.quantity, 1.0);
        assert_eq!(projected.average_entry_price, 100.0);
        assert_eq!(projected.entry_value_quote, Some(100.0));
        assert_eq!(projected.entry_fees_quote, Some(-0.1));
        assert_eq!(projected.exit_fee_schedule_id.as_deref(), Some("spot-fees"));
        assert_eq!(projected.exit_fee_schedule_version.as_deref(), Some("v1"));
        assert!((projected.net_unrealized_quote.unwrap() - 3.796).abs() < 1e-12);
        assert!((projected.net_edge_vs_breakeven_percent.unwrap() - 3.796).abs() < 1e-12);
        assert_eq!(projected.valuation_status, "complete");

        let (mut mismatched, _, _, _, _, _) = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active_trade_positions(&trades, &aggregate, Some("auto"))
                .unwrap()
                .remove(0),
            &trades,
            Some("auto"),
            &std::collections::HashMap::new(),
            Some(&valid_schedule),
            Some(&valid_mark),
            Some(&valid_rates),
            2_000,
        );
        assert_eq!(mismatched.net_unrealized_quote, None);
        assert!(
            mismatched
                .valuation_reasons
                .contains(&"active_entry_fee_source_evidence_missing_or_mismatched")
        );

        let mut wrong_settlement = lookup.clone();
        wrong_settlement["entry"]["settlement"]["event"]["price"] = serde_json::json!(101.0);
        let wrong_evidence =
            std::collections::HashMap::from([("paper-match-1204-0".to_owned(), wrong_settlement)]);
        mismatched = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active_trade_positions(&trades, &aggregate, Some("auto"))
                .unwrap()
                .remove(0),
            &trades,
            Some("auto"),
            &wrong_evidence,
            Some(&valid_schedule),
            Some(&valid_mark),
            Some(&valid_rates),
            2_000,
        )
        .0;
        assert_eq!(mismatched.net_unrealized_quote, None);

        let mut expired_schedule = valid_schedule.clone();
        expired_schedule.effective_to_ms = Some(2_000);
        mismatched = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active_trade_positions(&trades, &aggregate, Some("auto"))
                .unwrap()
                .remove(0),
            &trades,
            Some("auto"),
            &evidence,
            Some(&expired_schedule),
            Some(&valid_mark),
            Some(&valid_rates),
            2_000,
        )
        .0;
        assert_eq!(mismatched.net_unrealized_quote, None);
        assert!(
            mismatched
                .valuation_reasons
                .contains(&"authoritative_exit_fee_schedule_missing_ambiguous_or_stale")
        );

        let mut unproven_schedule = valid_schedule.clone();
        unproven_schedule.ledger_high_water_cursor = 28;
        mismatched = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active_trade_positions(&trades, &aggregate, Some("auto"))
                .unwrap()
                .remove(0),
            &trades,
            Some("auto"),
            &evidence,
            Some(&unproven_schedule),
            Some(&valid_mark),
            Some(&valid_rates),
            2_000,
        )
        .0;
        assert_eq!(mismatched.net_unrealized_quote, None);

        let mut stale_mark = valid_mark.clone();
        stale_mark.updated_at_ms = 0;
        mismatched = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active_trade_positions(&trades, &aggregate, Some("auto"))
                .unwrap()
                .remove(0),
            &trades,
            Some("auto"),
            &evidence,
            Some(&valid_schedule),
            Some(&stale_mark),
            Some(&valid_rates),
            2_000,
        )
        .0;
        assert_eq!(mismatched.net_unrealized_quote, None);
        assert!(
            mismatched
                .valuation_reasons
                .contains(&"executable_mark_stale_or_unproven")
        );

        let mut unproven_mark = valid_mark.clone();
        unproven_mark.source_record_id = None;
        mismatched = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active_trade_positions(&trades, &aggregate, Some("auto"))
                .unwrap()
                .remove(0),
            &trades,
            Some("auto"),
            &evidence,
            Some(&valid_schedule),
            Some(&unproven_mark),
            Some(&valid_rates),
            2_000,
        )
        .0;
        assert_eq!(mismatched.net_unrealized_quote, None);

        mismatched = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active_trade_positions(&trades, &aggregate, Some("auto"))
                .unwrap()
                .remove(0),
            &trades,
            Some("auto"),
            &evidence,
            Some(&valid_schedule),
            None,
            Some(&valid_rates),
            2_000,
        )
        .0;
        assert_eq!(mismatched.net_unrealized_quote, None);
        assert!(
            mismatched
                .valuation_reasons
                .contains(&"executable_mark_missing")
        );

        let (without_fx, _, _, _, _, _) = project_trade_scoped_operational_position(
            &OperationalPositionResponse::default(),
            active_trade_positions(&trades, &aggregate, Some("auto"))
                .unwrap()
                .remove(0),
            &trades,
            Some("auto"),
            &evidence,
            Some(&valid_schedule),
            Some(&valid_mark),
            None,
            2_000,
        );
        assert!((without_fx.net_unrealized_quote.unwrap() - 3.796).abs() < 1e-12);
        assert_eq!(without_fx.net_unrealized_usd, None);
        assert_eq!(without_fx.valuation_status, "incomplete");
        assert!(
            without_fx
                .valuation_reasons
                .contains(&"quote_fx_missing_stale_or_unproven")
        );
    }

    #[test]
    fn active_entry_fee_requires_exact_settled_execution_and_schedule_join() {
        let (fill, lookup) = exact_settled_execution_fixture();
        assert!(active_entry_fee_evidence_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            900,
            Some(&lookup),
        ));
        assert!(exact_settled_entry_execution_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            Some(&lookup)
        ));
        assert!(!exact_settled_entry_execution_valid(
            &fill, "BTC-USDT", "USDT", None
        ));

        for (path, replacement) in [
            (
                vec!["entry", "settlement", "event", "source_cursor"],
                serde_json::json!(31),
            ),
            (
                vec!["entry", "settlement", "event", "price"],
                serde_json::json!(101.0),
            ),
            (
                vec!["entry", "settlement", "event", "quantity"],
                serde_json::json!(2.0),
            ),
            (
                vec!["entry", "settlement", "event", "side"],
                serde_json::json!("sell"),
            ),
            (
                vec!["entry", "settlement", "event", "source_epoch"],
                serde_json::json!("wrong-epoch"),
            ),
            (
                vec!["entry", "settlement", "event", "fee_currency"],
                serde_json::json!("BTC"),
            ),
            (
                vec!["entry", "settlement", "event", "execution_origin"],
                serde_json::json!("resting_limit"),
            ),
            (
                vec!["entry", "fee_schedule", "event", "fee_schedule_version"],
                serde_json::json!("v2"),
            ),
            (
                vec!["entry", "fee_schedule", "event", "source_epoch"],
                serde_json::json!("wrong-epoch"),
            ),
            (
                vec!["entry", "fee_schedule", "event", "source_cursor"],
                serde_json::json!(28),
            ),
            (
                vec!["entry", "fee_schedule", "event", "source_record_id"],
                serde_json::json!("wrong-record"),
            ),
            (
                vec!["entry", "fee_schedule", "event", "taker_rate"],
                serde_json::json!(0.002),
            ),
            (
                vec!["entry", "fee_schedule", "event", "effective_from_utc_ms"],
                serde_json::json!(950),
            ),
        ] {
            let mut mismatched = lookup.clone();
            let mut cursor = &mut mismatched;
            for key in &path[..path.len() - 1] {
                cursor = &mut cursor[*key];
            }
            cursor[path[path.len() - 1]] = replacement;
            assert!(
                !exact_settled_entry_execution_valid(&fill, "BTC-USDT", "USDT", Some(&mismatched)),
                "mismatch at {:?} must stay unavailable",
                path
            );
        }
    }

    #[test]
    fn exact_settled_execution_can_supply_missing_legacy_pm_fee_schedule_projection() {
        let (mut fill, lookup) = exact_settled_execution_fixture();
        fill.paper_exchange_fee_schedule_evidence = None;
        fill.paper_exchange_fee_schedule_id = None;
        fill.paper_exchange_fee_schedule_version = None;
        fill.paper_exchange_fee_order_class = None;
        fill.paper_exchange_fee_amount = None;
        fill.paper_exchange_fee_currency = None;

        assert!(exact_settled_entry_execution_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            Some(&lookup)
        ));
        assert!(active_entry_fee_evidence_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            900,
            Some(&lookup)
        ));
        assert!(!active_entry_fee_evidence_valid(
            &fill, "BTC-USDT", "USDT", 900, None
        ));

        let mut wrong_join = lookup.clone();
        wrong_join["entry"]["fee_schedule"]["event"]["source_record_id"] =
            serde_json::json!("different-record");
        assert!(!exact_settled_entry_execution_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            Some(&wrong_join)
        ));
        assert!(!active_entry_fee_evidence_valid(
            &fill,
            "BTC-USDT",
            "USDT",
            900,
            Some(&wrong_join)
        ));
    }

    #[test]
    fn exit_fee_schedule_rejects_symbol_mismatch_expired_and_absent_identity() {
        let schedule = OperationalFeeSchedule {
            symbol: "BTC-USDT".into(),
            ledger_epoch: "ledger-epoch".into(),
            ledger_high_water_cursor: 7,
            id: "spot-fees".into(),
            version: "v1".into(),
            source_epoch: "epoch".into(),
            source_cursor: 2,
            source_record_id: "record".into(),
            source_timestamp_ms: 10,
            effective_from_ms: 1,
            effective_to_ms: Some(20),
            taker_rate: 0.001,
        };
        assert!(valid_exit_fee_schedule(Some(&schedule), "BTC-USDT", 15));
        assert!(!valid_exit_fee_schedule(Some(&schedule), "ETH-USDT", 15));
        assert!(!valid_exit_fee_schedule(Some(&schedule), "BTC-USDT", 20));
        assert!(!valid_exit_fee_schedule(None, "BTC-USDT", 15));
    }

    #[tokio::test]
    async fn operational_positions_serialize_executable_mark_exposure_and_protection_state() {
        let store = Arc::new(test_store());
        let mut opening = trade(
            "open",
            TradeSide::Buy,
            2.0,
            100.0,
            1,
            -0.2,
            true,
            Some("open"),
        );
        opening.symbol = "BTC-USD".into();
        opening.fill_id = Some("pm-fill:v1:epoch:1".into());
        opening.lifecycle = Some(complete_lifecycle_link());
        opening.fee_currency = "USD".into();
        let mark_time = now_ms().unwrap();
        opening.paper_exchange_fee_amount = Some(0.2);
        opening.paper_exchange_fee_currency = Some("USD".into());
        opening.paper_exchange_fee_schedule_id = Some("spot-fees".into());
        opening.paper_exchange_fee_schedule_version = Some("v1".into());
        opening.paper_exchange_fee_order_class = Some("taker".into());
        opening.paper_exchange_fee_schedule_evidence = Some(serde_json::json!({
            "schema_version":"paper_exchange_financial_evidence.v1", "event_id":"fee-schedule-1",
            "source_system":"simulator", "source_epoch":"fee-epoch", "source_cursor":1,
            "source_record_id":"fee-schedule-record-1", "source_timestamp_utc_ms":1,
            "event_type":"fee_schedule", "fee_schedule_id":"spot-fees", "fee_schedule_version":"v1",
            "symbol":"BTC-USD", "effective_from_utc_ms":1, "effective_to_utc_ms":null,
            "maker_rate":0.0, "taker_rate":0.001
        }));
        OPERATIONAL_FEE_SCHEDULE_CACHE
            .get_or_init(|| tokio::sync::Mutex::new(std::collections::HashMap::new()))
            .lock()
            .await
            .insert(
                "BTC-USD".into(),
                CachedOperationalFeeSchedule {
                    cached_at_ms: mark_time,
                    schedule: Some(OperationalFeeSchedule {
                        symbol: "BTC-USD".into(),
                        ledger_epoch: "ledger-epoch".into(),
                        ledger_high_water_cursor: 1,
                        id: "spot-fees".into(),
                        version: "v1".into(),
                        source_epoch: "fee-epoch".into(),
                        source_cursor: 1,
                        source_record_id: "fee-schedule-record-1".into(),
                        source_timestamp_ms: mark_time.saturating_sub(1),
                        effective_from_ms: 1,
                        effective_to_ms: None,
                        taker_rate: 0.001,
                    }),
                },
            );
        store.ledger.lock().await.trades.push(opening);
        store.market_marks.write().unwrap().insert(
            "BTC-USD".into(),
            MarketMark {
                symbol: Some("BTC-USD".into()),
                bid: Some(104.0),
                ask: Some(105.0),
                mid: Some(104.5),
                worst_ask: None,
                updated_at_ms: mark_time,
                source_system: Some("paper_exchange.market_data_cache".into()),
                source_epoch: Some("pex-epoch".into()),
                source_cursor: Some(9),
                source_record_id: Some("paper-book:v1:pex-epoch:BTC-USD:9".into()),
                source_evidence_checked: true,
                source_evidence_verified: true,
            },
        );
        let response = get_operational_positions(
            State(store),
            Query(PositionSourceQuery {
                source: Some("auto".into()),
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(response.captured_at_ms >= mark_time);
        assert_eq!(response.schema_version, 1);
        assert_eq!(response.positions.len(), 1);
        assert_eq!(response.trade_positions.len(), 1);
        assert_eq!(
            response.trade_positions[0].trade_id.as_deref(),
            Some("trade-1")
        );
        assert_eq!(
            response.trade_positions[0].canonical_trade_ids,
            vec!["trade-1"]
        );
        assert_eq!(response.trade_positions[0].quantity, 2.0);
        assert_eq!(response.trade_positions[0].entry_value_quote, Some(200.0));
        assert_eq!(response.gross_exposure_usd, Some(208.0));
        assert_eq!(response.protection_exception_count, None);
        assert_eq!(response.aggregate_valuation_status, "incomplete");
        let position = &response.positions[0];
        let position_json = serde_json::to_value(position).unwrap();
        assert!(position_json.get("net_unrealized_quote").is_some());
        assert!(position_json.get("net_unrealized_usd").is_some());
        assert_eq!(position.executable_close_side.as_deref(), Some("bid"));
        assert_eq!(position.executable_mark, Some(104.0));
        assert_eq!(position.mark_updated_at_ms, Some(mark_time));
        assert!(position.mark_age_ms.is_some_and(|age| age <= 5_000));
        assert_eq!(position.entry_value_quote, Some(200.0));
        assert_eq!(position.gross_unrealized_quote, Some(8.0));
        assert_eq!(position.net_unrealized_quote, None);
        assert_eq!(position.net_edge_vs_breakeven_percent, None);
        assert!(
            position
                .valuation_reasons
                .contains(&"active_entry_fee_source_evidence_missing_or_mismatched")
        );
        assert_eq!(
            position.mark_source_record_id.as_deref(),
            Some("paper-book:v1:pex-epoch:BTC-USD:9")
        );
        assert_eq!(position.canonical_trade_ids, vec!["trade-1"]);
        assert_eq!(position.protection_status, "unknown_no_exact_barrier_link");
        assert_eq!(position.protection_exception, None);
        assert_eq!(position.exit_fee_schedule_id.as_deref(), Some("spot-fees"));
        let trade_position = &response.trade_positions[0];
        assert_eq!(trade_position.trade_id.as_deref(), Some("trade-1"));
        assert_eq!(trade_position.quantity, 2.0);
        assert_eq!(trade_position.executable_close_side.as_deref(), Some("bid"));
        assert_eq!(
            trade_position.mark_source_record_id.as_deref(),
            Some("paper-book:v1:pex-epoch:BTC-USD:9")
        );

        let short_store = Arc::new(test_store());
        let mut short = trade(
            "short-open",
            TradeSide::Sell,
            1.0,
            110.0,
            2,
            -0.1,
            true,
            Some("short-open"),
        );
        short.symbol = "BTC-USD".into();
        short.fill_id = Some("pm-fill:v1:epoch:short".into());
        short.lifecycle = Some(CanonicalLifecycleLink {
            trade_id: "trade-short".into(),
            ..complete_lifecycle_link()
        });
        short.fee_currency = "USD".into();
        short_store.ledger.lock().await.trades.push(short);
        short_store.market_marks.write().unwrap().insert(
            "BTC-USD".into(),
            MarketMark {
                symbol: Some("BTC-USD".into()),
                bid: Some(104.0),
                ask: Some(105.0),
                mid: Some(104.5),
                worst_ask: None,
                updated_at_ms: mark_time,
                source_system: Some("paper_exchange.market_data_cache".into()),
                source_epoch: Some("pex-epoch".into()),
                source_cursor: Some(10),
                source_record_id: Some("paper-book:v1:pex-epoch:BTC-USD:10".into()),
                source_evidence_checked: true,
                source_evidence_verified: true,
            },
        );
        let short_response = get_operational_positions(
            State(short_store),
            Query(PositionSourceQuery {
                source: Some("auto".into()),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(short_response.trade_positions.len(), 1);
        assert_eq!(
            short_response.trade_positions[0].trade_id.as_deref(),
            Some("trade-short")
        );
        assert_eq!(short_response.trade_positions[0].quantity, -1.0);
        assert_eq!(
            short_response.trade_positions[0]
                .executable_close_side
                .as_deref(),
            Some("ask")
        );
        assert_eq!(
            short_response.trade_positions[0].executable_mark,
            Some(105.0)
        );
        assert_eq!(
            short_response.trade_positions[0]
                .mark_source_record_id
                .as_deref(),
            Some("paper-book:v1:pex-epoch:BTC-USD:10")
        );
    }

    #[tokio::test]
    async fn operational_positions_without_a_verified_mark_do_not_panic() {
        let store = Arc::new(test_store());
        let mut opening = trade(
            "open-without-mark",
            TradeSide::Buy,
            1.0,
            100.0,
            1,
            -0.1,
            true,
            Some("open-without-mark"),
        );
        opening.symbol = "BTC-USD".into();
        opening.lifecycle = Some(complete_lifecycle_link());
        store.ledger.lock().await.trades.push(opening);

        let response = get_operational_positions(
            State(store),
            Query(PositionSourceQuery {
                source: Some("auto".into()),
            }),
        )
        .await
        .unwrap()
        .0;

        assert_eq!(response.positions.len(), 1);
        assert_eq!(response.positions[0].executable_mark, None);
        assert!(response.positions[0]
            .valuation_reasons
            .contains(&"executable_mark_missing"));
    }

    #[test]
    fn operational_executable_mark_requires_exact_verified_source_and_ordered_fresh_timestamp() {
        let mut mark = MarketMark {
            symbol: Some("BTC-USD".to_owned()),
            bid: Some(99.0),
            ask: Some(100.0),
            mid: Some(99.5),
            worst_ask: None,
            updated_at_ms: 1_000,
            source_system: Some("paper_exchange.market_data_cache".to_owned()),
            source_epoch: Some("epoch-1".to_owned()),
            source_cursor: Some(7),
            source_record_id: Some("paper-book:v1:epoch-1:BTC-USD:7".to_owned()),
            source_evidence_checked: true,
            source_evidence_verified: true,
        };

        assert!(operational_executable_mark_is_valid(
            &mark, "BTC-USD", 99.0, 6_000
        ));
        assert!(!operational_executable_mark_is_valid(
            &mark, "BTC-USD", 99.0, 6_001
        ));
        assert!(!operational_executable_mark_is_valid(
            &mark, "BTC-USD", 99.0, 999
        ));
        assert!(!operational_executable_mark_is_valid(
            &mark, "ETH-USD", 99.0, 6_000
        ));

        mark.source_evidence_verified = false;
        assert!(!operational_executable_mark_is_valid(
            &mark, "BTC-USD", 99.0, 6_000
        ));
        mark.source_evidence_verified = true;
        mark.source_record_id = Some("unrelated-record".to_owned());
        assert!(!operational_executable_mark_is_valid(
            &mark, "BTC-USD", 99.0, 6_000
        ));
    }

    fn complete_lifecycle_link() -> CanonicalLifecycleLink {
        CanonicalLifecycleLink {
            schema_version: 1,
            opportunity_id: "opportunity-1".to_owned(),
            episode_id: "episode-1".to_owned(),
            trade_id: "trade-1".to_owned(),
            profile_id: Some("profile-1".to_owned()),
            profile_hash: Some("hash-1".to_owned()),
            profile_version: Some(1),
            candidate_configuration_identity: Some(strategy::CandidateConfigurationIdentity {
                candidate_id: "QEPR00270".to_owned(),
                configuration_version: 3,
                content_hash: format!("sha256:{}", "a".repeat(64)),
            }),
            candidate_configuration_snapshot: None,
            execution_mode: "paper".to_owned(),
            entry_policy: "limit".to_owned(),
            source: "strategy".to_owned(),
        }
    }

    #[test]
    fn financial_snapshot_account_and_closed_realized_share_fill_replay_population() {
        let store = test_store();
        let mut entry = trade(
            "entry-fill",
            TradeSide::Buy,
            1.0,
            100.0,
            1,
            -1.0,
            true,
            Some("entry-parent"),
        );
        entry.lifecycle = Some(complete_lifecycle_link());
        let exit = trade(
            "unattributed-exit-fill",
            TradeSide::Sell,
            1.0,
            110.0,
            2,
            -1.0,
            true,
            Some("exit-parent"),
        );
        let ledger = Ledger {
            initial_cash: 1_000.0,
            trades: vec![entry, exit],
            ..Ledger::default()
        };
        let rates = BTreeMap::from([("USDT".to_owned(), 1.0)]);
        let snapshot = build_financial_snapshot(&store, &ledger, &rates, BTreeMap::new(), 42)
            .unwrap();

        assert_eq!(snapshot.account.realized_pnl, 8.0);
        assert_eq!(snapshot.realized_pnl.realized_pnl_all_time_usd, Some(8.0));
        assert_eq!(
            snapshot.realized_pnl.realized_pnl_all_time_by_parent_order["exit-parent"],
            8.0
        );
        assert_eq!(snapshot.account.cash - snapshot.account.initial_cash, 8.0);
    }

    #[test]
    fn composite_snapshot_uses_one_ledger_copy_and_preserves_fee_integrity() {
        let store = test_store();
        let mut ledger = Ledger::default();
        ledger.trades = vec![
            trade(
                "fill-1",
                TradeSide::Buy,
                1.0,
                100.0,
                2,
                -1.0,
                true,
                Some("order-1"),
            ),
            trade(
                "fill-2",
                TradeSide::Sell,
                1.0,
                120.0,
                1,
                -1.0,
                true,
                Some("order-2"),
            ),
            trade("fill-3", TradeSide::Buy, 0.5, 50.0, 3, 0.0, false, None),
        ];
        let rates = BTreeMap::from([("USDT".to_owned(), 1.0)]);
        let fx_as_of = BTreeMap::from([("USDT".to_owned(), 40)]);

        let snapshot = build_financial_snapshot(&store, &ledger, &rates, fx_as_of, 42).unwrap();

        assert_eq!(snapshot.snapshot_consistency, "single_locked_ledger_clone");
        assert!(snapshot.ledger_snapshot_consistent);
        assert_eq!(
            snapshot.market_marks_consistency,
            "sampled_during_account_projection"
        );
        assert_eq!(snapshot.captured_at_ms, 42);
        assert_eq!(snapshot.execution_mode, "paper");
        assert_eq!(snapshot.account.realized_pnl, 18.0);
        assert_eq!(snapshot.realized_pnl.realized_pnl_all_time_usd, Some(18.0));
        assert_eq!(snapshot.account.fees_paid, 2.0);
        assert_eq!(snapshot.fee_summary.fills, 3);
        assert_eq!(snapshot.ledger_coverage.trade_rows, 3);
        assert_eq!(snapshot.trades.len(), 3);
        let same_population = build_financial_snapshot(
            &store,
            &ledger,
            &rates,
            BTreeMap::new(),
            43,
        )
        .unwrap();
        assert_ne!(snapshot.snapshot_id, same_population.snapshot_id);
        assert_eq!(snapshot.ledger_snapshot_key, same_population.ledger_snapshot_key);
        assert_eq!(
            snapshot.ledger_coverage.ledger_evidence_epoch_status,
            "legacy_or_unknown"
        );
        assert_eq!(snapshot.ledger_coverage.fills_in_evidence_epoch, 0);
        assert_eq!(snapshot.ledger_coverage.rows_without_fill_identity, 3);
        assert_eq!(snapshot.ledger_coverage.clean_slate_eligible_rows, 0);
        assert_eq!(snapshot.ledger_coverage.known_fee_fills, 2);
        assert_eq!(snapshot.ledger_coverage.unknown_fee_fills, 1);
        assert_eq!(snapshot.ledger_coverage.parent_order_linked_rows, 2);
        assert_eq!(snapshot.ledger_coverage.rows_without_parent_order_id, 1);
        assert_eq!(snapshot.ledger_coverage.timestamp_order_inversion_rows, 1);
        assert_eq!(snapshot.ledger_coverage.fee_currency_unknown_rows, 0);
        assert_eq!(
            snapshot.ledger_coverage.fee_cashflow_currency_mismatch_rows,
            0
        );
        assert!(
            !snapshot
                .ledger_coverage
                .independent_execution_ledger_reconciled
        );

        let serialized = serde_json::to_value(snapshot).unwrap();
        assert_eq!(serialized["execution_mode"], "paper");
        assert!(serialized["ledger_snapshot_key"].as_str().unwrap().starts_with("pm-ledger-v1:"));
        assert_eq!(serialized["trades"].as_array().unwrap().len(), 3);
        assert_eq!(serialized["ledger_coverage"]["unknown_fee_fills"], 1);
        assert_eq!(
            serialized["ledger_coverage"]["ledger_evidence_epoch_status"],
            "legacy_or_unknown"
        );
        assert_eq!(
            serialized["realized_pnl"]["realized_pnl_all_time_by_quote"]["USDT"],
            18.0
        );
    }

    #[test]
    fn evidence_epoch_separates_empty_new_legacy_mixed_and_restarted_ledgers() {
        let store = test_store();
        let rates = BTreeMap::from([("USDT".to_owned(), 1.0)]);
        let fx_as_of = BTreeMap::from([("USDT".to_owned(), 40)]);

        let empty =
            build_financial_snapshot(&store, &Ledger::default(), &rates, fx_as_of.clone(), 42)
                .unwrap();
        assert_eq!(
            empty.ledger_coverage.ledger_evidence_epoch_status,
            "uninitialized_empty"
        );
        assert_eq!(empty.ledger_coverage.ledger_evidence_epoch, None);
        assert_eq!(empty.ledger_coverage.clean_slate_eligible_rows, 0);

        let mut current = Ledger::default();
        let current_fill_id = allocate_fill_id(&mut current, 100);
        let mut current_trade = trade(
            "row-current",
            TradeSide::Buy,
            1.0,
            100.0,
            100,
            -0.1,
            true,
            Some("order-current"),
        );
        current_trade.fill_id = Some(current_fill_id.clone());
        current_trade.lifecycle = Some(complete_lifecycle_link());
        current.trades.push(current_trade);

        let fresh =
            build_financial_snapshot(&store, &current, &rates, fx_as_of.clone(), 43).unwrap();
        assert_eq!(
            fresh.ledger_coverage.ledger_evidence_epoch_status,
            "clean_slate"
        );
        assert_eq!(fresh.ledger_coverage.fills_in_evidence_epoch, 1);
        assert_eq!(fresh.ledger_coverage.rows_without_fill_identity, 0);
        assert_eq!(fresh.ledger_coverage.clean_slate_eligible_rows, 1);
        let evidence_epoch = fresh.ledger_coverage.ledger_evidence_epoch.clone().unwrap();
        assert!(evidence_epoch.starts_with("pm-ledger-evidence:v1:"));

        // The allocator epoch and sequence are serialized in the ledger itself.
        // A restart preserves the public evidence epoch and cohort membership.
        let restarted: Ledger =
            serde_json::from_slice(&serde_json::to_vec(&current).unwrap()).unwrap();
        let after_restart =
            build_financial_snapshot(&store, &restarted, &rates, fx_as_of.clone(), 44).unwrap();
        assert_eq!(
            after_restart.ledger_coverage.ledger_evidence_epoch,
            Some(evidence_epoch)
        );
        assert_eq!(after_restart.ledger_coverage.fills_in_evidence_epoch, 1);
        assert_eq!(after_restart.ledger_coverage.clean_slate_eligible_rows, 1);

        let mut legacy = Ledger::default();
        let mut legacy_trade = trade(
            "row-legacy",
            TradeSide::Buy,
            1.0,
            90.0,
            90,
            0.0,
            false,
            None,
        );
        legacy_trade.fee_currency.clear();
        legacy.trades.push(legacy_trade);
        let historical =
            build_financial_snapshot(&store, &legacy, &rates, fx_as_of.clone(), 45).unwrap();
        assert_eq!(
            historical.ledger_coverage.ledger_evidence_epoch_status,
            "legacy_or_unknown"
        );
        assert_eq!(historical.ledger_coverage.rows_without_fill_identity, 1);
        assert_eq!(historical.ledger_coverage.fee_currency_missing_rows, 1);
        assert_eq!(historical.ledger_coverage.clean_slate_eligible_rows, 0);

        let mut mixed = restarted;
        mixed.trades.push(legacy.trades.remove(0));
        let mut foreign_epoch = trade(
            "row-foreign",
            TradeSide::Buy,
            0.5,
            95.0,
            95,
            -0.05,
            true,
            Some("order-foreign"),
        );
        foreign_epoch.fill_id = Some("pm-fill:v1:prior-epoch:7".to_owned());
        foreign_epoch.lifecycle = Some(complete_lifecycle_link());
        mixed.trades.push(foreign_epoch);
        let mixed_snapshot =
            build_financial_snapshot(&store, &mixed, &rates, fx_as_of, 46).unwrap();
        assert_eq!(
            mixed_snapshot.ledger_coverage.ledger_evidence_epoch_status,
            "mixed_legacy_and_current"
        );
        assert_eq!(mixed_snapshot.ledger_coverage.fills_in_evidence_epoch, 1);
        assert_eq!(mixed_snapshot.ledger_coverage.rows_without_fill_identity, 1);
        assert_eq!(
            mixed_snapshot
                .ledger_coverage
                .rows_with_fill_identity_outside_evidence_epoch,
            1
        );
        assert_eq!(mixed_snapshot.ledger_coverage.clean_slate_eligible_rows, 1);
    }

    #[test]
    fn replayed_realized_pnl_matches_account_ledger_append_order() {
        let store = test_store();
        let mut ledger = Ledger::default();
        ledger.trades = vec![
            trade(
                "buy-1",
                TradeSide::Buy,
                1.0,
                100.0,
                1,
                0.0,
                true,
                Some("o1"),
            ),
            trade(
                "buy-2",
                TradeSide::Buy,
                1.0,
                200.0,
                2,
                0.0,
                true,
                Some("o2"),
            ),
            trade(
                "sell-1",
                TradeSide::Sell,
                1.0,
                150.0,
                4,
                0.0,
                true,
                Some("o3"),
            ),
            trade(
                "buy-3",
                TradeSide::Buy,
                1.0,
                300.0,
                3,
                0.0,
                true,
                Some("o4"),
            ),
            trade(
                "sell-2",
                TradeSide::Sell,
                1.0,
                250.0,
                5,
                0.0,
                true,
                Some("o5"),
            ),
        ];
        let rates = BTreeMap::from([("USDT".to_owned(), 1.0)]);
        let snapshot = build_financial_snapshot(
            &store,
            &ledger,
            &rates,
            BTreeMap::from([("USDT".to_owned(), 40)]),
            42,
        )
        .unwrap();

        assert_eq!(snapshot.account.realized_pnl, 25.0);
        assert_eq!(snapshot.realized_pnl.realized_pnl_all_time_usd, Some(25.0));
        assert_eq!(snapshot.ledger_coverage.timestamp_order_inversion_rows, 1);
    }

    #[test]
    fn snapshot_counts_known_fee_rows_with_missing_or_mismatched_currency() {
        let store = test_store();
        let mut ledger = Ledger::default();
        let mut mismatch = trade("mismatch", TradeSide::Buy, 1.0, 100.0, 1, -1.0, true, None);
        mismatch.fee_currency = "BNB".to_owned();
        let mut unknown = trade("unknown", TradeSide::Buy, 1.0, 100.0, 2, -1.0, true, None);
        unknown.fee_currency.clear();
        ledger.trades = vec![mismatch, unknown];
        let rates = BTreeMap::from([("USDT".to_owned(), 1.0)]);
        let snapshot = build_financial_snapshot(
            &store,
            &ledger,
            &rates,
            BTreeMap::from([("USDT".to_owned(), 40)]),
            42,
        )
        .unwrap();

        assert_eq!(
            snapshot.ledger_coverage.fee_cashflow_currency_mismatch_rows,
            1
        );
        assert_eq!(snapshot.ledger_coverage.fee_currency_unknown_rows, 1);
    }

    #[tokio::test]
    async fn portfolio_interval_cursor_pages_same_millisecond_rows_without_gaps() {
        let path = std::env::temp_dir().join(format!(
            "pm-portfolio-interval-page-{}-{}.sqlite",
            std::process::id(),
            now_ms().unwrap_or_default(),
        ));
        let mut store = test_store();
        store.path = path.clone();
        let store = Arc::new(store);
        let mut ledger = Ledger {
            initial_cash: 10_000.0,
            fill_id_epoch: Some("page-epoch".to_owned()),
            ..Ledger::default()
        };
        save_sqlite_ledger_at(&path, &ledger, 1_000, true).unwrap();
        ledger.topups.push(AccountTopup {
            amount: 25.0,
            timestamp: 900,
            ..AccountTopup::default()
        });
        save_sqlite_ledger_at(&path, &ledger, 1_000, true).unwrap();

        let Json(first) = get_portfolio_evidence_intervals(
            State(store.clone()),
            Query(PortfolioEvidenceIntervalsQuery {
                after_ms: None,
                after_cursor: None,
                latest: None,
                limit: Some(1),
            }),
        )
        .await
        .unwrap();
        assert_eq!(first["truncated"], true);
        let first_id = first["intervals"][0]["evidence_id"].as_str().unwrap();
        let cursor = first["next_cursor"].as_i64().unwrap();

        let Json(second) = get_portfolio_evidence_intervals(
            State(store.clone()),
            Query(PortfolioEvidenceIntervalsQuery {
                after_ms: None,
                after_cursor: Some(cursor),
                latest: None,
                limit: Some(1),
            }),
        )
        .await
        .unwrap();
        assert_eq!(second["truncated"], false);
        assert_ne!(second["intervals"][0]["evidence_id"], first_id);
        assert_eq!(second["intervals"][0]["interval_end_utc_ms"], 1_000);

        let Json(latest) = get_portfolio_evidence_intervals(
            State(store.clone()),
            Query(PortfolioEvidenceIntervalsQuery {
                after_ms: None,
                after_cursor: None,
                latest: Some(true),
                limit: Some(1),
            }),
        )
        .await
        .unwrap();
        assert_eq!(latest["truncated"], true);
        let latest_id = latest["intervals"][0]["evidence_id"].as_str().unwrap();
        let older_cursor = latest["next_cursor"].as_i64().unwrap();
        let Json(older) = get_portfolio_evidence_intervals(
            State(store),
            Query(PortfolioEvidenceIntervalsQuery {
                after_ms: None,
                after_cursor: Some(older_cursor),
                latest: Some(true),
                limit: Some(1),
            }),
        )
        .await
        .unwrap();
        assert_eq!(older["truncated"], false);
        assert_ne!(older["intervals"][0]["evidence_id"], latest_id);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn portfolio_interval_api_preserves_currency_fx_and_separate_contribution_evidence() {
        let path = std::env::temp_dir().join(format!(
            "pm-portfolio-interval-currency-{}-{}.sqlite",
            std::process::id(),
            now_ms().unwrap_or_default(),
        ));
        let mut store = test_store();
        store.path = path.clone();
        let store = Arc::new(store);
        let ledger = Ledger {
            initial_cash: 10_000.0,
            fill_id_epoch: Some("currency-epoch".to_owned()),
            ..Ledger::default()
        };
        save_sqlite_ledger_at(&path, &ledger, 2_000, true).unwrap();

        // Seed the persisted contract as if the market feed and independent
        // evidence collector had already supplied these sourced FX marks and
        // contribution references. The endpoint must return the exact values,
        // without folding external capital into trading cashflows.
        let db = rusqlite::Connection::open(&path).unwrap();
        let mut payload: serde_json::Value = db
            .query_row(
                "SELECT payload FROM portfolio_evidence_intervals ORDER BY rowid DESC LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .map(|payload| serde_json::from_str(&payload).unwrap())
            .unwrap();
        payload["opening_cash_balances_by_currency"] = serde_json::json!({
            "USD": 10_000.0,
            "EUR": 2.0,
        });
        payload["opening_cash_value_usd_by_currency"] = serde_json::json!({
            "USD": 10_000.0,
            "EUR": 2.2,
        });
        payload["opening_fx_rates_usd_by_currency"] = serde_json::json!({
            "USD": 1.0,
            "EUR": 1.1,
        });
        payload["opening_fx_rates_updated_at_by_currency"] = serde_json::json!({
            "USD": 0,
            "EUR": 1_900,
        });
        payload["closing_cash_value_usd_by_currency"] = serde_json::json!({
            "USD": 10_010.0,
            "EUR": 2.4,
        });
        payload["closing_fx_rates_usd_by_currency"] = serde_json::json!({
            "USD": 1.0,
            "EUR": 1.2,
        });
        payload["closing_fx_rates_updated_at_by_currency"] = serde_json::json!({
            "USD": 0,
            "EUR": 1_990,
        });
        payload["cash_movements_by_currency"] = serde_json::json!({"USD": 0.0});
        payload["external_contributions_by_currency"] = serde_json::json!({"USD": 5.0});
        payload["external_contribution_events"] = serde_json::json!([{
            "contribution_id": "pm-topup:v1:0",
            "source": "position_manager_account_topup_ledger",
            "source_cursor": 0,
            "timestamp_utc_ms": 1_950,
            "currency": "USD",
            "amount": 5.0,
            "value_usd": 5.0,
            "independent_source_record_id": "operator-contribution:deposit-1",
            "independent_source_epoch": "pex-epoch-1",
            "independent_source_cursor": 7,
        }]);
        db.execute(
            "UPDATE portfolio_evidence_intervals SET payload = ?1",
            [payload.to_string()],
        )
        .unwrap();
        drop(db);

        let Json(response) = get_portfolio_evidence_intervals(
            State(store),
            Query(PortfolioEvidenceIntervalsQuery {
                after_ms: None,
                after_cursor: None,
                latest: None,
                limit: Some(10),
            }),
        )
        .await
        .unwrap();
        let interval = &response["intervals"][0];
        assert_eq!(interval["opening_cash_balances_by_currency"]["EUR"], 2.0);
        assert_eq!(interval["opening_cash_value_usd_by_currency"]["EUR"], 2.2);
        assert_eq!(
            interval["opening_fx_rates_updated_at_by_currency"]["EUR"],
            1_900
        );
        assert_eq!(interval["closing_cash_value_usd_by_currency"]["EUR"], 2.4);
        assert_eq!(
            interval["closing_fx_rates_updated_at_by_currency"]["EUR"],
            1_990
        );
        assert_eq!(interval["cash_movements_by_currency"]["USD"], 0.0);
        assert_eq!(interval["external_contributions_by_currency"]["USD"], 5.0);
        assert_eq!(
            interval["external_contribution_events"][0]["independent_source_record_id"],
            "operator-contribution:deposit-1"
        );
        assert_eq!(
            interval["external_contribution_events"][0]["independent_source_cursor"],
            7
        );
        assert_eq!(
            response["quantitative_eligibility"],
            "blocked_pending_independent_reconciliation"
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
