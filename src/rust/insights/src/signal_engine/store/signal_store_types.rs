#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderDashboard {
    pub best: Vec<SignalSnapshot>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AutoTraderExecutionQualitySummary {
    pub order_samples: usize,
    pub filled_order_samples: usize,
    pub partial_fill_samples: usize,
    pub unfilled_order_samples: usize,
    pub measured_fill_samples: usize,
    pub reference_price_coverage_percent: Option<f64>,
    pub average_fill_rate: Option<f64>,
    pub average_implementation_shortfall_bps: Option<f64>,
    pub average_fee_bps: Option<f64>,
    pub average_all_in_cost_bps: Option<f64>,
    pub average_submit_response_ms: Option<f64>,
    pub response_latency_samples: usize,
    pub history_truncated: bool,
    pub last_updated_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AutoTraderDecisionQualitySummary {
    pub decision_samples: usize,
    pub filled_entry_samples: usize,
    pub unresolved_trade_samples: usize,
    pub unpriced_closed_trade_samples: usize,
    pub completed_trade_samples: usize,
    pub scout_filled_entry_samples: usize,
    pub scout_unresolved_trade_samples: usize,
    pub scout_unpriced_closed_trade_samples: usize,
    pub scout_completed_trade_samples: usize,
    pub history_truncated: bool,
    pub cohorts: Vec<AutoTraderDecisionQualityCohort>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AutoTraderDecisionQualityCohort {
    pub dimension: String,
    pub value: String,
    pub completed_trade_samples: usize,
    pub average_net_return_percent: f64,
    pub win_rate: f64,
    pub total_net_pnl: Option<f64>,
    pub pnl_quote_currency: Option<String>,
    pub preliminary: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderFunnelSnapshot {
    pub schema_version: u16,
    pub source: &'static str,
    pub capture_status: &'static str,
    pub upstream_completeness: &'static str,
    pub complete_from_ms: u64,
    pub retained_from_ms: u64,
    pub opportunity_identity_complete_from_ms: u64,
    pub opportunity_identity_retained_from_ms: u64,
    pub as_of_ms: u64,
    pub stage_definitions: Vec<AutoTraderFunnelStageDefinition>,
    pub windows: Vec<AutoTraderFunnelWindow>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderFunnelStageDefinition {
    pub stage_family: &'static str,
    pub population: &'static str,
    pub source_stage_pattern: &'static str,
    pub supported: bool,
    pub definition: &'static str,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderFunnelWindow {
    pub window: &'static str,
    pub window_start_ms: u64,
    pub window_end_ms: u64,
    pub capture_status: &'static str,
    pub opportunity_identity_capture_status: &'static str,
    pub stage_counts: Vec<AutoTraderFunnelGroupCount>,
    pub symbol_counts: Vec<AutoTraderFunnelGroupCount>,
    pub strategy_counts: Vec<AutoTraderFunnelGroupCount>,
    pub symbol_strategy_counts: Vec<AutoTraderFunnelGroupCount>,
    pub reason_counts: Vec<AutoTraderFunnelGroupCount>,
    pub truncated: bool,
    pub omitted_groups_by_dimension: BTreeMap<String, u64>,
    pub decision_audit_loss_watermark: DecisionAuditLossWatermarkSummary,
}

/// Queue-loss telemetry is a separate source population from funnel audit events.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionAuditLossWatermarkSummary {
    /// `complete`, `partial`, `stale`, or `unavailable`.
    pub status: &'static str,
    pub source_timestamp_ms: Option<u64>,
    pub sample_age_ms: Option<u64>,
    pub stale_after_ms: u64,
    pub observed_at_ms: Option<u64>,
    pub queue_started_at_ms: Option<u64>,
    /// Bounds carried by the watermark itself; these need not match the funnel window.
    pub source_window_duration_ms: Option<u64>,
    pub source_window_start_ms: Option<u64>,
    pub source_window_coverage_start_ms: Option<u64>,
    pub source_window_end_ms: Option<u64>,
    pub dropped_events: Option<u64>,
    pub coalesced_decisions: Option<u64>,
    pub source_window_complete: Option<bool>,
    pub retained_loss_events: Option<u64>,
    pub retained_loss_history_capacity: Option<u64>,
    pub retained_loss_history_truncated_through_ms: Option<u64>,
    pub source_window_history_truncated_through_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderFunnelGroupCount {
    pub stage_family: String,
    pub symbol: Option<String>,
    pub strategy: Option<String>,
    pub reason_code: Option<String>,
    pub count: u64,
    pub known_distinct_opportunity_count: Option<u64>,
    pub opportunity_identity_status: &'static str,
    pub opportunity_identity_available_event_count: u64,
    pub opportunity_identity_unavailable_event_count: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AutoTraderFunnelDetailQuery {
    pub window: String,
    pub stage_family: Option<String>,
    pub symbol: Option<String>,
    pub symbol_unavailable: Option<bool>,
    pub strategy: Option<String>,
    pub strategy_unavailable: Option<bool>,
    pub reason_code: Option<String>,
    pub before_timestamp_ms: Option<u64>,
    pub before_decision_id: Option<String>,
    pub before_stage: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderFunnelDetailPage {
    pub schema_version: u16,
    pub source: &'static str,
    pub capture_status: String,
    pub upstream_completeness: &'static str,
    pub complete_from_ms: u64,
    pub retained_from_ms: u64,
    pub opportunity_identity_complete_from_ms: u64,
    pub opportunity_identity_retained_from_ms: u64,
    pub opportunity_identity_capture_status: &'static str,
    pub window: String,
    pub window_start_ms: u64,
    pub window_end_ms: u64,
    pub total_count: u64,
    pub detail_available_count: u64,
    pub detail_unavailable_count: u64,
    pub detail_truncated_count: u64,
    pub records: Vec<AutoTraderFunnelDetailRecord>,
    pub returned_count: usize,
    pub next_cursor: Option<AutoTraderFunnelDetailCursor>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderFunnelDetailRecord {
    pub decision_id: String,
    pub source_stage: String,
    pub stage_family: String,
    pub timestamp_ms: u64,
    pub symbol: Option<String>,
    pub strategy: Option<String>,
    pub opportunity_id: Option<String>,
    pub opportunity_identity_version: Option<u16>,
    pub reason_code: String,
    pub detail: serde_json::Value,
    pub detail_truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderFunnelDetailCursor {
    pub timestamp_ms: u64,
    pub decision_id: String,
    pub source_stage: String,
}

#[derive(Default)]
struct DecisionTradeAudit {
    entry_quantity: f64,
    entry_notional: f64,
    position_entry_quantity: Option<f64>,
    trade_closed: bool,
    entry_price: Option<f64>,
    entry_side: Option<String>,
    entry_fees: f64,
    strategy_parameters: Option<serde_json::Value>,
    exploratory: Option<bool>,
    scout: bool,
    direction: Option<String>,
    strength: Option<f64>,
    market_context: Option<String>,
    strategy: Option<String>,
    quote_currency: Option<String>,
    entry_timestamp: Option<u64>,
    signal_components: Option<serde_json::Value>,
    exit_records: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct EvaluationQuery {
    since: Option<u64>,
    limit: Option<usize>,
    cursor: Option<i64>,
    stage: Option<String>,
    decision_ids: Option<String>,
}

#[derive(Clone)]
pub struct SignalStore {
    path: PathBuf,
    audit_path: PathBuf,
    writer: mpsc::Sender<WriteRequest>,
    audit_writer: Arc<mpsc::Sender<WriteRequest>>,
    best_cache: Arc<Mutex<Option<(Instant, Vec<SignalSnapshot>)>>>,
    execution_quality_cache:
        Arc<Mutex<Option<(Option<u64>, Instant, AutoTraderExecutionQualitySummary)>>>,
    decision_quality_cache:
        Arc<Mutex<Option<(Option<u64>, Instant, AutoTraderDecisionQualitySummary)>>>,
    calibration_records_cache: Arc<Mutex<Option<(Instant, Arc<Vec<StoredSignalRecord>>)>>>,
}

struct WriteRequest {
    operation: WriteOperation,
    ack: oneshot::Sender<std::result::Result<(), String>>,
}

#[derive(Clone)]
struct AuditWriteRecord {
    decision_id: String,
    stage: String,
    timestamp: i64,
    symbol: String,
    payload: Vec<u8>,
}

enum WriteOperation {
    Records(Vec<StoredSignalRecord>),
    StructureIdentityCheckpoint(StructureIdentityCheckpoint),
    StructureCheckpoint {
        identity: StructureIdentityCheckpoint,
        candle: Option<StructureClosedCandleCheckpoint>,
        model: Option<StructureModelCheckpoint>,
    },
    ScoutRegistration {
        decision_id: String,
        symbol: String,
        signal_timestamp: u64,
        direction: String,
        entry_price: f64,
        entry_bid: Option<f64>,
        entry_ask: Option<f64>,
        entry_quote_timestamp: Option<u64>,
    },
    ScoutPathSamples(Vec<ScoutPathSample>),
    ScoutPathFailure(Vec<String>),
    ScoutPathComplete(String),
    AuditMaintenance,
    Audit {
        decision_id: String,
        stage: String,
        timestamp: i64,
        symbol: String,
        payload: Vec<u8>,
    },
    AuditBatch(Vec<AuditWriteRecord>),
}

#[derive(Serialize, Deserialize)]
pub enum StoredSignalRecord {
    Snapshot(SignalSnapshot),
    Outcome(SignalOutcome),
    Evaluation(SignalEvaluation),
    BookSnapshot(SignalBookSnapshot),
    ResearchFeatures(SignalResearchFeatures),
    ExternalMarket(ExternalMarketFeatures),
    CounterfactualQuotePath(CounterfactualQuotePath),
}

// A short-lived development build added this trailing component before it was
// removed for bincode compatibility. Accept those rows too so the dashboard
// can read data written during that build.
#[derive(Deserialize, Serialize)]
struct ExtendedSignalComponents {
    trend_1m_percent: Option<f64>,
    momentum_10s_percent: Option<f64>,
    trade_flow_imbalance: Option<f64>,
    book_imbalance: Option<f64>,
    volatility_1m_percent: Option<f64>,
    trend_5m_percent: Option<f64>,
    trend_5m_volatility_units: Option<f64>,
    mispricing_vs_vwap_bps: Option<f64>,
    pressure_without_price_move: Option<f64>,
    aggressor_cost_bps: Option<f64>,
    absorption_imbalance: Option<f64>,
}
#[derive(Deserialize, Serialize)]
struct ExtendedSignalSnapshot {
    symbol: String,
    timestamp: u64,
    direction: String,
    score: f64,
    strength: f64,
    components: ExtendedSignalComponents,
    reasons: Vec<String>,
    stale: bool,
    ranging_probability: Option<f64>,
    range_lower_bound: Option<f64>,
    range_upper_bound: Option<f64>,
}
#[derive(Deserialize, Serialize)]
enum ExtendedSnapshotRecord {
    Snapshot(ExtendedSignalSnapshot),
}
