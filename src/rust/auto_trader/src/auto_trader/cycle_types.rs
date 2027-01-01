#[derive(Serialize)]
struct PnlBreakdown {
    symbol: String,
    direction: String,
    purpose: String,
    strategy: String,
    decision_id: Option<String>,
    realized_pnl: f64,
    outcomes: usize,
}
#[derive(Serialize)]
struct PositionExitPolicy {
    symbol: String,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    source: String,
    is_global_fallback: bool,
}
#[derive(Serialize)]
struct OpenPositionAttribution {
    symbol: String,
    strategy: Option<String>,
    decision_id: Option<String>,
}
#[derive(Serialize)]
struct OpenStrategyPosition {
    symbol: String,
    strategy: String,
    decision_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    candidate_configuration_identity: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lifecycle: Option<serde_json::Value>,
    quantity: f64,
    average_entry_price: f64,
    entry_fees: f64,
    entry_timestamp_ms: u64,
    entry_order_type: String,
    entry_order_types: Vec<String>,
    stop_loss_percent: Option<f64>,
    take_profit_percent: Option<f64>,
    effective_stop_loss_percent: Option<f64>,
    effective_take_profit_percent: Option<f64>,
    selected_stop_loss_percent: Option<f64>,
    selected_take_profit_percent: Option<f64>,
    stop_loss_source: String,
    take_profit_source: String,
    fallback_stop_loss_percent: Option<f64>,
    fallback_take_profit_percent: Option<f64>,
    exit_profile_id: Option<String>,
    exit_profile_version: Option<u64>,
    exit_policy_as_of_ms: Option<u64>,
    exit_parameter_provenance: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    protective_barrier: Option<serde_json::Value>,
    #[serde(skip)]
    protective_barrier_ids: Vec<String>,
    initial_risk_reference: Option<InitialRiskReference>,
    initial_risk_evidence_status: String,
    horizon_take_profit_percent: Option<f64>,
    stop_loss_active: bool,
    take_profit_active: bool,
    exit_control_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    carry_details: Option<DatedCarryPosition>,
    /// Event-driven executable-price excursion summary for the active trade.
    /// This is a bounded operational summary, not a retained quote path.
    #[serde(skip_serializing_if = "Option::is_none")]
    running_excursion_evidence: Option<serde_json::Value>,
}
#[derive(Serialize)]
struct ActivityResponse {
    orders: Vec<TraderOrder>,
    position_exit_policies: Vec<PositionExitPolicy>,
    open_position_symbols: Vec<String>,
    open_positions: Vec<OpenPositionAttribution>,
    strategy_positions: Vec<OpenStrategyPosition>,
    pnl_breakdown: Vec<PnlBreakdown>,
    closed_ledger_rows: Vec<serde_json::Value>,
    pm_ledger_snapshot_key: String,
    excursion_coverage: serde_json::Value,
    realized_pnl: Option<f64>,
    realized_pnl_by_quote: Option<BTreeMap<String, f64>>,
    unrealized_pnl: Option<f64>,
    unrealized_pnl_by_quote: Option<BTreeMap<String, f64>>,
    exit_learning_samples: usize,
    closed_trade_average_return_percent: Option<f64>,
    closed_trade_wins: usize,
    closed_trade_losses: usize,
    closed_trade_flat: usize,
    closed_trade_realized_usd: Option<f64>,
    closed_trade_fees_usd: Option<f64>,
    closed_trade_needs_audit_count: usize,
    closed_trade_needs_audit_recent: Vec<ClosedTradeNeedsAuditSummary>,
    learning_samples: usize,
    learning_win_rate: Option<f64>,
    preferred_order_type: Option<String>,
    parameter_profile_samples: [usize; 3],
    insight_processing_latest_ms: Option<f64>,
    insight_processing_average_ms: Option<f64>,
    insight_processing_p95_ms: Option<f64>,
    insight_processing_samples: usize,
    cycle_lock_wait_ms: BTreeMap<String, CycleLockWaitSummary>,
    cycle_lock_hold_ms: BTreeMap<String, CycleLockWaitSummary>,
    cycle_lock_scope_ms: BTreeMap<String, CycleLockWaitSummary>,
    settings_persistence_ms: BTreeMap<String, CycleLockWaitSummary>,
}
#[derive(Clone, Serialize)]
struct CycleLockWaitSummary {
    latest_ms: f64,
    average_ms: f64,
    p95_ms: f64,
    samples: usize,
}
struct CycleLockGuard {
    _guard: tokio::sync::OwnedMutexGuard<()>,
    hold_samples: Arc<std::sync::Mutex<BTreeMap<String, Vec<f64>>>>,
    worker: String,
    acquired_at: Instant,
}

impl Drop for CycleLockGuard {
    fn drop(&mut self) {
        if let Ok(mut samples) = self.hold_samples.lock() {
            let values = samples.entry(self.worker.clone()).or_default();
            values.push(self.acquired_at.elapsed().as_secs_f64() * 1000.0);
            if values.len() > 500 {
                values.remove(0);
            }
        }
    }
}

#[derive(Serialize)]
struct CycleResult {
    status: &'static str,
    reason: Option<String>,
    symbol: Option<String>,
    side: Option<String>,
    quantity: Option<f64>,
    order_type: Option<String>,
    order_response: Option<serde_json::Value>,
    filled_quantity: Option<f64>,
    entry_diagnostic: Option<LatestEntryDiagnostic>,
}

fn with_entry_diagnostic(
    mut result: CycleResult,
    diagnostic: LatestEntryDiagnostic,
) -> CycleResult {
    result.entry_diagnostic = Some(diagnostic);
    result
}
