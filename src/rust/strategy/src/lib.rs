#![recursion_limit = "256"]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
extern crate self as strategies;
#[cfg(test)]
use std::collections::BTreeMap;
pub mod core;
pub use core::*;
pub mod configured_component_families;
pub mod configured_evaluation;
pub use configured_component_families::evaluate_relative_momentum_component;
pub use configured_evaluation::{
    CandidateEntryEvaluation, CandidateExitDecision, CandidateMarketData,
    CandidatePositionSnapshot, ConfiguredCandle, ConfiguredEvaluationError, MarketSeriesKey,
    evaluate_candidate_entry, evaluate_candidate_exit,
};
/// Shared fail-closed switch for paper-trial Learning isolation. Set
/// `LEARNING_OBSERVATION_ONLY=true` in Learning and AutoTrader to keep
/// analysis running while freezing
/// learned-policy adoption. An unrecognized configured value is treated as
/// enabled so a typo cannot silently re-enable feedback.
pub fn learning_observation_only_enabled() -> bool {
    learning_observation_only_from_env(std::env::var("LEARNING_OBSERVATION_ONLY").ok().as_deref())
}

fn learning_observation_only_from_env(value: Option<&str>) -> bool {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        None => false,
        Some("0" | "false" | "no" | "off") => false,
        Some("1" | "true" | "yes" | "on") => true,
        Some(_) => true,
    }
}

#[cfg(test)]
mod learning_observation_only_tests {
    use super::learning_observation_only_from_env;

    #[test]
    fn observation_only_environment_defaults_off_and_fails_closed() {
        assert!(!learning_observation_only_from_env(None));
        assert!(!learning_observation_only_from_env(Some("false")));
        assert!(!learning_observation_only_from_env(Some("0")));
        assert!(learning_observation_only_from_env(Some("true")));
        assert!(learning_observation_only_from_env(Some("1")));
        assert!(learning_observation_only_from_env(Some(" ")));
        assert!(learning_observation_only_from_env(Some("invalid")));
    }
}
mod benchmarks;
#[cfg(test)]
pub(crate) use benchmarks::benchmark_signal;
pub use benchmarks::benchmark_strategy_evaluation;
pub mod daily;
mod input;
mod parameter_catalog;
pub mod parameter_profiles;
mod parameter_scouting;
pub mod parameter_types;
pub mod scout_work;
pub mod structure_catalogue;
pub use parameter_scouting::{
    ParameterVariantsRequest, StrategyEvidenceCandidate, combination_context, combination_key,
    next_parameter_combination, next_parameter_probe, parse_combination, probe_id,
    single_parameter_variants,
};
mod live_evaluation;
#[cfg(feature = "service")]
mod live_worker;
#[cfg(feature = "service")]
mod scout_worker;
#[cfg(feature = "service")]
pub mod scouts;
#[cfg(feature = "service")]
mod worker_metrics;
pub use input::{
    AbsorptionPressureValue, DailyStrategySignalFeatures, DatedCarryCandidate,
    DatedCarrySettlementSource, DepthSignalValue, LIVE_MARKET_STATE_VERSION,
    LiveMarketStateClassification, Signal, SignalComponents, SignalDirection, StrategyInput,
    StrategyInputLike, StrategyMarketSignal, StrategySignal, StrategySpecificSignal,
    StrategyWalkForwardCoverage, StrategyWalkForwardEstimator, StrategyWalkForwardEvidence,
    StrategyWalkForwardEvidenceScope, StrategyWalkForwardValidationLineage,
    StrategyWalkForwardValidationStatus, StructureContinuationProjection, StructureCupGeometry,
    StructureHarmonicGeometry, StructurePatternGeometry, StructureReversalGeometry,
    StructureReversalProjection, TerminalStructureDisposition, TerminalStructureReason,
    WindowedSignalValue, classify_live_market_state, market_regime, prepare_live_strategy_signal,
    regime_conditioned_parameter_value, strategy_parameter_value,
};
pub use live_evaluation::{
    DatedCarryScanUpdate, DatedCarrySettlementUpdate, GateEvaluationOutcome, GateEvaluationRecord,
    LIVE_EVALUATION_CONTRACT_VERSION, LIVE_STRATEGY_EVENT_ID_VERSION, LearningProfileUpdated,
    LearningProfileVersion, LiveEvaluationError, LiveEvaluationErrorCode, LiveEvaluationInput,
    LiveEvaluationRequest, LiveEvaluationResponse, LivePositionContext, LiveStrategyDecision,
    LiveStrategyDecisionReport, LiveStrategyEpisodeResetGeneration, LiveStrategyEventIdentity,
    LiveStrategyOpenPosition, LiveStrategyProfile, LiveStrategyProfileSet,
    LiveStrategySocketRequest, LiveStrategySocketResponse, LiveStrategyWorkerDiagnostic,
    STRATEGY_INSIGHT_UPDATE_VERSION, StrategyInsightUpdate, StrategyStructureEvidence,
    StrategyStructureObservation, StructureEvidenceStatus, strategy_structure_evidence,
};
#[cfg(feature = "test-support")]
pub use live_worker::serve_live_worker_with_clock_for_test;
#[cfg(feature = "service")]
pub use live_worker::{
    LiveWorkerConfig, apply_live_worker_identity_to_report, record_strategy_evaluation_gate,
    serve_live_worker,
};
pub use parameter_profiles::{
    confident_win_rate_edge, effective_parameter_values, legacy_strategy_parameter_name,
    scout_parameter_specs, signal_strategy_parameters, strategy_parameter_key,
    strategy_profile_value, validate_strategy_parameter_overrides,
};
pub use parameter_types::{
    StrategyParameterProfile, StrategyParameterScoutVariant, StrategyParameterValue,
};
pub use scout_work::{
    MAX_REPLAY_SIGNALS, MAX_SCOUT_CANDIDATE_BATCH_RECONCILIATION_IDS, ScoutCandidateBatch,
    ScoutCandidateBatchDurableResult, ScoutCandidateBatchResult, ScoutCoordinatorRequest,
    ScoutCoordinatorResponse, ScoutCoordinatorRouteCommand, ScoutCoordinatorRouteResult,
    ScoutDataUpdate, ScoutFeedbackAcknowledgement, ScoutStreamEnvelope, ScoutStreamSubscription,
    ScoutWorkAssignment, ScoutWorkDecision, ScoutWorkMode, ScoutWorkResult, ScoutWorkerHttpMethod,
    ScoutWorkerRequest, ScoutWorkerResponse, ScoutWorkerRouteCommand, ScoutWorkerRouteResult,
    StrategyReplayDecisionPoint, StrategyReplayPoint, StrategyReplayRequest,
    StrategyReplayResponse, acknowledge_scout_candidate_batch,
    canonical_scout_candidate_batch_payload_hash,
    canonical_scout_candidate_batch_payload_hash_from_serialized,
    canonical_scout_candidate_batch_payload_hash_hex, hex_scout_candidate_batch_payload_hash,
    reconcile_scout_candidate_batch_receipts, request_learning_route,
    request_scout_candidate_batch, request_scout_feedback, request_scout_service_route,
    request_scout_service_route_with_timeouts, request_scout_strategy_replay,
    request_scout_worker_route, request_scout_worker_route_with_timeouts,
    serialize_scout_candidate_batch_durable,
};
#[cfg(feature = "live_socket_client")]
pub use scout_work::{notify_learning_profile_updated, request_live_strategy_socket};
#[cfg(feature = "service")]
pub use scout_worker::{ScoutWorkerConfig, serve_strategy_worker};
#[cfg(feature = "test-support")]
pub use scout_worker::{
    recover_learning_candidate_batch_for_test, redeliver_learning_candidate_batch_for_test,
    serve_strategy_worker_routes_for_test,
};
#[cfg(feature = "service")]
pub use scouts::router;
#[cfg(feature = "test-support")]
pub use scouts::serve_scout_service_routes_for_test;
pub fn is_autotrader_symbol_allowed(symbol: &str) -> bool {
    autotrader_allowed_symbols().contains(&symbol)
}
/// Resolve a configured/research symbol spelling to the canonical runtime
/// symbol without changing the caller's configuration identity. QEPR source
/// artifacts use exchange spellings (for example `BTCUSDT`), while runtime
/// strategy configuration uses `BTC-USDT`.
pub fn canonical_autotrader_symbol(symbol: &str) -> Option<&'static str> {
    autotrader_allowed_symbols()
        .iter()
        .copied()
        .find(|canonical| {
            *canonical == symbol || canonical.replace('-', "").as_str() == symbol
        })
}

/// Resolve an exact frozen QEPR candle-universe symbol without expanding the
/// generic AutoTrader/Scout execution allowlist. This is only a market-data
/// identity mapping; paper admission still requires the independent QEPR
/// authorization and strict selector.
pub const QEPR_CANDIDATE_CANDLE_SYMBOLS: &[&str] = &[
    "BTC-USDT",
    "ETH-USDT",
    "BNB-USDT",
    "XRP-USDT",
    "ADA-USDT",
    "SOL-USDT",
    "DOGE-USDT",
    "LTC-USDT",
    "TRX-USDT",
    "LINK-USDT",
    "BCH-USDT",
    "XLM-USDT",
    "ETC-USDT",
    "FIL-USDT",
    "AVAX-USDT",
    "DOT-USDT",
];

pub fn canonical_qepr_candle_symbol(symbol: &str) -> Option<&'static str> {
    QEPR_CANDIDATE_CANDLE_SYMBOLS
        .iter()
        .copied()
        .find(|canonical| *canonical == symbol || canonical.replace('-', "").as_str() == symbol)
}
/// Canonical symbol universe accepted by AutoTrader, Learning, and Scout workers.
pub const AUTOTRADER_ALLOWED_SYMBOLS: &[&str] = &[
    "BTC-USDT",
    "ETH-USDT",
    "SOL-USDT",
    "BNB-USDT",
    "XRP-USDT",
    "ADA-USDT",
    "DOGE-USDT",
    "TRX-USDT",
    "LINK-USDT",
    "LTC-USDT",
    "AVAX-USDT",
];

pub fn autotrader_allowed_symbols() -> &'static [&'static str] {
    AUTOTRADER_ALLOWED_SYMBOLS
}

#[cfg(test)]
mod autotrader_symbol_allowlist_tests {
    #[test]
    fn shared_allowlist_is_the_scout_symbol_source() {
        for symbol in crate::autotrader_allowed_symbols() {
            assert!(crate::is_autotrader_symbol_allowed(symbol));
            assert_eq!(crate::canonical_autotrader_symbol(symbol), Some(*symbol));
            assert_eq!(
                crate::canonical_autotrader_symbol(&symbol.replace('-', "")),
                Some(*symbol)
            );
        }
        assert!(!crate::is_autotrader_symbol_allowed("XMSTR-USDT"));
        assert_eq!(crate::canonical_autotrader_symbol("XMSTRUSDT"), None);
        assert!(!crate::is_autotrader_symbol_allowed("BTC-USDC"));
    }

    #[test]
    fn qepr_candle_universe_does_not_expand_legacy_execution_allowlist() {
        for symbol in crate::QEPR_CANDIDATE_CANDLE_SYMBOLS {
            assert_eq!(crate::canonical_qepr_candle_symbol(symbol), Some(*symbol));
            assert_eq!(
                crate::canonical_qepr_candle_symbol(&symbol.replace('-', "")),
                Some(*symbol)
            );
        }
        for symbol in ["BCH-USDT", "XLM-USDT", "ETC-USDT", "FIL-USDT", "DOT-USDT"] {
            assert_eq!(crate::canonical_autotrader_symbol(symbol), None);
            assert_eq!(crate::canonical_qepr_candle_symbol(symbol), Some(symbol));
        }
        assert_eq!(crate::canonical_qepr_candle_symbol("BTC-USDC"), None);
        assert_eq!(crate::autotrader_allowed_symbols().len(), 11);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StrategyParameterSpec {
    pub key: StrategyParameterKey,
    pub label: &'static str,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub unit: &'static str,
    pub learning_direction: f64,
}
pub const fn param(
    key: StrategyParameterKey,
    label: &'static str,
    default: f64,
    min: f64,
    max: f64,
    step: f64,
    unit: &'static str,
    learning_direction: f64,
) -> StrategyParameterSpec {
    StrategyParameterSpec {
        key,
        label,
        default,
        min,
        max,
        step,
        unit,
        learning_direction,
    }
}

#[derive(Clone, Copy, Debug)]
pub enum LiveInsightField {
    Momentum10s,
    Trend5m,
    TradeFlow,
    OrderBook,
    VwapDislocation,
    AbsorptionPressure,
    RangeLocation,
}
impl LiveInsightField {
    fn is_present(self, signal: &Signal) -> bool {
        match self {
            Self::Momentum10s => signal.components.momentum_10s_percent.is_some(),
            Self::Trend5m => signal.components.trend_5m_volatility_units.is_some(),
            Self::TradeFlow => signal.components.trade_flow_imbalance.is_some(),
            Self::OrderBook => signal.components.book_imbalance.is_some(),
            Self::VwapDislocation => signal.components.mispricing_vs_vwap_bps.is_some(),
            Self::AbsorptionPressure => signal.components.pressure_without_price_move.is_some(),
            Self::RangeLocation => signal.range_location.is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Strategy {
    #[serde(rename = "live-momentum")]
    LiveMomentum,
    #[serde(rename = "live-trade-flow")]
    LiveTradeFlow,
    #[serde(rename = "live-order-book")]
    LiveOrderBook,
    #[serde(rename = "live-vwap-dislocation")]
    LiveVwapDislocation,
    #[serde(rename = "live-absorption-pressure")]
    LiveAbsorptionPressure,
    #[serde(rename = "live-range-mean-reversion")]
    LiveRangeMeanReversion,
    #[default]
    #[serde(rename = "donchian-55-btc200")]
    Donchian55Btc200,
    #[serde(rename = "donchian-20-sma200")]
    Donchian20Sma200,
    #[serde(rename = "donchian-20-btc200")]
    Donchian20Btc200,
    #[serde(rename = "donchian-10-btc200")]
    Donchian10Btc200,
    #[serde(rename = "donchian-20-btc200-hold3")]
    Donchian20Btc200Hold3,
    #[serde(rename = "risk-adjusted-trend-portfolio")]
    RiskAdjustedTrendPortfolio,
    #[serde(rename = "trend-sleeves-btc200")]
    TrendSleevesBtc200,
    #[serde(rename = "trend-50-200")]
    Trend50200,
    #[serde(rename = "relative-strength-90-sma200")]
    RelativeStrength90Sma200,
    #[serde(rename = "risk-adjusted-monthly-momentum")]
    RiskAdjustedMonthlyMomentum,
    #[serde(rename = "rsi2-oversold-rebound")]
    Rsi2OversoldRebound,
    #[serde(rename = "dated-futures-carry")]
    DatedCarry,
}

pub struct StrategyDefinition {
    pub strategy: Strategy,
    pub name: &'static str,
    live_insight: bool,
    live_insight_fields: &'static [LiveInsightField],
    legacy_composite: bool,
    expands_to: &'static [Strategy],
    evaluate: fn(&StrategySignal<'_>) -> Result<StrategyDecision, String>,
    contract: fn() -> StrategyContract,
    should_exit_when_disabled: fn(bool) -> bool,
    should_exit_when_insight_inactive: Option<fn(bool) -> bool>,
    parameter_specs: fn() -> Vec<StrategyParameterSpec>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyGateMeasurement {
    pub gate_id: String,
    pub observed: Option<f64>,
    pub operator: String,
    pub required: f64,
    pub unit: Option<String>,
    pub status: String,
}

pub(crate) fn strategy_gate_measurement(
    gate_id: &str,
    observed: Option<f64>,
    operator: &str,
    required: f64,
) -> StrategyGateMeasurement {
    let observed = observed.filter(|value| value.is_finite());
    let status = observed.map_or("unavailable", |value| {
        let passed = match operator {
            ">=" => value >= required,
            ">" => value > required,
            "<=" => value <= required,
            _ => false,
        };
        if passed { "passed" } else { "failed" }
    });
    StrategyGateMeasurement {
        gate_id: gate_id.to_owned(),
        observed,
        operator: operator.to_owned(),
        required,
        unit: None,
        status: status.to_owned(),
    }
}

fn strategy_gate_measurement_with_unit(
    gate_id: &str,
    observed: Option<f64>,
    operator: &str,
    required: f64,
    unit: &str,
) -> StrategyGateMeasurement {
    let mut measurement = strategy_gate_measurement(gate_id, observed, operator, required);
    measurement.unit = Some(unit.to_owned());
    measurement
}

fn strategy_decision_rejection_reason(
    strategy: Strategy,
    input: &StrategySignal<'_>,
) -> Option<String> {
    if strategy.requires_bullish_daily_entry() && input.direction != Some(SignalDirection::Long) {
        return Some(format!(
            "{} rejected entry: daily strategy requires a bullish/long signal",
            strategy.as_str()
        ));
    }
    let Some(signal) = input.signal else {
        return Some(format!(
            "{} rejected entry: no signal data was provided to evaluate its entry rules",
            strategy.as_str()
        ));
    };
    let Some(details) = signal.strategy_decision.as_ref() else {
        return Some(format!(
            "{} rejected entry: the signal did not satisfy its entry rules, and no rule metrics were attached",
            strategy.as_str()
        ));
    };
    let boolean = |key: &str| details.get(key).and_then(serde_json::Value::as_bool);
    let number = |key: &str| details.get(key).and_then(serde_json::Value::as_f64);
    let string = |key: &str| details.get(key).and_then(serde_json::Value::as_str);

    if boolean("btc_gate_required") == Some(true) && boolean("btc_gate_passed") == Some(false) {
        let window = number("btc_window_days")
            .map(|days| format!("SMA{}", days as u64))
            .unwrap_or_else(|| "trend average".to_owned());
        return Some(match (number("btc_close"), number("btc_sma")) {
            (Some(close), Some(sma)) => {
                format!("BTC trend gate failed: close {close:.2} vs {window} {sma:.2}")
            }
            _ => format!("BTC trend gate failed ({window})"),
        });
    }
    if boolean("primary_passed") == Some(false) {
        let rule = string("primary_rule").unwrap_or("primary strategy rule");
        let unit = string("primary_metric_unit").unwrap_or("");
        let observed = number("primary_metric_value")
            .map(|value| format!("{value:.2} {unit}"))
            .unwrap_or_else(|| "unavailable".to_owned());
        let threshold = number("primary_level")
            .map(|value| format!("{value:.2} {unit}"))
            .unwrap_or_else(|| "unavailable".to_owned());
        return Some(format!(
            "{rule} failed: observed {observed}, threshold {threshold}"
        ));
    }
    if boolean("secondary_passed") == Some(false) {
        let rule = string("secondary_rule").unwrap_or("secondary strategy rule");
        let distance = number("secondary_distance_percent")
            .map(|value| format!(" (distance {value:.2}%)"))
            .unwrap_or_default();
        return Some(format!("{rule} failed{distance}"));
    }

    Some(format!(
        "{} rejected entry: the signal did not satisfy its entry rules{}",
        strategy.as_str(),
        if signal.strategy_candidate {
            ""
        } else {
            " because it was not marked as a strategy candidate"
        }
    ))
}

fn no_strategy_parameters() -> Vec<StrategyParameterSpec> {
    Vec::new()
}

/// Evaluate the registered entry or open-position rule for a strategy.
pub fn evaluate<I: StrategyInputLike>(
    strategy: Strategy,
    input: &I,
) -> Result<StrategyDecision, String> {
    strategy.evaluate(input)
}

/// Return strategy-specific learned parameter specs.
pub fn parameter_specs(strategy: Strategy) -> Vec<StrategyParameterSpec> {
    parameter_catalog::complete_parameter_specs(strategy)
}

fn all_strategy_parameter_specs(strategy: Strategy) -> Vec<StrategyParameterSpec> {
    parameter_specs(strategy)
}

/// Return the stable behavior contract registered for this strategy.
pub fn contract(strategy: Strategy) -> StrategyContract {
    strategy.contract()
}

pub mod strategy_live_momentum {
    pub mod evaluate {
        include!("strategy_live_momentum/evaluate.rs");
    }
    pub mod data {
        include!("strategy_live_momentum/data.rs");
    }
    pub mod definition {
        include!("strategy_live_momentum/contract.rs");
    }
    pub mod parameters {
        include!("strategy_live_momentum/parameters.rs");
    }
}
pub mod strategy_live_trade_flow {
    pub mod evaluate {
        include!("strategy_live_trade_flow/evaluate.rs");
    }
    pub mod data {
        include!("strategy_live_trade_flow/data.rs");
    }
    pub mod definition {
        include!("strategy_live_trade_flow/contract.rs");
    }
    pub mod parameters {
        include!("strategy_live_trade_flow/parameters.rs");
    }
}
pub mod strategy_live_order_book {
    pub mod evaluate {
        include!("strategy_live_order_book/evaluate.rs");
    }
    pub mod data {
        include!("strategy_live_order_book/data.rs");
    }
    pub mod definition {
        include!("strategy_live_order_book/contract.rs");
    }
    pub mod parameters {
        include!("strategy_live_order_book/parameters.rs");
    }
}
pub mod strategy_live_vwap_dislocation {
    pub mod evaluate {
        include!("strategy_live_vwap_dislocation/evaluate.rs");
    }
    pub mod data {
        include!("strategy_live_vwap_dislocation/data.rs");
    }
    pub mod definition {
        include!("strategy_live_vwap_dislocation/contract.rs");
    }
    pub mod parameters {
        include!("strategy_live_vwap_dislocation/parameters.rs");
    }
}
pub mod strategy_live_absorption_pressure {
    pub mod evaluate {
        include!("strategy_live_absorption_pressure/evaluate.rs");
    }
    pub mod data {
        include!("strategy_live_absorption_pressure/data.rs");
    }
    pub mod definition {
        include!("strategy_live_absorption_pressure/contract.rs");
    }
    pub mod parameters {
        include!("strategy_live_absorption_pressure/parameters.rs");
    }
}
pub mod strategy_live_range_mean_reversion {
    pub mod evaluate {
        include!("strategy_live_range_mean_reversion/evaluate.rs");
    }
    pub mod data {
        include!("strategy_live_range_mean_reversion/data.rs");
    }
    pub mod definition {
        include!("strategy_live_range_mean_reversion/contract.rs");
    }
    pub mod parameters {
        include!("strategy_live_range_mean_reversion/parameters.rs");
    }
}
pub mod strategy_donchian_55_btc200 {
    pub mod evaluate {
        include!("strategy_donchian_55_btc200/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_donchian_55_btc200/contract.rs");
    }
    pub mod parameters {
        include!("strategy_donchian_55_btc200/parameters.rs");
    }
}
pub mod strategy_donchian_20_sma200 {
    pub mod evaluate {
        include!("strategy_donchian_20_sma200/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_donchian_20_sma200/contract.rs");
    }
    pub mod parameters {
        include!("strategy_donchian_20_sma200/parameters.rs");
    }
}
pub mod strategy_donchian_20_btc200 {
    pub mod evaluate {
        include!("strategy_donchian_20_btc200/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_donchian_20_btc200/contract.rs");
    }
}
pub mod strategy_donchian_10_btc200 {
    pub mod evaluate {
        include!("strategy_donchian_10_btc200/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_donchian_10_btc200/contract.rs");
    }
}
pub mod strategy_donchian_20_btc200_hold3 {
    pub mod evaluate {
        include!("strategy_donchian_20_btc200_hold3/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_donchian_20_btc200_hold3/contract.rs");
    }
}
pub mod strategy_risk_adjusted_trend_portfolio {
    pub mod evaluate {
        include!("strategy_risk_adjusted_trend_portfolio/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_risk_adjusted_trend_portfolio/contract.rs");
    }
    pub mod parameters {
        include!("strategy_risk_adjusted_trend_portfolio/parameters.rs");
    }
}
pub mod strategy_trend_sleeves_btc200 {
    pub mod evaluate {
        include!("strategy_trend_sleeves_btc200/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_trend_sleeves_btc200/contract.rs");
    }
    pub mod parameters {
        include!("strategy_trend_sleeves_btc200/parameters.rs");
    }
}
pub mod strategy_trend_50_200 {
    pub mod evaluate {
        include!("strategy_trend_50_200/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_trend_50_200/contract.rs");
    }
    pub mod parameters {
        include!("strategy_trend_50_200/parameters.rs");
    }
}
pub mod strategy_relative_strength_90_sma200 {
    pub mod evaluate {
        include!("strategy_relative_strength_90_sma200/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_relative_strength_90_sma200/contract.rs");
    }
    pub mod parameters {
        include!("strategy_relative_strength_90_sma200/parameters.rs");
    }
}
pub mod strategy_risk_adjusted_monthly_momentum {
    pub mod evaluate {
        include!("strategy_risk_adjusted_monthly_momentum/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_risk_adjusted_monthly_momentum/contract.rs");
    }
}
pub mod strategy_rsi2_oversold_rebound {
    pub mod evaluate {
        include!("strategy_rsi2_oversold_rebound/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_rsi2_oversold_rebound/contract.rs");
    }
    pub mod parameters {
        include!("strategy_rsi2_oversold_rebound/parameters.rs");
    }
}
pub mod strategy_dated_futures_carry {
    pub mod evaluate {
        include!("strategy_dated_futures_carry/evaluate.rs");
    }
    pub mod definition {
        include!("strategy_dated_futures_carry/contract.rs");
    }
}
fn walk_forward_rejection_reason(strategy: Strategy, input: &StrategySignal<'_>) -> Option<String> {
    let evidence = input.walk_forward_evidence.as_ref()?;
    let specs = strategy.parameter_specs();
    let bounded_parameter = |key: StrategyParameterKey| {
        let spec = specs.iter().find(|spec| spec.key == key)?;
        let value = input.parameters.get(key.as_str()).copied()?;
        let step_position = (value - spec.min) / spec.step;
        (value.is_finite()
            && value >= spec.min
            && value <= spec.max
            && spec.step > 0.0
            && (step_position - step_position.round()).abs() <= 1e-6)
            .then_some(value)
    };
    let Some(minimum_samples) =
        bounded_parameter(StrategyParameterKey::ScoutMinimumWalkForwardSamples)
            .map(|value| value.round() as usize)
    else {
        return Some(
            "walk_forward_invalid_config: minimum sample count is missing or out of bounds".into(),
        );
    };
    let Some(max_evidence_age_seconds) =
        bounded_parameter(StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds)
            .map(|value| value as u64)
    else {
        return Some(
            "walk_forward_invalid_config: maximum evidence age is missing or out of bounds".into(),
        );
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let age_ms = now_ms.saturating_sub(evidence.last_sample_timestamp_ms);

    // New and sparsely sampled profiles remain eligible for the separately
    // bounded exploration path. The quality gate activates only once enough
    // fresh evidence exists to estimate expectancy.
    if evidence.sample_count < minimum_samples || age_ms > max_evidence_age_seconds * 1_000 {
        return None;
    }
    if input
        .signal
        .is_some_and(|signal| evidence.last_sample_timestamp_ms >= signal.timestamp)
    {
        return Some(format!(
            "walk_forward_not_point_in_time: evidence timestamp {} is not before the candidate",
            evidence.last_sample_timestamp_ms
        ));
    }

    let effective_samples = evidence
        .effective_sample_size
        .unwrap_or(evidence.sample_count as f64);
    if !effective_samples.is_finite() || effective_samples < minimum_samples as f64 {
        return Some(format!(
            "walk_forward_insufficient_effective_samples: {} outcomes, effective n {:.1}, requires at least {}",
            evidence.sample_count, effective_samples, minimum_samples
        ));
    }
    let Some(lower_bound) = evidence
        .expectancy_ci_low_percent
        .filter(|value| value.is_finite())
    else {
        return Some(format!(
            "walk_forward_interval_unavailable: {} outcomes, lower confidence bound is missing",
            evidence.sample_count
        ));
    };
    (lower_bound <= 0.0).then(|| {
        format!(
            "walk_forward_expectancy_not_proven: lower 95% confidence bound {:.3}% requires > 0.000% (n={}, effective n={:.1}, age={}s)",
            lower_bound,
            evidence.sample_count,
            effective_samples,
            age_ms / 1_000
        )
    })
}

impl Strategy {
    pub fn all() -> impl Iterator<Item = Strategy> {
        STRATEGY_CATALOGUE
            .iter()
            .filter_map(|entry| match entry {
                StrategyCatalogueSource::Historical(definition) => Some(definition.strategy),
                StrategyCatalogueSource::Configured { .. }
                | StrategyCatalogueSource::MetadataOnly { .. } => None,
            })
    }
    pub fn live_strategies() -> impl Iterator<Item = Strategy> {
        Self::all().filter(|strategy| strategy.is_live_insight())
    }
    fn definition(self) -> &'static StrategyDefinition {
        STRATEGY_CATALOGUE
            .iter()
            .find_map(|entry| match entry {
                StrategyCatalogueSource::Historical(definition) if definition.strategy == self => {
                    Some(*definition)
                }
                _ => None,
            })
            .expect("every Strategy variant must have a strategy definition")
    }
    pub fn as_str(self) -> &'static str {
        self.definition().name
    }
    pub fn from_name(name: &str) -> Option<Self> {
        STRATEGY_CATALOGUE
            .iter()
            .find_map(|entry| match entry {
                StrategyCatalogueSource::Historical(definition) if definition.name == name => {
                    Some(definition.strategy)
                }
                _ => None,
            })
    }
    pub fn is_dated_carry(self) -> bool {
        matches!(self, Self::DatedCarry)
    }
    fn requires_bullish_daily_entry(self) -> bool {
        matches!(
            self,
            Self::Donchian55Btc200
                | Self::Donchian20Sma200
                | Self::Donchian20Btc200
                | Self::Donchian10Btc200
                | Self::Donchian20Btc200Hold3
                | Self::RiskAdjustedTrendPortfolio
                | Self::TrendSleevesBtc200
                | Self::Trend50200
                | Self::RelativeStrength90Sma200
                | Self::RiskAdjustedMonthlyMomentum
                | Self::Rsi2OversoldRebound
        )
    }
    pub fn is_live_insight(self) -> bool {
        self.definition().live_insight
    }
    /// Historical daily evaluators have a distinct production route: Insights
    /// publishes completed-candle decisions and AutoTrader consumes them via
    /// the daily worker contract. Dated carry uses its own non-spot contract.
    pub fn has_daily_worker_signal_contract(self) -> bool {
        !self.is_live_insight() && !self.is_dated_carry()
    }
    pub fn has_production_entry_signal_contract(self) -> bool {
        self.is_live_insight() || self.has_daily_worker_signal_contract()
    }
    /// Live insight evaluators consume an explicit signal direction and use
    /// direction-aware predicates. This does not imply that the active paper
    /// account is authorised to open a short position.
    pub fn accepts_live_short_entries(self) -> bool {
        matches!(
            self,
            Self::LiveMomentum
                | Self::LiveTradeFlow
                | Self::LiveOrderBook
                | Self::LiveVwapDislocation
                | Self::LiveAbsorptionPressure
                | Self::LiveRangeMeanReversion
        )
    }
    /// These event-driven evaluators retain their source-defined bullish and
    /// bearish predicates, but can safely run against a cash/spot Paper
    /// Exchange when the portfolio explicitly selects `paper_long_only`.
    /// AutoTrader must reject bearish decisions before order admission; this
    /// capability does not reinterpret sells as closes or modify evaluator
    /// semantics.
    pub fn supports_paper_long_only_execution(self) -> bool {
        self.accepts_live_short_entries()
    }
    pub fn receives_live_insight(self, signal: &Signal) -> bool {
        self.definition()
            .live_insight_fields
            .iter()
            .any(|field| field.is_present(signal))
    }
    pub fn any_live_strategy_receives(signal: &Signal) -> bool {
        STRATEGY_CATALOGUE.iter().any(|entry| {
            let StrategyCatalogueSource::Historical(definition) = entry else {
                return false;
            };
            definition.live_insight_fields.iter().any(|field| field.is_present(signal))
        })
    }
    pub fn is_legacy_composite(self) -> bool {
        self.definition().legacy_composite
    }
    pub fn parameter_specs(self) -> Vec<StrategyParameterSpec> {
        parameter_catalog::complete_parameter_specs(self)
    }
    pub fn expanded_strategies(self) -> &'static [Strategy] {
        self.definition().expands_to
    }
    /// Entry and exit rules for this strategy are evaluated from signal context.
    pub fn evaluate<I: StrategyInputLike>(self, input: &I) -> Result<StrategyDecision, String> {
        input.with_strategy_signal(|input| {
            if input.position_open
                && input.signal.is_none()
                && input.daily_features.is_none()
                && input.specific_signal.is_none()
            {
                if self == Strategy::DatedCarry {
                    return Ok(StrategyDecision::Hold);
                }
                let exit_when_inactive = input
                    .signal_active
                    .is_some_and(|active| self.should_exit_when_insight_inactive(active));
                if let Some(decision) = input.position_decision(
                    self.should_exit_when_disabled(input.strategy_enabled),
                    exit_when_inactive,
                ) {
                    return Ok(decision);
                }
            }
            if !input.position_open
                && self.requires_bullish_daily_entry()
                && input.direction != Some(SignalDirection::Long)
            {
                return Ok(StrategyDecision::Reject);
            }
            let decision = (self.definition().evaluate)(input)?;
            if decision != StrategyDecision::Enter {
                return Ok(decision);
            }
            if walk_forward_rejection_reason(self, input).is_some() {
                return Ok(StrategyDecision::Reject);
            }
            Ok(decision)
        })
    }
    pub fn entry_rejection_reason(self, input: &StrategySignal<'_>) -> Option<String> {
        let reason = match self {
            Self::LiveMomentum => strategy_live_momentum::evaluate::entry_rejection_reason(input),
            Self::LiveTradeFlow => {
                strategy_live_trade_flow::evaluate::entry_rejection_reason(input)
            }
            Self::LiveOrderBook => {
                strategy_live_order_book::evaluate::entry_rejection_reason(input)
            }
            Self::LiveVwapDislocation => {
                strategy_live_vwap_dislocation::evaluate::entry_rejection_reason(input)
            }
            Self::LiveAbsorptionPressure => {
                strategy_live_absorption_pressure::evaluate::entry_rejection_reason(input)
            }
            Self::LiveRangeMeanReversion => {
                strategy_live_range_mean_reversion::evaluate::entry_rejection_reason(input)
            }
            _ => return strategy_decision_rejection_reason(self, input),
        };
        if reason.is_some() {
            return reason;
        }

        if (self.definition().evaluate)(input).ok()? != StrategyDecision::Enter {
            return Some("Live strategy evaluator rejected the signal".to_owned());
        }
        walk_forward_rejection_reason(self, input)
    }
    /// Return exact source-backed measurements for entry rejection gates that
    /// have a structured input and requirement in this evaluator.
    pub fn entry_rejection_gate_measurements(
        self,
        input: &StrategySignal<'_>,
    ) -> Vec<StrategyGateMeasurement> {
        let Some(signal) = input.signal else {
            return Vec::new();
        };
        let strength = strategy_parameter_value(
            input.parameters,
            StrategyParameterKey::MinimumSignalStrength,
        )
        .filter(|value| value.is_finite());
        let strength_gate = strength.map(|required| {
            strategy_gate_measurement("strength_floor", Some(signal.strength), ">=", required)
        });
        if self == Self::LiveRangeMeanReversion {
            let (minimum_probability, edge_fraction) =
                strategy_live_range_mean_reversion::evaluate::rejection_thresholds();
            let mut gates = vec![strategy_gate_measurement(
                "range_probability_floor",
                signal.ranging_probability,
                ">=",
                minimum_probability,
            )];
            let (operator, required) = match signal.direction.as_str() {
                "bullish" => ("<=", edge_fraction),
                "bearish" => (">=", 1.0 - edge_fraction),
                _ => (">=", 0.0),
            };
            if matches!(signal.direction.as_str(), "bullish" | "bearish") {
                gates.push(strategy_gate_measurement(
                    "range_edge_location",
                    signal.range_location,
                    operator,
                    required,
                ));
            }
            if let Some(strength_gate) = strength_gate {
                gates.push(strength_gate);
            }
            return gates;
        }
        if self == Self::Trend50200 {
            return strategy_trend_50_200::evaluate::entry_rejection_gate_measurements(input);
        }
        if self == Self::RiskAdjustedMonthlyMomentum {
            return strategy_risk_adjusted_monthly_momentum::evaluate::entry_rejection_gate_measurements(input);
        }
        let mut gates = strength_gate.into_iter().collect::<Vec<_>>();
        let side = match input.direction {
            Some(SignalDirection::Long) => Some(1.0),
            Some(SignalDirection::Short) => Some(-1.0),
            None => None,
        };
        match self {
            Self::LiveMomentum => {
                if let Some(required) = regime_conditioned_parameter_value(
                    signal,
                    input.parameters,
                    StrategyParameterKey::MinimumMomentum,
                )
                .filter(|value| value.is_finite())
                {
                    gates.push(strategy_gate_measurement_with_unit(
                        "momentum_floor",
                        side.zip(signal.components.momentum_10s_percent)
                            .map(|(side, value)| side * value),
                        ">",
                        required,
                        "percent",
                    ));
                }
            }
            Self::LiveTradeFlow => {
                if let Some(required) = regime_conditioned_parameter_value(
                    signal,
                    input.parameters,
                    StrategyParameterKey::MinimumFlowImbalance,
                )
                .filter(|value| value.is_finite())
                {
                    gates.push(strategy_gate_measurement_with_unit(
                        "trade_flow_imbalance_floor",
                        side.zip(signal.components.trade_flow_imbalance)
                            .map(|(side, value)| side * value),
                        ">=",
                        required,
                        "ratio",
                    ));
                }
                if strategy_live_trade_flow::evaluate::requires_price_confirmation(signal) {
                    gates.push(strategy_gate_measurement_with_unit(
                        "trade_flow_price_confirmation",
                        side.zip(signal.components.momentum_10s_percent)
                            .map(|(side, value)| side * value),
                        ">",
                        0.0,
                        "percent",
                    ));
                }
            }
            Self::LiveOrderBook => {
                if let Some(required) = regime_conditioned_parameter_value(
                    signal,
                    input.parameters,
                    StrategyParameterKey::MinimumBookImbalance,
                )
                .filter(|value| value.is_finite())
                {
                    gates.push(strategy_gate_measurement_with_unit(
                        "order_book_imbalance_floor",
                        side.zip(signal.components.book_imbalance)
                            .map(|(side, value)| side * value),
                        ">=",
                        required,
                        "ratio",
                    ));
                }
            }
            Self::LiveAbsorptionPressure => {
                if let Some(required) = regime_conditioned_parameter_value(
                    signal,
                    input.parameters,
                    StrategyParameterKey::MinimumAbsorptionPressure,
                )
                .filter(|value| value.is_finite())
                {
                    gates.push(strategy_gate_measurement_with_unit(
                        "opposing_absorption_pressure_floor",
                        side.zip(signal.components.pressure_without_price_move)
                            .map(|(side, value)| -side * value),
                        ">=",
                        required,
                        "ratio",
                    ));
                }
            }
            Self::LiveVwapDislocation => {
                if let Some(required) = regime_conditioned_parameter_value(
                    signal,
                    input.parameters,
                    StrategyParameterKey::MinimumVwapDislocationBps,
                )
                .filter(|value| value.is_finite())
                {
                    gates.push(strategy_gate_measurement_with_unit(
                        "vwap_dislocation_floor",
                        side.zip(signal.components.mispricing_vs_vwap_bps)
                            .map(|(side, value)| side * value),
                        ">=",
                        required,
                        "bps",
                    ));
                }
            }
            _ => {}
        }
        gates
    }
    pub fn contract(self) -> StrategyContract {
        (self.definition().contract)()
    }
    pub fn should_exit_when_disabled(self, enabled: bool) -> bool {
        (self.definition().should_exit_when_disabled)(enabled)
    }
    pub fn should_exit_when_insight_inactive(self, active: bool) -> bool {
        self.definition()
            .should_exit_when_insight_inactive
            .is_some_and(|evaluate_exit| evaluate_exit(active))
    }

    pub fn uses_protective_stops(self) -> bool {
        match self {
            Self::Donchian20Btc200 => {
                strategy_donchian_20_btc200::evaluate::uses_protective_stops()
            }
            Self::Donchian10Btc200 => {
                strategy_donchian_10_btc200::evaluate::uses_protective_stops()
            }
            Self::Donchian20Btc200Hold3 => {
                strategy_donchian_20_btc200_hold3::evaluate::uses_protective_stops()
            }
            Self::RiskAdjustedTrendPortfolio => {
                strategy_risk_adjusted_trend_portfolio::evaluate::uses_protective_stops()
            }
            Self::RiskAdjustedMonthlyMomentum => {
                strategy_risk_adjusted_monthly_momentum::evaluate::uses_protective_stops()
            }
            _ => true,
        }
    }

    pub fn uses_fixed_take_profit(self) -> bool {
        !matches!(
            self,
            Self::Donchian55Btc200
                | Self::Donchian20Btc200
                | Self::Donchian10Btc200
                | Self::Donchian20Btc200Hold3
                | Self::RiskAdjustedTrendPortfolio
                | Self::RiskAdjustedMonthlyMomentum
        )
    }
}

#[derive(Clone, Copy)]
enum StrategyCatalogueSource {
    Historical(&'static StrategyDefinition),
    Configured { candidate_id: &'static str, json: &'static str },
    MetadataOnly {
        candidate_id: &'static str,
        symbol: &'static str,
        timeframe: &'static str,
        descriptor: &'static str,
    },
}

// This is the sole identity/configuration catalogue. Historical strategy
// algorithms remain implemented by their modules; QEPR definitions are the
// frozen source fixtures. Runtime enablement and approval stay in AutoTrader.
static STRATEGY_CATALOGUE: [StrategyCatalogueSource; 44] = [
    StrategyCatalogueSource::Historical(&strategy_live_momentum::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_live_trade_flow::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_live_order_book::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_live_vwap_dislocation::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_live_absorption_pressure::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_live_range_mean_reversion::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_donchian_55_btc200::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_donchian_20_sma200::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_donchian_20_btc200::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_donchian_10_btc200::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_donchian_20_btc200_hold3::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_risk_adjusted_trend_portfolio::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_trend_sleeves_btc200::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_trend_50_200::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_relative_strength_90_sma200::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_risk_adjusted_monthly_momentum::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_rsi2_oversold_rebound::definition::DEFINITION),
    StrategyCatalogueSource::Historical(&strategy_dated_futures_carry::definition::DEFINITION),
    StrategyCatalogueSource::Configured { candidate_id: "DAY001", json: include_str!("../tests/fixtures/qepr_v1/configurations/day001.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DAY004", json: include_str!("../tests/fixtures/qepr_v1/configurations/day004.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DAY005", json: include_str!("../tests/fixtures/qepr_v1/configurations/day005.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DAY009", json: include_str!("../tests/fixtures/qepr_v1/configurations/day009.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DAY010", json: include_str!("../tests/fixtures/qepr_v1/configurations/day010.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DE001", json: include_str!("../tests/fixtures/qepr_v1/configurations/de001.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DE005", json: include_str!("../tests/fixtures/qepr_v1/configurations/de005.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DE008", json: include_str!("../tests/fixtures/qepr_v1/configurations/de008.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DE010", json: include_str!("../tests/fixtures/qepr_v1/configurations/de010.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DE011", json: include_str!("../tests/fixtures/qepr_v1/configurations/de011.json") },
    StrategyCatalogueSource::Configured { candidate_id: "DE017", json: include_str!("../tests/fixtures/qepr_v1/configurations/de017.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MR001", json: include_str!("../tests/fixtures/qepr_v1/configurations/mr001.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MR003", json: include_str!("../tests/fixtures/qepr_v1/configurations/mr003.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MR004", json: include_str!("../tests/fixtures/qepr_v1/configurations/mr004.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MR010", json: include_str!("../tests/fixtures/qepr_v1/configurations/mr010.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MR011", json: include_str!("../tests/fixtures/qepr_v1/configurations/mr011.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MR012", json: include_str!("../tests/fixtures/qepr_v1/configurations/mr012.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MR021", json: include_str!("../tests/fixtures/qepr_v1/configurations/mr021.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MR026", json: include_str!("../tests/fixtures/qepr_v1/configurations/mr026.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MT001", json: include_str!("../tests/fixtures/qepr_v1/configurations/mt001.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MT002", json: include_str!("../tests/fixtures/qepr_v1/configurations/mt002.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MT006", json: include_str!("../tests/fixtures/qepr_v1/configurations/mt006.json") },
    StrategyCatalogueSource::Configured { candidate_id: "MT007", json: include_str!("../tests/fixtures/qepr_v1/configurations/mt007.json") },
    StrategyCatalogueSource::MetadataOnly { candidate_id: "QEPR00270", symbol: "LTCUSDT", timeframe: "15m", descriptor: "CLASS-RISING-WEDGE:v1; BTC bull; 192-base-bar fixed-time research horizon. Missing authoritative detector version/threshold/confirmation, exact BTC regime formula, and causal executable exit timing." },
    StrategyCatalogueSource::MetadataOnly { candidate_id: "QEPR00459", symbol: "SOLUSDT", timeframe: "60m", descriptor: "CONT-FAKEY:v1; BTC bear; 288-bar research horizon; pct_rr metadata 3%/3R. Missing authoritative detector version/threshold/confirmation, exact BTC regime formula, and causal executable exit timing." },
    StrategyCatalogueSource::MetadataOnly { candidate_id: "QEPR00743", symbol: "XRPUSDT", timeframe: "240m", descriptor: "REV-SFP:v1; BTC bull; 96-bar research horizon; pct_rr metadata 3%/3R. Missing authoritative detector version/threshold/confirmation, exact BTC regime formula, and causal executable exit timing." },
];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StrategyCatalogueRecord {
    pub strategy_id: String,
    pub configuration_version: Option<u64>,
    pub configuration_hash: Option<String>,
    pub provenance: String,
    pub symbol: Option<String>,
    pub timeframe: Option<String>,
    pub definition: serde_json::Value,
}

/// Read the canonical catalogue in stable identity order. Runtime execution
/// controls are intentionally not persisted here and must be joined by identity.
pub fn canonical_strategy_catalogue() -> anyhow::Result<Vec<StrategyCatalogueRecord>> {
    let mut records = Vec::with_capacity(STRATEGY_CATALOGUE.len());
    for source in STRATEGY_CATALOGUE {
        let record = match source {
            StrategyCatalogueSource::Historical(definition) => {
                let strategy = definition.strategy;
                let contract = strategy.contract();
                let parameter_schemas = strategy.parameter_specs();
                let parameters = parameter_schemas
                    .iter()
                    .map(|spec| (spec.key.as_str().to_owned(), serde_json::json!(spec.default)))
                    .collect::<serde_json::Map<_, _>>();
                let canonical_config = serde_json::json!({
                    "strategyId": strategy.as_str(),
                    "implementationVersion": 1,
                    "parameters": parameters,
                });
                let bytes = serde_json::to_vec(&canonical_config)?;
                let configuration_hash = format!("sha256:{:x}", Sha256::digest(bytes));
                let parameter_schemas = parameter_schemas
                    .iter()
                    .map(|spec| serde_json::json!({
                        "key": spec.key.as_str(),
                        "default": spec.default,
                        "minimum": spec.min,
                        "maximum": spec.max,
                        "step": spec.step,
                        "unit": spec.unit,
                    }))
                    .collect::<Vec<_>>();
                StrategyCatalogueRecord {
                    strategy_id: strategy.as_str().to_owned(),
                    configuration_version: Some(1),
                    configuration_hash: Some(configuration_hash),
                    provenance: "historical".to_owned(),
                    symbol: None,
                    timeframe: None,
                    definition: serde_json::json!({
                        "kind": "historical",
                        "implementationVersion": 1,
                        "name": definition.name,
                        "entry": contract.entry,
                        "exit": contract.exit,
                        "parameters": parameter_schemas,
                        "configuration": canonical_config,
                    }),
                }
            }
            StrategyCatalogueSource::Configured { candidate_id, json } => {
                let configuration: StrategyConfiguration = serde_json::from_str(json)?;
                anyhow::ensure!(configuration.candidate_id == candidate_id, "catalogue identity mismatch for {candidate_id}");
                let hash = configuration.content_hash()?;
                StrategyCatalogueRecord {
                    strategy_id: candidate_id.to_owned(),
                    configuration_version: Some(configuration.configuration_version),
                    configuration_hash: Some(hash),
                    provenance: "qepr_frozen".to_owned(),
                    symbol: configuration.market.symbols.first().cloned(),
                    timeframe: Some(configuration.market.signal_timeframe.clone()),
                    definition: serde_json::to_value(configuration)?,
                }
            }
            StrategyCatalogueSource::MetadataOnly { candidate_id, symbol, timeframe, descriptor } => StrategyCatalogueRecord {
                strategy_id: candidate_id.to_owned(),
                configuration_version: None,
                configuration_hash: None,
                provenance: "qepr_frozen".to_owned(),
                symbol: Some(symbol.to_owned()),
                timeframe: Some(timeframe.to_owned()),
                definition: serde_json::json!({ "kind": "research_metadata_only", "descriptor": descriptor, "blocked": true }),
            },
        };
        records.push(record);
    }
    records.sort_by(|left, right| left.strategy_id.cmp(&right.strategy_id));
    Ok(records)
}

#[cfg(test)]
mod registered_strategy_contract_tests {
    use super::*;

    #[test]
    fn every_registered_strategy_has_a_complete_contract() {
        let definitions = STRATEGY_CATALOGUE.iter().filter_map(|entry| match entry {
            StrategyCatalogueSource::Historical(definition) => Some(*definition),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(definitions.len(), Strategy::all().count());
        for definition in definitions {
            let contract = (definition.contract)();
            assert!(!definition.name.is_empty(), "strategy name");
            assert!(
                !contract.insight.trim().is_empty(),
                "{} insight",
                definition.name
            );
            assert!(
                !contract.entry.trim().is_empty(),
                "{} entry",
                definition.name
            );
            assert!(!contract.exit.trim().is_empty(), "{} exit", definition.name);
            assert!(
                !contract.entry_order.trim().is_empty(),
                "{} entry order",
                definition.name
            );
            assert!(
                !contract.exit_order.trim().is_empty(),
                "{} exit order",
                definition.name
            );
            assert!(
                !contract.behavior.trim().is_empty(),
                "{} behavior",
                definition.name
            );
            assert_eq!(definition.strategy.as_str(), definition.name);
        }
    }

    #[test]
    fn live_insight_contracts_distinguish_short_capability_from_adapter_presence() {
        let directional = [
            Strategy::LiveMomentum,
            Strategy::LiveTradeFlow,
            Strategy::LiveOrderBook,
            Strategy::LiveVwapDislocation,
            Strategy::LiveAbsorptionPressure,
            Strategy::LiveRangeMeanReversion,
        ];
        for strategy in directional {
            assert!(strategy.is_live_insight());
            assert!(strategy.accepts_live_short_entries(), "{}", strategy.as_str());
        }
        assert!(!Strategy::Donchian20Btc200.accepts_live_short_entries());
        assert!(!Strategy::DatedCarry.accepts_live_short_entries());
        let daily_workers = Strategy::all()
            .filter(|strategy| strategy.has_daily_worker_signal_contract())
            .count();
        assert_eq!(daily_workers, 11);
        assert!(Strategy::Donchian20Btc200.has_production_entry_signal_contract());
        assert!(!Strategy::DatedCarry.has_production_entry_signal_contract());
    }

    #[test]
    fn removed_live_insights_alias_is_not_a_registered_strategy() {
        assert!(Strategy::from_name("live-insights").is_none());
        assert!(Strategy::all().all(|strategy| strategy.as_str() != "live-insights"));
    }

    #[test]
    fn serialized_candidate_constructor_uses_the_registered_evaluator() {
        let candidate = serde_json::json!({
            "symbol": "BTC-USDT", "direction": "bullish", "strength": 1.0,
            "timestamp": 10, "stale": false, "strategy_candidate": true,
            "strategy": "donchian-55-btc200", "components": {},
            "strategy_decision": { "observed_close": 101.0, "primary_level": 100.0,
                "secondary_level": 100.0, "btc_gate_required": true, "btc_close": 101.0, "btc_sma": 100.0 }
        });
        let parameters = Strategy::Donchian55Btc200
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect();
        let input = StrategySignal::from_candidate_json(candidate, parameters).unwrap();
        assert_eq!(
            evaluate(Strategy::Donchian55Btc200, &input).unwrap(),
            StrategyDecision::Enter
        );
    }

    #[test]
    fn canonical_catalogue_contains_each_historical_and_frozen_identity_once() {
        let records = canonical_strategy_catalogue().unwrap();
        let identities = records
            .iter()
            .map(|record| record.strategy_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(records.len(), 44);
        assert_eq!(identities.len(), records.len(), "duplicate catalogue identity");
        assert_eq!(records.iter().filter(|record| record.provenance == "historical").count(), 18);
        assert_eq!(records.iter().filter(|record| record.provenance == "qepr_frozen").count(), 26);
        assert!(records.iter().filter(|record| record.provenance == "qepr_frozen").all(|record| {
            record.strategy_id.starts_with("QEPR") || record.configuration_hash.is_some() || record.definition["kind"] == "research_metadata_only"
        }));
    }
}

#[cfg(test)]
mod risk_adjusted_monthly_momentum_registry_tests {
    use super::*;

    #[test]
    fn strategy_is_registered_and_uses_signal_exit_without_fixed_stops() {
        let strategy = Strategy::from_name("risk-adjusted-monthly-momentum").unwrap();
        assert_eq!(strategy, Strategy::RiskAdjustedMonthlyMomentum);
        assert!(!strategy.uses_protective_stops());
        assert!(strategy.should_exit_when_insight_inactive(false));
        assert!(!strategy.should_exit_when_insight_inactive(true));
        assert!(strategy.should_exit_when_disabled(false));
    }
}

#[cfg(test)]
mod strategy_signal_contract_tests {
    use super::*;

    #[test]
    fn every_daily_strategy_enters_only_from_its_own_benchmark_signal() {
        let daily = Strategy::all()
            .filter(|strategy| !strategy.is_live_insight() && !strategy.is_dated_carry());
        let mut checked = 0;
        for strategy in daily {
            checked += 1;
            let own_candidate = benchmark_signal(strategy.as_str(), true);
            let other_candidate = benchmark_signal("another-strategy", true);
            let inactive = benchmark_signal(strategy.as_str(), false);
            let parameters = all_strategy_parameter_specs(strategy)
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            let evaluate = |signal| {
                strategy
                    .evaluate(&StrategySignal::entry(signal, &parameters))
                    .unwrap()
            };
            assert_eq!(evaluate(&own_candidate), StrategyDecision::Enter);
            assert_eq!(evaluate(&other_candidate), StrategyDecision::Reject);
            assert_eq!(evaluate(&inactive), StrategyDecision::Reject);
        }
        assert!(checked > 0, "registry must include daily strategies");
    }

    #[test]
    fn daily_long_only_strategies_reject_bearish_candidates() {
        let daily = Strategy::all()
            .filter(|strategy| !strategy.is_live_insight() && !strategy.is_dated_carry());
        let mut checked = 0;
        for strategy in daily {
            checked += 1;
            let parameters = strategy
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            let long_candidate = benchmark_signal(strategy.as_str(), true);
            assert_eq!(
                strategy
                    .evaluate(&StrategySignal::entry(&long_candidate, &parameters))
                    .unwrap(),
                StrategyDecision::Enter,
                "{} must retain the source-qualified bullish entry",
                strategy.as_str()
            );
            let mut bearish_candidate = long_candidate;
            bearish_candidate.direction = "bearish".into();
            let bearish_input = StrategySignal::entry(&bearish_candidate, &parameters);
            assert_eq!(
                strategy.evaluate(&bearish_input).unwrap(),
                StrategyDecision::Reject,
                "{} must not route its bullish daily rule into a short order",
                strategy.as_str()
            );
            assert!(
                strategy
                    .entry_rejection_reason(&bearish_input)
                    .is_some_and(|reason| reason.contains("requires a bullish/long signal")),
                "{} should explain the direction mismatch",
                strategy.as_str()
            );
        }
        assert_eq!(checked, 11, "the registered daily strategy set changed");
    }

    #[test]
    fn only_bidirectional_live_strategies_support_paper_long_only_mode() {
        let live = [
            Strategy::LiveAbsorptionPressure,
            Strategy::LiveMomentum,
            Strategy::LiveOrderBook,
            Strategy::LiveRangeMeanReversion,
            Strategy::LiveTradeFlow,
            Strategy::LiveVwapDislocation,
        ];
        assert!(live.into_iter().all(Strategy::supports_paper_long_only_execution));
        assert!(!Strategy::Donchian20Btc200.supports_paper_long_only_execution());
        assert!(!Strategy::DatedCarry.supports_paper_long_only_execution());
    }

    #[test]
    fn live_strategy_dispatch_uses_configured_thresholds_for_both_directions() {
        use StrategyParameterKey as K;

        let cases = [
            (Strategy::LiveMomentum, K::MinimumMomentumTrend, true),
            (Strategy::LiveTradeFlow, K::MinimumFlowImbalanceTrend, false),
            (Strategy::LiveOrderBook, K::MinimumBookImbalanceTrend, false),
            (
                Strategy::LiveVwapDislocation,
                K::MinimumVwapDislocationBpsTrend,
                false,
            ),
            (
                Strategy::LiveAbsorptionPressure,
                K::MinimumAbsorptionPressureTrend,
                false,
            ),
        ];
        for (strategy, threshold_key, strict) in cases {
            let parameters = strategy
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            let threshold = parameters[threshold_key.as_str()];
            for direction in ["bullish", "bearish"] {
                let side = if direction == "bullish" { 1.0 } else { -1.0 };
                for (offset, expected) in [
                    (-0.001, StrategyDecision::Reject),
                    (
                        0.0,
                        if strict {
                            StrategyDecision::Reject
                        } else {
                            StrategyDecision::Enter
                        },
                    ),
                    (0.001, StrategyDecision::Enter),
                ] {
                    let aligned = threshold + offset;
                    let mut signal = Signal {
                        symbol: "BTC-USDT".into(),
                        direction: direction.into(),
                        strength: parameters[K::MinimumSignalStrength.as_str()],
                        timestamp: 10,
                        stale: false,
                        strategy_candidate: true,
                        strategy: Some(strategy.as_str().into()),
                        market_regime: Some("trend".into()),
                        candle_reversals: Vec::new(),
                        continuations: Vec::new(),
                        ..Default::default()
                    };
                    match strategy {
                        Strategy::LiveMomentum => {
                            signal.components.momentum_10s_percent = Some(side * aligned);
                        }
                        Strategy::LiveTradeFlow => {
                            signal.components.trade_flow_imbalance = Some(side * aligned);
                        }
                        Strategy::LiveOrderBook => {
                            signal.components.book_imbalance = Some(side * aligned);
                        }
                        Strategy::LiveVwapDislocation => {
                            signal.components.mispricing_vs_vwap_bps = Some(side * aligned);
                        }
                        Strategy::LiveAbsorptionPressure => {
                            signal.components.pressure_without_price_move = Some(-side * aligned);
                        }
                        _ => unreachable!("only registered directional live strategies are listed"),
                    }
                    assert_eq!(
                        strategy
                            .evaluate(&StrategySignal::entry(&signal, &parameters))
                            .unwrap(),
                        expected,
                        "{} {direction} observed {} against {} {}",
                        strategy.as_str(),
                        side * aligned,
                        threshold,
                        threshold_key.as_str()
                    );
                }
            }
        }
    }

    #[test]
    fn minimum_signal_strength_is_below_at_above_for_live_entry_families() {
        use StrategyParameterKey as K;

        let cases = [
            (Strategy::LiveMomentum, K::MinimumMomentumTrend),
            (Strategy::LiveTradeFlow, K::MinimumFlowImbalanceTrend),
            (Strategy::LiveOrderBook, K::MinimumBookImbalanceTrend),
            (
                Strategy::LiveVwapDislocation,
                K::MinimumVwapDislocationBpsTrend,
            ),
            (
                Strategy::LiveAbsorptionPressure,
                K::MinimumAbsorptionPressureTrend,
            ),
        ];
        for (strategy, threshold_key) in cases {
            let parameters = strategy
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            let threshold = parameters[threshold_key.as_str()] + 0.001;
            for (strength, expected) in [
                (0.299, StrategyDecision::Reject),
                (0.3, StrategyDecision::Enter),
                (0.301, StrategyDecision::Enter),
            ] {
                let mut signal = Signal {
                    symbol: "BTC-USDT".into(),
                    direction: "bullish".into(),
                    strength,
                    timestamp: 10,
                    stale: false,
                    strategy_candidate: true,
                    strategy: Some(strategy.as_str().into()),
                    market_regime: Some("trend".into()),
                    candle_reversals: Vec::new(),
                    continuations: Vec::new(),
                    ..Default::default()
                };
                match strategy {
                    Strategy::LiveMomentum => {
                        signal.components.momentum_10s_percent = Some(threshold);
                    }
                    Strategy::LiveTradeFlow => {
                        signal.components.trade_flow_imbalance = Some(threshold);
                    }
                    Strategy::LiveOrderBook => {
                        signal.components.book_imbalance = Some(threshold);
                    }
                    Strategy::LiveVwapDislocation => {
                        signal.components.mispricing_vs_vwap_bps = Some(threshold);
                    }
                    Strategy::LiveAbsorptionPressure => {
                        signal.components.pressure_without_price_move = Some(-threshold);
                    }
                    _ => unreachable!("only live directional strategies are listed"),
                }
                assert_eq!(
                    strategy
                        .evaluate(&StrategySignal::entry(&signal, &parameters))
                        .unwrap(),
                    expected,
                    "{} strength {strength}",
                    strategy.as_str()
                );
            }
        }

        let strategy = Strategy::LiveRangeMeanReversion;
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        for (strength, expected) in [
            (0.299, StrategyDecision::Reject),
            (0.3, StrategyDecision::Enter),
            (0.301, StrategyDecision::Enter),
        ] {
            let signal = Signal {
                symbol: "BTC-USDT".into(),
                direction: "bullish".into(),
                strength,
                timestamp: 10,
                stale: false,
                strategy_candidate: true,
                strategy: Some(strategy.as_str().into()),
                range_location: Some(0.12),
                ranging_probability: Some(0.70),
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
                ..Default::default()
            };
            assert_eq!(
                strategy
                    .evaluate(&StrategySignal::entry(&signal, &parameters))
                    .unwrap(),
                expected,
                "range mean reversion strength {strength}"
            );
        }
    }

    #[test]
    fn btc_regime_gate_is_strictly_above_for_every_btc_gated_daily_strategy() {
        let strategies = [
            Strategy::Donchian55Btc200,
            Strategy::Donchian20Btc200,
            Strategy::Donchian10Btc200,
            Strategy::Donchian20Btc200Hold3,
            Strategy::RiskAdjustedTrendPortfolio,
            Strategy::TrendSleevesBtc200,
            Strategy::RiskAdjustedMonthlyMomentum,
        ];
        for strategy in strategies {
            let parameters = strategy
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            for (btc_close, expected) in [
                (99.99, StrategyDecision::Reject),
                (100.0, StrategyDecision::Reject),
                (100.01, StrategyDecision::Enter),
            ] {
                let mut signal = benchmark_signal(strategy.as_str(), true);
                let features = signal.strategy_decision.as_mut().unwrap();
                features["btc_gate_required"] = serde_json::json!(true);
                features["btc_close"] = serde_json::json!(btc_close);
                features["btc_sma"] = serde_json::json!(100.0);
                assert_eq!(
                    strategy
                        .evaluate(&StrategySignal::entry(&signal, &parameters))
                        .unwrap(),
                    expected,
                    "{} BTC close {btc_close} against SMA200 boundary",
                    strategy.as_str()
                );
            }
        }
    }

    #[test]
    fn donchian_pullback_boundary_is_consistent_across_all_registered_breakouts() {
        let strategies = [
            Strategy::Donchian55Btc200,
            Strategy::Donchian20Sma200,
            Strategy::Donchian20Btc200,
            Strategy::Donchian10Btc200,
            Strategy::Donchian20Btc200Hold3,
        ];
        for strategy in strategies {
            let mut parameters = strategy
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            parameters.insert(
                StrategyParameterKey::BreakoutEntryDistancePercent
                    .as_str()
                    .to_owned(),
                6.25,
            );
            for (close, expected) in [
                (119.99, StrategyDecision::Scout),
                (120.0, StrategyDecision::Enter),
                (120.01, StrategyDecision::Enter),
            ] {
                let mut signal = benchmark_signal(strategy.as_str(), true);
                let features = signal.strategy_decision.as_mut().unwrap();
                features["observed_close"] = serde_json::json!(close);
                features["primary_level"] = serde_json::json!(128.0);
                features["secondary_level"] = serde_json::json!(90.0);
                features["btc_gate_required"] =
                    serde_json::json!(strategy != Strategy::Donchian20Sma200);
                features["btc_close"] = serde_json::json!(120.0);
                features["btc_sma"] = serde_json::json!(100.0);
                assert_eq!(
                    strategy
                        .evaluate(&StrategySignal::entry(&signal, &parameters))
                        .unwrap(),
                    expected,
                    "{} close {close} at the 6.25% pullback limit",
                    strategy.as_str()
                );
            }
        }
    }

    #[test]
    fn range_mean_reversion_dispatch_reaches_entry_at_configured_probability_and_edges() {
        let strategy = Strategy::LiveRangeMeanReversion;
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        for direction in ["bullish", "bearish"] {
            let location = if direction == "bullish" { 0.12 } else { 0.88 };
            for (probability, expected) in [
                (0.699, StrategyDecision::Reject),
                (0.70, StrategyDecision::Enter),
                (0.701, StrategyDecision::Enter),
            ] {
                let signal = Signal {
                    symbol: "BTC-USDT".into(),
                    direction: direction.into(),
                    strength: parameters[StrategyParameterKey::MinimumSignalStrength.as_str()],
                    timestamp: 10,
                    stale: false,
                    strategy_candidate: true,
                    strategy: Some(strategy.as_str().into()),
                    range_location: Some(location),
                    ranging_probability: Some(probability),
                    candle_reversals: Vec::new(),
                    continuations: Vec::new(),
                    ..Default::default()
                };
                assert_eq!(
                    strategy
                        .evaluate(&StrategySignal::entry(&signal, &parameters))
                        .unwrap(),
                    expected,
                    "{direction} range probability {probability} at location {location}"
                );
            }
        }
    }

    #[test]
    fn every_registered_strategy_returns_an_explicit_position_decision() {
        let parameters = BTreeMap::new();
        for strategy in Strategy::all() {
            let eval = |strategy_enabled, signal_active, rebalance_required| {
                strategy
                    .evaluate(&StrategySignal::position(
                        &parameters,
                        strategy_enabled,
                        signal_active,
                        rebalance_required,
                    ))
                    .unwrap()
            };
            let inactive = eval(true, Some(false), false);
            if !strategy.is_live_insight() && !strategy.is_dated_carry() {
                assert_eq!(inactive, StrategyDecision::Exit, "{}", strategy.as_str());
            } else {
                assert_eq!(inactive, StrategyDecision::Hold, "{}", strategy.as_str());
            }
            assert_eq!(
                eval(true, Some(true), false),
                StrategyDecision::Hold,
                "{}",
                strategy.as_str()
            );
            if strategy != Strategy::DatedCarry {
                assert_eq!(
                    eval(false, None, false),
                    StrategyDecision::Exit,
                    "{}",
                    strategy.as_str()
                );
            }
            if strategy == Strategy::RiskAdjustedMonthlyMomentum {
                assert_eq!(eval(true, Some(true), true), StrategyDecision::Rebalance);
            }
        }
    }

    #[test]
    fn every_live_strategy_evaluates_its_signal_and_rejects_missing_signal() {
        for strategy in Strategy::live_strategies() {
            let parameters = strategy
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            let mut components = SignalComponents::default();
            match strategy {
                Strategy::LiveMomentum => components.momentum_10s_percent = Some(0.1),
                Strategy::LiveTradeFlow => components.trade_flow_imbalance = Some(0.5),
                Strategy::LiveOrderBook => components.book_imbalance = Some(0.5),
                Strategy::LiveVwapDislocation => components.mispricing_vs_vwap_bps = Some(2.0),
                Strategy::LiveAbsorptionPressure => {
                    components.pressure_without_price_move = Some(-0.5)
                }
                _ => continue,
            }
            let signal = Signal {
                range_location: None,
                symbol: "BTC-USDT".into(),
                direction: "bullish".into(),
                strength: 1.0,
                timestamp: 1,
                stale: false,
                score: 1.0,
                ranging_probability: None,
                components,
                strategy_candidate: false,
                strategy: None,
                strategy_decision: None,
                market_regime: None,
                market_state: None,
                news_attribution: None,
                entry_gate: None,
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
            };
            let input = StrategySignal::entry(&signal, &parameters);
            assert_eq!(
                strategy.evaluate(&input).unwrap(),
                StrategyDecision::Enter,
                "{}",
                strategy.as_str()
            );
            let mut weak_signal = signal.clone();
            weak_signal.strength = 0.1;
            let weak_input = StrategySignal::entry(&weak_signal, &parameters);
            assert_eq!(
                strategy.evaluate(&weak_input).unwrap(),
                StrategyDecision::Reject,
                "{} accepted a signal below its learned strength threshold",
                strategy.as_str()
            );
            let rejection = strategy.entry_rejection_reason(&weak_input).unwrap();
            assert!(
                rejection.contains("Strength 0.100 < 0.300"),
                "{} returned unexpected strength rejection: {rejection}",
                strategy.as_str()
            );
            weak_signal.strength = f64::NAN;
            let non_finite_input = StrategySignal::entry(&weak_signal, &parameters);
            assert_eq!(
                strategy.evaluate(&non_finite_input).unwrap(),
                StrategyDecision::Reject,
                "{} accepted non-finite signal strength",
                strategy.as_str()
            );
            let mut opposing = signal.clone();
            match strategy {
                Strategy::LiveMomentum => opposing.components.momentum_10s_percent = Some(-0.1),
                Strategy::LiveTradeFlow => opposing.components.trade_flow_imbalance = Some(-0.5),
                Strategy::LiveOrderBook => opposing.components.book_imbalance = Some(-0.5),
                Strategy::LiveVwapDislocation => {
                    opposing.components.mispricing_vs_vwap_bps = Some(-2.0)
                }
                Strategy::LiveAbsorptionPressure => {
                    opposing.components.pressure_without_price_move = Some(0.5)
                }
                _ => continue,
            }
            assert_eq!(
                strategy
                    .evaluate(&StrategySignal::entry(&opposing, &parameters))
                    .unwrap(),
                StrategyDecision::Reject,
                "{} accepted an opposing feature signal",
                strategy.as_str()
            );
            let empty_parameters = BTreeMap::new();
            let missing_thresholds = StrategySignal::entry(&signal, &empty_parameters);
            assert_eq!(
                strategy.evaluate(&missing_thresholds).unwrap(),
                StrategyDecision::Reject,
                "{} must fail closed when its parameter profile is missing",
                strategy.as_str()
            );
            let missing = StrategySignal::position(&parameters, true, None, false);
            assert_eq!(
                strategy.evaluate(&missing).unwrap(),
                StrategyDecision::Hold,
                "{}",
                strategy.as_str()
            );
        }
    }

    #[test]
    fn live_rejections_report_observed_value_and_required_threshold() {
        let cases = [
            (
                Strategy::LiveMomentum,
                "bullish",
                SignalComponents {
                    momentum_10s_percent: Some(0.01),
                    trend_5m_volatility_units: Some(0.02),
                    ..Default::default()
                },
                StrategyParameterKey::MinimumMomentum,
                0.03,
                "0.0100%",
            ),
            (
                Strategy::LiveTradeFlow,
                "bullish",
                SignalComponents {
                    trade_flow_imbalance: Some(-0.2),
                    ..Default::default()
                },
                StrategyParameterKey::MinimumFlowImbalance,
                0.3,
                "-0.200",
            ),
            (
                Strategy::LiveOrderBook,
                "bullish",
                SignalComponents {
                    book_imbalance: Some(0.1),
                    ..Default::default()
                },
                StrategyParameterKey::MinimumBookImbalance,
                0.4,
                "0.100",
            ),
            (
                Strategy::LiveVwapDislocation,
                "bullish",
                SignalComponents {
                    mispricing_vs_vwap_bps: Some(-1.2),
                    ..Default::default()
                },
                StrategyParameterKey::MinimumVwapDislocationBps,
                2.0,
                "-1.20 bps",
            ),
            (
                Strategy::LiveAbsorptionPressure,
                "bullish",
                SignalComponents {
                    pressure_without_price_move: Some(0.1),
                    ..Default::default()
                },
                StrategyParameterKey::MinimumAbsorptionPressure,
                0.2,
                "-0.100",
            ),
        ];

        for (strategy, direction, components, parameter, threshold, expected_value) in cases {
            let signal = Signal {
                range_location: None,
                symbol: "XRP-USDC".to_owned(),
                direction: direction.to_owned(),
                strength: 1.0,
                timestamp: 1,
                stale: false,
                score: 1.0,
                ranging_probability: None,
                components,
                strategy_candidate: false,
                strategy: None,
                strategy_decision: None,
                market_regime: None,
                market_state: None,
                news_attribution: None,
                entry_gate: None,
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
            };
            let parameters = BTreeMap::from([
                (parameter.as_str().to_owned(), threshold),
                (
                    StrategyParameterKey::MinimumSignalStrength
                        .as_str()
                        .to_owned(),
                    0.0,
                ),
            ]);
            let input = StrategySignal::entry(&signal, &parameters);

            assert_eq!(strategy.evaluate(&input).unwrap(), StrategyDecision::Reject);
            let reason = strategy.entry_rejection_reason(&input).unwrap();
            assert!(
                reason.contains(expected_value),
                "{}: {reason}",
                strategy.as_str()
            );
            assert!(
                reason.contains(&format!("{threshold:.2}")),
                "{}: {reason}",
                strategy.as_str()
            );
        }
    }

    #[test]
    fn strategy_rejection_measurements_preserve_strength_and_range_probability_sources() {
        let parameters = BTreeMap::from([(
            StrategyParameterKey::MinimumSignalStrength
                .as_str()
                .to_owned(),
            0.30,
        )]);
        let strength_signal = Signal {
            symbol: "XRP-USDT".to_owned(),
            direction: "bullish".to_owned(),
            strength: 0.119,
            timestamp: 1,
            stale: false,
            score: 0.5,
            ranging_probability: None,
            range_location: None,
            components: SignalComponents::default(),
            strategy_candidate: true,
            strategy: None,
            strategy_decision: None,
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let strength_input = StrategySignal::entry(&strength_signal, &parameters);
        let strength = Strategy::LiveMomentum
            .entry_rejection_gate_measurements(&strength_input)
            .into_iter()
            .find(|gate| gate.gate_id == "strength_floor")
            .unwrap();
        assert_eq!(strength.observed, Some(0.119));
        assert_eq!(strength.required, 0.30);
        assert_eq!(strength.operator, ">=");
        assert_eq!(strength.status, "failed");

        let range_signal = Signal {
            strength: 1.0,
            ranging_probability: Some(0.35),
            range_location: Some(0.05),
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
            ..strength_signal
        };
        let range_input = StrategySignal::entry(&range_signal, &parameters);
        let range =
            Strategy::LiveRangeMeanReversion.entry_rejection_gate_measurements(&range_input);
        assert_eq!(range[0].gate_id, "range_probability_floor");
        assert_eq!(range[0].observed, Some(0.35));
        assert_eq!(range[0].required, 0.70);
        assert_eq!(range[0].status, "failed");
        assert_eq!(range[1].gate_id, "range_edge_location");
        assert_eq!(range[1].status, "passed");
        assert_eq!(range[2].gate_id, "strength_floor");
        assert_eq!(range[2].status, "passed");
    }

    #[test]
    fn live_strategy_rejection_measurements_use_structured_directional_features() {
        let parameters = BTreeMap::from([
            (
                StrategyParameterKey::MinimumSignalStrength
                    .as_str()
                    .to_owned(),
                0.30,
            ),
            (
                StrategyParameterKey::MinimumMomentum.as_str().to_owned(),
                0.02,
            ),
            (
                StrategyParameterKey::MinimumFlowImbalance
                    .as_str()
                    .to_owned(),
                0.30,
            ),
            (
                StrategyParameterKey::MinimumBookImbalance
                    .as_str()
                    .to_owned(),
                0.25,
            ),
            (
                StrategyParameterKey::MinimumAbsorptionPressure
                    .as_str()
                    .to_owned(),
                0.40,
            ),
            (
                StrategyParameterKey::MinimumVwapDislocationBps
                    .as_str()
                    .to_owned(),
                4.0,
            ),
        ]);
        let make_signal =
            |direction: &str, components: SignalComponents, regime: Option<&str>| Signal {
                range_location: None,
                symbol: "BTC-USDT".into(),
                direction: direction.into(),
                strength: 1.0,
                timestamp: 1,
                stale: false,
                score: 1.0,
                ranging_probability: None,
                components,
                strategy_candidate: true,
                strategy: None,
                strategy_decision: None,
                market_regime: regime.map(str::to_owned),
                market_state: None,
                news_attribution: None,
                entry_gate: None,
                candle_reversals: Vec::new(),
                continuations: Vec::new(),
            };
        let measure = |strategy: Strategy, signal: &Signal, gate_id: &str| {
            let input = StrategySignal::entry(signal, &parameters);
            strategy
                .entry_rejection_gate_measurements(&input)
                .into_iter()
                .find(|measurement| measurement.gate_id == gate_id)
                .unwrap_or_else(|| panic!("missing structured gate {gate_id}"))
        };

        let momentum = make_signal(
            "bearish",
            SignalComponents {
                momentum_10s_percent: Some(-0.03),
                ..Default::default()
            },
            None,
        );
        let gate = measure(Strategy::LiveMomentum, &momentum, "momentum_floor");
        assert_eq!(gate.observed, Some(0.03));
        assert_eq!(gate.operator, ">");
        assert_eq!(gate.required, 0.02);
        assert_eq!(gate.unit.as_deref(), Some("percent"));
        assert_eq!(gate.status, "passed");

        let trade_flow = make_signal(
            "bullish",
            SignalComponents {
                trade_flow_imbalance: Some(0.20),
                momentum_10s_percent: Some(-0.01),
                ..Default::default()
            },
            Some("range"),
        );
        let flow_gate = measure(
            Strategy::LiveTradeFlow,
            &trade_flow,
            "trade_flow_imbalance_floor",
        );
        assert_eq!(flow_gate.observed, Some(0.20));
        assert_eq!(flow_gate.operator, ">=");
        assert_eq!(flow_gate.required, 0.30);
        assert_eq!(flow_gate.unit.as_deref(), Some("ratio"));
        assert_eq!(flow_gate.status, "failed");
        let confirmation_gate = measure(
            Strategy::LiveTradeFlow,
            &trade_flow,
            "trade_flow_price_confirmation",
        );
        assert_eq!(confirmation_gate.observed, Some(-0.01));
        assert_eq!(confirmation_gate.operator, ">");
        assert_eq!(confirmation_gate.required, 0.0);
        assert_eq!(confirmation_gate.status, "failed");

        let order_book = make_signal(
            "bearish",
            SignalComponents {
                book_imbalance: Some(-0.10),
                ..Default::default()
            },
            None,
        );
        let gate = measure(
            Strategy::LiveOrderBook,
            &order_book,
            "order_book_imbalance_floor",
        );
        assert_eq!(gate.observed, Some(0.10));
        assert_eq!(gate.required, 0.25);
        assert_eq!(gate.unit.as_deref(), Some("ratio"));
        assert_eq!(gate.status, "failed");

        let absorption = make_signal(
            "bullish",
            SignalComponents {
                pressure_without_price_move: Some(-0.25),
                ..Default::default()
            },
            None,
        );
        let gate = measure(
            Strategy::LiveAbsorptionPressure,
            &absorption,
            "opposing_absorption_pressure_floor",
        );
        assert_eq!(gate.observed, Some(0.25));
        assert_eq!(gate.required, 0.40);
        assert_eq!(gate.unit.as_deref(), Some("ratio"));
        assert_eq!(gate.status, "failed");

        let vwap = make_signal(
            "bearish",
            SignalComponents {
                mispricing_vs_vwap_bps: Some(-3.0),
                ..Default::default()
            },
            None,
        );
        let gate = measure(
            Strategy::LiveVwapDislocation,
            &vwap,
            "vwap_dislocation_floor",
        );
        assert_eq!(gate.observed, Some(3.0));
        assert_eq!(gate.required, 4.0);
        assert_eq!(gate.unit.as_deref(), Some("bps"));
        assert_eq!(gate.status, "failed");

        let missing_momentum = make_signal("bullish", SignalComponents::default(), None);
        let gate = measure(Strategy::LiveMomentum, &missing_momentum, "momentum_floor");
        assert_eq!(gate.observed, None);
        assert_eq!(gate.status, "unavailable");
    }

    #[test]
    fn typed_entry_gate_measurements_keep_missing_or_nonfinite_sources_unavailable() {
        let parameters = BTreeMap::from([
            (
                StrategyParameterKey::MinimumMomentum.as_str().to_owned(),
                0.02,
            ),
            (
                StrategyParameterKey::MinimumFlowImbalance
                    .as_str()
                    .to_owned(),
                0.30,
            ),
            (
                StrategyParameterKey::MinimumBookImbalance
                    .as_str()
                    .to_owned(),
                0.25,
            ),
            (
                StrategyParameterKey::MinimumAbsorptionPressure
                    .as_str()
                    .to_owned(),
                0.40,
            ),
            (
                StrategyParameterKey::MinimumVwapDislocationBps
                    .as_str()
                    .to_owned(),
                4.0,
            ),
        ]);
        let signal = |regime: Option<&str>, components: SignalComponents| Signal {
            range_location: None,
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            strength: 1.0,
            timestamp: 1,
            stale: false,
            score: 1.0,
            ranging_probability: None,
            components,
            strategy_candidate: true,
            strategy: None,
            strategy_decision: None,
            market_regime: regime.map(str::to_owned),
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let measurement = |strategy: Strategy, signal: &Signal, gate_id: &str| {
            let input = StrategySignal::entry(signal, &parameters);
            strategy
                .entry_rejection_gate_measurements(&input)
                .into_iter()
                .find(|gate| gate.gate_id == gate_id)
        };

        let missing_momentum = signal(
            None,
            SignalComponents {
                momentum_10s_percent: Some(f64::NAN),
                ..Default::default()
            },
        );
        let gate =
            measurement(Strategy::LiveMomentum, &missing_momentum, "momentum_floor").unwrap();
        assert_eq!(gate.observed, None);
        assert_eq!(gate.operator, ">");
        assert_eq!(gate.required, 0.02);
        assert_eq!(gate.unit.as_deref(), Some("percent"));
        assert_eq!(gate.status, "unavailable");

        let range_without_price_confirmation = signal(Some("range"), SignalComponents::default());
        let input = StrategySignal::entry(&range_without_price_confirmation, &parameters);
        let flow = Strategy::LiveTradeFlow.entry_rejection_gate_measurements(&input);
        let flow_floor = flow
            .iter()
            .find(|gate| gate.gate_id == "trade_flow_imbalance_floor")
            .unwrap();
        assert_eq!(flow_floor.observed, None);
        assert_eq!(flow_floor.required, 0.30);
        assert_eq!(flow_floor.unit.as_deref(), Some("ratio"));
        assert_eq!(flow_floor.status, "unavailable");
        let confirmation = flow
            .iter()
            .find(|gate| gate.gate_id == "trade_flow_price_confirmation")
            .unwrap();
        assert_eq!(confirmation.observed, None);
        assert_eq!(confirmation.operator, ">");
        assert_eq!(confirmation.required, 0.0);
        assert_eq!(confirmation.unit.as_deref(), Some("percent"));
        assert_eq!(confirmation.status, "unavailable");

        for (strategy, gate_id, required, unit) in [
            (
                Strategy::LiveOrderBook,
                "order_book_imbalance_floor",
                0.25,
                "ratio",
            ),
            (
                Strategy::LiveAbsorptionPressure,
                "opposing_absorption_pressure_floor",
                0.40,
                "ratio",
            ),
            (
                Strategy::LiveVwapDislocation,
                "vwap_dislocation_floor",
                4.0,
                "bps",
            ),
        ] {
            let gate = measurement(
                strategy,
                &signal(None, SignalComponents::default()),
                gate_id,
            )
            .unwrap();
            assert_eq!(gate.observed, None, "{gate_id}");
            assert_eq!(gate.required, required, "{gate_id}");
            assert_eq!(gate.unit.as_deref(), Some(unit), "{gate_id}");
            assert_eq!(gate.status, "unavailable", "{gate_id}");
        }

        let no_threshold = Strategy::LiveMomentum.entry_rejection_gate_measurements(
            &StrategySignal::entry(&signal(None, SignalComponents::default()), &BTreeMap::new()),
        );
        assert!(no_threshold.is_empty());
    }

    #[test]
    fn live_rejection_reports_failed_walk_forward_evidence() {
        let strategy = Strategy::LiveMomentum;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let signal = Signal {
            range_location: None,
            symbol: "XRP-USDC".to_owned(),
            direction: "bullish".to_owned(),
            strength: 1.0,
            timestamp: now_ms,
            stale: false,
            score: 1.0,
            ranging_probability: None,
            components: SignalComponents {
                momentum_10s_percent: Some(0.01),
                ..Default::default()
            },
            strategy_candidate: false,
            strategy: None,
            strategy_decision: Some(serde_json::json!({
                "strategy_walk_forward": {
                    "sampleCount": 10000,
                    "effectiveSampleSize": 10000.0,
                    "positiveNetRate": 0.6,
                    "averageNetReturnPercent": 0.1,
                    "expectancyCiLowPercent": -0.1,
                    "lastSampleTimestampMs": now_ms - 1000
                }
            })),
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let input = StrategySignal::entry(&signal, &parameters);

        assert_eq!(strategy.evaluate(&input).unwrap(), StrategyDecision::Reject);
        let reason = strategy.entry_rejection_reason(&input).unwrap();
        assert!(reason.contains("n=10000"));
        assert!(reason.contains("walk_forward_expectancy_not_proven"));
        assert!(reason.contains("lower 95% confidence bound -0.100%"));
    }

    #[test]
    fn positive_net_rate_parameter_is_not_a_strict_walk_forward_rejection_gate() {
        let strategy = Strategy::LiveMomentum;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let signal = Signal {
            range_location: None,
            symbol: "XRP-USDC".to_owned(),
            direction: "bullish".to_owned(),
            strength: 1.0,
            timestamp: now_ms,
            stale: false,
            score: 1.0,
            ranging_probability: None,
            components: SignalComponents::default(),
            strategy_candidate: true,
            strategy: None,
            strategy_decision: Some(serde_json::json!({
                "strategy_walk_forward": {
                    "sampleCount": 10,
                    "effectiveSampleSize": 10.0,
                    "positiveNetRate": 0.0,
                    "averageNetReturnPercent": 0.1,
                    "expectancyCiLowPercent": 0.01,
                    "lastSampleTimestampMs": now_ms - 1000
                }
            })),
            market_regime: None,
            market_state: None,
            news_attribution: None,
            entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        let mut parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        for positive_rate_floor in [0.20, 0.45, 0.65] {
            parameters.insert(
                StrategyParameterKey::ScoutMinimumPositiveNetRate
                    .as_str()
                    .to_owned(),
                positive_rate_floor,
            );
            let input = StrategySignal::entry(&signal, &parameters);
            assert_eq!(
                walk_forward_rejection_reason(strategy, &input),
                None,
                "strict walk-forward gate unexpectedly used floor {positive_rate_floor}"
            );
        }
    }

    #[test]
    fn every_registered_strategy_has_bounded_parameters() {
        for strategy in Strategy::all() {
            assert_parameter_bounds_for_strategy(strategy);
        }
    }

    fn assert_parameter_bounds_for_strategy(strategy: Strategy) {
        for spec in all_strategy_parameter_specs(strategy) {
            let key = format!("BTC-USDT:{}:{}", strategy.as_str(), spec.key.as_str());
            let mut values = BTreeMap::from([(key.clone(), spec.min)]);
            assert!(
                validate_strategy_parameter_overrides(&values).is_ok(),
                "{}:{} minimum",
                strategy.as_str(),
                spec.key.as_str()
            );
            values.insert(key.clone(), spec.max);
            assert!(
                validate_strategy_parameter_overrides(&values).is_ok(),
                "{}:{} maximum",
                strategy.as_str(),
                spec.key.as_str()
            );
            values.insert(key.clone(), spec.min - spec.step);
            assert!(
                validate_strategy_parameter_overrides(&values).is_err(),
                "{}:{} below minimum",
                strategy.as_str(),
                spec.key.as_str()
            );
            values.insert(key, spec.max + spec.step);
            assert!(
                validate_strategy_parameter_overrides(&values).is_err(),
                "{}:{} above maximum",
                strategy.as_str(),
                spec.key.as_str()
            );
        }
    }
}
