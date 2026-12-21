#[derive(Deserialize)]

struct NewVwapRun {
    symbol: String,
    side: TradeSide,
    quantity: f64,
    duration_minutes: u64,
    #[serde(default = "default_max_participation")]
    max_participation_rate: f64,
    #[serde(default)]
    strategy: ExecutionStrategy,
    #[serde(default = "default_trade_source")]
    source: String,
    #[serde(default)]
    client_order_id: Option<String>,
    #[serde(default)]
    lifecycle: Option<CanonicalLifecycleLink>,
}
fn default_max_participation() -> f64 {
    1.0
}
fn default_trade_source() -> String {
    "manual".to_owned()
}
#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum ExecutionStrategy {
    #[default]
    Vwap,
    Twap,
}
#[derive(Clone, Serialize, Deserialize)]
struct VwapRunStatus {
    id: String,
    symbol: String,
    side: TradeSide,
    quantity: f64,
    executed_quantity: f64,
    strategy: String,
    duration_minutes: u64,
    started_at: u64,
    status: String,
    market_vwap: f64,
    execution_vwap: f64,
    slippage: f64,
    error: Option<String>,
    #[serde(default)]
    lifecycle: Option<CanonicalLifecycleLink>,
}
struct VwapRunEntry {
    status: Arc<Mutex<VwapRunStatus>>,
    cancelled: Arc<AtomicBool>,
}
#[derive(Serialize)]
struct VwapRunsResponse {
    runs: Vec<VwapRunStatus>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TradeSide {
    Buy,
    Sell,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct CanonicalLifecycleLink {
    schema_version: u16,
    opportunity_id: String,
    episode_id: String,
    trade_id: String,
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    profile_hash: Option<String>,
    #[serde(default)]
    profile_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    candidate_configuration_identity: Option<strategy::CandidateConfigurationIdentity>,
    /// Immutable configuration content captured with an opened candidate
    /// position; absent on legacy and non-candidate fills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    candidate_configuration_snapshot: Option<serde_json::Value>,
    execution_mode: String,
    entry_policy: String,
    source: String,
}

/// Exact action/arm attribution carried by settled fills when supplied by the
/// execution caller. This is intentionally optional: old fills remain
/// unattributed and must never be assigned to an action by symbol or order ID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ActionArmLineageV1 {
    schema_version: u16,
    family: String,
    comparison_id: String,
    arm_id: String,
    arm_role: String,
    action_sha256: String,
    profile_id: String,
    profile_version: u64,
    source_profile_hash: String,
    source_event_id: String,
    source_insight_event_id: String,
    opportunity_id: String,
    opportunity_cluster_id: String,
    assignment_id: String,
    symbol: String,
    strategy: String,
    /// Canonical structure registry identity carried from the immutable
    /// Scout assignment. Legacy fill rows deserialize as empty and remain
    /// ineligible for action-scoped policy evidence.
    #[serde(default)]
    catalogue_id: String,
    detector_id: String,
    detector_version: String,
    #[serde(default)]
    variant_id: String,
    parameter_digest: String,
    context_hash: String,
    #[serde(default)]
    direction: Option<String>,
    risk_cap_usd: f64,
    notional_cap_usd: f64,
    source_epoch: String,
    source_cursor: u64,
    assigned_at_utc_ms: u64,
    #[serde(default)]
    expires_at_utc_ms: Option<u64>,
    #[serde(default)]
    synthetic: bool,
}

impl ActionArmLineageV1 {
    /// Legacy, partial, stale, or synthetic attribution is not usable for a
    /// production action portfolio. Caller supplies the event time so replay
    /// and live reads enforce the same age/expiry semantics.
    fn completeness_blockers(&self, at_utc_ms: u64) -> Vec<String> {
        let mut blockers = Vec::new();
        if self.schema_version != 1 {
            blockers.push("unsupported_action_arm_lineage_schema".to_owned());
        }
        for (field, value) in [
            ("family", self.family.as_str()),
            ("comparison_id", self.comparison_id.as_str()),
            ("arm_id", self.arm_id.as_str()),
            ("arm_role", self.arm_role.as_str()),
            ("action_sha256", self.action_sha256.as_str()),
            ("profile_id", self.profile_id.as_str()),
            ("source_profile_hash", self.source_profile_hash.as_str()),
            ("source_event_id", self.source_event_id.as_str()),
            (
                "source_insight_event_id",
                self.source_insight_event_id.as_str(),
            ),
            ("opportunity_id", self.opportunity_id.as_str()),
            (
                "opportunity_cluster_id",
                self.opportunity_cluster_id.as_str(),
            ),
            ("assignment_id", self.assignment_id.as_str()),
            ("symbol", self.symbol.as_str()),
            ("strategy", self.strategy.as_str()),
            ("catalogue_id", self.catalogue_id.as_str()),
            ("detector_id", self.detector_id.as_str()),
            ("detector_version", self.detector_version.as_str()),
            ("variant_id", self.variant_id.as_str()),
            ("parameter_digest", self.parameter_digest.as_str()),
            ("context_hash", self.context_hash.as_str()),
            ("source_epoch", self.source_epoch.as_str()),
        ] {
            if value.trim().is_empty() {
                blockers.push(format!("action_arm_lineage_missing_{field}"));
            }
        }
        if self.profile_version == 0 || self.source_cursor == 0 {
            blockers.push("action_arm_lineage_missing_profile_version_or_source_cursor".to_owned());
        }
        if !self.risk_cap_usd.is_finite()
            || self.risk_cap_usd <= 0.0
            || !self.notional_cap_usd.is_finite()
            || self.notional_cap_usd <= 0.0
        {
            blockers.push("action_arm_lineage_invalid_risk_or_notional_cap".to_owned());
        }
        if self.synthetic {
            blockers.push("synthetic_action_arm_lineage_ineligible".to_owned());
        }
        if self.assigned_at_utc_ms > at_utc_ms
            || self
                .expires_at_utc_ms
                .is_some_and(|expiry| at_utc_ms > expiry)
        {
            blockers.push("stale_or_future_action_arm_lineage".to_owned());
        }
        blockers
    }
}

#[derive(Clone, Debug, Serialize)]
struct PositionTrade {
    id: String,
    /// Versioned identity for this individual execution fill. Missing on
    /// historical rows; never inferred from the legacy row/order IDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fill_id: Option<String>,
    /// Additive match evidence from Paper Exchange; this is not a settled-fill claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_schema_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_source_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_source_cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_request_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_execution_id: Option<String>,
    /// Exact exchange execution time. `timestamp` remains PM ingestion time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_recorded_at_utc_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_source_quantity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_source_price: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_source_complete: Option<bool>,
    /// Independent Paper Exchange fee evidence. PM's fee accounting fields
    /// remain the PM ledger projection and are not overwritten by this source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_fee_amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_fee_currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_fee_schedule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_fee_schedule_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_fee_order_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_fee_schedule_evidence: Option<serde_json::Value>,
    /// Exact-ID settled execution receipt, attached to API response clones only.
    /// The durable ledger retains its match identity and is revalidated against
    /// Paper Exchange whenever an execution response is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paper_exchange_settled_execution_evidence: Option<serde_json::Value>,
    symbol: String,
    side: TradeSide,
    quantity: f64,
    execution_price: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reference_price: Option<f64>,
    timestamp: u64,
    #[serde(default = "default_trade_source")]
    source: String,
    #[serde(default)]
    parent_order_id: Option<String>,
    /// Explicit client identity; legacy rows leave this unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lifecycle: Option<CanonicalLifecycleLink>,
    /// Optional exact action-arm attribution. Missing on legacy and unassigned
    /// fills; never reconstructed from symbol, source or aggregate positions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action_arm_lineage: Option<ActionArmLineageV1>,
    /// Durable exact fill cash legs and the point-in-time FX marks used to
    /// value quote/fee cashflows. Missing on historical and unsupported fills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action_fill_cashflow_evidence: Option<ActionFillCashflowEvidenceV1>,
    #[serde(default)]
    fee: f64,
    /// False when a legacy row omitted fee metadata; fee is then only a
    /// compatibility placeholder, not evidence of a zero-fee fill.
    #[serde(default)]
    fee_known: bool,
    #[serde(default)]
    fee_currency: String,
    #[serde(default)]
    fee_rate: f64,
    #[serde(default)]
    fee_liquidity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resting_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision_timestamp: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision_price: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision_mid_price: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slippage: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slippage_bps: Option<f64>,
}

#[derive(Deserialize)]
struct PositionTradeWire {
    id: String,
    #[serde(default)]
    fill_id: Option<String>,
    #[serde(default)]
    paper_exchange_schema_version: Option<String>,
    #[serde(default)]
    paper_exchange_source_epoch: Option<String>,
    #[serde(default)]
    paper_exchange_source_cursor: Option<u64>,
    #[serde(default)]
    paper_exchange_request_fingerprint: Option<String>,
    #[serde(default)]
    paper_exchange_execution_id: Option<String>,
    #[serde(default)]
    paper_exchange_recorded_at_utc_ms: Option<u64>,
    #[serde(default)]
    paper_exchange_source_quantity: Option<f64>,
    #[serde(default)]
    paper_exchange_source_price: Option<f64>,
    #[serde(default)]
    paper_exchange_source_complete: Option<bool>,
    #[serde(default)]
    paper_exchange_fee_amount: Option<f64>,
    #[serde(default)]
    paper_exchange_fee_currency: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_id: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_version: Option<String>,
    #[serde(default)]
    paper_exchange_fee_order_class: Option<String>,
    #[serde(default)]
    paper_exchange_fee_schedule_evidence: Option<serde_json::Value>,
    #[serde(default)]
    paper_exchange_settled_execution_evidence: Option<serde_json::Value>,
    symbol: String,
    side: TradeSide,
    quantity: f64,
    execution_price: f64,
    #[serde(default)]
    reference_price: Option<f64>,
    timestamp: u64,
    #[serde(default = "default_trade_source")]
    source: String,
    #[serde(default)]
    parent_order_id: Option<String>,
    #[serde(default)]
    client_order_id: Option<String>,
    #[serde(default)]
    lifecycle: Option<CanonicalLifecycleLink>,
    #[serde(default)]
    action_arm_lineage: Option<ActionArmLineageV1>,
    #[serde(default)]
    action_fill_cashflow_evidence: Option<ActionFillCashflowEvidenceV1>,
    fee: Option<f64>,
    fee_known: Option<bool>,
    fee_currency: Option<String>,
    #[serde(default)]
    fee_rate: f64,
    #[serde(default)]
    fee_liquidity: String,
    #[serde(default)]
    resting_order_id: Option<String>,
    #[serde(default)]
    decision_timestamp: Option<u64>,
    #[serde(default)]
    decision_price: Option<f64>,
    #[serde(default)]
    decision_mid_price: Option<f64>,
    #[serde(default)]
    slippage: Option<f64>,
    #[serde(default)]
    slippage_bps: Option<f64>,
}

impl<'de> Deserialize<'de> for PositionTrade {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = PositionTradeWire::deserialize(deserializer)?;
        let fee = wire.fee.unwrap_or_default();
        let fee_currency = wire.fee_currency.unwrap_or_default();
        // Legacy rows are known only when the serialized record contained both
        // the fee amount (including an explicit zero) and its currency. Missing
        // or defaulted placeholders remain unknown; explicit status is retained.
        let fee_metadata_present =
            wire.fee.is_some() && !fee_currency.trim().is_empty() && fee.is_finite();
        let fee_known = wire.fee_known.unwrap_or(fee_metadata_present) && fee_metadata_present;
        Ok(Self {
            id: wire.id,
            fill_id: wire.fill_id,
            paper_exchange_schema_version: wire.paper_exchange_schema_version,
            paper_exchange_source_epoch: wire.paper_exchange_source_epoch,
            paper_exchange_source_cursor: wire.paper_exchange_source_cursor,
            paper_exchange_request_fingerprint: wire.paper_exchange_request_fingerprint,
            paper_exchange_execution_id: wire.paper_exchange_execution_id,
            paper_exchange_recorded_at_utc_ms: wire.paper_exchange_recorded_at_utc_ms,
            paper_exchange_source_quantity: wire.paper_exchange_source_quantity,
            paper_exchange_source_price: wire.paper_exchange_source_price,
            paper_exchange_source_complete: wire.paper_exchange_source_complete,
            paper_exchange_fee_amount: wire.paper_exchange_fee_amount,
            paper_exchange_fee_currency: wire.paper_exchange_fee_currency,
            paper_exchange_fee_schedule_id: wire.paper_exchange_fee_schedule_id,
            paper_exchange_fee_schedule_version: wire.paper_exchange_fee_schedule_version,
            paper_exchange_fee_order_class: wire.paper_exchange_fee_order_class,
            paper_exchange_fee_schedule_evidence: wire.paper_exchange_fee_schedule_evidence,
            paper_exchange_settled_execution_evidence: wire
                .paper_exchange_settled_execution_evidence,
            symbol: wire.symbol,
            side: wire.side,
            quantity: wire.quantity,
            execution_price: wire.execution_price,
            reference_price: wire.reference_price,
            timestamp: wire.timestamp,
            source: wire.source,
            parent_order_id: wire.parent_order_id,
            client_order_id: wire.client_order_id,
            lifecycle: wire.lifecycle,
            action_arm_lineage: wire.action_arm_lineage,
            action_fill_cashflow_evidence: wire.action_fill_cashflow_evidence,
            fee,
            fee_known,
            fee_currency,
            fee_rate: wire.fee_rate,
            fee_liquidity: wire.fee_liquidity,
            resting_order_id: wire.resting_order_id,
            decision_timestamp: wire.decision_timestamp,
            decision_price: wire.decision_price,
            decision_mid_price: wire.decision_mid_price,
            slippage: wire.slippage,
            slippage_bps: wire.slippage_bps,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ActionFxMarkV1 {
    currency: String,
    rate_usd: f64,
    source_system: String,
    source_epoch: String,
    source_cursor: u64,
    source_record_id: String,
    source_timestamp_utc_ms: u64,
    synthetic: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ActionCashLegV1 {
    currency: String,
    amount: f64,
    kind: String,
}

/// Per-fill financial evidence is additive to the account ledger. It records
/// the actual spot cash legs and a source FX snapshot no later than the fill;
/// it never substitutes the account's aggregate cash balance for arm cash.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ActionFillCashflowEvidenceV1 {
    schema_version: u16,
    family: String,
    comparison_id: String,
    arm_id: String,
    arm_role: String,
    action_sha256: String,
    assignment_id: String,
    fill_id: String,
    fill_timestamp_utc_ms: u64,
    paper_exchange_source_epoch: Option<String>,
    paper_exchange_source_cursor: Option<u64>,
    paper_exchange_execution_id: Option<String>,
    symbol: String,
    side: String,
    quantity: f64,
    execution_price: f64,
    base_currency: Option<String>,
    quote_currency: Option<String>,
    cash_legs: Vec<ActionCashLegV1>,
    fx_marks: Vec<ActionFxMarkV1>,
    fee_amount: Option<f64>,
    fee_currency: Option<String>,
    synthetic: bool,
    complete: bool,
    blockers: Vec<String>,
}

impl ActionFillCashflowEvidenceV1 {
    fn from_fill(
        lineage: &ActionArmLineageV1,
        fill_id: &str,
        symbol: &str,
        side: &TradeSide,
        quantity: f64,
        execution_price: f64,
        fill_timestamp_utc_ms: u64,
        paper_exchange_source_epoch: Option<&str>,
        paper_exchange_source_cursor: Option<u64>,
        paper_exchange_execution_id: Option<&str>,
        paper_exchange_source_complete: bool,
        fee: f64,
        fee_known: bool,
        fee_currency: &str,
        rates: Option<&UsdRatesResponse>,
    ) -> Self {
        let mut blockers = lineage.completeness_blockers(fill_timestamp_utc_ms);
        let (base_currency, quote_currency) = symbol
            .split_once('-')
            .filter(|(base, quote)| !base.is_empty() && !quote.is_empty())
            .map(|(base, quote)| (Some(base.to_owned()), Some(quote.to_owned())))
            .unwrap_or((None, None));
        if base_currency.is_none() || quote_currency.is_none() {
            blockers.push("action_fill_cash_symbol_currency_pair_unsupported".to_owned());
        }
        if lineage.symbol != symbol {
            blockers.push("action_fill_cash_action_symbol_mismatch".to_owned());
        }
        if fill_id.trim().is_empty()
            || !quantity.is_finite()
            || quantity <= 0.0
            || !execution_price.is_finite()
            || execution_price <= 0.0
        {
            blockers.push("action_fill_cash_execution_identity_or_amount_invalid".to_owned());
        }
        if !paper_exchange_source_complete
            || paper_exchange_source_epoch.is_none_or(str::is_empty)
            || paper_exchange_source_cursor.is_none_or(|cursor| cursor == 0)
            || paper_exchange_execution_id.is_none_or(str::is_empty)
            || fill_timestamp_utc_ms == 0
        {
            blockers.push(
                "action_fill_cash_paper_execution_lineage_or_timestamp_incomplete".to_owned(),
            );
        }
        if !fee_known || !fee.is_finite() || fee_currency.trim().is_empty() {
            blockers.push("action_fill_cash_fee_or_fee_currency_unknown".to_owned());
        }

        let side_sign = if matches!(side, TradeSide::Buy) {
            1.0
        } else {
            -1.0
        };
        let mut cash_legs = Vec::new();
        if let (Some(base), Some(quote)) = (&base_currency, &quote_currency) {
            cash_legs.push(ActionCashLegV1 {
                currency: base.clone(),
                amount: side_sign * quantity,
                kind: "base_asset".to_owned(),
            });
            cash_legs.push(ActionCashLegV1 {
                currency: quote.clone(),
                amount: -side_sign * quantity * execution_price,
                kind: "quote_consideration".to_owned(),
            });
        }
        if fee_known && fee.is_finite() && !fee_currency.trim().is_empty() {
            cash_legs.push(ActionCashLegV1 {
                currency: fee_currency.to_ascii_uppercase(),
                amount: fee,
                kind: "fee".to_owned(),
            });
        }

        let fx_mark = |currency: &str| -> Option<ActionFxMarkV1> {
            if currency.eq_ignore_ascii_case("USD") {
                return Some(ActionFxMarkV1 {
                    currency: "USD".to_owned(),
                    rate_usd: 1.0,
                    source_system: "fixed-usd-parity".to_owned(),
                    source_epoch: "usd-parity:v1".to_owned(),
                    source_cursor: fill_timestamp_utc_ms,
                    source_record_id: format!("usd-parity:v1:{fill_timestamp_utc_ms}"),
                    source_timestamp_utc_ms: fill_timestamp_utc_ms,
                    synthetic: false,
                });
            }
            let snapshot = rates?;
            let rate = *snapshot.rates.get(currency)?;
            let source_timestamp_utc_ms = snapshot
                .updated_at_by_currency
                .get(currency)
                .copied()
                .unwrap_or(snapshot.updated_at);
            let source_record_id = snapshot.source_record_id_by_currency.get(currency)?.clone();
            if !rate.is_finite()
                || rate <= 0.0
                || source_timestamp_utc_ms == 0
                || source_timestamp_utc_ms > fill_timestamp_utc_ms
                || fill_timestamp_utc_ms.saturating_sub(source_timestamp_utc_ms)
                    > USD_RATE_STREAM_MAX_AGE.as_millis() as u64
                || source_record_id != format!("{currency}-USD:{source_timestamp_utc_ms}")
            {
                return None;
            }
            Some(ActionFxMarkV1 {
                currency: currency.to_ascii_uppercase(),
                rate_usd: rate,
                source_system: snapshot.source_system.clone(),
                source_epoch: "okx-index-tickers:v1".to_owned(),
                source_cursor: source_timestamp_utc_ms,
                source_record_id,
                source_timestamp_utc_ms,
                synthetic: snapshot.synthetic,
            })
        };
        let mut fx_marks = Vec::new();
        for currency in quote_currency
            .as_deref()
            .into_iter()
            .chain((fee_known && !fee_currency.trim().is_empty()).then_some(fee_currency))
            .map(str::to_ascii_uppercase)
        {
            if fx_marks
                .iter()
                .any(|mark: &ActionFxMarkV1| mark.currency == currency)
            {
                continue;
            }
            match fx_mark(&currency) {
                Some(mark) if !mark.synthetic => fx_marks.push(mark),
                Some(_) => blockers.push(format!("action_fill_cash_synthetic_fx_mark:{currency}")),
                None => blockers.push(format!(
                    "action_fill_cash_source_fx_mark_missing:{currency}"
                )),
            }
        }
        blockers.sort();
        blockers.dedup();
        Self {
            schema_version: 1,
            family: lineage.family.clone(),
            comparison_id: lineage.comparison_id.clone(),
            arm_id: lineage.arm_id.clone(),
            arm_role: lineage.arm_role.clone(),
            action_sha256: lineage.action_sha256.clone(),
            assignment_id: lineage.assignment_id.clone(),
            fill_id: fill_id.to_owned(),
            fill_timestamp_utc_ms,
            paper_exchange_source_epoch: paper_exchange_source_epoch.map(str::to_owned),
            paper_exchange_source_cursor,
            paper_exchange_execution_id: paper_exchange_execution_id.map(str::to_owned),
            symbol: symbol.to_owned(),
            side: if side_sign > 0.0 { "buy" } else { "sell" }.to_owned(),
            quantity,
            execution_price,
            base_currency,
            quote_currency,
            cash_legs,
            fx_marks,
            fee_amount: (fee_known && fee.is_finite()).then_some(fee),
            fee_currency: (fee_known && !fee_currency.trim().is_empty())
                .then(|| fee_currency.to_ascii_uppercase()),
            synthetic: lineage.synthetic || rates.is_some_and(|snapshot| snapshot.synthetic),
            complete: blockers.is_empty(),
            blockers,
        }
    }
}

#[cfg(test)]
mod action_arm_lineage_tests {
    use super::*;

    fn lineage() -> serde_json::Value {
        serde_json::json!({
            "schema_version":1,
            "family":"rev_sfp",
            "comparison_id":"comparison-7",
            "arm_id":"candidate-a",
            "arm_role":"candidate",
            "action_sha256":"sha256:action-a",
            "profile_id":"profile-3",
            "profile_version":4,
            "source_profile_hash":"sha256:profile",
            "source_event_id":"strategy-event-9",
            "source_insight_event_id":"insight-event-8",
            "opportunity_id":"opportunity-2",
            "opportunity_cluster_id":"cluster-1",
            "assignment_id":"assignment-3",
            "symbol":"BTC-USDT",
            "strategy":"sfp-reclaim",
            "catalogue_id":"REV-SFP",
            "detector_id":"REV-SFP",
            "detector_version":"2",
            "variant_id":"confirmation-close",
            "parameter_digest":"sha256:params",
            "context_hash":"sha256:context",
            "direction":"long",
            "risk_cap_usd":25.0,
            "notional_cap_usd":500.0,
            "source_epoch":"scout-epoch-1",
            "source_cursor":17,
            "assigned_at_utc_ms":100,
            "expires_at_utc_ms":1000,
            "synthetic":false
        })
    }

    #[test]
    fn exact_action_arm_lineage_survives_fill_persistence_and_legacy_stays_unattributed() {
        let mut value = serde_json::json!({
            "id":"fill-1", "fill_id":"pm-fill:v1:epoch:1", "symbol":"BTC-USDT",
            "side":"buy", "quantity":0.25, "execution_price":100.0, "timestamp":200,
            "fee":0.1, "fee_known":true, "fee_currency":"USDT",
            "paper_exchange_source_epoch":"paper-epoch-1", "paper_exchange_source_cursor":5,
            "paper_exchange_execution_id":"paper-fill-1", "paper_exchange_source_complete":true,
            "action_arm_lineage":lineage()
        });
        let linked: PositionTrade = serde_json::from_value(value.clone()).unwrap();
        let persisted = serde_json::to_value(&linked).unwrap();
        let restored: PositionTrade = serde_json::from_value(persisted.clone()).unwrap();
        assert_eq!(
            restored
                .action_arm_lineage
                .as_ref()
                .map(|identity| identity.action_sha256.as_str()),
            Some("sha256:action-a")
        );
        assert!(restored.fee_known);
        assert_eq!(restored.paper_exchange_source_cursor, Some(5));
        let restored_lineage = restored.action_arm_lineage.as_ref().unwrap();
        assert_eq!(restored_lineage.catalogue_id, "REV-SFP");
        assert_eq!(restored_lineage.variant_id, "confirmation-close");
        assert!(restored_lineage.completeness_blockers(200).is_empty());

        value.as_object_mut().unwrap().remove("action_arm_lineage");
        let legacy: PositionTrade = serde_json::from_value(value).unwrap();
        assert!(legacy.action_arm_lineage.is_none());
        assert!(
            serde_json::to_value(legacy)
                .unwrap()
                .get("action_arm_lineage")
                .is_none()
        );
    }

    #[test]
    fn action_arm_lineage_rejects_missing_identity_stale_assignment_and_synthetic_rows() {
        let mut missing = lineage();
        missing["action_sha256"] = serde_json::json!("");
        let missing: ActionArmLineageV1 = serde_json::from_value(missing).unwrap();
        assert!(
            missing
                .completeness_blockers(200)
                .contains(&"action_arm_lineage_missing_action_sha256".to_owned())
        );

        let mut stale = lineage();
        stale["expires_at_utc_ms"] = serde_json::json!(150);
        let stale: ActionArmLineageV1 = serde_json::from_value(stale).unwrap();
        assert!(
            stale
                .completeness_blockers(200)
                .contains(&"stale_or_future_action_arm_lineage".to_owned())
        );

        let mut synthetic = lineage();
        synthetic["synthetic"] = serde_json::json!(true);
        let synthetic: ActionArmLineageV1 = serde_json::from_value(synthetic).unwrap();
        assert!(
            synthetic
                .completeness_blockers(200)
                .contains(&"synthetic_action_arm_lineage_ineligible".to_owned())
        );
    }

    #[test]
    fn legacy_structure_identity_defaults_empty_and_fails_closed() {
        let mut legacy = lineage();
        legacy.as_object_mut().unwrap().remove("catalogue_id");
        legacy.as_object_mut().unwrap().remove("variant_id");
        let legacy: ActionArmLineageV1 = serde_json::from_value(legacy).unwrap();
        let blockers = legacy.completeness_blockers(200);
        assert!(blockers.contains(&"action_arm_lineage_missing_catalogue_id".to_owned()));
        assert!(blockers.contains(&"action_arm_lineage_missing_variant_id".to_owned()));
    }

    #[test]
    fn action_fill_cashflow_persists_signed_spot_legs_and_rejects_future_or_synthetic_fx() {
        let lineage: ActionArmLineageV1 = serde_json::from_value(lineage()).unwrap();
        let rates = UsdRatesResponse {
            rates: BTreeMap::from([("USD".to_owned(), 1.0), ("USDT".to_owned(), 1.0)]),
            updated_at: 900,
            updated_at_by_currency: BTreeMap::from([
                ("USD".to_owned(), 0),
                ("USDT".to_owned(), 900),
            ]),
            source_record_id_by_currency: BTreeMap::from([(
                "USDT".to_owned(),
                "USDT-USD:900".to_owned(),
            )]),
            source_system: "OKX".to_owned(),
            synthetic: false,
        };
        let evidence = ActionFillCashflowEvidenceV1::from_fill(
            &lineage,
            "pm-fill:v1:epoch:1",
            "BTC-USDT",
            &TradeSide::Buy,
            0.25,
            100.0,
            1_000,
            Some("paper-epoch-1"),
            Some(5),
            Some("paper-fill-1"),
            true,
            -0.1,
            true,
            "USDT",
            Some(&rates),
        );
        assert!(evidence.complete, "{:?}", evidence.blockers);
        assert!(!evidence.synthetic);
        assert_eq!(evidence.cash_legs[0].amount, 0.25);
        assert_eq!(evidence.cash_legs[1].amount, -25.0);
        assert_eq!(evidence.cash_legs[2].amount, -0.1);
        assert_eq!(evidence.fx_marks[0].source_timestamp_utc_ms, 900);
        assert_eq!(evidence.fx_marks[0].source_record_id, "USDT-USD:900");

        let fill = serde_json::json!({
            "id":"fill-1", "fill_id":"pm-fill:v1:epoch:1", "symbol":"BTC-USDT",
            "side":"buy", "quantity":0.25, "execution_price":100.0, "timestamp":1000,
            "paper_exchange_recorded_at_utc_ms":1000,
            "fee":-0.1, "fee_known":true, "fee_currency":"USDT",
            "action_arm_lineage":serde_json::to_value(&lineage).unwrap(),
            "action_fill_cashflow_evidence":serde_json::to_value(&evidence).unwrap()
        });
        let stored: PositionTrade = serde_json::from_value(fill.clone()).unwrap();
        let restored: PositionTrade =
            serde_json::from_value(serde_json::to_value(stored).unwrap()).unwrap();
        assert_eq!(
            restored.action_fill_cashflow_evidence.as_ref(),
            Some(&evidence)
        );

        let mut future_rates = rates.clone();
        future_rates.updated_at = 1_001;
        future_rates
            .updated_at_by_currency
            .insert("USDT".to_owned(), 1_001);
        future_rates
            .source_record_id_by_currency
            .insert("USDT".to_owned(), "USDT-USD:1001".to_owned());
        let future = ActionFillCashflowEvidenceV1::from_fill(
            &lineage,
            "pm-fill:v1:epoch:2",
            "BTC-USDT",
            &TradeSide::Buy,
            0.25,
            100.0,
            1_000,
            Some("paper-epoch-1"),
            Some(6),
            Some("paper-fill-2"),
            true,
            -0.1,
            true,
            "USDT",
            Some(&future_rates),
        );
        assert!(!future.complete);
        assert!(
            future
                .blockers
                .contains(&"action_fill_cash_source_fx_mark_missing:USDT".to_owned())
        );

        let mut synthetic_rates = rates;
        synthetic_rates.synthetic = true;
        let synthetic = ActionFillCashflowEvidenceV1::from_fill(
            &lineage,
            "pm-fill:v1:epoch:3",
            "BTC-USDT",
            &TradeSide::Sell,
            0.25,
            100.0,
            1_000,
            Some("paper-epoch-1"),
            Some(7),
            Some("paper-fill-3"),
            true,
            -0.1,
            true,
            "USDT",
            Some(&synthetic_rates),
        );
        assert!(synthetic.synthetic);
        assert!(!synthetic.complete);
    }
}

#[cfg(test)]
mod position_trade_fee_migration_tests {
    use super::*;

    #[test]
    fn legacy_trade_without_fee_metadata_remains_unknown_on_round_trip() {
        let legacy = serde_json::json!({
            "id": "legacy-1", "symbol": "BTC-USDT", "side": "buy",
            "quantity": 1.0, "execution_price": 100.0, "timestamp": 7
        });
        let trade: PositionTrade = serde_json::from_value(legacy).unwrap();
        assert_eq!(trade.fill_id, None);
        assert_eq!(trade.fee, 0.0); // compatibility placeholder only
        assert!(!trade.fee_known);

        let migrated = serde_json::to_value(trade).unwrap();
        assert_eq!(migrated["fee"], 0.0);
        assert_eq!(migrated["fee_known"], false);
        let reloaded: PositionTrade = serde_json::from_value(migrated).unwrap();
        assert!(!reloaded.fee_known);
    }

    #[test]
    fn known_zero_fee_is_distinct_from_a_legacy_missing_fee() {
        let mut actual_zero: PositionTrade = serde_json::from_value(serde_json::json!({
            "id": "zero-1", "symbol": "BTC-USDT", "side": "buy",
            "quantity": 1.0, "execution_price": 100.0, "timestamp": 8,
            "fee": 0.0, "fee_known": true, "fee_currency": "USDT"
        }))
        .unwrap();
        assert_eq!(actual_zero.fee, 0.0);
        assert!(actual_zero.fee_known);

        let serialized = serde_json::to_value(&actual_zero).unwrap();
        assert_eq!(serialized["fee"], 0.0);
        assert_eq!(serialized["fee_known"], true);
        actual_zero.fee = -0.25;
        assert!(actual_zero.fee_known);
    }

    #[test]
    fn legacy_explicit_zero_with_currency_migrates_as_known_but_partial_metadata_does_not() {
        let explicit_zero = serde_json::json!({
            "id":"legacy-zero", "symbol":"BTC-USDT", "side":"buy",
            "quantity":1.0, "execution_price":100.0, "timestamp":9,
            "fee":0.0, "fee_currency":"USDT"
        });
        let trade: PositionTrade = serde_json::from_value(explicit_zero).unwrap();
        assert_eq!(trade.fee, 0.0);
        assert!(trade.fee_known);

        let missing_amount = serde_json::json!({
            "id":"legacy-partial", "symbol":"BTC-USDT", "side":"buy",
            "quantity":1.0, "execution_price":100.0, "timestamp":10,
            "fee_currency":"USDT"
        });
        let trade: PositionTrade = serde_json::from_value(missing_amount).unwrap();
        assert_eq!(trade.fee, 0.0);
        assert!(!trade.fee_known);

        let explicit_unknown = serde_json::json!({
            "id":"unknown", "symbol":"BTC-USDT", "side":"buy",
            "quantity":1.0, "execution_price":100.0, "timestamp":11,
            "fee":0.0, "fee_currency":"USDT", "fee_known":false
        });
        let trade: PositionTrade = serde_json::from_value(explicit_unknown).unwrap();
        assert!(!trade.fee_known);
    }

    #[test]
    fn canonical_lifecycle_link_round_trips_and_legacy_rows_remain_unlinked() {
        let link = CanonicalLifecycleLink {
            schema_version: 1,
            opportunity_id: "autotrader:v1:opportunity:17".into(),
            episode_id: "autotrader:v1:episode:17".into(),
            trade_id: "autotrader:v1:trade:17".into(),
            profile_id: Some("profile-v1".into()),
            profile_hash: None,
            profile_version: Some(4),
            candidate_configuration_identity: Some(strategy::CandidateConfigurationIdentity {
                candidate_id: "QEPR00270".into(),
                configuration_version: 3,
                content_hash: format!("sha256:{}", "a".repeat(64)),
            }),
            candidate_configuration_snapshot: Some(serde_json::json!({
                "candidate_id":"QEPR00270",
                "configuration_version":3,
                "content_hash":format!("sha256:{}", "a".repeat(64)),
                "risk":{"maximum_stop_risk_usd":50.0},
                "exits":{"ordered_rules":[]}
            })),
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            source: "auto_trader_entry_reservation".into(),
        };
        let mut value = serde_json::json!({
            "id":"fill-1", "symbol":"BTC-USDT", "side":"buy", "quantity":1.0,
            "execution_price":100.0, "timestamp":7, "fee":0.0, "fee_currency":"USDT",
            "fee_known":true, "parent_order_id":"order-1", "lifecycle":link
        });
        let linked: PositionTrade = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(linked.lifecycle, Some(link.clone()));
        assert_eq!(
            linked
                .lifecycle
                .as_ref()
                .unwrap()
                .candidate_configuration_identity,
            link.candidate_configuration_identity
        );
        assert_eq!(
            linked
                .lifecycle
                .as_ref()
                .unwrap()
                .candidate_configuration_snapshot,
            link.candidate_configuration_snapshot
        );
        assert_eq!(linked.fill_id, None);
        let mut legacy_lifecycle = value.clone();
        // Legacy rows predate both identity and immutable configuration snapshots.
        legacy_lifecycle["lifecycle"]
            .as_object_mut()
            .unwrap()
            .remove("candidate_configuration_identity");
        legacy_lifecycle["lifecycle"]
            .as_object_mut()
            .unwrap()
            .remove("candidate_configuration_snapshot");
        let legacy_linked: PositionTrade = serde_json::from_value(legacy_lifecycle).unwrap();
        assert_eq!(
            legacy_linked
                .lifecycle
                .as_ref()
                .unwrap()
                .candidate_configuration_identity,
            None
        );
        assert_eq!(
            legacy_linked
                .lifecycle
                .unwrap()
                .candidate_configuration_snapshot,
            None
        );
        value.as_object_mut().unwrap().remove("lifecycle");
        let legacy: PositionTrade = serde_json::from_value(value).unwrap();
        assert_eq!(legacy.lifecycle, None);
        assert_eq!(legacy.fill_id, None);
    }

    #[test]
    fn canonical_fill_id_is_additive_and_legacy_rows_do_not_gain_one() {
        let legacy: PositionTrade = serde_json::from_value(serde_json::json!({
            "id":"row-1", "symbol":"BTC-USDT", "side":"buy", "quantity":0.5,
            "execution_price":100.0, "timestamp":7
        }))
        .unwrap();
        assert_eq!(legacy.fill_id, None);
        assert!(
            serde_json::to_value(&legacy)
                .unwrap()
                .get("fill_id")
                .is_none()
        );

        let value = serde_json::json!({
            "id":"row-2", "fill_id":"pm-fill:v1:epoch:2", "symbol":"BTC-USDT",
            "side":"buy", "quantity":0.5, "execution_price":100.0, "timestamp":8
        });
        let actual: PositionTrade = serde_json::from_value(value).unwrap();
        assert_eq!(actual.fill_id.as_deref(), Some("pm-fill:v1:epoch:2"));
        assert_eq!(
            serde_json::to_value(actual).unwrap()["fill_id"],
            "pm-fill:v1:epoch:2"
        );
    }

    #[test]
    fn paper_exchange_match_evidence_round_trips_and_legacy_rows_stay_absent() {
        let legacy: PositionTrade = serde_json::from_value(serde_json::json!({
            "id":"legacy", "symbol":"BTC-USDT", "side":"buy", "quantity":0.5,
            "execution_price":100.0, "timestamp":7
        }))
        .unwrap();
        assert_eq!(legacy.paper_exchange_schema_version, None);
        assert_eq!(legacy.paper_exchange_source_complete, None);
        let legacy_json = serde_json::to_value(legacy).unwrap();
        assert!(legacy_json.get("paper_exchange_execution_id").is_none());

        let trade: PositionTrade = serde_json::from_value(serde_json::json!({
            "id":"fill-2", "symbol":"BTC-USDT", "side":"sell", "quantity":0.25,
            "execution_price":110.0, "timestamp":8,
            "paper_exchange_schema_version":"paper_exchange_match:v1",
            "paper_exchange_source_epoch":"epoch-4",
            "paper_exchange_source_cursor":18,
            "paper_exchange_request_fingerprint":"sha256:req-2",
            "paper_exchange_execution_id":"pe-exec-42",
            "paper_exchange_source_quantity":0.5,
            "paper_exchange_source_price":111.0,
            "paper_exchange_source_complete":false
        }))
        .unwrap();
        let serialized = serde_json::to_value(&trade).unwrap();
        assert_eq!(
            serialized["paper_exchange_schema_version"],
            "paper_exchange_match:v1"
        );
        assert_eq!(serialized["paper_exchange_source_epoch"], "epoch-4");
        assert_eq!(serialized["paper_exchange_source_cursor"], 18);
        assert_eq!(
            serialized["paper_exchange_request_fingerprint"],
            "sha256:req-2"
        );
        assert_eq!(serialized["paper_exchange_execution_id"], "pe-exec-42");
        assert_eq!(serialized["paper_exchange_source_quantity"], 0.5);
        assert_eq!(serialized["paper_exchange_source_price"], 111.0);
        assert_eq!(serialized["paper_exchange_source_complete"], false);
    }

    #[test]
    fn client_order_identity_is_explicit_and_legacy_rows_stay_unknown() {
        let legacy_trade: PositionTrade = serde_json::from_value(serde_json::json!({
            "id":"legacy-fill", "symbol":"BTC-USDT", "side":"buy", "quantity":0.5,
            "execution_price":100.0, "timestamp":7, "parent_order_id":"legacy-parent"
        }))
        .unwrap();
        assert_eq!(
            legacy_trade.parent_order_id.as_deref(),
            Some("legacy-parent")
        );
        assert_eq!(legacy_trade.client_order_id, None);
        let legacy_trade_json = serde_json::to_value(&legacy_trade).unwrap();
        assert!(legacy_trade_json.get("client_order_id").is_none());

        let trade: PositionTrade = serde_json::from_value(serde_json::json!({
            "id":"fill", "symbol":"BTC-USDT", "side":"buy", "quantity":0.5,
            "execution_price":100.0, "timestamp":8, "parent_order_id":"legacy-parent",
            "client_order_id":"client-123"
        }))
        .unwrap();
        assert_eq!(trade.parent_order_id.as_deref(), Some("legacy-parent"));
        assert_eq!(trade.client_order_id.as_deref(), Some("client-123"));
        assert_eq!(
            serde_json::to_value(&trade).unwrap()["client_order_id"],
            "client-123"
        );

        let legacy_order: RestingOrder = serde_json::from_value(serde_json::json!({
            "id":"legacy-order", "symbol":"BTC-USDT", "side":"buy", "quantity":1.0,
            "remaining_quantity":1.0, "limit_price":99.0, "timestamp":9,
            "parent_order_id":"legacy-order-parent"
        }))
        .unwrap();
        assert_eq!(legacy_order.client_order_id, None);
        assert!(
            serde_json::to_value(&legacy_order)
                .unwrap()
                .get("client_order_id")
                .is_none()
        );
        let order: RestingOrder = serde_json::from_value(serde_json::json!({
            "id":"order", "symbol":"BTC-USDT", "side":"buy", "quantity":1.0,
            "remaining_quantity":1.0, "limit_price":99.0, "timestamp":10,
            "parent_order_id":"legacy-order-parent", "client_order_id":"client-456"
        }))
        .unwrap();
        assert_eq!(
            order.parent_order_id.as_deref(),
            Some("legacy-order-parent")
        );
        assert_eq!(order.client_order_id.as_deref(), Some("client-456"));
        assert_eq!(
            serde_json::to_value(&order).unwrap()["client_order_id"],
            "client-456"
        );

        let legacy_barrier: BarrierOrder = serde_json::from_value(serde_json::json!({
            "id":"legacy-barrier", "symbol":"BTC-USDT", "side":"sell", "quantity":1.0,
            "remaining_quantity":1.0, "filled_quantity":0.0, "trigger_price":110.0,
            "trigger_direction":"above", "created_at":11, "status":"armed",
            "parent_order_id":"legacy-barrier-parent"
        }))
        .unwrap();
        assert_eq!(legacy_barrier.client_order_id, None);
        assert!(
            serde_json::to_value(&legacy_barrier)
                .unwrap()
                .get("client_order_id")
                .is_none()
        );
        let barrier: BarrierOrder = serde_json::from_value(serde_json::json!({
            "id":"barrier", "symbol":"BTC-USDT", "side":"sell", "quantity":1.0,
            "remaining_quantity":1.0, "filled_quantity":0.0, "trigger_price":110.0,
            "trigger_direction":"above", "created_at":12, "status":"armed",
            "parent_order_id":"legacy-barrier-parent", "client_order_id":"client-789"
        }))
        .unwrap();
        assert_eq!(
            barrier.parent_order_id.as_deref(),
            Some("legacy-barrier-parent")
        );
        assert_eq!(barrier.client_order_id.as_deref(), Some("client-789"));
        assert_eq!(
            serde_json::to_value(&barrier).unwrap()["client_order_id"],
            "client-789"
        );
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct DatedCarryLedgerPosition {
    spot_symbol: String,
    future_symbol: String,
    expiry_ms: u64,
    entry_ms: u64,
    quantity: f64,
    spot_entry_price: f64,
    future_entry_price: f64,
    entry_fees: f64,
    status: String,
    #[serde(default)]
    spot_exit_twap: Option<f64>,
    #[serde(default)]
    settlement_price: Option<f64>,
    #[serde(default)]
    net_pnl_usdt: Option<f64>,
    #[serde(default)]
    settlement_source: Option<String>,
    #[serde(default)]
    spot_mark_bid: Option<f64>,
    #[serde(default)]
    future_mark_ask: Option<f64>,
    #[serde(default)]
    marked_net_pnl_usdt: Option<f64>,
    #[serde(default)]
    closed_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RestingOrder {
    id: String,
    symbol: String,
    side: TradeSide,
    quantity: f64,
    remaining_quantity: f64,
    limit_price: f64,
    timestamp: u64,
    #[serde(default)]
    maker_fee_rate: f64,
    #[serde(default)]
    estimated_fee: f64,
    #[serde(default)]
    expires_at: Option<u64>,
    #[serde(default)]
    time_in_force: String,
    #[serde(default)]
    post_only: bool,
    #[serde(default = "default_trade_source")]
    source: String,
    #[serde(default)]
    parent_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_order_id: Option<String>,
    #[serde(default)]
    lifecycle: Option<CanonicalLifecycleLink>,
    #[serde(default)]
    action_arm_lineage: Option<ActionArmLineageV1>,
    #[serde(default)]
    reduce_only: bool,
    /// Actual Paper Exchange match-response observations. They describe the
    /// source book seen by the matcher, not queue priority or fillability.
    #[serde(default)]
    market_path: Vec<ObservedMarketPathSample>,
    /// `observed_only` means retained match-response samples are available,
    /// not a continuous book history. `source_incomplete` preserves a source
    /// completeness failure, while `truncated` marks local retention loss.
    #[serde(default = "default_market_path_completeness")]
    market_path_completeness: String,
    #[serde(default)]
    market_path_dropped_samples: u64,
}

fn default_market_path_completeness() -> String {
    "unavailable".to_owned()
}

const MAX_MARKET_PATH_SAMPLES_PER_ORDER: usize = 32;
const MAX_MARKET_PATH_SAMPLES_GLOBAL: usize = 4096;
const MAX_TERMINAL_EXECUTION_PATH_ORDERS: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct ObservedMarketPathSample {
    source_system: String,
    source_epoch: Option<String>,
    source_cursor: Option<u64>,
    source_cursor_kind: Option<String>,
    source_capture_complete: Option<bool>,
    request_fingerprint: Option<String>,
    attempt_order_id: String,
    parent_order_id: Option<String>,
    recorded_at_utc_ms: Option<u64>,
    book_updated_at_ms: u64,
    best_bid: Option<f64>,
    best_ask: Option<f64>,
    reference_price: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ExecutionPathTerminalRecord {
    order: RestingOrder,
    terminal_reason: String,
    terminal_at_ms: u64,
}

fn record_execution_path_sample(
    ledger: &mut Ledger,
    order_id: &str,
    sample: ObservedMarketPathSample,
) {
    let Some(order) = ledger.orders.iter_mut().find(|order| order.id == order_id) else {
        return;
    };
    if order.market_path.iter().any(|previous| {
        previous.source_epoch == sample.source_epoch
            && previous.source_cursor == sample.source_cursor
            && previous.book_updated_at_ms == sample.book_updated_at_ms
            && previous.attempt_order_id == sample.attempt_order_id
    }) {
        return;
    }
    order.market_path.push(sample);
    let source_incomplete = order
        .market_path
        .iter()
        .any(|sample| sample.source_capture_complete == Some(false));
    order.market_path_completeness = if source_incomplete {
        "source_incomplete".to_owned()
    } else {
        "observed_only".to_owned()
    };
    if order.market_path.len() > MAX_MARKET_PATH_SAMPLES_PER_ORDER {
        order.market_path.remove(0);
        order.market_path_dropped_samples = order.market_path_dropped_samples.saturating_add(1);
        order.market_path_completeness = "truncated".to_owned();
    }
    trim_global_execution_path_samples(ledger);
}

fn terminalize_resting_order(
    ledger: &mut Ledger,
    order: RestingOrder,
    terminal_reason: &str,
    terminal_at_ms: u64,
) {
    ledger
        .execution_path_history
        .push(ExecutionPathTerminalRecord {
            order,
            terminal_reason: terminal_reason.to_owned(),
            terminal_at_ms,
        });
    while ledger.execution_path_history.len() > MAX_TERMINAL_EXECUTION_PATH_ORDERS {
        ledger.execution_path_history.remove(0);
        ledger.execution_path_history_truncated = true;
    }
    trim_global_execution_path_samples(ledger);
}

fn trim_global_execution_path_samples(ledger: &mut Ledger) {
    let mut total = ledger
        .orders
        .iter()
        .map(|order| order.market_path.len())
        .sum::<usize>()
        + ledger
            .execution_path_history
            .iter()
            .map(|record| record.order.market_path.len())
            .sum::<usize>();
    while total > MAX_MARKET_PATH_SAMPLES_GLOBAL {
        let oldest = ledger
            .orders
            .iter()
            .enumerate()
            .flat_map(|(order_index, order)| {
                order
                    .market_path
                    .iter()
                    .enumerate()
                    .map(move |(sample_index, sample)| {
                        (sample.book_updated_at_ms, false, order_index, sample_index)
                    })
            })
            .chain(ledger.execution_path_history.iter().enumerate().flat_map(
                |(order_index, record)| {
                    record.order.market_path.iter().enumerate().map(
                        move |(sample_index, sample)| {
                            (sample.book_updated_at_ms, true, order_index, sample_index)
                        },
                    )
                },
            ))
            .min();
        let Some((_, terminal, order_index, sample_index)) = oldest else {
            break;
        };
        let order = if terminal {
            &mut ledger.execution_path_history[order_index].order
        } else {
            &mut ledger.orders[order_index]
        };
        order.market_path.remove(sample_index);
        order.market_path_dropped_samples = order.market_path_dropped_samples.saturating_add(1);
        order.market_path_completeness = "truncated".to_owned();
        total -= 1;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum BarrierDirection {
    Above,
    Below,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BarrierOrder {
    id: String,
    symbol: String,
    side: TradeSide,
    quantity: f64,
    remaining_quantity: f64,
    filled_quantity: f64,
    trigger_price: f64,
    trigger_direction: BarrierDirection,
    created_at: u64,
    #[serde(default)]
    triggered_at: Option<u64>,
    #[serde(default)]
    retry_after: Option<u64>,
    status: String,
    #[serde(default)]
    average_execution_price: Option<f64>,
    #[serde(default)]
    fee_paid: f64,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    order_kind: String,
    #[serde(default)]
    execution_type: String,
    #[serde(default)]
    limit_price: Option<f64>,
    #[serde(default)]
    trailing_amount: Option<f64>,
    #[serde(default)]
    trailing_percent: Option<f64>,
    #[serde(default)]
    extreme_price: Option<f64>,
    #[serde(default = "default_trade_source")]
    source: String,
    #[serde(default)]
    parent_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_order_id: Option<String>,
    #[serde(default)]
    lifecycle: Option<CanonicalLifecycleLink>,
    #[serde(default)]
    action_arm_lineage: Option<ActionArmLineageV1>,
    /// Durable request identity for monotonic trigger adjustments. Kept with
    /// the barrier row so retries remain idempotent across service restarts.
    #[serde(default)]
    trigger_adjustments: Vec<TriggerAdjustmentRecord>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct TriggerAdjustmentRecord {
    request_id: String,
    #[serde(default)]
    adjusted_at_ms: u64,
    barrier_id: String,
    symbol: String,
    side: TradeSide,
    quantity: f64,
    parent_order_id: Option<String>,
    lifecycle_trade_id: Option<String>,
    profile_id: String,
    profile_version: u64,
    policy_source: String,
    reason: TriggerAdjustmentReason,
    target_net_return_percent: f64,
    expected_trigger_price: f64,
    new_trigger_price: f64,
    /// Optional source quote binding. All fields absent identifies a legacy row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_source_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_source_cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_source_record_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_source_timestamp_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum TriggerAdjustmentReason {
    TrailingStop,
    BreakevenProtection,
}

const MAX_TRIGGER_ADJUSTMENTS_PER_BARRIER: usize = 64;

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum OrderType {
    Ioc,
    Market,
    Limit,
    Barrier,
    StopMarket,
    StopLimit,
    TrailingStop,
    PostOnlyLimit,
    Fok,
}

/// Typed verified execution context. Production HTTP requests cannot supply
/// this value; the test-support service constructor may attach a fixed fixture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OkxAccountMode {
    Cash,
    Cross,
    Isolated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OkxPositionMode {
    Net,
    LongShort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidatePositionEffect {
    OpenLong,
    OpenShort,
    CloseLong,
    CloseShort,
}

#[derive(Clone, Debug)]
pub struct VerifiedCandidateExecutionContext {
    pub approved_instrument_type: feed_handlers::okx::connectivity::OkxInstrumentType,
    pub filters: feed_handlers::okx::connectivity::OkxInstrumentFilters,
    /// Stable identity of the trusted instrument-filter publisher.
    pub instrument_source_id: String,
    /// Observation time of the instrument filter snapshot, in Unix ms.
    pub instrument_observed_at_ms: u64,
    /// Expiry supplied by the trusted instrument source (not a local guess).
    pub instrument_valid_until_ms: u64,
    /// Stable identity of the authenticated account-capability publisher.
    pub account_source_id: String,
    /// Observation time of the account capability snapshot, in Unix ms.
    pub account_observed_at_ms: u64,
    /// Expiry supplied by the trusted account source (not a local guess).
    pub account_valid_until_ms: u64,
    pub account_mode: Option<OkxAccountMode>,
    pub position_mode: Option<OkxPositionMode>,
    pub position_effect: CandidatePositionEffect,
    pub side: TradeSide,
    pub can_open_long: bool,
    pub can_open_short: bool,
    pub can_close_long: bool,
    pub can_close_short: bool,
}

#[derive(Deserialize)]
struct NewOrder {
    symbol: String,
    side: TradeSide,
    order_type: OrderType,
    quantity: f64,
    limit_price: Option<f64>,
    #[serde(default)]
    measure_execution_quality: bool,
    #[serde(default)]
    trigger_price: Option<f64>,
    #[serde(default)]
    trigger_direction: Option<BarrierDirection>,
    #[serde(default)]
    trailing_amount: Option<f64>,
    #[serde(default)]
    trailing_percent: Option<f64>,
    #[serde(default)]
    expires_at: Option<u64>,
    #[serde(default)]
    time_in_force: Option<String>,
    #[serde(default = "default_trade_source")]
    source: String,
    #[serde(default)]
    client_order_id: Option<String>,
    #[serde(default)]
    lifecycle: Option<CanonicalLifecycleLink>,
    #[serde(default)]
    action_arm_lineage: Option<ActionArmLineageV1>,
    #[serde(default)]
    reduce_only: bool,
}

#[derive(Clone, Debug, Serialize)]
struct Position {
    symbol: String,
    quantity: f64,
    average_entry_price: f64,
    realized_pnl: f64,
    entry_fees: f64,
    fees_paid: f64,
    known_fee_fills: usize,
    unknown_fee_fills: usize,
    estimated_exit_fee_rate: f64,
    last_trade_timestamp: u64,
}
#[derive(Clone, Serialize)]
struct PositionsResponse {
    positions: Vec<Position>,
    trade_count: usize,
}
#[derive(Serialize)]
struct RealizedPnlResponse {
    realized_pnl_by_quote: BTreeMap<String, f64>,
    realized_pnl_usd: Option<f64>,
    realized_pnl_by_parent_order: BTreeMap<String, f64>,
    realized_pnl_by_barrier_created_at: BTreeMap<String, f64>,
    realized_pnl_all_time_by_parent_order: BTreeMap<String, f64>,
    realized_pnl_all_time_by_quote: BTreeMap<String, f64>,
    realized_pnl_all_time_usd: Option<f64>,
}
#[derive(Deserialize)]
struct RealizedPnlQuery {
    source: Option<String>,
    since_ms: Option<u64>,
}
#[derive(Serialize)]
struct TradesResponse {
    trades: Vec<PositionTrade>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_older: Option<bool>,
}
#[derive(Serialize)]
struct OrdersResponse {
    orders: Vec<RestingOrder>,
    barrier_orders: Vec<BarrierOrder>,
}
#[derive(Serialize)]
struct OrderResponse {
    estimated_fee: f64,
    fee_complete: bool,
    unknown_fee_fills: usize,
    filled_quantity: f64,
    remaining_quantity: f64,
    average_execution_price: Option<f64>,
    order: Option<RestingOrder>,
    barrier_order: Option<BarrierOrder>,
    /// Authoritative fill rows from the durable ledger, including versioned
    /// fill ID and fee-currency provenance. Empty for legacy/unattributed calls.
    #[serde(default)]
    fill_evidence: Vec<PositionTrade>,
    #[serde(default)]
    processing_timings_ms: BTreeMap<String, f64>,
}

#[cfg(test)]
mod execution_path_bounds_tests {
    use super::*;

    fn order() -> RestingOrder {
        serde_json::from_value(serde_json::json!({
            "id":"order-1", "symbol":"BTC-USDT", "side":"buy", "quantity":1.0,
            "remaining_quantity":1.0, "limit_price":99.0, "timestamp":10,
            "parent_order_id":"parent-1", "client_order_id":"client-1"
        }))
        .unwrap()
    }

    fn sample(index: u64) -> ObservedMarketPathSample {
        ObservedMarketPathSample {
            source_system: "paper_exchange.match_response".to_owned(),
            source_epoch: Some("epoch-1".to_owned()),
            source_cursor: Some(index),
            source_cursor_kind: Some("global".to_owned()),
            source_capture_complete: Some(true),
            request_fingerprint: Some(format!("request-{index}")),
            attempt_order_id: format!("order-1:resting:{index}"),
            parent_order_id: Some("parent-1".to_owned()),
            recorded_at_utc_ms: Some(1_000 + index),
            book_updated_at_ms: 1_000 + index,
            best_bid: Some(98.0),
            best_ask: Some(100.0),
            reference_price: Some(99.0),
        }
    }

    #[test]
    fn order_path_is_bounded_and_terminal_evidence_keeps_identity_and_completeness() {
        let mut ledger = Ledger::default();
        ledger.orders.push(order());
        for index in 0..=(MAX_MARKET_PATH_SAMPLES_PER_ORDER as u64) {
            record_execution_path_sample(&mut ledger, "order-1", sample(index));
        }
        assert_eq!(
            ledger.orders[0].market_path.len(),
            MAX_MARKET_PATH_SAMPLES_PER_ORDER
        );
        assert_eq!(ledger.orders[0].market_path_dropped_samples, 1);
        assert_eq!(ledger.orders[0].market_path_completeness, "truncated");
        assert_eq!(ledger.orders[0].market_path[0].source_cursor, Some(1));

        let order = ledger.orders.remove(0);
        terminalize_resting_order(&mut ledger, order, "expired", 2_000);
        assert!(ledger.orders.is_empty());
        assert_eq!(ledger.execution_path_history.len(), 1);
        let restored: Ledger =
            serde_json::from_value(serde_json::to_value(&ledger).unwrap()).unwrap();
        let terminal = &restored.execution_path_history[0];
        assert_eq!(terminal.terminal_reason, "expired");
        assert_eq!(terminal.terminal_at_ms, 2_000);
        assert_eq!(terminal.order.parent_order_id.as_deref(), Some("parent-1"));
        assert_eq!(terminal.order.client_order_id.as_deref(), Some("client-1"));
        assert_eq!(terminal.order.market_path_completeness, "truncated");
        assert_eq!(
            terminal.order.market_path[0].source_epoch.as_deref(),
            Some("epoch-1")
        );
        assert_eq!(
            terminal.order.market_path[0].source_cursor_kind.as_deref(),
            Some("global")
        );
    }

    #[test]
    fn legacy_orders_explicitly_report_unavailable_market_path() {
        let legacy = order();
        assert!(legacy.market_path.is_empty());
        assert_eq!(legacy.market_path_completeness, "unavailable");
        assert_eq!(legacy.market_path_dropped_samples, 0);
    }

    #[test]
    fn global_path_sample_cap_truncates_oldest_observations_explicitly() {
        let mut ledger = Ledger::default();
        let orders_needed = MAX_MARKET_PATH_SAMPLES_GLOBAL / MAX_MARKET_PATH_SAMPLES_PER_ORDER + 1;
        for order_index in 0..orders_needed {
            let mut current = order();
            current.id = format!("order-{order_index}");
            for sample_index in 0..MAX_MARKET_PATH_SAMPLES_PER_ORDER {
                current.market_path.push(sample(sample_index as u64));
            }
            current.market_path_completeness = "observed_only".to_owned();
            ledger.orders.push(current);
        }
        trim_global_execution_path_samples(&mut ledger);

        let retained = ledger
            .orders
            .iter()
            .map(|order| order.market_path.len())
            .sum::<usize>();
        assert_eq!(retained, MAX_MARKET_PATH_SAMPLES_GLOBAL);
        assert!(
            ledger
                .orders
                .iter()
                .any(|order| order.market_path_completeness == "truncated")
        );
        assert!(
            ledger
                .orders
                .iter()
                .any(|order| order.market_path_dropped_samples > 0)
        );
    }
}
