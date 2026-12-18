#[derive(Clone, Debug)]
struct BookHistorySample {
    timestamp: u64,
    bid: f64,
    ask: f64,
    bid_levels: [(f64, f64); 7],
    ask_levels: [(f64, f64); 7],
}

/// Causal one-minute bar assembled from timestamped live market events.
/// Historical values are never synthesized; gaps and incomplete volume are
/// explicit so consumers can fail closed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignalBar {
    pub start_timestamp_ms: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub base_volume: f64,
    pub quote_volume: f64,
    pub taker_buy_volume: f64,
    pub taker_sell_volume: f64,
    pub trade_volume_observed: bool,
    pub closed: bool,
    pub gap_before_bars: u64,
    pub volume_idempotent: bool,
    /// Exact producer-provided input lineage. `false` means at least one
    /// contributing event lacked provenance or the bounded set overflowed.
    #[serde(default)]
    pub source_lineage_complete: bool,
    #[serde(default)]
    pub source_records: Vec<SourceRecordIdentity>,
    #[serde(skip)]
    open_timestamp_ms: u64,
    #[serde(skip)]
    close_timestamp_ms: u64,
}

/// Namespaced identity of one source record, supplied by its producer. This
/// is deliberately not derivable from candle values or event timestamps.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceRecordIdentity(Arc<SourceRecordIdentityParts>);

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRecordIdentityParts {
    pub producer_namespace: Arc<str>,
    pub source_epoch: Arc<str>,
    pub record_id: Arc<str>,
}

impl SourceRecordIdentity {
    pub fn new(
        producer_namespace: impl Into<Arc<str>>,
        source_epoch: impl Into<Arc<str>>,
        record_id: impl Into<Arc<str>>,
    ) -> Self {
        Self(Arc::new(SourceRecordIdentityParts {
            producer_namespace: producer_namespace.into(),
            source_epoch: source_epoch.into(),
            record_id: record_id.into(),
        }))
    }

    pub fn shares_storage_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn is_valid(&self) -> bool {
        fn component(value: &str) -> bool {
            !value.is_empty()
                && value.len() <= 128
                && value.is_ascii()
                && value.bytes().all(|b| b.is_ascii_graphic())
        }
        component(&self.producer_namespace)
            && component(&self.source_epoch)
            && component(&self.record_id)
    }
}

impl std::ops::Deref for SourceRecordIdentity {
    type Target = SourceRecordIdentityParts;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetupCandidate {
    pub setup_id: String,
    pub version: String,
    pub symbol: String,
    pub interval_seconds: u16,
    pub decision_bar_timestamp_ms: u64,
    pub direction: String,
    pub reference_boundary: f64,
    pub atr14: f64,
    pub penetration_atr: f64,
    pub rejection_wick_fraction: f64,
    pub setup_type: String,
    pub stage: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompressionBreakoutCandidate {
    pub setup_id: String,
    pub version: String,
    pub symbol: String,
    pub interval_seconds: u16,
    pub decision_bar_timestamp_ms: u64,
    pub direction: String,
    pub stage: String,
    pub reference_boundary: f64,
    pub atr14: f64,
    pub compression_atr_ratio: f64,
    pub expansion_atr: f64,
    pub volume_ratio: f64,
    pub signed_flow: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImpulsePullbackCandidate {
    pub setup_id: String,
    pub version: String,
    pub symbol: String,
    pub interval_seconds: u16,
    pub decision_bar_timestamp_ms: u64,
    pub direction: String,
    pub stage: String,
    pub impulse_start_timestamp_ms: u64,
    pub impulse_extreme_timestamp_ms: u64,
    pub base_price: f64,
    pub extreme_price: f64,
    pub atr14: f64,
    pub impulse_atr: f64,
    pub retracement_fraction: f64,
    pub signed_flow: f64,
}

const LIVE_BAR_INTERVALS: [(u16, u64, usize); 6] = [
    (5, 5_000, 720),
    (15, 15_000, 480),
    (60, 60_000, 1_000),
    (300, 300_000, 288),
    (900, 900_000, 96),
    (3_600, 3_600_000, 24),
];
const LIVE_BAR_TRADE_ID_LIMIT: usize = 1_024;
pub(crate) const LIVE_BAR_SOURCE_RECORD_LIMIT: usize = 64;

#[derive(Clone, Default)]
struct BookInputProvenance {
    received: u64,
    accepted: u64,
    older_timestamp_rejected: u64,
    equal_timestamp_rejected: u64,
    invalid_book_rejected: u64,
    last_source_timestamp_ms: Option<u64>,
    last_received_at_ms: Option<u64>,
    last_accepted_source_timestamp_ms: Option<u64>,
    last_accepted_at_ms: Option<u64>,
}

const BOOK_HISTORY_SAMPLE_INTERVAL_MS: u64 = 100;
const BOOK_HISTORY_SAMPLE_LIMIT: usize = 601;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct PendingOutcome {
    symbol: String,
    timestamp: u64,
    base_price: f64,
    direction: String,
    strength: f64,
    horizon_seconds: u64,
    entry_bid: Option<f64>,
    entry_ask: Option<f64>,
    trend_5m_volatility_units: Option<f64>,
    features: Option<[f64; 4]>,
    score: f64,
    ranging_probability: Option<f64>,
    entry_quote_timestamp: Option<u64>,
    taker_fee_rate: f64,
    first_long_positive_net_timestamp: Option<u64>,
    first_short_positive_net_timestamp: Option<u64>,
}

#[derive(Clone, Copy)]
struct AbsorptionTrade {
    timestamp: u64,
    price: f64,
    size: f64,
    is_buy: bool,
    bid: f64,
    ask: f64,
    bid_depth: f64,
    ask_depth: f64,
}

pub struct SignalEngine {
    prices: VecDeque<(u64, f64)>,
    live_bars: HashMap<u16, VecDeque<SignalBar>>,
    current_bar_trade_ids: HashMap<u16, HashSet<String>>,
    snapshot_price_change_square_prefix: Vec<f64>,
    pending: VecDeque<PendingOutcome>,
    pending_scratch: VecDeque<PendingOutcome>,
    trades: VecDeque<(u64, f64, f64, bool, Option<f64>)>,
    snapshot_trade_buy_prefix: Vec<f64>,
    snapshot_trade_sell_prefix: Vec<f64>,
    snapshot_trade_notional_prefix: Vec<f64>,
    snapshot_trade_quantity_prefix: Vec<f64>,
    snapshot_absorption_events: Vec<(u64, f64, bool, f64, Option<u32>)>,
    absorption_trades: VecDeque<AbsorptionTrade>,
    book_imbalance: Option<f64>,
    best_quote: Option<(u64, f64, f64)>,
    book_input_provenance: BookInputProvenance,
    book_bid_levels: Vec<(f64, f64)>,
    book_ask_levels: Vec<(f64, f64)>,
    book_history: VecDeque<BookHistorySample>,
    volatility_1m: Option<f64>,
    last_research_sample_at: Option<u64>,
    last_live_snapshot_at: Option<u64>,
    structure_model: crate::market_structure::MarketStructureModel,
    structure_identity_checkpoint_ready: bool,
    structure_identity_watermark: u64,
    structure_closed_bar_epoch: Option<u64>,
    structure_closed_bar_cursor: Option<u64>,
    structure_last_terminal_sfp: Option<TerminalStructureDisposition>,
    structure_occurrence_identities: BTreeMap<String, StructureOccurrenceIdentity>,
    structure_occurrence_armed: BTreeSet<String>,
    structure_current_bar: Option<StructureTradeBar>,
    structure_checkpoint_candle: Option<crate::market_structure::Candle>,
    structure_checkpoint_source_records: Vec<SourceRecordIdentity>,
    structure_checkpoint_lineage_complete: bool,
    structure_last_trade_at: Option<u64>,
    structure_last_completed_at: Option<u64>,
    structure_last_closed_close: Option<f64>,
    structure_last_volume_complete: Option<bool>,
    structure_suppressed_bucket: Option<u64>,
    structure_clean_bars_since_reset: u8,
    structure_reset_generation: u64,
    structure_trade_ids: HashSet<String>,
    structure_input_availability: Option<crate::market_structure::Availability>,
}

#[derive(Clone, Debug)]
struct StructureTradeBar {
    start_ms: u64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
    signed_volume: f64,
    volume_complete: bool,
    source_records: Vec<SourceRecordIdentity>,
    lineage_complete: bool,
}
