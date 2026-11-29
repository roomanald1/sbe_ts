#[derive(Clone, Debug)]
struct BookHistorySample {
    timestamp: u64,
    bid: f64,
    ask: f64,
    bid_levels: [(f64, f64); 7],
    ask_levels: [(f64, f64); 7],
}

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

#[derive(Clone)]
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
    scout_path: ScoutPathAccumulator,
    taker_fee_rate: f64,
    first_long_positive_net_timestamp: Option<u64>,
    first_short_positive_net_timestamp: Option<u64>,
    sample_id: Option<String>,
    strategy: Option<String>,
    scout_parameter_key: Option<String>,
    scout_parameter_value: Option<f64>,
    scout_minimum_hold_days: Option<f64>,
    scout_maximum_hold_days: Option<f64>,
    scout_maximum_duration_ms: Option<u64>,
    scout_observation_only: bool,
    stop_loss_percent: Option<f64>,
    take_profit_percent: Option<f64>,
    trailing_activation_percent: Option<f64>,
    trailing_distance_percent: Option<f64>,
    trailing_peak_return_percent: Option<f64>,
    breakeven_activation_percent: Option<f64>,
    breakeven_armed: bool,
    profit_protection_activation_percent: Option<f64>,
    profit_protection_giveback_percent: Option<f64>,
    profit_protection_minimum_lock_percent: Option<f64>,
    profit_protection_peak_return_percent: Option<f64>,
    strategy_active_seen: bool,
    strategy_exit_requested: bool,
}

#[derive(Clone, Default)]
struct ScoutPathAccumulator {
    sample_count: u64,
    first_source_timestamp: Option<u64>,
    last_source_timestamp: Option<u64>,
    maximum_gap_ms: u64,
    source_timestamps_monotonic: bool,
    maximum_favorable_excursion_percent: Option<f64>,
    maximum_adverse_excursion_percent: Option<f64>,
    /// The path was re-registered after its originating signal predates this
    /// SignalEngine process; observations across that unknown downtime cannot
    /// be treated as continuous evidence.
    interrupted_by_process_restart: bool,
    capture_failed: bool,
    path_epoch: u64,
    last_sequence: u64,
    latest_freshness_ms: Option<u64>,
    truncated: bool,
    retained_samples: VecDeque<ScoutPathSample>,
    latest_sample: Option<ScoutPathSample>,
}
#[derive(Default)]
struct PerformanceTotals {
    sample_count: usize,
    directional_count: usize,
    neutral_count: usize,
    bullish_count: usize,
    bullish_matches: usize,
    bearish_count: usize,
    bearish_matches: usize,
    directional_matches: usize,
    raw_return_total: f64,
    net_count: usize,
    net_return_total: f64,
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
    completed_scout_ids: std::collections::BTreeSet<String>,
    completed_scout_order: VecDeque<String>,
}
