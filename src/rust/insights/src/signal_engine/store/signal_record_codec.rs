pub(crate) fn deserialize_record(kind: i64, payload: &[u8]) -> Result<StoredSignalRecord> {
    if kind == 0 {
        return deserialize_snapshot_record(payload);
    }
    if kind == 4 {
        return deserialize_research_features_record(payload);
    }
    if kind == 5 {
        if let Some(payload) = payload.strip_prefix(b"EMv2") {
            return Ok(StoredSignalRecord::ExternalMarket(serde_json::from_slice(
                payload,
            )?));
        }
        let legacy: LegacyExternalMarketRecord = bincode::deserialize(payload)?;
        let LegacyExternalMarketRecord::ExternalMarket(features) = legacy else {
            anyhow::bail!("legacy external-market payload decoded as a different record kind");
        };
        return Ok(StoredSignalRecord::ExternalMarket(features.into()));
    }
    if kind == 2 && payload.starts_with(b"SEv2") {
        let mut value: serde_json::Value = serde_json::from_slice(&payload[4..])?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("versioned evaluation payload is not an object"))?;
        // These legacy fields remain in the Rust type for old bincode rows,
        // but new payloads deliberately omit the historical market extrema.
        object.insert("path_high".to_owned(), serde_json::json!(0.0));
        object.insert("path_high_timestamp".to_owned(), serde_json::json!(0));
        object.insert("path_low".to_owned(), serde_json::json!(0.0));
        object.insert("path_low_timestamp".to_owned(), serde_json::json!(0));
        let evaluation: SignalEvaluation = serde_json::from_value(value)?;
        return Ok(StoredSignalRecord::Evaluation(evaluation));
    }
    if kind == 6 {
        anyhow::bail!("retired historical quote-path record kind");
    }
    let mut record: StoredSignalRecord = bincode::deserialize(payload)?;
    if kind == 2 {
        strip_legacy_evaluation_extrema(&mut record);
    }
    Ok(record)
}

#[derive(Deserialize)]
struct LegacyExternalMarketFeatures {
    underlying: String,
    timestamp: u64,
    swap_instrument: String,
    funding_rate: Option<f64>,
    next_funding_rate: Option<f64>,
    open_interest_contracts: Option<f64>,
    open_interest_currency: Option<f64>,
    open_interest_change_percent: Option<f64>,
    mark_price: Option<f64>,
    index_price: Option<f64>,
    perp_basis_bps: Option<f64>,
    options_atm_iv: Option<f64>,
    options_25d_skew: Option<f64>,
    options_expiry_timestamp: Option<u64>,
}

impl From<LegacyExternalMarketFeatures> for ExternalMarketFeatures {
    fn from(features: LegacyExternalMarketFeatures) -> Self {
        Self {
            underlying: features.underlying,
            timestamp: features.timestamp,
            source_venue: String::new(),
            swap_instrument: features.swap_instrument,
            funding_rate: features.funding_rate,
            predicted_funding_rate: features.funding_rate,
            funding_rate_unit: None,
            next_funding_rate: features.next_funding_rate,
            settlement_funding_rate: None,
            funding_settlement_state: None,
            funding_source_timestamp_ms: None,
            funding_settlement_timestamp_ms: None,
            open_interest_contracts: features.open_interest_contracts,
            open_interest_currency: features.open_interest_currency,
            open_interest_contract_unit: None,
            open_interest_currency_unit: None,
            open_interest_change_percent: features.open_interest_change_percent,
            open_interest_source_timestamp_ms: None,
            mark_price: features.mark_price,
            mark_price_source_timestamp_ms: None,
            index_price: features.index_price,
            index_price_source_timestamp_ms: None,
            perp_basis_bps: features.perp_basis_bps,
            price_quote_currency: None,
            options_atm_iv: features.options_atm_iv,
            options_25d_skew: features.options_25d_skew,
            options_expiry_timestamp: features.options_expiry_timestamp,
        }
    }
}

/// Only variant ordering and the legacy external-market payload layout matter
/// when reading old kind-5 records. Other variants cannot be selected here.
#[allow(dead_code)]
#[derive(Deserialize)]
enum LegacyExternalMarketRecord {
    Snapshot(()),
    Outcome(()),
    Evaluation(()),
    BookSnapshot(()),
    ResearchFeatures(()),
    ExternalMarket(LegacyExternalMarketFeatures),
    RetiredKindSix,
}

fn strip_legacy_evaluation_extrema(record: &mut StoredSignalRecord) {
    if let StoredSignalRecord::Evaluation(evaluation) = record {
        evaluation.path_high = 0.0;
        evaluation.path_high_timestamp = 0;
        evaluation.path_low = 0.0;
        evaluation.path_low_timestamp = 0;
        if let Some(evidence) = evaluation.scout_path_evidence.as_mut() {
            evidence.compact_learning_evidence = None;
        }
    }
}

fn deserialize_research_features_record(payload: &[u8]) -> Result<StoredSignalRecord> {
    match deserialize_exact::<StoredSignalRecord>(payload) {
        Ok(record @ StoredSignalRecord::ResearchFeatures(_)) => return Ok(record),
        Ok(_) => anyhow::bail!("research feature payload decoded as a different record kind"),
        Err(current_error) => match deserialize_exact::<LegacyResearchFeaturesRecord>(payload) {
            Ok(LegacyResearchFeaturesRecord::ResearchFeatures(features)) => {
                return Ok(StoredSignalRecord::ResearchFeatures(features.into()));
            }
            Ok(_) => {
                anyhow::bail!("legacy research feature payload decoded as a different record kind")
            }
            Err(legacy_error) => anyhow::bail!(
                "unsupported research feature schema (current: {current_error}; legacy: {legacy_error})"
            ),
        },
    }
}

// Research feature rows predate `setup_candidates`. Keep the exact prior
// bincode layout so stored rows remain readable when the optional field is
// omitted from candidate-free captures.
#[derive(Deserialize, Serialize)]
struct LegacySignalResearchFeatures {
    symbol: String,
    timestamp: u64,
    spread_bps: Option<f64>,
    microprice_offset_bps: Option<f64>,
    bid_notional_10bps: Option<f64>,
    ask_notional_10bps: Option<f64>,
    depth_imbalance_10bps: Option<f64>,
    depth_imbalance_change_1s: Option<f64>,
    depth_imbalance_change_5s: Option<f64>,
    trade_flow_5s: Option<f64>,
    trade_flow_15s: Option<f64>,
    trade_flow_60s: Option<f64>,
    trade_flow_acceleration: Option<f64>,
    signed_trade_notional_5s: Option<f64>,
    signed_trade_notional_15s: Option<f64>,
    trade_count_5s: u64,
    trade_count_60s: u64,
    average_trade_notional_5s: Option<f64>,
    price_response_bps_per_1000usd_5s: Option<f64>,
    btc_return_1m_percent: Option<f64>,
    btc_return_5m_percent: Option<f64>,
    eth_return_1m_percent: Option<f64>,
    eth_return_5m_percent: Option<f64>,
}

impl From<LegacySignalResearchFeatures> for SignalResearchFeatures {
    fn from(features: LegacySignalResearchFeatures) -> Self {
        Self {
            symbol: features.symbol,
            timestamp: features.timestamp,
            spread_bps: features.spread_bps,
            microprice_offset_bps: features.microprice_offset_bps,
            bid_notional_10bps: features.bid_notional_10bps,
            ask_notional_10bps: features.ask_notional_10bps,
            depth_imbalance_10bps: features.depth_imbalance_10bps,
            depth_imbalance_change_1s: features.depth_imbalance_change_1s,
            depth_imbalance_change_5s: features.depth_imbalance_change_5s,
            trade_flow_5s: features.trade_flow_5s,
            trade_flow_15s: features.trade_flow_15s,
            trade_flow_60s: features.trade_flow_60s,
            trade_flow_acceleration: features.trade_flow_acceleration,
            signed_trade_notional_5s: features.signed_trade_notional_5s,
            signed_trade_notional_15s: features.signed_trade_notional_15s,
            trade_count_5s: features.trade_count_5s,
            trade_count_60s: features.trade_count_60s,
            average_trade_notional_5s: features.average_trade_notional_5s,
            price_response_bps_per_1000usd_5s: features.price_response_bps_per_1000usd_5s,
            btc_return_1m_percent: features.btc_return_1m_percent,
            btc_return_5m_percent: features.btc_return_5m_percent,
            eth_return_1m_percent: features.eth_return_1m_percent,
            eth_return_5m_percent: features.eth_return_5m_percent,
            setup_candidates: Vec::new(),
        }
    }
}

#[derive(Deserialize, Serialize)]
enum LegacyResearchFeaturesRecord {
    Snapshot,
    Outcome,
    Evaluation,
    BookSnapshot,
    ResearchFeatures(LegacySignalResearchFeatures),
    ExternalMarket,
    RetiredKindSix,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotSchemaAttempt {
    FlatCurrent,
    FlatVarintCurrent,
    FlatExtendedComponents,
    FlatScalarOnly,
    FlatOptionalRanges,
    FlatWithoutUpperRange,
    FlatWithoutNews,
    Current,
    ExtendedComponents,
    ScalarOnly,
    OptionalRanges,
    WithoutUpperRange,
    WithoutNews,
    ShiftedEnum,
    VarintCurrent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotSchemaFailureKind {
    DecodeUnexpectedEof,
    DecodeInvalidTag,
    DecodeInvalidValue,
    DecodeOther,
    WrongRecordKind,
}

impl SnapshotSchemaFailureKind {
    fn from_bincode(error: &bincode::Error) -> Self {
        match error.as_ref() {
            bincode::ErrorKind::Io(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                Self::DecodeUnexpectedEof
            }
            bincode::ErrorKind::InvalidTagEncoding(_) => Self::DecodeInvalidTag,
            bincode::ErrorKind::InvalidUtf8Encoding(_)
            | bincode::ErrorKind::InvalidBoolEncoding(_)
            | bincode::ErrorKind::InvalidCharEncoding => Self::DecodeInvalidValue,
            _ => Self::DecodeOther,
        }
    }
}

#[derive(Debug)]
pub(crate) struct SnapshotSchemaDecodeFailure {
    pub(crate) attempts: Vec<(SnapshotSchemaAttempt, SnapshotSchemaFailureKind)>,
}

impl std::fmt::Display for SnapshotSchemaDecodeFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("unsupported kind 0 snapshot schema")
    }
}

impl std::error::Error for SnapshotSchemaDecodeFailure {}

fn deserialize_snapshot_record(payload: &[u8]) -> Result<StoredSignalRecord> {
    use SnapshotSchemaAttempt as Attempt;
    use SnapshotSchemaFailureKind::WrongRecordKind;

    let mut failures = Vec::with_capacity(15);
    if flat_varint_snapshot_payload_hint(payload) {
        match deserialize_varint_exact::<SignalSnapshot>(payload) {
            Ok(snapshot) => return Ok(StoredSignalRecord::Snapshot(snapshot)),
            Err(error) => failures.push((
                Attempt::FlatVarintCurrent,
                SnapshotSchemaFailureKind::from_bincode(&error),
            )),
        }
    }
    if flat_snapshot_payload_hint(payload) {
        match deserialize_exact::<SignalSnapshot>(payload) {
            Ok(snapshot) => return Ok(StoredSignalRecord::Snapshot(snapshot)),
            Err(error) => failures.push((
                Attempt::FlatCurrent,
                SnapshotSchemaFailureKind::from_bincode(&error),
            )),
        }
        match deserialize_exact::<ExtendedSignalSnapshot>(payload) {
            Ok(snapshot) => {
                return Ok(StoredSignalRecord::Snapshot(snapshot_from_extended(
                    snapshot,
                )));
            }
            Err(error) => failures.push((
                Attempt::FlatExtendedComponents,
                SnapshotSchemaFailureKind::from_bincode(&error),
            )),
        }
        match deserialize_exact::<LegacySignalSnapshotWithoutVectors>(payload) {
            Ok(snapshot) => {
                return Ok(StoredSignalRecord::Snapshot(snapshot_from_scalar_legacy(
                    snapshot,
                )));
            }
            Err(error) => failures.push((
                Attempt::FlatScalarOnly,
                SnapshotSchemaFailureKind::from_bincode(&error),
            )),
        }
        match deserialize_exact::<LegacySignalSnapshotWithOptionalRanges>(payload) {
            Ok(snapshot) => {
                return Ok(StoredSignalRecord::Snapshot(
                    snapshot_from_scalar_legacy_with_optional_ranges(snapshot),
                ));
            }
            Err(error) => failures.push((
                Attempt::FlatOptionalRanges,
                SnapshotSchemaFailureKind::from_bincode(&error),
            )),
        }
        match deserialize_exact::<LegacySnapshotWithoutUpperRange>(payload) {
            Ok(snapshot) => {
                return Ok(StoredSignalRecord::Snapshot(
                    snapshot_from_scalar_legacy_without_upper_range(snapshot),
                ));
            }
            Err(error) => failures.push((
                Attempt::FlatWithoutUpperRange,
                SnapshotSchemaFailureKind::from_bincode(&error),
            )),
        }
        match deserialize_exact::<LegacySignalSnapshotWithoutNews>(payload) {
            Ok(snapshot) => {
                return Ok(StoredSignalRecord::Snapshot(snapshot_from_legacy(snapshot)));
            }
            Err(error) => failures.push((
                Attempt::FlatWithoutNews,
                SnapshotSchemaFailureKind::from_bincode(&error),
            )),
        }
    }
    // Bincode's Options API defaults to varint encoding, while its top-level
    // `serialize` helpers use the legacy fixed-width encoding. Historical
    // snapshots written through Options therefore start with a one-byte enum
    // tag and a one-byte symbol length; decode that exact format separately.
    if payload.len() >= 2 && payload[0] == 0 && (1..=32).contains(&payload[1]) {
        match deserialize_varint_exact::<StoredSignalRecord>(payload) {
            Ok(record @ StoredSignalRecord::Snapshot(_)) => return Ok(record),
            Ok(_) => failures.push((Attempt::VarintCurrent, WrongRecordKind)),
            Err(error) => failures.push((
                Attempt::VarintCurrent,
                SnapshotSchemaFailureKind::from_bincode(&error),
            )),
        }
    }
    match deserialize_exact::<StoredSignalRecord>(payload) {
        Ok(record @ StoredSignalRecord::Snapshot(_)) => return Ok(record),
        Ok(_) => failures.push((Attempt::Current, WrongRecordKind)),
        Err(error) => failures.push((
            Attempt::Current,
            SnapshotSchemaFailureKind::from_bincode(&error),
        )),
    }
    match deserialize_exact::<ExtendedSnapshotRecord>(payload) {
        Ok(ExtendedSnapshotRecord::Snapshot(snapshot)) => {
            return Ok(StoredSignalRecord::Snapshot(snapshot_from_extended(
                snapshot,
            )));
        }
        Err(error) => failures.push((
            Attempt::ExtendedComponents,
            SnapshotSchemaFailureKind::from_bincode(&error),
        )),
    }
    match deserialize_exact::<LegacySnapshotWithoutVectorsRecord>(payload) {
        Ok(LegacySnapshotWithoutVectorsRecord::Snapshot(snapshot)) => {
            return Ok(StoredSignalRecord::Snapshot(snapshot_from_scalar_legacy(
                snapshot,
            )));
        }
        Err(error) => failures.push((
            Attempt::ScalarOnly,
            SnapshotSchemaFailureKind::from_bincode(&error),
        )),
    }
    match deserialize_exact::<LegacySnapshotWithOptionalRangesRecord>(payload) {
        Ok(LegacySnapshotWithOptionalRangesRecord::Snapshot(snapshot)) => {
            return Ok(StoredSignalRecord::Snapshot(
                snapshot_from_scalar_legacy_with_optional_ranges(snapshot),
            ));
        }
        Err(error) => failures.push((
            Attempt::OptionalRanges,
            SnapshotSchemaFailureKind::from_bincode(&error),
        )),
    }
    match deserialize_exact::<LegacySnapshotWithoutUpperRangeRecord>(payload) {
        Ok(LegacySnapshotWithoutUpperRangeRecord::Snapshot(snapshot)) => {
            return Ok(StoredSignalRecord::Snapshot(
                snapshot_from_scalar_legacy_without_upper_range(snapshot),
            ));
        }
        Err(error) => failures.push((
            Attempt::WithoutUpperRange,
            SnapshotSchemaFailureKind::from_bincode(&error),
        )),
    }
    match deserialize_exact::<LegacySnapshotWithoutNewsRecord>(payload) {
        Ok(LegacySnapshotWithoutNewsRecord::Snapshot(snapshot)) => {
            return Ok(StoredSignalRecord::Snapshot(snapshot_from_legacy(snapshot)));
        }
        Err(error) => failures.push((
            Attempt::WithoutNews,
            SnapshotSchemaFailureKind::from_bincode(&error),
        )),
    }
    match deserialize_exact::<LegacyShiftedSnapshotRecord>(payload) {
        Ok(LegacyShiftedSnapshotRecord::Snapshot(snapshot)) => {
            return Ok(StoredSignalRecord::Snapshot(snapshot_from_extended(
                snapshot,
            )));
        }
        Ok(_) => failures.push((Attempt::ShiftedEnum, WrongRecordKind)),
        Err(error) => failures.push((
            Attempt::ShiftedEnum,
            SnapshotSchemaFailureKind::from_bincode(&error),
        )),
    }
    Err(anyhow::Error::new(SnapshotSchemaDecodeFailure {
        attempts: failures,
    }))
}

// Older rows stored the snapshot struct directly before record-kind envelopes
// were introduced. Its first field is a bounded symbol String length, unlike
// the enum discriminant followed by a String length in enveloped rows.
fn flat_snapshot_payload_hint(payload: &[u8]) -> bool {
    let Some(prefix) = payload.get(..std::mem::size_of::<u64>()) else {
        return false;
    };
    let Ok(prefix) = <[u8; 8]>::try_from(prefix) else {
        return false;
    };
    let symbol_bytes = u64::from_le_bytes(prefix);
    (1..=32).contains(&symbol_bytes)
}

fn flat_varint_snapshot_payload_hint(payload: &[u8]) -> bool {
    payload.len() >= 2 && (1..=32).contains(&payload[0]) && payload[1].is_ascii_alphanumeric()
}

fn deserialize_exact<T: serde::de::DeserializeOwned>(
    payload: &[u8],
) -> std::result::Result<T, bincode::Error> {
    use bincode::Options;

    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes()
        .deserialize(payload)
}

fn deserialize_varint_exact<T: serde::de::DeserializeOwned>(
    payload: &[u8],
) -> std::result::Result<T, bincode::Error> {
    use bincode::Options;

    bincode::DefaultOptions::new()
        .with_varint_encoding()
        .reject_trailing_bytes()
        .deserialize(payload)
}

fn snapshot_from_extended(snapshot: ExtendedSignalSnapshot) -> SignalSnapshot {
    SignalSnapshot {
        symbol: snapshot.symbol,
        timestamp: snapshot.timestamp,
        direction: snapshot.direction,
        score: snapshot.score,
        strength: snapshot.strength,
        evidence_coverage: None,
        estimated_accuracy: None,
        components: SignalComponents {
            trend_1m_percent: snapshot.components.trend_1m_percent,
            momentum_10s_percent: snapshot.components.momentum_10s_percent,
            trade_flow_imbalance: snapshot.components.trade_flow_imbalance,
            book_imbalance: snapshot.components.book_imbalance,
            volatility_1m_percent: snapshot.components.volatility_1m_percent,
            trend_5m_percent: snapshot.components.trend_5m_percent,
            trend_5m_volatility_units: snapshot.components.trend_5m_volatility_units,
            mispricing_vs_vwap_bps: snapshot.components.mispricing_vs_vwap_bps,
            pressure_without_price_move: snapshot
                .components
                .pressure_without_price_move
                .or(snapshot.components.absorption_imbalance),
            aggressor_cost_bps: snapshot.components.aggressor_cost_bps,
            ..SignalComponents::default()
        },
        reasons: snapshot.reasons,
        news_attribution: None,
        stale: snapshot.stale,
        ranging_probability: snapshot.ranging_probability,
        range_lower_bound: snapshot.range_lower_bound,
        range_upper_bound: snapshot.range_upper_bound,
        range_location: None,
        candle_reversals: Vec::new(),
        continuations: Vec::new(),
    }
}

fn snapshot_from_legacy(snapshot: LegacySignalSnapshotWithoutNews) -> SignalSnapshot {
    SignalSnapshot {
        symbol: snapshot.symbol,
        timestamp: snapshot.timestamp,
        direction: snapshot.direction,
        score: snapshot.score,
        strength: snapshot.strength,
        components: snapshot.components,
        reasons: snapshot.reasons,
        news_attribution: None,
        stale: snapshot.stale,
        ranging_probability: snapshot.ranging_probability,
        range_lower_bound: snapshot.range_lower_bound,
        range_upper_bound: snapshot.range_upper_bound,
        range_location: None,
        candle_reversals: Vec::new(),
        continuations: Vec::new(),
        evidence_coverage: None,
        estimated_accuracy: None,
    }
}

fn snapshot_from_scalar_legacy(snapshot: LegacySignalSnapshotWithoutVectors) -> SignalSnapshot {
    SignalSnapshot {
        symbol: snapshot.symbol,
        timestamp: snapshot.timestamp,
        direction: snapshot.direction,
        score: snapshot.score,
        strength: snapshot.strength,
        components: components_from_scalar_legacy(snapshot.components),
        reasons: snapshot.reasons,
        news_attribution: snapshot.news_attribution,
        stale: snapshot.stale,
        ranging_probability: Some(snapshot.ranging_probability),
        range_lower_bound: snapshot.range_lower_bound,
        range_upper_bound: snapshot.range_upper_bound,
        range_location: None,
        candle_reversals: Vec::new(),
        continuations: Vec::new(),
        evidence_coverage: None,
        estimated_accuracy: None,
    }
}

fn snapshot_from_scalar_legacy_without_upper_range(
    snapshot: LegacySnapshotWithoutUpperRange,
) -> SignalSnapshot {
    SignalSnapshot {
        symbol: snapshot.symbol,
        timestamp: snapshot.timestamp,
        direction: snapshot.direction,
        score: snapshot.score,
        strength: snapshot.strength,
        components: components_from_scalar_legacy(snapshot.components),
        reasons: snapshot.reasons,
        news_attribution: snapshot.news_attribution,
        stale: snapshot.stale,
        ranging_probability: snapshot.ranging_probability,
        range_lower_bound: snapshot.range_lower_bound,
        range_upper_bound: None,
        range_location: None,
        candle_reversals: Vec::new(),
        continuations: Vec::new(),
        evidence_coverage: None,
        estimated_accuracy: None,
    }
}

fn snapshot_from_scalar_legacy_with_optional_ranges(
    snapshot: LegacySignalSnapshotWithOptionalRanges,
) -> SignalSnapshot {
    SignalSnapshot {
        symbol: snapshot.symbol,
        timestamp: snapshot.timestamp,
        direction: snapshot.direction,
        score: snapshot.score,
        strength: snapshot.strength,
        components: components_from_scalar_legacy(snapshot.components),
        reasons: snapshot.reasons,
        news_attribution: snapshot.news_attribution,
        stale: snapshot.stale,
        ranging_probability: snapshot.ranging_probability,
        range_lower_bound: snapshot.range_lower_bound,
        range_upper_bound: snapshot.range_upper_bound,
        range_location: None,
        candle_reversals: Vec::new(),
        continuations: Vec::new(),
        evidence_coverage: None,
        estimated_accuracy: None,
    }
}

fn components_from_scalar_legacy(
    components: LegacySignalComponentsWithoutVectors,
) -> SignalComponents {
    SignalComponents {
        trend_1m_percent: components.trend_1m_percent,
        momentum_10s_percent: components.momentum_10s_percent,
        trade_flow_imbalance: components.trade_flow_imbalance,
        book_imbalance: components.book_imbalance,
        volatility_1m_percent: components.volatility_1m_percent,
        trend_5m_percent: components.trend_5m_percent,
        trend_5m_volatility_units: components.trend_5m_volatility_units,
        mispricing_vs_vwap_bps: components.mispricing_vs_vwap_bps,
        pressure_without_price_move: components.pressure_without_price_move,
        aggressor_cost_bps: components.aggressor_cost_bps,
        ..SignalComponents::default()
    }
}

#[derive(Deserialize, Serialize)]
enum LegacySnapshotWithoutVectorsRecord {
    Snapshot(LegacySignalSnapshotWithoutVectors),
}

#[derive(Deserialize, Serialize)]
struct LegacySignalSnapshotWithoutVectors {
    symbol: String,
    timestamp: u64,
    direction: String,
    score: f64,
    strength: f64,
    components: LegacySignalComponentsWithoutVectors,
    reasons: Vec<String>,
    news_attribution: Option<NewsAttribution>,
    stale: bool,
    ranging_probability: f64,
    range_lower_bound: Option<f64>,
    range_upper_bound: Option<f64>,
}

#[derive(Deserialize, Serialize)]
enum LegacySnapshotWithOptionalRangesRecord {
    Snapshot(LegacySignalSnapshotWithOptionalRanges),
}

#[derive(Deserialize, Serialize)]
struct LegacySignalSnapshotWithOptionalRanges {
    symbol: String,
    timestamp: u64,
    direction: String,
    score: f64,
    strength: f64,
    components: LegacySignalComponentsWithoutVectors,
    reasons: Vec<String>,
    news_attribution: Option<NewsAttribution>,
    stale: bool,
    ranging_probability: Option<f64>,
    range_lower_bound: Option<f64>,
    range_upper_bound: Option<f64>,
}

#[derive(Deserialize, Serialize)]
enum LegacySnapshotWithoutUpperRangeRecord {
    Snapshot(LegacySnapshotWithoutUpperRange),
}

#[derive(Deserialize, Serialize)]
struct LegacySnapshotWithoutUpperRange {
    symbol: String,
    timestamp: u64,
    direction: String,
    score: f64,
    strength: f64,
    components: LegacySignalComponentsWithoutVectors,
    reasons: Vec<String>,
    news_attribution: Option<NewsAttribution>,
    stale: bool,
    ranging_probability: Option<f64>,
    range_lower_bound: Option<f64>,
}

#[derive(Deserialize, Serialize)]
struct LegacySignalComponentsWithoutVectors {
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
}

#[derive(Deserialize, Serialize)]
enum LegacySnapshotWithoutNewsRecord {
    Snapshot(LegacySignalSnapshotWithoutNews),
}

#[derive(Deserialize, Serialize)]
struct LegacySignalSnapshotWithoutNews {
    symbol: String,
    timestamp: u64,
    direction: String,
    score: f64,
    strength: f64,
    components: SignalComponents,
    reasons: Vec<String>,
    stale: bool,
    ranging_probability: Option<f64>,
    range_lower_bound: Option<f64>,
    range_upper_bound: Option<f64>,
}

#[allow(dead_code)]
#[derive(Deserialize)]
enum LegacyShiftedSnapshotRecord {
    Outcome,
    Evaluation,
    BookSnapshot,
    ResearchFeatures,
    ExternalMarket,
    RetiredKindSix,
    Snapshot(ExtendedSignalSnapshot),
}

fn compress_record(record: &StoredSignalRecord) -> Result<Vec<u8>> {
    compress_record_measured(record).map(|(compressed, _)| compressed)
}

fn compress_record_measured(record: &StoredSignalRecord) -> Result<(Vec<u8>, u64)> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    let serialized_bytes = if let StoredSignalRecord::Evaluation(evaluation) = record {
        let mut value = serde_json::to_value(evaluation)?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("evaluation did not serialize as an object"))?;
        for field in [
            "path_high",
            "path_high_timestamp",
            "path_low",
            "path_low_timestamp",
        ] {
            object.remove(field);
        }
        // Keep the legacy field in the Rust/bincode contract so old persisted
        // records remain decodable, but never write it in the versioned
        // path-free envelope.
        object.remove("scout_path_evidence");
        let payload = serde_json::to_vec(&value)?;
        encoder.write_all(b"SEv2")?;
        encoder.write_all(&payload)?;
        payload.len().saturating_add(4) as u64
    } else if let StoredSignalRecord::ExternalMarket(features) = record {
        let payload = serde_json::to_vec(features)?;
        encoder.write_all(b"EMv2")?;
        encoder.write_all(&payload)?;
        payload.len().saturating_add(4) as u64
    } else {
        let payload = bincode::serialize(record)?;
        let bytes = payload.len() as u64;
        encoder.write_all(&payload)?;
        bytes
    };
    Ok((encoder.finish()?, serialized_bytes))
}

fn record_kind(record: &StoredSignalRecord) -> i64 {
    match record {
        StoredSignalRecord::Snapshot(_) => 0,
        StoredSignalRecord::Outcome(_) => 1,
        StoredSignalRecord::Evaluation(_) => 2,
        StoredSignalRecord::BookSnapshot(_) => 3,
        StoredSignalRecord::ResearchFeatures(_) => 4,
        StoredSignalRecord::ExternalMarket(_) => 5,
    }
}

fn record_timestamp(record: &StoredSignalRecord) -> u64 {
    match record {
        StoredSignalRecord::Snapshot(snapshot) => snapshot.timestamp,
        StoredSignalRecord::Outcome(outcome) => outcome.signal_timestamp,
        StoredSignalRecord::Evaluation(evaluation) => evaluation.signal_timestamp,
        StoredSignalRecord::BookSnapshot(snapshot) => snapshot.timestamp,
        StoredSignalRecord::ResearchFeatures(features) => features.timestamp,
        StoredSignalRecord::ExternalMarket(features) => features.timestamp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize)]
    struct LegacyExternalMarketFeaturesFixture {
        underlying: String,
        timestamp: u64,
        swap_instrument: String,
        funding_rate: Option<f64>,
        next_funding_rate: Option<f64>,
        open_interest_contracts: Option<f64>,
        open_interest_currency: Option<f64>,
        open_interest_change_percent: Option<f64>,
        mark_price: Option<f64>,
        index_price: Option<f64>,
        perp_basis_bps: Option<f64>,
        options_atm_iv: Option<f64>,
        options_25d_skew: Option<f64>,
        options_expiry_timestamp: Option<u64>,
    }

    #[derive(serde::Serialize)]
    enum LegacyExternalMarketRecordFixture {
        Snapshot(()),
        Outcome(()),
        Evaluation(()),
        BookSnapshot(()),
        ResearchFeatures(()),
        ExternalMarket(LegacyExternalMarketFeaturesFixture),
        RetiredKindSix,
    }

    #[test]
    fn external_market_codec_reads_legacy_bincode_and_writes_versioned_provenance() {
        let legacy = LegacyExternalMarketRecordFixture::ExternalMarket(
            LegacyExternalMarketFeaturesFixture {
                underlying: "BTC".to_owned(),
                timestamp: 10,
                swap_instrument: "BTC-USDT-SWAP".to_owned(),
                funding_rate: Some(0.001),
                next_funding_rate: None,
                open_interest_contracts: Some(4.0),
                open_interest_currency: Some(0.2),
                open_interest_change_percent: None,
                mark_price: Some(20.0),
                index_price: Some(19.0),
                perp_basis_bps: None,
                options_atm_iv: None,
                options_25d_skew: None,
                options_expiry_timestamp: None,
            },
        );
        let legacy_payload = bincode::serialize(&legacy).unwrap();
        let StoredSignalRecord::ExternalMarket(decoded_legacy) =
            deserialize_record(5, &legacy_payload).unwrap()
        else {
            panic!("legacy external-market row decoded as another record kind");
        };
        assert_eq!(decoded_legacy.funding_rate, Some(0.001));
        assert_eq!(decoded_legacy.open_interest_contracts, Some(4.0));
        assert!(decoded_legacy.funding_source_timestamp_ms.is_none());

        let current = StoredSignalRecord::ExternalMarket(ExternalMarketFeatures {
            underlying: "BTC".to_owned(),
            timestamp: 20,
            source_venue: "OKX".to_owned(),
            swap_instrument: "BTC-USDT-SWAP".to_owned(),
            funding_rate: Some(0.002),
            predicted_funding_rate: Some(0.002),
            funding_rate_unit: Some("fraction".to_owned()),
            next_funding_rate: None,
            settlement_funding_rate: Some(0.001),
            funding_settlement_state: Some("settled".to_owned()),
            funding_source_timestamp_ms: Some(19),
            funding_settlement_timestamp_ms: Some(30),
            open_interest_contracts: Some(5.0),
            open_interest_currency: Some(0.25),
            open_interest_contract_unit: Some("contract".to_owned()),
            open_interest_currency_unit: Some("BTC".to_owned()),
            open_interest_change_percent: Some(25.0),
            open_interest_source_timestamp_ms: Some(18),
            mark_price: Some(21.0),
            mark_price_source_timestamp_ms: Some(17),
            index_price: Some(20.0),
            index_price_source_timestamp_ms: Some(16),
            perp_basis_bps: Some(500.0),
            price_quote_currency: Some("USDT".to_owned()),
            options_atm_iv: None,
            options_25d_skew: None,
            options_expiry_timestamp: None,
        });
        let (compressed, _) = compress_record_measured(&current).unwrap();
        let mut payload = Vec::new();
        MultiGzDecoder::new(compressed.as_slice())
            .read_to_end(&mut payload)
            .unwrap();
        assert!(payload.starts_with(b"EMv2"));
        let StoredSignalRecord::ExternalMarket(decoded_current) =
            deserialize_record(5, &payload).unwrap()
        else {
            panic!("versioned external-market row decoded as another record kind");
        };
        assert_eq!(decoded_current.predicted_funding_rate, Some(0.002));
        assert_eq!(decoded_current.settlement_funding_rate, Some(0.001));
        assert_eq!(decoded_current.funding_source_timestamp_ms, Some(19));
        assert_eq!(
            decoded_current.open_interest_currency_unit.as_deref(),
            Some("BTC")
        );
    }

    fn research_features(setup_candidates: Vec<ResearchSetupCandidate>) -> SignalResearchFeatures {
        SignalResearchFeatures {
            symbol: "BTC-USDT".into(),
            timestamp: 60_000,
            spread_bps: None,
            microprice_offset_bps: None,
            bid_notional_10bps: None,
            ask_notional_10bps: None,
            depth_imbalance_10bps: None,
            depth_imbalance_change_1s: None,
            depth_imbalance_change_5s: None,
            trade_flow_5s: None,
            trade_flow_15s: None,
            trade_flow_60s: None,
            trade_flow_acceleration: None,
            signed_trade_notional_5s: None,
            signed_trade_notional_15s: None,
            trade_count_5s: 0,
            trade_count_60s: 0,
            average_trade_notional_5s: None,
            price_response_bps_per_1000usd_5s: None,
            btc_return_1m_percent: None,
            btc_return_5m_percent: None,
            eth_return_1m_percent: None,
            eth_return_5m_percent: None,
            setup_candidates,
        }
    }

    fn legacy_research_features() -> LegacySignalResearchFeatures {
        LegacySignalResearchFeatures {
            symbol: "BTC-USDT".into(),
            timestamp: 60_000,
            spread_bps: None,
            microprice_offset_bps: None,
            bid_notional_10bps: None,
            ask_notional_10bps: None,
            depth_imbalance_10bps: None,
            depth_imbalance_change_1s: None,
            depth_imbalance_change_5s: None,
            trade_flow_5s: None,
            trade_flow_15s: None,
            trade_flow_60s: None,
            trade_flow_acceleration: None,
            signed_trade_notional_5s: None,
            signed_trade_notional_15s: None,
            trade_count_5s: 0,
            trade_count_60s: 0,
            average_trade_notional_5s: None,
            price_response_bps_per_1000usd_5s: None,
            btc_return_1m_percent: None,
            btc_return_5m_percent: None,
            eth_return_1m_percent: None,
            eth_return_5m_percent: None,
        }
    }

    #[test]
    fn research_feature_bincode_reads_legacy_and_bounds_candidate_schema_addition() {
        let legacy_payload = bincode::serialize(&LegacyResearchFeaturesRecord::ResearchFeatures(
            legacy_research_features(),
        ))
        .unwrap();
        let StoredSignalRecord::ResearchFeatures(legacy) =
            deserialize_record(4, &legacy_payload).unwrap()
        else {
            panic!("legacy research record retained its kind");
        };
        assert!(legacy.setup_candidates.is_empty());

        let candidate_free_payload = bincode::serialize(&StoredSignalRecord::ResearchFeatures(
            research_features(Vec::new()),
        ))
        .unwrap();
        let StoredSignalRecord::ResearchFeatures(candidate_free) =
            deserialize_record(4, &candidate_free_payload).unwrap()
        else {
            panic!("candidate-free research record retained its kind");
        };
        assert!(candidate_free.setup_candidates.is_empty());

        let candidate = ResearchSetupCandidate {
            setup_id: "sweep-reclaim-1m:v1:BTC-USDT:60000:long".into(),
            setup_type: "sweep_reclaim".into(),
            version: "sweep-reclaim-1m:v1".into(),
            symbol: "BTC-USDT".into(),
            direction: "long".into(),
            interval_seconds: 60,
            decision_bar_timestamp_ms: 60_000,
            stage: "confirmed_reclaim".into(),
            source_record_ids: None,
            source_coverage: "unknown_incomplete".into(),
            details: ResearchSetupDetails::SweepReclaim(SetupCandidate {
                setup_id: "sweep-reclaim-1m:v1:BTC-USDT:60000:long".into(),
                version: "sweep-reclaim-1m:v1".into(),
                symbol: "BTC-USDT".into(),
                interval_seconds: 60,
                decision_bar_timestamp_ms: 60_000,
                direction: "long".into(),
                reference_boundary: 100.0,
                atr14: 1.0,
                penetration_atr: 0.1,
                rejection_wick_fraction: 0.6,
                setup_type: "sweep_reclaim".into(),
                stage: "confirmed_reclaim".into(),
            }),
        };
        let candidate_payload = bincode::serialize(&StoredSignalRecord::ResearchFeatures(
            research_features(vec![candidate.clone()]),
        ))
        .unwrap();
        let StoredSignalRecord::ResearchFeatures(with_candidate) =
            deserialize_record(4, &candidate_payload).unwrap()
        else {
            panic!("candidate research record retained its kind");
        };
        assert_eq!(with_candidate.setup_candidates, [candidate]);
    }

    #[test]
    fn calibration_keeps_raw_strength_separate_from_estimated_accuracy() {
        let mut snapshot = SignalSnapshot {
            symbol: "BTC-USDT".into(),
            timestamp: 10_000,
            direction: "bullish".into(),
            score: 0.75,
            strength: 0.75 * 4.0 / 9.0,
            evidence_coverage: Some(4.0 / 9.0),
            estimated_accuracy: None,
            components: SignalComponents::default(),
            reasons: Vec::new(),
            news_attribution: None,
            stale: false,
            ranging_probability: None,
            range_lower_bound: None,
            range_upper_bound: None,
            range_location: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let records = vec![StoredSignalRecord::Snapshot(snapshot.clone())];

        calibrate_signal_scores(std::slice::from_mut(&mut snapshot), &records);

        assert!((snapshot.strength - 0.75 * 4.0 / 9.0).abs() < 1e-12);
        assert_eq!(snapshot.estimated_accuracy, Some(0.5));
    }

    #[test]
    fn flat_kind_zero_snapshot_schema_remains_readable() {
        let snapshot = SignalSnapshot {
            symbol: "BTC-USDT".into(),
            timestamp: 10_000,
            direction: "bullish".into(),
            score: 0.75,
            strength: 0.5,
            evidence_coverage: None,
            estimated_accuracy: None,
            components: SignalComponents::default(),
            reasons: Vec::new(),
            news_attribution: None,
            stale: false,
            ranging_probability: None,
            range_lower_bound: None,
            range_upper_bound: None,
            range_location: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let payload = bincode::serialize(&snapshot).unwrap();

        let StoredSignalRecord::Snapshot(decoded) = deserialize_record(0, &payload).unwrap() else {
            panic!("flat kind-0 snapshot must remain a snapshot");
        };
        assert_eq!(decoded.symbol, snapshot.symbol);
        assert_eq!(decoded.timestamp, snapshot.timestamp);
        assert_eq!(decoded.score, snapshot.score);
    }

    #[test]
    fn varint_kind_zero_snapshot_envelope_remains_readable() {
        use bincode::Options;

        let snapshot = SignalSnapshot {
            symbol: "BTC-USDT".into(),
            timestamp: 10_000,
            direction: "bullish".into(),
            score: 0.75,
            strength: 0.5,
            evidence_coverage: None,
            estimated_accuracy: None,
            components: SignalComponents::default(),
            reasons: Vec::new(),
            news_attribution: None,
            stale: false,
            ranging_probability: None,
            range_lower_bound: None,
            range_upper_bound: None,
            range_location: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let payload = bincode::DefaultOptions::new()
            .serialize(&StoredSignalRecord::Snapshot(snapshot.clone()))
            .unwrap();
        assert_eq!(&payload[..2], &[0, 8]);

        let StoredSignalRecord::Snapshot(decoded) = deserialize_record(0, &payload).unwrap() else {
            panic!("varint kind-0 envelope must remain a snapshot");
        };
        assert_eq!(decoded.symbol, snapshot.symbol);
        assert_eq!(decoded.timestamp, snapshot.timestamp);
        assert_eq!(decoded.score, snapshot.score);
    }

    #[test]
    fn rejected_kind_zero_schema_exposes_bounded_stable_fallback_categories() {
        use bincode::Options;

        let payload = bincode::DefaultOptions::new()
            .with_fixint_encoding()
            .serialize(&StoredSignalRecord::ResearchFeatures(research_features(
                Vec::new(),
            )))
            .unwrap();

        let error = match deserialize_record(0, &payload) {
            Ok(_) => panic!("wrong record kind should be rejected"),
            Err(error) => error,
        };
        let failure = error
            .downcast_ref::<SnapshotSchemaDecodeFailure>()
            .expect("kind-0 failure should expose structured schema diagnostics");
        assert_eq!(failure.attempts.len(), 7);
        assert_eq!(
            failure.attempts[0],
            (
                SnapshotSchemaAttempt::Current,
                SnapshotSchemaFailureKind::DecodeUnexpectedEof,
            ),
        );
        assert_eq!(
            failure
                .attempts
                .iter()
                .map(|(attempt, _)| *attempt)
                .collect::<Vec<_>>(),
            vec![
                SnapshotSchemaAttempt::Current,
                SnapshotSchemaAttempt::ExtendedComponents,
                SnapshotSchemaAttempt::ScalarOnly,
                SnapshotSchemaAttempt::OptionalRanges,
                SnapshotSchemaAttempt::WithoutUpperRange,
                SnapshotSchemaAttempt::WithoutNews,
                SnapshotSchemaAttempt::ShiftedEnum,
            ],
        );
        assert_eq!(error.to_string(), "unsupported kind 0 snapshot schema");
    }

    #[test]
    fn legacy_bincode_snapshots_default_new_grading_fields() {
        let payload =
            bincode::serialize(&ExtendedSnapshotRecord::Snapshot(ExtendedSignalSnapshot {
                symbol: "BTC-USDT".into(),
                timestamp: 10_000,
                direction: "bullish".into(),
                score: 0.75,
                strength: 0.4,
                components: ExtendedSignalComponents {
                    trend_1m_percent: None,
                    momentum_10s_percent: None,
                    trade_flow_imbalance: None,
                    book_imbalance: None,
                    volatility_1m_percent: None,
                    trend_5m_percent: None,
                    trend_5m_volatility_units: None,
                    mispricing_vs_vwap_bps: None,
                    pressure_without_price_move: None,
                    aggressor_cost_bps: None,
                    absorption_imbalance: None,
                },
                reasons: Vec::new(),
                stale: false,
                ranging_probability: None,
                range_lower_bound: None,
                range_upper_bound: None,
            }))
            .unwrap();

        let StoredSignalRecord::Snapshot(snapshot) = deserialize_record(0, &payload).unwrap()
        else {
            panic!("legacy payload should decode as a signal snapshot");
        };

        assert_eq!(snapshot.strength, 0.4);
        assert_eq!(snapshot.evidence_coverage, None);
        assert_eq!(snapshot.estimated_accuracy, None);
    }

    #[test]
    fn historical_snapshot_without_news_decodes_current_component_vectors() {
        let legacy = LegacySnapshotWithoutNewsRecord::Snapshot(LegacySignalSnapshotWithoutNews {
            symbol: "BTC-USDT".into(),
            timestamp: 10_000,
            direction: "bullish".into(),
            score: 0.75,
            strength: 0.4,
            components: SignalComponents {
                momentum_by_window: (0..6)
                    .map(|window_seconds| WindowedSignalValue {
                        window_seconds,
                        value: Some(0.1),
                        sample_count: 2,
                        span_ms: 1_000,
                    })
                    .collect(),
                ..SignalComponents::default()
            },
            reasons: vec!["historical signal".into()],
            stale: false,
            ranging_probability: Some(0.2),
            range_lower_bound: Some(99.0),
            range_upper_bound: Some(101.0),
        });
        let payload = bincode::serialize(&legacy).unwrap();

        let StoredSignalRecord::Snapshot(snapshot) = deserialize_record(0, &payload).unwrap()
        else {
            panic!("historical payload should decode as a signal snapshot");
        };

        assert_eq!(snapshot.symbol, "BTC-USDT");
        assert_eq!(snapshot.components.momentum_by_window.len(), 6);
        assert_eq!(snapshot.reasons, vec!["historical signal"]);
        assert!(snapshot.news_attribution.is_none());
        assert_eq!(snapshot.evidence_coverage, None);
        assert_eq!(snapshot.estimated_accuracy, None);
    }

    #[test]
    fn historical_scalar_snapshot_decodes_without_windowed_features() {
        let legacy =
            LegacySnapshotWithoutVectorsRecord::Snapshot(LegacySignalSnapshotWithoutVectors {
                symbol: "BTC-USDT".into(),
                timestamp: 10_000,
                direction: "neutral".into(),
                score: 0.4,
                strength: 0.3,
                components: LegacySignalComponentsWithoutVectors {
                    trend_1m_percent: Some(0.1),
                    momentum_10s_percent: Some(0.2),
                    trade_flow_imbalance: None,
                    book_imbalance: Some(-0.2),
                    volatility_1m_percent: Some(0.3),
                    trend_5m_percent: Some(0.4),
                    trend_5m_volatility_units: Some(0.5),
                    mispricing_vs_vwap_bps: Some(0.6),
                    pressure_without_price_move: Some(0.7),
                    aggressor_cost_bps: Some(0.8),
                },
                reasons: vec!["historical reason".into()],
                news_attribution: None,
                stale: true,
                ranging_probability: 0.35,
                range_lower_bound: Some(99.0),
                range_upper_bound: Some(101.0),
            });
        let payload = bincode::serialize(&legacy).unwrap();

        let StoredSignalRecord::Snapshot(snapshot) = deserialize_record(0, &payload).unwrap()
        else {
            panic!("historical payload should decode as a signal snapshot");
        };

        assert_eq!(snapshot.symbol, "BTC-USDT");
        assert_eq!(snapshot.components.pressure_without_price_move, Some(0.7));
        assert!(snapshot.components.momentum_by_window.is_empty());
        assert!(snapshot.news_attribution.is_none());
        assert_eq!(snapshot.ranging_probability, Some(0.35));
        assert_eq!(snapshot.range_lower_bound, Some(99.0));
        assert_eq!(snapshot.range_upper_bound, Some(101.0));
        assert!(snapshot.evidence_coverage.is_none());
        assert!(snapshot.estimated_accuracy.is_none());
    }

    #[test]
    fn historical_snapshot_without_upper_range_defaults_that_field() {
        let legacy =
            LegacySnapshotWithoutUpperRangeRecord::Snapshot(LegacySnapshotWithoutUpperRange {
                symbol: "ETH-USDT".into(),
                timestamp: 20_000,
                direction: "neutral".into(),
                score: 0.2,
                strength: 0.1,
                components: LegacySignalComponentsWithoutVectors {
                    trend_1m_percent: Some(0.1),
                    momentum_10s_percent: None,
                    trade_flow_imbalance: None,
                    book_imbalance: None,
                    volatility_1m_percent: Some(0.2),
                    trend_5m_percent: None,
                    trend_5m_volatility_units: None,
                    mispricing_vs_vwap_bps: None,
                    pressure_without_price_move: None,
                    aggressor_cost_bps: None,
                },
                reasons: Vec::new(),
                news_attribution: None,
                stale: false,
                ranging_probability: None,
                range_lower_bound: None,
            });
        let payload = bincode::serialize(&legacy).unwrap();

        let StoredSignalRecord::Snapshot(snapshot) = deserialize_record(0, &payload).unwrap()
        else {
            panic!("historical payload should decode as a signal snapshot");
        };

        assert_eq!(snapshot.symbol, "ETH-USDT");
        assert_eq!(snapshot.components.trend_1m_percent, Some(0.1));
        assert!(snapshot.components.momentum_by_window.is_empty());
        assert!(snapshot.ranging_probability.is_none());
        assert!(snapshot.range_lower_bound.is_none());
        assert!(snapshot.range_upper_bound.is_none());
    }

    #[test]
    fn historical_optional_range_snapshot_defaults_new_grading_fields() {
        let legacy = LegacySnapshotWithOptionalRangesRecord::Snapshot(
            LegacySignalSnapshotWithOptionalRanges {
                symbol: "ETH-USDT".into(),
                timestamp: 30_000,
                direction: "neutral".into(),
                score: 0.2,
                strength: 0.1,
                components: LegacySignalComponentsWithoutVectors {
                    trend_1m_percent: None,
                    momentum_10s_percent: Some(0.1),
                    trade_flow_imbalance: None,
                    book_imbalance: None,
                    volatility_1m_percent: None,
                    trend_5m_percent: None,
                    trend_5m_volatility_units: None,
                    mispricing_vs_vwap_bps: None,
                    pressure_without_price_move: None,
                    aggressor_cost_bps: None,
                },
                reasons: Vec::new(),
                news_attribution: None,
                stale: false,
                ranging_probability: None,
                range_lower_bound: None,
                range_upper_bound: None,
            },
        );
        let payload = bincode::serialize(&legacy).unwrap();

        let StoredSignalRecord::Snapshot(snapshot) = deserialize_record(0, &payload).unwrap()
        else {
            panic!("historical payload should decode as a signal snapshot");
        };

        assert_eq!(snapshot.symbol, "ETH-USDT");
        assert_eq!(snapshot.components.momentum_10s_percent, Some(0.1));
        assert!(snapshot.ranging_probability.is_none());
        assert!(snapshot.range_lower_bound.is_none());
        assert!(snapshot.range_upper_bound.is_none());
        assert!(snapshot.evidence_coverage.is_none());
        assert!(snapshot.estimated_accuracy.is_none());
    }
}

fn accuracy_bucket(snapshot: &SignalSnapshot) -> u8 {
    let value = if snapshot.direction == "ranging" {
        snapshot.ranging_probability.unwrap_or_default()
    } else {
        snapshot.strength
    };
    (value.clamp(0.0, 0.999) * 10.0) as u8
}

fn calibrate_signal_scores(snapshots: &mut [SignalSnapshot], records: &[StoredSignalRecord]) {
    const PRIOR_SAMPLES: f64 = 10.0;
    const EDGE_PRIOR_SAMPLES: f64 = 20.0;
    const EDGE_SCORE_WEIGHT: f64 = 0.35;
    const EDGE_SCALE_PERCENT: f64 = 0.5;
    let mut history: HashMap<String, Vec<&SignalSnapshot>> = HashMap::new();
    let mut accuracies: HashMap<(String, String, u8), (usize, usize)> = HashMap::new();
    let mut outcomes_by_key: HashMap<(String, String, u8), Vec<(u64, bool)>> = HashMap::new();
    let mut net_edge_history: HashMap<(String, String, u64), Vec<(u64, f64)>> = HashMap::new();
    let mut outcomes = Vec::new();

    for record in records {
        match record {
            StoredSignalRecord::Snapshot(snapshot) => history
                .entry(snapshot.symbol.clone())
                .or_default()
                .push(snapshot),
            StoredSignalRecord::Outcome(outcome) => outcomes.push(outcome),
            StoredSignalRecord::Evaluation(_)
            | StoredSignalRecord::BookSnapshot(_)
            | StoredSignalRecord::ResearchFeatures(_)
            | StoredSignalRecord::ExternalMarket(_) => {}
        }
    }
    for items in history.values_mut() {
        items.sort_by_key(|snapshot| snapshot.timestamp);
    }

    for (symbol, items) in &history {
        for prediction in items.iter().filter(|item| item.direction == "ranging") {
            let (Some(lower), Some(upper)) =
                (prediction.range_lower_bound, prediction.range_upper_bound)
            else {
                continue;
            };
            let target = prediction.timestamp.saturating_add(300_000);
            let index = items.partition_point(|item| item.timestamp < target);
            let Some(observed) = items
                .get(index)
                .filter(|item| item.timestamp <= target.saturating_add(15_000))
            else {
                continue;
            };
            let (Some(future_low), Some(future_high)) =
                (observed.range_lower_bound, observed.range_upper_bound)
            else {
                continue;
            };
            let key = (
                symbol.clone(),
                "ranging".to_owned(),
                accuracy_bucket(prediction),
            );
            let entry = accuracies.entry(key).or_default();
            entry.0 += 1;
            if future_low >= lower && future_high <= upper {
                entry.1 += 1;
            }
        }
    }
    for outcome in outcomes.iter().filter(|outcome| {
        outcome.horizon_seconds == 60
            && outcome.evaluated_timestamp > 0
            && matches!(outcome.direction.as_str(), "bullish" | "bearish")
    }) {
        let bucket = (outcome.strength.clamp(0.0, 0.999) * 10.0) as u8;
        outcomes_by_key
            .entry((outcome.symbol.clone(), outcome.direction.clone(), bucket))
            .or_default()
            .push((outcome.evaluated_timestamp, outcome.direction_match));
    }
    for samples in outcomes_by_key.values_mut() {
        samples.sort_by_key(|(timestamp, _)| *timestamp);
    }

    // Build point-in-time cumulative net returns so each signal only sees
    // outcomes that had completed before it was emitted.
    for outcome in outcomes.iter().filter(|outcome| {
        outcome.evaluated_timestamp > 0
            && matches!(outcome.direction.as_str(), "bullish" | "bearish")
            && outcome.net_return_percent.is_some()
    }) {
        net_edge_history
            .entry((
                outcome.symbol.clone(),
                outcome.direction.clone(),
                outcome.horizon_seconds,
            ))
            .or_default()
            .push((
                outcome.evaluated_timestamp,
                outcome.net_return_percent.unwrap_or_default(),
            ));
    }
    for samples in net_edge_history.values_mut() {
        samples.sort_by_key(|(timestamp, _)| *timestamp);
        let mut cumulative = 0.0;
        for (_, net_return) in samples {
            cumulative += *net_return;
            *net_return = cumulative;
        }
    }

    // Combine adjacent score buckets so each estimate uses more historical examples.
    fn estimate(
        map: &HashMap<(String, String, u8), (usize, usize)>,
        snapshot: &SignalSnapshot,
    ) -> f64 {
        let bucket = accuracy_bucket(snapshot);
        let mut total = (0usize, 0usize);
        for adjacent in bucket.saturating_sub(1)..=bucket.saturating_add(1).min(9) {
            if let Some((samples, hits)) = map.get(&(
                snapshot.symbol.clone(),
                snapshot.direction.clone(),
                adjacent,
            )) {
                total.0 += samples;
                total.1 += hits;
            }
        }
        (total.1 as f64 + PRIOR_SAMPLES * 0.5) / (total.0 as f64 + PRIOR_SAMPLES)
    }

    fn estimate_point_in_time(
        map: &HashMap<(String, String, u8), Vec<(u64, bool)>>,
        snapshot: &SignalSnapshot,
    ) -> f64 {
        let bucket = accuracy_bucket(snapshot);
        let mut total = (0usize, 0usize);
        for adjacent in bucket.saturating_sub(1)..=bucket.saturating_add(1).min(9) {
            if let Some(samples) = map.get(&(
                snapshot.symbol.clone(),
                snapshot.direction.clone(),
                adjacent,
            )) {
                let completed =
                    samples.partition_point(|(timestamp, _)| *timestamp <= snapshot.timestamp);
                total.0 += completed;
                total.1 += samples[..completed]
                    .iter()
                    .filter(|(_, matched)| *matched)
                    .count();
            }
        }
        (total.1 as f64 + PRIOR_SAMPLES * 0.5) / (total.0 as f64 + PRIOR_SAMPLES)
    }

    // The beta prior keeps small samples near 50% until enough resolved forecasts exist.
    for snapshot in snapshots {
        snapshot.estimated_accuracy = Some(if snapshot.direction == "ranging" {
            estimate(&accuracies, snapshot)
        } else {
            estimate_point_in_time(&outcomes_by_key, snapshot)
        });

        let edge_direction = match snapshot.direction.as_str() {
            "bullish" => "bullish",
            "bearish" => "bearish",
            // For neutral forecasts, let prior performance reinforce the side
            // indicated by the raw score so it can help clear the live direction floor.
            "neutral"
                if snapshot.ranging_probability.unwrap_or(0.0) < 0.65 && snapshot.score > 0.0 =>
            {
                "bullish"
            }
            "neutral"
                if snapshot.ranging_probability.unwrap_or(0.0) < 0.65 && snapshot.score < 0.0 =>
            {
                "bearish"
            }
            _ => continue,
        };
        // Prefer 15-minute evidence; fall back to shorter horizons only when
        // the longer horizon has fewer than eight completed costed outcomes.
        let edge = [900, 300, 60].into_iter().find_map(|horizon| {
            let samples = net_edge_history.get(&(
                snapshot.symbol.clone(),
                edge_direction.to_owned(),
                horizon,
            ))?;
            let completed =
                samples.partition_point(|(timestamp, _)| *timestamp <= snapshot.timestamp);
            if completed < 8 {
                return None;
            }
            Some((completed, samples[completed - 1].1 / completed as f64))
        });
        if let Some((sample_count, mean_net_return)) = edge {
            let direction_sign = if edge_direction == "bullish" {
                1.0
            } else {
                -1.0
            };
            let reliability = sample_count as f64 / (sample_count as f64 + EDGE_PRIOR_SAMPLES);
            let edge_signal = (mean_net_return / EDGE_SCALE_PERCENT).tanh();
            let adjusted_score =
                snapshot.score + direction_sign * EDGE_SCORE_WEIGHT * reliability * edge_signal;
            snapshot.score = if direction_sign > 0.0 {
                adjusted_score.clamp(0.0, 1.0)
            } else {
                adjusted_score.clamp(-1.0, 0.0)
            };
            if snapshot.direction == "neutral" && snapshot.score.abs() > 0.2 {
                snapshot.direction = edge_direction.to_owned();
            } else if snapshot.direction == edge_direction && snapshot.score.abs() <= 0.2 {
                snapshot.direction = "neutral".to_owned();
            }
        }
        snapshot.refresh_raw_strength();
    }
}

#[cfg(test)]
mod retired_kind_six_compatibility_tests {
    use super::*;

    #[allow(dead_code)]
    #[derive(Serialize)]
    enum LegacyShiftedSnapshotRecordForTest {
        Outcome,
        Evaluation,
        BookSnapshot,
        ResearchFeatures,
        ExternalMarket,
        RetiredKindSix,
        Snapshot(ExtendedSignalSnapshot),
    }

    #[test]
    fn retired_kind_six_payload_is_rejected_without_deserializing_path_bytes() {
        assert!(deserialize_record(6, b"legacy quote path bytes").is_err());
    }

    #[test]
    fn legacy_kind_zero_snapshot_with_shifted_enum_tag_decodes() {
        let legacy = LegacyShiftedSnapshotRecordForTest::Snapshot(ExtendedSignalSnapshot {
            symbol: "BTC-USDT".into(),
            timestamp: 10_000,
            direction: "bullish".into(),
            score: 0.75,
            strength: 0.4,
            components: ExtendedSignalComponents {
                trend_1m_percent: None,
                momentum_10s_percent: None,
                trade_flow_imbalance: None,
                book_imbalance: None,
                volatility_1m_percent: None,
                trend_5m_percent: None,
                trend_5m_volatility_units: None,
                mispricing_vs_vwap_bps: None,
                pressure_without_price_move: None,
                aggressor_cost_bps: None,
                absorption_imbalance: None,
            },
            reasons: Vec::new(),
            stale: false,
            ranging_probability: None,
            range_lower_bound: None,
            range_upper_bound: None,
        });
        let payload = bincode::serialize(&legacy).unwrap();
        let StoredSignalRecord::Snapshot(snapshot) = deserialize_record(0, &payload).unwrap()
        else {
            panic!("expected signal snapshot");
        };
        assert_eq!(snapshot.symbol, "BTC-USDT");
        assert_eq!(snapshot.evidence_coverage, None);
        assert_eq!(snapshot.estimated_accuracy, None);
    }
}
